use super::*;
use serde::Serialize;
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::fs::{FileTypeExt, MetadataExt, PermissionsExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
static STOP: AtomicBool = AtomicBool::new(false);
extern "C" fn stop(_: libc::c_int) {
    STOP.store(true, Ordering::Relaxed);
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub enum Request {
    Ping,
    History,
    Cancel {
        id: String,
    },
    Result {
        id: String,
    },
    Status {
        id: String,
    },
    Events {
        id: String,
        #[serde(default)]
        cursor: u64,
    },
    Submit {
        project: String,
        task: String,
        key: String,
    },
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Envelope {
    version: u8,
    mcp: bool,
    request: Request,
}

// Never forward arbitrary SQLite, filesystem, provider or policy parser errors.
// In particular, remote callers must not learn which hidden IDs exist.
#[derive(Debug)]
pub(super) struct Refusal(pub String);
impl std::fmt::Display for Refusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}
impl std::error::Error for Refusal {}

fn reason(req: &Request, mcp: bool) -> &'static str {
    match req {
        Request::Submit { .. } if mcp => "Odmowa zlecenia. Sprawdź politykę MCP, zadanie i klucz.",
        Request::Submit { .. } => "Odmowa zlecenia. Sprawdź policy.json, ścieżkę projektu i klucz.",
        Request::Cancel { .. } => "Anulować można tylko aktywne zadanie kolejki.",
        Request::Result { .. } => "Brak dostępnego wyniku dla tego ID.",
        Request::Events { .. } => "Niedostępne zadanie lub nieprawidłowy kursor.",
        Request::Status { .. } => "Brak zadania lub uprawnień do jego odczytu.",
        _ => "Niedostępna operacja usługi.",
    }
}

fn handle(e: Envelope) -> Result<Value> {
    let m = e.mcp;
    let db = match e.request {
        Request::Submit { .. } | Request::Cancel { .. } => store::database()?,
        _ => store::reader()?,
    };
    match e.request {
        Request::Ping if !m => {
            let count = db.rows("SELECT count(*) FROM jobs WHERE status='queued'", &[])?;
            let n = count.first().context("count")?.parse::<u64>()?;
            Ok(json!({"status":"running","version":1,"queued":n}))
        }
        Request::History if !m => {
            let sql = "SELECT json_object('id',id,'team',team,'status',status,'updated_ms',updated)
                FROM jobs ORDER BY updated DESC,rowid DESC LIMIT 100";
            let rows = db
                .rows(sql, &[])?
                .iter()
                .map(|s| serde_json::from_str::<Value>(s))
                .collect::<std::result::Result<Vec<_>, _>>()?;
            Ok(json!(rows))
        }
        Request::Result { id } if !m => store::result(&db, &id),
        Request::Cancel { id } if !m => runner::cancel(&db, &id),
        Request::Status { id } => store::status(&db, &id, m),
        Request::Events { id, cursor } => store::events(&db, &id, cursor, m),
        Request::Submit { project, task, key } => store::submit(&db, &project, &task, &key, m),
        _ => bail!("denied"),
    }
}

fn peer(stream: &UnixStream) -> Result<()> {
    let fd = stream.as_raw_fd();
    #[cfg(target_os = "macos")]
    let uid = unsafe {
        let (mut uid, mut gid) = (0, 0);
        ensure!(libc::getpeereid(fd, &mut uid, &mut gid) == 0, "peer");
        uid
    };
    #[cfg(target_os = "linux")]
    let uid = unsafe {
        let mut cred: libc::ucred = std::mem::zeroed();
        let mut len = std::mem::size_of_val(&cred) as libc::socklen_t;
        ensure!(
            libc::getsockopt(
                fd,
                libc::SOL_SOCKET,
                libc::SO_PEERCRED,
                (&mut cred as *mut libc::ucred).cast(),
                &mut len
            ) == 0
                && len as usize == std::mem::size_of_val(&cred),
            "peer"
        );
        cred.uid
    };
    ensure!(uid == unsafe { libc::geteuid() }, "UID");
    let timeout = Some(Duration::from_secs(3));
    stream.set_read_timeout(timeout)?;
    stream.set_write_timeout(timeout)?;
    Ok(())
}
fn check(path: &std::path::Path) -> Result<()> {
    let meta = fs::symlink_metadata(path)?;
    ensure!(
        meta.file_type().is_socket()
            && meta.uid() == unsafe { libc::geteuid() }
            && meta.mode() & 0o077 == 0,
        "Niebezpieczne gniazdo"
    );
    Ok(())
}

// Called only by standalone service processes. A relative socket address avoids
// the small sun_path limit without moving IPC outside the private directory.
fn socket_path() -> Result<PathBuf> {
    let dir = store::dir()?;
    std::env::set_current_dir(dir)?;
    Ok(PathBuf::from("s"))
}

pub fn call(req: &Request, mcp: bool) -> Result<Value> {
    let path = socket_path()?;
    check(&path)?;
    let mut client = UnixStream::connect(path).context("Usługa nie działa")?;
    peer(&client)?;
    writeln!(client, "{}", json!({"version":1,"mcp":mcp,"request":req}))?;
    let mut s = String::new();
    BufReader::new(client).read_line(&mut s)?;
    let mut v: Value = serde_json::from_str(&s)?;
    if let Some(message) = v["choice_error"].as_str() {
        return Err(store::ChoiceError(message.to_owned()).into());
    }
    if let Some(value) = v.get_mut("ok").filter(|v| !v.is_null()) {
        return Ok(value.take());
    }
    Err(Refusal(
        v["reason"]
            .as_str()
            .unwrap_or_else(|| reason(req, mcp))
            .into(),
    )
    .into())
}
fn connection(mut stream: UnixStream) -> Result<()> {
    stream.set_nonblocking(false)?;
    peer(&stream)?;
    let mut frame = [0u8; 8192];
    let mut used = 0;
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        let remaining = deadline
            .checked_duration_since(Instant::now())
            .context("timeout")?;
        stream.set_read_timeout(Some(remaining))?;
        let n = stream.read(&mut frame[used..])?;
        ensure!(n > 0, "frame");
        used += n;
        if frame[..used].contains(&b'\n') {
            break;
        }
    }
    let line = &frame[..used];
    let out = match serde_json::from_slice::<Envelope>(line) {
        Ok(e) if e.version == 1 => {
            let mcp = e.mcp;
            let message = reason(&e.request, mcp);
            match handle(e) {
                Ok(value) => json!({"ok":value}),
                Err(e) if e.is::<store::ChoiceError>() => json!({"choice_error":e.to_string()}),
                Err(e) if !mcp && e.is::<Refusal>() => {
                    json!({"error":"denied","reason":e.to_string()})
                }
                Err(_) => json!({"error":"denied","reason":message}),
            }
        }
        _ => json!({"error":"denied","reason":"Niepoprawne żądanie lub wersja protokołu."}),
    };
    writeln!(stream, "{out}")?;
    Ok(())
}

fn on_tick(result: Result<()>) -> Result<()> {
    match result {
        Err(e) if e.is::<super::super::db::Busy>() => Ok(()),
        result => result,
    }
}
pub fn serve(idle: u64) -> Result<()> {
    ensure!((1..=86400).contains(&idle), "idle 1..86400");
    unsafe {
        libc::umask(0o077);
        libc::signal(libc::SIGHUP, libc::SIG_IGN);
        for sig in [libc::SIGTERM, libc::SIGINT] {
            libc::signal(sig, stop as *const () as libc::sighandler_t);
        }
    }
    session::private_dir("service")?;
    let lock = store::file("daemon.lock")?;
    lock.try_lock().context("Usługa już działa")?;
    let db = store::init()?;
    let path = socket_path()?;
    if fs::symlink_metadata(&path).is_ok() {
        check(&path)?;
        fs::remove_file(&path)?;
    }
    let listener = UnixListener::bind(&path)?;
    fs::set_permissions(&path, fs::Permissions::from_mode(0o600))?;
    listener.set_nonblocking(true)?;
    let mut child = None;
    let mut last = Instant::now();
    static CLIENTS: AtomicUsize = AtomicUsize::new(0);
    while !STOP.load(Ordering::Relaxed) {
        if last.elapsed() >= Duration::from_secs(1) {
            on_tick(events::idle(&db, idle))?;
            last = Instant::now();
        }
        on_tick(runner::tick(&db, &mut child))?;
        let mut poll = libc::pollfd {
            fd: listener.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        unsafe {
            libc::poll(&mut poll, 1, 500);
        }
        for _ in 0..32 {
            let stream = match listener.accept() {
                Ok((s, _)) => s,
                Err(e)
                    if matches!(
                        e.kind(),
                        std::io::ErrorKind::WouldBlock
                            | std::io::ErrorKind::Interrupted
                            | std::io::ErrorKind::ConnectionAborted
                    ) =>
                {
                    break;
                }
                Err(e) => return Err(e.into()),
            };
            if CLIENTS.load(Ordering::Relaxed) >= 32 {
                continue;
            }
            CLIENTS.fetch_add(1, Ordering::Relaxed);
            if std::thread::Builder::new()
                .spawn(move || {
                    let _ = connection(stream);
                    CLIENTS.fetch_sub(1, Ordering::Relaxed);
                })
                .is_err()
            {
                CLIENTS.fetch_sub(1, Ordering::Relaxed);
            }
        }
    }
    drop(listener);
    check(&path)?;
    fs::remove_file(path)?;
    Ok(())
}

//! Plikowa skrzynka peerów w `.parley/peers/<token>/`.
//!
//! Zero serwera HTTP, zero MCP, zero socketów i limitów `SUN_LEN`, pełna zgodność
//! z sandboxami workspace (Landlock / Seatbelt). Żywotność każdego peera trzyma
//! ekskluzywny `flock(LOCK_EX)` na pliku `lock` — jądro OS zwalnia go natychmiast
//! po zakończeniu lub ubiciu procesu (`SIGKILL`), więc martwe peery znikają od razu.

use std::collections::HashSet;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};

use crate::timeline::{self, Entry, Kind};

pub const ENV_DIR: &str = "PARLEY_DIR";
pub const ENV_SELF: &str = "PARLEY_SELF";

static MSG_SEQ: AtomicU64 = AtomicU64::new(0);

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PeerMeta {
    pub name: String,
    pub binary: String,
    pub pid: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PeerInfo {
    pub token: String,
    pub name: String,
    pub binary: String,
    pub pid: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IncomingMsg {
    pub from: String,
    pub text: String,
    pub ts: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SendReport {
    Delivered(Vec<String>),
    NoPeers,
    NoSuchPeer { to: String, present: Vec<String> },
}

/// Aktywna rejestracja peera. Dopóki `PeerLease` żyje, plik `lock` ma założony
/// `flock(LOCK_EX)` — inne procesy widzą tego peera jako żywego.
pub struct PeerLease {
    token: String,
    initial_name: String,
    peer_dir: PathBuf,
    _lock_file: File,
    cleaned: bool,
}

impl PeerLease {
    pub fn token(&self) -> &str {
        &self.token
    }

    pub fn initial_name(&self) -> &str {
        &self.initial_name
    }

    pub fn peer_dir(&self) -> &Path {
        &self.peer_dir
    }

    /// Wyrejestrowuje peera od razu (usuwa katalog przed zwolnieniem `flock`).
    pub fn deregister(mut self) {
        self.cleanup();
    }

    fn cleanup(&mut self) {
        if !self.cleaned {
            self.cleaned = true;
            let _ = fs::remove_dir_all(&self.peer_dir);
        }
    }
}

impl Drop for PeerLease {
    fn drop(&mut self) {
        self.cleanup();
    }
}

/// Aktualna nazwa peera z katalogu `peer_dir` (zmienia się po `parley rename`).
pub fn current_name(peer_dir: &Path) -> Option<String> {
    read_meta(peer_dir).ok().map(|m| m.name)
}

// Shared by the native integrations and the wrapper until the peer exits.
// The exit hint is optional and must never break message delivery.
pub(crate) fn remember_session(peer_dir: &Path, id: &str) {
    let _ = write_file_0600(&peer_dir.join("resume-id"), id.as_bytes());
}

pub(crate) fn session_id(peer_dir: &Path) -> Option<String> {
    if let Ok(path) = fs::read_to_string(peer_dir.join("resume-transcript"))
        && !path.is_empty() && !Path::new(&path).is_file()
    {
        return None;
    }
    fs::read_to_string(peer_dir.join("resume-id")).ok()
}

pub fn self_token_from_env() -> Option<String> {
    std::env::var(ENV_SELF).ok().filter(|s| !s.is_empty())
}

/// Sesja zawsze wskazuje własny katalog. Nie szukaj zastępczej sesji po cwd.
pub(crate) fn session_from_env() -> Result<(PathBuf, String)> {
    let token = self_token_from_env().context("no Parley session (start with parley <agent>)")?;
    anyhow::ensure!(
        token.starts_with("p-") && token.chars().all(|c| c.is_ascii_alphanumeric() || c == '-'),
        "invalid token"
    );
    let dir = std::env::var_os(ENV_DIR).filter(|s| !s.is_empty()).context("missing PARLEY_DIR")?;
    Ok((PathBuf::from(dir), token))
}

pub(crate) fn self_peer_dir() -> Result<PathBuf> {
    let (dir, token) = session_from_env()?;
    Ok(dir.join("peers").join(token))
}

/// Katalog stanu dla wrappera: `PARLEY_DIR` jeśli ustawione, inaczej `<canonical cwd>/.parley`.
pub fn wrapper_state_dir(cwd: &Path) -> PathBuf {
    if let Ok(v) = std::env::var(ENV_DIR)
        && !v.is_empty()
    {
        return PathBuf::from(v);
    }
    canonical_dir(cwd).join(".parley")
}

/// Katalog stanu dla komend projektu (`peers --project`, `send --from`, `resume`):
/// 1. `PARLEY_DIR` ze środowiska (zawsze ustawiane przez wrapper),
/// 2. najbliższy katalog nadrzędny posiadający `.parley/peers`,
/// 3. fallback `<canonical cwd>/.parley`.
pub fn resolve_state_dir(cwd: &Path) -> PathBuf {
    if let Ok(v) = std::env::var(ENV_DIR)
        && !v.is_empty()
    {
        return PathBuf::from(v);
    }
    let canon = canonical_dir(cwd);
    if let Some(anc) = canon.ancestors().find(|d| d.join(".parley").join("peers").is_dir()) {
        return anc.join(".parley");
    }
    canon.join(".parley")
}

pub fn canonical_dir(path: &Path) -> PathBuf {
    fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

pub fn validate_name(name: &str) -> Result<(), String> {
    let ok = !name.is_empty()
        && name.len() <= 32
        && name != "all"
        && name.chars().all(|c| c.is_ascii_alphanumeric() || "._-".contains(c));
    if ok {
        Ok(())
    } else {
        Err(format!(
            "invalid peer name '{name}' (use 1-32 characters from A-Z a-z 0-9 . _ -; not \"all\")"
        ))
    }
}

fn default_base_name(binary: &str) -> String {
    let base = Path::new(binary).file_name().and_then(|s| s.to_str()).unwrap_or(binary);
    let clean: String = base
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || "._-".contains(*c))
        .take(24)
        .collect();
    if clean.is_empty() || clean == "all" {
        "agent".to_string()
    } else {
        clean
    }
}

fn alloc_name(base: &str, taken: &HashSet<String>) -> String {
    if !taken.contains(base) {
        return base.to_string();
    }
    let mut n = 2u32;
    loop {
        let cand = format!("{base}-{n}");
        if !taken.contains(&cand) {
            return cand;
        }
        n += 1;
    }
}

fn random_token() -> String {
    let mut buf = [0u8; 6];
    let ok = File::open("/dev/urandom").and_then(|mut f| f.read_exact(&mut buf)).is_ok();
    let hex: String = if ok {
        buf.iter().map(|b| format!("{b:02x}")).collect()
    } else {
        let nanos = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_nanos();
        let seq = MSG_SEQ.fetch_add(1, Ordering::Relaxed) as u128;
        format!("{:012x}", (nanos ^ seq) & 0xffff_ffff_ffff)
    };
    format!("p-{}-{hex}", std::process::id())
}

/// Rejestruje nowego peera, przydziela nazwę i zwraca aktywny `PeerLease`.
pub fn register(state_dir: &Path, binary: &str, as_id: Option<&str>) -> Result<PeerLease> {
    let peers_dir = state_dir.join("peers");
    create_dir_0700(state_dir)?;
    create_dir_0700(&peers_dir)?;

    let _guard = RegistryLock::acquire(state_dir)?;
    let live = scan_live_peers(&peers_dir)?;
    let taken: HashSet<String> = live.into_iter().map(|p| p.name).collect();

    let name = match as_id {
        Some(a) => {
            validate_name(a).map_err(anyhow::Error::msg)?;
            if taken.contains(a) {
                bail!("id '{a}' already in use");
            }
            a.to_string()
        }
        None => alloc_name(&default_base_name(binary), &taken),
    };

    let token = random_token();
    let peer_dir = peers_dir.join(&token);
    create_dir_0700(&peer_dir)?;
    create_dir_0700(&peer_dir.join("inbox"))?;

    let lock_file = open_0600_rw(&peer_dir.join("lock"))?;
    if !try_flock_exclusive(&lock_file)? {
        bail!("failed to lock new peer directory {}", peer_dir.display());
    }

    let bin_label = Path::new(binary)
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or(binary)
        .to_string();
    let meta = PeerMeta { name: name.clone(), binary: bin_label, pid: std::process::id() };
    write_meta_atomic(&peer_dir, &meta)?;

    Ok(PeerLease { token, initial_name: name, peer_dir, _lock_file: lock_file, cleaned: false })
}

/// Zwraca posortowaną listę aktualnie żywych peerów (przy okazji usuwa martwe wpisy).
pub fn list_peers(state_dir: &Path) -> Result<Vec<PeerInfo>> {
    let peers_dir = state_dir.join("peers");
    if !peers_dir.is_dir() {
        return Ok(Vec::new());
    }
    scan_live_peers(&peers_dir)
}

pub(crate) fn require_live<'a>(peers: &'a [PeerInfo], token: &str) -> Result<&'a PeerInfo> {
    peers.iter().find(|p| p.token == token).context("Parley session is no longer active")
}

/// Zmienia nazwę peera `self_token` i zwraca `(stara_nazwa, nowa_nazwa)`.
pub fn rename(state_dir: &Path, self_token: &str, new_name: &str) -> Result<(String, String)> {
    validate_name(new_name).map_err(anyhow::Error::msg)?;
    let peers_dir = state_dir.join("peers");
    let _guard = RegistryLock::acquire(state_dir)?;

    let live = scan_live_peers(&peers_dir)?;
    require_live(&live, self_token)?;
    let peer_dir = peers_dir.join(self_token);
    let mut meta = read_meta(&peer_dir)
        .with_context(|| format!("peer session '{self_token}' is not registered"))?;
    let old = meta.name.clone();
    if new_name == old {
        return Ok((old, new_name.to_string()));
    }

    if live.iter().any(|p| p.token != self_token && p.name == new_name) {
        bail!("the name '{new_name}' is already in use");
    }

    meta.name = new_name.to_string();
    write_meta_atomic(&peer_dir, &meta)?;
    Ok((old, new_name.to_string()))
}

/// Wysyła wiadomość do `to` (lub `"all"` dla broadcastu z pominięciem nadawcy).
pub fn send(
    state_dir: &Path,
    self_token: Option<&str>,
    from_override: Option<&str>,
    to: &str,
    text: &str,
) -> Result<SendReport> {
    let peers_dir = state_dir.join("peers");
    let live = list_peers(state_dir)?;
    let from = match (self_token, from_override) {
        (Some(token), None) => require_live(&live, token)?.name.clone(),
        (None, Some(name)) => name.to_string(),
        (None, None) => bail!("missing Parley sender"),
        (Some(_), Some(_)) => bail!("--from is only available outside a Parley session"),
    };
    validate_name(&from).map_err(anyhow::Error::msg)?;
    let targets: Vec<PeerInfo> = if to == "all" {
        live.iter()
            .filter(|p| self_token != Some(p.token.as_str()))
            .cloned()
            .collect()
    } else {
        match live.iter().find(|p| p.name == to) {
            Some(p) => vec![p.clone()],
            None => {
                let present = live.into_iter().map(|p| p.name).collect();
                return Ok(SendReport::NoSuchPeer { to: to.to_string(), present });
            }
        }
    };

    if targets.is_empty() {
        return Ok(SendReport::NoPeers);
    }

    let ts = timeline::now_ts();
    let msg = IncomingMsg { from: from.clone(), text: text.to_string(), ts: ts.clone() };
    let mut delivered = Vec::new();
    for target in &targets {
        let target_dir = peers_dir.join(&target.token);
        if write_inbox_msg(&target_dir, &msg).is_ok() {
            delivered.push(target.name.clone());
        }
    }

    let _ = timeline::append(
        &state_dir.join("timeline.jsonl"),
        &Entry { ts, from, to: to.to_string(), kind: Kind::Message, text: text.to_string() },
    );

    if delivered.is_empty() {
        Ok(SendReport::NoPeers)
    } else {
        Ok(SendReport::Delivered(delivered))
    }
}

/// Kolejka należy do konkretnej sesji. Usuwamy plik dopiero po przekazaniu wiadomości.
pub(crate) fn pending(peer_dir: &Path) -> Vec<PathBuf> {
    let inbox = peer_dir.join("inbox");
    let Ok(rd) = fs::read_dir(&inbox) else {
        return Vec::new();
    };
    let mut paths: Vec<PathBuf> = rd
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .filter(|p| {
            let Some(name) = p.file_name().and_then(|s| s.to_str()) else {
                return false;
            };
            !name.starts_with('.') && name.ends_with(".json")
        })
        .collect();
    paths.sort();

    paths
}

pub(crate) fn read_message(path: &Path) -> Result<IncomingMsg> {
    let msg: IncomingMsg = serde_json::from_slice(&fs::read(path)?)?;
    validate_name(&msg.from).map_err(anyhow::Error::msg)?;
    Ok(msg)
}

#[cfg(test)]
fn drain_inbox(peer_dir: &Path) -> Vec<IncomingMsg> {
    pending(peer_dir).into_iter().map(|path| {
        let msg = read_message(&path).unwrap();
        fs::remove_file(path).unwrap();
        msg
    }).collect()
}

// ── helpers ──────────────────────────────────────────────────────────────────

fn scan_live_peers(peers_dir: &Path) -> Result<Vec<PeerInfo>> {
    let mut live = Vec::new();
    let entries = match fs::read_dir(peers_dir) {
        Ok(rd) => rd,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(live),
        Err(e) => return Err(e.into()),
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        let Some(token) = path.file_name().and_then(|s| s.to_str()).map(|s| s.to_string()) else {
            continue;
        };
        if !is_peer_live(&path) {
            continue;
        }
        if let Ok(meta) = read_meta(&path) {
            live.push(PeerInfo { token, name: meta.name, binary: meta.binary, pid: meta.pid });
        }
    }
    live.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(live)
}

fn is_peer_live(peer_dir: &Path) -> bool {
    let lock_path = peer_dir.join("lock");
    let Ok(file) = File::open(&lock_path) else {
        let _ = fs::remove_dir_all(peer_dir);
        return false;
    };
    match try_flock_exclusive(&file) {
        Ok(false) => true, // inny proces trzyma wyłączną blokadę → peer żyje
        Ok(true) => {
            // blokada była wolna → proces właściciela nie żyje; posprzątaj katalog
            drop(file);
            let _ = fs::remove_dir_all(peer_dir);
            false
        }
        Err(_) => false,
    }
}

fn read_meta(peer_dir: &Path) -> io::Result<PeerMeta> {
    let raw = fs::read_to_string(peer_dir.join("meta.json"))?;
    serde_json::from_str(&raw).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
}

fn write_meta_atomic(peer_dir: &Path, meta: &PeerMeta) -> io::Result<()> {
    let tmp = peer_dir.join(format!(".meta.{}.tmp", std::process::id()));
    let dst = peer_dir.join("meta.json");
    let json = serde_json::to_string(meta)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
    write_file_0600(&tmp, json.as_bytes())?;
    fs::rename(&tmp, &dst)
}

fn write_inbox_msg(target_peer_dir: &Path, msg: &IncomingMsg) -> io::Result<()> {
    let inbox = target_peer_dir.join("inbox");
    let nanos = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_nanos();
    let seq = MSG_SEQ.fetch_add(1, Ordering::Relaxed);
    let pid = std::process::id();
    let name = format!("{nanos:020}-{pid:08}-{seq:04}.json");
    let tmp = inbox.join(format!(".{name}.tmp"));
    let dst = inbox.join(&name);
    let json = serde_json::to_string(msg)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
    write_file_0600(&tmp, json.as_bytes())?;
    fs::rename(&tmp, &dst)
}

fn create_dir_0700(path: &Path) -> io::Result<()> {
    fs::create_dir_all(path)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}

fn open_0600_rw(path: &Path) -> io::Result<File> {
    let mut opts = OpenOptions::new();
    opts.create(true).read(true).write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    opts.open(path)
}

fn write_file_0600(path: &Path, bytes: &[u8]) -> io::Result<()> {
    use std::io::Write;
    let mut opts = OpenOptions::new();
    opts.create(true).write(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let mut f = opts.open(path)?;
    f.write_all(bytes)?;
    f.flush()
}

pub(crate) struct RegistryLock {
    _file: File,
}

impl RegistryLock {
    pub(crate) fn acquire(state_dir: &Path) -> io::Result<Self> {
        create_dir_0700(state_dir)?;
        let file = open_0600_rw(&state_dir.join("registry.lock"))?;
        flock_exclusive_blocking(&file)?;
        Ok(Self { _file: file })
    }
}

#[cfg(unix)]
fn flock_exclusive_blocking(file: &File) -> io::Result<()> {
    use std::os::unix::io::AsRawFd;
    let fd = file.as_raw_fd();
    loop {
        let rc = unsafe { libc::flock(fd, libc::LOCK_EX) };
        if rc == 0 {
            return Ok(());
        }
        let err = io::Error::last_os_error();
        if err.kind() == io::ErrorKind::Interrupted {
            continue;
        }
        return Err(err);
    }
}

#[cfg(unix)]
fn try_flock_exclusive(file: &File) -> io::Result<bool> {
    use std::os::unix::io::AsRawFd;
    let fd = file.as_raw_fd();
    loop {
        let rc = unsafe { libc::flock(fd, libc::LOCK_EX | libc::LOCK_NB) };
        if rc == 0 {
            return Ok(true);
        }
        let err = io::Error::last_os_error();
        match err.kind() {
            io::ErrorKind::Interrupted => continue,
            io::ErrorKind::WouldBlock => return Ok(false),
            _ => return Err(err),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn register_recycles_lowest_free_and_rejects_collision() {
        let dir = tempfile::tempdir().unwrap();
        let a = register(dir.path(), "/usr/local/bin/claude", None).unwrap();
        let b = register(dir.path(), "claude", None).unwrap();
        assert_eq!(a.initial_name(), "claude");
        assert_eq!(b.initial_name(), "claude-2");
        assert!(register(dir.path(), "codex", Some("claude")).is_err());

        // Zwolnienie najniższego id → recykling
        a.deregister();
        let c = register(dir.path(), "claude", None).unwrap();
        assert_eq!(c.initial_name(), "claude");
    }

    #[test]
    fn stale_peer_without_lock_is_reaped_immediately() {
        let dir = tempfile::tempdir().unwrap();
        let ghost = dir.path().join("peers/p-999999-dead");
        fs::create_dir_all(ghost.join("inbox")).unwrap();
        File::create(ghost.join("lock")).unwrap();
        write_meta_atomic(
            &ghost,
            &PeerMeta { name: "claude".into(), binary: "claude".into(), pid: 999999 },
        )
        .unwrap();

        // Martwy peer znika natychmiast przy list_peers / register
        assert!(list_peers(dir.path()).unwrap().is_empty());
        assert!(!ghost.exists());

        let live = register(dir.path(), "claude", None).unwrap();
        assert_eq!(live.initial_name(), "claude");
    }

    #[test]
    fn rename_updates_identity_and_preserves_inbox_delivery() {
        let dir = tempfile::tempdir().unwrap();
        let claude = register(dir.path(), "claude", None).unwrap();
        let codex = register(dir.path(), "codex", None).unwrap();

        let (old, new) = rename(dir.path(), codex.token(), "reviewer").unwrap();
        assert_eq!((old.as_str(), new.as_str()), ("codex", "reviewer"));

        // Kolizja z żywym peerem i niepoprawne nazwy są odrzucane
        assert!(rename(dir.path(), codex.token(), "claude").is_err());
        assert!(rename(dir.path(), codex.token(), "all").is_err());
        assert!(rename(dir.path(), codex.token(), "has space").is_err());

        // Wysłanie na nową nazwę trafia do skrzynki codex
        let r = send(dir.path(), Some(claude.token()), None, "reviewer", "ping").unwrap();
        assert_eq!(r, SendReport::Delivered(vec!["reviewer".into()]));
        let msgs = drain_inbox(codex.peer_dir());
        assert_eq!(msgs.len(), 1);
        assert_eq!(msgs[0].from, "claude");
        assert_eq!(msgs[0].text, "ping");

        // Odpowiedź od przemianowanego peera niesie jego NOWĄ nazwę
        let r2 = send(dir.path(), Some(codex.token()), None, "claude", "pong").unwrap();
        assert_eq!(r2, SendReport::Delivered(vec!["claude".into()]));
        let reply = drain_inbox(claude.peer_dir());
        assert_eq!(reply[0].from, "reviewer");
        assert_eq!(reply[0].text, "pong");
    }

    #[test]
    fn broadcast_all_skips_sender_and_logs_timeline() {
        let dir = tempfile::tempdir().unwrap();
        let a = register(dir.path(), "claude", None).unwrap();
        let b = register(dir.path(), "codex", None).unwrap();
        let c = register(dir.path(), "claude", None).unwrap();

        let rep = send(dir.path(), Some(a.token()), None, "all", "hello everyone").unwrap();
        assert_eq!(rep, SendReport::Delivered(vec!["claude-2".into(), "codex".into()]));

        assert!(drain_inbox(a.peer_dir()).is_empty());
        assert_eq!(drain_inbox(b.peer_dir())[0].text, "hello everyone");
        assert_eq!(drain_inbox(c.peer_dir())[0].text, "hello everyone");

        let tl = fs::read_to_string(dir.path().join("timeline.jsonl")).unwrap();
        assert!(tl.contains("\"from\":\"claude\""));
        assert!(tl.contains("\"to\":\"all\""));
        assert!(tl.contains("hello everyone"));
    }

    #[test]
    fn send_to_unknown_peer_lists_present() {
        let dir = tempfile::tempdir().unwrap();
        let a = register(dir.path(), "claude", None).unwrap();
        let rep = send(dir.path(), Some(a.token()), None, "ghost", "hi").unwrap();
        assert_eq!(
            rep,
            SendReport::NoSuchPeer { to: "ghost".into(), present: vec!["claude".into()] }
        );
    }

    #[test]
    fn inbox_drains_in_strict_fifo_order() {
        let dir = tempfile::tempdir().unwrap();
        let a = register(dir.path(), "claude", None).unwrap();
        let b = register(dir.path(), "codex", None).unwrap();

        for i in 0..5 {
            send(dir.path(), Some(a.token()), None, "codex", &format!("m{i}")).unwrap();
        }
        let texts: Vec<String> = drain_inbox(b.peer_dir()).into_iter().map(|m| m.text).collect();
        assert_eq!(texts, vec!["m0", "m1", "m2", "m3", "m4"]);
        assert!(drain_inbox(b.peer_dir()).is_empty());
    }
}

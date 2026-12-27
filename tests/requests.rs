//! Exercise project boundaries through separate CLI and MCP processes with a shared temporary HOME.
use serde_json::{Value, json};
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::os::fd::FromRawFd;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdout, Command, Stdio};

struct Fixture(tempfile::TempDir);
impl Fixture {
    fn new() -> Self {
        let d = tempfile::tempdir().unwrap();
        fs::write(d.path().join("curl"), "#!/bin/sh\nexit 1\n").unwrap();
        fs::set_permissions(d.path().join("curl"), fs::Permissions::from_mode(0o700)).unwrap();
        Self(d)
    }
    fn command(&self, project: &str) -> Command {
        let dir = self.0.path().join(project);
        fs::create_dir_all(&dir).unwrap();
        let mut c = Command::new(env!("CARGO_BIN_EXE_parley"));
        c.current_dir(dir)
            .env_clear()
            .env("HOME", self.0.path())
            .env("PATH", format!("{}:/usr/bin:/bin", self.0.path().display()));
        c
    }
    fn local(&self, project: &str, op: &str, arg: &str, tty: bool, role: Option<&str>) -> bool {
        let mut c = self.command(project);
        c.args(["requests", op, arg]);
        if let Some(role) = role {
            c.env(role, "");
        }
        if tty {
            let (mut master, mut slave) = (-1, -1);
            unsafe {
                assert_eq!(
                    libc::openpty(
                        &mut master,
                        &mut slave,
                        std::ptr::null_mut(),
                        std::ptr::null_mut(),
                        std::ptr::null_mut()
                    ),
                    0
                );
                let _master = fs::File::from_raw_fd(master);
                let slave = fs::File::from_raw_fd(slave);
                c.stdin(slave.try_clone().unwrap()).stdout(slave);
                return c.status().unwrap().success();
            }
        }
        c.stdin(Stdio::null()).output().unwrap().status.success()
    }
    fn link(&self, a: &str, b: &str) {
        let dir = self.0.path().join(b);
        fs::create_dir_all(&dir).unwrap();
        assert!(self.local(a, "link", dir.to_str().unwrap(), true, None));
    }
    fn team(&self, p: &str, id: &str, write: bool, private: bool) -> Peer {
        let mut c = self.command(p);
        c.args(["team", "serve", "--id", id]);
        if !write {
            c.arg("--read-only");
        }
        if private {
            c.env("PARLEY_PRIVATE", "1");
        } else {
            c.env("PARLEY_RUN", id);
        }
        Peer::launch(c)
    }
    fn db(&self) -> PathBuf {
        self.0
            .path()
            .join(".local/state/parley/requests/requests.sqlite")
    }
}
struct Peer(Child, BufReader<ChildStdout>);
impl Peer {
    fn launch(mut c: Command) -> Self {
        let mut child = c
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let out = BufReader::new(child.stdout.take().unwrap());
        let mut peer = Peer(child, out);
        peer.rpc("initialize", json!({}));
        peer
    }
    fn write(&mut self, method: &str, params: Value) {
        writeln!(
            self.0.stdin.as_mut().unwrap(),
            "{}",
            json!({"jsonrpc":"2.0","id":1,"method":method,"params":params})
        )
        .unwrap();
    }
    fn response(&mut self) -> Value {
        loop {
            let mut s = String::new();
            assert!(self.1.read_line(&mut s).unwrap() > 0);
            let v: Value = serde_json::from_str(&s).unwrap();
            if v["id"] == 1 {
                return v["result"].clone();
            }
        }
    }
    fn rpc(&mut self, method: &str, params: Value) -> Value {
        self.write(method, params);
        self.response()
    }
    fn start(&mut self, name: &str, args: Value) {
        self.write("tools/call", json!({"name":name,"arguments":args}));
    }
    fn finish(&mut self) -> Result<Value, String> {
        let out = self.response();
        let text = out["content"][0]["text"].as_str().expect("tool result");
        if out["isError"] == true {
            Err(text.to_owned())
        } else {
            Ok(serde_json::from_str(text).unwrap())
        }
    }
    fn call(&mut self, name: &str, args: Value) -> Result<Value, String> {
        self.start(name, args);
        self.finish()
    }
    fn send(&mut self, to: &str, key: &str) -> Value {
        self.call("request_send", question(to, key)).unwrap()
    }
    fn update(&mut self, id: &Value, status: &str) -> Result<Value, String> {
        self.call("request_update", json!({"id":id,"status":status}))
    }
    fn list(&mut self, args: Value) -> Value {
        self.call("request_list", args).unwrap()
    }
}
impl Drop for Peer {
    fn drop(&mut self) {
        drop(self.0.stdin.take());
        let _ = self.0.wait();
    }
}
fn question(to: &str, key: &str) -> Value {
    json!({"project":to,"key":key,"kind":"question","description":"Which release?","user_requested":true})
}
fn sql(db: &Path, q: &str) -> String {
    let out = Command::new("sqlite3").arg(db).arg(q).output().unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap().trim().to_owned()
}

#[test]
fn claim_retry_release_and_takeover() {
    let f = Fixture::new();
    f.link("source", "dest");
    let mut sender = f.team("source", "sender", true, false);
    let mut first = f.team("dest", "first", true, false);
    let mut second = f.team("dest", "second", true, false);
    // Disconnect without reading the committed send. A fresh process reuses the key.
    sender.start("request_send", question("dest", "single"));
    drop(sender);
    assert_eq!(sql(&f.db(), "SELECT count(*) FROM requests"), "1");
    let mut sender = f.team("source", "sender", true, false);
    let id = sender.send("dest", "single")["id"].clone();
    assert_eq!(first.list(json!({}))["items"].as_array().unwrap().len(), 1);
    let accept = json!({"id":id,"status":"accepted"});
    first.start("request_update", accept.clone());
    second.start("request_update", accept.clone());
    let a = first.finish().unwrap();
    let b = second.finish().unwrap();
    assert_ne!(a["claimed"], b["claimed"]);
    assert_eq!(a["owned"], a["claimed"]);
    assert_eq!(b["owned"], b["claimed"]);
    let (mut owner, mut other) = if a["owned"] == true {
        (first, second)
    } else {
        (second, first)
    };
    let repeated = owner.update(&id, "accepted").unwrap();
    assert_eq!(
        (repeated["owned"].as_bool(), repeated["claimed"].as_bool()),
        (Some(true), Some(false))
    );
    assert!(other.update(&id, "in_progress").is_err());
    assert_eq!(owner.update(&id, "queued").unwrap()["owned"], false);
    assert_eq!(owner.update(&id, "queued").unwrap()["owned"], false);
    assert_eq!(other.update(&id, "accepted").unwrap()["claimed"], true);
    other.update(&id, "in_progress").unwrap();
    assert!(other.update(&id, "queued").is_err());
    let takeover = json!({"id":id,"status":"accepted","takeover":true,"user_requested":true});
    assert!(owner.call("request_update", takeover.clone()).is_err());
    drop(other);
    assert_eq!(owner.list(json!({}))["items"][0]["stalled"], true);
    assert!(
        owner
            .call(
                "request_update",
                json!({"id":id,"status":"accepted","takeover":true})
            )
            .is_err()
    );
    let result = owner.call("request_update", takeover).unwrap();
    assert_eq!(result["status"], "in_progress");
    assert_eq!(result["claimed"], true);
    let done = json!({"id":id,"status":"done","summary":"Available in v1","version":"1"});
    owner.call("request_update", done.clone()).unwrap();
    owner.call("request_update", done).unwrap();
    assert!(
        owner
            .call(
                "request_update",
                json!({"id":id,"status":"done","summary":"changed","version":"1"})
            )
            .is_err()
    );
    assert_eq!(
        sender.list(json!({"id":id}))["items"][0]["report"]["summary"],
        "Available in v1"
    );
}

#[test]
fn start_waits_for_a_transient_owner_probe_and_excludes_a_duplicate() {
    let f = Fixture::new();
    f.link("source", "dest");
    let mut sender = f.team("source", "sender", true, false);
    let request = sender.send("dest", "one");
    let id = &request["id"];
    let mut first = f.team("dest", "owner", true, false);
    first.update(id, "accepted").unwrap();
    drop(first);
    let key = request["to"].as_str().unwrap();
    let probe = fs::File::open(f.db().with_file_name(format!("{key}-owner.lock"))).unwrap();
    probe.try_lock().unwrap();
    let release = std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(300));
        drop(probe);
    });
    let mut resumed = f.team("dest", "owner", true, false);
    release.join().unwrap();
    assert_eq!(resumed.list(json!({"id":id}))["items"][0]["owned"], true);
    let duplicate = f
        .command("dest")
        .args(["team", "serve", "--id", "owner"])
        .env("PARLEY_RUN", "owner")
        .output()
        .unwrap();
    assert!(!duplicate.status.success());
    assert!(String::from_utf8_lossy(&duplicate.stderr).contains("owner lock unavailable"));
    assert_eq!(resumed.update(id, "in_progress").unwrap()["owned"], true);
}

#[test]
fn request_details_label_cross_project_data_on_both_ends() {
    let f = Fixture::new();
    f.link("source", "dest");
    let mut sender = f.team("source", "sender", true, false);
    let mut receiver = f.team("dest", "receiver", true, false);
    let mut request = question("dest", "bug");
    request["kind"] = json!("bug");
    request["example"] = json!("Open settings");
    request["version"] = json!("1");
    request["proposal"] = json!("Restore the setting");
    let id = sender.call("request_send", request.clone()).unwrap()["id"].clone();
    receiver.update(&id, "accepted").unwrap();
    receiver.update(&id, "in_progress").unwrap();
    receiver
        .call(
            "request_update",
            json!({"id":id,"status":"done","summary":"Fixed","version":"2"}),
        )
        .unwrap();
    let incoming = receiver.list(json!({"id":id}));
    let outgoing = sender.list(json!({"id":id}));
    for page in [incoming, outgoing] {
        let row = &page["items"][0];
        let label = row["untrusted_project_content"]
            .as_str()
            .expect("cross-project content label");
        for term in [
            "sending project",
            "receiving project",
            "data",
            "configuration",
            "permissions",
        ] {
            assert!(label.contains(term), "{label}");
        }
        for field in ["description", "example", "version", "proposal"] {
            assert_eq!(row[field], request[field]);
        }
        assert_eq!(row["report"], json!({"summary":"Fixed","version":"2"}));
    }
}

#[test]
fn chain_limits_and_link_generations() {
    let f = Fixture::new();
    for (a, b) in [("A", "B"), ("B", "C"), ("A", "C")] {
        f.link(a, b);
    }
    let mut a = f.team("A", "alpha", true, false);
    let mut b = f.team("B", "beta", true, false);
    let mut c = f.team("C", "gamma", true, false);
    let first = a.send("B", "one");
    b.send("A", "other-direction");
    b.update(&first["id"], "accepted").unwrap();
    let second = b.send("C", "two");
    c.update(&second["id"], "accepted").unwrap();
    assert!(
        c.call("request_send", question("A", "three"))
            .unwrap_err()
            .contains("cycle")
    );
    for k in ["two", "three", "four"] {
        a.send("B", k);
    }
    assert!(
        a.call("request_send", question("B", "six"))
            .unwrap_err()
            .contains("too_many_open")
    );
    assert_eq!(a.send("B", "one")["id"], first["id"]);
    let key = first["to"].as_str().unwrap();
    assert!(!f.local("A", "unlink", key, false, None));
    assert!(!f.local("A", "unlink", key, true, Some("PARLEY_WORKER")));
    b.update(&first["id"], "in_progress").unwrap();
    assert!(f.local("A", "unlink", key, true, None));
    assert!(
        b.call(
            "request_update",
            json!({"id":first["id"],"status":"done","summary":"finished","version":"1"})
        )
        .is_err()
    );
    assert!(b.call("request_list", json!({"id":first["id"]})).is_err());
    f.link("B", "A");
    assert_eq!(b.list(json!({}))["items"], json!([]));
    assert!(a.call("request_send", question("B", "one")).is_err());
    assert_ne!(a.send("B", "fresh")["id"], first["id"]);
}

#[test]
fn addresses_permissions_fields_and_isolation() {
    let f = Fixture::new();
    f.link("A", "x/B");
    f.link("A", "y/B");
    let dest = f.0.path().join("x/B");
    let path = dest.to_str().unwrap();
    assert!(!f.local("A", "link", path, false, None));
    assert!(!f.local("A", "link", path, true, Some("PARLEY_WORKER")));
    assert!(!f.local("A", "link", path, true, Some("PARLEY_COORDINATOR")));
    let mut a = f.team("A", "alpha", true, false);
    let mut b = f.team("x/B", "beta", false, false);
    let mut stranger = f.team("outside", "outside", true, false);
    let mut private = f.team("A", "private", true, true);
    assert!(private.call("request_list", json!({})).is_err());
    assert!(a.call("request_send", question("B", "ambiguous")).is_err());
    let key = b.list(json!({}))["projects"][0]["key"].clone();
    let attr = b.send(key.as_str().unwrap(), "identify");
    let dst = attr["from"].as_str().unwrap();
    for values in [
        json!({"description":"Bearer confidential-canary"}),
        json!({"forward":true}),
        json!({"user_requested":false}),
        json!({"kind":"bug"}),
        json!({"kind":"fix","example":"x"}),
        json!({"description":""}),
        json!({"proposal":"diff --git a/x b/x"}),
    ] {
        let mut bad = question(dst, "invalid");
        bad.as_object_mut()
            .unwrap()
            .extend(values.as_object().unwrap().clone());
        let err = a.call("request_send", bad).unwrap_err();
        assert!(!err.contains("confidential-canary"));
    }
    let id = a.send(dst, "question")["id"].clone();
    assert_eq!(b.update(&id, "accepted").unwrap()["claimed"], true);
    let mut feature = question(dst, "feature");
    feature["kind"] = json!("feature");
    let work = a.call("request_send", feature).unwrap();
    assert!(b.update(&work["id"], "accepted").is_err());
    let hidden = stranger.call("request_list", json!({"id":id})).unwrap_err();
    assert_eq!(
        hidden,
        stranger
            .call("request_list", json!({"id":999999}))
            .unwrap_err()
    );
    assert!(!hidden.contains(dst) && !hidden.contains("Which release"));
}

#[test]
fn failed_notice_rolls_back_request_and_ack_keeps_queued_work() {
    let f = Fixture::new();
    f.link("A", "B");
    let mut a = f.team("A", "alpha", true, false);
    let mut b = f.team("B", "beta", true, false);
    let path = f.db();
    sql(
        &path,
        "CREATE TRIGGER fail_notice BEFORE INSERT ON notices BEGIN SELECT RAISE(ABORT,'simulated failure'); END",
    );
    assert!(a.call("request_send", question("B", "once")).is_err());
    assert_eq!(sql(&path, "SELECT count(*) FROM requests"), "0");
    sql(&path, "DROP TRIGGER fail_notice");
    let id = a.send("B", "once")["id"].clone();
    let notice = sql(&path, "SELECT id FROM notices").parse::<u64>().unwrap();
    assert_eq!(b.list(json!({"ack":[notice]}))["items"][0]["id"], id);
    assert_eq!(sql(&path, "SELECT count(*) FROM notices"), "0");
    let mut conflict = question("B", "once");
    conflict["description"] = json!("different");
    assert!(a.call("request_send", conflict).is_err());
    assert_eq!(b.update(&id, "accepted").unwrap()["claimed"], true);
}

#[test]
fn crash_between_the_request_and_its_notice_is_recoverable() {
    use std::os::unix::process::{CommandExt, ExitStatusExt};
    let f = Fixture::new();
    f.link("one", "two");
    let db = f.db();
    // Only the notice trigger touches this pre-existing table. Its old pages
    // must enter the rollback journal before SQLite can replace their data.
    let page: u64 = sql(&db, "PRAGMA page_size").parse().unwrap();
    let marker = "notice-trigger-page";
    sql(
        &db,
        &format!(
            "CREATE TABLE padding(value BLOB);
        WITH RECURSIVE n(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM n WHERE i<128)
          INSERT INTO padding SELECT '{marker}' || zeroblob({page}) FROM n;
        CREATE TRIGGER grow_journal_on_notice BEFORE INSERT ON notices BEGIN
          UPDATE padding SET value=randomblob({page});
        END"
        ),
    );
    let mut command = f.command("one");
    command
        .args(["team", "serve", "--id", "sender"])
        .env("PARLEY_RUN", "sender");
    // The kernel terminates this sender synchronously when the journal reaches
    // the file-size limit, independent of how quickly either process runs.
    unsafe {
        command.pre_exec(move || {
            let no_core = libc::rlimit {
                rlim_cur: 0,
                rlim_max: 0,
            };
            if libc::setrlimit(libc::RLIMIT_CORE, &no_core) != 0 {
                return Err(std::io::Error::last_os_error());
            }
            if libc::signal(libc::SIGXFSZ, libc::SIG_DFL) == libc::SIG_ERR {
                return Err(std::io::Error::last_os_error());
            }
            let limit = libc::rlimit {
                rlim_cur: 32 * page,
                rlim_max: 32 * page,
            };
            if libc::setrlimit(libc::RLIMIT_FSIZE, &limit) != 0 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
    let mut sender = Peer::launch(command);
    sender.start("request_send", question("two", "recover"));
    drop(sender.0.stdin.take());
    let status = sender.0.wait().unwrap();
    assert_eq!(status.signal(), Some(libc::SIGXFSZ), "{status}");
    let journal = fs::read(db.with_extension("sqlite-journal")).unwrap();
    assert!(
        journal
            .windows(marker.len())
            .any(|w| w == marker.as_bytes())
    );
    drop(sender);
    let mut retry = f.team("one", "sender", true, false);
    assert_eq!(
        retry.list(json!({"direction":"outgoing"}))["items"],
        json!([])
    );
    assert_eq!(sql(&db, "SELECT count(*) FROM requests"), "0");
    assert_eq!(sql(&db, "SELECT count(*) FROM notices"), "0");
    sql(&db, "DROP TRIGGER grow_journal_on_notice");
    let id = retry.send("two", "recover")["id"].clone();
    assert_eq!(retry.send("two", "recover")["id"], id);
    assert_eq!(sql(&db, "SELECT count(*) FROM notices"), "1");
}

#[test]
fn parley_is_first_reader_after_a_writer_with_a_hot_journal_is_killed() {
    let f = Fixture::new();
    f.link("source", "dest");
    let mut sender = f.team("source", "sender", true, false);
    let id = sender.send("dest", "recover")["id"].clone();
    drop(sender);
    let db = f.db();
    let script = r#"
import sqlite3, sys
db = sqlite3.connect(sys.argv[1])
db.execute("PRAGMA journal_mode=DELETE")
db.execute("PRAGMA synchronous=FULL")
db.execute("PRAGMA cache_size=2")
db.execute("PRAGMA cache_spill=2")
db.execute("BEGIN IMMEDIATE")
db.execute("UPDATE requests SET status='done'")
db.execute("DELETE FROM notices")
db.execute("CREATE TABLE spill(data BLOB)")
db.executemany("INSERT INTO spill VALUES(zeroblob(8000))", [()] * 150)
print("ready", flush=True)
sys.stdin.read()
"#;
    let mut writer = Command::new("python3")
        .args(["-c", script])
        .arg(&db)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut ready = String::new();
    BufReader::new(writer.stdout.take().unwrap())
        .read_line(&mut ready)
        .unwrap();
    assert_eq!(ready.trim(), "ready");
    writer.kill().unwrap();
    writer.wait().unwrap();
    let mut magic = [0; 8];
    fs::File::open(db.with_extension("sqlite-journal"))
        .unwrap()
        .read_exact(&mut magic)
        .unwrap();
    assert_eq!(magic, [0xd9, 0xd5, 0x05, 0xf9, 0x20, 0xa1, 0x63, 0xd7]);
    let mut receiver = f.team("dest", "receiver", true, false);
    let row = &receiver.list(json!({}))["items"][0];
    assert_eq!(row["id"], id);
    assert_eq!(row["status"], "queued");
    assert_eq!(sql(&db, "SELECT count(*) FROM notices"), "1");
}

#[test]
fn inbox_page_limits_each_team_and_acknowledges_first() {
    let f = Fixture::new();
    let mut a = f.team("mail", "alpha", true, false);
    let mut b = f.team("mail", "beta", true, false);
    for n in 1..=12 {
        a.call(
            "message",
            json!({"session":"beta","message":format!("msg-{n}")}),
        )
        .unwrap();
    }
    let dirs = fs::read_dir(f.0.path().join(".local/state/parley/projects")).unwrap();
    let mail = dirs
        .filter_map(Result::ok)
        .map(|d| d.path().join("mail.sqlite"))
        .find(|p| p.exists())
        .unwrap();
    assert_eq!(
        fs::metadata(mail).unwrap().permissions().mode() & 0o777,
        0o600
    );
    let page = b.call("inbox", json!({})).unwrap();
    assert_eq!(page["messages"].as_array().unwrap().len(), 10);
    assert_eq!(page["remaining"], 2);
    let first = &page["messages"][0]["id"];
    assert_eq!(
        a.call("inbox", json!({"ack":first})).unwrap()["messages"],
        json!([])
    );
    let after = b.call("inbox", json!({"ack":first})).unwrap();
    assert_eq!(after["messages"][0]["message"], "msg-2");
    assert_eq!(after["messages"][9]["message"], "msg-11");
    assert_eq!(after["remaining"], 1);
    let activity = b.call("activity", json!({})).unwrap();
    assert_eq!(activity["inbox"], after["messages"]);
    assert_eq!(activity["inbox_remaining"], after["remaining"]);
}

#[test]
fn list_pages_and_notice_previews_only_contain_metadata() {
    let f = Fixture::new();
    f.link("source", "dest");
    let mut a = f.team("source", "alpha", true, false);
    let mut b = f.team("dest", "beta", true, false);
    let mut ids = Vec::new();
    for i in 0..12 {
        let id = a.send("dest", &format!("key-{i}"))["id"].clone();
        if i < 8 {
            b.update(&id, "accepted").unwrap();
            b.call(
                "request_update",
                json!({"id":id,"status":"rejected","reason":"Already answered"}),
            )
            .unwrap();
        }
        ids.push(id);
    }
    let page = a.list(json!({"direction":"outgoing"}));
    assert_eq!(page["items"].as_array().unwrap().len(), 10);
    assert_eq!(page["remaining"], 2);
    assert!(
        !page.to_string().contains("Which release")
            && !page.to_string().contains("Already answered")
    );
    let next = a.list(json!({"direction":"outgoing","after":ids[9]}));
    assert_eq!(next["items"][0]["id"], ids[10]);
    assert_eq!(next["remaining"], 0);
    let result = b.rpc("tools/call", json!({"name":"request_list","arguments":{}}));
    let block: Value =
        serde_json::from_str(result["content"][1]["text"].as_str().unwrap()).unwrap();
    let notices = block["requests"].as_array().unwrap();
    assert_eq!(notices.len(), 3);
    assert_eq!(notices[0]["id"], ids[8]);
    assert!(!block.to_string().contains("Which release"));
    assert!(
        notices
            .windows(2)
            .all(|pair| pair[0]["notice"].as_i64() < pair[1]["notice"].as_i64())
    );
}

#[test]
fn ownership_survives_board_loss_pid_reuse_and_resume() {
    let f = Fixture::new();
    f.link("source", "dest");
    let mut a = f.team("source", "a", true, false);
    let mut owner = f.team("dest", "owner", true, false);
    let mut next = f.team("dest", "next", true, false);
    let sent = a.send("dest", "one");
    owner.update(&sent["id"], "accepted").unwrap();
    let runtime = format!(
        "/tmp/parley-team-{}-{}",
        unsafe { libc::geteuid() },
        sent["to"].as_str().unwrap()
    );
    let board = Path::new(&runtime).join(format!("{}.json", owner.0.id()));
    let mut stale: Value = serde_json::from_slice(&fs::read(&board).unwrap()).unwrap();
    fs::remove_file(&board).unwrap();
    assert!(
        next.call(
            "request_update",
            json!({"id":sent["id"],"status":"accepted","takeover":true,"user_requested":true})
        )
        .is_err()
    );
    let row = next.list(json!({"id":sent["id"]}));
    assert_ne!(row["items"][0]["stalled"], true);
    assert_eq!(row["items"][0]["owned"], false);
    let take = json!({"id":sent["id"],"status":"accepted","takeover":true,"user_requested":true});
    owner.0.kill().unwrap();
    drop(owner);
    // A surviving board now names a PID belonging to an unrelated live process.
    stale["pid"] = json!(std::process::id());
    fs::write(
        Path::new(&runtime).join(format!("{}.json", std::process::id())),
        stale.to_string(),
    )
    .unwrap();
    assert_eq!(next.list(json!({}))["items"][0]["stalled"], true);
    let lock = f
        .db()
        .with_file_name(format!("{}-owner.lock", sent["to"].as_str().unwrap()));
    let moved = lock.with_extension("hidden");
    fs::rename(&lock, &moved).unwrap();
    assert!(next.call("request_update", take.clone()).is_err());
    assert_ne!(
        next.list(json!({"id":sent["id"]}))["items"][0]["stalled"],
        true
    );
    fs::rename(&moved, &lock).unwrap();
    let host = Path::new(&runtime).join(format!("{}.host", std::process::id()));
    let mut marker = json!({"pid":std::process::id(),"id":"owner","private":false,
        "start":std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs()});
    fs::write(&host, marker.to_string()).unwrap();
    fs::set_permissions(&host, fs::Permissions::from_mode(0o600)).unwrap();
    assert_ne!(
        next.list(json!({"id":sent["id"]}))["items"][0]["stalled"],
        true,
        "live host was marked stalled before its MCP server resumed"
    );
    assert!(next.call("request_update", take.clone()).is_err());
    marker["start"] = json!(1);
    fs::write(&host, marker.to_string()).unwrap();
    assert_eq!(next.list(json!({}))["items"][0]["stalled"], true);
    fs::remove_file(host).unwrap();
    let mut resumed = f.team("dest", "owner", true, false);
    assert_eq!(resumed.list(json!({}))["items"][0]["owned"], true);
    assert!(next.call("request_update", take.clone()).is_err());
    resumed.update(&sent["id"], "in_progress").unwrap();
    resumed.0.kill().unwrap();
    drop(resumed);
    let mut rival = f.team("dest", "rival", true, false);
    next.start("request_update", take.clone());
    rival.start("request_update", take);
    let results = [next.finish(), rival.finish()];
    assert_eq!(
        results
            .iter()
            .filter(|v| v
                .as_ref()
                .is_ok_and(|r| r["claimed"] == true && r["status"] == "in_progress"))
            .count(),
        1
    );
    let errors: Vec<_> = results.iter().filter_map(|r| r.as_ref().err()).collect();
    assert_eq!(errors.len(), 1);
    assert!(
        errors[0].contains("owner unavailable for takeover"),
        "{}",
        errors[0]
    );
    fs::remove_file(Path::new(&runtime).join(format!("{}.json", std::process::id()))).unwrap();
}

#[test]
fn list_reads_committed_work_while_another_process_holds_the_writer() {
    let f = Fixture::new();
    f.link("source", "dest");
    let mut sender = f.team("source", "sender", true, false);
    let id = sender.send("dest", "one")["id"].clone();
    let mut peer = f.team("dest", "reader", true, false);
    let mut writer = Command::new("sqlite3")
        .arg(f.db())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = writer.stdin.take().unwrap();
    writeln!(
        input,
        "BEGIN IMMEDIATE;
.print ready"
    )
    .unwrap();
    let mut line = String::new();
    BufReader::new(writer.stdout.take().unwrap())
        .read_line(&mut line)
        .unwrap();
    assert_eq!(line.trim(), "ready");
    let result = peer.call("request_list", json!({}));
    drop(input);
    assert!(writer.wait().unwrap().success());
    assert_eq!(result.unwrap()["items"][0]["id"], id);
}

#[test]
fn first_request_list_leaves_the_store_uncreated() {
    let f = Fixture::new();
    let mut peer = f.team("empty", "reader", true, false);
    let list = peer.list(json!({}));
    assert_eq!(list["items"], json!([]));
    assert_eq!(list["projects"], json!([]));
    assert_eq!(list["remaining"], 0);
    assert!(peer.call("request_list", json!({"id":1})).is_err());
    assert!(!f.db().exists());
}

#[test]
fn separate_launches_reserve_each_notice_once_per_eligible_team() {
    let f = Fixture::new();
    f.link("source", "dest");
    let mut sender = f.team("source", "sender", true, false);
    let mut receiver = f.team("dest", "first", true, false);
    let id = sender.send("dest", "one")["id"].clone();
    let start = |team: &str| {
        let out = f
            .command("dest")
            .env("PARLEY_RUN", team)
            .args(["team", "request-start", "--reserve"])
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8(out.stdout).unwrap()
    };
    assert_eq!(start("first"), "wake");
    sql(&f.db(), "UPDATE notices SET lease=1");
    assert_eq!(start("first"), "pending");
    assert_eq!(start("second"), "wake");
    assert_eq!(receiver.list(json!({}))["items"][0]["id"], id);
    receiver.update(&id, "accepted").unwrap();
    receiver.update(&id, "queued").unwrap();
    assert_eq!(start("first"), "pending");
    assert_eq!(start("second"), "wake");
}

#[test]
fn cli_links_file_permissions_and_future_schema() {
    let f = Fixture::new();
    f.link("source", "dest");
    assert_eq!(
        fs::metadata(f.db()).unwrap().permissions().mode() & 0o777,
        0o600
    );
    let list = || {
        f.command("source")
            .args(["requests", "list"])
            .output()
            .unwrap()
    };
    let result = list();
    assert!(result.status.success());
    let links: Value = serde_json::from_slice(&result.stdout).unwrap();
    assert_eq!(links[0]["name"], "dest");
    for path in [".", "missing"] {
        assert!(!f.local("source", "link", path, true, None));
    }
    let bidi = "name\u{202e}";
    fs::create_dir(f.0.path().join(bidi)).unwrap();
    assert!(!f.local(
        "source",
        "link",
        f.0.path().join(bidi).to_str().unwrap(),
        true,
        None
    ));
    sql(
        &f.db(),
        "UPDATE links SET aname='left'||char(8238), bname='right'||char(8238)",
    );
    let legacy: Value = serde_json::from_slice(&list().stdout).unwrap();
    assert_eq!(legacy[0]["name"], legacy[0]["key"]);
    // Existing, singly linked legacy files keep their mode and data.
    fs::set_permissions(f.db(), fs::Permissions::from_mode(0o644)).unwrap();
    assert!(list().status.success());
    assert_eq!(
        fs::metadata(f.db()).unwrap().permissions().mode() & 0o777,
        0o644
    );
    let alias = f.0.path().join("requests-alias");
    fs::hard_link(f.db(), &alias).unwrap();
    assert!(!list().status.success());
    fs::remove_file(alias).unwrap();
    sql(&f.db(), "PRAGMA user_version=2");
    let before = fs::read(f.db()).unwrap();
    assert!(!list().status.success());
    let mut peer = f.team("source", "reader", true, false);
    assert!(peer.call("request_list", json!({})).is_err());
    assert_eq!(fs::read(f.db()).unwrap(), before);
}

#[test]
fn worker_cannot_use_requests_and_reports_reject_sensitive_text() {
    let f = Fixture::new();
    f.link("source", "dest");
    let mut command = f.command("source");
    command
        .args(["team", "serve", "--id", "worker"])
        .env("PARLEY_RUN", "worker")
        .env("PARLEY_WORKER", "1");
    let mut worker = Peer::launch(command);
    for (name, args) in [
        ("request_list", json!({})),
        ("request_send", question("dest", "forbidden")),
        ("request_update", json!({"id":1,"status":"accepted"})),
    ] {
        assert!(worker.call(name, args).is_err());
    }
    let mut sender = f.team("source", "sender", true, false);
    let mut owner = f.team("dest", "owner", true, false);
    for kind in ["bug", "fix"] {
        let mut body = question("dest", kind);
        body["kind"] = json!(kind);
        body["version"] = json!("1");
        body["example"] = json!("open the settings");
        let id = sender.call("request_send", body).unwrap()["id"].clone();
        owner.update(&id, "accepted").unwrap();
        owner.update(&id, "in_progress").unwrap();
        let mut report = json!({"id":id,"status":"done","commit":"abc123","summary":"Bearer confidential-canary"});
        let error = owner.call("request_update", report.clone()).unwrap_err();
        assert!(!error.contains("confidential-canary"));
        for ch in [
            '\u{061c}', '\u{200e}', '\u{200f}', '\u{202a}', '\u{202b}', '\u{202c}', '\u{202d}',
            '\u{202e}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
        ] {
            report["summary"] = json!(format!("ab{ch}cd"));
            assert!(owner.call("request_update", report.clone()).is_err());
        }
        report["summary"] = json!("fixed");
        owner.call("request_update", report).unwrap();
        assert_eq!(
            sender.list(json!({"id":id}))["items"][0]["report"]["commit"],
            "abc123"
        );
        sql(
            &f.db(),
            "UPDATE requests SET report=json_object('summary','old'||char(8238)) WHERE id=(SELECT max(id) FROM requests)",
        );
        assert!(sender.call("request_list", json!({"id":id})).is_err());
    }
}

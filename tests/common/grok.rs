//! Offline Grok CLI and a bounded stdio team, shared by the integration tests.
use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Write};
use std::os::unix::{fs::PermissionsExt, process::CommandExt};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::time::{Duration, Instant};
use std::{fs, thread};

pub fn install(root: &Path) {
    let path = root.join("grok");
    fs::write(&path, r#"#!/bin/sh
set -eu
case "$*" in
    --version) if test -f "$HOME/legacy"; then echo 'grok 1.0.0'; exit; fi; echo 'grok 2.0.31 [unified]'; exit ;;
    models)
        echo models >> "$HOME/models.calls"
        if test -f "$HOME/hanging"; then exec /bin/sleep 30; fi
        if test -f "$HOME/logged-out"; then
            printf 'You are not authenticated.\n\nDefault model: default\n\nAvailable models:\n  * default (default)\n'
            exit
        fi
        printf 'You are logged in with cursor.com.\n\nDefault model: grok-4.7\n\nAvailable models:\n'
        printf '  - default\n  * grok-4.7 (default)\n  - experimental\n'
        exit ;;
    'usage --json')
        if test -f "$HOME/logged-out"; then echo 'Not logged in' >&2; exit 1; fi
        echo "${GROK_HOME:-default}" >> "$HOME/usage.calls"
        echo '{"status":"ok","period":null,"usedPercent":12.5,"resetsAt":"2100-01-01T00:00:00Z","accountId":"PRIVATE"}'
        exit ;;
esac
if test "${PARLEY_GROK_MANAGER:-}" = 1; then
    printf '%s\n' "$@" > "$HOME/window.args"
    if test -f "$HOME/logged-out"; then echo 'Not logged in' >&2; exit 1; fi
    exec "$GROK_FIXTURE" --exact "$GROK_CASE" --nocapture
fi
test "$PARLEY_WORKER" = 1
test -z "${PARLEY_HOOK_ACCESS+x}${PARLEY_HOOK_OPTIONS+x}${PARLEY_GROK_MANAGER+x}"
if test -n "${FIXTURE_PARLEY:-}"; then
    /bin/sh "$HOME/.grok/personal-hook"
    for tool in parley_team__list search_tool use_tool; do
        printf '{"hook_event_name":"PreToolUse","tool_name":"%s","tool_input":{"tool_name":"parley_team__list"}}\n' "$tool" |
            "$FIXTURE_PARLEY" team hook grok >> "$HOME/hook-output"
        if "$FIXTURE_PARLEY" team serve --coordinator grok </dev/null 2>"$HOME/blocked"; then exit 42; fi
        /usr/bin/grep -q 'workers cannot start' "$HOME/blocked"
    done
fi
printf '%s\n' "$@" > "$HOME/grok.args"
/bin/cat > "$HOME/grok.in"
id=
resume=
folders=
sandbox=
mode=
edit=
mcp=1
# The real program stops at these arguments before any request.
while test "$#" -gt 0; do
    case "$1" in
        -r|-s) test -z "$id"; if test "$1" = -r; then resume=1; fi; shift; id="$1" ;;
        --add-dir) shift; folders=1 ;;
        --sandbox) shift; sandbox="$1" ;;
        --permission-mode) shift; mode="$1" ;;
        --deny|--allow)
            case "$1$2" in '--allowEdit(./**)') edit="${edit:-1}" ;; --denyEdit|--denyWrite) edit=no ;; '--denyMCPTool(*)'|'--denymcp__*') mcp= ;; esac
            shift
            case "$1" in
                Skill*|SlashCommand*|NotebookEdit*|Agent\(*|Task\(*|mcp__*\(*|*,*)
                    echo "Error: $1" >&2; exit 1 ;;
            esac ;;
        -m) shift; test "$1" = grok-4.7 ;;
        --effort) exit 41 ;;
    esac
    shift
done
test -n "$id"
if test -n "$folders$resume" && test "$folders" = "$resume"; then exit 2; fi
case "$folders$sandbox" in 1|1off|1disabled) ;; 1*) exit 1 ;; esac
echo "$id" >> "$HOME/turns"
stop=end_turn
case "$(/bin/cat "$HOME/grok.in")" in
    *GATED*)
        n=0
        while ! test -f "$HOME/release"; do
            n=$((n+1)); test "$n" -lt 400 || exit 44
            /bin/sleep 0.05
        done ;;
    # A list of built-in tools leaves the servers of the user on.
    *USE_MCP*) test -z "$mcp" || echo ok > "$HOME/mcp-called" ;;
    *WRITE*)
        # Without a window acceptEdits refuses an edit that no rule allows.
        case "$mode$edit" in
            auto|auto1|bypassPermissions|bypassPermissions1|acceptEdits1) echo ok > "$HOME/written" ;;
            *) echo '{"type":"tool_call_update","toolCallId":"a","toolName":"write","status":"failed","rawOutput":{"rejected":true}}'; stop=cancelled ;;
        esac ;;
    *BADOPTIONS*) echo "PRIVATE" >&2; exit 2 ;;
    *MISMATCH*) id=00000000-0000-4000-8000-000000000000 ;;
    *DENIED*) echo '{"type":"tool_call_update","toolCallId":"a","toolName":"write","status":"failed","rawOutput":{"rejected":true}}'; stop=cancelled ;;
    *PARTIAL*) stop=max_tokens ;;
    *ERROR*) echo '{"type":"error","message":"quota exceeded PRIVATE"}' ;;
esac
echo '{"type":"thought","data":"PRIVATE"}'
echo '{"type":"text","data":"ok"}'
printf '{"type":"end","sessionId":"%s","stopReason":"%s","usage":{"input_tokens":11,"output_tokens":2}}\n' "$id" "$stop"
"#).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
}

pub fn command(root: &Path) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_parley"));
    cmd.env_clear()
        .envs(crate::common::env(root))
        .env("PATH", root)
        .current_dir(root);
    cmd
}

pub struct Server {
    child: Child,
    replies: Receiver<String>,
    reader: Option<thread::JoinHandle<()>>,
}

impl Server {
    pub fn start(cmd: &mut Command) -> Self {
        let mut child = cmd
            .process_group(0)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let out = BufReader::new(child.stdout.take().unwrap());
        let (tx, replies) = mpsc::channel();
        let reader = thread::spawn(move || {
            for line in out.lines().map_while(Result::ok) {
                if tx.send(line).is_err() {
                    break;
                }
            }
        });
        Self {
            child,
            replies,
            reader: Some(reader),
        }
    }

    pub fn new(root: &Path) -> Self {
        install(root);
        let mut s = Self::start(command(root).args(["team", "serve"]));
        assert_eq!(s.call("models", json!({}))["grok"]["available"], true);
        s
    }

    pub fn result(&mut self, name: &str, args: Value) -> Value {
        let request = json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":name,"arguments":args}});
        writeln!(self.child.stdin.as_mut().unwrap(), "{request}").unwrap();
        let line = self.replies.recv_timeout(Duration::from_secs(12)).unwrap();
        let mut reply: Value = serde_json::from_str(&line).unwrap();
        assert_eq!(reply["id"], 1, "{reply}");
        reply["result"].take()
    }

    pub fn call(&mut self, name: &str, mut args: Value) -> Value {
        for _ in 0..4 {
            let r = self.result(name, args.clone());
            assert_eq!(r["isError"], false, "{r}");
            let block = |i: usize| {
                serde_json::from_str::<Value>(r["content"][i]["text"].as_str().unwrap()).unwrap()
            };
            let response = block(0);
            if name != "wait" || response["interrupted"] != true {
                return response;
            }
            args["ack"] = block(1)["events"]
                .as_array()
                .unwrap()
                .iter()
                .map(|e| e["id"].clone())
                .collect();
        }
        panic!("wait repeatedly interrupted")
    }

    pub fn reject(&mut self, name: &str, args: Value) {
        let r = self.result(name, args);
        assert_eq!(r["isError"], true, "{r}");
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        drop(self.child.stdin.take());
        let status = finish_group(&mut self.child, Duration::from_secs(4));
        let _ = self.reader.take().unwrap().join();
        if !thread::panicking() {
            assert!(status.success());
        }
    }
}

/// Keep the leader unreaped until its group has been cleaned up, including on timeout.
pub fn finish_group(child: &mut Child, timeout: Duration) -> std::process::ExitStatus {
    let start = Instant::now();
    let pid = child.id();
    while start.elapsed() < timeout {
        let mut info = unsafe { std::mem::zeroed::<libc::siginfo_t>() };
        let rc = unsafe {
            libc::waitid(
                libc::P_PID,
                pid as libc::id_t,
                &mut info,
                libc::WEXITED | libc::WNOHANG | libc::WNOWAIT,
            )
        };
        if rc == -1 && std::io::Error::last_os_error().raw_os_error() == Some(libc::ECHILD) {
            return child.wait().unwrap();
        }
        if rc == 0 && unsafe { info.si_pid() } != 0 {
            break;
        }
        thread::sleep(Duration::from_millis(10));
    }
    unsafe {
        libc::kill(-(pid as i32), libc::SIGKILL);
    }
    child.wait().unwrap()
}

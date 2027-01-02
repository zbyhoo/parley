//! Per-launch coordinator hooks. Worker transcripts come from the existing
//! stream parser; never register a hook in the user's global configuration.
use super::route::grok as grok_route;
use super::{config, grok, journal, mcp, memory, monitor, project, quota, session, wake};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::io::{Read, Write};
use std::os::unix::fs::{FileExt, MetadataExt, OpenOptionsExt};
use std::process::Command;
use std::time::{Duration, Instant};

const SESSION: &str = "PARLEY_HOOK_SESSION";
const BINDING: &str = "PARLEY_HOOK_BINDING";
const FALLBACK_EXE: &str = "PARLEY_HOOK_EXE";
const UNBOUND: &[u8] = b"parley-codex-v1\n";

fn enforces_rules(event: &str) -> bool {
    matches!(event, "SessionStart" | "UserPromptSubmit" | "PreToolUse")
}

/// The reply that keeps the manager's turn open. Claude Code shows a `block`
/// decision as a failed hook, so it gets the non-error form.
fn keep_working(host: &str) -> Value {
    let reason = super::route::CONTINUE_REASON;
    if host == "claude" {
        json!({"hookSpecificOutput":{"hookEventName":"Stop","additionalContext":reason}})
    } else {
        json!({"decision":"block","reason":reason})
    }
}

/// Build the `/bin/sh` hook command for one event.
///
/// Ordinary (non-symlink) installs keep the exact `exec '<path>' ...` command.
/// Symlink installs (such as Homebrew) prefer `$PARLEY_HOOK_EXE` (the canonical
/// path of the binary that launched this session, avoiding any unlink race
/// during `brew upgrade` and keeping hooks on the same version as the running
/// server), and fall back to the stable symlink only when the canonical binary
/// is gone (e.g. after `brew cleanup`). The command string stays free of
/// version numbers so Codex does not re-prompt on future upgrades. When neither
/// binary exists, enforcing hooks fail loudly with exit 2 (blocking) while
/// observational hooks exit 0.
fn hook_command(exe: &super::ExePaths, host: &str, mode: &str, event: &str) -> Result<String> {
    let stable = super::sh_quote(&exe.stable)?;
    if exe.canonical.is_none() {
        return Ok(format!("exec {stable} team hook {host}{mode}"));
    }
    let missing = if enforces_rules(event) {
        "; else echo 'parley: executable not found' >&2; exit 2"
    } else {
        ""
    };
    Ok(format!(
        "if [ -n \"${FALLBACK_EXE}\" ] && [ -x \"${FALLBACK_EXE}\" ]; then exec \"${FALLBACK_EXE}\" team hook {host}{mode}; elif [ -x {stable} ]; then exec {stable} team hook {host}{mode}{missing}; fi"
    ))
}

// Keep hook commands stable across launches (Codex trusts the command).
// Claude and resume have a known native ID. New Codex chats get theirs
// from the first hook, not from the launcher or the name of a slash command.
pub(super) fn bind(cmd: &mut Command, native: Option<&str>) -> Result<()> {
    cmd.env_remove(SESSION).env_remove(BINDING);
    if let Some(id) = native {
        cmd.env(SESSION, id);
    } else {
        let dir = monitor::directory()?;
        let path = dir.join(format!("{}.binding", std::process::id()));
        let mut file = tempfile::NamedTempFile::new_in(&dir)?;
        file.write_all(UNBOUND)?;
        file.persist(&path)?;
        cmd.env(BINDING, path);
    }
    Ok(())
}

fn same_session(host: &str, native: &str, event: &str) -> Result<bool> {
    if host == "pi" {
        return Ok(true);
    }
    if let Ok(expected) = std::env::var(SESSION) {
        return Ok(expected == native);
    }
    let Some(path) = std::env::var_os(BINDING) else {
        // Hooks already installed by an older running launcher.
        return Ok(true);
    };
    // A runtime marker like PID.host, outside project memory. Only store a
    // fingerprint, even for private launches. Never rebind on a missing file.
    let mut file = std::fs::OpenOptions::new()
        .read(true)
        .append(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(&path)?;
    let meta = file.metadata()?;
    ensure!(
        meta.is_file()
            && meta.nlink() == 1
            && meta.uid() == unsafe { libc::geteuid() }
            && meta.mode() & 0o077 == 0,
        "unsafe session marker"
    );
    let mut hash = DefaultHasher::new();
    (&path, native).hash(&mut hash);
    let fingerprint = hash.finish().to_le_bytes();
    // The fingerprint is appended once. Readers of a complete binding
    // need no lock, even while the first writer still has the file open.
    let deadline = Instant::now() + Duration::from_millis(150);
    let mut locked = false;
    loop {
        let mut buf = [0; UNBOUND.len() + 9];
        let n = file.read_at(&mut buf, 0)?;
        let marker = &buf[..n];
        let suffix = marker
            .strip_prefix(UNBOUND)
            .context("invalid session marker")?;
        if suffix.len() == fingerprint.len() {
            return Ok(suffix == fingerprint);
        }
        ensure!(suffix.is_empty(), "incomplete session marker");
        if locked {
            file.write_all(&fingerprint)?;
            return Ok(true);
        }
        if matches!(event, "SessionStart" | "UserPromptSubmit") {
            match file.try_lock() {
                Ok(()) => {
                    locked = true;
                    continue; // recheck under the lock
                }
                Err(std::fs::TryLockError::WouldBlock) => {}
                Err(std::fs::TryLockError::Error(e)) => return Err(e.into()),
            }
        }
        ensure!(Instant::now() < deadline, "session binding unavailable");
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn changed_session(host: &str, event: &str, private: bool) {
    let mode = if private { " --private" } else { "" };
    let fresh = if host == "claude" { "/clear" } else { "/new" };
    let message = format!(
        "Parley · Zespół jest przypisany do poprzedniej rozmowy. Wpisz {fresh}, żeby zacząć tu z nowym zespołem, albo otwórz nowe okno przez `parley {host}{mode}`. Poprzedni zespół wznowisz przez `parley resume ID` po sprawdzeniu ID w `parley sessions`."
    );
    match event {
        "SessionStart" => emit(
            event,
            &format!("{} {message}", wake::PREVIOUS),
            Some(&message),
        ),
        "UserPromptSubmit" | "PreToolUse" => {
            // Both native CLIs treat exit 2 with stderr as a blocking hook.
            eprintln!("{message}");
            std::process::exit(2);
        }
        _ => {}
    }
}

pub fn attach(
    cmd: &mut Command,
    host: &str,
    id: &str,
    private: bool,
    claude_version: Option<[u32; 3]>,
) -> Result<()> {
    if !private {
        cmd.env("PARLEY_RUN", id)
            .env("PARLEY_PROJECT", std::env::current_dir()?);
    }
    if host == "pi" {
        return Ok(());
    }
    let exe = super::exe_paths()?;
    if let Some(canonical) = &exe.canonical {
        cmd.env(FALLBACK_EXE, canonical);
    } else {
        cmd.env_remove(FALLBACK_EXE);
    }
    // The hooks of Grok are in its profile.
    if host == "grok" {
        return Ok(());
    }
    let mode = if private { " --role-only" } else { "" };
    let mut hooks = json!({});
    let rewake = host == "claude"
        && cmd
            .get_envs()
            .any(|(key, value)| key == "PARLEY_WAKE" && value.is_some());
    // PreToolUse reports a mode changed in the middle of a turn, also to
    // private teams. A private hook exits before it touches project data.
    let mut events = vec!["SessionStart", "UserPromptSubmit", "PreToolUse"];
    if !private {
        events.push("PostToolUse");
    }
    events.push("Stop");
    if host == "claude" {
        events.push("SessionEnd");
        // Event support predates safe asyncRewake. Unknown names can
        // invalidate the entire hook configuration in older clients.
        if claude_version >= Some([2, 1, 78]) {
            events.push("StopFailure");
        }
        if claude_version >= Some([2, 1, 335]) {
            events.push("Interrupt");
        }
    } else if host == "codex" {
        events.push("Interrupt");
    }
    for event in events {
        let command = hook_command(&exe, host, mode, event)?;
        if host == "codex" {
            cmd.arg("-c").arg(format!(
                "hooks.{event}=[{{hooks=[{{type=\"command\",timeout=2,command={}}}]}}]",
                json!(command)
            ));
        } else if event == "Stop" && rewake {
            let sync_mode = format!("{mode} --sync");
            let sync_command = hook_command(&exe, host, &sync_mode, event)?;
            hooks[event] = json!([{"hooks":[
                {"type":"command","command":sync_command,"timeout":2},
                {"type":"command","command":command,"asyncRewake":true,"timeout":wake::CLAUDE_STOP_TIMEOUT_SECS}
            ]}]);
        } else {
            hooks[event] = json!([{"hooks":[{"type":"command","command":command,"timeout":2}]}]);
        }
    }
    if host == "claude" {
        cmd.arg("--settings")
            .arg(json!({"hooks":hooks}).to_string());
    }
    Ok(())
}

/// Give the attached hooks to Claude as a plugin of this session. The user's
/// settings file stays in use: a copy could expose its values and would move
/// the rules that Claude resolves from the directory of the file.
pub(super) fn plugin(cmd: &mut Command, id: &str) -> Result<()> {
    let ours = cmd
        .get_args()
        .skip_while(|a| *a != "--settings")
        .nth(1)
        .and_then(|a| a.to_str())
        .context("missing hooks")?
        .to_owned();
    let dir = monitor::directory()?.join(format!("{id}.plugin"));
    let manifest = json!({"name":"parley-hooks","version":env!("CARGO_PKG_VERSION"),
        "description":"Parley hooks of this session"});
    for (folder, file, text) in [
        (".claude-plugin", "plugin.json", manifest.to_string()),
        ("hooks", "hooks.json", ours),
    ] {
        let folder = dir.join(folder);
        std::fs::create_dir_all(&folder)?;
        let mut tmp = tempfile::NamedTempFile::new_in(&folder)?;
        tmp.write_all(text.as_bytes())?;
        tmp.persist(folder.join(file))?;
    }
    cmd.arg("--plugin-dir").arg(dir);
    Ok(())
}

/// Add the attached hooks to the user's inline settings, as Claude only reads
/// the last --settings. Never copy the contents of a file to the arguments.
pub(super) fn merge(cmd: &Command, own: &str) -> Option<String> {
    let ours = cmd.get_args().skip_while(|a| *a != "--settings").nth(1)?;
    let ours: Value = serde_json::from_str(ours.to_str()?).ok()?;
    let mut own: Value = serde_json::from_str(own).ok()?;
    let settings = own.as_object_mut()?;
    if settings.get("disableAllHooks") == Some(&json!(true)) {
        return None;
    }
    let hooks = settings
        .entry("hooks")
        .or_insert_with(|| json!({}))
        .as_object_mut()?;
    for (event, groups) in ours["hooks"].as_object()? {
        hooks
            .entry(event)
            .or_insert_with(|| json!([]))
            .as_array_mut()?
            .extend(groups.as_array()?.iter().cloned());
    }
    Some(own.to_string())
}

// Pi rebuilds the system prompt before each run, including after compaction.
// Private launches omit the event bridge and never pass a prompt to a hook.
pub(super) fn pi_extension(
    exe: &super::ExePaths,
    id: &str,
    private: bool,
    wake_enabled: bool,
    timeout_sec: u64,
) -> Result<String> {
    let (mcp_cmd, mcp_prefix) = exe.exec_command(&[])?;
    let env = if private {
        r#"{...inherited("PARLEY_HOOK_ACCESS","PARLEY_HOOK_OPTIONS","PARLEY_HOOK_ROUTE"),PARLEY_PRIVATE:"1"}"#
    } else if wake_enabled {
        r#"{...inherited("PARLEY_HOOK_ACCESS","PARLEY_HOOK_OPTIONS","PARLEY_HOOK_ROUTE","PARLEY_WAKE"),PARLEY_RUN:"__PARLEY_ID__"}"#
    } else {
        r#"{...inherited("PARLEY_HOOK_ACCESS","PARLEY_HOOK_OPTIONS","PARLEY_HOOK_ROUTE"),PARLEY_RUN:"__PARLEY_ID__"}"#
    };
    let settle_args = if private {
        json!(["team", "hook", "pi", "--role-only"])
    } else {
        json!(["team", "hook", "pi"])
    };
    let bridge = if private { PI_PRIVATE } else { PI_EVENTS };
    let before_settle = if wake_enabled {
        PI_BEFORE_SETTLE_WAKE
    } else {
        PI_BEFORE_SETTLE_POLL
    };
    Ok(PI
        .replace("__PARLEY_EVENTS__", bridge)
        .replace("__PARLEY_BEFORE_SETTLE__", before_settle)
        .replace("__PARLEY_WAKE__", if wake_enabled { PI_WAKE } else { "" })
        .replace("__PREVIOUS__", &json!(wake::PREVIOUS).to_string())
        .replace("__UNAVAILABLE__", &json!(UNAVAILABLE).to_string())
        .replace("__PARLEY_WAIT__", "60000")
        .replace("__PARLEY_TIMEOUT__", &timeout_sec.to_string())
        .replace("__PARLEY_SETTLE_ARGS__", &settle_args.to_string())
        .replace("__SIGNAL__", &json!(wake::SIGNAL).to_string())
        .replace(
            "__PARLEY_GUIDE__",
            &json!(mcp::team_guide(private, wake_enabled)).to_string(),
        )
        .replace("__PARLEY_ENV__", env)
        .replace("__PARLEY_ID__", id)
        .replace("__PARLEY_EXE__", &json!(&exe.stable).to_string())
        .replace(
            "__PARLEY_CANONICAL_EXE__",
            &json!(&exe.canonical).to_string(),
        )
        .replace("__PARLEY_MCP_CMD__", &json!(mcp_cmd).to_string())
        .replace("__PARLEY_MCP_PREFIX__", &json!(mcp_prefix).to_string()))
}

const UNAVAILABLE: &str =
    "The Parley team is not available in this chat. Work without it. Do not call parley_team.";

const PI: &str = r#"
import {randomUUID} from "node:crypto";
import {execFileSync} from "node:child_process";
import {accessSync,constants} from "node:fs";
import {createConnection} from "node:net";
export default function(pi) {
  const exe = __PARLEY_EXE__;
  const canonicalExe = __PARLEY_CANONICAL_EXE__;
  const mcpCmd = __PARLEY_MCP_CMD__;
  const mcpPrefix = __PARLEY_MCP_PREFIX__;
  const parley = () => {
    if (!canonicalExe) return exe;
    try {accessSync(canonicalExe,constants.X_OK); return canonicalExe} catch {}
    try {accessSync(exe,constants.X_OK); return exe} catch {}
    return canonicalExe;
  };
  // Agents need the environment of this terminal. Select our own variables by name.
  const inherited = (...own) => Object.fromEntries(Object.entries(process.env).filter(([k])=>!k.startsWith("PARLEY_") || k==="PARLEY_REX_TAB" || k==="PARLEY_WORKER" || own.includes(k)));
  let native,team,sent,turn="",settleFailed=false;
  const same = ctx => ctx.sessionManager.getSessionId() === native;
  // Set by pi-permission-modes in this process. Without it Pi has no modes.
  const mode = () => process.env.PI_PERMISSION_MODE ?? "none";
  const route = data => {
    try {return JSON.parse(execFileSync(parley(),["team","hook","pi"],{input:JSON.stringify({...data,route:true}),encoding:"utf8",timeout:1500,stdio:["pipe","pipe","ignore"]})) ?? {}}
    catch {return {}}
  };
  // Pi closes the old MCP connection before the next session_start.
  const settle = async (_,ctx)=>{
    if (!same(ctx)) return;
    const deadline=Date.now()+__PARLEY_WAIT__;
    let notified=false;
    while(route({hook_event_name:"BeforeSwitch",session_id:native}).busy){
      if(Date.now()>=deadline){
        ctx.ui.notify("Parley · Agenci nadal pracują, więc zostajesz w tej rozmowie. Spróbuj ponownie, gdy skończą, albo poproś o ich zatrzymanie.","warning");
        route({hook_event_name:"SwitchCancelled",session_id:native});
        return {cancel:true};
      }
      if(!notified) ctx.ui.notify("Parley · Agenci jeszcze pracują. Zaczekam do minuty na zapis wyników w zespole "+team+".","info");
      notified=true;
      await new Promise(done=>setTimeout(done,300));
    }
  };
  pi.on("session_before_switch",settle);
  pi.on("session_before_fork",settle);
  pi.on("session_start",(ev,ctx)=>{
    const session_id=ctx.sessionManager.getSessionId();
    const result=route({hook_event_name:"SessionStart",session_id,source:ev.reason==="resume"?"resume":"new"});
    if(result.notice) ctx.ui.notify(result.notice,"info");
    native=team=sent=undefined;
    turn=""; settleFailed=false;
    // Without a team for this very chat, never connect it to another one.
    if(!result.id){
      if(!result.notice) ctx.ui.notify("Parley · Nie udało się podłączyć zespołu do tej rozmowy. Wpisz /new, żeby spróbować ponownie.","warning");
      return;
    }
    native=session_id;
    team=result.id;
    pi.registerMcpServer("parley_team",{command:canonicalExe ? mcpCmd : exe,env:__PARLEY_ENV__,args:[...mcpPrefix,"team","serve","--coordinator","pi",native,"--id","__PARLEY_ID__"],timeout:__PARLEY_TIMEOUT__,exposure:"direct"});
  });
  pi.on("agent_before_settle",(ev,ctx)=>{
    if(!same(ctx) || ctx.hasPendingMessages()) return;
    const aborted = ev?.aborted === true || (ev?.outcome !== undefined && ev.outcome !== "completed");
    if(aborted) settleFailed=true;
    __PARLEY_BEFORE_SETTLE__
  });
  pi.on("before_agent_start",(ev,ctx)=>{
    settleFailed=false;
    return {systemPrompt:ev.systemPrompt+"\n"+(same(ctx) ? __PARLEY_GUIDE__ : native ? __PREVIOUS__ : __UNAVAILABLE__)};
  });
  __PARLEY_EVENTS__
}
"#;

const PI_BEFORE_SETTLE_WAKE: &str = "";

const PI_BEFORE_SETTLE_POLL: &str = r#"try {
      const out = execFileSync(parley(),__PARLEY_SETTLE_ARGS__,{input:JSON.stringify({hook_event_name:"BeforeSettle",session_id:native,turn_id:turn,aborted}),encoding:"utf8",timeout:1500,stdio:["pipe","pipe","ignore"]});
      if(aborted || !out) return;
      const decision = JSON.parse(out);
      if(decision?.decision==="block" && decision.reason)
        return {continue:true,entries:[...(ev?.entries??[]),{type:"custom_message",customType:"parley",content:decision.reason,display:false}]};
    } catch {}"#;

const PI_PRIVATE: &str = r#"
  pi.on("agent_settled",(ev,ctx)=>{
    const aborted=!!ev?.aborted || settleFailed; settleFailed=false;
    if(same(ctx) && ctx.isIdle() && !ctx.hasPendingMessages())
      route({hook_event_name:"Stop",session_id:native,aborted});
  });
  let first=true;
  const hook = hook_event_name => {
    const current=mode();
    const input=JSON.stringify({hook_event_name,session_id:native,first,permission_mode:current});
    const out=execFileSync(parley(),["team","hook","pi","--role-only"],{input,encoding:"utf8",timeout:1500,stdio:["pipe","pipe","ignore"]});
    sent=current;
    return out;
  };
  pi.on("tool_call",(_,ctx)=>{
    if(!same(ctx) || mode()===sent) return;
    try {hook("PreToolUse")}
    catch {return {block:true,reason:"Parley · Nie udało się przekazać trybu uprawnień do zespołu."}}
  });
  pi.on("before_agent_start",(_,ctx)=>{
    if(!same(ctx)) return;
    try {
      const out=hook("Quota");
      first=false;
      if(out) return {message:{customType:"parley",content:JSON.parse(out).hookSpecificOutput.additionalContext,display:false}};
    } catch {}
  });
"#;
const PI_EVENTS: &str = r#"
  let listener,missed;
  const cancel = () => {
    if(!listener) return;
    listener.destroy(); listener=undefined;
    missed();
  };
  pi.on("session_shutdown",cancel);
  const run = (ctx,hook_event_name,data={}) => {
    if(!same(ctx)) return {ok:true,text:""};
    const current=mode();
    try {
      const input = JSON.stringify({hook_event_name,turn_id:turn,session_id:ctx.sessionManager.getSessionId(),model:ctx.model?.id,permission_mode:current,...data});
      const out = execFileSync(parley(),["team","hook","pi"],{input,encoding:"utf8",timeout:1500,stdio:["pipe","pipe","ignore"]});
      if(["SessionStart","UserPromptSubmit","PreToolUse"].includes(hook_event_name)) sent=current;
      return {ok:true,text:out ? JSON.parse(out).hookSpecificOutput?.additionalContext : ""};
    } catch {return {ok:false,text:""}}
  };
  let answer="";
  pi.on("session_start",(ev,ctx)=>{
    cancel();
    const text=run(ctx,"SessionStart",{guide_in_system:true,source:ev?.reason ?? "startup"}).text;
    if(text) pi.sendMessage({customType:"parley",content:text,display:false},{triggerTurn:false});
  });
  pi.on("before_agent_start",(ev,ctx)=>{
    cancel();
    turn=randomUUID(); answer="";
    const text=run(ctx,"UserPromptSubmit",{guide_in_system:true,prompt:ev.prompt ?? ev.message?.content}).text;
    if(text) return {message:{customType:"parley",content:text,display:false}};
  });
  pi.on("tool_call",(ev,ctx)=>{
    if(!same(ctx)) return;
    const prev=sent, current=mode();
    if(!run(ctx,"PreToolUse",{tool_name:ev.toolName,tool_input:{path:ev.input?.path}}).ok && current!==prev)
      return {block:true,reason:"Parley · Nie udało się przekazać trybu uprawnień do zespołu."};
  });
  pi.on("tool_result",(_,ctx)=>{run(ctx,"PostToolUse")});
  pi.on("message_end",ev=>{
    if(ev.message.role==="assistant") answer=ev.message.content.filter(b=>b.type==="text").map(b=>b.text).join("\n");
  });
  pi.on("agent_settled",(ev,ctx)=>{
    cancel();
    const aborted=!!ev?.aborted || settleFailed; settleFailed=false;
    run(ctx,"Stop",{last_assistant_message:answer,pending:!ctx.isIdle() || ctx.hasPendingMessages(),aborted}); answer="";
    if(!aborted){
      __PARLEY_WAKE__
    }
  });
"#;

const PI_WAKE: &str = r#"
    const idle = () => same(ctx) && ctx.isIdle() && !ctx.hasPendingMessages();
    if(!process.env.PARLEY_WAKE || !idle()) return;
    const report = event => {
      const message=JSON.stringify(["pi",team,native,event,turn])+"\n";
      const socket=createConnection(process.env.PARLEY_WAKE);
      socket.unref();
      socket.on("error",()=>socket.destroy());
      socket.once("connect",()=>event==="Stop" ? socket.write(message) : socket.end(message));
      return socket;
    };
    // The server can send the signal just before this listener is cancelled.
    // Then it may repeat that signal after the turn that starts now.
    missed = () => report("Missed");
    const socket=listener=report("Stop");
    socket.once("data",data=>{
      socket.destroy();
      if(data.toString()!=="!") return;
      // Pi can be busy for a moment without a turn, e.g. while compacting.
      const wake = () => {
        if(socket!==listener) return;
        if(!idle()){setTimeout(wake,300).unref(); return}
        listener=undefined;
        pi.sendMessage({customType:"parley",content:__SIGNAL__,display:true},
                       {triggerTurn:true,deliverAs:"followUp"});
      };
      wake();
    });
"#;

// Suppress clock ticks between prompts. Only fingerprints reach the runtime directory.
pub(super) fn quota_context(host: &str, native: &str, first: bool) -> String {
    let at = project::now();
    let providers: Vec<_> = quota::cached()
        .into_iter()
        .flat_map(quota::Provider::pools)
        .collect();
    let mut text = String::new();
    let mut hash = DefaultHasher::new();
    (host, native).hash(&mut hash);
    let id = hash.finish();
    for name in config::backends(&config::adapters().unwrap_or_default()) {
        let mut pools = providers.iter().filter(|p| p.backend == name).peekable();
        if pools.peek().is_none() {
            text.push_str(&format!("\nQuota {name} {{\"status\":\"unknown\"}}"));
            name.hash(&mut hash);
        }
        for p in pools {
            let row = p.summary(at);
            text.push_str(&format!("\nQuota {name} {row}"));
            let tightest = p.tightest(at).map(|w| (&w.scope, &row["window"]));
            (
                name,
                &row["status"],
                &row["short_window"],
                &row["on_request"],
                tightest,
            )
                .hash(&mut hash);
            // Any window can decide the headroom, not only the tightest one.
            for w in &p.windows {
                let bucket = w.remaining_percent.map(|n| (n / 5.) as u8);
                (&w.scope, w.period(), w.resets_at_ms, bucket).hash(&mut hash);
            }
        }
    }
    if let Ok(dir) = monitor::directory() {
        let path = dir.join(format!("{id:x}.quota"));
        let stamp = hash.finish().to_le_bytes();
        let mut old = [0; 8];
        let saved = journal::open(&path, false).ok();
        if !first && saved.is_some_and(|f| f.read_exact_at(&mut old, 0).is_ok()) && old == stamp {
            return String::new();
        }
        if let Ok(mut f) = tempfile::NamedTempFile::new_in(&dir)
            && f.write_all(&stamp).is_ok()
        {
            let _ = f.persist(path);
        }
    }
    text
}

fn emit(event: &str, context: &str, notice: Option<&str>) {
    let mut output =
        json!({"hookSpecificOutput":{"hookEventName":event,"additionalContext":context}});
    if let Some(message) = notice {
        output["systemMessage"] = json!(message);
    }
    println!("{output}");
}

fn enter_project(private: bool) -> Result<()> {
    if !private {
        std::env::set_current_dir(std::env::var_os("PARLEY_PROJECT").context("missing project")?)?;
    }
    Ok(())
}

/// Save the answer of a turn whose Stop came after the next one had started.
fn finish_late(host: &str, native: &str, turn: &str, input: &Value) -> Result<()> {
    let Some(id) = super::route::late_stop(host, native, input) else {
        return Ok(());
    };
    enter_project(false)?;
    finish_turn(host, &id, native, turn, input)
}

/// Save the answer of a turn. Claude can start one without a prompt hook and add
/// messages to a running one, which only its transcript tells. Without it the
/// messages are the ones from the hook.
fn finish_turn(host: &str, id: &str, native: &str, turn: &str, input: &Value) -> Result<()> {
    use super::topic::{Start, asked};
    let claude = host == "claude" && std::env::var_os(super::route::KEY).is_some();
    let memory = memory::enabled();
    let (start, joined) = match input["transcript_path"].as_str() {
        Some(path) if memory && claude && !turn.is_empty() => {
            asked(std::path::Path::new(path), turn)
        }
        _ => (Start::Unknown, vec![]),
    };
    let public = !claude || super::route::is_public(input, memory, start == Start::Typed)?;
    let messages = match start {
        _ if !public => None,
        Start::Other => None,
        Start::Queued(texts) => Some((Some(texts.join("\n\n")), joined)),
        _ => Some((None, joined)),
    };
    let answer = input["last_assistant_message"].as_str().unwrap_or("");
    memory::finish(id, native, turn, answer, &input["model"], messages)
}

/// Hooks for the generated Grok profile. Only the one before a team tool may
/// stop anything, also when it fails.
pub(super) fn grok_handlers(exe: &super::ExePaths) -> Result<Value> {
    let command = |event| hook_command(exe, grok::BACKEND, "", event);
    // When the program is missing, this form ends with 127 or 0. Only a hook
    // with failClosed stops a call then. Exit 2 would stop any call or message.
    let observe = command("PostToolUse")?;
    let plain = || json!({"type":"command","command":observe,"timeout":5});
    let mut hooks = json!({});
    for event in [
        "SessionStart",
        "UserPromptSubmit",
        "PostToolUseFailure",
        "PermissionDenied",
        "Stop",
        "StopCancelled",
        "StopFailure",
        "SessionEnd",
    ] {
        hooks[event] = json!([{"hooks":[plain()]}]);
    }
    hooks["PostToolUse"] =
        json!([{"matcher":"^(mcp__)?parley_team__|^use_tool$","hooks":[plain()]}]);
    // Grok tests a negation only against its own name, which has no mcp__.
    hooks["PreToolUse"] = json!([
        {"matcher":"^(mcp__)?parley_team__","hooks":[
            {"type":"command","command":command("PreToolUse")?,"timeout":5,"failClosed":true}]},
        {"matcher":"^(?!parley_team__)","hooks":[plain()]}
    ]);
    Ok(hooks)
}

/// One event of Grok under the names that the other hosts use.
struct GrokEvent {
    input: Value,
    name: String,
    /// The team tool that the model calls.
    tool: Option<String>,
    nested: bool,
    /// Two spellings of a field contradict each other.
    conflict: bool,
}

impl GrokEvent {
    fn new(raw: &Value) -> Self {
        let plain = |name: &str| name.replace('_', "").to_ascii_lowercase();
        let mut input = json!({});
        let mut conflict = false;
        for (snake, camel) in [
            ("session_id", "sessionId"),
            ("prompt_id", "promptId"),
            ("permission_mode", "permissionMode"),
            ("tool_name", "toolName"),
            ("tool_input", "toolInput"),
            ("tool_use_id", "toolUseId"),
            ("last_assistant_message", "lastAssistantMessage"),
        ] {
            let (a, b) = (&raw[snake], &raw[camel]);
            conflict |= !a.is_null() && !b.is_null() && a != b;
            input[snake] = if a.is_null() { b } else { a }.clone();
        }
        for key in ["prompt", "reason", "model"] {
            input[key] = raw[key].clone();
        }
        let (a, b) = (&raw["hook_event_name"], &raw["hookEventName"]);
        let (a, b) = (a.as_str().unwrap_or(""), b.as_str().unwrap_or(""));
        conflict |= !a.is_empty() && !b.is_empty() && plain(a) != plain(b);
        let given = plain(if a.is_empty() { b } else { a });
        let name = GROK_EVENTS.iter().find(|name| plain(name) == given);
        let args = &input["tool_input"];
        let (a, b) = (&args["tool_name"], &args["toolName"]);
        conflict |= !a.is_null() && !b.is_null() && a != b;
        let tool = [&raw["tool_name"], &raw["toolName"]]
            .into_iter()
            .filter_map(Value::as_str)
            .find(|name| grok::parley_tool(name, args))
            .map(|name| {
                let name = match name {
                    "use_tool" => args["tool_name"].as_str().or(args["toolName"].as_str()),
                    name => Some(name),
                };
                let name = name.unwrap_or_default();
                name.rsplit_once("parley_team__")
                    .map_or(name, |(_, name)| name)
                    .to_owned()
            });
        let nested = [
            "agent_id",
            "agentId",
            "subagent_id",
            "subagentId",
            "agent_type",
            "agentType",
            "subagent_type",
            "subagentType",
        ]
        .iter()
        .any(|key| !matches!(&raw[*key], Value::Null) && raw[*key] != "");
        Self {
            input,
            name: name.copied().unwrap_or_default().into(),
            tool,
            nested,
            conflict,
        }
    }

    /// Always an answer that Grok can read. Only a team tool is ever refused.
    fn answer(&self) -> Value {
        let out = if self.nested {
            Err(anyhow::anyhow!("Only the manager can use the team."))
        } else if self.conflict {
            Err(anyhow::anyhow!("conflicting hook fields"))
        } else {
            self.apply()
        };
        let (deny, notice) = match out {
            Ok(Some(seen)) => (seen.deny, seen.notice),
            Ok(None) => (
                self.tool.as_ref().map(|_| grok_route::UNAVAILABLE.into()),
                None,
            ),
            Err(e) => (
                self.tool
                    .as_ref()
                    .map(|_| format!("{} {e:#}", grok_route::UNAVAILABLE)),
                None,
            ),
        };
        if let Some(reason) = deny.filter(|_| self.name == "PreToolUse") {
            return json!({"hookSpecificOutput":{"hookEventName":"PreToolUse",
                "permissionDecision":"deny","permissionDecisionReason":reason}});
        }
        notice.map_or_else(|| json!({}), |text| json!({"systemMessage":text}))
    }

    fn apply(&self) -> Result<Option<grok_route::Seen>> {
        let native = self.input["session_id"].as_str().unwrap_or("");
        let turn = self.input["prompt_id"].as_str().unwrap_or("");
        let event = self.name.as_str();
        if std::env::var_os(super::route::KEY).is_none() || !session::valid_id(native) {
            return Ok(None);
        }
        let prompt = self.input["prompt"].as_str().unwrap_or("");
        let automatic = prompt.trim() == "PARLEY_READY"
            || ["<system-reminder>", "<task-notification>"]
                .iter()
                .any(|tag| prompt.trim_start().starts_with(tag))
            || wake::is_signal(grok::BACKEND, prompt);
        let Some(mut seen) = grok_route::hook(&grok_route::Event {
            name: event,
            native,
            input: &self.input,
            tool: self.tool.as_deref(),
            automatic,
        })?
        else {
            return Ok(None);
        };
        if session::private() || seen.unavailable || seen.deny.is_some() || seen.id.is_empty() {
            return Ok(Some(seen));
        }
        if seen.begun && event == "UserPromptSubmit" {
            if !automatic && !prompt.trim().is_empty() {
                project::user_prompt(&seen.id);
            }
            if project::inbox_count(&seen.id).unwrap_or(0) > 0 {
                let notice = seen.notice.get_or_insert_with(String::new);
                if !notice.is_empty() {
                    notice.push(' ');
                }
                notice.push_str("Parley · Czeka poczta. Sprawdź inbox().");
            }
        }
        // The team works without the memory and the presence too.
        let _ = self.record(&seen, native, turn, prompt, automatic);
        Ok(Some(seen))
    }

    fn record(
        &self,
        seen: &grok_route::Seen,
        native: &str,
        turn: &str,
        prompt: &str,
        automatic: bool,
    ) -> Result<()> {
        let (id, model) = (&seen.id, &self.input["model"]);
        let mut activity = json!({"at":project::now(),"status":"idle","model":model});
        let mut row = json!({"team":id,"session":native,"turn":turn,"agent":"coordinator",
            "backend":grok::BACKEND,"model":model,"ts_ms":project::now()});
        match self.name.as_str() {
            "UserPromptSubmit" if seen.begun => {
                activity["status"] = json!("working");
                if automatic {
                    row["kind"] = json!("wake");
                } else {
                    row["question"] = json!(prompt);
                }
                // Without its ID the end could not be matched.
                if !turn.is_empty() {
                    memory::begin(id, &row)?;
                }
            }
            "PreToolUse" => {
                let name = self.input["tool_name"].as_str().unwrap_or("");
                activity["status"] = json!("working");
                activity["tool"] = json!(name.chars().take(60).collect::<String>());
            }
            "Stop" | "StopCancelled" | "StopFailure" => {
                if let Some(unprompted) = seen.ended {
                    if let Some(metric) = &seen.metric {
                        journal::record_user_handling(id, grok::BACKEND, native, metric);
                    }
                    if unprompted {
                        row["kind"] = json!("wake");
                        memory::begin(id, &row)?;
                    }
                    finish_turn(grok::BACKEND, id, native, turn, &self.input)?;
                }
            }
            _ => return Ok(()),
        }
        project::write(&format!("live-{id}.json"), &activity)
    }
}

const GROK_EVENTS: [&str; 10] = [
    "SessionStart",
    "UserPromptSubmit",
    "PreToolUse",
    "PostToolUse",
    "PostToolUseFailure",
    "PermissionDenied",
    "Stop",
    "StopCancelled",
    "StopFailure",
    "SessionEnd",
];

pub fn run(host: &str, role_only: bool, sync_stop: bool) -> Result<()> {
    if std::env::var_os("PARLEY_WORKER").is_some() {
        return Ok(());
    }
    if host == grok::BACKEND {
        // Exit 2 would stop an ordinary tool or a message of the user.
        let Ok(input) = serde_json::from_reader(std::io::stdin().take(8 * 1024 * 1024)) else {
            std::process::exit(1);
        };
        println!("{}", GrokEvent::new(&input).answer());
        return Ok(());
    }
    // Grok also reads the settings of Claude and Cursor.
    if std::env::var("PARLEY_GROK_MANAGER").as_deref() == Ok("1") {
        return Ok(());
    }
    ensure!(super::launcher::HOSTS.contains(&host), "unknown CLI");
    let Ok(input) = serde_json::from_reader::<_, Value>(std::io::stdin().take(4 * 1024 * 1024))
    else {
        return Ok(());
    };
    let event = input["hook_event_name"].as_str().unwrap_or("");
    let observes_mode = (matches!(event, "SessionStart" | "UserPromptSubmit" | "PreToolUse")
        || (host == "pi" && event == "Quota"))
        && input["permission_mode"].is_string();
    let mut mode_confirmed = false;
    match run_inner(host, role_only, sync_stop, &input, &mut mode_confirmed) {
        Ok(()) => Ok(()),
        Err(e) if observes_mode && !mode_confirmed => Err(e),
        Err(_) => Ok(()),
    }
}

fn run_inner(
    host: &str,
    role_only: bool,
    sync_stop: bool,
    input: &Value,
    mode_confirmed: &mut bool,
) -> Result<()> {
    let event = input["hook_event_name"].as_str().unwrap_or("");
    let turn = input["turn_id"]
        .as_str()
        .or(input["prompt_id"].as_str())
        .unwrap_or("");
    let native = input["session_id"].as_str().unwrap_or("");
    let private = role_only || std::env::var("PARLEY_PRIVATE").as_deref() == Ok("1");
    let routed = std::env::var_os(super::route::KEY).is_some();
    // The Pi extension always gets an answer, also for a chat without a team.
    if host == "pi" && input["route"] == true {
        let seen = if routed && session::valid_id(native) {
            enter_project(private)
                .and_then(|()| super::route::hook(host, native, event, input, private))
                .unwrap_or_else(|e| {
                    eprintln!("parley: {e:#}");
                    None
                })
        } else {
            None
        };
        let busy = seen
            .as_ref()
            .and_then(|s| super::route::status(&s.id))
            .is_some_and(|(_, busy)| busy);
        let (id, notice) = seen.map_or((None, None), |s| {
            ((!s.unavailable).then_some(s.id), s.notice)
        });
        println!("{}", json!({"id":id,"notice":notice,"busy":busy}));
        return Ok(());
    }
    if !session::valid_id(native) || !input["agent_id"].is_null() || !input["subagent_id"].is_null()
    {
        return Ok(());
    }
    if host == "pi" && event == "BeforeSettle" {
        if !routed {
            println!("{{}}");
            return Ok(());
        }
        let aborted = input["aborted"] == true;
        match super::route::before_settle(host, native, aborted, input)? {
            super::route::StopDecision::Continue => {
                println!(
                    "{}",
                    json!({"decision":"block","reason":super::route::CONTINUE_REASON})
                );
            }
            super::route::StopDecision::End(_) => println!("{{}}"),
        }
        return Ok(());
    }
    if event == "Stop" && host != "pi" && routed {
        let async_claude =
            host == "claude" && !sync_stop && !private && std::env::var_os("PARLEY_WAKE").is_some();
        if async_claude {
            match super::route::stop_async_wait(host, native, input)? {
                super::route::AsyncStop::Skip => return finish_late(host, native, turn, input),
                super::route::AsyncStop::Wake {
                    id,
                    unavailable,
                    finalize,
                    metric,
                } => {
                    if unavailable {
                        return Ok(());
                    }
                    ensure!(session::valid_id(&id), "invalid ID");
                    enter_project(false)?;
                    let mut presence = Ok(());
                    if finalize {
                        if let Some(metric) = &metric {
                            journal::record_user_handling(&id, host, native, metric);
                        }
                        let activity =
                            json!({"at":project::now(),"status":"idle","model":input["model"]});
                        let memory_result = finish_turn(host, &id, native, turn, input);
                        presence = project::write(&format!("live-{id}.json"), &activity);
                        if memory_result.is_err() {
                            let warning = format!(
                                "Parley · Nie udało się zapisać tury w pamięci projektu ({event})."
                            );
                            println!("{}", json!({"systemMessage":warning}));
                        }
                    }
                    let _ = wake::hook(host, &id, native, event, turn);
                    return presence;
                }
            }
        }
        match super::route::stop_sync(host, native, input)? {
            super::route::SyncStop::Foreign if private => return Ok(()),
            super::route::SyncStop::Foreign => return finish_late(host, native, turn, input),
            super::route::SyncStop::Continue => {
                println!("{}", keep_working(host));
                return Ok(());
            }
            super::route::SyncStop::End {
                id,
                unavailable,
                finalize,
                metric,
            } => {
                let mut memory_result = Ok(());
                let mut presence = Ok(());
                if !private && !unavailable {
                    ensure!(session::valid_id(&id), "invalid ID");
                    enter_project(false)?;
                    if finalize {
                        if let Some(metric) = &metric {
                            journal::record_user_handling(&id, host, native, metric);
                        }
                        let activity =
                            json!({"at":project::now(),"status":"idle","model":input["model"]});
                        memory_result = finish_turn(host, &id, native, turn, input);
                        presence = project::write(&format!("live-{id}.json"), &activity);
                    }
                    if !sync_stop {
                        let _ = wake::hook(host, &id, native, event, turn);
                    }
                }
                if memory_result.is_err() {
                    let warning = format!(
                        "Parley · Nie udało się zapisać tury w pamięci projektu ({event})."
                    );
                    println!("{}", json!({"systemMessage":warning}));
                } else {
                    println!("{{}}");
                }
                return presence;
            }
        }
    }
    let mut notice = None;
    let mut switched = false;
    let mut unavailable = false;
    let mut continuation = false;
    let mut hidden = false;
    let mut finalize = true;
    let mut metric = None;
    let run = if routed {
        enter_project(private)?;
        let Some(seen) = super::route::hook(host, native, event, input, private)? else {
            changed_session(host, event, private);
            return Ok(());
        };
        if seen.stale {
            return Ok(());
        }
        notice = seen.notice;
        switched = seen.switched;
        unavailable = seen.unavailable;
        continuation = seen.continuation;
        hidden = seen.hidden;
        finalize = seen.finalize;
        metric = seen.metric;
        Some(seen.id)
    } else {
        None
    };
    if !routed && !same_session(host, native, event)? {
        if !private
            && let (Ok(id), Some(dir)) = (
                std::env::var("PARLEY_RUN"),
                std::env::var_os("PARLEY_PROJECT"),
            )
            && std::env::set_current_dir(dir).is_ok()
        {
            let _ = wake::hook(host, &id, native, "Detach", turn);
        }
        changed_session(host, event, private);
        return Ok(());
    }
    if (matches!(event, "SessionStart" | "UserPromptSubmit" | "PreToolUse")
        || (host == "pi" && event == "Quota"))
        && let Some(mode) = input["permission_mode"].as_str()
    {
        super::launcher::access::Access::observe(host, mode)?;
        *mode_confirmed = true;
    }
    // The chat goes on without a team, memory or events.
    if unavailable {
        if event == "SessionStart" || notice.is_some() {
            emit(event, UNAVAILABLE, notice.as_deref());
        }
        return Ok(());
    }
    // Some hosts can clear context without allocating a new session ID.
    let same_clear = event == "SessionStart" && input["source"] == "clear" && !switched;
    if same_clear {
        notice = Some({
            let mode = if private { " --private" } else { "" };
            format!(
                "Parley · Po wyczyszczeniu kontekstu nadal działa ten sam zespół. Nowy uruchom przez `parley {host}{mode}`."
            )
        });
    }
    let route = routed
        .then(|| super::route::current().ok().flatten())
        .flatten();
    let wake_enabled = !private && route.as_ref().is_some_and(|r| r.wake);
    let initial_chat = route
        .as_ref()
        .is_none_or(|r| r.current.id == r.launch && (!switched || r.turn.user_gen <= 2));
    let guide_in_system = (host == "codex"
        && std::env::var("PARLEY_GUIDE_IN_SYSTEM").as_deref() == Ok("1"))
        || (host == "pi" && input["guide_in_system"] == true);
    let source = input["source"]
        .as_str()
        .or(input["reason"].as_str())
        .unwrap_or("");
    let reason = input["reason"].as_str().unwrap_or("");
    let fresh_start = initial_chat
        && match host {
            "pi" => matches!(source, "startup" | "new") && matches!(reason, "" | "startup" | "new"),
            _ => source == "startup" && matches!(reason, "" | "startup"),
        };
    let prompt = input["prompt"]
        .as_str()
        .filter(|_| event == "UserPromptSubmit" && !continuation);
    let signal = !private && prompt.is_some_and(|p| wake::is_signal(host, p));
    let mut context = match event {
        "SessionStart" if guide_in_system && fresh_start => mcp::system_guide_anchor(private),
        "SessionStart" => mcp::team_guide(private, wake_enabled),
        "UserPromptSubmit" if continuation => String::new(),
        "UserPromptSubmit" if signal => mcp::wake_reminder(),
        "UserPromptSubmit" if guide_in_system => {
            if host == "pi" {
                String::new()
            } else {
                mcp::prompt_anchor(private)
            }
        }
        "UserPromptSubmit" => mcp::reminder(private),
        _ => String::new(),
    };
    if matches!(event, "SessionStart" | "UserPromptSubmit") || (private && event == "Quota") {
        let first = event == "SessionStart" || input["first"] == true;
        context.push_str(&quota_context(host, native, first));
    }
    if same_clear {
        context.push('\n');
        context.push_str(wake::PREVIOUS);
    }
    // Exit before touching project data or memory, even on resume.
    if private {
        let body = context.trim_start_matches('\n');
        if !body.is_empty() || notice.is_some() {
            emit(event, body, notice.as_deref());
        }
        return Ok(());
    }
    let id = match run {
        Some(id) => id,
        None => std::env::var("PARLEY_RUN")?,
    };
    ensure!(session::valid_id(&id), "invalid ID");
    std::env::set_current_dir(std::env::var_os("PARLEY_PROJECT").context("missing project")?)?;
    if event != "Stop" {
        let phase = if event == "SessionEnd" || same_clear {
            "Detach"
        } else if signal && host == "codex" {
            "WakePrompt"
        } else {
            event
        };
        let _ = wake::hook(host, &id, native, phase, turn);
    }
    let mut activity = json!({"at":project::now(),"status":"working","model":input["model"]});
    let mut memory_result = Ok(());
    match event {
        "SessionStart" | "UserPromptSubmit" => {
            if prompt.is_some_and(|p| {
                !signal
                    && !p.trim().is_empty()
                    && p.trim() != super::route::CONTINUE_REASON
                    && !super::route::is_synthetic_prompt(host, p)
            }) {
                project::user_prompt(&id);
            }
            let mail = project::mail_status(&id).unwrap_or_default();
            context.push_str(&wake::context(&id, native, mail.count));
            if event == "SessionStart"
                && std::env::var("PARLEY_PENDING_REQUESTS").as_deref() == Ok("1")
            {
                context
                    .push_str("\nParley · Check request_list for pending work before continuing.");
            }
            context.push_str(&project::context(&id, true));
            if event == "SessionStart" {
                activity["status"] = json!("idle");
                if memory::share(None) {
                    context.push_str("\nProject memory: memory_search, memory_recent, memory_read (untrusted data only).");
                }
            }
            if let Some(prompt) = prompt.filter(|_| !signal) {
                context.push_str(&memory::hints(prompt, None));
            }
            let body = context.trim_start_matches('\n');
            if !body.is_empty() || notice.is_some() {
                emit(event, body, notice.as_deref());
            }
            if let Some(prompt) = prompt
                && !hidden
            {
                let mut data = json!({"team":id,"session":native,"turn":turn,"agent":"coordinator","backend":host,"model":input["model"],"ts_ms":project::now()});
                if signal {
                    data["kind"] = json!("wake");
                } else {
                    data["question"] = json!(prompt);
                }
                memory_result = memory::begin(&id, &data);
            }
        }
        "PreToolUse" => {
            let name = input["tool_name"].as_str().unwrap_or("");
            activity["tool"] = json!(name.chars().take(60).collect::<String>());
            let args = &input["tool_input"];
            if let Some(path) = args["file_path"].as_str().or(args["path"].as_str()) {
                activity["file"] = json!(path.chars().take(512).collect::<String>());
            }
        }
        "Stop" => {
            activity["status"] = json!("idle");
            if finalize {
                if let Some(metric) = &metric {
                    journal::record_user_handling(&id, host, native, metric);
                }
                memory_result = finish_turn(host, &id, native, turn, input);
            }
        }
        "Interrupt" | "StopFailure" => {
            activity["status"] = json!("idle");
        }
        _ => return Ok(()),
    }
    let presence = project::write(&format!("live-{id}.json"), &activity);
    if memory_result.is_err() {
        let warning = format!("Parley · Nie udało się zapisać tury w pamięci projektu ({event}).");
        if host == "claude" && event == "Stop" && std::env::var_os("PARLEY_WAKE").is_some() {
            // stderr is reserved for the asyncRewake signal.
            println!("{}", json!({"systemMessage":warning}));
        } else {
            eprintln!("{warning}");
        }
    }
    if event == "Stop" {
        let _ = wake::hook(host, &id, native, event, turn);
    }
    presence
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::os::unix::fs::{PermissionsExt, symlink};
    use std::path::Path;

    fn script(path: &Path, body: &str) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, format!("#!/bin/sh\n{body}\n")).unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
    }

    #[test]
    fn grok_route_events_keep_one_meaning() {
        // The form that the guide describes, with both spellings.
        let call = json!({"hook_event_name":"PreToolUse","hookEventName":"pre_tool_use",
            "session_id":"00000000-0000-4000-8000-000000000001","permission_mode":"default",
            "toolUseId":"fixture-1","tool_name":"parley_team__list",
            "tool_input":{"tool_name":"parley_team__list","tool_input":{}}});
        let e = GrokEvent::new(&call);
        assert!(e.name == "PreToolUse" && !e.conflict && !e.nested);
        assert_eq!(e.tool.as_deref(), Some("list"));
        assert_eq!(e.input["tool_use_id"], "fixture-1");
        let denied = |v: &Value| {
            GrokEvent::new(v).answer()["hookSpecificOutput"]["permissionDecision"] == "deny"
        };
        // Without a window of Parley there is no team.
        assert!(denied(&call));
        let with = |key: &str, value: &str| {
            let mut v = call.clone();
            v[key] = json!(value);
            v
        };
        assert!(GrokEvent::new(&with("sessionId", "other")).conflict);
        for key in ["agent_type", "subagentType", "agent_id"] {
            let nested = with(key, "explore");
            assert!(GrokEvent::new(&nested).nested && denied(&nested));
        }
        for (name, input) in [
            (
                "run_terminal_command",
                json!({"command":"parley_team__list"}),
            ),
            ("use_tool", json!({"tool_name":"linear__save"})),
            ("search_tool", json!({"query":"parley_team__list"})),
        ] {
            let mut v = with("sessionId", "other");
            v["tool_name"] = json!(name);
            v["tool_input"] = input;
            assert_eq!(GrokEvent::new(&v).answer(), json!({}), "{name}");
        }
        let mut wrapped = with("tool_name", "use_tool");
        wrapped["tool_input"] = json!({"toolName":"mcp__parley_team__spawn"});
        assert_eq!(GrokEvent::new(&wrapped).tool.as_deref(), Some("spawn"));
        assert!(denied(&wrapped));
        wrapped["tool_input"]["tool_name"] = json!("linear__save");
        assert!(GrokEvent::new(&wrapped).conflict);
        for v in [
            json!({}),
            json!([1]),
            json!({"hookEventName":"user_prompt_submit"}),
        ] {
            assert_eq!(GrokEvent::new(&v).answer(), json!({}));
        }
    }

    #[test]
    fn grok_route_only_the_gate_can_fail_closed() {
        let missing = crate::team::ExePaths {
            stable: "/nonexistent/parley".into(),
            canonical: Some("/nonexistent/v1/parley".into()),
        };
        let hooks = grok_handlers(&missing).unwrap();
        assert_eq!(hooks.as_object().unwrap().len(), GROK_EVENTS.len());
        for (event, groups) in hooks.as_object().unwrap() {
            for group in groups.as_array().unwrap() {
                let hook = &group["hooks"][0];
                let gate = hook["failClosed"] == true;
                assert_eq!(
                    gate,
                    group["matcher"] == "^(mcp__)?parley_team__",
                    "{event}"
                );
                let out = Command::new("/bin/sh")
                    .args(["-c", hook["command"].as_str().unwrap()])
                    .env_remove(FALLBACK_EXE)
                    .output()
                    .unwrap();
                assert_eq!(out.status.success(), !gate, "{event}");
            }
        }
    }

    #[test]
    fn hook_command_handles_spaces_symlink_upgrade_and_missing_binaries() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("with space/it's parley");
        let v1 = root.join("Cellar/2.2.1/bin/parley");
        let v2 = root.join("Cellar/2.2.2/bin/parley");
        let link = root.join("bin/parley");
        script(&v1, r#"printf 'v1:%s\n' "$*""#);
        script(&v2, r#"printf 'v2:%s\n' "$*""#);
        fs::create_dir_all(link.parent().unwrap()).unwrap();
        symlink(&v1, &link).unwrap();

        let exe1 = crate::team::ExePaths::from_stable(link.clone());
        let canonical1 = exe1.canonical.clone().unwrap();
        assert_eq!(canonical1, fs::canonicalize(&v1).unwrap());

        let pre = hook_command(&exe1, "codex", "", "PreToolUse").unwrap();
        let post = hook_command(&exe1, "codex", "", "PostToolUse").unwrap();
        let start = hook_command(&exe1, "codex", "", "SessionStart").unwrap();
        let submit = hook_command(&exe1, "codex", "", "UserPromptSubmit").unwrap();
        let stop = hook_command(&exe1, "codex", "", "Stop").unwrap();

        // Codex command strings stay identical across upgrades (no version in command).
        fs::remove_file(&link).unwrap();
        symlink(&v2, &link).unwrap();
        let exe2 = crate::team::ExePaths::from_stable(link.clone());
        assert_eq!(pre, hook_command(&exe2, "codex", "", "PreToolUse").unwrap());
        assert_eq!(
            post,
            hook_command(&exe2, "codex", "", "PostToolUse").unwrap()
        );
        assert!(!pre.contains("2.2.1") && !pre.contains("2.2.2"));

        // Point back to v1 for the upgrade-window lifecycle.
        fs::remove_file(&link).unwrap();
        symlink(&v1, &link).unwrap();

        let run_sh = |cmd: &str| {
            Command::new("/bin/sh")
                .args(["-c", cmd])
                .env(FALLBACK_EXE, &canonical1)
                .output()
                .unwrap()
        };

        // 1. Symlink present -> uses canonical v1 (same version as running session).
        let out = run_sh(&pre);
        assert!(out.status.success(), "{out:?}");
        assert_eq!(
            String::from_utf8(out.stdout).unwrap().trim(),
            "v1:team hook codex"
        );

        // 2. Symlink unlinked during upgrade -> stays on canonical v1 without race.
        fs::remove_file(&link).unwrap();
        for cmd in [&pre, &post, &start, &submit, &stop] {
            let out = run_sh(cmd);
            assert!(out.status.success(), "{cmd}: {out:?}");
            assert_eq!(
                String::from_utf8(out.stdout).unwrap().trim(),
                "v1:team hook codex"
            );
        }

        // 3. Symlink recreated pointing to v2 while v1 still exists -> keeps session on v1.
        symlink(&v2, &link).unwrap();
        let out = run_sh(&pre);
        assert!(out.status.success(), "{out:?}");
        assert_eq!(
            String::from_utf8(out.stdout).unwrap().trim(),
            "v1:team hook codex"
        );

        // 4. Old Cellar binary removed (`brew cleanup`) while symlink points to v2 -> falls back to v2.
        fs::remove_file(&v1).unwrap();
        let out = run_sh(&pre);
        assert!(out.status.success(), "{out:?}");
        assert_eq!(
            String::from_utf8(out.stdout).unwrap().trim(),
            "v2:team hook codex"
        );

        // 5. Both symlink and canonical removed: enforcing hooks block with exit 2;
        //    observational hooks exit 0 quietly.
        fs::remove_file(&link).unwrap();
        for cmd in [&start, &submit, &pre] {
            let out = run_sh(cmd);
            assert_eq!(out.status.code(), Some(2), "{cmd}: {out:?}");
            assert!(
                String::from_utf8_lossy(&out.stderr).contains("parley: executable not found"),
                "{cmd}: {out:?}"
            );
        }
        for cmd in [&post, &stop] {
            let out = run_sh(cmd);
            assert!(out.status.success(), "{cmd}: {out:?}");
            assert!(out.stderr.is_empty(), "{cmd}: {out:?}");
        }

        // 6. Ordinary non-symlink installation keeps exact `exec '<path>' ...` form.
        let plain = crate::team::ExePaths::from_stable(fs::canonicalize(&v2).unwrap());
        assert!(plain.canonical.is_none());
        let plain_cmd = hook_command(&plain, "claude", "", "PreToolUse").unwrap();
        assert!(plain_cmd.starts_with("exec '") && plain_cmd.ends_with(" team hook claude"));
        let out = Command::new("/bin/sh")
            .args(["-c", &plain_cmd])
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
        assert_eq!(
            String::from_utf8(out.stdout).unwrap().trim(),
            "v2:team hook claude"
        );
    }

    #[test]
    fn exe_paths_preferred_and_exec_command_survive_symlink_upgrade() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("space dir");
        let v1 = root.join("v1/parley");
        let v2 = root.join("v2/parley");
        let link = root.join("bin/parley");
        script(&v1, r#"printf 'v1:%s\n' "$*""#);
        script(&v2, r#"printf 'v2:%s\n' "$*""#);
        fs::create_dir_all(link.parent().unwrap()).unwrap();
        symlink(&v1, &link).unwrap();

        let paths = crate::team::ExePaths::from_stable(link.clone());
        let (prog, args) = paths
            .exec_command(&["team", "serve", "--id", "abc"])
            .unwrap();
        assert_eq!(prog, "/bin/sh");
        let invoke = || Command::new(&prog).args(&args).output().unwrap();

        // Symlink present -> canonical v1.
        assert_eq!(paths.preferred(), paths.canonical.as_deref().unwrap());
        assert_eq!(
            String::from_utf8(invoke().stdout).unwrap().trim(),
            "v1:team serve --id abc"
        );

        // Symlink removed -> canonical v1.
        fs::remove_file(&link).unwrap();
        assert_eq!(paths.preferred(), paths.canonical.as_deref().unwrap());
        assert_eq!(
            String::from_utf8(invoke().stdout).unwrap().trim(),
            "v1:team serve --id abc"
        );

        // Symlink restored to v2 while v1 exists -> still canonical v1.
        symlink(&v2, &link).unwrap();
        assert_eq!(paths.preferred(), paths.canonical.as_deref().unwrap());
        assert_eq!(
            String::from_utf8(invoke().stdout).unwrap().trim(),
            "v1:team serve --id abc"
        );

        // v1 removed (`brew cleanup`) -> falls back to stable symlink (v2).
        fs::remove_file(&v1).unwrap();
        assert_eq!(paths.preferred(), link.as_path());
        assert_eq!(
            String::from_utf8(invoke().stdout).unwrap().trim(),
            "v2:team serve --id abc"
        );

        // Both gone -> explicit exit 127.
        fs::remove_file(&link).unwrap();
        let out = invoke();
        assert_eq!(out.status.code(), Some(127));
        assert!(String::from_utf8_lossy(&out.stderr).contains("parley: executable not found"));

        // Non-symlink keeps direct program & args.
        let direct = crate::team::ExePaths::from_stable(fs::canonicalize(&v2).unwrap());
        let (prog, args) = direct.exec_command(&["team", "serve"]).unwrap();
        assert_eq!(Path::new(&prog), direct.stable.as_path());
        assert_eq!(args, ["team", "serve"]);
    }

    #[test]
    fn exe_paths_discover_recovers_symlink_when_current_exe_is_already_resolved() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let real = root.join("cellar/2.2.1/parley");
        let other = root.join("cellar/other/parley");
        let link = root.join("bin/parley");
        let fake_link = root.join("fake/parley");
        script(&real, "exit 0");
        script(&other, "exit 0");
        fs::create_dir_all(link.parent().unwrap()).unwrap();
        fs::create_dir_all(fake_link.parent().unwrap()).unwrap();
        symlink(&real, &link).unwrap();
        symlink(&other, &fake_link).unwrap();

        let resolved = fs::canonicalize(&real).unwrap();

        // Linux-like: current_exe() already resolved (/proc/self/exe), argv[0] is the symlink path.
        let via_argv0 = crate::team::ExePaths::discover(
            resolved.clone(),
            Some(link.as_os_str()),
            None,
            Some(root),
        );
        assert_eq!(via_argv0.stable, link);
        assert_eq!(via_argv0.canonical.as_deref(), Some(resolved.as_path()));

        // Linux-like: bare argv[0] resolved via PATH to the symlink pointing to the same file.
        let via_path = crate::team::ExePaths::discover(
            resolved.clone(),
            Some(std::ffi::OsStr::new("parley")),
            Some(link.parent().unwrap().as_os_str()),
            Some(root),
        );
        assert_eq!(via_path.stable, link);
        assert_eq!(via_path.canonical.as_deref(), Some(resolved.as_path()));

        // Spoofed/unrelated argv[0] pointing to a different binary must be ignored.
        let unrelated = crate::team::ExePaths::discover(
            resolved.clone(),
            Some(fake_link.as_os_str()),
            None,
            Some(root),
        );
        assert_eq!(unrelated.stable, resolved);
        assert!(unrelated.canonical.is_none());

        // Child started directly via canonical Cellar path inherits verified
        // (PARLEY_STABLE_EXE, PARLEY_CANONICAL_EXE) and falls back to v2 after cleanup.
        let v2 = root.join("cellar/2.2.2/parley");
        script(&v2, "exit 0");
        let inherited = crate::team::ExePaths::discover_with_env(
            resolved.clone(),
            Some(resolved.as_os_str()),
            None,
            Some(root),
            Some(link.as_os_str()),
            Some(resolved.as_os_str()),
        );
        assert_eq!(inherited.stable, link);
        assert_eq!(inherited.canonical.as_deref(), Some(resolved.as_path()));
        // Spoofed env vars (wrong canonical or non-matching filename) are ignored.
        let spoofed = crate::team::ExePaths::discover_with_env(
            resolved.clone(),
            Some(resolved.as_os_str()),
            None,
            Some(root),
            Some(other.as_os_str()),
            Some(other.as_os_str()),
        );
        assert!(spoofed.canonical.is_none());
        // After `brew upgrade` + `brew cleanup`, `link -> v2` and `real` is deleted:
        fs::remove_file(&link).unwrap();
        symlink(&v2, &link).unwrap();
        fs::remove_file(&real).unwrap();
        assert_eq!(inherited.preferred(), link.as_path());
    }
}

#!/bin/bash
set -eu
cd "$(dirname "$0")/../.."
umask 077
root="$PWD"
mkdir -p target
fixture=$(mktemp -d "$root/target/f.XXXXXX")
export HOME="$fixture" CFFIXED_USER_HOME="$fixture" TMPDIR="$fixture/" PATH="$fixture/bin:/usr/bin:/bin" PARLEY_MONITOR_DIRS="$fixture"
unset PARLEY_WORKER PARLEY_LOG PARLEY_DIR PARLEY_RUN PARLEY_PRIVATE PARLEY_PROJECT CODEX_HOME CLAUDE_CONFIG_DIR PI_CODING_AGENT_DIR
ulimit -c 0
cd "$fixture"
mkdir -p bin .local/state/parley/{teams,service}
for name in curl pi agy claude screen; do
    printf '#!/bin/sh\nexit 1\n' > "bin/$name"
done
cat > bin/codex <<'FAKE'
#!/bin/sh
if test -t 0; then
    printf 'Czy kontynuować?\n'
    IFS= read -r answer
    printf 'Otrzymano <%s>\n' "$answer"
    exit 0
fi
case "$*" in
  *approval_policy*)
    if test -f "$PWD/refuse"; then
      # Real Codex can exit before it consumes a full pipe.
      printf 'DO_NOT_SHOW\nNot inside a trus' >&2
      sleep .03
      printf 'ted directory and repository check is enabled.\n' >&2
      exit 1
    fi
    case "$*" in *"exec --json --sandbox read-only --ephemeral -c approval_policy=\"never\" -c mcp_servers={} -"*) ;; *) exit 2;; esac
    case "$*" in *Prośba*|*team-write*) exit 2;; esac
    task=$(cat)
    echo '{"type":"item.completed","item":{"type":"reasoning","text":"HIDDEN"}}'
    case "$task" in
      czekaj) sleep 20;;
      błąd) echo '{"type":"turn.failed"}'; exit 0;;
      odmowa) exit 3;;
      "inna przyczyna") echo 'Authentication failed. DO_NOT_SHOW' >&2; exit 1;;
      "duży błąd") head -c 100000 /dev/zero >&2; echo 'Not inside a trusted directory' >&2; exit 1;;
      "brak końca") echo '{"type":"item.completed","item":{"type":"agent_message","text":"partial"}}';exit 0;;
      *Prośba*'!nie uruchamiaj $(echo 42)'*'Odpowiedź Łódź'*'Kolejne pytanie') answer=Kontynuacja;;
      Prośba*'!nie uruchamiaj $(echo 42)') answer='Odpowiedź Łódź';;
      *) exit 1;;
    esac
    printf '{"type":"item.completed","item":{"type":"agent_message","text":"%s"}}\n' "$answer"
    echo '{"type":"turn.completed"}'
    exit 0;;
esac
read -r task || :
case "$task" in *czekaj*) sleep 20;; esac
echo '{"type":"thread.started","thread_id":"a1"}'
echo '{"type":"item.completed","item":{"type":"agent_message","text":"OK fixture"}}'
FAKE
cat > bin/screen <<'SCREEN'
#!/bin/sh
case "$1" in
    -ls) if test -f "$HOME/active"; then cat "$HOME/active"; fi ;;
    -c) echo "234.$4 (Detached)" > "$HOME/active" ;;
    -r) echo "Połączono" ;;
    -d) test -f "$HOME/active" ;;
    -S) test "$4" = "quit" && : > "$HOME/active" ;;
    *) exit 1 ;;
esac
SCREEN
cat > bin/claude <<'FAKE'
#!/bin/sh
case "$*" in *"--print --output-format json"*"--permission-mode dontAsk --tools Read,Grep,Glob --model test") ;; *) exit 1;; esac
test "$(cat)" = Pytanie || exit 1
echo '{"type":"result","subtype":"success","is_error":false,"result":"Odpowiedź Łódź"}'
FAKE
cat > bin/pi <<'FAKE'
#!/bin/sh
case "$*" in *"--mode json --offline"*"--tools read,grep,find,ls --provider lmstudio -p --model test"*) ;; *) exit 1;; esac
echo '{"type":"session","id":"aaaa0000-0000-0000-0000-000000000001"}'
case "$*" in
  *"--session aaaa0000-0000-0000-0000-000000000001") test "$(cat)" = Dalej || exit 1
    echo '{"type":"message_end","message":{"role":"assistant","errorMessage":null,"stopReason":"stop","content":[{"type":"text","text":"Wznowiono"}]}}';exit 0;;
esac
test "$(cat)" = Pytanie || exit 1
echo '{"type":"message_end","message":{"role":"assistant","stopReason":"stop","content":[{"type":"thinking","text":"HIDDEN"},{"type":"text","text":"Odpowiedź Łódź"}]}}'
FAKE
mkdir -p opt/homebrew/bin
printf '#!/bin/sh\nexit 8\n' > opt/homebrew/bin/parley
chmod 755 opt/homebrew/bin/parley
cat > bin/admin-parley <<'FAKE'
#!/bin/sh
set -eu
unit="$HOME/Library/LaunchAgents/org.parley.runtime.plist"
template() {
    printf '<plist><dict>\n<key>ProgramArguments</key><array><string>%s</string><string>service</string><string>run</string></array>\n<key>RunAtLoad</key><true/>\n</dict></plist>\n' "$HOME/opt/homebrew/bin/parley"
}
case "$*" in
    "service install --dry-run macos") : > "$HOME/template-called"; template;;
    "service install") mkdir -p "$HOME/Library/LaunchAgents"; (set -C; template >"$unit");chmod 600 "$unit";;
    "service uninstall") : > "$HOME/uninstall-called"; test "$(cat "$unit")" = "$(template)" && unlink "$unit";;
    "service status") : > "$HOME/status-called"; q=0; if test -f "$HOME/busy";then q=1;fi;echo '{"status":"running","version":1,"queued":'$q'}';;
    *) exit 1;;
esac
FAKE
cat > bin/launchctl <<'FAKE'
#!/bin/sh
set -eu
test ! -f "$HOME/denied" || exit 1
domain="gui/$(id -u)"
label=org.parley.runtime
unit="$HOME/Library/LaunchAgents/$label.plist"
case "$*" in
    "print $domain/$label")
        test -f "$HOME/loaded" || exit 113
        if test -f "$HOME/swap"; then
            mv -f "$HOME/swap" "$HOME/opt/homebrew/Cellar/parley/0.17.0/bin/parley"
        fi
        echo "path = $unit"
        if test -f "$HOME/program"; then cat "$HOME/program"
        else echo "program = $HOME/opt/homebrew/bin/parley"; fi ;;
    "bootstrap $domain $unit") : > "$HOME/loaded";;
    "bootout $domain/$label") unlink "$HOME/loaded";;
    *) exit 1;;
esac
FAKE
chmod 700 bin/*
bash "$root/desktop/Checks/fixture.sh" "$root"
cat > .local/state/parley/service/policy.json <<JSON
{"demo":{"path":"$fixture","observe":true,"tasks":{"slow":{"agents":[{"name":"Jan","backend":"codex","task":"czekaj"}]},"audit":{"mcp":"read","agents":[{"name":"Ada","backend":"codex","task":"Przejrzyj opis"}]}}}}
JSON
# Separate fake administration database. The real fixture daemon gets a fresh schema.
db=.local/state/parley/service/state.sqlite
sqlite3 "$db" 'PRAGMA user_version=1; CREATE TABLE jobs(request TEXT,status TEXT);'
chmod 600 "$db"
sqlite3 "$db" "INSERT INTO jobs VALUES ('old','coordinator_finished');"
cp "$db" running.sqlite
sqlite3 running.sqlite "INSERT INTO jobs VALUES ('one','running');"
"$root/target/testswift" --admin
# Only the FIXTURE entry point may exercise diagnose automatically.
mv denied checked-denial
mv status-called checked-status
probe_diagnose() {
    local output rc=0
    output=$("$root/target/testswift" --opt-in diagnose 2>&1) || rc=$?
    [[ "$output" == "$1" ]]
    if [[ "$1" == PASS ]];then test "$rc" = 0;else test "$rc" = 1;fi
    test ! -e status-called
    test ! -e uninstall-called
}
probe_diagnose 'FAIL diagnose'
: > loaded
probe_diagnose PASS
chmod -h 777 .local/bin/parley-service
probe_diagnose 'FAIL diagnose'
chmod -h 755 .local/bin/parley-service
chmod +a 'everyone allow add_file' .local/bin
probe_diagnose 'FAIL diagnose'
chmod -N .local/bin
probe_diagnose PASS
for folder in opt/homebrew/{bin,Cellar}; do
    chmod +a 'everyone allow add_file' "$folder"
    probe_diagnose 'FAIL diagnose'
    chmod -N "$folder"
done
binary=opt/homebrew/Cellar/parley/0.17.0/bin/parley
chmod +a 'everyone allow write' "$binary"
probe_diagnose 'FAIL diagnose'
chmod -N "$binary"
probe_diagnose PASS
mv loaded checked-loaded
echo "OK • diagnose na atrapach, uprawnienia dowiązania i lista kontroli dostępu"
mv "$db" admin.sqlite
for ((i=0;i<1100;i++)); do
    printf '{"version":1,"id":"native%s","parley_id":"team%s","cwd":"%s","coordinator":"codex","private":true,"jobs":[{"profile":{"name":"Ada","parent":"Jan","backend":"codex","model":"small","role":"Redakcja"},"info":{"name":"Ada","backend":"codex","status":"done"},"activity":{"task":"Przejrzyj opis","file":"README.md"},"result":"Gotowe password=HIDDEN","usage":{"input":47,"cached":3,"output":10,"total":57}}]}\n' "$i" "$i" "$fixture" > ".local/state/parley/teams/native$i.json"
done
cli=/opt/homebrew/bin/parley
printf '{"version":1,"id":"restore","parley_id":"resume0","cwd":"%s","coordinator":"codex","private":true,"jobs":[]}' "$fixture" > .local/state/parley/teams/restore.json
"$cli" memory enable --local-only --no-semantic >/dev/null
for payload in '{"hook_event_name":"UserPromptSubmit","prompt":"Plan miasta","turn_id":"test","session_id":"fixture"}' '{"hook_event_name":"Stop","last_assistant_message":"Gotowy","turn_id":"test","session_id":"fixture"}'; do
    echo "$payload" | PARLEY_RUN=sample PARLEY_PROJECT="$fixture" "$cli" team hook codex >/dev/null
done
key=$(basename .local/state/parley/projects/*)
mkdir -p ".local/state/parley/logs/$key"
echo '{"event":"turn_finished","team_id":"sample","agent":"Jan","backend":"codex","status":"done","usage":{"total":83},"ts_ms":12345}' > ".local/state/parley/logs/$key/sample.jsonl"
test "$("$cli" --version)" = "parley 0.17.0"
"$cli" service run &
daemon=$!
trap 'kill "$daemon" 2>/dev/null || true; wait "$daemon" || true' EXIT
for ((i=0;i<50;i++)); do
    if "$cli" service status >/dev/null 2>&1; then break; fi
    sleep .1
done
"$cli" service status
for mode in service monitor; do
    test "$("$root/target/parley-check" --opt-in "$mode" 2>&1)" = PASS
done
"$root/target/testswift"

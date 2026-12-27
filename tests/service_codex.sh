# Child CLI for both an ordinary queued audit and the coordinator's consultation.
case "$*" in
  *"--sandbox read-only"*)
    if test -f live; then
        echo "$PPID" > server.pid
        echo "$$" > reader.pid
        exec /bin/sleep 8
    fi
    test ! -f busy || exec /bin/sleep 5
    case "$(/bin/cat)" in *ask_the_user*)
        printf '%s\n' '{"type":"item.completed","item":{"type":"agent_message","text":"{\"parley\":1,\"confirm\":\"SECRET?\"}"}}'
        echo '{"type":"turn.completed"}'
        exit 0 ;;
    esac
    echo '{"type":"item.completed","item":{"type":"agent_message","text":"read reply"}}'
    echo '{"type":"turn.completed"}'
    exit 0 ;;
esac
test ! -t 0 && test ! -t 1 && test ! -t 2 || exit 1
test "$PWD" = "$HOME/repo"
test "$PARLEY_PRIVATE:$PARLEY_LOG" = 1:0
test -z "${PARLEY_RUN:-}${PARLEY_LAUNCH:-}"
test "$(/bin/cat)" = SECRET_PROMPT
case "$*" in *SECRET*|*--team-write*|*bypass*) exit 1 ;; esac
test "$1 $2 $3 $4 $5 $6" = "--no-daemon --disable multi_agent --disable multi_agent_v2 -c"
config=$7
shift 7
test "$*" = 'exec --json --sandbox workspace-write --ephemeral -c approval_policy="never" -c sandbox_workspace_write.writable_roots=[] -c sandbox_workspace_write.network_access=false -c sandbox_workspace_write.exclude_slash_tmp=true -c sandbox_workspace_write.exclude_tmpdir_env_var=true -'
echo start >> calls
echo SECRET_STDERR >&2
mode=normal
if test -f mode; then mode=$(/bin/cat mode); fi
if test "$mode" != missing_team && test "$mode" != direct_question; then
    # Use the actual required server from the launcher's config, with no shell eval.
    case "$config" in mcp_servers.parley_team=*required=true*) ;; *) exit 1;; esac
    exe=${config#*command=\"}
    exe=${exe%%\"*}
    args=${config#*args=[}
    args=${args%%]*}
    if test "$mode" = busy; then : > busy; else /bin/rm -f busy; fi
    if test "$mode" = probe; then
        echo '{"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}' |
            "$exe" $(printf '%s' "$args" | /usr/bin/tr -d '"' | /usr/bin/tr ',' ' ') > probe.out
    fi
    echo "$$" > codex.pid
    : > team.out
    {
        echo '{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"capabilities":{"elicitation":{}}}}'
        echo '{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"spawn","_meta":{"threadId":"native"},"arguments":{"agents":[{"name":"reader","backend":"codex","model":"test-gpt","effort":"high","task":"review","persistent":false}]}}}'
        if test "$mode" = probe || test "$mode" = combined; then
            echo '{"jsonrpc":"2.0","id":6,"method":"tools/call","params":{"name":"spawn","arguments":{"agents":[{"name":"request","backend":"codex","model":"test-gpt","effort":"high","task":"ask_the_user","persistent":false}]}}}'
            echo '{"jsonrpc":"2.0","id":7,"method":"tools/call","params":{"name":"wait","arguments":{"name":"request"}}}'
        fi
        if test "$mode" = access; then
            echo '{"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"update","arguments":{"save_template":"forbidden"}}}'
            echo '{"jsonrpc":"2.0","id":5,"method":"tools/call","params":{"name":"update","arguments":{"team_permissions":"workspace-write"}}}'
            echo '{"jsonrpc":"2.0","id":6,"method":"tools/call","params":{"name":"spawn","arguments":{"agents":[{"name":"writer","backend":"codex","model":"test-gpt","effort":"high","task":"edit","persistent":false,"permissions":"workspace-write"}]}}}'
            echo '{"jsonrpc":"2.0","id":7,"method":"tools/call","params":{"name":"wait","arguments":{"name":"writer"}}}'
        fi
        if test "$mode" != busy; then
            echo '{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"wait","arguments":{"name":"reader"}}}'
            n=0
            case "$mode" in probe|access|combined) last='"id":7' ;; *) last='read reply' ;; esac
            until /usr/bin/grep -q 'read reply' team.out && /usr/bin/grep -q "$last" team.out; do
                /bin/sleep 0.02
                n=$((n+1))
                test "$n" -lt 100
            done
        fi
    } | "$exe" $(printf '%s' "$args" | /usr/bin/tr -d '"' | /usr/bin/tr ',' ' ') > team.out || test "$mode" = probe
    /usr/bin/grep -q parley_team team.out
    if test "$mode" != busy; then /usr/bin/grep -q 'read reply' team.out; fi
    : > consulted
fi
if test "$mode" = lingering; then
    # Deliberately keep the inherited slot after the leader exits.
    (trap '' TERM; /bin/sleep 4; echo late > late) &
fi
echo "$PPID" > runner
trap '' TERM
echo "$$" > pid
n=0
while test -f hold && ! test -f release; do
    /bin/sleep 0.05
    n=$((n+1))
    test "$n" -lt 240
done
echo '{"type":"turn.started"}'
case "$mode" in
    reconnect)
        echo '{"type":"error","message":"reconnecting"}'
        echo '{"type":"item.completed","item":{"type":"agent_message","text":"SECRET_RESULT"}}' ;;
    empty) echo '{"type":"turn.completed"}'; exit 0 ;;
    combined) printf '%s\n' '{"type":"item.completed","item":{"type":"agent_message","text":"{\"parley\":1,\"confirm\":\"SECRET_COORDINATOR?\"}"}}' ;;
    question|direct_question) printf '%s\n' '{"type":"item.completed","item":{"type":"agent_message","text":"{\"parley\":1,\"confirm\":\"SECRET?\"}"}}' ;;
    *) echo '{"type":"item.completed","item":{"type":"agent_message","text":"SECRET_RESULT"}}' ;;
esac
case "$mode" in
    partial) exit 0 ;;
    truncated) echo '{"type":"turn.completed","stop_reason":"max_tokens"}'; exit 0 ;;
    checklist) echo '{"type":"item.completed","item":{"type":"todo_list"}}' ;;
    error) echo '{"type":"turn.failed","error":{"message":"SECRET"}}' ;;
    denied) echo '{"type":"turn.failed","error":{"code":"permission_denied","message":"SECRET"}}'; exit 1 ;;
    limit) echo '{"type":"error","code":"rate_limit_error"}' ;;
esac
echo '{"type":"turn.completed"}'
test "$mode" != nonzero

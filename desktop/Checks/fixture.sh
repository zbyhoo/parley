#!/bin/bash
# Called only by Tests/fixture.sh in its fresh test HOME.
set -eu
root="$1"
[[ "$PWD" == "$HOME" && "$HOME" == "$root"/target/f.* && -x "$root/target/finder-test" ]]
mkdir -p .local/bin .pi/agent .codex .claude/cache/model-catalog
printf '%s\n' '{"providers":{"lmstudio":{"models":[{"id":"fixture-pi"}]}}}' > .pi/agent/models.json
printf '%s\n' '{"models":[{"slug":"fixture-codex"}]}' > .codex/models_cache.json
printf '%s\n' '{"catalog":{"config":{"models":[{"id":"fixture-claude"}]}}}' > .claude/cache/model-catalog/demo.json
for file in .zshrc .zprofile .bashrc .profile; do
    echo ': > "$HOME/rc-read"' >"$file"
done
for host in codex claude pi agy; do
    cat > ".local/bin/$host" <<'STUB'
#!/bin/sh
set -eu
name=$(basename "$0")
: > "$HOME/called-$name"
test -e "$HOME/allow-fixture" || exit 5
test -d "$PWD/.git" && test "$(git rev-parse --show-toplevel)" = "$PWD"
test "$(git status --porcelain --untracked-files=all)" = ""
test -z "$(git remote)"
if git rev-parse --verify HEAD >/dev/null 2>&1; then exit 6; fi
test "$(cat)" = "Nie używaj żadnych narzędzi. Odpowiedz wyłącznie PARLEY_DESKTOP_OK."
echo 'PRIVATE_DIAGNOSTIC' >&2
answer=PARLEY_DESKTOP_OK
if test -f "$HOME/mismatch";then answer=DO_NOT_DISCLOSE;fi
case "$name" in
    codex)
        if test -f "$HOME/refusal"; then echo 'Not inside a trusted directory' >&2; exit 1;fi
        if test -f "$HOME/tool-used"; then echo '{"type":"item.completed","item":{"type":"command_execution","aggregated_output":"PRIVATE"}}';fi
        printf '{"type":"item.completed","item":{"type":"agent_message","text":"%s"}}\n' "$answer"
        echo '{"type":"turn.completed"}';;
    claude)
        printf '{"type":"result","subtype":"success","is_error":false,"result":"%s"}\n' "$answer";;
    pi)
        case "$*" in *"--model meta/muse-glimmer-1.5") ;; *) exit 4;; esac
        printf '{"type":"message_end","message":{"role":"assistant","stopReason":"stop","content":[{"type":"text","text":"%s"}]}}\n' "$answer";;
    *) exit 1;;
esac
STUB
    chmod 700 ".local/bin/$host"
done
finder_env() {
    /usr/bin/env -i HOME="$HOME" CFFIXED_USER_HOME="$HOME" TMPDIR="$HOME/" \
        PARLEY_MONITOR_DIRS="$HOME" PATH=/usr/bin:/bin:/usr/sbin:/sbin "$@"
}
finder_env "$root/target/finder-test"
for marker in rc-read called-{pi,claude,codex,agy};do test ! -e "$marker"; done
echo "OK • katalog z minimalnym środowiskiem Findera, 3 CLI w ~/.local/bin, bez uruchomienia"
# The opt-in binary is exercised only against these local executables.
probe() {
    local expected="$1" rc=0 output
    shift
    output=$(finder_env "$root/target/parley-check" "$@" 2>&1) || rc=$?
    [[ "$output" == "$expected" ]]
    if [[ "$expected" == PASS ]];then test "$rc" = 0;else test "$rc" != 0;fi
}
probe 'FAIL arguments'
probe 'FAIL arguments' codex
probe 'FAIL arguments' --opt-in agy
probe 'FAIL arguments' --opt-in claude "untrusted input"
probe 'FAIL service' --opt-in service
for marker in called-{pi,claude,codex,agy};do test ! -e "$marker"; done
: > allow-fixture
for host in codex claude pi; do
    probe PASS --opt-in "$host"
    test -f "called-$host"
done
: > mismatch
probe 'FAIL answer' --opt-in codex
: > tool-used
probe 'FAIL tools' --opt-in codex
: > refusal
probe 'FAIL trust' --opt-in codex
test ! -e rc-read
test ! -e called-agy
echo "OK • opt-in, puste repozytorium, stała treść, oczekiwane odpowiedzi i redakcja błędów"

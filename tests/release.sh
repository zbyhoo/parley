#!/usr/bin/env bash
#
# Izolowane testy packaging/release.sh bez sieci (bash 3.2+, macOS i Linux).
# Git działa między katalogami tymczasowymi wyłącznie przez protokół file.
# Atrapy rejestrują próby publikacji i zastępują gh, brew, curl, makepkg,
# cargo, python3 oraz zagnieżdżone tests/release.sh.
#
set -euo pipefail

REPO_ROOT="$(cd "$(dirname "$0")/.." && pwd)"
REAL_GIT="$(command -v git)"
export REAL_PYTHON="$(command -v python3)"
[ -n "$REAL_GIT" ] || { echo "błąd: brak 'git' w PATH" >&2; exit 1; }

TEST_ROOT="$(mktemp -d "${TMPDIR:-/tmp}/parley-release-test.XXXXXX")"
trap 'rm -rf "$TEST_ROOT"' EXIT

export HOME="$TEST_ROOT/home"
export XDG_CONFIG_HOME="$HOME/.config"
export GIT_CONFIG_NOSYSTEM=1
export GIT_ALLOW_PROTOCOL=file
unset GIT_DIR GIT_WORK_TREE GIT_INDEX_FILE GIT_CONFIG_GLOBAL GIT_COMMON_DIR GIT_CONFIG_COUNT GIT_CONFIG_PARAMETERS
mkdir -p "$HOME" "$XDG_CONFIG_HOME"
cat > "$HOME/.gitconfig" <<'GITCFG'
[user]
	name = Parley Test
	email = test@parley.invalid
[commit]
	gpgsign = false
[tag]
	gpgsign = false
GITCFG

MOCK_BIN="$TEST_ROOT/bin"
mkdir -p "$MOCK_BIN"

sha256_file() {
  if command -v sha256sum >/dev/null 2>&1; then
    sha256sum "$1" | awk '{print $1}'
  else
    shasum -a 256 "$1" | awk '{print $1}'
  fi
}

# ───────────────────────── Atrapy narzędzi ─────────────────────────

cat > "$MOCK_BIN/git" <<'MOCK_GIT'
#!/usr/bin/env bash
set -euo pipefail

for arg in "$@"; do
  case "$arg" in
    ssh://aur@aur.archlinux.org/parley-ai.git)
      echo "default_aur_clone" >> "$MOCK_STATE/events.log"
      exit 99
      ;;
    http://*|https://*|ssh://*|git@*|git://*)
      echo "mock git: zablokowano adres sieciowy: $arg" >&2
      exit 99
      ;;
  esac
done

c_dir=""
subcmd=""
i=1
while [ "$i" -le "$#" ]; do
  arg="${!i}"
  case "$arg" in
    -C)
      i=$((i + 1))
      [ "$i" -le "$#" ] && c_dir="${!i}"
      ;;
    -c|--git-dir|--work-tree)
      i=$((i + 1))
      ;;
    --git-dir=*|--work-tree=*|--bare|--no-pager)
      ;;
    -*)
      ;;
    *)
      subcmd="$arg"
      break
      ;;
  esac
  i=$((i + 1))
done

case "$subcmd" in
  push|fetch|clone|ls-remote)
    if [ "${MOCK_FORBID_EXTERNAL:-0}" = 1 ]; then
      echo "forbidden_git $*" >> "$MOCK_STATE/events.log"
      echo "mock git: operacja zdalna '$subcmd' niedozwolona w --dry-run" >&2
      exit 98
    fi
    ;;
esac

if [ "$subcmd" = "tag" ]; then
  case " $* " in
    *" -a "*|*" -f "*|*" --force "*)
      echo "git_tag $*" >> "$MOCK_STATE/events.log"
      ;;
  esac
fi

if [ "$subcmd" = "add" ]; then
  echo "git_add $*" >> "$MOCK_STATE/events.log"
fi

if [ "$subcmd" = "push" ]; then
  target="origin"
  case "$c_dir" in
    */tap) target="tap" ;;
    */aur) target="aur" ;;
  esac
  echo "$target | git $*" >> "$MOCK_STATE/git_push.log"
  echo "git_push:$target $*" >> "$MOCK_STATE/events.log"
  case ",${MOCK_FAIL_PUSH:-}," in
    *,"$target",*|*,all,*)
      echo "mock git push: symulowany błąd ($target)" >&2
      exit 1
      ;;
  esac
fi

exec "$REAL_GIT" "$@"
MOCK_GIT

cat > "$MOCK_BIN/gh" <<'MOCK_GH'
#!/usr/bin/env bash
set -euo pipefail

echo "gh $*" >> "$MOCK_STATE/gh.log"
if [ "${MOCK_FORBID_EXTERNAL:-0}" = 1 ]; then
  echo "mock gh: wywołanie niedozwolone w --dry-run: $*" >&2
  exit 98
fi

case "$1" in
  auth)
    [ "$*" = "auth status --hostname github.com" ] || exit 2
    echo auth >> "$MOCK_STATE/events.log"
    [ "$MOCK_GH_ERROR" != auth ] || exit 4
    exit 0 ;;
  api)
    case "$2" in
      "repos/test/parley/actions/workflows/ci.yml/runs?branch=main&event=push&head_sha=$MOCK_SHA&per_page=1")
        echo ci >> "$MOCK_STATE/events.log"
        sha="$MOCK_SHA"; status=completed; conclusion=success
        case "$MOCK_CI" in
          missing) echo '{"workflow_runs":[]}'; exit 0 ;;
          offline) exit 1 ;;
          wrong_sha) sha=other ;;
          pending) status=in_progress ;;
          failed) conclusion=failure ;;
        esac
        printf '{"workflow_runs":[{"id":42,"head_sha":"%s","status":"%s","conclusion":"%s","event":"push","head_branch":"main"}]}\n' "$sha" "$status" "$conclusion" ;;
      "repos/test/parley/actions/runs/42/jobs?per_page=100")
        linux=success; mac=success
        case "$MOCK_CI" in
          linux_failed) linux=failure ;;
          mac_skipped) mac=skipped ;;
          no_mac) echo '{"jobs":[{"name":"Linux","status":"completed","conclusion":"success"}]}'; exit 0 ;;
        esac
        printf '{"jobs":[{"name":"Linux","status":"completed","conclusion":"%s"},{"name":"macOS","status":"completed","conclusion":"%s"}]}\n' "$linux" "$mac" ;;
      "repos/test/parley/releases?per_page=100"|"repos/test/homebrew-parley/releases?per_page=100")
        [ "$3" = --paginate ] && [ "$4" = --jq ] && [ "$5" = '.[].tag_name' ] || exit 2
        repo=${2#repos/}; repo=${repo%%/releases*}
        [ "$MOCK_GH_ERROR" != "$repo" ] || exit 1
        for marker in "$MOCK_STATE/gh-releases/${repo//\//_}__"*; do
          if [ -f "$marker" ]; then cat "$marker"; fi
        done ;;
      *) echo "mock gh: nieznany URL $2" >&2; exit 2 ;;
    esac
    exit 0 ;;
esac

[ "${1:-}" = "release" ] && [ "$#" -ge 3 ] || { echo "mock gh: nieobsługiwane polecenie: $*" >&2; exit 2; }
action="$2"
tag="$3"
shift 3

repo=""
verify_tag=0
while [ "$#" -gt 0 ]; do
  case "$1" in
    --repo) repo="$2"; shift 2 ;;
    --repo=*) repo="${1#--repo=}"; shift ;;
    --title|--notes) shift 2 ;;
    --verify-tag) verify_tag=1; shift ;;
    *) shift ;;
  esac
done

[ -n "$tag" ] && [ -n "$repo" ] || { echo "mock gh: brak tagu lub --repo" >&2; exit 2; }
key="$(printf '%s__%s' "$repo" "$tag" | tr '/:' '__')"
mkdir -p "$MOCK_STATE/gh-releases"
marker="$MOCK_STATE/gh-releases/$key"

case "$action" in
  create)
    [ "$verify_tag" = 1 ] || { echo "mock gh: wymagane --verify-tag" >&2; exit 2; }
    echo "gh_release_create:$repo:$tag" >> "$MOCK_STATE/events.log"
    if [ "${MOCK_FAIL_GH_CREATE:-0}" = 1 ]; then
      echo "mock gh: symulowany błąd tworzenia GitHub Release" >&2
      exit 1
    fi
    if [ -f "$marker" ]; then
      echo "mock gh: release $tag w $repo już istnieje" >&2
      exit 1
    fi
    "$REAL_GIT" --git-dir="$MOCK_ORIGIN_BARE" rev-parse -q --verify "refs/tags/${tag}" >/dev/null \
      || { echo "mock gh: brak tagu $tag w origin (--verify-tag)" >&2; exit 1; }
    printf '%s\n' "$tag" > "$marker"
    ;;
  *)
    echo "mock gh: nieznana akcja release '$action'" >&2
    exit 2
    ;;
esac
MOCK_GH

cat > "$MOCK_BIN/brew" <<'MOCK_BREW'
#!/usr/bin/env bash
set -euo pipefail

echo "brew $*" >> "$MOCK_STATE/brew.log"
echo "brew $*" >> "$MOCK_STATE/events.log"
if [ "${MOCK_FORBID_EXTERNAL:-0}" = 1 ] || [ "${MOCK_FAIL_BREW:-0}" = 1 ]; then
  echo "mock brew: wywołanie zablokowane: $*" >&2
  exit 1
fi
MOCK_BREW

cat > "$MOCK_BIN/curl" <<'MOCK_CURL'
#!/usr/bin/env bash
set -euo pipefail

echo "curl $*" >> "$MOCK_STATE/curl.log"
echo "curl" >> "$MOCK_STATE/events.log"
if [ "${MOCK_FORBID_EXTERNAL:-0}" = 1 ]; then
  echo "mock curl: wywołanie niedozwolone w --dry-run" >&2
  exit 98
fi

out=""
url=""
while [ "$#" -gt 0 ]; do
  case "$1" in
    -o|--output) out="$2"; shift 2 ;;
    --retry|--retry-delay) shift 2 ;;
    -*) shift ;;
    *) url="$1"; shift ;;
  esac
done

[ -n "$out" ] && [ -n "$url" ] || { echo "mock curl: brak -o lub URL" >&2; exit 2; }
if [ "${MOCK_INTERLEAVE_TAG:-}" ]; then
  # W czasie pobierania starszej wersji w tym samym katalogu kończy się
  # drugie wydanie. Oba działają na tych samych lokalnych repozytoriach bare.
  newer="$MOCK_INTERLEAVE_TAG"
  unset MOCK_INTERLEAVE_TAG
  bash "$MOCK_STATE/../work/packaging/release.sh" --publish-tag "$newer"
fi
case "$url" in
  https://github.com/*/archive/refs/tags/v*.tar.gz)
    tag="${url##*/}"
    tag="${tag%.tar.gz}"
    ver="${tag#v}"
    "$REAL_GIT" --git-dir="$MOCK_ORIGIN_BARE" rev-parse -q --verify "refs/tags/${tag}^{commit}" >/dev/null \
      || { echo "mock curl: brak tagu $tag w origin" >&2; exit 22; }
    ref="refs/tags/${tag}"
    case "$MOCK_TAR" in
      wrong) ref="$("$REAL_GIT" --git-dir="$MOCK_ORIGIN_BARE" commit-tree "$ref^{tree}" -m wrong)" ;;
      missing) ref="$ref^{tree}" ;;
    esac
    "$REAL_GIT" --git-dir="$MOCK_ORIGIN_BARE" archive --format=tar.gz --prefix="parley-${ver}/" -o "$out" "$ref"
    ;;
  *)
    echo "mock curl: nieobsługiwany URL offline: $url" >&2
    exit 99
    ;;
esac
MOCK_CURL

cat > "$MOCK_BIN/makepkg" <<'MOCK_MAKEPKG'
#!/usr/bin/env bash
set -euo pipefail

echo "makepkg $*" >> "$MOCK_STATE/makepkg.log"
if [ "${1:-}" = "--printsrcinfo" ]; then
  [ -f PKGBUILD ] || { echo "mock makepkg: brak PKGBUILD" >&2; exit 1; }
  pkgver="$(awk -F= '/^pkgver=/{print $2; exit}' PKGBUILD)"
  pkgname="$(awk -F= '/^pkgname=/{print $2; exit}' PKGBUILD)"
  sha="$(awk -F"'" '/^sha256sums=/{print $2; exit}' PKGBUILD)"
  printf 'pkgbase = %s\n\tpkgver = %s\n\tpkgrel = 1\n\tsha256sums = %s\n\npkgname = %s\n' \
    "$pkgname" "$pkgver" "$sha" "$pkgname"
  exit 0
fi
echo "mock makepkg: nieobsługiwane argumenty: $*" >&2
exit 2
MOCK_MAKEPKG

cat > "$MOCK_BIN/cargo" <<'MOCK_CARGO'
#!/usr/bin/env bash
set -euo pipefail

echo "cargo $*" >> "$MOCK_STATE/cargo.log"
sub="${1:-}"
shift
case "$sub" in
  metadata)
    echo "cargo_metadata $*" >> "$MOCK_STATE/events.log"
    [ "$*" = "--locked --format-version 1" ] || exit 2
    toml_ver="$(awk -F'"' '/^version[ \t]*=/{print $2; exit}' Cargo.toml)"
    lock_ver="$(awk -F'"' '
      $0 == "[[package]]" { in_pkg=1; name=""; next }
      in_pkg && /^name = / { name=$2; next }
      in_pkg && /^version = / && name == "parley" { print $2; exit }
    ' Cargo.lock)"
    [ -n "$toml_ver" ] && [ "$toml_ver" = "$lock_ver" ] \
      || { echo "mock cargo metadata: Cargo.lock ($lock_ver) != Cargo.toml ($toml_ver)" >&2; exit 101; }
    echo '{"packages":[],"workspace_members":[],"version":1}'
    ;;
  test)
    echo "cargo_test $*" >> "$MOCK_STATE/events.log"
    [ "$#" = 1 ] && [ "$1" = --locked ] || exit 2
    case "$MOCK_CHANGE" in
      commit) "$REAL_GIT" commit --quiet --allow-empty -m changed ;;
      branch) "$REAL_GIT" checkout -q -b other ;;
      file) echo changed >> src/main.rs ;;
      remote)
        "$REAL_GIT" clone -q "$MOCK_ORIGIN_BARE" "$MOCK_STATE/other"
        "$REAL_GIT" -C "$MOCK_STATE/other" commit --quiet --allow-empty -m concurrent
        "$REAL_GIT" -C "$MOCK_STATE/other" push -q origin main
        "$REAL_GIT" -C "$MOCK_STATE/other" rev-parse HEAD > "$MOCK_STATE/concurrent"
        ;;
    esac
    if [ "${MOCK_FAIL_CARGO_TEST:-0}" = 1 ]; then
      echo "mock cargo test: symulowany błąd testów" >&2
      exit 101
    fi
    ;;
  build)
    [ "$*" = "--locked --release --bin parley" ] || exit 2
    out="${CARGO_TARGET_DIR:-target}/release"
    mkdir -p "$out"
    printf '#!/bin/sh\necho "parley 0.19.0"\n' > "$out/parley"
    chmod +x "$out/parley"
    ;;
  *)
    echo "mock cargo: nieobsługiwane podpolecenie: $*" >&2
    exit 2
    ;;
esac
MOCK_CARGO

cat > "$MOCK_BIN/python3" <<'MOCK_PYTHON'
#!/usr/bin/env bash
set -euo pipefail

# Walidacja odpowiedzi API i wersji używa Pythona na lokalnych danych.
if [ "$1" = -I ] && { [ "$2" = -c ] || [ "$2" = - ]; }; then exec "$REAL_PYTHON" "$@"; fi
echo "python3 $*" >> "$MOCK_STATE/python3.log"
echo "python_test $*" >> "$MOCK_STATE/events.log"
[ "$#" = 4 ] && [ "$*" = "-B -m unittest tests/test_parley_inbox.py" ] || exit 2
if [ "${MOCK_FAIL_PYTHON_TEST:-0}" = 1 ]; then
  echo "mock python3: symulowany błąd unittest" >&2
  exit 1
fi
MOCK_PYTHON

for provider in claude codex agy; do
  cat > "$MOCK_BIN/$provider" <<'MOCK_PROVIDER'
#!/usr/bin/env bash
echo "testy wydania nie mogą uruchamiać CLI dostawców" >&2
exit 97
MOCK_PROVIDER
done

chmod +x "$MOCK_BIN/"*
export REAL_GIT
export PATH="$MOCK_BIN:$PATH"

# ───────────────────────── Pomocniki asercji ─────────────────────────

fail() {
  echo "FAIL: $*" >&2
  exit 1
}

assert_eq() {
  if [ "$1" != "$2" ]; then
    fail "oczekiwano '$2', otrzymano '$1' (${3:-})"
  fi
}

assert_contains() {
  case "$1" in
    *"$2"*) ;;
    *) fail "tekst nie zawiera '$2': $1" ;;
  esac
}

LAST_OUT=""
expect_ok() {
  local out rc=0
  out="$("$@" 2>&1)" || rc=$?
  if [ "$rc" -ne 0 ]; then
    echo "$out" >&2
    fail "polecenie zakończyło się kodem $rc: $*"
  fi
  LAST_OUT="$out"
}

expect_fail() {
  local reason="$1"
  shift
  local out rc=0
  out="$("$@" 2>&1)" || rc=$?
  if [ "$rc" -eq 0 ]; then
    echo "$out" >&2
    fail "oczekiwano błędu ($reason), ale polecenie zakończyło się kodem 0"
  fi
  LAST_OUT="$out"
}

event_line() {
  awk -v pre="$1" 'index($0, pre) == 1 { print NR; exit }' "$MOCK_STATE/events.log"
}

event_count() {
  awk -v pre="$1" 'index($0, pre) == 1 { n++ } END { print n + 0 }' "$MOCK_STATE/events.log"
}

assert_release() {
  local marker="$MOCK_STATE/gh-releases/test_parley__v0.19.0"
  [ -f "$marker" ] || fail "brak GitHub Release test/parley v0.19.0"
  assert_eq "$(cat "$marker")" "v0.19.0" "tag wydania GitHub"
}

assert_pushes() {
  assert_eq "$(event_count 'git_push:origin ')" "$1" "liczba prób wysłania main i tagu"
  assert_eq "$(event_count 'git_push:tap ')" "$2" "liczba prób wysłania Homebrew"
  assert_eq "$(event_count 'git_push:aur ')" "$3" "liczba prób wysłania AUR"
}

CASE_NUM=0
CASE_DIR=""
WORK=""

setup_fixture() {
  CASE_NUM=$((CASE_NUM + 1))
  CASE_DIR="$TEST_ROOT/case-$CASE_NUM"
  WORK="$CASE_DIR/work"
  export MOCK_STATE="$CASE_DIR/state"
  export MOCK_ORIGIN_BARE="$CASE_DIR/origin.git"
  mkdir -p "$MOCK_STATE" "$WORK/packaging/aur" "$WORK/src" "$WORK/tests"
  : > "$MOCK_STATE/events.log"

  "$REAL_GIT" init --bare --quiet "$CASE_DIR/origin.git"
  "$REAL_GIT" --git-dir="$CASE_DIR/origin.git" symbolic-ref HEAD refs/heads/main
  "$REAL_GIT" init --bare --quiet "$CASE_DIR/tap.git"
  "$REAL_GIT" --git-dir="$CASE_DIR/tap.git" symbolic-ref HEAD refs/heads/main
  "$REAL_GIT" init --bare --quiet "$CASE_DIR/aur.git"
  "$REAL_GIT" --git-dir="$CASE_DIR/aur.git" symbolic-ref HEAD refs/heads/master

  "$REAL_GIT" init --quiet "$WORK"
  "$REAL_GIT" -C "$WORK" symbolic-ref HEAD refs/heads/main

  cat > "$WORK/.gitignore" <<'EOF'
target/
EOF
  cat > "$WORK/Cargo.toml" <<'EOF'
[package]
name = "parley"
version = "0.19.0"
edition = "2024"
EOF
  cat > "$WORK/Cargo.lock" <<'EOF'
version = 4

[[package]]
name = "parley"
version = "0.19.0"
EOF
  cat > "$WORK/src/main.rs" <<'EOF'
fn main() {}
EOF
  cat > "$WORK/tests/test_parley_inbox.py" <<'EOF'
# stub
EOF
  # W kopii działa tylko atrapa. Nawet przy wywołaniu z prawdziwego
  # skryptu wydania nie uruchomi rekurencyjnie całego zestawu.
  cat > "$WORK/tests/release.sh" <<'EOF'
echo "release_test" >> "$MOCK_STATE/events.log"
if [ "$MOCK_FAIL_RELEASE_TEST" = 1 ]; then
  echo "mock release: symulowany błąd testów wydania" >&2
  exit 1
fi
EOF

  cp "$REPO_ROOT/build.sh" "$WORK/build.sh"
  cp "$REPO_ROOT/packaging/release.sh" "$WORK/packaging/release.sh"
  cp "$REPO_ROOT/packaging/homebrew-tap-README.md" "$WORK/packaging/homebrew-tap-README.md"
  cp "$REPO_ROOT/packaging/aur/PKGBUILD.in" "$WORK/packaging/aur/PKGBUILD.in"

  "$REAL_GIT" -C "$WORK" add .
  "$REAL_GIT" -C "$WORK" commit --quiet -m "init 0.19.0"
  "$REAL_GIT" -C "$WORK" remote add origin "$CASE_DIR/origin.git"
  "$REAL_GIT" -C "$WORK" push --quiet origin main

  export PARLEY_SRC_REPO="test/parley"
  export PARLEY_TAP_REPO="test/homebrew-parley"
  export PARLEY_TAP_REMOTE="$CASE_DIR/tap.git"
  export PARLEY_AUR_PKG="parley-ai"
  export PARLEY_AUR_REMOTE="$CASE_DIR/aur.git"
  unset PARLEY_IN_RELEASE_TEST

  export MOCK_SHA="$("$REAL_GIT" -C "$WORK" rev-parse HEAD)"
  export MOCK_CHANGE="" MOCK_GH_ERROR="" MOCK_TAR="" MOCK_CI=success
  export MOCK_INTERLEAVE_TAG=""
  export MOCK_FORBID_EXTERNAL=0
  export MOCK_FAIL_PUSH=""
  export MOCK_FAIL_GH_CREATE=0
  export MOCK_FAIL_BREW=0
  export MOCK_FAIL_CARGO_TEST=0
  export MOCK_FAIL_PYTHON_TEST=0
  export MOCK_FAIL_RELEASE_TEST=0
}

# ───────────────────────── Testy ─────────────────────────

test_dry_run_changes_nothing_outside() {
  setup_fixture
  "$REAL_GIT" -C "$WORK" checkout -q -b feat/1.0
  # get-tar-commit-id kończy odczyt po nagłówku, gzip musi doczytać resztę.
  dd if=/dev/zero of="$WORK/large" bs=1024 count=1024 2>/dev/null
  "$REAL_GIT" -C "$WORK" add large
  "$REAL_GIT" -C "$WORK" commit -qm large
  export MOCK_FORBID_EXTERNAL=1

  expect_ok bash "$WORK/packaging/release.sh" --dry-run

  local tar_path="$WORK/target/release-dry/aur/parley-ai-0.19.0.tar.gz"
  [ -f "$tar_path" ] || fail "brak tarballa w dry-run"
  local expected_sha
  expected_sha="$(sha256_file "$tar_path")"

  [ -f "$WORK/target/release-dry/parley.rb" ] || fail "brak formuły Homebrew w dry-run"
  assert_contains "$(cat "$WORK/target/release-dry/parley.rb")" "$expected_sha"
  assert_contains "$(cat "$WORK/target/release-dry/parley.rb")" "tags/v0.19.0.tar.gz"

  [ -f "$WORK/target/release-dry/aur/PKGBUILD" ] || fail "brak PKGBUILD w dry-run"
  [ -f "$WORK/target/release-dry/aur/.SRCINFO" ] || fail "brak .SRCINFO w dry-run"
  assert_contains "$(cat "$WORK/target/release-dry/aur/PKGBUILD")" "pkgver=0.19.0"
  assert_contains "$(cat "$WORK/target/release-dry/aur/PKGBUILD")" "$expected_sha"

  ! "$REAL_GIT" -C "$WORK" rev-parse -q --verify refs/tags/v0.19.0 >/dev/null \
    || fail "dry-run nie może tworzyć lokalnego tagu"
  ! "$REAL_GIT" --git-dir="$CASE_DIR/origin.git" rev-parse -q --verify refs/tags/v0.19.0 >/dev/null \
    || fail "dry-run nie może wypychać tagu do origin"
  ! "$REAL_GIT" --git-dir="$CASE_DIR/tap.git" rev-parse -q --verify HEAD >/dev/null \
    || fail "dry-run nie może zmieniać repo tapa"
  ! "$REAL_GIT" --git-dir="$CASE_DIR/aur.git" rev-parse -q --verify HEAD >/dev/null \
    || fail "dry-run nie może zmieniać repo AUR"
  [ ! -f "$MOCK_STATE/gh.log" ] || fail "dry-run nie może wywoływać gh"
  [ ! -f "$MOCK_STATE/git_push.log" ] || fail "dry-run nie może wywoływać git push"
  [ ! -f "$MOCK_STATE/brew.log" ] || fail "dry-run nie może wywoływać brew"
  [ ! -f "$MOCK_STATE/curl.log" ] || fail "dry-run nie może wywoływać curl"
  assert_eq "$(event_count 'forbidden_git ')" 0 "brak zdalnych operacji git w dry-run"
  assert_eq "$(event_count 'cargo_metadata --locked --format-version 1')" 1 "kontrola Cargo.lock"
  assert_eq "$(event_count 'cargo_test ')" 0 "brak cargo test w dry-run"
  assert_eq "$(event_count 'python_test ')" 0 "brak unittest w dry-run"
  assert_eq "$(event_count 'release_test')" 0 "brak testów wydania w dry-run"
  assert_contains "$(cat "$WORK/target/release-dry/aur/.SRCINFO")" "sha256sums = $expected_sha"
  echo "ok - dry-run nie zmienia niczego na zewnątrz"
}

test_aborts_before_tag_when_tests_fail() {
  setup_fixture
  export MOCK_FAIL_CARGO_TEST=1
  expect_fail "błąd cargo test" bash "$WORK/packaging/release.sh"
  assert_contains "$LAST_OUT" "mock cargo test: symulowany błąd"

  assert_eq "$(event_count 'cargo_test --locked')" "1" "cargo test wywołany"
  assert_eq "$(event_count 'git_tag ')" "0" "brak tagowania po błędzie cargo test"
  assert_eq "$(event_count 'git_push:')" "0" "brak pusha po błędzie cargo test"
  ! "$REAL_GIT" -C "$WORK" rev-parse -q --verify refs/tags/v0.19.0 >/dev/null \
    || fail "tag lokalny nie powinien powstać po błędzie cargo test"
  ! "$REAL_GIT" --git-dir="$CASE_DIR/origin.git" rev-parse -q --verify refs/tags/v0.19.0 >/dev/null \
    || fail "tag w origin nie powinien powstać po błędzie cargo test"

  setup_fixture
  export MOCK_FAIL_PYTHON_TEST=1
  expect_fail "błąd testów Pythona" bash "$WORK/packaging/release.sh"
  assert_contains "$LAST_OUT" "mock python3: symulowany błąd"

  assert_eq "$(event_count 'cargo_test --locked')" "1" "cargo test wywołany"
  assert_eq "$(event_count 'python_test -B -m unittest tests/test_parley_inbox.py')" "1" "python unittest wywołany"
  assert_eq "$(event_count 'git_tag ')" "0" "brak tagowania po błędzie pythona"
  assert_eq "$(event_count 'git_push:')" "0" "brak pusha po błędzie pythona"
  ! "$REAL_GIT" -C "$WORK" rev-parse -q --verify refs/tags/v0.19.0 >/dev/null \
    || fail "tag lokalny nie powinien powstać po błędzie testów Pythona"

  setup_fixture
  export MOCK_FAIL_RELEASE_TEST=1
  # Zmienna odziedziczona po starszej wersji nie może pomijać testów.
  PARLEY_IN_RELEASE_TEST=1 expect_fail "błąd testów wydania" bash "$WORK/packaging/release.sh"
  assert_contains "$LAST_OUT" "mock release: symulowany błąd"
  assert_eq "$(event_count 'release_test')" 1 "testy wydania wywołane raz"
  assert_eq "$(event_count 'git_tag ')" 0 "brak tagowania po błędzie testów wydania"
  assert_pushes 0 0 0
  ! "$REAL_GIT" -C "$WORK" rev-parse -q --verify refs/tags/v0.19.0 >/dev/null \
    || fail "tag lokalny nie powinien powstać po błędzie testów wydania"
  echo "ok - pełne testy uruchamiane przed tagiem i przerywają wydanie przy błędzie"
}

test_missing_tests_abort_before_tag() {
  local script
  for script in tests/release.sh tests/test_parley_inbox.py; do
    setup_fixture
    "$REAL_GIT" -C "$WORK" mv "$script" "$script.missing"
    "$REAL_GIT" -C "$WORK" commit --quiet -m "przeniesiono $script"
    "$REAL_GIT" -C "$WORK" push -q origin main
    MOCK_SHA="$("$REAL_GIT" -C "$WORK" rev-parse HEAD)"
    expect_fail "brak $script" bash "$WORK/packaging/release.sh"
    assert_contains "$LAST_OUT" "$script"
    assert_eq "$(event_count 'git_tag ')" 0 "brak tagowania bez $script"
    assert_pushes 0 0 0
  done
  echo "ok - brak wymaganego pliku testów blokuje tagowanie"
}

test_retry_after_homebrew_failure() {
  setup_fixture
  export MOCK_FAIL_PUSH="tap"
  expect_fail "błąd pusha Homebrew" bash "$WORK/packaging/release.sh"
  assert_contains "$LAST_OUT" "symulowany błąd (tap)"
  assert_pushes 1 1 0

  local l_cargo l_py l_release l_tag l_push l_gh
  l_cargo="$(event_line 'cargo_test --locked')"
  l_py="$(event_line 'python_test -B -m unittest tests/test_parley_inbox.py')"
  l_release="$(event_line 'release_test')"
  l_tag="$(event_line 'git_tag ')"
  l_push="$(event_line 'git_push:origin ')"
  l_gh="$(event_line 'gh_release_create:')"
  [ -n "$l_cargo" ] && [ -n "$l_py" ] && [ -n "$l_release" ] && [ -n "$l_tag" ] && [ -n "$l_push" ] && [ -n "$l_gh" ] \
    || fail "brak oczekiwanych kroków w events.log"
  [ "$l_cargo" -lt "$l_tag" ] && [ "$l_py" -lt "$l_tag" ] && [ "$l_release" -lt "$l_tag" ] &&
    [ "$l_tag" -lt "$l_push" ] && [ "$l_push" -lt "$l_gh" ] \
    || fail "nieprawidłowa kolejność kroków przed błędem Homebrew"

  local tag_obj_before remote_tag_obj_before
  tag_obj_before="$("$REAL_GIT" -C "$WORK" rev-parse refs/tags/v0.19.0)"
  remote_tag_obj_before="$("$REAL_GIT" --git-dir="$CASE_DIR/origin.git" rev-parse refs/tags/v0.19.0)"
  assert_eq "$tag_obj_before" "$remote_tag_obj_before" "obiekt tagu zgodny z origin"
  assert_release
  ! "$REAL_GIT" --git-dir="$CASE_DIR/tap.git" rev-parse -q --verify HEAD >/dev/null \
    || fail "repo tapa nie powinno jeszcze mieć commita po błędzie pusha"

  # Ponowienie po odrzuceniu pusha do tapa. Tag i GitHub Release już istnieją.
  export MOCK_FAIL_PUSH=""
  expect_ok bash "$WORK/packaging/release.sh"
  assert_pushes 1 2 1

  assert_eq "$("$REAL_GIT" -C "$WORK" rev-parse refs/tags/v0.19.0)" "$tag_obj_before" \
    "lokalny obiekt tagu nie może zostać przesunięty ani nadpisany"
  assert_eq "$("$REAL_GIT" --git-dir="$CASE_DIR/origin.git" rev-parse refs/tags/v0.19.0)" "$remote_tag_obj_before" \
    "zdalny obiekt tagu nie może zostać przesunięty"
  assert_eq "$(event_count 'git_tag ')" "1" "tag tworzony tylko raz"
  assert_eq "$(event_count 'gh_release_create:')" "1" "GitHub Release tworzony tylko raz"

  local formula aur_pkgbuild
  formula="$("$REAL_GIT" --git-dir="$CASE_DIR/tap.git" show HEAD:Formula/parley.rb)"
  assert_contains "$formula" "tags/v0.19.0.tar.gz"
  aur_pkgbuild="$("$REAL_GIT" --git-dir="$CASE_DIR/aur.git" show refs/heads/master:PKGBUILD)"
  assert_contains "$aur_pkgbuild" "pkgver=0.19.0"
  echo "ok - bezpieczne ponowienie po błędzie Homebrew przy istniejącym tagu i GitHub Release"
}

test_retry_after_aur_and_gh_failures() {
  # 1. Błąd AUR po udanym tagu, GitHub Release i Homebrew -> ponowienie nie duplikuje commita w tapie.
  setup_fixture
  export MOCK_FAIL_PUSH="aur"
  expect_fail "błąd pusha AUR" bash "$WORK/packaging/release.sh"
  assert_contains "$LAST_OUT" "symulowany błąd (aur)"
  assert_pushes 1 1 1

  local tag_obj_before tap_sha_before
  tag_obj_before="$("$REAL_GIT" -C "$WORK" rev-parse refs/tags/v0.19.0)"
  tap_sha_before="$("$REAL_GIT" --git-dir="$CASE_DIR/tap.git" rev-parse HEAD)"
  ! "$REAL_GIT" --git-dir="$CASE_DIR/aur.git" rev-parse -q --verify refs/heads/master >/dev/null \
    || fail "AUR nie powinien mieć commita po błędzie pusha"

  export MOCK_FAIL_PUSH=""
  expect_ok bash "$WORK/packaging/release.sh"
  assert_pushes 1 1 2

  assert_eq "$("$REAL_GIT" -C "$WORK" rev-parse refs/tags/v0.19.0)" "$tag_obj_before" "tag bez zmian"
  assert_eq "$("$REAL_GIT" --git-dir="$CASE_DIR/tap.git" rev-parse HEAD)" "$tap_sha_before" \
    "ponowienie nie tworzy pustego/drugiego commita w Homebrew tap"
  assert_eq "$(event_count 'gh_release_create:')" "1" "GitHub Release bez duplikatu"
  assert_contains "$("$REAL_GIT" --git-dir="$CASE_DIR/aur.git" show refs/heads/master:.SRCINFO)" "pkgver = 0.19.0"

  # 2. Błąd tworzenia GitHub Release po wypchnięciu tagu -> ponowienie dokańcza wszystko bez ruszania tagu.
  setup_fixture
  export MOCK_FAIL_GH_CREATE=1
  expect_fail "błąd gh release create" bash "$WORK/packaging/release.sh"
  assert_contains "$LAST_OUT" "symulowany błąd tworzenia GitHub Release"
  assert_pushes 1 0 0
  tag_obj_before="$("$REAL_GIT" -C "$WORK" rev-parse refs/tags/v0.19.0)"

  export MOCK_FAIL_GH_CREATE=0
  expect_ok bash "$WORK/packaging/release.sh"
  assert_pushes 1 1 1
  assert_eq "$("$REAL_GIT" -C "$WORK" rev-parse refs/tags/v0.19.0)" "$tag_obj_before" "tag bez zmian po retry gh"
  assert_release

  # 3. Ponowienie ze świeżego klonu (tag tylko w origin na HEAD, brak lokalnie) -> pobiera istniejący tag bez nadpisywania.
  "$REAL_GIT" -C "$WORK" tag -d v0.19.0 >/dev/null
  expect_ok bash "$WORK/packaging/release.sh"
  assert_eq "$("$REAL_GIT" -C "$WORK" rev-parse refs/tags/v0.19.0)" "$tag_obj_before" \
    "pobrany z origin obiekt tagu identyczny z pierwotnym"
  assert_eq "$(event_count 'git_tag ')" "1" "nie utworzono nowego tagu lokalnie"
  assert_pushes 1 1 1
  echo "ok - bezpieczne ponowienie po błędzie AUR, GitHub Release oraz bez lokalnego tagu"
}

test_existing_tag_on_different_commit_aborts() {
  setup_fixture
  expect_ok bash "$WORK/packaging/release.sh"
  assert_pushes 1 1 1

  local first_commit tag_obj_first tap_sha_first
  first_commit="$("$REAL_GIT" -C "$WORK" rev-parse HEAD)"
  tag_obj_first="$("$REAL_GIT" -C "$WORK" rev-parse refs/tags/v0.19.0)"
  tap_sha_first="$("$REAL_GIT" --git-dir="$CASE_DIR/tap.git" rev-parse HEAD)"

  echo "// nowa zmiana bez podbicia wersji" >> "$WORK/src/main.rs"
  "$REAL_GIT" -C "$WORK" add src/main.rs
  "$REAL_GIT" -C "$WORK" commit --quiet -m "drugi commit nadal 0.19.0"
  "$REAL_GIT" -C "$WORK" push --quiet origin main

  # A: tag istnieje lokalnie i w origin na starszym commicie
  expect_fail "tag na innym commicie (lokalnie)" bash "$WORK/packaging/release.sh"
  assert_contains "$LAST_OUT" "na innym commicie"
  assert_eq "$("$REAL_GIT" -C "$WORK" rev-parse refs/tags/v0.19.0)" "$tag_obj_first" \
    "lokalny tag nie może zostać przesunięty"
  assert_eq "$("$REAL_GIT" -C "$WORK" rev-parse "refs/tags/v0.19.0^{commit}")" "$first_commit" \
    "lokalny tag nadal wskazuje na pierwszy commit"
  assert_eq "$("$REAL_GIT" --git-dir="$CASE_DIR/origin.git" rev-parse refs/tags/v0.19.0)" "$tag_obj_first" \
    "tag w origin nie może zostać przesunięty"
  assert_eq "$("$REAL_GIT" --git-dir="$CASE_DIR/tap.git" rev-parse HEAD)" "$tap_sha_first" \
    "Homebrew tap nie może zostać zmieniony"

  # B: brak lokalnego tagu, ale tag już istnieje w origin na innym commicie
  "$REAL_GIT" -C "$WORK" tag -d v0.19.0 >/dev/null
  expect_fail "tag na innym commicie (w origin)" bash "$WORK/packaging/release.sh"
  assert_contains "$LAST_OUT" "na innym commicie"
  assert_eq "$("$REAL_GIT" --git-dir="$CASE_DIR/origin.git" rev-parse refs/tags/v0.19.0)" "$tag_obj_first" \
    "tag w origin nienaruszony"
  ! "$REAL_GIT" -C "$WORK" rev-parse -q --verify refs/tags/v0.19.0 >/dev/null \
    || fail "nie wolno tworzyć lokalnego tagu na innym commicie niż origin"
  assert_pushes 1 1 1
  echo "ok - tag na innym commicie przerywa pracę i nigdy nie jest przesuwany"
}

test_preflight_guards() {
  setup_fixture
  echo "brud" > "$WORK/dirty.txt"
  expect_fail "brudne drzewo" bash "$WORK/packaging/release.sh"
  assert_contains "$LAST_OUT" "drzewo robocze nie jest czyste"
  rm -f "$WORK/dirty.txt"

  "$REAL_GIT" -C "$WORK" checkout -q -b feat/nie-main
  expect_fail "wydanie spoza main" bash "$WORK/packaging/release.sh"
  assert_contains "$LAST_OUT" "wydanie tylko z gałęzi main"
  "$REAL_GIT" -C "$WORK" checkout -q main

  sed 's/0\.19\.0/0.18.9/' "$WORK/Cargo.lock" > "$WORK/Cargo.lock.tmp"
  mv "$WORK/Cargo.lock.tmp" "$WORK/Cargo.lock"
  "$REAL_GIT" -C "$WORK" add Cargo.lock
  "$REAL_GIT" -C "$WORK" commit --quiet -m "rozjechany Cargo.lock"
  expect_fail "niezgodny Cargo.lock" bash "$WORK/packaging/release.sh"
  assert_contains "$LAST_OUT" "Cargo.lock nie zgadza się z Cargo.toml"
  assert_pushes 0 0 0
  ! "$REAL_GIT" -C "$WORK" rev-parse -q --verify refs/tags/v0.19.0 >/dev/null \
    || fail "preflight nie może tworzyć tagu"
  echo "ok - preflight blokuje brudne drzewo, złą gałąź i niezgodny Cargo.lock"
}

test_local_build() {
  setup_fixture
  mkdir -p "$WORK/target/release"
  echo "stary plik" > "$WORK/target/release/parley"
  CARGO_TARGET_DIR="$WORK/własny target" expect_ok bash "$WORK/build.sh"
  [ -x "$WORK/dist/parley" ] || fail "dist/parley nie jest nową binarką z CARGO_TARGET_DIR"
  expect_ok "$WORK/dist/parley" --version
  assert_eq "$LAST_OUT" "parley 0.19.0" "wersja nowej binarki"
  echo "ok - build.sh kopiuje bieżącą binarkę z katalogu Cargo"
}

assert_no_tag() {
  ! "$REAL_GIT" -C "$WORK" rev-parse --verify -q refs/tags/v0.19.0 >/dev/null || fail "utworzono lokalny tag"
  ! "$REAL_GIT" --git-dir="$MOCK_ORIGIN_BARE" rev-parse --verify -q refs/tags/v0.19.0 >/dev/null || fail "utworzono zdalny tag"
}

test_worktree_changes() {
  local mode
  for mode in commit branch file; do
    setup_fixture
    MOCK_CHANGE="$mode"
    expect_fail "zmiana $mode w czasie testów" bash "$WORK/packaging/release.sh"
    assert_eq "$(event_count 'cargo_test ')" 1 "wykonano test zmiany $mode"
    assert_pushes 0 0 0
    assert_no_tag
  done
  echo "ok - zmiany HEAD, gałęzi i plików podczas testów blokują tag"
}

test_atomic_push() {
  setup_fixture
  MOCK_CHANGE=remote
  expect_fail "konkurencyjny push na main" bash "$WORK/packaging/release.sh"
  assert_eq "$("$REAL_GIT" --git-dir="$MOCK_ORIGIN_BARE" rev-parse main)" "$(cat "$MOCK_STATE/concurrent")" "obcy commit pozostał na main"
  ! "$REAL_GIT" --git-dir="$MOCK_ORIGIN_BARE" rev-parse -q --verify refs/tags/v0.19.0 >/dev/null || fail "tag opublikowany mimo odrzucenia main"
  assert_pushes 1 0 0
  assert_eq "$(event_count "git_push:origin push --atomic origin $MOCK_SHA:refs/heads/main refs/tags/v0.19.0")" 1 "atomowe wysłanie SHA i tagu"
  assert_eq "$(event_count 'gh_release_create:')" 0 "brak publikacji po odrzuceniu main"
  assert_contains "$LAST_OUT" "nieopublikowany tag"
  assert_contains "$LAST_OUT" "git tag -d v0.19.0"
  local tag
  tag="$("$REAL_GIT" -C "$WORK" rev-parse refs/tags/v0.19.0)"
  expect_fail "lokalny tag bez publikacji" bash "$WORK/packaging/release.sh" --publish-tag v0.19.0
  assert_contains "$LAST_OUT" "nieopublikowany tag"
  assert_contains "$LAST_OUT" "git tag -d v0.19.0"
  "$REAL_GIT" -C "$WORK" pull --quiet --ff-only origin main
  expect_fail "lokalny tag po aktualizacji main" bash "$WORK/packaging/release.sh"
  assert_contains "$LAST_OUT" "nieopublikowany tag"
  assert_contains "$LAST_OUT" "git tag -d v0.19.0"
  assert_eq "$("$REAL_GIT" -C "$WORK" rev-parse refs/tags/v0.19.0)" "$tag" "nie usuwaj lokalnego tagu"
  assert_pushes 1 0 0
  echo "ok - konkurencyjna zmiana main odrzuca też tag"
}

test_ci_gate() {
  local mode
  setup_fixture
  for mode in missing offline wrong_sha pending failed linux_failed mac_skipped no_mac; do
    MOCK_CI="$mode"
    expect_fail "brak zielonego CI ($mode)" bash "$WORK/packaging/release.sh"
    assert_contains "$LAST_OUT" "CI"
    assert_no_tag
  done
  assert_pushes 0 0 0
  MOCK_CI=success
  "$REAL_GIT" -C "$WORK" commit --quiet --allow-empty -m ahead
  expect_fail "commit tylko lokalnie" bash "$WORK/packaging/release.sh"
  assert_contains "$LAST_OUT" "origin/main"
  assert_no_tag
  assert_pushes 0 0 0
  echo "ok - wymagane CI dla dokładnego SHA na main, Linux i macOS"
}

test_gh_failures() {
  setup_fixture
  MOCK_GH_ERROR=auth
  expect_fail "błąd logowania gh" bash "$WORK/packaging/release.sh"
  assert_eq "$(event_count auth)" 1 "gh auth status"
  assert_eq "$(event_count 'cargo_test ')" 0 "logowanie sprawdzane przed testami"
  assert_no_tag
  MOCK_GH_ERROR=test/homebrew-parley
  expect_fail "błąd odczytu historycznych wydań" bash "$WORK/packaging/release.sh"
  assert_no_tag
  MOCK_GH_ERROR=test/parley
  expect_fail "błąd odczytu wydań" bash "$WORK/packaging/release.sh"
  assert_eq "$(event_count 'gh_release_create:')" 0 "błąd sieci nie oznacza braku wydania"
  echo "ok - błąd gh nie jest brakiem wersji"
}

test_invalid_tar() {
  local mode
  setup_fixture
  for mode in wrong missing; do
    MOCK_TAR="$mode"
    expect_fail "niepoprawny commit archiwum ($mode)" bash "$WORK/packaging/release.sh"
    assert_contains "$LAST_OUT" "archiwum"
    assert_eq "$(event_count 'gh_release_create:')" 0 "brak wydania przy złym archiwum"
    assert_pushes 1 0 0
  done
  echo "ok - inny commit albo brak identyfikatora archiwum blokuje publikację"
}

test_publish_tag() {
  setup_fixture
  expect_ok bash "$WORK/packaging/release.sh" --help
  assert_contains "$LAST_OUT" "nie uruchamia testów i nie wymaga CI"
  expect_fail "nieistniejący tag" bash "$WORK/packaging/release.sh" --publish-tag v0.19.0
  assert_contains "$LAST_OUT" "brak tagu"
  assert_no_tag
  "$REAL_GIT" --git-dir="$MOCK_ORIGIN_BARE" tag -a v0.19.0 -m existing
  "$REAL_GIT" --git-dir="$MOCK_ORIGIN_BARE" tag v0.19.1
  expect_fail "wersja niezgodna z tagiem" bash "$WORK/packaging/release.sh" --publish-tag v0.19.1
  assert_contains "$LAST_OUT" "Cargo.toml"
  assert_pushes 0 0 0
  echo "inny plik" > "$WORK/packaging/homebrew-tap-README.md"
  echo "inny plik" > "$WORK/packaging/aur/PKGBUILD.in"
  sed 's/0\.19\.0/0.20.0/' "$WORK/Cargo.toml" > "$WORK/Cargo.toml.new"
  mv "$WORK/Cargo.toml.new" "$WORK/Cargo.toml"
  "$REAL_GIT" -C "$WORK" commit -qam "następna wersja"
  "$REAL_GIT" -C "$WORK" push -q origin main
  "$REAL_GIT" -C "$WORK" checkout -qb other
  MOCK_CI=missing
  expect_ok bash "$WORK/packaging/release.sh" --publish-tag v0.19.0
  assert_pushes 0 1 1
  assert_release
  assert_eq "$(event_count 'git_tag ')" 0 "bez nowego tagu"
  assert_eq "$(event_count 'cargo_test ')" 0 "bez testowania innego HEAD"
  assert_eq "$(event_count ci)" 0 "bez sprawdzania CI innego HEAD"
  ! "$REAL_GIT" -C "$WORK" rev-parse --verify -q refs/tags/v0.19.0 >/dev/null || fail "utworzono lokalny tag"
  assert_eq "$("$REAL_GIT" --git-dir="$CASE_DIR/tap.git" show HEAD:README.md)"     "$("$REAL_GIT" -C "$WORK" show "$MOCK_SHA:packaging/homebrew-tap-README.md")" "README z tagu"
  assert_contains "$("$REAL_GIT" --git-dir="$CASE_DIR/aur.git" show HEAD:PKGBUILD)" "pkgver=0.19.0"
  expect_ok bash "$WORK/packaging/release.sh" --publish-tag v0.19.0
  assert_pushes 0 1 1
  assert_eq "$(event_count 'gh_release_create:')" 1 "bez duplikatu wydania"
  assert_contains "$LAST_OUT" "Opublikowano: brak"
  assert_contains "$LAST_OUT" "Pominięto: GitHub Release (już istnieje), Homebrew (bez zmian), AUR (bez zmian)"
  echo "ok - publikacja istniejącego tagu niezależnie od HEAD i ponowienie"
}

fixture_version() {
  local file
  for file in Cargo.toml Cargo.lock; do
    sed "s/^version = \".*\"/version = \"$1\"/" "$WORK/$file" > "$WORK/$file.new"
    mv "$WORK/$file.new" "$WORK/$file"
  done
  "$REAL_GIT" -C "$WORK" commit -qam "wersja $1"
  "$REAL_GIT" -C "$WORK" push -q origin main
  MOCK_SHA="$("$REAL_GIT" -C "$WORK" rev-parse HEAD)"
}

test_no_downgrade() {
  setup_fixture
  expect_ok bash "$WORK/packaging/release.sh"
  fixture_version 0.20.0
  expect_ok bash "$WORK/packaging/release.sh"
  assert_pushes 2 2 2
  local tap aur staged
  tap="$("$REAL_GIT" --git-dir="$PARLEY_TAP_REMOTE" rev-parse HEAD)"
  aur="$("$REAL_GIT" --git-dir="$PARLEY_AUR_REMOTE" rev-parse HEAD)"
  assert_contains "$("$REAL_GIT" --git-dir="$PARLEY_TAP_REMOTE" show HEAD:Formula/parley.rb)" "v0.20.0.tar.gz"
  assert_contains "$("$REAL_GIT" --git-dir="$PARLEY_AUR_REMOTE" show HEAD:PKGBUILD)" "pkgver=0.20.0"
  expect_fail "cofnięcie kanałów" bash "$WORK/packaging/release.sh" --publish-tag v0.19.0
  assert_contains "$LAST_OUT" "Homebrew"
  assert_contains "$LAST_OUT" "0.20.0"
  expect_fail "cofnięcie samego AUR" bash "$WORK/packaging/release.sh" --publish-tag v0.19.0 --no-brew
  assert_contains "$LAST_OUT" "AUR"
  assert_contains "$LAST_OUT" "0.20.0"
  assert_eq "$("$REAL_GIT" --git-dir="$PARLEY_TAP_REMOTE" rev-parse HEAD)" "$tap" "Homebrew bez zmian"
  assert_eq "$("$REAL_GIT" --git-dir="$PARLEY_AUR_REMOTE" rev-parse HEAD)" "$aur" "AUR bez zmian"
  assert_pushes 2 2 2
  assert_eq "$(event_count 'gh_release_create:')" 2 "GitHub Releases bez zmian"

  # Tylko AUR jest nowszy. Sprawdzenie musi poprzedzić nawet aktualizację starszego tapa.
  fixture_version 1.0.9
  expect_ok bash "$WORK/packaging/release.sh" --no-brew
  fixture_version 1.0.10
  expect_ok bash "$WORK/packaging/release.sh" --no-brew
  staged="$(event_count 'git_add ')"
  expect_fail "1.0.10 > 1.0.9" bash "$WORK/packaging/release.sh" --publish-tag v1.0.9
  assert_contains "$LAST_OUT" "AUR"
  assert_contains "$LAST_OUT" "1.0.10"
  assert_pushes 4 2 4
  assert_eq "$(event_count 'git_add ')" "$staged" "przerwano przed przygotowaniem zmian w klonach"
  assert_contains "$("$REAL_GIT" --git-dir="$PARLEY_TAP_REMOTE" show HEAD:Formula/parley.rb)" "v0.20.0.tar.gz"
  assert_contains "$("$REAL_GIT" --git-dir="$PARLEY_AUR_REMOTE" show HEAD:PKGBUILD)" "pkgver=1.0.10"
  expect_ok bash "$WORK/packaging/release.sh" --publish-tag v1.0.9 --no-aur
  expect_ok bash "$WORK/packaging/release.sh" --publish-tag v1.0.10 --no-aur
  fixture_version 1.0.8
  expect_fail "zwykłe wydanie starszej wersji" bash "$WORK/packaging/release.sh"
  assert_contains "$LAST_OUT" "Homebrew"
  assert_contains "$LAST_OUT" "1.0.10"
  assert_pushes 4 4 4
  assert_eq "$(event_count 'gh_release_create:')" 4 "brak nowego wydania przy cofnięciu wersji"
  assert_eq "$(event_count 'git_tag ')" 4 "brak nowego tagu przy cofnięciu wersji"
  echo "ok - oba tryby sprawdzają wersje liczbowe obu kanałów przed zapisem"
}

test_overlapping_releases() {
  setup_fixture
  expect_ok bash "$WORK/packaging/release.sh" --no-brew --no-aur
  fixture_version 0.20.0
  expect_ok bash "$WORK/packaging/release.sh" --no-brew --no-aur
  MOCK_INTERLEAVE_TAG=v0.20.0
  expect_fail "równoległa publikacja nowszego tagu" bash "$WORK/packaging/release.sh" --publish-tag v0.19.0
  assert_contains "$("$REAL_GIT" --git-dir="$PARLEY_TAP_REMOTE" show HEAD:Formula/parley.rb)" "v0.20.0.tar.gz"
  assert_contains "$("$REAL_GIT" --git-dir="$PARLEY_AUR_REMOTE" show HEAD:PKGBUILD)" "pkgver=0.20.0"
  echo "ok - równoległa publikacja nie podmienia sprawdzonego klonu"
}

test_aur_clone_failure() {
  setup_fixture
  unset PARLEY_AUR_REMOTE
  expect_fail "domyślny adres AUR" bash "$WORK/packaging/release.sh"
  assert_eq "$(event_count default_aur_clone)" 1 "próba klonowania AUR"
  assert_contains "$LAST_OUT" "nie udało się sklonować"
  assert_pushes 0 0 0
  assert_no_tag
  assert_eq "$(event_count 'gh_release_create:')" 0 "brak częściowego wydania po błędzie klonowania"
  case "$LAST_OUT" in *Gotowe*) fail "fałszywy sukces po błędzie AUR" ;; esac
  echo "ok - błąd domyślnego klonowania AUR kończy wydanie błędem"
}

test_summary_and_artifacts() {
  setup_fixture
  mkdir -p "$WORK/target/release"
  echo keep > "$WORK/target/release/parley"
  expect_ok bash "$WORK/packaging/release.sh" --no-brew --no-aur
  assert_pushes 1 0 0
  assert_eq "$(cat "$WORK/target/release/parley")" keep "binarka Cargo bez zmian"
  [ -f "$WORK/target/release-publish/parley-0.19.0.tar.gz" ] || fail "brak archiwum w release-publish"
  assert_contains "$LAST_OUT" "Opublikowano: GitHub Release"
  assert_contains "$LAST_OUT" "Pominięto: Homebrew (--no-brew), AUR (--no-aur)"
  expect_ok bash "$WORK/packaging/release.sh" --no-aur
  assert_pushes 1 1 0
  assert_contains "$LAST_OUT" "Opublikowano: Homebrew"
  assert_contains "$LAST_OUT" "Pominięto: GitHub Release (już istnieje), AUR (--no-aur)"
  expect_ok bash "$WORK/packaging/release.sh" --no-brew
  assert_pushes 1 1 1
  assert_contains "$LAST_OUT" "Opublikowano: AUR"
  assert_contains "$LAST_OUT" "Pominięto: GitHub Release (już istnieje), Homebrew (--no-brew)"
  # Odtwórz brak makepkg również na Archu, gdzie może być w /usr/bin.
  local bin="$CASE_DIR/without-makepkg" tool
  mkdir "$bin"
  for tool in bash dirname git gh curl mkdir mktemp rm awk tr cat tar gzip grep; do
    ln -s "$(command -v "$tool")" "$bin/$tool"
  done
  if command -v sha256sum >/dev/null 2>&1; then
    ln -s "$(command -v sha256sum)" "$bin/sha256sum"
  else
    ln -s "$(command -v shasum)" "$bin/shasum"
  fi
  PATH="$bin" expect_ok bash "$WORK/packaging/release.sh" --publish-tag v0.19.0 --no-brew
  assert_contains "$LAST_OUT" "Opublikowano: brak"
  assert_contains "$LAST_OUT" "Pominięto: GitHub Release (już istnieje), Homebrew (--no-brew), AUR (brak makepkg)"
  assert_pushes 1 1 1
  echo "ok - osobne archiwum i podsumowanie faktycznie opublikowanych kanałów"
}

test_no_downgrade
test_overlapping_releases
test_dry_run_changes_nothing_outside
test_aborts_before_tag_when_tests_fail
test_missing_tests_abort_before_tag
test_retry_after_homebrew_failure
test_retry_after_aur_and_gh_failures
test_existing_tag_on_different_commit_aborts
test_preflight_guards
test_local_build
test_worktree_changes
test_atomic_push
test_ci_gate
test_gh_failures
test_invalid_tar
test_publish_tag
test_aur_clone_failure
test_summary_and_artifacts

echo "Wszystkie testy release.sh zakończone sukcesem."

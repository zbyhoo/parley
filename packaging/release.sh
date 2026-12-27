#!/usr/bin/env bash
#
# Wydaje parley: JEDEN tag vX.Y.Z w repo źródłowym, z którego budują wszystkie kanały.
#
#   pełne testy (--locked + inbox + release)
#        └──► tag vX.Y.Z (zbyhoo/parley) ──► tarball źródeł z GitHuba (jedna suma sha256)
#               ├─► GitHub Release w repo źródłowym
#               ├─► Homebrew: formuła budująca ze źródeł (macOS i Linux) → repo tapa
#               └─► AUR: paczka parley-ai (PKGBUILD + .SRCINFO)          → aur.archlinux.org
#
# Działa na macOS i Linuksie — kanały instalują dokładnie ten sam kod z tagu,
# a publikację można bezpiecznie ponowić, jeśli po utworzeniu tagu lub
# GitHub Release zawiedzie Homebrew albo AUR.
#
# Użycie:
#   packaging/release.sh             # po wysłaniu main do origin i udanym CI na obu systemach
#   packaging/release.sh --publish-tag vX.Y.Z  # tylko kanały istniejącego tagu z origin
#       Tryb --publish-tag nie uruchamia testów i nie wymaga CI.
#   packaging/release.sh --dry-run   # nic nie zmienia na zewnątrz; pliki w target/release-dry/
#   packaging/release.sh --no-brew   # pomiń Homebrew
#   packaging/release.sh --no-aur    # pomiń AUR
#
# Wymagania: git, gh (zalogowany), curl, gzip, cargo, python3. Dla AUR: makepkg + klucz SSH w AUR.
#
set -euo pipefail

cd "$(dirname "$0")/.."

if ! command -v cargo >/dev/null 2>&1; then
  for candidate in \
    "$HOME/.cargo/bin" \
    "$HOME/.rustup/toolchains/stable-aarch64-apple-darwin/bin" \
    "$HOME"/.rustup/toolchains/stable-*/bin
  do
    if [ -x "$candidate/cargo" ]; then
      export PATH="$candidate:$PATH"
      break
    fi
  done
fi

SRC_REPO="${PARLEY_SRC_REPO:-zbyhoo/parley}"
TAP_REPO="${PARLEY_TAP_REPO:-zbyhoo/homebrew-parley}"
TAP_REMOTE="${PARLEY_TAP_REMOTE:-git@github.com:${TAP_REPO}.git}"
AUR_PKG="${PARLEY_AUR_PKG:-parley-ai}"
AUR_REMOTE="${PARLEY_AUR_REMOTE:-ssh://aur@aur.archlinux.org/${AUR_PKG}.git}"
DESC="Terminal agent teams with Codex, Claude Code, Pi and Antigravity"

DRY=0; DO_BREW=1; DO_AUR=1; PUBLISH_TAG=""
die() { echo "błąd: $*" >&2; exit 1; }
while [ "$#" -gt 0 ]; do
  arg="$1"; shift
  case "$arg" in
    --dry-run) DRY=1 ;;
    --publish-tag)
      [ -z "$PUBLISH_TAG" ] && [[ ${1:-} =~ ^v[0-9]+\.[0-9]+\.[0-9]+$ ]] \
        || die "podaj jeden tag --publish-tag vX.Y.Z"
      PUBLISH_TAG="$1"; shift ;;
    --no-brew) DO_BREW=0 ;;
    --no-aur)  DO_AUR=0 ;;
    -h|--help) awk 'NR>1 && /^#/ { sub(/^# ?/, ""); print; next } NR>1 { exit }' "$0"; exit 0 ;;
    *) echo "błąd: nieznana opcja '$arg' (zobacz --help)" >&2; exit 2 ;;
  esac
done
[ "$DRY" = 0 ] || [ -z "$PUBLISH_TAG" ] || die "--dry-run i --publish-tag wykluczają się"

sha256() { if command -v sha256sum >/dev/null 2>&1; then sha256sum "$1"; else shasum -a 256 "$1"; fi | awk '{print $1}'; }

run_tests() {
  echo "==> testy przed wydaniem"
  [ -f tests/test_parley_inbox.py ] || die "brak tests/test_parley_inbox.py"
  [ -f tests/release.sh ] || die "brak tests/release.sh"
  command -v python3 >/dev/null 2>&1 || die "brak 'python3' do uruchomienia tests/test_parley_inbox.py"
  cargo test --locked || die "testy Rust (cargo test --locked) nie powiodły się"
  python3 -B -m unittest tests/test_parley_inbox.py \
    || die "testy Pythona (tests/test_parley_inbox.py) nie powiodły się"
  bash tests/release.sh \
    || die "testy wydania (tests/release.sh) nie powiodły się"
}

check_main() {
  local status
  [ "$(git symbolic-ref --quiet HEAD)" = refs/heads/main ] || die "wydanie tylko z gałęzi main"
  [ "$(git rev-parse --verify HEAD)" = "$HEAD_SHA" ] || die "HEAD zmienił się podczas wydania. Uruchom testy ponownie."
  status="$(git status --porcelain)" || die "nie można sprawdzić drzewa roboczego"
  [ -z "$status" ] || die "drzewo robocze nie jest czyste — zacommituj zmiany"
}

require_ci() {
  local run_id url="repos/$SRC_REPO/actions"
  # Sprawdzamy ostatni przebieg z push na main dla tego SHA, także gdy
  # workflow kończy się sukcesem mimo pominięcia jednego z zadań.
  local response
  response="$(gh api "$url/workflows/ci.yml/runs?branch=main&event=push&head_sha=$HEAD_SHA&per_page=1")" \
    || die "nie można pobrać stanu CI dla $HEAD_SHA. Sprawdź połączenie i uprawnienia gh."
  run_id="$(python3 -I -c '
import json, sys
runs = json.load(sys.stdin)["workflow_runs"]
if not runs:
    sys.exit(1)
run = runs[0]
if (run["head_sha"] != sys.argv[1] or run["head_branch"] != "main"
        or run["event"] != "push" or run["status"] != "completed"
        or run["conclusion"] != "success" or type(run["id"]) is not int):
    sys.exit(1)
print(run["id"])
' "$HEAD_SHA" <<< "$response")" || die "brak potwierdzenia udanego CI dla $HEAD_SHA. Sprawdź Actions dla origin/main i ponów wydanie."
  response="$(gh api "$url/runs/$run_id/jobs?per_page=100")" || die "nie można pobrać zadań CI z Actions."
  python3 -I -c '
import json, sys
jobs = json.load(sys.stdin)["jobs"]
for name in ("Linux", "macOS"):
    selected = [j for j in jobs if j["name"] == name]
    if len(selected) != 1 or selected[0]["status"] != "completed" or selected[0]["conclusion"] != "success":
        sys.exit(1)
' <<< "$response" || die "CI dla $HEAD_SHA wymaga sukcesu Linux i macOS. Sprawdź oba zadania w Actions."
}

# Odczytujemy identyfikator z origin i rozwiązujemy go bez współdzielonego
# FETCH_HEAD. Równoległe pobieranie innych gałęzi nie zmieni wyboru commitu.
remote_ref() {
  git ls-remote --refs origin "$1" | awk -v ref="$1" '$2 == ref { print $1 }'
}

check_remote_tag() {
  REMOTE_TAG="$(remote_ref "refs/tags/$1")" || die "nie można sprawdzić tagu $1 w origin"
  if [ -z "$REMOTE_TAG" ] && git show-ref --verify --quiet "refs/tags/$1"; then
    die "nieopublikowany tag $1 istnieje tylko lokalnie. Sprawdź go i usuń poleceniem git tag -d $1 przed ponowieniem wydania."
  fi
}

fetch_tag_commit() {
  git fetch --quiet --no-tags --no-write-fetch-head origin "refs/tags/$1" || return 1
  git rev-parse --verify "$2^{commit}"
}

# Tylko poprawnie pobrana pełna lista pozwala stwierdzić brak wydania.
release_exists() {
  local tags
  tags="$(gh api "repos/$1/releases?per_page=100" --paginate --jq '.[].tag_name')" \
    || die "nie można odczytać wydań $1. Sprawdź połączenie i uprawnienia gh."
  grep -Fxq "$TAG" <<< "$tags"
}

# Czytamy tylko dane. Nie wykonujemy kodu Ruby ani powłoki z repozytoriów kanałów.
check_channel_version() {
  [ ! -L "$2" ] || die "$1: dowiązanie zamiast pliku $2"
  [ -e "$2" ] || return 0  # pierwsza publikacja
  [ -f "$2" ] || die "$1: oczekiwano pliku $2"
  python3 -I - "$1" "$2" "$VERSION" <<'PY'
import pathlib, re, sys

channel, path, target = sys.argv[1:]
text = pathlib.Path(path).read_text(encoding="utf-8")
if channel == "Homebrew":
    # Generowana formuła wywodzi wersję z adresu tarballa.
    versions = re.findall(r"""(?m)^\s*url\s+["'][^"'\n]*/v([^/"']+)\.tar\.gz["']""", text)
    versions += re.findall(r"""(?m)^\s*version\s+["']([^"']+)["']""", text)
else:
    versions = re.findall(r"""(?m)^\s*pkgver=(["']?)([^"'\s]+)\1\s*(?:#.*)?$""", text)
    versions = [value for _, value in versions]

if len(set(versions)) != 1 or not re.fullmatch(r"[0-9]+\.[0-9]+\.[0-9]+", versions[0]):
    sys.exit(f"błąd: {channel}: nie można jednoznacznie odczytać wersji z {path}")
current = versions[0]
if tuple(map(int, current.split("."))) > tuple(map(int, target.split("."))):
    sys.exit(f"błąd: {channel} ma nowszą wersję {current}. Odmowa cofnięcia do {target}.")
PY
}

PUBLISHED=""; SKIPPED=""
published() { PUBLISHED="${PUBLISHED:+$PUBLISHED, }$1"; }
skipped() { SKIPPED="${SKIPPED:+$SKIPPED, }$1"; }

if [ "$DRY" = 0 ]; then
  command -v gh >/dev/null 2>&1 || die "brak 'gh'"
  command -v curl >/dev/null 2>&1 || die "brak 'curl'"
  export GH_HOST=github.com
  gh auth status --hostname github.com || die "sprawdź logowanie gh do github.com"
fi

if [ -n "$PUBLISH_TAG" ]; then
  check_remote_tag "$PUBLISH_TAG"
  [ -n "$REMOTE_TAG" ] || die "brak tagu $PUBLISH_TAG w origin"
  HEAD_SHA="$(fetch_tag_commit "$PUBLISH_TAG" "$REMOTE_TAG")" || die "nie można pobrać tagu $PUBLISH_TAG z origin"
else
  HEAD_SHA="$(git rev-parse --verify HEAD)"
  if [ "$DRY" = 0 ]; then check_main; fi
  command -v cargo >/dev/null 2>&1 || die "brak 'cargo' w PATH"
  cargo metadata --locked --format-version 1 >/dev/null 2>&1 \
    || die "Cargo.lock nie zgadza się z Cargo.toml (uruchom 'cargo build' i zacommituj Cargo.lock)"
fi
VERSION="$(git show "$HEAD_SHA:Cargo.toml" | awk -F'"' '/^version[[:space:]]*=/ && !seen++ {print $2}')"
TAG="v$VERSION"
[[ $TAG =~ ^v[0-9]+\.[0-9]+\.[0-9]+$ ]] || die "niepoprawna wersja w Cargo.toml"
[ -z "$PUBLISH_TAG" ] || [ "$PUBLISH_TAG" = "$TAG" ] || die "wersja w Cargo.toml nie zgadza się z tagiem $PUBLISH_TAG"
SRC_URL="https://github.com/${SRC_REPO}/archive/refs/tags/${TAG}.tar.gz"
echo "==> parley $VERSION  (tag $TAG @ $SRC_REPO, $HEAD_SHA)"

if [ "$DRY" = 1 ]; then
  OUT="target/release-dry"
  rm -rf "$OUT"
  mkdir -p "$OUT/aur"
  TARBALL="$OUT/aur/${AUR_PKG}-${VERSION}.tar.gz"
  git archive --format=tar.gz --prefix="parley-${VERSION}/" -o "$TARBALL" "$HEAD_SHA"
  [ -z "$(git status --porcelain)" ] || echo "    uwaga: niezacommitowane zmiany NIE są w tarballu (bierze HEAD)"
  if LOCAL_TAG_SHA="$(git rev-parse -q --verify "refs/tags/${TAG}^{commit}")"; then
    if [ "$LOCAL_TAG_SHA" != "$HEAD_SHA" ]; then
      echo "    uwaga: lokalny tag $TAG wskazuje na inny commit ($LOCAL_TAG_SHA) — wydanie wymaga podbicia wersji"
    else
      echo "    uwaga: lokalny tag $TAG już istnieje na HEAD"
    fi
  fi
elif [ -z "$PUBLISH_TAG" ]; then
  check_remote_tag "$TAG"
  LOCAL_TAG_SHA="$(git rev-parse -q --verify "refs/tags/${TAG}^{commit}" || true)"
  if [ -n "$LOCAL_TAG_SHA" ] && [ "$LOCAL_TAG_SHA" != "$HEAD_SHA" ]; then
    die "tag $TAG już istnieje na innym commicie ($LOCAL_TAG_SHA) — podbij wersję w Cargo.toml"
  fi
  [ "$(remote_ref refs/heads/main)" = "$HEAD_SHA" ] \
    || die "HEAD musi być na szczycie origin/main. Zsynchronizuj main, wyślij commit i poczekaj na CI."
  if [ -n "$REMOTE_TAG" ]; then
    REMOTE_COMMIT="$(fetch_tag_commit "$TAG" "$REMOTE_TAG")" || die "nie można pobrać tagu $TAG z origin"
    [ "$REMOTE_COMMIT" = "$HEAD_SHA" ] || die "tag $TAG już istnieje w origin na innym commicie"
  elif release_exists "$TAP_REPO"; then
    die "wersja $VERSION była już wydana w $TAP_REPO z innego kodu — podbij wersję w Cargo.toml"
  fi

  run_tests
  require_ci
fi

# Sprawdź oba kanały przed utworzeniem tagu lub GitHub Release. Każde
# wydanie wysyła z własnych klonów, więc równoległa zmiana gałęzi kanału
# spowoduje odrzucenie zwykłego push zamiast podmiany sprawdzonej wersji.
if [ "$DRY" = 0 ]; then
  OUT="target/release-publish"
  mkdir -p "$OUT"
  CHANNELS="$(mktemp -d "$OUT/channels.XXXXXXXX")"
  trap 'rm -rf "$CHANNELS"' EXIT
  if [ "$DO_BREW" = 1 ]; then
    TAP_DIR="$CHANNELS/tap"
    git clone --quiet "$TAP_REMOTE" "$TAP_DIR"
    [ ! -L "$TAP_DIR/Formula" ] || die "Homebrew: dowiązanie zamiast katalogu Formula"
    check_channel_version Homebrew "$TAP_DIR/Formula/parley.rb"
  fi
  if [ "$DO_AUR" = 1 ] && command -v makepkg >/dev/null 2>&1; then
    AUR_DIR="$CHANNELS/aur"
    git clone --quiet "$AUR_REMOTE" "$AUR_DIR" || die "nie udało się sklonować repozytorium AUR"
    check_channel_version AUR "$AUR_DIR/PKGBUILD"
  fi
fi

if [ "$DRY" = 0 ] && [ -z "$PUBLISH_TAG" ]; then
  check_main
  if [ -n "$REMOTE_TAG" ]; then
    if [ -z "$LOCAL_TAG_SHA" ]; then
      git update-ref "refs/tags/$TAG" "$REMOTE_TAG" ""
    fi
    echo "==> main i tag $TAG są już w origin"
  else
    git tag -a "$TAG" "$HEAD_SHA" -m "parley $VERSION"
    [ "$(git rev-parse --verify "refs/tags/${TAG}^{commit}")" = "$HEAD_SHA" ] || die "tag $TAG uległ zmianie"
    if ! git push --atomic origin "$HEAD_SHA:refs/heads/main" "refs/tags/$TAG"; then
      check_remote_tag "$TAG"
      die "nie udało się potwierdzić wysłania main i tagu $TAG"
    fi
  fi
fi

if [ "$DRY" = 0 ]; then
  TARBALL="$OUT/parley-${VERSION}.tar.gz"
  curl -fsSL --retry 5 --retry-delay 3 --retry-all-errors -o "$TARBALL" "$SRC_URL"
  TOP="$(tar -tzf "$TARBALL" | awk -F/ '$1 != "pax_global_header" && top == "" { top = $1 } END { print top }')"
  [ "$TOP" = "parley-${VERSION}" ] || die "nieoczekiwany katalog w tarballu: '$TOP' (PKGBUILD zakłada parley-${VERSION})"
fi

# get-tar-commit-id czyta tylko nagłówek. Opróżnij potok, aby gzip
# zweryfikował też koniec archiwum i nie dostał SIGPIPE przy dużym pliku.
ARCHIVE_SHA="$(gzip -dc "$TARBALL" | { git get-tar-commit-id && cat >/dev/null; })" \
  || die "brak identyfikatora commitu w archiwum lub błąd odczytu"
[ "$ARCHIVE_SHA" = "$HEAD_SHA" ] || die "commit archiwum $ARCHIVE_SHA różni się od $HEAD_SHA"
SHA="$(sha256 "$TARBALL")"
echo "==> źródła: $SRC_URL"
echo "    sha256: $SHA"

if [ "$DRY" = 0 ]; then
  if release_exists "$SRC_REPO"; then
    skipped "GitHub Release (już istnieje)"
  else
    gh release create "$TAG" --repo "$SRC_REPO" --title "parley $VERSION" --generate-notes --verify-tag
    published "GitHub Release"
  fi
fi

# ───────────────────────── Homebrew ─────────────────────────
write_formula() {
  cat > "$1" <<FORMULA
class Parley < Formula
  desc "${DESC}"
  homepage "https://github.com/${SRC_REPO}"
  url "${SRC_URL}"
  sha256 "${SHA}"
  license "MIT"

  depends_on "rust" => :build
  depends_on "sqlite" if OS.linux?

  def install
    system "cargo", "install", "--bin", "parley", *std_cargo_args
  end

  test do
    assert_match version.to_s, shell_output("#{bin}/parley --version")
  end
end
FORMULA
}

if [ "$DO_BREW" = 0 ]; then
  skipped "Homebrew (--no-brew)"
elif [ "$DRY" = 1 ]; then
  write_formula "$OUT/parley.rb"
  echo "==> Homebrew: $OUT/parley.rb"
else
  mkdir -p "$TAP_DIR/Formula"
  write_formula "$TAP_DIR/Formula/parley.rb"
  git show "$HEAD_SHA:packaging/homebrew-tap-README.md" > "$TAP_DIR/README.md"
  git -C "$TAP_DIR" add Formula/parley.rb README.md
  if git -C "$TAP_DIR" diff --cached --quiet; then
    skipped "Homebrew (bez zmian)"
  else
    git -C "$TAP_DIR" commit --quiet -m "parley $VERSION"
    git -C "$TAP_DIR" push --quiet origin HEAD
    published "Homebrew"
  fi
fi

# ───────────────────────── AUR ─────────────────────────
write_aur() { # $1 = katalog docelowy
  git show "$HEAD_SHA:packaging/aur/PKGBUILD.in" |
    sed -e "s/@VERSION@/${VERSION}/" -e "s/@SHA256@/${SHA}/" > "$1/PKGBUILD"
  ( cd "$1" && makepkg --printsrcinfo > .SRCINFO )
}

if [ "$DO_AUR" = 0 ]; then
  skipped "AUR (--no-aur)"
elif ! command -v makepkg >/dev/null 2>&1; then
  skipped "AUR (brak makepkg)"
elif [ "$DRY" = 1 ]; then
  write_aur "$OUT/aur"
  echo "==> AUR: $OUT/aur/PKGBUILD (+ .SRCINFO); test budowy: (cd $OUT/aur && makepkg -f)"
else
  write_aur "$AUR_DIR"
  git -C "$AUR_DIR" add PKGBUILD .SRCINFO
  if git -C "$AUR_DIR" diff --cached --quiet; then
    skipped "AUR (bez zmian)"
  else
    git -C "$AUR_DIR" commit --quiet -m "parley $VERSION"
    git -C "$AUR_DIR" push --quiet origin HEAD:master
    published "AUR"
  fi
fi

echo
if [ "$DRY" = 1 ]; then
  echo "Dry run zakończony — nic nie zostało otagowane ani wypchnięte. Pliki: $OUT/"
else
  echo "Gotowe: parley $VERSION"
  echo "Opublikowano: ${PUBLISHED:-brak}"
fi
echo "Pominięto: ${SKIPPED:-brak}"

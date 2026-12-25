#!/usr/bin/env bash
#
# Wydaje parley: JEDEN tag vX.Y.Z w repo źródłowym, z którego budują wszystkie kanały.
#
#   tag vX.Y.Z (zbyhoo/parley)  ──►  tarball źródeł z GitHuba (jedna suma sha256)
#        ├─► GitHub Release w repo źródłowym
#        ├─► Homebrew: formuła budująca ze źródeł (macOS i Linux)  → repo tapa
#        └─► AUR: paczka parley-ai (PKGBUILD + .SRCINFO)           → aur.archlinux.org
#
# Działa na macOS i Linuksie — nic nie jest kompilowane na maszynie wydającej,
# więc każda platforma dostaje dokładnie ten sam kod (ten z tagu).
#
# Użycie:
#   packaging/release.sh             # pełne wydanie wersji z Cargo.toml
#   packaging/release.sh --dry-run   # nic nie taguje ani nie pushuje; pliki w target/release-dry/
#   packaging/release.sh --no-brew   # pomiń Homebrew
#   packaging/release.sh --no-aur    # pomiń AUR
#
# Wymagania: git, gh (zalogowany), curl, cargo; dla AUR: makepkg + klucz SSH w AUR.
#
set -euo pipefail

cd "$(dirname "$0")/.."

SRC_REPO="${PARLEY_SRC_REPO:-zbyhoo/parley}"
TAP_REPO="${PARLEY_TAP_REPO:-zbyhoo/homebrew-parley}"
AUR_PKG="${PARLEY_AUR_PKG:-parley-ai}"
AUR_REMOTE="ssh://aur@aur.archlinux.org/${AUR_PKG}.git"
DESC="Terminal agent teams with Codex, Claude Code, Pi and Antigravity"

DRY=0; DO_BREW=1; DO_AUR=1
for arg in "$@"; do
  case "$arg" in
    --dry-run) DRY=1 ;;
    --no-brew) DO_BREW=0 ;;
    --no-aur)  DO_AUR=0 ;;
    -h|--help) sed -n '2,21p' "$0" | sed 's/^# \{0,1\}//'; exit 0 ;;
    *) echo "błąd: nieznana opcja '$arg' (zobacz --help)" >&2; exit 2 ;;
  esac
done

die() { echo "błąd: $*" >&2; exit 1; }
sha256() { if command -v sha256sum >/dev/null 2>&1; then sha256sum "$1"; else shasum -a 256 "$1"; fi | awk '{print $1}'; }

VERSION="$(awk -F'"' '/^version[[:space:]]*=/{print $2; exit}' Cargo.toml)"
[ -n "$VERSION" ] || die "nie znalazłem wersji w Cargo.toml"
TAG="v$VERSION"
SRC_URL="https://github.com/${SRC_REPO}/archive/refs/tags/${TAG}.tar.gz"
echo "==> parley $VERSION  (tag $TAG @ $SRC_REPO)$([ $DRY = 1 ] && echo '  [DRY RUN]')"

# Cargo.lock musi zgadzać się z Cargo.toml — inaczej żaden build --locked z tagu nie przejdzie.
cargo metadata --locked --format-version 1 >/dev/null 2>&1 \
  || die "Cargo.lock nie zgadza się z Cargo.toml (uruchom 'cargo build' i zacommituj Cargo.lock)"

if [ $DRY = 1 ]; then
  OUT="target/release-dry"
  rm -rf "$OUT"; mkdir -p "$OUT/aur"
  # Odpowiednik tarballa tagu, ale z lokalnego HEAD. Nazwa pliku = nazwa źródła w
  # PKGBUILD, więc `makepkg` w $OUT/aur zbuduje paczkę bez pobierania czegokolwiek.
  TARBALL="$OUT/aur/${AUR_PKG}-${VERSION}.tar.gz"
  git archive --format=tar.gz --prefix="parley-${VERSION}/" -o "$TARBALL" HEAD
  [ -z "$(git status --porcelain)" ] || echo "    uwaga: niezacommitowane zmiany NIE są w tarballu (bierze HEAD)"
  if ! git rev-parse -q --verify "refs/tags/${TAG}" >/dev/null \
     && gh release view "$TAG" --repo "$TAP_REPO" >/dev/null 2>&1; then
    echo "    uwaga: $VERSION była już wydana w $TAP_REPO — prawdziwe wydanie wymaga podbicia wersji"
  fi
else
  # --- preflight ---
  [ "$(git rev-parse --abbrev-ref HEAD)" = "main" ] || die "wydanie tylko z gałęzi main"
  [ -z "$(git status --porcelain)" ] || die "drzewo robocze nie jest czyste — zacommituj zmiany"
  git fetch --quiet --tags origin
  [ -z "$(git rev-list HEAD..origin/main)" ] || die "main jest za origin/main — zrób git pull"
  command -v gh >/dev/null 2>&1 || die "brak 'gh'"

  # --- tag: jeden na wersję, nigdy nie przesuwany ---
  HEAD_SHA="$(git rev-parse HEAD)"
  if TAG_SHA="$(git rev-parse -q --verify "refs/tags/${TAG}^{commit}")"; then
    [ "$TAG_SHA" = "$HEAD_SHA" ] \
      || die "tag $TAG już istnieje na innym commicie ($TAG_SHA) — podbij wersję w Cargo.toml"
    echo "==> tag $TAG już jest na HEAD — kontynuuję"
  else
    # Wersje sprzed tagów w repo źródłowym żyły tylko jako release w tapie (inna binarka).
    if gh release view "$TAG" --repo "$TAP_REPO" >/dev/null 2>&1; then
      die "wersja $VERSION była już wydana w $TAP_REPO z innego kodu — podbij wersję w Cargo.toml"
    fi
    git tag -a "$TAG" -m "parley $VERSION"
    echo "==> utworzono tag $TAG"
  fi
  git push origin main "$TAG"

  # --- tarball źródeł tagu: jedno źródło i jedna suma dla wszystkich kanałów ---
  OUT="target/release"
  rm -rf "$OUT"; mkdir -p "$OUT"
  TARBALL="$OUT/parley-${VERSION}.tar.gz"
  curl -fsSL --retry 5 --retry-delay 3 --retry-all-errors -o "$TARBALL" "$SRC_URL"
  # awk czyta całe wejście — `head -1` zamknąłby potok i przy pipefail ubił skrypt (SIGPIPE).
  TOP="$(tar -tzf "$TARBALL" | awk -F/ 'NR==1{print $1}')"
  [ "$TOP" = "parley-${VERSION}" ] || die "nieoczekiwany katalog w tarballu: '$TOP' (PKGBUILD zakłada parley-${VERSION})"

  if gh release view "$TAG" --repo "$SRC_REPO" >/dev/null 2>&1; then
    echo "==> GitHub Release $TAG już istnieje"
  else
    gh release create "$TAG" --repo "$SRC_REPO" --title "parley $VERSION" --generate-notes --verify-tag
  fi
fi

SHA="$(sha256 "$TARBALL")"
echo "==> źródła: $SRC_URL"
echo "    sha256: $SHA"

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

if [ $DO_BREW = 0 ]; then
  echo "==> Homebrew: pominięte (--no-brew)"
elif [ $DRY = 1 ]; then
  write_formula "$OUT/parley.rb"
  echo "==> Homebrew: $OUT/parley.rb"
else
  TAP_DIR="target/tap"
  if [ -d "$TAP_DIR/.git" ]; then git -C "$TAP_DIR" pull --quiet --ff-only
  else rm -rf "$TAP_DIR"; git clone --quiet "git@github.com:${TAP_REPO}.git" "$TAP_DIR"; fi
  mkdir -p "$TAP_DIR/Formula"
  write_formula "$TAP_DIR/Formula/parley.rb"
  cp packaging/homebrew-tap-README.md "$TAP_DIR/README.md"
  git -C "$TAP_DIR" add Formula/parley.rb README.md
  if git -C "$TAP_DIR" diff --cached --quiet; then
    echo "==> Homebrew: formuła bez zmian"
  else
    git -C "$TAP_DIR" commit --quiet -m "parley $VERSION"
    git -C "$TAP_DIR" push --quiet
    echo "==> Homebrew: formuła wypushowana do $TAP_REPO"
  fi
fi

# ───────────────────────── AUR ─────────────────────────
write_aur() { # $1 = katalog docelowy
  sed -e "s/@VERSION@/${VERSION}/" -e "s/@SHA256@/${SHA}/" packaging/aur/PKGBUILD.in > "$1/PKGBUILD"
  ( cd "$1" && makepkg --printsrcinfo > .SRCINFO )
}

if [ $DO_AUR = 0 ]; then
  echo "==> AUR: pominięte (--no-aur)"
elif ! command -v makepkg >/dev/null 2>&1; then
  echo "==> AUR: pominięte — brak 'makepkg' (uruchom na Archu: packaging/release.sh --no-brew)"
elif [ $DRY = 1 ]; then
  write_aur "$OUT/aur"
  echo "==> AUR: $OUT/aur/PKGBUILD (+ .SRCINFO); test budowy: (cd $OUT/aur && makepkg -f)"
else
  AUR_DIR="target/aur"
  rm -rf "$AUR_DIR"
  if git clone --quiet "$AUR_REMOTE" "$AUR_DIR" 2>/dev/null; then
    write_aur "$AUR_DIR"
    git -C "$AUR_DIR" add PKGBUILD .SRCINFO
    if git -C "$AUR_DIR" diff --cached --quiet; then
      echo "==> AUR: bez zmian"
    else
      git -C "$AUR_DIR" commit --quiet -m "parley $VERSION"
      git -C "$AUR_DIR" push --quiet origin HEAD:master
      echo "==> AUR: wypushowano $AUR_PKG $VERSION"
    fi
  else
    mkdir -p "$OUT/aur"; write_aur "$OUT/aur"
    echo "==> AUR: pominięte — brak dostępu SSH do $AUR_REMOTE"
    echo "    (konto na aur.archlinux.org + klucz SSH; pliki do ręcznego pusha: $OUT/aur/)"
  fi
fi

echo
if [ $DRY = 1 ]; then
  echo "Dry run zakończony — nic nie zostało otagowane ani wypchnięte. Pliki: $OUT/"
else
  echo "Gotowe: parley $VERSION"
  echo "  Homebrew:  brew install zbyhoo/parley/parley"
  echo "  Arch/AUR:  yay -S $AUR_PKG"
  echo "  cargo:     cargo install --git https://github.com/${SRC_REPO} --tag $TAG --bin parley --locked"
fi

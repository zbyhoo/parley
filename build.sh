#!/usr/bin/env bash
#
# Buduje lokalnie binarkę `parley` (release) do dist/ — do testów. Wydania robi packaging/release.sh.
# Wynik: dist/parley — samodzielna binarka (macOS lub Linux).
#
set -euo pipefail

cd "$(dirname "$0")"

if ! command -v cargo >/dev/null 2>&1; then
  # cargo/rustc nie zawsze są w domyślnym PATH (np. brak ~/.cargo/bin).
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

if ! command -v cargo >/dev/null 2>&1; then
  echo "błąd: nie znaleziono 'cargo' w PATH, ~/.cargo/bin ani w ~/.rustup/toolchains/stable-*/bin" >&2
  exit 1
fi

echo "==> cargo build --locked --release --bin parley"
cargo build --locked --release --bin parley

mkdir -p dist
cp "${CARGO_TARGET_DIR:-target}/release/parley" dist/parley.tmp
mv -f dist/parley.tmp dist/parley

echo
echo "Gotowe: $(pwd)/dist/parley"
echo "Architektura: $(lipo -archs dist/parley 2>/dev/null || file -b dist/parley 2>/dev/null || uname -m)"
echo "Rozmiar:      $(du -h dist/parley | cut -f1)"

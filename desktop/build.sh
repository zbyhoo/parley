#!/bin/bash
set -euo pipefail
cd "$(dirname "$0")/.."
umask 077
export MACOSX_DEPLOYMENT_TARGET=14.0
export CLANG_MODULE_CACHE_PATH="$PWD/target/cache"
mkdir -p target/{cache,Parley.iconset,render}
[[ "$(uname -m)" == arm64 ]]
cargo rustc --release --locked --offline --features desktop --lib --crate-type staticlib
object=target/pty-release.o
if [[ "${1:-release}" == tests ]]; then object=target/pty-tests.o; fi
if [[ "${1:-release}" == check ]]; then object=target/pty-check.o; fi
clang -target arm64-apple-macosx14.0 -Wall -Werror -O2 -c desktop/PTY.c -o "$object"
flags=(-swift-version 6 -target arm64-apple-macosx14.0 -import-objc-header desktop/Bridge.h)
link=("$object" target/release/libparley.a -lsqlite3)
build_probe() {
    swiftc "${flags[@]}" -D CHECK -O -whole-module-optimization desktop/Sources/*.swift desktop/Checks/Probe.swift "${link[@]}" -o target/parley-check
}
case "${1:-release}" in
release)
    app=target/Parley.app/Contents
    mkdir -p "$app"/{MacOS,Resources}
    cp desktop/Info.plist "$app/Info.plist"
    plutil -lint "$app/Info.plist"
    swiftc "${flags[@]}" -O -whole-module-optimization desktop/Sources/*.swift "${link[@]}" -o "$app/MacOS/Parley"
    swiftc "${flags[@]}" desktop/Sources/Mark.swift desktop/Icon.swift -o target/icon
    target/icon
    codesign --force --sign - --options runtime --timestamp=none target/Parley.app
    codesign --verify --strict --deep --verbose=2 target/Parley.app
    file "$app/MacOS/Parley"
    ;;
check)
    build_probe
    ;;
tests)
    build_probe
    swiftc "${flags[@]}" -D CHECK -whole-module-optimization desktop/Sources/*.swift desktop/Checks/Finder.swift "${link[@]}" -o target/finder-test
    swiftc "${flags[@]}" -D FIXTURE -O -whole-module-optimization desktop/Sources/*.swift desktop/Tests/*.swift desktop/Checks/Probe.swift "${link[@]}" -o target/testswift
    ;;
*) echo "build.sh [release|tests|check]" >&2; exit 2;;
esac

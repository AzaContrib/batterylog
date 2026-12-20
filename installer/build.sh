#!/bin/sh
# Tauri's MSVC target links the WebView2 loader statically so the
# installer and both standalone downloads need no sidecar DLL.
set -eu
ROOT=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd)
cd "$ROOT"

VERSION=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -n 1)
MAKENSIS=${MAKENSIS:-makensis}
mkdir -p dist
for arch in x86_64 aarch64; do
  target="$arch-pc-windows-msvc"
  case "$arch" in
    x86_64) name=x86_64 ;;
    aarch64) name=arm64 ;;
  esac
  if [ "${SKIP_BUILD:-0}" != "1" ]; then
    case $(uname -s) in
      MINGW*|MSYS*|CYGWIN*) cargo build --locked --release --target "$target" ;;
      *) cargo xwin build --locked --release --target "$target" ;;
    esac
    cp "target/$target/release/batterylog.exe" "dist/batterylog-$name.exe"
  fi
done

"$MAKENSIS" \
  -DVERSION="$VERSION" \
  -DVERSION4="${VERSION%%-*}.0" \
  -DSRCEXE_X64="$ROOT/dist/batterylog-x86_64.exe" \
  -DSRCEXE_ARM64="$ROOT/dist/batterylog-arm64.exe" \
  -DPLUGINDIR="$ROOT/installer/plugins/x86-unicode" \
  -DICONFILE="$ROOT/assets/battery.ico" \
  -DOUTFILE="$ROOT/dist/batterylog-setup.exe" \
  installer/batterylog.nsi

sha256sum dist/batterylog-setup.exe dist/batterylog-x86_64.exe dist/batterylog-arm64.exe

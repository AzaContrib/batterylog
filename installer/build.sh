#!/bin/sh
# Build dist/batterylog-setup.exe (dual-arch NSIS installer: installs
# the native x86_64 or ARM64 binary depending on the machine).
# Also copies the standalone exes to dist/batterylog-x86_64.exe and
# dist/batterylog-arm64.exe.
#
# Requires:
#   * makensis (NSIS 3.x): Debian/Ubuntu: apt install nsis
#     Arch: AUR `nsis-bin`, or extract the Debian nsis/nsis-common
#     .deb packages and set MAKENSIS=/path/to/makensis
#     NSISDIR=/path/to/share/nsis
#   * LLVM-MinGW (for aarch64-pc-windows-gnullvm): download the
#     ucrt x86_64 tarball from
#     https://github.com/mstorsjo/llvm-mingw/releases
#     and set LLVM_MINGW_BIN=/path/to/llvm-mingw/bin
#     (auto-detected if aarch64-w64-mingw32-clang is on PATH, or in
#     /tmp/llvm-mingw*/bin, /opt/llvm-mingw/bin, ~/llvm-mingw/bin)
#   * rustup target add aarch64-pc-windows-gnullvm x86_64-pc-windows-gnu
# Set SKIP_BUILD=1 to reuse existing target/.../batterylog.exe files.
set -eu

ROOT=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd)
cd "$ROOT"

VERSION=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -n 1)
VERSION4="$(printf '%s' "$VERSION" | sed 's/-.*//').0"
SRCEXE_X64="$ROOT/target/x86_64-pc-windows-gnu/release/batterylog.exe"
SRCEXE_ARM64="$ROOT/target/aarch64-pc-windows-gnullvm/release/batterylog.exe"

# --- locate LLVM-MinGW (ARM64 clang driver, llvm-windres, ...) ---
find_llvm_mingw_bin() {
  if [ -n "${LLVM_MINGW_BIN:-}" ]; then echo "$LLVM_MINGW_BIN"; return; fi
  if command -v aarch64-w64-mingw32-clang >/dev/null 2>&1; then
    dirname "$(command -v aarch64-w64-mingw32-clang)"; return
  fi
  for d in /tmp/llvm-mingw*/bin /opt/llvm-mingw/bin "$HOME"/llvm-mingw/bin; do
    if [ -x "$d/aarch64-w64-mingw32-clang" ]; then echo "$d"; return; fi
  done
}
LLVM_MINGW_BIN=$(find_llvm_mingw_bin || true)
if [ -z "$LLVM_MINGW_BIN" ]; then
  echo "error: LLVM-MinGW not found (needed for the ARM64 build)." >&2
  echo "Download the ucrt x86_64 tarball from" >&2
  echo "  https://github.com/mstorsjo/llvm-mingw/releases" >&2
  echo "extract it, and set LLVM_MINGW_BIN=/path/to/llvm-mingw/bin" >&2
  exit 1
fi
if [ "${SKIP_BUILD:-0}" != "1" ]; then
  # x86_64 first, with the system MinGW GCC: LLVM-MinGW's
  # x86_64-w64-mingw32-gcc (clang-based) shadows it on PATH and
  # cannot link the GCC-runtime objects rustc produces (-lgcc_eh).
  # (Strip it even if the caller's PATH already contains it.)
  PATH_BEFORE_LLVM=$(printf '%s' "$PATH" | sed "s|$LLVM_MINGW_BIN:||g")
  PATH=$PATH_BEFORE_LLVM cargo build --release --target x86_64-pc-windows-gnu
  export PATH="$LLVM_MINGW_BIN:$PATH_BEFORE_LLVM"
  # ARM64: clang driver + our windres shim (--target=aarch64-windows;
  # winresource passes no target for aarch64 and llvm-windres would
  # otherwise emit an x86_64 COFF resource object).
  export CC_aarch64_pc_windows_gnullvm=aarch64-w64-mingw32-clang
  export CXX_aarch64_pc_windows_gnullvm=aarch64-w64-mingw32-clang++
  export AR_aarch64_pc_windows_gnullvm=aarch64-w64-mingw32-ar
  export WINDRES="$ROOT/tools/windres-aarch64.sh"
  # Linker wrapper substitutes static libunwind.a for -lunwind
  # (otherwise the exe imports libunwind.dll, which stock Windows
  # ARM64 does not ship and the service would fail to start).
  RUSTFLAGS="-C linker=$ROOT/tools/linker-aarch64.py" \
    cargo build --release --target aarch64-pc-windows-gnullvm
fi
[ -f "$SRCEXE_X64" ] || { echo "error: $SRCEXE_X64 not found" >&2; exit 1; }
[ -f "$SRCEXE_ARM64" ] || { echo "error: $SRCEXE_ARM64 not found" >&2; exit 1; }

MAKENSIS=${MAKENSIS:-}
if [ -z "$MAKENSIS" ]; then
  if command -v makensis >/dev/null 2>&1; then
    MAKENSIS=makensis
  else
    echo "error: makensis not found. Install NSIS 3.x (apt install nsis)" >&2
    echo "or set MAKENSIS=/path/to/makensis (with NSISDIR if extracted)." >&2
    exit 1
  fi
fi

mkdir -p dist
cp "$SRCEXE_X64" dist/batterylog-x86_64.exe
cp "$SRCEXE_ARM64" dist/batterylog-arm64.exe

"$MAKENSIS" \
  -DVERSION="$VERSION" \
  -DVERSION4="$VERSION4" \
  -DSRCEXE_X64="$SRCEXE_X64" \
  -DSRCEXE_ARM64="$SRCEXE_ARM64" \
  -DICONFILE="$ROOT/assets/battery.ico" \
  -DOUTFILE="$ROOT/dist/batterylog-setup.exe" \
  installer/batterylog.nsi

echo "built dist/ (version $VERSION):"
sha256sum dist/batterylog-setup.exe dist/batterylog-x86_64.exe dist/batterylog-arm64.exe
file dist/batterylog-x86_64.exe dist/batterylog-arm64.exe

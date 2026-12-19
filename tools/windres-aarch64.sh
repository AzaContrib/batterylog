#!/bin/sh
# winresource passes no --target for aarch64, so llvm-windres would
# emit a host (x86_64) COFF object. Force the ARM64 target instead.
exec llvm-windres --target=aarch64-windows "$@"

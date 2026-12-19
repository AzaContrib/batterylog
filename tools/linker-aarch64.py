#!/usr/bin/env python3
"""Linker wrapper for aarch64-pc-windows-gnullvm builds.

rustc/std links `-lunwind`, which clang/lld resolves to the
*import* library libunwind.dll.a -- producing a libunwind.dll
import that stock Windows ARM64 does not satisfy (the exe would
fail to start). Substituting LLVM-MinGW's static libunwind.a at
exactly that position in the link line keeps everything static.
"""
import os
import shutil
import subprocess
import sys


def main() -> int:
    clang = shutil.which("aarch64-w64-mingw32-clang")
    if not clang:
        print("linker-aarch64: aarch64-w64-mingw32-clang not on PATH", file=sys.stderr)
        return 127
    bindir = os.path.dirname(os.path.realpath(clang))
    archive = os.path.normpath(
        os.path.join(bindir, "..", "aarch64-w64-mingw32", "lib", "libunwind.a")
    )
    if not os.path.isfile(archive):
        print(f"linker-aarch64: static libunwind not found at {archive}", file=sys.stderr)
        return 127
    args = [archive if a in ("-lunwind", "-l:libunwind.dll.a") else a for a in sys.argv[1:]]
    return subprocess.call([clang] + args)


if __name__ == "__main__":
    sys.exit(main())

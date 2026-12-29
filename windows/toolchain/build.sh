#!/bin/bash
set -eu
cd "$(dirname "$0")"
export ZIG="$PWD/../../.cache/windows/zig/ziglang/zig"
export PATH="$PWD:$PATH"
export ZIG_GLOBAL_CACHE_DIR="$PWD/../target/zigcache"
export ZIG_LOCAL_CACHE_DIR="$PWD/../target/ziglocal"
export CC_x86_64_pc_windows_gnu="$PWD/zigcc"
export AR_x86_64_pc_windows_gnu="$PWD/zigar"
export CARGO_TARGET_X86_64_PC_WINDOWS_GNU_LINKER="$PWD/zigcc"
cd ..
cargo build "$@" --locked --target x86_64-pc-windows-gnu --release

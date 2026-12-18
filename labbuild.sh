#!/bin/bash
# Cross-build MCPU-Lab.exe for Windows from WSL/Linux (x86_64-pc-windows-gnu, mingw-w64 linker).
# usage: ./labbuild.sh        (output: ./MCPU-Lab.exe)
set -e
[ -f ~/.cargo/env ] && source ~/.cargo/env
rustup target list --installed | grep -q x86_64-pc-windows-gnu || rustup target add x86_64-pc-windows-gnu 2>&1 | tail -2
cd "$(dirname "$0")"
T=${CARGO_TARGET_DIR:-/opt/mcpu-lab-target}   # a Linux-side target dir builds much faster than one on /mnt/c
export CARGO_TARGET_X86_64_PC_WINDOWS_GNU_LINKER=x86_64-w64-mingw32-gcc
cargo build --release --target x86_64-pc-windows-gnu --target-dir "$T" 2>&1 | grep -E "^(error|warning)|Finished" -A12 | head -100
cp "$T/x86_64-pc-windows-gnu/release/mcpu-lab.exe" ./MCPU-Lab.exe
ls -la ./MCPU-Lab.exe

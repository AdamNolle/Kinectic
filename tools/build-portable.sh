#!/usr/bin/env bash
# Build both x86-64 Linux runtimes on an x86-64 GNU/Linux host.
set -euo pipefail
cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.."
gnu=x86_64-unknown-linux-gnu
musl=x86_64-unknown-linux-musl
target=${CARGO_TARGET_DIR:-target}
libc=${KINECTIC_MUSL_LIBC:-/lib/x86_64-linux-musl/libc.so}
[[ -f "$libc" ]] || { echo 'Install musl-tools or set KINECTIC_MUSL_LIBC to musl libc.so.' >&2; exit 1; }

cargo zigbuild --locked --release --target "$gnu.2.17"

# A static musl executable cannot dlopen the host's libusb and graphics
# drivers. Use shared musl and Rust's matching unwinder instead of glibc's
# libgcc_s. Restrict the extra linker search path to this binary.
shim=$(mktemp -d)
trap 'rm -rf -- "$shim"' EXIT
unwind="$(rustc --print target-libdir --target "$musl")/self-contained/libunwind.a"
[[ -f "$unwind" ]] || { echo "Install the Rust target with rustup target add $musl" >&2; exit 1; }
ln -s "$unwind" "$shim/libgcc_s.a"
ln -s "$(realpath "$libc")" "$shim/libc.so"
export CARGO_TARGET_X86_64_UNKNOWN_LINUX_MUSL_LINKER=musl-gcc
export CARGO_TARGET_X86_64_UNKNOWN_LINUX_MUSL_RUSTFLAGS='-C target-feature=-crt-static'
cargo rustc --release --locked --target "$musl" -- -L "native=$shim"
bash tools/package-linux.sh "$target/$gnu/release/kinectic" "$target/$musl/release/kinectic"

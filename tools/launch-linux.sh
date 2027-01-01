#!/bin/sh
# Use the desktop's C library so the GPU, window system and USB libraries
# loaded at runtime agree with the rest of the process.
set -eu
case $(uname -m) in
    x86_64|amd64) ;;
    *) echo 'This archive is for x86-64. Build Kinectic from source on this architecture.' >&2; exit 1 ;;
esac
path=$(readlink -f "$0")
dir=${path%/*}
if [ -e /lib/ld-musl-x86_64.so.1 ]; then
    # Both interpreters may be present, e.g. Alpine with gcompat or
    # Debian with musl-tools. Prefer the libc that started this shell.
    runtime=
    if [ -r /proc/self/maps ]; then
        while IFS= read -r line; do
            case "$line" in
                */ld-musl-*|*/libc.musl-*) runtime=musl; break ;;
                */libc.so.6|*/libc-[0-9]*.so) runtime=gnu; break ;;
            esac
        done < /proc/self/maps
    fi
    # Leave the read loop before exec so MCP still receives the caller's stdin.
    if [ -z "$runtime" ]; then
        case $(ldd --version 2>&1 || :) in
            *musl*) runtime=musl ;;
        esac
    fi
    if [ "$runtime" = musl ] || [ ! -e /lib64/ld-linux-x86-64.so.2 ]; then
        exec "$dir/libexec/kinectic-musl" "$@"
    fi
fi
if [ ! -e /lib64/ld-linux-x86-64.so.2 ]; then
    echo 'Missing x86-64 loader. See docs/distribution.md for NixOS and source builds.' >&2
    exit 1
fi
exec "$dir/libexec/kinectic-gnu" "$@"

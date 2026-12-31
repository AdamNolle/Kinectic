#!/usr/bin/env bash
# Run the Linux Kinectic app with its camera owned by Windows.
set -euo pipefail

if [[ -z ${KINECTIC_WINDOWS_EXE:-} ]]; then
    if ! localappdata=$(cmd.exe /d /c 'echo %LOCALAPPDATA%' | tr -d '\r'); then
        printf 'Could not read Windows LOCALAPPDATA. Set KINECTIC_WINDOWS_EXE.\n' >&2
        exit 1
    fi
    windows_data=$(wslpath -u "$localappdata")
    for candidate in "$windows_data/Kinectic/kinectic.exe" "$windows_data/Programs/Kinectic/kinectic.exe"; do
        if [[ -f "$candidate" ]]; then
            KINECTIC_WINDOWS_EXE=$candidate
            break
        fi
    done
    if [[ -z ${KINECTIC_WINDOWS_EXE:-} ]]; then
        printf 'Set KINECTIC_WINDOWS_EXE to the absolute WSL path of the Windows kinectic.exe.\n' >&2
        exit 1
    fi
fi
if [[ "$KINECTIC_WINDOWS_EXE" != /* || "${KINECTIC_WINDOWS_EXE,,}" != *.exe || ! -f "$KINECTIC_WINDOWS_EXE" ]]; then
    printf 'KINECTIC_WINDOWS_EXE must be an absolute WSL path to an existing Windows executable.\n' >&2
    exit 1
fi
export KINECTIC_WINDOWS_EXE

# The process that owns the physical USB device can read its descriptors.
case "${1:-}" in
    --record-raw)
        [[ $# == 3 ]] || { echo 'Use --record-raw SECONDS NEW_FILE.kraw' >&2; exit 1; }
        destination=$(wslpath -w "$(realpath -m -- "$3")")
        exec "$KINECTIC_WINDOWS_EXE" "$1" "$2" "$destination" ;;
    --device-info|--firmware-info|--verify-raw) exec "$KINECTIC_WINDOWS_EXE" "$@" ;;
esac

# With a hybrid-GPU machine, opt in to WSLg X11 and Mesa's NVIDIA adapter.
if [[ ${KINECTIC_WSL_NVIDIA:-0} == 1 ]]; then
    export WINIT_UNIX_BACKEND=x11
    unset WAYLAND_DISPLAY WAYLAND_SOCKET
    export GALLIUM_DRIVER=d3d12
    export LD_LIBRARY_PATH=/usr/lib/wsl/lib:${LD_LIBRARY_PATH:-}
    export MESA_LOADER_DRIVER_OVERRIDE=d3d12
    export MESA_D3D12_DEFAULT_ADAPTER_NAME=NVIDIA
fi

binary=${KINECTIC_LINUX_EXE:-"$HOME/.cache/kinectic/target/release/kinectic"}
if [[ ! -x "$binary" ]]; then
    printf 'Set KINECTIC_LINUX_EXE to the built Linux executable. Missing: %s\n' "$binary" >&2
    exit 1
fi
exec "$binary" "$@"

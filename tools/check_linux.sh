#!/usr/bin/env bash
set -euo pipefail

repo=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)
binary=${1:-"$HOME/.cache/kinectic/target/release/kinectic"}
if [[ ! -x "$binary" ]]; then
    printf 'Pass the path to a built Linux Kinectic executable. Missing: %s\n' "$binary" >&2
    exit 1
fi

scratch=$(mktemp -d)
trap 'rm -rf -- "$scratch"' EXIT
"${CC:-cc}" -std=c11 -O2 -Wall -Wextra -Werror -fPIC -shared \
    "$repo/tools/fixture_camera.c" -o "$scratch/libfreenect-fixture.so" -lm

# The fixture supplies all USB entry points. No physical Kinect is opened.
unset KINECTIC_WINDOWS_EXE
export KINECT_FREENECT_LIB="$scratch/libfreenect-fixture.so"
timeout 20 "$binary" --probe
timeout 50 "$binary" --verify
mkdir "$scratch/recovery"
KINECT_TEST_RECOVERY_DIR="$scratch/recovery" timeout 50 "$binary" --verify-hd
for event in disconnected closed-failed-session reopened frames-after-reconnect; do
    if [[ ! -f "$scratch/recovery/$event" ]]; then
        printf 'HD recovery check did not reach %s.\n' "$event" >&2
        exit 1
    fi
done
timeout 45 "$binary" --sweep-hd room 2 "$scratch/test.ply"
test -s "$scratch/test.ply"
for name in view-01.png depth-01.png aligned-01.png views.json; do
    test -s "$scratch/test.photos/$name"
done

# Re-create a completed recording view from the RGB-D data saved by the sweep.
mkdir -p "$scratch/recording/view-000001"
cp "$scratch/test.photos/"{depth-01.png,aligned-01.png,views.json} "$scratch/recording/view-000001/"
python3 - "$scratch/recording/view-000001/views.json" <<'PY'
import json
import sys
from pathlib import Path

manifest = Path(sys.argv[1])
manifest.write_text(json.dumps(json.loads(manifest.read_text())[:1]))
PY
timeout 30 "$binary" --rebuild-room "$scratch/recording" "$scratch/rebuilt.ply" 12
python3 - "$scratch/rebuilt.ply" <<'PY'
import sys

with open(sys.argv[1], "rb") as mesh:
    header = mesh.read(4096).split(b"end_header\n", 1)[0].splitlines()
assert header[0] == b"ply"
assert any(line.startswith(b"element face ") and int(line.split()[-1]) > 0 for line in header)
PY
cp "$scratch/rebuilt.ply" "$scratch/before.ply"
if timeout 30 "$binary" --rebuild-room "$scratch/recording" "$scratch/rebuilt.ply" 12 2>"$scratch/duplicate-error"; then
    printf 'Room replay overwrote an existing output.\n' >&2
    exit 1
fi
grep -F 'Replay output already exists' "$scratch/duplicate-error"
cmp "$scratch/before.ply" "$scratch/rebuilt.ply"

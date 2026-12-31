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
export KINECT_FREENECT_LIB="$scratch/libfreenect-fixture.so"
timeout 20 "$binary" --probe
timeout 50 "$binary" --verify
KINECT_TEST_DISCONNECT=1 timeout 50 "$binary" --verify-hd
timeout 45 "$binary" --sweep-hd room 2 "$scratch/test.ply"
test -s "$scratch/test.ply"
for name in view-01.png depth-01.png aligned-01.png views.json; do
    test -s "$scratch/test.photos/$name"
done

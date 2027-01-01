#!/usr/bin/env bash
set -euo pipefail
cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.."
binary=${1:?Run bash tools/build-portable.sh to build the two Linux executables.}
musl=${2:?Supply the dynamic musl executable as the second argument.}
version=$(awk -F'"' '/^version = / {print $2; exit}' Cargo.toml)
[[ -n "$version" ]] || { echo "Could not read the package version." >&2; exit 1; }
[[ -x "$binary" && -x "$musl" ]] || { echo "Build both Linux executables first." >&2; exit 1; }
export LC_ALL=C
for exe in "$binary" "$musl"; do
    readelf -h "$exe" | grep 'Machine:.*X86-64' >/dev/null || { echo "Expected Linux x86-64." >&2; exit 1; }
done
readelf -l "$binary" | grep '/lib64/ld-linux-x86-64.so.2' >/dev/null
readelf -l "$musl" | grep '/lib/ld-musl-x86_64.so.1' >/dev/null
[[ $(readelf -d "$musl" | awk '/NEEDED/{print $NF}') == '[libc.so]' ]] || {
    echo 'Unexpected musl runtime dependency.' >&2; exit 1;
}
glibc=$(readelf --version-info "$binary" | grep -oE 'GLIBC_[0-9.]+' | sort -Vu | tail -1)
[[ "$glibc" == GLIBC_2.17 ]] || { echo "Expected GLIBC_2.17, found $glibc." >&2; exit 1; }

work=$(mktemp -d)
trap 'rm -rf -- "$work"' EXIT
portable="$work/Kinectic"
install -Dm755 tools/launch-linux.sh "$portable/kinectic"
install -m644 tools/portable.nix "$portable/default.nix"
install -Dm755 "$binary" "$portable/libexec/kinectic-gnu"
install -Dm755 "$musl" "$portable/libexec/kinectic-musl"
strip --strip-unneeded "$portable/libexec/"*
install -Dm644 assets/kinectic.png "$portable/assets/kinectic.png"
install -m644 README.md "$portable/"
install -d "$portable/docs" "$portable/licenses"
install -m644 docs/{cad,distribution,dlss,freenect,mcp,motor,performance,preservation,scanning}.md \
    docs/performance.svg docs/review.png "$portable/docs/"
install -m644 assets/{archivo,instrumentserif}-OFL.txt "$portable/licenses/"
for file in NOTICE CONTRIB APACHE20; do
    install -m644 "src/native/control/$file" "$portable/licenses/Rust-camera-$file.txt"
done
cat > "$portable/70-kinectic.rules" <<'RULES'
# Kinect v1 cameras and the dedicated 1414 tilt motor for the local desktop user.
SUBSYSTEM=="usb", ENV{DEVTYPE}=="usb_device", ATTR{idVendor}=="045e", ATTR{idProduct}=="02ae|02bf|02b0", TAG+="uaccess"
RULES
archive=Kinectic-Linux-x64-portable.tar.gz
tar --owner=0 --group=0 --numeric-owner -czf "$work/$archive" -C "$work" Kinectic

deb="$work/deb"
doc="$deb/usr/share/doc/kinectic"
install -Dm755 "$portable/libexec/kinectic-gnu" "$deb/usr/bin/kinectic"
install -Dm644 "$portable/70-kinectic.rules" "$deb/usr/lib/udev/rules.d/70-kinectic.rules"
install -Dm644 assets/kinectic.png "$deb/usr/share/icons/hicolor/256x256/apps/kinectic.png"
install -d "$deb/DEBIAN" "$deb/usr/share/applications" "$doc"
cp -R "$portable"/{README.md,assets,docs,licenses} "$doc/"
cat > "$deb/usr/share/applications/kinectic.desktop" <<'DESKTOP'
[Desktop Entry]
Type=Application
Name=Kinectic
Comment=Capture and measure 3D scans with Kinect v1
Exec=kinectic
Icon=kinectic
Terminal=false
Categories=Graphics;3DGraphics;
DESKTOP
cat > "$deb/DEBIAN/control" <<CONTROL
Package: kinectic
Version: $version-2
Architecture: amd64
Section: graphics
Priority: optional
Maintainer: Kinectic <AdamNolle@users.noreply.github.com>
Homepage: https://github.com/AdamNolle/Kinectic
Depends: libc6 (>= ${glibc#GLIBC_}), libusb-1.0-0, libgl1, libegl1, libxkbcommon0, libxkbcommon-x11-0, libwayland-client0, libwayland-cursor0, libx11-6, libx11-xcb1, libxcursor1, libxi6, libxrandr2
Recommends: xdg-desktop-portal
Description: Desktop 3D scanner for Kinect v1
 Capture rooms, people and objects, inspect and measure a mesh, and
 export the results for use in Blender or OpenSCAD.
CONTROL
package="kinectic_${version}-2_amd64.deb"
dpkg-deb --root-owner-group --build "$deb" "$work/$package"

# Check the exact packages users will unpack, including executable permissions.
mkdir "$work/check"
tar -xzf "$work/$archive" -C "$work/check"
dpkg-deb -x "$work/$package" "$work/check"
test -x "$work/check/usr/bin/kinectic"
cmp "$work/check/usr/bin/kinectic" "$work/check/Kinectic/libexec/kinectic-gnu"
cmp "$portable/libexec/kinectic-musl" "$work/check/Kinectic/libexec/kinectic-musl"
cmp assets/kinectic.png "$work/check/Kinectic/assets/kinectic.png"
cmp assets/kinectic.png "$work/check/usr/share/doc/kinectic/assets/kinectic.png"
python3 tools/check_mcp.py "$work/check/Kinectic/kinectic"
loader=${KINECTIC_MUSL_LIBC:-/lib/ld-musl-x86_64.so.1}
printf '#!/bin/sh\nexec "%s" "%s" "$@"\n' "$loader" "$work/check/Kinectic/libexec/kinectic-musl" > "$work/run-musl"
chmod +x "$work/run-musl"
python3 tools/check_mcp.py "$work/run-musl"
mkdir -p dist
install -m644 "$work/$archive" "$work/$package" dist/
(cd dist && sha256sum "$archive" "$package" > SHA256SUMS-Linux.txt && sha256sum --check SHA256SUMS-Linux.txt)

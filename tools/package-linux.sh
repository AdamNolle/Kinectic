#!/usr/bin/env bash
set -euo pipefail
cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.."
binary="${1:-${CARGO_TARGET_DIR:-target}/release/kinectic}"
version=$(awk -F'"' '/^version = / {print $2; exit}' Cargo.toml)
[[ -n "$version" ]] || { echo "Could not read the package version." >&2; exit 1; }
[[ -x "$binary" ]] || { echo "Build the release executable first." >&2; exit 1; }
export LC_ALL=C
readelf -h "$binary" | grep -q 'Machine:.*X86-64' || { echo "Expected Linux x86-64." >&2; exit 1; }
glibc=$(readelf --version-info "$binary" | grep -oE 'GLIBC_[0-9.]+' | sort -Vu | tail -1)
[[ -n "$glibc" ]] || { echo "Missing glibc version." >&2; exit 1; }

work=$(mktemp -d)
trap 'rm -rf -- "$work"' EXIT
portable="$work/Kinectic"
install -Dm755 "$binary" "$portable/kinectic"
strip --strip-unneeded "$portable/kinectic"
install -m644 README.md "$portable/"
install -d "$portable/docs" "$portable/licenses"
install -m644 docs/{cad,distribution,dlss,freenect,mcp,motor,performance,preservation,scanning}.md \
    docs/{kinectic,performance}.svg docs/review.png "$portable/docs/"
install -m644 assets/{archivo,instrumentserif}-OFL.txt "$portable/licenses/"
for file in NOTICE CONTRIB APACHE20; do
    install -m644 "src/native/control/$file" "$portable/licenses/Rust-camera-$file.txt"
done
cat > "$portable/70-kinectic.rules" <<'RULES'
# Kinect v1 cameras and the dedicated 1414 tilt motor for the local desktop user.
SUBSYSTEM=="usb", ENV{DEVTYPE}=="usb_device", ATTR{idVendor}=="045e", ATTR{idProduct}=="02ae|02bf|02b0", TAG+="uaccess"
RULES
tar --owner=0 --group=0 --numeric-owner -czf "$work/Kinectic-Linux-x64.tar.gz" -C "$work" Kinectic

deb="$work/deb"
doc="$deb/usr/share/doc/kinectic"
install -Dm755 "$portable/kinectic" "$deb/usr/bin/kinectic"
install -Dm644 "$portable/70-kinectic.rules" "$deb/usr/lib/udev/rules.d/70-kinectic.rules"
install -Dm644 assets/kinectic.png "$deb/usr/share/icons/hicolor/256x256/apps/kinectic.png"
install -d "$deb/DEBIAN" "$deb/usr/share/applications" "$doc"
cp -R "$portable"/{README.md,docs,licenses} "$doc/"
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
Version: $version
Architecture: amd64
Section: graphics
Priority: optional
Maintainer: Kinectic <AdamNolle@users.noreply.github.com>
Homepage: https://github.com/AdamNolle/Kinectic
Depends: libc6 (>= ${glibc#GLIBC_}), libgcc-s1, libusb-1.0-0, libgl1, libegl1, libxkbcommon0, libwayland-client0, libwayland-cursor0, libx11-6, libx11-xcb1, libxcursor1, libxi6, libxrandr2
Recommends: xdg-desktop-portal
Description: Desktop 3D scanner for Kinect v1
 Capture rooms, people and objects, inspect and measure a mesh, and
 export the results for use in Blender or OpenSCAD.
CONTROL
dpkg-deb --root-owner-group --build "$deb" "$work/Kinectic-Linux-x64.deb"

# Check the exact packages users will unpack, including executable permissions.
mkdir "$work/check"
tar -xzf "$work/Kinectic-Linux-x64.tar.gz" -C "$work/check"
dpkg-deb -x "$work/Kinectic-Linux-x64.deb" "$work/check"
test -x "$work/check/usr/bin/kinectic"
cmp "$work/check/usr/bin/kinectic" "$work/check/Kinectic/kinectic"
python3 tools/check_mcp.py "$work/check/Kinectic/kinectic"
mkdir -p dist
install -m644 "$work"/Kinectic-Linux-x64.{deb,tar.gz} dist/
sha256sum dist/Kinectic-Linux-x64.{deb,tar.gz}

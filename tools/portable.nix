# Run nix-build ./Kinectic after extracting the portable archive on NixOS.
{ pkgs ? import <nixpkgs> {} }:
let
  libraries = with pkgs; [
    libusb1 libglvnd libxkbcommon wayland
    (pkgs.libx11 or xorg.libX11)
    (pkgs.libxcursor or xorg.libXcursor)
    (pkgs.libxi or xorg.libXi)
    (pkgs.libxrandr or xorg.libXrandr)
    (pkgs.libxcb or xorg.libxcb)
  ];
in
assert pkgs.stdenv.hostPlatform.system == "x86_64-linux";
pkgs.runCommand "kinectic" { nativeBuildInputs = [ pkgs.patchelf ]; } ''
  install -Dm755 ${./libexec/kinectic-gnu} "$out/bin/kinectic"
  patchelf --set-interpreter '${pkgs.stdenv.cc.bintools.dynamicLinker}' \
    --set-rpath '${pkgs.lib.makeLibraryPath libraries}:/run/opengl-driver/lib' \
    "$out/bin/kinectic"
  install -Dm644 ${./70-kinectic.rules} "$out/lib/udev/rules.d/70-kinectic.rules"
''

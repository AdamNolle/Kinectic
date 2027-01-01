# Distributing Kinectic

## Windows x64 download

1. Extract the entire **Kinectic-Windows-x64.zip** and keep its files together.
2. Connect one Xbox 360 Kinect using its powered USB adapter and close other camera apps.
3. If the camera needs a driver, double-click **Set up camera.cmd**. It displays the camera's USB instance ID and asks before changing its driver. Choose **Y** to use Windows' built-in WinUSB driver, then approve the Windows administrator prompt. Restart if the helper asks.
4. Double-click **kinectic.exe**. To check camera capture from PowerShell, open the extracted folder and run `./kinectic.exe --probe`.

The setup helper selects USB camera device **045e:02ae**. It leaves the motor and audio interfaces alone. If your camera already works with WinUSB, skip setup. Other Kinect software may require a different camera driver. In Device Manager, select **Xbox NUI Camera**, open **Properties > Driver**, and choose **Roll Back Driver** when available. You can also choose the previous compatible driver in **Update Driver**. Keep Windows driver signature checks and memory integrity enabled.

| File | Purpose |
| --- | --- |
| `kinectic.exe` | Desktop app, Rust camera driver, CLI and MCP server |
| `freenect.dll` | Optional OpenKinect fallback for camera capture |
| `libusb-1.0.dll` | USB transport for camera and tilt |
| `vcruntime140.dll` | App-local Microsoft Visual C++ x64 runtime |
| `Set up camera.cmd` and `winusb.exe` | Optional camera setup with the Windows inbox driver |
| `kinectic.ico` | Multi-resolution Windows icon |
| `licenses/` and `source/` | Dependency notices and matching USB transport sources |

The tested camera configuration is Windows 11 x64 and an Xbox 360 Kinect model 1473 with WinUSB. The desktop viewer requires an OpenGL 3.3 graphics driver. Headless RGB-D capture can run without OpenGL or the Microsoft Kinect SDK. The included runtime DLL covers these app builds. If Windows reports a Visual C++ loader error, use the current Microsoft x64 redistributable. [Microsoft Visual C++ Redistributable](https://learn.microsoft.com/en-us/cpp/windows/latest-supported-vc-redist)

### Tilt after power loss

A model 1414 uses the dedicated USB motor device 045e:02b0. Model 1473 uses Audio Array Control and needs compatible device firmware and a suitable driver on that separate interface. The tested model 1473 received its firmware from the Microsoft Kinect SDK v1.8. Kinectic controls the motor through libusb. The archive contains no proprietary firmware and the camera helper does not configure tilt. RGB and depth capture can still be used when tilt is unavailable. [Motor setup](motor.md) · [Microsoft Kinect SDK v1.8](https://www.microsoft.com/en-us/download/details.aspx?id=40278)

## Building the ZIP

Run these commands from an x64 Visual Studio Developer PowerShell at the project root. Use the same compiler toolchain and `tools/windows.ps1` output as the release. The native driver helper is compiled here for distribution only.

```powershell
./tools/windows.ps1
cl.exe /EHsc /MT /O2 tools/winusb.cpp /Fo:target/winusb.obj /Fe:target/winusb.exe
./tools/package.ps1
```

The packaging script writes `dist/Kinectic-Windows-x64.zip` and prints its SHA-256. It checks the assembled x64 binaries, the pinned OpenKinect checkout and DLL, and the libusb binary and source hashes. It packages the required files from explicit paths. It looks up `vcruntime140.dll` in the Visual Studio x64 redistributable directory. Use `-VCRuntime <path>` to give it that file directly. Packaging does not launch Kinectic or run camera setup. [OpenKinect source revision](https://github.com/OpenKinect/libfreenect/tree/09a1f098040d00e6070c18174904547ec31d2774) · [libusb 1.0.30 source and binaries](https://github.com/libusb/libusb/releases/tag/v1.0.30)

## Linux x64

Download [the portable archive](https://github.com/AdamNolle/Kinectic/releases/latest/download/Kinectic-Linux-x64-portable.tar.gz) for an x86-64 desktop. It includes native glibc and musl builds. The launcher selects the runtime used by your system. Keep the extracted directory together. No installer or FUSE is required.

```sh
tar -xzf Kinectic-Linux-x64-portable.tar.gz
./Kinectic/kinectic
```

Use a desktop with OpenGL 3.3 or newer, X11 or Wayland, and glibc 2.17+ or musl 1.2. The app uses your system's graphics driver and libusb 1.0. A desktop portal supplies file dialogs. The portable build supports x86-64. For another architecture, [build from source](../README.md#build-and-test) with a native Rust toolchain and desktop libraries.

### Debian and Ubuntu

The [Debian package](https://github.com/AdamNolle/Kinectic/releases/latest/download/kinectic_0.1.0-2_amd64.deb) installs the desktop launcher, dependencies and a USB rule for the camera and dedicated tilt motor. The package revision is 2. The application version is 0.1.0.

```sh
sudo apt install ./kinectic_0.1.0-2_amd64.deb
```

Reconnect the powered sensor and open **Kinectic** from Applications. For a quick device check, use `kinectic --device-info`.

### Desktop libraries

Start with your distribution's working graphics stack. These commands cover the USB library and common missing keyboard dependencies on an existing desktop.

| Desktop distribution | Packages |
| --- | --- |
| Debian, Ubuntu, Mint, Pop!_OS | `sudo apt install libusb-1.0-0 libxkbcommon-x11-0` |
| Fedora and related distributions | `sudo dnf install libusb1 libxkbcommon-x11` |
| Arch and derivatives | `sudo pacman -S --needed libusb libxkbcommon-x11` |
| openSUSE | `sudo zypper install libusb-1_0-0 libxkbcommon-x11-0` |
| Alpine | `apk add libusb libxkbcommon-x11` as root |

For a minimal Alpine desktop with Mesa, the viewer test also used `libx11 libxkbcommon libxcursor libxi libxrandr mesa-gl mesa-egl mesa-dri-gallium libxinerama wayland-libs-client wayland-libs-cursor`. Choose the graphics drivers for your GPU.

On **NixOS**, run `nix-build ./Kinectic` in the directory containing the extracted folder, then `./result/bin/kinectic`. The included Nix expression sets the interpreter and library paths for the GNU executable. It requires a configured nixpkgs channel. Configure USB permissions separately.

### USB access

If `./Kinectic/kinectic --device-info` lists the sensor but the desktop user cannot open it, review `Kinectic/70-kinectic.rules`. On a system with udev and logind, install the rule and reconnect the sensor.

```sh
sudo install -m 644 Kinectic/70-kinectic.rules /etc/udev/rules.d/70-kinectic.rules
sudo udevadm control --reload-rules
```

On systems without logind, use your distribution's device manager to grant your user access to the Kinect USB interfaces. The rule covers the two v1 cameras and the dedicated 1414 motor. Model 1473 has a separate audio control interface with its own [firmware and permission requirements](motor.md). WSL2 users can use the [Windows USB bridge](freenect.md#wsl2).

### Build the Linux packages

For redistribution, build on an Ubuntu 24.04 x86-64 host with stable Rust. For local use, a regular `cargo build --release --locked` is sufficient.

```sh
sudo apt install build-essential binutils dpkg musl-tools python3-venv
rustup target add x86_64-unknown-linux-musl
python3 -m venv target/zig
. target/zig/bin/activate
pip install 'ziglang==0.14.1' 'cargo-zigbuild==0.25.1'
bash tools/build-portable.sh
```

The build checks the glibc baseline, the musl loader and runtime dependencies. It tests both packaged runtimes with the MCP client and writes the archive, DEB and `SHA256SUMS-Linux.txt` to `dist/`. To verify downloaded files, keep both Linux packages and the checksum file together and run `sha256sum -c SHA256SUMS-Linux.txt`.

## macOS

Build the native executable with libusb and optionally libfreenect. See the [macOS setup guide](freenect.md#macos).

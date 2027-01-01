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

The [release downloads](https://github.com/AdamNolle/Kinectic/releases/latest) target x86-64 computers with glibc 2.39 or newer. Use the Debian package on Ubuntu 24.04. It installs a desktop launcher and a udev rule for active local users of the two Kinect v1 camera models and the dedicated motor on model 1414.

```sh
sudo apt install ./Kinectic-Linux-x64.deb
```

Reconnect the powered Kinect after installation. Start **Kinectic** from Applications or run `kinectic` in a terminal. Model 1473 uses a separate audio control interface for tilt. See [motor setup](motor.md) for firmware and permission requirements.

### Portable archive

Install libusb 1.0, OpenGL and the desktop libraries for X11 or Wayland. The example below uses an existing Ubuntu 24.04 desktop.

```sh
sudo apt install libusb-1.0-0
tar -xzf Kinectic-Linux-x64.tar.gz
./Kinectic/kinectic
```

If the camera appears in `./Kinectic/kinectic --device-info` but the desktop user cannot open it, review the included rule. On a system using systemd-logind, install it and reconnect the sensor.

```sh
sudo install -m 644 Kinectic/70-kinectic.rules /etc/udev/rules.d/70-kinectic.rules
sudo udevadm control --reload-rules
```

Use a matching [Windows bridge](freenect.md#wsl2) for WSL2. For older distributions, [build from source](../README.md#build-and-test) against the local system libraries.

### Build the Linux packages

Run the following on Ubuntu x64 with stable Rust, Python 3, binutils and dpkg installed.

```sh
cargo build --release --locked
bash tools/package-linux.sh
```

The script reads the minimum glibc version from the executable. It stages both packages, extracts them, compares the binaries and tests the MCP server before writing the files to `dist/`. Pass the release binary path as the first argument if you use a custom target directory.

## macOS

Build the native executable with libusb and optionally libfreenect. See the [macOS setup guide](freenect.md#macos).

# OpenKinect setup for Kinect v1

Use an Xbox 360 Kinect or Kinect for Windows v1 with a powered USB adapter. Plug its power supply into an outlet and connect the adapter directly to a USB port. Close other applications that use the camera. Kinect for Xbox One and Azure Kinect use different drivers.

## macOS

Install OpenKinect with Homebrew, then run the probe from the Kinectic project directory.

```sh
brew install libfreenect
cargo run --release -- --probe
```

Kinectic checks the standard Homebrew and MacPorts library locations. For a custom prefix, point it at the shared library.

```sh
export KINECT_FREENECT_LIB="$(brew --prefix libfreenect)/lib/libfreenect.dylib"
```

Use a library and Rust build for the same architecture. [OpenKinect macOS setup](https://github.com/OpenKinect/libfreenect#osx)

## Linux

Install your distribution's libfreenect package. On Debian and Ubuntu, the development package pulls in the shared library.

```sh
sudo apt install libfreenect-dev
cargo run --release -- --probe
```

If the camera is detected but cannot be opened as your regular user, install OpenKinect's udev rules or your distribution's equivalent. Reload the rules with `sudo udevadm control --reload-rules` and unplug and reconnect the camera. For a shared library in a custom prefix, set `KINECT_FREENECT_LIB` to its full path. [OpenKinect Linux setup](https://github.com/OpenKinect/libfreenect#linux) · [Upstream udev rules](https://github.com/OpenKinect/libfreenect/tree/master/platform/linux/udev)

## Windows

The tested configuration uses the built-in Microsoft WinUSB driver on the Xbox NUI Camera (045e:02ae), libusb 1.0.30 and OpenKinect. Windows 11 rejected the legacy KinectCamera driver on the test PC because of hypervisor-enforced code integrity. Leave Windows protection enabled.

Run `./tools/windows.ps1` for a normal rebuild. On a new machine with a missing or failed camera driver, use `./tools/windows.ps1 -BindCamera` from x64 Visual Studio 2022 Developer PowerShell. The optional helper requests elevation, checks the exact camera hardware ID, selects the inbox WinUSB INF and registers a device interface GUID. This changes the camera binding for other software using it. To revert, select the camera in Device Manager and use Driver > Roll Back Driver if available, or Update Driver to select the prior package.

The Xbox 360 model 1473 exposes the motor through Audio Array Control. On the tested machine the [Microsoft Kinect SDK v1.8](https://www.microsoft.com/en-us/download/details.aspx?id=40278) supplied that interface and the audio firmware. The legacy SDK is not linked into the app. The camera helper does not change audio, security, microphone or other USB devices. See [motor notes](motor.md).

Keep `kinectic.exe`, `freenect.dll` and `libusb-1.0.dll` together. A Windows loader error may mean a dependency of the named library is missing. A camera opened by another program cannot be used for a second simultaneous capture.

## Check capture

From the Kinectic project directory, run `cargo run --release -- --probe` to check frame capture or `cargo run --release` to open the viewer. The OpenKinect backend opens the first detected camera and streams 640×480 metric depth with color aligned to the depth image using the camera's calibration.

## WSL2

Kinectic can run the Linux viewer and reconstruction process under WSLg while Windows reads the Kinect. This path uses local process pipes. Keep the camera attached to Windows and close other live camera windows. USB/IP is unnecessary. On the tested PC, direct USB/IP enumeration worked but full frame delivery failed.

Use a Windows build from the same release as the Linux binary. The launcher checks `%LOCALAPPDATA%\Kinectic\kinectic.exe` and `%LOCALAPPDATA%\Programs\Kinectic\kinectic.exe` in that order. To use another location, set `KINECTIC_WINDOWS_EXE` to an absolute WSL path such as `/mnt/c/Tools/Kinectic/kinectic.exe`. If the bridge reports an incompatible protocol or closes before sending frames, check that both builds come from the same release and read the preceding Windows error for camera setup problems.

In Ubuntu 24.04, from the source tree, run the following with a current Rust toolchain.

```sh
sudo apt install build-essential pkg-config libfreenect-dev libusb-1.0-0-dev libwayland-dev libegl-dev libxkbcommon-x11-0
export CARGO_TARGET_DIR="$HOME/.cache/kinectic/target"
cargo build --release --locked
bash tools/wsl.sh --probe
bash tools/wsl.sh --tilt
bash tools/wsl.sh --verify-hd
bash tools/wsl.sh
```

The optional `KINECTIC_WSL_NVIDIA=1` setting selects WSLg X11 and the Mesa D3D12 NVIDIA adapter. Use `KINECTIC_LINUX_EXE` to select an alternate Linux binary. To run the synthetic Linux camera tests without hardware, unset `KINECTIC_WINDOWS_EXE` and run `bash tools/check_linux.sh "$CARGO_TARGET_DIR/release/kinectic"`.

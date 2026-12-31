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

## macOS and Linux

The Windows ZIP is for Windows x64. Build a native executable and install libusb and optionally libfreenect for macOS or Linux. Linux may require OpenKinect's udev rules and reconnecting the sensor. Model 1473 tilt has the same device-side firmware requirement after power loss. [Platform setup](freenect.md)

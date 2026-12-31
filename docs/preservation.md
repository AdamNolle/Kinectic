# Kinectic preservation bundle

The Windows preservation bundle keeps a runnable Windows x64 package together with the committed Kinectic source, its Cargo lockfile, the full Cargo dependency sources, and pinned native USB inputs. Store the ZIP and its companion SHA-256 file together.

## Create a bundle

From the Kinectic checkout, build the native Windows dependencies and driver-binding helper as described in the [Windows packaging guide](distribution.md#building-the-zip). Use `tools/windows.ps1` without camera binding. Run this from an x64 Visual Studio Developer PowerShell after committing the source you intend to preserve.

```powershell
./tools/preserve.ps1
```

The script builds the Windows app in release mode and runs the standard package assembly. Pass `-VCRuntime <path>` to select the same x64 redistributable DLL accepted by `tools/package.ps1`. Pass `-Destination <directory>` to store the bundle outside `dist/`. Cargo may download missing locked crate sources during bundle creation. The script then resolves the vendored dependencies offline with a fresh Cargo cache.

| Bundle entry | Contents |
| --- | --- |
| `Kinectic-Windows-x64.zip` | Windows app, app-local runtime and native DLLs, plus the optional WinUSB binding helper |
| `Kinectic/` | Committed files from `git archive HEAD`, `Cargo.lock`, `vendor/` and the relative Cargo source configuration |
| `native/` | Pinned OpenKinect source, the libusb source release and its Windows x64 build inputs |
| `VERSIONS.txt` | Kinectic and OpenKinect revisions, libusb release, Rust and Cargo versions |
| `SHA256SUMS` | SHA-256 for every file in the extracted bundle other than the manifest |

Bundle creation reads build inputs and tracked source. Captures, session data, Windows itself, build toolchains and proprietary Kinect firmware are excluded. The checksum manifests verify the preserved files. A later rebuild may differ at the binary level because compiler, linker and archive metadata can vary.

## Verify and rebuild offline

Before extracting, compare `Get-FileHash -Algorithm SHA256 <bundle.zip>` to the adjacent `.zip.sha256` file. After extracting, run the following at the bundle root to verify its contents.

```powershell
Get-Content -LiteralPath SHA256SUMS | ForEach-Object {
    $expected, $path = $_ -split '  ', 2
    if ((Get-FileHash -Algorithm SHA256 -LiteralPath $path).Hash -ine $expected) {
        throw "Checksum mismatch for $path"
    }
}
```

Keep the directory structure intact. Install the Rust toolchain and platform build tools recorded or described in `VERSIONS.txt` and the distribution guide. In the extracted `Kinectic` directory, Cargo uses `vendor/` for both of these commands.

```powershell
cargo metadata --offline --locked --format-version=1
cargo build --offline --locked --release
```

To run the rebuilt Windows app, put the pinned `freenect.dll` and `libusb-1.0.dll` from the extracted Windows package next to `target/release/kinectic.exe`. Keep `vcruntime140.dll` alongside them when the system lacks a compatible x64 runtime.

To rebuild the optional OpenKinect camera DLL, extract the libfreenect ZIP into `Kinectic/target/` and the libusb Windows archive into `Kinectic/target/usb/` using 7-Zip or a compatible tool. In x64 Visual Studio Developer PowerShell, run the following from the extracted `Kinectic` directory. Use the same pinned release import library and headers as the original build.

```powershell
$usb = (Resolve-Path ./target/usb).Path
cmake -S ./target/libfreenect -B ./target/fn -G "Visual Studio 17 2022" -A x64 `
  -DBUILD_EXAMPLES=OFF -DBUILD_FAKENECT=OFF -DBUILD_C_SYNC=OFF -DBUILD_CPP=OFF `
  -DCMAKE_WINDOWS_EXPORT_ALL_SYMBOLS=ON -DCMAKE_POLICY_VERSION_MINIMUM=3.5 `
  "-DLIBUSB_1_INCLUDE_DIR=$usb/include" "-DLIBUSB_1_LIBRARY=$usb/VS2022/MS64/dll/libusb-1.0.lib"
cmake --build ./target/fn --config Release --target freenect
```

The Windows archive contains the pinned upstream libusb binary. Its matching source is available in `native/libusb-1.0.30.tar.bz2`. On Linux and macOS, install or build the platform-native USB libraries and any system dependencies required by the app. See [platform setup](freenect.md).

## What the camera still needs

On Windows, RGB and depth capture use the inbox Microsoft WinUSB driver and USB stack with the bundled libusb library and the Rust driver built into Kinectic. OpenKinect is the optional compatibility backend. The optional setup helper binds WinUSB to the camera interface. Camera capture works independently of the separate Microsoft Kinect SDK driver package.

Tilt uses a different USB interface. After power loss, Xbox 360 Kinect model 1473 may need the compatible device firmware and interface setup again. The documented test configuration used the Microsoft Kinect SDK v1.8 to load that firmware. A working camera can still capture RGB and depth while tilt is unavailable. See [motor setup](motor.md).

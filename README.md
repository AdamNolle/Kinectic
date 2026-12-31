![Kinectic — 3D scanning for Kinect v1](docs/kinectic.png)

**Kinectic** turns a powered Xbox 360 Kinect into a desktop 3D scanner. Move around an object, watch the mesh grow, then click two points to measure the distance between them. The Rust app runs on Windows, macOS and Linux.

[Set up your camera](docs/freenect.md) · [Scanning guide](docs/scanning.md) · [Blender and OpenSCAD](docs/cad.md) · [MCP tools](docs/mcp.md) · [Build checks](https://github.com/AdamNolle/Kinectic/actions/workflows/native.yml)

## Try it without a camera

With [stable Rust](https://rustup.rs/) and Python 3 installed, run these commands from the repository root. Substitute `python3` if needed.

```sh
python tools/fixture.py target/vessel.ply
cargo run --locked --release -- --open target/vessel.ply
```

Drag to orbit. Switch to **Wireframe** to inspect the triangles, then enable **Horizontal cross-section** and move the height slider. Press **F** to fit the model.

![Kinectic inspecting a fluted vessel, with color and geometry tools above the viewport and measurements on the right](docs/review.png)

*The example vessel is a synthetic 240 mm model. Its dimensions let you check the viewer without introducing sensor error.*

## Connect a Kinect

Use a Kinect v1 with its **powered USB adapter**. Close any app already using the camera. The desktop viewer needs OpenGL 3.3 or newer. Xbox One and Azure Kinect sensors use different hardware.

| Platform | Getting started |
| --- | --- |
| **Windows x64** | Open a [successful Windows build](https://github.com/AdamNolle/Kinectic/actions/workflows/native.yml?query=branch%3Amain+is%3Asuccess) and download the `Kinectic-Windows-x64` artifact while available. Extract the inner ZIP too. Follow [Windows setup](docs/distribution.md) before launching `kinectic.exe`. |
| **macOS** | Install `libusb` with Homebrew. Follow the [macOS setup](docs/freenect.md#macos) for custom library paths. |
| **Linux** | Install `libusb-1.0-0` on Debian or Ubuntu. Check [USB permissions](docs/freenect.md#linux) if the device is visible but won't open. |
| **WSL2** | Keep the camera on Windows. Use the [local bridge](docs/freenect.md#wsl2) with matching Windows and Linux builds. |

Building from source? Windows needs Visual Studio 2022 C++ Build Tools, CMake, Git and either 7-Zip or an LZMA-capable tar. Run `./tools/windows.ps1` from Developer PowerShell. On macOS and Linux, run `cargo build --locked --release` after installing the camera libraries. Launching without arguments starts the camera. Opening a saved PLY starts in review mode.

**Tilt has a separate setup.** The Windows camera helper binds WinUSB to the camera only. Model 1473 may need Microsoft Kinect SDK v1.8 audio firmware again after power loss. See [motor requirements](docs/motor.md).

**Checking your sensor?** Run `kinectic --device-info` to list USB functions. Close the viewer and run `kinectic --firmware-info` to read the camera firmware version. [Check frame delivery](docs/freenect.md#check-capture) with a short in-memory test.

**Keeping a Kinect working offline?** The [preservation guide](docs/preservation.md) shows how to archive a runnable Windows build, the native USB sources and all locked Rust dependencies. It also identifies what the operating system and the tilt controller still need.

## Make your first scan

| Subject | Start here | Watch for |
| --- | --- | --- |
| **Object** | Put a matte object 0.8–1.2 m away. Choose **Capture still** for a nine-frame stack. | Keep all edges inside the crop. |
| **Close-up** | Center a stationary surface and choose **Capture detail still** for a 21-frame stack. | Check for missing depth before moving closer. |
| **Room** | Face a corner with furniture. Choose **Start room scan**, move slowly and select **Finish scan**. | Keep the previous view partly in frame. Check the depth map and revisit gaps from another angle. |
| **Person** | With consent, set the camera at waist height. Start about 2.5 m back and use the timer. | Leave space above the head and below the feet. A front view misses the back. |

**Sharper color** captures 1280 × 960 at about 12 fps on the tested Xbox 360 Kinect. Leave **Fuse between photos** on to use the extra depth frames for geometry. **Smooth motion** captures color at 640 × 480 up to 30 fps. Both modes use 640 × 480 depth. The [scanning guide](docs/scanning.md) covers motorized views, lost tracking, material hints and recovering an interrupted recording.

**Keep the sensor originals.** In **Room → Sharper color → Sensor originals**, record a timed pass without preview processing. Kinectic saves the original Bayer images, packed depth, sensor timestamps and optical calibration locally. It then builds the room and opens it for review. Allow about 550 MB for 20 seconds. [Read the format and recovery guide](docs/scanning.md#keep-the-original-sensor-samples).

## Check dimensions before modeling

Include a ruler on the same plane as the feature you care about. Click two widely spaced markings and open **Set scale from known length**. Check the difference before applying a correction. Verify a second known distance independently. Keep the original PLY.

**Use physical measurements for critical fits.** A fine voxel grid or a magnified photo cannot improve the sensor's depth precision. Depth uncertainty increases with distance, as measured by [Khoshelham and Oude Elberink](https://www.mdpi.com/1424-8220/12/2/1437). Long sweeps can also accumulate tracking drift.

## Take the scan further

- **Save a mesh.** PLY retains vertex colors and reopens in Kinectic. PLY and OBJ use meters. Import STL as millimeters.
- **Work in CAD.** Run `kinectic --cad part.ply part-CAD` to create a new folder with meshes, measurements, a Blender setup script and an OpenSCAD file. [Open the bundle](docs/cad.md).
- **Connect an assistant.** Run `kinectic --mcp-config` for a local MCP client. Ask it to check missing boundaries or measure up to 12 cross-sections with `section_profile`. [Configure access](docs/mcp.md).

> **Privacy** · The default MCP server can read meshes in **Kinectic Scans**. Keep private recordings in **Kinectic Sessions**. Recording is opt-in and can retain full backgrounds. Kinectic does not upload recordings or train a model automatically.

<details>
<summary><strong>How reconstruction works</strong></summary>

Kinectic’s [Rust camera driver](src/native) uses libusb to start the streams, read the factory tables and assemble the USB packets. It matches exposures on the device clock, decodes 11-bit disparity and projects color with subpixel coordinates. [OpenKinect](https://github.com/OpenKinect/libfreenect/tree/09a1f098040d00e6070c18174904547ec31d2774) supplies the protocol reference and optional fallback. Windows runs the live camera reader in a separate process so a stalled reader can restart while the mesh stays in memory.

**Lost tracking during a room scan?** Hold the camera steady. With **Keep sections after fast turns** on, Kinectic saves the previous section and starts another when the new view settles. In Review, choose **Next** to inspect each part or **Top view** to look through the ceiling. If you recorded color and depth, you can also [retry tracking offline](docs/scanning.md#recover-more-of-a-room).

The CPU aligns depth frames using point-to-plane tracking and fuses them into a sparse signed-distance volume. The approach draws on [KinectFusion](https://www.microsoft.com/en-us/research/wp-content/uploads/2016/02/kinectfusion-uist-comp.pdf). There is no global loop closure. The GPU renders the mesh and projects registered color onto visible surfaces. Display refresh, camera capture and mesh updates run at different rates.

</details>

<details>
<summary><strong>Build and verification commands</strong></summary>

Run `cargo test --locked --release` and `cargo clippy --locked --release --all-targets -- -D warnings`. After building, run `python tools/check_mcp.py target/release/kinectic` with the executable's `.exe` suffix on Windows. These checks use synthetic data. Linux also has a [simulated camera pipeline](docs/freenect.md#wsl2).

With the camera powered and the live app closed, run `cargo run --locked --release -- --probe` to read 30 color and depth pairs. See [capture and replay commands](docs/scanning.md#command-line) and [Windows packaging](docs/distribution.md#building-the-zip).

</details>

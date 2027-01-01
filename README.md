<p align="center">
  <a href="https://adamnolle.github.io/Kinectic/"><img src="assets/kinectic.png" width="100" height="100" alt="Kinectic"></a>
</p>

**Kinectic turns an Xbox 360 Kinect into a desktop 3D scanner.** Walk around a person, capture a room or inspect the lettering on a small object. Watch the mesh grow in real time, revisit missing surfaces and take measurements before you export.

## Download

| Platform | Get Kinectic | Start the app |
| --- | --- | --- |
| Windows x64 | [Download ZIP](https://github.com/AdamNolle/Kinectic/releases/latest/download/Kinectic-Windows-x64.zip) | Extract the folder and run `kinectic.exe`. [Camera setup](docs/distribution.md#windows-x64-download) |
| Linux x64 | [Portable download](https://github.com/AdamNolle/Kinectic/releases/latest/download/Kinectic-Linux-x64-portable.tar.gz) | Extract and run `./Kinectic/kinectic`. Supports glibc 2.17+ and musl 1.2. [Desktop and USB setup](docs/distribution.md#linux-x64) |
| Debian / Ubuntu x64 | [Download DEB](https://github.com/AdamNolle/Kinectic/releases/latest/download/kinectic_0.1.0-2_amd64.deb) | Install the package and open **Kinectic** from Applications. |
| macOS | [Build from source](#build-and-test) | Install `libusb` with Homebrew and follow [macOS setup](docs/freenect.md#macos). |

[Interactive demo](https://adamnolle.github.io/Kinectic/) · [Release notes and checksums](https://github.com/AdamNolle/Kinectic/releases/latest) · [WSL2 setup](docs/freenect.md#wsl2) · [Troubleshooting](docs/freenect.md#check-capture)

## First scan

Connect a **Kinect v1** with its powered USB adapter. The viewer requires OpenGL 3.3 or newer.

1. Choose **Room** and aim at a furnished corner. Check the live depth map. Enable **Record color and depth** to keep the frames for another reconstruction.
2. Press **Space**. Pan slowly, keeping some furniture in view as you turn. Return to a familiar surface if tracking slips.
3. Turn on **Surface support**. Revisit weak areas from another height. Press **F** to fit the whole room in the viewer.
4. Press **Space** to finish. Choose **Export → Save mesh with HD photos…** to keep the original views alongside the colored PLY.

### What to scan next

| Subject | How to get more detail |
| --- | --- |
| [Room](docs/scanning.md#move-through-a-room) | Follow the coverage ring around the room. Use **New room** at a doorway. [Recover room sections](docs/scanning.md#recover-more-of-a-room) can bring back close-ups after a fast turn. |
| [Person](docs/scanning.md#scan-a-person) | Start 2.5–3 m away with head and feet visible. Circle a stationary subject, then move closer for hands and clothing. [Solo](docs/scanning.md#solo-body-scan) guides a turn in eight steps with motorized tilt. |
| [Object](docs/scanning.md#use-the-tilt-motor) | Keep the whole object in frame at 0.8–1.2 m. Move in a shallow arc or capture three tilt angles from a fixed base. |
| [Close-up](docs/scanning.md#inspect-print-and-surface-shading) | Choose **Sharper color**. Pause over a label, then click the mesh in Review to find the clearest matching photograph. |

## Work with a scan

- **Inspect** the mesh in Studio, Color, Clay, Depth, Points or Wireframe. [Level a room](docs/scanning.md#find-level) and cut away the ceiling for a floor plan view.
- **Measure** between two points or trace a [horizontal cross-section](docs/scanning.md#inspect-and-measure). [Smooth a copy](docs/scanning.md#smooth-a-copy) to reduce ripples. Verify critical dimensions against a physical reference.
- **Export** PLY or OBJ in meters, STL in millimeters, a [4K still](docs/dlss.md) or a [2D slideshow](docs/scanning.md#share-a-slideshow). A 4K render uses the available camera detail.

### Blender, OpenSCAD and AI assistants

Create a [CAD project](docs/cad.md) with a Blender import script, an OpenSCAD reference model and measurements. Or connect an assistant to the [local MCP server](docs/mcp.md) to find gaps, compare cross-sections and export scans.

```sh
kinectic --cad part.ply part-CAD
kinectic --mcp-config
```

The ten default MCP tools work with saved meshes in one folder. Camera access requires `KINECT_ALLOW_CAPTURE=1`. Original photos and raw recordings can include people and the full background. Check them before sharing.

## How it works

The Rust driver reads depth between HD photographs. In a stationary test on a model 1473, Kinectic fused **29.5 depth frames/s** while capturing **1280 × 960 color at 11.97 frames/s**. In a separate replay, recovery put **1,858 of 1,864 views** into meshes. [Benchmarks and test conditions](docs/performance.md)

<details>
<summary><strong>Camera, reconstruction and rendering stack</strong></summary>

| Layer | Implementation |
| --- | --- |
| **Desktop** | Rust 2021, eframe and egui for the native app. The glow renderer uses OpenGL and GLSL. The Linux build supports X11 and Wayland. |
| **USB and tilt** | The [Rust device layer](https://github.com/AdamNolle/Kinectic/tree/main/src/native) loads libusb 1.0 through libloading, reads factory calibration and assembles USB packets. Tilt commands use measured angle feedback. Windows has a C++ WinUSB setup helper and a separate camera worker that can restart while the scan stays in memory. |
| **Depth and color** | The driver decodes 11-bit disparity and Bayer color, pairs exposures by device timestamp and maps depth to subpixel photo coordinates. [OpenKinect](https://github.com/OpenKinect/libfreenect/tree/09a1f098040d00e6070c18174904547ec31d2774) provides the protocol reference and optional libfreenect fallback. |
| **Reconstruction** | Rust, nalgebra and glam handle motion prediction, point-to-plane tracking and checks against earlier views. The CPU [fuses depth](https://github.com/AdamNolle/Kinectic/blob/main/src/fusion.rs) in a sparse truncated signed distance field and extracts triangles with marching tetrahedra. The approach builds on [KinectFusion](https://www.microsoft.com/en-us/research/wp-content/uploads/2016/02/kinectfusion-uist-comp.pdf). |
| **Rendering** | The GPU checks depth before projecting up to three live HD views or eight photos in Review. Studio adds smooth normals, shadows and fill light. An optional [Windows RTX bridge](docs/dlss.md) uses Direct3D 11 and NVIDIA NGX for DLSS stills. |
| **Local processing** | Motion checks delay new foreground surfaces. Material hints use color and geometry. A [small print model](https://github.com/AdamNolle/Kinectic/blob/main/tools/train_print.py) trained on synthetic lettering provides a 2× comparison. Check lettering in the original photograph. |
| **Storage and integration** | PNG color, depth and registration maps, JSON poses and CRC-checked `.kraw` sensor records support offline replay. Blender Python, OpenSCAD scripts and a JSON-RPC MCP server connect the results to other tools. |

</details>

## Build and test

Use stable Rust. Install [libusb for your platform](docs/freenect.md). On Windows, start with the [Windows build instructions](docs/distribution.md#building-the-zip).

```sh
cargo build --locked --release
cargo test --locked --release
cargo clippy --locked --release --all-targets -- -D warnings
```

Run `target/release/kinectic` or `target\release\kinectic.exe`. The [native checks](https://github.com/AdamNolle/Kinectic/actions/workflows/native.yml) also exercise the MCP tools and a simulated Linux camera.

[Scanning guide](docs/scanning.md) · [Motor controls](docs/motor.md) · [Offline preservation](docs/preservation.md) · [Report an issue](https://github.com/AdamNolle/Kinectic/issues)

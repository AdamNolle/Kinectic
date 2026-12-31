![Kinectic · 3D scanning with Xbox 360 Kinect](docs/kinectic.png)

<p align="center">
  <a href="#first-scan"><strong>Get started</strong></a> &nbsp; · &nbsp;
  <a href="docs/scanning.md">Scanning guide</a> &nbsp; · &nbsp;
  <a href="#how-it-works">Inside Kinectic</a> &nbsp; · &nbsp;
  <a href="docs/cad.md">Blender &amp; OpenSCAD</a> &nbsp; · &nbsp;
  <a href="docs/mcp.md">MCP</a> &nbsp; · &nbsp;
  <a href="docs/preservation.md">Preservation</a>
</p>

**Turn an Xbox 360 Kinect into a 3D scanner for Windows, macOS and Linux.** Walk through a room, circle a person or bring a small object into focus. Watch the colored mesh grow, see which surfaces need another pass, then take the result into Blender or OpenSCAD.

## First scan

You'll need a **Kinect v1**, its **powered USB adapter** and a computer with **OpenGL 3.3** or newer. Connect the adapter directly to a USB port.

| Platform | Setup |
| --- | --- |
| **Windows x64** | Download `Kinectic-Windows-x64` from a [successful build](https://github.com/AdamNolle/Kinectic/actions/workflows/native.yml?query=branch%3Amain+is%3Asuccess). Extract both ZIPs, keep the files together and follow [Windows setup](docs/distribution.md). |
| **macOS** | Run `brew install libusb`, check the [library paths](docs/freenect.md#macos) and [build from source](#build-and-test). |
| **Linux** | On Debian or Ubuntu, install `libusb-1.0-0`, set [USB permissions](docs/freenect.md#linux) and [build from source](#build-and-test). |
| **WSL2** | Use matching Windows and Linux builds with the [local USB bridge](docs/freenect.md#wsl2). Windows handles the sensor. |

1. Open Kinectic and choose a subject. Check the live depth map and distance guide.
2. Enable **Record color and depth** if you want to rebuild the scan later. Press **Space** to begin a handheld pass.
3. Move slowly. Keep some of the previous view in frame. Revisit gaps from another angle.
4. Press **Space** to finish. In **Export**, choose **Save mesh…** or **Save mesh with HD photos…**.

<details>
<summary><strong>Camera or motor missing?</strong></summary>

Close other camera apps and run `kinectic --device-info`. Follow the [capture check](docs/freenect.md#check-capture). The Xbox One and Azure Kinect use different hardware.

The Windows setup helper binds the camera to the built-in WinUSB driver. Tilt uses a separate interface. Model 1473 may need the Kinect SDK v1.8 audio firmware again after power loss. See [motor setup](docs/motor.md) and [what to preserve offline](docs/preservation.md).

</details>

## Choose a subject

| Mode | First pass | Get the missing detail |
| --- | --- | --- |
| [Room](docs/scanning.md#move-through-a-room) | Start at a furnished corner. Turn slowly and return to your starting view. | Watch the coverage ring, revisit weak surfaces at another height and choose **New room** at a doorway. |
| [Person](docs/scanning.md#scan-a-person) | Start 2.5–3 m away. Frame the head and feet. Walk around a still, consenting subject. | Move closer in overlapping steps for hands and clothing. **Still** takes a timed portrait. [**Solo**](docs/scanning.md#solo-body-scan) guides you through eight turns with automatic tilt. |
| **Object** | Frame the whole object from 0.8–1.2 m. Move in a shallow arc. | Keep the edges visible. A [three-angle motor scan](docs/scanning.md#use-the-tilt-motor) saves separate views from a fixed base. |
| [Close-up](docs/scanning.md#inspect-print-and-surface-shading) | Center one matte object at 0.8–1.1 m. Move closer while depth holds. | Pause over a label. Click the mesh in Review to find the sharpest matching photo. |

**For movement**, choose **Smooth motion** for up to 30 color frames/s at 640 × 480. **For texture**, choose **Sharper color** for 1280 × 960 photos at about 12 frames/s. **Fuse between photos** keeps the intervening 640 × 480 depth frames. The [color guide](docs/scanning.md#color-and-detail) covers multi-photo reconstruction, print enhancement and raw capture.

## From scan to model

- **Find gaps.** Follow the growing mesh, turn on **Surface support** and outline open edges. Check the depth map before filling a gap. A doorway can be a real opening.
- **Recover a rough pass.** After a fast turn, return to a familiar view. If tracking breaks, keep separate sections. [Recover room sections](docs/scanning.md#recover-more-of-a-room) retries the recording and saves overlapping close-ups separately. **Recover person** checks body views against the tracked surface.
- **Inspect the shape.** Switch between Studio lighting, Color, Clay, Depth, Points and Wireframe. [Auto level](docs/scanning.md#find-level) uses room planes. Cut away the ceiling and look down from **Top**.
- **Measure and clean up.** Pick two points, set a reference length or trace a horizontal section. Check widths, depths and closed contours. [Smooth a copy](docs/scanning.md#smooth-a-copy) reduces ripples while keeping the original mesh for measurements.
- **Show the result.** Save a [4K PNG](docs/dlss.md) or a [browser slideshow](docs/scanning.md#share-a-slideshow) with several views per mesh. A 4K render uses the detail available in the captured photos and geometry.

### Files and tools

**PLY** keeps vertex colors and reopens in Kinectic. PLY and OBJ use meters. Import STL in millimeters. Keep the photo folder beside the PLY to retain HD projection. Check critical dimensions against a physical reference before fitting or fabricating parts.

| Task | Command |
| --- | --- |
| Save a smoother body mesh | `kinectic --smooth body person.ply person-smooth.ply` |
| Retry a recorded room at 10 mm spacing | `kinectic --recover-sections Recording-123 Sections 10` |
| Create a [Blender and OpenSCAD bundle](docs/cad.md) with measurements | `kinectic --cad part.ply part-CAD` |
| Render a tour from multiple meshes | `kinectic --slideshow tour hall.ply studio.ply` |
| Print the [local MCP client configuration](docs/mcp.md) | `kinectic --mcp-config` |

The **MCP server** lets an assistant browse and preview scans, locate vertices, check boundaries, measure sections and export models. It serves one local directory over stdio. Its ten default tools work with saved meshes. Capture requires `KINECT_ALLOW_CAPTURE=1`.

**Keep recordings private.** Library meshes and session files can contain people. Original photos, RGB-D recordings and raw streams can include the entire background. Review the files before sharing.

## How it works

| Layer | Implementation |
| --- | --- |
| **Desktop** | Rust 2021, eframe and egui for the native app. The glow renderer uses OpenGL and GLSL. The Linux build supports X11 and Wayland. |
| **USB and tilt** | The [Rust device layer](src/native) loads libusb 1.0 through libloading, reads factory calibration and assembles USB packets. Tilt commands use measured angle feedback. Windows has a C++ WinUSB setup helper and a separate camera worker that can restart while the scan stays in memory. |
| **Depth and color** | The driver decodes 11-bit disparity and Bayer color, pairs exposures by device timestamp and maps depth to subpixel photo coordinates. [OpenKinect](https://github.com/OpenKinect/libfreenect/tree/09a1f098040d00e6070c18174904547ec31d2774) provides the protocol reference and optional libfreenect fallback. |
| **Reconstruction** | Rust, nalgebra and glam handle motion prediction, point-to-plane tracking and checks against earlier views. The CPU [fuses depth](src/fusion.rs) in a sparse truncated signed distance field and extracts triangles with marching tetrahedra. The approach builds on [KinectFusion](https://www.microsoft.com/en-us/research/wp-content/uploads/2016/02/kinectfusion-uist-comp.pdf). |
| **Rendering** | The GPU checks depth before projecting up to three live HD views or eight photos in Review. Studio adds smooth normals, shadows and fill light. An optional [Windows RTX bridge](docs/dlss.md) uses Direct3D 11 and NVIDIA NGX for DLSS stills. |
| **Local processing** | Motion checks delay new foreground surfaces. Material hints use color and geometry. A [small print model](tools/train_print.py) trained on synthetic lettering provides a 2× comparison. Check lettering in the original photograph. |
| **Storage and integration** | PNG color, depth and registration maps, JSON poses and CRC-checked `.kraw` sensor records support offline replay. Blender Python, OpenSCAD scripts and a JSON-RPC MCP server connect the results to other tools. |

## Performance

![HD geometry throughput rose from 12.0 to 29.5 accepted frames per second](docs/performance.svg)

The native driver fused **29.5 depth frames/s** during a 105-second stationary HD test. The live mesh refreshed **17.8 times/s**. The GPU can redraw the same mesh between updates.

In a separate replay of **1,864 saved views**, the previous build put 1,753 views into meshes. The updated recovery pass used **1,858**, including 105 views in five independent close-up meshes. Six views remained unplaced. These counts describe coverage in three recordings. They do not establish dimensional accuracy.

<details>
<summary><strong>Hardware, measurements and repeatable checks</strong></summary>

The sensor tests used a Kinect model 1473, firmware 5.1.4, on Windows 11 Pro with a Ryzen 9 9900X and GeForce RTX 5080. The camera faced a stationary room. The runs differed in length. Movement, lighting and scene complexity affect tracking.

| Test | Observed result |
| --- | --- |
| Reference HD path, paired views only | 217 accepted in 18.10 s · **12.0/s** |
| [Native HD path](https://github.com/AdamNolle/Kinectic/commit/bbc06277d32c), extra depth on | 3,095 accepted in 105.02 s · **29.5/s** |
| Live mesh updates | 1,865 in 105.02 s · **17.8/s** |
| Sensor streams | 29.90 Hz depth · 11.97 Hz color · 8.35 ms mean timestamp difference |
| Smooth motion, 640 × 480 color | 585 accepted in 20.03 s · **29.2/s** |
| WSL2 via Windows USB bridge | 354 accepted in 12.01 s · **29.5/s** |
| Raw sensor stream in memory | 824.2 MB at **27.3 MB/s** |
| Five forced stream interruptions | Fresh pairs resumed in **613–856 ms** |
| GPU viewport during 12-pair/s playback | **154 redraws/s** over 10 s |
| Orbiting 9.63 million triangles with three HD photos | **160 redraws/s** over 6 s |

The 105-second test had zero tracking rejections, decoder overruns or restarts. The driver discarded eight incomplete depth frames and three incomplete color frames, including startup. The 10-second GPU playback fused 109 frames, rejected 10 and opened four sections.

Close the viewer and run the sensor checks one at a time. For the playback test, substitute a recording with at least 120 paired views.

```sh
kinectic --probe-hd
kinectic --verify-hd 105
kinectic --verify-raw 30
kinectic --benchmark-scan Recording-123 1
```

To compare recovery, run `--recover-sections` with 10 mm spacing on each build and a fresh output directory. Count unique view IDs in `sections.json` only for sections with a saved mesh. The [earlier build](https://github.com/AdamNolle/Kinectic/commit/575c3f9) also counted five views whose sections produced no triangles.

</details>

## Build and test

Use stable Rust and the USB libraries for your platform. On Windows, install Visual Studio 2022 C++ Build Tools, CMake, Git and either 7-Zip or an LZMA-capable tar. Run `./tools/windows.ps1` from Developer PowerShell.

```sh
cargo build --locked --release
cargo test --locked --release
cargo clippy --locked --release --all-targets -- -D warnings
python tools/check_mcp.py target/release/kinectic
```

Append `.exe` to the binary path on Windows. See the [full command list](docs/scanning.md#command-line), [Linux camera simulator](tools/check_linux.sh), [Windows packaging](docs/distribution.md#building-the-zip) and [offline preservation bundle](docs/preservation.md).

![Kinectic • 3D scanning with Xbox 360 Kinect](docs/kinectic.png)

<p align="center">
  <a href="#connect-your-kinect"><strong>Get started</strong></a> &nbsp; · &nbsp;
  <a href="docs/scanning.md">Scanning guide</a> &nbsp; · &nbsp;
  <a href="docs/cad.md">Blender &amp; OpenSCAD</a> &nbsp; · &nbsp;
  <a href="docs/mcp.md">MCP</a> &nbsp; · &nbsp;
  <a href="docs/preservation.md">Preservation</a>
</p>

**Walk through a room and watch it take shape in 3D.** Kinectic turns your Xbox 360 Kinect into a desktop scanner for Windows, macOS and Linux. Follow a bookshelf around a corner, measure a doorway, or take a full turn in front of the sensor for a solo portrait.

## Connect your Kinect

Plug a **Kinect v1** into its powered USB adapter. Close other apps using the sensor. The viewer needs OpenGL 3.3 or newer.

| Platform | Setup |
| --- | --- |
| **Windows x64** | Get the `Kinectic-Windows-x64` artifact from a [successful build](https://github.com/AdamNolle/Kinectic/actions/workflows/native.yml?query=branch%3Amain+is%3Asuccess). Extract both ZIPs and follow [Windows setup](docs/distribution.md). |
| **macOS** | Install `libusb` with Homebrew. Check the [library paths](docs/freenect.md#macos) and build below. |
| **Linux** | Install `libusb-1.0-0` on Debian or Ubuntu. Set [USB permissions](docs/freenect.md#linux) and build below. |
| **WSL2** | Keep USB on Windows and use the [local bridge](docs/freenect.md#wsl2) with matching Windows and Linux builds. |

Open Kinectic. Choose a subject, check the distance guide, then press **Space** to start a handheld scan. Press **Space** again to finish.

<details>
<summary><strong>Camera and motor setup tips</strong></summary>

Run `kinectic --device-info` to check which USB functions are present. Close the viewer before running the [stream check](docs/freenect.md#check-capture). Xbox One and Azure Kinect use different hardware.

The Windows helper binds WinUSB to the camera. Tilt control has a separate setup. Model 1473 may need the Kinect SDK v1.8 audio firmware again after power loss. See [motor setup](docs/motor.md) and [what to preserve offline](docs/preservation.md).

</details>

## What will you scan first?

| Subject | Start here | Get more detail |
| --- | --- | --- |
| **Room** | Face a corner with furniture. Pan slowly with overlapping views. | Revisit gaps from another height. Use **New room** at a doorway. |
| **Person** | Frame a consenting person from 2.5–3 m away. Keep head and feet visible. | In **Handheld**, walk around them with their torso centered. For **Solo**, follow the steps below. |
| **Object** | Stand 0.8–1.2 m away with the whole object in view. | Move in a shallow arc. Keep part of the last view visible. |
| **Close-up** | Center one matte object at 0.8–1.1 m. | Approach slowly. Back up if depth starts disappearing. |

**Person scans** save a colored mesh in **Library** when you finish. For close detail, watch the vertical span as you move toward the torso. [Recover a person from a recording](docs/scanning.md#scan-a-person) if a previous scan included walls.

**Scanning yourself?** Choose **Person → Solo**. Set your motor-ready Kinect level at waist height on a stable surface. Clear space for the head, cable and your turn. Click **Start solo scan**. You have 12 seconds to face the sensor. Turn 45° right on two rising tones and hold on the high tone. Kinectic adjusts tilt as needed and saves individual views alongside any [verified reconstruction](docs/scanning.md#solo-body-scan).

**Want clearer color?** Choose **Sharper color** for 1280 × 960 photos. Keep **Fuse between photos** enabled for intermediate depth samples. For quicker movement, **Smooth motion** captures 640 × 480 color at up to 30 fps. Both use 640 × 480 depth. [Keep original sensor samples](docs/scanning.md#keep-the-original-sensor-samples) to rebuild a room later.

## Explore the scan

**See the difference a photo makes.** Choose **Color** and switch **HD texture** on and off. Kinectic checks up to eight original photos against the depth map and projects them onto matching surfaces. Use [Save mesh with HD photos](docs/scanning.md#keep-hd-texture-on-the-mesh) to reopen the textured scan later.

- **Look around.** Drag to orbit. Choose **Inside** to look around from the scanner or **Top** to cut through the ceiling. Press **F** to fit the whole model. [Auto level](docs/scanning.md#find-level) uses walls, floors and ceilings to find vertical.
- **Check the surface.** Try **Studio** for shadows, **Color** for recorded color or **Clay** to see the shape. Click an edge to inspect the sharpest retained [HD photo](docs/scanning.md#inspect-print-and-surface-shading).
- **Measure.** Click two points for a distance or slide a horizontal section through the model. Verify critical fits with a physical ruler. [Depth uncertainty increases with distance](https://www.mdpi.com/1424-8220/12/2/1437) and long sweeps can drift.
- **Share a tour.** Choose **Export → 2D slideshow**. Open `index.html` in a browser. Share the whole folder to keep the images together. For a single still, render the current view at 3840 × 2160 with native rendering or the [optional Windows DLSS bridge](docs/dlss.md).

### Bring it into your workflow

Save a **PLY** to keep vertex colors and reopen the mesh. PLY and OBJ use meters. Import STL as millimeters.

| Goal | Command |
| --- | --- |
| [Prepare a Blender and OpenSCAD project](docs/cad.md) | `kinectic --cad part.ply part-CAD` |
| [Set up a local MCP client](docs/mcp.md) | `kinectic --mcp-config` |
| Render a browser slideshow of several meshes | `kinectic --slideshow tour room-1.ply room-2.ply` |

The default MCP server reads meshes in **Kinectic Scans**. You can ask an assistant to check open edges or compare cross-sections. Optional recordings in **Kinectic Sessions** can include people and full backgrounds. Review files before sharing them.

## How fast is it?

![HD geometry throughput rose from 12.0 to 29.5 accepted frames per second](docs/performance.svg)

**29.5 depth frames fused per second** with HD color on the tested Kinect. The Rust driver uses depth samples between photos. The stationary run kept 3,095 frames in 105 seconds while color streamed at 11.97 fps.

<details>
<summary><strong>See the measurements and repeat the tests</strong></summary>

The comparison used an Xbox 360 Kinect model 1473, firmware 5.1.4, on Windows 11 Pro with a Ryzen 9 9900X and GeForce RTX 5080. The sensor faced a stationary room. These are separate runs of different lengths. Motion, lighting and scene complexity affect tracking.

| Test | Observed result |
| --- | --- |
| Reference HD path, paired views only | 217 accepted in 18.10 s · **12.0/s** |
| [Native HD path](https://github.com/AdamNolle/Kinectic/commit/bbc06277d32c), extra depth on | 3,095 accepted in 105.02 s · **29.5/s** |
| Live mesh rebuilds delivered | 1,865 in 105.02 s · **17.8/s** |
| Sensor streams | 29.90 Hz depth · 11.97 Hz color · 8.35 ms mean timestamp difference |
| Smooth motion, 640 × 480 color | 585 accepted in 20.03 s · **29.2/s** |
| WSL2 via the Windows USB bridge | 354 accepted in 12.01 s · **29.5/s** |
| Raw sensor stream in memory | 824.2 MB at **27.3 MB/s** |
| Five forced stream interruptions | Fresh pairs resumed in **613–856 ms** |
| GPU viewport on a recorded room | **154 redraws/s** over 10 s of 12-pair/s playback |

A separate replay of **1,864 saved room views** integrated 1,699 across three recordings. The doorway recovery step reduced the longest gap in the hardest recording from 120 frames to 79. On the RTX 5080, orbiting the 9.63-million-triangle composite with three HD photos loaded sustained **160 viewport updates/s** for six seconds. This measures display speed. The sensor and reconstruction run at their own rates.

The 105-second run had zero tracking rejections, decoder overruns or camera restarts. The driver discarded eight incomplete depth frames and three incomplete color frames, including startup. The separate GPU replay fused 109 frames, rejected 10 and opened four sections. A redraw can show the same mesh more than once.

Close the viewer, keep the sensor still and run these checks one at a time. The first three use memory only. For the last command, substitute a local recording with at least 120 paired views.

```sh
kinectic --probe-hd
kinectic --verify-hd 105
kinectic --verify-raw 30
kinectic --benchmark-scan "Recording-folder" 1
```

</details>

<details>
<summary><strong>How reconstruction works</strong></summary>

The [Rust camera driver](src/native) uses libusb to start streams, read factory tables and assemble USB packets. It matches exposures on the device clock, decodes 11-bit disparity and projects color at subpixel coordinates. [OpenKinect](https://github.com/OpenKinect/libfreenect/tree/09a1f098040d00e6070c18174904547ec31d2774) supplies the protocol reference and optional fallback. Windows runs the camera reader in a separate process so a stalled reader can restart while the mesh stays in memory.

The CPU aligns depth frames using point-to-plane tracking and fuses them into a sparse signed-distance volume. The approach draws on [KinectFusion](https://www.microsoft.com/en-us/research/wp-content/uploads/2016/02/kinectfusion-uist-comp.pdf). The GPU renders the mesh and projects registered color onto visible surfaces. Check the fit where two paths meet. Revisits correct local alignment and a full turn can still leave a seam.

If a fast turn breaks tracking, steady the camera. With **Keep sections after fast turns** on, Kinectic saves the previous room section and starts another. In Review, use **Next** to inspect each part or **Top** to look through the ceiling. Recorded color and depth let you [retry tracking offline](docs/scanning.md#recover-more-of-a-room).

</details>

<details>
<summary><strong>Build and verify</strong></summary>

On Windows, install Visual Studio 2022 C++ Build Tools, CMake, Git and either 7-Zip or an LZMA-capable tar. Run `./tools/windows.ps1` from Developer PowerShell. On macOS and Linux, build after installing the camera libraries.

```sh
cargo build --locked --release
cargo test --locked --release
cargo clippy --locked --release --all-targets -- -D warnings
python tools/check_mcp.py target/release/kinectic
```

Use the executable's `.exe` suffix on Windows. These checks use synthetic data. See the [simulated Linux camera](docs/freenect.md#wsl2), [capture and replay commands](docs/scanning.md#command-line) and [Windows packaging](docs/distribution.md#building-the-zip).

</details>

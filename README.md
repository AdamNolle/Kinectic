![Kinectic — 3D scanning for Kinect v1](docs/kinectic.png)

<p align="center">
  <a href="#connect-a-kinect"><strong>Get started</strong></a> &nbsp; · &nbsp;
  <a href="docs/scanning.md">Scanning guide</a> &nbsp; · &nbsp;
  <a href="docs/cad.md">CAD</a> &nbsp; · &nbsp;
  <a href="docs/mcp.md">MCP</a> &nbsp; · &nbsp;
  <a href="docs/preservation.md">Preservation</a>
</p>

**Kinectic** turns a powered Xbox 360 Kinect into a desktop 3D scanner for Windows, macOS and Linux. Walk around a subject, watch the mesh grow, then pick two points to measure a distance or cut a cross-section for modeling.

![HD geometry throughput rose from 12.0 to 29.5 accepted frames per second](docs/performance.svg)

**2.46× as many geometry frames per second.** The Rust driver can use depth samples that arrive between HD photos. On a stationary Kinect, Kinectic fused **3,095 frames in 105 seconds** while capturing 1280 × 960 color at 11.97 fps. The camera stayed connected throughout that run.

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

The 105-second run had zero tracking rejections, decoder overruns or camera restarts. The driver discarded eight incomplete depth frames and three incomplete color frames, including startup. The separate GPU replay fused 109 frames, rejected 10 and opened four sections. A redraw can show the same mesh more than once.

Close the viewer, keep the sensor still and run these checks one at a time. The first three use memory only. For the last command, substitute a local recording with at least 120 paired views.

```sh
kinectic --probe-hd
kinectic --verify-hd 105
kinectic --verify-raw 30
kinectic --benchmark-scan "Recording-folder" 1
```

</details>

## Try it without a camera

![The mesh viewer showing a synthetic fluted vessel, with a color projection controls and measurement tools on the right](docs/review.png)

With [stable Rust](https://rustup.rs/) and Python 3, run these commands from the repository root. Use `python3` if needed.

```sh
python tools/fixture.py target/vessel.ply
cargo run --locked --release -- --open target/vessel.ply
```

Drag to orbit the 240 mm example. Switch to **Wireframe**, enable **Horizontal cross-section** and move the height slider. Press **F** to fit the model.

## Connect a Kinect

Use a **Kinect v1 with its powered USB adapter**. Close other apps using the sensor. The viewer needs OpenGL 3.3 or newer. Xbox One and Azure Kinect sensors use different hardware.

| Platform | Setup |
| --- | --- |
| **Windows x64** | Download the `Kinectic-Windows-x64` artifact from a [successful build](https://github.com/AdamNolle/Kinectic/actions/workflows/native.yml?query=branch%3Amain+is%3Asuccess) while available. Extract both ZIPs and follow [Windows setup](docs/distribution.md). |
| **macOS** | Install `libusb` through Homebrew. See [library paths](docs/freenect.md#macos). |
| **Linux** | Install `libusb-1.0-0` on Debian or Ubuntu. Check [USB permissions](docs/freenect.md#linux). |
| **WSL2** | Leave USB on Windows and use the [local bridge](docs/freenect.md#wsl2) with matching Windows and Linux builds. |

Launch Kinectic to open the camera. If it stays unavailable, run `kinectic --device-info` to see which USB functions are present, then close the viewer and [check capture](docs/freenect.md#check-capture).

**Motor tilt** has separate requirements. The Windows helper binds WinUSB to the camera only. Model 1473 may need Microsoft Kinect SDK v1.8 audio firmware again after power loss. See [motor setup](docs/motor.md) and [what you can preserve offline](docs/preservation.md).

## Make your first scan

Pick a subject. **Space** starts a moving scan immediately and finishes it on the next press. For one fixed view, open **Scanning alone · still capture**. The [distance guide](docs/scanning.md) shows when you move closer or farther away.

| Subject | Starting position | How to move |
| --- | --- | --- |
| **Room** | Face a corner or furniture. | Pan slowly with overlapping views. Revisit purple boundaries from a new angle. |
| **Person** | Get consent. Frame the head and feet from 2.5–3 m away. | Walk around the person with their torso centered. Ask them to hold a relaxed pose. |
| **Object** | Keep the whole object inside the crop at 0.8–1.2 m. | Move around it in a shallow arc. Keep part of the last view visible. |
| **Close-up** | Center one matte object at 0.8–1.1 m. | Approach gradually. Back up if the depth map starts to go blank. |

**Sharper color** captures 1280 × 960 at about 12 fps on the tested sensor. **Smooth motion** captures 640 × 480 at up to 30 fps. Both use 640 × 480 depth. Leave **Fuse between photos** enabled for extra geometry in HD.

For an offline rebuild, choose **Room → Quality → Sharper color**, then **Recording → Sensor originals**. Kinectic pauses the live preview, records Bayer images, packed depth, timestamps and factory calibration, then builds the room. Allow about 550 MB for 20 seconds. [Keep the original sensor samples](docs/scanning.md#keep-the-original-sensor-samples).

**Inspect small print.** Click an edge on the finished scan to see its sharpest retained HD photo. [Compare the original with a learned 2× crop](docs/scanning.md#inspect-print-and-surface-shading). Use **Studio** to see shadows, **Color** to check the recorded colors and **Clay** to inspect the surface. Native 4K export works without the [optional Windows DLSS bridge](docs/dlss.md).

## Check dimensions before modeling

Place a ruler on the same plane as the feature. Pick two widely spaced marks, open **Set scale from known length** and check the error before applying a correction. Verify a second known length independently. Keep the original PLY.

Use physical measurements for critical fits. [Depth uncertainty increases with distance](https://www.mdpi.com/1424-8220/12/2/1437), and long sweeps can accumulate tracking drift. A small voxel size or a magnified photo cannot guarantee millimeter accuracy.

## Take the scan further

- **Save a mesh.** PLY retains vertex colors and reopens in Kinectic. PLY and OBJ use meters. Import STL as millimeters.
- **Work in CAD.** Run `kinectic --cad part.ply part-CAD` to create a folder with meshes, measurements, a Blender setup script and an OpenSCAD file. [Open the bundle](docs/cad.md).
- **Connect an assistant.** Run `kinectic --mcp-config` for a local MCP client. Ask it to check open boundaries or measure up to 12 cross-sections with `section_profile`. [Configure access](docs/mcp.md).

> **Privacy** · The default MCP server can read meshes in **Kinectic Scans**. Opt-in recordings in **Kinectic Sessions** can include full backgrounds, even in Person mode. Kinectic keeps them local and does not train a model automatically.

<details>
<summary><strong>How reconstruction works</strong></summary>

The [Rust camera driver](src/native) uses libusb to start streams, read factory tables and assemble USB packets. It matches exposures on the device clock, decodes 11-bit disparity and projects color at subpixel coordinates. [OpenKinect](https://github.com/OpenKinect/libfreenect/tree/09a1f098040d00e6070c18174904547ec31d2774) supplies the protocol reference and optional fallback. Windows runs the camera reader in a separate process so a stalled reader can restart while the mesh stays in memory.

The CPU aligns depth frames using point-to-plane tracking and fuses them into a sparse signed-distance volume. The approach draws on [KinectFusion](https://www.microsoft.com/en-us/research/wp-content/uploads/2016/02/kinectfusion-uist-comp.pdf). The GPU renders the mesh and projects registered color onto visible surfaces. Verified revisits can improve local alignment. There is no global loop closure.

If a fast turn breaks tracking, steady the camera. With **Keep sections after fast turns** on, Kinectic saves the previous room section and starts another. In Review, use **Next** to inspect each part or **Top view** to look through the ceiling. Recorded color and depth let you [retry tracking offline](docs/scanning.md#recover-more-of-a-room).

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

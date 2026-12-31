# Kinectic

Native Rust desktop scanner for the powered Xbox 360 Kinect. The app opens the camera when you launch it. Opening a saved Kinectic PLY from the command line starts in review mode without a camera. It does not save live frames automatically.

For a Windows download, extract the entire ZIP and open **Set up camera.cmd** before the first scan. See [distribution and motor requirements](docs/distribution.md) for the WinUSB setup and model 1473 firmware dependency.

## Your first scan

1. Start Kinectic. Choose **Object**, **Room**, **Person** or **Close-up**. Use **Down 5°**, **Up 5°** or **Level** in Motor tilt. For a specific target, adjust the slider and press **Move**. The measured angle updates after the motor settles. While inspecting an existing scan, expand **Kinect controls** for the same controls. Keep the motor still during a burst.
2. Set **Near** and **Far** to isolate the surface. Object mode also crops the image around the center. Start around 0.8–1.2 m for a matte object. Avoid direct sun, mirrors and glass. Room mode starts at 0.7–4 m. The nominal sensor limits are more restrictive than the sliders.
3. Use **Capture still** for a stationary nine-frame depth stack. For more coverage, choose **Start multi-view scan**, keep the subject still and move the sensor slowly. Maintain overlap with the last view and keep corners or curved geometry visible. The live image shows the camera view. Watch accepted and rejected frames. Retrace your last movement if tracking slips. Click **Finish scan**. Close-up mode stacks 21 frames and selects the central surface.
4. In **Inspect**, drag to orbit, right-drag to pan, scroll to zoom and click two surface points for a distance. **Set scale from a known length** applies a uniform correction. Use a long physical reference in the scene, then verify a different reference at another depth. The scale correction does not repair local depth distortion.
5. Save a **PLY** to reopen in Kinectic or use it with MCP. Use the MCP tool `export_cad_bundle` or the CLI option `--cad` to generate a CAD folder with the mesh, measurement JSON, a Blender setup script and an OpenSCAD file. See [CAD instructions](docs/cad.md). OBJ and PLY use meters. STL coordinates use millimeters.

### Color, missing surfaces and speed

- **Fast color** streams 640 × 480 at up to 30 fps. Use this mode while walking. **High resolution** captured 1280 × 959 native color at about 12 fps with paired 640 × 480 depth on the tested Xbox 360 model 1473. Hold still or move very slowly. The camera delivers 960 Bayer rows on this unit. The USB library drops part of the last row, so Kinectic keeps the 959 intact rows. Use Fast color if your camera does not support this stream.
- The live mesh uses all accepted frames. A background worker refreshes it at most about seven times per second. HD mode defaults to full mesh detail. Clear **Full detail preview** to speed up large room scans. In Color mode the GPU projects the latest tracked image onto matching surfaces and checks measured depth for occlusion. The final mesh uses accumulated sensor colors. **Show missing areas** marks holes and outer boundaries in purple during live preview, multi-view scanning and saved mesh review. The live depth map shows areas of missing depth between valid readings. Move slightly sideways while keeping corners in view. A real opening can also look like a gap. Unseen surfaces behind objects cannot be inferred.
- **Inspect → Original photos** keeps up to 24 distinct views, preferring sharper images from similar viewpoints. Choose **Save photos + depth** before starting another scan. The folder includes full color originals, corresponding 16-bit depth PNGs in millimeters (zero means invalid), aligned RGB, depth intrinsics and camera poses in the original capture coordinate frame. The exported depth images reflect any masking applied before fusion. The exported source data stays in the original scale when you rescale a mesh. They include the background, even when the mesh is cropped. PLY stores vertex colors only. No room images are sent to the assistant automatically.
- **Library** lists saved meshes from Kinectic Sessions and Kinectic Scans. Only the configured MCP root is shared with an MCP client.

### Recording a room for offline processing

High resolution is the default. For fast movement choose **Fast color**. Enable **Record tracked views locally** before starting a multi-view scan. Each accepted observation is offered to a bounded writer. It saves full camera photos including backgrounds, 16-bit processed depth, aligned color, pose, camera intrinsics and submission times to a new `Kinectic Sessions/Recording-…` folder. No upload or model training happens automatically. When storage falls behind or the 4 GB per-scan limit is reached, the writer counts skipped views instead of blocking tracking. Completed views survive an interruption. The summary is written when recording finishes. Save the mesh separately as PLY. The ordinary photo picker still keeps a small selection of distinct angles.

If the camera returns an error the app attempts up to five restarts with progressively longer waits while keeping the reconstruction. Hold the same view until it resumes. Use **Finish partial scan** on a persistent error. A stalled USB driver may still require reconnecting the powered adapter.

### Scanning with the tilt motor

For a stationary object or room, place the Kinect on a level, fixed base with the head clear. Open **Three-angle scan** below the motor controls. The app waits for motor feedback before each HD still, uses the full frame with the selected depth limits, and attempts to restore the starting angle after capture, cancellation or failure. **Stop and return** finishes the current step before returning. The three independent meshes, measured angles and RGB-D folders are saved under **Kinectic Sessions**. Tilt changes framing but cannot see behind an object. The recorded angles alone are insufficient to register fine geometry.

During a multi-view scan, expand **Motor tilt** for manual adjustments. The stream pauses while the head moves and reopens at the new angle, keeping the current mesh. Large moves can break tracking. For timed sweeps, `--sweep-hd` saves up to 24 sharp views with aligned color, depth in millimeters and the estimated camera poses. It does not move the motor.

### Reading the live view

**Keep whole scan in view** recenters and zooms out as the mesh grows. Manual pan or zoom disables it, and **F** restores framing. Click **Full size** in the camera preview for native color pixels. During HD tracking the GPU projects the original color using the registration map and checks depth to avoid painting across occlusions. The live photo and the final PLY have different resolutions.

In **Inspect scan**, click a point and expand **Material hints**. Local color, geometry and coverage provide appearance clues, not a material identification. If a new surface appears in front of previously visible geometry, the scanner waits for four more consistent depth observations before adding it. The check follows camera motion. Movement in the first view, persistent obstructions, moving blades and reflective water can still cause artifacts. The app cannot identify a particular pet or infer a missing water surface.

Use `kinectic --rebuild-room RECORDING_FOLDER NEW.ply 12` to rebuild a room from the saved camera poses and tracked views, including completed views from interrupted recordings. The last argument is the voxel spacing in mm. This command uses the standard 0.7–4 m room range, even when the live depth limits were customized.

### Comparing scans

Choose **Open PLY…** and select multiple files, or run `kinectic --open first.ply second.ply`. Use **Previous** and **Next** in Inspect scan. Each view keeps its own geometry. Save any scale adjustment to a new PLY before switching views.

### Scanning a person

Ask for consent. Set the Kinect around waist height, level it, and start around 2.5 m away. Center the torso on the crosshair. Keep the entire body in frame and clear of walls and furniture. Stand with feet apart and arms slightly away from the sides. Use fitted matte clothing. Person mode defaults to a 15-second timer. It looks around the center and upper torso, suppresses the floor and warns when the silhouette reaches the top or bottom. You can start the timer before stepping into view. Windows plays a start tone and a double tone at the end of a still. Check the result before using its dimensions. Movement, loose clothing and occluded limbs can invalidate results. Start with a single still. For additional views, have someone move the camera while the subject holds the pose.

The section slider measures a connected outline at a fraction of the trimmed upright mesh height. The app reports visible spans and only estimates perimeter on a closed contour that passes shape checks. Height and width are camera-axis extents. A single view misses the back. Verify the highlighted contour before using any number. These are surface estimates for modeling. Check critical dimensions physically.

## AI and privacy

Run `kinectic --mcp-config` to print JSON for a local MCP client. The client launches Kinectic on demand and discovers the available tools, resources and prompt. No AI key or sign-in is needed in the desktop app. Save a PLY to **Kinectic Scans** to make it available to the default server. Keep private scans in **Kinectic Sessions**.

The [MCP server](docs/mcp.md) runs over stdio. Keep meshes you want available to AI in the configured scan directory. A connected client can read those scans and request previews. Store private files elsewhere. Camera capture requires explicit opt-in through the server environment. Close live view before opening the same camera from another process.

## Build and check

Use current stable Rust with the committed lockfile. The native viewport needs desktop OpenGL 3.3 or newer. Windows x64 uses Visual Studio 2022 C++ Build Tools, CMake, Git and Windows tar. Run `./tools/windows.ps1` in PowerShell. It downloads pinned libusb and OpenKinect sources, builds the app and places the DLLs in `target/release`. For a new compatible camera, review [driver setup](docs/freenect.md) before using the optional `-BindCamera` switch. The camera and [tilt motor](docs/motor.md) use different interfaces.

On macOS or Linux install libfreenect and libusb, then run `cargo build --locked --release`. See [platform setup](docs/freenect.md). A native binary must be built for each operating system. Under WSL2, use the [Windows camera bridge](docs/freenect.md#wsl2) for real hardware.

```sh
cargo test --locked --release
cargo run --release -- --probe
cargo run --release -- --verify
cargo run --release -- --verify-hd 45
cargo run --release -- --capture-hd room room.ply
cargo run --release -- --sweep-hd object 30 object-sweep.ply
cargo run --release -- --benchmark room.ply
cargo run --release -- --tilt
cargo run --release -- --capture object part.ply
cargo run --release -- --open part.ply
cargo run --release -- --cad part.ply part-CAD
cargo run --release -- --mcp /path/to/scans
```

The benchmark rotates a saved scan for seven seconds and reports viewport redraws after a one-second warmup. The probe reads 30 RGB-D pairs. Verification runs a burst and a short tracked fusion in memory. Both need the camera. Run `python tools/check_mcp.py target/release/kinectic.exe` for a synthetic protocol test on Windows. Drop the .exe suffix on other platforms.

## Engineering and limits

The [OpenKinect camera transport](https://github.com/OpenKinect/libfreenect/tree/09a1f098040d00e6070c18174904547ec31d2774) handles USB streaming, camera commands, factory tables and RGB conversion. Rust decodes packed 11-bit disparity, applies the sensor calibration, aligns color, and runs the tilt protocol through libusb. The acquisition and reconstruction workers use bounded buffers and keep the latest frame so a slow renderer cannot build up a long queue. The viewport caches vertex and index buffers on the GPU and uses GLSL for shading, depth, point and wireframe rendering. Reconstruction runs on CPU.

The multi-view implementation uses projective point-to-plane alignment and a sparse signed-distance volume, informed by the [KinectFusion paper](https://www.microsoft.com/en-us/research/wp-content/uploads/2016/02/kinectfusion-uist-comp.pdf). It tracks consecutive frames without global loop closure. Long room sweeps can drift. Capture smaller sections if tracking or volume limits become an issue. An open scan may need mesh repair before printing or solid modeling.

A smaller voxel preserves finer sampling at a memory and speed cost. It cannot restore detail missing from the sensor. Depth uncertainty grows with distance, as measured by [Khoshelham and Oude Elberink](https://www.mdpi.com/1424-8220/12/2/1437). Depth resolution remains 640 × 480 in both color modes. Color and depth are paired by arrival time, so fast motion can misalign color. The scanner has no global accuracy guarantee.

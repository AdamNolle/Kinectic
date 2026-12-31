# Scanning with Kinectic

Choose **Room**, **Person**, **Object** or **Close-up**. Press **Space** or the purple start button for continuous capture. Move around a stationary subject, pause if necessary and press **Space** again to finish. To take a single view, choose **Person → Still** or expand **Timed still** for other subjects. Use **Person → Solo** for a guided turn.

**Quality** groups color mode, depth limits and mesh detail. **Motor tilt** shows the measured angle and movement controls. **Recording** lets you save the full color and depth sequence. Recording is optional.

Watch the distance bar as you approach or pull back. Its label follows the central surface or the isolated torso. A sudden jump to another surface resets the trend. Millimeters per depth pixel estimate horizontal sample spacing on a flat surface facing the camera. The number says nothing about error along the depth axis. If depth disappears, back up. Approach fine details gradually so the tracker can match the next view.

## Color and detail

| Mode | Color | Depth | Best use |
| --- | --- | --- | --- |
| Sharper color | 1280 × 960, about 12 frames/s on the tested model 1473 | 640 × 480 | Slow passes and still details |
| Smooth motion | 640 × 480, up to 30 frames/s | 640 × 480 | Walking or panning |

The native driver reads the last 48 Bayer samples from the final USB packet. Older recordings and the OpenKinect fallback use 959 complete rows. Color and depth exposures can fall several milliseconds apart, so moving quickly can still shift color across edges.

During capture, open **Preview**. **Fuse between photos** adds real intermediate depth observations after a color view has established tracking. On the tested 1473, the driver receives about 30 depth frames/s in either color mode. Clear this option to fuse paired views alone.

Choose **Record color and depth** and keep **Save depth between photos** checked to retain additional tracked geometry. Each `depth-NNNNNN` folder contains a 16-bit depth map, camera pose, intrinsics, section and accepted frame number. Rebuilding with saved poses merges the two streams in accepted order. The photo browser and tracking from scratch still use RGB-D pairs. Photo writes have priority. The archive summary counts saved and skipped extra frames separately, and all observations share the 4 GB recording limit.

**Sharpen projected color** adjusts contrast locally on the GPU. It leaves the original images and measurements untouched. New HD recordings include a lossless `uv-01.png` map from each depth pixel to the original color image. Its two 16-bit channels store normalized horizontal and vertical coordinates. A zero pair marks missing correspondence. Older recordings still use alignment estimated from their saved color. Choose **Smooth motion** if your device cannot open HD.

Click **Full size** in the camera view or under **Original photos**. Use 1× to inspect native pixels. The 2× and 4× views magnify the photo on screen. Zoom leaves the saved files, depth and measurements unchanged.

**View** shows how often the app redraws. **Color** counts incoming photos. During a scan, **Processing** counts frames handled by the tracker, **Fused** counts verified contributions and **Whole mesh** counts completed redraws of the accumulated surface.

**Show live depth** adds a temporary surface between whole-mesh updates. The GPU checks depth when projecting color. If tracking slips for several frames, **Live depth only** shows the current camera view in isolation. Clear **Show live depth** to inspect the last verified mesh. Return to the last tracked view to resume fusion.

The default preview samples the volume at twice the voxel spacing. **Full detail preview** uses the final spacing and may refresh more slowly. Both settings use the full selected resolution when you finish.

### Keep the original sensor samples

For a fast room pass choose **Room → Quality → Sharper color**, then **Recording → Sensor originals**. Choose a duration and click **Record sensor originals**. This captures the entire field of view, including the background. Kinectic pauses the live preview to prioritize USB and disk. The progress screen shows the file size. Move slowly, pause at corners and click **Stop and build** to finish early.

The app saves `original.kraw` and a `Room` folder under **Kinectic Sessions**. It builds the room at 0.7–4 m using the selected voxel size. Large tracking gaps can produce separate sections. The raw file keeps the full, uncropped measurements, including observations the room tracker could not use. Budget about 27.5 MB/s of local storage plus mesh space. Keep recordings private.

The CLI has the same capture path. Close the live viewer first. The first command checks throughput in memory. The second records 20 seconds. The last two read local data with the camera off.

```sh
kinectic --verify-raw 10
kinectic --record-raw 20 pass.kraw
kinectic --develop-raw pass.kraw Room 12
kinectic --raw-photo pass.kraw 1 first.png
```

Use new destinations. CLI capture accepts 1–120 seconds. The file limit is 4 GB. The last argument to `--develop-raw` is voxel spacing in millimeters. Photo numbers start at one. For Windows-owned hardware in WSL use `bash tools/wsl.sh` in place of `kinectic` and choose an output path on a local Windows drive.

<details>
<summary>Sensor file format and recovery</summary>

All integers outside the payload are little-endian. The 152-byte header starts with the eight ASCII bytes `KINRAW01`. Next come 140 optical calibration bytes from this device, followed by a CRC-32 of the calibration bytes. The factory data contains six padding bytes, the 16-byte zero-plane block at fixed parameter offset 92, the two-byte constant shift and the 116-byte registration table in that order.

Records follow in USB completion order. Each starts with the endpoint byte, three zero bytes, the 32-bit 60 MHz device timestamp and a CRC-32 over the first eight record bytes and the payload. The clock wraps about every 72 seconds. Endpoint `0x81` carries 1,228,800 bytes of 1280 × 960 GRBG Bayer data. Endpoint `0x82` carries 422,400 bytes of 640 × 480 packed 11-bit disparity, most significant bit first. USB headers and partial exposures are excluded. The reader checks each record as it reads. It can rebuild the intact prefix of a file cut short mid-record. A checksum mismatch stops reconstruction.

</details>

### Get more from a photo

Keep **Record color and depth** on in **Sharper color** mode. When you see a detail you want to inspect, slow down and hold it near the center for a second. A small natural shift between sharp photos helps. Fast swings, blank walls and moving subjects can leave too few matches.

In **Browse recording**, choose **Original color** and **Combine HD frames**. The app checks up to seven photos on either side of the selected view. It estimates motion in small patches and uses the measured red, green and blue samples from the camera’s Bayer pattern. Areas without two supporting neighbors use the center photo. Kinectic requires support on at least 7.5% of the image or 3.5% of the central region. The percentage describes contributing samples. Check original photos for blur or motion before relying on a marking.

Toggle **Combined detail** to compare with the original. **Save combined PNG…** writes a 2560 × 1918 reconstruction. **Project on mesh** can display the result when the selected photo has a matching pose and HD registration. These operations leave original photos, depth and measured dimensions unchanged. This approach draws on [Handheld Multi-Frame Super-Resolution](https://research.google/pubs/handheld-multi-frame-super-resolution/).

```sh
kinectic --stack-color "Recording-123456" 12 detail.png
```

## Move through a room

1. Start from a corner with several objects in view. The Room preset uses 0.7–4 m. Check the live depth map. Enable **Outline missing areas on mesh** to see the boundaries. The depth map shows weak or absent readings. Purple edges mark open boundaries, including real openings and the outer rim of the scan.
2. Enable **Record color and depth** if you want to rebuild the scan. Click **Start room scan**. Space starts the selected subject and ends the pass.
3. Move slowly, keeping a corner or curved surface in view. **Keep whole scan in view** follows the growing mesh. Manual pan or zoom disables it. Press **F** to fit the scan again.
4. Open **Tracking and recording** for accepted and skipped counts. If tracking slips, retrace your last movement. If the camera reader stops, hold the same view during up to five restart attempts. Use **Finish partial scan** if it cannot resume. Save the partial mesh before reconnecting the powered adapter.
5. Revisit gaps from a slightly different angle. Select **Finish scan**, then **Save mesh…**. Use a new PLY filename. Save the original photos separately before starting over.

If a closer surface suddenly appears, Kinectic waits for four more consistent depth readings before integrating it. A fan or a pet can still appear in the mesh if it stays in view. Revisit the area when clear. Glass, water and glossy finishes may return invalid or misleading depth. Leave uncertain gaps visible for review.

### Follow the coverage guide

Start with the Kinect’s factory calibration. No calibration target is required. The tracker predicts camera motion from recent frames. It checks small alignment corrections against at least two earlier keyframes. A correction must improve the reverse depth match for each reference. **Alignment refinements** counts these corrections within the current section. The app keeps the factory depth scale. Check a known length if scale matters.

The ring tracks 24 directions. In **Room**, turn gradually and return to your starting position. In **Person**, move around a stationary subject and keep their torso centered. **Full lap** requires a sweep of at least 348°, at least 20 measured sectors and a return near the starting position and heading. Choose **Preview → Outline missing areas on mesh** to see boundaries. **Confirmed returns** counts separate geometric checks. A full lap alone cannot confirm that the surfaces line up.

Use **Surface support** to find areas that need a second viewpoint. Step sideways and revisit them at a different height. **Preview small gaps** can reuse matching depth from two recent tracked views near a measured edge. Its estimates never enter tracking, measurements or saved meshes. The depth map reports missing samples and distances outside **Near** and **Far** before cropping or subject isolation.

## Keep HD texture on the mesh

During an HD scan, **Preview → Keep HD textures on earlier surfaces** retains up to three views on the GPU while new geometry arrives. After capture Kinectic checks up to eight complementary photos against the selected mesh. Choose **Color** and toggle **HD texture** in **View** to compare them with vertex color. **Studio** adds shading.

A normal PLY stores a color at each vertex. **Export → Save mesh with HD photos** saves a new PLY next to a `.ply.photos` directory containing original photos, depth, registration and poses. Keep both together when moving the scan. A photo can show people and backgrounds outside the mesh. A 4K PNG or a slideshow shares the rendered view.

For an older recording, open the matching PLY. Under **Photos**, browse to its recording folder and choose **Match HD photos to mesh**. Use the original section number. Kinectic checks registration and measured depth. When no photo supports a surface, that surface keeps the PLY color. Use an unscaled mesh in the same coordinates as the recording.

```sh
kinectic --photo-4k room.ply Recording-123 1 Comparison
```

The comparison folder includes paired vertex-color and HD renders at 3840 × 2160, a mesh copy and the matching photo directory. Close, steady views with even light matter most for fine print. A larger render cannot recover lettering blurred in every exposure.

### Check projection quality

Build the release executable, set `KINECTIC_GPU_BIN` to its full path and run `cargo test --release --locked hd_stripes -- --ignored --nocapture`. This renders a calibrated stripe target with a closer occluder. It compares 153,720 intensity samples with the known pattern and checks that hidden surfaces retain their vertex colors. This checks projection math independently of the optical limits of the sensor.

## Find level

The room preview uses broad, compatible planes to estimate vertical. Frame two walls and include the floor or ceiling. Watch the camera's roll and tilt guide. A small roll means the sensor is close to level side to side. A tilted head can still capture the floor or ceiling. There is no need to move the motor to level the model.

In **View**, toggle **Auto level** to compare against the capture axes. The estimate rotates the view, cutaway, dimensions, cross-sections and saved copy together. Distances stay the same. A single wall, sloped surface or small object may leave level unknown. Confirm the estimate against a physical reference before using it for construction.

```sh
kinectic --level room.ply upright.ply
```

## Solo body scan

Set a motor-ready Kinect level at waist height on a stable surface. Give the head room to tilt and leave slack in the cable. Choose a clear spot 2.5–3 m away where you can turn in place. Check that your head and feet fit. On Linux install an audio player such as `pw-play`, `paplay` or `aplay`. macOS uses `afplay`.

1. Choose **Person → Solo**. Confirm the setup and click **Start solo scan**. Face the camera within 12 seconds with arms a little away from your sides.
2. Hold your pose on a single high tone while the camera captures and adjusts tilt. When two rising tones sound, turn 45° to your right. You have four seconds to settle. Three low tones signal a retry.
3. After eight directions Kinectic attempts to restore the starting tilt. **Stop and return** cancels the pass. Check the measured tilt before another scan if there was an interruption.

Solo saves independent colored meshes and a session record in **Kinectic Sessions**. Direction names describe the requested turn. Kinectic checks the visible surfaces in both directions before joining views. Slight changes in stance or clothing can leave seams. Use **Next** to inspect individual meshes and keep the original files.

## Share a slideshow

In Review choose **Export → 2D slideshow** and select a parent folder. Open the new folder’s `index.html` in a browser. Use the arrow keys to move between views and Space to pause or play. To share it, copy the entire folder with its numbered 1920 × 1080 PNGs and manifest. Each mesh gets its own angles. Room views can include a cutaway and a view from the sensor.

```sh
kinectic --slideshow NewTour Room-001.ply Room-002.ply
```

## Use the tilt motor

Keep the base fixed, head clear and cable loose. Use **Down 5°**, **Up 5°** or **Level** under **Motor tilt**. For a precise target, adjust the slider and press **Move**. Check the measured angle after settling. During a multi-view scan the stream pauses for the move, then reopens with the current mesh. Use small changes to preserve overlap. In review, expand **Kinect controls**. See [motor setup](motor.md).

**Three-angle scan** saves three separate HD views around the starting angle for a room or object. Each uses the full frame and the selected depth limits. **Stop and return** completes the current step before attempting to restore the initial angle. Check **Kinectic Sessions** for the meshes, measured angles and photos. Tilt alone cannot reveal the back of an object or determine the precise optical pose.

## Scan a person

Ask for consent and explain where you will keep the photos. Place the level Kinect at waist height with a clear view of the floor. Start around 2.5 m away. Center the torso, keep feet apart and hold arms slightly away from the sides. Fitted matte clothing helps preserve the silhouette.

Choose **Person → Start body scan**. Hold the Kinect by the base, keep the cable slack and move slowly around the person. They should stay in the same pose. Keep some stationary furniture in view. The tracker uses the surrounding scene to estimate the camera path, then integrates depth from the isolated person. The mask uses shape and depth, so nearby objects can still confuse it.

Follow the angle ring. Revisit the sides and underarms from a different height. Move back if the head or feet leave the picture. Use **Pause** to take a break, return to the last tracked view and choose **Resume**. Set the base down before any tilt adjustment. Choose **Finish scan** and check the head, feet, hands and gaps between limbs. A closed outline can still include clothing or an arm.

For one timed portrait, choose **Person → Still**, keep the **15-second timer** checked and select **Capture still**. On Windows a tone marks the start and two tones mark the end. Only the visible side can be measured.

**Closer views.** Center the torso and use the vertical span shown beside the preview. At about 1 m the camera sees roughly 0.83 m from top to bottom. To keep the full figure, start farther back and move in gradually with overlapping views. If tracking pauses, return to the last part of the person you scanned. The app checks each new view against earlier body surfaces before adding it to the mesh.

Start with a clear view of the torso before moving toward a hand or foot. During handheld capture and replay, a partial view can extend an established body surface when enough depth samples match it. The mask follows narrow edges across short breaks in depth and checks the floor near the feet. It keeps the measured pixels on either side of a gap. A missing fingertip or the underside of a shoe still needs another angle.

**Saving.** Handheld and Still save a colored PLY in **Kinectic Sessions** when you finish. Open **Library** to find it. Clear **Save body mesh on finish** before scanning to keep the mesh in memory. **Save as…** makes a copy. To save original photos too, choose **Export → Save mesh with HD photos** and keep the private photo folder beside the PLY.

**After a USB interruption.** Leave the Kinect powered. Kinectic retries for up to 90 seconds while holding your scan. If retries stop, choose **Reconnect** to resume in the same mesh or **Finish partial scan** to keep the surface already captured.

**Recover a person from a recording.** In Review, open **Photos**, browse to the handheld recording and choose **Recover person**. Kinectic checks the recorded depth and poses, skips disconnected surfaces and saves a separate PLY in **Kinectic Sessions**. Choose **Compare recovered scans** to inspect it. This requires a recording with tracked views. A PLY alone cannot supply missing depth. The equivalent command accepts a voxel size in millimeters.

```sh
kinectic --rebuild-body RECORDING body-replay.ply 6
```

## Inspect print and surface shading

Use **Sharper color** and approach a book gradually. Keep the cover facing the sensor in diffuse light. Pause briefly when the lettering is centered. A closer, front-facing view can improve the stored mesh color while more distant depth still helps tracking. Close-up works best with a separate object and a visible border. If a flat cover fills the frame and the mask drops it, back away or use Object.

After finishing, click print or a high-contrast edge on the mesh. **HD detail** checks the point against depth and registration in up to 24 retained photos, then shows the sharpest matching crop. **Full size** opens the original. If no registered view matches, try a nearby edge. A PLY on its own contains no source photos.

**Compare 2× print enhancement** shows a second crop below the original. A small local model trained on synthetic lettering estimates extra pixels. It can change the appearance of characters. Read numbers from the original. The estimate never changes the photos, mesh, measurements or exported texture. To check the [training procedure](../tools/train_print.py), use NumPy, Pillow and the listed Windows fonts. The filter is separate from multi-photo reconstruction.

**Studio** uses registered color, smooth normals, a directional shadow map and soft fill light. **Color** removes that lighting. **Clay** shows form without the projected photograph. Shading leaves the vertex positions unchanged. Windows requests 4× multisampling. Set `KINECTIC_NO_MSAA=1` to disable it on a graphics driver that cannot supply that mode.

**Export 4K view** renders the current viewpoint. Native 4K is the default. Windows installations with the [optional NVIDIA DLSS bridge](dlss.md) can also reconstruct a 4K still from eight subpixel views. Neither method changes the sensor resolution.

## Inspect and measure

Choose **View → Top** to look down through the ceiling. **Cut away above height** hides everything above the slider, measured from the lowest vertex. Use **F** to restore the full view. A cutaway changes which surfaces you can click. Saved meshes retain all vertices.

**Export 4K view…** saves a 3840 × 2160 PNG of the viewport, including the cutaway and projected photo. The export resolution controls the number of rendered pixels. The camera still supplies at most 1280 × 960 color samples per exposure.

Drag to orbit, right-drag to pan and scroll to zoom. Select several files with **Open PLY…** to compare them using **Previous** and **Next**. Save a scaled copy before switching.

- Click two points for their straight-line separation. Use a long reference at the same depth and check another length along a different axis. **Apply scale** changes the entire mesh. It cannot correct local distortion. Source photos, recorded depths and camera poses retain their original scale.
- **Horizontal cross-section** traces a connected contour at the selected fraction of the trimmed vertical range. Width and depth are visible spans along the model axes. Perimeter requires a closed, sufficiently reliable outline. A single view rarely captures the full circumference.
- Click a surface and open **Material hints**. Local color, coverage and deviation from a plane can suggest a wood-like or fabric-like appearance. Lighting, curved edges and sensor noise can give similar readings.

## Smooth a copy

In Review, open **Export → Smooth a copy**. Choose the subject, then **Save smoothed PLY…**. Use a new filename. The app writes the displayed orientation and vertex colors to a separate mesh. The original and its photo folder stay in place.

| Profile | Maximum movement per vertex | Use it for |
| --- | --- | --- |
| Object | 1 mm | Fine surface noise on small parts |
| Room | 4 mm | Ripples on large surfaces near corners and openings |
| Person | 8 mm | Broad ripples on a body or clothing |

These limits describe how far the filter may move a vertex. They say nothing about measurement accuracy. The filter follows connected triangles, holds open edges and sharp creases in place and leaves holes open. A tiny fragment may stay unchanged. Compare both meshes in **Clay** and verify dimensions on the original before using the copy for a fit.

```sh
kinectic --smooth object part.ply part-smooth.ply
kinectic --smooth room studio.ply studio-smooth.ply
kinectic --smooth body person.ply person-smooth.ply
```

## Keep and recover data

**Original photos** keeps up to 24 distinct views, favoring sharper images at similar viewpoints. **Save photos + depth…** writes the full color photos, processed 16-bit depth PNGs in millimeters, aligned RGB, camera intrinsics and poses. Zero depth is invalid. Depth reflects any masking before fusion. A cropped mesh can still have full backgrounds in its photos.

**Record color and depth** queues both tracked and untracked multi-view observations for a background writer. Failed tracking saves a view without a pose, separately from camera stream errors. The archive summary counts both. Paused scans do not queue new views. Recordings go to `Kinectic Sessions/Recording-…`. The writer counts skipped views if its queue fills or it reaches the 4 GB limit. A normal finish drains the queue and writes a summary. A completed view can survive an interrupted session without that summary.

To rebuild a room, pass the recording directory, a new PLY path and the voxel spacing in millimeters. Replay uses the recorded poses and the 0.7–4 m room range even if you customized it live. Check the reported counts and any unreadable views. Smaller voxels need more memory.

```sh
kinectic --rebuild-room "Recording-123456" recovered.ply 12
```

### Recover tracking and inspect individual views

Use `--retrack-room` if a recording contains frames without poses, or if old poses drift. The command estimates fresh camera positions from the depth sequence and prints each accepted pose as one line of JSON. It skips views that cannot be aligned. Both replay commands refuse to overwrite an existing mesh. **Confirmed returns** counts matches to earlier views after moving away. The tracker verifies local depth in both directions. A repeated wall or a large jump can still prevent a reliable match. This does not optimize the entire trajectory.

```sh
kinectic --retrack-room "Recording-123456" retracked.ply 8
kinectic --review-recording "Recording-123456" retracked.ply recovered.ply
```

In review, choose **Browse recording**. Switch between original color, color registered to the depth camera and depth in millimeters. Hover over depth for an individual reading. A purple pixel has no reading. The viewer shows the source images independently of the selected mesh and any later scale corrections.

To inspect fine detail, select **Project on mesh** under **Original photos** or in **Browse recording**. Choose the matching, unscaled mesh. The GPU checks recorded depth before applying the photo. If HD alignment is unavailable, Kinectic uses the aligned color. A view without a pose or from a different room section cannot be projected from its recording.

To start in a cutaway with the associated recording, run `kinectic --review-room "Recording-123456" room.ply`.

## Command line

Use the path to your built executable if it is outside your shell's search path. Close other camera windows before the first five commands. The verification commands use memory only. Capture and sweep save files. The sweep stores up to 24 views and leaves the motor still.

```sh
kinectic --probe
kinectic --verify
kinectic --verify-hd 45
kinectic --capture-hd room room.ply
kinectic --sweep-hd object 30 object-sweep.ply
kinectic --tilt
kinectic --open room.ply object-sweep.ply
kinectic --benchmark room.ply
```

The tilt command without an angle reads feedback. The benchmark rotates a saved model for seven seconds and measures redraws after a one-second warmup.

## Recover more of a room

**Keep sections after fast turns** is on by default for rooms. If tracking stays lost and recent views agree, Kinectic begins a separate mesh. At a doorway choose **New room** and hold a stable view while it saves. The previous section stays available until the handoff succeeds. When a split occurs, it writes the sections to `Kinectic Sessions/Room-…/Room-001.ply` and subsequent files. Finish the scan to save the last section. Review opens the largest mesh first. Use **Previous** and **Next** to compare them. **Save mesh…** exports only the selected section.

Each section has a local origin. A break in tracking can leave missing surfaces, even if the room appears in a photo. Keep the camera steady after a fast turn. Use **Record color and depth** to retain the source frames for another attempt. The `--rebuild-room` command uses only poses from the first section. Use `--recover-sections` to retry the entire recording.

When a pan leaves too little overlap, keep **Record color and depth** on. Finish the scan and save the current PLY. In Review, choose **Photos → Recover room sections**. The app uses the saved depth and aligned color to retry tracking and starts another mesh at a persistent break. Choose **Compare** to see the largest section first. Each PLY has its own origin. Measure within a section until you have verified a common reference.

The same operation is available from the command line. Use a new directory and enter the voxel spacing in millimeters.

```text
kinectic --recover-sections Recording-123456 Sections 10
kinectic --benchmark-scan Recording-123456 1
```

Recovery tries to match the last good room view across up to three missed views. A longer tracking break starts a separate section. If you finish a live scan while the previous section is still saving, Kinectic waits for that save and keeps the next section once tracking has verified it.

**Close details.** Recovery checks consecutive rejected views for depth between 450 and 699 mm. When two or more views align, it saves a separate `Detail-…ply` with voxel spacing of at most 4 mm. The room uses the normal 700–4000 mm range. Each detail has its own origin. Check the fit against a known reference before placing it in a room. These short distances can produce unreliable depth, so start farther back when recording.

The recovery folder includes `sections.json` with each mesh's depth range, voxel spacing, poses and a list of skipped views. Views that yield no mesh stay on the skipped list unless the close pass recovers them.

The benchmark replays 120 saved depth and aligned-color pairs at a target of 12 per second from a one-based starting view. It exercises the tracker, live surface and viewport without opening the camera. USB transfer, HD decoding and archive writing are outside this test.

[Back to Kinectic](../README.md)

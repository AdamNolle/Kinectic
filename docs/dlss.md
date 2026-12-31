# NVIDIA DLSS for 4K stills

Kinectic's default export renders at 3840 × 2160 with hardware multisampling where available. The optional DLSS path produces a second interpretation of a fixed view. It targets Windows x64 and a supported NVIDIA RTX GPU.

## Use the installed bridge

Open a scan in Review. Choose **Studio**, set your viewpoint, then check **NVIDIA DLSS · 4K export** and choose **Export 4K view**. Give the image a new name. Clear the checkbox for a native render of the same view. If the driver fails to create a DLSS feature, use native export.

Kinectic renders eight jittered 1920 × 1080 views with depth in OpenGL. A separate process sends those buffers to NVIDIA NGX through Direct3D 11. The camera and mesh are fixed, so motion vectors excluding jitter are zero. This method cannot be applied unchanged to a moving preview. The worker times out after 60 seconds.

Only the PNG uses DLSS. Check print in the matching original photograph and measure the mesh. Export resolution does not change point spacing, tracking accuracy, or capture speed.

## Build the optional bridge

Kinectic does not bundle the NVIDIA SDK, runtime, or a linked bridge binary. Read the [NVIDIA RTX SDK license](https://github.com/NVIDIA/DLSS/blob/main/LICENSE.txt) before using the [official SDK](https://github.com/NVIDIA/DLSS). The local test used the Windows x64 release libraries from v310.9.16.

From an x64 Visual Studio Developer PowerShell, run the following with your SDK and build paths. Use a writable local folder. The build script does not fetch anything.

```powershell
cargo build --locked --release
./tools/dlss/build.ps1 -SdkPath C:\SDKs\DLSS -OutputDirectory .\target\release\dlss -CopyRuntime
```

Keep `kinectic_dlss.dll` and NVIDIA's `nvngx_dlss.dll` together in a directory named `dlss` beside the executable. The UI offers the option when those files are present. The worker checks feature availability on the NVIDIA device. NGX may create a local cache there.

## Compare renders

Use a mesh with triangles and a new output folder. Python with Pillow and NumPy is only needed for the comparison report.

```powershell
./target/release/kinectic.exe --compare-4k .\part.ply .\comparison
python tools/compare_render.py .\comparison
```

The command writes a single 1080p view (`input.png`), the native render (`native.png`) and the DLSS render (`dlss.png`) at the same camera pose. The script compares bicubic enlargement and DLSS against native 4K. It reports RGB error on visible foreground and on strong interior edges. Lower error means a closer match to the reference rendering. A close match can still show the same missing or distorted geometry as the source mesh.

To repeat the synthetic tests, set `KINECTIC_SIM_OUTPUT` to an empty directory and run `cargo test --release --locked -- sim_subjects continuous_room_scan`. The fixtures save Room, Body and Close PLY files. Clear the environment variable before repeating ordinary tests.

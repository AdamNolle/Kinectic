# Kinectic CAD bundle

The bundle contains the color mesh in `scan.ply`, a millimetre copy in `scan.stl`, and machine-readable bounds and file metadata in `measurements.json`. Keep the files together. The STL format stores no units, so select millimetres when importing it manually.

## Blender

Run the setup script by passing its path to Blender 4.0 or newer. The command writes `scan.blend` beside the script.

```text
blender --background --python-exit-code 1 --python /path/to/bundle/setup_blender.py
```

On Windows, use the full path to `blender.exe` if Blender is missing from PATH. Open the result to inspect the vertex colors, switch to camera view, or render with the included area lights. Blender stores the mesh in metres and displays dimensions in millimetres. To rerun setup, move or rename the existing `scan.blend` first.

## OpenSCAD

Open `scan.scad` with `scan.stl` in the same folder. Use **View → Zoom to Fit** to frame the scan. The Customizer can show the reference bounding box or a horizontal section. The section height is measured from the scan's lowest Z coordinate. Sectioning uses a solid intersection and requires a closed, valid mesh. Raw scans can have holes, so use preview for inspection and check the mesh before relying on Boolean operations.

Both applications rotate the scan from its camera axes into Z-up CAD coordinates using `(x, -z, y)`. The origin stays at the first tracked camera. Bounds are axis-aligned extents of the sampled mesh. Use them for sizing reference geometry and fitting parts, and verify critical dimensions on the physical object.

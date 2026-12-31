# Local MCP server

Kinectic can serve saved scans from one local directory over MCP stdio. Build the release binary from the project directory, then configure an MCP client to launch it with `--mcp DIRECTORY`.

```sh
cargo build --release
```

Example client configuration. Set the command to the full path of the compiled binary and the argument to an existing scan directory. On Windows, use `kinectic.exe` and escape backslashes in JSON.

```json
{
  "mcpServers": {
    "kinectic": {
      "command": "/absolute/path/to/Kinectic/target/release/kinectic",
      "args": ["--mcp", "/absolute/path/to/scans"]
    }
  }
}
```

The server negotiates MCP versions 2025-11-25, 2025-06-18, 2025-03-26, and 2024-11-05. It exchanges one JSON-RPC message per line over stdin and stdout. [MCP stdio transport](https://modelcontextprotocol.io/specification/2025-11-25/basic/transports)

## Tools

| Tool | Arguments and result |
| --- | --- |
| `list_scans` | Lists PLY filenames. Pass the returned `nextCursor` as `cursor` to continue a long list. |
| `inspect_scan` | Takes `scan`. Returns vertex and triangle counts, bounds, dimensions in millimeters, and the valid range of vertex IDs. |
| `nearest_vertex` | Takes `scan` and a three-number `point_m` in mesh coordinates. Returns the nearest measured vertex ID, its position in meters, offset in millimeters and a local `material_hint`. The hint uses color and geometry around the returned vertex. Check the offset before interpreting it. Material identity is unverified. |
| `scan_boundaries` | Counts edges belonging to one triangle and reports their combined length. Includes real openings and the outside rim. |
| `measure_distance` | Takes `scan`, `vertex_a`, and `vertex_b`. IDs are zero-based PLY vertex indices. Reports the straight-line distance in millimeters. |
| `section_at_height` | Takes `scan` and either `height_m` in scan coordinates or `height_fraction` from 0 to 1. Reports the resulting section height, width, depth, and perimeter if the contour closes. |
| `preview_scan` | Takes `scan` and returns a small PNG image of the mesh vertices. The MCP client needs image-content support to display it. |
| `export_scan` | Takes `scan` and a new `output` filename ending in `.ply`, `.obj`, or `.stl`. PLY and OBJ retain meter-scale coordinates. STL coordinates are in millimeters. |
| `export_cad_bundle` | Takes `scan` and a new `output` directory name. Generates mesh files, a measurement manifest, and a [Blender and OpenSCAD handoff](cad.md). |
| `capture_scan` | Available when the client sets `KINECT_ALLOW_CAPTURE=1` in the server environment. Takes a new `output` PLY filename and a `preset` of `object`, `body`, `close`, or `room`. Captures one stabilized burst using the connected Kinect. |

The MCP client can also list scan resources and read a mesh summary from `kinectic://scans/example.ply`. The `review_scan` prompt takes a `scan` filename and guides inspection and measurement.

## File access

Inputs must be Kinectic binary PLY files up to 128 MiB. Use single names starting with a letter or digit and containing only ASCII letters, digits, internal spaces, periods, underscores, or hyphens. Use normal spaces in tool arguments and `%20` for spaces in resource URIs. The server operates inside the configured scan directory, rejects symlink inputs, and publishes exports only under new names. Single-file exports and captures require a filesystem that supports hard links so a finished file can be published without replacing an existing path.

The server uses local stdio. With capture enabled, WSL can launch the explicitly configured Windows camera bridge. Blender and OpenSCAD setup files are written for you to open separately. When deciding which directory to give an MCP client, account for the mesh data and previews that client can request.

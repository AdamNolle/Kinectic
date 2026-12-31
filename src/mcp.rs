//! Local MCP stdio server for saved Kinect scans.

use crate::{body, cad, export, fusion::Model, render};
use base64::{engine::general_purpose::STANDARD, Engine as _};
use glam::{Mat4, Vec3};
use serde_json::{json, Map, Value};
use std::fs::{self, File, Metadata, OpenOptions};
use std::io::{self, BufRead, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

const VERSION: &str = "2025-11-25";
const VERSIONS: &[&str] = &[VERSION, "2025-06-18", "2025-03-26", "2024-11-05"];
const MAX_MESSAGE: usize = 1024 * 1024;
const MAX_PLY: u64 = 128 * 1024 * 1024;
const URI_PREFIX: &str = "kinectic://scans/";
const MAX_RESULTS: usize = 128;

#[derive(PartialEq)]
enum Phase {
    New,
    Initializing,
    Ready,
}

struct Server {
    root: PathBuf,
    capture_enabled: bool,
    phase: Phase,
}

struct Scratch(PathBuf);

impl Scratch {
    fn new(root: &Path) -> io::Result<Self> {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        for _ in 0..100 {
            let suffix = NEXT.fetch_add(1, Ordering::Relaxed);
            let path = root.join(format!(".kinectic-{}-{suffix}", std::process::id()));
            let builder = fs::DirBuilder::new();
            #[cfg(unix)]
            let builder = {
                use std::os::unix::fs::DirBuilderExt;
                let mut builder = builder;
                builder.mode(0o700);
                builder
            };
            match builder.create(&path) {
                Ok(()) => return Ok(Self(path)),
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(error) => return Err(error),
            }
        }
        Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            "could not create a staging directory",
        ))
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

pub fn serve(root: PathBuf) -> Result<(), String> {
    let root = fs::canonicalize(&root).map_err(|error| format!("Open scan directory: {error}"))?;
    if !root.is_dir() {
        return Err("MCP requires an existing scan directory.".into());
    }
    let mut server = Server {
        root,
        capture_enabled: std::env::var_os("KINECT_ALLOW_CAPTURE").is_some_and(|value| value == "1"),
        phase: Phase::New,
    };
    server
        .run(io::stdin().lock(), io::stdout().lock())
        .map_err(|error| error.to_string())
}

impl Server {
    fn run(&mut self, mut input: impl BufRead, mut output: impl Write) -> io::Result<()> {
        let mut line = Vec::new();
        loop {
            line.clear();
            let mut oversized = false;
            loop {
                let bytes = input.fill_buf()?;
                if bytes.is_empty() {
                    return Ok(());
                }
                let newline = bytes.iter().position(|&byte| byte == b'\n');
                let used = newline.map_or(bytes.len(), |index| index + 1);
                if line.len() + used > MAX_MESSAGE {
                    oversized = true;
                }
                if !oversized {
                    line.extend_from_slice(&bytes[..used]);
                }
                input.consume(used);
                if newline.is_some() {
                    break;
                }
            }
            let reply = if oversized {
                Some(rpc_error(Value::Null, -32700, "Message exceeds 1 MiB"))
            } else {
                match serde_json::from_slice::<Value>(&line) {
                    Ok(message) => self.dispatch(message),
                    Err(_) => Some(rpc_error(Value::Null, -32700, "Parse error")),
                }
            };
            if let Some(reply) = reply {
                serde_json::to_writer(&mut output, &reply)?;
                output.write_all(b"\n")?;
                output.flush()?;
            }
        }
    }

    fn dispatch(&mut self, message: Value) -> Option<Value> {
        let method = message.get("method").and_then(Value::as_str);
        let id = message.get("id");
        // A result/error with no method is a response to a server request. This
        // server never sends requests, so such a response needs no reply.
        if method.is_none() && (message.get("result").is_some() || message.get("error").is_some()) {
            return None;
        }
        let valid_id = id.is_none_or(|id| id.is_string() || id.is_i64() || id.is_u64());
        let Some(method) = method.filter(|method| {
            !method.is_empty() && valid_id && message.get("jsonrpc") == Some(&json!("2.0"))
        }) else {
            return Some(rpc_error(Value::Null, -32600, "Invalid Request"));
        };
        let params = message.get("params");
        if id.is_none() {
            if method == "notifications/initialized"
                && self.phase == Phase::Initializing
                && params.is_none_or(Value::is_object)
            {
                self.phase = Phase::Ready;
            }
            return None;
        }
        let id = id.cloned().unwrap_or_default();
        let result = if params.is_some_and(|params| !params.is_object()) {
            Err((-32602, "Expected object parameters".into()))
        } else {
            self.request(method, params.unwrap_or(&Value::Null))
        };
        Some(match result {
            Ok(result) => json!({"jsonrpc":"2.0", "id":id, "result":result}),
            Err((code, message)) => rpc_error(id, code, message),
        })
    }

    fn request(&mut self, method: &str, params: &Value) -> RpcResult {
        match method {
            "ping" => return Ok(json!({})),
            "initialize" => {
                if self.phase != Phase::New {
                    return Err((-32600, "MCP session already initialized".into()));
                }
                let requested = string(params, "protocolVersion").map_err(param_error)?;
                if !params["capabilities"].is_object()
                    || params["clientInfo"]["name"].as_str().is_none()
                    || params["clientInfo"]["version"].as_str().is_none()
                {
                    return Err(param_error(
                        "Initialize requires capabilities and clientInfo".into(),
                    ));
                }
                let version = if VERSIONS.contains(&requested) {
                    requested
                } else {
                    VERSION
                };
                self.phase = Phase::Initializing;
                return Ok(json!({
                    "protocolVersion": version,
                    "capabilities": {"tools": {}, "resources": {}, "prompts": {}},
                    "serverInfo": {"name": "Kinectic", "version": env!("CARGO_PKG_VERSION")},
                    "instructions": "Start with list_scans. Use inspect_scan for bounds, preview_scan for color, nearest_vertex for local appearance hints and zero-based measurement IDs and scan_boundaries for open edges. Paths are single filenames relative to the configured scan directory. Only create exports on request."
                }));
            }
            _ => {}
        }
        if self.phase != Phase::Ready {
            return Err((-32002, "Complete MCP initialization first".into()));
        }

        match method {
            "tools/list" => Ok(json!({ "tools": self.tools() })),
            "tools/call" => {
                let name = string(params, "name").map_err(param_error)?;
                let tool = self
                    .tools()
                    .into_iter()
                    .find(|tool| tool["name"] == name)
                    .ok_or_else(|| param_error(format!("Unknown tool: {name}")))?;
                let arguments = params.get("arguments").unwrap_or(&Value::Null);
                let result = if arguments.is_null() || arguments.is_object() {
                    let unexpected = arguments.as_object().and_then(|arguments| {
                        arguments
                            .keys()
                            .find(|key| tool["inputSchema"]["properties"].get(*key).is_none())
                    });
                    match unexpected {
                        Some(key) => Err(format!("Unexpected tool argument {key}.")),
                        None => self.call(name, arguments),
                    }
                } else {
                    Err("Expected tool arguments as an object.".into())
                };
                Ok(result.unwrap_or_else(|error| {
                    json!({
                        "content": [{"type": "text", "text": error}], "isError": true
                    })
                }))
            }
            "resources/list" => {
                let files = self.files().map_err(server_error)?;
                page(params, "resources", files, |file| {
                    json!({
                        "uri": format!("{URI_PREFIX}{}", file.replace(' ', "%20")), "name": file,
                        "description": "Metric mesh summary", "mimeType": "application/json"
                    })
                })
            }
            "resources/templates/list" => Ok(json!({"resourceTemplates": []})),
            "resources/read" => {
                let uri = string(params, "uri").map_err(param_error)?;
                let name = uri
                    .strip_prefix(URI_PREFIX)
                    .ok_or_else(|| resource_error(uri))?;
                let name = name.replace("%20", " ");
                let model = self.load(&name).map_err(|_| resource_error(uri))?;
                let text = describe(&name, &model).to_string();
                Ok(json!({"contents":[{"uri":uri, "mimeType":"application/json", "text":text}]}))
            }
            "prompts/list" => Ok(json!({"prompts":[
                {"name":"review_scan", "description":"Review a saved scan for measurement or CAD handoff.",
                 "arguments":[{"name":"scan", "description":"Filename of the saved PLY mesh", "required":true}]}
            ]})),
            "prompts/get" => {
                if string(params, "name").map_err(param_error)? != "review_scan" {
                    return Err(param_error("Unknown prompt".into()));
                }
                let scan = string(&params["arguments"], "scan").map_err(param_error)?;
                self.source(scan).map_err(param_error)?;
                Ok(json!({"description": "Review a saved Kinect scan",
                "messages":[{"role":"user","content":{"type":"text","text":format!(
                    "Inspect the saved Kinectic scan {scan}. Summarize its dimensions, mesh counts, and whether it contains triangles. Use its preview when useful. Ask me which measurements or CAD files I need before creating exports."
                )}}]}))
            }
            _ => Err((-32601, "Method not found".into())),
        }
    }

    fn tools(&self) -> Vec<Value> {
        let scan = || json!({"type":"string","description":"Saved Kinectic PLY filename"});
        let output = || json!({"type":"string","description":"New filename or directory name in the scan directory"});
        let vertex = || json!({"type":"integer","minimum":0,"description":"Zero-based vertex ID"});
        let mut tools = vec![
            tool("list_scans", "List local Kinectic PLY files.", json!({ "cursor": { "type": "string" } }), &[], true),
            tool("inspect_scan", "Get mesh counts, world-space bounds and dimensions.", json!({"scan":scan()}), &["scan"], true),
            tool("nearest_vertex","Find the closest observed vertex to a point in model meters. Use its ID to measure distances. The material hint describes local appearance only and can be uncertain.",json!({
                "scan":scan(),"point_m":{"type":"array","items":{"type":"number"},"minItems":3,"maxItems":3}
            }),&["scan","point_m"],true),
            tool("scan_boundaries","Count open edges and measure their total length, including outer rims and real openings.",json!({"scan":scan()}),&["scan"],true),
            tool("measure_distance", "Measure the straight-line distance between two vertex IDs.", json!({"scan":scan(),"vertex_a":vertex(),"vertex_b":vertex()}), &["scan","vertex_a","vertex_b"], true),
            tool("section_at_height", "Measure a horizontal mesh section. Specify exactly one world-space height or relative height.", json!({
                "scan":scan(), "height_m":{"type":"number"},
                "height_fraction":{"type":"number","minimum":0,"maximum":1}
            }), &["scan"], true),
            tool("section_profile", "Measure up to 12 horizontal sections in one saved scan. Heights follow the scan's Y axis.", json!({
                "scan":scan(), "height_fractions":{"type":"array","minItems":1,"maxItems":12,
                    "items":{"type":"number","minimum":0,"maximum":1}}
            }), &["scan","height_fractions"], true),
            tool("preview_scan", "Render a PNG of the saved scan.", json!({"scan":scan()}), &["scan"], true),
            tool("export_scan", "Export to a new PLY, OBJ, or STL file. The filename extension selects the format.", json!({
                "scan":scan(),"output":output()
            }), &["scan","output"], false),
            tool("export_cad_bundle", "Create a new Blender and OpenSCAD handoff directory containing scripts and mesh files.", json!({
                "scan":scan(),"output":output()
            }), &["scan","output"], false),
        ];
        if self.capture_enabled {
            tools.push(tool(
                "capture_scan",
                "Capture one burst from the attached Kinect into a new PLY file.",
                json!({
                    "output":output(), "preset":{"type":"string","enum":["object","body","room","close"]}
                }),
                &["output", "preset"],
                false,
            ));
        }
        tools
    }

    fn call(&self, name: &str, args: &Value) -> Result<Value, String> {
        if name == "list_scans" {
            return page(args, "scans", self.files()?, |file| json!(file))
                .map(text_result)
                .map_err(|(_, message)| message);
        }
        if name == "capture_scan" && self.capture_enabled {
            let output = string(args, "output")?;
            let preset = string(args, "preset")?;
            if !matches!(preset, "object" | "body" | "room" | "close") {
                return Err("Expected preset object, body, close, or room.".into());
            }
            let destination = self.destination(output, &["ply"])?;
            let stage = Scratch::new(&self.root).map_err(fs_error)?;
            let staged_file = stage.0.join(output);
            let summary = crate::scan_once(&staged_file, preset)?;
            publish(&staged_file, &destination)?;
            return Ok(text_result(json!({"file":output,"summary":summary})));
        }

        let scan = string(args, "scan")?;
        let data = match name {
            "inspect_scan" => describe(scan, &self.load(scan)?),
            "nearest_vertex" => {
                let xyz: [f64; 3] = serde_json::from_value(args["point_m"].clone())
                    .map_err(|_| "Expected three coordinates in meters.")?;
                let query = glam::DVec3::from(xyz);
                if !query.is_finite() || query.abs().max_element() > 10000. {
                    return Err("Point outside supported measurement range.".into());
                }
                let model = self.load(scan)?;
                let (id, pos, dist) = model
                    .vertices
                    .iter()
                    .enumerate()
                    .map(|(i, v)| {
                        let pos = Vec3::from(v.position).as_dvec3();
                        (i, pos, pos.distance_squared(query))
                    })
                    .min_by(|a, b| a.2.total_cmp(&b.2))
                    .ok_or("Empty model")?;
                json!({
                    "vertex_id":id, "point_m":pos.to_array(), "offset_mm":dist.sqrt()*1000.,
                    "material_hint": crate::material::inspect(&model, pos.as_vec3()),
                    "material_identification_verified": false
                })
            }
            "scan_boundaries" => {
                let model = self.load(scan)?;
                let edges = render::open_edges(&model);
                let at = |id: u32| Vec3::from(model.vertices[id as usize].position).as_dvec3();
                let length: f64 = edges
                    .as_chunks::<2>()
                    .0
                    .iter()
                    .map(|[a, b]| at(*a).distance(at(*b)))
                    .sum();
                json!({"open_edges":edges.len()/2,"length_mm":length*1000.,"includes_outer_rim":true,"triangles":model.indices.len()/3})
            }
            "measure_distance" => distance(&self.load(scan)?, args)?,
            "section_at_height" => section(&self.load(scan)?, args)?,
            "section_profile" => {
                let fractions = profile_fractions(args)?;
                section_profile(&self.load(scan)?, &fractions)?
            }
            "preview_scan" => return preview(&self.load(scan)?),
            "export_scan" => {
                let output = string(args, "output")?;
                let dest = self.destination(output, &["ply", "obj", "stl"])?;
                let stage = Scratch::new(&self.root).map_err(fs_error)?;
                let model = self.load(scan)?;
                let staged_file = stage.0.join(output);
                export::save(&staged_file, &model).map_err(fs_error)?;
                publish(&staged_file, &dest)?;
                json!({"file": output})
            }
            "export_cad_bundle" => {
                let output = string(args, "output")?;
                let dest = self.destination(output, &[])?;
                let (_stage, source) = self.snapshot(scan)?;
                cad::bundle(&source, &dest)?;
                let files = [
                    "scan.ply",
                    "scan.stl",
                    "scan.scad",
                    "setup_blender.py",
                    "measurements.json",
                    "README.md",
                ];
                json!({"directory":output, "files":files})
            }
            _ => return Err("Unknown tool.".into()),
        };
        Ok(text_result(data))
    }

    fn files(&self) -> Result<Vec<String>, String> {
        let mut files = Vec::new();
        for entry in fs::read_dir(&self.root).map_err(fs_error)? {
            let entry = entry.map_err(fs_error)?;
            if let Ok(name) = entry.file_name().into_string() {
                if filename(&name, &["ply"]).is_ok() && self.source(&name).is_ok() {
                    files.push(name);
                }
            }
        }
        files.sort_unstable();
        Ok(files)
    }

    fn source(&self, name: &str) -> Result<PathBuf, String> {
        filename(name, &["ply"])?;
        let path = self.root.join(name);
        let meta = fs::symlink_metadata(&path).map_err(fs_error)?;
        if !plain_file(&meta) || meta.len() > MAX_PLY {
            return Err("Expected a regular PLY file of at most 128 MiB.".into());
        }
        Ok(path)
    }

    fn snapshot(&self, name: &str) -> Result<(Scratch, PathBuf), String> {
        let source = self.source(name)?;
        let mut options = OpenOptions::new();
        options.read(true);
        // Open the source without following a replacement symlink. The
        // path-only mesh reader then operates on a private regular-file copy.
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            #[cfg(target_os = "linux")]
            options.custom_flags(0x20000 | 0x800); // O_NOFOLLOW | O_NONBLOCK
            #[cfg(target_os = "macos")]
            options.custom_flags(0x100 | 0x4); // O_NOFOLLOW | O_NONBLOCK
        }
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            options.custom_flags(0x0020_0000); // FILE_FLAG_OPEN_REPARSE_POINT
        }
        let input = options.open(&source).map_err(fs_error)?;
        if !plain_file(&input.metadata().map_err(fs_error)?) {
            return Err("Expected a regular PLY file.".into());
        }
        let stage = Scratch::new(&std::env::temp_dir()).map_err(fs_error)?;
        let copy = stage.0.join(name);
        let mut file = File::create_new(&copy).map_err(fs_error)?;
        let size =
            io::copy(&mut io::Read::take(input, MAX_PLY + 1), &mut file).map_err(fs_error)?;
        if size > MAX_PLY {
            return Err("PLY exceeds 128 MiB.".into());
        }
        Ok((stage, copy))
    }

    fn destination(&self, name: &str, extensions: &[&str]) -> Result<PathBuf, String> {
        filename(name, extensions)?;
        let path = self.root.join(name);
        match fs::symlink_metadata(&path) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(path),
            Err(error) => Err(fs_error(error)),
            Ok(_) => Err("Destination already exists.".into()),
        }
    }

    fn load(&self, name: &str) -> Result<Model, String> {
        let (_stage, file) = self.snapshot(name)?;
        export::load(&file).map_err(fs_error)
    }
}

type RpcResult = Result<Value, (i32, String)>;

fn rpc_error(id: Value, code: i32, message: impl AsRef<str>) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message.as_ref()}})
}

fn param_error(message: String) -> (i32, String) {
    (-32602, message)
}

fn resource_error(uri: &str) -> (i32, String) {
    (-32002, format!("Resource not found: {uri}"))
}

fn server_error(message: String) -> (i32, String) {
    (-32603, message)
}

fn fs_error(error: io::Error) -> String {
    error.to_string()
}

fn string<'a>(value: &'a Value, key: &str) -> Result<&'a str, String> {
    value[key]
        .as_str()
        .ok_or_else(|| format!("Expected string field {key}."))
}

fn tool(
    name: &str,
    description: &str,
    properties: Value,
    required: &[&str],
    read_only: bool,
) -> Value {
    json!({
        "name":name, "description":description,
        "inputSchema":{"type":"object", "properties":properties, "required":required, "additionalProperties":false},
        "annotations":{"readOnlyHint":read_only, "destructiveHint":false, "idempotentHint":read_only, "openWorldHint":false}
    })
}

fn text_result(data: Value) -> Value {
    json!({"content":[{"type":"text", "text":data.to_string()}], "structuredContent":data})
}

fn page(
    params: &Value,
    key: &str,
    items: Vec<String>,
    encode: impl Fn(String) -> Value,
) -> RpcResult {
    let offset = match params.get("cursor") {
        None => 0,
        Some(value) => value
            .as_str()
            .and_then(|value| value.parse::<usize>().ok())
            .filter(|&value| value > 0 && value < items.len())
            .ok_or_else(|| param_error("Invalid cursor".into()))?,
    };
    let next = offset + MAX_RESULTS;
    let has_more = next < items.len();
    let mut result = Map::new();
    result.insert(
        key.into(),
        Value::Array(
            items
                .into_iter()
                .skip(offset)
                .take(MAX_RESULTS)
                .map(encode)
                .collect(),
        ),
    );
    if has_more {
        result.insert("nextCursor".into(), json!(next.to_string()));
    }
    Ok(Value::Object(result))
}

fn filename(name: &str, extensions: &[&str]) -> Result<(), String> {
    if name.len() > 160
        || !name
            .as_bytes()
            .first()
            .is_some_and(u8::is_ascii_alphanumeric)
        || name.ends_with(['.', ' '])
        || !name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"-_. ".contains(&byte))
    {
        return Err(
            "Use a single filename with letters, digits, internal spaces, periods, underscores or hyphens.".into(),
        );
    }
    let base = name
        .split('.')
        .next()
        .unwrap_or_default()
        .trim_end()
        .to_ascii_uppercase();
    if matches!(base.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || (base.len() == 4
            && (base.starts_with("COM") || base.starts_with("LPT"))
            && base.as_bytes()[3].is_ascii_digit())
    {
        return Err("Reserved device filename.".into());
    }
    if !extensions.is_empty()
        && !Path::new(name)
            .extension()
            .and_then(|ext| ext.to_str())
            .is_some_and(|ext| {
                extensions
                    .iter()
                    .any(|valid| ext.eq_ignore_ascii_case(valid))
            })
    {
        return Err(format!(
            "Expected a filename ending in {}.",
            extensions.join(", ")
        ));
    }
    Ok(())
}

fn plain_file(metadata: &Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if metadata.file_attributes() & 0x400 != 0 {
            return false;
        }
    }
    metadata.is_file() && !metadata.file_type().is_symlink()
}

fn publish(staged: &Path, dest: &Path) -> Result<(), String> {
    if !plain_file(&fs::symlink_metadata(staged).map_err(fs_error)?) {
        return Err("Expected a regular output file.".into());
    }
    fs::hard_link(staged, dest).map_err(fs_error)
}

fn bounds(model: &Model) -> Option<(Vec3, Vec3)> {
    let first = Vec3::from(model.vertices.first()?.position);
    Some(
        model
            .vertices
            .iter()
            .fold((first, first), |(min, max), vertex| {
                let pos = Vec3::from(vertex.position);
                (min.min(pos), max.max(pos))
            }),
    )
}

fn describe(name: &str, model: &Model) -> Value {
    let metric = bounds(model).map(|(min, max)| {
        let dimensions = (max.as_dvec3() - min.as_dvec3()) * 1000.0;
        json!({"min_m": min.to_array(), "max_m": max.to_array(), "dimensions_mm":dimensions.to_array()})
    });
    json!({
        "file":name, "vertices":model.vertices.len(), "triangles":model.indices.len()/3,
        "bounds":metric, "vertex_ids":model.vertices.len().checked_sub(1).map(|last| [0,last])
    })
}

fn distance(model: &Model, args: &Value) -> Result<Value, String> {
    let vertex = |key: &str| {
        let id = args[key]
            .as_u64()
            .and_then(|id| usize::try_from(id).ok())
            .ok_or_else(|| format!("Expected a nonnegative integer for {key}."))?;
        model
            .vertices
            .get(id)
            .map(|vertex| (id, Vec3::from(vertex.position)))
            .ok_or_else(|| format!("Vertex {id} is outside the mesh."))
    };
    let (a, pos_a) = vertex("vertex_a")?;
    let (b, pos_b) = vertex("vertex_b")?;
    Ok(
        json!({"vertex_a":a,"vertex_b":b,"position_a_m":pos_a.to_array(),"position_b_m":pos_b.to_array(),
        "distance_mm":pos_a.as_dvec3().distance(pos_b.as_dvec3())*1000.0}),
    )
}

fn section(model: &Model, args: &Value) -> Result<Value, String> {
    let range = validate_section_mesh(model)?;
    let [bottom, top] = range.map(f64::from);
    let fraction = match (args.get("height_fraction"), args.get("height_m")) {
        (Some(value), None) => height_fraction(value)?,
        (None, Some(value)) => {
            let height = value.as_f64().ok_or("height_m must be a number.")?;
            if !(bottom..top).contains(&height) || height <= bottom {
                return Err(format!(
                    "height_m must be inside the scan height range ({bottom} to {top} m)."
                ));
            }
            ((height - bottom) / (top - bottom)) as f32
        }
        _ => return Err("Specify exactly one of height_fraction and height_m.".into()),
    };
    let section = body::section_in_range(model, fraction, range)
        .ok_or("The section did not intersect usable triangles.")?;
    Ok(section_value(&section))
}

fn validate_section_mesh(model: &Model) -> Result<[f32; 2], String> {
    let (min, max) = bounds(model).ok_or("The mesh is empty.")?;
    if min.abs().max_element().max(max.abs().max_element()) > 10_000.0 {
        return Err("Mesh coordinates are outside the range supported for sections.".into());
    }
    body::height_range(model)
        .ok_or_else(|| "The mesh has insufficient vertical extent for sections.".into())
}

fn height_fraction(value: &Value) -> Result<f32, String> {
    value
        .as_f64()
        .filter(|value| (0.0..=1.0).contains(value))
        .map(|value| value as f32)
        .ok_or_else(|| "Height fractions must be numbers between 0 and 1.".into())
}

fn profile_fractions(args: &Value) -> Result<Vec<f32>, String> {
    let values = args["height_fractions"]
        .as_array()
        .filter(|values| (1..=12).contains(&values.len()))
        .ok_or("Pass 1 to 12 height_fractions.")?;
    values.iter().map(height_fraction).collect()
}

fn section_value(section: &body::Section) -> Value {
    json!({
        "height_m":section.y, "width_mm":section.width_mm, "depth_mm":section.depth_mm,
        "perimeter_mm":section.perimeter_mm, "outline_points":section.outline.len()
    })
}

fn section_profile(model: &Model, fractions: &[f32]) -> Result<Value, String> {
    let range = validate_section_mesh(model)?;
    let sections: Vec<_> = fractions
        .iter()
        .map(|&fraction| {
            let section = body::section_in_range(model, fraction, range);
            json!({
                "height_fraction": fraction,
                "section": section.as_ref().map(section_value)
            })
        })
        .collect();
    Ok(json!({
        "height_range_m": range,
        "sections": sections,
        "notes": "Heights follow scan Y. Each section gives the visible spans of the dominant contour. A null section means no usable contour at that height. A null perimeter means closure or contour quality was insufficient. Verify dimensions on the physical subject."
    }))
}

fn preview(model: &Model) -> Result<Value, String> {
    let (min, max) = bounds(model).ok_or("The mesh is empty.")?;
    if min.abs().max_element().max(max.abs().max_element()) > 10_000.0 {
        return Err("Mesh coordinates are outside the range supported for previews.".into());
    }
    let aspect = 4.0 / 3.0;
    let center = (min + max) * 0.5;
    let extent = max - min;
    let scale = 1.6 / extent.length().max(0.02);
    let transform = Mat4::from_scale(Vec3::new(scale / aspect, scale, -scale))
        * Mat4::from_rotation_x(-0.15)
        * Mat4::from_rotation_y(0.35)
        * Mat4::from_translation(-center);
    let image = render::image(model, transform, aspect)?;
    Ok(json!({"content":[{"type":"image","data":STANDARD.encode(image),"mimeType":"image/png"}]}))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fusion::Vertex;

    fn server(root: &Path) -> Server {
        Server {
            root: root.into(),
            phase: Phase::New,
            capture_enabled: false,
        }
    }

    fn request(id: u32, method: &str, params: Value) -> Value {
        json!({"jsonrpc":"2.0","id":id,"method":method,"params":params})
    }

    #[test]
    fn profile_reports_missing_slices_and_preserves_requested_order() {
        let mesh = Model {
            vertices: [[0., 0., 0.], [1., 0., 0.], [0., 1., 1.], [0., 2., 0.]]
                .map(|position| Vertex {
                    position,
                    color: [255; 4],
                })
                .to_vec(),
            indices: vec![0, 1, 2],
        };
        let rows = section_profile(&mesh, &[0.75, 0.25]).unwrap();
        assert_eq!(rows["height_range_m"], json!([0., 2.]));
        assert_eq!(
            rows["sections"][0],
            json!({"height_fraction":0.75,"section":null})
        );
        let observed = &rows["sections"][1]["section"];
        assert_eq!(observed, &section(&mesh, &json!({"height_m":0.5})).unwrap());
        assert!(observed["width_mm"].as_f64().unwrap() > 0.);
        assert!(observed["perimeter_mm"].is_null());
    }

    #[test]
    fn profile_rejects_unbounded_or_invalid_height_lists() {
        for list in [
            json!([]),
            json!([1.1]),
            json!(["0.5"]),
            json!(vec![0.5; 13]),
        ] {
            assert!(profile_fractions(&json!({"height_fractions": list})).is_err());
        }
    }

    #[test]
    fn negotiates_and_exchanges_newline_delimited_messages() {
        let stage = Scratch::new(&std::env::temp_dir()).unwrap();
        let mut server = server(&stage.0);
        let messages = [
            request(1, "tools/list", json!({})),
            request(
                2,
                "initialize",
                json!({"protocolVersion":VERSION,"capabilities":{},"clientInfo":{"name":"tests","version":"1"}}),
            ),
            json!({"jsonrpc":"2.0","method":"notifications/initialized"}),
            request(3, "tools/list", json!({})),
            request(4, "resources/list", json!({})),
            request(5, "prompts/list", json!({})),
            request(6, "ping", json!({})),
            request(7, "unknown", json!({})),
        ];
        let mut input = String::new();
        for message in messages {
            input.push_str(&message.to_string());
            input.push('\n');
        }
        input.push_str("invalid json\n[]\n");
        let mut output = Vec::new();
        server.run(input.as_bytes(), &mut output).unwrap();
        let replies: Vec<Value> = std::str::from_utf8(&output)
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        assert_eq!(replies.len(), 9);
        assert!(replies[0]["error"]["code"].is_number());
        assert_eq!(replies[1]["result"]["protocolVersion"], VERSION);
        assert_eq!(replies[2]["id"], 3);
        assert!(replies[2]["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .all(|tool| tool["name"] != "capture_scan"));
        assert_eq!(replies[3]["result"]["resources"], json!([]));
        assert_eq!(replies[4]["result"]["prompts"][0]["name"], "review_scan");
        assert_eq!(replies[5]["result"], json!({}));
        assert_eq!(replies[6]["error"]["code"], -32601);
        assert_eq!(replies[7]["error"]["code"], -32700);
        assert_eq!(replies[8]["error"]["code"], -32600);
    }

    #[test]
    fn scans_can_be_measured_and_exported_to_a_fresh_file() {
        let stage = Scratch::new(&std::env::temp_dir()).unwrap();
        let mut server = server(&stage.0);
        server.phase = Phase::Ready;
        let model = Model {
            vertices: [[0.0, 0.0, 0.0], [0.75, 1.0, 0.0], [0.0, 0.0, 1.0]]
                .map(|position| Vertex {
                    position,
                    color: [5, 10, 20, 255],
                })
                .to_vec(),
            indices: vec![0, 1, 2],
        };
        export::save(&stage.0.join("model.ply"), &model).unwrap();
        let summary = server
            .request(
                "resources/read",
                &json!({"uri":"kinectic://scans/model.ply"}),
            )
            .unwrap();
        let data: Value =
            serde_json::from_str(summary["contents"][0]["text"].as_str().unwrap()).unwrap();
        assert_eq!(data["triangles"], 1);
        let measured = server
            .call(
                "measure_distance",
                &json!({"scan":"model.ply","vertex_a":0,"vertex_b":1}),
            )
            .unwrap();
        assert_eq!(measured["structuredContent"]["distance_mm"], 1250.0);
        let args = json!({"scan":"model.ply","output":"fresh.stl"});
        server.call("export_scan", &args).unwrap();
        assert!(stage.0.join("fresh.stl").is_file());
        assert!(server.call("export_scan", &args).is_err());
        assert!(server
            .call(
                "export_scan",
                &json!({"scan":"model.ply","output":"../escape.stl"})
            )
            .is_err());
        assert!(server
            .call(
                "capture_scan",
                &json!({"output":"capture.ply","preset":"room"})
            )
            .is_err());
    }

    #[test]
    fn protects_names_and_applies_pagination() {
        for name in [
            "",
            "..",
            "../x.ply",
            "a/b.ply",
            "a\\b.ply",
            "C:foo.ply",
            "NUL.ply",
            "LPT1.ply",
            "foo.ply.",
            "NUL .ply",
            "foo.ply ",
            "foo%20bar.ply",
        ] {
            assert!(filename(name, &["ply"]).is_err(), "{name}");
        }
        assert!(filename("Room filtered.ply", &["ply"]).is_ok());
        assert!(filename("multi-part_012.PLY", &["ply"]).is_ok());
        let items: Vec<_> = (0..=MAX_RESULTS).map(|i| format!("{i}.ply")).collect();
        let first_page = page(&Value::Null, "scans", items.clone(), Value::String).unwrap();
        let final_page = page(
            &json!({"cursor":first_page["nextCursor"]}),
            "scans",
            items,
            Value::String,
        )
        .unwrap();
        assert_eq!(final_page["scans"].as_array().unwrap().len(), 1);
        assert!(final_page.get("nextCursor").is_none());
    }

    #[cfg(unix)]
    #[test]
    fn excludes_symlinks_from_input_and_output() {
        let workspace = Scratch::new(&std::env::temp_dir()).unwrap();
        let root = Scratch::new(&workspace.0).unwrap();
        let server = server(&root.0);
        let target = workspace.0.join("outside.ply");
        fs::write(&target, "outside").unwrap();
        std::os::unix::fs::symlink(&target, root.0.join("linked.ply")).unwrap();
        assert!(server.source("linked.ply").is_err());
        assert!(server.destination("linked.ply", &["ply"]).is_err());
        assert!(server.files().unwrap().is_empty());
        assert_eq!(fs::read_to_string(target).unwrap(), "outside");
    }
}

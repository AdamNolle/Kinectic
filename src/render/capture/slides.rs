use super::{egui, encode_at, glow, Arc, Mutex, Renderer, Scene};
use crate::{
    fusion::Model,
    render::{bounds, room, Orbit},
};
use glam::{Mat4, Vec3};
use std::{
    fmt::Write,
    fs, io,
    path::{Path, PathBuf},
};

const SIZE: [i32; 2] = [1920, 1080];
const HOLD_MS: u32 = 5000;

struct View {
    label: &'static str,
    mat: Mat4,
    clip_y: f32,
    material: i32,
}

fn views(model: &Model, rect: egui::Rect) -> Vec<View> {
    let bounds = bounds(model);
    let extent = bounds[1] - bounds[0];
    let room = (extent.x * extent.z >= 3. && extent.y >= 1.2 && extent.x.min(extent.z) >= 0.8)
        || room::surrounds_sensor(model);
    let yaw = if room { Orbit::room_angle(bounds) } else { 0. };
    let orbit = |yaw, pitch, framed, clip_y, material, label| {
        let mut orbit = Orbit {
            yaw,
            pitch,
            ..Orbit::default()
        };
        orbit.follow(framed, rect.aspect_ratio(), true);
        View {
            label,
            mat: orbit.transform(rect),
            clip_y,
            material,
        }
    };
    let mut result = vec![
        orbit(
            yaw,
            0.06,
            bounds,
            f32::MAX,
            0,
            if room { "Room overview" } else { "Front view" },
        ),
        orbit(yaw - 0.56, 0.24, bounds, f32::MAX, 5, "Three-quarter view"),
        orbit(yaw + 0.48, 0.14, bounds, f32::MAX, 1, "Clay surface"),
    ];
    if room {
        let height = room::cut_height(bounds);
        let mut cut_bounds = bounds;
        cut_bounds[1].y = height;
        result.push(orbit(yaw, 1.0, cut_bounds, height, 5, "Horizontal cutaway"));
        let inside = room::Interior::framed(model).transform(rect);
        if has_sensor_view(model, inside) {
            result.push(View {
                label: "From the scanner",
                mat: inside,
                clip_y: f32::MAX,
                material: 0,
            });
        }
    }
    result
}

fn has_sensor_view(model: &Model, projection: Mat4) -> bool {
    model
        .vertices
        .iter()
        .step_by((model.vertices.len() / 12000).max(1))
        .filter(|vertex| {
            let clip = projection * Vec3::from(vertex.position).extend(1.);
            clip.w > 0. && clip.truncate().abs().max_element() < clip.w
        })
        .take(3)
        .count()
        == 3
}

struct Slide {
    file: String,
    mesh: String,
    view: &'static str,
}

fn render(
    graphics: &glow::Context,
    renderer: &mut Renderer,
    stage: &Path,
    sources: &[PathBuf],
) -> Result<Vec<Slide>, String> {
    let rect =
        egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(SIZE[0] as f32, SIZE[1] as f32));
    let mut slides = Vec::new();
    for (index, source) in sources.iter().enumerate() {
        let model = crate::export::load(source)
            .map_err(|error| format!("Read {}. {error}", source.display()))?;
        if model.indices.is_empty() || model.vertices.is_empty() {
            return Err(format!("{} has no renderable triangles.", source.display()));
        }
        let mesh = source
            .file_name()
            .ok_or("Choose a mesh file for each slideshow input.")?
            .to_string_lossy()
            .into_owned();
        let mut model = model;
        let folder = source.with_extension("ply.photos");
        let mut sources = if folder.symlink_metadata().is_ok_and(|m| m.is_dir()) {
            Some(crate::photo_set::load(&model, &folder, 1)?)
        } else {
            None
        };
        if let Some(m) = crate::level::estimate(&model) {
            let r = glam::Quat::from_rotation_arc(m.up, Vec3::Y);
            crate::upright::rotate(&mut model, r);
            if let Some(p) = &mut sources {
                crate::upright::rotate_photos(p, r);
            }
        }
        let sources = sources.map(Arc::new);
        let model = Arc::new(model);
        for view in views(&model, rect) {
            let file = format!("{:04}.png", slides.len() + 1);
            let scene = Scene {
                model: Arc::clone(&model),
                sources: sources.clone(),
                shaded: None,
                id: index as u64,
                clip_y: view.clip_y,
                clip_up: Vec3::Y,
                overlay: false,
                detail: false,
                photo: None,
                gaps: None,
                mat: view.mat,
                mode: view.material,
                range: [0.7, 4.0],
                rect,
            };
            let pixels = unsafe { scene.capture_pixels_at(graphics, renderer, SIZE) }?;
            crate::export::save_png(&stage.join(&file), &encode_at(&pixels, SIZE)?)?;
            slides.push(Slide {
                file,
                mesh: mesh.clone(),
                view: view.label,
            });
        }
    }
    Ok(slides)
}

fn write_show(graphics: &glow::Context, dest: &Path, sources: &[PathBuf]) -> Result<(), String> {
    let parent = dest
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let stage = tempfile::Builder::new()
        .prefix(".slideshow-")
        .tempdir_in(parent)
        .map_err(|error| format!("Create slideshow staging directory. {error}"))?;
    let slides = unsafe {
        let mut renderer = Renderer::new(graphics)?;
        let result = render(graphics, &mut renderer, stage.path(), sources);
        renderer.destroy(graphics);
        result?
    };
    let entries: Vec<_> = slides
        .iter()
        .map(
            |slide| serde_json::json!({"file": slide.file, "mesh": slide.mesh, "view": slide.view}),
        )
        .collect();
    let manifest = serde_json::to_vec_pretty(&serde_json::json!({
        "width": SIZE[0], "height": SIZE[1], "hold_ms": HOLD_MS, "slides": entries,
    }))
    .map_err(|error| error.to_string())?;
    fs::write(stage.path().join("manifest.json"), manifest)
        .and_then(|()| fs::write(stage.path().join("index.html"), html(&slides)))
        .map_err(|error| format!("Write slideshow metadata. {error}"))?;
    crate::cad::publish_new_directory(stage.path(), dest)
        .map_err(|error| format!("Publish slideshow directory. {error}"))?;
    println!("Saved {} views to {}", slides.len(), dest.display());
    Ok(())
}

pub fn slideshow(dest: &Path, sources: &[String]) -> Result<(), String> {
    if sources.is_empty() || sources.len() > 100 {
        return Err("Choose 1–100 PLY meshes.".into());
    }
    match fs::symlink_metadata(dest) {
        Ok(_) => return Err("Slideshow output already exists. Choose a new directory.".into()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(format!("Check slideshow destination. {error}")),
    }
    let sources: Vec<_> = sources.iter().map(PathBuf::from).collect();
    for source in &sources {
        if !source.is_file()
            || !source
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("ply"))
        {
            return Err(format!(
                "Choose an existing PLY mesh for {}.",
                source.display()
            ));
        }
    }

    struct Finished;
    impl eframe::App for Finished {
        fn update(&mut self, ctx: &egui::Context, _: &mut eframe::Frame) {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
    }
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_visible(false)
            .with_inner_size([32., 32.]),
        ..Default::default()
    };
    let status = Arc::new(Mutex::new(Err("OpenGL did not initialize.".to_owned())));
    let result = Arc::clone(&status);
    eframe::run_native(
        "Kinectic slideshow export",
        options,
        Box::new(move |context| {
            let graphics = context.gl.as_ref().ok_or("OpenGL required")?;
            *result.lock().unwrap() = write_show(graphics, dest, &sources);
            Ok(Box::new(Finished))
        }),
    )
    .map_err(|error| error.to_string())?;
    let finished = status.lock().unwrap().clone();
    finished
}

fn escaped(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}

fn html(slides: &[Slide]) -> String {
    let mut page = String::from(
        r#"<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>Kinectic scan slideshow</title>
<style>
  :root { color-scheme: dark; font-family: system-ui, sans-serif; background: #121218; color: #f4eefb; }
  * { box-sizing: border-box; }
  body { margin: 0; min-height: 100vh; min-height: 100dvh; display: grid; grid-template-rows: 1fr auto; }
  main { display: grid; min-height: 0; place-items: center; }
  figure { display: grid; justify-items: center; gap: .35rem; margin: 0; padding: 1.25rem 1rem .85rem; width: 100%; }
  figure[hidden] { display: none; }
  img { max-width: 100%; max-height: 77vh; width: auto; height: auto; object-fit: contain; }
  figcaption { text-align: center; overflow-wrap: anywhere; }
  figcaption span { display: block; color: #b6a6c9; font-size: .86rem; margin-top: .2rem; }
  nav { display: flex; justify-content: center; flex-wrap: wrap; align-items: center; gap: .5rem; padding: .9rem 1rem; border-top: 1px solid #3c3046; }
  button { font: inherit; background: #251d31; color: inherit; border: 1px solid #544164; border-radius: .45rem; padding: .5rem .75rem; cursor: pointer; }
  button:hover { background: #39264d; }
  button:focus-visible { outline: 2px solid #c29af9; outline-offset: 3px; }
  output { padding-inline: .55rem; font-variant-numeric: tabular-nums; }
</style>
</head>
<body>
<main aria-label="Scan views">
"#,
    );
    for (index, slide) in slides.iter().enumerate() {
        let hidden = if index == 0 { "" } else { " hidden" };
        let load = if index == 0 { "eager" } else { "lazy" };
        let _ = writeln!(
            page,
            r#"<figure{hidden}><img src="{}" alt="{}" loading="{load}"><figcaption>{}<span>{}</span></figcaption></figure>"#,
            escaped(&slide.file),
            escaped(slide.view),
            escaped(&slide.mesh),
            escaped(slide.view),
        );
    }
    let _ = write!(
        page,
        r#"</main>
<nav aria-label="Slideshow controls">
<button type="button" id="previous">Previous</button>
<button type="button" id="toggle">Pause</button>
<button type="button" id="next">Next</button>
<button type="button" id="full">Fullscreen</button>
<output id="counter"></output>
</nav>
<script>
const slides = [...document.querySelectorAll('figure')];
const button = id => document.getElementById(id);
let active = 0;
let playing = !matchMedia('(prefers-reduced-motion: reduce)').matches;
let timer;
function schedule() {{
  clearTimeout(timer);
  if (playing) timer = setTimeout(() => show(active + 1), {HOLD_MS});
  button('toggle').textContent = playing ? 'Pause' : 'Play';
}}
function show(index) {{
  slides[active].hidden = true;
  active = (index + slides.length) % slides.length;
  slides[active].hidden = false;
  button('counter').textContent = `${{active + 1}} / ${{slides.length}}`;
  schedule();
}}
function toggle() {{ playing = !playing; schedule(); }}
async function fullscreen() {{
  try {{
    if (document.fullscreenElement) await document.exitFullscreen();
    else await document.documentElement.requestFullscreen();
  }} catch {{}}
}}
button('previous').onclick = () => show(active - 1);
button('next').onclick = () => show(active + 1);
button('toggle').onclick = toggle;
button('full').onclick = fullscreen;
button('full').hidden = !document.fullscreenEnabled;
document.addEventListener('keydown', event => {{
  if (event.ctrlKey || event.altKey || event.metaKey || event.repeat) return;
  switch (event.key) {{
    case 'ArrowLeft': show(active - 1); break;
    case 'ArrowRight': show(active + 1); break;
    case 'Home': show(0); break;
    case 'End': show(slides.length - 1); break;
    case ' ': if (event.target?.tagName === 'BUTTON') return; toggle(); break;
    case 'f': case 'F': fullscreen(); break;
    default: return;
  }}
  event.preventDefault();
}});
document.addEventListener('fullscreenchange', () => {{
  button('full').textContent = document.fullscreenElement ? 'Exit fullscreen' : 'Fullscreen';
}});
show(0);
</script>
</body>
</html>
"#
    );
    page
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fusion::Vertex;

    fn room_model() -> Model {
        Model {
            vertices: [
                [-0.65, -1.2, -2.4],
                [1.75, -1.2, -2.4],
                [1., 1.3, -1.],
                [-0.65, 0., -0.55],
            ]
            .map(|position| Vertex {
                position,
                color: [0; 4],
            })
            .to_vec(),
            indices: vec![0, 1, 2, 0, 2, 3],
        }
    }

    #[test]
    fn room_cutaway_and_interior_follow_measured_surfaces_in_either_direction() {
        let rect = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1920., 1080.));
        let mut model = room_model();
        let room = views(&model, rect);
        let cut = room
            .iter()
            .find(|view| view.label == "Horizontal cutaway")
            .unwrap();
        assert!(cut.clip_y > -1.2 && cut.clip_y < 1.3);
        assert!(room.iter().any(|view| view.label == "From the scanner"));
        for vertex in &mut model.vertices {
            vertex.position[2] *= -1.;
        }
        let away = views(&model, rect);
        assert!(away.iter().any(|view| view.label == "Horizontal cutaway"));
        assert!(away.iter().any(|view| view.label == "From the scanner"));
    }

    #[test]
    fn html_has_sortable_local_files_and_escapes_mesh_names() {
        let page = html(&[Slide {
            file: "0001.png".into(),
            mesh: r#"<test> & "name".ply"#.into(),
            view: "Front view",
        }]);
        assert!(page.contains(r#"src="0001.png""#));
        assert!(page.contains("&lt;test&gt; &amp; &quot;name&quot;.ply"));
        assert!(!page.contains("http:") && !page.contains("https:"));
        assert!(page.contains("requestFullscreen") && page.contains("ArrowRight"));
    }
}

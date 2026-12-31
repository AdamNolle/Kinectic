use super::{egui, glow, Arc, Renderer, Samples, Scene, HEIGHT, WIDTH};
use crate::render::{bounds, Orbit};
use glam::{Mat4, Vec3};
use std::{path::Path, sync::Mutex};

fn render(
    gl: &glow::Context,
    mesh: &Path,
    recording: &Path,
    section: usize,
    output: &Path,
) -> Result<(), String> {
    let model = Arc::new(crate::export::load(mesh).map_err(|e| e.to_string())?);
    let photos = Arc::new(crate::photo_set::load(&model, recording, section)?);
    let best = photos
        .first()
        .ok_or("No HD view matches the visible mesh.")?;
    let rect = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(WIDTH as f32, HEIGHT as f32));
    let mut orbit = Orbit::default();
    orbit.fit_scan(bounds(&model), rect.aspect_ratio());
    let f = &best.observation;
    let pose = Mat4::look_to_rh(best.position.into(), best.forward.into(), best.up.into());
    let camera =
        Mat4::perspective_rh_gl(2. * (180. / f.fy).atan(), rect.aspect_ratio(), 0.04, 60.) * pose;
    let parent = output
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let dir = tempfile::tempdir_in(parent).map_err(|e| e.to_string())?;
    let mut renderer = unsafe { Renderer::new(gl)? };
    let result = (|| {
        for (name, mat) in [("Overview", orbit.transform(rect)), ("Detail", camera)] {
            for projected in [false, true] {
                let scene = Scene {
                    model: model.clone(),
                    sources: projected.then(|| Arc::clone(&photos)),
                    shaded: None,
                    id: 1,
                    clip_y: f32::MAX,
                    clip_up: Vec3::Y,
                    overlay: false,
                    detail: true,
                    photo: None,
                    gaps: None,
                    mat,
                    mode: 0,
                    range: [0.7, 4.0],
                    rect,
                };
                let bytes = unsafe { scene.capture_pixels(gl, &mut renderer) }?;
                let layer = if projected { "HD" } else { "vertex" };
                crate::export::save_png(
                    &dir.path().join(format!("{name}-{layer}.png")),
                    &Samples::Native(bytes).png()?,
                )?;
            }
        }
        Ok::<_, String>(())
    })();
    unsafe {
        renderer.destroy(gl);
    }
    result?;
    let filename = mesh.file_name().ok_or("Expected mesh filename.")?;
    let copy = dir.path().join(filename);
    crate::export::save_new(&copy, &model).map_err(|e| e.to_string())?;
    crate::photo_set::save(&copy.with_extension("ply.photos"), &photos)?;
    crate::cad::publish_new_directory(dir.path(), output).map_err(|e| e.to_string())?;
    println!(
        "Projected {} registered HD views onto {} triangles. Selected frame IDs {:?}.",
        photos.len(),
        model.indices.len() / 3,
        photos.iter().map(|p| p.frame).collect::<Vec<_>>()
    );
    Ok(())
}

pub fn photographic(
    mesh: &Path,
    recording: &Path,
    section: usize,
    output: &Path,
) -> Result<(), String> {
    if section == 0 || output.exists() {
        return Err("Choose a section starting at 1 and an unused output folder.".into());
    }
    let status = Arc::new(Mutex::new(Err("OpenGL did not initialize.".to_owned())));
    let result = Arc::clone(&status);
    struct Done;
    impl eframe::App for Done {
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
    eframe::run_native(
        "Kinectic HD projection",
        options,
        Box::new(move |ctx| {
            let gl = ctx.gl.as_ref().ok_or("OpenGL required")?;
            *result.lock().unwrap() = render(gl, mesh, recording, section, output);
            Ok(Box::new(Done))
        }),
    )
    .map_err(|e| e.to_string())?;
    let outcome = status.lock().unwrap().clone();
    outcome
}

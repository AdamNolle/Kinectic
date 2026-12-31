use super::{Samples, Scene, State, Target};
use crate::{
    dlss::{jitter, Frames, COUNT, HEIGHT as H, WIDTH as W},
    render::{Orbit, Renderer},
};
use eframe::{
    egui,
    glow::{self, HasContext},
};
use glam::{Mat4, Vec3};
use std::{
    path::Path,
    sync::{Arc, Mutex},
};

impl Scene {
    pub(super) unsafe fn temporal_frames(
        &self,
        gl: &glow::Context,
        renderer: &mut Renderer,
        reference: Option<&Path>,
    ) -> Result<Frames, String> {
        let _state = State::for_capture(gl);
        let _target = Target::new(gl, 1, true, [W as i32, H as i32])?;
        let scale = (W as f32 / self.rect.width()).min(H as f32 / self.rect.height());
        let w = ((self.rect.width() * scale).round() as i32).clamp(1, W as i32);
        let h = ((self.rect.height() * scale).round() as i32).clamp(1, H as i32);
        let x = (W as i32 - w) / 2;
        let y = (H as i32 - h) / 2;
        let mut samples = Frames::new();
        let mut fixed = self.clone();
        // Same camera and surface throughout. Only the sample origin varies,
        // so the motion vectors excluding jitter are zero at every pixel.
        for index in 0..COUNT + usize::from(reference.is_some()) {
            let [dx, dy] = if index == COUNT {
                [0., 0.]
            } else {
                jitter(index)
            };
            fixed.mat =
                Mat4::from_translation(Vec3::new(2. * dx / w as f32, -2. * dy / h as f32, 0.))
                    * self.mat;
            gl.disable(glow::SCISSOR_TEST);
            gl.clear_buffer_f32_slice(glow::COLOR, 0, &[18. / 255., 18. / 255., 24. / 255., 1.]);
            gl.clear_buffer_f32_slice(glow::DEPTH, 0, &[1.]);
            gl.viewport(x, y, w, h);
            gl.scissor(x, y, w, h);
            gl.enable(glow::SCISSOR_TEST);
            fixed.paint(gl, renderer, (2.4 * scale).clamp(1., 12.));
            gl.disable(glow::SCISSOR_TEST);
            let mut baseline = Vec::new();
            let pixel = index * W * H;
            let rgb = if index == COUNT {
                baseline.resize(W * H * 3, 0u8);
                &mut baseline[..]
            } else {
                &mut samples.rgb[3 * pixel..3 * (pixel + W * H)]
            };
            gl.read_pixels(
                0,
                0,
                W as i32,
                H as i32,
                glow::RGB,
                glow::UNSIGNED_BYTE,
                glow::PixelPackData::Slice(Some(rgb)),
            );
            super::flip_rows(rgb, 3 * W);
            if let Some(path) = reference.filter(|_| index == COUNT) {
                crate::photos::write_png(
                    path,
                    [W, H],
                    png::ColorType::Rgb,
                    png::BitDepth::Eight,
                    rgb,
                )?;
            } else {
                let d = &mut samples.depth[pixel..pixel + W * H];
                gl.read_pixels(
                    0,
                    0,
                    W as i32,
                    H as i32,
                    glow::DEPTH_COMPONENT,
                    glow::FLOAT,
                    glow::PixelPackData::Slice(Some(bytemuck::cast_slice_mut(d))),
                );
                super::flip_rows(d, W);
            }
            let error = gl.get_error();
            if error != glow::NO_ERROR {
                return Err(format!("Could not sample render view (0x{error:x})."));
            }
        }
        Ok(samples)
    }
}

fn run(gl: &glow::Context, source: &Path, folder: &Path) -> Result<(), String> {
    let model = crate::export::load(source).map_err(|e| e.to_string())?;
    if model.indices.is_empty() {
        return Err("Choose a PLY with triangles.".into());
    }
    let bounds = model.vertices.iter().fold(
        [Vec3::splat(f32::INFINITY), Vec3::splat(f32::NEG_INFINITY)],
        |[a, b], v| {
            let p = Vec3::from(v.position);
            [a.min(p), b.max(p)]
        },
    );
    let rect = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(W as f32, H as f32));
    let mut orbit = Orbit::default();
    orbit.fit_scan(bounds, rect.aspect_ratio());
    let scene = Scene {
        model: Arc::new(model),
        id: 1,
        clip_y: f32::MAX,
        overlay: false,
        detail: true,
        photo: None,
        gaps: None,
        mat: orbit.transform(rect),
        mode: 5,
        range: [0.7, 4.0],
        rect,
    };
    std::fs::create_dir(folder).map_err(|e| format!("Choose a new output directory. {e}"))?;
    let (native, frames) = unsafe {
        let mut renderer = Renderer::new(gl)?;
        let native = scene.capture_pixels(gl, &mut renderer);
        let frames = scene.temporal_frames(gl, &mut renderer, Some(&folder.join("input.png")));
        renderer.destroy(gl);
        (native?, frames?)
    };
    crate::export::save_png(&folder.join("native.png"), &Samples::Native(native).png()?)?;
    let start = std::time::Instant::now();
    let result = Samples::Dlss(frames).png()?;
    crate::export::save_png(&folder.join("dlss.png"), &result)?;
    println!(
        "DLSS worker and PNG {:.2} s. Compared {} triangles at the same camera pose.",
        start.elapsed().as_secs_f32(),
        scene.model.indices.len() / 3
    );
    Ok(())
}

pub fn compare(source: &Path, folder: &Path) -> Result<(), String> {
    if !crate::dlss::installed() {
        return Err("The optional DLSS bridge is missing.".into());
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
    let result = Arc::new(Mutex::new(Err("OpenGL did not initialize.".to_owned())));
    let status = result.clone();
    eframe::run_native(
        "Kinectic render comparison",
        options,
        Box::new(move |cc| {
            let gl = cc.gl.as_ref().ok_or("OpenGL required")?;
            *status.lock().unwrap() = run(gl, source, folder);
            Ok(Box::new(Finished))
        }),
    )
    .map_err(|e| e.to_string())?;
    let finished = result.lock().unwrap().clone();
    finished
}

#[cfg(test)]
mod tests {
    #[test]
    fn top_down_rows_round_trip() {
        let mut p = [1, 2, 3, 4, 5, 6];
        super::super::flip_rows(&mut p, 2);
        assert_eq!(p, [5, 6, 3, 4, 1, 2]);
        super::super::flip_rows(&mut p, 2);
        assert_eq!(p, [1, 2, 3, 4, 5, 6]);
    }
}

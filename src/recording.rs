//! Load one original recording image at a time, independent of mesh resolution.
use eframe::egui::*;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, TryRecvError};

#[derive(Clone, Copy, PartialEq)]
enum Layer {
    Color,
    Aligned,
    Depth,
}

type ImageResult = Result<(ColorImage, Option<Vec<u16>>), String>;

fn decode(folder: &Path, layer: Layer) -> ImageResult {
    if !folder.symlink_metadata().is_ok_and(|m| m.is_dir()) {
        return Err("Expected a recording view directory.".into());
    }
    let name = match layer {
        Layer::Color => "view-01.png",
        Layer::Aligned => "aligned-01.png",
        Layer::Depth => "depth-01.png",
    };
    let file = crate::replay::regular_file(&folder.join(name), 8 * 1024 * 1024)?;
    let mut decoder = png::Decoder::new(std::io::BufReader::new(file));
    decoder.set_limits(png::Limits {
        bytes: 8 * 1024 * 1024,
    });
    let mut reader = decoder.read_info().map_err(|e| e.to_string())?;
    let info = reader.info();
    let dims = [info.width as usize, info.height as usize];
    let format = (info.color_type, info.bit_depth);
    let depth = layer == Layer::Depth;
    if !(dims == [640, 480]
        || (layer == Layer::Color && dims == [crate::hires::WIDTH, crate::hires::HEIGHT]))
        || info.animation_control.is_some()
        || format
            != if depth {
                (png::ColorType::Grayscale, png::BitDepth::Sixteen)
            } else {
                (png::ColorType::Rgb, png::BitDepth::Eight)
            }
    {
        return Err("Unexpected recording image format.".into());
    }
    let mut bytes = vec![0; reader.output_buffer_size()];
    reader.next_frame(&mut bytes).map_err(|e| e.to_string())?;
    reader.finish().map_err(|e| e.to_string())?;
    if !depth {
        return Ok((ColorImage::from_rgb(dims, &bytes), None));
    }
    let mm: Vec<_> = bytes
        .as_chunks::<2>()
        .0
        .iter()
        .map(|&b| u16::from_be_bytes(b))
        .collect();
    let pixels = mm
        .iter()
        .map(|&d| {
            if d == 0 {
                Color32::from_rgb(55, 25, 103)
            } else {
                let intensity = 250. - 210. * ((f32::from(d) - 500.) / 3500.).clamp(0., 1.);
                Color32::from_gray(intensity as u8)
            }
        })
        .collect();
    Ok((ColorImage::new(dims, pixels), Some(mm)))
}

pub struct Browser {
    project: Option<Receiver<Result<crate::photos::Photo, String>>>,
    views: Vec<PathBuf>,
    index: usize,
    layer: Layer,
    open: bool,
    loading: Option<Receiver<ImageResult>>,
    requested: Option<(usize, Layer)>,
    image: Option<TextureHandle>,
    depth: Option<Vec<u16>>,
    error: String,
    zoom: bool,
}
impl Browser {
    pub fn new(folder: &Path) -> Result<Self, String> {
        Ok(Self {
            project: None,
            views: crate::replay::view_directories(folder)?,
            index: 0,
            layer: Layer::Color,
            open: false,
            loading: None,
            requested: None,
            image: None,
            depth: None,
            error: String::new(),
            zoom: false,
        })
    }
    pub fn folder(&self) -> &Path {
        self.views[0]
            .parent()
            .expect("Recording views have a parent")
    }
    pub fn projected(&mut self, ui: &mut Ui) -> Option<Result<crate::photos::Photo, String>> {
        let rx = self.project.as_ref()?;
        match rx.try_recv() {
            Ok(photo) => {
                self.project = None;
                Some(photo)
            }
            Err(TryRecvError::Disconnected) => {
                self.project = None;
                Some(Err("Photo loading stopped.".into()))
            }
            Err(TryRecvError::Empty) => {
                ui.ctx()
                    .request_repaint_after(std::time::Duration::from_millis(60));
                None
            }
        }
    }
    pub fn panel(&mut self, ui: &mut Ui) {
        if ui
            .button(format!("Browse recording  ·  {} views", self.views.len()))
            .clicked()
        {
            self.open = true
        }
        if !self.open {
            return;
        }
        let mut open = true;
        Window::new("Recorded views")
            .open(&mut open)
            .default_size(vec2(814., 660.))
            .show(ui.ctx(), |ui| {
                ui.horizontal_wrapped(|ui| {
                    for (layer, label) in [
                        (Layer::Color, "Original color"),
                        (Layer::Aligned, "Aligned color"),
                        (Layer::Depth, "Depth"),
                    ] {
                        ui.selectable_value(&mut self.layer, layer, label);
                    }
                    ui.checkbox(&mut self.zoom, "Actual pixels");
                    if ui.add_enabled(self.project.is_none(),Button::new("Project on mesh")).on_hover_text("Use only with the matching mesh. Requires a recorded pose. This changes the view and PNG export only.").clicked(){
                        let folder=self.views[self.index].clone();
                        let (tx,rx)=mpsc::channel();
                        self.project=Some(rx);
                        let frame=self.index+1;
                        std::thread::spawn(move||{
                            let _=tx.send(crate::replay::photo(&folder,frame));
                        });
                    }
                });
                ui.horizontal(|ui| {
                    if ui
                        .add_enabled(self.index > 0, Button::new("Previous"))
                        .clicked()
                    {
                        self.index -= 1;
                    }
                    let n = self.views.len();
                    let mut view = self.index + 1;
                    ui.spacing_mut().slider_width = (ui.available_width() - 152.).max(72.);
                    ui.add(Slider::new(&mut view, 1..=n));
                    self.index = view - 1;
                    if ui
                        .add_enabled(self.index + 1 < n, Button::new("Next"))
                        .clicked()
                    {
                        self.index += 1;
                    }
                });
                let key = (self.index, self.layer);
                if let Some(rx) = &self.loading {
                    match rx.try_recv() {
                        Err(TryRecvError::Empty) => {
                            ui.spinner();
                            ui.ctx()
                                .request_repaint_after(std::time::Duration::from_millis(20));
                            return;
                        }
                        result => {
                            self.loading = None;
                            if self.requested == Some(key) {
                                match result.unwrap_or_else(|_| Err("Image loader stopped.".into()))
                                {
                                    Ok((pixels, mm)) => {
                                        self.depth = mm;
                                        self.image = Some(ui.ctx().load_texture(
                                            "recording-view",
                                            pixels,
                                            TextureOptions::LINEAR,
                                        ));
                                    }
                                    Err(e) => self.error = e,
                                }
                            }
                        }
                    }
                }
                if self.requested != Some(key) {
                    self.image = None;
                    self.depth = None;
                    self.error.clear();
                    let path = self.views[self.index].clone();
                    let ctx = ui.ctx().clone();
                    let (tx, rx) = mpsc::channel();
                    self.loading = Some(rx);
                    self.requested = Some(key);
                    std::thread::spawn(move || {
                        let _ = tx.send(decode(&path, key.1));
                        ctx.request_repaint();
                    });
                    ui.spinner();
                    return;
                }
                if let Some(img) = &self.image {
                    let dims = img.size_vec2();
                    let scale = if self.zoom {
                        1. / ui.ctx().pixels_per_point()
                    } else {
                        (ui.available_width() / dims.x)
                            .min((ui.available_height() - 36.).max(60.) / dims.y)
                    };
                    ui.label(if self.depth.is_some() {
                        "Hover for depth in mm. Purple means no reading."
                    } else {
                        "Original recording · Full background may be visible."
                    });
                    ScrollArea::both().show(ui, |ui| {
                        let response = ui.image((img.id(), dims * scale));
                        if let (Some(mm), Some(p)) = (&self.depth, response.hover_pos()) {
                            let px = (p - response.rect.min) / scale;
                            let z = mm[(px.y as usize).min(479) * 640 + (px.x as usize).min(639)];
                            response.on_hover_text_at_pointer(if z == 0 {
                                "No depth".into()
                            } else {
                                format!("{z} mm")
                            });
                        }
                    });
                } else {
                    ui.label(&self.error);
                }
            });
        self.open = open;
    }
}

#[cfg(test)]
#[test]
fn reads_the_original_depth_sample_for_inspection() {
    let dir = tempfile::tempdir().unwrap();
    let mut mm = vec![0u8; 640 * 480 * 2];
    mm[..2].copy_from_slice(&1579u16.to_be_bytes());
    let mut encoder = png::Encoder::new(
        std::fs::File::create(dir.path().join("depth-01.png")).unwrap(),
        640,
        480,
    );
    encoder.set_depth(png::BitDepth::Sixteen);
    encoder.set_color(png::ColorType::Grayscale);
    encoder
        .write_header()
        .unwrap()
        .write_image_data(&mm)
        .unwrap();
    let (_, z) = decode(dir.path(), Layer::Depth).unwrap();
    assert_eq!(&z.unwrap()[..2], &[1579, 0]);
    assert!(decode(dir.path(), Layer::Color).is_err());
}

use crate::{export, fusion::Model, pixels::*};
use eframe::egui::*;
use glam::{Mat3, Vec3};
use std::{
    cmp::Reverse,
    collections::{BinaryHeap, HashMap},
    path::{Path, PathBuf},
    sync::mpsc::{self, Receiver, TryRecvError},
    time::SystemTime,
};

const GRID_GAP: f32 = 14.;
const THUMB_SIZE: [usize; 2] = [320, 200];
const CACHE_LIMIT: usize = 32;
const ENTRY_LIMIT: usize = 512;
const PREVIEW_FILE_LIMIT: u64 = 40 * 1024 * 1024;

pub fn sessions() -> PathBuf {
    PathBuf::from(
        std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" }).unwrap_or_default(),
    )
    .join("Kinectic Sessions")
}

#[derive(Eq, Ord, PartialEq, PartialOrd)]
struct Entry {
    modified: SystemTime,
    path: PathBuf,
    size: u64,
}

enum Task {
    Discover,
    Preview(PathBuf),
    Open(PathBuf),
}

enum Output {
    Entries(Vec<Entry>, usize),
    Preview(Option<ColorImage>),
    Model(Result<Model, String>),
}

struct Job {
    task: Task,
    epoch: u64,
    result: Receiver<Output>,
}

struct Cached {
    texture: Option<TextureHandle>,
    used: u64,
}

#[derive(Default)]
pub struct Library {
    entries: Vec<Entry>,
    total: usize,
    previews: HashMap<PathBuf, Cached>,
    job: Option<Job>,
    open: Option<PathBuf>,
    discover: bool,
    epoch: u64,
    frame: u64,
    message: String,
    pub visible: bool,
}

impl Library {
    pub fn refresh(&mut self) {
        self.epoch = self.epoch.wrapping_add(1);
        self.entries.clear();
        self.previews.clear();
        self.total = 0;
        self.open = None;
        self.discover = true;
        self.visible = true;
        self.message.clear();
    }

    fn close(&mut self) {
        self.visible = false;
        self.epoch = self.epoch.wrapping_add(1);
        self.open = None;
        self.previews.clear();
    }

    fn start(&mut self, ctx: &Context, task: Task) {
        let repaint = ctx.clone();
        let (send, result) = mpsc::channel();
        let work = match &task {
            Task::Discover => Task::Discover,
            Task::Preview(path) => Task::Preview(path.clone()),
            Task::Open(path) => Task::Open(path.clone()),
        };
        std::thread::spawn(move || {
            let output = match work {
                Task::Discover => {
                    let (entries, total) = recent_entries();
                    Output::Entries(entries, total)
                }
                Task::Preview(path) => {
                    let image = std::fs::metadata(&path)
                        .ok()
                        .filter(|meta| meta.is_file() && meta.len() <= PREVIEW_FILE_LIMIT)
                        .and_then(|_| export::load(&path).ok())
                        .filter(|model| !model.vertices.is_empty())
                        .map(|model| thumbnail(&model));
                    Output::Preview(image)
                }
                Task::Open(path) => Output::Model(export::load(&path).map_err(|e| e.to_string())),
            };
            let _ = send.send(output);
            repaint.request_repaint();
        });
        self.job = Some(Job {
            task,
            epoch: self.epoch,
            result,
        });
    }

    fn poll(&mut self, ctx: &Context) -> Option<(PathBuf, Model)> {
        let job = self.job.as_ref()?;
        let result = match job.result.try_recv() {
            Ok(result) => Some(result),
            Err(TryRecvError::Empty) => return None,
            Err(TryRecvError::Disconnected) => None,
        };
        let job = self.job.take()?;
        if job.epoch != self.epoch {
            return None;
        }
        match (job.task, result) {
            (Task::Discover, Some(Output::Entries(entries, total))) => {
                self.entries = entries;
                self.total = total;
            }
            (Task::Preview(path), result) => {
                let image = match result {
                    Some(Output::Preview(image)) => image,
                    _ => None,
                };
                if self.previews.len() >= CACHE_LIMIT {
                    if let Some(oldest) = self
                        .previews
                        .iter()
                        .min_by_key(|(_, item)| item.used)
                        .map(|(path, _)| path.clone())
                    {
                        self.previews.remove(&oldest);
                    }
                }
                self.previews.insert(
                    path,
                    Cached {
                        texture: image.map(|image| {
                            ctx.load_texture("scan preview", image, TextureOptions::LINEAR)
                        }),
                        used: self.frame,
                    },
                );
            }
            (Task::Open(path), Some(Output::Model(Ok(model)))) if !model.vertices.is_empty() => {
                self.close();
                return Some((path, model));
            }
            (Task::Open(_), Some(Output::Model(Err(error)))) => {
                self.open = None;
                self.message = format!("Could not open scan. {error}");
            }
            (Task::Open(_), Some(Output::Model(Ok(_)))) => {
                self.open = None;
                self.message = "This mesh is empty.".into();
            }
            _ => {
                self.open = None;
                self.message = "The library loader stopped. Try Refresh.".into();
            }
        }
        None
    }

    pub fn show(&mut self, ctx: &Context) -> Option<(PathBuf, Model)> {
        if !self.visible {
            // Drain a finished abandoned job even if the library stays closed.
            self.poll(ctx);
            return None;
        }
        if let Some(result) = self.poll(ctx) {
            return Some(result);
        }
        if self.job.is_some() {
            ctx.request_repaint_after(std::time::Duration::from_millis(120));
        }
        self.frame = self.frame.wrapping_add(1);

        let viewport = ctx.screen_rect();
        let width = (viewport.width() - 48.).clamp(290., 1056.);
        let height = (viewport.height() - 54.).clamp(265., 730.);
        let mut close = ctx.input(|input| input.key_pressed(Key::Escape));
        let mut refresh = false;
        let mut requested = None;
        let mut preview = None;

        Window::new("Scan library")
            .id(Id::new("scan-library"))
            .title_bar(false)
            .resizable(false)
            .fixed_size(vec2(width, height))
            .anchor(Align2::CENTER_CENTER, Vec2::ZERO)
            .frame(
                Frame::new()
                    .fill(PANEL)
                    .inner_margin(19)
                    .stroke(Stroke::new(1_f32, LINE))
                    .corner_radius(3.),
            )
            .show(ctx, |ui| {
                ui.spacing_mut().item_spacing = vec2(GRID_GAP, GRID_GAP);
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new("Scan library")
                            .size(if width < 390. { 23. } else { 30. })
                            .strong()
                            .color(PALE),
                    );
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        close |= ui.button("Close").clicked();
                        refresh = ui.button("Refresh").clicked();
                    });
                });
                ui.horizontal(|ui| {
                    let count = match self.total {
                        1 => "1 local scan".to_owned(),
                        n if n > self.entries.len() => {
                            format!("{} most recent of {n} local scans", self.entries.len())
                        }
                        n => format!("{n} local scans"),
                    };
                    ui.label(RichText::new(count).size(14.).color(MUTED));
                    if let Some(path) = &self.open {
                        ui.spinner();
                        ui.label(
                            RichText::new(format!("Opening {}…", scan_name(path)))
                                .size(14.)
                                .color(LILAC),
                        );
                    }
                });
                ui.separator();
                if !self.message.is_empty() {
                    ui.label(RichText::new(&self.message).color(LILAC));
                }

                if self.entries.is_empty() {
                    let loading = self.discover
                        || self.job.as_ref().is_some_and(|job| {
                            job.epoch == self.epoch && matches!(&job.task, Task::Discover)
                        });
                    empty_gallery(ui, loading);
                    return;
                }

                let grid_width = ui.available_width() - 14.;
                let columns = ((grid_width + GRID_GAP) / 245.).floor().clamp(1., 3.) as usize;
                let column_width = (grid_width - GRID_GAP * (columns - 1) as f32) / columns as f32;
                let card_height =
                    (column_width - 22.) * THUMB_SIZE[1] as f32 / THUMB_SIZE[0] as f32 + 80.;
                ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .show_rows(
                        ui,
                        card_height,
                        self.entries.len().div_ceil(columns),
                        |ui, rows| {
                            for row in rows {
                                ui.horizontal(|ui| {
                                    let entries =
                                        self.entries.iter().skip(row * columns).take(columns);
                                    for entry in entries {
                                        let image = self.previews.get_mut(&entry.path);
                                        let deferred = entry.size > PREVIEW_FILE_LIMIT;
                                        if image.is_none() && preview.is_none() && !deferred {
                                            preview = Some(entry.path.clone());
                                        }
                                        let unavailable = deferred
                                            || image
                                                .as_ref()
                                                .is_some_and(|item| item.texture.is_none());
                                        let texture = image.and_then(|item| {
                                            item.used = self.frame;
                                            item.texture.as_ref()
                                        });
                                        if scan_card(
                                            ui,
                                            entry,
                                            vec2(column_width, card_height),
                                            texture,
                                            unavailable,
                                            self.open.is_none(),
                                        ) {
                                            requested = Some(entry.path.clone());
                                        }
                                    }
                                });
                            }
                        },
                    );
            });
        if close {
            self.close();
            return None;
        }
        if refresh {
            self.refresh();
            ctx.request_repaint();
            return None;
        }
        if let Some(path) = requested {
            self.open = Some(path);
            self.message.clear();
        }
        if self.job.is_none() {
            if self.discover {
                self.discover = false;
                self.start(ctx, Task::Discover);
            } else if let Some(path) = &self.open {
                self.start(ctx, Task::Open(path.clone()));
            } else if let Some(path) = preview {
                self.start(ctx, Task::Preview(path));
            }
        }
        None
    }
}

fn recent_entries() -> (Vec<Entry>, usize) {
    let mut newest = BinaryHeap::new();
    let mut total = 0;
    let roots = [sessions(), crate::ui::scan_dir()];
    for (index, root) in roots.iter().enumerate() {
        if index > 0 && root == &roots[0] {
            continue;
        }
        let Ok(items) = std::fs::read_dir(root) else {
            continue;
        };
        for file in items.flatten() {
            let path = file.path();
            if !path
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("ply"))
            {
                continue;
            }
            let Ok(meta) = file.metadata() else { continue };
            if !meta.is_file() {
                continue;
            }
            total += 1;
            newest.push(Reverse(Entry {
                modified: meta.modified().unwrap_or(SystemTime::UNIX_EPOCH),
                path,
                size: meta.len(),
            }));
            if newest.len() > ENTRY_LIMIT {
                newest.pop();
            }
        }
    }
    (
        newest
            .into_sorted_vec()
            .into_iter()
            .map(|Reverse(entry)| entry)
            .collect(),
        total,
    )
}

fn scan_name(path: &Path) -> std::borrow::Cow<'_, str> {
    path.file_stem().unwrap_or_default().to_string_lossy()
}

fn scan_metadata(entry: &Entry) -> String {
    let size = if entry.size < 1_000_000 {
        format!("{} KB", entry.size.div_ceil(1000))
    } else {
        format!("{:.1} MB", entry.size as f64 / 1_000_000.)
    };
    if entry.modified == SystemTime::UNIX_EPOCH {
        return size;
    }
    let days = entry.modified.elapsed().unwrap_or_default().as_secs() / 86_400;
    let updated = match days {
        0 => "Past 24 hours".to_owned(),
        1 => "1 day ago".to_owned(),
        n => format!("{n} days ago"),
    };
    format!("{updated}  ·  {size}")
}

fn empty_gallery(ui: &mut Ui, loading: bool) {
    Frame::new()
        .fill(INK)
        .stroke(Stroke::new(1_f32, LINE))
        .inner_margin(24)
        .show(ui, |ui| {
            ui.set_min_width((ui.available_width() - 50.).max(0.));
            ui.set_min_height(145.);
            ui.vertical_centered(|ui| {
                ui.add_space(24.);
                if loading {
                    ui.spinner();
                    ui.label(RichText::new("Finding local scans…").color(MUTED));
                } else {
                    ui.label(
                        RichText::new("No saved scans")
                            .color(PALE)
                            .size(23.)
                            .strong(),
                    );
                    ui.label(
                        RichText::new(
                            "Save a PLY in Kinectic Sessions or Kinectic Scans to see it here.",
                        )
                        .color(MUTED),
                    );
                }
            });
        });
}

fn scan_card(
    ui: &mut Ui,
    entry: &Entry,
    size: Vec2,
    texture: Option<&TextureHandle>,
    unavailable: bool,
    enabled: bool,
) -> bool {
    ui.allocate_ui_with_layout(size, Layout::top_down(Align::Min), |ui| {
        Frame::new()
            .fill(Color32::from_rgb(29, 27, 34))
            .stroke(Stroke::new(1_f32, LINE))
            .inner_margin(10)
            .corner_radius(2.)
            .show(ui, |ui| {
                ui.set_width(size.x - 22.);
                ui.spacing_mut().item_spacing = vec2(8., 6.);
                let preview_size = vec2(size.x - 22., size.y - 80.);
                let (rect, _) = ui.allocate_exact_size(preview_size, Sense::hover());
                if let Some(handle) = texture {
                    crate::pixels::texture(ui.painter(), rect, handle);
                } else {
                    ui.painter().rect_filled(rect, 0, INK);
                    ui.painter().text(
                        rect.center(),
                        Align2::CENTER_CENTER,
                        if unavailable {
                            "Preview unavailable"
                        } else {
                            "Preparing preview…"
                        },
                        FontId::proportional(13.),
                        MUTED,
                    );
                }
                ui.add(
                    Label::new(
                        RichText::new(scan_name(&entry.path))
                            .size(17.)
                            .strong()
                            .color(PALE),
                    )
                    .truncate(),
                )
                .on_hover_text(entry.path.display().to_string());
                ui.horizontal(|ui| {
                    ui.add_sized(
                        vec2((ui.available_width() - 67.).max(1.), 25.),
                        Label::new(RichText::new(scan_metadata(entry)).size(12.).color(MUTED))
                            .truncate(),
                    );
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.add_enabled(
                            enabled,
                            Button::new(RichText::new("Open").color(PALE).strong())
                                .fill(ROYAL)
                                .min_size(vec2(56., 25.)),
                        )
                        .clicked()
                    })
                    .inner
                })
                .inner
            })
            .inner
    })
    .inner
}

fn thumbnail(model: &Model) -> ColorImage {
    let [width, height] = THUMB_SIZE;
    let mut pixels = Vec::with_capacity(width * height);
    for y in 0..height {
        for x in 0..width {
            let p = vec2(
                x as f32 / width as f32 - 0.44,
                y as f32 / height as f32 - 0.54,
            );
            let glow = (1. - p.length_sq() * 2.8).max(0.);
            pixels.push(Color32::from_rgb(
                (13. + 13. * glow) as u8,
                (12. + 8. * glow) as u8,
                (17. + 18. * glow) as u8,
            ));
        }
    }
    let rotation = Mat3::from_rotation_x(0.10) * Mat3::from_rotation_y(-0.17);
    let vertices: Vec<_> = model
        .vertices
        .iter()
        .map(|v| rotation * Vec3::from(v.position))
        .collect();
    let (min, max) = vertices.iter().fold(
        (Vec3::splat(f32::INFINITY), Vec3::splat(f32::NEG_INFINITY)),
        |(min, max), &p| (min.min(p), max.max(p)),
    );
    let dims = max - min;
    let center = min + dims * 0.5;
    let span = (dims.x / width as f32)
        .max(dims.y / height as f32)
        .max(1e-7);
    if !center.is_finite() || !span.is_finite() {
        return ColorImage::new(THUMB_SIZE, pixels);
    }
    let scale = 0.86 / span;
    let projected: Vec<_> = vertices
        .into_iter()
        .map(|v| {
            let q = v - center;
            Vec3::new(
                width as f32 * 0.5 + scale * q.x,
                height as f32 * 0.5 - scale * q.y,
                q.z * scale,
            )
        })
        .collect();
    let mut depth = vec![f32::NEG_INFINITY; width * height];
    let mut budget = 28_000_000_usize;
    let light = Vec3::new(-0.42, -0.55, 0.72).normalize();
    for face in model.indices.as_chunks::<3>().0 {
        let ids = [face[0] as usize, face[1] as usize, face[2] as usize];
        let [a, b, c] = ids.map(|i| projected[i]);
        let ab = b - a;
        let ac = c - a;
        let cross = ab.cross(ac);
        if cross.z.abs() <= 0.001 {
            continue;
        }
        let min = a.min(b).min(c);
        let max = a.max(b).max(c);
        let x0 = min.x.floor().max(0.) as usize;
        let x1 = (max.x.ceil() as usize).min(width - 1);
        let y0 = min.y.floor().max(0.) as usize;
        let y1 = (max.y.ceil() as usize).min(height - 1);
        if x0 > x1 || y0 > y1 {
            continue;
        }
        let box_area = (x1 - x0 + 1) * (y1 - y0 + 1);
        if box_area > budget {
            break;
        }
        budget -= box_area;
        let normal = cross.normalize() * cross.z.signum();
        let shade = 0.60 + 0.45 * normal.dot(light).max(0.);
        let [ca, cb, cc] = ids.map(|i| {
            let [r, g, b, _] = model.vertices[i].color;
            Vec3::new(f32::from(r), f32::from(g), f32::from(b))
        });
        let inv_area = cross.z.recip();
        for y in y0..=y1 {
            for x in x0..=x1 {
                let px = x as f32 + 0.5 - a.x;
                let py = y as f32 + 0.5 - a.y;
                let u = (px * ac.y - py * ac.x) * inv_area;
                let v = (ab.x * py - ab.y * px) * inv_area;
                if u < 0. || v < 0. || u + v > 1. {
                    continue;
                }
                let z = a.z + u * ab.z + v * ac.z;
                let i = y * width + x;
                if z > depth[i] {
                    depth[i] = z;
                    let rgb = ((ca + (cb - ca) * u + (cc - ca) * v) * shade)
                        .clamp(Vec3::ZERO, Vec3::splat(255.));
                    pixels[i] = Color32::from_rgb(rgb.x as u8, rgb.y as u8, rgb.z as u8);
                }
            }
        }
    }
    // Keep point-only scans legible and fill subpixel gaps in dense meshes.
    for (point, vertex) in projected.iter().zip(&model.vertices) {
        let (x, y) = (point.x as usize, point.y as usize);
        if x < width && y < height {
            let i = y * width + x;
            if point.z > depth[i] + 0.2 {
                depth[i] = point.z;
                pixels[i] = Color32::from_rgb(vertex.color[0], vertex.color[1], vertex.color[2]);
            }
        }
    }
    ColorImage::new(THUMB_SIZE, pixels)
}

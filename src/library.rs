use crate::{export, pixels::*};
use eframe::egui::*;
use std::{
    path::PathBuf,
    sync::mpsc::{self, Receiver},
    time::SystemTime,
};

pub fn sessions() -> PathBuf {
    PathBuf::from(
        std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" }).unwrap_or_default(),
    )
    .join("Kinectic Sessions")
}
struct Entry {
    path: PathBuf,
    modified: SystemTime,
    size: u64,
}
#[derive(Default)]
pub struct Library {
    entries: Vec<Entry>,
    pending: Option<Receiver<Result<crate::fusion::Model, String>>>,
    selected: Option<PathBuf>,
    message: String,
    pub visible: bool,
}
impl Library {
    pub fn refresh(&mut self) {
        self.entries.clear();
        for root in [sessions(), crate::ui::scan_dir()] {
            if let Ok(items) = std::fs::read_dir(root) {
                for file in items.flatten() {
                    let path = file.path();
                    if !path
                        .extension()
                        .is_some_and(|e| e.eq_ignore_ascii_case("ply"))
                    {
                        continue;
                    }
                    if let Ok(meta) = file.metadata() {
                        if meta.is_file() {
                            self.entries.push(Entry {
                                path,
                                modified: meta.modified().unwrap_or(SystemTime::UNIX_EPOCH),
                                size: meta.len(),
                            });
                        }
                    }
                }
            }
        }
        self.entries.sort_by_key(|e| std::cmp::Reverse(e.modified));
        self.entries.dedup_by(|l, r| l.path == r.path);
        self.visible = true;
        self.message.clear();
    }
    pub fn show(&mut self, ctx: &Context) -> Option<(PathBuf, crate::fusion::Model)> {
        if !self.visible {
            return None;
        }
        let mut opened = None;
        if let Some(rx) = &self.pending {
            ctx.request_repaint_after(std::time::Duration::from_millis(50));
            if let Ok(result) = rx.try_recv() {
                self.pending = None;
                match result {
                    Ok(model) if !model.vertices.is_empty() => {
                        opened = Some((self.selected.take()?, model));
                        self.visible = false;
                    }
                    Ok(_) => self.message = "This mesh is empty.".into(),
                    Err(e) => self.message = e,
                }
            }
        }
        if opened.is_some() {
            return opened;
        }
        let mut open = true;
        Window::new("Scan library")
            .open(&mut open)
            .collapsible(false)
            .default_width(480.)
            .resizable(false)
            .anchor(Align2::CENTER_CENTER, Vec2::ZERO)
            .show(ctx, |ui| {
                ui.set_width(480.);
                ui.label(RichText::new("LOCAL SCANS").font(pixel(18.)).color(LILAC));
                ui.label("Kinectic Sessions  /  Kinectic Scans");
                ui.separator();
                if self.entries.is_empty() {
                    ui.label("Save a PLY in either folder to see it here.");
                }
                ScrollArea::vertical().max_height(346.).show(ui, |ui| {
                    for e in &self.entries {
                        let name = e.path.file_stem().unwrap_or_default().to_string_lossy();
                        ui.horizontal(|ui| {
                            let response = ui.add_enabled(
                                self.pending.is_none(),
                                Button::new(RichText::new(format!(">  {name}")).monospace())
                                    .truncate()
                                    .min_size(vec2(362., 38.)),
                            );
                            if response
                                .on_hover_text(e.path.display().to_string())
                                .clicked()
                            {
                                self.selected = Some(e.path.clone());
                                let path = e.path.clone();
                                let (tx, rx) = mpsc::channel();
                                self.pending = Some(rx);
                                std::thread::spawn(move || {
                                    let _ = tx.send(export::load(&path).map_err(|e| e.to_string()));
                                });
                            }
                            ui.label(
                                RichText::new(format!("{:.1} MB", e.size as f64 / 1_000_000.))
                                    .color(MUTED),
                            );
                        });
                    }
                });
                if self.pending.is_some() {
                    ui.spinner();
                    ui.label("Loading geometry…");
                }
                if !self.message.is_empty() {
                    ui.label(&self.message);
                }
            });
        if !open {
            self.visible = false;
            self.pending = None;
        }
        None
    }
}

use super::*;
use crate::photos::Photo;
use std::collections::VecDeque;
use std::path::Path;

#[derive(Default)]
pub(super) struct Layer {
    sections: VecDeque<(usize, Vec<Photo>)>,
    photos: Option<Arc<Vec<Photo>>>,
    task: Option<Receiver<Result<Vec<Photo>, String>>>,
    pub enabled: bool,
    last_live: usize,
    pub(super) section: usize,
}

fn section(path: Option<&Path>) -> usize {
    path.and_then(Path::file_stem)
        .and_then(|s| s.to_str())
        .and_then(|name| name.strip_prefix("Room-"))
        .and_then(|s| s.parse().ok())
        .filter(|&n| n > 0)
        .unwrap_or(1)
}
impl Layer {
    pub fn retain_section(&mut self, number: usize, photos: &[Photo]) {
        if photos.is_empty() {
            return;
        }
        let n = photos.len().min(8);
        let selected = (0..n)
            .map(|i| photos[i * (photos.len() - 1) / (n - 1).max(1)].clone())
            .collect();
        if self.sections.len() >= 6 {
            self.sections.pop_front();
        }
        self.sections.push_back((number, selected));
    }
    pub fn refresh_live(&mut self, photos: &[Photo], accepted: usize) {
        if !self.enabled || accepted < self.last_live + 25 {
            return;
        }
        self.last_live = accepted;
        let mut chosen: Vec<Photo> = Vec::with_capacity(3);
        for p in photos.iter().rev() {
            if p.observation.color_uv.len() != 640 * 480
                || crate::photos::hd_height(p.pixels.len()).is_none()
            {
                continue;
            }
            if chosen.iter().any(|q| {
                q.pixels.len() != p.pixels.len()
                    || (Vec3::from(p.forward).dot(Vec3::from(q.forward)) > 0.94
                        && Vec3::from(p.position).distance_squared(Vec3::from(q.position)) < 0.14)
            }) {
                continue;
            }
            chosen.push(p.clone());
            if chosen.len() == 3 {
                break;
            }
        }
        if chosen.len() >= 2 {
            self.photos = Some(Arc::new(chosen));
        }
    }
    pub fn reset_live(&mut self, enabled: bool) {
        self.enabled = enabled;
        self.last_live = 0;
        self.photos = None;
    }
    pub fn ready(&self) -> bool {
        self.photos.is_some()
    }
    pub fn active(&self) -> Option<Arc<Vec<Photo>>> {
        self.photos.clone().filter(|_| self.enabled)
    }
    fn start(
        &mut self,
        model: Arc<Model>,
        folder: Option<PathBuf>,
        source: Vec<Photo>,
        number: usize,
    ) {
        let (tx, rx) = mpsc::channel();
        self.task = Some(rx);
        std::thread::spawn(move || {
            let result = if let Some(path) = folder {
                crate::photo_set::load(&model, &path, number)
            } else {
                Ok(crate::photo_set::choose(&model, &source))
            };
            let _ = tx.send(result);
        });
    }
}

impl App {
    pub(super) fn prepare_photos(&mut self) {
        self.photos.photos = None;
        self.photos.task = None;
        self.photos.enabled = true;
        self.photos.section = section(self.path.as_deref());
        let companion = self
            .path
            .as_ref()
            .map(|p| p.with_extension("ply.photos"))
            .filter(|p| p.symlink_metadata().is_ok_and(|m| m.is_dir()));
        if self.originals.is_empty()
            && self.scan_set.len() > 1
            && self
                .path
                .as_ref()
                .and_then(|p| p.file_stem())
                .is_some_and(|s| s.to_string_lossy().starts_with("Room-"))
        {
            if let Some((_, photos)) = self
                .photos
                .sections
                .iter()
                .find(|(i, _)| *i == self.photos.section)
            {
                self.originals.clone_from(photos);
            }
        }
        if companion.is_some()
            || self
                .originals
                .iter()
                .any(|p| crate::photos::hd_height(p.pixels.len()).is_some())
        {
            self.photos
                .start(self.model.clone(), companion, self.originals.clone(), 1);
        }
    }

    pub(super) fn poll_photos(&mut self, ctx: &Context) {
        let Some(worker) = &self.photos.task else {
            return;
        };
        match worker.try_recv() {
            Ok(result) => {
                self.photos.task = None;
                match result {
                    Ok(p) if !p.is_empty() => {
                        if self.originals.is_empty() {
                            self.originals.clone_from(&p);
                        }
                        self.photos.photos = Some(Arc::new(p));
                        self.photos.enabled = true;
                    }
                    Ok(_) => {}
                    Err(e) => self.notice = e,
                }
            }
            Err(mpsc::TryRecvError::Empty) => ctx.request_repaint_after(Duration::from_millis(60)),
            Err(mpsc::TryRecvError::Disconnected) => {
                self.photos.task = None;
                self.notice = "HD photo selection stopped.".into();
            }
        }
    }
    pub(super) fn photo_switch(&mut self, ui: &mut Ui) {
        if let Some(photos) = &self.photos.photos {
            if ui
                .checkbox(
                    &mut self.photos.enabled,
                    format!("HD texture  ·  {} photos", photos.len()),
                )
                .changed()
                && self.photos.enabled
            {
                self.material = 0;
                self.recent = None;
            }
        }
        if self.photos.task.is_some() {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label("Matching HD photos…");
            });
        }
    }
    pub(super) fn photo_controls(&mut self, ui: &mut Ui) {
        self.photo_switch(ui);
        if self.photos.ready() {
            detail_toggle(ui, &mut self.enhance_detail);
            note(ui,"Color and Studio use the closest supported photos. Unseen surfaces keep their mesh colors.");
            rule(ui);
        }
        if let Some(browser) = &self.source_views {
            ui.horizontal(|ui| {
                ui.label("Recording section");
                ui.add(DragValue::new(&mut self.photos.section).range(1..=9999));
            });
            if self.photo_scale == 1.
                && self.photos.task.is_none()
                && action(ui, "Match HD photos to mesh", false)
            {
                self.photos.start(
                    self.model.clone(),
                    Some(browser.folder().to_owned()),
                    Vec::new(),
                    self.photos.section,
                );
                self.material = 0;
                self.recent = None;
                ui.ctx().request_repaint();
            }
        }
    }
    pub(super) fn save_photo_project(&mut self) {
        let Some(photos) = self.photos.photos.clone() else {
            return;
        };
        let root = scan_dir();
        let stem = if self.settings.body {
            "HD body"
        } else {
            "HD scan"
        };
        let Some(path) = rfd::FileDialog::new()
            .set_directory(&root)
            .set_title("Save a new PLY and a private photo folder")
            .set_file_name(saving::suggested_name(&root, stem, "ply"))
            .add_filter("PLY", &["ply"])
            .save_file()
        else {
            return;
        };
        let path = path.with_extension("ply");
        let model = self.model.clone();
        let r = self.display_rotation();
        let (tx, rx) = mpsc::channel();
        self.writing = Some(rx);
        self.saving_project = Some((self.generation, path.clone()));
        self.notice = "Saving mesh and HD views…".into();
        std::thread::spawn(move || {
            let work = || -> Result<String, String> {
                let folder = path.with_extension("ply.photos");
                if folder.exists() || path.exists() {
                    return Err("Choose a new PLY filename for the photo project.".into());
                }
                let mut photos = photos.as_ref().clone();
                crate::upright::rotate_photos(&mut photos, r);
                crate::export::save_new(&path, &crate::upright::oriented(&model, r))
                    .map_err(|e| e.to_string())?;
                if let Err(e) = crate::photo_set::save(&folder, &photos) {
                    return Ok(format!(
                        "Saved {}. HD photos failed to save. {e} Try Export again with a new name.",
                        path.display()
                    ));
                }
                Ok(format!("Saved {} and its HD photo folder.", path.display()))
            };
            let _ = tx.send(work());
        });
    }
}

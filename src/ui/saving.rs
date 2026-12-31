use super::*;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

pub(super) fn suggested_name(root: &Path, stem: &str, ext: &str) -> String {
    let first = format!("{stem}.{ext}");
    let path = root.join(&first);
    if path.exists() || (ext == "ply" && path.with_extension("ply.photos").exists()) {
        format!("{stem}-{}.{ext}", timestamp())
    } else {
        first
    }
}

fn timestamp() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis()
}

fn save_mesh(path: &Path, model: &Model, new: bool) -> Result<String, String> {
    if new {
        std::fs::create_dir_all(path.parent().ok_or("Missing save folder")?)
            .and_then(|_| export::save_new(path, model))
    } else {
        export::save(path, model)
    }
    .map_err(|e| {
        format!(
            "Could not save {}. {e} Try Save scan in another folder.",
            path.display()
        )
    })?;
    Ok(format!("Saved {}", path.display()))
}

impl App {
    pub(super) fn save_smoothed(&mut self) {
        use crate::smooth::Profile;
        let profile = [Profile::Object, Profile::Body, Profile::Room][self.smooth_profile];
        let stem = self
            .path
            .as_ref()
            .and_then(|p| p.file_stem()?.to_str())
            .unwrap_or("scan");
        let root = scan_dir();
        let Some(mut path) = rfd::FileDialog::new()
            .set_directory(&root)
            .set_file_name(suggested_name(&root, &format!("{stem}-smooth"), "ply"))
            .add_filter("Color mesh", &["ply"])
            .save_file()
        else {
            return;
        };
        if path.extension().is_none() {
            path.set_extension("ply");
        }
        let model = self.model.clone();
        let rotation = self.display_rotation();
        let (tx, rx) = mpsc::channel();
        self.writing = Some(rx);
        self.notice = "Smoothing a separate copy…".into();
        std::thread::spawn(move || {
            let copy = crate::upright::oriented(&model, rotation).into_owned();
            let _ = tx.send(crate::smooth::save(profile, copy, &path));
        });
    }

    pub(super) fn save_person(&mut self) {
        let path = crate::library::sessions().join(format!("Body-{}.ply", timestamp()));
        self.write_mesh(path, true, true);
    }

    pub(super) fn save(&mut self, ext: &str) {
        if self.writing.is_some() {
            return;
        }
        let root = scan_dir();
        let stem = if self.settings.body { "Body" } else { "scan" };
        let Some(mut path) = rfd::FileDialog::new()
            .set_directory(&root)
            .set_file_name(suggested_name(&root, stem, ext))
            .add_filter(ext, &[ext])
            .save_file()
        else {
            return;
        };
        if path.extension().is_none() {
            path.set_extension(ext);
        }
        if !path
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case(ext))
        {
            self.notice = format!("Choose a filename ending in .{ext}.");
            return;
        }
        if ext == "ply" && path.with_extension("ply.photos").exists() {
            self.notice = "This name already has HD photos. Choose a new filename to keep them paired with their mesh.".into();
            return;
        }
        self.write_mesh(path, ext == "ply", false);
    }

    fn write_mesh(&mut self, path: PathBuf, ply: bool, new: bool) {
        let rotation = self.display_rotation();
        let model = self.model.clone();
        let (tx, rx) = mpsc::channel();
        // Finishing a recorded scan can also be draining the RGB-D archive.
        let archive = self.writing.replace(rx);
        self.saving_project = ply.then(|| (self.generation, path.clone()));
        self.notice = "Saving mesh…".into();
        std::thread::spawn(move || {
            let mut result = save_mesh(&path, &crate::upright::oriented(&model, rotation), new);
            if let Some(archive) = archive {
                let message = match archive.recv() {
                    Ok(Ok(note) | Err(note)) => note,
                    Err(_) => "Recording stopped before the archive was complete.".into(),
                };
                let (Ok(note) | Err(note)) = &mut result;
                note.push('\n');
                note.push_str(&message);
            }
            let _ = tx.send(result);
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fusion::Vertex;

    #[test]
    fn body_autosave_round_trips_without_overwriting_an_existing_scan() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sessions/Body-42.ply");
        let mesh = Model {
            vertices: [[0., 0., -1.], [0.1, 0., -1.], [0., 0.2, -1.]]
                .map(|position| Vertex {
                    position,
                    color: [1, 2, 3, 255],
                })
                .to_vec(),
            indices: vec![0, 1, 2],
        };
        save_mesh(&path, &mesh, true).unwrap();
        let mut changed = mesh.clone();
        changed.vertices[0].position[0] = 1.;
        assert!(save_mesh(&path, &changed, true).is_err());
        let saved = export::load(&path).unwrap();
        assert_eq!(saved.indices, mesh.indices);
        assert_eq!(saved.vertices[0].position, mesh.vertices[0].position);
        assert_eq!(saved.vertices[2].color, mesh.vertices[2].color);
        assert!(!path.with_extension("ply.photos").exists());
    }

    #[test]
    fn new_projects_skip_occupied_mesh_and_photo_names() {
        let root = tempfile::tempdir().unwrap();
        let name = || suggested_name(root.path(), "Body", "ply");
        assert_eq!(name(), "Body.ply");
        std::fs::create_dir(root.path().join("Body.ply.photos")).unwrap();
        assert_ne!(name(), "Body.ply");
        std::fs::write(root.path().join("Body.ply"), b"existing").unwrap();
        assert_ne!(name(), "Body.ply");
    }
}

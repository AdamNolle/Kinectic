use super::*;
use std::process::Command;
impl App {
    pub(super) fn export_slides(&mut self) {
        let Some(root) = rfd::FileDialog::new()
            .set_title("Choose a folder for a new slideshow")
            .pick_folder()
        else {
            return;
        };
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis();
        let dest = root.join(format!("Kinectic slides-{stamp}"));
        let mut paths = self.scan_set.clone();
        let i = self.scan_index;
        let model = self.model.clone();
        let photos = self.photos.active();
        let (tx, rx) = mpsc::channel();
        self.writing = Some(rx);
        self.notice = "Rendering 2D views…".into();
        std::thread::spawn(move || {
            let work = || -> Result<String, String> {
                // Always render the current in-memory scale, including unsaved measurements.
                let tmp = tempfile::tempdir().map_err(|e| e.to_string())?;
                let current = tmp.path().join("Current scan.ply");
                export::save_new(&current, &model).map_err(|e| e.to_string())?;
                if let Some(photos) = photos {
                    crate::photo_set::save(&current.with_extension("ply.photos"), &photos)?;
                }
                if i < paths.len() {
                    paths[i] = current;
                } else {
                    paths.push(current);
                }
                let mut cmd = Command::new(std::env::current_exe().map_err(|e| e.to_string())?);
                #[cfg(windows)]
                {
                    use std::os::windows::process::CommandExt;
                    cmd.creation_flags(0x08000000);
                }
                let out = cmd
                    .arg("--slideshow")
                    .arg(&dest)
                    .args(paths)
                    .output()
                    .map_err(|e| e.to_string())?;
                let index = dest.join("index.html");
                if !out.status.success() || !index.is_file() {
                    return Err(format!(
                        "Slideshow failed. {}",
                        String::from_utf8_lossy(&out.stderr)
                            .lines()
                            .last()
                            .unwrap_or("Check disk space and OpenGL.")
                    ));
                }
                Ok(format!("Open {} to play your slideshow.", index.display()))
            };
            let _ = tx.send(work());
        });
    }
}

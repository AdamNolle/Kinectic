//! Keep independent coordinate systems when a pan breaks room tracking.
use crate::{
    capture::Settings,
    export,
    fusion::{Fusion, Model},
    Frame,
};
use std::{path::PathBuf, thread::JoinHandle};

type Saved = Result<Option<(usize, PathBuf)>, String>;
#[derive(Default)]
pub struct Room {
    pub folder: Option<PathBuf>,
    pub index: usize,
    pub saved: Vec<(usize, PathBuf)>,
    pub error: Option<String>,
    pending: Option<JoinHandle<Saved>>,
    failures: usize,
    last: Vec<u16>,
}
fn save(folder: PathBuf, number: usize, mesh: &Model) -> Result<Option<(usize, PathBuf)>, String> {
    if mesh.indices.is_empty() {
        return Ok(None);
    }
    let path = folder.join(format!("Room-{number:03}.ply"));
    export::save_new(&path, mesh)
        .map_err(|e| format!("Could not save room section {number}. {e}"))?;
    Ok(Some((mesh.indices.len(), path)))
}
impl Room {
    pub fn start(folder: Option<PathBuf>) -> Self {
        Self {
            folder,
            ..Default::default()
        }
    }
    pub fn tracked(&mut self) {
        self.failures = 0;
        self.last.clear();
    }
    fn collect(&mut self) {
        if let Some(job) = self.pending.take() {
            match job
                .join()
                .unwrap_or_else(|_| Err("Room mesh worker stopped.".into()))
            {
                Ok(Some(saved)) => self.saved.push(saved),
                Ok(None) => {}
                Err(e) => self.error = Some(e),
            }
        }
    }
    fn settled(&mut self, frame: &Frame, s: Settings) -> bool {
        self.failures += 1;
        let now: Vec<_> = frame.depth.iter().step_by(37).copied().collect();
        let mut valid = 0;
        let mut same = 0;
        for (&a, &b) in now.iter().zip(&self.last) {
            if (s.near..=s.far).contains(&a) {
                valid += 1;
                if (s.near..=s.far).contains(&b) && a.abs_diff(b) < 90 {
                    same += 1;
                }
            }
        }
        self.last = now;
        self.failures >= 4 && valid >= self.last.len() / 9 && same * 2 > valid
    }
    pub fn resume(&mut self, volume: &mut Fusion, frame: &Frame, s: Settings) -> bool {
        if self.folder.is_none()
            || !self.settled(frame, s)
            || self.pending.as_ref().is_some_and(|t| !t.is_finished())
        {
            return false;
        }
        self.collect();
        if self.error.is_some() {
            return false;
        }
        let mut next = Fusion::new(s.voxel);
        if next.integrate(frame, s.near, s.far).is_err() {
            return false;
        }
        let previous = std::mem::replace(volume, next);
        let folder = self.folder.clone().unwrap();
        self.index += 1;
        let number = self.index;
        self.pending = Some(std::thread::spawn(move || {
            save(folder, number, &previous.model())
        }));
        true
    }
    pub fn finish(&mut self, last: &mut Model) -> Vec<PathBuf> {
        if self.index == 0 {
            return vec![];
        }
        self.collect();
        if let Some(folder) = self.folder.clone() {
            match save(folder, self.index + 1, last) {
                Ok(Some(entry)) => self.saved.push(entry),
                Ok(None) => {}
                Err(e) => {
                    self.error = Some(e);
                    return vec![];
                }
            }
        }
        self.saved.sort_by_key(|v| std::cmp::Reverse(v.0));
        let paths: Vec<_> = self.saved.iter().map(|(_, p)| p.clone()).collect();
        if let Some(path) = paths.first() {
            match export::load(path) {
                Ok(m) => *last = m,
                Err(e) => {
                    self.error = Some(e.to_string());
                    return vec![];
                }
            }
        }
        paths
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn saves_both_sides_of_a_fast_pan_without_joining_them() {
        let temp = tempfile::tempdir().unwrap();
        let mut room = Room {
            folder: Some(temp.path().to_owned()),
            ..Default::default()
        };
        let s = crate::preset("room").unwrap();
        let mut volume = Fusion::new(s.voxel);
        let mut frame = Frame {
            depth: vec![1400; 160 * 120],
            rgb: vec![],
            color_uv: vec![],
            width: 160,
            height: 120,
            fx: 150.,
            fy: 150.,
            cx: 80.,
            cy: 60.,
        };
        volume.integrate(&frame, s.near, s.far).unwrap();
        for z in [2100, 2700, 1900, 2300] {
            frame.depth.fill(z);
            assert!(!room.resume(&mut volume, &frame, s));
        }
        assert!(room.resume(&mut volume, &frame, s));
        let mut m = volume.model();
        let paths = room.finish(&mut m);
        assert_eq!(paths.len(), 2);
        for (i, expected) in [(1, 1.4), (2, 2.3)] {
            let part = export::load(&temp.path().join(format!("Room-{i:03}.ply"))).unwrap();
            assert!(part
                .vertices
                .iter()
                .all(|v| (v.position[2] + expected).abs() < 0.02));
        }
    }
}

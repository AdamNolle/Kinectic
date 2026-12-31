use crate::{
    capture::{Camera, Mode},
    export, preset,
};
use std::{
    path::Path,
    thread,
    time::{Duration, Instant},
};

pub(crate) fn cue(end: bool) {
    #[cfg(windows)]
    {
        #[link(name = "kernel32")]
        extern "system" {
            fn Beep(freq: u32, millis: u32) -> i32;
        }
        thread::spawn(move || unsafe {
            Beep(if end { 650 } else { 940 }, 160);
            if end {
                Beep(500, 180);
            }
        });
    }
    #[cfg(not(windows))]
    {
        let _ = end;
        eprint!("\x07");
    }
}

pub fn record(profile: &str, seconds: u64, file: &Path, hd: bool) -> Result<(), String> {
    if !(2..=180).contains(&seconds) {
        return Err("Use a duration between 2 and 180 seconds.".into());
    }
    if file.exists()
        || !file
            .extension()
            .is_some_and(|v| v.eq_ignore_ascii_case("ply"))
    {
        return Err("Specify a new .ply path.".into());
    }
    let settings = preset(profile)?;
    let folder = file.with_extension("photos");
    if hd && folder.exists() {
        return Err("Choose a new location for the sweep photos.".into());
    }
    let mut views = Vec::new();
    let camera = Camera::start(settings, hd);
    let epoch = Instant::now();
    let mut started = None;
    let mut finishing = false;
    let mut last = 0;
    let mut span = 0.0_f32;
    let mut angle = 0.0_f32;
    let mut accepted = 0;
    loop {
        if let Some(error) = camera.error.lock().unwrap().take() {
            if accepted == 0 {
                return Err(error);
            }
            eprintln!("Camera disconnected. Saving partial mesh. {error}");
            finishing = true;
            camera
                .tx
                .send((Mode::Finish, settings))
                .map_err(|e| e.to_string())?;
        }
        if epoch.elapsed().as_secs() > seconds + 100 {
            return Err("Timed out building the mesh.".into());
        }
        if !finishing && started.is_some_and(|t: Instant| t.elapsed().as_secs() >= seconds) {
            cue(true);
            finishing = true;
            camera
                .tx
                .send((Mode::Finish, settings))
                .map_err(|e| e.to_string())?;
            println!("Capture ended. Building mesh.");
        }
        if hd {
            let matched = camera.matched.lock().unwrap().take();
            if let Some((_, photo)) = matched {
                photo.retain(&mut views);
            }
        }
        let event = camera.latest.lock().unwrap().take();
        let Some(u) = event else {
            thread::sleep(Duration::from_millis(4));
            continue;
        };
        match u.mode {
            Mode::Live if started.is_none() && epoch.elapsed().as_secs() >= 5 => {
                camera
                    .tx
                    .send((Mode::Fuse, settings))
                    .map_err(|e| e.to_string())?;
                started = Some(Instant::now());
                cue(false);
                println!("Begin slow sweep.");
            }
            Mode::Fuse => {
                accepted = u.good;
                span = span.max(glam::Vec3::from(u.position).length());
                angle = angle.max((-u.forward[2]).clamp(-1., 1.).acos().to_degrees());
                let elapsed = started.unwrap().elapsed().as_secs();
                if elapsed != last {
                    last = elapsed;
                    println!("{elapsed}s   {} tracked   {} rejected   max offset {span:.3} m    max turn {angle:.1} deg   {}",u.good,u.rejected,u.message);
                }
            }
            Mode::Review => {
                if hd {
                    if let Some((_, photo)) = camera.matched.lock().unwrap().take() {
                        photo.retain(&mut views);
                    }
                }
                drop(camera);
                let model = u.model.ok_or("No mesh received.")?;
                export::save_new(file, &model).map_err(|e| e.to_string())?;
                println!("{} vertices, {} triangles, {} tracked, {} rejected. Estimated max camera offset {span:.3} m, turn {angle:.1} degrees.",model.vertices.len(),model.indices.len()/3,u.good,u.rejected);
                if hd {
                    if views.is_empty() {
                        return Err("Mesh saved, but no matching photos arrived.".into());
                    }
                    crate::photos::save_all(&views, &folder)
                        .map_err(|e| format!("Mesh saved. Photo export failed. {e}"))?;
                    println!("Saved {} matched color and depth views.", views.len());
                }
                return Ok(());
            }
            Mode::Live if finishing => return Err("No usable surface tracked.".into()),
            _ => {}
        }
    }
}

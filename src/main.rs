#[cfg(any(windows, target_os = "linux"))]
mod bridge;
mod freenect;
mod fusion;
use std::sync::atomic::{AtomicBool, Ordering};

#[derive(Clone)]
pub struct Frame {
    pub color_uv: Vec<[u16; 2]>,
    pub width: usize,
    pub height: usize,
    pub depth: Vec<u16>,
    pub rgb: Vec<[u8; 3]>,
    pub fx: f32,
    pub fy: f32,
    pub cx: f32,
    pub cy: f32,
}
fn probe(hd: bool) -> Result<(), String> {
    let stop = AtomicBool::new(false);
    let mut count = 0;
    let mut valid = 0;
    let mut rgb = 0;
    let mut started = std::time::Instant::now();
    let receive = |f: Frame, photo: Vec<[u8; 3]>| {
        if count == 0 {
            println!("{} original color pixels", photo.len());
        }
        if count == 0 {
            println!(
                "{} x {}, fx={} fy={} cx={} cy={}",
                f.width, f.height, f.fx, f.fy, f.cx, f.cy
            );
            started = std::time::Instant::now();
        }
        count += 1;
        valid = f.depth.iter().filter(|&&d| d > 0).count();
        rgb = f.rgb.iter().filter(|&&c| c != [0; 3]).count();
        if count == 30 {
            stop.store(true, Ordering::Relaxed);
        }
    };
    if hd {
        freenect::stream_hd(&stop, receive)?
    } else {
        freenect::stream_photos(&stop, receive)?
    }
    println!("{count} frames in {:.2}s after first frame, {valid} valid depth samples and {rgb} nonblack RGB pixels in last frame",started.elapsed().as_secs_f32());
    if valid == 0 || rgb == 0 || count < 30 {
        Err("Incomplete RGB-D stream".into())
    } else {
        Ok(())
    }
}

mod archive;
mod body;
mod burst;
mod cad;
mod capture;
mod circuit;
mod coverage;
mod detail;
#[cfg(windows)]
mod dlss;
mod evidence;
mod export;
mod hires;
mod level;
mod library;
mod material;
mod mcp;
mod motion;
mod motor;
mod photo_set;
mod photos;
mod pixels;
mod predict;
mod recording;
mod registration;
mod render;
mod replay;
mod sections;
mod sensor_session;
#[cfg(test)]
mod sim_subjects;
mod smooth;
mod solo;
mod solo_fit;
mod studio;
mod sweep;
mod tilt_scan;
mod ui;
mod upright;
use capture::Settings;
use std::path::Path;

fn preset(name: &str) -> Result<Settings, String> {
    match name {
        "close" => Ok(Settings {
            crop: 100,
            near: 550,
            far: 1650,
            voxel: 3.,
            body: false,
            detail: true,
        }),
        "object" => Ok(Settings {
            crop: 70,
            near: 600,
            far: 1800,
            voxel: 4.,
            body: false,
            detail: false,
        }),
        "room" => Ok(Settings {
            crop: 100,
            near: 700,
            far: 4000,
            voxel: 12.,
            body: false,
            detail: false,
        }),
        "body" => Ok(Settings {
            crop: 100,
            near: 600,
            far: 3400,
            voxel: 6.,
            body: true,
            detail: false,
        }),
        _ => Err("Choose close, object, room or body.".into()),
    }
}
pub fn scan_once(path: &Path, preset_name: &str) -> Result<String, String> {
    capture_file(path, preset_name, false)
}
fn capture_file(path: &Path, preset_name: &str, hd: bool) -> Result<String, String> {
    capture_with_settings(path, preset(preset_name)?, hd)
}
fn capture_with_settings(path: &Path, s: Settings, hd: bool) -> Result<String, String> {
    if path.exists() {
        return Err("Choose a new file for the scan.".into());
    }
    let mut photos = Vec::new();
    let stop = AtomicBool::new(false);
    let mut frames = Vec::new();
    let mut attempts = 0;
    let mut error = String::new();
    let receive = |mut f: Frame, raw: Vec<[u8; 3]>| {
        attempts += 1;
        if attempts <= 6 {
            return;
        }
        match if s.detail {
            Ok(())
        } else {
            capture::process(&mut f, s)
        } {
            Ok(()) => {
                if hd {
                    photos::Photo {
                        frame: frames.len() + 1,
                        observation: std::sync::Arc::new(f.clone()),
                        up: [0., 1., 0.],
                        position: [0.; 3],
                        forward: [0., 0., -1.],
                        pixels: std::sync::Arc::new(raw),
                    }
                    .retain(&mut photos)
                }
                frames.push(f);
            }
            Err(e) => {
                frames.clear();
                photos.clear();
                error = e;
            }
        }
        if frames.len() == s.samples() || attempts > 100 {
            stop.store(true, Ordering::Relaxed)
        }
    };
    if hd {
        freenect::stream_hd(&stop, receive)?
    } else {
        freenect::stream_photos(&stop, receive)?
    }
    if frames.len() != s.samples() {
        return Err(error);
    }
    let model = capture::still(&frames, s)?;
    if model.indices.is_empty() {
        return Err("No stable surface in range.".into());
    }
    export::save_new(path, &model).map_err(|e| e.to_string())?;
    if hd {
        let folder = path.with_extension("photos");
        photos::save_all(&photos, &folder).map_err(|e| {
            format!(
                "Mesh saved. Could not save original photo at {}. {e}",
                folder.display()
            )
        })?;
        println!("Original color image saved to {}", folder.display());
    }
    Ok(format!(
        "Captured {} vertices and {} triangles in meters.",
        model.vertices.len(),
        model.indices.len() / 3
    ))
}
fn verify(hd: bool, seconds: u64) -> Result<(), String> {
    verify_stream(hd, seconds, None)
}
fn verify_stream(hd: bool, seconds: u64, motor: Option<i32>) -> Result<(), String> {
    let mut moves = [3, 6, 3, 0, -3, -6, -3, 0]
        .into_iter()
        .enumerate()
        .peekable();
    let settings = preset("room")?;
    let camera = capture::Camera::interactive(settings, hd);
    let mut tracking = std::time::Instant::now();
    let mut elapsed = std::time::Duration::ZERO;
    let mut live = 0;
    let mut last_second = 0;
    let mut max_gap = 0;
    let mut streak = 0;
    let mut prev_good = 0;
    let mut photos = 0;
    let start = std::time::Instant::now();
    let mut step = 0;
    while start.elapsed().as_secs() < seconds + 40 {
        if let Some(e) = camera.error.lock().unwrap().take() {
            return Err(e);
        }
        if let Some(preview) = camera.preview.lock().unwrap().take() {
            if preview.accepted > 0 && !preview.model.indices.is_empty() {
                live += 1;
                if seconds == 0 || live % 20 == 1 {
                    println!(
                        "Live update {live}: {} geometry frames fused, {} preview triangles",
                        preview.accepted,
                        preview.model.indices.len() / 3
                    );
                }
            }
        }
        if let Some(photo) = camera.picture.lock().unwrap().take() {
            if (hd && photos::hd_height(photo.len()).is_some()) || (!hd && photo.len() == 640 * 480)
            {
                photos += 1;
            }
        }
        let update = camera.latest.lock().unwrap().take();
        if let Some(u) = update {
            use capture::Mode::*;
            if step == 2 && u.mode == Fuse {
                if let Some(start_angle) = motor {
                    if moves
                        .peek()
                        .is_some_and(|(i, _)| tracking.elapsed().as_secs() >= (*i as u64 + 1) * 8)
                    {
                        let (_, step) = moves.next().unwrap();
                        let (tx, rx) = std::sync::mpsc::channel();
                        camera.tilt(start_angle + step, tx);
                        let angle = rx
                            .recv_timeout(std::time::Duration::from_secs(14))
                            .map_err(|_| "Motor did not respond.")??;
                        println!(
                            "Requested {} degrees, measured {angle:.1}",
                            start_angle + step
                        );
                    }
                }
                if u.good == prev_good {
                    streak += 1;
                } else {
                    streak = 0;
                }
                prev_good = u.good;
                max_gap = max_gap.max(streak);
                let elapsed = tracking.elapsed().as_secs();
                if elapsed != last_second {
                    last_second = elapsed;
                    println!("{}s tracked {} rejected {} valid {:.1}% center {:?} max reject streak {} {}",elapsed,u.good,u.rejected,u.coverage*100.,u.center,max_gap,u.message);
                }
            }
            let next = match (step, u.mode) {
                (0, Live) => Burst,
                (1, Review) => {
                    let m = u.model.unwrap();
                    println!(
                        "Burst: {} vertices, {} faces",
                        m.vertices.len(),
                        m.indices.len() / 3
                    );
                    tracking = std::time::Instant::now();
                    Fuse
                }
                (2, Fuse)
                    if (tracking.elapsed().as_secs() >= seconds
                        && ((u.good >= 28 && live >= 2) || u.good > 130))
                        || (seconds == 0 && u.rejected > 45)
                        || (seconds > 0 && tracking.elapsed().as_secs() >= seconds) =>
                {
                    println!(
                        "Tracked {} frames, rejected {}. {}",
                        u.good, u.rejected, u.message
                    );
                    elapsed = tracking.elapsed();
                    println!(
                        "Tracking {:.2} s at {:.1} accepted frames/s",
                        elapsed.as_secs_f32(),
                        u.good as f32 / elapsed.as_secs_f32()
                    );
                    Finish
                }
                (3, Review) => {
                    let m = u.model.unwrap();
                    println!(
                        "Fusion: {} vertices, {} faces",
                        m.vertices.len(),
                        m.indices.len() / 3
                    );
                    println!("{photos} RGB images and {live} live meshes received");
                    if live < 2 || photos < 2 {
                        return Err("Missing live mesh or RGB updates.".into());
                    }
                    if u.good < 2 || elapsed.as_secs() < seconds || u.rejected > u.good / 4 {
                        return Err("No multi-view tracking.".into());
                    }
                    return Ok(());
                }
                _ => continue,
            };
            step += 1;
            camera
                .tx
                .send((next, settings))
                .map_err(|e| e.to_string())?;
        } else {
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    }
    Err("Scan verification timed out.".into())
}
fn main() -> Result<(), String> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("--smooth") if args.len()==4 => smooth::file(smooth::Profile::parse(&args[1])?,Path::new(&args[2]),Path::new(&args[3])),
        Some("--photo-4k") if args.len()==5 => render::photographic(Path::new(&args[1]),Path::new(&args[2]),args[3].parse().map_err(|_|"Invalid section")?,Path::new(&args[4])),
        Some("--level") if args.len()==3 => upright::save_level(Path::new(&args[1]),Path::new(&args[2])),
        Some("--slideshow") if args.len()>=3 => render::slideshow(Path::new(&args[1]), &args[2..]),
        #[cfg(windows)]
        Some("--dlss-4k-worker") if args.len()==1 => dlss::worker(),
        #[cfg(windows)]
        Some("--compare-4k") if args.len()==3 => render::compare(Path::new(&args[1]),Path::new(&args[2])),
        #[cfg(windows)]
        Some("--bridge-stdio") if args.len() == 1 || (args.len() == 2 && args[1] == "hd") => {
            bridge::serve(args.len() == 2)
        }
        Some("--verify-tilt-hd"|"--verify-tilt") if args.len()==1=>{
            let initial=motor::read()?.round() as i32;
            if initial.abs()>17 {return Err("Level the camera for this test.".into())}
            let result=verify_stream(args[0]=="--verify-tilt-hd",75,Some(initial));
            let angle=motor::restore(initial)?;
            println!("Restored {angle:.1} degrees.");
            result
        },
        Some("--rebuild-body") if args.len()==4=>replay::rebuild_body(Path::new(&args[1]),Path::new(&args[2]),args[3].parse().map_err(|_|"Expected voxel size in millimeters")?),
        Some("--rebuild-room") if args.len()==4=>replay::rebuild(Path::new(&args[1]),Path::new(&args[2]),args[3].parse().map_err(|_|"Expected voxel size in millimeters")?),
        Some("--recover-sections") if args.len()==4=>replay::recover(Path::new(&args[1]),Path::new(&args[2]),args[3].parse().map_err(|_|"Expected voxel size in millimeters")?).map(|_|()),
        Some("--retrack-room") if args.len()==4=>replay::retrack(Path::new(&args[1]),Path::new(&args[2]),args[3].parse().map_err(|_|"Expected voxel size in millimeters")?),
        Some("--sensor-worker") if args.len()==3=>sensor_session::worker(args[1].parse().map_err(|_|"Expected seconds.")?,Path::new(&args[2])),
        Some("--record-raw") if args.len()==3=>freenect::raw::record(args[1].parse().map_err(|_|"Expected seconds.")?,Some(Path::new(&args[2]))),
        Some("--verify-raw") if args.len()==2=>freenect::raw::record(args[1].parse().map_err(|_|"Expected seconds.")?,None),
        Some("--develop-raw") if args.len()==4=>freenect::raw::develop(Path::new(&args[1]),Path::new(&args[2]),args[3].parse().map_err(|_|"Expected voxel size in millimeters.")?),
        Some("--raw-photo") if args.len()==4=>freenect::raw::photo(Path::new(&args[1]),args[2].parse().map_err(|_|"Expected a photo number.")?,Path::new(&args[3])),
        Some("--firmware-info") if args.len()==1=>{println!("{}",freenect::firmware_info()?);Ok(())},
        Some("--device-info") if args.len()==1=>{println!("{}",motor::device_info()?);Ok(())},
        Some("--probe"|"--probe-hd") => probe(args[0]=="--probe-hd"),
        Some("--tilt") => {
            let angle = if let Some(arg) = args.get(1) {
                motor::set(arg.parse().map_err(|_| "Use an integer angle")?)?
            } else {
                motor::read()?
            };
            println!("Tilt {angle:.1} degrees");
            Ok(())
        }
        Some("--mcp-config") if args.len()==1 => {
            let exe=std::env::current_exe().map_err(|e|e.to_string())?;
            let config=serde_json::json!({"mcpServers":{"kinectic":{"command":exe,"args":["--mcp",ui::scan_dir()]}}});
            println!("{}",serde_json::to_string_pretty(&config).map_err(|e|e.to_string())?);
            Ok(())
        }
        Some("--mcp") if args.len()==1=>mcp::serve(ui::scan_dir()),
        Some("--mcp") if args.len() == 2 => mcp::serve(args[1].clone().into()),
        Some("--cad") if args.len() == 3 => cad::bundle(Path::new(&args[1]), Path::new(&args[2])),
        Some("--sweep"|"--sweep-hd") if args.len()==4=>sweep::record(&args[1],args[2].parse().map_err(|_|"Use whole seconds")?,Path::new(&args[3]),args[0]=="--sweep-hd"),
        Some("--verify"|"--verify-hd") if args.len()<=2 => {
            let seconds=args.get(1).map(|x|x.parse::<u64>()).transpose().map_err(|_|"Expected whole seconds")?.unwrap_or(0);
            if seconds>600 {return Err("Choose up to 600 seconds.".into())}
            verify(args[0]=="--verify-hd",seconds)
        },
        Some("--capture-hd") if args.len()==3 => {
            println!("{}",capture_file(Path::new(&args[2]),&args[1],true)?); Ok(())
        } ,
        Some("--capture") if args.len() == 3 => {
            println!("{}", scan_once(Path::new(&args[2]), &args[1])?);
            Ok(())
        }
        Some("--stack-color") if args.len()==4 => {
            let views=replay::view_directories(Path::new(&args[1]))?;
            let index=args[2].parse::<usize>().ok().and_then(|n|n.checked_sub(1)).ok_or("Choose a starting view from 1.")?;
            let result=burst::combine(&views,index)?;
            result.save(Path::new(&args[3]))?;
            println!("{}",result.summary());
            Ok(())
        }
        Some("--open") if args.len() >= 2 => ui::launch(),
        Some("--review-recording"|"--review-room") if args.len() >= 3 => ui::launch(),
        Some("--benchmark-scan") if args.len()==3 => ui::launch(),
        Some("--benchmark") if args.len() == 2 => ui::launch(),
        None => ui::launch(),
        _ => Err(concat!(
            "Usage: kinectic [--smooth body|room|object INPUT.ply NEW.ply | --record-raw SECONDS FILE.kraw | --verify-raw SECONDS | --develop-raw FILE.kraw FOLDER VOXEL_MM | --raw-photo FILE.kraw NUMBER FILE.png | --device-info | --firmware-info | --probe | --probe-hd | --verify [SECONDS] | --verify-hd [SECONDS] | --tilt [DEGREES] | --benchmark-scan RECORDING START_VIEW | --benchmark FILE.ply | --open FILE.ply [MORE.ply ...] | --review-room FOLDER FILE.ply [MORE.ply ...] | --review-recording FOLDER FILE.ply [MORE.ply ...] | ",
            "--photo-4k SCAN.ply RECORDING SECTION NEW_DIRECTORY | --level ROOM.ply NEW.ply | --slideshow NEW_DIRECTORY PLY... | --stack-color RECORDING VIEW NEW.png | --recover-sections RECORDING NEW_DIRECTORY VOXEL_MM | --rebuild-room RECORDING NEW.ply VOXEL_MM | --rebuild-body RECORDING NEW.ply VOXEL_MM | --retrack-room RECORDING NEW.ply VOXEL_MM | --capture[-hd] close|object|room|body NEW.ply | --sweep[-hd] PROFILE SECONDS NEW.ply | --mcp [DIRECTORY] | --mcp-config | --cad FILE.ply NEW_DIRECTORY]"
        )
        .into()),
    }
}

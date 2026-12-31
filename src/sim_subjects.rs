use crate::{body, detail, fusion, Frame};
use glam::Vec3;

mod close_walk;
mod handheld;

pub(crate) fn save_fixture(name: &str, model: &fusion::Model) {
    if let Some(output) = std::env::var_os("KINECTIC_SIM_OUTPUT") {
        let folder = std::path::PathBuf::from(output);
        assert!(
            folder.is_dir(),
            "KINECTIC_SIM_OUTPUT must name an existing directory."
        );
        let path = folder.join(name);
        crate::export::save_new(&path, model)
            .unwrap_or_else(|error| panic!("Save {}: {error}", path.display()));
        eprintln!(
            "Saved {} ({} vertices, {} triangles)",
            path.display(),
            model.vertices.len(),
            model.indices.len() / 3,
        );
    }
}

const WIDTH: usize = 640;
const HEIGHT: usize = 480;
const FOCAL: f32 = 520.;
const OBJECT_COLOR: [u8; 3] = [145, 72, 32];
const PERSON_COLOR: [u8; 3] = [74, 115, 162];

fn camera() -> Frame {
    Frame {
        color_uv: Vec::new(),
        width: WIDTH,
        height: HEIGHT,
        depth: vec![0; WIDTH * HEIGHT],
        rgb: vec![[0; 3]; WIDTH * HEIGHT],
        fx: FOCAL,
        fy: FOCAL,
        cx: WIDTH as f32 * 0.5,
        cy: HEIGHT as f32 * 0.5,
    }
}

fn scene(wall_mm: u16, floor_y: f32) -> Frame {
    let mut frame = camera();
    for (i, depth) in frame.depth.iter_mut().enumerate() {
        let ray_y = (frame.cy - (i / WIDTH) as f32) / frame.fy;
        *depth = if ray_y < 0. {
            ((floor_y / ray_y * 1000.).round() as u16).min(wall_mm)
        } else {
            wall_mm
        };
    }
    frame
}

fn front(
    frame: &mut Frame,
    left: f32,
    right: f32,
    bottom: f32,
    top: f32,
    depth: u16,
    color: [u8; 3],
) {
    let z = f32::from(depth) * 0.001;
    for (i, pixel) in frame.depth.iter_mut().enumerate() {
        let x = ((i % WIDTH) as f32 - frame.cx) / frame.fx * z;
        let y = (frame.cy - (i / WIDTH) as f32) / frame.fy * z;
        if (left..=right).contains(&x) && (bottom..=top).contains(&y) && depth <= *pixel {
            *pixel = depth;
            frame.rgb[i] = color;
        }
    }
}

fn span(model: &fusion::Model) -> Vec3 {
    assert!(!model.indices.is_empty(), "No surface reconstructed");
    let (low, high) = model.vertices.iter().map(|v| Vec3::from(v.position)).fold(
        (Vec3::splat(f32::INFINITY), Vec3::splat(f32::NEG_INFINITY)),
        |(low, high), p| (low.min(p), high.max(p)),
    );
    (high - low) * 1000.
}

fn within(actual: f32, expected: f32, tolerance: f32) {
    assert!(
        (actual - expected).abs() <= tolerance,
        "Expected {expected} ± {tolerance} mm, got {actual} mm"
    );
}

#[test]
fn close_up_stack_recovers_known_width_and_height_despite_noise() {
    let mut view = scene(1600, -0.19);
    front(&mut view, -0.16, 0.16, -0.105, 0.105, 900, OBJECT_COLOR);
    front(&mut view, 0.25, 0.30, -0.12, 0.10, 900, [100, 20, 40]);

    let frames: Vec<_> = (0..21)
        .map(|t| {
            let mut frame = view.clone();
            for (i, value) in frame.depth.iter_mut().enumerate() {
                if *value == 900 {
                    // Deterministic dropout and occasional mixed foreground/background returns.
                    let sample = (i * 11 + t * 7) % 31;
                    if sample < 3 {
                        *value = 0;
                    } else if sample == 3 {
                        *value = 1100;
                        frame.rgb[i] = [255; 3];
                    } else {
                        *value = (i32::from(*value) + (sample % 5) as i32 - 2) as u16;
                    }
                }
            }
            frame
        })
        .collect();
    let mut stabilized = detail::stack(&frames);
    detail::isolate(&mut stabilized, 500, 2000).unwrap();
    assert_eq!(
        stabilized.depth[240 * WIDTH + 486],
        0,
        "Disconnected object remained"
    );
    assert_eq!(stabilized.depth[470 * WIDTH + 320], 0, "Table remained");
    let model = fusion::preview(&stabilized, 500, 2000);
    let measured = span(&model);
    within(measured.x, 320., 5.);
    within(measured.y, 210., 5.);
    within(measured.z, 0., 4.);
    assert!(model.vertices.iter().all(|v| v.color[..3] == OBJECT_COLOR));
    let cut = body::section(&model, 0.5).unwrap();
    within(cut.width_mm, 320., 5.);
    assert!(
        cut.perimeter_mm.is_none(),
        "The unseen back cannot have a perimeter"
    );
}

#[test]
fn moving_close_up_loses_confidence_and_cannot_be_measured() {
    let frames: Vec<_> = (0..21)
        .map(|i| {
            let mut frame = scene(1500, -0.20);
            front(
                &mut frame,
                -0.15,
                0.15,
                -0.09,
                0.09,
                if i % 2 == 0 { 850 } else { 1000 },
                OBJECT_COLOR,
            );
            frame
        })
        .collect();
    let mut stabilized = detail::stack(&frames);
    assert_eq!(stabilized.depth[240 * WIDTH + 320], 0);
    let before = stabilized.depth.clone();
    assert!(detail::isolate(&mut stabilized, 500, 1800).is_err());
    assert_eq!(
        before, stabilized.depth,
        "Rejected isolation changed the input"
    );
}

fn standing_person(head_top: f32) -> Frame {
    let mut view = scene(3900, -0.85);
    // A connected front surface made of overlapping head, torso, arms and legs.
    for (left, right, bottom, top) in [
        (-0.09, 0.09, 0.50, head_top),
        (-0.22, 0.22, -0.25, 0.57),
        (-0.33, -0.19, 0.16, 0.40),
        (0.19, 0.33, 0.16, 0.40),
        (-0.20, -0.05, -0.85, -0.20),
        (0.05, 0.20, -0.85, -0.20),
    ] {
        front(&mut view, left, right, bottom, top, 2500, PERSON_COLOR);
    }
    front(&mut view, 0.65, 0.90, -0.35, 0.45, 2500, [100, 20, 40]);
    view
}

#[test]
fn person_scan_recovers_known_height_and_open_torso_width() {
    let mut view = standing_person(0.85);
    body::isolate(&mut view, 800, 4500).unwrap();
    assert!(body::framing(&view).is_none());
    assert_eq!(view.depth[450 * WIDTH + 320], 0, "Floor remained");
    assert_eq!(view.depth[240 * WIDTH + 470], 0, "Nearby object remained");
    let model = fusion::preview(&view, 800, 4500);
    let measured = span(&model);
    // The floor guard trims the near-floor band by design.
    within(measured.y, 1700., 32.);
    within(measured.x, 660., 12.);
    let torso = body::section(&model, 0.5).unwrap();
    within(torso.width_mm, 440., 12.);
    assert!(torso.perimeter_mm.is_none());
}

#[test]
fn clipped_person_is_flagged_and_background_alone_is_rejected() {
    let mut clipped = standing_person(1.4);
    body::isolate(&mut clipped, 800, 4500).unwrap();
    assert!(body::framing(&clipped).unwrap().contains("Head"));

    let mut background = scene(3900, -0.85);
    assert!(body::isolate(&mut background, 800, 4500).is_err());
}

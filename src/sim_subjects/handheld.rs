//! Deterministic ray-cast adult and room for testing a handheld body orbit.

use super::{span, within};
use crate::{capture, fusion::Fusion, Frame};
use glam::{Mat3, Quat, Vec3};
use std::collections::BTreeMap;

const WIDTH: usize = 320;
const HEIGHT: usize = 240;
const FOCAL: f32 = 270.;
const STEP_DEGREES: usize = 3;
const NEAR: u16 = 800;
const FAR: u16 = 3400;
const VOXEL_MM: f32 = 6.;
const RADIAL_PASS: [f32; 14] = [
    -0.08, -0.16, -0.24, -0.32, -0.40, -0.48, -0.56, -0.48, -0.40, -0.32, -0.24, -0.16, -0.08, 0.,
];
const SHIRT: [u8; 3] = [75, 109, 147];
const PANTS: [u8; 3] = [59, 64, 73];
const SKIN: [u8; 3] = [176, 132, 107];
const SHOE: [u8; 3] = [49, 46, 51];

struct Shape {
    center: Vec3,
    local: Mat3,
    color: [u8; 3],
}

fn ellipsoid(center: [f32; 3], radii: [f32; 3], incline: f32, color: [u8; 3]) -> Shape {
    let rotation = Mat3::from_quat(Quat::from_rotation_z(incline));
    Shape {
        center: Vec3::from(center),
        local: Mat3::from_diagonal(Vec3::from(radii).recip()) * rotation.transpose(),
        color,
    }
}

fn adult() -> Vec<Shape> {
    [
        ([0., 1.638, 0.012], [0.091, 0.120, 0.102], -0.04, SKIN),
        ([0.015, 1.626, 0.104], [0.022, 0.030, 0.025], 0., SKIN),
        ([-0.006, 1.492, -0.007], [0.071, 0.096, 0.074], 0., SKIN),
        ([0.005, 1.327, -0.010], [0.225, 0.135, 0.132], 0.025, SHIRT),
        ([0., 1.224, 0.009], [0.212, 0.227, 0.147], -0.03, SHIRT),
        ([-0.002, 1.036, 0.014], [0.166, 0.197, 0.119], 0.015, SHIRT),
        ([0.006, 0.867, -0.018], [0.183, 0.168, 0.132], 0.045, PANTS),
        ([-0.234, 1.227, 0.011], [0.075, 0.202, 0.081], -0.19, SHIRT),
        ([0.239, 1.227, -0.020], [0.077, 0.196, 0.077], 0.19, SHIRT),
        ([-0.281, 0.995, 0.045], [0.057, 0.173, 0.058], -0.09, SKIN),
        ([0.286, 0.991, 0.005], [0.058, 0.168, 0.058], 0.07, SKIN),
        ([-0.287, 0.841, 0.057], [0.046, 0.091, 0.048], 0.04, SKIN),
        ([0.293, 0.851, 0.021], [0.045, 0.090, 0.050], 0.03, SKIN),
        ([-0.102, 0.667, 0.014], [0.095, 0.232, 0.100], -0.08, PANTS),
        ([0.108, 0.672, -0.013], [0.094, 0.240, 0.101], 0.09, PANTS),
        ([-0.126, 0.323, 0.037], [0.074, 0.247, 0.077], 0.03, PANTS),
        ([0.132, 0.330, -0.022], [0.072, 0.250, 0.078], -0.025, PANTS),
        ([-0.119, 0.071, 0.104], [0.078, 0.068, 0.136], 0.04, SHOE),
        ([0.146, 0.071, 0.061], [0.074, 0.069, 0.131], -0.03, SHOE),
    ]
    .into_iter()
    .map(|(center, radii, incline, color)| ellipsoid(center, radii, incline, color))
    .collect()
}

struct Camera {
    position: Vec3,
    axes: Mat3,
}

fn camera_at(degrees: usize, distance_delta: f32) -> Camera {
    let angle = (degrees as f32).to_radians();
    let (sin, cos) = angle.sin_cos();
    let radius = 2.55 + 0.088 * (angle * 3.).sin() + 0.031 * (angle * 11.).sin() + distance_delta;
    let height = 1.13 + 0.069 * (angle * 2.).sin() + 0.021 * (angle * 13.).sin();
    let position = Vec3::new(radius * sin, height, radius * cos);
    let target = Vec3::new(
        0.037 * (angle * 4.).sin(),
        0.92 + 0.045 * (angle * 5.).cos(),
        0.,
    );
    let forward = (target - position).normalize();
    let right = forward.cross(Vec3::Y).normalize();
    let up = right.cross(forward);
    let roll = Quat::from_axis_angle(forward, 0.029 * (angle * 7.).sin());
    Camera {
        position,
        axes: Mat3::from_cols(roll * right, roll * up, -forward),
    }
}

fn room_distance(origin: Vec3, dir: Vec3) -> f32 {
    let walls = Vec3::new(
        if dir.x >= 0. { 3.65 } else { -3.65 },
        if dir.y >= 0. { 2.85 } else { 0. },
        if dir.z >= 0. { 3.48 } else { -3.48 },
    );
    let room = ((walls - origin) / dir).min_element();
    [
        ([0.80, 0., -1.05], [1.26, 0.48, -0.61]),
        ([-3.13, 0., 0.82], [-2.75, 1.73, 1.56]),
    ]
    .into_iter()
    .fold(room, |closest, (low, high)| {
        let low = (Vec3::from(low) - origin) / dir;
        let high = (Vec3::from(high) - origin) / dir;
        let near = low.min(high).max_element();
        let far = low.max(high).min_element();
        if near > 0. && near <= far {
            closest.min(near)
        } else {
            closest
        }
    })
}

fn ray_hits(shape: &Shape, local_origin: Vec3, dir: Vec3) -> f32 {
    let dir = shape.local * dir;
    let a = dir.length_squared();
    let b = local_origin.dot(dir);
    let c = local_origin.length_squared() - 1.;
    let discriminant = b * b - a * c;
    if discriminant < 0. || b >= 0. {
        f32::INFINITY
    } else {
        (-b - discriminant.sqrt()) / a
    }
}

struct View {
    frame: Frame,
    subject: Vec<bool>,
}

fn render(adult: &[Shape], camera: &Camera, sample: usize) -> View {
    let mut frame = Frame {
        width: WIDTH,
        height: HEIGHT,
        depth: Vec::with_capacity(WIDTH * HEIGHT),
        rgb: Vec::with_capacity(WIDTH * HEIGHT),
        color_uv: Vec::new(),
        fx: FOCAL,
        fy: FOCAL,
        cx: WIDTH as f32 * 0.5,
        cy: HEIGHT as f32 * 0.5,
    };
    let origins: Vec<_> = adult
        .iter()
        .map(|shape| shape.local * (camera.position - shape.center))
        .collect();
    let mut subject = Vec::with_capacity(WIDTH * HEIGHT);
    for y in 0..HEIGHT {
        for x in 0..WIDTH {
            let ray = camera.axes
                * Vec3::new(
                    (x as f32 - frame.cx) / FOCAL,
                    (frame.cy - y as f32) / FOCAL,
                    -1.,
                );
            let mut z = room_distance(camera.position, ray);
            let mut color = [126, 119, 110];
            let mut person = false;
            if x.abs_diff(WIDTH / 2) <= 80 {
                for (shape, &origin) in adult.iter().zip(&origins) {
                    let hit = ray_hits(shape, origin, ray);
                    if hit < z {
                        z = hit;
                        color = shape.color;
                        person = true;
                    }
                }
            }
            // Texture is fixed in scene coordinates, distinct from depth noise.
            let hit = camera.position + z * ray;
            let texture = (hit.x * 89.).sin() * (hit.y * 111.).cos() * (hit.z * 96.).sin();
            let color = color.map(|c| (f32::from(c) + texture * 21.).clamp(0., 255.) as u8);
            let mut seed = ((y * WIDTH + x) as u32) ^ ((sample as u32).wrapping_mul(0x9e37_79b9));
            seed = (seed ^ (seed >> 16)).wrapping_mul(0x7feb_352d);
            seed = (seed ^ (seed >> 15)).wrapping_mul(0x846c_a68b);
            let noise = (seed % 9) as f32 - 4.;
            let depth = if seed.is_multiple_of(79) || z > 8. {
                0
            } else {
                (z * 1000. + noise).round() as u16
            };
            frame.depth.push(depth);
            frame.rgb.push(color);
            subject.push(person && depth != 0);
        }
    }
    View { frame, subject }
}

#[derive(Default)]
struct Metrics {
    accepted: usize,
    accepted_by_quarter: [usize; 4],
    errors: BTreeMap<(bool, String), usize>,
    longest_miss: usize,
    miss: usize,
    final_degrees: usize,
    final_position_mm: f32,
    worst_position_mm: f32,
    last_delta_mm: f32,
    worst_heading: f32,
    position_sq: f32,
}

impl Metrics {
    fn success(&mut self, degrees: usize, estimated: &Fusion, position: Vec3, forward: Vec3) {
        self.accepted += 1;
        self.accepted_by_quarter[(degrees / 90).min(3)] += 1;
        self.miss = 0;
        self.final_degrees = degrees;
        let error = Vec3::from(estimated.position()).distance(position) * 1000.;
        self.final_position_mm = error;
        self.worst_position_mm = self.worst_position_mm.max(error);
        self.position_sq += error * error;
        let heading = Vec3::from(estimated.orientation())
            .dot(forward)
            .clamp(-1., 1.)
            .acos()
            .to_degrees();
        self.worst_heading = self.worst_heading.max(heading);
        self.last_delta_mm = Vec3::from(estimated.position()).length() * 1000.;
    }

    fn lost(&mut self, isolate: bool, reason: String) {
        *self.errors.entry((isolate, reason)).or_default() += 1;
        self.miss += 1;
        self.longest_miss = self.longest_miss.max(self.miss);
    }

    fn report(&self, label: &str, fusion: &Fusion) {
        let rms = (self.position_sq / self.accepted.max(1) as f32).sqrt();
        eprintln!(
            "{label}: {} accepted {:?}, longest miss {}, last angle {}°, position error RMS/worst/final {:.1}/{:.1}/{:.1} mm, final distance from start {:.1} mm, worst heading {:.1}°, {} revisits, {} refinements",
            self.accepted, self.accepted_by_quarter, self.longest_miss, self.final_degrees,
            rms, self.worst_position_mm, self.final_position_mm, self.last_delta_mm, self.worst_heading,
            fusion.revisits, fusion.refinements,
        );
        for ((isolate, error), count) in &self.errors {
            let stage = if *isolate { "mask" } else { "pose/fusion" };
            eprintln!("{label} {stage} rejected {count} views ({error})");
        }
    }
}

struct Track {
    fusion: Fusion,
    previous: Option<Frame>,
    metrics: Metrics,
}

impl Track {
    fn new() -> Self {
        Self {
            fusion: Fusion::new(VOXEL_MM),
            previous: None,
            metrics: Metrics::default(),
        }
    }

    fn observe(&mut self, frame: Frame, degrees: usize, position: Vec3, forward: Vec3) {
        match capture::track(&mut self.fusion, self.previous.as_ref(), &frame, NEAR, FAR) {
            Ok(()) => {
                self.metrics
                    .success(degrees, &self.fusion, position, forward);
                self.previous = Some(frame);
            }
            Err(reason) => self.metrics.lost(false, reason),
        }
    }
}

#[derive(Default)]
struct MaskMetrics {
    visible: usize,
    retained: usize,
    clutter: usize,
    worst: Option<(f32, usize)>,
}

impl MaskMetrics {
    fn observe(&mut self, frame: &Frame, subject: &[bool], degrees: usize) -> (usize, usize) {
        let mut visible = 0;
        let mut retained = 0;
        let mut clutter = 0;
        for (&depth, &person) in frame.depth.iter().zip(subject) {
            visible += usize::from(person);
            retained += usize::from(depth != 0 && person);
            clutter += usize::from(depth != 0 && !person);
        }
        self.visible += visible;
        self.retained += retained;
        self.clutter += clutter;
        let recall = retained as f32 / visible as f32;
        if self.worst.is_none_or(|(previous, _)| recall < previous) {
            self.worst = Some((recall, degrees));
        }
        (retained, clutter)
    }

    fn report(&self) {
        let (recall, degrees) = self.worst.unwrap();
        eprintln!(
            "Handheld mask: overall recall {:.1}%, lowest {:.1}% at {degrees}°, {} leaked background pixels",
            self.retained as f32 / self.visible as f32 * 100.,
            recall * 100.,
            self.clutter,
        );
    }
}

fn world_model(fusion: &Fusion, initial: &Camera) -> crate::fusion::Model {
    let mut model = fusion.model();
    for vertex in &mut model.vertices {
        vertex.position = (initial.position + initial.axes * Vec3::from(vertex.position)).into();
    }
    model
}

fn section(model: &crate::fusion::Model) -> crate::body::Section {
    let fraction = 1.19 / 1.758;
    crate::body::section(model, fraction).expect("The adult has a torso cross-section.")
}

#[test]
fn handheld_body_orbit_separates_masking_from_pose_tracking() {
    let subject = adult();
    let initial = camera_at(0, 0.);
    let to_initial = initial.axes.transpose();
    let mut oracle = Track::new();
    let mut reference = Fusion::new(VOXEL_MM);
    let mut handheld = capture::SubjectTracker::new();
    let mut body_volume = Fusion::new(VOXEL_MM);
    let mut metrics = Metrics::default();
    let mut masks = MaskMetrics::default();
    let settings = crate::preset("body").unwrap();

    let poses = (0..=360).step_by(STEP_DEGREES).flat_map(|degrees| {
        let extra = if matches!(degrees, 90 | 180) {
            RADIAL_PASS.as_slice()
        } else {
            &[]
        };
        std::iter::once((degrees, 0.)).chain(extra.iter().map(move |&delta| (degrees, delta)))
    });
    for (sample, (degrees, radial_delta)) in poses.enumerate() {
        let camera = camera_at(degrees, radial_delta);
        let position = to_initial * (camera.position - initial.position);
        let forward = to_initial * -camera.axes.z_axis;
        let up = to_initial * camera.axes.y_axis;
        let View { mut frame, subject } = render(&subject, &camera, sample);
        let mut ideal = frame.clone();
        for (depth, &person) in ideal.depth.iter_mut().zip(&subject) {
            if !person {
                *depth = 0;
            }
        }
        let visible = subject.iter().filter(|&&person| person).count();
        assert!(
            visible > 3_500,
            "Only {visible} subject pixels at {degrees}°"
        );
        reference
            .replay(&ideal, position.into(), forward.into(), up.into())
            .unwrap();
        oracle.observe(ideal, degrees, position, forward);

        let result = handheld.integrate(&mut body_volume, &mut frame, settings, false);
        let (retained, clutter) = masks.observe(&frame, &subject, degrees);
        match result {
            Ok(()) => metrics.success(degrees, &body_volume, position, forward),
            Err(reason) => metrics.lost(retained + clutter == 0, reason),
        }
    }
    let reference_model = world_model(&reference, &initial);
    let reference_size = span(&reference_model);
    within(reference_size.y, 1758., 35.);
    within(reference_size.x, 670., 60.);
    within(reference_size.z, 360., 90.);
    masks.report();
    metrics.report("Handheld", &body_volume);
    oracle.metrics.report("Oracle mask", &oracle.fusion);
    let model = world_model(&body_volume, &initial);
    let size = span(&model);
    eprintln!(
        "Reconstructed width/height/depth mm: handheld {:?}; oracle {:?}; known-pose reference {:?}",
        size, span(&world_model(&oracle.fusion, &initial)), reference_size,
    );
    let torso = section(&model);
    let reference_torso = section(&reference_model);
    eprintln!(
        "Torso width/depth/perimeter mm: handheld {:.1}/{:.1}/{:?}; known-pose reference {:.1}/{:.1}/{:?}",
        torso.width_mm, torso.depth_mm, torso.perimeter_mm,
        reference_torso.width_mm, reference_torso.depth_mm, reference_torso.perimeter_mm,
    );
    within(torso.width_mm, reference_torso.width_mm, 25.);
    within(torso.depth_mm, reference_torso.depth_mm, 25.);
    within(
        torso
            .perimeter_mm
            .expect("The full orbit closed the slice."),
        reference_torso.perimeter_mm.unwrap(),
        90.,
    );
    assert!(oracle
        .metrics
        .accepted_by_quarter
        .iter()
        .all(|&count| count >= 28));
    assert!(metrics.accepted_by_quarter.iter().all(|&count| count >= 28));
    assert_eq!(metrics.final_degrees, 360);
    assert!(metrics.longest_miss <= 2);
    assert!(metrics.worst_position_mm < 45.);
    assert!(metrics.final_position_mm < 20.);
    assert!(metrics.worst_heading < 1.5);
    assert!(masks.retained * 100 >= masks.visible * 92);
    assert!(masks.worst.unwrap().0 > 0.75);
    assert!(masks.clutter * 1000 <= masks.visible);
    assert!((size - reference_size).abs().max_element() < 30.);
    super::save_fixture("Body.ply", &model);
}

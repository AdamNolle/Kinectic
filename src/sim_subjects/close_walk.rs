use super::{span, within};
use crate::{capture::SubjectTracker, fusion::Fusion, Frame};
use glam::Vec3;

const WIDTH: usize = 320;
const HEIGHT: usize = 240;
const FOCAL: f32 = 267.;
const STEPS: usize = 18;
const OBJECT: [u8; 3] = [152, 92, 55];
const ROOM: [u8; 3] = [61, 112, 147];

fn wall_distance(position: Vec3, ray: Vec3) -> f32 {
    let back = (-1.37 - position.z) / ray.z;
    let right = (0.42 - position.x) / ray.x;
    let floor = (-0.12 - position.y) / ray.y;
    [back, right, floor]
        .into_iter()
        .filter(|&distance| distance > 0.)
        .fold(f32::INFINITY, f32::min)
}

fn intersection(origin: Vec3, direction: Vec3, center: Vec3, radii: Vec3) -> f32 {
    let offset = (origin - center) / radii;
    let ray = direction / radii;
    let a = ray.length_squared();
    let b = offset.dot(ray);
    let discriminant = b * b - a * (offset.length_squared() - 1.);
    if discriminant >= 0. && b < 0. {
        (-b - discriminant.sqrt()) / a
    } else {
        f32::INFINITY
    }
}

fn render(position: Vec3, sample: usize) -> (Frame, Vec<bool>) {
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
    let mut object = Vec::with_capacity(WIDTH * HEIGHT);
    let matte_shapes = [
        (Vec3::new(0., 0.004, -0.93), Vec3::new(0.139, 0.113, 0.073)),
        (
            Vec3::new(0.062, 0.034, -0.877),
            Vec3::new(0.044, 0.060, 0.052),
        ),
    ];
    for index in 0..WIDTH * HEIGHT {
        let ray = Vec3::new(
            ((index % WIDTH) as f32 - frame.cx) / FOCAL,
            (frame.cy - (index / WIDTH) as f32) / FOCAL,
            -1.,
        );
        let background = wall_distance(position, ray);
        let front = matte_shapes
            .into_iter()
            .fold(f32::INFINITY, |closest, (center, radii)| {
                closest.min(intersection(position, ray, center, radii))
            });
        let z = front.min(background);
        let hit = position + z * ray;
        let wave = (hit.x * 94. + hit.z * 31.).cos() * (hit.y * 112.).sin();
        let color = if front < background { OBJECT } else { ROOM };
        frame
            .rgb
            .push(color.map(|channel| (f32::from(channel) + 13. * wave).round() as u8));
        let noise = (index * 13 + sample * 11) % 29;
        let depth = if noise == 0 {
            0
        } else {
            (z * 1000.).round() as u16 + (noise % 5) as u16 - 2
        };
        frame.depth.push(depth);
        object.push(front < background && depth > 0);
    }
    (frame, object)
}

#[test]
fn close_walk_tracks_approach_and_retreat_without_fusing_the_backdrop() {
    let settings = crate::preset("close").unwrap();
    let mut tracker = SubjectTracker::new();
    let mut volume = Fusion::new(settings.voxel);
    let mut farthest_error: f32 = 0.;
    let mut failures = Vec::new();
    let mut approach = 0;
    let mut retreat = 0;
    let mut minimum_recall: f32 = 1.;
    let mut leakage = 0;
    let mut last_recovered = false;
    for (sample, step) in (0..STEPS).chain((0..=STEPS).rev()).enumerate() {
        let fraction = step as f32 / STEPS as f32;
        let position = Vec3::new(
            0.036 * fraction,
            0.016 * (fraction * std::f32::consts::PI).sin(),
            -0.235 * fraction,
        );
        let (mut frame, truth) = render(position, sample);
        if let Err(error) = tracker.integrate(&mut volume, &mut frame, settings, false) {
            failures.push((sample, step, error));
            continue;
        }
        if sample <= STEPS {
            approach += 1;
        } else {
            retreat += 1;
        }
        last_recovered = sample == STEPS * 2;
        let recovered = Vec3::from(volume.position());
        farthest_error = farthest_error.max(position.distance(recovered) * 1000.);
        let mut visible = 0;
        let mut retained = 0;
        for (&depth, person) in frame.depth.iter().zip(truth) {
            visible += usize::from(person);
            retained += usize::from(person && depth > 0);
            leakage += usize::from(!person && depth > 0);
        }
        minimum_recall = minimum_recall.min(retained as f32 / visible as f32);
    }
    assert!(approach > 0, "No approach views: {failures:?}");
    let model = volume.model();
    let extent = span(&model);
    let return_error = Vec3::from(volume.position()).length() * 1000.;
    eprintln!(
        "Close walk accepted {approach} approach and {retreat} retreat views, max/return pose error {farthest_error:.1}/{return_error:.1} mm, worst mask recall {:.1}%, {leakage} leaked background pixels, extent {extent:?} mm, losses {failures:?}",
        minimum_recall * 100.,
    );
    assert!(approach >= STEPS - 1 && retreat >= STEPS - 2);
    assert!(last_recovered);
    assert!(farthest_error < 25.);
    assert!(return_error < 12.);
    assert!(minimum_recall > 0.93);
    assert_eq!(leakage, 0);
    within(extent.x, 278., 20.);
    within(extent.y, 226., 19.);
    assert!((60. ..135.).contains(&extent.z));
    assert!(model
        .vertices
        .iter()
        .all(|vertex| vertex.position[2] > -1.03));
    super::save_fixture("Close.ply", &model);
}

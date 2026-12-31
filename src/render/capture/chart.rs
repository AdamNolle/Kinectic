//! End-to-end offscreen check with a known spatial frequency and an occluder.
use crate::{
    fusion::{Model, Vertex},
    photos::Photo,
    Frame,
};
use std::{path::Path, process::Command, sync::Arc};

fn stripes(x: f32) -> f32 {
    127. + 90. * (x * std::f32::consts::TAU / 9.).cos()
}

fn read(p: &Path) -> Vec<u8> {
    let mut png = png::Decoder::new(std::io::BufReader::new(std::fs::File::open(p).unwrap()))
        .read_info()
        .unwrap();
    let mut bytes = vec![0; 3840 * 2160 * 3];
    let info = png.next_frame(&mut bytes).unwrap();
    assert_eq!(
        (info.width, info.height, info.color_type),
        (3840, 2160, png::ColorType::Rgb)
    );
    bytes
}

#[test]
#[ignore = "requires a built binary and a graphics context"]
fn hd_stripes_reproject_only_at_measured_depth() {
    let exe = std::env::var_os("KINECTIC_GPU_BIN")
        .expect("Set KINECTIC_GPU_BIN to the release executable");
    let tmp = tempfile::tempdir().unwrap();
    let mesh = tmp.path().join("chart.ply");
    let folder = tmp.path().join("chart.photos");
    let output = tmp.path().join("render");
    let model = Model {
        vertices: [[-0.81, -0.6], [0.81, -0.6], [0.81, 0.6], [-0.81, 0.6]]
            .map(|[x, y]| Vertex {
                position: [x, y, -1.5],
                color: [127, 127, 127, 255],
            })
            .to_vec(),
        indices: vec![0, 1, 2, 0, 2, 3],
    };
    crate::export::save_new(&mesh, &model).unwrap();
    let mut frame = Frame {
        width: 640,
        height: 480,
        fx: 640.,
        fy: 640.,
        cx: 319.5,
        cy: 239.5,
        rgb: vec![[127; 3]; 640 * 480],
        depth: vec![1500; 640 * 480],
        color_uv: vec![[0; 2]; 640 * 480],
    };
    for i in 0..640 * 480 {
        let x = i % 640;
        let y = i / 640;
        if x > 460 {
            frame.depth[i] = 900;
        }
        frame.color_uv[i] = [
            ((x * 2 + 1) * 65535 / 1280) as u16,
            ((y * 2 + 1) * 65535 / 960) as u16,
        ];
    }
    let photo = Photo {
        pixels: Arc::new(
            (0..1280 * 960)
                .map(|i| [stripes((i % 1280) as f32 + 0.5).round() as u8; 3])
                .collect(),
        ),
        observation: Arc::new(frame),
        forward: [0., 0., -1.],
        up: [0., 1., 0.],
        position: [0.; 3],
        frame: 1,
    };
    crate::photo_set::save(&folder, &[photo]).unwrap();
    assert!(Command::new(exe)
        .arg("--photo-4k")
        .arg(&mesh)
        .arg(folder)
        .arg("1")
        .arg(&output)
        .status()
        .unwrap()
        .success());
    let baseline = read(&output.join("Detail-vertex.png"));
    let hd = read(&output.join("Detail-HD.png"));
    let mut error = [0.; 2];
    let mut samples = 0;
    for y in (125..2000).step_by(31) {
        for x in 180..3670 {
            let i = 3 * (y * 3840 + x);
            if x > 2800 {
                assert_eq!(baseline[i], hd[i], "projected through occluder at {x},{y}");
            }
            if x >= 2700 {
                continue;
            }
            let expected = stripes((x as f32 + 0.5) / 3.);
            error[0] += (expected - f32::from(baseline[i])).abs();
            error[1] += (expected - f32::from(hd[i])).abs();
            samples += 1;
        }
    }
    let mae = error.map(|e| e / samples as f32);
    println!(
        "Synthetic chart MAE, vertex {:.2}, HD {:.2} over {samples} samples",
        mae[0], mae[1]
    );
    assert!(mae[1] < mae[0] * 0.25);
}

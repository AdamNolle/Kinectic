use crate::fusion::Model;
use glam::{Quat, Vec3};
use std::{borrow::Cow, path::Path};

pub fn extents(model: &Model, r: Quat) -> [Vec3; 2] {
    if r == Quat::IDENTITY {
        return crate::render::bounds(model);
    }
    model.vertices.iter().fold(
        [Vec3::splat(f32::INFINITY), Vec3::splat(f32::NEG_INFINITY)],
        |[lo, hi], v| {
            let p = r * Vec3::from(v.position);
            [lo.min(p), hi.max(p)]
        },
    )
}

pub fn rotate(model: &mut Model, r: Quat) {
    for v in &mut model.vertices {
        v.position = (r * Vec3::from(v.position)).into();
    }
}

pub fn oriented(model: &Model, r: Quat) -> Cow<'_, Model> {
    if r == Quat::IDENTITY {
        return Cow::Borrowed(model);
    }
    let mut output = model.clone();
    rotate(&mut output, r);
    Cow::Owned(output)
}

pub fn save_level(input: &Path, output: &Path) -> Result<(), String> {
    let mut model = crate::export::load(input).map_err(|e| e.to_string())?;
    let m=crate::level::estimate(&model).ok_or("Too little structural evidence for level. Include perpendicular walls or a floor and wall.")?;
    let r = Quat::from_rotation_arc(m.up, Vec3::Y);
    rotate(&mut model, r);
    crate::export::save_new(output, &model).map_err(|e| e.to_string())?;
    println!("Applied {:.2} degrees of rotation. Up [{:.5}, {:.5}, {:.5}], {:.1}% support. Saved {} triangles.", r.to_axis_angle().1.to_degrees(),m.up.x,m.up.y,m.up.z,m.support*100.,model.indices.len()/3);
    Ok(())
}

pub fn rotate_photos(photos: &mut [crate::photos::Photo], r: Quat) {
    for p in photos {
        p.position = (r * Vec3::from(p.position)).into();
        p.forward = (r * Vec3::from(p.forward)).into();
        p.up = (r * Vec3::from(p.up)).into();
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::fusion::Vertex;
    #[test]
    fn rotation_preserves_measurements_colors_and_winding() {
        let mesh = Model {
            vertices: [Vec3::X, Vec3::Z, -Vec3::Y]
                .map(|p| Vertex {
                    position: p.into(),
                    color: [20, 30, 50, 255],
                })
                .to_vec(),
            indices: vec![0, 1, 2],
        };
        let r = Quat::from_rotation_z(0.37) * Quat::from_rotation_x(-0.15);
        let out = oriented(&mesh, r);
        assert_eq!(mesh.indices, out.indices);
        assert_eq!(extents(&mesh, r), crate::render::bounds(&out));
        for i in 0..3 {
            let p = Vec3::from(out.vertices[i].position);
            let q = Vec3::from(out.vertices[(i + 1) % 3].position);
            assert!((p.distance(q) - 2f32.sqrt()).abs() < 1e-6);
            assert_eq!(out.vertices[i].color, mesh.vertices[i].color);
        }
    }
}

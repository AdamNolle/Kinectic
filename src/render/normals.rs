use crate::fusion::Model;
use glam::{Mat3, Mat4, Vec3};

// Prefer the geometric face at pronounced creases, with a soft transition
// for intermediate angles. A right-angle crease has a cosine of at most 0.707
// on at least one face even when the two face areas differ.
pub(super) const BLEND: [f32; 2] = [0.76, 0.94];

pub(super) fn packed(model: &Model) -> Vec<[i8; 4]> {
    let mut areas = vec![Vec3::ZERO; model.vertices.len()];
    for &[a, b, c] in model.indices.as_chunks::<3>().0 {
        let [a, b, c] = [a as usize, b as usize, c as usize];
        let [Some(a_pos), Some(b_pos), Some(c_pos)] = [a, b, c].map(|index| {
            model
                .vertices
                .get(index)
                .map(|vertex| Vec3::from(vertex.position))
        }) else {
            continue;
        };
        let area = (b_pos - a_pos).cross(c_pos - a_pos);
        if area.is_finite() {
            areas[a] += area;
            areas[b] += area;
            areas[c] += area;
        }
    }
    areas
        .into_iter()
        .map(|area| {
            let [x, y, z] = (area.normalize_or_zero() * 127.).round().to_array();
            [x as i8, y as i8, z as i8, 0]
        })
        .collect()
}

pub(super) fn display_matrix(transform: Mat4, aspect: Vec3) -> Option<Mat3> {
    let linear = Mat3::from_diagonal(aspect) * Mat3::from_mat4(transform);
    // Removing common scale keeps the inverse stable at extreme orbit zoom.
    let scale = linear
        .x_axis
        .abs()
        .max(linear.y_axis.abs())
        .max(linear.z_axis.abs())
        .max_element();
    if !linear.is_finite() || !scale.is_finite() || scale <= f32::MIN_POSITIVE {
        return None;
    }
    let linear = linear * scale.recip();
    if linear.determinant().abs() < 1e-8 {
        return None;
    }
    let matrix = linear.inverse().transpose();
    matrix.is_finite().then_some(matrix)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fusion::Vertex;

    fn mesh(points: &[Vec3], indices: Vec<u32>) -> Model {
        Model {
            vertices: points
                .iter()
                .map(|&point| Vertex {
                    position: point.into(),
                    color: [0; 4],
                })
                .collect(),
            indices,
        }
    }

    fn unpack(normal: [i8; 4]) -> Vec3 {
        Vec3::new(
            f32::from(normal[0]),
            f32::from(normal[1]),
            f32::from(normal[2]),
        )
        .normalize_or_zero()
    }

    #[test]
    fn weights_unequal_adjacent_triangle_areas() {
        let model = mesh(
            &[Vec3::ZERO, Vec3::X, Vec3::Y * 2., Vec3::Z],
            vec![0, 1, 2, 1, 0, 3],
        );
        let normals = packed(&model);
        let expected = Vec3::new(0., 1., 2.).normalize();
        assert!(unpack(normals[0]).dot(expected) > 0.9999);
        assert_eq!(unpack(normals[2]), Vec3::Z);
        assert_eq!(unpack(normals[3]), Vec3::Y);
    }

    #[test]
    fn sharp_creases_fall_back_to_faces_while_shallow_angles_blend() {
        let corner = mesh(
            &[Vec3::ZERO, Vec3::X, Vec3::Y, Vec3::Z],
            vec![0, 1, 2, 1, 0, 3],
        );
        let shared = unpack(packed(&corner)[0]);
        assert!(shared.dot(Vec3::Y) <= BLEND[0]);
        assert!(shared.dot(Vec3::Z) <= BLEND[0]);

        let hinge = mesh(
            &[Vec3::ZERO, Vec3::X, Vec3::Y, Vec3::new(0., -1., 0.3)],
            corner.indices,
        );
        assert!(unpack(packed(&hinge)[0]).dot(Vec3::Z) > BLEND[1]);
    }

    #[test]
    fn degenerate_or_nonfinite_faces_and_missing_indices_produce_zero_normals() {
        let model = mesh(
            &[Vec3::ZERO, Vec3::X, Vec3::Y, Vec3::splat(f32::NAN)],
            vec![0, 0, 1, 0, 1, 9, 0, 1, 3, 1, 2],
        );
        assert_eq!(packed(&model), [[0; 4]; 4]);
    }

    #[test]
    fn transform_preserves_perpendicularity_after_aspect_scaling_and_rotation() {
        let transform = Mat4::from_scale(Vec3::new(0.75, 1.8, -0.1))
            * Mat4::from_rotation_x(-0.21)
            * Mat4::from_rotation_y(0.67)
            * Mat4::from_translation(Vec3::new(40., 20., 9.));
        let aspect = Vec3::new(1.3, 1., -18.);
        let matrix = display_matrix(transform, aspect).unwrap();
        let tangent_a = Vec3::new(1., 2., 3.);
        let tangent_b = Vec3::new(2., -1., 0.);
        let normal = (matrix * tangent_a.cross(tangent_b)).normalize();
        let a = transform.transform_vector3(tangent_a) * aspect;
        let b = transform.transform_vector3(tangent_b) * aspect;
        assert!(normal.dot(a.cross(b).normalize()) > 0.99999);
        assert!(normal.dot(a).abs() < 1e-5);
        assert!(normal.dot(b).abs() < 1e-5);
    }

    #[test]
    fn invalid_normal_transforms_fall_back_and_small_uniform_scales_still_work() {
        assert!(display_matrix(Mat4::ZERO, Vec3::ONE).is_none());
        assert!(display_matrix(Mat4::IDENTITY, Vec3::splat(f32::NAN)).is_none());
        let small = Mat4::from_scale(Vec3::splat(1e-12));
        assert_abs_identity(display_matrix(small, Vec3::ONE).unwrap());
    }

    fn assert_abs_identity(matrix: Mat3) {
        assert!((matrix.x_axis - Vec3::X).length() < 1e-5);
        assert!((matrix.y_axis - Vec3::Y).length() < 1e-5);
        assert!((matrix.z_axis - Vec3::Z).length() < 1e-5);
    }
}

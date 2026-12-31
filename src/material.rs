use crate::fusion::Model;
use glam::Vec3;
use nalgebra::{Matrix3, SymmetricEigen, Vector3};

const RADIUS: f32 = 0.08;
const MIN_POINTS: usize = 24;
const MAX_SAMPLES: usize = 4096;

pub fn inspect(model: &Model, point: Vec3) -> String {
    if !point.is_finite() {
        return "Material hint unavailable. Select a point on the scan.".into();
    }

    let mut patch = Vec::new();
    let mut count = 0;
    let mut random = 53_u32;
    for vertex in &model.vertices {
        let offset = Vec3::from(vertex.position) - point;
        if offset.length_squared() > RADIUS * RADIUS || !offset.is_finite() {
            continue;
        }
        count += 1;
        let sample = (offset, vertex.color);
        if patch.len() < MAX_SAMPLES {
            patch.push(sample);
        } else {
            random = random.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let index = ((u64::from(random) * count as u64) >> 32) as usize;
            if index < patch.len() {
                patch[index] = sample;
            }
        }
    }
    if count < MIN_POINTS {
        return format!(
            "Material uncertain · {count} nearby vertices. Capture another overlapping angle for more coverage. Glass, water, and glossy surfaces can leave holes in Kinect depth."
        );
    }

    let n = patch.len() as f32;
    let mean = patch.iter().map(|(v, _)| *v).sum::<Vec3>() / n;
    let mut covariance = Matrix3::zeros();
    for &(offset, _) in &patch {
        let v = offset - mean;
        let v = Vector3::new(v.x, v.y, v.z);
        covariance += v * v.transpose();
    }
    let eigens = SymmetricEigen::new(covariance / n);
    let mut axes = [0, 1, 2];
    axes.sort_by(|&a, &b| eigens.eigenvalues[a].total_cmp(&eigens.eigenvalues[b]));
    let normal = eigens.eigenvectors.column(axes[0]);
    let tangent = eigens.eigenvectors.column(axes[1]);
    let bitangent = eigens.eigenvectors.column(axes[2]);
    let direction = |v: nalgebra::VectorView3<'_, f32>| Vec3::new(v[0], v[1], v[2]);
    let normal = direction(normal);
    let tangent = direction(tangent);
    let bitangent = direction(bitangent);
    let spread = eigens.eigenvalues[axes[1]].max(0.).sqrt();
    let rough_mm = (eigens.eigenvalues[axes[0]].max(0.).sqrt()) * 1000.;

    let mut sectors = [false; 8];
    let mut colors = 0;
    let mut color_sum = Vec3::ZERO;
    let mut color_sq = 0.;
    let luma = Vec3::new(0.213, 0.715, 0.072);
    for (offset, [r, g, b, alpha]) in patch {
        if offset.dot(normal).abs() < RADIUS * 0.60 {
            let (x, y) = (offset.dot(tangent), offset.dot(bitangent));
            if x.hypot(y) > RADIUS * 0.34 {
                let heading = y.atan2(x) + std::f32::consts::PI;
                let sector = (heading * (8. / std::f32::consts::TAU)) as usize % 8;
                sectors[sector] = true;
            }
        }
        // Fusion's fallback tint represents a missed color sample.
        if alpha != 0 && [r, g, b] != [164, 186, 202] {
            let color = Vec3::new(f32::from(r), f32::from(g), f32::from(b));
            colors += 1;
            color_sum += color;
            color_sq += color.dot(luma).powi(2);
        }
    }

    let coverage = sectors.iter().filter(|&&present| present).count();
    let recorded = colors as f32 >= n * 0.65;
    let color = color_sum / colors.max(1) as f32;
    let contrast = (color_sq / colors.max(1) as f32 - color.dot(luma).powi(2))
        .max(0.)
        .sqrt();
    let warm = recorded && color.x - color.y > 10. && color.y - color.z > 5.;
    let even = rough_mm <= 3.;
    let texture = recorded && contrast > 12.;
    let sparse = coverage < 6 || spread < 0.012;
    let cue = format!(
        "{} nearby vertices · {:.1} mm deviation from a plane",
        count, rough_mm
    );
    let (hint, advice) = if sparse {
        (
            "Material uncertain. The patch has uneven coverage",
            "Try a second angle. Transparent or reflective surfaces can leave gaps, as can occlusion and sensor range",
        )
    } else if warm && even && texture {
        (
            "Wood-like appearance. Warm color variation and a mostly flat patch also occur on laminates and painted surfaces",
            "Use diffuse light to retain the color pattern and add an oblique view for surface shape",
        )
    } else if (4.0..=11.0).contains(&rough_mm) && texture {
        (
            "Fabric- or carpet-like appearance. Color variation and surface relief can also come from other textures or depth noise",
            "Capture a close, steady view with diffuse light. For fabric, keep folds and edges still",
        )
    } else if !recorded {
        (
            "Material uncertain. The scan has limited recorded color at this point",
            "Try diffuse light and a second view. Missing color or depth does not identify a material",
        )
    } else if even {
        (
            "Smooth, flat-looking surface. The scan cannot distinguish its material",
            "Try an oblique view if the depth drops out. Glass, water, and polished surfaces can give unreliable readings",
        )
    } else {
        (
            "Material uncertain. Curvature, nearby edges, and depth noise can all add apparent relief",
            "Try a closer view of an isolated patch, then compare another angle",
        )
    };
    format!("{hint}.\n{cue}.\n{advice}.")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fusion::Vertex;

    fn patch(raised: bool) -> Model {
        let mut model = Model::default();
        for y in -10_i32..=10 {
            for x in -10_i32..=10 {
                let band = (x + y).rem_euclid(3) as u8 * 29;
                model.vertices.push(Vertex {
                    position: [
                        x as f32 * 0.006,
                        y as f32 * 0.006,
                        if raised {
                            ((x + y).rem_euclid(3) - 1) as f32 * 0.008
                        } else {
                            0.
                        },
                    ],
                    color: [142 + band, 105 + band, 69 + band, 255],
                });
            }
        }
        model
    }

    #[test]
    fn describes_warm_flat_variation_as_wood_like() {
        let hint = inspect(&patch(false), Vec3::ZERO);
        assert!(hint.contains("Wood-like appearance"), "{hint}");
    }

    #[test]
    fn describes_relief_with_color_variation_as_fabric_like() {
        let hint = inspect(&patch(true), Vec3::ZERO);
        assert!(hint.contains("Fabric- or carpet-like appearance"), "{hint}");
    }

    #[test]
    fn notes_uncertainty_where_depth_is_missing() {
        let hint = inspect(&Model::default(), Vec3::ZERO);
        assert!(hint.contains("Material uncertain"), "{hint}");
        assert!(hint.contains("water"), "{hint}");
    }
}

use crate::fusion::{Model, Vertex};
use std::fs::File;
use std::io::{self, BufRead, BufReader, BufWriter, Write};
use std::path::Path;

const MAX_HEADER: usize = 64 * 1024;

pub fn save(path: &Path, model: &Model) -> io::Result<()> {
    save_impl(path, model, false)
}
pub fn save_new(path: &Path, model: &Model) -> io::Result<()> {
    save_impl(path, model, true)
}
fn save_impl(path: &Path, model: &Model, new: bool) -> io::Result<()> {
    validate_model(model)?;
    let extension = path
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    if !matches!(extension.as_str(), "ply" | "stl" | "obj") {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Choose PLY, STL or OBJ",
        ));
    }
    publish(path, new, |out| match extension.as_str() {
        "ply" => save_ply(out, model),
        "stl" => save_stl(out, model),
        "obj" => save_obj(out, model),
        _ => unreachable!(),
    })
}

// Publish only a fully flushed scan, including on overwrite. Staging on the
// same filesystem keeps rename atomic on local volumes.
fn publish(
    path: &Path,
    new: bool,
    write: impl FnOnce(&mut BufWriter<&mut File>) -> io::Result<()>,
) -> io::Result<()> {
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let mut stage = tempfile::NamedTempFile::new_in(parent)?;
    {
        let mut out = BufWriter::with_capacity(256 * 1024, stage.as_file_mut());
        write(&mut out)?;
        out.flush()?;
    }
    stage.as_file().sync_all()?;
    let result = if new {
        stage.persist_noclobber(path)
    } else {
        stage.persist(path)
    };
    result.map(|_| ()).map_err(|e| e.error)
}
pub fn load(path: &Path) -> io::Result<Model> {
    if !path
        .extension()
        .and_then(|s| s.to_str())
        .is_some_and(|s| s.eq_ignore_ascii_case("ply"))
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "only binary PLY files can be loaded",
        ));
    }
    load_ply(&mut BufReader::new(File::open(path)?))
}

fn validate_model(model: &Model) -> io::Result<()> {
    if model
        .vertices
        .iter()
        .any(|v| !v.position.iter().all(|x| x.is_finite()))
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "mesh contains a non-finite vertex",
        ));
    }
    if !model.indices.len().is_multiple_of(3)
        || model
            .indices
            .iter()
            .any(|&i| i as usize >= model.vertices.len())
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "mesh has invalid triangle indices",
        ));
    }
    Ok(())
}

fn save_ply(out: &mut impl Write, model: &Model) -> io::Result<()> {
    write!(out, "ply\nformat binary_little_endian 1.0\nelement vertex {}\nproperty float x\nproperty float y\nproperty float z\nproperty uchar red\nproperty uchar green\nproperty uchar blue\nproperty uchar alpha\nelement face {}\nproperty list uchar uint vertex_indices\nend_header\n", model.vertices.len(), model.indices.len() / 3)?;
    #[cfg(target_endian = "little")]
    out.write_all(bytemuck::cast_slice(&model.vertices))?;
    #[cfg(target_endian = "big")]
    for v in &model.vertices {
        for x in v.position {
            out.write_all(&x.to_le_bytes())?;
        }
        out.write_all(&v.color)?;
    }
    for face in model.indices.as_chunks::<3>().0 {
        out.write_all(&[3])?;
        for &i in face {
            out.write_all(&i.to_le_bytes())?;
        }
    }
    Ok(())
}

fn save_stl(out: &mut impl Write, model: &Model) -> io::Result<()> {
    let mut header = [0u8; 80];
    header[..22].copy_from_slice(b"Kinectic binary STL mm");
    out.write_all(&header)?;
    out.write_all(&((model.indices.len() / 3) as u32).to_le_bytes())?;
    for face in model.indices.as_chunks::<3>().0 {
        let a = model.vertices[face[0] as usize].position;
        let b = model.vertices[face[1] as usize].position;
        let c = model.vertices[face[2] as usize].position;
        let normal = normalized(cross(sub(b, a), sub(c, a)));
        for value in normal
            .into_iter()
            .chain(a.into_iter().map(|x| x * 1000.0))
            .chain(b.into_iter().map(|x| x * 1000.0))
            .chain(c.into_iter().map(|x| x * 1000.0))
        {
            out.write_all(&value.to_le_bytes())?;
        }
        out.write_all(&0u16.to_le_bytes())?;
    }
    Ok(())
}

fn save_obj(out: &mut impl Write, model: &Model) -> io::Result<()> {
    writeln!(
        out,
        "# Kinectic mesh; positions in meters; colors normalized to 0..1"
    )?;
    for v in &model.vertices {
        writeln!(
            out,
            "v {} {} {} {:.6} {:.6} {:.6}",
            v.position[0],
            v.position[1],
            v.position[2],
            v.color[0] as f32 / 255.0,
            v.color[1] as f32 / 255.0,
            v.color[2] as f32 / 255.0
        )?;
    }
    for f in model.indices.as_chunks::<3>().0 {
        writeln!(out, "f {} {} {}", f[0] + 1, f[1] + 1, f[2] + 1)?;
    }
    Ok(())
}

fn load_ply(reader: &mut impl BufRead) -> io::Result<Model> {
    let mut header = Vec::new();
    let mut line = Vec::new();
    let mut vertex_count = None;
    let mut face_count = None;
    let mut line_number = 0;
    loop {
        line.clear();
        let n = std::io::Read::take(&mut *reader, (MAX_HEADER - header.len() + 1) as u64)
            .read_until(b'\n', &mut line)?;
        if n == 0 {
            return invalid("truncated PLY header");
        }
        header.extend_from_slice(&line);
        if header.len() > MAX_HEADER {
            return invalid("PLY header is too large");
        }
        let text = std::str::from_utf8(&line)
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "PLY header is not UTF-8"))?
            .trim();
        if line_number == 0 && text != "ply" {
            return invalid("invalid PLY signature");
        }
        if text == "format binary_little_endian 1.0" { /* accepted encoding */ }
        if let Some(value) = text.strip_prefix("element vertex ") {
            vertex_count = Some(parse_count(value)?);
        }
        if let Some(value) = text.strip_prefix("element face ") {
            face_count = Some(parse_count(value)?);
        }
        line_number += 1;
        if text == "end_header" {
            break;
        }
    }
    let header_text = std::str::from_utf8(&header).unwrap();
    if !header_text
        .lines()
        .any(|l| l.trim() == "format binary_little_endian 1.0")
    {
        return invalid("PLY must use binary little-endian format");
    }
    let vertices = vertex_count
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "missing PLY vertex count"))?;
    let faces = face_count
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "missing PLY face count"))?;
    if !has_vertex_properties(header_text)
        || !header_text
            .lines()
            .any(|l| l.trim() == "property list uchar uint vertex_indices")
    {
        return invalid("PLY properties do not match the supported color mesh layout");
    }
    // Avoid trusting header counts for allocation: a tiny malformed file can
    // otherwise request an enormous reservation before the first read fails.
    let mut model = Model::default();
    for _ in 0..vertices {
        let mut buf = [0u8; 16];
        reader.read_exact(&mut buf)?;
        let position = [
            f32::from_le_bytes(buf[0..4].try_into().unwrap()),
            f32::from_le_bytes(buf[4..8].try_into().unwrap()),
            f32::from_le_bytes(buf[8..12].try_into().unwrap()),
        ];
        if !position.iter().all(|x| x.is_finite()) {
            return invalid("PLY contains a non-finite vertex");
        }
        model.vertices.push(Vertex {
            position,
            color: buf[12..16].try_into().unwrap(),
        });
    }
    for _ in 0..faces {
        let mut count = [0];
        reader.read_exact(&mut count)?;
        if count[0] != 3 {
            return invalid("only triangular PLY faces are supported");
        }
        for _ in 0..3 {
            let mut buf = [0; 4];
            reader.read_exact(&mut buf)?;
            let index = u32::from_le_bytes(buf);
            if index as usize >= vertices {
                return invalid("PLY face index is out of bounds");
            }
            model.indices.push(index);
        }
    }
    Ok(model)
}

fn has_vertex_properties(header: &str) -> bool {
    let expected = [
        "property float x",
        "property float y",
        "property float z",
        "property uchar red",
        "property uchar green",
        "property uchar blue",
        "property uchar alpha",
    ];
    let lines: Vec<_> = header.lines().map(str::trim).collect();
    let Some(start) = lines
        .iter()
        .position(|l| *l == "element vertex 0" || l.starts_with("element vertex "))
    else {
        return false;
    };
    expected
        .iter()
        .enumerate()
        .all(|(i, p)| lines.get(start + 1 + i) == Some(p))
}

fn parse_count(s: &str) -> io::Result<usize> {
    s.parse()
        .map_err(|_| invalid_error("invalid PLY element count"))
}
fn invalid<T>(message: &str) -> io::Result<T> {
    Err(invalid_error(message))
}
fn invalid_error(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}
fn sub(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}
fn cross(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}
fn normalized(v: [f32; 3]) -> [f32; 3] {
    let n = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
    if n > 0.0 {
        [v[0] / n, v[1] / n, v[2] / n]
    } else {
        [0.0; 3]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> Model {
        Model {
            vertices: vec![
                Vertex {
                    position: [1.0, 2.0, 3.0],
                    color: [12, 34, 56, 255],
                },
                Vertex {
                    position: [2.0, 2.0, 3.0],
                    color: [64, 80, 96, 255],
                },
                Vertex {
                    position: [1.0, 3.0, 3.0],
                    color: [128, 160, 192, 255],
                },
            ],
            indices: vec![0, 1, 2],
        }
    }

    #[test]
    fn failed_write_keeps_previous_scan_and_cleans_staging_file() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("scan.ply");
        save_new(&path, &sample()).unwrap();
        assert_eq!(
            save_new(&path, &sample()).unwrap_err().kind(),
            io::ErrorKind::AlreadyExists
        );
        assert!(publish(&path, false, |out| {
            out.write_all(b"incomplete")?;
            Err(io::Error::other("simulated disk failure"))
        })
        .is_err());
        assert_eq!(load(&path).unwrap().vertices.len(), 3);
        assert_eq!(std::fs::read_dir(root.path()).unwrap().count(), 1);
        save(&path, &sample()).unwrap();
    }
    #[test]
    fn binary_ply_round_trip_preserves_metric_geometry_and_color() {
        let mut data = Vec::new();
        save_ply(&mut data, &sample()).unwrap();
        let result = load_ply(&mut BufReader::new(data.as_slice())).unwrap();
        assert_eq!(result.indices, vec![0, 1, 2]);
        for (a, b) in result.vertices.iter().zip(sample().vertices) {
            assert_eq!(a.position, b.position);
            assert_eq!(a.color, b.color);
        }
    }

    #[test]
    fn stl_serializes_meter_positions_as_millimeters() {
        let mut bytes = Vec::new();
        save_stl(&mut bytes, &sample()).unwrap();
        let vertex_x = f32::from_le_bytes(bytes[96..100].try_into().unwrap());
        assert_eq!(vertex_x, 1000.0);
        assert_eq!(u32::from_le_bytes(bytes[80..84].try_into().unwrap()), 1);
    }
}

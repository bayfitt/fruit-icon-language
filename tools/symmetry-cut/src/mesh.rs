// SPDX-License-Identifier: 0BSD
use anyhow::{bail, ensure, Context, Result};
use parry3d_f64::na::Vector3;
use serde_json::json;
use std::{
    fs,
    io::{BufWriter, Write},
    path::{Path, PathBuf},
    process::Command,
};

pub use crate::clip::Triangle;

pub fn extension(path: &Path) -> Option<&'static str> {
    match path.extension()?.to_str()?.to_ascii_lowercase().as_str() {
        "glb" => Some("glb"),
        "stl" => Some("stl"),
        _ => None,
    }
}

fn stl_faces(data: &[u8]) -> Option<&[[u8; 50]]> {
    let (header, body) = data.split_at_checked(84)?;
    let count = u32::from_le_bytes(header[80..84].try_into().unwrap()) as usize;
    let (faces, rest) = body.as_chunks();
    (faces.len() == count && rest.is_empty()).then_some(faces)
}

fn binary_stl(faces: &[[u8; 50]]) -> Result<Vec<Triangle>> {
    ensure!(!faces.is_empty(), "binary STL has no triangles");
    faces
        .iter()
        .map(|face| {
            let vertex = |v: usize| {
                std::array::from_fn(|axis| {
                    let start = 12 + 12 * v + 4 * axis;
                    f32::from_le_bytes(face[start..start + 4].try_into().unwrap()) as f64
                })
            };
            let tri = [vertex(0), vertex(1), vertex(2)];
            ensure!(
                tri.iter().flatten().all(|v| v.is_finite()),
                "STL has a non-finite vertex"
            );
            Ok(tri)
        })
        .collect()
}

fn converted_stl(path: &Path, kind: &str, sculta: &Path) -> Result<Vec<Triangle>> {
    let scratch = tempfile::tempdir().context("create import directory")?;
    let input = format!("source.{kind}");
    fs::copy(path, scratch.path().join(&input)).context("stage source mesh")?;
    let unit = if kind == "glb" { "m" } else { "mm" };
    fs::write(
        scratch.path().join("import.sculta"),
        format!("units(\"{unit}\")\nsource = load(\"{input}\")\n"),
    )?;
    let executable = if sculta.components().count() > 1 {
        fs::canonicalize(sculta).context("resolve Sculta executable")?
    } else {
        PathBuf::from(sculta)
    };
    let run = Command::new(executable)
        .current_dir(scratch.path())
        .args([
            "eval",
            "--no-strict",
            "--out",
            "source-binary.stl",
            "import.sculta",
        ])
        .output()
        .context("start Sculta for GLB or ASCII STL import")?;
    let packed = scratch.path().join("source-binary.stl");
    if !packed.is_file() {
        let detail = String::from_utf8_lossy(if run.stderr.is_empty() {
            &run.stdout
        } else {
            &run.stderr
        });
        bail!(
            "Sculta did not export the source mesh: {}",
            detail.trim().chars().take(600).collect::<String>()
        );
    }
    let data = fs::read(packed)?;
    let faces = stl_faces(&data).context("Sculta export has an invalid binary STL length")?;
    binary_stl(faces)
}

pub fn load(path: &Path, sculta: &Path) -> Result<(Vec<Triangle>, &'static str)> {
    match extension(path) {
        Some("glb") => {
            let mut triangles = converted_stl(path, "glb", sculta)?;
            // Restore the GLB world frame after import through Sculta's Z-up STL.
            for point in triangles.iter_mut().flatten() {
                let [x, y, z] = *point;
                *point = [x, z, -y];
            }
            Ok((triangles, "original GLB world coordinates, Y-up metres"))
        }
        Some("stl") => {
            let data = fs::read(path)?;
            let triangles = if let Some(faces) = stl_faces(&data) {
                binary_stl(faces)?
            } else {
                drop(data);
                converted_stl(path, "stl", sculta)?
            };
            Ok((triangles, "original STL axes and units"))
        }
        _ => bail!("supported inputs are GLB and STL"),
    }
}

fn normal(tri: &Triangle) -> Option<Vector3<f64>> {
    // Compute normals using the coordinates that are written to the output.
    let [a, b, c] = tri.map(|p| Vector3::from(p.map(|v| f64::from(v as f32))));
    let cross = (b - a).cross(&(c - a));
    let length = cross.norm();
    (length.is_finite() && length > 0.0).then(|| cross / length)
}

pub fn write_stl(path: &Path, tris: &mut Vec<Triangle>) -> Result<()> {
    tris.retain(|tri| normal(tri).is_some());
    ensure!(!tris.is_empty(), "cut has no nondegenerate triangles");
    let count = u32::try_from(tris.len()).context("STL triangle count exceeds u32")?;
    let mut writer = BufWriter::new(fs::File::create(path)?);
    let mut header = [0u8; 80];
    let name = b"symmetry-cut v0.1 triangle slice";
    header[..name.len()].copy_from_slice(name);
    writer.write_all(&header)?;
    writer.write_all(&count.to_le_bytes())?;
    for tri in tris {
        let n = normal(tri).unwrap();
        let normal = [n.x, n.y, n.z];
        for v in normal.into_iter().chain(tri.iter().flatten().copied()) {
            let v = v as f32;
            ensure!(v.is_finite(), "cut coordinates exceed STL precision range");
            writer.write_all(&v.to_le_bytes())?;
        }
        writer.write_all(&[0, 0])?;
    }
    writer.flush()?;
    Ok(())
}

pub fn write_glb(path: &Path, tris: &mut Vec<Triangle>) -> Result<()> {
    tris.retain(|tri| normal(tri).is_some());
    ensure!(!tris.is_empty(), "cut has no nondegenerate triangles");
    let count = tris.len().checked_mul(3).context("vertex count overflow")?;
    let part_len = count
        .checked_mul(12)
        .context("position buffer length overflow")?;
    let binary_len = part_len
        .checked_mul(2)
        .context("GLB buffer length overflow")?;
    let mut min = [f32::INFINITY; 3];
    let mut max = [f32::NEG_INFINITY; 3];
    for point in tris.iter().flatten() {
        for axis in 0..3 {
            let value = point[axis] as f32;
            ensure!(
                value.is_finite(),
                "cut coordinates exceed GLB precision range"
            );
            min[axis] = min[axis].min(value);
            max[axis] = max[axis].max(value);
        }
    }
    let mut doc = serde_json::to_vec(&json!({
        "asset":{"version":"2.0","generator":"symmetry-cut 0.1.0"},
        "scene":0,"scenes":[{"nodes":[0]}],"nodes":[{"mesh":0}],
        "meshes":[{"primitives":[{"attributes":{"POSITION":0,"NORMAL":1},"mode":4}]}],
        "buffers":[{"byteLength":binary_len}],
        "bufferViews":[
            {"buffer":0,"byteOffset":0,"byteLength":part_len,"target":34962},
            {"buffer":0,"byteOffset":part_len,"byteLength":part_len,"target":34962}
        ],
        "accessors":[
            {"bufferView":0,"componentType":5126,"count":count,"type":"VEC3","min":min,"max":max},
            {"bufferView":1,"componentType":5126,"count":count,"type":"VEC3"}
        ]
    }))?;
    doc.resize(doc.len().next_multiple_of(4), b' ');
    let total = u32::try_from(28 + doc.len() + binary_len).context("GLB exceeds its size limit")?;
    let mut writer = BufWriter::new(fs::File::create(path)?);
    for field in [0x4654_6c67, 2, total, doc.len() as u32, 0x4e4f_534a] {
        writer.write_all(&field.to_le_bytes())?;
    }
    writer.write_all(&doc)?;
    writer.write_all(&(binary_len as u32).to_le_bytes())?;
    writer.write_all(&0x004e_4942u32.to_le_bytes())?;
    for value in tris.iter().flatten().flatten() {
        writer.write_all(&(*value as f32).to_le_bytes())?;
    }
    for tri in tris {
        let n = normal(tri).unwrap();
        for _ in 0..3 {
            for value in [n.x, n.y, n.z] {
                writer.write_all(&(value as f32).to_le_bytes())?;
            }
        }
    }
    writer.flush()?;
    Ok(())
}

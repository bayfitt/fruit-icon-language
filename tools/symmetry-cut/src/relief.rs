// SPDX-License-Identifier: 0BSD
use anyhow::{ensure, Context, Result};
use clap::{Args, ValueEnum};
use gltf::{
    accessor::{DataType, Dimensions},
    binary::{Glb, Header},
    mesh::{Mode, Primitive, Semantic},
    Accessor, Document,
};
use parry3d_f64::na::Vector3;
use serde::Serialize;
use serde_json::{json, Value};
use std::{
    borrow::Cow,
    collections::{btree_map::Entry, BTreeMap},
    fs::File,
    io::{BufWriter, Write},
    path::Path,
};

#[derive(Clone, Copy, Serialize, ValueEnum)]
#[serde(rename_all = "lowercase")]
enum Preset {
    #[value(alias = "a")]
    Slim,
    #[value(alias = "b")]
    Even,
    #[value(alias = "c")]
    Recess,
    #[value(alias = "d")]
    Deep,
}

#[derive(Args)]
pub struct Options {
    /// Slim (A), even (B), recess (C), or deep (D).
    #[arg(long, value_enum, default_value = "even", ignore_case = true)]
    preset: Preset,
    /// Target width in millimetres. Height follows the input proportions.
    #[arg(long, default_value_t = 32.0)]
    width_mm: f64,
    /// Override the preset's peak relief height in millimetres.
    #[arg(long)]
    depth_mm: Option<f64>,
    /// Override the preset's depth curve. Zero is linear. Positive values expand low depths.
    #[arg(long, allow_negative_numbers = true)]
    curve_strength: Option<f64>,
}

#[derive(Clone, Copy, Serialize)]
pub struct Settings {
    preset: Preset,
    width_mm: f64,
    depth_mm: f64,
    curve_strength: f64,
}

impl Options {
    pub fn resolve(&self) -> Result<Settings> {
        let (depth, strength) = match self.preset {
            Preset::Slim => (2.0, 0.0),
            Preset::Even => (3.5, 0.0),
            Preset::Recess => (3.5, 1.5),
            Preset::Deep => (5.0, 0.0),
        };
        let depth_mm = self.depth_mm.unwrap_or(depth);
        let curve_strength = self.curve_strength.unwrap_or(strength);
        for (name, mm) in [("width", self.width_mm), ("depth", depth_mm)] {
            let metres = (mm / 1000.0) as f32;
            ensure!(
                metres.is_finite() && metres > 0.0,
                "{name} must be positive and representable in GLB coordinates"
            );
        }
        ensure!(
            curve_strength.is_finite() && (-curve_strength).exp().is_finite(),
            "curve strength must have a finite exponential"
        );
        Ok(Settings {
            preset: self.preset,
            width_mm: self.width_mm,
            depth_mm,
            curve_strength,
        })
    }
}

#[derive(Serialize)]
pub struct Geometry {
    width_mm: f64,
    height_mm: f64,
    depth_mm: f64,
    primitives: usize,
    images: usize,
}

struct Shape {
    low: Vector3<f64>,
    high: Vector3<f64>,
    scale: f64,
    depth: f64,
    strength: f64,
}

fn curve(t: f64, strength: f64) -> (f64, f64) {
    if strength == 0.0 {
        return (t, 1.0);
    }
    let denominator = -(-strength).exp_m1();
    (
        -(-strength * t).exp_m1() / denominator,
        (strength / denominator) * (-strength * t).exp(),
    )
}

impl Shape {
    fn new(positions: impl Iterator<Item = [f32; 3]>, settings: Settings) -> Result<Self> {
        let mut low = Vector3::repeat(f64::INFINITY);
        let mut high = Vector3::repeat(f64::NEG_INFINITY);
        for point in positions {
            let point = Vector3::from(point.map(f64::from));
            ensure!(point.iter().all(|c| c.is_finite()), "non-finite position");
            low = low.inf(&point);
            high = high.sup(&point);
        }
        let span = high - low;
        ensure!(
            span.iter().all(|v| v.is_finite() && *v > 0.0),
            "relief requires a nonzero width, height, and +Z depth"
        );
        Ok(Self {
            low,
            high,
            scale: (settings.width_mm / 1000.0) / span.x,
            depth: settings.depth_mm / 1000.0,
            strength: settings.curve_strength,
        })
    }

    fn point(&self, point: [f32; 3]) -> Result<([f32; 3], f64)> {
        let center = (self.low + self.high) * 0.5;
        let span = self.high.z - self.low.z;
        let point = Vector3::from(point.map(f64::from));
        let (depth, slope) = curve((point.z - self.low.z) / span, self.strength);
        let derivative = (self.depth / span) * slope;
        let position = [
            ((point.x - center.x) * self.scale) as f32,
            ((point.y - center.y) * self.scale) as f32,
            (depth * self.depth) as f32,
        ];
        ensure!(
            derivative.is_finite() && derivative > 0.0 && position.iter().all(|c| c.is_finite()),
            "relief settings exceed the numerical range for this asset"
        );
        Ok((position, derivative))
    }
}

fn unit(vector: Vector3<f64>) -> Result<Vector3<f64>> {
    let length = vector.norm();
    ensure!(
        length.is_finite() && length > 0.0,
        "invalid normal or tangent"
    );
    Ok(vector / length)
}

fn normal(input: [f32; 3], scale: f64, slope: f64) -> Result<Vector3<f64>> {
    let [x, y, z] = input.map(f64::from);
    unit(Vector3::new(x / scale, y / scale, z / slope))
}

fn tangent(input: [f32; 4], normal: Vector3<f64>, scale: f64, slope: f64) -> Result<[f32; 4]> {
    let [x, y, z, sign] = input.map(f64::from);
    ensure!(sign == -1.0 || sign == 1.0, "invalid tangent handedness");
    let mapped = Vector3::new(x * scale, y * scale, z * slope);
    let orthogonal = unit(mapped - normal * normal.dot(&mapped))?;
    Ok([
        orthogonal.x as f32,
        orthogonal.y as f32,
        orthogonal.z as f32,
        input[3],
    ])
}

fn validate_static(document: &Document, source: &[u8]) -> Result<()> {
    let mut buffers = document.buffers();
    let buffer = buffers.next().context("GLB has no embedded buffer")?;
    ensure!(
        matches!(buffer.source(), gltf::buffer::Source::Bin) && buffers.next().is_none(),
        "relief needs one embedded GLB buffer"
    );
    ensure!(
        source
            .len()
            .checked_sub(buffer.length())
            .is_some_and(|pad| pad < 4),
        "GLB buffer length does not match its payload"
    );
    for view in document.views() {
        ensure!(
            view.offset()
                .checked_add(view.length())
                .is_some_and(|end| end <= buffer.length()),
            "buffer view {} exceeds the embedded buffer",
            view.index()
        );
    }
    for image in document.images() {
        if let gltf::image::Source::Uri { uri, .. } = image.source() {
            ensure!(uri.starts_with("data:"), "embed the textures before export");
        }
    }
    ensure!(
        document.animations().next().is_none() && document.skins().next().is_none(),
        "bake animations and skins before generating relief"
    );
    let identity = [
        [1.0, 0.0, 0.0, 0.0],
        [0.0, 1.0, 0.0, 0.0],
        [0.0, 0.0, 1.0, 0.0],
        [0.0, 0.0, 0.0, 1.0],
    ];
    ensure!(
        document
            .nodes()
            .all(|node| node.transform().matrix() == identity),
        "bake node transforms before generating relief"
    );
    for name in &document.as_json().extensions_used {
        ensure!(
            !matches!(
                name.as_str(),
                "KHR_draco_mesh_compression"
                    | "EXT_meshopt_compression"
                    | "EXT_mesh_gpu_instancing"
            ),
            "export without {name} before generating relief"
        );
    }
    Ok(())
}

fn validate_layout(accessor: &Accessor<'_>) -> Result<()> {
    let view = accessor
        .view()
        .context("accessor needs an embedded buffer view")?;
    ensure!(
        accessor.sparse().is_none() && accessor.count() > 0,
        "geometry accessors must be nonempty and densely stored"
    );
    let size = accessor.size();
    let stride = view.stride().unwrap_or(size);
    let end = stride
        .checked_mul(accessor.count() - 1)
        .and_then(|last| last.checked_add(size))
        .and_then(|bytes| bytes.checked_add(accessor.offset()));
    ensure!(
        stride >= size && end.is_some_and(|end| end <= view.length()),
        "accessor {} exceeds its buffer view or has an invalid stride",
        accessor.index()
    );
    Ok(())
}

fn validate_float(accessor: &Accessor<'_>, shape: Dimensions) -> Result<()> {
    ensure!(
        accessor.data_type() == DataType::F32
            && accessor.dimensions() == shape
            && !accessor.normalized(),
        "relief requires floating-point position, normal, and tangent data"
    );
    validate_layout(accessor)
}

fn validate_primitive(primitive: &Primitive<'_>, count: usize, source: &[u8]) -> Result<()> {
    ensure!(
        primitive.mode() == Mode::Triangles && primitive.morph_targets().next().is_none(),
        "relief requires triangle lists with baked morph targets"
    );
    let mut corner_count = count;
    if let Some(indices) = primitive.indices() {
        validate_layout(&indices)?;
        ensure!(
            indices.dimensions() == Dimensions::Scalar
                && matches!(
                    indices.data_type(),
                    DataType::U8 | DataType::U16 | DataType::U32
                ),
            "invalid triangle index storage"
        );
        let user_data = primitive.reader(|_| Some(source));
        let mut index_values = user_data
            .read_indices()
            .context("read triangle indices")?
            .into_u32();
        ensure!(
            index_values.all(|index| (index as usize) < count),
            "triangle index exceeds the vertex count"
        );
        corner_count = indices.count();
    }
    ensure!(
        corner_count >= 3 && corner_count.is_multiple_of(3),
        "invalid triangle corner count"
    );
    Ok(())
}

fn append_vectors<const N: usize>(
    model: &mut Value,
    payload: &mut Vec<u8>,
    vectors: &[[f32; N]],
    position: bool,
) -> usize {
    let offset = payload.len();
    for value in vectors.iter().flatten() {
        payload.extend_from_slice(&value.to_le_bytes());
    }
    let views = model["bufferViews"].as_array_mut().unwrap();
    let view = views.len();
    views.push(json!({
        "buffer":0, "byteOffset":offset, "byteLength":payload.len()-offset, "target":34962,
    }));
    let accessors = model["accessors"].as_array_mut().unwrap();
    let index = accessors.len();
    let mut accessor = json!({
        "bufferView":view, "componentType":5126, "count":vectors.len(),
        "type":if N == 3 { "VEC3" } else { "VEC4" },
    });
    if position {
        let mut low = [f32::INFINITY; N];
        let mut high = [f32::NEG_INFINITY; N];
        for row in vectors {
            for axis in 0..N {
                low[axis] = low[axis].min(row[axis]);
                high[axis] = high[axis].max(row[axis]);
            }
        }
        accessor["min"] = json!(&low[..]);
        accessor["max"] = json!(&high[..]);
    }
    accessors.push(accessor);
    index
}

pub fn write(source: &[u8], settings: Settings, path: &Path) -> Result<Geometry> {
    let length = source.get(8..12).context("incomplete GLB header")?;
    ensure!(
        u32::from_le_bytes(length.try_into().unwrap()) as usize == source.len(),
        "invalid GLB length"
    );
    let glb = Glb::from_slice(source).context("read source GLB")?;
    let binary = glb.bin.as_deref().context("GLB has no BIN chunk")?;
    ensure!(
        source.len() == 28 + glb.json.len() + binary.len()
            && glb.json.len().is_multiple_of(4)
            && binary.len().is_multiple_of(4),
        "expected aligned JSON and BIN chunks"
    );
    let document =
        Document::from_json(serde_json::from_slice(&glb.json)?).context("validate source GLB")?;
    validate_static(&document, binary)?;

    let mut positions = BTreeMap::new();
    for mesh in document.meshes() {
        for primitive in mesh.primitives() {
            let accessor = primitive
                .get(&Semantic::Positions)
                .context("mesh has no positions")?;
            let index = accessor.index();
            validate_primitive(&primitive, accessor.count(), binary)?;
            if let Entry::Vacant(entry) = positions.entry(index) {
                validate_float(&accessor, Dimensions::Vec3)?;
                let reader = primitive.reader(|_| Some(binary));
                let vertices: Vec<_> = reader
                    .read_positions()
                    .context("read source positions")?
                    .collect();
                entry.insert(vertices);
            }
        }
    }
    let shape = Shape::new(positions.values().flatten().copied(), settings)?;

    // Append geometry derived from the original accessors. Existing bytes and
    // references remain valid even when vertex attributes share a buffer view.
    let mut model: Value = serde_json::from_slice(&glb.json)?;
    let mut payload = binary.to_vec();
    let mut mapped = BTreeMap::new();
    for (index, vertices) in positions {
        let (points, slopes): (Vec<_>, Vec<_>) = vertices
            .into_iter()
            .map(|point| shape.point(point))
            .collect::<Result<Vec<_>>>()?
            .into_iter()
            .unzip();
        let accessor = append_vectors(&mut model, &mut payload, &points, true);
        mapped.insert(index, (accessor, slopes));
    }

    let mut primitives = 0;
    for mesh in document.meshes() {
        for primitive in mesh.primitives() {
            primitives += 1;
            let positions = primitive.get(&Semantic::Positions).unwrap();
            let (mapped_position, slopes) = &mapped[&positions.index()];
            let mesh_index = mesh.index();
            let primitive_index = primitive.index();
            model["meshes"][mesh_index]["primitives"][primitive_index]["attributes"]["POSITION"] =
                json!(mapped_position);

            let reader = primitive.reader(|_| Some(binary));
            let normals = if let Some(accessor) = primitive.get(&Semantic::Normals) {
                validate_float(&accessor, Dimensions::Vec3)?;
                ensure!(
                    accessor.count() == positions.count(),
                    "normal count must match positions"
                );
                let values: Vec<_> = reader
                    .read_normals()
                    .context("read source normals")?
                    .zip(slopes)
                    .map(|(point, &slope)| normal(point, shape.scale, slope))
                    .collect::<Result<_>>()?;
                let bytes: Vec<_> = values
                    .iter()
                    .map(|v| [v.x as f32, v.y as f32, v.z as f32])
                    .collect();
                let index = append_vectors(&mut model, &mut payload, &bytes, false);
                model["meshes"][mesh_index]["primitives"][primitive_index]["attributes"]
                    ["NORMAL"] = json!(index);
                Some(values)
            } else {
                None
            };
            if let Some(accessor) = primitive.get(&Semantic::Tangents) {
                validate_float(&accessor, Dimensions::Vec4)?;
                ensure!(
                    accessor.count() == positions.count(),
                    "tangent count must match positions"
                );
                let normals = normals.context("tangent data requires normals")?;
                let values: Vec<_> = reader
                    .read_tangents()
                    .context("read source tangents")?
                    .zip(normals)
                    .zip(slopes)
                    .map(|((point, normal), &slope)| tangent(point, normal, shape.scale, slope))
                    .collect::<Result<_>>()?;
                let index = append_vectors(&mut model, &mut payload, &values, false);
                model["meshes"][mesh_index]["primitives"][primitive_index]["attributes"]
                    ["TANGENT"] = json!(index);
            }
        }
    }
    model["buffers"][0]["byteLength"] = json!(payload.len());
    let document_json = serde_json::to_vec(&model)?;
    let length = u32::try_from(28 + document_json.len().next_multiple_of(4) + payload.len())
        .context("relief exceeds the GLB size limit")?;
    let output = Glb {
        header: Header {
            magic: *b"glTF",
            version: 2,
            length,
        },
        json: Cow::Borrowed(&document_json),
        bin: Some(Cow::Borrowed(&payload)),
    };
    let mut writer = BufWriter::new(File::create(path)?);
    output.to_writer(&mut writer).context("write relief GLB")?;
    writer.flush()?;
    Ok(Geometry {
        width_mm: settings.width_mm,
        height_mm: (shape.high.y - shape.low.y) * shape.scale * 1000.0,
        depth_mm: settings.depth_mm,
        primitives,
        images: document.images().len(),
    })
}

#[cfg(test)]
mod tests {
    use super::{curve, normal, tangent};
    use parry3d_f64::na::Vector3;

    #[test]
    fn relief_curve_keeps_endpoints_and_expands_lower_depths() {
        assert_eq!(curve(0.5, 0.0), (0.5, 1.0));
        assert_eq!(curve(0.0, 1.5).0, 0.0);
        assert_eq!(curve(1.0, 1.5).0, 1.0);
        assert!((curve(0.5, 1.5).0 - 0.679178699175393).abs() < 1e-12);
        assert!(curve(0.0, 1.5).1 > 1.0 && curve(1.0, 1.5).1 < 1.0);
    }

    #[test]
    fn relief_transforms_tangent_and_normal_with_positive_handedness() {
        let n = normal([0.0, -1.0, 1.0], 0.5, 0.25).unwrap();
        let t = tangent([0.0, 1.0, 1.0, -1.0], n, 0.5, 0.25).unwrap();
        let tangent = Vector3::new(t[0].into(), t[1].into(), t[2].into());
        assert!(n.dot(&tangent).abs() < 1e-7);
        assert!((tangent.norm() - 1.0).abs() < 1e-7);
        assert!(tangent.z < tangent.y);
        assert_eq!(t[3], -1.0);
    }
}

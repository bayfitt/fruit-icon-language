// SPDX-License-Identifier: 0BSD
use gltf::binary::{Glb, Header};
use serde_json::{json, Value};
use std::{borrow::Cow, fs, path::Path, process::Command};

const PIXEL: [u8; 69] = [
    0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x48, 0x44, 0x52,
    0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x02, 0x00, 0x00, 0x00, 0x90, 0x77, 0x53,
    0xde, 0x00, 0x00, 0x00, 0x0c, 0x49, 0x44, 0x41, 0x54, 0x78, 0x9c, 0x63, 0x30, 0x90, 0x08, 0x06,
    0x00, 0x01, 0x17, 0x00, 0x9c, 0x3d, 0x4c, 0x19, 0x43, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45, 0x4e,
    0x44, 0xae, 0x42, 0x60, 0x82,
];

fn fixture(translated: bool) -> Vec<u8> {
    let mut data = Vec::new();
    let slope = std::f32::consts::FRAC_1_SQRT_2;
    for (point, uv) in [
        ([-1.0_f32, -2.0, 0.0], [0.0, 0.0]),
        ([1.0, -2.0, 2.0], [1.0, 0.0]),
        ([-1.0, 2.0, 2.0], [0.0, 1.0]),
        ([1.0, 2.0, 4.0], [1.0, 1.0]),
    ] {
        for value in point
            .into_iter()
            .chain([-2.0 / 3.0, -1.0 / 3.0, 2.0 / 3.0])
            .chain([slope, 0.0, slope, -1.0])
            .chain(uv)
        {
            data.extend_from_slice(&value.to_le_bytes());
        }
    }
    let indices_offset = data.len();
    for index in [0_u16, 1, 2, 1, 3, 2] {
        data.extend_from_slice(&index.to_le_bytes());
    }
    let image_offset = data.len();
    data.extend_from_slice(&PIXEL);
    let mut document = json!({
        "asset":{"version":"2.0"},
        "scene":0,"scenes":[{"nodes":[0]}],"nodes":[{"mesh":0}],
        "meshes":[{"primitives":[{"indices":4, "material":0,
            "attributes":{"POSITION":0, "NORMAL":1, "TANGENT":2, "TEXCOORD_0":3}}]}],
        "materials":[{"pbrMetallicRoughness":{"baseColorTexture":{"index":0}}}],
        "textures":[{"source":0}], "images":[{"bufferView":2,"mimeType":"image/png"}],
        "buffers":[{"byteLength":data.len()}],
        "bufferViews":[
            {"buffer":0,"byteLength":indices_offset,"byteStride":48,"target":34962},
            {"buffer":0,"byteOffset":indices_offset,"byteLength":12,"target":34963},
            {"buffer":0,"byteOffset":image_offset,"byteLength":PIXEL.len()}
        ],
        "accessors":[
            {"bufferView":0,"componentType":5126,"count":4,"type":"VEC3",
                "min":[-1,-2,0],"max":[1,2,4]},
            {"bufferView":0,"byteOffset":12,"componentType":5126,"count":4,"type":"VEC3"},
            {"bufferView":0,"byteOffset":24,"componentType":5126,"count":4,"type":"VEC4"},
            {"bufferView":0,"byteOffset":40,"componentType":5126,"count":4,"type":"VEC2"},
            {"bufferView":1,"componentType":5123,"count":6,"type":"SCALAR"}
        ]
    });
    if translated {
        document["nodes"][0]["translation"] = json!([0, 0, 1]);
    }
    Glb {
        header: Header {
            magic: *b"glTF",
            version: 2,
            length: 0,
        },
        json: Cow::Owned(serde_json::to_vec(&document).unwrap()),
        bin: Some(Cow::Owned(data)),
    }
    .to_vec()
    .unwrap()
}

fn run(input: &Path, destination: &Path, options: &[&str], success: bool) -> Value {
    let output = Command::new(env!("CARGO_BIN_EXE_symmetry-cut"))
        .arg("relief")
        .arg(input)
        .arg("--output-dir")
        .arg(destination)
        .args(options)
        .output()
        .unwrap();
    assert_eq!(
        output.status.success(),
        success,
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).unwrap()
}

fn check_mesh(original: &[u8], result: &[u8], width: f32, depth: f32, middle: f32) {
    let original = Glb::from_slice(original).unwrap();
    let output = Glb::from_slice(result).unwrap();
    let before: Value = serde_json::from_slice(&original.json).unwrap();
    let after: Value = serde_json::from_slice(&output.json).unwrap();
    for field in ["images", "textures", "materials", "nodes"] {
        assert_eq!(before[field], after[field]);
    }
    let before = &before["meshes"][0]["primitives"][0];
    let after = &after["meshes"][0]["primitives"][0];
    assert_eq!(before["indices"], after["indices"]);
    assert_eq!(
        before["attributes"]["TEXCOORD_0"],
        after["attributes"]["TEXCOORD_0"]
    );
    assert!(output.bin.unwrap().starts_with(&original.bin.unwrap()));

    let output = gltf::Gltf::from_slice(result).unwrap();
    let primitive = output.meshes().next().unwrap().primitives().next().unwrap();
    let reader = primitive.reader(|_| output.blob.as_deref());
    let p: Vec<_> = reader.read_positions().unwrap().collect();
    assert!((p[1][0] - p[0][0] - width).abs() < 1e-7);
    assert!((p[2][1] - p[0][1] - 2.0 * width).abs() < 1e-7);
    assert!(p[0][2].abs() < 1e-8 && (p[3][2] - depth).abs() < 1e-8);
    assert!((p[1][2] - middle).abs() < 1e-8);
    for (n, t) in reader
        .read_normals()
        .unwrap()
        .zip(reader.read_tangents().unwrap())
    {
        let dot = n.iter().zip(t).map(|(a, b)| a * b).sum::<f32>();
        assert!(dot.abs() < 1e-6);
        assert_eq!(t[3], -1.0);
    }
}

#[test]
fn presets_and_overrides_preserve_assets_and_repeat_exactly() {
    let scratch = tempfile::tempdir().unwrap();
    let input = scratch.path().join("face.glb");
    let original = fixture(false);
    fs::write(&input, &original).unwrap();
    for (name, depth, mid_fraction) in [
        ("A", 0.002, 0.5),
        ("B", 0.0035, 0.5),
        ("C", 0.0035, 0.679_178_7),
        ("D", 0.005, 0.5),
    ] {
        let first = scratch.path().join(format!("{name}-first"));
        let repeat = scratch.path().join(format!("{name}-repeat"));
        run(&input, &first, &["--preset", name], true);
        run(&input, &repeat, &["--preset", name], true);
        for file in ["relief.glb", "relief.json"] {
            assert_eq!(
                fs::read(first.join("face.glb").join(file)).unwrap(),
                fs::read(repeat.join("face.glb").join(file)).unwrap(),
            );
        }
        let result = fs::read(first.join("face.glb/relief.glb")).unwrap();
        check_mesh(&original, &result, 0.032, depth, depth * mid_fraction);
    }

    let custom = scratch.path().join("custom");
    run(
        &input,
        &custom,
        &[
            "--width-mm",
            "21",
            "--depth-mm",
            "4.25",
            "--curve-strength",
            "-1.5",
        ],
        true,
    );
    let result = fs::read(custom.join("face.glb/relief.glb")).unwrap();
    check_mesh(
        &original,
        &result,
        0.021,
        0.00425,
        0.00425 * (1.0 - 0.679_178_7),
    );
    assert_eq!(fs::read(input).unwrap(), original);
}

#[test]
fn rejects_unbaked_and_invalid_assets_without_losing_the_batch() {
    let scratch = tempfile::tempdir().unwrap();
    let input = scratch.path().join("models");
    let output = input.join("reliefs");
    fs::create_dir(&input).unwrap();
    fs::write(input.join("good.glb"), fixture(false)).unwrap();
    fs::write(input.join("translated.glb"), fixture(true)).unwrap();
    fs::write(input.join("broken.glb"), b"glTF\x02\0\0\0\0\0\0\0").unwrap();
    let report = run(&input, &output, &[], false);
    assert_eq!(report["meshes"], 3);
    assert_eq!(report["failed"], 2);
    assert!(output.join("good.glb/relief.glb").exists());
    assert!(!output.join("translated.glb").exists() && !output.join("broken.glb").exists());
    let rerun = run(&input, &output, &[], false);
    assert_eq!(rerun, report);
}

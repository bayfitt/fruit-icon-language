# Symmetry Cut

Find mirror planes, slice meshes, and make adjustable button reliefs. The symmetry search works from triangle coordinates, samples each surface by area, and measures point-to-triangle reflection error through Parry's bounding volume hierarchy. It tests world axes, principal axes, and directions spread over a hemisphere, then refines the angle and offset of the best candidates.

## Run

```sh
cd tools/symmetry-cut
cargo install --locked --path . --root ~/.local
symmetry-cut doctor
symmetry-cut analyze input.stl --output-dir analysis
symmetry-cut cut ./models --output-dir ./halves
```

Binary STL works directly. GLB and ASCII STL use [Sculta 0.4.7](https://github.com/wrong-nebula/sculta/releases/tag/v0.4.7) for geometry import. Pass `--sculta /path/to/sculta` to select the executable. GLB results retain the input Y-up metre coordinates. STL results retain the input coordinates and use Z as up for choosing a vertical cut.

The command processes supported files in sorted relative-path order, one input at a time. Each file gets `symmetry.json` and, for `cut`, a `half.glb` or `half.stl` matching the input format. The cut keeps the positive side of the plane in the original orientation and leaves the section open. The GLB export contains positions and normals. Keep the source GLB if you need its UVs, materials, or scene hierarchy. Repeating a job accepts byte-identical existing outputs, and differing outputs require a fresh output directory. A malformed mesh produces a failure entry while the remaining meshes continue.

## Make a button relief

Use a baked static GLB with the face in the XY plane and depth along +Z. The command centers the footprint, scales it uniformly to the selected width, and maps the original minimum and maximum Z to zero and the chosen depth. It preserves primitive layout, indices, UVs, materials, and embedded image bytes. It updates normals and tangents for the new surface and keeps the input's open or closed topology.

| Preset | Name | Depth | Curve strength |
| --- | --- | ---: | ---: |
| A | `slim` | 2 mm | 0 |
| B | `even` (default) | 3.5 mm | 0 |
| C | `recess` | 3.5 mm | 1.5 |
| D | `deep` | 5 mm | 0 |

```sh
symmetry-cut relief camera-half-right.glb --preset C --output-dir ./camera-c
symmetry-cut relief ./faces --preset B --width-mm 28 --depth-mm 4.25 --output-dir ./reliefs
```

The default width is 32 mm. Override any preset with `--width-mm`, `--depth-mm`, or `--curve-strength`. Zero curve strength scales depth evenly. Positive values give low contours more room, and negative values give high contours more room at the same total height. Each GLB produces `relief.glb` and `relief.json` under its relative input path inside the output directory. Use a separate output directory for each settings combination.

Prepare GLBs with embedded textures, uncompressed triangle lists, identity node transforms, and dense floating-point geometry accessors. The command supports tightly packed and interleaved attributes. Use the textured half as input when the relief needs the source artwork. The `relief` command reads and writes GLB directly.

## Read the report

- `plane` gives a unit normal, a point on the plane, its offset, and measured RMS reflection error. The plane equation is `dot(normal, point) = offset`.
- `mirror_planes` lists representative planes within the configured error tolerance. `tied_cut_planes` lists distinct cuts close to the smallest measured error. `tie_detected` flags multiple planes or a tested rotational family. The cut prefers a vertical plane when the measured fits tie or when the verified family supports it. The report records the selected rule and up axis.
- `rotation_family` records evidence for approximate spherical, elongated spheroid, or flattened spheroid symmetry. Candidate directions come from area-weighted surface covariance. Rotation probes measure the shape against its own surface before classifying a family. The family describes the mesh at the tested tolerance.
- `plane_within_tolerance` indicates whether the chosen plane meets the tolerance. Asymmetric assets still receive a best-fit cut from the sampled candidates. `--tolerance` is a fraction of the input bounding-box diagonal and defaults to 0.0025. Read the RMS error when comparing near-symmetric assets.

The process emits a JSON summary on stdout and directs diagnostics to stderr. The report and mesh outputs omit timestamps. The report includes the source SHA-256. For byte-for-byte repeats, keep the input bytes, settings, tool versions, and platform fixed.

## Verify

From this tool's directory, run the Rust tests and the generated batch. The fixture scripts use Python's standard library.

```sh
cargo test --locked --release
cargo build --locked --release
batch=$(mktemp -d)
python3 tests/fixtures.py generate --dir "$batch/input"
python3 tests/fixtures.py verify --dir "$batch/input" --repeat
target/release/symmetry-cut cut "$batch/input" --output-dir "$batch/first"
target/release/symmetry-cut cut "$batch/input" --output-dir "$batch/repeat"
python3 tests/verify_batch.py "$batch/input/manifest.json" "$batch/first" "$batch/repeat"
```

On Linux x86-64 with Rust 1.99.1, both runs cut all 256 models and produced 512 byte-identical files. The verifier checked the retained side, half volume, and how the tool distinguishes spherical, prolate, oblate, and triaxial meshes. Peak RSS was about 11 MiB per process on those fixtures. A separate test on the [Poly Haven Vintage Video Camera](https://polyhaven.com/a/vintage_video_camera) repeated the same best-fit GLB cut and measured 3.27 mm RMS reflection error.

The relief CLI tests generate a textured GLB with interleaved vertices. They verify the four preset depths, custom settings, normals and tangents, unchanged UVs and texture bytes, byte-identical repeats, and failure isolation. The same four presets plus a custom 4.25 mm depth were tested on the textured half of the Poly Haven camera.

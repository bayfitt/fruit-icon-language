// SPDX-License-Identifier: 0BSD
use anyhow::{ensure, Context, Result};
use parry3d_f64::na::{Matrix3, Point3, Rotation3, SymmetricEigen, Unit, Vector3};
use parry3d_f64::query::PointQuery;
use parry3d_f64::shape::TriMesh;
use serde::Serialize;

use crate::mesh::Triangle;

type V = Vector3<f64>;

#[derive(Clone, Copy)]
struct Fit {
    n: V,
    d: f64,
    rms: f64,
}

#[derive(Clone, Copy, Serialize)]
pub struct Plane {
    pub normal: [f64; 3],
    pub point: [f64; 3],
    pub offset: f64,
    pub rms_distance: f64,
    pub rms_relative: f64,
}

#[derive(Serialize)]
struct RotationFamily {
    kind: &'static str,
    axis: Option<[f64; 3]>,
    representative_axes: Vec<[f64; 3]>,
    center: [f64; 3],
    max_probe_rms_relative: Option<f64>,
}

#[derive(Serialize)]
pub struct Symmetry {
    pub plane: Plane,
    mirror_planes: Vec<Plane>,
    tied_cut_planes: Vec<Plane>,
    tie_detected: bool,
    plane_within_tolerance: bool,
    rotation_family: RotationFamily,
    up_axis: [f64; 3],
    selection_rule: &'static str,
    tolerance_relative: f64,
    tie_band_relative: f64,
    mesh_diagonal: f64,
    samples: usize,
}

fn canonical(mut n: V, mut d: f64) -> (V, f64) {
    let dominant = (0..3)
        .max_by(|&a, &b| n[a].abs().total_cmp(&n[b].abs()).then_with(|| b.cmp(&a)))
        .unwrap();
    if n[dominant] < 0.0 {
        n = -n;
        d = -d;
    }
    (n, d)
}

fn radical_inverse(mut value: usize, base: usize) -> f64 {
    let mut place = 1.0 / base as f64;
    let mut result = 0.0;
    while value > 0 {
        result += (value % base) as f64 * place;
        place /= base as f64;
        value /= base;
    }
    result
}

fn sample(tris: &[[V; 3]], cumulative: &[f64], count: usize) -> Vec<V> {
    (0..count)
        .map(|i| {
            let q = (i as f64 + 0.5) / count as f64;
            let t = cumulative
                .partition_point(|&area| area < q)
                .min(tris.len() - 1);
            let [a, b, c] = tris[t];
            let r = radical_inverse(i + 1, 2).sqrt();
            let s = radical_inverse(i + 1, 3);
            a * (1.0 - r) + b * (r * (1.0 - s)) + c * (r * s)
        })
        .collect()
}

fn rms(mesh: &TriMesh, samples: &[V], transform: impl Fn(V) -> V) -> f64 {
    let squared = samples.iter().fold(0.0, |sum, &sample| {
        let p = Point3::from(transform(sample));
        sum + (p - mesh.project_local_point(&p, false).point).norm_squared()
    });
    (squared / samples.len() as f64).sqrt()
}

fn fit(mesh: &TriMesh, samples: &[V], n: V, d: f64) -> Fit {
    let (n, d) = canonical(n, d);
    let rms = rms(mesh, samples, |p| p - n * (2.0 * (n.dot(&p) - d)));
    Fit { n, d, rms }
}

fn same_plane(a: &Fit, b: &Fit) -> bool {
    let cosine = a.n.dot(&b.n);
    cosine.abs() > 0.999 && (a.d - cosine.signum() * b.d).abs() < 0.002
}

fn refine(mesh: &TriMesh, samples: &[V], mut best: Fit) -> Fit {
    for (tilt, step) in [
        (0.18, 0.022),
        (0.08, 0.009),
        (0.032, 0.0035),
        (0.012, 0.0013),
        (0.004, 0.0005),
    ] {
        let axis = (0..3)
            .min_by(|&a, &b| best.n[a].abs().total_cmp(&best.n[b].abs()))
            .unwrap();
        let tangent = best.n.cross(&V::ith(axis, 1.0)).normalize();
        let other = best.n.cross(&tangent);
        let start = best;
        for turn in [V::zeros(), tangent, -tangent, other, -other] {
            for d in [start.d, start.d - step, start.d + step] {
                let candidate = fit(mesh, samples, (start.n + tilt * turn).normalize(), d);
                if candidate.rms < best.rms {
                    best = candidate;
                }
            }
        }
    }
    best
}

fn plane(fit: Fit, center: V, scale: f64) -> Plane {
    let origin = center + fit.n * (fit.d * scale);
    Plane {
        normal: fit.n.into(),
        point: origin.into(),
        offset: fit.n.dot(&origin),
        rms_distance: fit.rms * scale,
        rms_relative: fit.rms,
    }
}

fn crosses(fit: Fit, triangles: &[[V; 3]]) -> bool {
    let mut sides = [false; 2];
    for p in triangles.iter().flatten() {
        let distance = fit.n.dot(p) - fit.d;
        sides[0] |= distance < -1e-9;
        sides[1] |= distance > 1e-9;
        if sides[0] && sides[1] {
            return true;
        }
    }
    false
}

fn family(
    mesh: &TriMesh,
    samples: &[V],
    eigen: &[(f64, V)],
    center: V,
    tolerance: f64,
) -> RotationFamily {
    let spread = eigen[2].0.abs().max(f64::EPSILON);
    let low_pair = (eigen[1].0 - eigen[0].0).abs() <= 0.018 * spread;
    let high_pair = (eigen[2].0 - eigen[1].0).abs() <= 0.018 * spread;
    let probe = |axis: V| {
        [0.371, 0.713, 1.139]
            .into_iter()
            .fold(0.0_f64, |max, angle| {
                let rotation = Rotation3::from_axis_angle(&Unit::new_normalize(axis), angle);
                max.max(rms(mesh, samples, |p| rotation * p))
            })
    };
    let none = RotationFamily {
        kind: "none_verified",
        axis: None,
        representative_axes: Vec::new(),
        center: center.into(),
        max_probe_rms_relative: None,
    };
    if low_pair && high_pair {
        let error = [V::x(), V::y(), V::z()]
            .into_iter()
            .map(probe)
            .fold(0.0_f64, f64::max);
        if error <= tolerance {
            return RotationFamily {
                kind: "approximately_spherical",
                axis: None,
                representative_axes: vec![V::x().into(), V::y().into(), V::z().into()],
                center: center.into(),
                max_probe_rms_relative: Some(error),
            };
        }
    }
    let axial = [
        (low_pair, eigen[2].1, "approximately_prolate"),
        (high_pair, eigen[0].1, "approximately_oblate"),
    ]
    .into_iter()
    .filter(|(equal_pair, _, _)| *equal_pair)
    .map(|(_, axis, kind)| (canonical(axis, 0.0).0, kind, probe(axis)))
    .filter(|(_, _, error)| *error <= tolerance)
    .min_by(|a, b| a.2.total_cmp(&b.2));
    axial.map_or(none, |(axis, kind, error)| RotationFamily {
        kind,
        axis: Some(axis.into()),
        representative_axes: vec![axis.into()],
        center: center.into(),
        max_probe_rms_relative: Some(error),
    })
}

pub fn analyze(source: &[Triangle], tolerance: f64, up_axis: [f64; 3]) -> Result<Symmetry> {
    let low = source
        .iter()
        .flatten()
        .fold(V::repeat(f64::INFINITY), |b, &p| b.inf(&V::from(p)));
    let high = source
        .iter()
        .flatten()
        .fold(V::repeat(f64::NEG_INFINITY), |b, &p| b.sup(&V::from(p)));
    let diag = (high - low).norm();
    ensure!(
        diag.is_finite() && diag > 0.0,
        "mesh must have finite, nonzero extent"
    );

    // Work in normalized coordinates to keep scoring independent of source units.
    let origin = (high + low) * 0.5;
    let mut triangles = Vec::with_capacity(source.len());
    let mut areas = Vec::with_capacity(source.len());
    let mut center = V::zeros();
    let mut total = 0.0;
    for triangle in source {
        let [a, b, c] = triangle.map(|p| (V::from(p) - origin) / diag);
        let area = (b - a).cross(&(c - a)).norm() * 0.5;
        if area > 1e-16 {
            triangles.push([a, b, c]);
            areas.push(area);
            total += area;
            center += area * (a + b + c) / 3.0;
        }
    }
    ensure!(
        total.is_finite() && total > 0.0,
        "mesh has no nondegenerate triangles"
    );
    center /= total;
    let source_center = origin + center * diag;
    let mut cov = Matrix3::zeros();
    let mut cumulative = Vec::with_capacity(areas.len());
    let mut weight = 0.0;
    for (triangle, area) in triangles.iter_mut().zip(areas) {
        for p in triangle.iter_mut() {
            *p -= center;
        }
        let [a, b, c] = *triangle;
        let sum = a + b + c;
        cov += (sum * sum.transpose() + a * a.transpose() + b * b.transpose() + c * c.transpose())
            * (area / (12.0 * total));
        weight += area / total;
        cumulative.push(weight);
    }
    let pca = SymmetricEigen::new(cov);
    let mut eigen: Vec<_> = (0..3)
        .map(|k| (pca.eigenvalues[k], pca.eigenvectors.column(k).into_owned()))
        .collect();
    eigen.sort_by(|a, b| a.0.total_cmp(&b.0));

    ensure!(
        triangles.len() <= u32::MAX as usize / 3,
        "triangle count exceeds the index range"
    );
    let vertices = triangles
        .iter()
        .flatten()
        .map(|&p| Point3::from(p))
        .collect();
    let indices = (0..triangles.len() as u32)
        .map(|i| [3 * i, 3 * i + 1, 3 * i + 2])
        .collect();
    let mesh = TriMesh::new(vertices, indices).context("build triangle-query BVH")?;
    let coarse_count = (triangles.len() * 8).clamp(192, 384);
    let fine_count = (triangles.len() * 16).clamp(384, 4096);
    let coarse = sample(&triangles, &cumulative, coarse_count);
    let refine_points = sample(&triangles, &cumulative, fine_count.min(896));
    let fine = sample(&triangles, &cumulative, fine_count);

    let mut directions = vec![V::x(), V::y(), V::z()];
    directions.extend(eigen.iter().map(|&(_, v)| v));
    for i in 0..42 {
        let z = (i as f64 + 0.5) / 42.0;
        let radius = (1.0 - z * z).sqrt();
        let a = i as f64 * std::f64::consts::PI * (3.0 - 5.0_f64.sqrt());
        directions.push(V::new(radius * a.cos(), radius * a.sin(), z));
    }
    let mut ranked = Vec::new();
    for n in directions {
        let (lo, hi) =
            triangles
                .iter()
                .flatten()
                .fold((f64::INFINITY, f64::NEG_INFINITY), |(a, b), p| {
                    let distance = n.dot(p);
                    (a.min(distance), b.max(distance))
                });
        let center = (lo + hi) / 2.0;
        let best = [0.0, center, center - 0.015, center + 0.015]
            .into_iter()
            .filter(|&d| d > lo + 1e-9 && d < hi - 1e-9)
            .map(|d| fit(&mesh, &coarse, n, d))
            .min_by(|a, b| a.rms.total_cmp(&b.rms));
        if let Some(best) = best {
            ranked.push(best);
        }
    }
    ranked.sort_by(|a, b| a.rms.total_cmp(&b.rms));
    let mut starts = Vec::new();
    for candidate in &ranked {
        if starts.iter().all(|other| !same_plane(candidate, other)) {
            starts.push(*candidate);
            if starts.len() == 4 {
                break;
            }
        }
    }
    let mut choices: Vec<_> = starts
        .into_iter()
        .map(|p| {
            let init = fit(&mesh, &refine_points, p.n, p.d);
            let fit_result = if init.rms > 1e-8 {
                refine(&mesh, &refine_points, init)
            } else {
                init
            };
            fit(&mesh, &fine, fit_result.n, fit_result.d)
        })
        .chain(
            ranked
                .into_iter()
                .take(14)
                .map(|p| fit(&mesh, &fine, p.n, p.d)),
        )
        .chain(
            [V::x(), V::y(), V::z()]
                .into_iter()
                .chain(eigen.iter().map(|&(_, n)| n))
                .map(|n| fit(&mesh, &fine, n, 0.0)),
        )
        .collect();
    choices.sort_by(|a, b| a.rms.total_cmp(&b.rms));
    let best = *choices
        .iter()
        .find(|&&candidate| crosses(candidate, &triangles))
        .context("no reflection candidate crosses the mesh")?;
    let tie_band = 0.00002;
    let mut selected = best;
    let mut tied = Vec::new();
    let mut mirrors = Vec::new();
    for candidate in &choices {
        if candidate.rms <= best.rms + tie_band && crosses(*candidate, &triangles) {
            if !tied.iter().any(|other| same_plane(other, candidate)) {
                tied.push(*candidate);
            }
            // A vertical plane contains the original up direction.
            let up = V::from(up_axis);
            let axis_key = |p: &Fit| (-p.n.dot(&up).abs(), p.n.x.abs(), p.n.y.abs(), p.n.z.abs());
            if axis_key(candidate) > axis_key(&selected) {
                selected = *candidate;
            }
        }
        if candidate.rms <= tolerance
            && mirrors.iter().all(|other| !same_plane(other, candidate))
            && mirrors.len() < 12
        {
            mirrors.push(*candidate);
        }
    }
    let rotation_family = family(&mesh, &fine, &eigen, source_center, tolerance);
    let tie_detected =
        tied.len() > 1 || mirrors.len() > 1 || rotation_family.kind != "none_verified";
    let mut selection_rule = if tied.len() > 1 {
        "closest_to_vertical_among_ties"
    } else {
        "best_measured_fit"
    };
    if rotation_family.kind != "none_verified" {
        let up = V::from(up_axis);
        let cardinal = if up.x.abs() > 0.5 { V::y() } else { V::x() };
        let normal = rotation_family.axis.map_or(cardinal, |axis| {
            up.cross(&V::from(axis))
                .try_normalize(1e-8)
                .unwrap_or(cardinal)
        });
        let vertical = fit(&mesh, &fine, normal, 0.0);
        if vertical.rms <= tolerance && crosses(vertical, &triangles) {
            selected = vertical;
            selection_rule = "verified_vertical_family_plane";
            if mirrors.iter().all(|other| !same_plane(other, &vertical)) {
                mirrors.push(vertical);
            }
        }
    }
    Ok(Symmetry {
        plane: plane(selected, source_center, diag),
        mirror_planes: mirrors
            .into_iter()
            .map(|p| plane(p, source_center, diag))
            .collect(),
        tied_cut_planes: tied
            .into_iter()
            .map(|p| plane(p, source_center, diag))
            .collect(),
        tie_detected,
        plane_within_tolerance: selected.rms <= tolerance,
        rotation_family,
        up_axis,
        selection_rule,
        tolerance_relative: tolerance,
        tie_band_relative: tie_band,
        mesh_diagonal: diag,
        samples: fine_count,
    })
}

// SPDX-License-Identifier: 0BSD
//! Deterministic half-space clipping for a triangle soup.
//!
//! The plane is represented by `dot(normal, p) == offset`; points satisfying
//! `dot(normal, p) >= offset` are kept. No normalisation, epsilon, transform,
//! cap, welding, or remeshing is performed. Original in-range coordinates are
//! copied verbatim and cut vertices are linear edge/plane intersections.
//!
//! Vertices exactly on the plane count as inside. Invalid planes and triangles
//! whose inputs or signed distances are non-finite are ignored. A zero normal
//! is well-defined by the equation: it keeps every triangle when `offset <= 0`
//! and otherwise keeps none.

pub type Point = [f64; 3];
pub type Triangle = [Point; 3];

/// Clip `tris` to the half-space `dot(normal, p) >= offset`.
///
/// Each clipped triangle is emitted as a fan in input winding order. The
/// returned points remain in the input world coordinate system. The function
/// preserves wholly-inside triangles byte-for-byte at the `f64` value level;
/// partial triangles retain original vertices and add only plane intersections.
pub fn clip(tris: &[Triangle], normal: Point, offset: f64) -> Vec<Triangle> {
    if !offset.is_finite() || !normal.iter().all(|v| v.is_finite()) {
        return Vec::new();
    }

    let mut out = Vec::with_capacity(tris.len());
    for tri in tris {
        if !tri.iter().flatten().all(|v| v.is_finite()) {
            continue;
        }

        let d = [
            signed_distance(tri[0], normal, offset),
            signed_distance(tri[1], normal, offset),
            signed_distance(tri[2], normal, offset),
        ];
        if !d.iter().all(|v| v.is_finite()) {
            continue;
        }

        // Avoid needless rotations or any changes to untouched input triangles.
        if d.iter().all(|v| *v >= 0.0) {
            out.push(*tri);
            continue;
        }

        let mut polygon = Vec::with_capacity(4);
        let mut prev = tri[2];
        let mut d_prev = d[2];
        let mut prev_inside = d_prev >= 0.0;

        // Walk the triangle in its original cyclic order. This is Sutherland–
        // Hodgman clipping against one half-space, so the polygon winding is
        // the same as the input triangle's winding.
        for i in 0..3 {
            let curr = tri[i];
            let d_curr = d[i];
            let curr_inside = d_curr >= 0.0;

            match (prev_inside, curr_inside) {
                (true, true) => push_unique(&mut polygon, curr),
                (true, false) => {
                    push_unique(&mut polygon, intersection(prev, d_prev, curr, d_curr));
                }
                (false, true) => {
                    push_unique(&mut polygon, intersection(prev, d_prev, curr, d_curr));
                    push_unique(&mut polygon, curr);
                }
                (false, false) => {}
            }

            prev = curr;
            d_prev = d_curr;
            prev_inside = curr_inside;
        }

        // The cyclic walk can end by re-emitting its first on-plane vertex.
        if polygon.len() > 1 && same_point(polygon[0], *polygon.last().unwrap()) {
            polygon.pop();
        }

        if polygon.len() < 3 {
            continue;
        }
        for i in 1..polygon.len() - 1 {
            out.push([polygon[0], polygon[i], polygon[i + 1]]);
        }
    }
    out
}

#[inline]
fn signed_distance(p: Point, n: Point, offset: f64) -> f64 {
    n[0] * p[0] + n[1] * p[1] + n[2] * p[2] - offset
}

#[inline]
fn same_point(a: Point, b: Point) -> bool {
    a[0] == b[0] && a[1] == b[1] && a[2] == b[2]
}

#[inline]
fn push_unique(points: &mut Vec<Point>, p: Point) {
    if points.last().is_none_or(|last| !same_point(*last, p)) {
        points.push(p);
    }
}

/// Canonical endpoint ordering makes a shared edge produce the same bits when
/// neighboring input triangles traverse it in opposite directions.
fn intersection(a: Point, da: f64, b: Point, db: f64) -> Point {
    if da == 0.0 {
        return a;
    }
    if db == 0.0 {
        return b;
    }

    let (start, d_start, end, d_end) = if point_cmp(a, b).is_le() {
        (a, da, b, db)
    } else {
        (b, db, a, da)
    };

    // The caller only requests intersections across a sign change. Compute
    // |d_start| / (|d_start| + |d_end|) without overflowing the sum.
    let a_dist = d_start.abs();
    let b_dist = d_end.abs();
    let t = if a_dist >= b_dist {
        1.0 / (1.0 + b_dist / a_dist)
    } else {
        let ratio = a_dist / b_dist;
        ratio / (1.0 + ratio)
    };

    [
        start[0] * (1.0 - t) + end[0] * t,
        start[1] * (1.0 - t) + end[1] * t,
        start[2] * (1.0 - t) + end[2] * t,
    ]
}

#[inline]
fn point_cmp(a: Point, b: Point) -> std::cmp::Ordering {
    for i in 0..3 {
        let cmp = a[i].total_cmp(&b[i]);
        if !cmp.is_eq() {
            return cmp;
        }
    }
    std::cmp::Ordering::Equal
}

#[cfg(test)]
mod tests {
    use super::{clip, intersection, Point, Triangle};

    fn cross_z(a: Point, b: Point, c: Point) -> f64 {
        (b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0])
    }

    fn area_xy(tris: &[Triangle]) -> f64 {
        tris.iter()
            .map(|t| cross_z(t[0], t[1], t[2]).abs() * 0.5)
            .sum()
    }

    #[test]
    fn clips_triangle_to_half_space_silhouette() {
        let input = [[[-1.0, 0.0, 0.0], [1.0, 0.0, 0.0], [1.0, 1.0, 0.0]]];
        let got = clip(&input, [1.0, 0.0, 0.0], 0.0);

        assert_eq!(got.len(), 2); // clipped quad, triangulated as a fan
        assert!((area_xy(&got) - 0.75).abs() < 1e-12);
        for tri in &got {
            for p in tri {
                assert!(p[0] >= -1e-12);
            }
            assert!(cross_z(tri[0], tri[1], tri[2]) > 0.0);
        }
    }

    #[test]
    fn preserves_reversed_input_winding() {
        let input = [[[-1.0, 0.0, 0.0], [1.0, 1.0, 0.0], [1.0, 0.0, 0.0]]];
        let got = clip(&input, [1.0, 0.0, 0.0], 0.0);
        assert_eq!(got.len(), 2);
        assert!(got.iter().all(|t| cross_z(t[0], t[1], t[2]) < 0.0));
    }

    #[test]
    fn on_plane_vertices_are_inclusive_and_not_duplicated() {
        let tri = [[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]];
        let got = clip(&[tri], [1.0, 0.0, 0.0], 0.0);
        assert_eq!(got, vec![tri]);

        // A plane through one vertex and cutting the opposite edge leaves a
        // single non-degenerate triangle with the plane vertex once.
        let crossing = [[0.0, 0.0, 0.0], [-1.0, 0.0, 0.0], [1.0, 1.0, 0.0]];
        let cut = clip(&[crossing], [1.0, 0.0, 0.0], 0.0);
        assert_eq!(cut.len(), 1);
        assert!(cut[0].iter().filter(|p| **p == [0.0, 0.0, 0.0]).count() <= 1);
        assert!(cross_z(cut[0][0], cut[0][1], cut[0][2]) < 0.0);
    }

    #[test]
    fn shared_edge_intersection_is_direction_independent() {
        let a = [-3.0, 1.0, 0.0];
        let b = [4.0, 5.0, 0.0];
        let da = -3.0;
        let db = 4.0;
        assert_eq!(intersection(a, da, b, db), intersection(b, db, a, da));
    }

    #[test]
    fn wholly_inside_triangle_is_preserved_verbatim() {
        let tri = [[-0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]];
        assert_eq!(clip(&[tri], [0.0, 0.0, 0.0], 0.0), vec![tri]);
    }
}

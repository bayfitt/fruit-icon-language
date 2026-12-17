#!/usr/bin/env python3
# SPDX-License-Identifier: 0BSD
"""Deterministic binary-STL fixtures and math-only integrity checks (stdlib only)."""

import argparse
import hashlib
import json
import math
import random
import struct
import tempfile
from pathlib import Path

SEED = 0x5EED_2026
COUNT_PER_FAMILY = 64
FAMILIES = ("box", "ellipsoid", "stepped", "asymmetric")


# ---- vector and rigid-transform helpers ----
def add(a, b):
    return (a[0] + b[0], a[1] + b[1], a[2] + b[2])


def sub(a, b):
    return (a[0] - b[0], a[1] - b[1], a[2] - b[2])


def mul(s, a):
    return (s * a[0], s * a[1], s * a[2])


def dot(a, b):
    return a[0] * b[0] + a[1] * b[1] + a[2] * b[2]


def cross(a, b):
    return (
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    )


def norm(a):
    return math.sqrt(dot(a, a))


def unit(a):
    n = norm(a)
    if n == 0:
        raise ValueError("zero vector")
    return mul(1 / n, a)


def mv(R, v):
    return tuple(sum(R[i][j] * v[j] for j in range(3)) for i in range(3))


def mm(A, B):
    return tuple(
        tuple(sum(A[i][k] * B[k][j] for k in range(3)) for j in range(3))
        for i in range(3)
    )


def transpose(R):
    return tuple(tuple(R[j][i] for j in range(3)) for i in range(3))


def f32(x):
    return struct.unpack("<f", struct.pack("<f", float(x)))[0]


def clean32(v):
    return tuple(0.0 if abs(f32(x)) < 1e-30 else f32(x) for x in v)


def axis_angle(axis, angle):
    x, y, z = unit(axis)
    c = math.cos(angle)
    s = math.sin(angle)
    q = 1 - c
    return (
        (c + x * x * q, x * y * q - z * s, x * z * q + y * s),
        (y * x * q + z * s, c + y * y * q, y * z * q - x * s),
        (z * x * q - y * s, z * y * q + x * s, c + z * z * q),
    )


def random_rotation(rng):
    # Shoemake's uniform quaternion construction.
    u1, u2, u3 = rng.random(), rng.random(), rng.random()
    x = math.sqrt(1 - u1) * math.sin(2 * math.pi * u2)
    y = math.sqrt(1 - u1) * math.cos(2 * math.pi * u2)
    z = math.sqrt(u1) * math.sin(2 * math.pi * u3)
    w = math.sqrt(u1) * math.cos(2 * math.pi * u3)
    return (
        (1 - 2 * (y * y + z * z), 2 * (x * y - z * w), 2 * (x * z + y * w)),
        (2 * (x * y + z * w), 1 - 2 * (x * x + z * z), 2 * (y * z - x * w)),
        (2 * (x * z - y * w), 2 * (y * z + x * w), 1 - 2 * (x * x + y * y)),
    )


def world_triangles(local, R, t):
    return [tuple(clean32(add(mv(R, p), t)) for p in tri) for tri in local]


# ---- closed primitive meshes ----
def quad(a, b, c, d):
    return [(a, b, c), (a, c, d)]


def box_mesh(dx, dy, dz):
    x, y, z = dx / 2, dy / 2, dz / 2
    v = [
        (-x, -y, -z),
        (x, -y, -z),
        (x, y, -z),
        (-x, y, -z),
        (-x, -y, z),
        (x, -y, z),
        (x, y, z),
        (-x, y, z),
    ]
    faces = [
        (0, 3, 2, 1),
        (4, 5, 6, 7),
        (0, 1, 5, 4),
        (3, 7, 6, 2),
        (0, 4, 7, 3),
        (1, 2, 6, 5),
    ]
    return [tri for face in faces for tri in quad(*(v[i] for i in face))]


def icosphere(level):
    """Unit icosphere; one pole-free vertex per direction, no degenerate facets."""
    p = (1 + math.sqrt(5)) / 2
    verts = [
        (-1, p, 0),
        (1, p, 0),
        (-1, -p, 0),
        (1, -p, 0),
        (0, -1, p),
        (0, 1, p),
        (0, -1, -p),
        (0, 1, -p),
        (p, 0, -1),
        (p, 0, 1),
        (-p, 0, -1),
        (-p, 0, 1),
    ]
    verts = [unit(v) for v in verts]
    faces = [
        (0, 11, 5),
        (0, 5, 1),
        (0, 1, 7),
        (0, 7, 10),
        (0, 10, 11),
        (1, 5, 9),
        (5, 11, 4),
        (11, 10, 2),
        (10, 7, 6),
        (7, 1, 8),
        (3, 9, 4),
        (3, 4, 2),
        (3, 2, 6),
        (3, 6, 8),
        (3, 8, 9),
        (4, 9, 5),
        (2, 4, 11),
        (6, 2, 10),
        (8, 6, 7),
        (9, 8, 1),
    ]

    def outward(f):
        a, b, c = (verts[i] for i in f)
        return (
            f
            if dot(cross(sub(b, a), sub(c, a)), add(add(a, b), c)) > 0
            else (f[0], f[2], f[1])
        )

    faces = [outward(f) for f in faces]
    for _ in range(level):
        cache = {}
        new = []

        def mid(i, j):
            k = tuple(sorted((i, j)))
            if k not in cache:
                cache[k] = len(verts)
                verts.append(unit(mul(0.5, add(verts[i], verts[j]))))
            return cache[k]

        for a, b, c in faces:
            ab, bc, ca = mid(a, b), mid(b, c), mid(c, a)
            new.extend(((a, ab, ca), (b, bc, ab), (c, ca, bc), (ab, bc, ca)))
        faces = [outward(f) for f in new]
    return verts, faces


def ellipsoid_mesh(radii, level):
    verts, faces = icosphere(level)
    scaled = [(p[0] * radii[0], p[1] * radii[1], p[2] * radii[2]) for p in verts]
    return [(scaled[a], scaled[b], scaled[c]) for a, b, c in faces]


def polygon_area(poly):
    return 0.5 * sum(
        poly[i][0] * poly[(i + 1) % len(poly)][1]
        - poly[(i + 1) % len(poly)][0] * poly[i][1]
        for i in range(len(poly))
    )


def cross2(a, b, c):
    return (b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0])


def inside_ccw(p, a, b, c, eps=1e-12):
    return (
        cross2(a, b, p) >= -eps and cross2(b, c, p) >= -eps and cross2(c, a, p) >= -eps
    )


def earclip(poly):
    """Triangulate a simple CCW profile; profiles contain no collinear vertices."""
    if polygon_area(poly) < 0:
        poly = list(reversed(poly))
    idx = list(range(len(poly)))
    out = []
    while len(idx) > 3:
        found = False
        for k, i in enumerate(idx):
            a, b, c = idx[k - 1], i, idx[(k + 1) % len(idx)]
            if cross2(poly[a], poly[b], poly[c]) <= 1e-12:
                continue
            if any(
                inside_ccw(poly[j], poly[a], poly[b], poly[c])
                for j in idx
                if j not in (a, b, c)
            ):
                continue
            out.append((a, b, c))
            del idx[k]
            found = True
            break
        if not found:
            raise ValueError("profile ear clipping stalled")
    out.append(tuple(idx))
    return out


def prism_mesh(profile, depth):
    """Extrude an x/z polygon symmetrically along y; the y=0 slice is the profile."""
    if polygon_area(profile) < 0:
        profile = list(reversed(profile))
    ym, yp = -depth / 2, depth / 2
    out = []
    cap = earclip(profile)
    for a, b, c in cap:
        out.append(
            (
                (profile[a][0], ym, profile[a][1]),
                (profile[b][0], ym, profile[b][1]),
                (profile[c][0], ym, profile[c][1]),
            )
        )
    for a, b, c in cap:
        out.append(
            (
                (profile[a][0], yp, profile[a][1]),
                (profile[c][0], yp, profile[c][1]),
                (profile[b][0], yp, profile[b][1]),
            )
        )
    for i in range(len(profile)):
        j = (i + 1) % len(profile)
        x1, z1 = profile[i]
        x2, z2 = profile[j]
        out.extend(quad((x1, ym, z1), (x1, yp, z1), (x2, yp, z2), (x2, ym, z2)))
    return out


def symmetric_steps(rng):
    w = rng.uniform(3.5, 6.0)
    d = rng.uniform(1.2, 3.2)
    w1 = rng.uniform(0.58, 0.78) * w
    w2 = rng.uniform(0.25, 0.43) * w
    h1 = rng.uniform(0.35, 0.8)
    h2 = h1 + rng.uniform(0.35, 0.9)
    h3 = h2 + rng.uniform(0.3, 0.9)
    p = [
        (-w / 2, 0),
        (w / 2, 0),
        (w / 2, h1),
        (w1 / 2, h1),
        (w1 / 2, h2),
        (w2 / 2, h2),
        (w2 / 2, h3),
        (-w2 / 2, h3),
        (-w2 / 2, h2),
        (-w1 / 2, h2),
        (-w1 / 2, h1),
        (-w / 2, h1),
    ]
    return p, d


def asymmetric_steps(rng):
    w = rng.uniform(3.8, 6.2)
    d = rng.uniform(1.2, 3.2)
    h1 = rng.uniform(0.4, 0.9)
    h2 = h1 + rng.uniform(0.35, 0.8)
    h3 = h2 + rng.uniform(0.3, 0.9)
    w1, w2, w3 = (
        rng.uniform(0.62, 0.8) * w,
        rng.uniform(0.38, 0.52) * w,
        rng.uniform(0.16, 0.3) * w,
    )
    c1, c2, c3 = (
        rng.uniform(0.04, 0.12) * w,
        rng.uniform(-0.14, -0.05) * w,
        rng.uniform(0.02, 0.1) * w,
    )
    # Nested, offset tiers produce a small deterministic asymmetry without self-intersection.
    p = [
        (-w / 2, 0),
        (w / 2, 0),
        (w / 2, h1),
        (c1 + w1 / 2, h1),
        (c1 + w1 / 2, h2),
        (c2 + w2 / 2, h2),
        (c2 + w2 / 2, h3),
        (c3 + w3 / 2, h3),
        (c3 - w3 / 2, h3),
        (c3 - w3 / 2, h2),
        (c2 - w2 / 2, h2),
        (c2 - w2 / 2, h1),
        (-w / 2, h1),
    ]
    return p, d


# ---- binary STL, metrics, fixture construction ----
def tri_normal(tri):
    return unit(cross(sub(tri[1], tri[0]), sub(tri[2], tri[0])))


def mesh_volume(tris):
    return sum(dot(a, cross(b, c)) for a, b, c in tris) / 6.0


def bbox(tris):
    vs = [p for t in tris for p in t]
    return [min(p[k] for p in vs) for k in range(3)], [
        max(p[k] for p in vs) for k in range(3)
    ]


def write_stl(path, tris):
    with path.open("wb") as f:
        f.write(b"Codex deterministic math fixture".ljust(80, b"\0"))
        f.write(struct.pack("<I", len(tris)))
        for tri in tris:
            n = clean32(tri_normal(tri))
            vals = tuple(n) + tuple(x for p in tri for x in p)
            f.write(struct.pack("<12fH", *vals, 0))


def sha256(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def transform_info(R, t):
    n = mv(R, (0, 1, 0))
    return {
        "local_normal": [0, 1, 0],
        "local_offset": 0.0,
        "world_normal": list(n),
        "world_offset": dot(n, t),
    }


def add_fixture(
    out,
    rows,
    name,
    family,
    local_tris,
    analytic_volume,
    section_area,
    params,
    rng,
    transform=None,
    ellipsoid=None,
    tie_group=None,
):
    if transform is None:
        if rng is None:
            R = ((1.0, 0.0, 0.0), (0.0, 1.0, 0.0), (0.0, 0.0, 1.0))
            t = (0.0, 0.0, 0.0)
        else:
            R = random_rotation(rng)
            t = tuple(rng.uniform(-40, 40) for _ in range(3))
    else:
        R, t = transform
    tris = world_triangles(local_tris, R, t)
    path = out / (name + ".stl")
    write_stl(path, tris)
    v = mesh_volume(tris)
    lo, hi = bbox(tris)
    rec = {
        "id": name,
        "file": path.name,
        "family": family,
        "triangle_count": len(tris),
        "sha256": sha256(path),
        "analytic_volume": analytic_volume,
        "mesh_volume": v,
        "section_area_analytic": section_area,
        "expected_cut_volume_each": v / 2,
        "slice_plane": transform_info(R, t),
        "translation_world": list(t),
        "rotation_local_to_world": [list(row) for row in R],
        "bounds_world": {"min": lo, "max": hi},
        "symmetry_plane_local_y0": True,
        "parameters": params,
    }
    if tie_group:
        rec["tie_group"] = tie_group
    if ellipsoid:
        axes = ellipsoid["principal_axes_local"]
        rec["ellipsoid_invariants"] = {
            **ellipsoid,
            "principal_axes_world": [list(mv(R, a)) for a in axes],
            "mirror_plane_normals_world": [
                list(mv(R, a)) for a in ((1, 0, 0), (0, 1, 0), (0, 0, 1))
            ],
        }
    rows.append(rec)


def build(out):
    out.mkdir(parents=True, exist_ok=True)
    rows = []
    # 64 boxes; four exact cube ties, including a byte-identical duplicate pair.
    br = random.Random(SEED + 1)
    for i in range(COUNT_PER_FAMILY):
        if i < 4:
            dims = (2.0, 2.0, 2.0)
            group = "cube_axis_tie"
        else:
            dims = tuple(br.uniform(1.0, 8.0) for _ in range(3))
            group = None
        if i == 0 or i == 1:
            X = (((1.0, 0.0, 0.0), (0.0, 1.0, 0.0), (0.0, 0.0, 1.0)), (0.0, 0.0, 0.0))
        elif i == 2:
            X = (((1.0, 0.0, 0.0), (0.0, 1.0, 0.0), (0.0, 0.0, 1.0)), (7.0, -3.0, 2.0))
        elif i == 3:
            X = (axis_angle((0, 0, 1), math.pi / 4), (0.0, 0.0, 0.0))
        else:
            X = None
        add_fixture(
            out,
            rows,
            f"box_{i:03d}",
            "box",
            box_mesh(*dims),
            dims[0] * dims[1] * dims[2],
            dims[0] * dims[2],
            {"dimensions_xyz": dims},
            br,
            X,
            tie_group=group,
        )
        if i == 1:
            rows[-1]["duplicate_of"] = "box_000"
    # Ellipsoid coverage: canonical and transformed sphere/prolate/oblate/triaxial fixtures,
    # all sampled from the same icosahedrally symmetric unit sphere (no pole degeneracies).
    er = random.Random(SEED + 2)
    special = [
        ("sphere", (1.5, 1.5, 1.5), 4),
        ("prolate", (2.6, 1.2, 1.2), 4),
        ("oblate", (1.8, 1.8, 0.72), 4),
        ("triaxial", (2.0, 1.25, 0.7), 4),
    ]
    for i in range(COUNT_PER_FAMILY):
        if i < 4:
            kind, radii, level = special[i]
            X = (((1.0, 0.0, 0.0), (0.0, 1.0, 0.0), (0.0, 0.0, 1.0)), (0.0, 0.0, 0.0))
        elif i < 8:
            kind, radii, level = special[i - 4]
            X = None
        else:
            kind = er.choice(("sphere", "prolate", "oblate", "triaxial"))
            q = er.uniform(0.8, 2.2)
            if kind == "sphere":
                radii = (q, q, q)
            elif kind == "prolate":
                radii = (q * 1.7, q, q)
            elif kind == "oblate":
                radii = (q, q, q * 0.55)
            else:
                radii = (q * 1.7, q * 1.1, q * 0.55)
            level = 2
            X = None
        a, b, c = radii
        local = ellipsoid_mesh(radii, level)
        ev = 4 * math.pi * a * b * c / 3
        area = math.pi * a * c
        if kind == "sphere":
            inv = {
                "kind": kind,
                "radii_xyz": radii,
                "unique_rotation_axis_local": None,
                "principal_axes_local": ((1, 0, 0), (0, 1, 0), (0, 0, 1)),
                "principal_tie": "all three equal",
                "analytic_rotational_symmetry": "continuous SO(3); every plane through center is a mirror plane",
                "mesh_symmetry": "icosahedral finite mesh; isotropic second-moment tie",
                "finite_mirror_plane_normals_local": ((1, 0, 0), (0, 1, 0), (0, 0, 1)),
            }
        elif kind == "prolate":
            inv = {
                "kind": kind,
                "radii_xyz": radii,
                "unique_rotation_axis_local": (1, 0, 0),
                "principal_axes_local": ((1, 0, 0), (0, 1, 0), (0, 0, 1)),
                "principal_tie": "minor axes y,z equal",
                "analytic_rotational_symmetry": "continuous rotations about x; mirror planes containing x plus x=0",
                "mesh_symmetry": "finite D2 subgroup retained",
                "finite_mirror_plane_normals_local": ((1, 0, 0), (0, 1, 0), (0, 0, 1)),
            }
        elif kind == "oblate":
            inv = {
                "kind": kind,
                "radii_xyz": radii,
                "unique_rotation_axis_local": (0, 0, 1),
                "principal_axes_local": ((1, 0, 0), (0, 1, 0), (0, 0, 1)),
                "principal_tie": "major axes x,y equal",
                "analytic_rotational_symmetry": "continuous rotations about z; mirror planes containing z plus z=0",
                "mesh_symmetry": "finite D2 subgroup retained",
                "finite_mirror_plane_normals_local": ((1, 0, 0), (0, 1, 0), (0, 0, 1)),
            }
        else:
            inv = {
                "kind": kind,
                "radii_xyz": radii,
                "unique_rotation_axis_local": None,
                "principal_axes_local": ((1, 0, 0), (0, 1, 0), (0, 0, 1)),
                "principal_tie": "none; three distinct principal axes",
                "analytic_rotational_symmetry": "D2: 180-degree turns about x,y,z only; mirror planes x=0,y=0,z=0",
                "mesh_symmetry": "D2",
                "finite_mirror_plane_normals_local": ((1, 0, 0), (0, 1, 0), (0, 0, 1)),
            }
        inv["icosphere_subdivision_level"] = level
        inv["expected_vertex_count"] = 10 * (4**level) + 2
        inv["expected_triangle_count"] = 20 * (4**level)
        add_fixture(
            out,
            rows,
            f"ellipsoid_{i:03d}",
            "ellipsoid",
            local,
            ev,
            area,
            {"radii_xyz": radii, "icosphere_level": level},
            er,
            X,
            inv,
            "ellipsoid_" + kind if i < 8 else None,
        )
    # Centered symmetric stairs and offset asymmetric stairs, both extruded in y.
    sr = random.Random(SEED + 3)
    for i in range(COUNT_PER_FAMILY):
        p, d = symmetric_steps(sr)
        local = prism_mesh(p, d)
        av = polygon_area(p) * d
        add_fixture(
            out,
            rows,
            f"stepped_{i:03d}",
            "stepped",
            local,
            av,
            polygon_area(p),
            {"profile_xz": p, "depth_y": d},
            sr,
            tie_group="mirror_y",
        )
    ar = random.Random(SEED + 4)
    for i in range(COUNT_PER_FAMILY):
        p, d = asymmetric_steps(ar)
        local = prism_mesh(p, d)
        av = polygon_area(p) * d
        add_fixture(
            out,
            rows,
            f"asymmetric_{i:03d}",
            "asymmetric",
            local,
            av,
            polygon_area(p),
            {"profile_xz": p, "depth_y": d},
            ar,
            tie_group="mirror_y",
        )
    rows.sort(key=lambda r: r["id"])
    manifest = {
        "schema": "codex-stl-math-fixtures-v1",
        "seed": SEED,
        "fixture_count": len(rows),
        "family_counts": {f: COUNT_PER_FAMILY for f in FAMILIES},
        "transformed_count": sum(
            1
            for r in rows
            if r["translation_world"] != [0.0, 0.0, 0.0]
            or r["rotation_local_to_world"]
            != [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]]
        ),
        "slice_convention": "world_normal dot x = world_offset; local plane y=0; equal halves expected by y-mirror symmetry",
        "fixtures": rows,
    }
    (out / "manifest.json").write_text(
        json.dumps(manifest, sort_keys=True, indent=2) + "\n"
    )
    return manifest


# ---- independent binary-STL structural and analytic verifier ----
def read_stl(path):
    data = path.read_bytes()
    if len(data) < 84:
        raise AssertionError(f"{path}: truncated header")
    n = struct.unpack_from("<I", data, 80)[0]
    if len(data) != 84 + 50 * n:
        raise AssertionError(f"{path}: binary length/count mismatch")
    tris = []
    normals = []
    for i in range(n):
        vals = struct.unpack_from("<12fH", data, 84 + 50 * i)
        normals.append(vals[:3])
        tris.append((vals[3:6], vals[6:9], vals[9:12]))
    return tris, normals


def vertex_key(p):
    return struct.pack("<3f", *p)


def verify_one(root, rec):
    path = root / rec["file"]
    if sha256(path) != rec["sha256"]:
        raise AssertionError(f"{path.name}: SHA-256 mismatch")
    tris, normals = read_stl(path)
    if len(tris) != rec["triangle_count"]:
        raise AssertionError(f"{path.name}: triangle count mismatch")
    edges = {}
    unique = set()
    vol = 0.0
    for tri, nrec in zip(tris, normals):
        a, b, c = tri
        cr = cross(sub(b, a), sub(c, a))
        ar = norm(cr) / 2
        if not math.isfinite(ar) or ar < 1e-10:
            raise AssertionError(f"{path.name}: degenerate/nonfinite triangle")
        n = unit(cr)
        if dot(n, nrec) < 0.999:
            raise AssertionError(f"{path.name}: bad facet normal")
        vol += dot(a, cross(b, c)) / 6
        keys = [vertex_key(p) for p in tri]
        unique.update(keys)
        for x, y in ((keys[0], keys[1]), (keys[1], keys[2]), (keys[2], keys[0])):
            key = (x, y) if x < y else (y, x)
            direction = 1 if x < y else -1
            count, orient = edges.get(key, (0, 0))
            edges[key] = (count + 1, orient + direction)
    if any(c != 2 or o != 0 for c, o in edges.values()):
        raise AssertionError(
            f"{path.name}: not a consistently oriented closed 2-manifold"
        )
    if vol <= 0:
        raise AssertionError(f"{path.name}: nonpositive signed volume {vol}")
    if abs(vol - rec["mesh_volume"]) > max(1e-8, abs(vol) * 2e-6):
        raise AssertionError(f"{path.name}: mesh volume mismatch")
    if abs(rec["expected_cut_volume_each"] * 2 - vol) > max(1e-8, abs(vol) * 2e-6):
        raise AssertionError(f"{path.name}: half-cut volume invariant mismatch")
    lo, hi = bbox(tris)
    for k, got in (("min", lo), ("max", hi)):
        if max(abs(a - b) for a, b in zip(got, rec["bounds_world"][k])) > 1e-5:
            raise AssertionError(f"{path.name}: bounds mismatch")
    analytic = rec["analytic_volume"]
    rel = abs(vol - analytic) / analytic
    tol = (
        0.035
        if rec["family"] == "ellipsoid" and rec["parameters"]["icosphere_level"] == 2
        else 0.003
        if rec["family"] == "ellipsoid"
        else 2e-5
    )
    if rel > tol:
        raise AssertionError(f"{path.name}: analytic-volume error {rel:.5g} > {tol}")
    # Check reflection symmetry across the declared local y=0 slicing plane.
    R = tuple(tuple(row) for row in rec["rotation_local_to_world"])
    Rt = transpose(R)
    t = tuple(rec["translation_world"])
    locals_ = []
    for k in unique:
        p = struct.unpack("<3f", k)
        locals_.append(mv(Rt, sub(p, t)))
    cell = 0.001
    tol = 0.00035
    buckets = {}
    for p in locals_:
        key = tuple(math.floor(x / cell) for x in p)
        buckets.setdefault(key, []).append(p)
    for x, y, z in locals_:
        target = (x, -y, z)
        key = tuple(math.floor(q / cell) for q in target)
        found = False
        for dx in (-1, 0, 1):
            for dy in (-1, 0, 1):
                for dz in (-1, 0, 1):
                    for p in buckets.get((key[0] + dx, key[1] + dy, key[2] + dz), ()):
                        if norm(sub(p, target)) <= tol:
                            found = True
                            break
                    if found:
                        break
                if found:
                    break
            if found:
                break
        if not found:
            raise AssertionError(f"{path.name}: local y=0 mirror symmetry mismatch")
    # Normalized binary STL facet count plus all math checks above.
    return {
        "file": path.name,
        "triangles": len(tris),
        "unique_vertices": len(unique),
        "mesh_volume": vol,
        "relative_analytic_volume_error": rel,
        "watertight": True,
    }


def verify(root, repeat=False):
    manifest = json.loads((root / "manifest.json").read_text())
    assert manifest["fixture_count"] == 256 and len(manifest["fixtures"]) == 256
    by_id = {r["id"]: r for r in manifest["fixtures"]}
    for r in manifest["fixtures"]:
        if "duplicate_of" in r and by_id[r["duplicate_of"]]["sha256"] != r["sha256"]:
            raise AssertionError(f"{r['id']}: declared duplicate bytes differ")
    results = [verify_one(root, r) for r in manifest["fixtures"]]
    kinds = {}
    for r in manifest["fixtures"]:
        kinds[r["family"]] = kinds.get(r["family"], 0) + 1
    assert kinds == manifest["family_counts"]
    # The four high-resolution ellipsoid tie/family fixtures are explicit and well sampled.
    ell = {
        r["ellipsoid_invariants"]["kind"]: r
        for r in manifest["fixtures"]
        if r["id"]
        in {"ellipsoid_000", "ellipsoid_001", "ellipsoid_002", "ellipsoid_003"}
    }
    assert set(ell) == {"sphere", "prolate", "oblate", "triaxial"}
    assert all(ell[k]["triangle_count"] == 5120 for k in ell)
    if repeat:
        with tempfile.TemporaryDirectory(prefix="fixture-repeat-") as td:
            again = build(Path(td))
            hashes = {r["id"]: r["sha256"] for r in again["fixtures"]}
            expected = {r["id"]: r["sha256"] for r in manifest["fixtures"]}
            if hashes != expected:
                raise AssertionError("generator is not byte-for-byte reproducible")
    print(
        json.dumps(
            {
                "verified": len(results),
                "family_counts": kinds,
                "transformed": manifest["transformed_count"],
                "ellipsoid_specials": {
                    k: {
                        "triangles": ell[k]["triangle_count"],
                        "radii_xyz": ell[k]["parameters"]["radii_xyz"],
                        "unique_axis_local": ell[k]["ellipsoid_invariants"][
                            "unique_rotation_axis_local"
                        ],
                        "principal_tie": ell[k]["ellipsoid_invariants"][
                            "principal_tie"
                        ],
                        "mirror_planes_local": ell[k]["ellipsoid_invariants"][
                            "finite_mirror_plane_normals_local"
                        ],
                    }
                    for k in sorted(ell)
                },
                "repeatability_checked": repeat,
            },
            sort_keys=True,
            indent=2,
        )
    )


def main():
    p = argparse.ArgumentParser()
    p.add_argument("mode", choices=("generate", "verify"))
    p.add_argument("--dir", type=Path, required=True)
    p.add_argument("--repeat", action="store_true")
    a = p.parse_args()
    if a.mode == "generate":
        m = build(a.dir)
        print(
            f"generated {m['fixture_count']} binary STL fixtures in {a.dir}; transformed={m['transformed_count']}"
        )
    else:
        verify(a.dir, a.repeat)


if __name__ == "__main__":
    main()

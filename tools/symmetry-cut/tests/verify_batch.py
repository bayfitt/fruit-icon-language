#!/usr/bin/env python3
# SPDX-License-Identifier: 0BSD
"""Check a pair of symmetry-cut runs without opening or displaying meshes."""

import argparse
import json
import math
import struct
from pathlib import Path


def dot(a, b):
    return sum(x * y for x, y in zip(a, b))


def signed_volume(triangle, origin):
    a, b, c = (tuple(x - y for x, y in zip(p, origin)) for p in triangle)
    cross = (
        b[1] * c[2] - b[2] * c[1],
        b[2] * c[0] - b[0] * c[2],
        b[0] * c[1] - b[1] * c[0],
    )
    return dot(a, cross) / 6


FAMILIES = {
    "ellipsoid_000": ("approximately_spherical", None),
    "ellipsoid_001": ("approximately_prolate", 0),
    "ellipsoid_002": ("approximately_oblate", 2),
    "ellipsoid_003": ("none_verified", None),
}


def verify(manifest, first, repeat):
    entries = json.loads(manifest.read_text())["fixtures"]
    for root in [first, repeat]:
        actual = {
            p.relative_to(root).as_posix() for p in root.glob("*/*") if p.is_file()
        }
        expected = {
            f"{job['file']}/{name}"
            for job in entries
            for name in ("symmetry.json", "half.stl")
        }
        assert actual == expected, root
    largest_volume_error = 0
    largest_side_error = 0
    for job in entries:
        branch = job["file"]
        report = (first / branch / "symmetry.json").read_bytes()
        stl = (first / branch / "half.stl").read_bytes()
        assert report == (repeat / branch / "symmetry.json").read_bytes(), branch
        assert stl == (repeat / branch / "half.stl").read_bytes(), branch
        record = json.loads(report)
        assert record["source_sha256"] == job["sha256"], branch
        axis = record["symmetry"]
        assert axis["plane_within_tolerance"], (branch, axis["plane"])
        plane = axis["plane"]
        n, a = plane["normal"], plane["point"]
        (count,) = struct.unpack_from("<I", stl, 80)
        assert (
            count > 0
            and count == record["cut"]["triangles"]
            and len(stl) == 84 + 50 * count
        ), branch
        triangles = [
            (face[3:6], face[6:9], face[9:12])
            for face in struct.iter_unpack("<12fH", stl[84:])
        ]
        side = min(dot(n, p) - plane["offset"] for tri in triangles for p in tri)
        largest_side_error = max(largest_side_error, -side)
        assert side >= -3e-6 * axis["mesh_diagonal"], (branch, side)
        # A cap exactly in the cut plane contributes zero signed volume about a.
        # This checks the volume of the kept half using its open triangle surface.
        volume = abs(math.fsum(signed_volume(tri, a) for tri in triangles))
        expected = job["mesh_volume"] / 2
        relative_error = abs(volume - expected) / expected
        largest_volume_error = max(largest_volume_error, relative_error)
        assert relative_error < 0.012, (branch, relative_error)
        if job["id"] in FAMILIES:
            kind, index = FAMILIES[job["id"]]
            rotation = axis["rotation_family"]
            assert axis["tie_detected"] and rotation["kind"] == kind, (branch, rotation)
            if kind != "none_verified":
                assert abs(dot(n, axis["up_axis"])) < 1e-6, (branch, plane)
            if index is not None:
                direction = [row[index] for row in job["rotation_local_to_world"]]
                assert abs(dot(rotation["axis"], direction)) > 0.995, (branch, rotation)
            if job["id"] == "ellipsoid_003":
                assert len(axis["mirror_planes"]) == 3, branch
    print(
        json.dumps(
            {
                "fixtures": len(entries),
                "identical_output_files": 2 * len(entries),
                "worst_half_volume_error_fraction": largest_volume_error,
                "largest_side_roundoff": largest_side_error,
            }
        )
    )


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("manifest", type=Path)
    parser.add_argument("first", type=Path)
    parser.add_argument("repeat", type=Path)
    args = parser.parse_args()
    verify(args.manifest, args.first, args.repeat)

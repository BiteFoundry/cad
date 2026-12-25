import assert from "node:assert/strict";
import { test } from "node:test";

import { computeMeshMetrics, parseStl } from "./stl.js";

/** The 12 triangles of a box as 9 numbers each, wound to face outwards, or inwards when `inward`. */
function box(min, max, inward = false) {
  const corner = (i) => [i & 1 ? max[0] : min[0], i & 2 ? max[1] : min[1], i & 4 ? max[2] : min[2]];
  const quads = [[0, 4, 6, 2], [1, 3, 7, 5], [0, 1, 5, 4], [2, 6, 7, 3], [0, 2, 3, 1], [4, 5, 7, 6]];
  return quads.flatMap(([a, b, c, d]) => [[a, b, c], [a, c, d]])
    .map((tri) => (inward ? tri.reverse() : tri).flatMap(corner));
}

function faceNormal([ax, ay, az, bx, by, bz, cx, cy, cz]) {
  const n = [(by - ay) * (cz - az) - (bz - az) * (cy - ay), (bz - az) * (cx - ax) - (bx - ax) * (cz - az), (bx - ax) * (cy - ay) - (by - ay) * (cx - ax)];
  return n.map((v) => v / Math.hypot(...n));
}

function binaryStl(triangles, { header = "made by a test", normals = true } = {}) {
  const bytes = new Uint8Array(84 + triangles.length * 50);
  const view = new DataView(bytes.buffer);
  bytes.set(new TextEncoder().encode(header));
  view.setUint32(80, triangles.length, true);
  triangles.forEach((tri, t) => {
    const numbers = [...(normals ? faceNormal(tri) : [0, 0, 0]), ...tri];
    numbers.forEach((value, k) => view.setFloat32(84 + t * 50 + k * 4, value, true));
  });
  return bytes;
}

function asciiStl(triangles) {
  const facets = triangles.map((tri) => [
    "  facet normal " + faceNormal(tri).join(" "),
    "    outer loop",
    ...[0, 3, 6].map((k) => "      vertex " + tri.slice(k, k + 3).join(" ")),
    "    endloop",
    "  endfacet",
  ].join("\n"));
  return new TextEncoder().encode(["solid block", ...facets, "endsolid block", ""].join("\n"));
}

const near = (actual, expected, eps = 1e-9) => assert.ok(Math.abs(actual - expected) <= eps, actual + " is not " + expected);
const BLOCK = box([0, 0, 0], [10, 20, 30]);

function assertBlock(model) {
  assert.equal(model.format, "stl");
  assert.equal(model.unit, "mm");
  assert.equal(model.unitAssumed, true);
  assert.deepEqual(model.bbox, { min_x: 0, min_y: 0, min_z: 0, max_x: 10, max_y: 20, max_z: 30 });
  assert.deepEqual(model.origin, [5, 10, 15]);
  assert.deepEqual(model.stats, { parts: 1, triangles: 12, vertices: 8, area: 2200, volume: 6000, isWatertight: true });
  const [part] = model.parts;
  assert.equal(part.name, "block");
  assert.equal(part.color, null);
  assert.ok(part.positions instanceof Float32Array && part.normals instanceof Float32Array && part.indices instanceof Uint32Array);
  assert.equal(part.positions.length, 108);
  assert.deepEqual([...part.positions.slice(0, 9)], [-5, -10, -15, -5, -10, 15, -5, 10, 15]);
  assert.deepEqual([...part.normals.slice(0, 9)], [-1, 0, 0, -1, 0, 0, -1, 0, 0]);
  assert.deepEqual([...part.indices.slice(0, 4)], [0, 1, 2, 3]);
  assert.deepEqual(part.bbox, model.bbox);
  assert.equal(part.volume, 6000);
}

test("reads a binary STL", () => {
  assertBlock(parseStl(binaryStl(BLOCK), "block.stl"));
});

test("reads an ASCII STL", () => {
  assertBlock(parseStl(asciiStl(BLOCK), "block.STL"));
});

test("reads a binary STL whose header starts with solid", () => {
  assertBlock(parseStl(binaryStl(BLOCK, { header: "solid block exported as binary" }), "block.stl"));
});

test("reads a view into a larger buffer", () => {
  const stl = binaryStl(BLOCK);
  const padded = new Uint8Array(stl.length + 7);
  padded.set(stl, 7);
  assertBlock(parseStl(padded.subarray(7), "block.stl"));
});

test("computes the normals a file leaves at zero", () => {
  const [part] = parseStl(binaryStl(BLOCK, { normals: false }), "block.stl").parts;
  assert.deepEqual([...part.normals.slice(0, 9)], [-1, 0, 0, -1, 0, 0, -1, 0, 0]);
  assert.deepEqual([...part.normals.slice(-3)], [0, 0, 1]);
});

test("keeps a 10 mm cube exact at X = 200,000,000 mm", () => {
  const model = parseStl(asciiStl(box([200_000_000, -5, 40], [200_000_010, 5, 50])), "far.stl");
  assert.equal(model.bbox.max_x - model.bbox.min_x, 10);
  assert.deepEqual(model.origin, [200_000_005, 0, 45]);
  const xs = new Set(model.parts[0].positions.filter((_, i) => i % 3 === 0));
  assert.deepEqual([...xs].sort(), [-5, 5]);
  assert.equal(model.stats.area, 600);
  assert.equal(model.stats.volume, 1000);
});

test("gives an inside-out solid its positive volume", () => {
  const { stats } = parseStl(binaryStl(box([0, 0, 0], [10, 20, 30], true)), "inverted.stl");
  assert.equal(stats.isWatertight, true);
  assert.equal(stats.volume, 6000);
});

test("adds the volumes of two separate solids wound opposite ways", () => {
  const { stats } = parseStl(binaryStl([...box([0, 0, 0], [10, 10, 10]), ...box([20, 0, 0], [22, 2, 2], true)]), "two.stl");
  assert.equal(stats.isWatertight, true);
  near(stats.volume, 1008);
});

test("takes a cavity away from a hollow box, whichever way the cavity is wound", () => {
  // The first corner of the cavity looks along X at the diagonal of the outer face: the ray meets an edge.
  for (const inward of [true, false]) {
    const { stats } = parseStl(binaryStl([...box([-5, -5, -5], [5, 5, 5]), ...box([-2, -2, -2], [2, 2, 2], inward)]), "hollow.stl");
    assert.equal(stats.isWatertight, true);
    near(stats.volume, 1000 - 64);
    near(stats.area, 600 + 96);
  }
});

test("adds back a solid that sits inside a cavity", () => {
  const shells = [...box([-5, -5, -5], [5, 5, 5]), ...box([-2, -2, -2], [2, 2, 2], true), ...box([-0.5, -0.5, -0.5], [0.5, 0.5, 0.5])];
  near(parseStl(binaryStl(shells), "nested.stl").stats.volume, 1000 - 64 + 1);
});

test("gives an open mesh no volume", () => {
  const { stats, parts } = parseStl(binaryStl(BLOCK.slice(1)), "open.stl");
  assert.equal(stats.isWatertight, false);
  assert.equal(stats.volume, null);
  assert.equal(parts[0].volume, null);
  assert.equal(stats.area, 2200 - 300);
});

test("rejects watertight volume when a small open triangle collapses under quantization", () => {
  const openTri = [10001, 0, 0, 10001, 10, 0, 10001, 10, 0.005];
  const { stats } = parseStl(asciiStl([...box([0, 0, 0], [10000, 100, 100]), openTri]), "mixed-open.stl");
  assert.equal(stats.isWatertight, false);
  assert.equal(stats.volume, null);
});

test("gives two solids sharing an edge no volume", () => {
  const { stats } = parseStl(binaryStl([...box([0, 0, 0], [1, 1, 1]), ...box([1, 1, 0], [2, 2, 1])]), "edge.stl");
  assert.equal(stats.volume, null);
});

test("refuses a file that is not an STL", () => {
  assert.throws(() => parseStl(new TextEncoder().encode("ISO-10303-21;\nHEADER;\n"), "part.step"), /part\.step is not an STL file/);
  assert.throws(() => parseStl(new Uint8Array(0), "empty.stl"), /empty\.stl is not an STL file/);
});

test("measures indexed parts with their own colour and welds vertices across faces", () => {
  // A tetrahedron as four faces that each bring their own three vertices, as a STEP reader gives them.
  const corners = [[0, 0, 0], [6, 0, 0], [0, 6, 0], [0, 0, 6]];
  const faces = [[0, 2, 1], [0, 1, 3], [0, 3, 2], [1, 2, 3]];
  const part = { name: "tetra", color: [1, 0.5, 0], positions: faces.flat().flatMap((i) => corners[i]), indices: faces.flat().map((_, i) => i) };
  const far = { name: "far", color: null, positions: box([100, 0, 0], [101, 1, 1]).flat(), indices: [...Array(36).keys()] };
  const model = computeMeshMetrics([part, far]);
  assert.deepEqual(model.parts.map((p) => [p.id, p.name, p.color]), [["p0", "tetra", [1, 0.5, 0]], ["p1", "far", null]]);
  near(model.parts[0].volume, 36);
  near(model.parts[1].volume, 1);
  near(model.stats.volume, 37);
  assert.deepEqual(model.parts[1].bbox, { min_x: 100, min_y: 0, min_z: 0, max_x: 101, max_y: 1, max_z: 1 });
  assert.equal(model.stats.vertices, 12);
});

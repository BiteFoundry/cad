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

function binaryStl(triangles, { header = "made by a test", normals = true, attrs = [] } = {}) {
  const bytes = new Uint8Array(84 + triangles.length * 50);
  const view = new DataView(bytes.buffer);
  bytes.set(new TextEncoder().encode(header));
  view.setUint32(80, triangles.length, true);
  triangles.forEach((tri, t) => {
    const numbers = [...(normals ? faceNormal(tri) : [0, 0, 0]), ...tri];
    numbers.forEach((value, k) => view.setFloat32(84 + t * 50 + k * 4, value, true));
    view.setUint16(84 + t * 50 + 48, attrs[t] ?? 0, true);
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

test("origin_offset restores survey coordinates once and keeps GPU vertices local", () => {
  const bytes = binaryStl(BLOCK);
  const local = parseStl(bytes, "block.stl");
  const origin_offset = [1e9, 1e9, 0];
  const extrude = { origin_offset };
  for (const meta of [{ origin_offset }, { extrude }, { origin_offset, extrude }]) {
    const model = parseStl(bytes, "block.stl", meta);
    assert.deepEqual(model.origin, [1e9 + 5, 1e9 + 10, 15]);
    assert.deepEqual(model.bbox, { min_x: 1e9, min_y: 1e9, min_z: 0, max_x: 1e9 + 10, max_y: 1e9 + 20, max_z: 30 });
    assert.deepEqual(model.parts[0].bbox, model.bbox);
    assert.deepEqual(model.parts[0].positions, local.parts[0].positions);
  }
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

// ---- Colours, units and named parts ----

/** Two boxes apart, 12 triangles each: the first in VisCAM #475569 (0xA14D), the second in `second`. */
const PAIR = [...box([0, 0, 0], [10, 10, 10]), ...box([20, 0, 0], [22, 2, 2])];
const pairAttrs = (second) => [...Array(12).fill(0xa14d), ...Array(12).fill(second)];

test("reads the runs of one VisCAM colour as parts", () => {
  const model = parseStl(binaryStl(PAIR, { attrs: pairAttrs(0x801f) }), "pair.stl");
  assert.deepEqual(model.parts.map((p) => [p.id, p.name, p.color, p.triangles]), [
    ["p0", "Part 1", [8 / 31, 10 / 31, 13 / 31], 12],
    ["p1", "Part 2", [0, 0, 1], 12],
  ]);
  near(model.parts[0].volume, 1000);
  near(model.parts[1].volume, 8);
  near(model.stats.volume, 1008);
  assert.deepEqual([model.unit, model.unitAssumed], ["mm", true]);
  // Black is a colour, and a run begins again where the colour of the last one returns.
  const striped = parseStl(binaryStl(PAIR, { attrs: [...Array(6).fill(0x8000), ...Array(12).fill(0), ...Array(6).fill(0x8000)] }), "striped.stl");
  assert.deepEqual(striped.parts.map((p) => [p.color, p.triangles]), [[[0, 0, 0], 6], [null, 12], [[0, 0, 0], 6]]);
});

test("takes an attribute word without bit 15 as no colour, whatever its other bits", () => {
  // Some writers count bytes there, or leave what was in memory.
  assertBlock(parseStl(binaryStl(BLOCK, { attrs: Array.from({ length: 12 }, (_, t) => 0x7fff - t) }), "block.stl"));
  const model = parseStl(binaryStl(PAIR, { attrs: [...Array(12).fill(0xa14d), ...Array.from({ length: 12 }, (_, t) => t + 1)] }), "pair.stl");
  assert.deepEqual(model.parts.map((p) => [p.name, p.color, p.triangles]), [["Part 1", [8 / 31, 10 / 31, 13 / 31], 12], ["Part 2", null, 12]]);
});

test("does not read the colours of a Materialise header as VisCAM", () => {
  const header = "COLOR=\x47\x55\x69\xff,MATERIAL=";
  assertBlock(parseStl(binaryStl(BLOCK, { header, attrs: Array(12).fill(0xa14d) }), "block.stl"));
  assert.equal(parseStl(binaryStl(PAIR, { header: "made by magics color=", attrs: pairAttrs(0x801f) }), "pair.stl").parts.length, 1);
});

test("reads the unit a header names", () => {
  for (const unit of ["mm", "cm", "m", "in", "ft"]) {
    const model = parseStl(binaryStl(BLOCK, { header: "BiteFoundry CAD Binary STL; unit=" + unit }), "block.stl");
    assert.deepEqual([model.unit, model.unitAssumed], [unit, false]);
  }
  assert.deepEqual(parseStl(binaryStl(BLOCK, { header: "exported; UNIT=IN" }), "block.stl").unit, "in");
  // Not a unit of ours, and not a header at all.
  for (const bytes of [binaryStl(BLOCK, { header: "exported; unit=mmm" }), binaryStl(BLOCK, { header: "exported; unit=yd" }), asciiStl(BLOCK)]) {
    const model = parseStl(bytes, "block.stl");
    assert.deepEqual([model.unit, model.unitAssumed], ["mm", true]);
  }
});

test("names and colours the parts as their meta says, in 24 bits", () => {
  const bytes = binaryStl(PAIR, { header: "BiteFoundry CAD Binary STL; unit=mm", attrs: pairAttrs(0) });
  const model = parseStl(bytes, "pair.stl", { unit: "cm", parts: [["교각", "#475569", 12], ["Cap", null, 12]] });
  assert.deepEqual(model.parts.map((p) => [p.id, p.name, p.color, p.triangles]), [
    ["p0", "교각", [0x47 / 255, 0x55 / 255, 0x69 / 255], 12],
    ["p1", "Cap", null, 12],
  ]);
  near(model.parts[1].volume, 8);
  // The unit of the meta comes before that of the header.
  assert.deepEqual([model.unit, model.unitAssumed], ["cm", false]);
  // One part may hold what the colours would split, and an ASCII file has parts too.
  assert.deepEqual(parseStl(bytes, "pair.stl", { parts: [["All", "#ff0000", 24]] }).parts.map((p) => [p.name, p.color]), [["All", [1, 0, 0]]]);
  assert.deepEqual(parseStl(asciiStl(PAIR), "pair.stl", { parts: [["A", "#000000", 12], ["", "#FFFFFF", 12]] }).parts.map((p) => [p.name, p.color]), [["A", [0, 0, 0]], ["Part 2", [1, 1, 1]]]);
});

test("falls back to the colours of the file when the meta counts other triangles", () => {
  const bytes = binaryStl(PAIR, { attrs: pairAttrs(0) });
  for (const parts of [[["A", "#ff0000", 12], ["B", null, 11]], [["A", "#ff0000", 25], ["B", null, -1]], [["A", "#ff0000", 24], ["B", null, 0]], []]) {
    const model = parseStl(bytes, "pair.stl", { unit: "m", parts });
    assert.deepEqual(model.parts.map((p) => [p.name, p.color, p.triangles]), [["Part 1", [8 / 31, 10 / 31, 13 / 31], 12], ["Part 2", null, 12]]);
    assert.equal(model.unit, "m");
  }
  // Without colours either, it is the one part it always was.
  assertBlock(parseStl(binaryStl(BLOCK), "block.stl", { parts: [["A", "#ff0000", 5]] }));
});

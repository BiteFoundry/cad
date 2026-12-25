import assert from "node:assert/strict";
import test from "node:test";

import { animateCamera3d, computeRevealStep, PRESETS, resolveCamera3d, shortestAzimuthDelta } from "./viewer3d.js";

const FOV = Math.PI / 4;
/** A 40 x 20 x 10 model far from zero with one small part, as stl.js gives it: `origin` is the centre of its box. */
const model = {
  origin: [1020, 2010, 5],
  bbox: { min_x: 1000, min_y: 2000, min_z: 0, max_x: 1040, max_y: 2020, max_z: 10 },
  edges: false,
  parts: [{ id: "p0", bbox: { min_x: 1000, min_y: 2000, min_z: 0, max_x: 1004, max_y: 2003, max_z: 10 } }],
};
const fit = (dx, dy, dz, aspect = 1) => Math.hypot(dx, dy, dz) / 2 / Math.sin(Math.atan(Math.tan(FOV / 2) * Math.min(aspect, 1))) * 1.05;
const near = (actual, expected) => assert.ok(Math.abs(actual - expected) < 1e-9, `${actual} is not ${expected}`);

test("shortestAzimuthDelta turns the short way round", () => {
  assert.equal(shortestAzimuthDelta(350, 10), 20);
  assert.equal(shortestAzimuthDelta(10, 350), -20);
  assert.equal(shortestAzimuthDelta(0, 90), 90);
  assert.equal(shortestAzimuthDelta(-45, 315), 0);
  assert.equal(shortestAzimuthDelta(720, 30), 30);
  assert.equal(Math.abs(shortestAzimuthDelta(0, 180)), 180);
  assert.equal(Math.abs(shortestAzimuthDelta(180, 0)), 180);
  assert.equal(Math.abs(shortestAzimuthDelta(90, -90)), 180);
});

test("resolveCamera3d knows the seven views", () => {
  const views = { iso: [-45, 35.264], top: [-90, 90], bottom: [-90, -90], front: [-90, 0], back: [90, 0], right: [0, 0], left: [180, 0] };
  assert.deepEqual(PRESETS, views);
  for (const [preset, [azimuth, elevation]] of Object.entries(views)) {
    const cam = resolveCamera3d(model, { preset }, 1);
    assert.deepEqual([cam.azimuth, cam.elevation], [azimuth, elevation], preset);
    assert.deepEqual(cam.target, [0, 0, 0], preset);
    near(cam.distance, fit(40, 20, 10));
  }
});

test("resolveCamera3d starts from iso and fits the narrow side of the view", () => {
  const cam = resolveCamera3d(model);
  assert.deepEqual([cam.azimuth, cam.elevation, cam.edges, cam.partId], [-45, 35.264, false, null]);
  near(resolveCamera3d(model, {}, 1.6).distance, fit(40, 20, 10));
  near(resolveCamera3d(model, {}, 0.5).distance, fit(40, 20, 10, 0.5));
  assert.ok(resolveCamera3d(model, {}, 0.5).distance > cam.distance);
});

test("resolveCamera3d lets angles replace those of the view, and keeps the elevation on the sphere", () => {
  const cam = resolveCamera3d(model, { preset: "top", azimuth: 120, elevation: 25, edges: true });
  assert.deepEqual([cam.azimuth, cam.elevation, cam.edges], [120, 25, true]);
  assert.equal(resolveCamera3d(model, { preset: "front", azimuth: 240 }).elevation, 0);
  assert.equal(resolveCamera3d(model, { elevation: 135 }).elevation, 90);
  assert.equal(resolveCamera3d(model, { elevation: -135 }).elevation, -90);
});

test("resolveCamera3d multiplies the distance that fits", () => {
  near(resolveCamera3d(model, { distance_factor: 2 }).distance, 2 * fit(40, 20, 10));
  near(resolveCamera3d(model, { distance_factor: 0.05 }, 2).distance, 0.05 * fit(40, 20, 10));
});

test("resolveCamera3d takes a target in file coordinates", () => {
  assert.deepEqual(resolveCamera3d(model, { target: [1020, 2010, 5] }).target, [0, 0, 0]);
  assert.deepEqual(resolveCamera3d(model, { target: [1000, 2020, 0] }).target, [-20, 10, -5]);
});

test("resolveCamera3d lights a part and fits it, unless a target says where to look", () => {
  const cam = resolveCamera3d(model, { part_id: "p0" });
  assert.equal(cam.partId, "p0");
  assert.deepEqual(cam.target, [-18, -8.5, 0]);
  near(cam.distance, fit(4, 3, 10));
  assert.deepEqual(resolveCamera3d(model, { part_id: "p0", target: [1020, 2010, 5] }).target, [0, 0, 0]);
  const unknown = resolveCamera3d(model, { part_id: "p9" });
  assert.deepEqual([unknown.partId, unknown.target], [null, [0, 0, 0]]);
});

test("animateCamera3d is there at once without a start or a duration", () => {
  const to = resolveCamera3d(model, { preset: "top" });
  const seen = [];
  animateCamera3d(null, to, 300, (cam) => seen.push(cam))();
  animateCamera3d(resolveCamera3d(model), to, 0, (cam) => seen.push(cam))();
  assert.deepEqual(seen, [to, to]);
});

test("computeRevealStep shows one part at once, then the rest one by one, and never fewer than before", () => {
  // Four parts in 800 ms: a new one every 200 ms.
  assert.deepEqual(Array.from({ length: 9 }, (_, i) => computeRevealStep(0, 4, i * 100, 800)), [1, 1, 1, 2, 2, 3, 3, 4, 4]);
  assert.equal(computeRevealStep(0, 4, -50, 800), 1);
  const seen = Array.from({ length: 951 }, (_, ms) => computeRevealStep(0, 7, ms, 950));
  seen.forEach((count, ms) => assert.ok(Number.isInteger(count) && count >= (seen[ms - 1] ?? 1) && count - (seen[ms - 1] ?? 1) <= 1, "at " + ms + " ms"));
  assert.deepEqual([seen[0], seen.at(-2), seen.at(-1)], [1, 7, 7]);
  assert.deepEqual([...new Set(seen)], [1, 2, 3, 4, 5, 6, 7]);
});

test("computeRevealStep starts after the parts that were already there", () => {
  assert.deepEqual([0, 400, 401, 799, 800].map((ms) => computeRevealStep(3, 5, ms, 800)), [4, 4, 5, 5, 5]);
  assert.deepEqual([0, 100, 500, 999].map((ms) => computeRevealStep(9, 10, ms, 1000)), [10, 10, 10, 10]);
  const seen = Array.from({ length: 65 }, (_, i) => computeRevealStep(12, 20, i * 10, 640));
  assert.deepEqual([...new Set(seen)], [13, 14, 15, 16, 17, 18, 19, 20]);
});

test("computeRevealStep shows every part without a duration, past its end, or with none to add", () => {
  assert.equal(computeRevealStep(0, 6, 0, 0), 6);
  assert.equal(computeRevealStep(2, 6, 0, -100), 6);
  assert.equal(computeRevealStep(0, 6, 800, 800), 6);
  assert.equal(computeRevealStep(2, 6, 5000, 800), 6);
  assert.equal(computeRevealStep(6, 6, 100, 800), 6);
  assert.equal(computeRevealStep(9, 6, 100, 800), 6);
  assert.equal(computeRevealStep(0, 0, 100, 800), 0);
});

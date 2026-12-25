import assert from "node:assert/strict";
import { test } from "node:test";

import {
  adjustCadColor, cloudPath, fitCameraBox, formatMeasureArea, formatMeasureLength, gridStepForScale, normalizeRot, rotatedWorldSize,
  snapToSegments, toScreenPoint, toWorldPoint,
} from "./geom2d.js";

const [W, H] = [800, 600];
const QUARTER = Math.PI / 2;
const near = (actual, expected, eps = 1e-9) => {
  actual.forEach((v, i) => assert.ok(Math.abs(v - expected[i]) <= eps, `${actual} is not ${expected}`));
};
/** A viewport of `segments`, each [x0, y0, x1, y1] relative to `origin`. */
const cadvOf = (origin, segments) => ({
  originX: origin[0],
  originY: origin[1],
  segF32: new Float32Array(segments.flatMap((s) => [...s, 0])),
});

test("normalizeRot keeps an angle within one turn", () => {
  assert.equal(normalizeRot(0), 0);
  assert.equal(normalizeRot(-QUARTER), 3 * QUARTER);
  assert.equal(normalizeRot(5 * QUARTER), QUARTER);
  assert.equal(normalizeRot(2 * Math.PI - 1e-12), 0);
  assert.equal(normalizeRot(-1e-12), 0);
  // Four quarter turns come back to exactly no turn.
  let rot = 0;
  for (let i = 0; i < 4; i++) rot = normalizeRot(rot + QUARTER);
  assert.equal(rot, 0);
});

test("an unturned camera maps as before rotation existed", () => {
  const cam = { x: 100, y: 50, scale: 2, rot: 0 };
  assert.deepEqual(toScreenPoint([110, 60], cam, W, H), [420, 280]);
  assert.deepEqual(toWorldPoint([420, 280], cam, W, H), [110, 60]);
});

test("a quarter turn is clockwise on screen", () => {
  const cam = { x: 0, y: 0, scale: 1, rot: QUARTER };
  // What was to the right of the center is now below it, and what was above is to the right.
  near(toScreenPoint([10, 0], cam, W, H), [400, 310]);
  near(toScreenPoint([0, 10], cam, W, H), [410, 300]);
});

test("screen and world round-trip at any angle", () => {
  for (const rot of [0, 0.3, QUARTER, 2, Math.PI, 4.5, 6]) {
    const cam = { x: 2e8, y: -3e6, scale: 0.37, rot };
    for (const world of [[2e8, -3e6], [2e8 + 812.5, -3e6 - 77.25], [2e8 - 1e4, -3e6 + 5e3]]) {
      near(toWorldPoint(toScreenPoint(world, cam, W, H), cam, W, H), world, 1e-6);
    }
  }
});

test("a pan by a screen delta moves every point by that delta", () => {
  const cam = { x: 40, y: -20, scale: 3, rot: 1.1 };
  const [dx, dy] = [37, -12];
  const before = toScreenPoint([55, -8], cam, W, H);
  const [ax, ay] = toWorldPoint([0, 0], cam, W, H);
  const [bx, by] = toWorldPoint([dx, dy], cam, W, H);
  const panned = { ...cam, x: cam.x - (bx - ax), y: cam.y - (by - ay) };
  near(toScreenPoint([55, -8], panned, W, H), [before[0] + dx, before[1] + dy]);
});

test("a zoom keeps the world point under the pointer", () => {
  const cam = { x: 40, y: -20, scale: 3, rot: 2.4 };
  const pointer = [130, 505];
  const anchor = toWorldPoint(pointer, cam, W, H);
  const zoomed = { ...cam, scale: cam.scale * 1.7 };
  const [x, y] = toWorldPoint(pointer, zoomed, W, H);
  zoomed.x += anchor[0] - x;
  zoomed.y += anchor[1] - y;
  near(toScreenPoint(anchor, zoomed, W, H), pointer);
});

test("rotatedWorldSize is the upright box around the turned stage", () => {
  assert.deepEqual(rotatedWorldSize(W, H, 0), [W, H]);
  near(rotatedWorldSize(W, H, QUARTER), [H, W]);
  near(rotatedWorldSize(W, H, Math.PI / 4), [1400 / Math.SQRT2, 1400 / Math.SQRT2]);
});

test("fitCameraBox shows the whole box at any angle", () => {
  const box = { min_x: 0, min_y: 0, max_x: 400, max_y: 100 };
  assert.deepEqual(fitCameraBox(box, W, H, 1, 0), { x: 200, y: 50, scale: 2, rot: 0 });
  // Turned a quarter, the long side of the box runs down the short side of the stage.
  near([fitCameraBox(box, W, H, 1, QUARTER).scale], [1.5]);
  for (const rot of [0, 0.4, QUARTER, 2.2, 5]) {
    const cam = fitCameraBox(box, W, H, 1.08, rot);
    assert.equal(cam.rot, rot);
    for (const corner of [[0, 0], [400, 0], [400, 100], [0, 100]]) {
      const [sx, sy] = toScreenPoint(corner, cam, W, H);
      assert.ok(sx >= 0 && sx <= W && sy >= 0 && sy <= H, `${corner} is off stage at ${rot}`);
    }
  }
  assert.deepEqual(fitCameraBox(null, W, H, 1, 0), { x: 0.5, y: 0.5, scale: 600, rot: 0 });
  assert.equal(fitCameraBox({ min_x: 5, min_y: 5, max_x: 5, max_y: 5 }, W, H, 1.08, 0).scale, 1);
});

test("gridStepForScale picks the next 1-2-5 step at least 36 px wide", () => {
  assert.equal(gridStepForScale(36), 1);
  assert.equal(gridStepForScale(30), 2);
  assert.equal(gridStepForScale(10), 5);
  assert.equal(gridStepForScale(7), 10);
  assert.equal(gridStepForScale(0.036), 1000);
  assert.equal(gridStepForScale(100), 0.5);
  for (const scale of [0.00013, 0.02, 0.9, 3.3, 47, 8100]) {
    const px = gridStepForScale(scale) * scale;
    assert.ok(px >= 36 - 1e-6 && px <= 90 + 1e-6, `${px} px at ${scale}`);
  }
});

test("snapToSegments takes ends and middles within reach", () => {
  const origin = [2e8, 5e6];
  const cadv = cadvOf(origin, [[0, 0, 100, 0], [100, 0, 100, 40]]);
  const at = (dx, dy) => [origin[0] + dx, origin[1] + dy];
  assert.deepEqual(snapToSegments(at(97, 2), cadv, 10, 2), { point: at(100, 0), kind: "end" });
  assert.deepEqual(snapToSegments(at(52, -3), cadv, 10, 2), { point: at(50, 0), kind: "mid" });
  assert.deepEqual(snapToSegments(at(103, 22), cadv, 10, 2), { point: at(100, 20), kind: "mid" });
  assert.equal(snapToSegments(at(30, 30), cadv, 10, 2), null);
  assert.equal(snapToSegments(at(75, 0), cadv, 10, 2), null);
  assert.equal(snapToSegments(at(0, 0), cadvOf(origin, []), 10, 2), null);
});

test("formatMeasureArea and formatMeasureLength never round small non-zero measurements to 0", () => {
  // Small mm² loop (19.061 mm² = 0.000019061 m²) keeps native units in both narrow and wide views.
  assert.equal(formatMeasureArea(19.061, "mm", 0.001, true, "en-US"), "19.061 mm²");
  assert.equal(formatMeasureArea(19.061, "mm", 0.001, false, "en-US"), "19.061 mm²");
  // Normal building-scale loop formats in ㎡ (compact) or ㎡ + native (wide).
  assert.equal(formatMeasureArea(19_061_000, "mm", 0.001, true, "en-US"), "19.061 ㎡");
  assert.equal(formatMeasureArea(19_061_000, "mm", 0.001, false, "en-US"), "19.061 ㎡ (19,061,000 mm²)");
  // Tiny native-meter area keeps significant digits instead of displaying 0 ㎡.
  assert.equal(formatMeasureArea(0.0001906, "m", 1, true, "en-US"), "0.000191 ㎡");
  // Length falls back to native mm when meters would round to 0, while 20 mm stays 0.02 m in compact mode.
  assert.equal(formatMeasureLength(20, "mm", 0.001, true, "en-US"), "0.02 m");
  assert.equal(formatMeasureLength(0.45, "mm", 0.001, true, "en-US"), "0.45 mm");
  assert.equal(formatMeasureLength(0.45, "mm", 0.001, false, "en-US"), "0.45 mm");
});

test("snapToSegments prefers an end that is nearly as near as a middle", () => {
  // The middle of the short segment lies 4 from its ends.
  const cadv = cadvOf([0, 0], [[0, 0, 8, 0]]);
  assert.equal(snapToSegments([2.5, 0], cadv, 10, 2).kind, "end");
  assert.deepEqual(snapToSegments([2.5, 0], cadv, 10, 2).point, [0, 0]);
  assert.equal(snapToSegments([3.5, 0], cadv, 10, 2).kind, "mid");
  assert.equal(snapToSegments([3.5, 0], cadv, 10, 0).kind, "mid");
  assert.equal(snapToSegments([2.5, 0], cadv, 10, 0).kind, "mid");
});

const luminance = ([r, g, b]) => 0.2126 * r + 0.7152 * g + 0.0722 * b;
const [YELLOW, GREEN, CYAN, BLUE, RED] = [[255, 255, 0], [0, 255, 0], [0, 255, 255], [0, 0, 255], [220, 38, 38]];

test("adjustCadColor inks white and keeps bright hues apart on the light page", () => {
  assert.deepEqual(adjustCadColor(255, 255, 255, true), [0x18, 0x18, 0x1b]);
  // A light gray is ink too; a mid-gray stays as is (matching Rust paper_ink); a pale hue is darkened as a hue.
  assert.deepEqual(adjustCadColor(200, 200, 200, true), [0x18, 0x18, 0x1b]);
  assert.deepEqual(adjustCadColor(160, 160, 160, true), [160, 160, 160]);
  assert.notDeepEqual(adjustCadColor(255, 255, 200, true), [0x18, 0x18, 0x1b]);

  const [yellow, green, cyan] = [YELLOW, GREEN, CYAN].map((c) => adjustCadColor(...c, true));
  assert.deepEqual([yellow, green, cyan], [[129, 129, 0], [0, 168, 0], [0, 152, 152]]);
  for (const color of [yellow, green, cyan]) assert.ok(luminance(color) <= 125, `${color} is too bright`);
  assert.equal(new Set([yellow, green, cyan].map(String)).size, 3);
});

test("adjustCadColor lifts black and deep blue on the dark page", () => {
  assert.deepEqual(adjustCadColor(0, 0, 0, false), [0xd1, 0xd5, 0xdb]);
  assert.deepEqual(adjustCadColor(63, 63, 63, false), [0xd1, 0xd5, 0xdb]);
  const blue = adjustCadColor(...BLUE, false);
  assert.deepEqual(blue, [115, 115, 255]);
  assert.ok(luminance(blue) > 90);
  // What already reads on its page is drawn as it is.
  assert.deepEqual(adjustCadColor(...YELLOW, false), YELLOW);
  assert.deepEqual(adjustCadColor(...BLUE, true), BLUE);
});

test("adjustCadColor leaves a mid-tone red alone on both pages", () => {
  assert.deepEqual(adjustCadColor(...RED, true), RED);
  assert.deepEqual(adjustCadColor(...RED, false), RED);
});

test("adjustCadColor gives whole channels within 0..255 for every color", () => {
  const steps = [0, 1, 31, 32, 63, 64, 100, 127, 128, 145, 146, 179, 180, 200, 223, 224, 254, 255];
  for (const r of steps) for (const g of steps) for (const b of steps) for (const isLight of [true, false]) {
    const out = adjustCadColor(r, g, b, isLight);
    assert.equal(out.length, 3);
    assert.ok(out.every((c) => Number.isInteger(c) && c >= 0 && c <= 255), `${[r, g, b]} gave ${out}`);
  }
});

/** The arcs of a cloud path as [p0, p1, p2, p3], and whether it is one closed loop. */
function cloudArcs(d) {
  const [, start, rest] = d.match(/^M(\S+?)(C.*)Z$/);
  const point = (s) => s.split(",").map(Number);
  let at = point(start);
  const arcs = rest.slice(1).split("C").map((arc) => {
    const [p1, p2, p3] = arc.split(" ").map(point);
    const from = at;
    at = p3;
    return [from, p1, p2, p3];
  });
  return { arcs, closed: at[0] === point(start)[0] && at[1] === point(start)[1] };
}
/** The point of a cubic Bézier arc at its middle. */
const arcMid = ([p0, p1, p2, p3]) => [0, 1].map((i) => (p0[i] + 3 * p1[i] + 3 * p2[i] + p3[i]) / 8);
const turn = ([x, y], rad) => [x * Math.cos(rad) - y * Math.sin(rad), x * Math.sin(rad) + y * Math.cos(rad)];
/** A 120 by 60 box about the origin, as screen corners. */
const BOX = [[-60, -30], [60, -30], [60, 30], [-60, 30]];
/** How far outside that box a point is: negative when inside. */
const outsideBox = ([x, y]) => Math.max(Math.abs(x) - 60, Math.abs(y) - 30);

test("cloudPath scallops every edge of a box away from its inside", () => {
  for (const corners of [BOX, [...BOX].reverse()]) {
    const d = cloudPath(corners);
    assert.equal(d.match(/M/g).length, 1);
    const { arcs, closed } = cloudArcs(d);
    assert.ok(closed, "the last arc ends where the first starts");
    // ceil(120 / 12) and ceil(60 / 12) arcs, twice.
    assert.equal(arcs.length, 30);
    for (const arc of arcs) {
      const [p0, p1, p2, p3] = arc;
      near([Math.hypot(p3[0] - p0[0], p3[1] - p0[1])], [12], 0.02);
      near([outsideBox(p0), outsideBox(p3)], [0, 0], 0.02);
      // Both handles and the middle of the arc are out of the box, the middle by a quarter of the chord.
      assert.ok(outsideBox(p1) > 3.9 && outsideBox(p2) > 3.9, `handles of ${arc} point inward`);
      near([outsideBox(arcMid(arc))], [3], 0.02);
    }
  }
});

test("cloudPath bulges outward at any turn of the view, in either winding", () => {
  // The sides are no multiple of this chord, so the count of arcs does not hang on a rounding error of a turned length.
  const flat = cloudArcs(cloudPath(BOX, 13)).arcs;
  assert.equal(flat.length, 30);
  for (const rad of [0.3, Math.PI / 4, QUARTER, 2.4, Math.PI, 4, 5.9]) {
    const move = (p) => turn(p, rad).map((v, i) => v + [400, 300][i]);
    const back = ([x, y]) => turn([x - 400, y - 300], -rad);
    const turned = cloudArcs(cloudPath(BOX.map(move), 13));
    assert.ok(turned.closed);
    assert.equal(turned.arcs.length, 30);
    turned.arcs.forEach((arc, i) => {
      near([outsideBox(back(arcMid(arc)))], [3], 0.03);
      // The cloud turns with its box: no edge flips to the inside.
      arc.forEach((p, k) => near(back(p), flat[i][k], 0.03));
    });
    for (const arc of cloudArcs(cloudPath(BOX.map(move).reverse(), 13)).arcs) near([outsideBox(back(arcMid(arc)))], [3], 0.03);
  }
});

test("cloudPath takes the chord as the longest arc and gives an edge at least one", () => {
  assert.equal(cloudArcs(cloudPath(BOX, 24)).arcs.length, 16);
  // 125 is not a multiple of 12: eleven arcs, each shorter than the chord.
  const uneven = cloudArcs(cloudPath([[0, 0], [125, 0], [125, 5], [0, 5]]));
  assert.equal(uneven.arcs.length, 11 + 1 + 11 + 1);
  near([uneven.arcs[0][3][0]], [125 / 11], 0.01);
  assert.ok(uneven.closed);
});

test("cloudPath of a box without a size is empty, and a line still closes", () => {
  assert.equal(cloudPath([[5, 5], [5, 5], [5, 5], [5, 5]]), "");
  assert.equal(cloudPath([[5, 5], [5.0005, 5], [5.0005, 5.0005], [5, 5.0005]]), "");
  // Two of the edges have no length: the other two bulge to either side of the line.
  const line = cloudArcs(cloudPath([[0, 0], [24, 0], [24, 0], [0, 0]]));
  assert.ok(line.closed);
  assert.deepEqual(line.arcs.map((arc) => Math.sign(arcMid(arc)[1])), [-1, -1, 1, 1]);
});

test("cloudPath caps a huge box at 200 arcs an edge", () => {
  const d = cloudPath([[-1e6, -5e5], [1e6, -5e5], [1e6, 5e5], [-1e6, 5e5]]);
  const { arcs, closed } = cloudArcs(d);
  assert.equal(arcs.length, 800);
  assert.ok(closed);
  assert.ok(!/NaN|Infinity/.test(d));
  // A box that needs 201 arcs a side at the default chord gets 200.
  assert.equal(cloudArcs(cloudPath([[0, 0], [2412, 0], [2412, 2412], [0, 2412]])).arcs.length, 800);
  assert.equal(cloudArcs(cloudPath([[0, 0], [2388, 0], [2388, 2388], [0, 2388]])).arcs.length, 796);
});

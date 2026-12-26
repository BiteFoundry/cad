import assert from "node:assert/strict";
import { test } from "node:test";

import {
  MCP_CLIENTS, adjustCadColor, buildMcpConnect, cloudPath, constrainPoint, fitCameraBox, formatMeasureArea, formatMeasureLength, gridStepForScale, normalizeRot, parseCadInput, rotatedWorldSize,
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

const P0 = [1000, 2000];

test("parseCadInput reads an absolute x,y", () => {
  assert.deepEqual(parseCadInput("100,200"), [100, 200]);
  assert.deepEqual(parseCadInput("  -12.5, 30 "), [-12.5, 30]);
  assert.deepEqual(parseCadInput("1 , 2"), [1, 2]);
  assert.deepEqual(parseCadInput("+.5,-2."), [0.5, -2]);
  assert.deepEqual(parseCadInput("1e3,-2.5E-2"), [1000, -0.025]);
  assert.deepEqual(parseCadInput("0,0"), [0, 0]);
  // An absolute point needs no last point, and is not moved by one.
  assert.deepEqual(parseCadInput("100,200", P0, [1, 0]), [100, 200]);
});

test("parseCadInput reads @dx,dy from the last point", () => {
  assert.deepEqual(parseCadInput("@100,-50", P0), [1100, 1950]);
  assert.deepEqual(parseCadInput(" @ -0.5 , 1e2 ", P0), [999.5, 2100]);
  assert.deepEqual(parseCadInput("@0,0", P0), P0);
  for (const last of [null, undefined, [1], [1, 2, 3], [NaN, 0], [0, Infinity], "1,2", { 0: 1, 1: 2 }]) {
    assert.equal(parseCadInput("@100,-50", last), null, String(last) + " is no last point");
  }
});

test("parseCadInput reads @dist<deg counter-clockwise from +X", () => {
  near(parseCadInput("@500<45", P0), [1000 + 500 * Math.SQRT1_2, 2000 + 500 * Math.SQRT1_2]);
  near(parseCadInput("@200<30", [0, 0]), [100 * Math.sqrt(3), 100]);
  near(parseCadInput("@ 10 < 135", [0, 0]), [-10 * Math.SQRT1_2, 10 * Math.SQRT1_2]);
  // A negative distance runs the other way, and an angle past a whole turn wraps.
  near(parseCadInput("@-10<45", [0, 0]), [-10 * Math.SQRT1_2, -10 * Math.SQRT1_2]);
  near(parseCadInput("@10<405", [0, 0]), [10 * Math.SQRT1_2, 10 * Math.SQRT1_2]);
  // On an axis the other coordinate stays exactly where it was.
  assert.deepEqual(parseCadInput("@100<-90", P0), [1000, 1900]);
  assert.deepEqual(parseCadInput("@100<90", P0), [1000, 2100]);
  assert.deepEqual(parseCadInput("@100<180", P0), [900, 2000]);
  assert.deepEqual(parseCadInput("@100<0", P0), [1100, 2000]);
  assert.deepEqual(parseCadInput("@100<270", P0), [1000, 1900]);
  assert.deepEqual(parseCadInput("@100<360", P0), [1100, 2000]);
  assert.equal(parseCadInput("@500<45"), null);
  assert.equal(parseCadInput("@500<45", [NaN, 0]), null);
  // Without @ it is none of the four forms.
  assert.equal(parseCadInput("500<45", P0, [1, 0]), null);
});

test("parseCadInput takes a bare distance along the cursor direction", () => {
  assert.deepEqual(parseCadInput("1500", P0, [1, 0]), [2500, 2000]);
  assert.deepEqual(parseCadInput("25.5", P0, [0, -7]), [1000, 1974.5]);
  near(parseCadInput(" 10 ", [0, 0], [3, 4]), [6, 8]);
  near(parseCadInput("1e2", [0, 0], [-1, 1]), [-100 * Math.SQRT1_2, 100 * Math.SQRT1_2]);
  for (const bare of ["0", "-5", "0.0", "-1e3"]) assert.equal(parseCadInput(bare, P0, [1, 0]), null, bare);
  assert.equal(parseCadInput("1500", null, [1, 0]), null);
  for (const dir of [null, undefined, [0, 0], [1], [1, 0, 0], [NaN, 1], [Infinity, 0]]) {
    assert.equal(parseCadInput("1500", P0, dir), null, String(dir) + " is no direction");
  }
  // @ takes a pair, not a distance.
  assert.equal(parseCadInput("@1500", P0, [1, 0]), null);
});

test("parseCadInput gives null for what is no coordinate", () => {
  for (const alias of ["L", "REC", "U", "C", "l", "line", "PL", "E", "e", "M", "CO", "undo", "e5", "1e", "E1"]) {
    assert.equal(parseCadInput(alias, P0, [1, 0]), null, alias);
  }
  for (const raw of [
    "", "   ", "@", ",", "<", "100,", ",200", "@,5", "100,200,300", "100 200", "1,2 3", "10;20", "1..2,3", "--1,2", "1,2x", "x1,2",
    "@@1,2", "1,@2", "@5<", "@<45", "@5<45<90", "@5<45,1", "0x10,1", "1_000,2", "NaN,1", "Infinity,1", "@Infinity<0",
  ]) {
    assert.equal(parseCadInput(raw, P0, [1, 0]), null, JSON.stringify(raw));
  }
  for (const raw of [null, undefined, 1500, 0, NaN, [100, 200], { x: 1 }, true]) assert.equal(parseCadInput(raw, P0, [1, 0]), null);
  // A number too large for a double, typed or summed, is no point.
  for (const raw of ["1e999,0", "0,-1e999", "@1e999,0", "@1e999<0", "@1<1e999", "1e999"]) {
    assert.equal(parseCadInput(raw, P0, [1, 0]), null, raw);
  }
  assert.equal(parseCadInput("@1e308,0", [1e308, 0]), null);
  assert.equal(parseCadInput("1e308", [1e308, 0], [1, 0]), null);
});

test("constrainPoint leaves a point free without a base, a mode, or a distance", () => {
  const raw = [130, 40];
  assert.deepEqual(constrainPoint(raw, null, { ortho: true }), { point: raw, guideAngleDeg: null });
  assert.deepEqual(constrainPoint(null, P0, { ortho: true }), { point: null, guideAngleDeg: null });
  assert.deepEqual(constrainPoint(undefined, P0, { polarStepDeg: 45 }), { point: undefined, guideAngleDeg: null });
  for (const opts of [undefined, {}, { ortho: false }, { polarStepDeg: 0 }, { ortho: false, polarStepDeg: -15 }]) {
    const out = constrainPoint(raw, [100, 30], opts);
    assert.equal(out.point, raw);
    assert.equal(out.guideAngleDeg, null);
  }
  // On the base itself there is no direction to lock, and the base is not handed out to be changed.
  for (const opts of [{}, { ortho: true }, { polarStepDeg: 45 }, { ortho: true, polarStepDeg: 45 }]) {
    const out = constrainPoint([1000, 2000], P0, opts);
    assert.deepEqual(out, { point: [1000, 2000], guideAngleDeg: null });
    assert.notEqual(out.point, P0);
  }
});

test("constrainPoint in Ortho keeps the larger offset", () => {
  const ortho = (dx, dy, opts = { ortho: true }) => constrainPoint([P0[0] + dx, P0[1] + dy], P0, opts);
  assert.deepEqual(ortho(30, 10), { point: [1030, 2000], guideAngleDeg: 0 });
  assert.deepEqual(ortho(-30, 29), { point: [970, 2000], guideAngleDeg: 180 });
  assert.deepEqual(ortho(10, 30), { point: [1000, 2030], guideAngleDeg: 90 });
  assert.deepEqual(ortho(29, -30), { point: [1000, 1970], guideAngleDeg: 270 });
  // A point already on an axis stays put, and a tie goes to the horizontal.
  assert.deepEqual(ortho(0, 5), { point: [1000, 2005], guideAngleDeg: 90 });
  assert.deepEqual(ortho(-5, 0), { point: [995, 2000], guideAngleDeg: 180 });
  assert.deepEqual(ortho(20, 20), { point: [1020, 2000], guideAngleDeg: 0 });
  assert.deepEqual(ortho(-20, 20), { point: [980, 2000], guideAngleDeg: 180 });
  assert.deepEqual(ortho(-20, -20), { point: [980, 2000], guideAngleDeg: 180 });
  // Ortho comes before polar tracking: 45° is a polar ray, but not an Ortho one.
  assert.deepEqual(ortho(21, 20, { ortho: true, polarStepDeg: 45 }), { point: [1021, 2000], guideAngleDeg: 0 });
  assert.deepEqual(ortho(20, 21, { ortho: true, polarStepDeg: 45 }), { point: [1000, 2021], guideAngleDeg: 90 });
});

test("constrainPoint in Ortho is exact far from the origin", () => {
  const base = [2e8 + 0.1, -3e6 - 0.7];
  const out = constrainPoint([base[0] + 812.53, base[1] + 3.21], base, { ortho: true });
  assert.deepEqual(out, { point: [base[0] + 812.53, base[1]], guideAngleDeg: 0 });
});

/** The point at `len` from `base` toward `deg`. */
const polarAt = (base, len, deg) => [base[0] + len * Math.cos((deg * Math.PI) / 180), base[1] + len * Math.sin((deg * Math.PI) / 180)];

test("constrainPoint snaps to a polar ray within its cone and keeps the distance", () => {
  for (const step of [15, 30, 45, 90]) {
    for (let ray = 0; ray < 360; ray += step) {
      for (const off of [-4.5, -1, 0, 2, 4.5]) {
        const { point, guideAngleDeg } = constrainPoint(polarAt(P0, 250, ray + off), P0, { polarStepDeg: step });
        assert.equal(guideAngleDeg, ray, off + "° off " + ray + "° at step " + step);
        near(point, polarAt(P0, 250, ray), 1e-9);
        near([Math.hypot(point[0] - P0[0], point[1] - P0[1])], [250], 1e-9);
      }
    }
  }
});

test("constrainPoint leaves a point outside the polar cone free", () => {
  for (const [step, off] of [[15, 5.5], [15, 7.4], [30, 6], [30, 15], [45, 22], [90, 5.5], [90, 45], [90, -44]]) {
    for (let ray = 0; ray < 360; ray += step) {
      const raw = polarAt(P0, 250, ray + off);
      const out = constrainPoint(raw, P0, { polarStepDeg: step });
      assert.equal(out.point, raw, off + "° off " + ray + "° at step " + step);
      assert.equal(out.guideAngleDeg, null);
    }
  }
});

test("constrainPoint narrows the polar cone to a third of a small step", () => {
  // A third of 6° is 2°, less than the 5° of a wide step.
  assert.equal(constrainPoint(polarAt(P0, 100, 13.5), P0, { polarStepDeg: 6 }).guideAngleDeg, 12);
  assert.equal(constrainPoint(polarAt(P0, 100, 14.5), P0, { polarStepDeg: 6 }).guideAngleDeg, null);
  assert.equal(constrainPoint(polarAt(P0, 100, 15.5), P0, { polarStepDeg: 6 }).guideAngleDeg, null);
  assert.equal(constrainPoint(polarAt(P0, 100, 16.5), P0, { polarStepDeg: 6 }).guideAngleDeg, 18);
});

test("constrainPoint gives polar guide angles within [0, 360) and exact axis rays", () => {
  // Just below a whole turn the ray is 0°, not 360°.
  assert.deepEqual(constrainPoint(polarAt([0, 0], 100, 358), [0, 0], { polarStepDeg: 45 }).guideAngleDeg, 0);
  assert.equal(constrainPoint(polarAt([0, 0], 100, -44), [0, 0], { polarStepDeg: 45 }).guideAngleDeg, 315);
  assert.equal(constrainPoint(polarAt([0, 0], 100, -92), [0, 0], { polarStepDeg: 90 }).guideAngleDeg, 270);
  // On an axis ray the other coordinate is exactly the base's.
  const base = [12.5, -7.25];
  const up = constrainPoint([base[0] + 3, base[1] + 400], base, { polarStepDeg: 90 });
  assert.equal(up.guideAngleDeg, 90);
  assert.equal(up.point[0], base[0]);
  near([up.point[1]], [base[1] + Math.hypot(3, 400)]);
  const left = constrainPoint([base[0] - 400, base[1] - 3], base, { polarStepDeg: 15 });
  assert.equal(left.guideAngleDeg, 180);
  assert.equal(left.point[1], base[1]);
  const down = constrainPoint([base[0] + 3, base[1] - 400], base, { polarStepDeg: 30 });
  assert.equal(down.guideAngleDeg, 270);
  assert.equal(down.point[0], base[0]);
  const right = constrainPoint([base[0] + 400, base[1] - 3], base, { polarStepDeg: 45 });
  assert.equal(right.guideAngleDeg, 0);
  assert.equal(right.point[1], base[1]);
});

test("a typed distance runs along the constrained direction", () => {
  // What the editor does with Ortho on: constrain the cursor, then enter a length along that ray.
  const cursor = [P0[0] + 80, P0[1] - 7];
  const { point } = constrainPoint(cursor, P0, { ortho: true });
  assert.deepEqual(parseCadInput("1500", P0, [point[0] - P0[0], point[1] - P0[1]]), [2500, 2000]);
});

test("buildMcpConnect generates 1-click commands, JSON, masked live configs, and Cursor/VS Code deep links for all 6 clients", () => {
  assert.deepEqual(MCP_CLIENTS.map((c) => c.id), ["claude-code", "codex", "claude-desktop", "cursor", "vscode", "gemini-cli"]);
  const cc = buildMcpConnect("claude-code");
  assert.equal(cc.copy, "claude mcp add cad -- npx -y @bitefoundry/cad mcp --root .");
  const cx = buildMcpConnect("codex");
  assert.equal(cx.copy, "codex mcp add cad -- npx -y @bitefoundry/cad mcp --root .");
  const cd = buildMcpConnect("claude-desktop");
  assert.deepEqual(JSON.parse(cd.copy).mcpServers.cad, { command: "npx", args: ["-y", "@bitefoundry/cad", "mcp", "--root", "."] });
  const cu = buildMcpConnect("cursor");
  assert.ok(cu.deepLink.startsWith("cursor://anysphere.cursor-deeplink/mcp/install?name=cad&config="));
  const cuDecoded = JSON.parse(Buffer.from(decodeURIComponent(cu.deepLink.split("config=")[1]), "base64").toString("utf8"));
  assert.deepEqual(cuDecoded, { command: "npx", args: ["-y", "@bitefoundry/cad", "mcp", "--root", "."] });
  const vs = buildMcpConnect("vscode");
  assert.ok(vs.deepLink.startsWith("vscode:mcp/install?"));
  const vsDecoded = JSON.parse(decodeURIComponent(vs.deepLink.split("?")[1]));
  assert.deepEqual(vsDecoded, { name: "cad", type: "stdio", command: "npx", args: ["-y", "@bitefoundry/cad", "mcp", "--root", "."] });
  const gm = buildMcpConnect("gemini-cli");
  assert.equal(gm.copy, "gemini mcp add cad npx -y @bitefoundry/cad mcp --root .");

  // Live HTTP mode masks the session token in visible display text while copying the real token
  const live = { url: "http://127.0.0.1:4321/mcp", token: "secret-tok" };
  const ccLive = buildMcpConnect("claude-code", { live });
  assert.ok(ccLive.copy.includes("Bearer secret-tok"));
  assert.ok(!ccLive.display.includes("secret-tok"));
  const cxLive = buildMcpConnect("codex", { live });
  assert.ok(cxLive.copy.includes("Bearer secret-tok") && !cxLive.display.includes("secret-tok"));
  const cuLive = buildMcpConnect("cursor", { live });
  assert.ok(cuLive.copy.includes("Bearer secret-tok") && !cuLive.display.includes("secret-tok"));
  const vsLive = buildMcpConnect("vscode", { live });
  assert.ok(vsLive.copy.includes("Bearer secret-tok") && !vsLive.display.includes("secret-tok"));
  const gmLive = buildMcpConnect("gemini-cli", { live });
  assert.ok(gmLive.copy.includes("Bearer secret-tok") && !gmLive.display.includes("secret-tok"));
});

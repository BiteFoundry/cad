import assert from "node:assert/strict";
import { test } from "node:test";

import { clipSegment, drawCadv, parseCadv } from "./cadv.js";

/** Little-endian byte writer matching CadvPacker in src/render.rs. */
function writer() {
  const bytes = [];
  const put = (size, set) => (value) => {
    const view = new DataView(new ArrayBuffer(size));
    view[set](0, value, true);
    bytes.push(...new Uint8Array(view.buffer));
  };
  return {
    bytes,
    u8: put(1, "setUint8"),
    u16: put(2, "setUint16"),
    u32: put(4, "setUint32"),
    f32: put(4, "setFloat32"),
    f64: put(8, "setFloat64"),
    raw: (data) => bytes.push(...data),
    buffer: () => new Uint8Array(bytes).buffer,
  };
}

function header(w, {
  version = 1, flags = 0, origin = [0, 0], counts = [0, 0, 0, 0], paperStyleStart = 0,
} = {}) {
  w.raw(new TextEncoder().encode("CADV"));
  w.u16(version);
  w.u16(flags);
  origin.forEach(w.f64);
  counts.forEach(w.u32);
  w.u32(paperStyleStart);
  w.u32(0);
}

test("parses styles, segments, a hatch hole, and unaligned Korean texts", () => {
  const w = writer();
  header(w, { flags: 1, origin: [200000.125, -450000.5], counts: [2, 3, 1, 3] });
  assert.equal(w.bytes.length, 48);

  const styles = [
    [0xdc26_26ff, 1.5, 0, 2, 7],
    [0x2563_eb40, 2.25, 3, 1, 0xffff],
  ];
  for (const [rgba, width, dash, state, layer] of styles) {
    w.u32(rgba);
    w.f32(width);
    w.u8(dash);
    w.u8(state);
    w.u16(layer);
  }

  const segments = [[0, 0, 10, 0.5, 0], [10, 0.5, 20, 5, 0], [-1, -2, -3, -4, 1]];
  for (const [x0, y0, x1, y1, style] of segments) {
    [x0, y0, x1, y1].forEach(w.f32);
    w.u32(style);
  }

  const outer = [0, 0, 10, 0, 10, 10, 0, 10];
  const hole = [4, 4, 6, 4, 5, 6];
  w.u32(1);
  w.u32(2);
  for (const loop of [outer, hole]) {
    w.u32(loop.length / 2);
    loop.forEach(w.f32);
  }

  // 3, 17, and 1 UTF-8 bytes: every record after the first starts off a 4-byte boundary.
  const texts = [
    [1, 2, 3.5, 0.25, 0, 0x21, "가"],
    [5, 6, 2.5, -1.5, 1, 0x32, "균열 A\n누수 1"],
    [7, 8, 1, 0, 1, 0x00, "x"],
  ];
  for (const [x, y, height, rot, style, align, text] of texts) {
    [x, y, height, rot].forEach(w.f32);
    w.u32(style);
    w.raw([align, 0, 0, 0]);
    const utf8 = new TextEncoder().encode(text);
    w.u32(utf8.length);
    w.raw(utf8);
  }

  const buffer = w.buffer();
  const cadv = parseCadv(buffer);
  assert.deepEqual([cadv.version, cadv.flags], [1, 1]);
  assert.deepEqual([cadv.originX, cadv.originY], [200000.125, -450000.5]);
  assert.deepEqual(cadv.styles, [
    { r: 0xdc, g: 0x26, b: 0x26, a: 255, widthPx: 1.5, dash: 0, diffState: 2, layerId: 7 },
    { r: 0x25, g: 0x63, b: 0xeb, a: 0x40, widthPx: 2.25, dash: 3, diffState: 1, layerId: 0xffff },
  ]);

  assert.equal(cadv.segCnt, 3);
  assert.equal(cadv.segF32.buffer, buffer, "segments are read in place");
  segments.forEach(([x0, y0, x1, y1, style], i) => {
    assert.deepEqual([...cadv.segF32.subarray(i * 5, i * 5 + 4)], [x0, y0, x1, y1]);
    assert.equal(cadv.segU32[i * 5 + 4], style);
  });

  assert.equal(cadv.fills.length, 1);
  assert.equal(cadv.fills[0].styleId, 1);
  assert.deepEqual(cadv.fills[0].loops.map((loop) => [...loop]), [outer, hole]);

  assert.deepEqual(
    cadv.texts.map((t) => [t.x, t.y, t.height, t.rot, t.styleId, t.hAlign | (t.vAlign << 4), t.text]),
    texts,
  );
  assert.deepEqual([cadv.texts[1].hAlign, cadv.texts[1].vAlign], [2, 3]);
});

test("parses an empty viewport and rejects other payloads", () => {
  const empty = writer();
  header(empty);
  const cadv = parseCadv(empty.buffer());
  assert.deepEqual([cadv.styles, cadv.segCnt, cadv.fills, cadv.texts], [[], 0, [], []]);

  const v2 = writer();
  header(v2, { version: 2 });
  assert.throws(() => parseCadv(v2.buffer()), /not a CADV v1 payload/);
  assert.throws(() => parseCadv(new ArrayBuffer(48)), /not a CADV v1 payload/);
});

test("clips segments to the canvas", () => {
  assert.deepEqual(clipSegment(1, 1, 9, 9, 10, 10), [1, 1, 9, 9]);
  assert.deepEqual(clipSegment(-10, 5, 30, 5, 10, 10), [0, 5, 10, 5]);
  assert.deepEqual(clipSegment(5, 20, 5, -20, 10, 10), [5, 10, 5, 0]);
  assert.equal(clipSegment(-5, 0, -5, 10, 10, 10), null);
  assert.equal(clipSegment(-5, 8, 8, 21, 10, 10), null);
});

test("drawCadv draws Paper Space fills, segments, and texts strictly after Model Space", () => {
  const w = writer();
  // Style 0 = Model green (seg/fill/text), Style 1 = Paper red (fill/seg/text); paperStyleStart = 1.
  header(w, { counts: [2, 2, 2, 2], paperStyleStart: 1 });
  for (const rgba of [0x00ff_00ff, 0xff00_00ff]) {
    w.u32(rgba);
    w.f32(1.0);
    w.u8(0);
    w.u8(0);
    w.u16(0);
  }
  for (const [x0, y0, x1, y1, style] of [[35, 50, 65, 50, 0], [40, 50, 60, 50, 1]]) {
    [x0, y0, x1, y1].forEach(w.f32);
    w.u32(style);
  }
  for (const style of [0, 1]) {
    w.u32(style);
    w.u32(1);
    w.u32(4);
    for (const v of [42, 46, 58, 46, 58, 54, 42, 54]) w.f32(v);
  }
  for (const [style, label] of [[0, "MODEL"], [1, "PAPER"]]) {
    [45, 50, 4, 0].forEach(w.f32);
    w.u32(style);
    w.raw([0, 0, 0, 0]);
    const utf8 = new TextEncoder().encode(label);
    w.u32(utf8.length);
    w.raw(utf8);
  }

  const cadv = parseCadv(w.buffer());
  assert.equal(cadv.paperStyleStart, 1);

  const ops = [];
  const ctx = {
    fillStyle: "",
    strokeStyle: "",
    lineWidth: 1,
    lineCap: "round",
    lineJoin: "round",
    font: "",
    textAlign: "left",
    setLineDash() {},
    beginPath() {},
    moveTo() {},
    lineTo() {},
    setTransform(...args) { ops.push(["xform", ...args.map((v) => Math.round(v))]); },
    fill() { ops.push(["fill", this.fillStyle]); },
    stroke() { ops.push(["stroke", this.strokeStyle]); },
    fillText(text) { ops.push(["text", this.fillStyle, text]); },
  };
  const fakePath = () => ({ moveTo() {}, lineTo() {}, closePath() {} });
  drawCadv(ctx, cadv, {
    width: 100,
    height: 100,
    k: 1,
    left: 0,
    bottom: 100,
    dpr: 1,
    colors: ["green", "red"],
    dashes: [[]],
    font: "sans-serif",
    capHeightEm: 0.72,
    descender: 0.35,
    linePitch: 5 / 3,
    createPath: fakePath,
  });

  const draws = ops.filter(([op]) => op !== "xform");
  assert.deepEqual(draws, [
    ["fill", "green"],
    ["stroke", "green"],
    ["text", "green", "MODEL"],
    ["fill", "red"],
    ["stroke", "red"],
    ["text", "red", "PAPER"],
  ]);
  // Transform resets to identity before Pass 1's Paper Space fill.
  const firstRedFillIdx = ops.findIndex(([op, c]) => op === "fill" && c === "red");
  assert.deepEqual(ops[firstRedFillIdx - 1], ["xform", 1, 0, 0, 1, 0, 0]);
});

/** A viewport of six styles, each with a hatch, a text and as many segments as its index plus one. */
function diffViewport(states, paperStyleStart = 0) {
  const w = writer();
  const segments = states.flatMap((_, style) => Array.from({ length: style + 1 }, (_, n) => [style * 10 + n, style, style * 10 + n + 0.5, style, style]));
  header(w, { counts: [states.length, segments.length, states.length, states.length], paperStyleStart });
  for (const state of states) {
    w.u32(0x0000_00ff);
    w.f32(1.0);
    w.u8(0);
    w.u8(state);
    w.u16(0);
  }
  for (const [x0, y0, x1, y1, style] of segments) {
    [x0, y0, x1, y1].forEach(w.f32);
    w.u32(style);
  }
  states.forEach((_, style) => {
    w.u32(style);
    w.u32(1);
    w.u32(3);
    for (const v of [0, 0, 1, 0, 1, 1]) w.f32(v);
  });
  states.forEach((_, style) => {
    [style, 0, 1, 0].forEach(w.f32);
    w.u32(style);
    w.raw([0, 0, 0, 0]);
    w.u32(1);
    w.raw(new TextEncoder().encode(String(style)));
  });
  return parseCadv(w.buffer());
}

/** What drawCadv draws of `cadv` by style name: hatches, texts, and of each stroke the x where every segment starts. */
function drawnBy(cadv, diffFilter) {
  const drawn = { fills: [], strokes: [], texts: [] };
  let starts = [];
  const ctx = {
    setLineDash() {},
    setTransform() {},
    beginPath() { starts = []; },
    moveTo(x) { starts.push(x); },
    lineTo() {},
    fill() { drawn.fills.push(this.fillStyle); },
    stroke() { drawn.strokes.push([this.strokeStyle, starts]); },
    fillText() { drawn.texts.push(this.fillStyle); },
  };
  const options = {
    width: 100, height: 100, k: 1, left: 0, bottom: 100, dpr: 1, colors: cadv.styles.map((_, i) => `s${i}`), dashes: [[]],
    font: "sans-serif", capHeightEm: 0.72, descender: 0.35, linePitch: 5 / 3,
    createPath: () => ({ moveTo() {}, lineTo() {}, closePath() {} }),
  };
  drawCadv(ctx, cadv, diffFilter === undefined ? options : { ...options, diffFilter });
  return drawn;
}
/** The stroke of style `i` of diffViewport: i + 1 segments that start at 10i, 10i + 1, … */
const run = (i) => [`s${i}`, Array.from({ length: i + 1 }, (_, n) => i * 10 + n)];

test("drawCadv draws every diff status when no filter is given", () => {
  // unchanged, added, removed, modified, layer changed, and unchanged again after them.
  const cadv = diffViewport([0, 1, 2, 3, 4, 0]);
  const all = ["s0", "s1", "s2", "s3", "s4", "s5"];
  for (const filter of [undefined, null, new Set(["added", "removed", "modified", "layer_changed"])]) {
    const drawn = drawnBy(cadv, filter);
    assert.deepEqual([drawn.fills, drawn.texts], [all, all]);
    assert.deepEqual(drawn.strokes, [0, 1, 2, 3, 4, 5].map(run));
  }
});

test("drawCadv skips the hatches, segments and texts of a hidden diff status and keeps later segments in step", () => {
  const cadv = diffViewport([0, 1, 2, 3, 4, 0]);
  const cases = [
    [["added", "modified"], [0, 1, 3, 5]],
    [["removed", "layer_changed"], [0, 2, 4, 5]],
    [["added", "removed", "modified"], [0, 1, 2, 3, 5]],
    [["layer_changed"], [0, 4, 5]],
    // Nothing of a change is shown: what is unchanged is drawn all the same.
    [[], [0, 5]],
  ];
  for (const [shown, styles] of cases) {
    const drawn = drawnBy(cadv, new Set(shown));
    const names = styles.map((i) => `s${i}`);
    assert.deepEqual([drawn.fills, drawn.texts], [names, names], `${shown}`);
    // Each stroke holds the segments of its own style and no other.
    assert.deepEqual(drawn.strokes, styles.map(run), `${shown}`);
  }
});

test("drawCadv ends cleanly on a hidden last style and filters each side of the Paper Space split", () => {
  const last = drawnBy(diffViewport([0, 3, 2]), new Set(["modified"]));
  assert.deepEqual(last.strokes, [run(0), run(1)]);
  assert.deepEqual([last.fills, last.texts], [["s0", "s1"], ["s0", "s1"]]);

  // Styles 0 to 2 are of Model Space and 3 to 5 of Paper Space: a hidden run ends the first pass and starts the second.
  const split = drawnBy(diffViewport([0, 1, 2, 2, 1, 0], 3), new Set(["added"]));
  assert.deepEqual(split.strokes, [run(0), run(1), run(4), run(5)]);
  assert.deepEqual([split.fills, split.texts], [["s0", "s1", "s4", "s5"], ["s0", "s1", "s4", "s5"]]);
});

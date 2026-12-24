import assert from "node:assert/strict";
import { test } from "node:test";

import { clipSegment, parseCadv } from "./cadv.js";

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

function header(w, { version = 1, flags = 0, origin = [0, 0], counts = [0, 0, 0, 0] } = {}) {
  w.raw(new TextEncoder().encode("CADV"));
  w.u16(version);
  w.u16(flags);
  origin.forEach(w.f64);
  counts.forEach(w.u32);
  w.raw(new Uint8Array(8));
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

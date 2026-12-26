import assert from "node:assert/strict";
import { test } from "node:test";

import { buildDxf, buildMesh3d, buildStrokes2d, encodeBinaryStl } from "./cad-gen.js";
import { computeMeshMetrics, parseStl } from "./stl.js";

// ---- DXF ----

/** The group pairs of a DXF text as [code, value], failing on anything that is not a code line and a value line. */
function pairs(text) {
  const rows = text.split("\n");
  assert.equal(rows.pop(), "", "the DXF ends with a newline");
  assert.equal(rows.length % 2, 0, "the DXF is code and value lines in pairs");
  return Array.from({ length: rows.length / 2 }, (_, i) => {
    assert.match(rows[i * 2], /^\d+$/, "line " + (i * 2 + 1) + " is a group code");
    return [Number(rows[i * 2]), rows[i * 2 + 1]];
  });
}

/** The records between "2 <section>" and its ENDSEC: { type, groups, get(code), all(code) }. */
function records(text, section) {
  const all = pairs(text);
  const out = [];
  for (const [code, value] of all.slice(all.findIndex(([c, v]) => c === 2 && v === section) + 1)) {
    if (code === 0 && value === "ENDSEC") break;
    if (code === 0) {
      const groups = [];
      const list = (wanted) => groups.filter(([c]) => c === wanted).map(([, v]) => v);
      out.push({ type: value, groups, all: list, get: (wanted) => list(wanted)[0], num: (wanted) => Number(list(wanted)[0]) });
    } else out.at(-1)?.groups.push([code, value]);
  }
  return out;
}

const entities = (text) => records(text, "ENTITIES");
const layerTable = (text) => records(text, "TABLES").filter((r) => r.type === "LAYER").map((r) => [r.get(2), r.num(62)]);
const header = (text, name) => {
  const all = pairs(text);
  return all[all.findIndex(([c, v]) => c === 9 && v === name) + 1];
};
const dxf = (list, more = {}) => buildDxf({ file: "t.dxf", entities: list, ...more });
const ends = (line) => [line.num(10), line.num(20), line.num(11), line.num(21)];
const close = (actual, expected, tolerance = 1e-9) => {
  assert.equal(actual.length, expected.length);
  actual.forEach((v, i) => assert.ok(Math.abs(v - expected[i]) <= tolerance, `${actual} is not ${expected}`));
};

test("buildDxf writes a minimal AC1027 DXF with the 7 entity types", () => {
  const built = buildDxf({
    file: "plan",
    layers: [{ name: "A-WALL", color: 1 }, { name: "A-ANNO" }],
    entities: [
      { type: "line", layer: "A-WALL", x1: 0, y1: 0, x2: 4000, y2: 0 },
      { type: "polyline", layer: "A-WALL", points: [[0, 0], [0, 3000], [4000, 3000]] },
      { type: "rect", x: 500, y: 500, w: 1200, h: 800 },
      { type: "circle", cx: 2000, cy: 1500, r: 300 },
      { type: "arc", cx: 2000, cy: 1500, r: 450, start_deg: 30, end_deg: 150 },
      { type: "text", layer: "A-ANNO", x: 100, y: 3200, text: "평면도 Plan", height: 150, rotation: 15 },
      { type: "dim", layer: "A-ANNO", x1: 0, y1: 0, x2: 4000, y2: 0, offset: -600 },
    ],
  });
  assert.equal(built.file, "plan.dxf");
  assert.ok(built.text.startsWith("0\nSECTION\n2\nHEADER\n9\n$ACADVER\n1\nAC1027\n9\n$INSUNITS\n70\n4\n0\nENDSEC\n0\nSECTION\n2\nTABLES\n0\nTABLE\n2\nLAYER\n"));
  assert.ok(built.text.endsWith("0\nENDSEC\n0\nEOF\n"));

  const list = entities(built.text);
  assert.deepEqual(list.map((e) => e.type), ["LINE", "LWPOLYLINE", "LWPOLYLINE", "CIRCLE", "ARC", "TEXT", "LINE", "LINE", "LINE", "LINE", "LINE", "TEXT"]);
  assert.equal(built.entityCount, 12);
  assert.deepEqual(list.map((e) => e.get(8)), ["A-WALL", "A-WALL", "A-GEOM", "A-GEOM", "A-GEOM", ...Array(7).fill("A-ANNO")]);

  const [line, open, rect, circle, arc, text] = list;
  assert.deepEqual(ends(line), [0, 0, 4000, 0]);
  assert.deepEqual([open.get(90), open.get(70), open.all(10), open.all(20)], ["3", "0", ["0", "0", "4000"], ["0", "3000", "3000"]]);
  assert.deepEqual([rect.get(90), rect.get(70), rect.all(10), rect.all(20)], ["4", "1", ["500", "1700", "1700", "500"], ["500", "500", "1300", "1300"]]);
  assert.deepEqual([circle.get(10), circle.get(20), circle.get(40)], ["2000", "1500", "300"]);
  assert.deepEqual([arc.get(10), arc.get(20), arc.get(40), arc.get(50), arc.get(51)], ["2000", "1500", "450", "30", "150"]);
  assert.deepEqual([text.get(10), text.get(20), text.get(40), text.get(1), text.get(50)], ["100", "3200", "150", "평면도 Plan", "15"]);

  // Every table, layer and entity has its own handle, counted in hex from 1.
  const handles = pairs(built.text).filter(([code]) => code === 5).map(([, value]) => value);
  assert.deepEqual(handles, Array.from({ length: 1 + 3 + 12 }, (_, i) => (i + 1).toString(16).toUpperCase()));
  assert.equal(handles[10], "B");
});

test("buildDxf writes $INSUNITS and scales the default sizes by the unit", () => {
  for (const [unit, insunits, toMm] of [["mm", 4, 1], ["cm", 5, 10], ["m", 6, 1000], ["in", 1, 25.4], ["ft", 2, 304.8]]) {
    const span = 5000 / toMm;
    const tiny = 100 / toMm;
    const built = dxf([
      { type: "text", x: 0, y: 0, text: "A" },
      { type: "dim", x1: 0, y1: 0, x2: span, y2: 0 },
      { type: "dim", x1: 0, y1: 0, x2: 0, y2: -tiny },
    ], { unit });
    assert.deepEqual(header(built.text, "$INSUNITS"), [70, String(insunits)], unit);
    const list = entities(built.text);
    const texts = list.filter((e) => e.type === "TEXT");
    close([texts[0].num(40)], [200 / toMm]);
    // The dimension line of the long dim is the default offset to the left of its span; its text is 3.5% of the span high.
    const dimLine = list.filter((e) => e.type === "LINE")[4];
    close(ends(dimLine), [0, 400 / toMm, span, 400 / toMm]);
    close([texts[1].num(40)], [span * 0.035]);
    // The text of a short dim is never under 12 mm.
    close([texts[2].num(40)], [12 / toMm]);
  }
  assert.equal(header(dxf([{ type: "circle", cx: 0, cy: 0, r: 1 }]).text, "$INSUNITS")[1], "4");
  assert.throws(() => dxf([{ type: "circle", cx: 0, cy: 0, r: 1 }], { unit: "km" }), /unit must be one of mm, cm, m, in, ft/);
  assert.throws(() => dxf([{ type: "circle", cx: 0, cy: 0, r: 1 }], { unit: "toString" }), /unit must be one of/);
});

test("buildDxf registers every layer once, with its ACI colour or 7", () => {
  const built = dxf([
    { type: "line", x1: 0, y1: 0, x2: 1, y2: 0 },
    { type: "line", layer: "S-BEAM", x1: 0, y1: 0, x2: 1, y2: 1 },
    { type: "circle", layer: "A-WALL", cx: 0, cy: 0, r: 1 },
    { type: "circle", layer: "  ", cx: 5, cy: 0, r: 1 },
  ], { layers: [{ name: "A-WALL", color: 1 }, { name: "A-GRID", color: 30 }, { name: "A-NOTE" }] });
  assert.deepEqual(layerTable(built.text), [["A-WALL", 1], ["A-GRID", 30], ["A-NOTE", 7], ["A-GEOM", 7], ["S-BEAM", 7]]);
  assert.equal(built.layerCount, 5);
  assert.equal(records(built.text, "TABLES")[0].get(70), "5");
  assert.deepEqual(entities(built.text).map((e) => e.get(8)), ["A-GEOM", "S-BEAM", "A-WALL", "A-GEOM"]);
  assert.ok(!layerTable(built.text).some(([name]) => name === "0"));

  for (const color of [0, 256, 1.5, "1"]) {
    assert.throws(() => dxf([{ type: "circle", cx: 0, cy: 0, r: 1 }], { layers: [{ name: "A" }, { name: "B", color }] }), /^Error: layers\[1\]: color must be an ACI integer from 1 to 255$/);
  }
  assert.throws(() => dxf([{ type: "circle", cx: 0, cy: 0, r: 1 }], { layers: [{ name: " " }] }), /layers\[0\]: name/);
});

test("buildDxf keeps a line break in a text or a layer name out of the DXF framing", () => {
  const built = dxf([
    { type: "text", layer: "A-NOTE\r\n0\nEOF", x: 0, y: 0, text: "line one\r\nline two\nthree\rfour" },
    { type: "dim", layer: "A-DIM", x1: 0, y1: 0, x2: 100, y2: 0, text: "W\n100" },
  ], { layers: [{ name: "A-NOTE\r\n0\nEOF", color: 3 }] });
  assert.ok(!built.text.includes("\r"));
  const list = entities(built.text);
  assert.equal(list.length, 7);
  assert.equal(list[0].get(1), "line one line two three four");
  assert.equal(list[0].get(8), "A-NOTE 0 EOF");
  assert.equal(list[6].get(1), "W 100");
  assert.deepEqual(layerTable(built.text), [["A-NOTE 0 EOF", 3], ["A-DIM", 7]]);
  assert.equal(built.text.split("\n").filter((row) => row === "EOF").length, 1);
});

test("buildDxf closes a polyline drawn back to its first point", () => {
  const list = entities(dxf([
    { type: "polyline", points: [[0, 0], [10, 0], [10, 10], [0, 10], [0, 0]] },
    { type: "polyline", points: [[0, 0], [10, 0], [10, 10], [1e-10, -1e-10]] },
    { type: "polyline", points: [[0, 0], [10, 0], [0, 0]] },
    { type: "polyline", points: [[0, 0], [10, 0], [10, 10]], closed: true },
    { type: "polyline", points: [[0, 0], [10, 0], [10, 10], [0, 1e-6]] },
  ]).text);
  assert.deepEqual(list.map((e) => [e.get(90), e.get(70), e.all(10).length]), [["4", "1", 4], ["3", "1", 3], ["3", "0", 3], ["3", "1", 3], ["4", "0", 4]]);
  assert.deepEqual([list[0].all(10), list[0].all(20)], [["0", "10", "10", "0"], ["0", "0", "10", "10"]]);
});

test("buildDxf draws a dim as two extension lines, two ticks, a dimension line and a centred text", () => {
  const list = entities(dxf([{ type: "dim", x1: 0, y1: 0, x2: 1000, y2: 0 }]).text);
  assert.deepEqual(list.map((e) => e.type), ["LINE", "LINE", "LINE", "LINE", "LINE", "TEXT"]);
  const [ext1, tick1, ext2, tick2, dimLine, text] = list;
  close(ends(ext1), [0, 60, 0, 460]);
  close(ends(ext2), [1000, 60, 1000, 460]);
  close(ends(tick1), [-40, 360, 40, 440]);
  close(ends(tick2), [960, 360, 1040, 440]);
  close(ends(dimLine), [0, 400, 1000, 400]);
  // Centred on the point 0.4 text heights above the middle of the dimension line.
  assert.equal(text.get(1), "1000");
  close([text.num(10), text.num(20), text.num(11), text.num(21), text.num(40), text.num(50), text.num(72)], [500, 414, 500, 414, 35, 0, 1]);

  const texts = entities(dxf([
    { type: "dim", x1: 0, y1: 0, x2: 1234.567, y2: 0, height: 50, offset: -200 },
    { type: "dim", x1: 1000, y1: 0, x2: 0, y2: 0 },
    { type: "dim", x1: 0, y1: 0, x2: 0, y2: 1000 },
    { type: "dim", x1: 0, y1: 1000, x2: 0, y2: 0, text: "H=1.0m" },
    { type: "dim", x1: 0, y1: 0, x2: 300, y2: 400, text: "" },
  ]).text).filter((e) => e.type === "TEXT");
  assert.deepEqual(texts.map((t) => t.get(1)), ["1234.57", "1000", "1000", "H=1.0m", "500"]);
  // Under the span, yet still above its own dimension line.
  close([texts[0].num(11), texts[0].num(21), texts[0].num(40), texts[0].num(50)], [617.2835, -180, 50, 0]);
  // Drawn right to left, on the other side, and read left to right.
  close([texts[1].num(11), texts[1].num(21), texts[1].num(50)], [500, -386, 0]);
  // Vertical dims read bottom to top whichever way they are drawn.
  close([texts[2].num(11), texts[2].num(21), texts[2].num(50)], [-414, 500, 90]);
  close([texts[3].num(11), texts[3].num(21), texts[3].num(50)], [386, 500, 90]);
  close([texts[4].num(50)], [(Math.atan2(4, 3) * 180) / Math.PI]);
});

test("buildDxf writes a line once on its layer, so chained dims leave no duplicate geometry", () => {
  const key = (line) => {
    const [x1, y1, x2, y2] = ends(line).map((v) => Math.round(v * 1e6));
    return line.get(8) + "|" + [x1 + "," + y1, x2 + "," + y2].sort().join("|");
  };
  const chained = dxf([
    { type: "dim", x1: 0, y1: 0, x2: 1200, y2: 0 },
    { type: "dim", x1: 1200, y1: 0, x2: 3000, y2: 0 },
    { type: "dim", x1: 3000, y1: 0, x2: 3650.5, y2: 0 },
    // Back towards the chain from the far end, on the same side.
    { type: "dim", x1: 5000, y1: 0, x2: 3650.5, y2: 0, offset: -400 },
  ]);
  const lines = entities(chained.text).filter((e) => e.type === "LINE");
  // 4 dims of 5 lines, less the extension line and tick at each of the 3 points where two dims meet.
  assert.equal(lines.length, 4 * 5 - 3 * 2);
  assert.equal(new Set(lines.map(key)).size, lines.length);
  assert.equal(chained.entityCount, lines.length + 4);

  // A chain along a slanted line, where the shared ends are not round numbers.
  const step = [Math.cos(0.3) * 777.7, Math.sin(0.3) * 777.7];
  const slanted = dxf([0, 1, 2].map((i) => ({ type: "dim", x1: step[0] * i, y1: step[1] * i, x2: step[0] * (i + 1), y2: step[1] * (i + 1) })));
  const slantedLines = entities(slanted.text).filter((e) => e.type === "LINE");
  assert.equal(slantedLines.length, 3 * 5 - 2 * 2);
  assert.equal(new Set(slantedLines.map(key)).size, slantedLines.length);

  const plain = dxf([
    { type: "line", x1: 0, y1: 0, x2: 10, y2: 5 },
    { type: "line", x1: 10, y1: 5, x2: 0, y2: 0 },
    { type: "line", x1: 0.0000001, y1: 0, x2: 10, y2: 5 },
    { type: "line", layer: "B", x1: 0, y1: 0, x2: 10, y2: 5 },
    { type: "line", x1: 0, y1: 0, x2: 10, y2: 5.001 },
  ]);
  assert.equal(plain.entityCount, 3);
  assert.deepEqual(entities(plain.text).map((e) => [e.get(8), e.get(21)]), [["A-GEOM", "5"], ["B", "5"], ["A-GEOM", "5.001"]]);
});

test("buildDxf names the entity it cannot draw", () => {
  const ok = { type: "line", x1: 0, y1: 0, x2: 1, y2: 1 };
  const bad = (entity, message) => assert.throws(() => dxf([ok, entity]), { message });
  bad({ type: "line", x1: 0, y1: 0, x2: 1 }, "entities[1]: y2 must be a finite number");
  bad({ type: "line", x1: 0, y1: 0, x2: "1", y2: 1 }, "entities[1]: x2 must be a finite number");
  bad({ type: "line", x1: 0, y1: 0, x2: Infinity, y2: 1 }, "entities[1]: x2 must be a finite number");
  bad({ type: "polyline", points: [[0, 0]] }, "entities[1]: points must be at least 2 rows of 2 finite numbers");
  bad({ type: "polyline", points: [[0, 0], [1, NaN]] }, "entities[1]: points must be at least 2 rows of 2 finite numbers");
  bad({ type: "rect", x: 0, y: 0, w: 0, h: 5 }, "entities[1]: w must be greater than 0");
  bad({ type: "rect", x: 0, y: 0, w: 5, h: -5 }, "entities[1]: h must be greater than 0");
  bad({ type: "circle", cx: 0, cy: 0, r: 0 }, "entities[1]: r must be greater than 0");
  bad({ type: "arc", cx: 0, cy: 0, r: 5, start_deg: 0 }, "entities[1]: end_deg must be a finite number");
  bad({ type: "text", x: 0, y: 0, text: " \n " }, "entities[1]: text must be a non-empty string");
  bad({ type: "text", x: 0, y: 0, text: "A", height: 0 }, "entities[1]: height must be greater than 0");
  bad({ type: "dim", x1: 3, y1: 4, x2: 3, y2: 4 }, "entities[1]: the two points of a dim must differ");
  bad({ type: "dim", x1: 0, y1: 0, x2: 3, y2: 4, offset: 0 }, "entities[1]: offset must not be 0");
  bad({ type: "spline" }, "entities[1]: type must be one of line, polyline, rect, circle, arc, text, dim");
  bad(null, "entities[1] must be an object");
  assert.throws(() => buildDxf({ file: "t", entities: [] }), { message: "entities must be a non-empty array" });
  assert.throws(() => buildDxf({ file: "t" }), { message: "entities must be a non-empty array" });
});

test("the file name loses path separators and control characters and gains its extension", () => {
  const one = [{ type: "circle", cx: 0, cy: 0, r: 1 }];
  const part = [{ type: "box", size: [1, 1, 1] }];
  assert.equal(buildDxf({ file: "..\\..\\out/cable\tbridge\u0000", entities: one }).file, "....outcablebridge.dxf");
  assert.equal(buildDxf({ file: " 사장교 plan.DXF ", entities: one }).file, "사장교 plan.DXF");
  assert.equal(buildDxf({ file: "bridge.stl", entities: one }).file, "bridge.stl.dxf");
  assert.equal(buildMesh3d({ file: "C:/models/turbine", parts: part }).file, "C:modelsturbine.stl");
  assert.equal(buildMesh3d({ file: "turbine.stl", parts: part }).file, "turbine.stl");
  for (const file of ["", "/\\", ".dxf", undefined, 7]) assert.throws(() => buildDxf({ file, entities: one }), { message: 'file must be a name like "model.dxf"' });
  assert.throws(() => buildMesh3d({ file: "\n", parts: part }), { message: 'file must be a name like "model.stl"' });
});

// ---- Strokes ----

const segs = (list) => list.filter((s) => s.kind === "seg").map((s) => [s.x1, s.y1, s.x2, s.y2]);
const lens = (list) => list.map((s) => s.len);

test("buildStrokes2d turns the 7 entity types into pen strokes in the order drawn", () => {
  const list = buildStrokes2d([
    { type: "line", layer: "A-WALL", x1: 0, y1: 0, x2: 3, y2: 4 },
    { type: "polyline", layer: "A-WALL", points: [[0, 0], [0, 3000], [4000, 3000]] },
    { type: "rect", x: 500, y: 500, w: 1200, h: 800 },
    { type: "circle", cx: 2000, cy: 1500, r: 300 },
    { type: "arc", cx: 2000, cy: 1500, r: 450, start_deg: 30, end_deg: 150 },
    { type: "text", layer: "A-ANNO", x: 100, y: 3200, text: "평면도 Plan", height: 150, rotation: 15 },
    { type: "dim", layer: "A-ANNO", x1: 0, y1: 0, x2: 4000, y2: 0, offset: -600 },
  ]);
  assert.deepEqual(list.map((s) => s.kind), [...Array(7).fill("seg"), "arc", "arc", "text", ...Array(5).fill("seg"), "text"]);
  assert.deepEqual(list.map((s) => s.layer), [...Array(3).fill("A-WALL"), ...Array(6).fill("A-GEOM"), ...Array(7).fill("A-ANNO")]);
  assert.ok(list.every((s) => s.len > 0));

  const [line, , , , , , , circle, arc, text] = list;
  assert.deepEqual(line, { kind: "seg", layer: "A-WALL", x1: 0, y1: 0, x2: 3, y2: 4, len: 5 });
  assert.deepEqual(segs(list.slice(1, 3)), [[0, 0, 0, 3000], [0, 3000, 4000, 3000]]);
  // The four edges of a rect, counter-clockwise from its corner and back to it.
  assert.deepEqual(segs(list.slice(3, 7)), [[500, 500, 1700, 500], [1700, 500, 1700, 1300], [1700, 1300, 500, 1300], [500, 1300, 500, 500]]);
  assert.deepEqual(lens(list.slice(3, 7)), [1200, 800, 1200, 800]);
  assert.deepEqual(circle, { kind: "arc", layer: "A-GEOM", cx: 2000, cy: 1500, r: 300, startDeg: 0, endDeg: 360, len: 2 * Math.PI * 300 });
  assert.deepEqual({ ...arc, len: 0 }, { kind: "arc", layer: "A-GEOM", cx: 2000, cy: 1500, r: 450, startDeg: 30, endDeg: 150, len: 0 });
  close([arc.len], [(450 * 120 * Math.PI) / 180]);
  // A text is the place of its insertion point; the pen stays there for 0.4 of its height for each character.
  assert.deepEqual({ ...text, len: 0 }, { kind: "text", layer: "A-ANNO", x: 100, y: 3200, text: "평면도 Plan", len: 0 });
  close([text.len], [150 * 8 * 0.4]);
});

test("buildStrokes2d keeps drawing units and scales only the default sizes by the unit", () => {
  const label = "A".repeat(20);
  for (const [unit, toMm] of [["mm", 1], ["m", 1000], [undefined, 1]]) {
    const span = 5000 / toMm;
    const list = buildStrokes2d([
      { type: "text", x: 1, y: 2, text: label },
      { type: "dim", x1: 0, y1: 0, x2: span, y2: 0, text: label },
      { type: "dim", x1: 0, y1: 0, x2: 0, y2: -100 / toMm, text: label },
    ], unit);
    assert.deepEqual(list.map((s) => s.kind), ["text", ...Array(5).fill("seg"), "text", ...Array(5).fill("seg"), "text"]);
    // A text is 200 mm high unless it says so.
    assert.deepEqual([list[0].x, list[0].y], [1, 2]);
    close([list[0].len], [(200 / toMm) * 20 * 0.4]);
    // The dimension line is the default 400 mm to the left of its span, which keeps its own coordinates.
    close(segs(list)[4], [0, 400 / toMm, span, 400 / toMm]);
    close([list[5].len], [span]);
    // The text of the long dim is 3.5% of the span high; that of the short one 12 mm, whose pen time is never under 1.
    close([list[6].len], [span * 0.035 * 20 * 0.4]);
    close([list[12].len], [Math.max((12 / toMm) * 20 * 0.4, 1)]);
  }
  assert.equal(buildStrokes2d([{ type: "dim", x1: 0, y1: 0, x2: 0, y2: -0.1, text: label }], "m").at(-1).len, 1);
  assert.equal(buildStrokes2d([{ type: "text", x: 0, y: 0, text: "A", height: 0.5 }]).at(-1).len, 1);
});

test("buildStrokes2d runs an arc counter-clockwise, so it always ends above where it starts", () => {
  const arc = (start_deg, end_deg) => buildStrokes2d([{ type: "arc", cx: 5, cy: -5, r: 10, start_deg, end_deg }])[0];
  for (const [start, end, sweep] of [[30, 150, 120], [350, 10, 20], [90, -90, 180], [-90, 90, 180], [0, 360, 360], [45, 45, 360], [-30, -390, 360], [10, 730, 360], [200, 100, 260]]) {
    const { startDeg, endDeg, len, ...rest } = arc(start, end);
    assert.deepEqual([startDeg, endDeg], [start, start + sweep], start + " to " + end);
    assert.ok(endDeg > startDeg);
    close([len], [(10 * sweep * Math.PI) / 180]);
    assert.deepEqual(rest, { kind: "arc", layer: "A-GEOM", cx: 5, cy: -5, r: 10 });
  }
});

test("buildStrokes2d draws a polyline edge by edge and closes a loop once", () => {
  const edges = (points, more = {}) => segs(buildStrokes2d([{ type: "polyline", points, ...more }]));
  assert.deepEqual(edges([[0, 0], [10, 0], [10, 10]]), [[0, 0, 10, 0], [10, 0, 10, 10]]);
  assert.deepEqual(edges([[0, 0], [10, 0], [10, 10]], { closed: true }), [[0, 0, 10, 0], [10, 0, 10, 10], [10, 10, 0, 0]]);
  // Drawn back to its first point, as buildDxf closes it: four edges, with or without "closed".
  const square = [[0, 0, 10, 0], [10, 0, 10, 10], [10, 10, 0, 10], [0, 10, 0, 0]];
  assert.deepEqual(edges([[0, 0], [10, 0], [10, 10], [0, 10], [0, 0]]), square);
  assert.deepEqual(edges([[0, 0], [10, 0], [10, 10], [0, 10], [0, 0]], { closed: true }), square);
  assert.deepEqual(edges([[0, 0], [10, 0], [10, 10], [0, 10]], { closed: true }), square);
  // Three points are too few for a loop: there and back.
  assert.deepEqual(edges([[0, 0], [10, 0], [0, 0]]), [[0, 0, 10, 0], [10, 0, 0, 0]]);
});

test("buildStrokes2d leaves out a segment of no length", () => {
  assert.deepEqual(buildStrokes2d([{ type: "line", x1: 7, y1: 7, x2: 7, y2: 7 }]), []);
  const list = buildStrokes2d([
    { type: "polyline", points: [[0, 0], [0, 0], [5, 0], [5, 0]] },
    { type: "polyline", points: [[1, 1], [1, 1]], closed: true },
    { type: "line", x1: 0, y1: 0, x2: 0, y2: 2 },
  ]);
  assert.deepEqual(segs(list), [[0, 0, 5, 0], [0, 0, 0, 2]]);
  assert.deepEqual(lens(list), [5, 2]);
  assert.deepEqual(buildStrokes2d([]), []);
});

test("buildStrokes2d draws a dim as buildDxf does: extension line and tick twice, the dimension line, then the text", () => {
  const list = buildStrokes2d([{ type: "dim", layer: "A-DIMS", x1: 0, y1: 0, x2: 1000, y2: 0 }]);
  assert.deepEqual(list.map((s) => [s.kind, s.layer]), [...Array(5).fill(["seg", "A-DIMS"]), ["text", "A-DIMS"]]);
  const [ext1, tick1, ext2, tick2, dimLine] = segs(list);
  close(ext1, [0, 60, 0, 460]);
  close(tick1, [-40, 360, 40, 440]);
  close(ext2, [1000, 60, 1000, 460]);
  close(tick2, [960, 360, 1040, 440]);
  close(dimLine, [0, 400, 1000, 400]);
  close(lens(list), [400, Math.hypot(80, 80), 400, Math.hypot(80, 80), 1000, 35 * 4 * 0.4]);
  assert.deepEqual({ ...list[5], len: 0 }, { kind: "text", layer: "A-DIMS", x: 500, y: 414, text: "1000", len: 0 });

  // Slanted, to the right of its span and with its own text: the five lines of the DXF, in its order.
  const slanted = [{ type: "dim", x1: 100, y1: 50, x2: 400, y2: 450, offset: -250, height: 40, text: "L=500" }];
  const strokes = buildStrokes2d(slanted);
  const drawn = entities(dxf(slanted).text);
  assert.deepEqual(segs(strokes), drawn.filter((e) => e.type === "LINE").map(ends));
  assert.deepEqual([strokes[5].x, strokes[5].y, strokes[5].text], [drawn[5].num(10), drawn[5].num(20), "L=500"]);
  close([strokes[5].len], [40 * 5 * 0.4]);
  assert.throws(() => buildStrokes2d([{ type: "dim", x1: 3, y1: 4, x2: 3, y2: 4 }]), { message: "entities[0]: the two points of a dim must differ" });
});

// ---- 3D ----

const mesh = (parts, more = {}) => buildMesh3d({ file: "t.stl", parts, ...more });
const measured = (parts) => computeMeshMetrics(mesh(parts).rawParts);
const points = (raw) => Array.from({ length: raw.positions.length / 3 }, (_, i) => [...raw.positions.slice(i * 3, i * 3 + 3)]);
const relative = (actual, expected) => Math.abs(actual - expected) / Math.abs(expected);
/** n-gon area over circle area: what a round shape of n segments keeps of its exact volume. */
const ngon = (n) => (n / (2 * Math.PI)) * Math.sin((2 * Math.PI) / n);

/** Volume by the divergence theorem: positive only when the triangles face outwards. */
function signedVolume({ positions, indices }) {
  let six = 0;
  for (let t = 0; t < indices.length; t += 3) {
    const [a, b, c] = [0, 1, 2].map((e) => indices[t + e] * 3);
    six += positions[a] * (positions[b + 1] * positions[c + 2] - positions[b + 2] * positions[c + 1])
      + positions[a + 1] * (positions[b + 2] * positions[c] - positions[b] * positions[c + 2])
      + positions[a + 2] * (positions[b] * positions[c + 1] - positions[b + 1] * positions[c]);
  }
  return six / 6;
}

/** One part: watertight in computeMeshMetrics, wound outwards, and of the expected volume. Returns its metrics. */
function solid(part, volume, tolerance) {
  const { rawParts } = mesh([part]);
  const model = computeMeshMetrics(rawParts);
  assert.equal(model.stats.isWatertight, true, part.type + " is watertight");
  assert.ok(relative(model.stats.volume, volume) <= tolerance, `${part.type} volume ${model.stats.volume} is not ${volume} within ${tolerance}`);
  assert.ok(relative(signedVolume(rawParts[0]), model.stats.volume) <= 1e-9, part.type + " faces outwards");
  return { ...model, raw: rawParts[0] };
}

const extent = ({ bbox }) => [bbox.max_x - bbox.min_x, bbox.max_y - bbox.min_y, bbox.max_z - bbox.min_z];
const middle = ({ bbox }) => [(bbox.max_x + bbox.min_x) / 2, (bbox.max_y + bbox.min_y) / 2, (bbox.max_z + bbox.min_z) / 2];

test("buildMesh3d returns one raw part for each item, as computeMeshMetrics takes them", () => {
  const built = buildMesh3d({ file: "deck", unit: "m", parts: [
    { type: "box", name: "Deck", color: "#C84b31", size: [1, 1, 1] },
    { type: "box", size: [1, 1, 1], center: [5, 0, 0] },
    { type: "box", name: "Deck", size: [1, 1, 1], center: [1, 0, 0] },
    { type: "box", name: " \n", color: null, size: [1, 1, 1], center: [9, 0, 0] },
  ] });
  assert.deepEqual([built.file, built.unit], ["deck.stl", "m"]);
  assert.equal(mesh([{ type: "box", size: [1, 1, 1] }]).unit, "mm");
  assert.throws(() => mesh([{ type: "box", size: [1, 1, 1] }], { unit: "yd" }), /unit must be one of mm, cm, m, in, ft/);
  // Two parts of one name stay two parts, even where they touch.
  assert.deepEqual(built.rawParts.map((p) => p.name), ["Deck", "Part 2", "Deck", "Part 4"]);
  assert.deepEqual(built.rawParts.map((p) => p.color), [[200 / 255, 75 / 255, 49 / 255], null, null, null]);
  for (const raw of built.rawParts) {
    assert.deepEqual(Object.keys(raw), ["name", "color", "positions", "normals", "indices"]);
    assert.ok(raw.positions instanceof Float64Array && raw.indices instanceof Uint32Array);
    assert.equal(raw.normals, null);
    assert.deepEqual([raw.positions.length, raw.indices.length], [8 * 3, 12 * 3]);
  }
  const model = computeMeshMetrics(built.rawParts);
  assert.deepEqual([model.stats.parts, model.stats.isWatertight], [4, true]);
  assert.ok(relative(model.stats.volume, 4) <= 1e-9);

  for (const color of ["red", "#fff", "c84b31", "#c84b3g", "#c84b311", "", 0xc84b31]) {
    assert.throws(() => mesh([{ type: "box", size: [1, 1, 1] }, { type: "box", size: [1, 1, 1], color }]), { message: 'parts[1]: color must be a hex string like "#c84b31"' });
  }
});

test("box", () => {
  const model = solid({ type: "box", size: [2, 3, 4], center: [10, 20, 30] }, 24, 1e-9);
  close(extent(model), [2, 3, 4]);
  close(middle(model), [10, 20, 30]);
  assert.ok(relative(model.stats.area, 2 * (6 + 8 + 12)) <= 1e-9);
});

test("cylinder along an axis", () => {
  const exact = Math.PI * 10 * 10 * 30;
  solid({ type: "cylinder", radius: 10, height: 30 }, exact, 0.02);
  for (const [axis, size] of [["x", [30, 20, 20]], ["y", [20, 30, 20]], ["z", [20, 20, 30]], [undefined, [20, 20, 30]]]) {
    const model = solid({ type: "cylinder", radius: 10, height: 30, axis, center: [1, 2, 3] }, exact * ngon(32), 1e-9);
    close(extent(model), size);
    close(middle(model), [1, 2, 3]);
    assert.equal(model.raw.positions.length / 3, 2 * 32 + 2);
    assert.equal(model.stats.triangles, 4 * 32);
  }
});

test("cylinder from one point to another", () => {
  const from = [10, 20, 30];
  const to = [110, -40, 90];
  const length = Math.hypot(100, -60, 60);
  const strut = { type: "cylinder", from, to, radius: 5 };
  solid(strut, Math.PI * 25 * length, 0.02);
  const model = solid(strut, Math.PI * 25 * length * ngon(24), 1e-9);
  assert.equal(model.raw.positions.length / 3, 2 * 24 + 2);
  // Every vertex is on one of the two end planes, on the axis or one radius away from it.
  const along = to.map((v, k) => (v - from[k]) / length);
  for (const p of points(model.raw)) {
    const rel = p.map((v, k) => v - from[k]);
    const t = rel[0] * along[0] + rel[1] * along[1] + rel[2] * along[2];
    const off = Math.hypot(...rel.map((v, k) => v - along[k] * t));
    assert.ok(Math.abs(t) <= 1e-9 || Math.abs(t - length) <= 1e-9, "t = " + t);
    assert.ok(off <= 1e-9 || Math.abs(off - 5) <= 1e-9, "off = " + off);
  }
  // rotate_deg and center are not for a strut; translate moves it.
  const moved = mesh([{ ...strut, rotate_deg: [90, 45, 10], center: [7, 7, 7], translate: [1, 2, 3] }]).rawParts[0];
  close([...moved.positions], points(model.raw).flatMap(([x, y, z]) => [x + 1, y + 2, z + 3]), 1e-12);
  // Along each axis, both ways, and with either end left out of it.
  for (const end of [[50, 0, 0], [0, -50, 0], [0, 0, 50], [0, 0, -50], [-3, 4, 0]]) {
    const axial = solid({ type: "cylinder", from: [0, 0, 0], to: end, radius: 2, segments: 16 }, Math.PI * 4 * Math.hypot(...end) * ngon(16), 1e-9);
    close(middle(axial).map((v, k) => (end[k] ? v : 0)), end.map((v) => v / 2));
  }
  assert.throws(() => mesh([{ type: "cylinder", from, to: from, radius: 5 }]), { message: "parts[0]: from and to must differ" });
  assert.throws(() => mesh([{ type: "cylinder", from, radius: 5 }]), { message: "parts[0]: to must be three finite numbers" });
  assert.throws(() => mesh([{ type: "cylinder", to, radius: 5, height: 9 }]), { message: "parts[0]: from must be three finite numbers" });
});

test("tube", () => {
  const exact = Math.PI * (8 * 8 - 5 * 5) * 12;
  solid({ type: "tube", outer_radius: 8, inner_radius: 5, height: 12 }, exact, 0.02);
  const model = solid({ type: "tube", outer_radius: 8, inner_radius: 5, height: 12, axis: "x", segments: 40, center: [0, 0, 50] }, exact * ngon(40), 1e-9);
  close(extent(model), [12, 16, 16]);
  // Four rings and nothing on the axis: the bore is open.
  assert.equal(model.raw.positions.length / 3, 4 * 40);
  assert.ok(points(model.raw).every(([, y, z]) => Math.hypot(y, z - 50) >= 5 - 1e-9));
  assert.throws(() => mesh([{ type: "tube", outer_radius: 5, inner_radius: 5, height: 1 }]), { message: "parts[0]: outer_radius must be greater than inner_radius" });
  assert.throws(() => mesh([{ type: "tube", outer_radius: 5, inner_radius: 0, height: 1 }]), { message: "parts[0]: inner_radius must be greater than 0" });
});

test("cone, pointed and cut", () => {
  solid({ type: "cone", bottom_radius: 6, height: 9 }, (Math.PI * 36 * 9) / 3, 0.02);
  const pointed = solid({ type: "cone", bottom_radius: 6, height: 9 }, (Math.PI * 36 * 9 * ngon(32)) / 3, 1e-9);
  // A ring, the middle of its cap, and one vertex at the point.
  assert.equal(pointed.raw.positions.length / 3, 32 + 2);
  close(extent(pointed), [12, 12, 9]);
  const frustum = (Math.PI * 9 * (36 + 6 * 2.5 + 2.5 * 2.5)) / 3;
  solid({ type: "cone", bottom_radius: 6, top_radius: 2.5, height: 9 }, frustum, 0.02);
  const cut = solid({ type: "cone", bottom_radius: 6, top_radius: 2.5, height: 9, axis: "y" }, frustum * ngon(32), 1e-9);
  close(extent(cut), [12, 9, 12]);
  const upside = solid({ type: "cone", bottom_radius: 0, top_radius: 6, height: 9 }, (Math.PI * 36 * 9 * ngon(32)) / 3, 1e-9);
  assert.equal(upside.raw.positions.length / 3, 32 + 2);
  assert.throws(() => mesh([{ type: "cone", bottom_radius: 0, height: 9 }]), { message: "parts[0]: bottom_radius and top_radius must be 0 or more, and one of them greater than 0" });
  assert.throws(() => mesh([{ type: "cone", bottom_radius: 3, top_radius: -1, height: 9 }]), /parts\[0\]: bottom_radius and top_radius/);
});

test("sphere", () => {
  const exact = (4 / 3) * Math.PI * 1000;
  const model = solid({ type: "sphere", radius: 10, center: [0, 0, 100] }, exact, 0.02);
  // 24 segments round and 24 from pole to pole: 23 rings and the two poles.
  assert.equal(model.raw.positions.length / 3, 23 * 24 + 2);
  assert.ok(relative(model.stats.volume, exact) < 0.0165);
  close(extent(model), [20, 20, 20]);
  close(middle(model), [0, 0, 100]);
  assert.ok(points(model.raw).every(([x, y, z]) => Math.abs(Math.hypot(x, y, z - 100) - 10) <= 1e-9));
  solid({ type: "sphere", radius: 0.5, segments: 8 }, (4 / 3) * Math.PI * 0.125, 0.2);
});

test("segments stay between 8 and 64, or 48 for a sphere", () => {
  const vertices = (part) => mesh([part]).rawParts[0].positions.length / 3;
  assert.equal(vertices({ type: "cylinder", radius: 1, height: 1, segments: 500 }), 2 * 64 + 2);
  assert.equal(vertices({ type: "cylinder", radius: 1, height: 1, segments: 3 }), 2 * 8 + 2);
  assert.equal(vertices({ type: "cylinder", radius: 1, height: 1, segments: 12 }), 2 * 12 + 2);
  assert.equal(vertices({ type: "cylinder", from: [0, 0, 0], to: [0, 0, 1], radius: 1, segments: 500 }), 2 * 64 + 2);
  assert.equal(vertices({ type: "tube", outer_radius: 2, inner_radius: 1, height: 1, segments: 1000 }), 4 * 64);
  assert.equal(vertices({ type: "cone", bottom_radius: 1, height: 1, segments: 0 }), 8 + 2);
  assert.equal(vertices({ type: "revolve", profile: [[1, 0], [1, 1]], segments: 65 }), 2 * 64 + 2);
  assert.equal(vertices({ type: "sphere", radius: 1, segments: 64 }), 47 * 48 + 2);
  assert.equal(vertices({ type: "sphere", radius: 1, segments: 2 }), 7 * 8 + 2);
  assert.throws(() => mesh([{ type: "sphere", radius: 1, segments: "many" }]), { message: "parts[0]: segments must be a finite number" });
});

test("extrude, concave and wound either way", () => {
  // An L: 40 x 30 less a 25 x 20 corner.
  const el = [[0, 0], [40, 0], [40, 10], [15, 10], [15, 30], [0, 30]];
  const model = solid({ type: "extrude", profile: el, depth: 7, z0: -2 }, (1200 - 500) * 7, 1e-9);
  close([model.bbox.min_z, model.bbox.max_z], [-2, 5]);
  close(extent(model), [40, 30, 7]);
  assert.equal(model.raw.positions.length / 3, 12);
  assert.equal(model.stats.triangles, 2 * 4 + 2 * 6);
  solid({ type: "extrude", profile: [...el].reverse(), depth: 7 }, 700 * 7, 1e-9);
  // The closing vertex said twice is one vertex.
  const closed = solid({ type: "extrude", profile: [...el, el[0]], depth: 7 }, 700 * 7, 1e-9);
  assert.equal(closed.raw.positions.length / 3, 12);

  // A 7-pointed star, a comb, and a square with a vertex in the middle of each side.
  const star = Array.from({ length: 14 }, (_, i) => [(i % 2 ? 4 : 10) * Math.cos((Math.PI * i) / 7), (i % 2 ? 4 : 10) * Math.sin((Math.PI * i) / 7)]);
  solid({ type: "extrude", profile: star, depth: 3 }, 14 * 0.5 * 4 * 10 * Math.sin(Math.PI / 7) * 3, 1e-9);
  solid({ type: "extrude", profile: [...star].reverse(), depth: 3 }, 14 * 0.5 * 4 * 10 * Math.sin(Math.PI / 7) * 3, 1e-9);
  const comb = [[0, 0], [70, 0], [70, 50], [60, 50], [60, 10], [50, 10], [50, 50], [40, 50], [40, 10], [30, 10], [30, 50], [20, 50], [20, 10], [10, 10], [10, 50], [0, 50]];
  solid({ type: "extrude", profile: comb, depth: 2, rotate_deg: [30, 40, 50], translate: [1e6, 0, 0] }, (70 * 10 + 4 * 10 * 40) * 2, 1e-6);
  solid({ type: "extrude", profile: [[0, 0], [5, 0], [10, 0], [10, 5], [10, 10], [5, 10], [0, 10], [0, 5]], depth: 1 }, 100, 1e-9);

  const bad = (profile, message) => assert.throws(() => mesh([{ type: "box", size: [1, 1, 1] }, { type: "extrude", profile, depth: 1 }]), { message });
  bad([[0, 0], [5, 5], [10, 10]], "parts[1]: profile must enclose an area");
  bad([[0, 0], [5, 0], [0, 0]], "parts[1]: profile must enclose an area");
  bad([[3, 3], [3, 3], [3, 3], [3, 3]], "parts[1]: profile must enclose an area");
  bad([[0, 0], [5, 0]], "parts[1]: profile must be at least 3 rows of 2 finite numbers");
  assert.throws(() => mesh([{ type: "extrude", profile: el, depth: 0 }]), { message: "parts[0]: depth must be greater than 0" });
});

test("revolve, capped to the axis or closed on itself", () => {
  // Open at both ends: capped flat into a cylinder.
  const cylinder = solid({ type: "revolve", profile: [[5, 0], [5, 10]] }, Math.PI * 250 * ngon(32), 1e-9);
  assert.equal(cylinder.raw.positions.length / 3, 2 * 32 + 2);
  solid({ type: "revolve", profile: [[5, 0], [5, 10]] }, Math.PI * 250, 0.02);
  // From the axis out and up to an open end: a frustum, drawn either way.
  const frustum = (Math.PI * 8 * (36 + 18 + 9)) / 3;
  solid({ type: "revolve", profile: [[0, 0], [6, 0], [3, 8]] }, frustum, 0.02);
  const up = solid({ type: "revolve", profile: [[0, 0], [6, 0], [3, 8]], segments: 48 }, frustum * ngon(48), 1e-9);
  assert.equal(up.raw.positions.length / 3, 2 * 48 + 2);
  solid({ type: "revolve", profile: [[3, 8], [6, 0], [0, 0]], segments: 48 }, frustum * ngon(48), 1e-9);
  // A spindle that touches the axis at both ends has one vertex there and no cap.
  const spindle = solid({ type: "revolve", profile: [[0, -4], [3, 0], [0, 4]] }, (2 * Math.PI * 9 * 4 * ngon(32)) / 3, 1e-9);
  assert.equal(spindle.raw.positions.length / 3, 32 + 2);

  // Closed on itself: a ring with an open bore, drawn either way, and nothing on the axis.
  const loop = [[4, 0], [8, 0], [8, 6], [4, 6], [4, 0]];
  const ring = Math.PI * (64 - 16) * 6;
  solid({ type: "revolve", profile: loop }, ring, 0.02);
  for (const profile of [loop, [...loop].reverse()]) {
    const model = solid({ type: "revolve", profile, segments: 20, translate: [0, 0, 5] }, ring * ngon(20), 1e-9);
    assert.equal(model.raw.positions.length / 3, 4 * 20);
    assert.ok(points(model.raw).every(([x, y]) => Math.hypot(x, y) >= 4 - 1e-9));
    close([model.bbox.min_z, model.bbox.max_z], [5, 11]);
  }
  // A triangle section, by Pappus: area 6 with its centroid 5 from the axis.
  solid({ type: "revolve", profile: [[3, 0], [7, 0], [5, 3], [3, 0]], segments: 64 }, 2 * Math.PI * 5 * 6, 0.02);

  const bad = (profile, message) => assert.throws(() => mesh([{ type: "revolve", profile }]), { message });
  bad([[5, 0]], "parts[0]: profile must be at least 2 rows of 2 finite numbers");
  bad([[0, 0], [0, 5]], "parts[0]: profile radii must be 0 or more, and one of them greater than 0");
  bad([[-1, 0], [5, 5]], "parts[0]: profile radii must be 0 or more, and one of them greater than 0");
  bad([[0, 3], [5, 3]], "parts[0]: profile must enclose a volume");
  bad([[2, 0], [5, 3], [2, 0]], "parts[0]: profile must enclose a volume");
});

test("mesh passes its vertices and faces on", () => {
  const vertices = [[0, 0, 0], [1, 0, 0], [0, 1, 0], [0, 0, 1]];
  const faces = [[0, 2, 1], [0, 1, 3], [1, 2, 3], [0, 3, 2]];
  const model = solid({ type: "mesh", vertices, faces, translate: [10, 0, 0] }, 1 / 6, 1e-9);
  assert.deepEqual([...model.raw.positions], vertices.flatMap(([x, y, z]) => [x + 10, y, z]));
  assert.deepEqual([...model.raw.indices], faces.flat());
  // As given: an open mesh is not repaired.
  assert.equal(measured([{ type: "mesh", vertices: [...vertices, [5, 5, 5]], faces: [...faces.slice(0, 3), [0, 1, 4]] }]).stats.isWatertight, false);
  const bad = (part, message) => assert.throws(() => mesh([{ type: "mesh", vertices, faces, ...part }]), { message });
  bad({ faces: [...faces.slice(0, 3), [0, 3, 4]] }, "parts[0]: faces must hold vertex indices from 0 to 3");
  bad({ faces: [...faces.slice(0, 3), [0, 3, 1.5]] }, "parts[0]: faces must hold vertex indices from 0 to 3");
  bad({ faces: faces.slice(0, 3) }, "parts[0]: faces must be at least 4 rows of 3 finite numbers");
  bad({ vertices: vertices.slice(0, 3) }, "parts[0]: vertices must be at least 4 rows of 3 finite numbers");
  bad({ vertices: [...vertices, [1, 2]] }, "parts[0]: vertices must be at least 4 rows of 3 finite numbers");
});

test("a part is turned about X, then Y, then Z, and then moved by center and translate", () => {
  const box = { type: "box", size: [2, 4, 6] };
  close(extent(measured([{ ...box, rotate_deg: [90, 0, 0] }])), [2, 6, 4]);
  close(extent(measured([{ ...box, rotate_deg: [0, 90, 0] }])), [6, 4, 2]);
  close(extent(measured([{ ...box, rotate_deg: [0, 0, 90] }])), [4, 2, 6]);
  // X first: Z first would leave 4 x 6 x 2.
  close(extent(measured([{ ...box, rotate_deg: [90, 0, 90] }])), [6, 2, 4]);
  // Right-handed turns: +Y goes to +Z about X, +Z to +X about Y, +X to +Y about Z, in that order.
  const vertices = [[0, 0, 0], [1, 0, 0], [0, 1, 0], [0, 0, 1]];
  const faces = [[0, 2, 1], [0, 1, 3], [1, 2, 3], [0, 3, 2]];
  const turned = (rotate_deg) => points(mesh([{ type: "mesh", vertices, faces, rotate_deg }]).rawParts[0]).flat();
  close(turned([90, 0, 0]), [0, 0, 0, 1, 0, 0, 0, 0, 1, 0, -1, 0], 1e-12);
  close(turned([0, 90, 0]), [0, 0, 0, 0, 0, -1, 0, 1, 0, 1, 0, 0], 1e-12);
  close(turned([0, 0, 90]), [0, 0, 0, 0, 1, 0, -1, 0, 0, 0, 0, 1], 1e-12);
  close(turned([90, 90, 90]), [0, 0, 0, 0, 0, -1, 0, 1, 0, 1, 0, 0], 1e-12);
  // The turn is about the origin of the shape, and only then is the part put at center + translate.
  const model = solid({ type: "cylinder", radius: 3, height: 20, rotate_deg: [0, 90, 0], center: [100, 0, 0], translate: [0, 50, -5] }, Math.PI * 9 * 20 * ngon(32), 1e-9);
  close(extent(model), [20, 6, 6]);
  close(middle(model), [100, 50, -5]);
  // center is for the five shapes that are built about the origin.
  close(middle(measured([{ type: "extrude", profile: [[0, 0], [2, 0], [2, 2], [0, 2]], depth: 2, center: [50, 50, 50], translate: [1, 1, 1] }])), [2, 2, 2]);
  assert.throws(() => mesh([{ ...box, rotate_deg: [90, 0] }]), { message: "parts[0]: rotate_deg must be three finite numbers" });
  assert.throws(() => mesh([{ ...box, translate: [1, 2, "3"] }]), { message: "parts[0]: translate must be three finite numbers" });
  assert.throws(() => mesh([{ ...box, center: [1, 2, NaN] }]), { message: "parts[0]: center must be three finite numbers" });
});

test("buildMesh3d names the part it cannot build", () => {
  const ok = { type: "box", size: [1, 1, 1] };
  const bad = (part, message) => assert.throws(() => mesh([ok, ok, part]), { message });
  bad({ type: "box", size: [1, 0, 1] }, "parts[2]: size must be three numbers greater than 0");
  bad({ type: "box" }, "parts[2]: size must be three finite numbers");
  bad({ type: "cylinder", radius: 0, height: 5 }, "parts[2]: radius must be greater than 0");
  bad({ type: "cylinder", radius: 5 }, "parts[2]: height must be a finite number");
  bad({ type: "cylinder", radius: 5, height: 5, axis: "w" }, 'parts[2]: axis must be "x", "y" or "z"');
  bad({ type: "sphere", radius: -1 }, "parts[2]: radius must be greater than 0");
  bad({ type: "torus" }, "parts[2]: type must be one of box, cylinder, tube, cone, sphere, extrude, revolve, mesh");
  bad("box", "parts[2] must be an object");
  assert.throws(() => buildMesh3d({ file: "t", parts: [] }), { message: "parts must be a non-empty array" });
  assert.throws(() => buildMesh3d({ file: "t" }), { message: "parts must be a non-empty array" });
});

// ---- STL ----

// Apart from each other: an STL holds one part, so shapes that touch or overlap there are no longer separate solids.
const assembly = [
  { type: "box", name: "Deck", color: "#475569", size: [400, 60, 8], center: [0, 0, 40] },
  { type: "cylinder", name: "Pier", radius: 12, height: 80, center: [-120, 0, -10] },
  { type: "tube", outer_radius: 20, inner_radius: 14, height: 30, axis: "y", center: [120, 0, -40] },
  { type: "cone", bottom_radius: 15, top_radius: 4, height: 60, center: [0, 0, 90] },
  { type: "sphere", radius: 9, center: [0, 0, 135] },
  { type: "cylinder", from: [0, 60, 118], to: [-180, 60, 46], radius: 1.5 },
  { type: "extrude", profile: [[0, 0], [40, 0], [40, 10], [15, 10], [15, 30], [0, 30]], depth: 12, translate: [150, 100, 0] },
  { type: "revolve", profile: [[10, 0], [16, 0], [16, 5], [10, 5], [10, 0]], translate: [-150, 100, 0] },
  { type: "mesh", vertices: [[0, 0, 0], [30, 0, 0], [0, 30, 0], [0, 0, 30]], faces: [[0, 2, 1], [0, 1, 3], [1, 2, 3], [0, 3, 2]], translate: [0, -150, 0] },
];

test("an assembly of every primitive is watertight part by part", () => {
  const model = measured(assembly);
  assert.equal(model.stats.parts, 9);
  assert.equal(model.stats.isWatertight, true);
  assert.ok(model.parts.every((part) => part.volume > 0));
  assert.ok(relative(model.stats.volume, model.parts.reduce((sum, part) => sum + part.volume, 0)) <= 1e-12);
  assert.deepEqual(model.parts.map((p) => p.name), ["Deck", "Pier", "Part 3", "Part 4", "Part 5", "Part 6", "Part 7", "Part 8", "Part 9"]);
  assert.deepEqual(model.parts[0].color, [0x47 / 255, 0x55 / 255, 0x69 / 255]);
});

test("encodeBinaryStl writes a standard binary STL that parseStl reads back", () => {
  const { rawParts } = mesh(assembly);
  const live = computeMeshMetrics(rawParts);
  const bytes = encodeBinaryStl(rawParts);
  assert.ok(bytes instanceof Uint8Array);
  assert.equal(bytes.length, 84 + live.stats.triangles * 50);
  const header = "BiteFoundry CAD Binary STL; unit=mm";
  assert.equal(new TextDecoder().decode(bytes.slice(0, header.length)), header);
  assert.ok(bytes.slice(header.length, 80).every((byte) => byte === 0));
  assert.equal(new TextDecoder().decode(encodeBinaryStl(rawParts, "in").slice(0, 80)).replace(/\0+$/, ""), "BiteFoundry CAD Binary STL; unit=in");
  const view = new DataView(bytes.buffer);
  assert.equal(view.getUint32(80, true), live.stats.triangles);

  // Each record: the unit normal of its triangle, facing the way the triangle is wound, then the colour of its part
  // as VisCAM packs it (#475569 is 8, 10 and 13 in 5 bits each), or zero for a part without one.
  let at = 0;
  for (const raw of rawParts) {
    for (let t = 0; t < raw.indices.length; t += 3, at++) {
      const record = Array.from({ length: 12 }, (_, k) => view.getFloat32(84 + at * 50 + k * 4, true));
      const corners = [0, 1, 2].flatMap((e) => [...raw.positions.slice(raw.indices[t + e] * 3, raw.indices[t + e] * 3 + 3)]);
      assert.deepEqual(record.slice(3), corners.map(Math.fround));
      const [a, b, c] = [corners.slice(0, 3), corners.slice(3, 6), corners.slice(6)];
      const u = b.map((v, k) => v - a[k]);
      const w = c.map((v, k) => v - a[k]);
      const normal = [u[1] * w[2] - u[2] * w[1], u[2] * w[0] - u[0] * w[2], u[0] * w[1] - u[1] * w[0]];
      close(record.slice(0, 3), normal.map((v) => v / Math.hypot(...normal)), 1e-6);
      assert.equal(view.getUint16(84 + at * 50 + 48, true), raw === rawParts[0] ? 0xa14d : 0);
    }
  }
  assert.equal(at, live.stats.triangles);

  // The Deck comes back as a part of its own, in the colour that 15 bits keep of it, and the rest as one part without one.
  const read = parseStl(bytes, "bridge.stl");
  assert.deepEqual([read.unit, read.unitAssumed], ["mm", false]);
  assert.deepEqual(read.parts.map((p) => [p.name, p.color, p.triangles]), [
    ["Part 1", [8 / 31, 10 / 31, 13 / 31], live.parts[0].triangles],
    ["Part 2", null, live.stats.triangles - live.parts[0].triangles],
  ]);
  assert.equal(read.stats.triangles, live.stats.triangles);
  assert.equal(read.stats.isWatertight, true);
  assert.ok(relative(read.stats.volume, live.stats.volume) <= 1e-3);
  assert.ok(relative(read.stats.area, live.stats.area) <= 1e-3);
  for (const key of Object.keys(live.bbox)) assert.ok(Math.abs(read.bbox[key] - live.bbox[key]) <= 1e-3 * Math.abs(live.bbox[key]), key);

  // One part alone, and a triangle with no area, which gets a zero normal instead of NaN.
  const one = parseStl(encodeBinaryStl(mesh([{ type: "sphere", radius: 10 }]).rawParts), "ball.stl");
  assert.deepEqual([one.stats.triangles, one.stats.isWatertight], [2 * 24 * 23, true]);
  assert.ok(relative(one.stats.volume, (4 / 3) * Math.PI * 1000) <= 0.02);
  const flat = encodeBinaryStl([{ positions: new Float64Array([0, 0, 0, 1, 1, 1, 2, 2, 2]), indices: new Uint32Array([0, 1, 2]) }]);
  assert.deepEqual([...new Float32Array(flat.buffer.slice(84, 96))], [0, 0, 0]);
  assert.deepEqual(encodeBinaryStl([]).length, 84);
});

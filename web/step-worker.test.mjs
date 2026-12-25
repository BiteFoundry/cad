// Run as the page runs it, with no code from strings:
//   node --disallow-code-generation-from-strings --test web/step-worker.test.mjs
import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { existsSync, readdirSync, readFileSync } from "node:fs";
import { join, resolve } from "node:path";
import { test } from "node:test";
import { fileURLToPath, pathToFileURL } from "node:url";
import vm from "node:vm";

import { OCCT_VENDOR_DIR, patchOcctJs, stageOcctVendor, UPSTREAM_SHA256 } from "../scripts/patch-occt-csp.mjs";
import { computeMeshMetrics } from "./stl.js";

const root = resolve(fileURLToPath(import.meta.url), "../..");
const dist = join(root, "dist", "web");
const vendor = join(dist, "vendor", OCCT_VENDOR_DIR);
if (!existsSync(join(vendor, "occt-import-js.js")) || !existsSync(join(vendor, "occt-import-js.wasm"))) stageOcctVendor({ outDir: vendor });
const workerSource = readFileSync(join(root, "web", "step-worker.js"), "utf8");

/**
 * web/step-worker.js as a classic Worker of dist/web/, in a realm that refuses code from strings as
 * the Content-Security-Policy of the page does. Its vendor files are the staged ones.
 */
function startWorker() {
  const base = pathToFileURL(dist + "/");
  const read = (url) => readFileSync(new URL(url, base));
  const waiting = new Map();
  const quiet = { log() {}, warn() {}, error() {} };
  const scope = {
    console: quiet, TextDecoder, URL, performance, setTimeout, clearTimeout,
    offline: false,
    location: { href: new URL("step-worker.js", base).href },
    importScripts: (url) => vm.runInContext(read(url).toString(), scope, { filename: url }),
    fetch: async (url) => {
      if (scope.offline) throw new TypeError("Failed to fetch");
      return new Response(read(url), { headers: { "content-type": "application/wasm" } });
    },
    postMessage: (message, transfer = []) => waiting.get(message.id)({ ...message, transfer }),
  };
  scope.self = scope;
  vm.createContext(scope, { codeGeneration: { strings: false, wasm: true } });
  vm.runInContext(workerSource, scope, { filename: "step-worker.js" });
  const open = (format, bytes, fileName) => new Promise((done) => {
    const id = waiting.size + 1;
    waiting.set(id, done);
    scope.onmessage({ data: { id, format, bytes: new Uint8Array(bytes), fileName } });
  });
  return { scope, open };
}

/** An AP214 file of one box, with its 8 corners, 12 edges and 6 faces written out. */
function boxStep(min, max) {
  const out = [];
  const add = (text) => "#" + out.push(text);
  const real = (v) => (Number.isInteger(v) ? v + "." : String(v));
  const made = new Map();
  const once = (key, make) => (made.has(key) ? made : made.set(key, make())).get(key);
  const point = (p) => once("p" + p, () => add("CARTESIAN_POINT('',(" + p.map(real) + "))"));
  const dir = (d) => once("d" + d, () => add("DIRECTION('',(" + d.map(real) + "))"));
  const vertex = (p) => once("v" + p, () => add("VERTEX_POINT(''," + point(p) + ")"));
  const use = (p, q) => {
    const edge = once("e" + [String(p), String(q)].sort(), () => {
      const line = add("LINE(''," + point(p) + "," + add("VECTOR(''," + dir(q.map((v, k) => Math.sign(v - p[k]))) + ",1.)") + ")");
      return { id: add("EDGE_CURVE(''," + vertex(p) + "," + vertex(q) + "," + line + ",.T.)"), from: String(p) };
    });
    return add("ORIENTED_EDGE('',*,*," + edge.id + "," + (edge.from === String(p) ? ".T." : ".F.") + ")");
  };
  const corner = (i) => [i & 1 ? max[0] : min[0], i & 2 ? max[1] : min[1], i & 4 ? max[2] : min[2]];
  // Each face by its corners, counter-clockwise seen from outside, and its outward normal.
  const faces = [[[0, 4, 6, 2], [-1, 0, 0]], [[1, 3, 7, 5], [1, 0, 0]], [[0, 1, 5, 4], [0, -1, 0]], [[2, 6, 7, 3], [0, 1, 0]], [[0, 2, 3, 1], [0, 0, -1]], [[4, 5, 7, 6], [0, 0, 1]]]
    .map(([corners, normal]) => {
      const points = corners.map(corner);
      const loop = add("EDGE_LOOP('',(" + points.map((p, i) => use(p, points[(i + 1) % 4])) + "))");
      const placement = add("AXIS2_PLACEMENT_3D(''," + point(points[0]) + "," + dir(normal) + "," + dir(points[1].map((v, k) => Math.sign(v - points[0][k]))) + ")");
      return add("ADVANCED_FACE('',(" + add("FACE_OUTER_BOUND(''," + loop + ",.T.)") + ")," + add("PLANE(''," + placement + ")") + ",.T.)");
    });
  const application = add("APPLICATION_CONTEXT('core data for automotive mechanical design processes')");
  const product = add("PRODUCT('box','box','',(" + add("PRODUCT_CONTEXT(''," + application + ",'mechanical')") + "))");
  const definition = add("PRODUCT_DEFINITION('design',''," + add("PRODUCT_DEFINITION_FORMATION('','',"+ product + ")") + "," + add("PRODUCT_DEFINITION_CONTEXT('part definition'," + application + ",'design')") + ")");
  const units = [add("(LENGTH_UNIT()NAMED_UNIT(*)SI_UNIT(.MILLI.,.METRE.))"), add("(NAMED_UNIT(*)PLANE_ANGLE_UNIT()SI_UNIT($,.RADIAN.))"), add("(NAMED_UNIT(*)SI_UNIT($,.STERADIAN.)SOLID_ANGLE_UNIT())")];
  const accuracy = add("UNCERTAINTY_MEASURE_WITH_UNIT(LENGTH_MEASURE(1.E-06)," + units[0] + ",'distance_accuracy_value','')");
  const context = add("(GEOMETRIC_REPRESENTATION_CONTEXT(3)GLOBAL_UNCERTAINTY_ASSIGNED_CONTEXT((" + accuracy + "))GLOBAL_UNIT_ASSIGNED_CONTEXT((" + units + "))REPRESENTATION_CONTEXT('',''))");
  const solid = add("MANIFOLD_SOLID_BREP('box'," + add("CLOSED_SHELL('',(" + faces + "))") + ")");
  const shape = add("ADVANCED_BREP_SHAPE_REPRESENTATION('',(" + solid + ")," + context + ")");
  add("SHAPE_DEFINITION_REPRESENTATION(" + add("PRODUCT_DEFINITION_SHAPE('','',"+ definition + ")") + "," + shape + ")");
  return [
    "ISO-10303-21;", "HEADER;", "FILE_DESCRIPTION((''),'2;1');", "FILE_NAME('box.step','2026-12-25T00:00:00',(''),(''),'','','');",
    "FILE_SCHEMA(('AUTOMOTIVE_DESIGN { 1 0 10303 214 1 1 1 1 }'));", "ENDSEC;", "DATA;",
    ...out.map((text, i) => "#" + (i + 1) + "=" + text + ";"),
    "ENDSEC;", "END-ISO-10303-21;", "",
  ].join("\n");
}

/** An IGES file of the entities given as `{ type, status, params }`, each with its parameters on one line. */
function iges(entities) {
  const field = (value) => String(value).padStart(8);
  const line = (text, section, n) => text.padEnd(72) + section + String(n).padStart(7);
  const globals = ["1H,,1H;,4Htest,8Htest.igs,4Htest,4Htest,32,38,6,308,15,4Htest,1.,2,2HMM,1,0.01,", "15H20261225.000000,1.E-06,1000.,4Htest,4Htest,11,0,15H20261225.000000;"];
  const directory = entities.flatMap(({ type, status = "00000000" }, i) => [
    field(type) + field(i + 1) + field(0).repeat(6) + status,
    field(type) + field(0).repeat(2) + field(1) + field(0) + " ".repeat(24) + field(0),
  ]);
  const parameters = entities.map(({ type, params }, i) => (type + "," + params + ";").padEnd(64) + field(2 * i + 1));
  const counts = "S" + field(1).slice(1) + "G" + field(globals.length).slice(1) + "D" + field(directory.length).slice(1) + "P" + field(parameters.length).slice(1);
  return [
    line("A flat 10 x 10 mm face.", "S", 1),
    ...globals.map((text, i) => line(text, "G", i + 1)),
    ...directory.map((text, i) => line(text, "D", i + 1)),
    ...parameters.map((text, i) => line(text, "P", i + 1)),
    line(counts, "T", 1),
    "",
  ].join("\n");
}

const encode = (text) => new TextEncoder().encode(text);
const near = (actual, expected, eps) => assert.ok(Math.abs(actual - expected) <= eps, actual + " is not within " + eps + " of " + expected);
const worker = startWorker();

test("the staged vendor directory holds the patched glue, the upstream wasm and the notices", () => {
  assert.deepEqual(readdirSync(vendor).sort(), [
    "NOTICE.txt", "OCCT_LGPL_EXCEPTION.txt", "license.occt-import-js.txt", "license.occt.txt",
    "occt-import-js.js", "occt-import-js.wasm", "patch-occt-csp.mjs",
  ]);
  const glue = readFileSync(join(vendor, "occt-import-js.js"), "utf8");
  assert.match(glue, /^\/\*!\n \* MODIFIED FILE: notice under the GNU Lesser General Public License 2\.1, section 2\(b\)\./);
  assert.match(glue.slice(0, 1200), /changed by BiteFoundry on 2026-12-25/);
  assert.ok(!glue.includes("newFunc(Function") && !/\beval\(/.test(glue));
  assert.equal(createHash("sha256").update(readFileSync(join(vendor, "occt-import-js.wasm"))).digest("hex"), UPSTREAM_SHA256["occt-import-js.wasm"]);
  assert.equal(readFileSync(join(vendor, "OCCT_LGPL_EXCEPTION.txt")).length, 663);
  const notice = readFileSync(join(vendor, "NOTICE.txt"), "utf8");
  for (const needed of ["c2148e54b456b571238d35cac037d304053d64b2", "d2abb6d844231cb8f29be6894440874a4700e4a5", "/cad/vendor/occt-0.0.23-csp1/source", "hello@bitefoundry.dev", "2026-12-25"]) {
    assert.ok(notice.includes(needed), needed);
  }
  assert.throws(() => patchOcctJs("var occtimportjs;"), /not the occt-import-js\.js of 0\.0\.23/);
});

test("the worker is a classic script that measures as stl.js does", () => {
  assert.doesNotMatch(workerSource, /^\s*(import|export)\b/m);
  assert.ok(workerSource.includes('importScripts("./vendor/occt-0.0.23-csp1/occt-import-js.js")'));
  assert.ok(workerSource.includes(computeMeshMetrics.toString()), "step-worker.js and stl.js hold different computeMeshMetrics");
  assert.throws(() => vm.runInContext("new Function('return 1')", worker.scope), { name: "EvalError" });
});

test("reads the demo bracket as one closed, coloured solid", async () => {
  const { ok, model, transfer } = await worker.open("step", readFileSync(join(root, "web", "samples", "demo-bracket.step")), "demo-bracket.step");
  assert.equal(ok, true);
  assert.deepEqual([model.format, model.unit, model.unitAssumed], ["step", "mm", false]);
  Object.entries({ min_x: 0, min_y: 0, min_z: 0, max_x: 60, max_y: 40, max_z: 50 }).forEach(([key, value]) => near(model.bbox[key], value, 1e-9));
  [30, 20, 25].forEach((value, k) => near(model.origin[k], value, 1e-9));
  assert.equal(model.stats.isWatertight, true);
  // 60 x 40 x 8 and 8 x 40 x 42 less two 10 mm holes through 8 mm; the facets of a round hole take a little less.
  const exact = 60 * 40 * 8 + 8 * 40 * 42 - 2 * Math.PI * 25 * 8;
  assert.ok(model.stats.volume >= exact && model.stats.volume < exact * 1.001, String(model.stats.volume));
  near(model.stats.area, 2 * 816 + 220 * 40 - 4 * Math.PI * 25 + 2 * Math.PI * 10 * 8, 5);
  assert.equal(model.parts.length, 1);
  const [part] = model.parts;
  assert.equal(part.name, "Demo bracket");
  [0.56, 0.64, 0.74].forEach((value, k) => near(part.color[k], value, 1e-4));
  assert.equal(part.positions.length, part.normals.length);
  assert.equal(part.indices.length, part.triangles * 3);
  assert.ok(part.triangles > 100 && part.indices.every((i) => i < part.positions.length / 3));
  assert.ok(part.positions.every(Number.isFinite));
  // Flat faces keep exact normals, so the block shades crisply: most vertices lie on one of them.
  let flat = 0;
  for (let i = 0; i < part.normals.length; i += 3) {
    const n = part.normals.subarray(i, i + 3);
    near(Math.hypot(...n), 1, 1e-6);
    if (n.some((c) => Math.abs(c) === 1)) flat++;
  }
  assert.ok(flat > part.normals.length / 3 / 2, String(flat));
  assert.equal(transfer.length, 3);
  [part.positions, part.normals, part.indices].forEach((array, i) => assert.ok(transfer[i] === array.buffer));
});

test("keeps a 10 mm box exact at X = 200,000,000 mm", async () => {
  const { ok, model } = await worker.open("step", encode(boxStep([200_000_000, 0, 0], [200_000_010, 10, 10])), "far.step");
  assert.equal(ok, true);
  assert.equal(model.bbox.max_x - model.bbox.min_x, 10);
  assert.deepEqual([...model.origin], [200_000_005, 5, 5]);
  assert.deepEqual([...new Set(model.parts[0].positions)].sort(), [-5, 5]);
  near(model.stats.area, 600, 1e-9);
  near(model.stats.volume, 1000, 1e-9);
});

test("reads an IGES face, which is open and has no volume", async () => {
  const face = iges([
    { type: 110, status: "00010000", params: "0.,0.,0.,10.,0.,0." }, // a line along X
    { type: 122, params: "1,0.,10.,0." }, // swept 10 mm along Y
  ]);
  const { ok, model } = await worker.open("iges", encode(face), "face.igs");
  assert.equal(ok, true);
  assert.equal(model.format, "iges");
  assert.deepEqual([model.parts[0].name, model.parts[0].color], ["Part 1", null]);
  near(model.stats.area, 100, 1e-9);
  assert.deepEqual([model.stats.triangles, model.stats.volume, model.stats.isWatertight], [2, null, false]);
});

test("answers a file it cannot read with an error", async () => {
  assert.deepEqual(await worker.open("step", encode("not a STEP file"), "notes.step"), { id: 4, ok: false, error: "notes.step could not be read as STEP", transfer: [] });
});

test("loads the library again after a load that failed", async () => {
  const fresh = startWorker();
  fresh.scope.offline = true;
  const failed = await fresh.open("step", encode(boxStep([0, 0, 0], [1, 2, 3])), "box.step");
  assert.deepEqual([failed.ok, failed.error], [false, "Could not load the STEP / IGES reader. Check your connection and try again."]);
  fresh.scope.offline = false;
  const { ok, model } = await fresh.open("step", encode(boxStep([0, 0, 0], [1, 2, 3])), "box.step");
  assert.equal(ok, true);
  near(model.stats.volume, 6, 1e-9);
});

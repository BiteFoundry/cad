// Builds a DXF drawing and the parts of a 3D model from plain specs. No DOM and no dependencies.

const UNITS = { mm: [4, 1], cm: [5, 10], m: [6, 1000], in: [1, 25.4], ft: [2, 304.8] }; // $INSUNITS, mm per unit
const AXES = { x: ([x, y, z]) => [z, x, y], y: ([x, y, z]) => [y, z, x], z: (p) => p }; // where a shape built along Z goes

const near = (a, b) => a.every((v, k) => Math.abs(v - b[k]) <= 1e-9);
const oneLine = (value) => (typeof value === "string" ? value.replace(/\r\n?|\n/g, " ").trim() : "");
const cross = (a, b) => [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]];

function need(ok, message) {
  if (!ok) throw new Error(message);
}

function fileName(file, ext) {
  const name = typeof file === "string" ? file.replace(/[\\/\x00-\x1f\x7f]/g, "").trim() : "";
  need(name && name.toLowerCase() !== ext, `file must be a name like "model${ext}"`);
  return name.toLowerCase().endsWith(ext) ? name : name + ext;
}

function unitOf(unit) {
  need(Object.hasOwn(UNITS, unit ?? "mm"), "unit must be one of " + Object.keys(UNITS).join(", "));
  return unit ?? "mm";
}

/** Readers for the fields of one item of a spec. A bad field throws naming the item, as in "entities[3]: r must be greater than 0". */
function reader(item, where) {
  need(item !== null && typeof item === "object", where + " must be an object");
  const fail = (message) => {
    throw new Error(where + ": " + message);
  };
  const num = (key, fallback) => {
    const value = item[key] ?? fallback;
    if (!Number.isFinite(value)) fail(key + " must be a finite number");
    return value;
  };
  const pos = (key, fallback) => {
    const value = num(key, fallback);
    if (!(value > 0)) fail(key + " must be greater than 0");
    return value;
  };
  const vec = (key, fallback) => {
    const value = item[key] ?? fallback;
    if (!Array.isArray(value) || value.length !== 3 || !value.every(Number.isFinite)) fail(key + " must be three finite numbers");
    return value;
  };
  const rows = (key, size, min) => {
    const value = item[key];
    const ok = Array.isArray(value) && value.length >= min && value.every((row) => Array.isArray(row) && row.length === size && row.every(Number.isFinite));
    if (!ok) fail(`${key} must be at least ${min} rows of ${size} finite numbers`);
    return value.map((row) => [...row]);
  };
  return { fail, num, pos, vec, rows };
}

/** The lines of a dim, each [x1, y1, x2, y2]: extension line and tick at its first point, the same at its second, then the dimension line. And its text. */
function dimLayout(entity, { fail, num, pos }, toMm) {
  const x1 = num("x1"), y1 = num("y1"), x2 = num("x2"), y2 = num("y2");
  const dist = Math.hypot(x2 - x1, y2 - y1);
  if (!(dist > 0)) fail("the two points of a dim must differ");
  const offset = num("offset", 400 / toMm);
  if (offset === 0) fail("offset must not be 0");
  const height = pos("height", Math.max(dist * 0.035, 12 / toMm));
  const ux = (x2 - x1) / dist, uy = (y2 - y1) / dist; // along the span; (-uy, ux) is its left
  const ox = -uy * offset, oy = ux * offset; // from the span to the dimension line
  // The extension lines and ticks are sized by the offset alone, so two dims that meet at a point draw the same ones there.
  const ex = ox * 0.15, ey = oy * 0.15;
  const tx = (ux * offset + ox) * 0.1, ty = (uy * offset + oy) * 0.1;
  const segs = [[x1, y1], [x2, y2]].flatMap(([px, py]) => [[px + ex, py + ey, px + ox + ex, py + oy + ey], [px + ox - tx, py + oy - ty, px + ox + tx, py + oy + ty]]);
  segs.push([x1 + ox, y1 + oy, x2 + ox, y2 + oy]);
  // The text sits centred above the dimension line and reads left to right, or bottom to top.
  const side = ux < 0 || (ux === 0 && uy < 0) ? -1 : 1;
  const x = (x1 + x2) / 2 + ox - uy * side * height * 0.4, y = (y1 + y2) / 2 + oy + ux * side * height * 0.4;
  const value = oneLine(entity.text) || String(Math.round(dist * 100) / 100);
  return { segs, text: { x, y, height, rotation: (Math.atan2(uy * side, ux * side) * 180) / Math.PI, value } };
}

/**
 * A minimal AC1027 DXF of the spec { file, unit, layers, entities }: line, polyline, rect, circle, arc, text and dim.
 * A dim is drawn as lines and a text. A line that is already on its layer is not written twice, whichever way it runs,
 * so dims chained along one line share their extension line and tick.
 */
export function buildDxf(spec) {
  const file = fileName(spec.file, ".dxf");
  const [insunits, toMm] = UNITS[unitOf(spec.unit)];
  const layers = new Map(); // name -> ACI colour, in the order first seen
  (spec.layers ?? []).forEach((layer, i) => {
    const name = oneLine(layer?.name);
    const color = layer?.color ?? 7;
    need(name, `layers[${i}]: name must be a non-empty string`);
    need(Number.isInteger(color) && color >= 1 && color <= 255, `layers[${i}]: color must be an ACI integer from 1 to 255`);
    layers.set(name, color);
  });
  need(Array.isArray(spec.entities) && spec.entities.length > 0, "entities must be a non-empty array");

  const out = []; // [type, layer, groups] of each DXF entity
  const drawn = new Set();
  const end = (x, y) => Math.round(x * 1e6) + "," + Math.round(y * 1e6);
  const line = (layer, x1, y1, x2, y2) => {
    const key = layer + "\n" + [end(x1, y1), end(x2, y2)].sort().join(" ");
    if (drawn.has(key)) return;
    drawn.add(key);
    out.push(["LINE", layer, [10, x1, 20, y1, 11, x2, 21, y2]]);
  };

  spec.entities.forEach((entity, i) => {
    const read = reader(entity, `entities[${i}]`);
    const { fail, num, pos, rows } = read;
    const layer = oneLine(entity.layer) || "A-GEOM";
    if (!layers.has(layer)) layers.set(layer, 7);
    const polyline = (points, closed) => out.push(["LWPOLYLINE", layer, [90, points.length, 70, closed ? 1 : 0, ...points.flatMap(([x, y]) => [10, x, 20, y])]]);
    switch (entity.type) {
      case "line":
        line(layer, num("x1"), num("y1"), num("x2"), num("y2"));
        break;
      case "polyline": {
        const points = rows("points", 2, 2);
        // A loop drawn back to its first point is a closed polyline, not one more vertex.
        const loop = points.length >= 4 && near(points[0], points.at(-1));
        polyline(loop ? points.slice(0, -1) : points, loop || entity.closed === true);
        break;
      }
      case "rect": {
        const x = num("x"), y = num("y"), w = pos("w"), h = pos("h");
        polyline([[x, y], [x + w, y], [x + w, y + h], [x, y + h]], true);
        break;
      }
      case "circle":
        out.push(["CIRCLE", layer, [10, num("cx"), 20, num("cy"), 40, pos("r")]]);
        break;
      case "arc":
        out.push(["ARC", layer, [10, num("cx"), 20, num("cy"), 40, pos("r"), 50, num("start_deg"), 51, num("end_deg")]]);
        break;
      case "text": {
        const value = oneLine(entity.text);
        if (!value) fail("text must be a non-empty string");
        out.push(["TEXT", layer, [10, num("x"), 20, num("y"), 40, pos("height", 200 / toMm), 1, value, 50, num("rotation", 0)]]);
        break;
      }
      case "dim": {
        const { segs, text } = dimLayout(entity, read, toMm);
        for (const seg of segs) line(layer, ...seg);
        out.push(["TEXT", layer, [10, text.x, 20, text.y, 40, text.height, 1, text.value, 50, text.rotation, 72, 1, 11, text.x, 21, text.y]]);
        break;
      }
      default:
        fail("type must be one of line, polyline, rect, circle, arc, text, dim");
    }
  });

  let handles = 0;
  const handle = () => (++handles).toString(16).toUpperCase();
  const rows = [
    [0, "SECTION", 2, "HEADER", 9, "$ACADVER", 1, "AC1027", 9, "$INSUNITS", 70, insunits, 0, "ENDSEC"],
    [0, "SECTION", 2, "TABLES", 0, "TABLE", 2, "LAYER", 5, handle(), 70, layers.size],
    ...[...layers].map(([name, color]) => [0, "LAYER", 5, handle(), 2, name, 70, 0, 62, color, 6, "CONTINUOUS"]),
    [0, "ENDTAB", 0, "ENDSEC", 0, "SECTION", 2, "ENTITIES"],
    ...out.map(([type, layer, groups]) => [0, type, 5, handle(), 8, layer, ...groups]),
    [0, "ENDSEC", 0, "EOF"],
  ];
  return { file, text: rows.flat().join("\n") + "\n", entityCount: out.length, layerCount: layers.size };
}

/**
 * The entities of a drawing as the strokes of a pen, in the order drawn and in drawing units: a seg, an arc that runs
 * counter-clockwise from startDeg up to endDeg, or the place of a text. `len` is the share of the pen's time each one takes.
 */
export function buildStrokes2d(entities, unit = "mm") {
  const toMm = (UNITS[unit] ?? UNITS.mm)[1];
  const out = [];
  entities.forEach((entity, i) => {
    const read = reader(entity, `entities[${i}]`);
    const { num, pos, rows } = read;
    const layer = oneLine(entity.layer) || "A-GEOM";
    const seg = (x1, y1, x2, y2) => {
      const len = Math.hypot(x2 - x1, y2 - y1);
      if (len > 0) out.push({ kind: "seg", layer, x1, y1, x2, y2, len });
    };
    const path = (points, closed) => points.slice(0, closed ? undefined : -1).forEach((point, k) => seg(...point, ...points[(k + 1) % points.length]));
    const arc = (cx, cy, r, startDeg, sweep) => out.push({ kind: "arc", layer, cx, cy, r, startDeg, endDeg: startDeg + sweep, len: (r * sweep * Math.PI) / 180 });
    const text = (x, y, value, height) => out.push({ kind: "text", layer, x, y, text: value, len: Math.max(height * Math.max(value.length, 1) * 0.4, 1) });
    switch (entity.type) {
      case "line":
        seg(num("x1"), num("y1"), num("x2"), num("y2"));
        break;
      case "polyline": {
        const points = rows("points", 2, 2);
        const loop = points.length >= 4 && near(points[0], points.at(-1));
        path(loop ? points.slice(0, -1) : points, loop || entity.closed === true);
        break;
      }
      case "rect": {
        const x = num("x"), y = num("y"), w = pos("w"), h = pos("h");
        path([[x, y], [x + w, y], [x + w, y + h], [x, y + h]], true);
        break;
      }
      case "circle":
        arc(num("cx"), num("cy"), pos("r"), 0, 360);
        break;
      case "arc": {
        const start = num("start_deg");
        arc(num("cx"), num("cy"), pos("r"), start, (((num("end_deg") - start) % 360) + 360) % 360 || 360);
        break;
      }
      case "text":
        text(num("x"), num("y"), oneLine(entity.text), pos("height", 200 / toMm));
        break;
      case "dim": {
        const layout = dimLayout(entity, read, toMm);
        for (const line of layout.segs) seg(...line);
        text(layout.text.x, layout.text.y, layout.text.value, layout.text.height);
        break;
      }
    }
  });
  return out;
}

/**
 * The solid that a profile of [r, z] points sweeps around the axis, as { points, indices } wound to face outwards.
 * A profile that ends where it starts is a ring around the axis and gets no caps. Any other profile is closed at
 * each end: by its one vertex on the axis, or by a flat cap from its last ring to the axis. Null when the profile
 * encloses no volume.
 */
function lathe(profile, segments, axis) {
  const loop = profile.length > 3 && near(profile[0], profile.at(-1));
  const cap = (point) => (point[0] > 0 ? [[0, point[1]]] : []);
  const ring = loop ? profile.slice(0, -1) : [...cap(profile[0]), ...profile, ...cap(profile.at(-1))];
  const points = [];
  const first = ring.map(([r, z]) => {
    const at = points.length;
    if (r > 0) for (let j = 0; j < segments; j++) points.push([r * Math.cos((2 * Math.PI * j) / segments), r * Math.sin((2 * Math.PI * j) / segments), z]);
    else points.push([0, 0, z]);
    return at;
  });
  const indices = [];
  for (let i = 0; i < ring.length - (loop ? 0 : 1); i++) {
    const k = (i + 1) % ring.length;
    const a = ring[i][0] > 0, b = ring[k][0] > 0;
    for (let j = 0; j < segments; j++) {
      const j2 = (j + 1) % segments;
      // The quad between two rings, or the one triangle of it that is left where a ring is a point on the axis.
      if (a) indices.push(first[i] + j, first[i] + j2, first[k] + (b ? j2 : 0));
      if (b) indices.push(first[i] + (a ? j : 0), first[k] + j2, first[k] + j);
    }
  }
  let six = 0;
  let scale = 0;
  for (let t = 0; t < indices.length; t += 3) {
    const [a, b, c] = [0, 1, 2].map((e) => [points[indices[t + e]][0], points[indices[t + e]][1], points[indices[t + e]][2] - ring[0][1]]);
    const n = cross(b, c);
    const det = a[0] * n[0] + a[1] * n[1] + a[2] * n[2];
    six += det;
    scale += Math.abs(det);
  }
  if (!(Math.abs(six) > 1e-9 * scale)) return null;
  if (six < 0) for (let t = 0; t < indices.length; t += 3) [indices[t], indices[t + 1]] = [indices[t + 1], indices[t]];
  return { points: points.map(AXES[axis]), indices };
}

/** The triangles of a counter-clockwise simple polygon, cut off ear by ear, or null when no ear is left to cut. */
function triangulate(ring) {
  const turn = (a, b, c) => (ring[b][0] - ring[a][0]) * (ring[c][1] - ring[a][1]) - (ring[b][1] - ring[a][1]) * (ring[c][0] - ring[a][0]);
  const left = ring.map((_, i) => i);
  const triangles = [];
  while (left.length > 3) {
    const n = left.length;
    const ear = left.findIndex((b, i) => {
      const a = left[(i + n - 1) % n], c = left[(i + 1) % n];
      return turn(a, b, c) > 0 && !left.some((p) => p !== a && p !== b && p !== c && turn(a, b, p) >= 0 && turn(b, c, p) >= 0 && turn(c, a, p) >= 0);
    });
    if (ear < 0) return null;
    triangles.push(left[(ear + n - 1) % n], left[ear], left[(ear + 1) % n]);
    left.splice(ear, 1);
  }
  triangles.push(...left);
  return triangles;
}

/** One part in its own coordinates: { points, indices }, with center when its type takes one and placed when it is already where it goes. */
function shapeOf(part, { fail, num, pos, vec, rows }) {
  const segments = (max, fallback) => Math.min(max, Math.max(8, Math.round(num("segments", fallback))));
  const axis = () => (Object.hasOwn(AXES, part.axis ?? "z") ? part.axis ?? "z" : fail('axis must be "x", "y" or "z"'));
  const centered = (shape) => ({ ...shape, center: vec("center", [0, 0, 0]) });
  switch (part.type) {
    case "box": {
      const size = vec("size");
      if (!size.every((v) => v > 0)) fail("size must be three numbers greater than 0");
      const points = Array.from({ length: 8 }, (_, i) => size.map((v, k) => ((i >> k) & 1 ? v : -v) / 2));
      const quads = [[0, 4, 6, 2], [1, 3, 7, 5], [0, 1, 5, 4], [2, 6, 7, 3], [0, 2, 3, 1], [4, 5, 7, 6]];
      return centered({ points, indices: quads.flatMap(([a, b, c, d]) => [a, b, c, a, c, d]) });
    }
    case "cylinder": {
      const radius = pos("radius");
      if (part.from == null && part.to == null) {
        const half = pos("height") / 2;
        return centered(lathe([[radius, -half], [radius, half]], segments(64, 32), axis()));
      }
      // A strut from one point to another: built along Z, then laid on the right-handed basis (u, v, w) with w along it.
      const from = vec("from"), to = vec("to");
      const length = Math.hypot(...to.map((v, k) => v - from[k]));
      if (!(length > 0)) fail("from and to must differ");
      const w = to.map((v, k) => (v - from[k]) / length);
      const least = w.map(Math.abs).indexOf(Math.min(...w.map(Math.abs)));
      const side = cross(w, [0, 1, 2].map((k) => (k === least ? 1 : 0)));
      const u = side.map((v) => v / Math.hypot(...side)), v = cross(w, u);
      const { points, indices } = lathe([[radius, 0], [radius, length]], segments(64, 24), "z");
      return { points: points.map(([x, y, z]) => from.map((f, k) => f + u[k] * x + v[k] * y + w[k] * z)), indices, placed: true };
    }
    case "tube": {
      const outer = pos("outer_radius"), inner = pos("inner_radius"), half = pos("height") / 2;
      if (!(outer > inner)) fail("outer_radius must be greater than inner_radius");
      return centered(lathe([[inner, -half], [outer, -half], [outer, half], [inner, half], [inner, -half]], segments(64, 32), axis()));
    }
    case "cone": {
      const bottom = num("bottom_radius"), top = num("top_radius", 0), half = pos("height") / 2;
      if (bottom < 0 || top < 0 || !(bottom + top > 0)) fail("bottom_radius and top_radius must be 0 or more, and one of them greater than 0");
      return centered(lathe([[bottom, -half], [top, half]], segments(64, 32), axis()));
    }
    case "sphere": {
      const radius = pos("radius"), n = segments(48, 24);
      // Pole to pole, with the two poles exactly on the axis.
      const arc = Array.from({ length: n + 1 }, (_, i) => (i % n ? [radius * Math.sin((Math.PI * i) / n), -radius * Math.cos((Math.PI * i) / n)] : [0, i ? radius : -radius]));
      return centered(lathe(arc, n, "z"));
    }
    case "extrude": {
      let ring = rows("profile", 2, 3);
      if (ring.length > 3 && near(ring[0], ring.at(-1))) ring = ring.slice(0, -1);
      const depth = pos("depth"), z0 = num("z0", 0), n = ring.length;
      let area = 0;
      let scale = 0;
      ring.forEach(([x, y], i) => {
        const [ax, ay, bx, by] = [x - ring[0][0], y - ring[0][1], ring[(i + 1) % n][0] - ring[0][0], ring[(i + 1) % n][1] - ring[0][1]];
        area += ax * by - bx * ay;
        scale += Math.abs(ax * by) + Math.abs(bx * ay);
      });
      if (!(Math.abs(area) > 1e-12 * scale)) fail("profile must enclose an area");
      if (area < 0) ring.reverse();
      const caps = triangulate(ring) ?? fail("profile must be a simple polygon whose edges do not cross");
      const indices = [];
      for (let t = 0; t < caps.length; t += 3) indices.push(caps[t + 2], caps[t + 1], caps[t], caps[t] + n, caps[t + 1] + n, caps[t + 2] + n);
      for (let i = 0; i < n; i++) indices.push(i, (i + 1) % n, ((i + 1) % n) + n, i, ((i + 1) % n) + n, i + n);
      return { points: [...ring.map(([x, y]) => [x, y, z0]), ...ring.map(([x, y]) => [x, y, z0 + depth])], indices };
    }
    case "revolve": {
      const profile = rows("profile", 2, 2);
      if (profile.some(([r]) => r < 0) || !profile.some(([r]) => r > 0)) fail("profile radii must be 0 or more, and one of them greater than 0");
      return lathe(profile, segments(64, 32), "z") ?? fail("profile must enclose a volume");
    }
    case "mesh": {
      const points = rows("vertices", 3, 4), indices = rows("faces", 3, 4).flat();
      if (!indices.every((v) => Number.isInteger(v) && v >= 0 && v < points.length)) fail("faces must hold vertex indices from 0 to " + (points.length - 1));
      return { points, indices };
    }
    default:
      return fail("type must be one of box, cylinder, tube, cone, sphere, extrude, revolve, mesh");
  }
}

/**
 * The parts of the spec { file, unit, parts } as computeMeshMetrics of stl.js takes them, one for each item.
 * A part is its shape, turned by rotate_deg about X, then Y, then Z, and then moved by center and translate.
 */
export function buildMesh3d(spec) {
  const file = fileName(spec.file, ".stl");
  const unit = unitOf(spec.unit);
  need(Array.isArray(spec.parts) && spec.parts.length > 0, "parts must be a non-empty array");
  const rawParts = spec.parts.map((part, i) => {
    const read = reader(part, `parts[${i}]`);
    const rgb = part.color == null ? null : /^#([0-9a-f]{2})([0-9a-f]{2})([0-9a-f]{2})$/i.exec(part.color);
    if (part.color != null && !rgb) read.fail('color must be a hex string like "#c84b31"');
    const shape = shapeOf(part, read);
    const [[sa, ca], [sb, cb], [sc, cc]] = (shape.placed ? [0, 0, 0] : read.vec("rotate_deg", [0, 0, 0])).map((deg) => [Math.sin((deg * Math.PI) / 180), Math.cos((deg * Math.PI) / 180)]);
    const move = read.vec("translate", [0, 0, 0]).map((v, k) => v + (shape.center?.[k] ?? 0));
    const positions = new Float64Array(shape.points.length * 3);
    shape.points.forEach(([x, y, z], p) => {
      [y, z] = [y * ca - z * sa, y * sa + z * ca];
      [x, z] = [x * cb + z * sb, z * cb - x * sb];
      [x, y] = [x * cc - y * sc, x * sc + y * cc];
      positions.set([x + move[0], y + move[1], z + move[2]], p * 3);
    });
    return { name: oneLine(part.name) || "Part " + (i + 1), color: rgb && rgb.slice(1).map((hex) => parseInt(hex, 16) / 255), positions, normals: null, indices: Uint32Array.from(shape.indices) };
  });
  return { file, unit, rawParts };
}

/**
 * The triangles of all the parts as one binary STL, each with its unit face normal. Its header names `unit`, and the
 * triangles of a part with a colour carry it in their attribute word as VisCAM does, in 15 bits: see parseStl.
 */
export function encodeBinaryStl(rawParts, unit = "mm") {
  const triangles = rawParts.reduce((sum, part) => sum + part.indices.length / 3, 0);
  const bytes = new Uint8Array(84 + triangles * 50);
  const view = new DataView(bytes.buffer);
  // Never begins with "COLOR=", which would say that the colours are packed as Materialise packs them.
  const header = "BiteFoundry CAD Binary STL; unit=" + unit;
  for (let i = 0; i < Math.min(header.length, 80); i++) bytes[i] = header.charCodeAt(i);
  view.setUint32(80, triangles, true);
  let at = 84;
  for (const { positions, indices, color } of rawParts) {
    // VisCAM: bit 15 says that a colour follows, as 5 bits each of R, G and B.
    const [r, g, b] = (color ?? [0, 0, 0]).map((v) => Math.round(v * 255) >> 3);
    const attr = color ? 0x8000 | (r << 10) | (g << 5) | b : 0;
    for (let t = 0; t < indices.length; t += 3) {
      const [a, b, c] = [0, 1, 2].map((e) => [0, 1, 2].map((k) => positions[indices[t + e] * 3 + k]));
      const normal = cross(b.map((v, k) => v - a[k]), c.map((v, k) => v - a[k]));
      const length = Math.hypot(...normal) || 1;
      [...normal.map((v) => v / length), ...a, ...b, ...c].forEach((v, k) => view.setFloat32(at + k * 4, v, true));
      view.setUint16(at + 48, attr, true);
      at += 50;
    }
  }
  return bytes;
}

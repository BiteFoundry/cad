// The 3D viewport of the page: WebGL2 with no library. It draws the model of stl.js, whose positions
// are relative to model.origin, with Z up, and keeps what the user set in the tab it is given.

const FOV = Math.PI / 4;
const RAD = Math.PI / 180;
/** Where the eye stands for each view: azimuth and elevation in degrees. */
export const PRESETS = { iso: [-45, 35.264], top: [-90, 90], bottom: [-90, -90], front: [-90, 0], back: [90, 0], right: [0, 0], left: [180, 0] };
const CREASE_COS = Math.cos(28 * RAD);
const SNAP_PX = 10;
const CLICK_PX = 4;
const FALLBACK_COLOR = [0.72, 0.74, 0.78];
const SVG = "http://www.w3.org/2000/svg";

const SURFACE_VS = `#version 300 es
layout(location = 0) in vec3 aPosition;
layout(location = 1) in vec3 aNormal;
uniform mat4 uProjection;
uniform mat4 uView;
out vec3 vNormal;
out vec3 vEye;
void main() {
  vec4 eye = uView * vec4(aPosition, 1.0);
  vNormal = mat3(uView) * aNormal;
  vEye = eye.xyz;
  gl_Position = uProjection * eye;
}`;
// Matte, lit from the eye's side: a sky and ground hemisphere, a key light and a fill light. Both sides
// of a triangle are lit alike, so a mesh wound inside out looks the same.
const SURFACE_FS = `#version 300 es
precision highp float;
in vec3 vNormal;
in vec3 vEye;
uniform vec3 uColor;
uniform float uSelected;
out vec4 outColor;
void main() {
  vec3 n = normalize(vNormal);
  if (dot(n, vEye) > 0.0) n = -n;
  float key = max(dot(n, normalize(vec3(0.35, 0.55, 0.75))), 0.0);
  float fill = max(dot(n, normalize(vec3(-0.6, -0.1, 0.5))), 0.0);
  vec3 lit = max(uColor, 0.14) * (mix(0.3, 0.48, 0.5 + 0.5 * n.y) + 0.52 * key + 0.16 * fill);
  outColor = vec4(mix(lit, vec3(0.23, 0.51, 0.96), 0.3 * uSelected), 1.0);
}`;
const LINE_VS = `#version 300 es
layout(location = 0) in vec3 aPosition;
uniform mat4 uProjection;
uniform mat4 uView;
void main() {
  gl_Position = uProjection * uView * vec4(aPosition, 1.0);
}`;
const LINE_FS = `#version 300 es
precision mediump float;
uniform vec4 uColor;
out vec4 outColor;
void main() {
  outColor = uColor;
}`;

const dot = (a, b) => a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
const cross = (a, b) => [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]];
const unit = (a) => a.map((v) => v / Math.hypot(...a));
/** Half the diagonal of a bounding box in file coordinates: of a model, or of one of its parts. */
const radiusOf = ({ bbox: b }) => Math.hypot(b.max_x - b.min_x, b.max_y - b.min_y, b.max_z - b.min_z) / 2 || 1;
/** How far the eye stands from the middle of `boxed` to see all of it in a view of `aspect`. */
const fitDistance = (boxed, aspect) => radiusOf(boxed) / Math.sin(Math.atan(Math.tan(FOV / 2) * Math.min(aspect, 1))) * 1.05;

/** The turn in degrees from one azimuth to another the short way round, within [-180, 180). */
export function shortestAzimuthDelta(fromDeg, toDeg) {
  return ((toDeg - fromDeg + 540) % 360 + 360) % 360 - 180;
}

/**
 * The camera of `tab3d` that `spec` asks for: `{ preset, azimuth, elevation, distance_factor, target, edges, part_id }`,
 * each optional. A view by name comes first and angles in degrees replace its own; `distance_factor` multiplies the
 * distance that fits a view of `aspect`; `target` is in file coordinates. `part_id` lights a part and, without a
 * `target`, is what the camera fits.
 */
export function resolveCamera3d(tab3d, spec = {}, aspect = 1) {
  const [azimuth, elevation] = PRESETS[spec.preset] ?? PRESETS.iso;
  const part = tab3d.parts.find((p) => p.id === spec.part_id);
  const { bbox: b } = part ?? tab3d;
  const target = spec.target ?? [(b.min_x + b.max_x) / 2, (b.min_y + b.max_y) / 2, (b.min_z + b.max_z) / 2];
  return {
    target: target.map((v, k) => v - tab3d.origin[k]),
    distance: fitDistance(part ?? tab3d, aspect) * (spec.distance_factor ?? 1),
    azimuth: spec.azimuth ?? azimuth,
    elevation: Math.min(Math.max(spec.elevation ?? elevation, -90), 90),
    edges: spec.edges ?? tab3d.edges,
    partId: part?.id ?? null,
  };
}

/**
 * Move a camera from `from` to `to` in `durationMs`, the short way round, giving `onStep` each camera on the way and
 * `to` last: at once without a `from` or a duration, and for whoever asked for less motion. Returns what stops it.
 */
export function animateCamera3d(from, to, durationMs, onStep) {
  if (!from || durationMs <= 0 || globalThis.matchMedia?.("(prefers-reduced-motion: reduce)").matches) {
    onStep(to);
    return () => {};
  }
  const turn = shortestAzimuthDelta(from.azimuth, to.azimuth);
  const started = performance.now();
  const step = (now) => {
    const t = Math.min(Math.max(now - started, 0) / durationMs, 1);
    const k = t * t * (3 - 2 * t);
    const mix = (a, b) => a + (b - a) * k;
    onStep(t === 1 ? to : {
      ...to, target: to.target.map((v, i) => mix(from.target[i], v)), distance: mix(from.distance, to.distance),
      azimuth: from.azimuth + turn * k, elevation: mix(from.elevation, to.elevation),
    });
    if (t < 1) id = requestAnimationFrame(step);
  };
  let id = requestAnimationFrame(step);
  return () => cancelAnimationFrame(id);
}

/**
 * How many of `totalCount` parts are shown `elapsedMs` into a reveal of `durationMs` that began with `fromCount`:
 * one more at once, the rest one by one, and all of them at the end.
 */
export function computeRevealStep(fromCount, totalCount, elapsedMs, durationMs) {
  if (durationMs <= 0 || elapsedMs >= durationMs || fromCount >= totalCount) return totalCount;
  const added = totalCount - fromCount;
  return fromCount + Math.max(1, Math.min(added, Math.ceil((Math.max(0, elapsedMs) / durationMs) * added)));
}

/**
 * The outline of a part as line segments: the edges with one triangle, and the edges whose two
 * triangles meet at more than 28 degrees.
 */
function creaseEdges({ positions: p, indices }) {
  const ids = new Map();
  const weld = Uint32Array.from({ length: p.length / 3 }, (_, v) => {
    const key = p[v * 3] + "," + p[v * 3 + 1] + "," + p[v * 3 + 2];
    if (!ids.has(key)) ids.set(key, ids.size);
    return ids.get(key);
  });
  const at = (v) => [p[v * 3], p[v * 3 + 1], p[v * 3 + 2]];
  const normal = (t) => {
    const a = at(indices[t]);
    return unit(cross(at(indices[t + 1]).map((v, k) => v - a[k]), at(indices[t + 2]).map((v, k) => v - a[k])));
  };
  const lines = [];
  const add = (slot) => lines.push(...at(indices[slot]), ...at(indices[slot - (slot % 3) + ((slot % 3) + 1) % 3]));
  const first = new Map(); // welded edge -> the first triangle corner on it, or -1 once it has its second
  for (let t = 0; t < indices.length; t += 3) {
    const n = normal(t);
    for (let e = 0; e < 3; e++) {
      const a = weld[indices[t + e]], b = weld[indices[t + (e + 1) % 3]];
      if (a === b) continue;
      const key = Math.min(a, b) * ids.size + Math.max(a, b);
      const slot = first.get(key);
      if (slot === undefined) first.set(key, t + e);
      else if (slot >= 0) {
        if (dot(n, normal(slot - (slot % 3))) < CREASE_COS) add(slot);
        first.set(key, -1);
      }
    }
  }
  for (const slot of first.values()) if (slot >= 0) add(slot);
  return new Float32Array(lines);
}

/**
 * The viewport on `canvas`, with measurements drawn into the SVG `overlay` above it.
 *
 * A tab is a model of stl.js with an `id`. The viewport reads `part.visible` (false hides a part) and
 * keeps `cam3d`, `tool`, `edges`, `selectedPartId`, `measurePts` and `measureFinished` in the tab.
 *
 * `onSelectPart(part | null)`, `onMeasureChange({ from, to, length, dx, dy, dz } | null)` and
 * `onHoverInfo({ part, point } | null)` speak in file coordinates. `onContextError()` is called by
 * `mount`, which then returns false, when the browser has no WebGL2.
 */
export function createViewer3d({ canvas, overlay, onSelectPart, onMeasureChange, onHoverInfo, onContextError }) {
  let gl = null;
  let programs = null; // null while the context is lost
  let tab = null;
  let grid = true;
  let frame = 0;
  let hover = null; // { part, point } under the pointer, point in model coordinates
  let hoverEvent = null; // the last pointer move not yet looked at
  let drag = null;
  let agentView = null; // { modelId, cam, label, mutated } shown live on #overlay3d
  let reveal = null; // { fromCount, totalCount, startMs, durationMs, visibleCount, timer, raf, resolve, signal } while parts arrive one by one
  let lastMiddle = -Infinity;
  const gpu = new Map(); // tab id -> its vertex arrays
  const pointers = new Map();

  function compile() {
    programs = {};
    for (const [name, vs, fs] of [["surface", SURFACE_VS, SURFACE_FS], ["line", LINE_VS, LINE_FS]]) {
      const id = gl.createProgram();
      for (const [type, source] of [[gl.VERTEX_SHADER, vs], [gl.FRAGMENT_SHADER, fs]]) {
        const shader = gl.createShader(type);
        gl.shaderSource(shader, source);
        gl.compileShader(shader);
        gl.attachShader(id, shader);
      }
      gl.linkProgram(id);
      const uniform = (key) => gl.getUniformLocation(id, key);
      programs[name] = { id, projection: uniform("uProjection"), view: uniform("uView"), color: uniform("uColor"), selected: uniform("uSelected") };
    }
  }

  /** A vertex array of 3-vectors, one attribute for each of `arrays`. */
  function vertexArray(arrays, indices) {
    const vao = gl.createVertexArray();
    gl.bindVertexArray(vao);
    const buffers = arrays.map((data, location) => {
      const buffer = gl.createBuffer();
      gl.bindBuffer(gl.ARRAY_BUFFER, buffer);
      gl.bufferData(gl.ARRAY_BUFFER, data, gl.STATIC_DRAW);
      gl.enableVertexAttribArray(location);
      gl.vertexAttribPointer(location, 3, gl.FLOAT, false, 0, 0);
      return buffer;
    });
    if (indices) {
      buffers.push(gl.createBuffer());
      gl.bindBuffer(gl.ELEMENT_ARRAY_BUFFER, buffers.at(-1));
      gl.bufferData(gl.ELEMENT_ARRAY_BUFFER, indices, gl.STATIC_DRAW);
    }
    gl.bindVertexArray(null);
    return { vao, buffers, count: indices ? indices.length : arrays[0].length / 3 };
  }

  const radius = (model = tab) => radiusOf(model);

  /** The ground grid under the model, on round file coordinates a 1-2-5 step apart, and the axes of the file's origin. */
  function ground(tab) {
    const r = radius(tab);
    const power = 10 ** Math.floor(Math.log10(r / 5));
    const step = [1, 2, 5, 10].find((m) => m * power >= r / 5) * power;
    const half = Math.ceil(r * 1.5 / step) * step;
    const z = tab.bbox.min_z - tab.origin[2];
    const minor = [];
    const major = [];
    for (const axis of [0, 1]) {
      for (let k = Math.ceil((tab.origin[axis] - half) / step); k * step <= tab.origin[axis] + half; k++) {
        const at = k * step - tab.origin[axis];
        (k % 5 ? minor : major).push(...(axis ? [-half, at, z, half, at, z] : [at, -half, z, at, half, z]));
      }
    }
    const zero = tab.origin.map((v) => -v);
    const axes = [0, 1, 2].flatMap((axis) => [...zero, ...zero.map((v, k) => v + (k === axis ? half : 0))]);
    return { lines: vertexArray([new Float32Array([...minor, ...major, ...axes])]), minor: minor.length / 3, major: major.length / 3 };
  }

  function resources(tab) {
    if (!gpu.has(tab.id)) {
      gpu.set(tab.id, { parts: tab.parts.map((part) => ({ part, mesh: vertexArray([part.positions, part.normals], part.indices), edges: null })), ground: ground(tab) });
    }
    return gpu.get(tab.id);
  }

  /** The eye of `cam3d` on `model`, its axes in model coordinates, the two matrices, and what is drawn of the model. */
  function camera(model = tab, cam3d = model.cam3d, aspect = canvas.clientWidth / canvas.clientHeight || 1) {
    const { target, distance, azimuth, elevation } = cam3d;
    const back = [Math.cos(elevation * RAD) * Math.cos(azimuth * RAD), Math.cos(elevation * RAD) * Math.sin(azimuth * RAD), Math.sin(elevation * RAD)];
    const eye = target.map((v, k) => v + back[k] * distance);
    // Straight down, Z cannot be "up": Y is, so the top view has no roll.
    const right = unit(cross(Math.abs(elevation) === 90 ? [0, 1, 0] : [0, 0, 1], back));
    const up = cross(back, right);
    // Near and far hold the sphere around the model, its grid and axes.
    const reach = radius(model) * 4;
    const away = Math.hypot(...eye);
    const near = Math.max(away - reach, distance * 0.02);
    const far = away + reach;
    const f = 1 / Math.tan(FOV / 2);
    return {
      eye, right, up, back, aspect, f, near, far,
      edges: cam3d.edges ?? model.edges, selected: cam3d.partId ?? model.selectedPartId,
      view: new Float32Array([right[0], up[0], back[0], 0, right[1], up[1], back[1], 0, right[2], up[2], back[2], 0, -dot(right, eye), -dot(up, eye), -dot(back, eye), 1]),
      projection: new Float32Array([f / aspect, 0, 0, 0, 0, f, 0, 0, 0, 0, (far + near) / (near - far), -1, 0, 0, 2 * far * near / (near - far), 0]),
    };
  }

  /** A model point in CSS pixels of the canvas, or null outside the view depth range. */
  function project(point, cam, clip = false) {
    const d = point.map((v, k) => v - cam.eye[k]);
    const depth = -dot(cam.back, d);
    if (clip ? (depth < cam.near || depth > cam.far) : depth <= 0) return null;
    return [(0.5 + 0.5 * cam.f / cam.aspect * dot(cam.right, d) / depth) * canvas.clientWidth, (0.5 - 0.5 * cam.f * dot(cam.up, d) / depth) * canvas.clientHeight];
  }

  /** The nearest visible triangle under the pointer within [near, far]: both of its sides count. */
  function pick(event, cam = camera()) {
    const rect = canvas.getBoundingClientRect();
    const x = ((event.clientX - rect.left) / rect.width * 2 - 1) * cam.aspect / cam.f;
    const y = (1 - (event.clientY - rect.top) / rect.height * 2) / cam.f;
    const [ox, oy, oz] = cam.eye;
    const [dx, dy, dz] = [0, 1, 2].map((k) => cam.right[k] * x + cam.up[k] * y - cam.back[k]);
    const pad = radius() * 1e-6;
    let best = null;
    for (const part of tab.parts) {
      if (part.visible === false) continue;
      // Skip the part when the ray misses its box within [near, far].
      let enter = cam.near;
      let leave = cam.far;
      [[ox, dx, "x"], [oy, dy, "y"], [oz, dz, "z"]].forEach(([o, d, axis], k) => {
        const a = (part.bbox["min_" + axis] - tab.origin[k] - pad - o) / d;
        const b = (part.bbox["max_" + axis] - tab.origin[k] + pad - o) / d;
        enter = Math.max(enter, Math.min(a, b));
        leave = Math.min(leave, Math.max(a, b));
      });
      if (!(enter <= leave)) continue;
      const { positions: p, indices } = part;
      for (let i = 0; i < indices.length; i += 3) {
        const a = indices[i] * 3, b = indices[i + 1] * 3, c = indices[i + 2] * 3;
        const e1x = p[b] - p[a], e1y = p[b + 1] - p[a + 1], e1z = p[b + 2] - p[a + 2];
        const e2x = p[c] - p[a], e2y = p[c + 1] - p[a + 1], e2z = p[c + 2] - p[a + 2];
        const hx = dy * e2z - dz * e2y, hy = dz * e2x - dx * e2z, hz = dx * e2y - dy * e2x;
        const det = e1x * hx + e1y * hy + e1z * hz;
        if (det === 0) continue;
        const sx = ox - p[a], sy = oy - p[a + 1], sz = oz - p[a + 2];
        const u = (sx * hx + sy * hy + sz * hz) / det;
        if (u < 0 || u > 1) continue;
        const qx = sy * e1z - sz * e1y, qy = sz * e1x - sx * e1z, qz = sx * e1y - sy * e1x;
        const v = (dx * qx + dy * qy + dz * qz) / det;
        if (v < 0 || u + v > 1) continue;
        const t = (e2x * qx + e2y * qy + e2z * qz) / det;
        // Because `d` has unit component `-1` along `cam.back`, `t` equals the view depth.
        if (t >= cam.near && t <= cam.far && !(best?.t <= t)) best = { part, t, corners: [a, b, c], point: [ox + dx * t, oy + dy * t, oz + dz * t] };
      }
    }
    return best;
  }

  /** The measured point of a hit: a corner of its triangle within 10 px of the pointer (and unclipped), else the point on the surface. */
  function snap(hit, event, cam) {
    const rect = canvas.getBoundingClientRect();
    let point = hit.point;
    let nearest = SNAP_PX;
    for (const corner of hit.corners) {
      const vertex = [...hit.part.positions.subarray(corner, corner + 3)];
      const px = project(vertex, cam, true);
      const away = px ? Math.hypot(px[0] - (event.clientX - rect.left), px[1] - (event.clientY - rect.top)) : Infinity;
      if (away <= nearest) [point, nearest] = [vertex, away];
    }
    return point;
  }

  const inFile = (point) => point.map((v, k) => v + tab.origin[k]);

  function measurement([a, b] = tab.measurePts) {
    if (!b) return null;
    const [dx, dy, dz] = a.map((v, k) => Math.abs(b[k] - v));
    return { from: inFile(a), to: inFile(b), length: Math.hypot(dx, dy, dz), dx, dy, dz };
  }

  function drawOverlay(cam = camera()) {
    const light = document.documentElement.dataset.theme === "light";
    const node = (name, attributes, text = "") => {
      const el = document.createElementNS(SVG, name);
      for (const [key, value] of Object.entries(attributes)) el.setAttribute(key, value);
      el.textContent = text;
      return el;
    };
    // While measuring, the pointer leads the second point.
    const measuring = tab.tool === "measure" && hover;
    const points = measuring && tab.measurePts.length !== 2 ? [...tab.measurePts, hover.point] : tab.measurePts;
    const px = points.map((point) => project(point, cam));
    const shapes = [];
    const m = measurement(points);
    if (px[0] && px[1] && m.length) {
      const number = (value) => String(Number(value.toFixed(3)));
      const label = "L " + number(m.length) + " " + tab.unit + "   ΔX " + number(m.dx) + "   ΔY " + number(m.dy) + "   ΔZ " + number(m.dz);
      shapes.push(
        node("line", { class: "measure3d-line", x1: px[0][0], y1: px[0][1], x2: px[1][0], y2: px[1][1], stroke: "#facc15", "stroke-width": 1.5 }),
        node("text", {
          class: "measure3d-label", x: (px[0][0] + px[1][0]) / 2, y: (px[0][1] + px[1][1]) / 2 - 10, "text-anchor": "middle", "font-size": 12,
          fill: light ? "#09090b" : "#fafafa", stroke: light ? "#fafafa" : "#09090b", "stroke-width": 3, "paint-order": "stroke",
        }, label),
      );
    }
    for (const at of measuring && tab.measurePts.length === 2 ? [...px, project(hover.point, cam)] : px) {
      if (at) shapes.push(node("circle", { class: "measure3d-point", cx: at[0], cy: at[1], r: 4, fill: "#facc15", stroke: "#09090b", "stroke-width": 1.5 }));
    }
    if (agentView && agentView.modelId === tab.id && canvas.clientWidth && canvas.clientHeight) {
      const aCam = agentView.cam;
      const part = aCam.partId ? tab.parts.find((p) => p.id === aCam.partId) : null;
      const [ox, oy, oz] = tab.origin;
      const modelBox = [
        tab.bbox.min_x - ox, tab.bbox.min_y - oy, tab.bbox.min_z - oz,
        tab.bbox.max_x - ox, tab.bbox.max_y - oy, tab.bbox.max_z - oz,
      ];
      let x0, y0, z0, x1, y1, z1;
      if (part) {
        [x0, y0, z0, x1, y1, z1] = [
          part.bbox.min_x - ox, part.bbox.min_y - oy, part.bbox.min_z - oz,
          part.bbox.max_x - ox, part.bbox.max_y - oy, part.bbox.max_z - oz,
        ];
      } else {
        const half = Math.min(radius(tab) * 1.05, aCam.distance * Math.tan(FOV / 2) * 0.85);
        const [tx, ty, tz] = aCam.target;
        const pad = radius(tab) * 0.06;
        x0 = Math.max(modelBox[0] - pad, tx - half);
        y0 = Math.max(modelBox[1] - pad, ty - half);
        z0 = Math.max(modelBox[2] - pad, tz - half);
        x1 = Math.min(modelBox[3] + pad, tx + half);
        y1 = Math.min(modelBox[4] + pad, ty + half);
        z1 = Math.min(modelBox[5] + pad, tz + half);
      }
      const corners = [
        [x0, y0, z0], [x1, y0, z0], [x0, y1, z0], [x1, y1, z0],
        [x0, y0, z1], [x1, y0, z1], [x0, y1, z1], [x1, y1, z1],
      ].map((pt) => project(pt, cam)).filter(Boolean);
      const cls = agentView.mutated ? " is-mutated" : "";
      if (corners.length >= 2) {
        const xs = corners.map((p) => p[0]);
        const ys = corners.map((p) => p[1]);
        const minX = Math.max(6, Math.min(...xs) - 6);
        const minY = Math.max(6, Math.min(...ys) - 6);
        const maxX = Math.min(canvas.clientWidth - 6, Math.max(...xs) + 6);
        const maxY = Math.min(canvas.clientHeight - 6, Math.max(...ys) + 6);
        const w = Math.max(24, maxX - minX);
        const h = Math.max(24, maxY - minY);
        const tick = Math.min(12, w * 0.25, h * 0.25);
        shapes.push(
          node("rect", { class: `agent-box3d${cls}`, x: minX, y: minY, width: w, height: h, rx: 4 }),
          node("path", {
            class: `agent-corners${cls}`,
            d: `M${minX},${minY + tick}V${minY}H${minX + tick} M${minX + w - tick},${minY}H${minX + w}V${minY + tick} M${minX},${minY + h - tick}V${minY + h}H${minX + tick} M${minX + w - tick},${minY + h}H${minX + w}V${minY + h - tick}`,
          }),
        );
        if (agentView.label) {
          const labelY = minY > 26 ? minY - 6 : minY + 16;
          const estW = agentView.label.length * 6.5 + 14;
          const lx = Math.min(Math.max(6, maxX - estW), Math.max(6, canvas.clientWidth - estW - 6));
          shapes.push(
            node("rect", { class: `agent-badge-bg${cls}`, x: lx, y: labelY - 13, width: estW, height: 18, rx: 4 }),
            node("text", { class: `agent-badge-text${cls}`, x: lx + 7, y: labelY }, agentView.label),
          );
        }
      }
      // Show where the agent's 3D camera sits relative to the model, pointing into its target.
      const az = aCam.azimuth * Math.PI / 180;
      const el = aCam.elevation * Math.PI / 180;
      const reach = Math.min(aCam.distance, radius(tab) * 1.55);
      const eyePt = [
        aCam.target[0] + reach * Math.cos(el) * Math.cos(az),
        aCam.target[1] + reach * Math.cos(el) * Math.sin(az),
        aCam.target[2] + reach * Math.sin(el),
      ];
      const pTarget = project(aCam.target, cam);
      const pEye = project(eyePt, cam);
      if (pTarget && pEye) {
        shapes.push(
          node("line", { class: `agent-ray3d${cls}`, x1: pEye[0], y1: pEye[1], x2: pTarget[0], y2: pTarget[1] }),
          node("circle", { class: `agent-eye3d${cls}`, cx: pEye[0], cy: pEye[1], r: 5 }),
          node("circle", { class: `agent-target3d${cls}`, cx: pTarget[0], cy: pTarget[1], r: 3 }),
        );
      }
    }
    if (reveal) {
      // The part that is arriving: a crosshair on the middle of its box and its name beside it.
      const part = tab.parts[reveal.visibleCount - 1];
      const at = project(["x", "y", "z"].map((axis, k) => (part.bbox["min_" + axis] + part.bbox["max_" + axis]) / 2 - tab.origin[k]), cam);
      if (at) {
        const [px, py] = at;
        const label = "+ " + part.name;
        const estW = label.length * 6.5 + 14;
        const lx = Math.max(6, Math.min(px + 18, canvas.clientWidth - estW - 6));
        const ly = Math.max(19, Math.min(py - 18, canvas.clientHeight - 11));
        shapes.push(
          node("path", { class: "build-crosshair", d: `M${px - 14},${py}H${px + 14} M${px},${py - 14}V${py + 14}` }),
          node("rect", { class: "build-badge-bg", x: lx, y: ly - 13, width: estW, height: 18, rx: 4 }),
          node("text", { class: "build-badge-text", x: lx + 7, y: ly }, label),
        );
      }
    }
    overlay.replaceChildren(...shapes);
  }

  /** Draw `tab` as `cam` sees it into the lower left `w` by `h` pixels of the canvas: only its first `visibleLimit` parts, the last of them lit, while they arrive. */
  function paint(tab, cam, w, h, visibleLimit = Infinity) {
    const light = document.documentElement.dataset.theme === "light";
    const scene = resources(tab);
    gl.viewport(0, 0, w, h);
    gl.clearColor(...(light ? [0.984, 0.984, 0.973] : [0.043, 0.059, 0.086]), 1);
    gl.clear(gl.COLOR_BUFFER_BIT | gl.DEPTH_BUFFER_BIT);
    gl.enable(gl.DEPTH_TEST);
    const shown = scene.parts.filter(({ part }, i) => i < visibleLimit && part.visible !== false);
    const arrivingId = visibleLimit < scene.parts.length ? scene.parts[visibleLimit - 1]?.part.id : null;

    // Surfaces sit a little behind their own edges, so the lines drawn after them are not half hidden.
    const { surface, line } = programs;
    gl.useProgram(surface.id);
    gl.uniformMatrix4fv(surface.projection, false, cam.projection);
    gl.uniformMatrix4fv(surface.view, false, cam.view);
    gl.enable(gl.POLYGON_OFFSET_FILL);
    gl.polygonOffset(1.0, 1.0);
    for (const { part, mesh } of shown) {
      gl.uniform3fv(surface.color, part.color ?? FALLBACK_COLOR);
      gl.uniform1f(surface.selected, part.id === cam.selected || part.id === arrivingId ? 1 : 0);
      gl.bindVertexArray(mesh.vao);
      gl.drawElements(gl.TRIANGLES, mesh.count, gl.UNSIGNED_INT, 0);
    }
    gl.disable(gl.POLYGON_OFFSET_FILL);

    gl.useProgram(line.id);
    gl.uniformMatrix4fv(line.projection, false, cam.projection);
    gl.uniformMatrix4fv(line.view, false, cam.view);
    if (cam.edges) {
      gl.uniform4f(line.color, 0.05, 0.05, 0.07, 1);
      for (const item of shown) {
        item.edges ??= vertexArray([creaseEdges(item.part)]);
        gl.bindVertexArray(item.edges.vao);
        gl.drawArrays(gl.LINES, 0, item.edges.count);
      }
    }
    if (grid) {
      const ink = light ? 0 : 1;
      const { lines, minor, major } = scene.ground;
      gl.enable(gl.BLEND);
      gl.blendFunc(gl.SRC_ALPHA, gl.ONE_MINUS_SRC_ALPHA);
      gl.bindVertexArray(lines.vao);
      gl.uniform4f(line.color, ink, ink, ink, 0.1);
      gl.drawArrays(gl.LINES, 0, minor);
      gl.uniform4f(line.color, ink, ink, ink, 0.24);
      gl.drawArrays(gl.LINES, minor, major);
      [[0.9, 0.3, 0.3], [0.3, 0.75, 0.35], [0.3, 0.5, 0.95]].forEach((rgb, axis) => {
        gl.uniform4f(line.color, ...rgb, 0.75);
        gl.drawArrays(gl.LINES, minor + major + axis * 2, 2);
      });
      gl.disable(gl.BLEND);
    }
    gl.bindVertexArray(null);
  }

  function draw() {
    frame = 0;
    if (!tab || !programs || !canvas.clientWidth || !canvas.clientHeight) return;
    const cam = camera();
    paint(tab, cam, canvas.width, canvas.height, reveal ? reveal.visibleCount : Infinity);
    drawOverlay(cam);
  }

  /** The context and its programs, made on first use. False without WebGL2 and while the context is lost. */
  function ready() {
    gl ??= canvas.getContext("webgl2");
    if (gl && !programs && !gl.isContextLost()) compile();
    return Boolean(programs);
  }

  /**
   * Draw `tab3d` as `cam3d` sees it onto the 2D canvas `dst`, at its size in pixels: whichever tab is mounted,
   * and with the stage hidden. False when nothing could be drawn. What the stage showed is drawn again before returning.
   */
  function renderSnapshot(tab3d, cam3d, dst) {
    if (!dst.width || !dst.height || !ready()) return false;
    const [w, h] = [dst.width, dst.height];
    const [oldW, oldH] = [canvas.width, canvas.height];
    // Setting a size clears the canvas, so it grows only when it has to.
    if (oldW < w || oldH < h) [canvas.width, canvas.height] = [Math.max(oldW, w), Math.max(oldH, h)];
    paint(tab3d, camera(tab3d, cam3d, w / h), w, h);
    // WebGL counts rows from the bottom, a 2D canvas from the top.
    dst.getContext("2d").drawImage(canvas, 0, canvas.height - h, w, h, 0, 0, w, h);
    if (canvas.width !== oldW || canvas.height !== oldH) [canvas.width, canvas.height] = [oldW, oldH];
    // Now, not in the next frame: a page in the background has none.
    draw();
    return true;
  }

  function redraw() {
    frame ||= requestAnimationFrame(draw);
  }

  function resize() {
    const ratio = window.devicePixelRatio || 1;
    canvas.width = Math.round(canvas.clientWidth * ratio);
    canvas.height = Math.round(canvas.clientHeight * ratio);
    redraw();
  }

  function fit() {
    Object.assign(tab.cam3d, { target: [0, 0, 0], distance: fitDistance(tab, canvas.clientWidth / canvas.clientHeight || 1) });
    redraw();
  }

  function zoom(factor) {
    tab.cam3d.distance = Math.min(Math.max(tab.cam3d.distance * factor, radius() * 1e-4), radius() * 100);
  }

  function setViewPreset(name) {
    [tab.cam3d.azimuth, tab.cam3d.elevation] = PRESETS[name];
    fit();
  }

  function setTool(tool) {
    tab.tool = tool;
    canvas.style.cursor = tool === "measure" ? "crosshair" : "";
    redraw();
  }

  function clearMeasure() {
    tab.measurePts = [];
    tab.measureFinished = false;
    onMeasureChange?.(null);
    redraw();
  }

  /** Show a tab. False, after onContextError, when the browser has no WebGL2. */
  function mount(next) {
    ready();
    if (!gl) {
      onContextError?.();
      return false;
    }
    unmount();
    tab = next;
    tab.tool ??= "orbit";
    tab.measurePts ??= [];
    canvas.style.cursor = tab.tool === "measure" ? "crosshair" : "";
    resize();
    if (!tab.cam3d) {
      tab.cam3d = {};
      setViewPreset("iso");
    }
    onMeasureChange?.(measurement());
    return true;
  }

  function unmount() {
    tab = hover = hoverEvent = drag = null;
    pointers.clear();
    overlay.replaceChildren();
    stopReveal();
  }

  /** Free what a tab holds on the GPU. */
  function disposeTab(id) {
    if (tab?.id === id) unmount();
    const scene = gpu.get(id);
    gpu.delete(id);
    if (!scene || !programs) return;
    for (const { vao, buffers } of [scene.ground.lines, ...scene.parts.flatMap(({ mesh, edges }) => (edges ? [mesh, edges] : [mesh]))]) {
      gl.deleteVertexArray(vao);
      buffers.forEach((buffer) => gl.deleteBuffer(buffer));
    }
  }

  /**
   * Show the parts of the mounted tab after the first `fromCount` one by one over `durationMs`. Resolves when all are
   * shown: at the end, or as soon as it is stopped. A timer ends it, so a page in the background, which has no frames, ends on time.
   */
  function startReveal(fromCount, durationMs, signal) {
    stopReveal();
    if (!tab || fromCount >= tab.parts.length || durationMs <= 0 || signal?.aborted) return Promise.resolve();
    return new Promise((resolve) => {
      const step = () => {
        reveal.visibleCount = computeRevealStep(fromCount, reveal.totalCount, performance.now() - reveal.startMs, durationMs);
        reveal.raf = requestAnimationFrame(step);
        draw();
      };
      reveal = {
        fromCount, totalCount: tab.parts.length, startMs: performance.now(), durationMs, visibleCount: Math.max(1, fromCount + 1),
        timer: setTimeout(stopReveal, durationMs), raf: requestAnimationFrame(step), resolve, signal,
      };
      signal?.addEventListener("abort", stopReveal);
    });
  }

  function stopReveal() {
    if (!reveal) return;
    const { timer, raf, resolve, signal } = reveal;
    reveal = null;
    clearTimeout(timer);
    cancelAnimationFrame(raf);
    signal?.removeEventListener("abort", stopReveal);
    resolve();
    draw(); // all the parts now; nothing when no tab is mounted
  }

  /** Not dragging: say what is under the pointer and, while measuring, show where a click would land. */
  function lookUnderPointer() {
    const event = hoverEvent;
    hoverEvent = null;
    if (!tab || !event) return;
    const cam = camera();
    const hit = pick(event, cam);
    hover = hit && { part: hit.part, point: tab.tool === "measure" ? snap(hit, event, cam) : hit.point };
    onHoverInfo?.(hover && { part: hover.part, point: inFile(hover.point) });
    if (tab.tool === "measure") drawOverlay(cam);
  }

  function click(event) {
    const cam = camera();
    const hit = pick(event, cam);
    if (tab.tool === "measure") {
      if (!hit) return;
      tab.measurePts = tab.measurePts.length === 1 ? [tab.measurePts[0], snap(hit, event, cam)] : [snap(hit, event, cam)];
      tab.measureFinished = tab.measurePts.length === 2;
      onMeasureChange?.(measurement());
    } else {
      tab.selectedPartId = hit?.part.id ?? null;
      onSelectPart?.(hit?.part ?? null);
    }
    redraw();
  }

  canvas.style.touchAction = "none";
  canvas.addEventListener("contextmenu", (event) => event.preventDefault());
  canvas.addEventListener("pointerdown", (event) => {
    if (!tab) return;
    stopReveal(); // every part is there to be picked
    event.preventDefault();
    canvas.setPointerCapture(event.pointerId);
    pointers.set(event.pointerId, [event.clientX, event.clientY]);
    if (event.button === 1) {
      if (event.timeStamp - lastMiddle < 400) fit();
      lastMiddle = event.timeStamp;
    }
    drag = { pan: event.button !== 0 || event.shiftKey, click: event.button === 0, travel: 0 };
  });
  canvas.addEventListener("pointermove", (event) => {
    if (!tab) return;
    const last = pointers.get(event.pointerId);
    if (!last) {
      if (!hoverEvent) requestAnimationFrame(lookUnderPointer);
      hoverEvent = event;
      return;
    }
    const cam = tab.cam3d;
    const [dx, dy] = [event.clientX - last[0], event.clientY - last[1]];
    const perPixel = 2 * cam.distance * Math.tan(FOV / 2) / canvas.clientHeight;
    const pan = (x, y) => {
      const { right, up } = camera();
      cam.target = cam.target.map((v, k) => v - right[k] * x * perPixel + up[k] * y * perPixel);
    };
    if (pointers.size === 2) {
      // Two fingers: their spread zooms and their middle pans.
      const [other] = [...pointers].filter(([id]) => id !== event.pointerId).map(([, at]) => at);
      zoom(Math.hypot(last[0] - other[0], last[1] - other[1]) / Math.hypot(event.clientX - other[0], event.clientY - other[1]) || 1);
      pan(dx / 2, dy / 2);
    } else if (drag.pan) pan(dx, dy);
    else {
      cam.azimuth -= dx * 0.4;
      cam.elevation = Math.min(Math.max(cam.elevation + dy * 0.4, -89), 89);
    }
    drag.travel += Math.hypot(dx, dy);
    pointers.set(event.pointerId, [event.clientX, event.clientY]);
    redraw();
  });
  for (const type of ["pointerup", "pointercancel"]) {
    canvas.addEventListener(type, (event) => {
      if (!pointers.delete(event.pointerId) || !tab) return;
      if (type === "pointerup" && drag.click && drag.travel < CLICK_PX && !pointers.size) click(event);
    });
  }
  canvas.addEventListener("wheel", (event) => {
    if (!tab) return;
    event.preventDefault();
    zoom(Math.exp(event.deltaY * 0.0015));
    redraw();
  }, { passive: false });
  canvas.addEventListener("pointerleave", () => {
    if (!tab || !hover) return;
    hover = null;
    onHoverInfo?.(null);
    drawOverlay();
  });
  // A lost context takes the programs and buffers with it; they are made again when it returns.
  canvas.addEventListener("webglcontextlost", (event) => {
    event.preventDefault();
    programs = null;
    gpu.clear();
  });
  canvas.addEventListener("webglcontextrestored", () => {
    compile();
    redraw();
  });

  return {
    mount, unmount, disposeTab, resize, redraw, fit, setViewPreset, setTool, clearMeasure, renderSnapshot, startReveal, stopReveal,
    setTheme: redraw,
    setAgentView(next) {
      agentView = next;
      if (tab && programs && canvas.clientWidth && canvas.clientHeight) drawOverlay();
    },
    setGrid(on) {
      grid = on;
      redraw();
    },
    setEdges(on) {
      tab.edges = on;
      redraw();
    },
  };
}

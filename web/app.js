import { clipSegment, parseCadv } from "/cadv.js";

const TOKEN = document.querySelector('meta[name="cad-token"]').content;
/** Must match OVERSCAN in src/serve.rs. */
const OVERSCAN = 1.3;
const SETTLE_MS = 120;
const FLY_MS = 300;
const CLICK_SLOP_PX = 4;
const PICK_TOL_PX = 6;
/** Capital height per em and descender depth in text heights, as in src/render.rs. */
const CAP_HEIGHT_EM = 0.72;
const DESCENDER = 0.35;
const LINE_PITCH = 5 / 3;
const FONT = '"Noto Sans KR", "Malgun Gothic", "Apple SD Gothic Neo", sans-serif';
/** Dash lengths in stroke widths per dash_kind, as in src/render.rs. */
const DASHES = [[], [6, 3], [8, 2.5, 1, 2.5], [14, 2.5, 3, 2.5], [3, 1.5], [0.5, 2]];
const KINDS = {
  C: "균열", MC: "망상균열", SC: "박리", SP: "박락",
  DL: "층분리", L: "누수", EF: "백태", RE: "철근노출",
};
const MIN_POINTS = { point: 1, line: 2, polygon: 3 };

const $ = (id) => document.getElementById(id);
const stage = $("stage");
const canvas = $("canvas");
const overlay = $("overlay");

let info;
let layers = [];
/** The only layer shown and the visibility to go back to, after a click on its takeoff row. */
let isolated = null;
let mode = "normal";
let tool = "select";
/** World point at the stage center and CSS pixels per drawing unit. */
const cam = { x: 0, y: 0, scale: 1 };
let fitScale = 1;
/** Camera and stage size the canvas was drawn for. */
let frame = null;
let picked = null;
let ruler = [];
let draft = [];
let hover = null;
let cluster = -1;
let markup = { etag: null, file: { defects: [] } };
let selectedId = null;
/** Counts edits, so that a save knows whether more followed while it ran. */
let edits = 0;
let savedEdits = 0;

// ── Server ──────────────────────────────────────────────────────────────────

async function api(path, options = {}) {
  const headers = { ...options.headers, Authorization: `Bearer ${TOKEN}` };
  const res = await fetch(path, { ...options, headers });
  if (res.ok) return res;
  const text = await res.text();
  let message = text || `HTTP ${res.status}`;
  try {
    const { error } = JSON.parse(text);
    message = error.message ?? error;
  } catch {
    // Some rejections are plain text.
  }
  throw Object.assign(new Error(message), { status: res.status });
}

let toastTimer;
function toast(message) {
  $("toast").textContent = message;
  $("toast").hidden = false;
  clearTimeout(toastTimer);
  toastTimer = setTimeout(() => ($("toast").hidden = true), 5000);
}

/** Run an async action from an event, showing its error. */
function run(action) {
  action().catch((e) => toast(e.message));
}

/** The visibility filter sent with both /api/viewport and /api/pick. */
function visibilityParams(values) {
  const params = new URLSearchParams({ ...values, mode });
  if (layers.some((l) => l.on !== l.visible)) {
    params.set("layers", layers.filter((l) => l.on).map((l) => l.name).join(","));
  }
  return params;
}

// ── DOM helpers ─────────────────────────────────────────────────────────────

function el(tag, props = {}, ...children) {
  const node = Object.assign(document.createElement(tag), props);
  node.append(...children);
  return node;
}

function svg(tag, attrs, text) {
  const node = document.createElementNS("http://www.w3.org/2000/svg", tag);
  for (const [name, value] of Object.entries(attrs)) node.setAttribute(name, value);
  if (text !== undefined) node.textContent = text;
  return node;
}

function num(value, digits = 3) {
  return value.toLocaleString("ko-KR", { maximumFractionDigits: digits });
}

function rows(entries) {
  const row = ([name, value]) => el("tr", {}, el("th", { textContent: name }), el("td", { textContent: value }));
  return el("table", {}, ...entries.map(row));
}

// ── Camera ──────────────────────────────────────────────────────────────────

const toScreen = ([x, y]) => [
  (x - cam.x) * cam.scale + stage.clientWidth / 2,
  (cam.y - y) * cam.scale + stage.clientHeight / 2,
];
const toWorld = ([sx, sy]) => [
  cam.x + (sx - stage.clientWidth / 2) / cam.scale,
  cam.y - (sy - stage.clientHeight / 2) / cam.scale,
];

function fitTo(box, margin = 1.08) {
  flight += 1;
  const { min_x, min_y, max_x, max_y } = box ?? { min_x: 0, min_y: 0, max_x: 1, max_y: 1 };
  cam.x = (min_x + max_x) / 2;
  cam.y = (min_y + max_y) / 2;
  const scale = Math.min(stage.clientWidth / (max_x - min_x), stage.clientHeight / (max_y - min_y)) / margin;
  // A single point has no size to fit.
  cam.scale = Number.isFinite(scale) && scale > 0 ? scale : 1;
  cameraChanged();
}

let flight = 0;
/** Fit `box` with a short animation, which the next camera move by hand ends. */
function flyTo(box) {
  const from = { ...cam };
  fitTo(box);
  const to = { ...cam };
  Object.assign(cam, from);
  const id = ++flight;
  const started = performance.now();
  const step = (now) => {
    if (id !== flight) return;
    const t = Math.min(Math.max(now - started, 0) / FLY_MS, 1);
    if (t === 1) {
      Object.assign(cam, to);
      cameraChanged();
      return;
    }
    cam.scale = from.scale * (to.scale / from.scale) ** t;
    // Tied to the scale, so that the target moves straight to the center.
    const done = to.scale === from.scale ? t : (1 / cam.scale - 1 / from.scale) / (1 / to.scale - 1 / from.scale);
    cam.x = from.x + (to.x - from.x) * done;
    cam.y = from.y + (to.y - from.y) * done;
    requestPaint();
    requestAnimationFrame(step);
  };
  requestAnimationFrame(step);
}

function zoomAt([sx, sy], factor) {
  flight += 1;
  const [x, y] = toWorld([sx, sy]);
  cam.scale = Math.min(Math.max(cam.scale * factor, fitScale * 1e-2), fitScale * 1e6);
  cam.x = x - (sx - stage.clientWidth / 2) / cam.scale;
  cam.y = y + (sy - stage.clientHeight / 2) / cam.scale;
  cameraChanged();
}

let settleTimer;
function cameraChanged() {
  requestPaint();
  clearTimeout(settleTimer);
  settleTimer = setTimeout(refresh, SETTLE_MS);
  // A gesture that runs past the overscan gets new geometry before it ends.
  if (!request && !frameCoversView()) refresh();
}

function frameCoversView() {
  if (!frame) return false;
  const covers = (axis, size, frameSize) =>
    Math.abs(cam[axis] - frame[axis]) + size / 2 / cam.scale <= (frameSize * OVERSCAN) / 2 / frame.scale;
  return covers("x", stage.clientWidth, frame.width) && covers("y", stage.clientHeight, frame.height);
}

let paintQueued = false;
function requestPaint() {
  if (paintQueued) return;
  paintQueued = true;
  requestAnimationFrame(() => {
    paintQueued = false;
    placeCanvas();
    paintOverlay();
  });
}

/** Move the drawn bitmap to where the current camera sees it. */
function placeCanvas() {
  if (!frame) return;
  const left = frame.x - (frame.width * OVERSCAN) / 2 / frame.scale;
  const top = frame.y + (frame.height * OVERSCAN) / 2 / frame.scale;
  const [x, y] = toScreen([left, top]);
  canvas.style.transform = `translate3d(${x}px, ${y}px, 0) scale(${cam.scale / frame.scale})`;
}

// ── Canvas ──────────────────────────────────────────────────────────────────

let request = null;
async function refresh() {
  clearTimeout(settleTimer);
  request?.abort();
  const controller = new AbortController();
  request = controller;
  const next = { ...cam, width: stage.clientWidth, height: stage.clientHeight };
  const dpr = window.devicePixelRatio;
  const [halfW, halfH] = [next.width / 2 / next.scale, next.height / 2 / next.scale];
  const params = visibilityParams({
    min_x: next.x - halfW,
    min_y: next.y - halfH,
    max_x: next.x + halfW,
    max_y: next.y + halfH,
    px_w: Math.ceil(next.width * OVERSCAN * dpr),
    px_h: Math.ceil(next.height * OVERSCAN * dpr),
  });
  try {
    const res = await api(`/api/viewport?${params}`, { signal: controller.signal });
    const cadv = parseCadv(await res.arrayBuffer());
    if (request !== controller) return;
    draw(cadv, next, dpr);
    frame = next;
    placeCanvas();
  } catch (e) {
    if (e.name !== "AbortError") toast(e.message);
  } finally {
    if (request === controller) request = null;
  }
}

function draw(cadv, view, dpr) {
  const width = Math.ceil(view.width * OVERSCAN * dpr);
  const height = Math.ceil(view.height * OVERSCAN * dpr);
  canvas.width = width;
  canvas.height = height;
  canvas.style.width = `${width / dpr}px`;
  canvas.style.height = `${height / dpr}px`;
  const ctx = canvas.getContext("2d");
  // Payload coordinates start at the lower left corner of the view without its overscan.
  const k = view.scale * dpr;
  const left = (view.width * (OVERSCAN - 1) * dpr) / 2;
  const bottom = (view.height * (OVERSCAN + 1) * dpr) / 2;
  const colors = cadv.styles.map(cssColor);

  for (const { styleId, loops } of cadv.fills) {
    const path = new Path2D();
    for (const loop of loops) {
      path.moveTo(left + loop[0] * k, bottom - loop[1] * k);
      for (let i = 2; i < loop.length; i += 2) path.lineTo(left + loop[i] * k, bottom - loop[i + 1] * k);
      path.closePath();
    }
    ctx.fillStyle = colors[styleId];
    ctx.fill(path, "evenodd");
  }

  const { segF32: xy, segU32: ids } = cadv;
  ctx.lineJoin = "round";
  for (let at = 0; at < ids.length; ) {
    const id = ids[at + 4];
    const style = cadv.styles[id];
    const dashed = style.dash > 0;
    ctx.strokeStyle = colors[id];
    ctx.lineWidth = style.widthPx * dpr;
    ctx.lineCap = dashed ? "butt" : "round";
    ctx.setLineDash(DASHES[style.dash].map((d) => d * ctx.lineWidth));
    ctx.beginPath();
    let [endX, endY] = [NaN, NaN];
    for (; at < ids.length && ids[at + 4] === id; at += 5) {
      let x0 = left + xy[at] * k;
      let y0 = bottom - xy[at + 1] * k;
      let x1 = left + xy[at + 2] * k;
      let y1 = bottom - xy[at + 3] * k;
      if (dashed) {
        // Zoomed in, a grid line would otherwise cost millions of dashes off screen.
        const inside = clipSegment(x0, y0, x1, y1, width, height);
        if (!inside) continue;
        [x0, y0, x1, y1] = inside;
      }
      // Joined segments stay one line, which keeps dashes running along flattened curves.
      if (x0 !== endX || y0 !== endY) ctx.moveTo(x0, y0);
      ctx.lineTo(x1, y1);
      [endX, endY] = [x1, y1];
    }
    ctx.stroke();
  }

  for (const text of cadv.texts) {
    const size = text.height * k;
    const lines = text.text.split("\n");
    const below = (lines.length - 1) * LINE_PITCH;
    const first = [0, below + DESCENDER, (below - 1) / 2, -1][text.vAlign];
    const [cos, sin] = [Math.cos(text.rot), Math.sin(text.rot)];
    ctx.setTransform(cos, -sin, sin, cos, left + text.x * k, bottom - text.y * k);
    ctx.font = `${size / CAP_HEIGHT_EM}px ${FONT}`;
    ctx.textAlign = ["left", "center", "right"][text.hAlign];
    ctx.fillStyle = colors[text.styleId];
    lines.forEach((line, i) => ctx.fillText(line, 0, (i * LINE_PITCH - first) * size));
  }
}

/** Black linework is lifted off the dark background, as in RenderTheme::Dark. */
function cssColor({ r, g, b, a }) {
  if (Math.max(r, g, b) < 64) [r, g, b] = [0xd1, 0xd5, 0xdb];
  return `rgb(${r} ${g} ${b} / ${a / 255})`;
}

// ── SVG overlay ─────────────────────────────────────────────────────────────

function paintOverlay() {
  const nodes = [];
  const path = (points) => points.map((p) => toScreen(p).join(",")).join(" ");
  const rect = (box, name) => {
    const [x, y] = toScreen([box.min_x, box.max_y]);
    const [width, height] = [(box.max_x - box.min_x) * cam.scale, (box.max_y - box.min_y) * cam.scale];
    nodes.push(svg("rect", { x: x - 3, y: y - 3, width: width + 6, height: height + 6, class: name }));
  };

  if (mode === "diff" && cluster >= 0) rect(info.clusters[cluster], "cluster");
  if (picked) rect(picked.bbox, "pick");

  for (const defect of markup.file.defects) {
    const isSelected = defect.id === selectedId;
    const group = svg("g", { class: isSelected ? "is-selected" : "" });
    const [x, y] = toScreen(defect.points[0]);
    if (defect.geometry === "point") {
      group.append(svg("circle", { cx: x, cy: y, r: 8, class: "defect point", "data-id": defect.id }));
    } else {
      const tag = defect.geometry === "polygon" ? "polygon" : "polyline";
      const points = path(defect.points);
      group.append(
        svg(tag, { points, class: "casing", "data-id": defect.id }),
        svg(tag, { points, class: `defect ${defect.geometry}`, "data-id": defect.id }),
      );
    }
    group.append(svg("text", { x: x + 8, y: y - 12, class: "badge", "data-id": defect.id }, defect.code));
    if (isSelected) {
      defect.points.forEach((p, i) => {
        const [cx, cy] = toScreen(p);
        group.append(svg("circle", { cx, cy, r: 6, class: "vertex", "data-vertex": i }));
      });
    }
    nodes.push(group);
  }

  if (draft.length) {
    const tag = tool === "polygon" ? "polygon" : "polyline";
    nodes.push(svg(tag, { points: path(hover ? [...draft, hover] : draft), class: "draft" }));
  }
  if (ruler.length) {
    const [a, b] = [ruler[0], ruler[1] ?? hover ?? ruler[0]];
    const [[ax, ay], [bx, by]] = [toScreen(a), toScreen(b)];
    nodes.push(
      svg("polyline", { points: path([a, b]), class: "ruler" }),
      svg("circle", { cx: ax, cy: ay, r: 3, class: "ruler" }),
      svg("circle", { cx: bx, cy: by, r: 3, class: "ruler" }),
      svg("text", { x: (ax + bx) / 2 + 8, y: (ay + by) / 2 - 8, class: "ruler-label" }, lengthLabel(pathLength([a, b]))),
    );
  }
  overlay.replaceChildren(...nodes);
}

function pathLength(points) {
  return points.slice(1).reduce((sum, p, i) => sum + Math.hypot(p[0] - points[i][0], p[1] - points[i][1]), 0);
}

function polygonArea(points) {
  const [ox, oy] = points[0];
  let twice = 0;
  points.forEach(([x, y], i) => {
    const [nx, ny] = points[(i + 1) % points.length];
    twice += (x - ox) * (ny - oy) - (nx - ox) * (y - oy);
  });
  return Math.abs(twice) / 2;
}

function lengthLabel(length) {
  const native = `${num(length)} ${info.unit}`;
  return info.unit === "m" ? native : `${native} (${num(length * info.unit_to_m)} m)`;
}

// ── Pointer and keyboard ────────────────────────────────────────────────────

const pointers = new Map();
/** The single-pointer gesture in progress: a pan, or moving a vertex of the selected defect. */
let drag = null;

const eventPoint = (e) => {
  const box = stage.getBoundingClientRect();
  return [e.clientX - box.left, e.clientY - box.top];
};

stage.addEventListener("pointerdown", (e) => {
  stage.setPointerCapture(e.pointerId);
  pointers.set(e.pointerId, eventPoint(e));
  if (pointers.size > 1) {
    drag = null;
    return;
  }
  const { vertex, id } = e.target.dataset;
  drag = { start: eventPoint(e), moved: false, vertex: tool === "select" ? vertex : undefined, id, button: e.button };
});

stage.addEventListener("pointermove", (e) => {
  const at = eventPoint(e);
  hover = toWorld(at);
  $("coords").textContent = `${num(hover[0])}, ${num(hover[1])} ${info?.unit ?? ""}`;
  const last = pointers.get(e.pointerId);
  if (!last) {
    if (draft.length || ruler.length === 1) requestPaint();
    return;
  }
  const other = [...pointers].find(([id]) => id !== e.pointerId)?.[1];
  if (other) {
    const spread = (p) => Math.hypot(p[0] - other[0], p[1] - other[1]);
    pointers.set(e.pointerId, at);
    pan((at[0] - last[0]) / 2, (at[1] - last[1]) / 2);
    zoomAt([(at[0] + other[0]) / 2, (at[1] + other[1]) / 2], Math.max(spread(at), 1) / Math.max(spread(last), 1));
    return;
  }
  if (!drag) return;
  if (!drag.moved && Math.hypot(at[0] - drag.start[0], at[1] - drag.start[1]) < CLICK_SLOP_PX) return;
  drag.moved = true;
  pointers.set(e.pointerId, at);
  if (drag.vertex === undefined) {
    pan(at[0] - last[0], at[1] - last[1]);
  } else {
    const defect = selectedDefect();
    defect.points[drag.vertex] = hover;
    measure(defect);
    edited(defect);
    requestPaint();
  }
});

function pan(dx, dy) {
  flight += 1;
  cam.x -= dx / cam.scale;
  cam.y += dy / cam.scale;
  cameraChanged();
}

function endPointer(e) {
  pointers.delete(e.pointerId);
  const ended = drag;
  drag = null;
  if (!ended || e.type === "pointercancel") return;
  if (ended.moved) {
    if (ended.vertex !== undefined) renderInspector();
  } else if (ended.button === 0) {
    click(toWorld(ended.start), ended.id);
  }
}
stage.addEventListener("pointerup", endPointer);
stage.addEventListener("pointercancel", endPointer);

stage.addEventListener("wheel", (e) => {
  e.preventDefault();
  const pixels = e.deltaMode === WheelEvent.DOM_DELTA_LINE ? e.deltaY * 33 : e.deltaY;
  // Trackpad pinches arrive as small ctrl+wheel steps.
  zoomAt(eventPoint(e), Math.exp(-pixels * (e.ctrlKey ? 0.01 : 0.0015)));
}, { passive: false });

stage.addEventListener("dblclick", () => {
  if (!draft.length) return;
  // The second click of the pair repeated the last point.
  draft.pop();
  finishDraft();
});

function click(at, defectId) {
  if (tool === "select") {
    if (defectId) selectDefect(defectId);
    else run(() => pickAt(at));
  } else if (tool === "measure") {
    ruler = ruler.length === 1 ? [ruler[0], at] : [at];
  } else if (tool !== "pan") {
    draft.push(at);
    if (tool === "point") finishDraft();
  }
  $("finish").hidden = !draft.length;
  requestPaint();
}

async function pickAt([x, y]) {
  const res = await api(`/api/pick?${visibilityParams({ x, y, tol: PICK_TOL_PX / cam.scale })}`);
  picked = (await res.json()).hit;
  selectedId = null;
  renderInspector();
  requestPaint();
}

function chevronIcon() {
  const icon = svg("svg", { viewBox: "0 0 16 16", class: "chevron", "aria-hidden": "true" });
  icon.append(svg("path", { d: "M6 3.5 10.5 8 6 12.5" }));
  return icon;
}

function setTool(next) {
  tool = next;
  stage.dataset.tool = next;
  draft = [];
  ruler = [];
  $("finish").hidden = true;
  $("kind").hidden = !["line", "polygon", "point"].includes(next);
  for (const button of document.querySelectorAll("[data-tool]")) {
    if (button !== stage) button.setAttribute("aria-pressed", button.dataset.tool === next);
  }
  requestPaint();
}

document.addEventListener("keydown", (e) => {
  if (e.target.closest("input, select, textarea")) return;
  if (e.key === "Enter" && draft.length && !e.target.closest("button")) finishDraft();
  if (e.key === "Delete" && selectedId) deleteSelected();
  if (e.key === "Escape") {
    if (draft.length || ruler.length) setTool(tool);
    else selectDefect(null);
  }
});

// ── Defects ─────────────────────────────────────────────────────────────────

const selectedDefect = () => markup.file.defects.find((d) => d.id === selectedId);

function selectDefect(id) {
  selectedId = id;
  picked = null;
  renderInspector();
  requestPaint();
}

function edited(defect) {
  if (defect) defect.updated_at = new Date().toISOString();
  edits += 1;
  updateSaveButton();
}

function updateSaveButton() {
  $("save").disabled = edits === savedEdits;
}

/** Fill in the quantity that the drawn shape determines. */
function measure(defect) {
  const toM = info.unit_to_m;
  const round = (v) => Math.round(v * 1000) / 1000;
  if (defect.geometry === "line") defect.length_m = round(pathLength(defect.points) * toM);
  if (defect.geometry === "polygon") defect.area_m2 = round(polygonArea(defect.points) * toM * toM);
}

function finishDraft() {
  if (draft.length < MIN_POINTS[tool]) {
    toast(`점을 ${MIN_POINTS[tool]}개 이상 찍으세요`);
    return;
  }
  const { defects } = markup.file;
  const kind = $("kind").value;
  const numbers = defects.map((d) => Number(d.code.match(/(\d+)$/)?.[1] ?? 0));
  const defect = {
    id: `def_${crypto.randomUUID().slice(0, 8)}`,
    code: `${kind}-${String(Math.max(0, ...numbers) + 1).padStart(2, "0")}`,
    kind,
    geometry: tool,
    points: draft,
    width_mm: null,
    length_m: null,
    area_m2: null,
    count_ea: tool === "point" ? 1 : null,
    member: "",
    memo: "",
    photo_path: null,
    inspector: defects.at(-1)?.inspector ?? "",
    updated_at: "",
  };
  measure(defect);
  defects.push(defect);
  edited(defect);
  setTool("select");
  selectDefect(defect.id);
}

function deleteSelected() {
  markup.file.defects = markup.file.defects.filter((d) => d.id !== selectedId);
  edited();
  selectDefect(null);
}

async function loadMarkup() {
  markup = await (await api("/api/markup")).json();
  savedEdits = edits;
  $("conflict").hidden = true;
  updateSaveButton();
  selectDefect(selectedDefect() ? selectedId : null);
}

/** Resolves to whether the defects on screen are now on disk. */
async function save() {
  const saving = edits;
  const condition = markup.etag ? { "If-Match": `"${markup.etag}"` } : { "If-None-Match": "*" };
  $("save").disabled = true;
  try {
    const res = await api("/api/markup", {
      method: "PUT",
      headers: { "Content-Type": "application/json", ...condition },
      body: JSON.stringify(markup.file),
    });
    markup.etag = (await res.json()).etag;
    savedEdits = saving;
    toast("저장했습니다");
    return true;
  } catch (e) {
    if (e.status !== 412) throw e;
    $("conflict").hidden = false;
    return false;
  } finally {
    updateSaveButton();
  }
}

async function uploadPhoto(defect, photo) {
  const form = new FormData();
  form.append("defect_id", defect.id);
  form.append("file", photo);
  const res = await api("/api/photos", { method: "POST", body: form });
  defect.photo_path = (await res.json()).photo_path;
  edited(defect);
  if (defect.id === selectedId) renderInspector();
}

async function exportReport(format) {
  // Reports are made from the saved file.
  if (edits !== savedEdits && !(await save())) return;
  const res = await api(`/api/report?format=${format}`, { method: "POST" });
  const url = URL.createObjectURL(await res.blob());
  const stem = info.file.replace(/\.[^.]+$/, "");
  el("a", { href: url, download: `${stem}-report.${format}` }).click();
  setTimeout(() => URL.revokeObjectURL(url), 60_000);
}

// ── Inspector ───────────────────────────────────────────────────────────────

function renderInspector() {
  const defect = selectedDefect();
  const content = defect ? defectEditor(defect) : picked ? pickDetails(picked) : defectList();
  $("inspector").replaceChildren(...content);
}

function defectList() {
  const { defects } = markup.file;
  if (!defects.length) {
    return [
      el("h2", { textContent: "속성" }),
      el("p", { className: "hint", textContent: "도형을 선택해 속성을 확인하세요." }),
    ];
  }
  const item = (d) => el("li", {}, el("button", {
    onclick: () => {
      flight += 1;
      [cam.x, cam.y] = d.points[0];
      cameraChanged();
      selectDefect(d.id);
    },
  }, el("span", { textContent: `${d.code} ${KINDS[d.kind]}${d.member ? ` · ${d.member}` : ""}` }), chevronIcon()));
  return [
    el("h2", { textContent: `결함 ${defects.length}건` }),
    el("ul", { className: "defect-list" }, ...defects.map(item)),
  ];
}

const DIFF_LABELS = {
  unchanged: "변경 없음", added: "추가", removed: "삭제", modified: "수정", layer_changed: "레이어 변경",
};

function pickDetails(hit) {
  const { min_x, min_y, max_x, max_y } = hit.bbox;
  const entries = [
    ["종류", hit.type],
    ["레이어", hit.layer],
    ["핸들", hit.handle],
    ["크기", `${num(max_x - min_x)} × ${num(max_y - min_y)} ${info.unit}`],
    ["위치", `${num(min_x)}, ${num(min_y)}`],
  ];
  if (hit.text !== undefined) entries.push(["내용", hit.text]);
  if (hit.diff_status) entries.push(["변경", DIFF_LABELS[hit.diff_status]]);
  return [el("h2", { textContent: "도형" }), rows(entries)];
}

function defectEditor(defect) {
  const field = (label, input) => el("label", { className: "field" }, el("span", { textContent: label }), input);
  const bind = (input, key, read) => {
    input.value = defect[key] ?? "";
    input.addEventListener("input", () => {
      defect[key] = read(input.value);
      edited(defect);
      requestPaint();
    });
    return input;
  };
  const text = (label, key) => field(label, bind(el("input"), key, String));
  const number = (label, key, step = "any") =>
    field(label, bind(el("input", { type: "number", min: 0, step }), key, (v) => (v === "" ? null : Number(v))));
  const kinds = Object.entries(KINDS).map(([kind, name]) => el("option", { value: kind, textContent: `${kind} ${name}` }));
  const photo = el("input", { type: "file", accept: "image/jpeg,image/png" });
  photo.addEventListener("change", () => {
    if (photo.files[0]) run(() => uploadPhoto(defect, photo.files[0]));
  });

  const nodes = [
    el("h2", {}, "결함", el("span", { className: "actions" },
      el("button", { textContent: "목록", onclick: () => selectDefect(null) }))),
    el("div", { className: "pair" },
      text("번호", "code"),
      field("종류", bind(el("select", {}, ...kinds), "kind", String))),
    text("부재", "member"),
    el("div", { className: "pair" },
      number("폭 (mm)", "width_mm"),
      number("길이 (m)", "length_m"),
      number("면적 (㎡)", "area_m2"),
      number("개수 (EA)", "count_ea", 1)),
    field("메모", bind(el("textarea", { rows: 3 }), "memo", String)),
    text("점검자", "inspector"),
  ];
  if (defect.photo_path) {
    const image = el("img", { className: "photo", alt: "현장 사진" });
    nodes.push(image);
    run(() => showPhoto(image, defect.photo_path));
  }
  nodes.push(
    field(defect.photo_path ? "사진 교체" : "현장 사진", photo),
    el("button", { className: "danger", textContent: "결함 삭제", onclick: deleteSelected }),
  );
  return nodes;
}

/** Images need the Authorization header too, so they are fetched rather than linked. */
async function showPhoto(image, photoPath) {
  const name = encodeURIComponent(photoPath.split("/").at(-1));
  const url = URL.createObjectURL(await (await api(`/api/photos/${name}`)).blob());
  image.onload = () => URL.revokeObjectURL(url);
  image.src = url;
}

// ── Layers, takeoff, Diff ───────────────────────────────────────────────────

function visibilityChanged() {
  picked = null;
  if (!selectedId) renderInspector();
  requestPaint();
  refresh();
}

function renderLayers() {
  $("layers").replaceChildren(...layers.map((layer) => {
    const box = el("input", { type: "checkbox", checked: layer.on });
    box.addEventListener("change", () => {
      layer.on = box.checked;
      setIsolated(null);
      visibilityChanged();
    });
    const dot = el("span", { className: "dot" });
    dot.style.background = layer.color;
    return el("li", {}, el("label", { title: layer.name }, box, dot,
      el("span", { className: "name", textContent: layer.name })));
  }));
}

function setAllLayers(on) {
  for (const layer of layers) layer.on = on;
  setIsolated(null);
  renderLayers();
  visibilityChanged();
}

function setIsolated(next) {
  isolated = next;
  for (const row of document.querySelectorAll("#takeoff .layer-row")) {
    const button = row.querySelector("button");
    const active = button?.textContent === isolated?.name;
    row.classList.toggle("is-isolated", active);
    if (button) button.setAttribute("aria-pressed", active);
  }
}

/** Show only the layer `name`, or go back to the earlier visibility when it already is alone. */
function toggleIsolation(name) {
  const saved = isolated?.saved ?? new Map(layers.map((l) => [l.name, l.on]));
  const restore = isolated?.name === name;
  for (const layer of layers) layer.on = restore ? saved.get(layer.name) : layer.name === name;
  setIsolated(restore ? null : { name, saved });
  renderLayers();
  visibilityChanged();
}

function renderTakeoff() {
  const { layers: quantities, blocks } = info.takeoff;
  const toM = info.unit_to_m;
  const metric = (value) => value === 0
    ? el("td", { className: "num zero", textContent: "–" })
    : el("td", { className: "num", textContent: value.toLocaleString("ko-KR", { minimumFractionDigits: 2, maximumFractionDigits: 2 }) });
  const count = (value) => el("td", { className: "num", textContent: num(value, 0) });
  const head = el("tr", {}, el("th", { textContent: "레이어" }),
    el("th", { className: "num", textContent: "연장 (m)" }), el("th", { className: "num", textContent: "면적 (㎡)" }));
  const layerRow = (l) => el("tr", {
    className: "layer-row", title: "이 레이어만 보기 / 되돌리기", onclick: () => toggleIsolation(l.layer),
  }, el("td", {}, el("button", { textContent: l.layer })),
  metric(l.total_length * toM), metric(l.total_area * toM * toM));
  const blockRow = (b) => el("tr", {}, el("td", { textContent: b.block_name }), count(b.count));
  $("takeoff").replaceChildren(
    el("table", {}, head, ...quantities.map(layerRow)),
    el("details", { hidden: !blocks.length }, el("summary", { textContent: "블록별 개수" }), el("table", {}, ...blocks.map(blockRow))),
  );
  setIsolated(null);
}

function renderChanges() {
  const { text_changes: changes, world_bbox: world } = info;
  const extent = Math.max(world.max_x - world.min_x, world.max_y - world.min_y);
  // At least 250 mm to each side.
  const half = Math.max(extent * 0.035, 0.25 / info.unit_to_m);
  const value = ({ old_text, new_text }) =>
    old_text === null ? `+${new_text}` : new_text === null ? `-${old_text}` : `${old_text} → ${new_text}`;
  const item = (c) => el("li", {}, el("button", {
    onclick: () => flyTo({ min_x: c.x - half, min_y: c.y - half, max_x: c.x + half, max_y: c.y + half }),
  }, el("span", { className: "body" },
    el("span", { className: "meta" },
      el("span", { className: `kind${c.kind === "DIM" ? " is-dim" : ""}`, textContent: c.kind }),
      el("span", { className: "layer", textContent: c.layer })),
    el("span", { className: "value", textContent: value(c) })),
  chevronIcon()));
  $("change-count").textContent = `${num(changes.length)}건`;
  $("change-list").replaceChildren(...changes.map(item));
  $("changes").hidden = false;
}

function setupDiff() {
  mode = "diff";
  if (info.text_changes.length) renderChanges();
  $("diff-group").hidden = false;
  const counts = ["added", "removed", "modified", "layer_changed"]
    .filter((status) => info.diff_summary[status] > 0)
    .map((status) =>
      el("span", { className: status, textContent: `${DIFF_LABELS[status]} ${num(info.diff_summary[status])}` }));
  if (!counts.length) counts.push(el("span", { className: "none", textContent: "변경 없음" }));
  $("diff-counts").replaceChildren(...counts);
  $("diff-toggle").addEventListener("click", () => {
    mode = mode === "diff" ? "normal" : "diff";
    $("diff-toggle").setAttribute("aria-pressed", mode === "diff");
    $("changes").hidden = mode !== "diff" || !info.text_changes.length;
    visibilityChanged();
  });
  const total = info.clusters.length;
  const jump = (step) => {
    cluster = cluster < 0 && step < 0 ? total - 1 : (cluster + step + total) % total;
    showClusterLabel();
    fitTo(info.clusters[cluster], 1.4);
  };
  const showClusterLabel = () => ($("cluster-label").textContent = `${cluster < 0 ? "–" : cluster + 1} / ${total}`);
  showClusterLabel();
  $("cluster-prev").disabled = $("cluster-next").disabled = total === 0;
  $("cluster-prev").addEventListener("click", () => jump(-1));
  $("cluster-next").addEventListener("click", () => jump(1));
}

// ── Start ───────────────────────────────────────────────────────────────────

async function start() {
  info = await (await api("/api/info")).json();
  document.title = info.file;
  $("file-name").textContent = info.file;
  $("file-meta").textContent = [
    info.old_file && `← ${info.old_file}`,
    `${info.unit}${info.unit_assumed ? " (가정)" : ""}`,
  ].filter(Boolean).join(" · ");

  const byName = new Map([...(info.diff_layers ?? []), ...info.layers].map((l) => [l.name, l]));
  for (const l of info.takeoff.layers) {
    if (!byName.has(l.layer)) {
      byName.set(l.layer, { name: l.layer, color: "#999999", visible: true });
    }
  }
  layers = [...byName.values()].map((l) => ({ ...l, on: l.visible }));
  layers.sort((a, b) => a.name.localeCompare(b.name, "ko", { numeric: true }));
  renderLayers();
  renderTakeoff();
  if (info.diff_mode) setupDiff();

  fitTo(info.world_bbox);
  fitScale = cam.scale;
  new ResizeObserver(cameraChanged).observe(stage);
  await loadMarkup();
}

$("kind").append(...Object.entries(KINDS).map(([kind, name]) => el("option", { value: kind, textContent: `${kind} ${name}` })));
$("tools").addEventListener("click", (e) => {
  if (e.target.dataset.tool) setTool(e.target.dataset.tool);
});
$("finish").addEventListener("click", finishDraft);
$("fit").addEventListener("click", () => fitTo(info.world_bbox));
$("save").addEventListener("click", () => run(save));
$("reload").addEventListener("click", () => run(loadMarkup));
$("layers-on").addEventListener("click", () => setAllLayers(true));
$("layers-off").addEventListener("click", () => setAllLayers(false));
for (const button of document.querySelectorAll("[data-export]")) {
  button.addEventListener("click", () => run(() => exportReport(button.dataset.export)));
}
window.addEventListener("beforeunload", (e) => {
  if (edits !== savedEdits) e.preventDefault();
});
setTool("select");
run(start);

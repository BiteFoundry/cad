import { drawCadv, parseCadv } from "./cadv.js";
import {
  adjustCadColor, buildMcpConnect, cloudPath, constrainPoint, fitCameraBox, formatMeasureArea, formatMeasureLength, gridStepForScale, normalizeRot, parseCadInput,
  rotatedWorldSize, snapToSegments, toScreenPoint, toWorldPoint,
} from "./geom2d.js";
import { applyI18n, diffLabel, getLang, KIND_CODES, kindLabel, lintMessage, lintTitle, locale, setLang, t } from "./i18n.js";
import { deleteStoredMarkup, loadStoredMarkup, saveStoredMarkup } from "./markup-store.js";
import { computeMeshMetrics, parseStl } from "./stl.js";
import { createTransport } from "./transport.js";
import { animateCamera3d, createViewer3d, resolveCamera3d } from "./viewer3d.js";

/** Must match OVERSCAN in src/serve.rs. */
const OVERSCAN = 1.3;
const SETTLE_MS = 120;
const FLY_MS = 300;
const CLICK_SLOP_PX = 4;
const PICK_TOL_PX = 6;
/** How near an end or a middle of linework takes a point, how much nearer a middle has to be than an end, and how near the first point closes a measured loop. */
const SNAP_PX = 10;
const SNAP_END_BIAS_PX = 2;
const QUARTER_TURN = Math.PI / 2;
const RAD = Math.PI / 180;
/** Capital height per em and descender depth in text heights, as in src/render.rs. */
const CAP_HEIGHT_EM = 0.72;
const DESCENDER = 0.35;
const LINE_PITCH = 5 / 3;
const FONT = '"Noto Sans KR", "Malgun Gothic", "Apple SD Gothic Neo", sans-serif';
/** Dash lengths in stroke widths per dash_kind, as in src/render.rs. */
const DASHES = [[], [6, 3], [8, 2.5, 1, 2.5], [14, 2.5, 3, 2.5], [3, 1.5], [0.5, 2]];
const MIN_POINTS = { point: 1, line: 2, polygon: 3 };
const DEFECT_TOOLS = ["line", "polygon", "point"];
const CAD_FILE = /\.(dwg|dxf)$/i;
/** What a drawing draws with and is sent beside it: plot style tables, SHX fonts, and the images it places. */
const SIDECAR_FILE = /\.(ctb|stb|shx|png|jpe?g)$/i;
/** The paper of a plot style preview, in either theme: see CADV_FLAG_PLOT_STYLE in src/render.rs. */
const PAPER = "#fbfbf8";
const MODEL_FILE = /\.(stl|step|stp|iges|igs)$/i;
/** The colour of a part that has none, as in viewer3d.js. */
const PART_COLOR = [0.72, 0.74, 0.78];
/** Where the notices of the STEP and IGES reader are served: see scripts/patch-occt-csp.mjs. */
const OCCT_NOTICE = "./vendor/occt-0.0.23-csp1/NOTICE.txt";
/** The `unit` of a `.cad-markup.json` by the unit of a drawing, as `info.unit` names it. */
const UNITS = { mm: "millimeters", cm: "centimeters", m: "meters", in: "inches", ft: "feet" };
/** The drawings that come with the page without a server, as `?sample=` names them. */
const SAMPLES = ["diff", "bridge", "folder", "sheets", "dwg", "step"];
/** Two middle clicks this close in time and place fit the drawing, as in AutoCAD. */
const MID_DOUBLE_MS = 350;
const MID_DOUBLE_PX = 6;
/** Rows of an attribute table or a search shown at once. */
const MAX_ROWS = 500;
/** Agent events kept for the status bar menu, and how long one marks the drawing and the status bar. */
const AGENT_LOG_MAX = 20;
const AGENT_FOCUS_MS = 3000;
const AGENT_PULSE_MS = 10000;
/** How long the agent's 3D camera takes to turn to where it was sent. */
const AGENT_ORBIT_MS = 450;
const DEFAULT_TITLE = "BiteFoundry CAD — Browser DWG, DXF, STL & STEP: View, Edit, Diff & AI-Draft";

const $ = (id) => document.getElementById(id);
const stage = $("stage");
const canvas = $("canvas");
const overlay = $("overlay");
const crosshair = $("crosshair");
const classic = () => document.documentElement.dataset.workspace === "classic";
const grid = $("grid");

/** What the server has open: `{ tabs, folder }` of /api/workspace, with its `plot_styles` and `shx_fonts` when it has any. */
let workspace = { tabs: [], folder: null };
/** The plot style the drawings are drawn and exported with: "" for their own colours, `monochrome`, `grayscale`, or a `.ctb` table of the workspace. */
let plotStyle = "";
/** State of each tab that was shown, by tab id. See createTabState. */
const tabsMap = new Map();
let activeTabId = null;
/** True while the AutoCAD-style Start tab is displayed in the canvas area. */
let showingStart = true;
const activeDrawing = () => tabsMap.get(activeTabId) ?? null;
const hasMesh = (tab) => Boolean(tab?.info.mesh3d || tab?.model3d);
// Only the visible stage gets commands, shortcuts and pointer events.
const cur = () => activeDrawing()?.viewMode === "3d" ? null : activeDrawing();
/** The 3D models open in the page, by tab id. The server never hears of them: see open3dFiles. */
const tabs3d = new Map();
const modelFor = (id) => tabs3d.get(id) ?? tabsMap.get(id)?.model3d ?? null;
const visibleModel = (id) => tabsMap.get(id)?.viewMode === "2d" ? null : modelFor(id);
const cur3d = () => visibleModel(activeTabId);
const activeDoc = () => cur() ?? cur3d();
const allTabs = () => [
  ...workspace.tabs.map((tab) => ({ ...tab, kind: "2d" })),
  ...[...tabs3d.values()].map(({ id, file, format }) => ({ id, file, kind: "3d", format })),
];
/** Camera and stage size the canvas was drawn for, and the last decoded viewport for instant theme redraw. */
let frame = null;
let lastCadv = null;
/** The measured chain of world points: open until `finished`, and a loop once `closed`. */
const newRuler = (points = []) => ({ points, closed: false, finished: false });
let ruler = newRuler();
let draft = [];
let hover = null;
/** The end or middle of linework that the pointer is on, as resolvePoint gives it, or null. */
let snap = null;
let gridOn = true;
try {
  gridOn = localStorage.getItem("cad-grid") !== "off";
} catch {
  // Private browsing or blocked storage.
}
/** Where and when the middle button last clicked. */
let lastMidClick = null;
/** The drafting command under way in CAD mode as `{ alias, pts, vals, selecting }`, or null: the points given, and the values typed and entities picked for its other steps. See CAD. */
let cadCmd = null;
/** What /api/snap last answered, `{ x, y, kind }` or null, and the pointer place it is asked for next while a request is out. */
let cadSnap = null;
let snapBusy = false;
let snapNext = null;
/** F3 object snap, F8 Ortho, and the F10 polar tracking step in degrees (0 is off) of CAD mode. */
let osnapOn = true;
let orthoOn = false;
let polarStep = 0;

const viewer3d = createViewer3d({
  canvas: $("canvas3d"),
  overlay: $("overlay3d"),
  onSelectPart: () => renderInspector(),
  onMeasureChange: (measured) => {
    cur3d().measured = measured;
    show3dCoords(null);
  },
  onHoverInfo: (under) => show3dCoords(under),
  onContextError: () => toast(t("noWebgl")),
});
viewer3d.setGrid(gridOn);

// ── Server ──────────────────────────────────────────────────────────────────

/** `cad serve` over HTTP, or the same engine in a Worker of this page: see transport.js. */
const transport = createTransport({ onWarmup: showWarmup, onCrash: (message) => toast(message) });
document.body.classList.toggle("is-wasm", transport.mode === "wasm");
const api = (path, options) => transport.request(path, options);

const apiJson = async (path, options) => (await api(path, options)).json();
const tabQuery = (tab) => `tab=${encodeURIComponent(tab.id)}`;
/** Query of /api/attrs, /api/grep and /api/export: a folder is read without a tab. */
const scopeQuery = (scope, tab) => (scope === "folder" ? "scope=folder" : `scope=tab&${tabQuery(tab)}`);

/** Non-identifying funnel analytics for hosted WASM deployment only (never in `cad serve`). */
const ANALYTICS_CTX = (() => {
  try {
    const params = new URLSearchParams(location.search);
    const explicitRef = (params.get("ref") || params.get("utm_source") || "").trim();
    const campaign = (params.get("utm_campaign") || params.get("utm_medium") || "").trim();
    let ref = explicitRef;
    if (!ref && document.referrer) {
      try {
        const host = new URL(document.referrer).hostname.toLowerCase().replace(/^www\./, "");
        if (host && host !== "bitefoundry.dev" && !host.endsWith(".bitefoundry.dev")) ref = host;
      } catch {
        // Ignore malformed referrer.
      }
    }
    return { ref: ref.slice(0, 64), campaign: campaign.slice(0, 64) };
  } catch {
    return { ref: "", campaign: "" };
  }
})();

function track(event, target) {
  if (
    transport.mode !== "wasm"
    || navigator.webdriver
    || !/^https?:$/.test(location.protocol)
    || /^(localhost|127\.0\.0\.1)$/.test(location.hostname)
  ) return;
  try {
    const body = JSON.stringify({
      e: event,
      a: "cad",
      t: target,
      r: ANALYTICS_CTX.ref,
      c: ANALYTICS_CTX.campaign,
    });
    if (navigator.sendBeacon?.("/api/e", new Blob([body], { type: "application/json" }))) return;
    fetch("/api/e", {
      method: "POST",
      headers: { "content-type": "application/json" },
      body,
      keepalive: true,
    }).catch(() => {});
  } catch {
    // Telemetry errors never disturb CAD work.
  }
}

let toastTimer;
let warmupShown = false;
function toast(message) {
  warmupShown = false;
  $("toast").textContent = message;
  $("toast").hidden = false;
  clearTimeout(toastTimer);
  toastTimer = setTimeout(() => ($("toast").hidden = true), 5000);
}

/** Shown for as long as a request waits for the engine of the page to start. */
function showWarmup(busy, key = "warming") {
  if (busy) {
    clearTimeout(toastTimer);
    $("toast").textContent = t(key);
    $("toast").hidden = false;
    warmupShown = key;
  } else if (warmupShown) {
    $("toast").hidden = true;
    warmupShown = false;
  }
}

/** Run an async action from an event, showing its error. */
function run(action) {
  action().catch((e) => toast(e.message));
}

/** The visibility filter sent with both /api/viewport and /api/pick. */
function visibilityParams(tab, values) {
  // A layout is always seen as drawn: the diff is of Model Space.
  const paper = tab.layout !== "Model";
  const params = new URLSearchParams({ ...values, mode: paper ? "normal" : tab.mode, tab: tab.id });
  if (paper) params.set("layout", tab.layout);
  if (tab.layers.some((l) => l.on !== l.visible)) {
    params.set("layers", tab.layers.filter((l) => l.on).map((l) => l.name).join(","));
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
  return value.toLocaleString(locale(), { maximumFractionDigits: digits });
}

function rows(entries) {
  const row = ([name, value]) => el("tr", {}, el("th", { textContent: name }), el("td", { textContent: value }));
  return el("table", {}, ...entries.map(row));
}

// ── Camera ──────────────────────────────────────────────────────────────────

function toScreen(point) {
  return toScreenPoint(point, cur().cam, stage.clientWidth, stage.clientHeight);
}
function toWorld(point) {
  return toWorldPoint(point, cur().cam, stage.clientWidth, stage.clientHeight);
}

/** The camera that shows `box`, turned by `rot`. */
function fitCam(box, margin = 1.08, rot = 0) {
  return fitCameraBox(box, stage.clientWidth, stage.clientHeight, margin, rot);
}

function fitTo(tab, box, margin) {
  if (!cur()) return;
  flight += 1;
  Object.assign(tab.cam, fitCam(box, margin, tab.cam.rot));
  cameraChanged();
}

/** Turn the view about the stage center, clockwise on screen. */
function rotateBy(delta) {
  const { cam } = cur();
  flight += 1;
  cam.rot = normalizeRot(cam.rot + delta);
  cameraChanged();
}

let flight = 0;
/** Fit `box` with a short animation, which the next camera move by hand ends. */
function flyTo(tab, box) {
  const { cam } = tab;
  const from = { ...cam };
  fitTo(tab, box);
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
  const { cam, fitScale } = cur();
  flight += 1;
  const [x, y] = toWorld([sx, sy]);
  cam.scale = Math.min(Math.max(cam.scale * factor, fitScale * 1e-2), fitScale * 1e6);
  // The world point under the pointer stays there.
  const [nowX, nowY] = toWorld([sx, sy]);
  cam.x += x - nowX;
  cam.y += y - nowY;
  cameraChanged();
}

let settleTimer;
function cameraChanged() {
  const tab = cur();
  if (!tab) return;
  syncPointer(tab);
  requestPaint();
  clearTimeout(settleTimer);
  settleTimer = setTimeout(() => refresh(tab), SETTLE_MS);
  // A gesture that runs past the overscan gets new geometry before it ends.
  if (!request && !frameCoversView()) refresh(tab);
}

function frameCoversView() {
  if (!frame) return false;
  const [width, height] = [stage.clientWidth, stage.clientHeight];
  const [halfW, halfH] = [(frame.width * OVERSCAN) / 2 / frame.scale, (frame.height * OVERSCAN) / 2 / frame.scale];
  // The drawn bitmap is upright in the world, so a turned view is inside it when its corners are.
  return [[0, 0], [width, 0], [width, height], [0, height]].every((corner) => {
    const [x, y] = toWorld(corner);
    return Math.abs(x - frame.x) <= halfW && Math.abs(y - frame.y) <= halfH;
  });
}

let paintQueued = false;
function requestPaint() {
  if (paintQueued) return;
  paintQueued = true;
  requestAnimationFrame(() => {
    paintQueued = false;
    if (!cur()) return;
    placeCanvas();
    paintGrid();
    paintOverlay();
  });
}

/** Move the drawn bitmap to where the current camera sees it. */
function placeCanvas() {
  if (!frame) return;
  const { cam } = cur();
  const left = frame.x - (frame.width * OVERSCAN) / 2 / frame.scale;
  const top = frame.y + (frame.height * OVERSCAN) / 2 / frame.scale;
  const [x, y] = toScreen([left, top]);
  canvas.style.transform = `translate3d(${x}px, ${y}px, 0) rotate(${cam.rot}rad) scale(${cam.scale / frame.scale})`;
}

function setText(id, text) {
  if ($(id).textContent !== text) $(id).textContent = text;
}

/** Draw the grid behind the drawing on whole device pixels, and say in the status bar how wide it is and how far the view is turned. */
function paintGrid() {
  const tab = cur();
  const { cam } = tab;
  $("rot-pill").hidden = cam.rot === 0;
  setText("rot-label", `${num((cam.rot * 180) / Math.PI, 1)}°`);
  $("compass-dial").style.transform = `rotate(${cam.rot}rad)`;
  $("compass").classList.toggle("is-turned", cam.rot !== 0);
  const dpr = window.devicePixelRatio;
  const [width, height] = [Math.round(stage.clientWidth * dpr), Math.round(stage.clientHeight * dpr)];
  if (grid.width !== width || grid.height !== height) [grid.width, grid.height] = [width, height];
  const ctx = grid.getContext("2d");
  ctx.clearRect(0, 0, width, height);
  if (!gridOn) return;
  const step = gridStepForScale(cam.scale);
  setText("grid-step", `${num(step, 9)} ${tab.info.unit}`);
  const corners = [[0, 0], [stage.clientWidth, 0], [stage.clientWidth, stage.clientHeight], [0, stage.clientHeight]].map(toWorld);
  const [xs, ys] = [corners.map((p) => p[0]), corners.map((p) => p[1])];
  const [minX, maxX, minY, maxY] = [Math.min(...xs), Math.max(...xs), Math.min(...ys), Math.max(...ys)];
  ctx.lineWidth = Math.max(1, Math.floor(dpr));
  const px = (v) => Math.round(v * dpr) + (ctx.lineWidth % 2) / 2;
  // Minor lines, every fifth one, and the two through the origin of the drawing.
  const paths = [new Path2D(), new Path2D(), new Path2D()];
  const line = (i, from, to) => {
    const [[x0, y0], [x1, y1]] = [toScreen(from), toScreen(to)];
    const path = paths[i === 0 ? 2 : i % 5 === 0 ? 1 : 0];
    path.moveTo(px(x0), px(y0));
    path.lineTo(px(x1), px(y1));
  };
  for (let i = Math.ceil(minX / step); i <= maxX / step; i++) line(i, [i * step, minY], [i * step, maxY]);
  for (let i = Math.ceil(minY / step); i <= maxY / step; i++) line(i, [minX, i * step], [maxX, i * step]);
  const light = document.documentElement.dataset.theme === "light";
  paths.forEach((path, i) => {
    ctx.strokeStyle = light ? `rgb(27 41 59 / ${[0.045, 0.095, 0.17][i]})` : `rgb(148 176 218 / ${[0.05, 0.10, 0.18][i]})`;
    ctx.stroke(path);
  });
}

// ── Canvas ──────────────────────────────────────────────────────────────────

let request = null;
async function refresh(tab) {
  if (!cur() || tab !== cur()) return;
  clearTimeout(settleTimer);
  request?.abort();
  const controller = new AbortController();
  request = controller;
  // The bitmap stays upright in the world and is turned on the page, so it covers the box around the turned stage.
  const [width, height] = rotatedWorldSize(stage.clientWidth, stage.clientHeight, tab.cam.rot);
  const next = { ...tab.cam, width, height };
  const dpr = window.devicePixelRatio;
  try {
    const res = await api(`/api/viewport?${viewportParams(tab, next, dpr)}`, { signal: controller.signal });
    const cadv = parseCadv(await res.arrayBuffer());
    if (request !== controller || tab.id !== activeTabId) return;
    lastCadv = cadv;
    draw(cadv, next, dpr);
    frame = next;
    placeCanvas();
    syncPointer(tab);
    if (tab.tool !== "select") requestPaint();
  } catch (e) {
    if (e.name !== "AbortError") toast(e.message);
  } finally {
    if (request === controller) request = null;
  }
}

/** The query of /api/viewport for `view`: a camera and the size of its upright bitmap, which is drawn with overscan. */
function viewportParams(tab, view, dpr) {
  const [halfW, halfH] = [view.width / 2 / view.scale, view.height / 2 / view.scale];
  const params = visibilityParams(tab, {
    min_x: view.x - halfW,
    min_y: view.y - halfH,
    max_x: view.x + halfW,
    max_y: view.y + halfH,
    px_w: Math.ceil(view.width * OVERSCAN * dpr),
    px_h: Math.ceil(view.height * OVERSCAN * dpr),
  });
  if (plotStyle) params.set("plot_style", plotStyle);
  return params;
}

/**
 * Draw a viewport of `layout` of `tab` upright on `target`: the canvas of the stage, or one that is
 * turned onto another canvas afterwards. A plot style is drawn on its paper in either theme; any
 * other drawing is left clear for the stage to show through, unless `opaque` asks for the ground
 * of the theme below it.
 */
function draw(cadv, view, dpr, target = canvas, {
  tab = cur(), layout = tab.layout, diffFilter = tab.mode === "diff" ? tab.diffStatuses : null, opaque = false,
} = {}) {
  const width = Math.ceil(view.width * OVERSCAN * dpr);
  const height = Math.ceil(view.height * OVERSCAN * dpr);
  target.width = width;
  target.height = height;
  target.style.width = `${width / dpr}px`;
  target.style.height = `${height / dpr}px`;
  const ctx = target.getContext("2d");
  const light = document.documentElement.dataset.theme === "light";
  const { plotStyled } = cadv;
  const ground = plotStyled ? PAPER : getComputedStyle(document.documentElement).getPropertyValue("--ground").trim();
  if (plotStyled || opaque) {
    ctx.fillStyle = ground;
    ctx.fillRect(0, 0, width, height);
  }
  // Payload coordinates start at the lower left corner of the view without its overscan.
  const place = {
    k: view.scale * dpr,
    left: (view.width * (OVERSCAN - 1) * dpr) / 2,
    bottom: (view.height * (OVERSCAN + 1) * dpr) / 2,
  };
  if (layout === "Model") drawUnderlays(ctx, tab, cadv, place);
  drawCadv(ctx, cadv, {
    width,
    height,
    ...place,
    dpr,
    colors: cadv.styles.map((style) => cssColor(style, { light, plotStyled })),
    dashes: DASHES,
    font: FONT,
    capHeightEm: CAP_HEIGHT_EM,
    descender: DESCENDER,
    linePitch: LINE_PITCH,
    // The status chips of the diff bar hide changes of what was fetched already.
    diffFilter,
    // A wipeout hides what is below it with the ground it lies on.
    maskColor: ground,
  });
}

/**
 * Lift dark linework on dark obsidian, and darken bright linework on light vellum with its hue kept:
 * see adjustCadColor. A plot style has set its own ink, and a TrueColor solid fill keeps its colour
 * on light vellum.
 */
function cssColor(style, { light, plotStyled }) {
  const { r, g, b, a } = style;
  if (classic() && !plotStyled) {
    const max = Math.max(r, g, b);
    const ink = max < 48 && max - Math.min(r, g, b) <= 18 ? "255 255 255" : `${r} ${g} ${b}`;
    return `rgb(${ink} / ${a / 255})`;
  }
  const [red, green, blue] = plotStyled || (light && style.literalColor) ? [r, g, b] : adjustCadColor(r, g, b, light);
  return `rgb(${red} ${green} ${blue} / ${a / 255})`;
}

/** The decoded raster image `id` of `tab`: a promise while it is read, and null when it could not be. Once read, the stage is drawn again with it. */
function underlay(tab, id) {
  if (!tab.underlays.has(id)) {
    tab.underlays.set(id, api(`/api/image/${encodeURIComponent(tab.id)}/${id}`)
      .then((res) => res.blob())
      .then((blob) => createImageBitmap(blob))
      .catch(() => null)
      .then((bitmap) => {
        tab.underlays.set(id, bitmap);
        if (bitmap && cur() === tab && lastCadv && frame) draw(lastCadv, frame, window.devicePixelRatio);
        return bitmap;
      }));
  }
  return tab.underlays.get(id);
}

/** Draw the raster images of Model Space that are on shown layers, below the linework: pixel (px, py) of an image h pixels high is at origin + u_vec * px + v_vec * (h - py). */
function drawUnderlays(ctx, tab, cadv, { k, left, bottom }) {
  const at = ([x, y]) => [left + (x - cadv.originX) * k, bottom - (y - cadv.originY) * k];
  for (const { id, layer, origin, u_vec: u, v_vec: v, size_px: [w, h], clip } of tab.info.images ?? []) {
    if (tab.layers.some((l) => l.name === layer && !l.on)) continue;
    const bitmap = underlay(tab, id);
    if (!bitmap || bitmap instanceof Promise) continue;
    ctx.save();
    if (clip) {
      ctx.beginPath();
      clip.forEach((point, i) => ctx[i ? "lineTo" : "moveTo"](...at(point)));
      ctx.clip();
    }
    ctx.setTransform(u[0] * k, -u[1] * k, -v[0] * k, v[1] * k, ...at([origin[0] + v[0] * h, origin[1] + v[1] * h]));
    ctx.drawImage(bitmap, 0, 0, w, h);
    ctx.restore();
  }
}

/** Draw and export with the plot style `next`: see plotStyle. */
function setPlotStyle(next) {
  plotStyle = next;
  renderPlotStyles();
  if (cur()) refresh(cur());
}

/** The plot styles to choose from, and whether one is on. */
function renderPlotStyles() {
  const named = [["", t("plotColor")], ["monochrome", t("plotMono")], ["grayscale", t("plotGray")]];
  const tables = (workspace.plot_styles ?? []).map((name) => [name, name]);
  $("plot-style").replaceChildren(...[...named, ...tables].map(([value, textContent]) => el("option", { value, textContent })));
  $("plot-style").value = plotStyle;
  $("plot-preview").setAttribute("aria-pressed", plotStyle !== "");
}

/** The Plot button: back to the colours of the drawing, or on with the table its layouts name when the workspace has it, else its first table, else monochrome. */
function togglePlotPreview() {
  const tables = workspace.plot_styles ?? [];
  const own = (cur()?.info.default_plot_style ?? cur()?.info.default_ctb)?.split(/[\\/]/).at(-1).toLowerCase();
  setPlotStyle(plotStyle ? "" : tables.find((name) => name.toLowerCase() === own) ?? tables[0] ?? "monochrome");
}

/** Send a `.ctb` table or an `.shx` font to the engine, and draw the drawing in front with it. */
async function uploadSidecar(route, file) {
  const form = new FormData();
  form.append("file", file);
  const { name } = await apiJson(route, { method: "POST", body: form });
  applyWorkspace(await apiJson("/api/workspace"));
  if (route === "/api/plot-style") setPlotStyle(name);
  else if (cur()) refresh(cur());
}

// ── SVG overlay ─────────────────────────────────────────────────────────────

function paintOverlay() {
  const tab = cur();
  const { cam } = tab;
  const nodes = [];
  const path = (points) => points.map((p) => toScreen(p).join(",")).join(" ");
  const corners = (box) => {
    const pad = 3 / cam.scale;
    const [x0, y0, x1, y1] = [box.min_x - pad, box.min_y - pad, box.max_x + pad, box.max_y + pad];
    return [[x0, y1], [x1, y1], [x1, y0], [x0, y0]];
  };
  const rect = (box, name) => nodes.push(svg("polygon", { points: path(corners(box)), class: name }));

  // Defects, revision callout pins, and diff clusters are of Model Space.
  const inModel = tab.layout === "Model";
  if (!inModel && currentPaper(tab)?.has_content === false) {
    const box = spaceBbox(tab);
    if (box) {
      const { min_x: x, min_y: y, max_x: u, max_y: v } = box;
      nodes.push(svg("polygon", { points: path([[x, y], [x, v], [u, v], [u, y]]), class: "paper-bounds" }));
    }
  }
  const cluster = inModel && tab.mode === "diff" && tab.cluster >= 0 ? tab.info.clusters[tab.cluster] : null;
  // The chosen area of changes wears a revision cloud, as it does in the Diff PDF.
  if (cluster && clusterShown(tab, cluster)) {
    nodes.push(svg("path", { d: cloudPath(corners(cluster).map(toScreen), 12), class: "cluster" }));
  }
  if (inModel && tab.info.diff_mode && tab.mode === "diff" && tab.info.text_changes?.length) {
    tab.info.text_changes.forEach((c, i) => {
      if (!tab.diffStatuses.has(textChangeStatus(c))) return;
      const anchor = c.bbox ? [c.bbox.min_x, c.bbox.max_y] : [c.x, c.y];
      const [sx, sy] = toScreen(anchor);
      if (sx < -24 || sy < -24 || sx > stage.clientWidth + 24 || sy > stage.clientHeight + 24) return;
      const pin = svg("g", { class: `diff-pin${tab.selectedChangeIdx === i ? " is-active" : ""}`, "data-change": String(i) });
      pin.append(
        svg("circle", { cx: sx - 12, cy: sy - 10, r: 10 }),
        svg("text", { x: sx - 12, y: sy - 10 }, String(i + 1)),
      );
      pin.addEventListener("pointerdown", (e) => e.stopPropagation());
      pin.addEventListener("click", (e) => {
        e.stopPropagation();
        focusTextChange(tab, i);
      });
      nodes.push(pin);
    });
  }
  if (inModel && tab.coordPin && sideTab === "lint" && !$("coord-pane").hidden) {
    const { id, point, bbox } = tab.coordPin;
    if (bbox) rect(bbox, "pick");
    const [x, y] = toScreen(point ?? [(bbox.min_x + bbox.max_x) / 2, (bbox.min_y + bbox.max_y) / 2]);
    const pin = svg("g", { class: "diff-pin coord-pin is-active" });
    pin.append(svg("circle", { cx: x, cy: y, r: 8 + String(id).length * 3 }), svg("text", { x, y }, id));
    nodes.push(pin);
  }
  if (tab.picked?.bbox) rect(tab.picked.bbox, "pick");
  // Live synchronized Agent View box on the main 2D stage (PiP & POV), gliding smoothly to each target.
  const { agentFocus } = tab;
  if (agentViewMode !== "off" && agentFocus?.layout === tab.layout) {
    let drawBox = agentFocus.box;
    if (agentFocus.fromBox && agentFocus.animStart) {
      const p = Math.min(1, (performance.now() - agentFocus.animStart) / AGENT_GLIDE_MS);
      const e = 1 - (1 - p) ** 3;
      const lerp = (a, b) => a + (b - a) * e;
      drawBox = {
        min_x: lerp(agentFocus.fromBox.min_x, agentFocus.box.min_x),
        min_y: lerp(agentFocus.fromBox.min_y, agentFocus.box.min_y),
        max_x: lerp(agentFocus.fromBox.max_x, agentFocus.box.max_x),
        max_y: lerp(agentFocus.fromBox.max_y, agentFocus.box.max_y),
      };
      if (p < 1) requestAnimationFrame(() => cur() === tab && paintOverlay());
      else agentFocus.fromBox = null;
    }
    const padMin = (drawBox.max_x - drawBox.min_x) * cam.scale < 24 || (drawBox.max_y - drawBox.min_y) * cam.scale < 24 ? 14 / cam.scale : 3 / cam.scale;
    const boxPts = [
      [drawBox.min_x - padMin, drawBox.max_y + padMin],
      [drawBox.max_x + padMin, drawBox.max_y + padMin],
      [drawBox.max_x + padMin, drawBox.min_y - padMin],
      [drawBox.min_x - padMin, drawBox.min_y - padMin],
    ];
    const screenPts = boxPts.map(toScreen);
    const mutCls = { edit: " is-mutated", warn: " is-warn", pass: " is-pass" }[agentFocus.tone] ?? "";
    if (agentFocus.pipQuad) {
      nodes.push(svg("polygon", { points: path(agentFocus.pipQuad), class: `agent-focus-frame${mutCls}` }));
    }
    if (agentFocus.mutated) {
      nodes.push(svg("polygon", { points: screenPts.map((p) => p.join(",")).join(" "), class: "agent-focus-halo" }));
    }
    nodes.push(svg("polygon", { points: screenPts.map((p) => p.join(",")).join(" "), class: `agent-focus${mutCls}` }));
    // Floating live label anchored at top-right of the box so the left-side AI drawer never hides it.
    const rightX = Math.max(...screenPts.map((p) => p[0]));
    const topY = Math.min(...screenPts.map((p) => p[1]));
    if (agentFocus.label) {
      const estW = agentFocus.label.length * 6.8 + 16;
      const lx = Math.min(Math.max(8, rightX - estW), Math.max(8, stage.clientWidth - estW - 8));
      const ly = topY > 28 ? topY - 6 : topY + 18;
      nodes.push(
        svg("rect", { x: lx, y: ly - 13, width: estW, height: 18, rx: 4, class: `agent-badge-bg${mutCls}` }),
        svg("text", { x: lx + 8, y: ly, class: `agent-badge-text${mutCls}` }, agentFocus.label),
      );
    }
  }
  if (tab.searchHit) {
    const [x, y] = toScreen(tab.searchHit);
    nodes.push(svg("rect", { x: x - 14, y: y - 14, width: 28, height: 28, class: "search-hit" }));
  }

  const nowMs = performance.now();
  for (const defect of inModel ? tab.markup.file.defects : []) {
    const isSelected = defect.id === tab.selectedId;
    const isAgentNew = (tab.agentNewDefects?.get(defect.id) ?? 0) > nowMs;
    const group = svg("g", { class: `${isSelected ? "is-selected" : ""}${isAgentNew ? " is-agent-new" : ""}`.trim(), "data-kind": defect.kind });
    const [x, y] = toScreen(defect.points[0]);
    if (isAgentNew) {
      group.append(svg("circle", { cx: x, cy: y, r: 16, class: "defect-agent-ring" }));
    }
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
    const tag = tab.tool === "polygon" ? "polygon" : "polyline";
    nodes.push(svg(tag, { points: path(hover ? [...draft, hover] : draft), class: "draft" }));
  }
  const measured = rulerPath();
  if (measured.length) {
    const screenPts = measured.map(toScreen);
    const [lastX, lastY] = screenPts.at(-1);
    const { unit, unit_to_m: toM } = tab.info;
    const narrow = stage.clientWidth < 560;
    const lenText = formatMeasureLength(rulerLength(measured), unit, toM, narrow, locale());
    const lines = ruler.closed
      ? [`A ${formatMeasureArea(polygonArea(measured), unit, toM, true, locale())}`, `L ${lenText}`]
      : [lenText];
    const [rawX, rawY] = ruler.closed
      ? [screenPts.reduce((s, p) => s + p[0], 0) / screenPts.length, screenPts.reduce((s, p) => s + p[1], 0) / screenPts.length]
      : [lastX + 10, lastY - 10];
    const estW = Math.max(...lines.map((l) => l.length)) * 7.8 + 8;
    const lx = Math.min(Math.max(8, rawX), Math.max(8, stage.clientWidth - estW - 8));
    const ly = Math.min(Math.max(18, rawY), Math.max(18, stage.clientHeight - lines.length * 16));
    const label = svg("text", { x: lx, y: ly, class: "ruler-label" });
    lines.forEach((line, i) => label.append(svg("tspan", { x: lx, dy: i === 0 ? "0" : "1.25em" }, line)));
    nodes.push(
      svg(ruler.closed ? "polygon" : "polyline", { points: path(measured), class: "ruler" }),
      ...screenPts.map(([cx, cy]) => svg("circle", { cx, cy, r: 3, class: "ruler" })),
      label,
    );
  }
  if (snap) {
    const [x, y] = toScreen(snap.point);
    // A square on an end and a triangle on a middle, as in AutoCAD.
    const mark = snap.kind === "end" ? [[-6, -6], [6, -6], [6, 6], [-6, 6]] : [[0, -7], [7, 5], [-7, 5]];
    nodes.push(
      svg("polygon", { points: mark.map(([dx, dy]) => `${x + dx},${y + dy}`).join(" "), class: "snap" }),
      svg("text", { x: x + 10, y: y + 18, class: "snap-label" }, snap.kind.toUpperCase()),
    );
  }
  if (tab.tool === "cad") nodes.push(...cadLayer(tab));
  if (replay2d?.tabId === tab.id && inModel) nodes.push(replayLayer());
  overlay.replaceChildren(...nodes);
}

/** What the agent just drew, drawn again stroke by stroke over the dimmed drawing: see playReplay2d. */
let replay2d = null;

/** The strokes done as one path, the one under the pen as another, and the crosshair of the pen with its layer and count. */
function replayLayer() {
  const { strokes, ends, progress } = replay2d;
  const at = progress * ends.at(-1);
  const reached = ends.findIndex((end) => end > at);
  const done = reached < 0 ? strokes.length : reached;
  const active = strokes[Math.min(done, strokes.length - 1)];
  const part = reached < 0 ? 1 : (at - (ends[done - 1] ?? 0)) / active.len;
  // An arc goes by chords of 10° at most, each through the camera, so a turned view and a whole circle come out right.
  const points = (s, f = 1) => {
    if (s.kind === "text") return [[s.x, s.y]];
    if (s.kind === "seg") return [[s.x1, s.y1], [s.x1 + (s.x2 - s.x1) * f, s.y1 + (s.y2 - s.y1) * f]];
    const chords = Math.max(4, Math.ceil((s.endDeg - s.startDeg) / 10));
    return Array.from({ length: chords + 1 }, (_, i) => {
      const a = (s.startDeg + ((s.endDeg - s.startDeg) * f * i) / chords) * RAD;
      return [s.cx + s.r * Math.cos(a), s.cy + s.r * Math.sin(a)];
    });
  };
  const d = (pts) => (pts.length < 2 ? "" : `M${pts.map((p) => toScreen(p).map((v) => v.toFixed(1)).join(",")).join("L")}`);
  const tip = points(active, part);
  const [px, py] = toScreen(tip.at(-1));
  const label = `${active.layer} · ${Math.min(done + 1, strokes.length)}/${strokes.length}`;
  const estW = label.length * 6.8 + 16;
  const lx = Math.min(Math.max(8, px + 12), Math.max(8, stage.clientWidth - estW - 8));
  const ly = Math.min(Math.max(18, py - 12), Math.max(18, stage.clientHeight - 8));
  const layer = svg("g", { class: "replay-layer" });
  layer.append(
    svg("path", { d: strokes.slice(0, done).map((s) => d(points(s))).join(""), class: "replay-done" }),
    svg("path", { d: d(tip), class: "replay-active" }),
    svg("path", { d: `M${px - 28},${py}H${px + 28}M${px},${py - 28}V${py + 28}`, class: "replay-crosshair" }),
    svg("rect", { x: lx, y: ly - 13, width: estW, height: 18, rx: 4, class: "replay-badge-bg" }),
    svg("text", { x: lx + 8, y: ly, class: "replay-badge-text" }, label),
  );
  return layer;
}

/** End the replay: the drawing comes back at full strength, and whoever waited for the replay goes on. */
function stopReplay2d() {
  if (!replay2d) return;
  const { timer, raf, signal, resolve } = replay2d;
  replay2d = null;
  clearTimeout(timer);
  cancelAnimationFrame(raf);
  signal?.removeEventListener("abort", stopReplay2d);
  canvas.style.opacity = "";
  requestPaint();
  resolve();
}

/** Draw `strokes` (see buildStrokes2d of cad-gen.js) over `tab`, each for the share of the time its length is of them all. The timer ends it, so a hidden page ends it too. */
function playReplay2d(tab, strokes, signal) {
  stopReplay2d();
  if (signal?.aborted) return Promise.resolve();
  return new Promise((resolve) => {
    const durationMs = Math.min(2400, Math.max(700, strokes.length * 45));
    const startMs = performance.now();
    let sum = 0;
    const ends = strokes.map((s) => (sum += s.len));
    const tick = () => {
      replay2d.progress = Math.min(1, (performance.now() - startMs) / durationMs);
      requestPaint();
      replay2d.raf = requestAnimationFrame(tick);
    };
    replay2d = { tabId: tab.id, strokes, ends, progress: 0, signal, resolve, raf: 0, timer: setTimeout(stopReplay2d, durationMs) };
    signal?.addEventListener("abort", stopReplay2d);
    canvas.style.opacity = "0.18";
    tick();
  });
}

/** The measured chain with the pointer as its next point while it is open. */
function rulerPath() {
  return !ruler.points.length || ruler.finished || !hover ? ruler.points : [...ruler.points, hover];
}

const rulerLength = (points) => pathLength(ruler.closed ? [...points, points[0]] : points);

/** The status bar shows the measurement under way, or else where the pointer is. */
function showCoords(tab) {
  const measured = rulerPath();
  let text = hover ? `${num(hover[0])}, ${num(hover[1])} ${tab.info.unit}` : "";
  if (measured.length >= 2) {
    const [[ax, ay], [bx, by]] = measured.slice(-2);
    const angle = ((Math.atan2(by - ay, bx - ax) * 180) / Math.PI + 360) % 360;
    if (ruler.closed) {
      const { unit, unit_to_m: toM } = tab.info;
      const loc = locale();
      text = stage.clientWidth < 560
        ? `A ${formatMeasureArea(polygonArea(measured), unit, toM, true, loc)} · L ${formatMeasureLength(rulerLength(measured), unit, toM, true, loc)}`
        : `L ${lengthLabel(rulerLength(measured))} · A ${areaLabel(polygonArea(measured))}`;
    } else {
      text = `L ${lengthLabel(rulerLength(measured))} · ΔX ${num(bx - ax)} · ΔY ${num(by - ay)} · ∠ ${num(angle, 1)}°`;
    }
  }
  $("coords").textContent = text;
}

/** The status bar of a 3D model: the distance measured, or else what the pointer is on. */
function show3dCoords(under) {
  const { measured: m, unit } = cur3d();
  $("coords").textContent = m
    ? `L ${num(m.length)} ${unit} · ΔX ${num(m.dx)} · ΔY ${num(m.dy)} · ΔZ ${num(m.dz)}`
    : under ? `${under.part.name} · ${under.point.map((v) => num(v)).join(", ")} ${unit}` : "";
}

function finishRuler() {
  if (ruler.finished || ruler.points.length < 2) return;
  ruler.finished = true;
  showCoords(cur());
  requestPaint();
}

/** The world point that a pointer at `screenPt` means: an end or a middle of linework near it while measuring or drawing a defect. */
function resolvePoint(tab, screenPt, suspendSnap) {
  const world = toWorld(screenPt);
  const snaps = !suspendSnap && frame && lastCadv && tab.tool !== "select" && tab.tool !== "cad";
  const hit = snaps ? snapToSegments(world, lastCadv, SNAP_PX / tab.cam.scale, SNAP_END_BIAS_PX / tab.cam.scale) : null;
  return hit ?? { point: world, kind: null };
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
  const { unit, unit_to_m: toM } = cur().info;
  return formatMeasureLength(length, unit, toM, false, locale());
}

function areaLabel(area) {
  const { unit, unit_to_m: toM } = cur().info;
  return formatMeasureArea(area, unit, toM, false, locale());
}

// ── Pointer and keyboard ────────────────────────────────────────────────────

const pointers = new Map();
/** The single-pointer gesture in progress: a pan, a turn of the view, or moving a vertex of the selected defect. */
let drag = null;
/** Last pointer position inside the 2D stage so OSNAP previews stay accurate after keyboard rotation/zoom. */
let lastPointer = null;
/** Whether the pointer that just went up was a still left click in the measure tool. The click event after it takes the point. */
let measureTap = false;

function syncPointer(tab) {
  if (!tab || !lastPointer) return;
  const resolved = resolvePoint(tab, lastPointer.at, lastPointer.alt);
  hover = resolved.point;
  snap = resolved.kind ? resolved : null;
  showCoords(tab);
}

const eventPoint = (e) => {
  const box = stage.getBoundingClientRect();
  return [e.clientX - box.left, e.clientY - box.top];
};

function showCrosshair(at) {
  const visible = at && classic() && cur() && !showingStart && pointers.size < 2 && (!drag || drag.mode === "cad");
  crosshair.toggleAttribute("hidden", !visible);
  if (!visible) return;
  const [x, y] = at.map((v) => Math.floor(v) + 0.5);
  crosshair.firstElementChild.setAttribute("d",
    `M0 ${y}H${x - 4}m8 0H${stage.clientWidth}M${x} 0V${y - 4}m0 8V${stage.clientHeight}M${x - 4} ${y - 4}h8v8h-8z`);
}

stage.addEventListener("pointerdown", (e) => {
  const tab = cur();
  if (!tab) return;
  stage.setPointerCapture(e.pointerId);
  pointers.set(e.pointerId, eventPoint(e));
  if (pointers.size > 1) {
    drag = null;
    showCrosshair(null);
    return;
  }
  const { vertex, id, grip } = e.target.dataset;
  // Alt with the left button turns the view, or without a move takes the point as it is, off any snap. In CAD mode the left button selects and gives points.
  const mode = e.altKey && e.button === 0 ? "rotate" : tab.tool === "cad" && e.button === 0 ? "cad" : "pan";
  drag = { start: eventPoint(e), moved: false, mode, vertex: mode === "pan" && tab.tool === "select" && canEditMarkup(tab) ? vertex : undefined, id, button: e.button };
  if (mode === "cad") drag.grip = gripUnder(tab, grip);
  showCrosshair(drag.start);
});

stage.addEventListener("pointermove", (e) => {
  const tab = cur();
  if (!tab) return;
  const at = eventPoint(e);
  lastPointer = { at, alt: e.altKey };
  showCrosshair(at);
  const resolved = resolvePoint(tab, at, e.altKey);
  hover = resolved.point;
  snap = resolved.kind ? resolved : null;
  if (tab.tool === "cad") cadMove(tab, at);
  showCoords(tab);
  const last = pointers.get(e.pointerId);
  if (!last) {
    if (tab.tool !== "select") requestPaint();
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
  if (drag.mode === "rotate") {
    const angle = ([x, y]) => Math.atan2(y - stage.clientHeight / 2, x - stage.clientWidth / 2);
    rotateBy(angle(at) - angle(last));
  } else if (drag.mode === "cad") {
    requestPaint();
  } else if (drag.vertex === undefined) {
    pan(at[0] - last[0], at[1] - last[1]);
  } else {
    if (!canEditMarkup(tab)) return;
    const defect = selectedDefect(tab);
    if (!defect) return;
    // A drag that moves the vertex is one step to go back.
    if (!drag.kept) pushUndo(tab);
    drag.kept = true;
    defect.points[drag.vertex] = hover;
    measure(tab, defect);
    edited(tab, defect);
    requestPaint();
  }
});

function pan(dx, dy) {
  const { cam } = cur();
  flight += 1;
  const [[fromX, fromY], [toX, toY]] = [toWorld([0, 0]), toWorld([dx, dy])];
  cam.x -= toX - fromX;
  cam.y -= toY - fromY;
  cameraChanged();
}

function endPointer(e) {
  measureTap = false;
  const tab = cur();
  if (!tab) return;
  pointers.delete(e.pointerId);
  const ended = drag;
  drag = null;
  showCrosshair(e.type === "pointercancel" || !ended ? null : eventPoint(e));
  if (!ended || e.type === "pointercancel") return;
  if (ended.mode === "cad") {
    run(() => cadPointerUp(tab, ended, eventPoint(e), e.shiftKey));
    return;
  }
  if (ended.moved) {
    if (ended.vertex !== undefined) renderInspector();
  } else if (ended.button === 0) {
    if (tab.tool === "measure") measureTap = true;
    else click(tab, resolvePoint(tab, ended.start, ended.mode === "rotate").point, ended.id);
  } else if (ended.button === 1) {
    const [x, y] = ended.start;
    const [last, at] = [lastMidClick, performance.now()];
    lastMidClick = { x, y, at };
    if (last && at - last.at <= MID_DOUBLE_MS && Math.hypot(x - last.x, y - last.y) <= MID_DOUBLE_PX) {
      lastMidClick = null;
      fitTo(tab, spaceBbox(tab));
    }
  }
}
stage.addEventListener("pointerup", endPointer);
stage.addEventListener("pointercancel", endPointer);
stage.addEventListener("pointerleave", () => {
  lastPointer = null;
  showCrosshair(null);
  if (snap) {
    snap = null;
    requestPaint();
  }
});

// A pointerup cannot tell the second click of a double click, and a click can: it counts them in `detail`.
stage.addEventListener("click", (e) => {
  const tab = cur();
  const tapped = measureTap;
  measureTap = false;
  if (!tab || !tapped) return;
  if (e.detail >= 2) {
    // The first click of the pair took the point already.
    finishRuler();
    return;
  }
  const at = eventPoint(e);
  lastPointer = { at, alt: e.altKey };
  const resolved = resolvePoint(tab, at, e.altKey);
  const { point } = resolved;
  // A tap moves no pointer, so the open end of the chain starts from here.
  hover = point;
  snap = resolved.kind ? resolved : null;
  const [first] = ruler.points;
  if (ruler.finished) {
    ruler = newRuler([point]);
  } else if (ruler.points.length >= 3 && Math.hypot(point[0] - first[0], point[1] - first[1]) * tab.cam.scale <= SNAP_PX) {
    Object.assign(ruler, { closed: true, finished: true });
  } else {
    ruler.points.push(point);
  }
  showCoords(tab);
  requestPaint();
});

stage.addEventListener("wheel", (e) => {
  if (!cur()) return;
  e.preventDefault();
  const pixels = e.deltaMode === WheelEvent.DOM_DELTA_LINE ? e.deltaY * 33 : e.deltaY;
  // Trackpad pinches arrive as small ctrl+wheel steps.
  zoomAt(eventPoint(e), Math.exp(-pixels * (e.ctrlKey ? 0.01 : 0.0015)));
}, { passive: false });

stage.addEventListener("dblclick", () => {
  if (!canEditMarkup(cur()) || !draft.length) return;
  // The second click of the pair repeated the last point.
  draft.pop();
  finishDraft();
});
stage.addEventListener("dblclick", (e) => {
  const tab = cur();
  if (tab?.tool === "cad" && canCadEdit(tab) && !cadCmd) run(() => cadEditText(tab, eventPoint(e)));
});

function click(tab, at, defectId) {
  if (tab.tool === "select") {
    if (defectId) selectDefect(defectId);
    else run(() => pickAt(tab, at));
  } else if (tab.tool !== "pan") {
    if (!canEditMarkup(tab)) return;
    draft.push(at);
    if (tab.tool === "point") finishDraft();
  }
  $("finish").hidden = !draft.length;
  requestPaint();
}

async function pickAt(tab, [x, y]) {
  const seq = ++tab.pickSeq;
  const { hit } = await apiJson(`/api/pick?${visibilityParams(tab, { x, y, tol: PICK_TOL_PX / tab.cam.scale })}`);
  if (seq !== tab.pickSeq) return;
  tab.picked = hit;
  tab.selectedId = null;
  if (cur() === tab && editableDrawing(tab)) {
    if (tab.layout !== "Model" && (hit?.viewport || hit?.kind === "VIEWPORT" || hit?.type === "VIEWPORT")) {
      tab.viewportHandle = hit.handle ?? hit.viewport.handle;
      tab.picked = null;
      showCadProps(false);
    } else if (canCadEdit(tab) && hit && (["INSERT", "ATTRIB"].includes(hit.type) || (hit.edit_handle && hit.edit_handle !== hit.handle))) {
      const entity = await gripsOf(tab, hit.edit_handle ?? hit.handle);
      if (seq !== tab.pickSeq || cur() !== tab) return;
      if (entity.attributes?.length || entity.props?.attributes?.length) {
        tab.sel.clear();
        selectEntity(tab, entity);
        showCadProps(false);
      }
    }
  }
  if (hit && inspectorMode === "closed") inspectorMode = "auto";
  if (tab.id !== activeTabId) return;
  renderInspector();
  requestPaint();
}

function strokeIcon(className, d) {
  const icon = svg("svg", { viewBox: "0 0 16 16", class: className, "aria-hidden": "true" });
  icon.append(svg("path", { d }));
  return icon;
}
const chevronIcon = () => strokeIcon("chevron", "M6 3.5 10.5 8 6 12.5");
const closeIcon = () => strokeIcon("icon", "M4.5 4.5l7 7M11.5 4.5l-7 7");

function setTool(next) {
  if (cur3d()) {
    viewer3d.setTool(next);
    renderTools();
    return;
  }
  const tab = cur();
  if (!tab) return;
  if (DEFECT_TOOLS.includes(next) && !canDrawMarkup(tab)) return;
  if (next === "cad" && !editableDrawing(tab)) return;
  tab.pickSeq += 1;
  // The inspector is the Properties of the selection in CAD mode, and what it was outside it.
  const cadTurn = (next === "cad") !== (tab.tool === "cad");
  tab.tool = next;
  cadCmd = null;
  draft = [];
  ruler = newRuler();
  snap = null;
  showCoords(tab);
  renderTools();
  if (cadTurn) renderInspector();
  requestPaint();
}

/** Show the tool of the tab in front. Defects are not drawn before those on disk are read. */
function renderTools() {
  const onStart = showingStart || (!cur() && !cur3d());
  const tab = onStart ? null : cur();
  const model = onStart ? null : cur3d();
  const tool = (tab ?? model)?.tool ?? "select";
  const inDefect = DEFECT_TOOLS.includes(tool);
  stage.dataset.tool = tool;
  $("tools").hidden = !tab && !model;
  const toggle = $("view-dim-toggle");
  toggle.hidden = !hasMesh(activeDrawing());
  for (const button of toggle.children) button.setAttribute("aria-pressed", button.dataset.dim === activeDrawing()?.viewMode);
  $("compass").hidden = !tab;
  $("osnap-pill").hidden = !tab;
  $("dock-2d").hidden = Boolean(model);
  $("dock-3d").hidden = !model;
  $("grid-toggle-3d").setAttribute("aria-pressed", gridOn);
  $("edges-toggle").setAttribute("aria-pressed", Boolean(model?.edges));
  if (model) $("view-3d").value = "";
  $("defect-bar").hidden = !tab || !inDefect;
  $("defect-toggle").setAttribute("aria-pressed", inDefect);
  $("defect-toggle").disabled = !canDrawMarkup(tab);
  const inCad = Boolean(tab) && tool === "cad";
  $("draft-toggle").setAttribute("aria-pressed", inCad);
  $("draft-toggle").disabled = !editableDrawing(tab);
  $("extrude-3d").disabled = !editableDrawing(tab);
  const editable = canCadEdit(tab);
  $("cad-bar").hidden = !tab || !(classic() || (inCad && editable));
  $("layer-mgr-open").hidden = $("cad-bar").hidden || !editable;
  for (const control of $("cad-bar").querySelectorAll("button, select")) control.disabled = !editable;
  $("cmd-history").hidden = !classic() || !tab;
  if (!tab || !classic()) showCrosshair(null);
  for (const button of $("cad-bar").querySelectorAll("[data-cad]")) button.setAttribute("aria-pressed", button.dataset.cad === cadCmd?.alias);
  $("cad-undo").disabled = !editable || !tab.canUndo;
  $("cad-redo").disabled = !editable || !tab.canRedo;
  $("cad-osnap").setAttribute("aria-pressed", osnapOn);
  $("cad-ortho").setAttribute("aria-pressed", orthoOn);
  $("cad-polar").setAttribute("aria-pressed", polarStep > 0);
  $("cad-polar").textContent = polarStep ? `F10 ${polarStep}°` : "F10 POLAR";
  // The command bar asks for what the command under way needs next.
  $("cmd-bar-input").placeholder = inCad && cadCmd ? `${CAD[cadCmd.alias].name}  ${t(`cadAsk${cadAsk()}`)}:` : t("cmdBarPlaceholder");
  $("wf-inspect").setAttribute("aria-pressed", Boolean(tab && inDefect));
  $("wf-inspect").disabled = !canDrawMarkup(tab);
  $("finish").hidden = !draft.length;
  $("finish").disabled = !canDrawMarkup(tab);
  $("kind").disabled = !canDrawMarkup(tab);
  if (tab) $("kind").value = tab.defectKind;
  for (const button of $("tools").querySelectorAll("[data-tool]")) {
    button.setAttribute("aria-pressed", button.dataset.tool === tool);
    button.disabled = (!tab && !model) || (DEFECT_TOOLS.includes(button.dataset.tool) && !canDrawMarkup(tab));
  }
  $("fit").disabled = !tab;
  $("tool-hint").hidden = !tab || tool !== "measure";
  $("grid-toggle").setAttribute("aria-pressed", gridOn);
  $("grid-pill").hidden = !tab || !gridOn;
  if (!tab) $("rot-pill").hidden = true;
  $("reload").disabled = !tab || Boolean(tab.markupLoading || tab.locked);
}

function toggleGrid() {
  gridOn = !gridOn;
  try {
    localStorage.setItem("cad-grid", gridOn ? "on" : "off");
  } catch {
    // Private browsing or blocked storage.
  }
  renderTools();
  requestPaint();
  viewer3d.setGrid(gridOn);
}

function toggleEdges() {
  viewer3d.setEdges(!cur3d().edges);
  renderTools();
}

/** Zoom to all of the drawing or the model in front. */
function fitView() {
  if (cur3d()) viewer3d.fit();
  else fitTo(cur(), spaceBbox(cur()));
}

document.addEventListener("keydown", (e) => {
  if (document.querySelector("dialog[open]:not(#cmd-palette)")) return;
  if ((e.ctrlKey || e.metaKey) && (e.code === "KeyS" || e.key.toLowerCase() === "s") && cur() && !showingStart) {
    e.preventDefault();
    if (!e.repeat) run(() => save(cur()));
    return;
  }
  if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === "k") {
    e.preventDefault();
    openPalette();
    return;
  }
  if ((e.ctrlKey || e.metaKey) && e.key === "1") {
    e.preventDefault();
    // In CAD mode the panel opens on the Properties of the selection; anywhere else it only shows and hides.
    if (!showingStart && (cur()?.tool === "cad" || (editableDrawing(cur()) && cur().layout !== "Model"))) showCadProps(true);
    else toggleInspector();
    return;
  }
  // F3, F8 and F10 of CAD mode, from the command bar as well.
  if (cur()?.tool === "cad" && Object.hasOwn(CAD_TOGGLES, e.key)) {
    e.preventDefault();
    cadToggle(e.key);
    return;
  }
  if (e.target.closest("input, select, textarea") || $("cmd-palette").open) return;
  if (e.key === "[") {
    e.preventDefault();
    toggleSidebar();
    return;
  }
  if (e.key === "/") {
    e.preventDefault();
    openPalette();
    return;
  }
  const tab = cur();
  const model = cur3d();
  // Escape with the export or the agent menu open only closes that.
  if ((!tab && !model) || document.querySelector(":popover-open")) return;
  // By the place of the key, which a Korean input method leaves alone.
  const key = e.ctrlKey || e.metaKey || e.altKey || e.repeat ? "" : e.code;
  if (tab?.tool === "cad") {
    cadKey(e, tab);
    return;
  }
  if (key === "KeyG" || key === "F7") {
    e.preventDefault();
    toggleGrid();
  }
  if (model) {
    const view = { Digit0: "iso", Digit1: "top", Digit2: "front", Digit3: "right" }[key];
    if (view) viewer3d.setViewPreset(view);
    if (key === "KeyE") toggleEdges();
    if (e.key === "Escape") {
      if (model.measurePts.length) {
        viewer3d.clearMeasure();
      } else {
        model.selectedPartId = null;
        viewer3d.redraw();
        renderInspector();
      }
    }
    return;
  }
  const letter = (e.ctrlKey || e.metaKey) && !e.altKey ? e.key.toLowerCase() : "";
  if (letter === "z" || letter === "y") {
    e.preventDefault();
    const redo = letter === "y" || e.shiftKey;
    if (redo) {
      run(() => stepHistory(tab, tab.redo, tab.undo));
    } else if (draft.length) {
      // A shape that is being drawn loses its last point first.
      draft.pop();
      $("finish").hidden = !draft.length;
      requestPaint();
    } else {
      run(() => stepHistory(tab, tab.undo, tab.redo));
    }
    return;
  }
  if (e.key === "Enter" && !e.target.closest("button")) {
    if (draft.length) finishDraft();
    else finishRuler();
  }
  if (key === "KeyR") rotateBy(e.shiftKey ? -QUARTER_TURN : QUARTER_TURN);
  if (e.key === "Delete" && tab.selectedId && canEditMarkup(tab)) deleteSelected();
  if (e.key === "Escape") {
    if (draft.length || ruler.points.length) {
      setTool(tab.tool);
    } else {
      tab.searchHit = null;
      selectDefect(null);
    }
  }
});

// ── CAD edit mode ───────────────────────────────────────────────────────────

const editableDrawing = (tab) => Boolean(tab && !tab.info.diff_mode);
const paperOps = new Set(["add_layout", "copy_layout", "rename_layout", "delete_layout", "add_viewport", "edit_viewport", "set_viewport_layers", "purge", "audit"]);
const canCadEdit = (tab) => Boolean(tab && tab.layout === "Model" && !tab.info.diff_mode);
const dist = (a, b) => Math.hypot(b[0] - a[0], b[1] - a[1]);
const degOf = (a, b) => (Math.atan2(b[1] - a[1], b[0] - a[0]) / RAD + 360) % 360;
/** How far `v` lies outside the span from `a` to `b`: 0 within it. */
const beyond = (v, a, b) => Math.max(Math.min(a, b) - v, v - Math.max(a, b), 0);
/** The point of a picked circle or arc on the ray from its center through the place it was picked at, or with `side` -1 the point opposite. */
const rimPoint = ({ at, props: { geom: { cx, cy, r } } }, side) => {
  const k = (side * r) / dist([cx, cy], at);
  return [cx + k * (at[0] - cx), cy + k * (at[1] - cy)];
};
/** 49 points of the arc about a center with radius `r`, counter-clockwise from `from` to `to` degrees: all the way round when they are the same. */
const arcPoints = ([cx, cy], r, from, to) => Array.from({ length: 49 }, (_, i) => {
  const a = (from + (((to - from + 360) % 360 || 360) * i) / 48) * RAD;
  return [cx + r * Math.cos(a), cy + r * Math.sin(a)];
});

const cloudRectangle = (a, b) => [a, [b[0], a[1]], b, [a[0], b[1]]];

/**
 * The drafting commands by their AutoCAD alias: the name shown in the prompt, the steps asked for in turn (the last
 * one repeats), and `op`, the EditOp of /api/edit once the points given and the value typed are enough for it.
 * A `modify` command works on the selected entities and asks for them first when there are none.
 * A step of CAD_VALUES is typed and a step of CAD_PICKS is an entity clicked: both reach `op` in `vals`, in the order
 * given. `again` is what a command keeps when it goes on after its edit, `enter` the edit that Enter sends, and
 * `steps` may be a function of the command under way.
 */
const CAD = {
  B: { name: "BLOCK", modify: true, steps: ["Base"] },
  I: { name: "INSERT", steps: ["Insert"] },
  DAN: {
    name: "DIMANGULAR", steps: ["Vertex", "First", "Second", "ArcPoint"],
    op: ([vertex, p1, p2, arc_point]) => arc_point && { op: "add_dim_angular", vertex, p1, p2, arc_point },
  },
  AL: {
    name: "ALIGN", modify: true, steps: ["Src1", "Dst1", "Src2", "Dst2"],
    op: ([src1, dst1, src2, dst2], _, { handles }) => dst2 && {
      op: "align", handles, src1, dst1, src2, dst2, scale_to_fit: confirm(t("alignScale")),
    },
  },
  MVIEW: {
    name: "MVIEW", steps: ({ shape }) => shape === "C" ? ["Center", "Rim"] : shape === "P" ? ["First", "Polygon"] : ["Viewport", "Other"],
  },
  L: {
    name: "LINE", steps: ["First", "Next"], again: ({ pts }) => ({ pts: [pts[1]] }),
    op: ([a, b]) => b && { op: "add_line", x1: a[0], y1: a[1], x2: b[0], y2: b[1] },
  },
  PL: { name: "PLINE", steps: ["First", "Next"], enter: ({ pts }) => pts.length > 1 && { op: "add_polyline", points: pts } },
  REVCLOUD: {
    name: "REVCLOUD", steps: ({ shape }) => shape === "P" ? ["First", "Polygon"] : ["Cloud", "Other"],
    op: ([a, b], _, { shape }) => b && shape !== "P" && { op: "add_revcloud", points: cloudRectangle(a, b) },
    enter: ({ pts }) => pts.length >= 3 && { op: "add_revcloud", points: pts },
  },
  REC: {
    name: "RECTANG", steps: ["Corner", "Other"],
    op: ([a, b]) => b && { op: "add_rect", x: Math.min(a[0], b[0]), y: Math.min(a[1], b[1]), w: Math.abs(b[0] - a[0]), h: Math.abs(b[1] - a[1]) },
  },
  C: { name: "CIRCLE", steps: ["Center", "Radius"], op: ([c, p], v) => (p || v) && { op: "add_circle", cx: c[0], cy: c[1], r: v ?? dist(c, p) } },
  A: {
    name: "ARC", steps: ["Center", "Start", "End"],
    op: ([c, s, e]) => e && { op: "add_arc", cx: c[0], cy: c[1], r: dist(c, s), start_deg: degOf(c, s), end_deg: degOf(c, e) },
  },
  T: { name: "TEXT", steps: ["Insert", "Text"], op: ([p], v, { height }) => v != null && { op: "add_text", x: p[0], y: p[1], height, text: String(v) } },
  M: { name: "MOVE", modify: true, steps: ["Base", "Second"], op: ([a, b], v, { handles }) => b && { op: "move", handles, dx: b[0] - a[0], dy: b[1] - a[1] } },
  CO: { name: "COPY", modify: true, steps: ["Base", "Second"], op: ([a, b], v, { handles }) => b && { op: "copy", handles, dx: b[0] - a[0], dy: b[1] - a[1] } },
  RO: {
    name: "ROTATE", modify: true, steps: ["Base", "Angle"],
    op: ([c, p], v, { handles }) => (p || v != null) && { op: "rotate", handles, cx: c[0], cy: c[1], angle_deg: v ?? degOf(c, p) },
  },
  SC: { name: "SCALE", modify: true, steps: ["Base", "Scale"], op: ([c], v, { handles }) => v > 0 && { op: "scale", handles, cx: c[0], cy: c[1], factor: v } },
  // As in AutoCAD, the source stays unless it is erased afterwards.
  MI: {
    name: "MIRROR", modify: true, steps: ["Mirror1", "Mirror2"],
    op: ([a, b], v, { handles }) => b && { op: "mirror", handles, x1: a[0], y1: a[1], x2: b[0], y2: b[1], keep_source: true },
  },
  E: { name: "ERASE", modify: true, steps: [], op: (pts, v, { handles }) => ({ op: "erase", handles }) },
  ED: { name: "TEXTEDIT", modify: true, steps: ["Text"], op: (pts, v, { handles }) => v != null && { op: "edit_text", handle: handles[0], text: String(v) } },
  O: {
    name: "OFFSET", steps: ["Distance", "Object", "Side"], again: ({ vals }) => ({ vals: [vals[0]] }),
    op: ([side], v, { vals: [distance, obj] }) => side && { op: "offset", handle: obj.handle, distance, side_point: side },
  },
  // Without edges of their own, TRIM and EXTEND cut at whatever is shown: see editTab.
  TR: {
    name: "TRIM", steps: ["TrimObj"], again: () => ({}),
    op: (pts, v, { vals: [obj] }) => obj && { op: "trim", target: obj.handle, cutting_edges: [], pick_point: obj.at },
  },
  EX: {
    name: "EXTEND", steps: ["ExtendObj"], again: () => ({}),
    op: (pts, v, { vals: [obj] }) => obj && { op: "extend", target: obj.handle, boundary_edges: [], pick_point: obj.at },
  },
  F: {
    name: "FILLET", steps: ["FilletR", "FirstObj", "SecondObj"],
    op: (pts, v, { vals: [radius, a, b] }) => b && { op: "fillet", first: a.handle, second: b.handle, radius, pick1: a.at, pick2: b.at },
  },
  CHA: {
    name: "CHAMFER", steps: ["Dist1", "Dist2", "FirstObj", "SecondObj"],
    op: (pts, v, { vals: [dist1, dist2, a, b] }) => b && { op: "chamfer", first: a.handle, second: b.handle, dist1, dist2, pick1: a.at, pick2: b.at },
  },
  // `box`: the first two points are a crossing box, and what it crosses is what the command works on.
  S: {
    name: "STRETCH", box: true, steps: ["Corner", "Other", "Base", "Second"],
    op: ([a, b, c, d], v, { handles }) => d && {
      op: "stretch", handles, dx: d[0] - c[0], dy: d[1] - c[1],
      crossing_box: [Math.min(a[0], b[0]), Math.min(a[1], b[1]), Math.max(a[0], b[0]), Math.max(a[1], b[1])],
    },
  },
  X: { name: "EXPLODE", modify: true, steps: [], op: (pts, v, { handles }) => ({ op: "explode", handles }) },
  AR: {
    name: "ARRAY", modify: true,
    steps: ({ vals }) => (vals[0] === "P" ? ["ArrayType", "Center", "Count", "Fill"] : ["ArrayType", "Cols", "Rows", "ColGap", "RowGap"]),
    op: ([c], v, { handles, vals: [type, a, b, colGap, rowGap] }) => (type === "P"
      ? b != null && { op: "array_polar", handles, cx: c[0], cy: c[1], count: a, total_angle_deg: b, rotate_items: true }
      : rowGap != null && { op: "array_rect", handles, cols: a, rows: b, col_spacing: colGap, row_spacing: rowGap }),
  },
  J: { name: "JOIN", modify: true, steps: [], op: (pts, v, { handles }) => ({ op: "join", handles, tol: 1e-6 }) },
  // As in AutoCAD, the place the entity is picked at is the first end of the gap.
  BR: { name: "BREAK", steps: ["Object", "Second"], op: ([p2], v, { vals: [obj] }) => p2 && { op: "break", handle: obj.handle, p1: obj.at, p2 } },
  H: {
    name: "HATCH", steps: ["Pattern", "First", "Next"],
    enter: ({ pts, vals: [pattern] }) => pts.length > 2 && {
      op: "add_hatch", layer: "0", boundary: pts, solid: pattern.name === "SOLID", ...(pattern.name !== "SOLID" && { pattern: pattern.name, scale: pattern.scale }),
    },
  },
  // A dimension is written 14 px high at the zoom it is drawn at, as TEXT is.
  DLI: {
    name: "DIMLINEAR", steps: ["First", "Second", "DimLine"],
    op: ([a, b, l], v, { height }) => l && {
      op: "add_dim_linear", layer: "0", p1: a, p2: b, line_pos: l, text_height: height,
      // Beside the two points the dimension is vertical, above or below them horizontal.
      angle_deg: beyond(l[0], a[0], b[0]) > beyond(l[1], a[1], b[1]) ? 90 : 0,
    },
  },
  DAL: {
    name: "DIMALIGNED", steps: ["First", "Second", "DimLine"],
    op: ([a, b, l], v, { height }) => l && { op: "add_dim_aligned", layer: "0", p1: a, p2: b, line_pos: l, text_height: height },
  },
  DRA: {
    name: "DIMRADIUS", steps: ["Circle"],
    op: (pts, v, { vals: [c], height }) => c && { op: "add_dim_radius", layer: "0", center: [c.props.geom.cx, c.props.geom.cy], chord_point: rimPoint(c, 1), text_height: height },
  },
  DDI: {
    name: "DIMDIAMETER", steps: ["Circle"],
    op: (pts, v, { vals: [c], height }) => c && { op: "add_dim_diameter", layer: "0", p1: rimPoint(c, -1), p2: rimPoint(c, 1), text_height: height },
  },
  MA: {
    name: "MATCHPROP", steps: ["Source", "Target"], again: ({ vals }) => ({ vals: [vals[0]] }),
    op: (pts, v, { vals: [source, target] }) => {
      const { layer, color, lineweight, linetype } = source?.props ?? {};
      return target && { op: "set_properties", handles: [target.handle], layer, color, lineweight, linetype };
    },
  },
};
/** Steps that only the command bar answers. */
const CAD_TYPED = ["Text", "Scale"];
/** A typed number that `ok` takes, or undefined. */
const typedNumber = (ok) => (typed) => (Number.isFinite(Number(typed)) && ok(Number(typed)) ? Number(typed) : undefined);
const typedCount = typedNumber((n) => Number.isInteger(n) && n > 0);
/**
 * The steps that are typed and kept in `vals`, each with what it reads from the command bar or undefined. A fillet
 * radius and a chamfer distance may be 0, which parseCadInput takes for no distance at all.
 */
const CAD_VALUES = {
  Distance: typedNumber((n) => n > 0),
  FilletR: typedNumber((n) => n >= 0),
  Dist1: typedNumber((n) => n >= 0),
  Dist2: typedNumber((n) => n >= 0),
  ArrayType: (typed) => (/^[rp]$/i.test(typed) ? typed.toUpperCase() : undefined),
  Cols: typedCount,
  Rows: typedCount,
  Count: typedCount,
  ColGap: typedNumber(() => true),
  RowGap: typedNumber(() => true),
  Fill: typedNumber(() => true),
  // SOLID or a pattern the engine has, and after it the scale of the pattern when it is not 1.
  Pattern: (typed) => {
    const m = typed.match(/^(SOLID|ANSI3[127]|CROSS|NET|DOTS)(?:\s+(\d*\.?\d+))?$/i);
    return m ? { name: m[1].toUpperCase(), scale: m[2] ? Number(m[2]) : undefined } : undefined;
  },
};
/** The steps answered by a click on an entity, kept in `vals` as `{ handle, at, props }`: see cadPick. */
const CAD_PICKS = new Set(["Object", "TrimObj", "ExtendObj", "FirstObj", "SecondObj", "Circle", "Source", "Target"]);
const POLAR_STEPS = [0, 15, 30, 45, 90];
const CAD_TOGGLES = {
  F3: () => (osnapOn = !osnapOn),
  F8: () => (orthoOn = !orthoOn),
  F10: () => (polarStep = POLAR_STEPS[(POLAR_STEPS.indexOf(polarStep) + 1) % POLAR_STEPS.length]),
};
/** The AutoCAD snap glyphs about the snapped point, by the kind /api/snap answers. */
const SNAP_GLYPHS = {
  end: "M-6-6h12v12h-12z", mid: "M0-7 7 5h-14z", center: "M-6 0a6 6 0 1 0 12 0a6 6 0 1 0-12 0", int: "M-6-6 6 6M6-6-6 6",
  perp: "M-6-6v12h12M-6 0h6v6", quad: "M0-7 7 0 0 7-7 0z", node: "M-6 0a6 6 0 1 0 12 0a6 6 0 1 0-12 0M-4-4 4 4M4-4-4 4",
  nearest: "M-6-6h12l-12 12h12z",
};
/** An empty AC1027 drawing in millimeters with layer 0, for a tab to draw in from nothing. */
const BLANK_DXF = [
  "0", "SECTION", "2", "HEADER", "9", "$ACADVER", "1", "AC1027", "9", "$INSUNITS", "70", "4", "0", "ENDSEC",
  "0", "SECTION", "2", "TABLES", "0", "TABLE", "2", "LAYER", "70", "1", "0", "LAYER", "2", "0", "70", "0", "62", "7", "6", "CONTINUOUS", "0", "ENDTAB", "0", "ENDSEC",
  "0", "SECTION", "2", "ENTITIES", "0", "ENDSEC", "0", "EOF", "",
].join("\n");

/** The step of the command under way that is asked for now. */
const cadAsk = () => {
  const { steps } = CAD[cadCmd.alias];
  const all = typeof steps === "function" ? steps(cadCmd) : steps;
  return cadCmd.selecting ? "Select" : all[Math.min(cadCmd.pts.length + cadCmd.vals.length, all.length - 1)];
};
/** Whether the pointer gives a point: to the command under way, or to the grip it drags. */
const cadGiving = () => Boolean(drag?.grip || (cadCmd && !cadCmd.selecting));
/** The point Ortho, polar tracking and a perpendicular snap start from: where the dragged grip was, or the last point given. */
const cadBase = () => (drag?.grip ? [drag.grip.x, drag.grip.y] : cadCmd && !cadCmd.selecting ? cadCmd.pts.at(-1) ?? null : null);
/** The query of /api/snap and /api/select-box: the layers shown, as /api/pick sees them. */
function cadParams(tab, values) {
  const params = visibilityParams(tab, values);
  params.delete("mode");
  return params;
}
const selectEntity = (tab, { handle, grips, props, attributes }) => {
  if (attributes && props) props.attributes = attributes;
  tab.sel.set(handle, grips.map((grip) => ({ ...grip, handle })));
  tab.selProps.set(handle, props);
};
const gripsOf = (tab, handle) => apiJson(`/api/grips?${new URLSearchParams({ tab: tab.id, handle })}`);
async function cadHit(tab, at) {
  const [x, y] = toWorld(at);
  return (await apiJson(`/api/pick?${visibilityParams(tab, { x, y, tol: PICK_TOL_PX / tab.cam.scale })}`)).hit;
}

/** The grip of a selected entity that a pointer went down on, unless a command is taking points. */
function gripUnder(tab, key) {
  if (!key || (cadCmd && !cadCmd.selecting)) return undefined;
  const [handle, i] = key.split(":");
  return tab.sel.get(handle)?.[i];
}
function cadToggle(key) {
  CAD_TOGGLES[key]();
  renderTools();
  requestPaint();
}

/** Where the pointer at `at` aims: the object snap near it, else the point that Ortho or polar tracking allows from `base`. */
function cadAim(at, base) {
  if (osnapOn && cadSnap && dist(toScreen([cadSnap.x, cadSnap.y]), at) <= 2 * SNAP_PX) {
    return { point: [cadSnap.x, cadSnap.y], guideAngleDeg: null, kind: cadSnap.kind };
  }
  return constrainPoint(toWorld(at), base, { ortho: orthoOn, polarStepDeg: polarStep });
}

/** Ask /api/snap what is under `at`, one request at a time: the place asked for meanwhile goes next. */
async function askSnap(tab, at) {
  snapNext = at;
  if (snapBusy) return;
  snapBusy = true;
  try {
    while (snapNext && cur() === tab) {
      const [x, y] = toWorld(snapNext);
      snapNext = null;
      const params = cadParams(tab, { x, y, tol: SNAP_PX / tab.cam.scale, modes: "end,mid,center,int,perp,quad,node,nearest" });
      const base = cadBase();
      if (base) {
        params.set("last_x", base[0]);
        params.set("last_y", base[1]);
      }
      cadSnap = await apiJson(`/api/snap?${params}`);
      requestPaint();
    }
  } finally {
    snapBusy = false;
  }
}

/** The pointer moved in CAD mode: the status bar reads where it aims, and a snap is asked for while a point is being given. */
function cadMove(tab, at) {
  if (!cadGiving()) return;
  hover = cadAim(at, cadBase()).point;
  if (osnapOn && canCadEdit(tab)) run(() => askSnap(tab, at));
}

function replaceDrawingInfo(tab, info) {
  disposeDrawingModel(tab);
  tab.info = info;
  invalidateCoord(tab);
  tab.profileLint = null;
  if (tab.lintProfile !== "default") run(() => updateLint(tab, tab.lintProfile));
}

/**
 * Read again what the page keeps of the drawing of `tab`, which the server has changed: its info, its layers as they
 * now are, and no image of an entity that may be gone. The defects of the tab, saved or not, are not touched.
 */
async function rereadTab(tab, info) {
  const before = tab.info.layers;
  replaceDrawingInfo(tab, info ?? await apiJson(`/api/info?${tabQuery(tab)}`));
  // A layer the change deleted leaves the page. The others take what the drawing now says of them, and one that the user turned on or off here stays as they left it.
  tab.layers = tab.layers.filter((l) => !before.some((b) => b.name === l.name) || tab.info.layers.some((n) => n.name === l.name));
  for (const layer of tab.info.layers) {
    const old = tab.layers.find((l) => l.name === layer.name);
    if (old) Object.assign(old, layer, { on: old.on === old.visible ? layer.visible : old.on });
    else tab.layers.push({ ...layer, on: layer.visible });
  }
  tab.underlays.clear();
  if (tab.layout !== "Model" && !currentPaper(tab)) {
    if (cur() === tab) setLayout(tab, "Model");
    else {
      tab.layout = "Model";
      Object.assign(tab.cam, fitCam(spaceBbox(tab)));
    }
  }
  if (cur() === tab) {
    renderActiveTab();
    requestPaint();
    refresh(tab);
  } else {
    renderTabs();
  }
}

async function acceptEdit(tab, summary, info) {
  Object.assign(tab, { dirty: summary.dirty, canUndo: summary.can_undo, canRedo: summary.can_redo, generated: false, generatedBlob: null, picked: null });
  drawingChanged(tab);
  for (const handle of summary.removed_handles ?? []) {
    tab.sel.delete(handle);
    tab.selProps.delete(handle);
  }
  await rereadTab(tab, info);
}

/**
 * Send one edit, undo or redo of `tab` after those sent before it, as folders are sent. What the page keeps of the
 * drawing is then read again: see rereadTab.
 */
function editTab(tab, step, ops) {
  const layout = tab.layout;
  const send = async () => {
    if (!editableDrawing(tab) || (layout !== "Model" && ops?.some(({ op }) => !paperOps.has(op)))) throw new Error(t("modelOnly"));
    // TRIM and EXTEND without edges of their own cut at what is shown: the layers that are on, when the page shows others than the drawing does.
    const visible_layers = tab.layers.some((l) => l.on !== l.visible) ? tab.layers.filter((l) => l.on).map((l) => l.name) : undefined;
    const options = ops ? postJson({ ops, visible_layers }) : { method: "POST" };
    const query = new URLSearchParams({ tab: tab.id, layout });
    const summary = await apiJson(`/api/edit${step}?${query}`, options);
    await acceptEdit(tab, summary);
    recordCommand(t("editDone", { op: step.slice(1) || ops.map(({ op }) => op).join(", ") }));
    return summary;
  };
  return (tab.editQueue = tab.editQueue.then(send, send));
}

/** Give the command under way its next point or typed value. With all it needs its edit is sent: a command with `again` goes on from what that keeps, as LINE does from its last point, and any other command ends. */
async function cadStep(tab, pt, value) {
  const cmd = cadCmd;
  const { alias, pts, vals, selecting } = cmd;
  const def = CAD[alias];
  if (pt) pts.push(pt);
  if (def.box && pt && pts.length === 2) {
    await selectBox(tab, pts, 1, true);
    if (cadCmd !== cmd) return;
  }
  const given = { handles: [...tab.sel.keys()], height: Number((14 / tab.cam.scale).toPrecision(2)), vals, shape: cmd.shape };
  if (pt && (alias === "B" || alias === "I" || (alias === "MVIEW" && cmd.shape !== "P" && pts.length === 2))) {
    cadCmd = null;
    renderTools();
    requestPaint();
    if (alias === "MVIEW") mview(tab, cmd);
    else if (alias === "B") blockDialog(tab, given.handles, pt);
    else insertDialog(tab, pt);
    return;
  }
  const op = !selecting && def.op?.(pts, value, given);
  if (op) {
    cadCmd = def.again ? { alias, pts: [], vals: [], ...def.again(cmd) } : null;
    if (def.modify || def.box) tab.sel.clear();
  }
  renderTools();
  renderInspector();
  requestPaint();
  if (op) await editTab(tab, "", [op]);
}

/** Start the drafting command `alias`, in CAD mode. */
function startCad(alias) {
  const tab = cur();
  if (!editableDrawing(tab)) return;
  if (alias === "MVIEW" ? tab.layout === "Model" : tab.layout !== "Model") return;
  if (tab.tool !== "cad") setTool("cad");
  cadCmd = { alias, pts: [], vals: [], selecting: Boolean(CAD[alias].modify) && !tab.sel.size };
  run(() => cadStep(tab));
}

/** Ctrl+Z and Ctrl+Y of CAD mode: the last edit of the drawing undone, or done again. */
async function cadHistory(tab, step) {
  cadCmd = null;
  tab.sel.clear();
  await editTab(tab, `/${step}`);
}

/** Enter in CAD mode: the entities are chosen, the polyline or the hatch is done, or the command ends. */
function cadEnter(tab) {
  if (!cadCmd) return;
  if (cadCmd.selecting) {
    if (!tab.sel.size) return;
    cadCmd.selecting = false;
    run(() => cadStep(tab));
    return;
  }
  if (cadCmd.alias === "MVIEW" && cadCmd.shape === "P" && cadCmd.pts.length >= 3) mview(tab, cadCmd);
  if (cadCmd.alias === "REVCLOUD" && cadCmd.shape === "P" && cadCmd.pts.length < 3) return toast(t("cloudMin"));
  const op = CAD[cadCmd.alias].enter?.(cadCmd);
  cadCmd = null;
  renderTools();
  requestPaint();
  if (op) run(() => editTab(tab, "", [op]));
}

/** Escape in CAD mode: the command under way goes first, then the selection, then the mode itself. */
function cadEscape(tab) {
  if (!cadCmd && !tab.sel.size) {
    setTool("select");
    return;
  }
  if (cadCmd) cadCmd = null;
  else tab.sel.clear();
  renderTools();
  renderInspector();
  requestPaint();
}

/** What is typed into the command bar while a command runs: nothing for Enter, the text or the number of its step, or a point. False when it is none of them. */
function cadTyped(tab, typed) {
  if (!typed) {
    cadEnter(tab);
    return true;
  }
  const ask = cadAsk();
  if ((ask === "Viewport" && /^[pc]$/i.test(typed)) || (ask === "Cloud" && /^(p|polygon)$/i.test(typed))) {
    cadCmd.shape = typed[0].toUpperCase();
    renderTools();
    return true;
  }
  if (ask === "Select" || CAD_PICKS.has(ask)) return false;
  if (CAD_VALUES[ask]) {
    const value = CAD_VALUES[ask](typed);
    if (value === undefined) return false;
    cadCmd.vals.push(value);
    run(() => cadStep(tab));
    return true;
  }
  const number = Number(typed);
  const value = ask === "Text" ? typed : ["Radius", "Angle", "Scale"].includes(ask) && Number.isFinite(number) ? number : undefined;
  const base = cadCmd.pts.at(-1);
  const dir = base && hover ? [hover[0] - base[0], hover[1] - base[1]] : null;
  const pt = value === undefined && !CAD_TYPED.includes(ask) ? parseCadInput(typed, base, dir) : null;
  if (value === undefined && !pt) return false;
  run(() => cadStep(tab, pt, value));
  return true;
}

/** Select what the world box around `corners` holds, or with `crossing` also what it touches, among the layers shown: in place of the selection when `replace`. */
async function selectBox(tab, corners, crossing, replace) {
  const [xs, ys] = [corners.map((p) => p[0]), corners.map((p) => p[1])];
  const box = { min_x: Math.min(...xs), min_y: Math.min(...ys), max_x: Math.max(...xs), max_y: Math.max(...ys), crossing };
  const { handles, grips, props } = await apiJson(`/api/select-box?${cadParams(tab, box)}`);
  if (replace) tab.sel.clear();
  if (handles.length === 1) selectEntity(tab, await gripsOf(tab, handles[0]));
  else for (const handle of handles) selectEntity(tab, { handle, grips: grips[handle] ?? [], props: props?.[handle] });
}

/** A click on a step that asks for an entity: the one under it goes to the command with the place clicked and its properties. */
async function cadPick(tab, at) {
  const cmd = cadCmd;
  const world = toWorld(at);
  const hit = await cadHit(tab, at);
  const entity = hit && (await gripsOf(tab, hit.edit_handle ?? hit.handle));
  if (!entity || cadCmd !== cmd) return;
  if (cadAsk() === "Circle" && !/^(circle|arc)$/.test(entity.props.geom?.kind)) {
    toast(t("cadAskCircle"));
    return;
  }
  cmd.vals.push({ handle: entity.handle, at: world, props: entity.props });
  await cadStep(tab);
}

/** A left click or drag of CAD mode ended at `at`: a point or an entity of the command under way, a grip moved, a box of entities, or the entity under the click. */
async function cadPointerUp(tab, ended, at, shift) {
  requestPaint();
  if (cadCmd && !cadCmd.selecting) {
    const ask = cadAsk();
    if (CAD_PICKS.has(ask)) await cadPick(tab, at);
    else if (!CAD_TYPED.includes(ask) && !CAD_VALUES[ask]) await cadStep(tab, cadAim(at, cadCmd.pts.at(-1) ?? null).point);
    return;
  }
  if (tab.layout !== "Model") {
    if (!ended.moved) await pickAt(tab, toWorld(at));
    return;
  }
  const { grip } = ended;
  if (grip) {
    if (!ended.moved) return;
    const [x, y] = cadAim(at, [grip.x, grip.y]).point;
    await editTab(tab, "", [{ op: "move_grip", handle: grip.handle, grip_index: grip.index, x, y }]);
    selectEntity(tab, await gripsOf(tab, grip.handle));
  } else if (ended.moved) {
    // The box on screen as the box of the world around it, whichever way the view is turned.
    const [x0, y0] = ended.start;
    await selectBox(tab, [[x0, y0], [at[0], y0], at, [x0, at[1]]].map(toWorld), at[0] < x0 ? 1 : 0, !shift && !cadCmd);
  } else {
    const hit = await cadHit(tab, at);
    const handle = hit && (hit.edit_handle ?? hit.handle);
    if (!shift && !cadCmd) tab.sel.clear();
    if (handle && shift && tab.sel.has(handle)) tab.sel.delete(handle);
    else if (handle) selectEntity(tab, await gripsOf(tab, handle));
  }
  renderInspector();
  requestPaint();
}

/** A double click on a text in CAD mode: its new text is asked for in the command bar, which starts with the old one. */
async function cadEditText(tab, at) {
  const hit = await cadHit(tab, at);
  if (!hit || !/^M?TEXT$/.test(hit.type)) return;
  const entity = await gripsOf(tab, hit.edit_handle ?? hit.handle);
  tab.sel.clear();
  selectEntity(tab, entity);
  startCad("ED");
  const input = $("cmd-bar-input");
  input.value = hit.text ?? "";
  input.focus();
  input.select();
}

/** The keys of CAD mode, which takes them all: what is typed goes to the command bar, and Ctrl+Z, Ctrl+Y, Delete, Enter and Escape act on the edit. */
function cadKey(e, tab) {
  const letter = (e.ctrlKey || e.metaKey) && !e.altKey ? e.key.toLowerCase() : "";
  if (letter === "z" || letter === "y") {
    e.preventDefault();
    run(() => cadHistory(tab, letter === "y" || e.shiftKey ? "redo" : "undo"));
  } else if (e.key === "Enter" && !e.target.closest("button")) {
    cadEnter(tab);
  } else if (e.key === "Delete" && tab.sel.size) {
    startCad("E");
  } else if (e.key === "Escape") {
    cadEscape(tab);
  } else if (e.key === "F7") {
    e.preventDefault();
    toggleGrid();
  } else if (!letter && !e.altKey && e.key.length === 1 && e.key !== " ") {
    $("cmd-bar-input").focus();
  }
}

/** What CAD mode draws over the drawing: the selection box, the grips of what is selected, and the rubber band, polar guide and snap glyph of a point being given. */
function cadLayer(tab) {
  const nodes = [];
  const at = lastPointer?.at;
  const line = (points, name) => nodes.push(svg("polyline", { points: points.map((p) => toScreen(p).join(",")).join(" "), class: name }));
  const dragged = drag?.moved ? drag.grip : null;
  const base = cadBase();
  const aim = at && (dragged || (cadCmd && !cadCmd.selecting)) ? cadAim(at, base) : null;
  const hot = aim ? dragged : null;
  if (drag?.mode === "cad" && drag.moved && !drag.grip && !aim && at) {
    // Left to right takes what is inside, and right to left what the box crosses as well.
    const [x0, y0] = drag.start;
    const box = { x: Math.min(x0, at[0]), y: Math.min(y0, at[1]), width: Math.abs(at[0] - x0), height: Math.abs(at[1] - y0) };
    nodes.push(svg("rect", { ...box, class: at[0] < x0 ? "cad-box is-crossing" : "cad-box" }));
  }
  for (const [handle, grips] of tab.sel) {
    grips.forEach((grip, i) => {
      const [x, y] = toScreen(grip === hot ? aim.point : [grip.x, grip.y]);
      nodes.push(svg("rect", { x: x - 4.5, y: y - 4.5, width: 9, height: 9, class: grip === hot ? "cad-grip is-hot" : "cad-grip", "data-grip": `${handle}:${i}` }));
    });
  }
  if (!aim) return nodes;
  const p = aim.point;
  const [c, s] = hot ? [] : cadCmd.pts;
  const { alias } = hot ? {} : cadCmd;
  const shape = alias === "MVIEW" && cadCmd.shape;
  const boxed = alias === "REC" || (alias === "MVIEW" && !shape) || (CAD[alias]?.box && cadCmd.pts.length === 1);
  if (alias === "REVCLOUD" && c) {
    const points = cadCmd.shape === "P" ? [...cadCmd.pts, p] : cloudRectangle(c, p);
    nodes.push(svg("path", { d: cloudPath(points.map(toScreen)), class: "cad-rubber" }));
  } else line(hot ? [base, p]
    : boxed && c ? [c, [p[0], c[1]], p, [c[0], p[1]], c]
    : (alias === "C" || shape === "C") && c ? arcPoints(c, dist(c, p), 0, 360)
    : alias === "A" && s ? arcPoints(c, dist(c, s), degOf(c, s), degOf(c, p))
    : CAD[alias].enter || shape === "P" ? [...cadCmd.pts, p] : [...cadCmd.pts.slice(-1), p], "cad-rubber");
  if (aim.guideAngleDeg !== null && base) {
    const far = (stage.clientWidth + stage.clientHeight) / tab.cam.scale;
    const angle = aim.guideAngleDeg * RAD;
    line([base, [base[0] + far * Math.cos(angle), base[1] + far * Math.sin(angle)]], "cad-guide");
  }
  if (aim.kind) {
    const [x, y] = toScreen(p);
    nodes.push(
      svg("path", { d: SNAP_GLYPHS[aim.kind], transform: `translate(${x} ${y})`, class: "snap" }),
      svg("text", { x: x + 10, y: y + 18, class: "snap-label" }, aim.kind.toUpperCase()),
    );
  }
  return nodes;
}

/** A tab with an empty drawing, in CAD mode over an A3 sheet. */
async function newBlank() {
  const name = uniqueFileName("drawing.dxf", allTabs().map((tab) => tab.file));
  const tab = await openFiles([{ file: new File([BLANK_DXF], name), path: name }]);
  Object.assign(tab.cam, fitCam({ min_x: 0, min_y: 0, max_x: 420, max_y: 297 }));
  tab.fitScale = tab.cam.scale;
  cameraChanged();
  setTool("cad");
  return tab;
}

// ── Defects ─────────────────────────────────────────────────────────────────

const selectedDefect = (tab) => tab.markup.file.defects.find((d) => d.id === tab.selectedId);
const unsaved = (tab) => tab.markupDirty;
/** Whether closing `tab` now loses defects, or a photo on its way to the server. */
const unsettled = (tab) => unsaved(tab) || tab.pendingPhotos > 0;
const canEditMarkup = (tab) => Boolean(tab && tab.markupReady && !tab.markupBlocked && !tab.locked);
/** Defects are drawn in Model Space only: their points are its coordinates, not a sheet's. */
const canDrawMarkup = (tab) => canEditMarkup(tab) && tab.layout === "Model";

function syncMarkupLock(tab, clearDraft = false) {
  if (clearDraft && DEFECT_TOOLS.includes(tab.tool) && !canEditMarkup(tab)) tab.tool = "select";
  renderTabs();
  if (cur() !== tab) return;
  if (clearDraft && !canEditMarkup(tab)) draft = [];
  renderTools();
  updateSaveButton(tab);
  renderDiffBar(tab);
  renderInspector();
  requestPaint();
}

function blockMarkup(tab, message) {
  tab.markupBlocked = message;
  syncMarkupLock(tab, true);
  toast(message);
}

function selectDefect(id) {
  const tab = cur();
  if (!tab) return;
  tab.pickSeq += 1;
  tab.selectedId = id;
  tab.picked = null;
  if (id && inspectorMode === "closed") inspectorMode = "auto";
  renderInspector();
  requestPaint();
}

function edited(tab, defect) {
  if (defect) defect.updated_at = new Date().toISOString();
  tab.edits += 1;
  updateSaveButton(tab);
}

/** Content keys explicitly cleared to 0 defects in this session, so stale Worker keys reconcile cleanly. */
const clearedContentKeys = new Set();
/** Worker ETags whose latest save failed IndexedDB persistence, keyed by content_key. */
const unpersistedEtags = new Map();

/** Keep the defects and drawing unit of `tab` as they are, before a change, for Ctrl+Z to go back to. */
function pushUndo(tab, unit = tab.info.unit) {
  tab.undo.push({ defects: structuredClone(tab.markup.file.defects), unit });
  tab.redo = [];
}

/** Take the state last kept in `from`, `tab.undo` or `tab.redo`, and keep that of now in `to`, the other one. */
async function stepHistory(tab, from, to) {
  if (!canEditMarkup(tab) || !from.length) return;
  const current = { defects: structuredClone(tab.markup.file.defects), unit: tab.info.unit };
  const next = from.pop();
  to.push(current);
  if (next.unit && next.unit !== tab.info.unit) {
    tab.locked = true;
    syncMarkupLock(tab, true);
    try {
      await setTabUnit(tab, next.unit, { syncMarkup: false });
    } catch (e) {
      to.pop();
      from.push(next);
      throw e;
    } finally {
      tab.locked = false;
      if (tabsMap.has(tab.id)) syncMarkupLock(tab, false);
    }
    if (!tabsMap.has(tab.id)) return;
  }
  tab.markup.file.defects = next.defects;
  tab.markup.file.unit = UNITS[tab.info.unit];
  if (!selectedDefect(tab)) tab.selectedId = null;
  edited(tab);
  renderInspector();
  requestPaint();
}

function renderSave(tab) {
  $("save").hidden = !(tab?.dirty || tab?.markupDirty);
  $("save").disabled = Boolean(tab?.saving || (!tab?.dirty && !canEditMarkup(tab)));
  $("draft-restore").hidden = !tab?.recovery;
}

function updateSaveButton(tab) {
  if (cur() === tab && !showingStart) renderSave(tab);
  $(`tab-${tab.id}`)?.classList.toggle("is-dirty", unsaved(tab) || tab.dirty);
}

/** Fill in the quantity that the drawn shape determines. */
function measure(tab, defect) {
  const toM = tab.info.unit_to_m;
  const round = (v) => Math.round(v * 1000) / 1000;
  if (defect.geometry === "line") defect.length_m = round(pathLength(defect.points) * toM);
  if (defect.geometry === "polygon") defect.area_m2 = round(polygonArea(defect.points) * toM * toM);
}

function finishDraft() {
  const tab = cur();
  if (!canEditMarkup(tab)) return;
  const { tool, defectKind: kind } = tab;
  if (draft.length < MIN_POINTS[tool]) {
    toast(t("minPoints", { n: MIN_POINTS[tool] }));
    return;
  }
  const { defects } = tab.markup.file;
  const numbers = defects.filter((d) => d.code.startsWith(`${kind}-`)).map((d) => Number(d.code.match(/(\d+)$/)?.[1] ?? 0));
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
  measure(tab, defect);
  pushUndo(tab);
  defects.push(defect);
  edited(tab, defect);
  setTool("select");
  selectDefect(defect.id);
}

function deleteSelected() {
  const tab = cur();
  if (!canEditMarkup(tab)) return;
  pushUndo(tab);
  tab.markup.file.defects = tab.markup.file.defects.filter((d) => d.id !== tab.selectedId);
  edited(tab);
  selectDefect(null);
}

async function loadMarkup(tab) {
  if (!tab || tab.locked || tab.markupLoading) return;
  const seq = ++tab.markupSeq;
  tab.markupLoading = true;
  tab.markupReady = false;
  tab.markupBlocked = null;
  tab.restoreFailed = false;
  syncMarkupLock(tab, true);
  try {
    try {
      const loaded = await apiJson(`/api/markup?${tabQuery(tab)}`);
      if (seq !== tab.markupSeq) return;
      tab.markup = loaded;
      const notes = [];
      if (transport.mode === "wasm") {
        const state = await restoreWasmMarkup(tab);
        if (seq !== tab.markupSeq) return;
        if (state === "failed") {
          tab.restoreFailed = true;
          tab.markupBlocked = t("restoreBrowserFailed");
          toast(tab.markupBlocked);
          return;
        }
        if (state === "restored") notes.push(t("restoredBrowser"));
      }
      // Defects are in the unit they were drawn in; an empty file takes the drawing's current unit.
      const { defects, unit: fileUnit } = tab.markup.file;
      const unit = Object.keys(UNITS).find((short) => UNITS[short] === fileUnit);
      if (!defects.length) {
        tab.markup.file.unit = UNITS[tab.info.unit];
      } else if (unit && unit !== tab.info.unit) {
        await setTabUnit(tab, unit, { syncMarkup: false });
        notes.push(t("unitAligned", { unit }));
      }
      if (seq !== tab.markupSeq) return;
      if (notes.length) toast(notes.join(" · "));
      tab.markupReady = true;
    } catch (e) {
      if (seq !== tab.markupSeq) return;
      // The defects beside this drawing are those of another drawing with the same name.
      if (e.status !== 409) throw e;
      tab.markupBlocked = e.message;
    }
    tab.savedEdits = tab.edits;
    tab.conflict = false;
    if (!selectedDefect(tab)) tab.selectedId = null;
  } finally {
    if (seq === tab.markupSeq) tab.markupLoading = false;
    updateSaveButton(tab);
    if (cur() === tab) {
      $("conflict").hidden = !tab.conflict;
      renderTools();
      renderInspector();
      requestPaint();
    }
  }
}

/** Save `file` as the defects of `tab` if they are still the ones with `etag`, or none yet. Resolves to the new ETag. */
async function putMarkup(tab, etag, file) {
  const condition = etag ? { "If-Match": `"${etag}"` } : { "If-None-Match": "*" };
  const saved = await apiJson(`/api/markup?${tabQuery(tab)}`, {
    method: "PUT",
    headers: { "Content-Type": "application/json", ...condition },
    body: JSON.stringify(file),
  });
  return saved.etag;
}

/**
 * Keep the snapshot `file` of `tab` and its photos in this browser, under the content key of its
 * drawing: the engine of the page without a server forgets them when the page is left. Either all
 * of it is kept, or with `persisted: false` nothing new.
 */
async function persistWasmMarkup(tab, file, etag) {
  const key = tab.info.content_key;
  try {
    if (!file.defects.length) {
      await deleteStoredMarkup(key);
      clearedContentKeys.add(key);
      unpersistedEtags.delete(key);
      return { persisted: true };
    }
    const prefix = `${stemOf(tab)}.cad-photos/`;
    const photos = {};
    for (const { photo_path: path } of file.defects) {
      if (!path) continue;
      const name = path.slice(prefix.length);
      photos[name] = await (await api(`/api/photos/${encodeURIComponent(name)}?${tabQuery(tab)}`)).arrayBuffer();
    }
    await saveStoredMarkup(key, file, photos);
    clearedContentKeys.delete(key);
    unpersistedEtags.delete(key);
    return { persisted: true };
  } catch {
    if (etag !== null && etag !== undefined) unpersistedEtags.set(key, etag);
    return { persisted: false };
  }
}

/**
 * Reconcile the engine's markup for `tab` with what this browser persisted under `content_key`.
 * Returns `"restored"`, `"unchanged"`, `"empty"`, or `"failed"` (never silently overwrites on error).
 */
async function restoreWasmMarkup(tab) {
  const key = tab.info.content_key;
  // A previous save in this session updated this exact Worker copy while IndexedDB failed: keep it.
  if (tab.markup.etag !== null && unpersistedEtags.get(key) === tab.markup.etag) return "unchanged";
  let stored;
  try {
    stored = await loadStoredMarkup(key);
  } catch {
    return "failed";
  }
  if (!Array.isArray(stored?.markup?.defects) || !stored.markup.defects.length) {
    if (tab.markup.file.defects.length && clearedContentKeys.has(key)) {
      try {
        const emptyFile = { ...tab.markup.file, defects: [], unit: UNITS[tab.info.unit] };
        const etag = await putMarkup(tab, tab.markup.etag, emptyFile);
        tab.markup = { etag, file: emptyFile };
      } catch {
        return "failed";
      }
    }
    return "empty";
  }
  if (JSON.stringify(tab.markup.file) === JSON.stringify(stored.markup)) return "unchanged";
  try {
    for (const [name, buf] of Object.entries(stored.photos ?? {})) {
      await api(`/api/photos/${encodeURIComponent(name)}?${tabQuery(tab)}`, { method: "PUT", body: buf });
    }
    // Exports are made from what the engine holds.
    const etag = await putMarkup(tab, tab.markup.etag, stored.markup);
    tab.markup = { etag, file: stored.markup };
    return "restored";
  } catch {
    // Keep the loaded JSON in memory so Export JSON still works while editing stays blocked.
    tab.markup = { etag: tab.markup.etag, file: stored.markup };
    return "failed";
  }
}

/**
 * Resolves to whether the defects of `tab` are now with the engine: on disk for `cad serve`. The
 * page without a server keeps the exact same snapshot in this browser too, and stays unsaved when that fails.
 */
async function saveMarkup(tab) {
  if (!canEditMarkup(tab)) return false;
  const saving = tab.edits;
  const { markup } = tab;
  const snapshot = structuredClone(markup.file);
  if (tab.id === activeTabId) $("save").disabled = true;
  try {
    markup.etag = await putMarkup(tab, markup.etag, snapshot);
    if (transport.mode === "wasm") {
      const { persisted } = await persistWasmMarkup(tab, snapshot, markup.etag);
      if (persisted) tab.savedEdits = saving;
      toast(t(persisted ? "savedBrowser" : "savedBrowserFailed"));
    } else {
      tab.savedEdits = saving;
      toast(t(tab.info.uploaded ? "savedSession" : "savedDisk"));
    }
    return true;
  } catch (e) {
    if (e.status === 409) {
      blockMarkup(tab, e.message);
      return false;
    }
    if (e.status !== 412) throw e;
    tab.conflict = true;
    if (tab.id === activeTabId) $("conflict").hidden = false;
    return false;
  } finally {
    updateSaveButton(tab);
  }
}

const postJson = (value) => ({ method: "POST", headers: { "Content-Type": "application/json" }, body: JSON.stringify(value) });
const recoverable = (tab) => transport.mode === "wasm" && tab.info.content_key && !tab.info.diff_mode;

function warnDraft(tab) {
  if (!tab.draftWarned) toast(t("draftFailed"));
  tab.draftWarned = true;
}

async function findDraft(tab) {
  try {
    const { loadStoredDraft } = await import("./draft-store.js");
    tab.recovery = await loadStoredDraft(tab.info.content_key);
    if (cur() === tab && !showingStart) renderSave(tab);
  } catch {
    warnDraft(tab);
  }
}

function drawingChanged(tab) {
  const seq = ++tab.editSeq;
  if (coordEditor && (tab === coordEditor.tab || tab === coordEditor.overlay)) clearCoord();
  clearTimeout(tab.autosaveTimer);
  tab.autosaveTimer = null;
  if (tab.dirty && recoverable(tab)) tab.autosaveTimer = setTimeout(() => autosave(tab, seq), 2000);
  updateSaveButton(tab);
}

const modified = (tab, kind) => api(`/api/export?kind=${kind}&scope=tab&${tabQuery(tab)}`, { method: "POST" });

// Keep puts and deletes in order even when opening IndexedDB takes longer than writing the file.
async function autosave(tab, seq) {
  tab.autosaveTimer = null;
  try {
    const bytes = await (await modified(tab, "modified_dxf")).arrayBuffer();
    const { saveStoredDraft } = await import("./draft-store.js");
    tab.draftWrites = tab.draftWrites.then(() => {
      if (tab.editSeq === seq && !tab.recovery) return saveStoredDraft(tab.info.content_key, bytes, tab.info.file);
    }).catch(() => warnDraft(tab));
    await tab.draftWrites;
  } catch {
    if (tab.editSeq === seq) warnDraft(tab);
  }
}

async function discardDraft(tab) {
  ++tab.editSeq;
  clearTimeout(tab.autosaveTimer);
  tab.autosaveTimer = null;
  if (!recoverable(tab)) return;
  tab.draftWrites = tab.draftWrites.then(async () => {
    const { deleteStoredDraft } = await import("./draft-store.js");
    await deleteStoredDraft(tab.info.content_key);
    tab.recovery = null;
    updateSaveButton(tab);
  }).catch((e) => toast(e.message));
  await tab.draftWrites;
}

async function restoreDraft(tab) {
  const restore = async () => {
    if (tab.dirty && !confirm(t("replaceEdits"))) return;
    const { info } = await apiJson(`/api/restore-draft?${tabQuery(tab)}`, {
      method: "POST", headers: { "Content-Type": "application/octet-stream" }, body: tab.recovery.dxfBytes,
    });
    Object.assign(tab, { recovery: null, dirty: true, canUndo: false, canRedo: false, picked: null });
    tab.sel.clear();
    tab.selProps.clear();
    drawingChanged(tab);
    await rereadTab(tab, info);
    if (cur() === tab) fitView();
  };
  await (tab.editQueue = tab.editQueue.then(restore, restore));
}

async function saveDrawing(tab) {
  if (transport.mode === "http" && tab.info.savable) {
    const saveDisk = async () => {
      if (!tab.dirty) return;
      try {
        const result = await apiJson(`/api/save?${tabQuery(tab)}`, postJson({}));
        tab.dirty = false;
        toast(t("drawingSaved", { path: result.backup_path }));
      } catch (e) {
        if (e.status !== 409) throw e;
        toast(t("drawingConflict"));
      }
    };
    return (tab.editQueue = tab.editQueue.then(saveDisk, saveDisk));
  }
  const kind = /\.dwg$/i.test(tab.info.file) ? "modified_dwg" : "modified_dxf";
  if (!window.showSaveFilePicker) return exportFile(kind, tab);
  try {
    tab.saveHandle ??= await window.showSaveFilePicker({ suggestedName: tab.info.file });
  } catch (e) {
    if (e.name === "AbortError") return;
    throw e;
  }
  await tab.editQueue.catch(() => {});
  if (!tab.dirty) return;
  const res = await modified(tab, kind);
  const rev_id = Number(res.headers.get("X-Cad-Edit-Rev") ?? NaN);
  if (!Number.isSafeInteger(rev_id)) throw new Error(t("missingRevision"));
  const bytes = await res.blob();
  const writable = await tab.saveHandle.createWritable();
  await writable.write(bytes);
  await writable.close();
  showDwgDiagnostics(res);
  const mark = async () => {
    const result = await apiJson(`/api/mark-saved?${tabQuery(tab)}`, postJson({ rev_id }));
    if (result.dirty === false) {
      tab.dirty = false;
      await discardDraft(tab);
      toast(t("fileSaved"));
    } else if (result.dirty && !tab.dirty) {
      tab.dirty = true;
      drawingChanged(tab);
    }
  };
  await (tab.editQueue = tab.editQueue.then(mark, mark));
}

async function save(tab) {
  if (tab.saving) return;
  tab.saving = true;
  updateSaveButton(tab);
  try {
    // Ctrl+S can arrive before the first edit has returned its dirty flag.
    if (!tab.dirty) await tab.editQueue.catch(() => {});
    // Start the picker during the key/click gesture, independently of markup persistence.
    const results = await Promise.allSettled([tab.markupDirty && saveMarkup(tab), tab.dirty && saveDrawing(tab)]);
    for (const result of results) if (result.status === "rejected") throw result.reason;
  } finally {
    tab.saving = false;
    updateSaveButton(tab);
  }
}

async function uploadPhoto(tab, defect, photo) {
  if (!canEditMarkup(tab)) return;
  const form = new FormData();
  form.append("defect_id", defect.id);
  form.append("file", photo);
  tab.pendingPhotos += 1;
  try {
    const { photo_path: path } = await apiJson(`/api/photos?${tabQuery(tab)}`, { method: "POST", body: form });
    // Ctrl+Z meanwhile put other objects in place of the defects.
    const live = tab.markup.file.defects.find((d) => d.id === defect.id);
    if (!live) return;
    pushUndo(tab);
    live.photo_path = path;
    edited(tab, live);
    if (tab.id === activeTabId && live.id === tab.selectedId) renderInspector();
  } catch (e) {
    if (e.status === 409) {
      blockMarkup(tab, e.message);
      return;
    }
    throw e;
  } finally {
    tab.pendingPhotos -= 1;
  }
}

// ── Drawing dialogs ──────────────────────────────────────────────────────────

const field = (key, control) => el("label", { className: "field" }, el("span", { textContent: t(key) }), control);
const pair = (...fields) => el("div", { className: "pair" }, ...fields);
const check = (label, input) => el("label", { className: "cad-check" }, input, label);
const numeric = (value) => el("input", { type: "number", step: "any", required: true, value });
const optionsOf = (values) => values.map((v) => [v, v]);
const buttonFor = (key, onclick) => el("button", { type: "button", className: "subtle-btn", textContent: t(key), onclick });

function drawingDialog(title, fields, submit, apply, id = "cad-dlg") {
  const dialog = $(id);
  const error = el("p", { className: "feedback-error", role: "alert", hidden: true });
  const button = el("button", { type: "submit", className: "primary", textContent: t(submit) });
  const form = el("form", {}, el("header", { className: "feedback-head" },
    el("h2", { id: id + "-title", textContent: t(title) })), ...fields, error,
    el("footer", {}, buttonFor("cancel", () => dialog.close()), button));
  form.onsubmit = async (event) => {
    event.preventDefault();
    button.disabled = true;
    try {
      await apply();
      if (dialog.contains(form)) dialog.close();
    } catch (e) {
      error.textContent = e.message;
      error.hidden = false;
      button.disabled = false;
    }
  };
  dialog.replaceChildren(form);
  if (!dialog.open) dialog.showModal();
}

function scaleControl(pdfImport = false) {
  const custom = el("input", { placeholder: "1:75", pattern: "1:[0-9]+([.][0-9]+)?", hidden: true, ariaLabel: t("customScale") });
  const presets = (pdfImport ? [1, 50, 100, 200] : [10, 20, 50, 100, 200, 500]).map((n) => "1:" + n);
  const choices = optionsOf(presets);
  if (!pdfImport) choices.unshift(["fit", t("plotFit")]);
  const scale = choice([...choices, ["custom", t("customScale")]], choices[0][0], (v) => {
    custom.disabled = custom.hidden = v !== "custom";
    custom.required = !custom.hidden;
  });
  const value = () => {
    if (scale.value !== "custom") return scale.value;
    if (!(Number(custom.value.slice(2)) > 0)) throw new Error(t("customScale"));
    return custom.value;
  };
  return { node: el("div", {}, field("plotScale", scale), custom), value };
}

async function openEditedDrawing({ workspace, tab_id, info, edit, summary }) {
  applyWorkspace(workspace);
  await openTab(tab_id, info);
  const tab = tabsMap.get(tab_id);
  if (edit && summary?.entity_count !== 0) await acceptEdit(tab, edit, info);
  if (cur() === tab) {
    showSide("layers");
    setTool("cad");
    fitView();
  }
}

function pdfDialog(file) {
  const tab = cur();
  const targets = [["new", t("pdfNewTab")]];
  if (canCadEdit(tab)) targets.push(["current", t("currentDrawing")]);
  const target = choice(targets, "new");
  const pages = el("input", { value: "1", placeholder: "1, 2, 3", required: true });
  const scale = scaleControl(true);
  const text = el("input", { type: "checkbox", checked: true });
  const fills = el("input", { type: "checkbox", checked: true });
  drawingDialog("pdfTitle", [
    el("p", { className: "hint", textContent: file.name }),
    pair(field("pdfPages", pages), scale.node), field("pdfTarget", target),
    check(t("pdfText"), text), check(t("pdfFills"), fills),
  ], "pdfImport", async () => {
    const numbers = pages.value.trim().split(/[,\s]+/).map(Number);
    if (!numbers.every((n) => Number.isSafeInteger(n) && n > 0)) throw new Error(t("pdfPageError"));
    const body = new FormData();
    body.append("file", file);
    body.append("options", JSON.stringify({
      pages: numbers, scale: Number(scale.value().slice(2)), import_text: text.checked, import_fills: fills.checked,
    }));
    const current = target.value === "current";
    const send = async () => {
      const result = await apiJson("/api/import-pdf" + (current ? "?" + tabQuery(tab) : ""), { method: "POST", body });
      await openEditedDrawing(result);
      toast(t("pdfDone", { n: result.summary.entity_count }));
    };
    if (current) await (tab.editQueue = tab.editQueue.then(send, send));
    else await send();
  });
}

function runScript(tab, script) {
  const send = async () => {
    if (!canCadEdit(tab)) throw new Error(t("modelOnly"));
    const { info, report, edit } = await apiJson(`/api/script?${tabQuery(tab)}`, postJson({ script }));
    if (edit && report.ops_applied) await acceptEdit(tab, edit, info);
    return { report, edit };
  };
  return (tab.editQueue = tab.editQueue.then(send, send));
}

function scriptDialog(value = "") {
  let tab = canCadEdit(cur()) ? cur() : null;
  const input = el("textarea", { value, required: true, rows: 10, spellcheck: false });
  drawingDialog("scriptTitle", [
    el("p", { className: "hint", textContent: tab?.info.file ?? t("pdfNewTab") }),
    field("scriptCommands", input),
  ], "scriptRun", async () => {
    tab ??= await newBlank();
    const { report } = await runScript(tab, input.value);
    if (cur() === tab && report.ops_applied) {
      setTool("cad");
      fitView();
    }
    toast(t("scriptDone", { n: report.commands_run }));
  });
}

function publishDialog() {
  const tab = cur();
  const layouts = tab?.info.layouts ?? [];
  const sheets = [{ name: "Model", has_content: !layouts.some((l) => l.has_content) }, ...layouts].map(({ name, has_content }) =>
    check(name === "Model" ? t("layoutModel") : name, el("input", { type: "checkbox", value: name, checked: has_content })));
  const list = el("div", { className: "cad-list", hidden: !tab }, ...sheets);
  const scopes = [...(tab ? [["tab", t("currentDrawing")]] : []), ...(workspace.folder ? [["folder", t("openFolder")]] : [])];
  const scope = choice(scopes, scopes[0][0], (v) => (list.hidden = v === "folder"));
  const custom = el("input", { placeholder: "420x297mm", ariaLabel: t("paperCustom"), hidden: true });
  const paper = choice([...["A0", "A1", "A2", "A3", "A4", "Letter"].map((v) => [v.toLowerCase(), v]), ["custom", t("paperCustom")]], "a3",
    (v) => { custom.hidden = v !== "custom"; custom.required = !custom.hidden; });
  const auto = ["auto", t("plotAuto")];
  const orientation = choice([auto, ["landscape", t("landscape")], ["portrait", t("portrait")]], "auto");
  const style = choice([auto, ["none", t("plotNone")], ["monochrome", t("plotMono")], ["grayscale", t("plotGray")],
    ...optionsOf(workspace.plot_styles ?? [])], "auto");
  const scale = scaleControl();
  drawingDialog("cadPUBLISH", [field("plotScope", scope), list, pair(field("paperSize", paper), field("orientation", orientation)),
    custom, pair(scale.node, field("plotStyle", style))], "publishPdf", async () => {
    const folder = scope.value === "folder";
    const selected = folder ? [] : [...list.querySelectorAll(":checked")].map((item) => item.value);
    if (!folder && !selected.length) throw new Error(t("pickSheets"));
    const turn = orientation.value;
    let fit = paper.value + (turn === "auto" ? "" : ":" + turn);
    if (paper.value === "custom") {
      const dims = custom.value.trim().match(/^([\d.]+)\s*[x×]\s*([\d.]+)\s*mm$/i);
      if (!dims || !(+dims[1] > 0 && +dims[2] > 0)) throw new Error(t("paperCustom"));
      let [, w, h] = dims;
      if (turn !== "auto" && (turn === "landscape") !== (+w > +h)) [w, h] = [h, w];
      fit = `${w}x${h}mm`;
    }
    await Promise.all((folder ? [...tabsMap.values()] : [tab]).map((item) => item.editQueue.catch(() => {})));
    const res = await api("/api/publish", postJson({ scope: scope.value, tab: folder ? undefined : tab.id, layouts: selected,
      fit, scale: scale.value(), plot_style: style.value, lang: getLang() }));
    download(await res.blob(), (folder ? workspace.folder.label : stemOf(tab)) + "-publish.pdf");
  }, "publish-dlg");
}

function blockDialog(tab, handles, base_point) {
  const name = el("input", { required: true });
  const keep = el("input", { type: "checkbox" });
  const defs = el("div");
  const add = buttonFor("addAttdef", () => {
    const row = el("div", { className: "cad-list" });
    const remove = buttonFor("removeRow", () => row.remove());
    row.append(pair(field("attrTag", el("input", { required: true })), field("attrPrompt", el("input"))),
      pair(field("attrDefault", el("input")), field("cadHeight", numeric(2.5))),
      pair(field("attrX", numeric(0)), field("attrY", numeric(-5 * defs.children.length))),
      check(t("attrInvisible"), el("input", { type: "checkbox" })), remove);
    defs.append(row);
  });
  drawingDialog("cadB", [field("blockSelectAria", name), check(t("keepSource"), keep), defs, add], "cadB", async () => {
    const attdefs = [...defs.children].map((row) => {
      const [tag, prompt, value, height, x, y, invisible] = row.querySelectorAll("input");
      return { tag: tag.value, prompt: prompt.value, default_value: value.value, height: +height.value,
        pos: [+x.value, +y.value], invisible: invisible.checked };
    });
    await editTab(tab, "", [{ op: "create_block", name: name.value.trim(), handles, base_point, attdefs, keep_source: keep.checked }]);
  });
}

function insertDialog(tab, pos) {
  const blocks = tab.info.blocks ?? [];
  if (!blocks.length) return toast(t("noBlocks"));
  const attrs = el("div");
  const display = (name) => {
    const { attdefs } = blocks.find((b) => b.name === name);
    attrs.replaceChildren(...attdefs.map(({ tag, prompt, default_value }) => {
      const input = el("input", { value: default_value });
      input.dataset.tag = tag;
      return el("label", { className: "field" }, el("span", { textContent: prompt || tag }), input);
    }));
  };
  const block = choice(optionsOf(blocks.map((b) => b.name)), blocks[0].name, display);
  display(block.value);
  drawingDialog("cadI", [field("blockSelectAria", block), attrs], "cadI", () => {
    const attr_values = [...attrs.querySelectorAll("input")].map(({ dataset, value }) => ({ tag: dataset.tag, value }));
    return editTab(tab, "", [{ op: "insert_block", name: block.value, pos, attr_values }]);
  });
}

function wblockDialog(tab) {
  const handles = [...tab.sel.keys()];
  const items = optionsOf((tab.info.blocks ?? []).map((b) => b.name));
  if (handles.length) items.unshift(["", t("selection")]);
  if (!items.length) return toast(t("cadAskSelect"));
  const source = choice(items, items[0][0]);
  const format = choice([["dxf", "DXF"], ["dwg", "DWG"]], "dxf");
  drawingDialog("cadWBLOCK", [field("blockSelectAria", source), field("fileFormat", format)], "exportBtn", async () => {
    const data = source.value ? { block: source.value } : { handles };
    const res = await api(`/api/wblock?${tabQuery(tab)}`, postJson({ ...data, format: format.value }));
    download(await res.blob(), `${source.value || stemOf(tab) + "-block"}.${format.value}`);
    showDwgDiagnostics(res);
  });
}

const queryFields = { layer: "propLayer", kind: "fieldKind", block_name: "blockSelectAria", color_aci: "propColor",
  linetype: "propLinetype", attr_tag: "attrTag", attr_value: "attrValue" };

function queryDialog(tab) {
  const inputs = Object.entries(queryFields).map(([name, label]) => field(label, el("input", name === "color_aci"
    ? { name, type: "number", min: 1, max: 255, placeholder: "ACI 1–255" } : { name })));
  drawingDialog("cadQSELECT", inputs, "selectAllMatches", async () => {
    const page = new URLSearchParams({ tab: tab.id });
    for (const { lastChild: input } of inputs) if (input.value.trim()) page.set(input.name, input.value.trim());
    const handles = new Set();
    let offset = 0;
    for (;;) {
      page.set("offset", offset);
      const { entities, has_more } = await apiJson(`/api/query?${page}`);
      for (const item of entities) handles.add(item.edit_handle ?? item.handle);
      if (!has_more || !entities.length) break;
      offset += entities.length;
    }
    tab.sel.clear();
    tab.selProps.clear();
    for (const handle of handles) selectEntity(tab, await gripsOf(tab, handle));
    showCadProps(false);
    renderInspector();
    requestPaint();
    toast(t("cadPropsCount", { n: handles.size }));
  });
}

async function auditDialog(tab, fix = false) {
  const audit = async () => {
    const { report, info, edit } = await apiJson(`/api/audit?${tabQuery(tab)}`, postJson({ fix }));
    if (edit) await acceptEdit(tab, edit, info);
    return report;
  };
  const report = await (tab.editQueue = tab.editQueue.then(audit, audit));
  const summary = el("p", { textContent: t("auditCounts", report) });
  const issues = report.issues.map((issue) => el("p", { textContent: `${issue.handle} · ${issue.code} · ${issue.detail}` }));
  drawingDialog("cadAUDIT", [summary, el("div", { className: "cad-list", hidden: !issues.length }, ...issues)],
    !fix && issues.length ? "auditFix" : "closeAria", () => !fix && issues.length ? auditDialog(tab, true) : undefined);
}

/** Download names of the exports, after the name of the drawing or folder. */
const EXPORTS = {
  diff_pdf: "-diff.pdf", diff_xlsx: "-diff.xlsx", takeoff_xlsx: "-takeoff.xlsx", attrs_xlsx: "-attrs.xlsx",
  drawing_pdf: ".pdf", report_docx: "-report.docx", report_pdf: "-report.pdf",
  lint_xlsx: "-lint.xlsx", mesh_stl: ".stl", sheets_pdf: "-sheets.pdf", sheets_xlsx: "-sheets.xlsx",
  tables_xlsx: "-tables.xlsx", diff_docx: "-diff.docx", modified_dxf: "-modified.dxf", modified_dwg: "-modified.dwg",
};

async function exportFile(kind, tab = activeDrawing()) {
  if (kind === "mesh_stl" && tab.model3d?.generatedFromExtrude) {
    return download(new Blob([tab.model3d.generatedStl], { type: "model/stl" }), stemOf(tab) + EXPORTS[kind]);
  }
  const scope = kind === "attrs_xlsx" ? scopeOf(wantedScope) : "tab";
  if (kind.startsWith("report_")) {
    if (tab.pendingPhotos > 0) {
      toast(t("waitPhotos"));
      return;
    }
    // Reports are made from the saved file.
    if (unsaved(tab) && !(await saveMarkup(tab))) return;
  }
  // The edited drawing is written with the edits that are still on their way, whether or not they succeed.
  if (kind.startsWith("modified_")) await tab.editQueue.catch(() => {});
  // The drawing PDF is of the space in front.
  const layout = kind === "drawing_pdf" && tab.layout !== "Model" ? tab.layout : null;
  const plot = plotStyle ? `&plot_style=${encodeURIComponent(plotStyle)}` : "";
  const query = `kind=${kind}&${scopeQuery(scope, tab)}&lang=${getLang()}${layout ? `&layout=${encodeURIComponent(layout)}` : ""}${plot}`;
  const profile = kind === "lint_xlsx" ? `&profile=${tab.lintProfile}` : "";
  const res = await api(`/api/export?${query}${profile}`, { method: "POST" });
  const stem = scope === "folder" ? workspace.folder.label : stemOf(tab);
  download(await res.blob(), layout ? `${stem}-${layout.replace(/[<>:"/\\|?*]+/g, "_")}.pdf` : `${stem}${EXPORTS[kind]}`);
  showDwgDiagnostics(res);
  track("app", `export:${kind}`);
}

function showDwgDiagnostics(res) {
  // A DWG is written even with table records that have no name, which the header counts.
  const unnamed = Number(res.headers.get("X-Cad-Dwg-Diagnostics"));
  if (unnamed > 0) toast(t("dwgDiagnostics", { n: num(unnamed, 0) }));
}

const stemOf = (tab) => tab.info.file.replace(/\.[^.]+$/, "");

function download(blob, name) {
  const url = URL.createObjectURL(blob);
  el("a", { href: url, download: name }).click();
  setTimeout(() => URL.revokeObjectURL(url), 60_000);
}

/** Download the defects of `tab` as `<stem>.cad-markup.json`, the file `cad` keeps beside a drawing. */
async function exportMarkupJson(tab) {
  // Best-effort save when editable and conflict-free, but never block downloading the in-memory JSON backup.
  if (!transport.crashed && canEditMarkup(tab) && !tab.conflict && unsaved(tab)) {
    try {
      await saveMarkup(tab);
    } catch {
      // Fall through so the user can always rescue their current defects as JSON.
    }
  }
  const json = JSON.stringify(tab.markup.file, null, 2);
  download(new Blob([json], { type: "application/json" }), `${stemOf(tab)}.cad-markup.json`);
  track("app", "export:markup_json");
}

/** The defects of the `.cad-markup.json` text for `tab`, or null when the user keeps them out. Changes nothing. */
function readMarkupJson(tab, text) {
  let candidate;
  try {
    candidate = JSON.parse(text);
  } catch {
    throw new Error(t("jsonReadError"));
  }
  const named = typeof candidate?.unit === "string" && candidate.unit.trim().length > 0;
  if (candidate?.schema_version !== 1 || !Array.isArray(candidate.defects) || !named) {
    throw new Error(t("jsonFormatError"));
  }
  const unit = UNITS[tab.info.unit];
  if (candidate.unit !== unit) {
    throw new Error(t("jsonUnitError", { fileUnit: candidate.unit, drawingUnit: unit }));
  }
  const owner = candidate.drawing_file;
  if (!owner) {
    candidate.drawing_file = tab.info.file;
  } else if (String(owner).toLowerCase() !== tab.info.file.toLowerCase()) {
    if (!confirm(t("jsonOwnerConfirm", { owner }))) return null;
    candidate.drawing_file = tab.info.file;
  }
  const isPoint = (p) => Array.isArray(p) && p.length === 2 && p.every(Number.isFinite);
  const seenIds = new Set();
  for (let i = 0; i < candidate.defects.length; i += 1) {
    const d = candidate.defects[i];
    const ok = d
      && typeof d.id === "string" && d.id && typeof d.code === "string"
      && KIND_CODES.includes(d.kind) && Object.hasOwn(MIN_POINTS, d.geometry)
      && Array.isArray(d.points) && d.points.length >= MIN_POINTS[d.geometry] && d.points.every(isPoint);
    if (!ok) throw new Error(t("jsonBadItem", { n: num(i + 1) }));
    if (seenIds.has(d.id)) throw new Error(t("jsonDupId", { id: d.id }));
    seenIds.add(d.id);
  }
  return candidate;
}

/**
 * Replace the defects of `tab` with those of the `.cad-markup.json` file `picked`. The tab is
 * locked meanwhile, and changes only once the new defects are saved.
 */
async function importMarkupJson(tab, picked) {
  if (!canEditMarkup(tab) || closingTabs.has(tab.id)) return;
  if (unsettled(tab) && !confirm(t("unsaved"))) return;
  tab.locked = true;
  syncMarkupLock(tab, true);
  try {
    const candidate = readMarkupJson(tab, await picked.text());
    if (!candidate) return;
    let clearedPhotos = 0;
    const photoPrefix = `${stemOf(tab)}.cad-photos/`;
    for (const defect of candidate.defects) {
      if (defect.photo_path == null) continue;
      const photoPath = String(defect.photo_path);
      const name = photoPath.startsWith(photoPrefix) ? photoPath.slice(photoPrefix.length) : "";
      if (!name || name.includes("/") || name.includes("\\")) {
        defect.photo_path = null;
        clearedPhotos += 1;
        continue;
      }
      try {
        await api(`/api/photos/${encodeURIComponent(name)}?${tabQuery(tab)}`);
      } catch (e) {
        // Photos stay with the session they were added in: only one that is not here is dropped.
        if (e.status !== 404 && e.status !== 400) throw e;
        defect.photo_path = null;
        clearedPhotos += 1;
      }
    }
    let etag;
    try {
      etag = await putMarkup(tab, tab.markup.etag, candidate);
    } catch (e) {
      if (e.status === 412) {
        tab.conflict = true;
        if (tab.id === activeTabId) $("conflict").hidden = false;
        return;
      }
      throw e;
    }
    if (!tabsMap.has(tab.id)) return;
    pushUndo(tab);
    tab.markup = { etag, file: candidate };
    tab.savedEdits = tab.edits;
    tab.conflict = false;
    tab.selectedId = null;
    if (tab.id === activeTabId) $("conflict").hidden = true;
    const persisted = transport.mode !== "wasm" || (await persistWasmMarkup(tab, structuredClone(candidate), etag)).persisted;
    // The engine has the defects and this browser does not: unsaved, so that leaving the page asks first.
    if (!persisted) edited(tab);
    const loaded = clearedPhotos ? "jsonLoadedNoPhotos" : "jsonLoaded";
    toast(t(persisted ? loaded : "savedBrowserFailed", { n: num(candidate.defects.length) }));
  } finally {
    tab.locked = false;
    // Draws the defects of the tab again, in the inspector and on the drawing.
    syncMarkupLock(tab, false);
  }
}

// ── Inspector ───────────────────────────────────────────────────────────────

function renderInspector() {
  if (!$("byok-drawer").hidden) renderByokSelection();
  const tab = cur();
  const hint = (textContent) => el("p", { className: "hint", textContent });
  if (cur3d()) {
    $("inspector").replaceChildren(...modelDetails(cur3d()));
    syncInspectorVisibility();
    return;
  }
  if (!tab) {
    $("inspector").replaceChildren(el("h2", { textContent: t("inspectorAria") }), hint(t("inspectorEmpty")));
    syncInspectorVisibility();
    return;
  }
  const defect = canEditMarkup(tab) ? selectedDefect(tab) : undefined;
  const content = tab.tool === "cad" && tab.layout !== "Model" ? viewportProps(tab)
    : tab.tool === "cad" ? cadProps(tab) : defect ? defectEditor(tab, defect) : tab.picked ? pickDetails(tab.picked) : defectList(tab);
  if (tab.restoreFailed) {
    content.push(
      hint(tab.markupBlocked),
      el("button", { className: "subtle-btn", textContent: t("reload"), onclick: () => run(() => loadMarkup(tab)) }),
    );
  } else if (tab.markupBlocked) {
    content.push(hint(t("markupBlockedHint")), hint(tab.markupBlocked));
  }
  $("inspector").replaceChildren(...content);
  syncInspectorVisibility();
}

const LINEWEIGHTS = "0.00 0.05 0.09 0.13 0.15 0.18 0.20 0.25 0.30 0.35 0.40 0.50 0.53 0.60 0.70 0.80 0.90 1.00 1.06 1.20 1.40 1.58 2.00 2.11".split(" ");
/** The ACI colors 1 to 7 as the color well shows them. */
const ACI_HEX = ["#ff0000", "#ffff00", "#00ff00", "#00ffff", "#0000ff", "#ff00ff", "#ffffff"];
/** The geometry of one selected entity that the Properties take typed, by the `kind` of its `geom`. */
const GEOM_FIELDS = { line: ["x1", "y1", "x2", "y2"], circle: ["cx", "cy", "r"], text: ["text", "height"], mtext: ["text", "height"] };
/** The lineweights a DWG stores and the linetypes of the drawing as the options of `choice`: an entity may also take either from its layer or its block. */
const lineweightOptions = (entity) => [
  ...(entity ? [["by_layer", "ByLayer"], ["by_block", "ByBlock"]] : []), ["default", "Default"], ...LINEWEIGHTS.map((mm) => [mm, `${mm} mm`]),
];
const linetypeOptions = (tab, entity) =>
  [...(entity ? ["ByLayer", "ByBlock"] : []), ...tab.info.linetypes.filter((name) => !/^by(layer|block)$/i.test(name))].map((name) => [name, name]);

/**
 * A select of `options`, each `[value, label]`, at `value`, whatever its case. A value that is not among them is
 * listed as it is, and null, for entities that differ, reads *VARIES*. `onPick` gets what is chosen.
 */
function choice(options, value, onPick) {
  const at = value === null ? "" : options.find(([v]) => v.toLowerCase() === value.toLowerCase())?.[0] ?? value;
  const extra = value === null ? { value: "", textContent: "*VARIES*", hidden: true, disabled: true } : { value, textContent: value };
  const select = el("select", {}, ...(options.some(([v]) => v === at) ? [] : [el("option", extra)]),
    ...options.map(([v, textContent]) => el("option", { value: v, textContent })));
  select.value = at;
  select.addEventListener("change", () => onPick?.(select.value));
  return select;
}

/** A color as a drawing stores it: the ACI colors 1 to 7 by name, any other from the well as #RRGGBB, and for an entity (`byLayer`) that of its layer or block. */
function colorControl(value, onPick, byLayer) {
  const aci = t("cadColors").split(",").map((name, i) => [`aci:${i + 1}`, `${i + 1} ${name}`]);
  const hex = /^#[0-9a-f]{6}$/i.test(value) ? value : ACI_HEX[value?.slice(4) - 1] ?? "#000000";
  const well = el("input", { type: "color", value: hex, title: t("cadColorCustom") });
  well.addEventListener("change", () => onPick(well.value.toUpperCase()));
  return el("div", { className: "color-pick" }, choice([...(byLayer ? [["by_layer", "ByLayer"], ["by_block", "ByBlock"]] : []), ...aci], value, onPick), well);
}

/** The edit that the typed geometry field `key` of the Properties stands for, with `v` reading the fields: a grip moved, or a text changed. */
const geomOp = (key, v) =>
  (key === "text" || key === "height" ? { op: "edit_text", text: v("text"), height: v("height") }
    : key === "r" ? { op: "move_grip", grip_index: 1, x: v("cx") + v("r"), y: v("cy") }
    : key[0] === "c" ? { op: "move_grip", grip_index: 0, x: v("cx"), y: v("cy") }
    : { op: "move_grip", grip_index: key[1] - 1, x: v(`x${key[1]}`), y: v(`y${key[1]}`) });

/**
 * The Properties of CAD mode: the layer, color, lineweight and linetype of what is selected, each sent alone as it is
 * changed, and for one entity the geometry or the text that can be typed.
 */
function cadProps(tab) {
  const handles = [...tab.sel.keys()].filter((handle) => tab.selProps.get(handle));
  const all = handles.map((handle) => tab.selProps.get(handle));
  const field = (label, input) => el("label", { className: "field" }, el("span", { textContent: label }), input);
  const nodes = [el("h2", { textContent: all.length ? t("cadPropsCount", { n: num(all.length, 0) }) : t("inspectorAria") })];
  if (!all.length) return [el("section", { id: "cad-props" }, ...nodes, el("p", { className: "hint", textContent: t("cadPropsEmpty") }))];
  const shared = (key) => (all.every((props) => props[key] === all[0][key]) ? all[0][key] : null);
  // The panel is drawn again after an edit, and after one that was refused, with what the entities now have.
  const sending = (edit) => run(async () => {
    try {
      await edit();
    } finally {
      renderInspector();
      requestPaint();
    }
  });
  const set = (key) => (value) => sending(async () => {
    await editTab(tab, "", [{ op: "set_properties", handles, [key]: value }]);
    for (const props of all) props[key] = value;
  });
  nodes.push(
    field(t("propLayer"), choice(tab.info.layers.map(({ name }) => [name, name]), shared("layer"), set("layer"))),
    field(t("propColor"), colorControl(shared("color"), set("color"), true)),
    field(t("propLineweight"), choice(lineweightOptions(true), shared("lineweight"), set("lineweight"))),
    field(t("propLinetype"), choice(linetypeOptions(tab, true), shared("linetype"), set("linetype"))),
  );
  if (all.length === 1) {
    for (const { tag, value } of all[0].attributes ?? []) {
      const input = el("input", { value });
      input.onchange = () => sending(async () => {
        const handle = handles[0];
        await editTab(tab, "", [{ op: "edit_attributes", handle, attr_values: [{ tag, value: input.value }] }]);
        selectEntity(tab, await gripsOf(tab, handle));
      });
      nodes.push(field(tag, input));
    }
  }
  const { geom } = all[0];
  const keys = all.length === 1 && geom ? GEOM_FIELDS[geom.kind] : [];
  // An arc is read here and reshaped by its grips.
  if (!keys) nodes.push(rows(Object.entries(geom).filter(([key]) => key !== "kind").map(([key, value]) => [key, num(value)])));
  const inputs = Object.fromEntries((keys ?? []).map((key) => [key, el("input", key === "text" ? { value: geom.text } : { type: "number", step: "any", value: geom[key] })]));
  const v = (key) => (key === "text" ? inputs.text.value : Number(inputs[key].value));
  for (const [key, input] of Object.entries(inputs)) {
    // A field left empty goes back to what the entity has.
    input.addEventListener("change", () => sending(async () => {
      if (!input.value) return;
      await editTab(tab, "", [{ handle: handles[0], ...geomOp(key, v) }]);
      selectEntity(tab, await gripsOf(tab, handles[0]));
    }));
  }
  const labels = { text: t("propText"), height: t("cadHeight") };
  nodes.push(el("div", { className: "pair" }, ...Object.entries(inputs).map(([key, input]) => field(labels[key] ?? key, input))));
  return [el("section", { id: "cad-props" }, ...nodes)];
}

async function attributeEditor() {
  const tab = cur();
  const picked = tab.picked?.edit_handle ?? tab.picked?.handle;
  if (picked && tab.tool !== "cad") {
    tab.sel.clear();
    selectEntity(tab, await gripsOf(tab, picked));
  }
  if (cur() !== tab) return;
  cadCmd = null;
  showCadProps(false);
  renderInspector();
}

/** PR opens the inspector on the Properties of CAD mode, and Ctrl+1 there shows or hides it. Once shown, its first field takes the keys. */
function showCadProps(toggle) {
  if (cur().tool !== "cad") {
    setTool("cad");
    toggle = false;
  }
  if (toggle || document.body.classList.contains("inspector-hidden")) toggleInspector();
  $("cad-props")?.querySelector("select, input")?.focus();
}

/** LA of CAD mode: the layers of the drawing itself, where the Layers panel only shows and hides them in this page. */
function openLayerMgr() {
  renderLayerMgr(cur());
  $("layer-mgr").showModal();
}

/** Send one layer edit of the manager, which then lists the layers as the drawing has them, with why the edit was refused when it was. */
async function layerEdit(tab, op) {
  const error = await editTab(tab, "", [op]).then(() => "", (e) => e.message);
  renderLayerMgr(tab);
  $("layer-mgr-error").textContent = error;
  $("layer-mgr-error").hidden = !error;
}

/** The rows of the Layer Properties Manager. On and Freeze here are the flags the drawing is saved with, not the boxes of the Layers panel. */
function renderLayerMgr(tab) {
  const upsert = (name, key) => (value) => layerEdit(tab, { op: "upsert_layer", name, [key]: value });
  const flag = (checked, title, send) => {
    const box = el("input", { type: "checkbox", checked, title });
    box.addEventListener("change", () => send(box.checked));
    return box;
  };
  const cell = (node) => el("td", {}, node);
  $("layer-mgr-error").hidden = true;
  $("layer-mgr-rows").replaceChildren(...tab.info.layers.map(({ name, doc_on, frozen, color, lineweight, linetype }) => el("tr", {},
    cell(name),
    cell(flag(doc_on, t("layerOn"), upsert(name, "on"))),
    cell(flag(frozen, t("layerFreeze"), upsert(name, "frozen"))),
    cell(colorControl(color, upsert(name, "color"), false)),
    cell(choice(lineweightOptions(false), lineweight, upsert(name, "lineweight"))),
    cell(choice(linetypeOptions(tab, false), linetype, upsert(name, "linetype"))),
    cell(el("button", { className: "text-btn", textContent: t("layerDelete"), disabled: name === "0", onclick: () => layerEdit(tab, { op: "delete_layer", name }) })),
  )));
}

/** What the inspector says of a 3D model, and of the part picked in it. */
function modelDetails(model) {
  const { stats, unit } = model;
  const size = (b) => `${num(b.max_x - b.min_x)} × ${num(b.max_y - b.min_y)} × ${num(b.max_z - b.min_z)} ${unit}`;
  const content = [el("h2", { textContent: t("modelHeading") }), rows([
    [t("propFormat"), model.format.toUpperCase()],
    [t("propUnit"), `${unit}${model.unitAssumed ? t("unitAssumed") : ""}`],
    [t("propSize"), size(model.bbox)],
    [t("propSurface"), `${num(stats.area)} ${unit}²`],
    [t("propVolume"), stats.volume === null ? "–" : `${num(stats.volume)} ${unit}³`],
    [t("propParts"), num(stats.parts, 0)],
    [t("propTriangles"), num(stats.triangles, 0)],
  ])];
  const part = model.parts.find((p) => p.id === model.selectedPartId);
  if (part) {
    content.push(el("h2", { textContent: t("partHeading") }), rows([
      [t("propPart"), part.name],
      [t("propTriangles"), num(part.triangles, 0)],
      [t("propDimensions"), size(part.bbox)],
    ]));
  }
  // STEP and IGES are read by an LGPL library, whose notices come with it.
  if (model.format !== "stl") {
    content.push(el("p", { className: "hint" },
      el("a", { className: "quiet-link", href: OCCT_NOTICE, target: "_blank", rel: "noopener", textContent: t("thirdPartyLicenses") })));
  }
  return content;
}

function defectList(tab) {
  const { defects } = tab.markup.file;
  if (!defects.length) {
    return [
      el("h2", { textContent: t("inspectorAria") }),
      el("p", { className: "hint", textContent: t("inspectorPickHint") }),
    ];
  }
  const item = (d) => el("li", {}, el("button", {
    onclick: () => {
      setLayout(tab, "Model");
      flight += 1;
      [tab.cam.x, tab.cam.y] = d.points[0];
      cameraChanged();
      selectDefect(d.id);
    },
  }, el("span", { textContent: `${d.code} ${kindLabel(d.kind)}${d.member ? ` · ${d.member}` : ""}` }), chevronIcon()));
  return [
    el("h2", { textContent: t("defectsCount", { n: num(defects.length, 0) }) }),
    el("ul", { className: "defect-list" }, ...defects.map(item)),
  ];
}

function pickDetails(hit) {
  if (!hit.bbox) return [rows([[t("propType"), hit.kind ?? hit.type], [t("propHandle"), hit.handle]])];
  const { min_x, min_y, max_x, max_y } = hit.bbox;
  const entries = [
    [t("propType"), hit.type],
    [t("propLayer"), hit.layer],
    [t("propHandle"), hit.handle],
    [t("propSize"), `${num(max_x - min_x)} × ${num(max_y - min_y)} ${cur().info.unit}`],
    [t("propPos"), `${num(min_x)}, ${num(min_y)}`],
  ];
  if (hit.length > 0) entries.push([t("propLength"), lengthLabel(hit.length)]);
  if (hit.area > 0) entries.push([t("propArea"), areaLabel(hit.area)]);
  if (hit.text !== undefined) entries.push([t("propText"), hit.text]);
  if (hit.diff_status) entries.push([t("propDiff"), diffLabel(hit.diff_status)]);
  const dynamic = Array.isArray(hit.dynamic_props) ? hit.dynamic_props.map(({ name, value }) => [name, value]) : [];
  const copyBtn = el("button", {
    type: "button",
    className: "text-btn",
    textContent: t("copyProps"),
    onclick: () => {
      const text = [...entries, ...dynamic].map(([k, v]) => `${k}: ${v}`).join("\n");
      navigator.clipboard?.writeText(text).then(() => toast(t("copiedProps")), () => {});
    },
  });
  const details = [el("h2", {}, el("span", { textContent: t("entityHeading") }), copyBtn), rows(entries)];
  if (dynamic.length > 0) details.push(el("h2", { textContent: t("dynamicPropsHeading") }), rows(dynamic));
  return details;
}

function defectEditor(tab, defect) {
  const field = (label, input) => el("label", { className: "field" }, el("span", { textContent: label }), input);
  const bind = (input, key, read) => {
    input.value = defect[key] ?? "";
    // All that is typed into a field before it is left is one step to go back.
    let kept = false;
    input.addEventListener("input", () => {
      if (!canEditMarkup(tab)) return;
      if (!kept) pushUndo(tab);
      kept = true;
      defect[key] = read(input.value);
      edited(tab, defect);
      requestPaint();
    });
    input.addEventListener("change", () => (kept = false));
    return input;
  };
  const text = (label, key) => field(label, bind(el("input"), key, String));
  const number = (label, key, step = "any") =>
    field(label, bind(el("input", { type: "number", min: 0, step }), key, (v) => (v === "" ? null : Number(v))));
  const kinds = KIND_CODES.map((kind) => el("option", { value: kind, textContent: `${kind} ${kindLabel(kind)}` }));
  const photo = el("input", { type: "file", accept: "image/jpeg,image/png" });
  photo.addEventListener("change", () => {
    if (photo.files[0]) run(() => uploadPhoto(tab, defect, photo.files[0]));
  });

  const nodes = [
    el("h2", {}, t("defectHeading"), el("span", { className: "actions" },
      el("button", { textContent: t("defectListBtn"), onclick: () => selectDefect(null) }))),
    el("div", { className: "pair" },
      text(t("fieldCode"), "code"),
      field(t("fieldKind"), bind(el("select", {}, ...kinds), "kind", String))),
    text(t("fieldMember"), "member"),
    el("div", { className: "pair" },
      number(t("fieldWidth"), "width_mm"),
      number(t("fieldLength"), "length_m"),
      number(t("fieldArea"), "area_m2"),
      number(t("fieldCount"), "count_ea", 1)),
    field(t("fieldMemo"), bind(el("textarea", { rows: 3 }), "memo", String)),
    text(t("fieldInspector"), "inspector"),
  ];
  if (defect.photo_path) {
    const image = el("img", { className: "photo", alt: t("fieldPhotoAlt") });
    nodes.push(image);
    run(() => showPhoto(tab, defect.id, image, defect.photo_path));
  }
  nodes.push(
    field(t(defect.photo_path ? "fieldPhotoReplace" : "fieldPhotoAdd"), photo),
    el("button", { className: "danger", textContent: t("deleteDefect"), onclick: deleteSelected }),
  );
  return nodes;
}

/** Images need the Authorization header too, so they are fetched rather than linked. */
async function showPhoto(tab, defectId, image, photoPath) {
  const name = encodeURIComponent(photoPath.split("/").at(-1));
  const photo = await (await api(`/api/photos/${name}?${tabQuery(tab)}`)).blob();
  if (tab.id !== activeTabId || tab.selectedId !== defectId || !image.isConnected) return;
  const url = URL.createObjectURL(photo);
  image.onload = () => URL.revokeObjectURL(url);
  image.src = url;
}

// ── Layers, takeoff, Diff ───────────────────────────────────────────────────

function visibilityChanged(tab) {
  tab.pickSeq += 1;
  tab.picked = null;
  if (!tab.selectedId) renderInspector();
  requestPaint();
  refresh(tab);
}

/** The layers of the drawing in front or, for a 3D model, its parts in their place. */
function renderLayers(tab) {
  const model = cur3d();
  const [title, filterAria] = model ? ["parts", "partFilterAria"] : ["layers", "layerFilterAria"];
  $("layers-title").dataset.i18n = title;
  $("layers-title").textContent = t(title);
  $("layer-filter").dataset.i18nAria = filterAria;
  $("layer-filter").setAttribute("aria-label", t(filterAria));
  $("layers-on").disabled = $("layers-off").disabled = $("layer-filter").disabled = !tab && !model;
  // The XREFs and the images that the drawing names and that were not sent with it.
  const { unresolved_xrefs: xrefs = [], unresolved_images: images = [] } = (!model && tab?.info) || {};
  const missing = [...new Set([...xrefs.map((xref) => xref.path || xref.block), ...images])];
  $("missing-refs").hidden = !missing.length;
  $("missing-refs").textContent = t("missingRefs", { files: missing.join(", ") });
  const filter = $("layer-filter").value.trim().toLowerCase();
  const shown = (model?.parts ?? tab?.layers ?? []).filter((l) => l.name.toLowerCase().includes(filter));
  $("layers").replaceChildren(...shown.map((layer) => {
    const box = el("input", { type: "checkbox", checked: model ? layer.visible !== false : layer.on });
    box.addEventListener("change", () => {
      if (model) {
        layer.visible = box.checked;
        viewer3d.redraw();
        return;
      }
      layer.on = box.checked;
      setIsolated(tab, null);
      visibilityChanged(tab);
    });
    const dot = el("span", { className: "dot" });
    dot.style.background = model ? `rgb(${(layer.color ?? PART_COLOR).map((v) => Math.round(v * 255)).join(" ")})` : layer.color;
    return el("li", {}, el("label", { title: layer.name }, box, dot,
      el("span", { className: "name", textContent: layer.name })));
  }));
}

function setAllLayers(on) {
  const model = cur3d();
  if (model) {
    for (const part of model.parts) part.visible = on;
    renderLayers(null);
    viewer3d.redraw();
    return;
  }
  const tab = cur();
  if (!tab) return;
  for (const layer of tab.layers) layer.on = on;
  setIsolated(tab, null);
  renderLayers(tab);
  visibilityChanged(tab);
}

function setIsolated(tab, next) {
  tab.isolated = next;
  renderIsolation(tab);
}

/** Mark the layer that is shown alone in the takeoff and in the status bar. */
function renderIsolation(tab) {
  const name = tab?.isolated?.name;
  for (const row of document.querySelectorAll("#takeoff .click-row")) {
    const button = row.querySelector("button");
    const active = button.textContent === name;
    row.classList.toggle("is-isolated", active);
    button.setAttribute("aria-pressed", active);
  }
  $("iso-pill").hidden = !name;
  $("iso-name").textContent = name ?? "";
}

/** Show only the layer `name`, or go back to the earlier visibility when it already is alone. */
function toggleIsolation(name) {
  const tab = cur();
  const { layers, isolated } = tab;
  const saved = isolated?.saved ?? new Map(layers.map((l) => [l.name, l.on]));
  const restore = isolated?.name === name;
  for (const layer of layers) layer.on = restore ? saved.get(layer.name) : layer.name === name;
  setIsolated(tab, restore ? null : { name, saved });
  renderLayers(tab);
  visibilityChanged(tab);
}

function renderTakeoff(tab) {
  const { layers: quantities, blocks } = tab?.info.takeoff ?? { layers: [], blocks: [] };
  const toM = tab?.info.unit_to_m;
  const metric = (value) => value === 0
    ? el("td", { className: "num zero", textContent: "–" })
    : el("td", { className: "num", textContent: value.toLocaleString(locale(), { minimumFractionDigits: 2, maximumFractionDigits: 2 }) });
  const count = (value) => el("td", { className: "num", textContent: num(value, 0) });
  const head = el("tr", {}, el("th", { textContent: t("takeoffLayer") }),
    el("th", { className: "num", textContent: t("takeoffLength") }), el("th", { className: "num", textContent: t("takeoffArea") }));
  const layerRow = (l) => el("tr", {
    className: "click-row", title: t("takeoffIsolateTitle"), onclick: () => toggleIsolation(l.layer),
  }, el("td", {}, el("button", { textContent: l.layer })),
  metric(l.total_length * toM), metric(l.total_area * toM * toM));
  const blockRow = (b) => el("tr", {}, el("td", { textContent: b.block_name }), count(b.count));
  $("takeoff").replaceChildren(
    el("table", { hidden: !tab }, head, ...quantities.map(layerRow)),
    el("details", { hidden: !blocks.length }, el("summary", { textContent: t("takeoffBlocks") }), el("table", {}, ...blocks.map(blockRow))),
  );
  $("takeoff-export").hidden = !tab;
  const maxArea = quantities.reduce((best, l) => Math.max(best, l.total_area * toM * toM), 0);
  const badge = $("wf-takeoff-badge");
  if (tab && maxArea >= 0.1) {
    badge.textContent = `${num(maxArea, maxArea >= 10 ? 0 : 1)}㎡`;
    badge.hidden = false;
  } else if (tab && quantities.length) {
    badge.textContent = `${num(quantities.length, 0)}`;
    badge.hidden = false;
  } else {
    badge.hidden = true;
  }
  renderIsolation(tab);
}

/** A row of a side list that goes somewhere: `meta` in small above `value`, with optional numbered badge. */
function jumpItem(meta, value, onclick, badgeNum = null) {
  const btn = el("button", {
    onclick: (e) => {
      const list = e.currentTarget.closest(".jump-list");
      if (list) for (const b of list.querySelectorAll("button.is-selected-item")) b.classList.remove("is-selected-item");
      e.currentTarget.classList.add("is-selected-item");
      onclick(e);
    },
  },
  ...(badgeNum !== null ? [el("span", { className: "jump-num", textContent: String(badgeNum) })] : []),
  el("span", { className: "body" },
    el("span", { className: "meta" }, ...meta),
    el("span", { className: "value", textContent: value })),
  chevronIcon());
  return el("li", {}, btn);
}

/** A box around `(x, y)` that shows what is there, in a space of the extent `world`. */
function nearBox(world, toM, x, y, isPaper = false) {
  const extent = Math.max(world.max_x - world.min_x, world.max_y - world.min_y);
  // At least 250 mm to each side, and of a sheet more of it but at least 100 mm: a title block is read whole.
  const half = isPaper ? Math.max(extent * 0.15, 0.1 / toM) : Math.max(extent * 0.035, 0.25 / toM);
  return { min_x: x - half, min_y: y - half, max_x: x + half, max_y: y + half };
}

/** A box that shows all of the changed text `c`, or what is around its point when it has no extent. */
function textChangeBox(info, { bbox, x, y }) {
  if (!bbox) return nearBox(info.world_bbox, info.unit_to_m, x, y);
  const pad = Math.max(bbox.max_x - bbox.min_x, bbox.max_y - bbox.min_y, 0.5 / info.unit_to_m) * 0.5;
  return { min_x: bbox.min_x - pad, min_y: bbox.min_y - pad, max_x: bbox.max_x + pad, max_y: bbox.max_y + pad };
}

function focusTextChange(tab, index) {
  const c = tab.info.text_changes?.[index];
  if (!c) return;
  tab.selectedChangeIdx = index;
  setLayout(tab, "Model");
  flyTo(tab, textChangeBox(tab.info, c));
  // A row is the change it names, whichever rows the status chips leave around it.
  for (const b of $("change-list").querySelectorAll("button")) {
    b.classList.toggle("is-selected-item", Number(b.dataset.change) === index);
  }
  requestPaint();
}

/** The statuses of a change that the chips of the diff bar show or hide: see toggleDiffStatus. */
const DIFF_STATUSES = ["added", "removed", "modified", "layer_changed"];
const textChangeStatus = (c) => (c.old_text === null ? "added" : c.new_text === null ? "removed" : "modified");
/** Whether a cluster has a change of a status that is shown. */
const clusterShown = (tab, c) => DIFF_STATUSES.some((status) => tab.diffStatuses.has(status) && c[status] > 0);

/** The changed texts and the areas of changes that the status chips show, each under the number it has among all of them. */
function renderCompare(tab) {
  const { text_changes: changes = [], clusters = [] } = tab?.info ?? {};
  const shownChanges = changes.map((c, i) => [c, i]).filter(([c]) => tab.diffStatuses.has(textChangeStatus(c)));
  const shownClusters = clusters.map((c, i) => [c, i]).filter(([c]) => clusterShown(tab, c));
  $("compare-empty").hidden = tab?.info.diff_mode ?? false;
  $("changes").hidden = !changes.length;
  $("zones").hidden = !clusters.length;
  const value = ({ old_text, new_text }) =>
    old_text === null ? `+${new_text}` : new_text === null ? `-${old_text}` : `${old_text} → ${new_text}`;
  $("change-count").textContent = t("countUnit", { n: num(shownChanges.length, 0) });
  $("change-list").replaceChildren(...shownChanges.map(([c, i]) => {
    const li = jumpItem([
      el("span", { className: `kind${c.kind === "DIM" ? " is-dim" : ""}`, textContent: c.kind }),
      el("span", { className: "layer", textContent: c.layer }),
    ], value(c), () => focusTextChange(tab, i), i + 1);
    li.firstChild.dataset.change = i;
    li.firstChild.classList.toggle("is-selected-item", tab.selectedChangeIdx === i);
    return li;
  }));
  $("zone-count").textContent = t("zoneCountUnit", { n: num(shownClusters.length, 0) });
  $("zone-list").replaceChildren(...shownClusters.map(([c, i]) =>
    jumpItem([c.item_count === 1 ? t("zoneChangeOne") : t("zoneChanges", { n: num(c.item_count, 0) })], t("zoneLabel", { id: c.id }), () => showCluster(tab, i))));
}

/** The counts of `lint.summary` of /api/info, each with the severity of the findings it counts and how it is named. */
const LINT_COUNTS = [["errors", "error", "lintErrors"], ["warnings", "warning", "lintWarnings"], ["infos", "info", "lintInfos"]];

const fetchLint = (tab, profile) => apiJson(`/api/lint?${tabQuery(tab)}&profile=${encodeURIComponent(profile)}`);

async function updateLint(tab, profile) {
  const { info } = tab;
  tab.lintProfile = profile;
  try {
    const report = await fetchLint(tab, profile);
    if (tab.info === info && tab.lintProfile === profile) tab.profileLint = report;
  } catch (e) {
    if (tab.info !== info || tab.lintProfile !== profile) return;
    tab.lintProfile = "default";
    tab.profileLint = null;
    throw e;
  } finally {
    if (cur() === tab) renderLint(tab);
  }
}

/** The lint findings of the drawing in front, each going to what it is about. */
function renderLint(tab) {
  $("lint-profile").disabled = !tab;
  $("lint-profile").value = tab?.lintProfile ?? "default";
  const { summary = { total: 0 }, findings = [] } = tab?.profileLint ?? tab?.info.lint ?? {};
  const badge = $("wf-lint-badge");
  badge.textContent = num(summary.total, 0);
  badge.hidden = summary.total === 0;
  $("lint-count").textContent = tab ? t("countUnit", { n: num(summary.total, 0) }) : "";
  // /api/info lists at most 100 findings of a rule: the Excel has them all.
  const note = !tab ? t("lintEmpty") : summary.total === 0 ? t("lintClean") : moreNote(summary.total, findings.length);
  $("lint-note").textContent = note || "";
  $("lint-note").hidden = !note;
  $("lint-chips").hidden = $("lint-list").hidden = !findings.length;
  $("lint-chips").replaceChildren(...LINT_COUNTS.filter(([count]) => summary[count] > 0).map(([count, severity, label]) =>
    el("span", { className: `lint-chip is-${severity}`, textContent: t(label, { n: num(summary[count], 0) }) })));
  $("lint-list").replaceChildren(...findings.map((f) => {
    const li = jumpItem([
      el("span", { className: `kind is-${f.severity}`, textContent: lintTitle(f.rule) }),
      el("span", { className: "layer", textContent: [f.layer, f.layout !== "Model" && f.layout].filter(Boolean).join(" · ") }),
    ], lintMessage(f), () => {
      setLayout(tab, f.layout);
      flyTo(tab, textChangeBox(tab.info, f));
    });
    // A finding of the drawing as a whole, as an assumed unit is, has no place to go to.
    li.firstChild.disabled = !f.bbox;
    return li;
  }));
  $("lint-export").hidden = !tab;
}

// Coordination uses the same Model Space and layer names as the engine.
const COORD_ROLES = [
  "column", "beam", "struct_wall", "slab", "foundation", "grid", "arch_wall", "arch_door", "arch_window",
  "room_boundary", "shaft", "elec_shaft", "elec_room", "escape_stair", "emergency_elevator", "combustible_storage",
  "floor_boundary", "hydrant_excluded", "fire_zone", "fire_wall", "fire_shutter", "fire_pipe", "fire_duct", "hydrant",
  "mech_duct", "mech_pipe", "wet_pipe", "gas_pipe", "gas_meter", "gas_joint", "riser", "elec_tray", "elec_conduit",
  "elec_panel", "elec_meter_switchgear", "elec_switch", "elec_outlet", "ev_charger", "insul", "ignore", "unclassified",
];

function coordText(tag, key, props) {
  const node = el(tag, { ...props, textContent: t(key) });
  node.dataset.i18n = key;
  return node;
}

function premise(name, type = "checkbox", required = false) {
  const label = coordText("span", `coord_${name}`);
  if (type === "checkbox") return el("label", {}, el("input", { name, type }), label);
  const control = Array.isArray(type)
    ? el("select", { name, required }, el("option", { value: "", textContent: "—" }),
      ...type.map((value) => coordText("option", `coord_${value}`, { value })))
    : el("input", { name, type, required });
  if (type === "number") Object.assign(control, { min: 0, step: name === "housing_units" ? 1 : "any" });
  return el("label", {}, label, control);
}

function buildPremises() {
  const heading = (name) => coordText("b", `coord_${name}`);
  const yesNo = ["true", "false"];
  const regions = ["jungbu1", "jungbu2", "nambu"];
  const add = coordText("button", "coordAddInsul", { type: "button", className: "subtle-btn" });
  add.onclick = () => {
    const remove = coordText("button", "coordRemoveInsul", { type: "button" });
    const spec = el("div", { className: "coord-spec" },
      premise("label", "text", true), premise("assembly", ["exterior_wall", "top_roof", "lowest_floor", "heated_interfloor"], true),
      premise("exposure", ["direct", "indirect"], true), premise("residential_apt", yesNo, true),
      premise("underfloor_heating", yesNo), premise("grade", ["ga", "na", "da", "ra"], true),
      premise("thickness_mm", "number", true), remove);
    remove.onclick = () => { spec.remove(); clearCoord(); };
    add.before(spec);
    clearCoord();
    spec.querySelector("input").focus();
  };
  $("coord-premises").replaceChildren(
    heading("project"), premise("floor", "text"), premise("permit_application_date", "date"),
    premise("housing_approval_application_date", "date"), premise("housing_units", "number"),
    heading("routes"), premise("overlay_same_floor_scale_aligned"), premise("shaft_floor_to_floor"),
    premise("services_real_route_confirmed"), premise("risers_through_floor_confirmed"),
    heading("compartment"), premise("article46_1_applies"), premise("centerline_boundary_confirmed"),
    premise("floor_band", ["up_to_10f", "floor11_plus"]), premise("has_auto_extinguishing", yesNo),
    premise("non_combustible_interior_finish", yesNo), premise("no_article46_2_exemption"), premise("hydrant_set_complete"),
    heading("ev"), premise("self_propelled_underground_parking"), premise("ev_kec_2026_applies"),
    premise("ev_same_floor_confirmed"), premise("ev_measurement_origin_confirmed"),
    heading("energy"), premise("energy_region", [...regions, "jeju"]), premise("condensation_region", regions), add,
    heading("plenum"), el("div", { id: "coord-plenum" },
      premise("floor_height_mm", "number"), premise("beam_depth_mm", "number"),
      premise("ceiling_height_mm", "number"), premise("duct_height_mm", "number")));
}

function readPremises() {
  const values = (root) => {
    const data = {};
    for (const input of root.querySelectorAll(":scope > label > [name]")) {
      const { name, type, value } = input;
      if (type === "checkbox") {
        if (input.checked) data[name] = true;
      } else if (value !== "") {
        if (type === "number") data[name] = input.valueAsNumber;
        else if (type === "select-one" && ["true", "false"].includes(value)) data[name] = value === "true";
        else data[name] = value;
      }
    }
    return data;
  };
  const form = $("coord-premises");
  const premises = values(form);
  // serde's snake_case spelling of FloorBand::UpTo10F.
  if (premises.floor_band === "up_to_10f") premises.floor_band = "up_to10_f";
  premises.plenum = values($("coord-plenum"));
  premises.insulation_checks = [...form.querySelectorAll(".coord-spec")].map(values);
  return premises;
}

let coordEditor = null;

function showCoord(show) {
  $("show-lint").setAttribute("aria-pressed", !show);
  $("show-coord").setAttribute("aria-pressed", show);
  $("lint-pane").hidden = $("lint-profile").hidden = $("lint-count").hidden = show;
  $("coord-pane").hidden = !show;
  syncCoord();
  requestPaint();
}

function clearCoord() {
  if (!coordEditor) return;
  const { tab } = coordEditor;
  tab.coord = tab.coordQuery = tab.coordPin = null;
  renderCoord(tab);
}

function invalidateCoord(changed) {
  if (!coordEditor || (changed !== coordEditor.tab && changed.id !== coordEditor.overlayId)) return;
  syncCoord(true);
}

// Bind the form to the pair being reviewed. Switching the base or overlay drops all confirmations.
function syncCoord(reload = false) {
  const tab = cur();
  const available = editableDrawing(tab) && !showingStart;
  $("show-coord").disabled = !available;
  const visible = !$("coord-pane").hidden && sideTab === "lint";
  if (!visible && !coordEditor) return;
  const select = $("coord-overlay-tab");
  const choices = workspace.tabs.filter(({ id, diff_mode }) => id !== tab?.id && !diff_mode && !visibleModel(id));
  if (coordEditor && coordEditor.tab !== tab) select.value = "";
  const overlayId = choices.some(({ id }) => id === select.value) ? select.value : "";
  const samePair = available && coordEditor?.tab === tab && coordEditor.overlayId === overlayId;
  if (reload || !samePair) {
    clearCoord();
    coordEditor = null;
  }
  if (!visible) return;
  select.replaceChildren(el("option", { value: "", textContent: t("coordSingle") }),
    ...choices.map(({ id, file }) => el("option", { value: id, textContent: file })));
  select.value = overlayId;
  select.disabled = !available;
  if (coordEditor) return;
  $("coord-layers").replaceChildren();
  $("coord-roles-confirmed").checked = false;
  $("coord-roles-confirmed").disabled = $("coord-run").disabled = true;
  if (!samePair) buildPremises();
  renderCoord(available ? tab : null);
  if (!available) return;
  const editor = coordEditor = { tab, overlayId };
  run(async () => {
    try {
      const query = new URLSearchParams({ tab: tab.id });
      if (editor.overlayId) {
        query.set("overlay_tab", editor.overlayId);
        if (!tabsMap.has(editor.overlayId)) await loadDrawingTab(editor.overlayId);
        if (editor !== coordEditor) return;
        editor.overlay = tabsMap.get(editor.overlayId);
        if (!editor.overlay) throw new Error(t("coordStale"));
      }
      const layers = await apiJson(`/api/coord-layers?${query}`);
      if (editor !== coordEditor) return;
      editor.layers = layers;
      renderCoordLayers();
      $("coord-roles-confirmed").disabled = $("coord-run").disabled = false;
    } catch (error) {
      if (editor !== coordEditor) return;
      coordEditor = null;
      throw error;
    }
  });
}

// A drawing can have thousands of layers. Build their menus only when the mapping is open.
function renderCoordLayers() {
  if (!$("coord-layers-box").open || !coordEditor?.layers) return;
  const roles = choice(COORD_ROLES.map((role) => [role, t(`role_${role}`)]), COORD_ROLES[0]);
  const rows = [];
  for (const side of ["base", "overlay"]) {
    const layers = coordEditor.layers[side];
    if (!layers.length) continue;
    rows.push(el("b", { textContent: t(side === "base" ? "coordBase" : "coordOverlay") }));
    for (const layer of layers) {
      const select = roles.cloneNode(true);
      select.value = layer.role ?? layer.suggested_role;
      select.onchange = () => {
        layer.role = select.value;
        $("coord-roles-confirmed").checked = false;
        clearCoord();
      };
      const counts = t("coordCounts", { n: layer.entity_count, h: layer.hatch_count });
      rows.push(el("label", {}, el("span", {}, layer.layer, el("small", { textContent: counts })), select));
    }
  }
  $("coord-layers").replaceChildren(...rows);
}

function coordSnapshot({ tab, overlay }) {
  const baseCurrent = drawingSnapshot(tab);
  const overlayCurrent = overlay && drawingSnapshot(overlay);
  return () => baseCurrent() && (!overlayCurrent || overlayCurrent());
}

async function runCoord() {
  const form = $("coord-premises");
  if (!form.checkValidity()) {
    $("coord-premises-box").open = true;
    form.reportValidity();
    return;
  }
  const { tab, overlayId, layers } = coordEditor;
  const overrides = (rows) => rows.map(({ layer, role, suggested_role }) => ({ layer, role: role ?? suggested_role }));
  const options = {
    base_layers: overrides(layers.base), overlay_layers: overrides(layers.overlay),
    roles_confirmed: $("coord-roles-confirmed").checked, premises: readPremises(),
  };
  clearCoord();
  const current = coordSnapshot(coordEditor);
  const body = tab.coordQuery = { overlay_tab: overlayId || undefined, options };
  const report = await apiJson(`/api/coord?${tabQuery(tab)}&lang=${getLang()}`, postJson(body));
  if (body !== tab.coordQuery) return;
  if (!current()) throw new Error(t("coordStale"));
  tab.coord = report;
  renderCoord(tab);
}

function renderCoord(tab) {
  const report = tab?.coord;
  $("coord-scope").textContent = report?.scope_notice ?? t("coordScope");
  $("coord-coverage").textContent = t(tab ? "coordBefore" : "coordNeedDrawing");
  $("coord-origin-alert").hidden = $("coord-breakdown").hidden = $("coord-export").disabled = !report;
  $("coord-revclouds").disabled = true;
  const list = $("coord-list");
  list.replaceChildren();
  requestPaint();
  if (!report) return;
  const { coverage: c, items } = report;
  const shift = c.origin_shift_suspected;
  const alert = $("coord-origin-alert");
  alert.hidden = !shift && !c.overlay_disjoint;
  alert.textContent = [shift && t("coordShift", shift), c.overlay_disjoint && t("coordDisjoint")].filter(Boolean).join(" ");
  const metric = (key, count) => el("span", {}, t(key), " ", el("b", { textContent: count }));
  const unmapped = tab.coordQuery.overlay_tab
    ? `${c.base_unclassified_layers.length} + ${c.overlay_unclassified_layers.length}`
    : c.base_unclassified_layers.length;
  $("coord-coverage").replaceChildren(metric("coordRules", c.rules_run.length), metric("coordEntities", c.checked_entities),
    metric("coordUnmapped", unmapped), metric("coordMissing", c.rules_skipped_missing_premises.length),
    metric("coordGeometry", c.rules_skipped_no_geometry.length),
    el("b", { textContent: t(c.roles_confirmed_by_user ? "coordConfirmed" : "coordProposed") }));
  const skips = (rules) => rules.map(({ rule, reason }) => `${rule} — ${reason}`);
  const parts = [
    ["coordRules", c.rules_run], ["coordMissing", skips(c.rules_skipped_missing_premises)],
    ["coordGeometry", skips(c.rules_skipped_no_geometry)],
    ["coordBase", c.base_unclassified_layers], ["coordOverlay", c.overlay_unclassified_layers],
  ];
  $("coord-breakdown").lastElementChild.replaceChildren(...parts.filter(([, rows]) => rows.length)
    .map(([key, rows]) => el("p", {}, el("b", { textContent: t(key) }), " ", rows.join(", "))));
  const main = [], queries = [], crossings = [];
  for (const item of items) {
    if (item.rule === "service-beam-and-wall-query") crossings.push(item);
    else if (item.kind === "coordination_query") queries.push(item);
    else main.push(item);
  }
  list.append(el("b", { textContent: t("coordItems", { n: items.length }) }));
  for (const item of main) list.append(coordCard(tab, item));
  if (queries.length) list.append(el("b", { textContent: t("coord_coordination_query") }));
  for (const item of queries) list.append(coordCard(tab, item));
  if (crossings.length) {
    const details = el("details", {}, el("summary", { textContent: t("coordBeam", { n: crossings.length }) }));
    for (const item of crossings) details.append(coordCard(tab, item));
    list.append(details);
  }
}

function coordCard(tab, item) {
  const { id, bbox, point } = item;
  const check = el("input", { type: "checkbox", disabled: !bbox, ariaLabel: t("coordCloud", { id }) });
  check.dataset.coordSelect = id;
  const jump = el("button", { className: "jump-num", textContent: id, ariaLabel: t("coordJump", { id }), disabled: !bbox && !point });
  jump.onclick = () => {
    $("coord-list").querySelector('[aria-pressed="true"]')?.setAttribute("aria-pressed", false);
    jump.setAttribute("aria-pressed", true);
    tab.coordPin = item;
    setLayout(tab, "Model");
    const [x, y] = point ?? [];
    flyTo(tab, textChangeBox(tab.info, { bbox, x, y }));
  };
  const card = el("article", {},
    el("header", {}, jump, el("span", { className: "kind", textContent: t(`coord_${item.kind}`) }), el("label", {}, check)),
    el("p", { textContent: item.fact }));
  if (item.missing_info.length) card.append(el("div", { className: "coord-missing" },
    ...item.missing_info.map((textContent) => el("span", { textContent }))));
  card.append(el("p", { textContent: item.question }));
  if (item.consult_trades.length) card.append(el("small", {}, t("coordTrades"), " ",
    item.consult_trades.map((trade) => t(`coord_${trade}`)).join(", ")));
  for (const { authority, clause, effective_date } of item.citations) {
    card.append(el("small", { textContent: [authority, clause, effective_date].filter(Boolean).join(" · ") }));
  }
  return card;
}

function updateCoordClouds() {
  $("coord-revclouds").disabled = !canCadEdit(cur()) || !$("coord-list").querySelector("[data-coord-select]:checked:enabled");
}

function createCoordClouds() {
  const editor = coordEditor;
  const { tab } = editor;
  const body = tab.coordQuery;
  const ids = new Set([...$("coord-list").querySelectorAll("[data-coord-select]:checked")].map((node) => Number(node.dataset.coordSelect)));
  const selected = tab.coord.items.filter((item) => item.bbox && ids.has(item.id)).map(({ id, fingerprint }) => ({ id, fingerprint }));
  const send = async () => {
    if (tab.coordQuery !== body || !canCadEdit(tab)) throw new Error(t("coordStale"));
    const current = coordSnapshot(editor);
    const query = new URLSearchParams({ tab: tab.id, layout: tab.layout, lang: getLang() });
    let res;
    try {
      res = await apiJson(`/api/coord-revclouds?${query}`, postJson({ ...body, selected }));
    } catch (error) {
      if (error.status !== 409) throw error;
      if (tab.coordQuery === body) clearCoord();
      throw new Error(t("coordStale"));
    }
    if (!current()) throw new Error(t("coordStale"));
    if (res.applied > 0 && res.edit != null) await acceptEdit(tab, res.edit, res.info);
  };
  return (tab.editQueue = tab.editQueue.then(send, send));
}

async function exportCoord() {
  const { tab } = coordEditor;
  const current = coordSnapshot(coordEditor);
  const res = await api(`/api/export?kind=coord_xlsx&${tabQuery(tab)}&lang=${getLang()}`, postJson(tab.coordQuery));
  const workbook = await res.blob();
  if (!current()) throw new Error(t("coordStale"));
  download(workbook, `${stemOf(tab)}-coord.xlsx`);
}

// A drawing may be replaced under the same id. Edits advance editSeq before /info returns.
function drawingSnapshot(tab) {
  const { info, editSeq } = tab;
  return () => tabsMap.get(tab.id) === tab && tab.info === info && tab.editSeq === editSeq;
}

/** The sheets found in the drawing in front: each goes to its layout, or to its frame in Model Space. */
function renderSheets(tab) {
  const sheets = tab?.info.sheets ?? [];
  $("sheets").hidden = !sheets.length;
  $("sheets-title").textContent = t("sheetsDetected", { n: num(sheets.length, 0) });
  $("sheet-list").replaceChildren(...sheets.map((s) => jumpItem(
    [[s.scale, s.rev].filter(Boolean).join(" · ")],
    [s.sheet_no, s.title].filter(Boolean).join(" · "),
    () => {
      setLayout(tab, s.layout);
      if (s.layout === "Model") flyTo(tab, s.bbox);
    })));
}

/** The tables found in the drawing in front, table objects and drawn grids alike: each goes to where it is. */
function renderTables(tab) {
  const tables = tab?.info.tables ?? [];
  $("tables").hidden = !tables.length;
  $("tables-title").textContent = t("tablesTitle", { n: num(tables.length, 0) });
  $("table-list").replaceChildren(...tables.map((table, i) => jumpItem(
    [[`${table.rows}×${table.cols}`, table.layout !== "Model" && table.layout,
      t(table.source === "native" ? "tableSourceNative" : "tableSourceGrid")].filter(Boolean).join(" · ")],
    table.title || t("tableUntitled", { n: i + 1 }),
    () => {
      if (table.layout !== tab.layout) setLayout(tab, table.layout, table.bbox);
      else flyTo(tab, table.bbox);
    })));
}

function renderDiffBar(tab) {
  $("diff-revcloud-btn").hidden = !(tab?.mode === "diff" && tab.info.clusters?.length > 0);
  const diff = tab?.info.diff_mode ?? false;
  $("diff-group").hidden = !diff;
  const wfDiff = $("wf-diff-count");
  if (!diff) {
    wfDiff.hidden = true;
    return;
  }
  const { diff_summary: summary, clusters } = tab.info;
  const total = DIFF_STATUSES.reduce((acc, k) => acc + (summary[k] ?? 0), 0);
  wfDiff.textContent = num(total, 0);
  wfDiff.hidden = total === 0;
  const counts = DIFF_STATUSES.filter((status) => summary[status] > 0).map((status) => {
    const chip = el("button", {
      type: "button",
      className: status,
      title: t("diffFilterTitle"),
      textContent: `${diffLabel(status)} ${num(summary[status])}`,
      onclick: () => toggleDiffStatus(tab, status),
    });
    chip.setAttribute("aria-pressed", tab.diffStatuses.has(status));
    return chip;
  });
  if (!counts.length) counts.push(el("span", { className: "none", textContent: t("noChanges") }));
  $("diff-counts").replaceChildren(...counts);
  $("diff-toggle").disabled = !tab.info.world_bbox;
  $("diff-toggle").setAttribute("aria-pressed", tab.layout === "Model" && tab.mode === "diff");
  $("cluster-label").textContent = `${tab.cluster < 0 ? "–" : tab.cluster + 1} / ${clusters.length}`;
  $("cluster-prev").disabled = $("cluster-next").disabled = clusters.length === 0;
  $("swap").disabled = Boolean(tab.locked);
}

/** Show or hide the changes of one status on the canvas, among the pins and in the lists, from what was drawn last. */
function toggleDiffStatus(tab, status) {
  if (!tab.diffStatuses.delete(status)) tab.diffStatuses.add(status);
  renderDiffBar(tab);
  // The chip was made again: the keyboard stays on it.
  $("diff-counts").querySelector(`.${status}`)?.focus();
  renderCompare(tab);
  if (lastCadv && frame) draw(lastCadv, frame, window.devicePixelRatio);
  requestPaint();
}

function showCluster(tab, index) {
  setLayout(tab, "Model");
  tab.cluster = index;
  renderDiffBar(tab);
  fitTo(tab, tab.info.clusters[index], 1.4);
}

function stepCluster(step) {
  const tab = cur();
  const total = tab.info.clusters.length;
  showCluster(tab, tab.cluster < 0 && step < 0 ? total - 1 : (tab.cluster + step + total) % total);
}

// ── Tabs ────────────────────────────────────────────────────────────────────

/** The state of a tab when it is first shown. Rendering it later changes none of this. */
function createTabState(id, info) {
  const byName = new Map([...(info.diff_layers ?? []), ...info.layers].map((l) => [l.name, l]));
  // Layers that no table declares: those of the takeoff, and those only a layout draws on.
  const undeclared = [...info.takeoff.layers.map((l) => l.layer), ...(info.layouts ?? []).flatMap((l) => l.layers ?? [])];
  for (const name of undeclared) {
    if (!byName.has(name)) byName.set(name, { name, color: "#999999", visible: true });
  }
  const layers = [...byName.values()].map((l) => ({ ...l, on: l.visible }));
  layers.sort((a, b) => a.name.localeCompare(b.name, locale(), { numeric: true }));
  /** The space shown: "Model" or a Paper Space layout, the first one when Model Space holds nothing. */
  const layout = !info.world_bbox ? info.layouts?.find((l) => l.has_content !== false)?.name ?? "Model" : "Model";
  /** World point at the stage center and CSS pixels per drawing unit. */
  const cam = fitCam(spaceBbox({ info, layout }));
  return {
    id, info, layers, cam, layout,
    viewMode: "2d", model3d: null, lintProfile: "default",
    fitScale: cam.scale,
    /** The camera and fit scale of each space that was left, by its name. */
    cams: new Map(),
    /** The only layer shown and the visibility to go back to, after a click on its takeoff row. */
    isolated: null,
    mode: info.diff_mode ? "diff" : "normal",
    cluster: -1,
    selectedChangeIdx: -1,
    /** The statuses of changes that are shown: see toggleDiffStatus. */
    diffStatuses: new Set(DIFF_STATUSES),
    tool: "select",
    defectKind: "C",
    markup: { etag: null, file: { defects: [] } },
    /** Whether the defects on disk were read, and if not because they are another drawing's, why. */
    markupReady: false,
    markupLoading: false,
    markupSeq: 0,
    markupBlocked: null,
    locked: false,
    conflict: false,
    /** Counts edits, so that a save knows whether more followed while it ran. */
    edits: 0,
    savedEdits: 0,
    get markupDirty() { return this.edits !== this.savedEdits; },
    pendingPhotos: 0,
    /** The defects before each change that Ctrl+Z goes back to, and those it went back from. */
    undo: [],
    redo: [],
    selectedId: null,
    picked: null,
    /** World point of the attribute or text last jumped to. */
    searchHit: null,
    /** Live `{ box, layout, rotation, label, mutated, fromBox, animStart }` of the agent's current 2D viewport. */
    agentFocus: null,
    /** Defect ids recently added/edited by the agent (`id -> expiresAt`) for highlight rings. */
    agentNewDefects: new Map(),
    /** The decoded raster images of the drawing by their id in `info.images`: see underlay. */
    underlays: new Map(),
    pickSeq: 0,
    /** CAD mode: the grips of the selected entities by their handle and the properties they were read with, the edits sent one after another, and what the last one answered. */
    sel: new Map(),
    selProps: new Map(),
    editQueue: Promise.resolve(),
    dirty: Boolean(info.dirty),
    editSeq: 0,
    draftWrites: Promise.resolve(),
    canUndo: false,
    canRedo: false,
  };
}

const closingTabs = new Set();

async function readMesh(path, init) {
  const body = new Uint8Array(await (await api(path, init)).arrayBuffer());
  const metaLen = new DataView(body.buffer).getUint32(0, true);
  const meta = metaLen ? JSON.parse(new TextDecoder().decode(body.subarray(4, 4 + metaLen))) : null;
  return { meta, stl: body.subarray(4 + metaLen) };
}

function extrudeDialog() {
  const tab = cur();
  const inputs = {};
  const dimension = (name, value) => {
    const input = numeric(value);
    input.name = name;
    inputs[name] = input;
    return field(name, input);
  };
  const slab = el("input", { type: "checkbox", name: "include_slab", checked: true });
  drawingDialog("extrudeTitle", [
    pair(dimension("wall_height_mm", 2800), dimension("wall_thickness_mm", 200)),
    pair(dimension("window_sill_mm", 900), dimension("window_head_mm", 2100)),
    pair(dimension("door_height_mm", 2100), dimension("slab_thickness_mm", 200)),
    check(t("includeSlab"), slab),
  ], "extrude", () => {
    const options = { include_slab: slab.checked };
    for (const [key, input] of Object.entries(inputs)) options[key] = input.valueAsNumber;
    return extrudeDrawing(tab, options);
  });
}

function meshModel(tab, { meta, stl }) {
  return {
    id: tab.id, kind: "3d", file: tab.info.file, ...parseStl(stl, tab.info.file, meta),
    tool: "orbit", edges: true, measurePts: [], selectedPartId: null,
  };
}

async function extrudeDrawing(tab, options) {
  const current = drawingSnapshot(tab);
  const mesh = await readMesh(`/api/extrude-3d?${tabQuery(tab)}`, postJson(options));
  if (!current()) throw new Error(t("drawingChanged"));
  const { meta, stl } = mesh;
  const parsed = meshModel(tab, mesh);
  disposeDrawingModel(tab);
  tab.model3d = { ...parsed, stl, generatedStl: stl, generatedFromExtrude: true, extrudeMeta: meta.extrude };
  switchView(tab, "3d");
  return { file: tab.info.file, ...meta.extrude, parts: parsed.parts.map(({ id, name, triangles }) => ({ id, name, triangles })) };
}

async function drawingModel(tab) {
  if (tab.model3d) return tab.model3d;
  const { info } = tab;
  const mesh = await readMesh(`/api/mesh3d?${tabQuery(tab)}`);
  if (tabsMap.get(tab.id) !== tab || tab.info !== info) return null;
  return tab.model3d ??= meshModel(tab, mesh);
}

function disposeDrawingModel(tab) {
  viewer3d.disposeTab(tab.id);
  if (agentOrbit?.model === tab.model3d) {
    stopAgentOrbit();
    agentOrbit = null;
    viewer3d.setAgentView(null);
  }
  tab.model3d = null;
  tab.viewMode = "2d";
}

function switchView(tab, mode) {
  if (tab.viewMode === mode) return;
  tab.viewMode = mode;
  tab.tool = "select";
  if (tab.id === activeTabId) activateTab(tab.id);
}

/** Load a workspace drawing without changing focus, including for a background camera capture. */
async function loadDrawingTab(id, initialInfo) {
  const info = initialInfo ?? await apiJson(`/api/info?tab=${encodeURIComponent(id)}`);
  if (closingTabs.has(id) || !workspace.tabs.some((tab) => tab.id === id)) return;
  // A second click on the tab may have made it meanwhile.
  if (tabsMap.has(id)) return;
  const tab = createTabState(id, info);
  tabsMap.set(id, tab);
  tab.markupPromise = loadMarkup(tab).catch((e) => toast(e.message));
  if (recoverable(tab)) tab.draftWrites = findDraft(tab);
  return tab;
}

/** Bring a tab of the workspace to the front, reading its drawing the first time. */
async function openTab(id, initialInfo) {
  if (closingTabs.has(id)) return;
  if (visibleModel(id)) {
    if (id !== activeTabId) activateTab(id);
    else if (showingStart) {
      showingStart = false;
      renderActiveTab();
      viewer3d.resize();
    }
    return;
  }
  const fresh = !tabsMap.has(id) && await loadDrawingTab(id, initialInfo);
  if (closingTabs.has(id) || !tabsMap.has(id)) return;
  if (id !== activeTabId) activateTab(id, Boolean(fresh));
  else if (showingStart) {
    showingStart = false;
    renderActiveTab();
    requestPaint();
  }
}

/** Put the tab `id`, or no tab, in front. What the last one left on the stage goes first. */
function activateTab(id, fitInitial = false) {
  if (visibleModel(id) && cur()?.tool === "cad") cur().tool = "select";
  stopReplay2d();
  viewer3d.unmount();
  request?.abort();
  clearTimeout(settleTimer);
  flight += 1;
  for (const pointer of pointers.keys()) {
    if (stage.hasPointerCapture(pointer)) stage.releasePointerCapture(pointer);
  }
  pointers.clear();
  drag = null;
  lastPointer = null;
  cadCmd = null;
  cadSnap = snapNext = null;
  draft = [];
  ruler = newRuler();
  hover = null;
  snap = null;
  frame = null;
  lastCadv = null;
  lastMidClick = null;
  const ctx = canvas.getContext("2d");
  ctx.setTransform(1, 0, 0, 1, 0, 0);
  ctx.clearRect(0, 0, canvas.width, canvas.height);
  grid.getContext("2d").clearRect(0, 0, grid.width, grid.height);
  overlay.replaceChildren();
  activeTabId = id;
  showingStart = !id;
  const model = cur3d();
  if (scopeOf(wantedScope) === "tab") {
    attrsSeq += 1;
    grepSeq += 1;
  }
  if (attrs?.scope === "tab" && attrs.tabId !== id) {
    attrs = null;
    $("attr-table").replaceChildren();
    $("attr-note").textContent = "";
    $("attr-block").hidden = $("attrs-export").hidden = true;
  }
  if (found?.scope === "tab" && found.tabId !== id) {
    found = null;
    $("search-list").replaceChildren();
    $("search-note").textContent = "";
  }
  renderActiveTab();
  if (model) {
    if (!viewer3d.mount(model)) {
      if (activeDrawing()) switchView(activeDrawing(), "2d");
      else run(() => closeTab(model.id));
    }
    return;
  }
  const tab = cur();
  if (!tab) return;
  if (fitInitial) {
    Object.assign(tab.cam, fitCam(spaceBbox(tab)));
    tab.fitScale = tab.cam.scale;
  }
  requestPaint();
  refresh(tab);
}

/** The extent of the space `name` of `tab`: Model Space, or a Paper Space layout. */
function spaceBbox(tab, name = tab.layout) {
  if (name === "Model") return tab.info.world_bbox;
  const paper = tab.info.layouts?.find((l) => l.name === name);
  return paper?.bbox ?? paper?.paper_bbox ?? null;
}

/**
 * Show another space of the tab in front, with the camera it was left with or, for a jump, on `focusBox`.
 * What the last space left on the stage goes first, and so does a defect tool: see canDrawMarkup.
 */
function setLayout(tab, nextLayout, focusBox = null) {
  if (nextLayout === tab.layout) return;
  tab.cams.set(tab.layout, { cam: { ...tab.cam }, fitScale: tab.fitScale });
  flight += 1;
  request?.abort();
  clearTimeout(settleTimer);
  frame = null;
  lastCadv = null;
  const ctx = canvas.getContext("2d");
  ctx.setTransform(1, 0, 0, 1, 0, 0);
  ctx.clearRect(0, 0, canvas.width, canvas.height);
  draft = [];
  ruler = newRuler();
  hover = null;
  lastPointer = null;
  snap = null;
  tab.picked = null;
  tab.selectedId = null;
  tab.searchHit = null;
  tab.pickSeq += 1;
  if (DEFECT_TOOLS.includes(tab.tool) || tab.tool === "cad") tab.tool = "select";
  cadCmd = null;
  tab.sel.clear();
  tab.selProps.clear();
  tab.viewportHandle = null;
  cadSnap = null;
  tab.layout = nextLayout;
  updateCoordClouds();
  const cached = tab.cams.get(nextLayout);
  const home = cached?.cam ?? fitCam(spaceBbox(tab));
  tab.fitScale = cached?.fitScale ?? home.scale;
  // A jump keeps the turn of the space it goes to, never that of the one it leaves.
  Object.assign(tab.cam, focusBox ? fitCam(focusBox, 1.08, home.rot) : home);
  showCoords(tab);
  renderLayoutTabs(tab);
  renderTools();
  renderDiffBar(tab);
  renderInspector();
  requestPaint();
  refresh(tab);
  pushAgentState();
}

const currentPaper = (tab) => tab.info.layouts?.find((l) => l.name === tab.layout);

function layoutAction(tab, op) {
  const old = tab.layout;
  const apply = async (data, next) => {
    await editTab(tab, "", [{ op, ...data }]);
    if (cur() === tab) setLayout(tab, next);
  };
  if (op === "delete_layout") {
    if (confirm(t("layoutRemove", { name: old }))) run(() => apply({ name: old }, "Model"));
    return;
  }
  const name = el("input", { value: op === "rename_layout" ? old : "", required: true });
  drawingDialog(op, [field("layoutName", name)], op, () => {
    const next = name.value.trim();
    const data = op === "add_layout" ? { name: next }
      : op === "copy_layout" ? { source: old, new_name: next } : { old_name: old, new_name: next };
    return apply(data, next);
  });
}

function mview(tab, { pts, shape }) {
  const [a, b] = pts;
  const radius = shape === "C" ? dist(a, b) : 0;
  const xs = pts.map(([x]) => x);
  const ys = pts.map(([, y]) => y);
  const width = shape === "C" ? radius * 2 : Math.max(...xs) - Math.min(...xs);
  const height = shape === "C" ? radius * 2 : Math.max(...ys) - Math.min(...ys);
  const center = shape === "C" ? a : [Math.min(...xs) + width / 2, Math.min(...ys) + height / 2];
  const model = tab.info.world_bbox;
  const view_center = model ? [(model.min_x + model.max_x) / 2, (model.min_y + model.max_y) / 2] : [0, 0];
  const fit = model && Math.max((model.max_x - model.min_x) / width, (model.max_y - model.min_y) / height);
  const scale = scaleControl();
  drawingDialog("cadMVIEW", [scale.node], "cadMVIEW", () => {
    const ratio = scale.value();
    return editTab(tab, "", [{
      op: "add_viewport", layout: tab.layout, center, width, height, view_center,
      scale: ratio === "fit" ? 1 / (fit || 1) : 1 / Number(ratio.slice(2)),
      clip_circle: shape === "C" ? [...a, radius] : undefined, clip_polygon: shape === "P" ? pts : undefined,
    }]);
  });
}

function viewportProps(tab) {
  const viewports = currentPaper(tab)?.viewports ?? [];
  const vp = viewports.find((v) => v.handle === tab.viewportHandle) ?? viewports[0];
  if (!vp) return [el("p", { className: "hint", textContent: t("noViewport") }), buttonFor("cadMVIEW", () => startCad("MVIEW"))];
  const { handle, view_center, twist_deg, scale, frozen_layers = [] } = vp;
  const selector = choice(optionsOf(viewports.map((v) => v.handle)), handle, (value) => {
    tab.viewportHandle = value;
    tab.picked = null;
    renderInspector();
    requestPaint();
  });
  const ratio = numeric(1 / scale);
  ratio.oninput = () => ratio.setCustomValidity(+ratio.value > 0 ? "" : t("customScale"));
  const x = numeric(view_center[0]);
  const y = numeric(view_center[1]);
  const twist = numeric(twist_deg);
  const locked = el("input", { type: "checkbox", checked: vp.locked });
  const active = el("input", { type: "checkbox", checked: vp.active });
  const clear = el("input", { type: "checkbox", disabled: !vp.non_rectangular });
  const layers = tab.layers.map(({ name }) => el("input", { type: "checkbox", value: name, checked: frozen_layers.includes(name) }));
  const form = el("form", { id: "cad-props" }, el("h2", { textContent: t("cadVPLAYER") }), field("viewport", selector),
    pair(field("scaleRatio", ratio), field("twist", twist)), pair(field("viewX", x), field("viewY", y)),
    check(t("vpLocked"), locked), check(t("vpActive"), active), check(t("clearClip"), clear),
    el("h3", { textContent: t("vpFreeze") }), el("div", { className: "cad-list" }, ...layers.map((input) => check(input.value, input))),
    el("button", { type: "submit", className: "primary", textContent: t("applyChanges") }));
  form.onsubmit = (e) => {
    e.preventDefault();
    const target = { layout: tab.layout, handle };
    const ops = [];
    if (+ratio.value !== 1 / scale || +x.value !== view_center[0] || +y.value !== view_center[1] ||
        +twist.value !== twist_deg || locked.checked !== vp.locked || active.checked !== vp.active || clear.checked) {
      ops.push({ op: "edit_viewport", ...target, scale: 1 / +ratio.value, view_center: [+x.value, +y.value],
        twist_deg: +twist.value, locked: locked.checked, active: active.checked, clear_clip: clear.checked });
    }
    const freeze = [], thaw = [];
    for (const layer of layers) {
      if (layer.checked !== frozen_layers.includes(layer.value)) (layer.checked ? freeze : thaw).push(layer.value);
    }
    if (freeze.length || thaw.length) ops.push({ op: "set_viewport_layers", ...target, freeze, thaw });
    if (ops.length) run(() => editTab(tab, "", ops));
  };
  return [form];
}

/** The spaces of the drawing in front as tabs: Model Space plus each Paper Space layout. */
function renderLayoutTabs(tab) {
  const layouts = tab?.info.layouts ?? [];
  const spaces = tab ? ["Model", ...layouts.map((l) => l.name)] : [];
  $("layout-tabs").hidden = !spaces.length;
  $("layout-tabs").replaceChildren(...spaces.map((name) => {
    const button = el("button", {
      textContent: name === "Model" ? t("layoutModel") : name,
      onclick: () => setLayout(tab, name),
    });
    button.setAttribute("aria-pressed", String(name === tab.layout));
    return button;
  }));
  if (!editableDrawing(tab)) return;
  const action = (key, onclick, textContent = t(key)) => $("layout-tabs").append(el("button", {
    className: "layout-action", title: t(key), ariaLabel: t(key), textContent, onclick,
  }));
  action("add_layout", () => layoutAction(tab, "add_layout"), "+");
  if (tab.layout !== "Model") {
    for (const key of ["copy_layout", "rename_layout", "delete_layout"]) action(key, () => layoutAction(tab, key));
    action("cadMVIEW", () => startCad("MVIEW"), "+ MVIEW");
    action("cadVPLAYER", () => showCadProps(false), "VPLAYER");
  }
}

/** Show the layout after the one in front, or the first one from Model Space. */
function nextLayout() {
  const tab = cur();
  const names = tab.info.layouts.map((l) => l.name);
  setLayout(tab, names[(names.indexOf(tab.layout) + 1) % names.length]);
}

/** The unit of what is in front. A drawing has it as a choice, and is read again in the unit chosen. */
function renderFileMeta() {
  const tab = cur();
  const model = cur3d();
  if (!tab) {
    $("file-meta").textContent = model ? `${model.unit}${model.unitAssumed ? t("unitAssumed") : ""}` : "";
    return;
  }
  const focused = document.activeElement?.id === "unit-select";
  const options = Object.keys(UNITS).map((unit) => el("option", { value: unit, textContent: unit }));
  const select = el("select", { id: "unit-select", ariaLabel: t("propUnit") }, ...options);
  select.value = tab.info.unit;
  select.addEventListener("change", () => run(async () => {
    if (tab.locked || tab.markupLoading) {
      if (tab.id === activeTabId) renderFileMeta();
      return;
    }
    // Serialize rapid unit changes without losing focus on keyboard navigation.
    tab.queuedUnit = select.value;
    if (tab.unitPending) return;
    tab.unitPending = true;
    try {
      while (tab.queuedUnit && tabsMap.has(tab.id)) {
        const next = tab.queuedUnit;
        tab.queuedUnit = null;
        if (next !== tab.info.unit) await setTabUnit(tab, next);
      }
    } finally {
      tab.unitPending = false;
      if (tab.id === activeTabId) renderFileMeta();
    }
  }));
  $("file-meta").replaceChildren(select, tab.info.unit_assumed ? t("unitAssumed") : "");
  if (focused) select.focus();
}

/**
 * Read the drawing of `tab` again as drawn in `nextUnit`. Its defects take that unit, and the lengths
 * and areas their shapes give in it, unless `syncMarkup` is off because they are in it already.
 */
async function setTabUnit(tab, nextUnit, { syncMarkup = true } = {}) {
  const info = await apiJson(`/api/tabs/${encodeURIComponent(tab.id)}/unit`, {
    method: "POST",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify({ unit: nextUnit }),
  });
  if (!tabsMap.has(tab.id)) return;
  const prevUnit = tab.info.unit;
  replaceDrawingInfo(tab, info);
  // Of the drawing as it was read before.
  tab.cluster = -1;
  tab.picked = null;
  // Never mutate markup or undo history while markup editing is blocked (e.g. restoreFailed or 409).
  const file = syncMarkup && canEditMarkup(tab) ? tab.markup?.file : null;
  if (file) {
    if (file.defects.length) pushUndo(tab, prevUnit);
    file.unit = UNITS[info.unit];
    for (const defect of file.defects) measure(tab, defect);
    if (file.defects.length) edited(tab);
  }
  if (tab.id !== activeTabId) return;
  ruler = newRuler();
  renderActiveTab();
  requestPaint();
  refresh(tab);
}

/** Show the tab in front, or none, in every part of the page. */
function renderActiveTab() {
  const tab = cur();
  const model = cur3d();
  document.body.classList.toggle("is-3d", Boolean(model));
  $("stage3d").hidden = !model;
  const info = tab?.info;
  const blank = !tab && !model && !workspace.folder;
  const onStart = showingStart || (!tab && !model);
  document.body.classList.toggle("is-blank", blank);
  document.body.classList.toggle("is-start-only", onStart && !workspace.folder);
  document.title = !onStart ? (info?.file ?? model?.file ?? DEFAULT_TITLE) : DEFAULT_TITLE;
  $("tab-start").classList.toggle("is-active", onStart);
  renderFileMeta();
  $("empty-state").hidden = !onStart;
  $("conflict").hidden = onStart || !(tab?.conflict ?? false);
  renderSave(onStart ? null : tab);
  if (onStart) $("coords").textContent = "";
  else if (model) show3dCoords(null);
  else $("coords").textContent = "";
  renderTabs();
  renderSide();
  renderTools();
  renderLayoutTabs(onStart ? null : tab);
  renderDiffBar(onStart ? null : tab);
  renderLayers(tab);
  renderTakeoff(tab);
  renderLint(tab);
  renderSheets(tab);
  renderTables(tab);
  renderCompare(tab);
  renderInspector();
  renderScopes();
  refreshSide();
}

function renderTabs() {
  const onStart = showingStart || (!cur() && !cur3d());
  $("tabs").replaceChildren(...allTabs().map(({ id, file, old_file, diff_mode, kind }) => {
    const tag = kind === "3d" ? "3D" : diff_mode ? t("tabDiffTag") : null;
    const state = tabsMap.get(id);
    const busy = closingTabs.has(id) || Boolean(state?.locked);
    const classes = ["tab", !onStart && id === activeTabId && "is-active", state && (unsaved(state) || state.dirty) && "is-dirty"];
    return el("div", { id: `tab-${id}`, className: classes.filter(Boolean).join(" ") },
      el("button", { className: "tab-open", disabled: busy, title: old_file ? `${old_file} → ${file}` : file, onclick: () => run(() => openTab(id)) },
        el("span", { className: "dirty", title: t("tabDirtyTitle") }),
        el("span", { className: "name", textContent: file }),
        ...(tag ? [el("span", { className: "tag", textContent: tag })] : [])),
      el("button", { className: "tab-close", disabled: busy, ariaLabel: t("tabCloseAria", { file }), onclick: () => run(() => closeTab(id)) }, closeIcon()));
  }));
  $("tabs").querySelector(".tab.is-active")?.scrollIntoView({ inline: "nearest", block: "nearest" });
  pushAgentState();
}

/** Take what the server has open now, dropping the state of tabs it no longer has. */
function applyWorkspace(next) {
  workspace = next;
  for (const [id, state] of tabsMap) {
    if (!next.tabs.some((tab) => tab.id === id)) {
      disposeDrawingModel(state);
      tabsMap.delete(id);
      invalidateCoord(state);
    }
  }
  const onStart = showingStart || (!cur() && !cur3d());
  document.body.classList.toggle("is-blank", !activeDoc() && !workspace.folder);
  document.body.classList.toggle("is-start-only", onStart && !workspace.folder);
  renderTabs();
  renderSide();
  renderScopes();
  renderPlotStyles();
}

/** With the tab in front closed, show the one that took its place at `at` of allTabs(), or none. */
async function showNeighbor(at) {
  activateTab(null);
  const all = allTabs();
  const next = all[Math.min(at, all.length - 1)];
  if (next) await openTab(next.id);
}

async function closeTab(id) {
  if (tabs3d.has(id)) {
    const at = allTabs().findIndex((t) => t.id === id);
    viewer3d.disposeTab(id);
    tabs3d.delete(id);
    renderTabs();
    renderScopes();
    if (id === activeTabId) await showNeighbor(at);
    return;
  }
  const tab = tabsMap.get(id);
  if (closingTabs.has(id) || tab?.locked) return;
  if (tab && unsettled(tab) && !confirm(t("unsaved"))) return;
  if (tab?.dirty && !confirm(t("cadUnsaved"))) return;
  closingTabs.add(id);
  if (tab) {
    tab.locked = true;
    syncMarkupLock(tab, false);
  } else {
    renderTabs();
  }
  const at = allTabs().findIndex((t) => t.id === id);
  let closed;
  try {
    if (tab?.autosaveTimer) {
      clearTimeout(tab.autosaveTimer);
      await autosave(tab, tab.editSeq);
    }
    closed = await apiJson(`/api/tabs/${encodeURIComponent(id)}`, { method: "DELETE" });
  } catch (e) {
    closingTabs.delete(id);
    if (tab) {
      tab.locked = false;
      syncMarkupLock(tab, false);
    } else {
      renderTabs();
    }
    throw e;
  }
  closingTabs.delete(id);
  applyWorkspace(closed.workspace);
  if (id === activeTabId) await showNeighbor(at);
}

/** Compare the two drawings of a Diff tab the other way round. The server gives that a new tab. */
async function swapTab(tab) {
  if (!tab || tab.locked || closingTabs.has(tab.id)) return;
  if (unsettled(tab) && !confirm(t("unsaved"))) return;
  tab.locked = true;
  syncMarkupLock(tab, false);
  let swapped;
  try {
    swapped = await apiJson(`/api/tabs/${encodeURIComponent(tab.id)}/swap`, { method: "POST" });
  } catch (e) {
    tab.locked = false;
    syncMarkupLock(tab, false);
    throw e;
  }
  const inFront = tab.id === activeTabId;
  applyWorkspace(swapped.workspace);
  if (!inFront) return;
  activateTab(null);
  await openTab(swapped.tab_id);
}

// ── Opening drawings ────────────────────────────────────────────────────────

const byAge = (a, b) => a.lastModified - b.lastModified || a.name.localeCompare(b.name, locale(), { numeric: true });
let folderSent = Promise.resolve();

/**
 * Open `items`, files with their paths: one as a tab, two as a Diff tab of the older against the
 * newer, and more, or anything with a folder in it, as the folder of the workspace. Drawings that
 * come with plot style tables, SHX fonts or images are a folder too, which is where their XREFs
 * and those files are found. Resolves to the tab that was opened, or to null for a folder.
 */
async function openFiles(items, asFolder = false, folderName, sampleId = null) {
  const cad = items.filter(({ file }) => CAD_FILE.test(file.name));
  const sidecars = items.filter(({ file }) => SIDECAR_FILE.test(file.name));
  if (!cad.length) throw new Error(t("noCadFiles"));
  const sent = [...cad, ...sidecars];
  const { openLimit } = transport;
  if (openLimit !== null && sent.reduce((sum, { file }) => sum + file.size, 0) > openLimit) throw new Error(t("tooLarge"));
  const folder = asFolder || cad.length > 2 || sidecars.length > 0;
  const form = new FormData();
  if (folder) {
    form.append("mode", "folder");
    form.append("folder_name", folderName ?? t("openDrawingsFolder", { n: num(cad.length, 0) }));
    for (const { file, path } of sent) {
      form.append("paths", path);
      form.append("files", file);
    }
  } else if (cad.length === 2) {
    const [old, next] = cad.map(({ file }) => file).sort(byAge);
    form.append("old", old);
    form.append("new", next);
  } else {
    form.append("file", cad[0].file);
  }
  const send = () => apiJson("/api/open", { method: "POST", body: form });
  // Folders go one at a time, since the server keeps the one that arrives last.
  const answered = folder ? (folderSent = folderSent.then(send, send)) : send();
  const { opened_tab: opened, workspace: next } = await answered.catch((e) => {
    throw e.status === 413 ? new Error(t("tooLarge")) : e;
  });
  track("app", sampleId ? `sample:${sampleId}` : folder ? "open:folder" : cad.length === 2 ? "open:diff" : "open:single");
  if (folder) {
    attrs = null;
    found = null;
    wantedScope = "folder";
  }
  applyWorkspace(next);
  // One drawing that came with its plot style, fonts or images is opened from the folder they made.
  if (folder && !asFolder && cad.length === 1) {
    await openFolderFile(next.folder.files[0]);
    return cur();
  }
  if (opened) {
    await openTab(opened);
    showSide(tabsMap.get(opened).info.diff_mode ? "compare" : "layers");
    return tabsMap.get(opened);
  }
  document.body.classList.remove("sidebar-hidden");
  $("toggle-sidebar").setAttribute("aria-pressed", true);
  showSide("search");
  return null;
}

let stepWorker = null;
let stepPending = new Map();
let stepSeq = 0;

function ensureStepWorker() {
  if (stepWorker) return { worker: stepWorker, created: false };
  const worker = new Worker("./step-worker.js");
  const pending = new Map();
  const failAll = () => {
    worker.terminate();
    if (stepWorker === worker) {
      stepWorker = null;
      stepPending = new Map();
    }
    const err = new Error(t("stepWorkerError"));
    for (const { reject } of pending.values()) reject(err);
    pending.clear();
  };
  worker.addEventListener("message", ({ data }) => {
    const entry = pending.get(data?.id);
    if (!entry) return;
    pending.delete(data.id);
    if (data.ok) entry.resolve(data.model);
    else entry.reject(new Error(data.error));
  });
  worker.addEventListener("error", failAll);
  worker.addEventListener("messageerror", failAll);
  stepWorker = worker;
  stepPending = pending;
  return { worker, created: true };
}

/** Read a STEP or IGES file into a model in the Worker of step-worker.js. */
function readStep(worker, pending, format, bytes, fileName) {
  const id = ++stepSeq;
  return new Promise((resolve, reject) => {
    pending.set(id, { resolve, reject });
    try {
      worker.postMessage({ id, format, bytes, fileName }, [bytes.buffer]);
    } catch (e) {
      pending.delete(id);
      reject(e);
    }
  });
}

let modelSeq = 0;

/**
 * Open the 3D models `items`, each as a tab of the page. STL is read here. STEP and IGES are read by a
 * Worker that the first of them starts, and only in the page without a server, which alone has their reader.
 */
async function open3dFiles(items, sampleId = null) {
  const formatOf = ({ file }) => ({ stl: "stl", iges: "iges", igs: "iges" }[file.name.split(".").at(-1).toLowerCase()] ?? "step");
  let models = items;
  if (transport.mode === "http") {
    models = items.filter((item) => formatOf(item) === "stl");
    if (models.length < items.length) toast(t("stepNeedsWeb"));
  }
  for (const item of models) {
    const format = formatOf(item);
    const bytes = new Uint8Array(await item.file.arrayBuffer());
    let model;
    if (format === "stl") {
      model = parseStl(bytes, item.file.name);
    } else {
      const { worker, created } = ensureStepWorker();
      if (created) showWarmup(true, "stepWarming");
      model = await readStep(worker, stepPending, format, bytes, item.file.name).finally(() => created && showWarmup(false));
    }
    const id = `m${++modelSeq}`;
    // The outline of a mesh takes long to find when it is large, so only solids start with theirs.
    tabs3d.set(id, { id, kind: "3d", file: item.file.name, ...model, tool: "orbit", edges: format !== "stl", measurePts: [], selectedPartId: null });
    await openTab(id);
    if (tabs3d.has(id)) track("app", sampleId ? `sample:${sampleId}` : `open:${format}`);
  }
}

/** Open what was picked or dropped: drawings as before, and 3D models beside them. */
async function openAny(items) {
  const drawings = items.filter(({ file }) => CAD_FILE.test(file.name));
  const models = items.filter(({ file }) => MODEL_FILE.test(file.name));
  const imports = items.filter(({ file }) => /\.(pdf|scr)$/i.test(file.name));
  if (drawings.length || !(models.length || imports.length)) await openFiles(items);
  for (const { file } of imports) {
    if (/\.pdf$/i.test(file.name)) pdfDialog(file);
    else scriptDialog(await file.text());
    await new Promise((resolve) => $("cad-dlg").addEventListener("close", resolve, { once: true }));
  }
  await open3dFiles(models);
}

let pickKind = "file";
function pickFiles(kind) {
  pickKind = kind;
  $("pick-file").accept = kind === "compare" ? ".dwg,.dxf" : kind === "pdf" ? ".pdf" : ".dwg,.dxf,.stl,.step,.stp,.iges,.igs,.ctb,.stb,.shx,.png,.jpg,.jpeg,.pdf,.scr";
  $(kind === "folder" ? "pick-folder" : "pick-file").click();
}

/** Collect the files below a dropped entry into `items`. */
async function walkEntry(entry, path, items) {
  if (entry.isFile) {
    items.push({ file: await new Promise((ok, fail) => entry.file(ok, fail)), path });
    return;
  }
  const reader = entry.createReader();
  // A folder is handed out in batches, in Chromium of 100 entries: an empty one ends it.
  for (;;) {
    const batch = await new Promise((ok, fail) => reader.readEntries(ok, fail));
    if (!batch.length) return;
    for (const child of batch) await walkEntry(child, path ? `${path}/${child.name}` : child.name, items);
  }
}

/** Open a drop with a folder in it. One folder alone names the workspace folder, and its files are named from inside it. */
async function openDropped(entries) {
  const root = entries.length === 1 ? entries[0].name : undefined;
  const items = [];
  for (const entry of entries) await walkEntry(entry, root === undefined ? entry.name : "", items);
  await openFiles(items, true, root);
}

let loadingSample = false;

/** Open the sample `id` of samples/manifest.json: its drawings, and the defects that come with them. */
async function loadSample(id) {
  if (loadingSample) return;
  loadingSample = true;
  try {
    const fetched = async (name, init) => {
      const res = await fetch(`./samples/${name}`, init).catch(() => null);
      if (!res?.ok) throw new Error(t("sampleFetchError", { name }));
      return res;
    };
    const { files, folder, markup, kind } = (await (await fetched("manifest.json", { cache: "no-cache" })).json())[id];
    // A comparison is of the first drawing against the second, whatever their names.
    const items = await Promise.all(files.map(async (name, i) => {
      const path = name.split("/").at(-1);
      return { file: new File([await (await fetched(name)).blob()], path, { lastModified: i + 1 }), path };
    }));
    if (kind === "3d") {
      await open3dFiles(items, id);
      return;
    }
    const markupFile = typeof markup === "string" ? markup : markup?.[getLang()] ?? markup?.en;
    const defects = markupFile ? await (await fetched(markupFile)).json() : null;
    const tab = await openFiles(items, Boolean(folder), folder, id);
    if (defects && tab) await seedMarkup(tab, defects);
  } finally {
    loadingSample = false;
  }
}

/** Save the defects `file` that come with a sample, for a drawing that has none saved and none drawn yet. */
async function seedMarkup(tab, file) {
  await tab.markupPromise;
  const untouched = tabsMap.has(tab.id) && !closingTabs.has(tab.id) && !tab.locked
    && tab.markupReady && tab.markup.etag === null && tab.edits === 0;
  if (!untouched) return;
  tab.locked = true;
  syncMarkupLock(tab, true);
  try {
    const etag = await putMarkup(tab, null, file);
    if (tabsMap.has(tab.id)) tab.markup = { etag, file };
  } catch (e) {
    // Defects saved meanwhile stay as they are.
    if (e.status !== 412) throw e;
  } finally {
    tab.locked = false;
    // Draws the defects of the tab, in the inspector and on the drawing.
    syncMarkupLock(tab, false);
  }
}

// ── Side panes: attributes and search ───────────────────────────────────────

let sideTab = "layers";
/** `tab` or `folder`, as chosen for attributes, search and the attribute export. */
let wantedScope = "tab";
/** The scope in use: a folder has to be open to be read, and is all there is without a tab. */
const scopeOf = (wanted) => (workspace.folder && (wanted === "folder" || !cur()) ? "folder" : "tab");
/** Each names what it shows in `key`, so that the same is not fetched and drawn again. */
let attrs = null;
let found = null;
let attrsSeq = 0;
let grepSeq = 0;
let query = "";

function showSide(name) {
  sideTab = name;
  requestPaint();
  renderSide();
  refreshSide();
}

/** Show the chosen side pane. A 3D model has its parts where the layers are, and disables 2D-only workflows. */
function renderSide() {
  const model = cur3d();
  const onStart = showingStart || (!cur() && !model);
  const shown = model ? "layers" : sideTab;
  $("wf-layers-label").textContent = t(model ? "parts" : "sideLayers");
  for (const button of $("side-tabs").querySelectorAll("[data-side]")) {
    const side = button.dataset.side;
    const disabled = Boolean(model) ? side !== "layers" : onStart && !workspace.folder;
    button.disabled = disabled;
    button.setAttribute("aria-pressed", !disabled && side === shown);
    $(`side-${side}`).hidden = side !== shown;
  }
  syncCoord();
}

function refreshSide() {
  if (cur3d()) return;
  if (sideTab === "attrs") run(loadAttrs);
  if (sideTab === "search") run(search);
}

const canExport = () => Boolean(activeDrawing() || cur3d()?.generatedBlob || (!cur3d() && workspace.folder));

function renderScopes() {
  const { folder } = workspace;
  $("export").disabled = !canExport();
  $("export-menu").querySelector('[data-kind="mesh_stl"]').hidden = !hasMesh(activeDrawing());
  $("folder-badge").hidden = !folder;
  $("folder-badge").textContent = folder ? t("folderBadge", { n: num(folder.files.length, 0) }) : "";
  $("folder-badge").title = folder?.label ?? "";
  for (const group of [$("attr-scope"), $("search-scope")]) {
    group.hidden = !folder;
    const [tabButton, folderButton] = group.children;
    tabButton.disabled = !cur();
    tabButton.setAttribute("aria-pressed", scopeOf(wantedScope) === "tab");
    folderButton.setAttribute("aria-pressed", scopeOf(wantedScope) === "folder");
    if (folder) folderButton.textContent = t("scopeFolderCount", { n: num(folder.files.length, 0) });
  }
}

const unreadNote = (errors) => errors.length > 0 && t("unreadNote", { n: num(errors.length, 0) });
const moreNote = (count, limit) => count > limit && t("moreNote", { limit: num(limit, 0), count: num(count, 0) });
let attrLimit = MAX_ROWS;
let searchLimit = MAX_ROWS;

async function loadAttrs() {
  const scope = scopeOf(wantedScope);
  const tab = cur();
  const tabId = scope === "tab" ? tab?.id ?? null : null;
  const key = scope === "folder" ? "folder" : tabId ?? "none";
  const seq = ++attrsSeq;
  if (attrs?.key === key) return;
  const report = key === "none" ? { sheets: [], errors: [] } : await apiJson(`/api/attrs?${scopeQuery(scope, tab)}`);
  if (seq !== attrsSeq) return;
  attrLimit = MAX_ROWS;
  attrs = { key, scope, tabId, ...report };
  renderAttrs();
}

function renderAttrs() {
  if (!attrs) return;
  const { scope, tabId, sheets, errors } = attrs;
  const select = $("attr-block");
  const before = select.value;
  select.replaceChildren(...sheets.map((s) =>
    el("option", { value: s.block_name, textContent: `${s.block_name} (${num(s.rows.length)})` })));
  if (sheets.some((s) => s.block_name === before)) select.value = before;
  const sheet = sheets.find((s) => s.block_name === select.value);
  select.hidden = $("attrs-export").hidden = !sheet;
  $("attr-note").textContent = [!sheet && t("noAttrBlocks"), moreNote(sheet?.rows.length, attrLimit), unreadNote(errors)]
    .filter(Boolean).join(" · ");
  if (!sheet) {
    $("attr-table").replaceChildren();
    return;
  }
  const columns = scope === "folder" ? [t("attrDrawingCol"), ...sheet.tags] : sheet.tags;
  const row = (r) => {
    const [first, ...rest] = [...(scope === "folder" ? [r.file] : []), ...sheet.tags.map((tag) => r.values[tag] ?? "")];
    return el("tr", { className: "click-row", onclick: () => run(() => jumpTo(scope, tabId, r)) },
      el("td", {}, el("button", { textContent: first })), ...rest.map((textContent) => el("td", { textContent })));
  };
  const nodes = [el("table", {},
    el("tr", {}, ...columns.map((textContent) => el("th", { textContent }))),
    ...sheet.rows.slice(0, attrLimit).map(row))];
  if (sheet.rows.length > attrLimit) {
    nodes.push(el("button", {
      className: "text-btn",
      textContent: t("showMore", { n: num(Math.min(MAX_ROWS, sheet.rows.length - attrLimit), 0) }),
      onclick: () => { attrLimit += MAX_ROWS; renderAttrs(); },
    }));
  }
  $("attr-table").replaceChildren(...nodes);
}

async function search() {
  const scope = scopeOf(wantedScope);
  const tab = cur();
  const tabId = scope === "tab" ? tab?.id ?? null : null;
  const key = `${scope === "folder" ? "folder" : tabId}\n${query}`;
  const seq = ++grepSeq;
  if (found?.key === key) return;
  const searched = query && (scope === "folder" || tab);
  const report = searched ? await apiJson(`/api/grep?q=${encodeURIComponent(query)}&${scopeQuery(scope, tab)}`) : null;
  if (seq !== grepSeq) return;
  searchLimit = MAX_ROWS;
  found = { key, scope, tabId, report };
  renderSearch();
}

function renderSearch() {
  if (!found) return;
  const { scope, tabId, report } = found;
  const { folder } = workspace;
  let note = t("searchHint");
  let items = [];
  if (report) {
    const { matches, files_scanned: scanned, errors } = report;
    note = [t("searchSummary", { matches: num(matches.length, 0), files: num(scanned, 0) }), moreNote(matches.length, searchLimit), unreadNote(errors)]
      .filter(Boolean).join(" · ");
    items = matches.slice(0, searchLimit).map((m) => jumpItem(
      [[scope === "folder" && m.file, m.layer, m.layout !== "Model" && m.layout].filter(Boolean).join(" · ")],
      m.text, () => run(() => jumpTo(scope, tabId, m))));
    if (matches.length > searchLimit) {
      items.push(el("li", {}, el("button", {
        className: "text-btn",
        textContent: t("showMore", { n: num(Math.min(MAX_ROWS, matches.length - searchLimit), 0) }),
        onclick: () => { searchLimit += MAX_ROWS; renderSearch(); },
      })));
    }
  } else if (folder) {
    note = t("openFolderList", { n: num(folder.files.length, 0) });
    items = folder.files.map((file) => jumpItem([], file, () => run(() => openFolderFile(file))));
  }
  $("search-note").textContent = note;
  $("search-list").replaceChildren(...items);
}

async function openFolderFile(file) {
  // Without a tab the folder was the scope: it stays so once this drawing is in front.
  if (!cur()) wantedScope = "folder";
  const opened = await apiJson("/api/folder/open", {
    method: "POST",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify({ file }),
  });
  applyWorkspace(opened.workspace);
  await openTab(opened.tab_id);
}

/** Go to an attribute or search row: its drawing, the space it is in, and its place there. */
async function jumpTo(scope, originTabId, row) {
  if (scope !== scopeOf(wantedScope)) return;
  if (scope === "folder") {
    await openFolderFile(row.file);
  } else if (originTabId !== activeTabId) {
    return;
  }
  const tab = cur();
  if (!tab) return;
  const target = row.layout || "Model";
  if (!(target === "Model" ? tab.info.world_bbox !== null : tab.info.layouts.some((l) => l.name === target))) {
    tab.searchHit = null;
    requestPaint();
    return;
  }
  const box = nearBox(spaceBbox(tab, target), tab.info.unit_to_m, row.x, row.y, target !== "Model");
  // Into another space at once: nothing of the one in front leads there.
  if (target !== tab.layout) setLayout(tab, target, box);
  else flyTo(tab, box);
  tab.searchHit = [row.x, row.y];
  requestPaint();
}

// ── Command palette & panels ────────────────────────────────────────────────

/** `"auto"` shows the inspector only when something is selected or blocked; `"open"`/`"closed"` pins it. */
let inspectorMode = "auto";

function syncInspectorVisibility() {
  const onStart = showingStart || (!cur() && !cur3d());
  const tab = onStart ? null : cur();
  const hasContent = Boolean(tab ? tab.picked || (tab.tool === "cad" && tab.sel.size) || tab.selectedId || tab.markupBlocked : (!onStart && cur3d()?.selectedPartId));
  const show = !onStart && Boolean(activeDoc()) && (inspectorMode === "open" || (inspectorMode === "auto" && hasContent));
  document.body.classList.toggle("inspector-hidden", !show);
  $("toggle-inspector").setAttribute("aria-pressed", show);
  $("toggle-inspector").disabled = onStart || !activeDoc();
}

function toggleInspector() {
  if (!activeDoc()) return;
  const hidden = document.body.classList.contains("inspector-hidden");
  inspectorMode = hidden ? "open" : "closed";
  syncInspectorVisibility();
}

function toggleSidebar() {
  const hidden = document.body.classList.toggle("sidebar-hidden");
  $("toggle-sidebar").setAttribute("aria-pressed", !hidden);
}

function syncThemeLabels() {
  const label = document.documentElement.dataset.theme === "light" ? t("themeToDark") : t("themeToLight");
  for (const btn of document.querySelectorAll("[data-toggle-theme]")) {
    btn.title = label;
    btn.setAttribute("aria-label", label);
  }
}

let savedCadTheme = document.documentElement.dataset.theme;
function setTheme(next, { persist = true } = {}) {
  document.documentElement.classList.add("no-theme-transition");
  document.documentElement.dataset.theme = next;
  void document.documentElement.offsetWidth;
  document.documentElement.classList.remove("no-theme-transition");
  if (persist) {
    savedCadTheme = next;
    try {
      localStorage.setItem("cad-theme", next);
    } catch {
      // Private browsing or blocked storage.
    }
  }
  syncThemeLabels();
  if (cur3d()) viewer3d.setTheme();
  if (lastCadv && frame && cur()) {
    draw(lastCadv, frame, window.devicePixelRatio);
    requestPaint();
  }
}

function setWorkspace(useClassic, nordicTheme) {
  if (useClassic) document.documentElement.dataset.workspace = "classic";
  else delete document.documentElement.dataset.workspace;
  try {
    localStorage.setItem("cad-workspace", useClassic ? "classic" : "nordic");
  } catch {
    // Private browsing or blocked storage.
  }
  $("toggle-workspace").setAttribute("aria-pressed", useClassic);
  if (nordicTheme) setTheme(nordicTheme);
  else setTheme(useClassic ? "dark" : savedCadTheme, { persist: false });
  renderTools();
}

function toggleTheme() {
  const next = document.documentElement.dataset.theme === "light" ? "dark" : "light";
  if (classic()) setWorkspace(false, next);
  else setTheme(next);
}

function populateKinds() {
  const selected = cur()?.defectKind ?? ($("kind").value || "C");
  $("kind").replaceChildren(...KIND_CODES.map((kind) =>
    el("option", { value: kind, textContent: `${kind} ${kindLabel(kind)}` })));
  $("kind").value = selected;
}

/** The commands that the bar of CAD mode keeps in its menus, under a first entry that names the menu. */
function populateCadMenus() {
  for (const menu of $("cad-bar").querySelectorAll("select")) {
    menu.replaceChildren(el("option", { value: "", textContent: t(menu.dataset.label) }),
      ...menu.dataset.cadMenu.split(" ").map((alias) => el("option", { value: alias, textContent: `${alias}  ${t(`cad${alias}`)}` })));
  }
}

function toggleLang() {
  setLang(getLang() === "ko" ? "en" : "ko");
  clearCoord();
  renderCoordLayers();
  track("app", `lang:${getLang()}`);
  syncThemeLabels();
  populateKinds();
  populateCadMenus();
  renderPlotStyles();
  renderActiveTab();
  renderAttrs();
  renderSearch();
  if ($("cmd-palette").open) renderPalette();
  renderAgentBtn();
  renderMcpConnect();
  if (warmupShown) $("toast").textContent = t(warmupShown);
}

function showFeedbackError(message) {
  $("feedback-error").textContent = message;
  $("feedback-error").hidden = !message;
}

function openFeedback() {
  if (transport.mode !== "wasm") return;
  showFeedbackError("");
  const dialog = $("feedback-dialog");
  if (!dialog.open) dialog.showModal();
  $("feedback-message").focus();
}

async function submitFeedback(e) {
  e.preventDefault();
  const message = $("feedback-message").value.trim();
  if (!message) {
    showFeedbackError(t("feedbackEmpty"));
    $("feedback-message").focus();
    return;
  }
  if (message.length > 2000) {
    showFeedbackError(t("feedbackTooLong"));
    return;
  }
  const category = $("feedback-category").value;
  const tab = cur();
  const context = !activeDoc() ? "empty" : tab?.info.diff_mode ? "diff" : "normal";
  const submitBtn = $("feedback-submit");
  submitBtn.disabled = true;
  submitBtn.textContent = t("sending");
  showFeedbackError("");
  try {
    const res = await fetch("/api/feedback", {
      method: "POST",
      headers: { "content-type": "application/json" },
      body: JSON.stringify({
        category,
        message,
        contact: $("feedback-contact").value.trim(),
        website: $("feedback-website").value,
        lang: getLang(),
        context,
      }),
    });
    const data = await res.json().catch(() => ({}));
    if (res.status === 201 && data?.ok) {
      $("feedback-form").reset();
      $("feedback-dialog").close();
      if (typeof data.id === "number") track("app", `feedback:${category}`);
      toast(t("feedbackSent"));
      return;
    }
    showFeedbackError(res.status === 429 ? t("feedbackLimit") : (data?.error || t("feedbackError")));
  } catch {
    showFeedbackError(t("feedbackError"));
  } finally {
    submitBtn.disabled = false;
    submitBtn.textContent = t("send");
  }
}

/**
 * AutoCAD aliases. `mode` names what a command needs in front: a drawing (`2d`), a 3D model (`3d`), either
 * (`doc`) or nothing (`any`). `anyData` is for the export, of a drawing or a folder and never of a 3D model.
 */
const COMMANDS = [
  { alias: "ZE", labelKey: "cmdZE", mode: "doc", run: fitView },
  { alias: "DI", labelKey: "cmdDI", mode: "doc", run: () => setTool("measure") },
  { alias: "GRID", labelKey: "cmdGRID", mode: "doc", run: toggleGrid },
  { alias: "EDGES", labelKey: "cmdEDGES", mode: "3d", run: toggleEdges },
  { alias: "ISO", labelKey: "cmdISO", mode: "3d", run: () => viewer3d.setViewPreset("iso") },
  { alias: "TOP", labelKey: "cmdTOP", mode: "3d", run: () => viewer3d.setViewPreset("top") },
  { alias: "FRONT", labelKey: "cmdFRONT", mode: "3d", run: () => viewer3d.setViewPreset("front") },
  { alias: "RIGHT", labelKey: "cmdRIGHT", mode: "3d", run: () => viewer3d.setViewPreset("right") },
  { alias: "ROTATE", labelKey: "cmdROTATE", mode: "2d", run: () => rotateBy(QUARTER_TURN) },
  { alias: "R", labelKey: "cmdROTATE", mode: "2d", run: () => rotateBy(QUARTER_TURN) },
  { alias: "G", labelKey: "cmdGRID", mode: "doc", run: toggleGrid },
  { alias: "ROT0", labelKey: "cmdROT0", mode: "2d", run: () => rotateBy(-cur().cam.rot) },
  { alias: "MODEL", labelKey: "cmdMODEL", mode: "model", run: () => setLayout(cur(), "Model") },
  { alias: "LAYOUT", labelKey: "cmdLAYOUT", mode: "layout", run: nextLayout },
  // In CAD mode LA is the Layer Properties Manager of the drawing; anywhere else it stays the Layers panel.
  { alias: "LA", labelKey: "cmdLA", mode: "doc", run: () => { if (cur()?.tool === "cad" && canCadEdit(cur()) && !showingStart) openLayerMgr(); else openWorkflow("layers"); } },
  { alias: "TAKEOFF", labelKey: "cmdTAKEOFF", mode: "2d", run: () => { openWorkflow("takeoff"); } },
  { alias: "LINT", labelKey: "cmdLINT", mode: "2d", run: () => { openWorkflow("lint"); } },
  { alias: "SHEETS", labelKey: "cmdSHEETS", mode: "2d", run: () => { openWorkflow("attrs"); $("sidebar").scrollTop = 0; } },
  { alias: "TABLES", labelKey: "cmdTABLES", mode: "2d", run: () => { openWorkflow("attrs"); $("tables").scrollIntoView({ block: "start" }); } },
  { alias: "DIFF", labelKey: "cmdDIFF", mode: "not3d", run: () => { openWorkflow("compare"); } },
  { alias: "START", labelKey: "cmdSTART", mode: "any", run: () => { showingStart = true; renderActiveTab(); } },
  { alias: "LAYISO", labelKey: "cmdLAYISO", mode: "2d", run: isolatePicked },
  { alias: "LAYON", labelKey: "cmdLAYON", mode: "doc", run: () => setAllLayers(true) },
  { alias: "LAYOFF", labelKey: "cmdLAYOFF", mode: "doc", run: () => setAllLayers(false) },
  { alias: "FIND", labelKey: "cmdFIND", mode: "not3d", run: () => { document.body.classList.remove("sidebar-hidden"); $("toggle-sidebar").setAttribute("aria-pressed", true); showSide("search"); $("search-q").focus(); } },
  { alias: "ATTRS", labelKey: "cmdATTRS", mode: "not3d", run: () => { document.body.classList.remove("sidebar-hidden"); $("toggle-sidebar").setAttribute("aria-pressed", true); showSide("attrs"); } },
  { alias: "COMPARE", labelKey: "cmdCOMPARE", mode: "any", run: () => pickFiles("compare") },
  { alias: "OPEN", labelKey: "cmdOPEN", mode: "any", run: () => pickFiles("file") },
  { alias: "PDFIMPORT", labelKey: "pdfTitle", mode: "not3d", run: () => pickFiles("pdf") },
  { alias: "SCRIPT", labelKey: "scriptTitle", mode: "not3d", run: () => scriptDialog() },
  { alias: "SCR", labelKey: "scriptTitle", mode: "not3d", run: () => scriptDialog() },
  { alias: "FOLDER", labelKey: "cmdFOLDER", mode: "any", run: () => pickFiles("folder") },
  { alias: "INSPECTOR", labelKey: "cmdINSPECTOR", mode: "doc", run: toggleInspector },
  { alias: "THEME", labelKey: "cmdTHEME", mode: "any", run: toggleTheme },
  { alias: "CLASSIC", labelKey: "classic", mode: "any", run: () => setWorkspace(true) },
  { alias: "NORDIC", labelKey: "nordic", mode: "any", run: () => setWorkspace(false) },
  { alias: "EXTRUDE3D", labelKey: "extrudeTitle", mode: "drawing", run: extrudeDialog },
  { alias: "WALL3D", labelKey: "extrudeTitle", mode: "drawing", run: extrudeDialog },
  { alias: "LANG", labelKey: "cmdLANG", mode: "any", run: toggleLang },
  { alias: "FEEDBACK", labelKey: "cmdFEEDBACK", mode: "any", wasmOnly: true, run: openFeedback },
  { alias: "EXPORT", labelKey: "cmdEXPORT", mode: "any", anyData: true, run: () => $("export-menu").showPopover() },
  // The drafting commands of CAD mode. R stays the turn of the view: entities turn with RO.
  ...Object.keys(CAD).map((alias) => ({ alias, labelKey: `cad${alias}`, mode: alias === "MVIEW" ? "paper" : "cad", run: () => startCad(alias) })),
  { alias: "REVC", labelKey: "cadREVCLOUD", mode: "cad", run: () => startCad("REVCLOUD") },
  { alias: "PUBLISH", labelKey: "cadPUBLISH", mode: "publish", run: publishDialog },
  { alias: "VPLAYER", labelKey: "cadVPLAYER", mode: "paper", run: () => showCadProps(false) },
  { alias: "QSELECT", labelKey: "cadQSELECT", mode: "cad", run: () => queryDialog(cur()) },
  { alias: "WBLOCK", labelKey: "cadWBLOCK", mode: "cad", run: () => wblockDialog(cur()) },
  { alias: "ATTEDIT", labelKey: "cadATTEDIT", mode: "cad", run: () => run(attributeEditor) },
  { alias: "PU", labelKey: "cadPU", mode: "drawing", run: () => run(() => editTab(cur(), "", [{ op: "purge" }])) },
  { alias: "AUDIT", labelKey: "cadAUDIT", mode: "drawing", run: () => run(() => auditDialog(cur())) },
  { alias: "U", labelKey: "cadU", mode: "cad", run: () => run(() => cadHistory(cur(), "undo")) },
  { alias: "REDO", labelKey: "cadREDO", mode: "cad", run: () => run(() => cadHistory(cur(), "redo")) },
  { alias: "PR", labelKey: "cadPR", mode: "drawing", run: () => showCadProps(false) },
];
const COMMAND_READY = {
  any: () => true, "2d": cur, "3d": cur3d, doc: activeDoc, not3d: () => !cur3d(),
  model: () => Boolean(cur()), layout: () => Boolean(cur()?.info.layouts?.length),
  cad: () => canCadEdit(cur()),
  drawing: () => editableDrawing(cur()),
  paper: () => editableDrawing(cur()) && cur().layout !== "Model",
  publish: () => !cur3d() && Boolean(cur() || workspace.folder),
};
let chosen = 0;

function isolatePicked() {
  const layer = cur().picked?.layer;
  if (!layer) toast(t("isolateNeedPick"));
  else if (cur().isolated?.name !== layer) toggleIsolation(layer);
}

/** List the commands that match what is typed, and return the chosen one. */
function renderPalette() {
  const typed = $("cmd-input").value.trim().toLowerCase();
  // The commands of a 3D model are listed only with one in front.
  const visible = COMMANDS.filter((c) => (!c.wasmOnly || transport.mode === "wasm") && (c.mode !== "3d" || cur3d()));
  const matches = visible.filter((c) => `${c.alias} ${CAD[c.alias]?.name ?? (c.alias === "PU" ? "PURGE" : "")} ${t(c.labelKey)}`.toLowerCase().includes(typed));
  const ready = matches.filter((c) => COMMAND_READY[c.mode]() && (!c.anyData || canExport()));
  chosen = Math.max(0, Math.min(chosen, ready.length - 1));
  $("cmd-list").replaceChildren(...matches.map((c) => el("li", {}, el("button", {
    className: c === ready[chosen] ? "is-chosen" : "", disabled: !ready.includes(c), onclick: () => runCommand(c),
  }, el("kbd", { textContent: c.alias }), t(c.labelKey)))));
  return ready[chosen];
}

function recordCommand(text) {
  if (!classic()) return;
  const log = $("cmd-history");
  log.append(el("div", { textContent: text }));
  log.scrollTop = log.scrollHeight;
}

function runCommand(command) {
  $("cmd-palette").close();
  command.run();
  recordCommand(`${command.alias}  ${t(command.labelKey)}`);
}

function openPalette() {
  const palette = $("cmd-palette");
  if (palette.open) {
    palette.close();
    return;
  }
  $("cmd-input").value = "";
  chosen = 0;
  renderPalette();
  palette.showModal();
}

// ── Agent watch ─────────────────────────────────────────────────────────────

/** The last events of the MCP client of `cad serve`, oldest first: see GET /api/agent-events. */
let agentLog = [];
/** The tool of the newest event while the status bar pulses for it, whether /mcp refuses writes, and whether the server is gone. */
let agentTool = null;
let agentReadOnly = null;
let agentOffline = false;
let agentTimer;

function renderAgentBtn() {
  $("agent-btn").classList.toggle("is-live", Boolean(agentTool) && !agentOffline);
  $("agent-btn").classList.toggle("is-offline", agentOffline);
  $("agent-label").textContent = agentOffline ? t("agentOffline") : agentTool ? t("agentBusy", { tool: agentTool }) : t("agentIdle");
  $("agent-mode").hidden = agentReadOnly === null;
  $("agent-mode").classList.toggle("is-warning", agentReadOnly === false);
  $("agent-mode").textContent = t(agentReadOnly ? "agentReadOnly" : "agentReadWrite");
}

const AGENT_GLIDE_MS = 280;
const AGENT_QUEUE_MAX = 8;
const AGENT_MUTATE_TOOLS = new Set(["cad_markup_add", "cad_export", "cad_sanitize", "cad_edit", "cad_script", "cad_create_2d", "cad_create_3d"]);
const isMutationEvent = (event) => Boolean(event?.mutated || event?.reload_markup || AGENT_MUTATE_TOOLS.has(event?.tool));
/** What a step of the agent means, as its colour: a look, a change, findings, or a clean audit. A step that names none is a look or a change. */
const AGENT_TONES = ["inspect", "edit", "warn", "pass"];
const TONE_VARS = { edit: "--modified", warn: "--removed", pass: "--pass" };
const toneColor = (tone, fallback) => (TONE_VARS[tone] ? getComputedStyle(document.documentElement).getPropertyValue(TONE_VARS[tone]).trim() || fallback : fallback);
const eventTone = (event) => (AGENT_TONES.includes(event?.tone) ? event.tone : isMutationEvent(event) ? "edit" : "inspect");
function setToneClasses(node, tone) {
  node.classList.toggle("is-mutated", tone === "edit");
  node.classList.toggle("is-warn", tone === "warn");
  node.classList.toggle("is-pass", tone === "pass");
}

function agentBadgeLabel(event, extra = "") {
  const tone = eventTone(event);
  if (tone === "pass") return event.summary || t("stepLintPass");
  if (tone === "warn") return [t("stepBadgeWarn"), event.summary || extra || event.tool].filter(Boolean).join(" · ");
  const prefix = t(tone === "edit" ? "agentBadgeEdited" : "agentBadgeInspect");
  return [prefix, extra || event.tool].filter(Boolean).join(" · ");
}

function renderAgentLog() {
  $("agent-empty").hidden = agentLog.length > 0;
  $("agent-log").replaceChildren(...agentLog.toReversed().map((event) => {
    const file = event.file ?? event.model_file;
    const li = jumpItem([[event.tool, file].filter(Boolean).join(" · ")], event.summary, () => run(() => showAgentEvent(event)));
    if (isMutationEvent(event)) li.classList.add("is-mutated");
    // What the agent did to a whole folder has no place to go to.
    li.firstChild.disabled = !file && !event.camera_3d;
    return li;
  }));
}

/** How the agent is watched: not at all ("off"), in a floating view of its own ("pip"), or by the stage, which follows it ("pov"). */
let agentViewMode = "pip";
/** The event the Agent View shows, the 3D camera it reached for it, and what stops that camera on its way. */
let agentEvent = null;
let agentOrbit = null;
let stopAgentOrbit = () => {};
/** Queued focus/mutation views play sequentially so multi-angle inspections are visibly tracked. */
let agentQueue = [];
let agentDraining = false;
let agentEpoch = 0;
let lastAgentMutationAt = 0;
let lastAgentMutationTab = null;
/** The frame an MCP client is sent, and the agent's 2D viewport before it is turned onto the PiP. */
const captureCanvas = Object.assign(document.createElement("canvas"), { width: 1024, height: 640 });
const agentBitmap = document.createElement("canvas");

/** Record the live 2D focus box on `tab` so the main drawing highlights where the agent is looking or editing. */
function setTabAgentFocus(tab, box, layout, event, pipQuad = null) {
  const reduced = window.matchMedia("(prefers-reduced-motion: reduce)").matches;
  const prev = tab.agentFocus?.layout === layout ? tab.agentFocus.box : null;
  const rotDeg = event.rotation != null ? Math.round(((event.rotation % 360) + 360) % 360) : 0;
  const extra = isMutationEvent(event) ? event.tool : (rotDeg ? `${rotDeg}°` : event.tool);
  tab.agentFocus = {
    box,
    layout,
    rotation: event.rotation ?? 0,
    pipQuad,
    mutated: isMutationEvent(event),
    tone: eventTone(event),
    label: agentBadgeLabel(event, extra),
    fromBox: !reduced && prev ? prev : null,
    animStart: !reduced && prev ? performance.now() : 0,
  };
  if (cur() === tab) paintOverlay();
}

/**
 * The 3D tab an agent event speaks of: the one of the file it names, and without a name the one in front, else the last opened.
 * A model an agent made is known by its whole path under the root alone. One the user opened has only its file name.
 */
async function agentTab3d(event) {
  const models = [...tabs3d.values()];
  const name = event.model_file ?? event.file;
  const made = name && models.find((model) => model.modelKey === name);
  if (made) return made;
  const target = workspace.tabs.find((tab) => tab.id === event.tab_id)
    ?? (name ? workspace.tabs.find((tab) => tab.file === name || tabsMap.get(tab.id)?.info.file === name) : activeDrawing());
  if (target && !tabsMap.has(target.id)) await loadDrawingTab(target.id);
  const drawing = tabsMap.get(target?.id);
  if (hasMesh(drawing)) return drawingModel(drawing);
  if (!name) return cur3d() ?? models.at(-1) ?? null;
  if (name.includes("/")) return null;
  return models.find((model) => !model.generated && model.modelKey == null && model.file === name) ?? null;
}

/** Draw the frame a 3D agent event asks for on `captureCanvas`. False when this window has no model for it. */
function snapAgent(event, model) {
  return Boolean(model) && viewer3d.renderSnapshot(model, resolveCamera3d(model, event.camera_3d, captureCanvas.width / captureCanvas.height), captureCanvas);
}

/** The tab of the drawing an agent event names, which the server opens when it is not. */
async function agentTabId(event) {
  if (workspace.tabs.some((tab) => tab.id === event.tab_id)) return event.tab_id;
  // A drawing the agent made again has a new tab under its old name, and the page without a server has no one to open it.
  if (transport.mode === "wasm") {
    const named = workspace.tabs.find((tab) => tab.file === event.file)?.id;
    if (named) return named;
  }
  const opened = await apiJson("/api/agent-open", {
    method: "POST",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify({ file: event.file }),
  });
  applyWorkspace(opened.workspace);
  return opened.tab_id;
}

/** The state of an open drawing. One that was never in front is read for the asker, and stays behind. */
const drawingState = async (id) => tabsMap.get(id) ?? createTabState(id, await apiJson(`/api/info?tab=${encodeURIComponent(id)}`));

/** What to show of `bbox`, where the agent looked in a space of the extent `world`: some room around it, or around a point. */
function agentBox(tab, bbox, layout, world) {
  const pad = Math.max(bbox.max_x - bbox.min_x, bbox.max_y - bbox.min_y) * 0.2;
  return pad > 0
    ? { min_x: bbox.min_x - pad, min_y: bbox.min_y - pad, max_x: bbox.max_x + pad, max_y: bbox.max_y + pad }
    : nearBox(world, tab.info.unit_to_m, bbox.min_x, bbox.min_y, layout !== "Model");
}

/** Turn the agent's camera on `model` from `from` to `to`, giving `show` each camera on the way and resolving when done. */
function orbitAgent(model, from, to, event, show) {
  stopAgentOrbit();
  const mutated = isMutationEvent(event);
  const reduced = window.matchMedia("(prefers-reduced-motion: reduce)").matches;
  const duration = reduced || !from ? 0 : AGENT_ORBIT_MS;
  return new Promise((resolve) => {
    let settled = false;
    const done = () => {
      if (settled) return;
      settled = true;
      resolve();
    };
    const cancel = animateCamera3d(from, to, duration, (cam) => {
      // Its tab may have been closed on the way.
      if (modelFor(model.id) !== model) {
        done();
        return;
      }
      agentOrbit = { model, cam };
      const az = ((Math.round(cam.azimuth) % 360) + 360) % 360;
      const el = Math.round(cam.elevation);
      $("agent-pip-hud").textContent = `3D · Az ${az}° El ${el}°`;
      viewer3d.setAgentView(agentViewMode === "pip" ? { modelId: model.id, cam, label: agentBadgeLabel(event, `Az ${az}° El ${el}°`), mutated } : null);
      show(cam);
    });
    const timer = setTimeout(done, duration + 25);
    stopAgentOrbit = () => {
      clearTimeout(timer);
      cancel();
      done();
    };
  });
}

/** Go to where an agent event points: its drawing or model, opened when it is not, then its space and its box, or its camera, there. */
async function showAgentEvent(event) {
  if (event.camera_3d) {
    const model = await agentTab3d(event);
    if (!model) return;
    const drawing = tabsMap.get(model.id);
    if (drawing) switchView(drawing, "3d");
    await openTab(model.id);
    if (cur3d() !== model) return;
    const { clientWidth, clientHeight } = $("stage3d");
    await orbitAgent(model, { ...model.cam3d }, resolveCamera3d(model, event.camera_3d, clientWidth / clientHeight || 1), event, ({ target, distance, azimuth, elevation }) => {
      Object.assign(model.cam3d, { target, distance, azimuth, elevation });
      viewer3d.redraw();
    });
    return;
  }
  if (!event.file) return;
  const id = await agentTabId(event);
  const drawing = tabsMap.get(id);
  if (drawing) switchView(drawing, "2d");
  await openTab(id);
  const tab = cur();
  if (tab?.id !== id) return;
  const layout = event.layout || "Model";
  const world = spaceBbox(tab, layout);
  // A space this drawing does not have is not answered with another one.
  if (!world) return;
  const bbox = event.bbox ?? world;
  const box = agentBox(tab, bbox, layout, world);
  setTabAgentFocus(tab, bbox, layout, event);
  const jumped = layout !== tab.layout;
  if (jumped) setLayout(tab, layout, box);
  // The agent turns the view clockwise in degrees. Without a turn of its own the view stays as it is turned.
  const rot = event.rotation == null ? tab.cam.rot : normalizeRot(event.rotation * RAD);
  if (!jumped || rot !== tab.cam.rot) {
    tab.cam.rot = rot;
    flyTo(tab, box);
  }
}

/** The camera that shows `bbox` of a space of `tab`, or all of that space, on w by h pixels, turned clockwise by `rotation` degrees. */
function agentCam(tab, layout, bbox, rotation, w, h) {
  const world = spaceBbox(tab, layout);
  return fitCameraBox(agentBox(tab, bbox ?? world, layout, world), w, h, 1.08, normalizeRot((rotation ?? 0) * RAD));
}

/**
 * Draw a space of `tab` on `target` as an agent frames it: fetched upright beside the viewport of
 * the stage, on the ground of the theme or the paper of a plot style, then turned as the agent turned
 * it, with the defects of Model Space in the colour of their kind. The PiP and the capture of
 * cad_focus share it, each in a `slot` of its own so that neither takes the request of the other.
 */
async function render2dFrame(tab, target, { layout, bbox, rotation, width: w, height: h, dpr, slot, drawFocusBox, tone }) {
  const cam = agentCam(tab, layout, bbox, rotation, w, h);
  const [width, height] = rotatedWorldSize(w, h, cam.rot);
  const view = { ...cam, width, height };
  const [res] = await Promise.all([
    api(`/api/viewport?${viewportParams({ ...tab, layout }, view, dpr)}`, { slot }),
    ...(layout === "Model" ? (tab.info.images ?? []).map(({ id }) => underlay(tab, id)) : []),
  ]);
  draw(parseCadv(await res.arrayBuffer()), view, dpr, agentBitmap, {
    tab, layout, diffFilter: tab.mode === "diff" ? tab.diffStatuses : null, opaque: true,
  });
  [target.width, target.height] = [Math.round(w * dpr), Math.round(h * dpr)];
  const ctx = target.getContext("2d");
  ctx.translate(target.width / 2, target.height / 2);
  ctx.rotate(cam.rot);
  ctx.drawImage(agentBitmap, -agentBitmap.width / 2, -agentBitmap.height / 2);
  const k = cam.scale * dpr;
  if (drawFocusBox && bbox) {
    // Where the agent looked or edited, matching the main stage indicator.
    ctx.strokeStyle = toneColor(tone, getComputedStyle(target).color);
    ctx.lineWidth = 2 * dpr;
    ctx.setLineDash([7 * dpr, 4 * dpr]);
    ctx.strokeRect((bbox.min_x - cam.x) * k, (cam.y - bbox.max_y) * k, (bbox.max_x - bbox.min_x) * k, (bbox.max_y - bbox.min_y) * k);
    ctx.setLineDash([]);
  }
  if (layout !== "Model" || !tab.markup?.file?.defects?.length) return;
  // The defects of Model Space, so that an agent's edits show here as on the stage.
  const css = getComputedStyle(document.documentElement);
  const nowMs = performance.now();
  for (const defect of tab.markup.file.defects) {
    const pts = defect.points.map(([x, y]) => [(x - cam.x) * k, (cam.y - y) * k]);
    const isNew = (tab.agentNewDefects?.get(defect.id) ?? 0) > nowMs;
    ctx.strokeStyle = ctx.fillStyle = css.getPropertyValue(`--kind-${defect.kind}`).trim() || css.getPropertyValue("--defect").trim();
    ctx.lineWidth = (isNew ? 3 : 2) * dpr;
    ctx.beginPath();
    if (defect.geometry === "point" && pts[0]) {
      ctx.arc(pts[0][0], pts[0][1], (isNew ? 7 : 5) * dpr, 0, Math.PI * 2);
    } else if (pts.length >= 2) {
      ctx.moveTo(pts[0][0], pts[0][1]);
      for (let i = 1; i < pts.length; i += 1) ctx.lineTo(pts[i][0], pts[i][1]);
      if (defect.geometry === "polygon") ctx.closePath();
    }
    if (defect.geometry !== "line") {
      ctx.globalAlpha = isNew ? 0.25 : 0.18;
      ctx.fill();
      ctx.globalAlpha = 1;
    }
    ctx.stroke();
  }
}

/** The agent's own view of a drawing on the PiP. */
async function pipAgent2d(event) {
  const tab = await drawingState(await agentTabId(event));
  const layout = event.layout || "Model";
  const world = spaceBbox(tab, layout);
  if (!world) return;
  viewer3d.setAgentView(null);
  const pipBox = $("agent-pip");
  pipBox.hidden = false;
  const tone = eventTone(event);
  setToneClasses(pipBox, tone);
  const pip = $("agent-pip-canvas");
  const [w, h, dpr] = [pip.clientWidth, pip.clientHeight, window.devicePixelRatio || 1];
  const cam = agentCam(tab, layout, event.bbox, event.rotation, w, h);
  const pipQuad = cam.rot !== 0 && w && h ? [[0, 0], [w, 0], [w, h], [0, h]].map((pt) => toWorldPoint(pt, cam, w, h)) : null;
  setTabAgentFocus(tab, event.bbox ?? world, layout, event, pipQuad);
  await render2dFrame(tab, pip, {
    layout, bbox: event.bbox, rotation: event.rotation, width: w, height: h, dpr, slot: "agent-pip", drawFocusBox: true, tone,
  });
  $("agent-pip-hud").textContent = `${isMutationEvent(event) ? `${t("agentBadgeEdited")} · ` : ""}2D · ${Math.round(cam.rot / RAD)}°`;
}

/** The PNG of a space of `tab` as cad_focus frames it, in base64: what the PiP shows of it, without the focus box. */
async function capture2dPng(tab, { layout, bbox, rotation }) {
  const target = document.createElement("canvas");
  await render2dFrame(tab, target, {
    layout, bbox, rotation, width: 960, height: 720, dpr: 1, slot: "agent-capture", drawFocusBox: false,
  });
  return target.toDataURL("image/png").split(",")[1];
}

/** The agent's own view of a model on the PiP, turning to its camera from where it last was. */
async function pipAgent3d(event) {
  const model = await agentTab3d(event);
  if (!model) return;
  const pipBox = $("agent-pip");
  pipBox.hidden = false;
  setToneClasses(pipBox, eventTone(event));
  const pip = $("agent-pip-canvas");
  const dpr = window.devicePixelRatio || 1;
  [pip.width, pip.height] = [Math.round(pip.clientWidth * dpr), Math.round(pip.clientHeight * dpr)];
  const from = agentOrbit?.model === model ? agentOrbit.cam : null;
  await orbitAgent(model, from, resolveCamera3d(model, event.camera_3d, pip.width / pip.height), event, (cam) => viewer3d.renderSnapshot(model, cam, pip));
}

async function drainAgentQueue(epoch) {
  if (agentDraining) return;
  agentDraining = true;
  try {
    while (agentQueue.length && epoch === agentEpoch) {
      const event = agentQueue.shift();
      if (agentViewMode === "off" || !(event.file || event.camera_3d)) continue;
      stopAgentOrbit();
      $("agent-pip-caption").textContent = [event.tool, event.summary].filter(Boolean).join(" · ");
      if (agentViewMode === "pov") await showAgentEvent(event);
      else if (event.camera_3d) await pipAgent3d(event);
      else await pipAgent2d(event);
      // Brief pause between queued steps so the human eye can follow each inspection angle.
      if (agentQueue.length && epoch === agentEpoch) await new Promise((ok) => setTimeout(ok, 180));
    }
  } catch (e) {
    toast(e.message);
  } finally {
    agentDraining = false;
    if (agentQueue.length && epoch === agentEpoch) drainAgentQueue(epoch);
  }
}

/** Show where an agent event points as the Agent View is set: on the PiP, in POV on the stage itself, or not at all. */
function showAgentView(event) {
  agentEvent = event;
  if (agentViewMode === "off" || !(event.file || event.camera_3d)) return;
  const keepStep = Boolean(event.camera_3d || event.bbox || isMutationEvent(event));
  if (keepStep) {
    agentQueue.push(event);
    if (agentQueue.length > AGENT_QUEUE_MAX) agentQueue = agentQueue.slice(-AGENT_QUEUE_MAX);
  } else {
    // Non-focus read events coalesce if nothing explicit is queued ahead.
    if (!agentQueue.some((e) => e.camera_3d || e.bbox || isMutationEvent(e))) agentQueue = [event];
    else agentQueue.push(event);
  }
  drainAgentQueue(agentEpoch);
}

function setAgentViewMode(mode) {
  agentViewMode = mode;
  agentEpoch += 1;
  agentQueue = [];
  for (const button of $("agent-view-mode").children) button.setAttribute("aria-pressed", String(button.dataset.agentView === mode));
  $("agent-pov").hidden = mode !== "pov";
  // The PiP comes back with the first view shown on it.
  $("agent-pip").hidden = true;
  setToneClasses($("agent-pip"), "inspect");
  stopAgentOrbit();
  if (mode === "off") {
    viewer3d.setAgentView(null);
    for (const tab of tabsMap.values()) tab.agentFocus = null;
    if (cur()) paintOverlay();
    return;
  }
  if (agentEvent) showAgentView(agentEvent);
}

/** What is open in this page, as cad_viewer_state tells an agent: see POST /api/agent-state. */
function viewerState() {
  const tabs = allTabs().map(({ id, file, kind }) => {
    const tab = tabsMap.get(id);
    const model = visibleModel(id);
    if (model) {
      const parts = model.parts.map((part) => ({ id: part.id, name: part.name, visible: part.visible !== false, bbox: part.bbox }));
      return { id, file: model.modelKey ?? model.file, kind: "3d", format: model.format, unit: model.unit, bbox: model.bbox, parts };
    }
    return tab ? { id, file, kind, unit: tab.info.unit, layout: tab.layout, bbox: spaceBbox(tab) ?? undefined } : { id, file, kind };
  });
  return { active_tab: showingStart ? null : activeTabId, tabs };
}

let agentStateTimer;
/**
 * Tell the server what is open here, once the tabs have settled, or at once when `immediate`: the promise is then of
 * the server having been told. The page without a server has no one to tell.
 */
function pushAgentState({ immediate = false } = {}) {
  if (transport.mode !== "http") return Promise.resolve();
  clearTimeout(agentStateTimer);
  // A server that is gone is told of by watchAgent.
  const send = () => api("/api/agent-state", { method: "POST", headers: { "Content-Type": "application/json" }, body: JSON.stringify(viewerState()) }).then(() => {}, () => {});
  if (immediate) return send();
  agentStateTimer = setTimeout(send, 150);
  return Promise.resolve();
}

/**
 * cad_create_2d wrote the drawing of `event`: the server reads it again, and the page shows what it now holds. A tab
 * with edits of the user's is left as it is, the drawing on disk opening beside it, and `event` is made to speak of
 * the tab that holds what is on disk.
 */
async function reloadAgentDrawing(event) {
  const opened = await apiJson("/api/agent-open", {
    method: "POST",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify({ file: event.file, reload: true }),
  });
  event.tab_id = opened.tab_id;
  applyWorkspace(opened.workspace);
  const tab = tabsMap.get(opened.tab_id);
  if (!opened.reloaded || !tab) {
    await openTab(opened.tab_id);
    return;
  }
  // After the edits under way, as one of them: what was selected was read from the drawing that is gone.
  const reread = () => {
    tab.sel.clear();
    tab.selProps.clear();
    tab.picked = null;
    return rereadTab(tab);
  };
  await (tab.editQueue = tab.editQueue.then(reread, reread));
}

/**
 * cad_create_3d wrote the model of `event`: it is fetched as `[u32 length of meta][meta JSON][STL]` and shown in a tab
 * of its own, which takes the place of the one this model had. A model that grew since the event is cut back to the
 * triangles the event counts, so that each stage is seen as it was made.
 */
async function syncAgentModel(event) {
  const key = event.model_file;
  let { meta, stl } = await readMesh(`/api/agent-model?file=${encodeURIComponent(key)}`);
  const wanted = event.model_triangles;
  // Only with the parts the server knows of: a file that someone else put there is shown whole.
  if (meta && wanted > 0 && stl.length >= 84 && wanted < new DataView(stl.buffer, stl.byteOffset).getUint32(80, true)) {
    stl = stl.slice(0, 84 + wanted * 50);
    new DataView(stl.buffer).setUint32(80, wanted, true);
    let sum = 0;
    meta.parts = (meta.parts ?? []).filter((part) => (sum += Array.isArray(part) ? part[2] : part.triangles) <= wanted);
  }
  const title = key.split("/").at(-1);
  const model = parseStl(stl, title, meta);
  const old = [...tabs3d.values()].find((tab) => tab.modelKey === key);
  // A tab of its own, never the id of the one replaced: what the viewer holds of that one is another model.
  const id = `m${++modelSeq}`;
  const entry = { id, kind: "3d", file: title, modelKey: key, ...model, tool: "orbit", edges: true, measurePts: [], selectedPartId: null };
  const grew = event.model_update === "appended" && old;
  if (grew && old.cam3d) {
    // The model that grew is seen from where the last one was, from as far as fits it now.
    const { clientWidth, clientHeight } = $("stage3d");
    const { azimuth, elevation } = old.cam3d;
    const { distance } = resolveCamera3d(entry, { azimuth, elevation }, clientWidth / clientHeight || 1);
    entry.cam3d = { target: [0, 0, 0], distance, azimuth, elevation };
  }
  tabs3d.set(id, entry);
  // A new model comes to the front, and one that grew stays where its tab was: in front or behind.
  if (!old || old.id === activeTabId) await openTab(id);
  if (old) {
    viewer3d.disposeTab(old.id);
    tabs3d.delete(old.id);
  }
  renderTabs();
  renderScopes();
  // The parts this call added come in one by one, and are not waited for: the agent may ask for a frame meanwhile.
  const added = grew ? entry.parts.length - old.parts.length : 0;
  if (added > 0 && choreoLive() && cur3d() === entry) viewer3d.startReveal(old.parts.length, Math.min(2400, Math.max(650, added * 95)));
  await pushAgentState({ immediate: true });
}

/**
 * Take in what the agent just did: the log and the status bar always, then each step in the order it was made, its
 * drawing or model read again and its frame sent, then its defects, and the place of its last step when it is watched.
 */
async function heardAgent(events) {
  agentLog = [...agentLog, ...events].slice(-AGENT_LOG_MAX);
  renderAgentLog();
  agentTool = events.at(-1).tool;
  renderAgentBtn();
  clearTimeout(agentTimer);
  agentTimer = setTimeout(() => {
    agentTool = null;
    renderAgentBtn();
  }, AGENT_PULSE_MS);
  for (const event of events) {
    // What goes wrong with one step is told, and the next is still taken in.
    try {
      if (event.reload_file && event.file) await reloadAgentDrawing(event);
      if (event.model_update && event.model_file) await syncAgentModel(event);
      if (!event.capture || !snapAgent(event, await agentTab3d(event))) continue;
    } catch (e) {
      toast(e.message);
      continue;
    }
    // A frame is drawn and sent in its turn, after the model made before it, whatever this page shows and however the agent is watched. A window without the model leaves it to one that has it.
    // Another window may have answered first, or the agent has stopped waiting.
    const send = (png) => api(`/api/agent-capture/${event.seq}`, { method: "POST", headers: { "Content-Type": "image/png" }, body: png }).catch(() => {});
    captureCanvas.toBlob(send, "image/png");
  }
  for (const id of new Set(events.filter((event) => event.reload_markup).map((event) => event.tab_id))) {
    const tab = tabsMap.get(id);
    if (!tab) continue;
    const prevIds = new Set((tab.markup?.file?.defects ?? []).map((d) => d.id));
    if (unsaved(tab)) {
      // Edits not yet saved stay: the banner offers the reload that drops them.
      tab.conflict = true;
      if (tab.id === activeTabId && !showingStart) $("conflict").hidden = false;
    } else {
      await loadMarkup(tab).catch((e) => toast(e.message));
      const until = performance.now() + 8000;
      for (const defect of tab.markup?.file?.defects ?? []) {
        if (!prevIds.has(defect.id)) tab.agentNewDefects.set(defect.id, until);
      }
      if (cur() === tab) paintOverlay();
    }
  }
  const latest = events.at(-1);
  if (isMutationEvent(latest)) {
    lastAgentMutationAt = performance.now();
    lastAgentMutationTab = latest.tab_id ?? latest.file ?? null;
    if (latest.summary) toast(t("agentAppliedChange", { summary: latest.summary }));
  }
  // A shape or a measurement under way is not taken from the hand. The view is not waited for: the next frame may be asked for meanwhile.
  const drawing = draft.length > 0 || (ruler.points.length > 0 && !ruler.finished);
  if (!drawing) {
    for (const event of events) {
      const carryMutation =
        event.tool === "cad_focus" &&
        !isMutationEvent(event) &&
        performance.now() - lastAgentMutationAt < 4000 &&
        (event.tab_id ?? event.file ?? null) === lastAgentMutationTab;
      showAgentView(carryMutation ? { ...event, mutated: true } : event);
    }
  }
}

/** Hear the agent for as long as the server answers. Each answer waits there for the next event: see `since`. */
async function watchAgent() {
  apiJson("/api/agent-info").then(({ read_only }) => {
    agentReadOnly = read_only;
    renderAgentBtn();
  }, () => {});
  try {
    // Without `since` the server tells at once what it holds: that is the log to start with, and no place to go to.
    let { seq, events } = await apiJson("/api/agent-events");
    agentLog = events.slice(-AGENT_LOG_MAX);
    renderAgentLog();
    // The model the agent last made is shown to a page that opened after it was. One that is gone since is no news.
    const made = events.findLast((event) => event.model_update && event.model_file);
    if (made && ![...tabs3d.values()].some((model) => model.modelKey === made.model_file)) await syncAgentModel(made).catch(() => {});
    for (;;) {
      ({ seq, events } = await apiJson(`/api/agent-events?since=${seq}`));
      // What goes wrong with one event is told, and the next is still heard.
      if (events.length) await heardAgent(events).catch((e) => toast(e.message));
    }
  } catch {
    // The server is gone, as after Ctrl+C. Asking again would only fill the console.
    agentOffline = true;
    renderAgentBtn();
  }
}

let mcpClient = "claude-code";

function currentMcpLive() {
  if (transport.mode !== "http") return null;
  const token = document.querySelector('meta[name="cad-token"]')?.content;
  return token ? { url: `${location.origin}/mcp`, token } : null;
}

/** Render the 1-click MCP connection panel for the selected CLI / desktop AI client. Session tokens never enter the DOM. */
function renderMcpConnect() {
  const tabs = $("mcp-clients");
  if (!tabs) return;
  const live = currentMcpLive();
  const cfg = buildMcpConnect(mcpClient, { live });
  $("mcp-connect-lead").textContent = t(live ? "mcpConnectLiveLead" : "mcpConnectLead");
  for (const btn of tabs.querySelectorAll("[data-mcp-client]")) {
    btn.setAttribute("aria-pressed", String(btn.dataset.mcpClient === mcpClient));
  }
  $("mcp-snippet").textContent = cfg.display;
  const link = $("mcp-deeplink");
  if (cfg.deepLink) {
    link.hidden = false;
    // Never write a live session token into a DOM href attribute; live links resolve on click only.
    link.href = live ? "#" : cfg.deepLink;
    link.textContent = cfg.deepLinkLabel;
  } else {
    link.hidden = true;
    link.removeAttribute("href");
  }
  const extra = $("mcp-extra-hint");
  if (cfg.configPath) {
    extra.textContent = t("mcpConfigPathHint", { path: cfg.configPath });
    extra.hidden = false;
  } else if (live) {
    extra.textContent = t("agentTokenNote");
    extra.hidden = false;
  } else {
    extra.textContent = "";
    extra.hidden = true;
  }
}

/** Copy how the selected MCP client connects. Any live Bearer token goes to the clipboard alone, never into the page. */
function copyMcpConfig() {
  const live = currentMcpLive();
  const cfg = buildMcpConnect(mcpClient, { live });
  // The toast is under the menu.
  $("agent-menu").hidePopover();
  navigator.clipboard?.writeText(cfg.copy).then(() => toast(t(live ? "agentCopied" : "copied")), () => {});
}

// ── Agent of the page ───────────────────────────────────────────────────────

/** agent-byok.js, read when its drawer first opens in the page without a server; what was said; and what stops a turn under way. */
let byok = null;
/** cad-gen.js, read when the agent of the page first makes a drawing or a model. */
let cadGen = null;
const byokMessages = [];
let byokStop = null;
let byokModelAbort = null;
let byokModelTimer = 0;
/** Whether what the agent drafts and builds is played stroke by stroke and part by part ("live") or shown at once ("instant"). Each page load starts live. */
let choreoSpeed = "live";
const choreoLive = () => choreoSpeed === "live" && !window.matchMedia("(prefers-reduced-motion: reduce)").matches;

function byokSelection() {
  const model = cur3d();
  if (model) {
    const part = model.parts.find((p) => p.id === model.selectedPartId);
    return { file: model.file, part3d: part && { part_id: part.id, name: part.name, bbox: part.bbox } };
  }
  const tab = cur();
  if (!tab) return {};
  const pick = tab.picked;
  const picked = pick?.edit_handle ?? pick?.handle;
  const handles = new Set(tab.sel.keys());
  if (picked != null) handles.add(picked);
  const items = Array.from(handles, (handle) => {
    if (handle === picked) return { handle, type: pick.type, layer: pick.layer, text: pick.text, bbox: pick.bbox };
    const props = tab.selProps.get(handle);
    const geom = props?.geom;
    const item = { handle, layer: props?.layer, type: geom?.kind, text: geom?.text };
    const grips = tab.sel.get(handle);
    if (geom?.kind === "line" && grips.length) {
      const xs = grips.map((p) => p.x), ys = grips.map((p) => p.y);
      item.bbox = { min_x: Math.min(...xs), min_y: Math.min(...ys), max_x: Math.max(...xs), max_y: Math.max(...ys) };
    }
    return item;
  });
  return { file: tab.info.file, layout: tab.layout, items };
}

const currentSelectionContext = () => byok.formatSelectionContext(byokSelection());

function renderByokSelection() {
  const { items = [], part3d } = byokSelection();
  const bar = $("byok-selection");
  bar.hidden = !part3d && !items.length;
  const layers = [...new Set(items.map((item) => item.layer).filter(Boolean))];
  const summary = [t("byokSelected", { n: part3d ? 1 : items.length }), part3d?.name ?? layers.join(", ")].filter(Boolean).join(" · ");
  bar.firstElementChild.textContent = bar.title = summary;
}

const pendingImages = [];
const sketchThumb = ({ previewUrl, name }) => el("img", { src: previewUrl, alt: name });

function renderAttachments() {
  const strip = $("byok-attachments");
  strip.hidden = !pendingImages.length;
  strip.replaceChildren(...pendingImages.map((image, i) =>
    el("button", {
      type: "button", title: t("removeSketch", { name: image.name }),
      onclick: () => {
        pendingImages.splice(i, 1);
        renderAttachments();
      },
    }, sketchThumb(image), closeIcon())));
}

async function attachSketches(files) {
  for (const file of files) {
    if (!["image/png", "image/jpeg", "image/webp"].includes(file.type)) continue;
    const bitmap = await createImageBitmap(file);
    const scale = Math.min(1, 1280 / Math.max(bitmap.width, bitmap.height));
    const canvas = el("canvas", {
      width: Math.max(1, Math.round(bitmap.width * scale)), height: Math.max(1, Math.round(bitmap.height * scale)),
    });
    const ctx = canvas.getContext("2d");
    ctx.fillStyle = "#fff";
    ctx.fillRect(0, 0, canvas.width, canvas.height);
    ctx.drawImage(bitmap, 0, 0, canvas.width, canvas.height);
    bitmap.close();
    // Reuse the encoded JPEG for both thumbnails, without allocating blob URLs.
    const previewUrl = canvas.toDataURL("image/jpeg", 0.82);
    pendingImages.push({ mediaType: "image/jpeg", base64: previewUrl.split(",")[1], name: file.name, previewUrl });
    renderAttachments();
  }
}

function byokSay(kind, text, images = []) {
  const line = el("li", { className: `is-${kind}` });
  if (kind === "assistant" && byok?.renderMarkdown) line.append(byok.renderMarkdown(text));
  else line.textContent = text;
  if (images.length) line.append(el("div", { className: "sketch-strip" }, ...images.map(sketchThumb)));
  $("byok-log").append(line);
  line.scrollIntoView({ block: "nearest" });
}

/** Where a cad_focus looks, in a few words: the preset or the angles of its camera, else its drawing. */
function focusText(args) {
  const cam = args?.camera_3d;
  const angles = [["Az", cam?.azimuth], ["El", cam?.elevation]].filter(([, deg]) => Number.isFinite(deg)).map(([axis, deg]) => `${axis} ${Math.round(deg)}°`).join(" ");
  return cam?.preset || angles || args?.file || "";
}

/** What a step card says while its tool runs. The arguments are the model's own, so nothing of them is taken for granted. */
function safeFormatStart(name, args) {
  const steps = {
    cad_create_3d: ["stepStartBuild", args?.file],
    cad_create_2d: ["stepStartDraft", args?.file],
    cad_lint: ["stepStartLint", args?.file],
    cad_markup_add: ["stepStartMarkup", args?.kind],
    cad_edit: ["stepStartEdit", args?.file],
    cad_script: ["stepStartEdit", args?.file],
    cad_focus: ["stepStartView", focusText(args)],
  };
  const [key, detail] = Object.hasOwn(steps, name) ? steps[name] : ["stepStartInspect", [name, args?.file || args?.query].filter(Boolean).join(" · ")];
  return [t(key), detail].filter(Boolean).join(" · ");
}

/** What a step card says of a tool that answered: its tone, its badge, and the outcome in a few words, never the size of the answer. */
function safeFormatDone(name, args, res) {
  const json = res?.json;
  if (name === "cad_create_3d") {
    const text = t("stepBuildDone", { file: json?.file, added: json?.added_parts?.length ?? 0, total: json?.stats?.parts ?? 0 });
    return { tone: "edit", badge: t("stepBadgeBuild"), text };
  }
  if (name === "cad_create_2d") {
    return { tone: "edit", badge: t("stepBadgeDraft"), text: t("stepDraftDone", { file: json?.file, n: json?.entity_count ?? 0 }) };
  }
  if (name === "cad_lint") {
    const total = json?.summary?.total ?? json?.findings?.length ?? 0;
    return total > 0
      ? { tone: "warn", badge: t("stepBadgeWarn"), text: t("stepLintWarn", { n: total }) }
      : { tone: "pass", badge: t("stepBadgePass"), text: t("stepLintPass") };
  }
  if (name === "cad_markup_add") {
    return { tone: "edit", badge: t("stepBadgeEdit"), text: [json?.code ?? args?.kind, args?.note].filter(Boolean).join(" · ") };
  }
  if (name === "cad_script") {
    return { tone: "edit", badge: t("stepBadgeEdit"), text: t("scriptDone", { n: json?.report?.commands_run }) };
  }
  if (name === "cad_edit") {
    const count = (key) => json?.[key]?.length ?? 0;
    const text = t("stepEditDone", { created: count("created_handles"), modified: count("modified_handles"), removed: count("removed_handles") });
    return { tone: "edit", badge: t("stepBadgeEdit"), text };
  }
  if (name === "cad_focus") {
    return { tone: "inspect", badge: t("stepBadgeView"), text: [focusText(args), res?.pngBase64 && t("stepCaptured")].filter(Boolean).join(" · ") };
  }
  return { tone: "inspect", badge: t("stepBadgeInspect"), text: [name, args?.file || args?.query].filter(Boolean).join(" · ") };
}

/** A step card as it ends: its badge and its text in place of what it showed while it ran. Text nodes alone, for a file or a note is the model's. */
function endStep(li, { tone, badge, text }) {
  li.classList.remove("is-running");
  li.classList.add(`is-${tone}`);
  li.replaceChildren(el("span", { className: `step-badge is-${tone}`, textContent: badge }), el("span", { className: "step-text", textContent: text }));
  li.scrollIntoView({ block: "nearest" });
}

function setByokNote(text, isError = false) {
  const note = $("byok-note");
  if (!note) return;
  note.textContent = text;
  note.classList.toggle("is-error", isError);
}

/** Detect provider from the entered API key and load its callable model list into #byok-model. */
function syncByokModels({ immediate = false, manualProvider = false } = {}) {
  clearTimeout(byokModelTimer);
  byokModelAbort?.abort();
  byokModelAbort = null;
  if (!byok) return;
  const key = $("byok-key").value.trim();
  const providerEl = $("byok-provider");
  const modelEl = $("byok-model");
  const hasTrial = Boolean(byok.BYOK_PROVIDERS.demo?.noKey);
  if (!key) {
    byok.saveByokKey("", "");
    providerEl.hidden = true;
    modelEl.hidden = true;
    modelEl.replaceChildren();
    if (hasTrial) providerEl.value = "demo";
    setByokNote(t(hasTrial ? "byokTrialNote" : "byokNote"));
    return;
  }
  const detected = byok.detectByokProvider(key);
  if (detected) {
    providerEl.value = detected;
    providerEl.hidden = true;
  } else {
    providerEl.hidden = false;
    if (!providerEl.value || providerEl.value === "demo") providerEl.value = "openai";
    if (!manualProvider) {
      modelEl.hidden = true;
      modelEl.replaceChildren();
      setByokNote(t("byokPickProvider"));
      return;
    }
  }
  const provider = detected || providerEl.value;
  const runFetch = async () => {
    const ctrl = new AbortController();
    byokModelAbort = ctrl;
    setByokNote(t("byokLoadingModels"));
    try {
      const prev = modelEl.value;
      const { models } = await byok.listByokModels({ provider, apiKey: key, signal: ctrl.signal });
      if (ctrl.signal.aborted) return;
      byok.saveByokKey("", key);
      byok.saveByokKey(provider, key);
      if (!models.length) {
        modelEl.hidden = true;
        modelEl.replaceChildren();
        setByokNote(t("byokNoModels"), true);
        return;
      }
      modelEl.replaceChildren(...models.map(({ id, label }) => el("option", { value: id, textContent: label })));
      if (prev && models.some((m) => m.id === prev)) modelEl.value = prev;
      modelEl.hidden = false;
      setByokNote(t("byokModelsReady", { provider: byok.BYOK_PROVIDERS[provider].label, n: models.length }));
    } catch (e) {
      if (e?.name === "AbortError") return;
      modelEl.hidden = true;
      modelEl.replaceChildren();
      setByokNote(e?.message || String(e), true);
    }
  };
  if (immediate) run(runFetch);
  else byokModelTimer = setTimeout(() => run(runFetch), 350);
}

async function openByok() {
  $("agent-menu").hidePopover();
  byok ??= await import("./agent-byok.js");
  if (!$("byok-provider").options.length) {
    const entries = Object.entries(byok.BYOK_PROVIDERS).filter(([, spec]) => !spec.noKey);
    $("byok-provider").replaceChildren(...entries.map(([value, { label }]) => el("option", { value, textContent: label })));
    const saved = byok.loadByokKey("");
    if (saved && !$("byok-key").value) $("byok-key").value = saved;
    syncByokModels({ immediate: true });
  }
  $("byok-drawer").hidden = false;
  renderByokSelection();
  ($("byok-key").value.trim() || byok.BYOK_PROVIDERS.demo?.noKey ? $("byok-prompt") : $("byok-key")).focus();
}

/** The state of the open drawing `file`, or of the one in front. */
async function drawingNamed(file) {
  const id = file == null ? activeDrawing()?.id : workspace.tabs.find((tab) => tab.file === file)?.id;
  if (!id) throw new Error(file ? `no open drawing named ${file}. Open it in a separate 2D tab first.` : "no drawing is in front: name one with file");
  if (!tabsMap.has(id)) await loadDrawingTab(id);
  const tab = tabsMap.get(id);
  if (!tab) throw new Error(t("drawingChanged"));
  return tab;
}

/** Normalize a BYOK cad_focus bbox ([min_x, min_y, max_x, max_y] array or {min_x..max_y} object) for the 2D viewer. */
function normalizeByokBbox(bbox) {
  if (bbox == null) return undefined;
  if (Array.isArray(bbox)) {
    if (bbox.length !== 4 || !bbox.every((n) => typeof n === "number" && Number.isFinite(n))) {
      throw new Error("bbox must be [min_x, min_y, max_x, max_y]");
    }
    const [x1, y1, x2, y2] = bbox;
    return { min_x: Math.min(x1, x2), min_y: Math.min(y1, y2), max_x: Math.max(x1, x2), max_y: Math.max(y1, y2) };
  }
  if (typeof bbox === "object" && ["min_x", "min_y", "max_x", "max_y"].every((k) => typeof bbox[k] === "number" && Number.isFinite(bbox[k]))) {
    return bbox;
  }
  throw new Error("bbox must be [min_x, min_y, max_x, max_y]");
}

/** cad_focus of the page: the event a server would have sent, heard like one, and its frame when one is asked for. */
async function focusByok({ file, layout, bbox, rotation, camera_3d, capture, note = "" }) {
  let event;
  let png = null;
  if (camera_3d) {
    if (layout != null || bbox != null || rotation != null) {
      throw new Error("camera_3d cannot be combined with layout, bbox, or rotation");
    }
    event = { tool: "cad_focus", model_file: file, camera_3d, summary: note };
    const model = await agentTab3d(event);
    if (!model) throw new Error(file ? `no open 3D model named ${file}` : "no 3D model is open");
    event.model_file = model.modelKey ?? model.file;
    if (capture && snapAgent(event, model)) png = captureCanvas.toDataURL("image/png").split(",")[1];
  } else {
    const box = normalizeByokBbox(bbox);
    const tab = await drawingNamed(file);
    if (!spaceBbox(tab, layout || "Model")) throw new Error(`no layout named ${layout}`);
    event = { tool: "cad_focus", file: tab.info.file, tab_id: tab.id, layout, bbox: box, rotation, summary: note };
    if (capture) png = await capture2dPng(tab, { layout: layout || "Model", bbox: box, rotation });
  }
  await heardAgent([event]);
  return { json: { focused: true, file: event.file ?? event.model_file, note }, ...(png && { pngBase64: png }) };
}

/** Place a visible defect/annotation markup directly on an open 2D drawing from BYOK `cad_markup_add`. */
async function addMarkupByok({ file, kind, geometry, points, member = "", note = "" }) {
  if (!KIND_CODES.includes(kind)) throw new Error(`invalid kind: ${kind}`);
  if (!MIN_POINTS[geometry]) throw new Error(`invalid geometry: ${geometry}`);
  if (!Array.isArray(points) || points.length < MIN_POINTS[geometry] || !points.every((p) => Array.isArray(p) && p.length === 2 && p.every(Number.isFinite))) {
    throw new Error(`${geometry} requires at least ${MIN_POINTS[geometry]} [x, y] coordinate pairs`);
  }
  const tab = await drawingNamed(file);
  if (!tab.markupReady) await loadMarkup(tab);
  if (!tab.markup?.file) throw new Error("markup is not editable on this drawing");
  const { defects } = tab.markup.file;
  const numbers = defects.filter((d) => d.code.startsWith(`${kind}-`)).map((d) => Number(d.code.match(/(\d+)$/)?.[1] ?? 0));
  const defect = {
    id: `def_${crypto.randomUUID().slice(0, 8)}`,
    code: `${kind}-${String(Math.max(0, ...numbers) + 1).padStart(2, "0")}`,
    kind,
    geometry,
    points: points.map(([x, y]) => [x, y]),
    width_mm: null,
    length_m: null,
    area_m2: null,
    count_ea: geometry === "point" ? 1 : null,
    member: String(member ?? ""),
    memo: String(note ?? ""),
    photo_path: null,
    inspector: defects.at(-1)?.inspector ?? "AI Agent",
    updated_at: "",
  };
  measure(tab, defect);
  pushUndo(tab);
  defects.push(defect);
  tab.agentNewDefects.set(defect.id, performance.now() + 8000);
  setTimeout(() => cur() === tab && paintOverlay(), 8100);
  edited(tab, defect);
  if (cur() === tab) selectDefect(defect.id);
  const xs = defect.points.map((p) => p[0]);
  const ys = defect.points.map((p) => p[1]);
  const bbox = { min_x: Math.min(...xs), min_y: Math.min(...ys), max_x: Math.max(...xs), max_y: Math.max(...ys) };
  const summary = [defect.code, note].filter(Boolean).join(" · ");
  await heardAgent([{ tool: "cad_markup_add", file: tab.info.file, tab_id: tab.id, layout: "Model", bbox, summary, mutated: true }]);
  return { json: { added: true, id: defect.id, code: defect.code, kind, geometry, file: tab.info.file, length_m: defect.length_m, area_m2: defect.area_m2 } };
}

/** `file`, or `stem-2.ext`, `stem-3.ext`, ... when one of `existingNames` has that name already. */
function uniqueFileName(file, existingNames) {
  const dot = file.lastIndexOf(".") > 0 ? file.lastIndexOf(".") : file.length;
  let name = file;
  for (let n = 2; existingNames.includes(name); n += 1) name = `${file.slice(0, dot)}-${n}${file.slice(dot)}`;
  return name;
}

/** cad_create_2d of the page: a DXF built from the agent's entities and opened as a tab, which only a later call for the same name replaces. */
async function create2dByok(args) {
  cadGen ??= await import("./cad-gen.js");
  // What came in is built alone first, so that an error names an index of this call and what was built before stays as it is.
  let built = cadGen.buildDxf(args);
  const { file } = built;
  const existing = [...tabsMap.values()].find((tab) => tab.generated && tab.info.file === file);
  if (args.append && !existing) throw new Error(`no generated tab named ${file} to append to`);
  // A drawing the user opened, or one with defects not yet saved, stays: the new drawing takes another name.
  const oldId = existing && !unsaved(existing) ? existing.id : null;
  const target = oldId ? file : uniqueFileName(file, allTabs().map((tab) => tab.file));
  let spec = { file: target, unit: args.unit, layers: args.layers ?? [], entities: args.entities };
  if (args.append) {
    const old = existing.generatedSpec;
    const layers = new Map([...old.layers, ...spec.layers].map((layer) => [layer.name, layer]));
    spec = { file: target, unit: old.unit, layers: [...layers.values()], entities: [...old.entities, ...args.entities] };
    built = cadGen.buildDxf(spec);
  }
  const blob = new Blob([built.text], { type: "application/dxf" });
  const tab = await openFiles([{ file: new File([blob], target), path: target }]);
  Object.assign(tab, { generated: true, generatedBlob: blob, generatedSpec: spec });
  if (oldId && oldId !== tab.id) {
    const closed = await apiJson(`/api/tabs/${encodeURIComponent(oldId)}`, { method: "DELETE" });
    applyWorkspace(closed.workspace);
  }
  renderScopes();
  // What this call added is drawn again stroke by stroke before the agent is heard, so its next step waits for the pen.
  const strokes = choreoLive() ? cadGen.buildStrokes2d(args.entities, spec.unit) : [];
  if (strokes.length && cur() === tab) await playReplay2d(tab, strokes, byokStop?.signal);
  const bbox = spaceBbox(tab, "Model");
  const summary = `${tab.info.file} (${built.entityCount} entities)`;
  await heardAgent([{ tool: "cad_create_2d", file: tab.info.file, tab_id: tab.id, layout: "Model", bbox, summary, mutated: true }]);
  return {
    json: {
      created: !oldId, appended: Boolean(args.append), replaced: Boolean(oldId), file: tab.info.file, unit: tab.info.unit,
      entity_count: built.entityCount, layer_count: built.layerCount, bbox,
    },
  };
}

/** cad_create_3d of the page: a model built from the agent's parts, in a tab of its own that takes the place of the one it grew from. */
async function create3dByok(args) {
  cadGen ??= await import("./cad-gen.js");
  let built = cadGen.buildMesh3d(args);
  const { file } = built;
  const old = [...tabs3d.values()].find((model) => model.generated && model.file === file);
  if (args.append && !old) throw new Error(`no generated tab named ${file} to append to`);
  const target = old ? file : uniqueFileName(file, allTabs().map((tab) => tab.file));
  let spec = { file: target, unit: built.unit, parts: args.parts };
  if (args.append) {
    spec = { file: target, unit: old.generatedSpec.unit, parts: [...old.generatedSpec.parts, ...args.parts] };
    built = cadGen.buildMesh3d(spec);
  }
  const { unit, rawParts } = built;
  const model = computeMeshMetrics(rawParts);
  const blob = new Blob([cadGen.encodeBinaryStl(rawParts, unit)], { type: "model/stl" });
  // A tab of its own, never the id of the one replaced: what the viewer holds of that one is another model.
  const id = `m${++modelSeq}`;
  const entry = {
    id, kind: "3d", file: target, modelKey: target, format: "stl", unit, ...model, tool: "orbit", edges: true, measurePts: [], selectedPartId: null,
    generated: true, generatedBlob: blob, generatedSpec: spec,
  };
  if (args.append && old.cam3d) {
    // The model that grew is seen from where the last one was, from as far as fits it now.
    const { clientWidth, clientHeight } = $("stage3d");
    const { azimuth, elevation } = old.cam3d;
    const { distance } = resolveCamera3d(entry, { azimuth, elevation }, clientWidth / clientHeight || 1);
    entry.cam3d = { target: [0, 0, 0], distance, azimuth, elevation };
  }
  tabs3d.set(id, entry);
  // The new tab is in front before the old one goes, so the stage is never without a model.
  await openTab(id);
  if (old) {
    viewer3d.disposeTab(old.id);
    tabs3d.delete(old.id);
    renderTabs();
  }
  renderScopes();
  // The parts this call added come in one by one, after those that were there.
  const fromCount = args.append ? old.parts.length : 0;
  const addedCount = model.parts.length - fromCount;
  const durationMs = Math.min(2400, Math.max(650, addedCount * 95));
  if (choreoLive() && cur3d() === entry && addedCount > 0) await viewer3d.startReveal(fromCount, durationMs, byokStop?.signal);
  const summary = `${target} (${model.stats.parts} parts, ${model.stats.triangles} tris)`;
  await heardAgent([{ tool: "cad_create_3d", model_file: target, camera_3d: { preset: "iso" }, summary, mutated: true }]);
  const added = model.parts.slice(-args.parts.length);
  return {
    json: {
      created: !old, appended: Boolean(args.append), replaced: Boolean(old), file: target, unit, bbox: model.bbox, stats: model.stats,
      added_parts: added.map((p) => ({ id: p.id, name: p.name, triangles: p.triangles, area: p.area, volume: p.volume, bbox: p.bbox })),
    },
  };
}

/** What a tool of agent-byok.js answers here, from the drawings and models open in this page: see BYOK_TOOLS. */
async function byokTool(name, args) {
  if (cur3d() && ["cad_edit", "cad_script", "cad_markup_add"].includes(name)) throw new Error(t("editIn2d"));
  if (name === "cad_viewer_state") return { json: viewerState() };
  if (name === "cad_focus") return focusByok(args);
  if (name === "cad_markup_add") return addMarkupByok(args);
  if (name === "cad_create_2d") return create2dByok(args);
  if (name === "cad_create_3d") return create3dByok(args);
  const tab = await drawingNamed(args.file);
  if (name === "cad_coord") {
    const overlay = args.overlay_file == null ? null : await drawingNamed(args.overlay_file);
    if (tab.info.diff_mode || overlay?.info.diff_mode) throw new Error(t("coordNeedDrawing"));
    const overlay_tab = overlay?.id;
    const { offset = 0, limit = 50, lang = getLang() } = args;
    const page = new URLSearchParams({ tab: tab.id, paged: 1, offset, limit, max_bytes: 18000 });
    if (args.mode === "layers") {
      if (overlay_tab) page.set("overlay_tab", overlay_tab);
      return { json: await apiJson(`/api/coord-layers?${page}`) };
    }
    page.set("lang", lang);
    const { base_layers, overlay_layers, roles_confirmed, rules, align_tol_mm, size_tol_mm, match_radius_mm, cluster_radius_mm, premises } = args;
    const options = { base_layers, overlay_layers, roles_confirmed, rules, align_tol_mm, size_tol_mm, match_radius_mm, cluster_radius_mm, premises };
    return { json: await apiJson(`/api/coord?${page}`, postJson({ overlay_tab, options })) };
  }
  if (name === "cad_extrude_3d") {
    const { file, ...options } = args;
    return { json: await extrudeDrawing(tab, options) };
  }
  // Each of these has a tool of its own, so cad_info leaves them out.
  const {
    takeoff, lint: defaultLint, clusters = [], text_changes = [], diff_layers = [], diff_by_layer = [], takeoff_delta = null,
    diff_summary = null, tables = [], ...info
  } = tab.info;
  const syncRead = (bbox, summary = "", tone) => heardAgent([{ tool: name, file: tab.info.file, tab_id: tab.id, layout: tab.layout, bbox, summary, tone }]);
  if (name === "cad_info") {
    await syncRead(undefined, tab.info.file);
    return { json: { ...info, tables: tables.length } };
  }
  if (name === "cad_takeoff") {
    await syncRead(undefined, "takeoff");
    return { json: takeoff };
  }
  if (name === "cad_lint") {
    const lint = await fetchLint(tab, args.profile ?? tab.lintProfile);
    const firstBox = lint?.findings?.find((f) => f.bbox)?.bbox;
    // The list holds at most 100 findings of a rule: the summary counts them all.
    const total = lint?.summary?.total ?? lint?.findings?.length ?? 0;
    await syncRead(firstBox, total > 0 ? t("stepLintWarn", { n: total }) : t("stepLintPass"), total > 0 ? "warn" : "pass");
    return { json: lint };
  }
  if (name === "cad_diff") {
    const firstBox = clusters[0] ? { min_x: clusters[0].min_x, min_y: clusters[0].min_y, max_x: clusters[0].max_x, max_y: clusters[0].max_y } : undefined;
    await syncRead(firstBox, `${clusters.length} areas`);
    return { json: byok.formatDiffResult(tab.info, args) };
  }
  if (name === "cad_grep") {
    const res = await apiJson(`/api/grep?q=${encodeURIComponent(args.query)}&${scopeQuery("tab", tab)}`);
    const hit = res?.matches?.[0];
    const hitBox = hit?.bbox ?? (Number.isFinite(hit?.x) && Number.isFinite(hit?.y) ? { min_x: hit.x, min_y: hit.y, max_x: hit.x, max_y: hit.y } : undefined);
    await syncRead(hitBox, args.query);
    return { json: res };
  }
  if (name === "cad_query") {
    const page = new URLSearchParams({ tab: tab.id });
    for (const key of [...Object.keys(queryFields), "text", "limit", "offset"]) if (args[key] != null) page.set(key, args[key]);
    if (args.bbox) page.set("bbox", args.bbox.join(","));
    const res = await apiJson(`/api/query?${page}`);
    const [min_x, min_y, max_x, max_y] = res.entities[0]?.bbox ?? [];
    await syncRead(res.entities.length ? { min_x, min_y, max_x, max_y } : undefined, `${res.total_matched} entities`);
    return { json: res };
  }
  if (name === "cad_script") {
    const result = await runScript(tab, args.script);
    await syncRead(result.edit?.bbox, t("scriptDone", { n: result.report.commands_run }));
    return { json: result };
  }
  if (name === "cad_edit") {
    // The same edit as one made by hand: it waits for those before it, and Ctrl+Z takes it back.
    const operations = args.operations.map((op) => op.op.endsWith("viewport") || op.op === "set_viewport_layers"
      ? { layout: tab.layout, ...op } : op);
    const summary = await editTab(tab, "", operations);
    const text = `${tab.info.file} (${args.operations.length} operations)`;
    await heardAgent([{ tool: name, file: tab.info.file, tab_id: tab.id, layout: tab.layout, bbox: tab.layout === "Model" ? summary.bbox ?? undefined : spaceBbox(tab), summary: text, mutated: true }]);
    return { json: summary };
  }
  if (name === "cad_tables") {
    if (args.table == null) {
      await syncRead(tables[0]?.bbox, `${tables.length} tables`);
      return { json: { tables } };
    }
    const page = new URLSearchParams({ tab: tab.id, table: args.table });
    for (const key of ["offset", "limit"]) if (args[key] != null) page.set(key, args[key]);
    const res = await apiJson(`/api/table?${page}`);
    await syncRead(res?.bbox ?? tables[args.table]?.bbox, `table ${args.table}`);
    return { json: res };
  }
  throw new Error(`unknown tool: ${name}`);
}

/** One turn: the prompt goes out with what was said before, and the answer and the tools on its way are listed. */
async function sendByok(promptOverride, displayText) {
  const rawPrompt = typeof promptOverride === "string" ? promptOverride : $("byok-prompt").value;
  const [apiKey, text] = [$("byok-key").value.trim(), rawPrompt.trim()];
  const hasTrial = Boolean(byok?.BYOK_PROVIDERS?.demo?.noKey);
  const provider = apiKey ? (byok.detectByokProvider(apiKey) || $("byok-provider").value) : (hasTrial ? "demo" : "");
  const noKey = provider === "demo";
  if ((!noKey && !apiKey) || !provider || !(text || pendingImages.length) || byokStop) return;
  if (!noKey) {
    byok.saveByokKey("", apiKey);
    byok.saveByokKey(provider, apiKey);
  }
  const selCtx = currentSelectionContext();
  const effectiveText = text || byok.REVIEW_PRESETS.sketch[getLang()];
  const modelText = selCtx ? `${selCtx}\n\n${effectiveText}` : effectiveText;
  const images = pendingImages.splice(0);
  byokMessages.push({ role: "user", text: modelText, images });
  $("byok-drawer").classList.add("has-history");
  renderAttachments();
  byokSay("user", displayText || text || t("presetSketch"), images);
  if (typeof promptOverride !== "string") $("byok-prompt").value = "";
  byokStop = new AbortController();
  $("byok-send").hidden = true;
  $("byok-stop").hidden = false;
  let said = "";
  let errored = false;
  // The step card of the tool under way, and what that tool was asked and answered: a tool_end tells only the size of the answer.
  let activeStepLi = null;
  let lastStep = null;
  try {
    const answer = await byok.runByokAgent({
      provider, apiKey, messages: byokMessages, signal: byokStop.signal,
      model: $("byok-model").value.trim() || undefined,
      // Let agent-byok.js catch tool errors so it logs them and marks Anthropic tool_result is_error.
      executeTool: async (name, args) => {
        const res = await byokTool(name, args ?? {});
        lastStep = { name, args: args ?? {}, res };
        return res;
      },
      onEvent: (ev) => {
        if (ev.type === "tool_start") {
          lastStep = null;
          activeStepLi = el("li", { className: "is-step is-running" }, el("span", { className: "step-dot" }), el("span", { className: "step-text", textContent: safeFormatStart(ev.name, ev.args) }));
          activeStepLi.dataset.tool = ev.name;
          $("byok-log").append(activeStepLi);
          activeStepLi.scrollIntoView({ block: "nearest" });
        } else if (ev.type === "tool_end") {
          const summary = String(ev.summary ?? "");
          // A tool that failed left no answer, and the one before it is not its own.
          const step = summary.startsWith("error:")
            ? { tone: "warn", badge: t(ev.name === "cad_coord" ? "sideCoord" : "stepBadgeError"), text: summary.slice(6).trim() || ev.name }
            : safeFormatDone(lastStep?.name ?? ev.name, lastStep?.args, lastStep?.res);
          activeStepLi ??= $("byok-log").appendChild(el("li", { className: "is-step" }));
          endStep(activeStepLi, step);
          activeStepLi = null;
          lastStep = null;
        } else if (ev.type === "text") byokSay("assistant", (said = ev.text));
        else if (ev.type === "error") {
          errored = true;
          byokSay("error", ev.message);
        }
      },
    });
    if (answer.text) byokMessages.push({ role: "assistant", text: answer.text });
    else if (errored) byokMessages.pop();
    if (answer.text && answer.text !== said) byokSay("assistant", answer.text);
  } catch (e) {
    byokMessages.pop();
    if (!errored && e.name !== "AbortError") byokSay("error", e.message);
  } finally {
    // A turn stopped in the middle of a tool hears no tool_end for it.
    if (activeStepLi) endStep(activeStepLi, { tone: "warn", badge: t("stepBadgeStopped"), text: activeStepLi.lastChild.textContent });
    activeStepLi = null;
    byokStop = null;
    $("byok-send").hidden = false;
    $("byok-stop").hidden = true;
  }
}

// ── Start ───────────────────────────────────────────────────────────────────

async function start() {
  let useClassic = false;
  try {
    const saved = localStorage.getItem("cad-theme");
    if (saved === "light" || saved === "dark") savedCadTheme = saved;
    useClassic = localStorage.getItem("cad-workspace") === "classic";
  } catch {
    // Use the page defaults.
  }
  if (useClassic) setWorkspace(true);
  else setTheme(savedCadTheme, { persist: false });
  track("pv", "/cad");
  // Agents are met in either page: the MCP client of a server, or the one that runs in the page itself.
  $("agent-btn").hidden = false;
  renderAgentBtn();
  renderMcpConnect();
  // The engine of the page starts with nothing open, so only a server is asked.
  if (transport.mode === "http") {
    const opened = await apiJson("/api/workspace");
    // What `cad serve --ctb` starts with.
    plotStyle = opened.plot_style ?? "";
    applyWorkspace(opened);
    watchAgent();
  }
  const [first] = workspace.tabs;
  if (first) await openTab(first.id);
  else activateTab(null);
  showSide(first?.diff_mode ? "compare" : first || !workspace.folder ? "layers" : "search");
  const sample = new URLSearchParams(location.search).get("sample");
  if (transport.mode === "wasm" && SAMPLES.includes(sample)) await loadSample(sample);
}

applyI18n();
syncThemeLabels();
populateKinds();
populateCadMenus();
renderPlotStyles();
// A narrow page starts with all of its height for the drawing: the navigation panel opens from its button.
if (window.matchMedia("(max-width: 900px)").matches) toggleSidebar();
$("kind").addEventListener("change", (e) => (cur().defectKind = e.target.value));
$("toggle-workspace").addEventListener("click", () => setWorkspace(!classic()));
$("extrude-3d").addEventListener("click", extrudeDialog);
$("view-dim-toggle").addEventListener("click", (e) => run(async () => {
  const mode = e.target.dataset.dim;
  const tab = activeDrawing();
  if (!mode || mode === tab.viewMode) return;
  if (mode === "3d" && !await drawingModel(tab)) return;
  if (activeDrawing() === tab && !showingStart) switchView(tab, mode);
}));
$("tools").addEventListener("click", (e) => {
  const tool = e.target.closest("[data-tool]")?.dataset.tool;
  if (tool) setTool(tool);
});
$("defect-toggle").addEventListener("click", () => {
  const tab = cur();
  if (!canDrawMarkup(tab)) return;
  setTool(DEFECT_TOOLS.includes(tab.tool) ? "select" : "line");
});
$("draft-toggle").addEventListener("click", () => setTool(cur().tool === "cad" ? "select" : "cad"));
$("cad-bar").addEventListener("click", (e) => {
  if (cur3d()) return;
  const { cad: alias, cadToggle: key } = e.target.closest("button")?.dataset ?? {};
  if (key) cadToggle(key);
  else if (alias === "U" || alias === "REDO") run(() => cadHistory(cur(), alias === "U" ? "undo" : "redo"));
  else if (alias === "PR") showCadProps(false);
  else if (alias === "LA") openLayerMgr();
  else if (alias) startCad(alias);
});
$("cad-bar").addEventListener("change", (e) => {
  if (cur3d() || !e.target.value) return;
  cadCmd = null;
  COMMANDS.find((cmd) => cmd.alias === e.target.value).run();
  e.target.value = "";
  // What the command asks for next is typed into the command bar, not into the menu.
  $("cmd-bar-input").focus();
});
$("layer-mgr-open").addEventListener("click", openLayerMgr);
$("layer-new").addEventListener("submit", (e) => {
  e.preventDefault();
  run(() => layerEdit(cur(), { op: "upsert_layer", name: $("layer-new-name").value.trim() }));
  $("layer-new-name").value = "";
});
$("new-blank").addEventListener("click", () => run(newBlank));
$("toggle-sidebar").addEventListener("click", toggleSidebar);
$("finish").addEventListener("click", finishDraft);
$("fit").addEventListener("click", fitView);
$("fit-3d").addEventListener("click", fitView);
$("grid-toggle").addEventListener("click", toggleGrid);
$("grid-toggle-3d").addEventListener("click", toggleGrid);
$("edges-toggle").addEventListener("click", toggleEdges);
$("view-3d").addEventListener("change", (e) => {
  viewer3d.setViewPreset(e.target.value);
  // Back to its title, so that the same view can be asked for again, and off the keys of the viewport.
  e.target.value = "";
  e.target.blur();
});
$("rotate").addEventListener("click", (e) => rotateBy(e.shiftKey ? -QUARTER_TURN : QUARTER_TURN));
$("rot-pill").addEventListener("click", () => rotateBy(-cur().cam.rot));

let compassDrag = null;
const compassAngle = (e) => {
  const box = $("compass").getBoundingClientRect();
  return Math.atan2(e.clientY - (box.top + box.height / 2), e.clientX - (box.left + box.width / 2));
};
$("compass").addEventListener("pointerdown", (e) => {
  if (!cur() || e.button !== 0) return;
  e.preventDefault();
  $("compass").setPointerCapture(e.pointerId);
  compassDrag = { id: e.pointerId, startX: e.clientX, startY: e.clientY, angle: compassAngle(e), moved: false };
});
$("compass").addEventListener("pointermove", (e) => {
  if (!compassDrag || compassDrag.id !== e.pointerId || !cur()) return;
  const next = compassAngle(e);
  if (!compassDrag.moved && Math.hypot(e.clientX - compassDrag.startX, e.clientY - compassDrag.startY) < CLICK_SLOP_PX) return;
  if (!compassDrag.moved) {
    compassDrag.moved = true;
    $("compass").classList.add("is-dragging");
  }
  rotateBy(next - compassDrag.angle);
  compassDrag.angle = next;
});
const endCompass = (e) => {
  if (!compassDrag || compassDrag.id !== e.pointerId) return;
  const { moved } = compassDrag;
  compassDrag = null;
  $("compass").classList.remove("is-dragging");
  if (!moved && e.type === "pointerup" && cur()) {
    const { rot } = cur().cam;
    rotateBy(rot !== 0 ? -rot : (e.shiftKey ? -QUARTER_TURN : QUARTER_TURN));
  }
};
$("compass").addEventListener("pointerup", endCompass);
$("compass").addEventListener("pointercancel", endCompass);
$("compass").addEventListener("lostpointercapture", endCompass);
$("compass").addEventListener("keydown", (e) => {
  if ((e.key === "Enter" || e.key === " ") && cur()) {
    e.preventDefault();
    const { rot } = cur().cam;
    rotateBy(rot !== 0 ? -rot : (e.shiftKey ? -QUARTER_TURN : QUARTER_TURN));
  }
});
$("restore-draft").addEventListener("click", () => run(() => restoreDraft(cur())));
$("discard-draft").addEventListener("click", () => run(() => discardDraft(cur())));
$("save").addEventListener("click", () => run(() => save(cur())));
$("reload").addEventListener("click", () => run(() => {
  const tab = cur();
  disposeDrawingModel(tab);
  renderTools();
  renderScopes();
  return loadMarkup(tab);
}));
$("layers-on").addEventListener("click", () => setAllLayers(true));
$("layers-off").addEventListener("click", () => setAllLayers(false));
$("layer-filter").addEventListener("input", () => renderLayers(cur()));
$("iso-clear").addEventListener("click", () => toggleIsolation(cur().isolated.name));
$("diff-toggle").addEventListener("click", () => {
  const tab = cur();
  if (!tab.info.world_bbox) return;
  if (tab.layout !== "Model") {
    // From a layout the button leads to the diff, which is of Model Space.
    tab.mode = "diff";
    setLayout(tab, "Model");
    return;
  }
  tab.mode = tab.mode === "diff" ? "normal" : "diff";
  renderDiffBar(tab);
  visibilityChanged(tab);
});
$("cluster-prev").addEventListener("click", () => stepCluster(-1));
$("cluster-next").addEventListener("click", () => stepCluster(1));
$("swap").addEventListener("click", () => run(() => swapTab(cur())));
$("diff-revcloud-btn").addEventListener("click", () => run(async () => {
  const result = await apiJson(`/api/diff-revclouds?${tabQuery(cur())}`, postJson({}));
  await openEditedDrawing(result);
}));

function openWorkflow(side) {
  if (showingStart && (cur() || cur3d())) {
    showingStart = false;
    renderActiveTab();
  }
  document.body.classList.remove("sidebar-hidden");
  $("toggle-sidebar").setAttribute("aria-pressed", true);
  showSide(side);
}

let lastCmd = "";
function submitCmdBar(raw) {
  const typed = raw.trim();
  // A command of CAD mode takes what is typed first: a point, its value, or a bare Enter.
  const live = cur()?.tool === "cad" && cadCmd;
  if (live && cadTyped(cur(), typed)) {
    if (typed) recordCommand(typed);
    $("cmd-bar-input").value = "";
    return;
  }
  if (!typed) return;
  const upper = typed.toUpperCase();
  const visible = COMMANDS.filter((c) => (!c.wasmOnly || transport.mode === "wasm") && (c.mode !== "3d" || cur3d()));
  const isReady = (c) => COMMAND_READY[c.mode]() && (!c.anyData || canExport());
  const exact = visible.find((c) => (c.alias === upper || CAD[c.alias]?.name === upper || (upper === "PURGE" && c.alias === "PU")) && isReady(c));
  // Mid-command the bar keeps the keys: only another command takes its place, never the palette.
  if (live && !exact) {
    $("cmd-bar-input").value = "";
    toast(t("cadBadInput"));
    return;
  }
  const partial = exact ? [exact] : visible.filter((c) => isReady(c) && `${c.alias} ${t(c.labelKey)}`.toLowerCase().includes(typed.toLowerCase()));
  if (exact || partial.length === 1) {
    const cmd = exact ?? partial[0];
    lastCmd = cmd.alias;
    $("cmd-bar-hint").textContent = `Last: ${cmd.alias}`;
    $("cmd-bar-input").value = "";
    $("cmd-bar-input").blur();
    runCommand(cmd);
    // A drafting command goes on taking its points and values here.
    if (cadCmd) $("cmd-bar-input").focus();
    return;
  }
  $("cmd-bar-input").value = "";
  $("cmd-bar-input").blur();
  openPalette();
  $("cmd-input").value = typed;
  chosen = 0;
  renderPalette();
}

$("tab-start").addEventListener("click", () => {
  showingStart = true;
  renderActiveTab();
});
$("wf-inspect").addEventListener("click", () => {
  const tab = cur();
  if (!tab || !canDrawMarkup(tab)) return;
  if (showingStart) {
    showingStart = false;
    renderActiveTab();
  }
  const entering = !DEFECT_TOOLS.includes(tab.tool);
  setTool(entering ? "line" : "select");
  if (entering && document.body.classList.contains("inspector-hidden")) toggleInspector();
});
$("takeoff-export").addEventListener("click", () => run(() => exportFile("takeoff_xlsx")));
$("grid-pill").addEventListener("click", toggleGrid);
$("cmd-bar").addEventListener("submit", (e) => {
  e.preventDefault();
  submitCmdBar($("cmd-bar-input").value);
});
$("cmd-bar-input").addEventListener("keydown", (e) => {
  if (e.key === "Escape") {
    e.preventDefault();
    e.currentTarget.value = "";
    e.currentTarget.blur();
    if (cur()?.tool === "cad") cadEscape(cur());
  } else if (e.key === "ArrowUp" && lastCmd && !e.currentTarget.value) {
    e.preventDefault();
    e.currentTarget.value = lastCmd;
  }
});

$("side-tabs").addEventListener("click", (e) => {
  const btn = e.target.closest("[data-side]");
  if (btn && !btn.disabled) openWorkflow(btn.dataset.side);
});
for (const group of [$("attr-scope"), $("search-scope")]) {
  group.addEventListener("click", (e) => {
    if (!e.target.dataset.scope) return;
    wantedScope = e.target.dataset.scope;
    renderScopes();
    refreshSide();
  });
}
$("attr-block").addEventListener("change", () => {
  attrLimit = MAX_ROWS;
  renderAttrs();
});
$("attrs-export").addEventListener("click", () => run(() => exportFile("attrs_xlsx")));
$("lint-export").addEventListener("click", () => run(() => exportFile("lint_xlsx")));
$("lint-profile").addEventListener("change", (e) => run(() => updateLint(cur(), e.target.value)));
$("show-lint").addEventListener("click", () => showCoord(false));
$("show-coord").addEventListener("click", () => showCoord(true));
$("coord-overlay-tab").addEventListener("change", () => syncCoord());
$("coord-layers-box").addEventListener("toggle", renderCoordLayers);
$("coord-roles-confirmed").addEventListener("change", clearCoord);
$("coord-premises").addEventListener("input", clearCoord);
$("coord-premises").addEventListener("submit", (e) => e.preventDefault());
$("coord-run").addEventListener("click", () => run(runCoord));
$("coord-list").addEventListener("change", updateCoordClouds);
$("coord-revclouds").addEventListener("click", () => run(createCoordClouds));
$("coord-export").addEventListener("click", () => run(exportCoord));
$("sheets-pdf").addEventListener("click", () => run(() => exportFile("sheets_pdf")));
$("sheets-xlsx").addEventListener("click", () => run(() => exportFile("sheets_xlsx")));
$("tables-export").addEventListener("click", () => run(() => exportFile("tables_xlsx")));
$("search-form").addEventListener("submit", (e) => {
  e.preventDefault();
  query = $("search-q").value.trim();
  run(search);
});

$("export-menu").addEventListener("beforetoggle", (e) => {
  if (e.newState !== "open") return;
  const tab = cur();
  const hasAttrs = scopeOf(wantedScope) === "folder" ? Boolean(workspace.folder?.has_attrs) : Boolean(tab?.info.has_attrs);
  const sheetCount = tab?.info.sheets?.length ?? 0;
  for (const item of e.target.querySelectorAll("[data-kind]")) {
    const { kind } = item.dataset;
    item.disabled = !(kind === "mesh_stl" ? hasMesh(activeDrawing()) : kind.startsWith("diff_") ? tab?.info.diff_mode
      : kind === "attrs_xlsx" ? hasAttrs : kind.startsWith("sheets_") ? sheetCount
      : kind === "tables_xlsx" ? tab?.info.tables?.length : kind.startsWith("modified_") ? tab?.dirty : tab);
    if (kind === "sheets_pdf") item.textContent = t("expSheetsPdf") + (sheetCount ? ` (${num(sheetCount, 0)})` : "");
  }
  const editable = canEditMarkup(tab);
  for (const item of e.target.querySelectorAll("[data-action]")) {
    const { action } = item.dataset;
    item.disabled = action === "publish" ? !COMMAND_READY.publish()
      : action.startsWith("upload_") ? transport.crashed
      : action === "download_generated" ? !activeDoc()?.generatedBlob
      : action === "export_markup_json" ? !(tab && (editable || transport.crashed || Boolean(tab.restoreFailed && tab.markup?.file)))
      : !editable || transport.crashed;
  }
  const fonts = workspace.shx_fonts ?? [];
  $("upload-shx").textContent = t("uploadShx") + (fonts.length ? ` (${num(fonts.length, 0)})` : "");
  $("upload-shx").title = fonts.join(", ");
  // The menu hangs below the button, clear of the toolbar that would clip it.
  const button = $("export").getBoundingClientRect();
  e.target.style.top = `${button.bottom + 4}px`;
  e.target.style.right = `${Math.max(8, Math.min(window.innerWidth - button.right, window.innerWidth - 228))}px`;
});
$("export-menu").addEventListener("click", (e) => {
  const { kind, action } = e.target.dataset;
  if (!kind && !action) return;
  e.currentTarget.hidePopover();
  if (action === "publish") publishDialog();
  else if (action === "upload_ctb") $("pick-ctb").click();
  else if (action === "upload_shx") $("pick-shx").click();
  else if (action === "import_markup_json") $("pick-markup").click();
  else if (action === "export_markup_json") run(() => exportMarkupJson(cur()));
  else if (action === "download_generated") download(activeDoc().generatedBlob, cur()?.info.file ?? cur3d().file);
  else run(() => exportFile(kind));
});
$("pick-markup").addEventListener("change", (e) => {
  const [picked] = e.target.files;
  e.target.value = "";
  if (picked) run(() => importMarkupJson(cur(), picked));
});
for (const [input, route] of [["pick-ctb", "/api/plot-style"], ["pick-shx", "/api/fonts/shx"]]) {
  $(input).addEventListener("change", (e) => {
    const [picked] = e.target.files;
    e.target.value = "";
    if (picked) run(() => uploadSidecar(route, picked));
  });
}
$("plot-style").addEventListener("change", (e) => setPlotStyle(e.target.value));
$("plot-preview").addEventListener("click", togglePlotPreview);

$("agent-menu").addEventListener("beforetoggle", (e) => {
  if (e.newState !== "open") return;
  renderMcpConnect();
  // The menu opens upward from its button in the status bar.
  const button = $("agent-btn").getBoundingClientRect();
  e.target.style.bottom = `${window.innerHeight - button.top + 4}px`;
  e.target.style.right = `${Math.max(8, window.innerWidth - button.right)}px`;
});
$("mcp-clients")?.addEventListener("click", (e) => {
  const id = e.target.closest("[data-mcp-client]")?.dataset.mcpClient;
  if (!id) return;
  mcpClient = id;
  renderMcpConnect();
});
$("mcp-copy")?.addEventListener("click", copyMcpConfig);
$("mcp-deeplink")?.addEventListener("click", (e) => {
  const live = currentMcpLive();
  if (!live) return;
  e.preventDefault();
  const { deepLink } = buildMcpConnect(mcpClient, { live });
  if (deepLink) location.assign(deepLink);
});
$("mcp-prompt-copy")?.addEventListener("click", () => {
  $("agent-menu").hidePopover();
  navigator.clipboard?.writeText(t("mcpStarterPrompt")).then(() => toast(t("mcpPromptCopied")), () => {});
});
$("byok-to-mcp")?.addEventListener("click", () => {
  $("byok-drawer").hidden = true;
  $("agent-menu").showPopover();
});
document.addEventListener("click", (e) => {
  const mode = e.target.closest("[data-agent-view]")?.dataset.agentView;
  if (mode) setAgentViewMode(mode);
  // Copy what a button names, or the command beside it.
  const copy = e.target.closest("[data-copy]");
  if (!copy) return;
  const text = copy.dataset.copy || copy.parentElement.querySelector("code").textContent;
  // The toast is under the menu.
  copy.closest("[popover]")?.hidePopover();
  navigator.clipboard?.writeText(text).then(() => toast(t("copied")), () => {});
});
// In POV the first touch of the stage takes the view back: the agent goes on in its PiP.
for (const type of ["pointerdown", "wheel"]) {
  for (const area of [stage, $("stage3d")]) {
    area.addEventListener(type, () => agentViewMode === "pov" && setAgentViewMode("pip"), { capture: true, passive: true });
  }
}
$("byok-open").addEventListener("click", () => run(openByok));
$("byok-close").addEventListener("click", () => ($("byok-drawer").hidden = true));
$("byok-speed").addEventListener("click", () => {
  choreoSpeed = choreoSpeed === "live" ? "instant" : "live";
  const button = $("byok-speed");
  button.setAttribute("aria-pressed", String(choreoSpeed === "live"));
  button.dataset.i18n = choreoSpeed === "live" ? "byokSpeedLive" : "byokSpeedInstant";
  button.textContent = t(button.dataset.i18n);
  if (choreoSpeed === "instant") {
    stopReplay2d();
    viewer3d.stopReveal();
  }
});
$("byok-key").addEventListener("input", () => syncByokModels());
$("byok-key").addEventListener("change", () => syncByokModels({ immediate: true }));
$("byok-provider").addEventListener("change", () => syncByokModels({ immediate: true, manualProvider: true }));
$("byok-stop").addEventListener("click", () => byokStop?.abort());
$("byok-clear").addEventListener("click", () => {
  const tab = cur();
  if (tab) {
    tab.pickSeq++;
    tab.picked = null;
    tab.sel.clear();
    tab.selProps.clear();
    requestPaint();
  } else if (cur3d()) {
    cur3d().selectedPartId = null;
    viewer3d.redraw();
  }
  renderInspector();
});
const presetPrompt = (key) => byok.REVIEW_PRESETS[key][getLang()].replaceAll("\n", " ");
$("byok-presets").addEventListener("click", (e) => {
  const key = e.target.dataset.preset;
  if (!key) return;
  $("byok-prompt").value = presetPrompt(key);
  $("byok-prompt").focus();
});
$("byok-attach").addEventListener("click", () => $("byok-file-img").click());
$("byok-file-img").addEventListener("change", (e) => {
  const files = [...e.target.files];
  e.target.value = "";
  run(() => attachSketches(files));
});
$("byok-prompt").addEventListener("paste", (e) => {
  const files = [...e.clipboardData.files];
  if (!files.some((file) => file.type.startsWith("image/"))) return;
  e.preventDefault();
  run(() => attachSketches(files));
});
for (const type of ["dragenter", "dragover", "drop"]) {
  $("byok-drawer").addEventListener(type, (e) => {
    e.preventDefault();
    e.stopPropagation();
    $("drop-overlay").hidden = true;
    if (type === "drop") run(() => attachSketches([...e.dataTransfer.files]));
  });
}
$("byok-form").addEventListener("submit", (e) => {
  e.preventDefault();
  const text = $("byok-prompt").value.trim();
  const preset = [...$("byok-presets").children].find((button) => presetPrompt(button.dataset.preset) === text);
  run(() => sendByok(undefined, preset?.textContent));
});

$("toggle-inspector").addEventListener("click", toggleInspector);
$("open-palette").addEventListener("click", openPalette);
$("cmd-palette").addEventListener("click", (e) => {
  if (e.target === e.currentTarget) e.currentTarget.close();
});
$("cmd-input").addEventListener("input", () => {
  chosen = 0;
  renderPalette();
});
$("cmd-input").addEventListener("keydown", (e) => {
  const step = { ArrowDown: 1, ArrowUp: -1, Enter: 0, Escape: 0 }[e.key];
  if (step === undefined || e.isComposing) return;
  // Kept from the document, where Enter and Escape act on the drawing.
  e.preventDefault();
  e.stopPropagation();
  if (e.key === "Escape") {
    $("cmd-palette").close();
    return;
  }
  chosen += step;
  const command = renderPalette();
  if (e.key === "Enter" && command) runCommand(command);
});

$("feedback-form").addEventListener("submit", (e) => run(() => submitFeedback(e)));
$("feedback-cancel").addEventListener("click", () => $("feedback-dialog").close());
$("feedback-close").addEventListener("click", () => $("feedback-dialog").close());
$("feedback-dialog").addEventListener("click", (e) => {
  if (e.target === e.currentTarget) e.currentTarget.close();
});

document.addEventListener("click", (e) => {
  if (e.target.closest("[data-open-feedback]")) {
    openFeedback();
    return;
  }
  if (e.target.closest("[data-nav-home]")) {
    track("app", "nav:home");
    return;
  }
  if (e.target.closest("[data-toggle-lang]")) {
    toggleLang();
    return;
  }
  if (e.target.closest("[data-toggle-theme]")) {
    toggleTheme();
    return;
  }
  const kind = e.target.closest("[data-open]")?.dataset.open;
  if (kind) pickFiles(kind);
  const sample = e.target.closest("[data-sample]")?.dataset.sample;
  if (sample) run(() => loadSample(sample));
});
$("pick-file").addEventListener("change", (e) => {
  const files = [...e.target.files];
  e.target.value = "";
  if (pickKind === "compare" && (files.length !== 2 || !files.every((file) => CAD_FILE.test(file.name)))) {
    toast(t("pickTwoCompare"));
    return;
  }
  run(() => openAny(files.map((file) => ({ file, path: file.name }))));
});
$("pick-folder").addEventListener("change", (e) => {
  const files = [...e.target.files];
  e.target.value = "";
  // Each path starts with the chosen folder, which names the workspace folder instead.
  const firstRel = files[0]?.webkitRelativePath ?? "";
  const root = firstRel.includes("/") ? firstRel.split("/")[0] : "";
  run(() => openFiles(files.map((file) => {
    const rel = file.webkitRelativePath ?? "";
    const path = root && rel.startsWith(`${root}/`) ? rel.slice(root.length + 1) : file.name;
    return { file, path };
  }), true, root || undefined));
});

const carriesFiles = (e) => e.dataTransfer?.types.includes("Files");
for (const type of ["dragenter", "dragover"]) {
  window.addEventListener(type, (e) => {
    if (!carriesFiles(e)) return;
    e.preventDefault();
    $("drop-overlay").hidden = false;
  });
}
window.addEventListener("dragleave", (e) => {
  // Without a next target the drag left the window.
  if (!e.relatedTarget) $("drop-overlay").hidden = true;
});
window.addEventListener("drop", (e) => {
  if (!carriesFiles(e)) return;
  e.preventDefault();
  $("drop-overlay").hidden = true;
  // Both are only there to take while the event runs. Folders come as entries alone.
  const files = [...e.dataTransfer.files];
  const entries = [...e.dataTransfer.items].map((item) => item.webkitGetAsEntry()).filter(Boolean);
  run(() => (entries.some((entry) => entry.isDirectory)
    ? openDropped(entries)
    : openAny(files.map((file) => ({ file, path: file.name })))));
});

new ResizeObserver(() => {
  if (cur()) cameraChanged();
  else if (cur3d()) viewer3d.resize();
}).observe(stage.parentElement);
window.addEventListener("beforeunload", (e) => {
  if ([...tabsMap.values()].some((tab) => unsettled(tab) || tab.dirty)) e.preventDefault();
});
run(start);

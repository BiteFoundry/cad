// Camera and object-snap math of the 2D view, shared by the page and node --test.
//
// A camera is { x, y, scale, rot }: the world point at the stage center, CSS pixels per drawing
// unit, and how far the view is turned clockwise on screen, in radians. World Y points up.

const TURN = 2 * Math.PI;

/** `rad` within [0, 2π), where a rounding error away from a whole turn is 0. */
export function normalizeRot(rad) {
  const r = ((rad % TURN) + TURN) % TURN;
  return r < 1e-9 || TURN - r < 1e-9 ? 0 : r;
}

export function toScreenPoint([x, y], cam, stageW, stageH) {
  const [dx, dy] = [(x - cam.x) * cam.scale, (cam.y - y) * cam.scale];
  const [cos, sin] = [Math.cos(cam.rot), Math.sin(cam.rot)];
  return [stageW / 2 + dx * cos - dy * sin, stageH / 2 + dx * sin + dy * cos];
}

export function toWorldPoint([sx, sy], cam, stageW, stageH) {
  const [dx, dy] = [sx - stageW / 2, sy - stageH / 2];
  const [cos, sin] = [Math.cos(cam.rot), Math.sin(cam.rot)];
  return [cam.x + (dx * cos + dy * sin) / cam.scale, cam.y - (dy * cos - dx * sin) / cam.scale];
}

/** Width and height of the upright box around a `stageW` by `stageH` rectangle turned by `rot`. */
export function rotatedWorldSize(stageW, stageH, rot) {
  const [cos, sin] = [Math.abs(Math.cos(rot)), Math.abs(Math.sin(rot))];
  return [stageW * cos + stageH * sin, stageW * sin + stageH * cos];
}

/** The camera turned by `rot` that shows `box`, a drawing bounding box, with `margin` around it. */
export function fitCameraBox(box, stageW, stageH, margin, rot) {
  const { min_x, min_y, max_x, max_y } = box ?? { min_x: 0, min_y: 0, max_x: 1, max_y: 1 };
  const [width, height] = rotatedWorldSize(max_x - min_x, max_y - min_y, rot);
  const scale = Math.min(stageW / width, stageH / height) / margin;
  // A single point has no size to fit.
  return { x: (min_x + max_x) / 2, y: (min_y + max_y) / 2, scale: Number.isFinite(scale) && scale > 0 ? scale : 1, rot };
}

/** World distance between grid lines at least 36 px apart: the next of 1, 2 or 5 times a power of ten. */
export function gridStepForScale(scale) {
  const raw = 36 / scale;
  const decade = 10 ** Math.floor(Math.log10(raw));
  // A rounding error above a step still takes that step.
  return decade * ([1, 2, 5].find((m) => m * decade >= raw * (1 - 1e-9)) ?? 10);
}

/**
 * SVG path data of a revision cloud around `corners`, the screen points of a box in either winding:
 * each edge is cut into at most 200 arcs, each at most `chord` long, that bulge a quarter of their
 * length away from the centroid. "" when no edge has a length.
 */
export function cloudPath(corners, chord = 12) {
  const cx = corners.reduce((sum, p) => sum + p[0], 0) / corners.length;
  const cy = corners.reduce((sum, p) => sum + p[1], 0) / corners.length;
  const at = (x, y) => `${Math.round(x * 100) / 100},${Math.round(y * 100) / 100}`;
  let d = "";
  corners.forEach(([ax, ay], i) => {
    const [bx, by] = corners[(i + 1) % corners.length];
    const len = Math.hypot(bx - ax, by - ay);
    if (!(len > 1e-3)) return;
    const count = Math.min(200, Math.max(1, Math.ceil(len / chord)));
    const step = len / count;
    const [ux, uy] = [(bx - ax) / len, (by - ay) / len];
    // Of the two normals of the edge, the one that points away from the centroid.
    const out = -uy * ((ax + bx) / 2 - cx) + ux * ((ay + by) / 2 - cy) > 0 ? 1 : -1;
    const [nx, ny] = [-uy * out, ux * out];
    const k = (5 * step) / 12;
    if (!d) d = `M${at(ax, ay)}`;
    for (let j = 0; j < count; j++) {
      const [x0, y0] = [ax + ux * step * j, ay + uy * step * j];
      const [x3, y3] = [ax + ux * step * (j + 1), ay + uy * step * (j + 1)];
      d += `C${at(x0 + k * (0.6 * ux + 0.8 * nx), y0 + k * (0.6 * uy + 0.8 * ny))} `
        + `${at(x3 - k * (0.6 * ux - 0.8 * nx), y3 - k * (0.6 * uy - 0.8 * ny))} ${at(x3, y3)}`;
    }
  });
  return d && `${d}Z`;
}

/**
 * The end or the middle of a segment of the viewport `cadv` nearest to `worldPt` and within
 * `tolWorld` of it, as `{ point, kind: "end" | "mid" }`, or null. An end is taken unless a
 * middle is more than `endPriorityWorld` nearer. Curves count as the segments they were drawn with.
 */
export function snapToSegments([x, y], cadv, tolWorld, endPriorityWorld) {
  const { originX, originY, segF32: seg } = cadv;
  const [px, py] = [x - originX, y - originY];
  let [endAt, midAt] = [-1, -1];
  let [endSq, midSq] = [tolWorld * tolWorld, tolWorld * tolWorld];
  for (let i = 0; i < seg.length; i += 5) {
    const [x0, y0, x1, y1] = [seg[i], seg[i + 1], seg[i + 2], seg[i + 3]];
    const d0 = (x0 - px) ** 2 + (y0 - py) ** 2;
    const d1 = (x1 - px) ** 2 + (y1 - py) ** 2;
    const dm = ((x0 + x1) / 2 - px) ** 2 + ((y0 + y1) / 2 - py) ** 2;
    if (d0 <= endSq) [endSq, endAt] = [d0, i];
    if (d1 <= endSq) [endSq, endAt] = [d1, i + 2];
    if (dm <= midSq) [midSq, midAt] = [dm, i];
  }
  if (endAt >= 0 && (midAt < 0 || Math.sqrt(endSq) <= Math.sqrt(midSq) + endPriorityWorld)) {
    return { point: [originX + seg[endAt], originY + seg[endAt + 1]], kind: "end" };
  }
  if (midAt < 0) return null;
  return { point: [originX + (seg[midAt] + seg[midAt + 2]) / 2, originY + (seg[midAt + 1] + seg[midAt + 3]) / 2], kind: "mid" };
}

/** [cos, sin] of an angle in degrees counter-clockwise from +X, exact on the axes. */
function unitOfDeg(deg) {
  const quarters = deg / 90;
  if (Number.isInteger(quarters)) return [[1, 0], [0, 1], [-1, 0], [0, -1]][((quarters % 4) + 4) % 4];
  const rad = (deg * Math.PI) / 180;
  return [Math.cos(rad), Math.sin(rad)];
}

const CAD_NUMBER = String.raw`[+-]?(?:\d+\.?\d*|\.\d+)(?:[eE][+-]?\d+)?`;
const CAD_INPUT = new RegExp(String.raw`^(@?)\s*(${CAD_NUMBER})(?:\s*([,<])\s*(${CAD_NUMBER}))?$`);
const isPoint = (p) => Array.isArray(p) && p.length === 2 && p.every(Number.isFinite);

/**
 * The world point typed into the command bar, or null when `raw` is no coordinate (a command alias
 * such as "L" is none): "x,y" is absolute, "@dx,dy" and "@dist<deg" (degrees counter-clockwise from +X)
 * are from `lastPoint`, and a bare positive distance runs from `lastPoint` along `cursorDir`.
 */
export function parseCadInput(raw, lastPoint = null, cursorDir = null) {
  const m = typeof raw === "string" ? raw.trim().match(CAD_INPUT) : null;
  if (!m) return null;
  const [relative, a, sep, b] = [m[1] === "@", Number(m[2]), m[3], Number(m[4])];
  let step = null;
  if (sep === ",") step = [a, b];
  else if (sep === "<" && relative) step = unitOfDeg(b).map((u) => a * u);
  else if (!sep && !relative && a > 0 && isPoint(cursorDir)) step = cursorDir.map((u) => (a * u) / Math.hypot(...cursorDir));
  if (!step) return null;
  if (sep === "," && !relative) return step.every(Number.isFinite) ? step : null;
  if (!isPoint(lastPoint)) return null;
  const point = [lastPoint[0] + step[0], lastPoint[1] + step[1]];
  return point.every(Number.isFinite) ? point : null;
}

/**
 * `rawPt` as Ortho or polar tracking from `basePt` allows it, as `{ point, guideAngleDeg }` with the angle of
 * the guide ray in [0, 360) or null when the point is free. Ortho keeps the larger of the two offsets and
 * comes before polar tracking, which keeps the distance and snaps only within min(5°, a third of
 * `polarStepDeg`) of a multiple of that step.
 */
export function constrainPoint(rawPt, basePt, { ortho = false, polarStepDeg = 0 } = {}) {
  const free = { point: rawPt, guideAngleDeg: null };
  if (!rawPt || !basePt) return free;
  const [dx, dy] = [rawPt[0] - basePt[0], rawPt[1] - basePt[1]];
  const len = Math.hypot(dx, dy);
  if (len === 0) return { point: [basePt[0], basePt[1]], guideAngleDeg: null };
  if (ortho) {
    return Math.abs(dx) >= Math.abs(dy)
      ? { point: [rawPt[0], basePt[1]], guideAngleDeg: dx > 0 ? 0 : 180 }
      : { point: [basePt[0], rawPt[1]], guideAngleDeg: dy > 0 ? 90 : 270 };
  }
  if (!(polarStepDeg > 0)) return free;
  const deg = ((Math.atan2(dy, dx) * 180) / Math.PI + 360) % 360;
  const snapped = Math.round(deg / polarStepDeg) * polarStepDeg;
  if (Math.abs(deg - snapped) > Math.min(5, polarStepDeg / 3)) return free;
  const [cos, sin] = unitOfDeg(snapped);
  return { point: [basePt[0] + len * cos, basePt[1] + len * sin], guideAngleDeg: snapped % 360 };
}

/**
 * The color [r, g, b] of CAD linework as the page draws it: on the light page a near-white becomes ink
 * and a bright hue is darkened to a luminance near 120 with its hue kept; on the dark page a near-black
 * becomes pale gray and a deep hue such as pure blue is lifted 45% toward white.
 */
export function adjustCadColor(r, g, b, isLight) {
  const lum = 0.2126 * r + 0.7152 * g + 0.0722 * b;
  const [max, min] = [Math.max(r, g, b), Math.min(r, g, b)];
  if (isLight) {
    if (max - min < 32) return lum >= 180 ? [0x18, 0x18, 0x1b] : [r, g, b];
    // 120 / lum is below 1 here, so no channel leaves 0..255.
    return lum > 145 ? [r, g, b].map((c) => Math.round((c * 120) / lum)) : [r, g, b];
  }
  if (max < 64) return [0xd1, 0xd5, 0xdb];
  return lum < 55 ? [r, g, b].map((c) => Math.round(c + (255 - c) * 0.45)) : [r, g, b];
}

function formatQty(value, loc) {
  const abs = Math.abs(value);
  return abs > 0 && abs < 0.001
    ? value.toLocaleString(loc, { maximumSignificantDigits: 3 })
    : value.toLocaleString(loc, { maximumFractionDigits: 3 });
}

/** Format a measured length; falls back to the drawing's native unit when meters would round to 0. */
export function formatMeasureLength(length, unit, toM, compact, loc = "en-US") {
  const meters = length * toM;
  const metricOk = unit === "m" || meters === 0 || Math.abs(meters) >= 0.001;
  if (compact) return metricOk ? `${formatQty(meters, loc)} m` : `${formatQty(length, loc)} ${unit}`;
  const native = `${formatQty(length, loc)} ${unit}`;
  return unit === "m" || !metricOk ? native : `${native} (${formatQty(meters, loc)} m)`;
}

/** Format a measured area; falls back to the drawing's native square unit when ㎡ would round to 0. */
export function formatMeasureArea(area, unit, toM, compact, loc = "en-US") {
  const m2 = area * toM * toM;
  const metricOk = unit === "m" || m2 === 0 || Math.abs(m2) >= 0.001;
  if (!metricOk) return `${formatQty(area, loc)} ${unit}²`;
  const metric = `${formatQty(m2, loc)} ㎡`;
  return compact || unit === "m" ? metric : `${metric} (${formatQty(area, loc)} ${unit}²)`;
}

export const MCP_CLIENTS = [
  { id: "claude-code", label: "Claude Code" },
  { id: "codex", label: "Codex" },
  { id: "claude-desktop", label: "Claude Desktop" },
  { id: "cursor", label: "Cursor" },
  { id: "vscode", label: "VS Code" },
  { id: "gemini-cli", label: "Gemini CLI" },
];

const toBase64 = (text) =>
  typeof btoa === "function" ? btoa(text) : Buffer.from(text, "utf8").toString("base64");

/**
 * Build the 1-click install snippet (and optional Cursor / VS Code deep link) for connecting
 * a user's CLI or desktop subscription AI agent via MCP.
 * When `live` (`{ url, token }`) is given (from `cad serve`), generates live HTTP Watch configs
 * while keeping the session token out of the visible `display` text.
 */
export function buildMcpConnect(clientId, { live = null, pkg = "@bitefoundry/cad" } = {}) {
  const stdioArgs = ["-y", pkg, "mcp", "--root", "."];
  const stdioEntry = { command: "npx", args: stdioArgs };
  const liveHeader = live ? `Bearer ${live.token}` : "";
  const liveMask = live ? "Bearer ••••••••" : "";
  const liveEntry = live ? { url: live.url, headers: { Authorization: liveHeader } } : null;
  const liveDisplayEntry = live ? { url: live.url, headers: { Authorization: liveMask } } : null;

  if (clientId === "claude-code") {
    if (live) {
      return {
        kind: "cmd",
        copy: `claude mcp add --transport http cad ${live.url} --header "Authorization: ${liveHeader}"`,
        display: `claude mcp add --transport http cad ${live.url} --header "Authorization: ${liveMask}"`,
      };
    }
    const cmd = `claude mcp add cad -- npx ${stdioArgs.join(" ")}`;
    return { kind: "cmd", copy: cmd, display: cmd };
  }
  if (clientId === "codex") {
    if (live) {
      return {
        kind: "toml",
        copy: `[mcp_servers.cad]\nurl = "${live.url}"\nhttp_headers = { Authorization = "${liveHeader}" }`,
        display: `[mcp_servers.cad]\nurl = "${live.url}"\nhttp_headers = { Authorization = "${liveMask}" }`,
        configPath: "~/.codex/config.toml",
      };
    }
    const cmd = `codex mcp add cad -- npx ${stdioArgs.join(" ")}`;
    return { kind: "cmd", copy: cmd, display: cmd };
  }
  if (clientId === "claude-desktop") {
    const json = JSON.stringify({ mcpServers: { cad: stdioEntry } }, null, 2);
    return {
      kind: "json",
      copy: json,
      display: json,
      configPath: "claude_desktop_config.json",
    };
  }
  if (clientId === "cursor") {
    const entry = live ? liveEntry : stdioEntry;
    const shown = live ? liveDisplayEntry : stdioEntry;
    return {
      kind: "json",
      copy: JSON.stringify({ mcpServers: { cad: entry } }, null, 2),
      display: JSON.stringify({ mcpServers: { cad: shown } }, null, 2),
      deepLink: `cursor://anysphere.cursor-deeplink/mcp/install?name=cad&config=${encodeURIComponent(toBase64(JSON.stringify(entry)))}`,
      deepLinkLabel: "Install in Cursor",
    };
  }
  if (clientId === "vscode") {
    const entry = live
      ? { name: "cad", type: "http", url: live.url, headers: { Authorization: liveHeader } }
      : { name: "cad", type: "stdio", ...stdioEntry };
    const shown = live
      ? { name: "cad", type: "http", url: live.url, headers: { Authorization: liveMask } }
      : entry;
    const { name: _drop, ...serverBody } = entry;
    const { name: _drop2, ...shownBody } = shown;
    return {
      kind: "json",
      copy: JSON.stringify({ servers: { cad: serverBody } }, null, 2),
      display: JSON.stringify({ servers: { cad: shownBody } }, null, 2),
      deepLink: `vscode:mcp/install?${encodeURIComponent(JSON.stringify(entry))}`,
      deepLinkLabel: "Install in VS Code",
    };
  }
  if (clientId === "gemini-cli") {
    if (live) {
      return {
        kind: "cmd",
        copy: `gemini mcp add --transport http cad ${live.url} -H "Authorization: ${liveHeader}"`,
        display: `gemini mcp add --transport http cad ${live.url} -H "Authorization: ${liveMask}"`,
      };
    }
    const cmd = `gemini mcp add cad npx ${stdioArgs.join(" ")}`;
    return { kind: "cmd", copy: cmd, display: cmd };
  }
  throw new Error(`unknown MCP client: ${clientId}`);
}

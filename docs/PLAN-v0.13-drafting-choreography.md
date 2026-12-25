# Plan — BiteFoundry CAD v0.13 (Live Drafting Choreography, Engineering Step Cards & 3-Color Audit Badges)

> **Goal:** Make AI-driven 2D drafting, 3D construction, and self-audit visibly feel like a live CAD engineer working on screen — adding sequential 3D part-by-part assembly (`web/viewer3d.js`), 2D drafting crosshair stroke replay (`web/cad-gen.js` + `web/app.js`), human-readable engineering step cards with 3-color audit badges (`inspect` blue / `edit` amber / `warn` red / `pass` green), and a `Live` / `Instant` speed toggle inside `#byok-drawer` — with zero extra LLM calls, zero new crates or npm packages, and zero edits to `web/agent-byok.js` or Rust.
> **Size:** Core about **330 lines** (`web/cad-gen.js` ~50 lines, `web/viewer3d.js` ~55 lines, `web/app.js` ~150 lines + `web/index.html` 1 line + `web/styles.css` ~45 lines + `web/i18n.js` ~30 lines; stop line `3 × N = 990 lines`, tests excluded).
> **Don't:** No extra LLM turns or fake thinking delays; no edits to `web/agent-byok.js`, `src/serve.rs`, or `crates/cad-wasm`; no new files added to `scripts/build-web.mjs` `COPIES`; no topbar or statusbar buttons (speed toggle lives inside `#byok-drawer header`); no 3D camera azimuth drift (never fight `setViewPreset` or accumulate rotation across `append` stages); no 3D tone-class changes in `viewer3d.js` (`cad_lint` is 2D-only); no `renderSnapshot` distortion (3D captures for the LLM MUST always render 100% of visible parts with zero reveal gleam); no rAF-gated turn completion (hidden tabs MUST settle via `setTimeout`); no `localStorage` persistence for speed toggle (defaults cleanly to `"live"` on fresh page load); no `bitefoundry` strings in `web/app.js` / `web/i18n.js`.
> **Done when:** All acceptance criteria in §5 pass: `web/cad-gen.test.mjs` verifies `buildStrokes2d` across all 7 entity types (including `dim`, unit defaults, arc normalization, zero-length skip, and unchanged `buildDxf` output order); `web/viewer3d.test.mjs` verifies `computeRevealStep` (monotonic progression, `append` offset, `durationMs === 0` instant finish); `node --test web/*.test.mjs` and `node scripts/build-web.mjs` pass; preview sync preserves `#byok-fields`, `#byok-prompts`, `#byok-quick`, and `#byok-speed`; and live Aside browser QA on `cadlint.pages.dev` (`1280×800`, `consoleErrors: []`) demonstrates (1) 3D sequential assembly with live crosshair & part badge + complete `capture: true` PNG, (2) 2D crosshair stroke replay + `Live` vs `Instant` toggle, and (3) engineering step cards with red `warn` → amber `edit` → green `LINT 0 PASS` badges.
> **Objections:** One section per worker report with `file:line` evidence.

---

## 0. Search-First & Verified Codebase Grounding

1. **Zero-Cost Frontend Choreography Over Existing Primitives**:
   - **`web/viewer3d.js:448-534`**: `paint(tab, cam, w, h)` filters `scene.parts` before drawing surfaces and crease edges, while `draw()` calls `paint` + `drawOverlay` for the mounted main stage and `renderSnapshot(tab3d, cam3d, dst)` calls `paint` directly for PiP and `1024×640` LLM captures. Adding an optional `visibleLimit = Infinity` parameter to `paint()` lets main-stage `draw()` progressively reveal parts (`fromCount → total`) while `renderSnapshot()` ALWAYS omits `visibleLimit` (`Infinity`), so captures never see a half-assembled model or reveal gleam.
   - **`web/cad-gen.js:76-140`**: `buildDxf` already validates entities via `reader(...)`, computes `UNITS` default scaling (`toMm`), and computes `dim` extension/tick/dim segments + label position. Extracting `dimLayout(entity, read, toMm)` inside `web/cad-gen.js` lets both `buildDxf` and `buildStrokes2d` share the exact same math and segment order without re-parsing DXF or adding files to `scripts/build-web.mjs`.
   - **`web/app.js:235,327-336,470-628,3837-3845`**: `toScreen` (`web/app.js:235`) converts world coordinates under the active camera (including `cam.rot`), `requestPaint()` (`web/app.js:327-336`) schedules overlay/canvas repaints cleanly, `orbitAgent` (`web/app.js:3253`) already demonstrates `setTimeout`-backed completion so hidden tabs never hang, and `sendByok()` (`web/app.js:3837-3845`) already owns `executeTool` + `onEvent` (`tool_start` / `tool_end`, sequential per `web/agent-byok.js:496-499`), so Step Cards and 2D/PiP 3-color tones need ZERO edits to `web/agent-byok.js`.
   - **Existing `#agent-pip` & 2D `#overlay` styling (`web/styles.css:1014-1036,1228-1231`)**: `.agent-focus`, `.agent-focus-frame`, `.agent-badge-bg`, and `#agent-pip` already switch between default blue (`inspect`) and `.is-mutated` amber (`edit`); extending those 2D/PiP selectors with `.is-warn` (red `#dc2626`) and `.is-pass` (emerald `#059669`) keeps CSS small and leaves `web/viewer3d.js` untouched for audit tones.

---

## 1. Frozen Contracts

### 1.1 Pure 2D Stroke Flattener (`web/cad-gen.js`)

Extract shared internal helper `dimLayout(entity, read, toMm)` from `web/cad-gen.js:117-136`:
- Runs the exact same validation checks & error strings (`the two points of a dim must differ`, `offset must not be 0`, `pos("height", Math.max(dist * 0.035, 12 / toMm))`).
- Returns `{ segs: [ext1, tick1, ext2, tick2, dimLine], text: { x: mx, y: my, height, rotation, value } }` where each seg is `[x1, y1, x2, y2]` in that exact order (`ext1, tick1, ext2, tick2, dimLine`) so `buildDxf` passes each seg through its existing `line()` dedup helper (`web/cad-gen.js:76-81`) and emits identical DXF output (`LINE[4]` stays the dim line, matching `web/cad-gen.test.mjs:99,159,237-238`).

Add ONE new public export alongside `buildDxf`, `buildMesh3d`, `encodeBinaryStl`:
```js
export function buildStrokes2d(entities, unit = "mm");
// -> Array<
//   | { kind: "seg", layer: string, x1: number, y1: number, x2: number, y2: number, len: number }
//   | { kind: "arc", layer: string, cx: number, cy: number, r: number, startDeg: number, endDeg: number, len: number }
//   | { kind: "text", layer: string, x: number, y: number, text: string, len: number }
// >
```
- **Coordinate space**: Coordinates stay in **raw drawing units (NOT multiplied by `toMm`)**, matching `buildDxf` (`web/cad-gen.js:90,105`). `toMm` (looked up from `UNITS[unit] ?? UNITS.mm`) is used ONLY for default `text` height (`200 / toMm`) and `dim` default `offset` (`400 / toMm`) / `height` (`max(dist * 0.035, 12 / toMm)`). When `create2dByok` appends, it passes `spec.unit` (`old.unit`, `web/app.js:3698`) as `unit` and `args.entities` (the new batch) as `entities`.
- **Conversion rules** (using existing `reader`, `oneLine`, `near`, `dimLayout`; drops any `seg` with `!(len > 0)`):
  - `line` → 1 `seg` (`len = Math.hypot(x2 - x1, y2 - y1)`; omitted if `len === 0`).
  - `rect` → 4 sequential `seg` edges: `(x,y)→(x+w,y)→(x+w,y+h)→(x,y+h)→(x,y)`.
  - `polyline` → normalize closing loop identically to `buildDxf` (`loop = points.length >= 4 && near(points[0], points.at(-1))`, `pts = loop ? points.slice(0, -1) : points`, `closed = loop || entity.closed === true`), emit sequential `seg`s plus closing `seg` back to `pts[0]` when `closed`, omitting any `seg` with `len === 0`.
  - `circle` → 1 `arc` (`startDeg: 0, endDeg: 360, len: 2 * Math.PI * r`).
  - `arc` → normalize CCW sweep `sweep = ((end_deg - start_deg) % 360 + 360) % 360 || 360`; emit 1 `arc` (`startDeg: start_deg, endDeg: start_deg + sweep, len: r * sweep * Math.PI / 180`), so `endDeg > startDeg` always holds for UI interpolation.
  - `dim` → emit the 5 `seg`s from `dimLayout` in order (`ext1, tick1, ext2, tick2, dimLine`, omitting any `len === 0`), followed by 1 `text` stroke at `(text.x, text.y)` with `len = Math.max(text.height * Math.max(text.value.length, 1) * 0.4, 1)`.
  - `text` → 1 `text` stroke at `(x, y)` with `height = pos("height", 200 / toMm)` and single-pass positive `len = Math.max(height * Math.max(value.length, 1) * 0.4, 1)`.
- **Text stroke visual contract**: During 2D replay, `text` strokes do NOT render SVG text glyphs — they position the drafting crosshair at `(x, y)` for their timeline share while the dimmed DXF bitmap underneath reveals at full opacity on finish.

### 1.2 3D Sequential Assembly Reveal (`web/viewer3d.js`)

Export one pure schedule helper (for `web/viewer3d.test.mjs`) and add 2 methods to `createViewer3d(...)`:
```js
export function computeRevealStep(fromCount, totalCount, elapsedMs, durationMs);
// -> number (visibleCount in [fromCount..totalCount])
```
- `computeRevealStep` contract:
  - If `durationMs <= 0 || elapsedMs >= durationMs || fromCount >= totalCount`: returns `totalCount`.
  - Otherwise `t = Math.max(0, elapsedMs) / durationMs`, `added = totalCount - fromCount`, returns `fromCount + Math.max(1, Math.min(added, Math.ceil(t * added)))`.
- `createViewer3d` methods:
  - `startReveal(fromCount, durationMs, signal?) -> Promise<void>`:
    - Cancels any prior reveal first (`stopReveal()`).
    - Operates strictly on the currently mounted `tab`. If `!tab || fromCount >= tab.parts.length || durationMs <= 0 || signal?.aborted`: resolves immediately.
    - Tracks `reveal = { fromCount, totalCount: tab.parts.length, startMs: performance.now(), durationMs, visibleCount: Math.max(1, fromCount + 1), timer, raf, resolve, onAbort }`:
      - **Completion uses `setTimeout(stopReveal, durationMs)`**, NEVER rAF alone, so background/hidden browser tabs finish on schedule without stalling the AI turn (`web/viewer3d.js:531`, matching `orbitAgent` at `web/app.js:3253`).
      - An internal rAF loop updates `reveal.visibleCount = computeRevealStep(fromCount, totalCount, performance.now() - startMs, durationMs)` and calls `draw()` while visible.
      - **`paint(tab, cam, w, h, visibleLimit = Infinity)`**:
        - Filters parts using the pre-visibility index: `const shown = scene.parts.filter(({ part }, i) => i < visibleLimit && part.visible !== false)`.
        - Derives gleam strictly from `visibleLimit` (never reading outer `reveal` state): `const arrivingId = visibleLimit < scene.parts.length ? scene.parts[visibleLimit - 1]?.part.id : null`, passing `surface.selected = part.id === cam.selected || part.id === arrivingId ? 1 : 0` (uses the existing viewer selection highlight tint at `web/viewer3d.js:42`).
        - Main-stage `draw()` passes `reveal ? reveal.visibleCount : Infinity`. **`renderSnapshot` (`web/viewer3d.js:527`) keeps its 4-argument call (`visibleLimit = Infinity`) so `cad_focus(capture: true)` and PiP ALWAYS render 100% of visible parts with zero reveal gleam.**
      - **Arriving-part overlay in `drawOverlay(cam)`**: while `reveal` is active, projects the arriving part `tab.parts[reveal.visibleCount - 1]` bbox center (shifted by `tab.origin`) and appends these exact frozen SVG elements (matching `web/viewer3d.js:420-421`):
        - `<path class="build-crosshair">` (`±14px` horizontal + vertical arms around `[px, py]`)
        - `<rect class="build-badge-bg" rx="4">` + `<text class="build-badge-text">` showing `+ ${part.name}` (clamped inside canvas bounds).
      - **No azimuth drift**: camera azimuth/elevation stays untouched during reveal.
    - Automatically cancels (`stopReveal()`) on `unmount()` (which covers tab switch & `disposeTab` of the mounted tab per `viewer3d.js:581,595,603`), canvas `pointerdown` (preventing picking an unrevealed part at `viewer3d.js:284-285`), or `signal` abort — clearing `timer` + rAF + abort listener, setting `reveal = null`, resolving the Promise, and calling `draw()` if mounted so 100% of parts appear immediately.
  - `stopReveal()`: idempotent cleanup & immediate resolution as described above.

### 1.3 2D Crosshair Replay, Speed Toggle, 3-Color Audit Tones & Engineering Step Cards (`web/app.js`, `web/index.html`, `web/styles.css`, `web/i18n.js`)

1. **Speed Toggle (`#byok-speed` inside `#byok-drawer header`)**:
   - In `web/index.html:273`, leave existing `<b data-i18n="byokTitle">AI Agent (BYOK)</b>` and `<button id="byok-close" ...>×</button>` strings untouched and insert strictly between them:
     `<button id="byok-speed" type="button" class="text-btn" aria-pressed="true" data-i18n="byokSpeedLive">Live</button>`
   - In-memory state `choreoSpeed = "live"` (no `localStorage`). Effective live mode: `choreoLive() = choreoSpeed === "live" && !window.matchMedia("(prefers-reduced-motion: reduce)").matches`.
   - Toggling to `"instant"` immediately calls `stopReplay2d(); viewer3d.stopReveal();`.
2. **2D Crosshair Drafting Replay (`playReplay2d(tab, strokes, signal) -> Promise<void>` + `stopReplay2d()`)**:
   - Triggered inside `create2dByok` right after `openFiles` + deleting `oldId` + `renderScopes()` and **BEFORE `await heardAgent([...])`** (`web/app.js:3711`):
     ```js
     const strokes = choreoLive() ? cadGen.buildStrokes2d(args.entities, spec.unit) : [];
     if (strokes.length && cur() === tab) await playReplay2d(tab, strokes, byokStop?.signal);
     await heardAgent([{ tool: "cad_create_2d", ... }]);
     ```
   - Duration: `Math.min(2400, Math.max(700, strokes.length * 45))` ms.
   - **Completion uses `setTimeout(stopReplay2d, durationMs)`** (never rAF-only, so hidden tabs finish cleanly). rAF updates `replay2d.progress` and calls `requestPaint()` (`web/app.js:327-336`).
   - Always dims `canvas.style.opacity = "0.18"` during replay (both initial creation and `append`, so prior stages stay visible as a soft ghost underlay while new strokes draw crisply on top) and restores `canvas.style.opacity = ""` in `stopReplay2d()`.
   - Rendered inside `paintOverlay()` (`web/app.js:470`) when `replay2d?.tabId === tab.id && tab.layout === "Model"` as `<g class="replay-layer">`:
     - All completed strokes (`seg` and 10°-chord sampled `arc` via `toScreen`, which preserves `cam.rot` and handles 360° circles cleanly) concatenated into ONE `<path class="replay-done" d="...">`.
     - Active partial stroke drawn as ONE `<path class="replay-active" d="...">` up to interpolated pen tip `[curX, curY]`.
     - Drafting crosshair `<path class="replay-crosshair">` (`±28px` around `toScreen([curX, curY])`) + compact pill (`<rect class="replay-badge-bg" rx="4">` + `<text class="replay-badge-text">` showing `${layer} · ${doneCount}/${total}`).
     - Does NOT touch `$("coords")` (avoids fighting `showCoords`).
   - Cancels immediately (`stopReplay2d()`) on: `Stop` (`signal` abort), `Instant` toggle, `activateTab` (`web/app.js:2138`), or next `create2dByok` call. Does NOT cancel on pan/zoom (`toScreen` keeps strokes aligned seamlessly).
3. **3D Reveal Integration (`create3dByok`)**:
   - Exact order (`web/app.js:3751-3760`): `await openTab(id)` → dispose `old` → `renderScopes()` → `if (choreoLive() && cur3d() === entry) await viewer3d.startReveal(fromCount, durationMs, byokStop?.signal)` → `await heardAgent([...])`!
   - `fromCount = args.append ? old.parts.length : 0`, `addedCount = model.parts.length - fromCount`, `durationMs = Math.min(2400, Math.max(650, addedCount * 95))`.
4. **3-Color Semantic Audit Tones (2D `#overlay` + `#agent-pip` + `#byok-log`)**:
   - Helper `eventTone(event)` → returns `event.tone` if `"inspect" | "edit" | "warn" | "pass"`, else `isMutationEvent(event) ? "edit" : "inspect"`.
   - Helper `setToneClasses(el, tone)` toggles `is-mutated` (`tone === "edit"`), `is-warn` (`tone === "warn"`), `is-pass` (`tone === "pass"`), clearing all three for `"inspect"`.
   - Call `setToneClasses($("agent-pip"), tone)` at ALL 3 `#agent-pip` sites (`web/app.js:3309` in `pipAgent2d`, `web/app.js:3370` in `pipAgent3d`, and `setToneClasses($("agent-pip"), "inspect")` at `web/app.js:3425` in `setAgentViewMode`) so a `warn`/`pass` tone never bleeds into a subsequent 3D inspection!
   - Store `tone: eventTone(event)` on `tab.agentFocus` (`web/app.js:3179`), apply its tone class (`"" | " is-mutated" | " is-warn" | " is-pass"`) on `.agent-focus`, `.agent-focus-frame`, `.agent-badge-bg` in `paintOverlay()` (`web/app.js:534`), and map PiP bbox stroke color (`web/app.js:3329`: `"edit"` → `#ea580c`, `"warn"` → `#dc2626`, `"pass"` → `#059669`, `"inspect"` → `getComputedStyle(pip).color`).
   - In `byokTool("cad_lint", ...)`: compute total count as `const total = lint?.summary?.total ?? lint?.findings?.length ?? 0` (never relying solely on per-rule-capped `findings.length`, `web/app.js:1932-1938`). Emit `heardAgent` with `tone: total > 0 ? "warn" : "pass"` and `summary: total > 0 ? t("stepLintWarn", { n: total }) : t("stepLintPass")` (`"LINT 0 PASS"`).
5. **Engineering Step Cards (`#byok-log` in `web/app.js` + `web/styles.css` + `web/i18n.js`)**:
   - Keep `web/agent-byok.js` completely unmodified. Inside `sendByok()` (`web/app.js:3837-3855`):
     - Track `let activeStepLi = null;` and `let lastStep = null;`.
     - **`executeTool` wrapper** performs ZERO formatting so a formatter bug can never convert a succeeded tool into an error or trigger duplicate `append`:
       ```js
       executeTool: async (name, args) => {
         const res = await byokTool(name, args ?? {});
         lastStep = { name, args: args ?? {}, res };
         return res;
       },
       ```
     - **`onEvent` `tool_start`**: reset `lastStep = null;` and append `<li class="is-step is-running" data-tool="${ev.name}">` using `el()` + `textContent` ONLY (never `innerHTML`, since LLM `file`/`note` strings enter step cards): `<span class="step-dot"></span><span class="step-text">${safeFormatStart(ev.name, ev.args)}</span>`. `safeFormatStart` uses optional chaining only (never throwing on malformed LLM args), reads `args?.kind` for `cad_markup_add`, and handles `cad_focus` `camera_3d.preset` as well as `azimuth`/`elevation`.
     - **`onEvent` `tool_end`**: finalize `activeStepLi` in-place via `el()` + `textContent` (or append a new `<li>` if missing), removing `.is-running`:
       - **Check `String(ev.summary ?? "").startsWith("error:")` FIRST**: if error, render `{ tone: "warn", badge: t("stepBadgeError"), text: ev.summary.slice(6).trim() || ev.name }` (never reusing a stale `lastStep`!).
       - Else format from `lastStep` via `safeFormatDone(lastStep.name, lastStep.args, lastStep.res)` (optional chaining only) → `{ tone, badge, text }`:
         - `cad_create_3d`: `{ tone: "edit", badge: Build/시공, text: "${file} · +${added} (${total} parts)" }`
         - `cad_create_2d`: `{ tone: "edit", badge: Draft/작도, text: "${file} · ${entity_count} entities" }`
         - `cad_lint`: `total === 0` → `{ tone: "pass", badge: Pass/통과, text: "LINT 0 PASS" }`; `total > 0` → `{ tone: "warn", badge: Warn/경고, text: t("stepLintWarn", { n: total }) }`
         - `cad_markup_add`: `{ tone: "edit", badge: Edit/변경, text: "${res?.json?.code ?? args?.kind ?? 'markup'} · ${args?.note ?? ''}" }`
         - `cad_focus`: `{ tone: "inspect", badge: View/검수, text: preset or Az/El or 2D file + captured suffix }`
         - other read tools (`cad_info`, `cad_takeoff`, `cad_diff`, `cad_grep`, `cad_tables`, `cad_viewer_state`): `{ tone: "inspect", badge: Inspect/조회, text: [name, args?.file || args?.query].filter(Boolean).join(" · ") }` (NEVER raw `ev.summary` `"N chars"` telemetry!).
       - Set `activeStepLi = null; lastStep = null;`.
     - **`finally` block (`web/app.js:3851-3855`)**: if `activeStepLi` is still present (e.g. user clicked `Stop` mid-tool, since `agent-byok.js:441,448` rethrows AbortError without emitting `tool_end`), finalize it cleanly (remove `.is-running`, add `.is-warn`, render stopped badge + text) and clear `activeStepLi = null`.

---

## 2. Parallel Execution Ownership (2 Disjoint Workers — Zero File Overlap)

- **`V013-W1-Engine`**:
  - `web/cad-gen.js` (`dimLayout` refactor + `buildStrokes2d`)
  - `web/cad-gen.test.mjs` (unit tests for `buildStrokes2d`)
  - `web/viewer3d.js` (`computeRevealStep`, `paint(..., visibleLimit)`, `startReveal`, `stopReveal`, `unmount` + `pointerdown` cancel, arriving-part `<path class="build-crosshair">` / `<rect class="build-badge-bg">` / `<text class="build-badge-text">` on `#overlay3d`)
  - `web/viewer3d.test.mjs` (unit tests for `computeRevealStep`)
- **`V013-W1-UI`**:
  - `web/app.js` (`choreoSpeed` toggle, `playReplay2d` / `stopReplay2d` + `<path class="replay-done">` / `.replay-active` / `.replay-crosshair` in `paintOverlay`, `viewer3d.startReveal` wiring in `create3dByok`, `eventTone` + `setToneClasses` across 2D `#overlay` & all 3 `#agent-pip` sites, `cad_lint` `summary.total` warn/pass tones, Engineering Step Cards in `sendByok`)
  - `web/index.html` (`#byok-speed` inserted strictly between `<b data-i18n="byokTitle">` and `#byok-close`)
  - `web/styles.css` (`.is-step`, `.step-badge`, `.is-warn`/`.is-pass` on `#agent-pip` & 2D `.agent-focus*`/`.agent-badge-bg`, `.replay-*`, `.build-crosshair`/`.build-badge-*`, `#byok-speed`)
  - `web/i18n.js` (EN/KO strings for speed toggle, step badges, and action captions)

---

## 3. Added Guards (Anti-Defensive-Build Audit)

| Guard | What the user does, in ordinary use, that reaches it | User sees |
|---|---|---|
| `setTimeout(finish, durationMs)` completion alongside rAF repaint | Switches browser tab mid-build while AI is assembling | Build completes on schedule in the background instead of hanging until tab refocus |
| `renderSnapshot` keeps 4-arg `paint` (`visibleLimit = Infinity`) | Agent calls `cad_focus(capture: true)` right after `cad_create_3d` | Capture PNG always contains 100% of visible parts with zero reveal gleam |
| Immediate cancel (`stopReplay2d` / `stopReveal`) on `Stop`, `Instant`, tab switch, `prefers-reduced-motion: reduce`, and 3D `pointerdown` | Clicks the 3D viewport, switches tabs, toggles Instant, or clicks Stop mid-animation | Animation finishes cleanly, 2D canvas opacity returns to `1`, all 3D parts appear and remain pickable |
| Duration clamp (`650..2400ms` 3D, `700..2400ms` 2D) | Agent creates a 60-part bridge or 150-entity DXF | Crisp ~2s choreography instead of a 15-second crawl |
| `tool_end` `error:` check + `finally` cleanup of `activeStepLi` | Clicks `Stop` mid-tool or model passes invalid tool args | Step card shows stopped/error badge cleanly instead of spinning forever or inheriting a stale badge |

---

## 4. Left Out, and the Result

- **3D camera azimuth drift during reveal**: omitted — avoids fighting `setViewPreset` (keys `1–7`, palette, `#view-3d` select) and avoids accumulating rotation drift across multi-stage `append` builds.
- **3D overlay `.is-warn` / `.is-pass` tones**: omitted — `cad_lint` is 2D-only, so `viewer3d.setAgentView` stays simple and unchanged.
- **Updating `$("coords")` during 2D replay**: omitted — avoids overwriting live mouse coordinates from `showCoords`.
- **Persisting `Live`/`Instant` speed in `localStorage`**: omitted — fresh page visits always default to `"live"` so demo/promo visitors immediately see the choreography.
- **Canceling 2D replay on pan/zoom**: omitted — world-space strokes re-project via `toScreen` seamlessly while panning or zooming.

---

## 5. Acceptance Criteria & Verification

1. **Pure JS Unit Tests (`node --test web/*.test.mjs`)**:
   - `web/cad-gen.test.mjs`: `buildStrokes2d` covers all 7 entity types (`line`, `polyline` open & closed & repeated-endpoint loop, `rect` 4 edges, `circle`, `arc` wrap-around normalization so `endDeg > startDeg`, `text`, `dim` with unit defaults and exact `[ext1, tick1, ext2, tick2, dimLine]` order), verifies all returned lengths are `> 0`, verifies zero-length segments are omitted, and leaves all existing `buildDxf` tests untouched & green.
   - `web/viewer3d.test.mjs`: `computeRevealStep` verifies monotonic progression `0→N`, `fromCount→totalCount` (`append`), `durationMs === 0` instant finish, and `fromCount >= totalCount` returning `totalCount`.
   - All existing `web/*.test.mjs` tests (including all existing `agent-byok.test.mjs` tests) stay 100% green without modification.
2. **Full Verification Gate**:
   - `node --check web/cad-gen.js web/viewer3d.js web/app.js web/i18n.js`
   - `node --test web/*.test.mjs`
   - `node scripts/build-web.mjs`
   - `cargo fmt --all -- --check && cargo check --workspace --locked --all-targets && cargo clippy --workspace --locked --all-targets -- -D warnings && cargo nextest run --workspace --locked --test v09_agent_watch --test m3_serve --test m5_mcp`
3. **Preview Sync Verification (`cadlint-preview/public`)**:
   - After updating the coordinator white-label sync script and running it, confirm `cadlint-preview/public/index.html` retains `id="byok-fields"`, `id="byok-prompts"`, `id="byok-quick"`, and `id="byok-speed"`, with `UI_BRAND_HITS=0`.
4. **Live Aside Browser QA (`1280×800`, `consoleErrors: []`, `overflowPx: 0`, `sideTabs === 7`)**:
   - **3D Sequential Construction**: From blank Start screen on `cadlint.pages.dev`, click `✦ Live AI Build: 3D Cable-Stayed Bridge` → verify `#byok-log` renders human-readable `.is-step` cards (`시공`/`Build` amber, `검수`/`View` blue — zero raw `chars` telemetry), verify `#overlay3d .build-crosshair` appears mid-reveal and clears cleanly at completion, verify `cad_focus(capture: true)` captures the 100% assembled bridge, and verify toggling `#byok-speed` to `Instant` skips animation immediately.
   - **2D Crosshair Replay + 3-Color Audit Badges**: Trigger `✦ Draft 2D Blueprint` → verify `.replay-layer` / `.replay-crosshair` animates and clears cleanly (`#canvas` opacity restored to `1`), and verify `cad_lint` renders **green `LINT 0 PASS` (`.is-pass`)** on a clean drawing AND **red `warn` (`.is-warn`)** on a drawing with lint findings (`demo-multi-sheet.dxf`).

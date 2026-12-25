# Plan v0.6: Real-User Feedback — 2D UX Clarity (Dock · Grid · Rotation · OSNAP Measure) & Local 3D CAD (`STL` · `STEP` · `IGES`)

```text
Goal: Address every issue reported by real CAD users in one cohesive release: intuitive labeled dock tools, adaptive background grid, 2D view rotation, OSNAP multi-segment distance/area measurement, and 100% browser-local 3D viewing (STL + lazy-loaded STEP/IGES) with 3D orbit rotation, grid, part visibility, and 3D point-to-point measurement.
Size: core about 780 lines across Wave 1 (~250 lines in `web/*` + `src/serve.rs`) and Wave 2 (~530 lines across `web/stl.js`, `web/step-worker.js`, `web/viewer3d.js`, `web/app.js`, `scripts/patch-occt-csp.mjs`, `scripts/build-web.mjs`, `src/serve.rs`, `bitefoundry-site/src/worker.js`); stop and report if non-test code passes 2,340 lines.
Don't: weaken `CAD_CSP` (no `unsafe-eval`); embed LGPL `occt-import-js.wasm` into the MIT Rust binary or git history of `BiteFoundry/cad`; add arbitrary file-size or triangle-count caps; add an npm bundler or `three.js`; slow down 2D DWG/DXF initial load; break any existing 2D Diff/Takeoff/Attrs/Grep/Markup/Export/Telemetry behavior.
Done when: Wave 1 (labeled container-responsive dock, adaptive grid, 2D rotation, OSNAP continuous measure) and Wave 2 (STL in both `cad serve` and web, CSP-strict lazy-loaded STEP/IGES with LGPL-2.1 corresponding-source notice/mirror, 3D orbit/grid/parts/measure + built-in 3D STEP sample) pass all `AGENTS.md` Rust/WASM/JS/`impeccable detect` gates plus `node --disallow-code-generation-from-strings --test web/step-worker.test.mjs`, and live `https://bitefoundry.dev/cad/` is verified in Aside (desktop, 901px split-pane, and 390px mobile; dark + light; EN + KO; 0 console errors).
Objections: one section in the report, with file:line evidence.
```

---

## 1. Real-User Feedback Mapping & `search-first` Evidence

### Direct mapping to user feedback

| Real-user feedback | Root cause | Planned fix |
|---|---|---|
| *"왜 캐드툴인데 step하고 stl파일을 안받지?"* | Only `.dwg`/`.dxf` accepted; 3D CAD users expect `.stl` and `.step`/`.stp` | **Wave 2**: Instant `.stl` (binary + ASCII) everywhere + CSP-strict lazy-loaded `.step`/`.stp`/`.iges`/`.igs` via Web Worker + built-in `3D STEP` sample |
| *"이거 왜 회전이 안됨 ㅋㅋㅋㅋㅋㅋㅋ 회전기능 있어야하고"* | 2D viewport had pan+zoom only; no 3D orbit viewport existed | **Wave 1**: 2D view rotation (`R` / `Shift+R` 90° steps + `Alt+drag` free angle + `0°` reset pill) · **Wave 2**: Full 3D WebGL2 orbit rotation + `Iso/Top/Front/Right` views |
| *"격자가 좀 있으면 좋겠는디"* | Plain solid background gave no spatial scale cue | **Wave 1**: Adaptive 1-2-5 screen-crisp 2D grid + origin axes (`G`/`F7`, default ON, spacing pill in statusbar) · **Wave 2**: Adaptive 3D ground grid + XYZ axes |
| *"읽기기능만 있는건가 뭐 직접 구간 길이 재거나 이런 기능도 있으면 좋겠우"* | `Measure (DI)` existed behind an unlabeled icon with no snap or multi-segment support | **Wave 1**: Labeled floating dock pills + client-side `END`/`MID` OSNAP (`lastCadv.segF32`) + multi-segment cumulative length, `ΔX`/`ΔY`/angle, closed-loop area · **Wave 2**: 3D surface/vertex raycast distance measurement (`L`, `ΔX`, `ΔY`, `ΔZ`) |
| *"캐드툴이 일반적으로 비직관적이긴 한데 이것도 좀 그런 측면이 있네"* | Icon-only dock + silent measure tool hid core capabilities | **Wave 1**: Compact icon+label dock pills (`Select`, `Measure`, `Markup`, `Grid`, `Rotate`, `Fit`), short active-tool hint pill above dock, clear 2D+3D empty state |

### `search-first` research summary (verified against primary sources)

**Constraints**: Zero npm bundler in `web/` (pure ES modules), strict CSP (`script-src 'self' 'wasm-unsafe-eval'; worker-src 'self'; connect-src 'self'`), 100% browser-local (zero server upload), MIT Rust crate (`unsafe_code = "forbid"`), Cloudflare Workers Assets 25 MiB per-file cap, LGPL-2.1 §4/§6 corresponding-source compliance, zero regression to 2D initial load (2.35 MiB Brotli).

| Layer | Candidates compared | Measured primary evidence | Decision |
|---|---|---|---|
| **STEP / IGES parser & tessellator** | 1. `occt-import-js@0.0.23` (npm, OCCT WASM)<br>2. `occt-wasm@5.28.0` (npm, OCCT V8 WASM)<br>3. `ruststep` (crates.io) | 1. **Verified first-hand**: `occt-import-js.wasm` = **7.25 MiB raw / 2.97 MiB gzip / 2.21 MiB Brotli** (supports STEP, IGES, BREP; no SIMD/exceptions requirement). Stock `occt-import-js.js` (94.6 KiB) has **2** Emscripten embind indirect `Function` sites (`craftInvokerFunction`, `__emval_get_method_caller`) that throw `EvalError` under `--disallow-code-generation-from-strings`. Replacing those 2 JS glue functions with closure invokers (keeping `.wasm` 100% unmodified!) was **tested directly under `node --disallow-code-generation-from-strings`**: `rounded-cube.step` → `ok: true, 84 tris`, `Cube 10x10.igs` → `ok: true, 12 tris`.<br>2. `occt-wasm@5.28.0` is **21.5 MiB raw / 4.78 MiB Brotli**, still contains `Function`, drops IGES, and requires WASM SIMD + wasm-exceptions.<br>3. `ruststep` parses STEP text only; has no B-Rep tessellation kernel. | **Use `occt-import-js@0.0.23`** with deterministic CSP-strict JS glue patch (`scripts/patch-occt-csp.mjs`) + unmodified `.wasm` verified by exact SHA-256 + full LGPL-2.1 §4/§6 source mirror & notices under `/cad/vendor/occt-0.0.23-csp1/`. |
| **STL parser** | 1. Custom ES module (`web/stl.js`)<br>2. Rust `stl_io` | ~100-line pure JS parser handles binary + ASCII STL in <15 ms with zero WASM overhead and works identically in `cad serve` and web. | **Build `web/stl.js`** (~100 lines, MIT, unit-tested in Node). |
| **3D Viewport Renderer** | 1. Native WebGL2 (`web/viewer3d.js`)<br>2. `three@0.188.0` (19.2 MB unpacked) | `web/` has no bundler; native WebGL2 with 2 small shaders (lit CAD surface + edge/grid lines) is ~380 lines, zero deps, exact Obsidian/Vellum theme sync. | **Build `web/viewer3d.js`** (~380 lines, WebGL2, zero deps). |
| **2D OSNAP** | 1. Client-side scan over decoded `lastCadv.segF32` (viewport-local segments)<br>2. New `/api/snap` endpoint | `lastCadv` already exposes `originX`/`originY` (`web/cadv.js:21-22`) and `segF32` (stride 5). Scanning viewport segments takes <0.4 ms on `pointermove` with zero round-trips. | **Reuse `lastCadv`** in `web/geom2d.js` (~45 lines). |

---

## 2. Wave 1 — 2D UX Clarity: Labeled Dock, Adaptive Grid, 2D Rotation & OSNAP Measure

All Wave 1 changes live in `cad/web/{index.html,styles.css,i18n.js,geom2d.js,app.js}`, `cad/web/geom2d.test.mjs`, `cad/src/serve.rs`, `cad/tests/m3_serve.rs`, and `cad/scripts/build-web.mjs` (zero Rust `/api/viewport` or `CADV` format changes).

### W1.1. Container-Responsive Labeled Floating Dock (`web/index.html`, `web/styles.css`, `web/i18n.js`)

- Upgrade `#dock` buttons to compact icon + 1-word label pills (`height: 30px`, `padding: 0 10px`, `gap: 5px`, `font-size: 12px`).
- **i18n safety**: Place `data-i18n="..."` ONLY on `<span class="dock-label">` inside each button (never on the `<button>` itself, because `applyI18n()` sets `node.textContent` and would wipe the `<svg>` icon!).
- **2D dock (6 items)**: `Select` (`선택`), `Measure` (`측정`), `Markup` (`결함`), `|` separator, `Grid` (`격자`, `aria-pressed`), `Rotate` (`회전`, click `+90°`, `Shift+click` `-90°`), `Fit` (`전체`).
- **Container-width responsive collapse** (solves both `390px` mobile AND `901px` desktop with both side panels open where `.canvas-area` is `405px` wide):
  - Set `container-type: inline-size;` on `.canvas-area`.
  - Under `@container (max-width: 660px)`: hide `.dock-label`, shrink `.dock-btn` to `width: 30px; padding: 0;`.
- Keep `impeccable detect` = `[]` (`>= 12px` for `<p>`/`<h2>`, monochrome contrast in Dark & Light).

### W1.2. Adaptive Background Grid (`web/index.html`, `web/app.js`)

- Insert `<canvas id="grid" aria-hidden="true"></canvas>` inside `#stage` behind `#canvas` with `pointer-events: none`.
- Drawn directly in screen space during `requestPaint()` using `toWorld`/`toScreen` (razor-sharp 1px at every zoom and rotation angle; <0.5 ms):
  - World step `raw = 36 / cam.scale`, snapped to `1-2-5` decade (`10^k * {1, 2, 5}`).
  - Minor lines every `step` (dark `rgb(255 255 255 / 0.045)`, light `rgb(9 9 11 / 0.055)`), major lines every `5 * step` (`0.09` / `0.11`), and `X = 0` / `Y = 0` origin axes (`0.16` / `0.20`).
  - **Default ON** (`localStorage("cad-grid")` persists `"on"`/`"off"`, works cleanly when storage is unavailable).
  - Toggle via dock `Grid` button, `G` or `F7` hotkey, or `GRID` command in `Ctrl+K`.
  - Statusbar shows `#grid-pill` (`Grid 1 m` / `격자 1 m`), hidden automatically under `@media (max-width: 560px)` so narrow `390px` statusbars never overflow.

### W1.3. 2D View Rotation (`web/geom2d.js`, `web/app.js`)

- Add `rot: 0` (clockwise screen radians, normalized to `[0, 2π)` with `|rot| < 1e-9` or `|rot - 2π| < 1e-9` snapped to `0`) to 2D `tab.cam`.
- Extract pure 2D camera & OSNAP helpers into `web/geom2d.js` (~95 lines, unit-tested in `web/geom2d.test.mjs`): `normalizeRot`, `toScreenPoint`, `toWorldPoint`, `rotatedWorldSize`, `fitCameraBox`, `snapToSegments`.
- Exact rotation math:
  - `toScreen` rotates `(x - cam.x, cam.y - y) * scale` by `+cam.rot`; `toWorld` rotates `(sx - cx, sy - cy)` by `-cam.rot`.
  - `refresh(tab)` stores `effW = W*|cos| + H*|sin|`, `effH = W*|sin| + H*|cos|` as `next.width` / `next.height`, passing them consistently to `/api/viewport` and `draw(cadv, next, dpr)` (unrotated bitmap).
  - `frameCoversView()` projects all 4 screen corners `(0,0),(W,0),(W,H),(0,H)` via `toWorld` against `frame`'s overscan AABB.
  - `placeCanvas()` sets `transform: translate3d(${x}px, ${y}px, 0) rotate(${cam.rot}rad) scale(${cam.scale / frame.scale})` (existing `transform-origin: 0 0` in `styles.css:478` stays exact).
  - `pan(dx, dy)` and `zoomAt([sx, sy], factor)` inverse-rotate screen deltas by `-cam.rot`.
  - `fitCam(box, margin, rot)` projects rotated `box` extents while preserving `rot`; `flyTo()` and manual rotation share the existing `flight` cancellation counter.
  - `paintOverlay()` draws `pick` and `cluster` bounding boxes as 4-corner rotated `<polygon>`s.
- Controls:
  - Dock `Rotate` button (`+90°`, `Shift+click` `-90°`), hotkeys `R` (`+90°`) / `Shift+R` (`-90°`), `Alt+left-drag` smooth free angle around stage center, `ROTATE` / `ROT0` in `Ctrl+K`.
  - When `cam.rot !== 0`, show clickable angle pill `#rot-pill` (`90° ×` → resets to `0°`).

### W1.4. 2D Measurement Upgrade: OSNAP + Multi-Segment + Area + Clean Event Priority (`web/geom2d.js`, `web/app.js`)

- **Client-side OSNAP** (active ONLY in `measure` and defect drawing tools when `frame` and `lastCadv` exist):
  - Uses `lastCadv.originX`, `lastCadv.originY` directly (`web/cadv.js:21-22`) and scans `lastCadv.segF32` (stride 5) within `10 / cam.scale` world units for nearest viewport-segment **Endpoint** (`end`, preferred within `2 px` tie) and **Midpoint** (`mid`). Note: snaps to the flattened viewport line segments (including flattened arcs/circles), not raw analytic curve parameters.
  - Single helper `resolvePoint(tab, screenPt, suspendSnap)` used identically in BOTH `pointermove` (hover snap reticle `□` / `△`, `pointer-events: none`) AND `endPointer` (`ended.start` → world → snap) so clicks always land on the exact previewed snap point.
- **`Alt` disambiguation (reuses `CLICK_SLOP_PX = 4`)**:
  - `pointerdown` with `e.altKey && e.button === 0` sets `drag.mode = "rotate"` (`drag.vertex = undefined`, never pans, never drags a defect vertex).
  - Once pointer moves ≥ `CLICK_SLOP_PX`, `drag.mode === "rotate"` updates `tab.cam.rot` smoothly and returns on `pointerup` without firing `click()`.
  - If pointer releases `< CLICK_SLOP_PX` (`Alt+left-click`), runs `click(..., suspendSnap = true)` so arbitrary non-snapped points remain 1-click accessible.
- **Multi-segment measurement & `e.detail` double-click safety**:
  - Maintain `{ points: [], closed: false, finished: false }` for 2D `ruler` (no time-based input suppression).
  - Because `pointerup` (`PointerEvent`) always reports `e.detail === 0`, 2D `measure` clicks are handled in a DOM `stage.addEventListener("click", ...)` handler (which receives true OS `MouseEvent.detail` = `1, 2, ...`, skipped whenever the preceding `pointerup` had `ended.moved` or multi-touch) using the shared `resolvePoint(tab, eventPoint(e), e.altKey)`:
    - `e.detail === 1`: if `ruler.finished`, start a fresh chain (`points = [pt], closed = false, finished = false`); else if `ruler.points.length >= 3` and `pt` is within `10 CSS px` of `ruler.points[0]`, set `closed = true, finished = true` (displays total perimeter + enclosed Area `A`); else append `pt`.
    - `e.detail >= 2`: never appends a duplicate point — if `!ruler.finished && ruler.points.length >= 2`, sets `ruler.finished = true`; if already `ruler.finished` (e.g. click 1 closed the loop), simply returns without starting a new chain.
  - `select` and defect-drawing tools keep their existing `pointerup` / `dblclick` (`draft.pop(); finishDraft()`) paths unchanged (skipping `measure` in `endPointer`'s left-click branch and in `dblclick`).
  - **Keyboard priority**: Global `keydown` checks `#feedback-dialog.open` first; preserves existing `Ctrl+K` toggle (opens `#cmd-palette`, or closes it if already open) and `Ctrl+1`; skips `input/select/textarea`, `#cmd-palette.open`, and `#export-menu:popover-open`; `Enter` finishes active `measure` or `draft`, `Escape` cancels active `measure`/`draft` or clears selection, and `R`/`G`/`F7`/`E`/`0-3` dispatch only to the active document.
- **Compact active-tool hint**: Show a short 1-line floating pill (`#tool-hint`, e.g., `Click points · Snap ON · Enter to finish` / `점 클릭 · 스냅 ON · Enter 완료`) just above `#dock` when `measure` is active (never cramping the 22px statusbar on `390px` screens!). Statusbar `#coords` keeps numeric readout (`L`, `ΔX`, `ΔY`, `∠`, `A` when closed).

---

## 3. Wave 2 — 3D CAD Support (`STL` + CSP-Strict Lazy-Loaded `STEP` / `IGES`)

### W2.1. Strict 2D / 3D Unified Tab State Contract (`web/app.js`)

Explicit separation prevents any 2D state corruption or stray backend requests:

- `activeTabId` is shared across 2D (`t*`) and 3D (`m*`).
- `tabsMap` holds **2D tabs ONLY**; `cur()` returns `tabsMap.get(activeTabId) ?? null` (2D only).
- `tabs3d` (`new Map()`) holds **3D tabs ONLY** (`{ id, kind: "3d", file, format, unit, unitAssumed, origin, bbox, parts, stats, cam3d, edges, measurePts, measureFinished, selectedPartId, tool: "orbit" | "measure" }`); `cur3d()` returns `tabs3d.get(activeTabId) ?? null`.
- `activeDoc()` returns `cur() ?? cur3d()`.
- `allTabs()` merges `[...workspace.tabs.map((t) => ({ ...t, kind: "2d" })), ...[...tabs3d.values()].map((t) => ({ id: t.id, file: t.file, kind: "3d", format: t.format }))]`.
- **Per-function dispatch contract**:
  - `openTab(id)`: if `tabs3d.has(id)` → `activateTab(id)` locally (zero `/api/info` call); else existing 2D flow.
  - `closeTab(id)`: if `tabs3d.has(id)` → record index `at` in `allTabs()`, `viewer3d.disposeTab(id)`, `tabs3d.delete(id)`, `renderTabs()`, `renderScopes()`; **only if `id === activeTabId`**, call `activateTab(null)`, compute `const all = allTabs(); const next = all[Math.min(at, all.length - 1)];`, and `if (next) await openTab(next.id);` (so closing the last 3D tab returns cleanly to empty state, closing a background 3D tab preserves an active 2D `draft`/`ruler`, and switching to an unloaded 2D neighbor loads it cleanly; zero `DELETE /api/tabs/*` call). Else existing 2D close with the same `if (next) await openTab(next.id)` neighbor switch from `allTabs()` only when closing the active tab.
  - `activateTab(id)`: cleans up 2D stage or detaches 3D stage, updates `activeTabId`, sets `document.body.classList.toggle("is-3d", Boolean(cur3d()))`, calls `renderActiveTab()`, then starts 2D `refresh()` or `viewer3d.mount(cur3d())`.
  - `applyWorkspace(next)`: prunes ONLY `tabsMap` (2D), never deletes entries from `tabs3d`.
  - `is-blank`: `!activeDoc() && !workspace.folder`.
  - `renderTabs()`: renders `allTabs()` (`3D` tag on 3D tabs, `Diff` tag on 2D diff tabs).
  - `renderTools()`: `#tools` visible whenever `Boolean(activeDoc())`; toggles `#dock-2d` vs `#dock-3d` (and `#defect-bar` 2D-only).
  - `renderScopes()`: `$("export").disabled = Boolean(cur3d()) || (!cur() && !workspace.folder)` (always disabled on 3D tabs, even if a 2D folder is open).
  - `renderLayers()` / `setAllLayers()` / `#layer-filter`: when `cur3d()` is active, hides `Compare`/`Attrs`/`Search` side-tabs and `#takeoff`, renames heading to `Parts` (`부품`), renders per-part visibility checkboxes + color swatches + filter + `All On`/`All Off`, and calls `viewer3d.redraw()`; returning to a 2D tab restores 2D side-tabs, `#takeoff`, and previous `sideTab`.
  - `renderInspector()` / `syncInspectorVisibility()`: when `cur3d()` is active, renders 3D Model Properties (and selected part details when picked); `hasContent` is `true` for 3D when a part is selected or `inspectorMode === "open"` (same auto-hide minimalism as 2D).
  - `COMMANDS` / `renderPalette()`: tag commands with `mode: "any" | "2d" | "3d" | "doc"`; `ZE` (fit), `DI` (measure), `GRID` (grid toggle), `LAYON`/`LAYOFF` (all layers/parts on/off), `INSPECTOR` work cleanly in both 2D and 3D; 2D-only commands (`LAYISO`, `ROTATE`, `ROT0`, `EXPORT`) disable cleanly on 3D tabs; 3D-only commands (`EDGES`, `ISO`, `TOP`, `FRONT`, `RIGHT`) appear on 3D tabs.
  - `ResizeObserver`: observes `.canvas-area`, calling `cameraChanged()` when `cur()` is active and `viewer3d.resize()` when `cur3d()` is active.
  - `beforeunload`: stays `[...tabsMap.values()].some(unsettled)` (2D unsaved markups only).
  - `submitFeedback` `context`: maps 3D tab to `"normal"` (stays inside `bitefoundry-site/src/worker.js:3` `FEEDBACK_CONTEXTS = {"empty", "normal", "diff"}`).

### W2.2. File Picker, Compare Isolation & Sample Routing (`web/app.js`, `web/samples/manifest.json`)

- Add `"step"` to `const SAMPLES = ["diff", "bridge", "folder", "dwg", "step"];`.
- In `web/samples/manifest.json`: add `"step": { "kind": "3d", "files": ["demo-bracket.step"] }`.
- In `loadSample(id)`: if `entry.kind === "3d"`, fetch the file bytes and call `open3dFiles([item], id)` (emits `sample:step` ONCE on success inside `open3dFiles`, never hits 2D `openFiles`).
- **Compare isolation**:
  - `pickFiles(kind)` sets `$("pick-file").accept` dynamically: `".dwg,.dxf"` for `kind === "compare"`, `".dwg,.dxf,.stl,.step,.stp,.iges,.igs"` for `kind === "file"`.
  - `#pick-file` `change` handler verifies that `pickKind === "compare"` has exactly 2 `CAD_FILE` (`.dwg`/`.dxf`) files (rejecting mixed `dwg + stl` with `pickTwoCompare`).
- Regular file open & drag-and-drop split incoming files into `cad2d` (`/\.(dwg|dxf)$/i`) and `cad3d` (`/\.(stl|step|stp|iges|igs)$/i`), opening each via its pipeline (`openFiles` / `open3dFiles`). Unsupported-only drops show `noCadFiles`.
- Telemetry: `open3dFiles` emits `sample:step` or `open:stl` / `open:step` / `open:iges` via existing `track("app", ...)` (no filenames; `pulse-worker` already excludes `app = 'cad'` from `Selects`!).

### W2.3. STL Parser (`web/stl.js`, ~110 lines, MIT)

- Embedded in `src/serve.rs` and copied by `scripts/build-web.mjs` — works in **both** `cad serve` and `https://bitefoundry.dev/cad/`.
- Binary vs ASCII detection: checks `bytes.byteLength >= 84 && 84 + dv.getUint32(80, true) * 50 === bytes.byteLength` FIRST (handles binary STLs whose 80-byte header starts with `"solid "`).
- **Precision (`f64` origin subtraction)**: computes exact `bbox` in `f64`, sets `origin = center(bbox)` in `f64`, computes surface area and watertight signed volume relative to `origin` in `f64`, and converts vertex positions `(p - origin)` to `Float32Array` so models at survey/large offsets (e.g. `X = 200,000,000 mm`) suffer zero `f32` quantization collapse.
- Computes missing/zero triangle normals, marks `unit: "mm", unitAssumed: true` (displayed as `mm (assumed)` / `mm (가정)` in Inspector, consistent with 2D unitless DXF!).
- **Watertight component volume check**: builds directed half-edge counts on quantized vertices and groups triangles into connected shells. Every shell must satisfy `count(A→B) === count(B→A) === 1` (zero boundary/non-manifold edges). Computes each shell's `|signedVolume|` relative to `origin` in `f64`, determines nesting depth (odd-even `+X` ray parity against enclosing shells whose bboxes contain a test point of the shell), and sums `(+1)` for even-depth outer shells and `(-1)` for odd-depth internal cavities — preventing opposite-winding disjoint solids from canceling out while preserving cavity subtraction and omitting volume (`"–"`) for any open mesh.

### W2.4. CSP-Strict Lazy-Loaded STEP / IGES Worker & LGPL-2.1 Compliance

- **Vendor staging (`scripts/patch-occt-csp.mjs` + `scripts/build-web.mjs`)**:
  - `scripts/build-web.mjs` fetches `occt-import-js@0.0.23` into `target/vendor/occt-0.0.23/` (reusing offline cache on subsequent builds and ALWAYS verifying exact SHA-256 on both cached and fresh files):
    - Upstream `occt-import-js.js`: `3fb44ce11d00611f9b3f3c5775d520ebab48930c1f08279b7b1316f05f0d3379`
    - Upstream `occt-import-js.wasm`: `33391fc9d94ea5c869a6718488bf0a9a464222bac9bdc764dfe1690cef281952` (kept **100% unmodified**)
  - `scripts/patch-occt-csp.mjs` deterministically replaces the 2 Emscripten embind indirect `Function` functions (`craftInvokerFunction` and `__emval_get_method_caller`) in `occt-import-js.js` with closure invokers (zero `Function` / `eval`), **prepends a prominent LGPL-2.1 §2(b) modification notice banner with fixed date (`2026-12-25`) directly to the top of the patched `occt-import-js.js`**, and stages into `dist/web/vendor/occt-0.0.23-csp1/` (versioned URL for safe `immutable` caching!).
  - **LGPL-2.1 §4 & §6 compliance**:
    - Stage `license.occt-import-js.txt`, `license.occt.txt`, `OCCT_LGPL_EXCEPTION.txt` (from `Open-Cascade-SAS/OCCT@d2abb6d844231cb8f29be6894440874a4700e4a5`), `patch-occt-csp.mjs`, and `NOTICE.txt` (prominent modification notice, exact commits `kovacsv/occt-import-js@0.0.23` `c2148e54b456b571238d35cac037d304053d64b2` + `OCCT@d2abb6d844231cb8f29be6894440874a4700e4a5`, build/relink instructions, and written source offer via `hello@bitefoundry.dev`) directly inside `dist/web/vendor/occt-0.0.23-csp1/`.
    - Mirror both exact corresponding source tarballs (`occt-import-js-0.0.23-src.tar.gz`, `occt-d2abb6d-src.tar.gz`, and `patch-occt-csp.mjs`) in a public BiteFoundry GitHub Release (`BiteFoundry/bitefoundry-site` tag `occt-source-0.0.23`), and add `/cad/vendor/occt-0.0.23-csp1/source` redirect in `bitefoundry-site/src/worker.js` + link to `NOTICE.txt` in `/cad/` empty-state / 3D Inspector so users get equivalent corresponding-source access from the same distribution site.
    - `BiteFoundry/cad` git repo and MIT Rust binary do **not** include the LGPL `.wasm` binary.
- **Worker behavior (`web/step-worker.js`, ~95 lines, classic Worker)**:
  - `importScripts("./vendor/occt-0.0.23-csp1/occt-import-js.js");`
  - Lazy singleton init `occtimportjs({ locateFile: (p) => "./vendor/occt-0.0.23-csp1/" + p })`; on init failure, clears cached promise so a subsequent attempt retries cleanly.
  - Passes `Uint8Array` to `occt.ReadStepFile(bytes, { linearUnit: "millimeter" })` or `occt.ReadIgesFile(...)`, checks `result?.success` first, handles optional `attributes.normal` (computes flat normals if omitted), computes `f64` bbox + `origin` subtraction BEFORE `Float32Array` packing, computes watertight volume & surface area in `f64`, and posts typed arrays back with zero-copy Transferables.
  - In `cad serve` (`transport.mode === "http"`), dropping `.step`/`.stp`/`.iges`/`.igs` shows a clear toast explaining STEP/IGES runs on `bitefoundry.dev/cad/` while STL and DWG/DXF work offline here.

### W2.5. Zero-Dependency WebGL2 3D Viewport (`web/viewer3d.js`, ~380 lines, MIT)

- **Rendering**:
  - Two GLSL ES 3.00 shaders:
    1. **CAD Matte Surface Shader**: per-part color (`[0..1]` STEP RGB or `[0.72, 0.74, 0.78]` fallback), two-sided hemisphere + key/fill directional lighting, subtle tint on selected part. **Enables `gl.POLYGON_OFFSET_FILL` (`gl.polygonOffset(1.0, 1.0)`) ONLY during triangle draws, and disables it before `gl.LINES`!**
    2. **Edge & Grid Line Shader**: crease edges (`angle > 28°` + boundary edges, built lazily on first `Edges` render with no arbitrary triangle cutoff), adaptive ground grid on `Z = bbox.min_z - origin.z`, subtle XYZ origin axes.
  - Instant theme sync (`dark` `#09090b` / `light` `#fafafa`).
  - Checks WebGL2 availability and handles `webglcontextlost` / `webglcontextrestored` (rebuilds GL programs & active tab buffers on restore).
- **Camera & Dock (`#dock-3d`, 6 items — matches 2D dock width!)**:
  - Perspective camera (45° FOV, dynamic near/far clamped to bounding sphere).
  - Left-drag orbit (`azimuth`, `elevation` clamped `±89°`; exact `Top` view uses dedicated pole-safe up vector `[0, 1, 0]` so `Top` is strictly orthographic-like overhead without gimbal lock!).
  - Right-drag / middle-drag / `Shift+left-drag` pan; wheel / pinch zoom; double middle-click or `Fit` (`ZE`) zoom extents.
  - **6 dock controls**: `Orbit` (`회전`), `Measure` (`측정`), `|` separator, `Grid` (`격자`, `G`/`F7`), `Edges` (`윤곽선`, `E`), compact view `<select>` (`Iso` / `Top` / `Front` / `Right`, hotkeys `0`/`1`/`2`/`3`), `Fit` (`전체`).
- **3D Picking & Measurement (`DI`)**:
  - Double-sided Möller–Trumbore ray-triangle intersection against visible parts (in local `origin`-subtracted coordinates) with per-part AABB early rejection, picking the nearest positive hit `t > 0`.
  - In `Orbit` mode: click selects part (Inspector shows `Part`, `Triangles`, `Dimensions`); clicking background clears selection.
  - In `Measure` mode: snaps to nearest vertex of the hit triangle within `10 CSS px` in screen space (else exact surface hit point), renders 3D line + SVG markers in `#overlay3d` with **3D distance `L` and `ΔX`, `ΔY`, `ΔZ`**.
- **Built-in 3D STEP sample (`web/samples/demo-bracket.step`)**:
  - Self-authored ISO-10303-21 AP214 mechanical mounting block / L-bracket (MIT, ~6–12 KB, verified in `web/step-worker.test.mjs` producing valid closed faces and exact positive volume).
  - `.sample-row.wasm-only` adds `3D STEP` button; empty-state title/subtitle and `<title>` / OG metadata update to **`DWG · DXF · STL · STEP`**.

---

## 4. Added Guards

| Guard | What the user does, in ordinary use, that reaches it | User sees |
|---|---|---|
| Binary vs ASCII STL size check (`84 + n*50 === byteLength`) | Opens a binary STL whose 80-byte header starts with `"solid "` | Opens cleanly as binary STL instead of failing ASCII parse |
| Watertight directed half-edge check before displaying 3D Volume | Opens an open surface mesh / single-shell STL or STEP | Volume displays `"–"` instead of a bogus origin-dependent number; closed solids (even inverted winding) show exact volume |
| `f64` origin subtraction before `Float32Array` conversion | Opens a STEP/STL positioned at large survey coordinates (`200,000,000 mm`) | Exact dimensions, area, volume, and sharp WebGL rendering with zero f32 collapse |
| `cad serve` message for `.step`/`.stp`/`.iges`/`.igs` | Drops STEP/IGES into offline `cad serve` (no 7.6 MB LGPL WASM embedded) | Clear toast explaining STEP/IGES runs on `bitefoundry.dev/cad/` while STL/DWG/DXF work locally |
| WebGL2 availability + `webglcontextlost`/`restored` handling | Opens 3D file without WebGL2 or after GPU reset | Actionable toast on missing WebGL2; automatic redraw on context restore |
| SHA-256 verification of upstream `occt-import-js@0.0.23` (cached & fresh) + `--disallow-code-generation-from-strings` build test | Runs `node scripts/build-web.mjs` | Build fails immediately on hash mismatch or CSP violation (§3 supply-chain & security) |
| STEP worker clears failed init promise on load error | Network hiccup during first 2.21 MiB STEP engine fetch | Clicking STEP again retries cleanly instead of staying permanently wedged |
| `Compare` picker restricted to 2 `.dwg`/`.dxf` files | Uses Compare with mixed `dwg + stl` | Existing `pickTwoCompare` toast; 2D diff contract stays intact |
| `Alt+click` suspends snap vs `Alt+drag` rotates (`CLICK_SLOP_PX = 4`); `dblclick` deduplicates final click | Measures free non-vertex points, free-rotates 2D view, or double-clicks to finish measure | Predictable single outcome per gesture with zero stray vertices or accidental vertex drags |
| Container query `@container (max-width: 660px)` on `.canvas-area` + narrow statusbar rule | Views with both panels open (`901px`) or on `390px` phone | Dock collapses labels cleanly to icons; zero clipped buttons and `0px` horizontal overflow |

---

## 5. Left Out, and the Result

- **Arbitrary 3D file-size cap (e.g. 128 MB) and triangle-count edge cutoff (e.g. 200k)**: Removed per `anti-defensive-build` §2; any browser-parseable STL/STEP opens without artificial caps, and crease edges build lazily when `Edges` is active.
- **3D Diff, 3D Markup/PDF/DOCX Reports, 3D Section Cut, 3D Export**: Out of scope for v0.6; `#export` and `#save` stay disabled/hidden on 3D tabs.
- **Embedding LGPL `occt-import-js.wasm` into MIT `cad` Rust binary or git history**: Kept separate and dynamically loaded; corresponding source mirrored under BiteFoundry's public release + served notices under `/cad/vendor/occt-0.0.23-csp1/`.
- **Analytic 2D curve center/intersection/tangent OSNAP**: v0.6 OSNAP operates on flattened viewport line segments (`END`/`MID`); analytic `CEN`/`INT`/`TAN` can be added later if requested.
- **Additional 3D formats (`.3mf`, `.obj`, `.glb`)**: v0.6 delivers the exact formats requested (`STL`, `STEP`, plus `IGES` included in OCCT).

---

## 6. Execution & Verification Sequence

1. **Wave 1 (`BiteFoundry/cad`)**:
   - Add `web/geom2d.js` + `web/geom2d.test.mjs` (rotation round-trip, `pan`/`zoomAt` invariants, `fitCameraBox`, `normalizeRot`, `snapToSegments` endpoint priority & midpoint).
   - Update `web/index.html`, `web/styles.css`, `web/i18n.js`, `web/app.js`, `src/serve.rs`, `tests/m3_serve.rs`, `scripts/build-web.mjs` (`COPIES` includes `geom2d.js`, `samples/*.json` `must-revalidate`).
2. **Wave 2 (`BiteFoundry/cad`)**:
   - Add `web/stl.js` + `web/stl.test.mjs` (binary STL, ASCII STL, `"solid "` binary STL, large-offset `f64` origin subtraction, watertight vs open-shell volume, inverted winding).
   - Add `scripts/patch-occt-csp.mjs`, `web/step-worker.js`, `web/step-worker.test.mjs` (classic-Worker harness loading the **actual staged `dist/web/vendor/occt-0.0.23-csp1/occt-import-js.js` and `.wasm`** produced by `scripts/build-web.mjs`, run under `node --disallow-code-generation-from-strings`, testing `demo-bracket.step`, large-offset STEP at `X = 200,000,000 mm`, and IGES), `web/viewer3d.js`, `web/samples/demo-bracket.step`.
   - Update `web/samples/manifest.json`, `web/index.html`, `web/styles.css`, `web/i18n.js`, `web/app.js`, `src/serve.rs`, `tests/m3_serve.rs` (verifying `/geom2d.js`, `/stl.js`, `/viewer3d.js`), `scripts/build-web.mjs` (SHA-256 verified vendor staging + LGPL notices + `OCCT_LGPL_EXCEPTION.txt` + `patch-occt-csp.mjs` + `step-worker.js` in `COPIES`).
3. **Full Verification Gates (`BiteFoundry/cad`, `$env:RUSTC_WRAPPER = ''`)**:
   - `cargo fmt --all -- --check`
   - `cargo check --locked --workspace --all-targets`
   - `cargo clippy --locked --workspace --all-targets -- -D warnings`
   - `cargo test --locked --workspace --all-targets`
   - `cargo clippy --locked -p cad -p cad-wasm --lib --target wasm32-unknown-unknown -- -D warnings`
   - `cargo deny --workspace check`
   - `cargo machete`
   - Individual `node --check` on every `.js`/`.mjs` file
   - `node --test web/cadv.test.mjs web/geom2d.test.mjs web/stl.test.mjs`
   - `node scripts/build-web.mjs` (confirm offline cache SHA-256 verification and `dist/web/vendor/occt-0.0.23-csp1/` completeness)
   - `node --disallow-code-generation-from-strings --test web/step-worker.test.mjs`
   - `impeccable detect --json --changed` (`[]`)
4. **LGPL Mirror, Deploy & Live Verification (`BiteFoundry/bitefoundry-site`)**:
   - Publish `occt-source-0.0.23` GitHub Release on `BiteFoundry/bitefoundry-site` with exact corresponding source tarballs (`occt-import-js@0.0.23`, `OCCT@d2abb6d`, `patch-occt-csp.mjs`).
   - Update `bitefoundry-site/src/worker.js` (`/cad/vendor/` immutable cache, `/cad/vendor/occt-0.0.23-csp1/source` redirect, `.step`/`.stp`/`.stl` MIME types, **unchanged `CAD_CSP`**).
   - Sync `cad/dist/web` → `bitefoundry-site/cad/`, deploy `bitefoundry-suite`, push both repos.
   - Verify live in **Aside Browser** on `https://bitefoundry.dev/cad/`:
     - 2D sample (`?sample=diff`): labeled dock visible, `#grid` rendered, `R` rotates 90° and resets cleanly, `Measure` snaps & measures multi-segment chain and closes loop cleanly.
     - 3D sample (`?sample=step`): `occt-import-js.wasm` lazy-loads under unchanged `CAD_CSP` with 0 console errors, 3D bracket renders in WebGL2, orbit drag rotates smoothly, `Parts` & `Properties` (dimensions/volume/triangles) populate, 3D `Measure` works, switching between 2D and 3D tabs preserves state cleanly.
     - Desktop (`1280px`), split-pane (`901px` with both panels open), and mobile (`390px`), dark + light, EN + KO: `0px` horizontal overflow, `0` console errors, no clipped dock buttons.

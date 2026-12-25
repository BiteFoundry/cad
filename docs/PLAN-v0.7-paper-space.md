# Plan — BiteFoundry CAD v0.7 (Paper Space / Layout Viewer)

> **Goal:** Render and navigate CAD Paper Space layouts (direct layout geometry + clipped rectangular Model Space `VIEWPORT` windows) across `cad serve` and WASM web (`bitefoundry.dev/cad/`), auto-open Paper-Space-only drawings instead of showing a blank canvas, jump directly into Paper Space from Attributes and Text Search, and export the active layout to Vector Drawing PDF — keeping Model Space Diff, Takeoff, and Defect Markup cleanly isolated.
> **Size:** Core about **535 lines** across 2 parallelizable workstreams (`Wave 1 Rust/WASM ~360 lines`, `Wave 2 Web ~175 lines`; stop line `3 × N = 1,605 lines`, tests excluded).
> **Don't:** No `CADV` binary protocol version bump (keep `CADV` v1 unchanged), no new crate/npm dependencies, no synthetic white paper-sheet/plot-margin backdrops, no non-plan 3D/isometric viewport projections, no polygonal/non-rectangular clip boundaries, no Paper Space Diff/Takeoff/Defect Markup modes, no CLI/MCP `--layout` flag sprawl, no empty boilerplate layout tabs (`Layout1` with 0 geometry and 0 viewports), no disclaimer copy covering missing features.
> **Done when:** All acceptance criteria in Tracks W1 and W2 hold; all `AGENTS.md` Rust/WASM workspace gates (`cargo fmt`, `check`, `clippy`, `test --locked --workspace --all-targets`, wasm32 `clippy`, `cargo deny`, `cargo machete`), JS unit tests, `bench_100k.dxf` release smoke, local `--serve` QA, and live browser QA pass with 0 console errors.
> **Objections:** One section per worker report with `file:line` evidence.

---

## 0. Search-First & Codebase Grounding

No external crate or library is needed — reuse the existing stack directly:

1. **Already parsed in `acadrust =0.6.9` and `src/load.rs`:**
   - `Drawing.layouts: Vec<LayoutSpace>` (`src/model.rs:348-352`, `src/load.rs:128-153`) already translates entities from every `b.is_paper_space()` block record and maps layout names from `ObjectType::Layout` (`io/dxf/reader.rs:939` repairs missing links).
   - `acadrust::objects::Layout` exposes `tab_order: i16`, `handle`, and `name`.
   - `acadrust::entities::Viewport` is already parsed in both DWG (`dwg_document_builder.rs:940-988, 4849-4953`) and DXF (`section_reader.rs:17639-17830`) with `center`, `width`, `height`, `id: i16` (`1` = overall Paper Space camera; `>= 2` = Model Space cutout viewport), `status: ViewportStatusFlags` (`is_off`), `dxf_status`, `view_center`, `view_target`, `view_direction` (defaults to `UNIT_Z`), `view_height`, `twist_angle` (**radians** in both DXF and DWG), and `frozen_layers: Vec<Handle>`.
   - `drawing.attrs` (`src/attrs.rs`) and `src/grep.rs:112` already record exact `layout` names (`"Model"` or Paper Space layout name).
   - `src/render.rs:843` already has Liang-Barsky `clip_segment(a, b, r: Aabb)`.
   - `krilla 0.8.2` (`surface.rs:426, 499`) already exposes `Surface::push_clip_path(&Path, &FillRule)` and `Surface::pop()`.
2. **Real fixtures verified in `C:\Users\user\source\cad\fixtures`:**
   - `fixtures/local/demo-sheets/{A-101_1F,A-102_2F,S-201_PIER}.dxf`: Paper Space layouts `A1-101`, `A1-102`, `A1-201` with `TITLE_BLOCK` + 5 visible `ATTRIB` entities on undeclared layer `A-TITLE` (currently unreachable via `jumpTo` toast).
   - `fixtures/open/acadsharp-mit/sample_AC1032_ascii.dxf` & `sample_AC1032.dwg`: multiple Paper Space layouts whose block-record order (`MyLayout` tab 3, `Layout1` tab 1, `Layout2` tab 2) differs from `tab_order`, each containing an `id = 1` overall viewport and an `id = 2` active Model Space `VIEWPORT` cutout (`center`, `width`, `height`, `view_center`, `view_height`, `view_direction = +Z`).
   - `fixtures/local/demo-office-rev2.dxf` & `fixtures/local/sample-bridge-pier.dxf`: empty boilerplate `*Paper_Space` (`A1 Sheet`, `Layout1`) with 0 entities and 0 `id >= 2` viewports — must remain hidden so Model-Space-only drawings gain zero extra UI chrome.

---

## 1. Frozen API Contract (Enables Parallel Track Execution)

Track W1 (Rust/WASM) and Track W2 (Web UI) touch **disjoint files** and execute in parallel against this exact contract:

1. **`GET /api/info` JSON additions (`src/workspace.rs:info_json`):**
   - Keep every existing field intact (including `paper_space_only: bool`, now `drawing.entities.is_empty() && drawing.layouts.iter().any(LayoutSpace::has_content)`).
   - Add `"layouts"`: array of non-empty layouts (`LayoutSpace::has_content()`), sorted by `tab_order`:
     ```json
     "layouts": [
       {
         "name": "A1-101",
         "bbox": { "min_x": 710.0, "min_y": 20.0, "max_x": 790.0, "max_y": 45.0 },
         "layers": ["A-TITLE"]
       }
     ]
     ```
     - `layers`: sorted list of distinct layer names referenced by direct entities (including nested `INSERT` leaves) or viewport borders in that layout that are **not** already in `drawing.layers` (so `createTabState` adds undeclared layers like `A-TITLE` to `tab.layers` just like `takeoff.layers`).
2. **`GET /api/viewport` & `GET /api/pick` query parameter:**
   - Optional `layout` query param (e.g. `?layout=A1-101`).
   - Omitted, empty `""`, or `"Model"` → Model Space (unchanged behavior, including `mode=diff`).
   - Non-empty Paper Space layout name → renders/picks that Paper Space layout of `tab.drawing` (always normal drawing view, never Model Space Diff overlay).
   - Unknown layout name → `400 Bad Request` (`unknown layout: <name>`).
3. **`POST /api/export` query parameter:**
   - Optional `layout` query param, honored for `kind=drawing_pdf` (ignored on other export kinds).
   - Omitted, empty `""`, or `"Model"` → Model Space PDF (unchanged).
   - Non-Model layout name on `kind=drawing_pdf` → renders that Paper Space layout via `layout_pdf_bytes`; unknown layout → `400 Bad Request`.
4. **`WasmEngine` (`crates/cad-wasm/src/lib.rs`) optional trailing parameter:**
   - `viewport_cadv(tab, view, px_w, px_h, mode, layers, layout: Option<String>)`
   - `pick_json(tab, x, y, tol, mode, layers, layout: Option<String>)`
   - `export_bytes(kind, scope, tab, timestamp_utc, lang, layout: Option<String>)`

---

## 2. Track W1 — Rust Engine, Clipping, PDF & HTTP/WASM API (`V07-W1-Rust`)

**Core estimate:** ~360 lines (excluding tests).
**Owned files:** `src/model.rs`, `src/load.rs`, `src/spatial.rs`, `src/render.rs`, `src/pdf.rs`, `src/workspace.rs`, `src/serve.rs`, `crates/cad-wasm/src/workspace.rs`, `crates/cad-wasm/src/lib.rs`, plus tests in `tests/m1_loader_corpus.rs`, `tests/m2_pdf.rs`, `tests/m3_render.rs`, `tests/v03_workspace.rs`, `crates/cad-wasm/tests/contract.rs`.

### R1 — `LayoutViewport` & Indexed `LayoutSpace` (`src/model.rs`, `src/load.rs`, `src/spatial.rs`, ~125 lines)
- **`src/model.rs`:**
  - Add `LayoutViewport`:
    ```rust
    #[derive(Debug, Clone, PartialEq)]
    pub struct LayoutViewport {
        pub handle: u64,
        pub style: RawStyle,
        pub visible: bool,
        pub clip_rect: Aabb,
        pub model_to_paper: Affine2d,
        pub frozen_layers: Vec<SmolStr>,
        /// True when Model Space geometry is projected through this viewport.
        pub active: bool,
    }
    ```
  - Extend `LayoutSpace` with `pub tab_order: i16`, `pub viewports: Vec<LayoutViewport>`, `pub entity_bboxes: Vec<Aabb>`, `pub bbox: Option<Aabb>`, `pub bvh: FlatBvh`, plus helper methods:
    - `LayoutSpace::has_content(&self) -> bool { self.bbox.is_some() }` (all workspace callers index via `index_drawing`).
    - `LayoutViewport::is_layer_frozen(&self, layer: &str) -> bool`.
    - `Drawing::layout_by_name(&self, name: &str) -> Option<&LayoutSpace>`.
- **`src/load.rs`:**
  - Map `ObjectType::Layout(l)` by `l.handle -> (SmolStr::new(&l.name), l.tab_order)` (extending existing `layout_names` at `src/load.rs:128-135`).
  - Build a `HashMap<Handle, SmolStr>` of `doc.layers` (`l.handle -> l.name`) to resolve `vp.frozen_layers` handles into layer names.
  - While translating entities for each `b.is_paper_space()` block record, extract `EntityType::Viewport(vp)` entries with `vp.id >= 2` (skipping `id == 1`, the overall Paper Space sheet camera) and finite positive `width`, `height`, and finite `center` into `layout.viewports`:
    - `clip_rect = Aabb::new(cx - w / 2.0, cy - h / 2.0, cx + w / 2.0, cy + h / 2.0)`.
    - Plan-view check: `vp.view_direction.z > 0.0 && vp.view_direction.x.hypot(vp.view_direction.y) <= 1e-3 * vp.view_direction.z`, finite positive `vp.view_height`, and finite `view_center`, `view_target`, `twist_angle`.
    - `active = !vp.status.is_off && vp.dxf_status != Some(0) && is_plan_valid`. (Note: DXF group `68 = -1` sets `vp.off_screen = true` while the viewport is still ON — do **not** treat `off_screen` as disabled.)
    - Exact 2D WCS→DCS→Paper affine (verified against AutoCAD DXF/DWG & `acadrust-0.6.9`, where `twist_angle` is in **radians** CCW):
      ```rust
      let scale = vp.height / vp.view_height;
      let model_to_paper = Affine2d::from_insert(
          Point::ZERO,
          Point::new(vp.view_target.x, vp.view_target.y),
          1.0,
          1.0,
          vp.twist_angle,
      )
      .then(Affine2d::from_insert(
          Point::new(vp.center.x, vp.center.y),
          Point::new(vp.view_center.x, vp.view_center.y),
          scale,
          scale,
          0.0,
      ));
      ```
  - Collect `(LayoutSpace, Vec<RawAttr>)` pairs, stable-sort the **paired** vec by `layout.tab_order`, then unzip into `drawing.layouts` and `layout_attrs` before calling `collect_attrs` so every layout's attributes stay paired with its own `LayoutSpace`.
- **`src/spatial.rs`:**
  - In `index_drawing`, build `layout.entity_bboxes = root_bboxes(&layout.entities, &drawing.blocks)`, `layout.bvh = FlatBvh::build(&layout.entity_bboxes)`, and `layout.bbox = union_all(&layout.entity_bboxes)` unioned with every `vp.clip_rect` in `layout.viewports`.
  - Keep `walk_layout_leaves` untouched; add `pub fn walk_layout_viewport<'a>(drawing: &'a Drawing, layout: &'a LayoutSpace, view: Aabb, min_extent: f64, on_leaf: &mut impl FnMut(VisitedLeaf<'a>))` mirroring `walk_viewport`.
  - Expose `pub(crate) fn view_in(xform: Affine2d, view: Aabb) -> Option<Aabb>` and `pub(crate) fn intersect_aabb(a: Aabb, b: Aabb) -> Option<Aabb>` for viewport query projection.

### R2 — Clipped `CADV` v1 Packing for Paper Space (`src/render.rs`, ~90 lines)
- Keep `pack_drawing_viewport_cadv` and `CADV` v1 binary layout **100% unchanged** (zero churn in existing `m3_render.rs` / `m3_serve.rs` / `web/cadv.js`).
- Add Sutherland-Hodgman `clip_polygon(pts: &[Point], r: Aabb) -> Vec<Point>` (~28 lines) clipping closed hatch loops against the 4 axis-aligned edges of `r` (preserving `EvenOdd` hole parity on multi-loop hatches).
- Add `CadvPacker::add_clipped(&mut self, shape: &Shape, diff_state: u8, clip: Option<Aabb>)` (`add` delegates to `add_clipped(..., None)`):
  - When `clip` is `Some(paper_clip)`:
    - Shift `paper_clip` by `-self.origin` into `local_clip`.
    - Clip every curve/hatch segment via existing `clip_segment(a, b, local_clip)` (`src/render.rs:843`).
    - Clip every hatch fill contour via `clip_polygon(&pts, local_clip)` (skip contours with `< 3` vertices).
    - For `Text`: compute `let Some(b) = geom::entity_bbox(shape.kind, shape.xform) else { return }`; emit only when its midpoint `((b.min_x + b.max_x) / 2.0, (b.min_y + b.max_y) / 2.0)` lies inside `paper_clip`.
- Add `pub fn pack_layout_viewport_cadv(drawing: &Drawing, layout: &LayoutSpace, query: &ViewportQuery) -> Vec<u8>`:
  1. For each `vp` in `&layout.viewports`:
     - If `vp.active`, intersect `vp.clip_rect` with `packer.view` → project into Model Space via `spatial::view_in(vp.model_to_paper, paper_clip)` → `spatial::walk_viewport(drawing, model_view, min_extent / vp.model_to_paper.max_abs_row_sum(), ...)` → skip leaves where `!query.shows(&leaf.style) || vp.is_layer_frozen(&leaf.style.layer)` → pack with `xform = leaf.xform.then(vp.model_to_paper)` and `clip = Some(vp.clip_rect)`.
     - If `vp.visible`: resolve `vp_style = resolve_effective_style(drawing, &vp.style, None)`; if `query.shows(&vp_style)`, emit the 4 border segments of `vp.clip_rect` (turning off the viewport's own layer hides the frame while keeping Model Space content visible, matching AutoCAD).
  2. Walk direct Paper Space entities via `spatial::walk_layout_viewport(drawing, layout, view, min_extent, ...)` and pack unclipped on top of the viewports.

### R3 — Vector Drawing PDF for Paper Space Layouts (`src/pdf.rs`, ~50 lines)
- Keep `drawing_pdf_bytes` and `PdfOptions` **100% unchanged** (zero churn in CLI/MCP/`m2_pdf.rs`).
- Wrap `Sheet.passes` entries in private `struct Pass<'a> { clip: Option<Aabb>, shapes: Vec<Shape<'a>> }`.
- In `Sheet::into_bytes`, when `pass.clip` is `Some(clip)`, push the mapped clip rectangle with `surface.push_clip_path(&clip_path, &FillRule::NonZero)`, draw shapes (strictly clipping fills, strokes, AND text), and call `surface.pop()`.
- Add `pub fn layout_pdf_bytes(drawing: &Drawing, layout: &LayoutSpace, opts: &PdfOptions) -> Result<Vec<u8>>`:
  - Set `Sheet.bbox = layout.bbox.unwrap_or(Aabb::EMPTY)` (direct Paper Space entity bboxes ∪ every `vp.clip_rect` — **never** union unclipped Model Space leaf bboxes, which would shrink the sheet to fit off-viewport geometry).
  - One clipped `Pass` per active `LayoutViewport` (Model Space leaves intersecting `view_in(vp.model_to_paper, vp.clip_rect)`, skipping `vp.frozen_layers` and hidden layers, mapped via `paper_ink`).
  - Visible viewport borders stroked directly via `stroke_rect` in the top pass + all visible direct Paper Space leaves via `spatial::walk_layout_leaves`.
  - Title block displays `FILE`, `LAYOUT` / `배치` (`layout.name`), `UNIT`, and `SCALE`.

### R4 — Workspace, HTTP & WASM Wiring (`src/workspace.rs`, `src/serve.rs`, `crates/cad-wasm/src/{workspace,lib}.rs`, ~95 lines)
- **`src/workspace.rs`:**
  - Extend `Visibility` with `#[serde(default)] pub layout: Option<String>`.
  - Add `pub fn resolve_layout<'a>(drawing: &'a Drawing, layout: Option<&str>) -> std::result::Result<Option<&'a LayoutSpace>, String>`: `None | Some("") | Some("Model")` → `Ok(None)`; otherwise `drawing.layout_by_name(name).map(Some)` or `Err(format!("unknown layout: {name}"))`.
  - In `info_json`: emit `"layouts"` (only `l.has_content()`, with `name`, `bbox`, and sorted undeclared `layers` collected from `walk_layout_leaves` and `layout.viewports`). Keep `paper_space_only: drawing.entities.is_empty() && !layouts.is_empty()`.
  - Validate `resolve_layout` at the HTTP (`src/serve.rs`) and WASM (`crates/cad-wasm/src/workspace.rs`) boundaries (`400 Bad Request` on unknown layout), and pass `layout: Option<&LayoutSpace>` directly into `workspace::viewport_cadv` and `workspace::pick_entity`:
    - When `Some(layout)`:
      - `viewport_cadv` calls `pack_layout_viewport_cadv(&tab.drawing, layout, &query)` (never Diff).
      - `pick_entity` walks active `layout.viewports` strictly containing `at` (checking `point_to_entity_distance` and hit `bbox` in Paper Space `leaf.xform.then(vp.model_to_paper)`, clamping `bbox` to `vp.clip_rect`, while computing `length`/`area` from Model Space `leaf.xform` so scaled viewports report true object dimensions; skipping `vp.frozen_layers`), then walks direct Paper Space entities via `walk_layout_viewport` so Paper Space geometry sits on top in `.rev()` tie-breaking.
  - Update `export_tab_bytes` to accept `layout: Option<&LayoutSpace>` (honored for `ExportKind::DrawingPdf` via `layout_pdf_bytes`, ignored on other export kinds; boundary callers validate `resolve_layout` only when `kind == ExportKind::DrawingPdf`).
- **`src/serve.rs` & `crates/cad-wasm/src/{workspace,lib}.rs`:**
  - Validate `shown.layout` on `/api/viewport` and `/api/pick` (`400 Bad Request` on unknown layout).
  - Add `layout: Option<String>` to `ExportParams` (`POST /api/export`) and trailing `layout: Option<String>` to `MemWorkspace`/`WasmEngine::{viewport_cadv, pick_json, export_bytes}` (with item-level `#[allow(clippy::too_many_arguments)]` on `viewport_cadv`/`pick_json`, matching `src/load.rs:268`).
- **Unit & Integration Tests (Track W1):**
  - `tests/m1_loader_corpus.rs`: Paper Space `VIEWPORT` (`id=1` skipped; `id=2` active including DXF group `68 = -1` `off_screen` staying active; `68 = 0` and `status.is_off` inactive; concrete `twist_angle = +90°` + `view_target = (10, 0)` mapping `(11, 0) → DCS (0, 1)` + `frozen_layers` check), `tab_order` sorting keeping `(LayoutSpace, Vec<RawAttr>)` paired (verified on `sample_AC1032_ascii.dxf` and synthetic multi-layout DXF with attributes), `demo-sheets/A-101_1F.dxf` `info.layouts` (`A-TITLE` in `layers`), and empty `demo-office-rev2.dxf` returning `layouts: []`.
  - `tests/m3_render.rs`: `pack_layout_viewport_cadv` clips Model Space segments & multi-loop `EvenOdd` hatches strictly to `vp.clip_rect`, respects `vp.frozen_layers`, preserves `CADV` v1 header, and draws Paper Space entities on top.
  - `tests/m2_pdf.rs` + `src/pdf.rs` `mod tests`: `layout_pdf_bytes` produces valid non-empty PDF for both direct Paper Space (`demo-sheets/A-101_1F.dxf` `A1-101`) and `VIEWPORT` layout (`sample_AC1032_ascii.dxf`); internal unit test in `src/pdf.rs` asserts `layout_sheet(...).bbox == layout.bbox` even when large Model Space geometry sits outside the viewport.
  - `tests/v03_workspace.rs` & `crates/cad-wasm/tests/contract.rs`: `/api/viewport?layout=...`, `/api/pick?layout=...` (including Model Space `length`/`area` through scaled viewport + Paper Space priority on top), `/api/export?kind=drawing_pdf&layout=...`, `400` on unknown layout, Paper-Space-only drawing end-to-end.

---

## 3. Track W2 — Web Layout Switcher, Auto-Open, Jump & Mode Isolation (`V07-W2-Web`)

**Core estimate:** ~175 lines (excluding tests).
**Owned files:** `web/wasm-worker.js`, `web/index.html`, `web/styles.css`, `web/i18n.js`, `web/app.js`.

### W1 — Worker Forwarding (`web/wasm-worker.js`, ~6 lines)
- Forward `query.get("layout")` as the trailing argument to `engine.viewport_cadv(...)`, `engine.pick_json(...)`, and `engine.export_bytes(...)`.

### W2 — Minimal AutoCAD-Style Bottom-Left Layout Tabs (`web/index.html`, `web/styles.css`, `web/i18n.js`, ~55 lines)
- **`web/index.html`:** Add `<nav id="layout-tabs" class="layout-tabs" hidden aria-label="Layouts" data-i18n-aria="layoutsAria"></nav>` as the first child of `<footer class="statusbar">` (reusing existing statusbar height, zero new chrome rows).
- **`web/styles.css`:** Style `.layout-tabs` as a quiet, single-row horizontal strip (`display: inline-flex; gap: 2px; max-width: 48%; overflow-x: auto; scrollbar-width: none; padding-right: 8px; border-right: 1px solid var(--rule);`), with subtle hover and active pill states matching dark obsidian and light vellum themes, and `max-width: 55%` on narrow screens (`<= 560px`) keeping `0px` horizontal page overflow.
- **`web/i18n.js`:**
  - Add EN/KO keys: `layoutsAria` (`"Layouts"` / `"배치"`), `layoutModel` (`"Model"` / `"모형"`), `cmdMODEL` (`"Switch to Model Space"` / `"모형 공간으로 전환"`), `cmdLAYOUT` (`"Next Paper Space layout"` / `"다음 배치(레이아웃)로 전환"`).
  - Remove obsolete `paperSpaceOnly` and `layoutOnlyToast` disclaimer strings.

### W3 — State, Camera Cache, Auto-Open, `jumpTo`, Mode Isolation & Export (`web/app.js`, ~115 lines)
- **Unified space predicate (`info.world_bbox !== null`) & initial state (`createTabState`):**
  - Merge any undeclared layer names from `info.layouts.flatMap((l) => l.layers ?? [])` into `tab.layers` (same pattern as `info.takeoff.layers`) so Paper Space layers like `A-TITLE` stay visible and toggleable.
  - Set initial `tab.layout = (!info.world_bbox && info.layouts?.length) ? info.layouts[0].name : "Model"` (Paper-Space-only drawings open directly into their first layout; remove the old `paperSpaceOnly` toast).
  - Add `tab.cams = new Map()` caching `{ cam, fitScale }` per space name (`"Model"` or layout name).
  - Add `spaceBbox(tab, name = tab.layout)` returning `name === "Model" ? tab.info.world_bbox : tab.info.layouts?.find((l) => l.name === name)?.bbox ?? null`.
  - Use `spaceBbox(tab)` in `createTabState`, `activateTab`, `fitView`, and middle-button double-click (`endPointer`).
- **Space switching (`setLayout(tab, nextLayout, focusBox = null)`):**
  - First line: `if (nextLayout === tab.layout) return;` (re-clicking the active tab or running `MODEL`/`LAYOUT` on the current space preserves active draft/measure/selection).
  - Save current `{ cam: { ...tab.cam }, fitScale: tab.fitScale }` into `tab.cams.set(tab.layout, ...)`.
  - Reset stage state matching `activateTab` (`web/app.js:1910-1930`): `flight += 1`, `request?.abort()`, `clearTimeout(settleTimer)`, `frame = null`, `lastCadv = null`, clear `canvas` (`ctx.setTransform(1, 0, 0, 1, 0, 0); ctx.clearRect(0, 0, canvas.width, canvas.height)`), `draft = []`, `ruler = newRuler()`, `snap = null`, `tab.picked = null`, `tab.selectedId = null`, `tab.searchHit = null`, `tab.pickSeq += 1`, and if `DEFECT_TOOLS.includes(tab.tool)` set `tab.tool = "select"`.
  - Switch `tab.layout = nextLayout`.
  - Restore cached `{ cam, fitScale }` from `tab.cams.get(nextLayout)` when present, else initialize from `fitCam(spaceBbox(tab))`; if `focusBox` is given, fit `tab.cam` to `focusBox` using the target space's `rot` (`cached?.cam.rot ?? 0`, never carrying over the previous space's rotation).
  - Re-render layout strip, tools, diff bar, inspector, call `requestPaint()`, and trigger `refresh(tab)` once.
- **Rendering & API params:**
  - `visibilityParams(tab, values)`: when `tab.layout !== "Model"`, include `layout: tab.layout` and force `mode: "normal"`.
  - `renderLayoutTabs(tab)`: hide `#layout-tabs` when `!tab || !tab.info.layouts?.length` (or 3D tab); otherwise render `"Model"` first iff `tab.info.world_bbox !== null`, followed by every `l.name` in `tab.info.layouts` (each button has `aria-pressed="${name === tab.layout}"`).
- **`jumpTo(scope, originTabId, row)` (`web/app.js:2538`):**
  - `const target = row.layout || "Model";`
  - Check target exists (`target === "Model" ? tab.info.world_bbox !== null : tab.info.layouts.some((l) => l.name === target)`). If absent, clear `tab.searchHit = null; requestPaint(); return;`.
  - Update `nearBox(world, toM, x, y, isPaper = false)` AND its second caller `textChangeBox` (`web/app.js:1784`: `nearBox(info.world_bbox, info.unit_to_m, x, y)`):
    - In Model Space (`!isPaper`): `half = Math.max(extent * 0.035, 0.25 / toM)` (unchanged).
    - In Paper Space (`isPaper`): `half = Math.max(extent * 0.15, 0.1 / toM)` (100 mm floor ensures `demo-sheets` `TITLE_BLOCK` at `(700, 10)` includes all attributes through `x = 790`, while scaling cleanly for A1/A3 sheets).
  - Compute `box = nearBox(spaceBbox(tab, target), tab.info.unit_to_m, row.x, row.y, target !== "Model")`.
  - If `target !== tab.layout`: call `setLayout(tab, target, box)` and set `tab.searchHit = [row.x, row.y]` + `requestPaint()` (instant snap, zero cross-space animation, single viewport fetch).
  - Else (same space): set `tab.searchHit = [row.x, row.y]` and `flyTo(tab, box)`.
- **Minimal Mode Isolation (no data corruption, no dead buttons):**
  - Keep `canEditMarkup(tab)` unchanged (so `#save`, `setTabUnit`, `Ctrl+Z`/`Ctrl+Y` unit-change undo, `Export JSON`, and inspection reports stay functional in Paper Space).
  - Add `canDrawMarkup(tab) = canEditMarkup(tab) && tab.layout === "Model"`, applied only in the 3 entry points (`setLayout` clearing `draft`/`selectedId`/defect tool, `setTool`, and `renderTools`). Because `selectedId` is cleared and defect tools cannot be entered in Paper Space, canvas defect editing/deleting is unreachable without duplicate checks.
  - In `paintOverlay()`: draw defects and Diff cluster box ONLY when `tab.layout === "Model"`.
  - In `defectList(tab)`: clicking a defect while on a Paper Space layout calls `setLayout(tab, "Model")` before panning to `d.points[0]` and selecting it.
  - In `renderDiffBar(tab)`: set `#diff-toggle` `aria-pressed="${tab.layout === 'Model' && tab.mode === 'diff'}"`. Clicking `#diff-toggle` while in Paper Space switches to `Model` with `tab.mode = "diff"`; clicking `showCluster` or a Diff text-change item while in Paper Space switches to `Model` first.
- **PDF Export & Command Palette:**
  - In `exportFile(kind)`: when `kind === "drawing_pdf" && tab.layout !== "Model"`, append `&layout=${encodeURIComponent(tab.layout)}` to `/api/export` and name the downloaded file `${stem}-${tab.layout.replace(/[<>:"/\\|?*]+/g, "_")}.pdf`.
  - Add `MODEL` (enabled when `Boolean(cur()?.info.world_bbox)`) and `LAYOUT` (cycles to next layout in `cur()?.info.layouts` when non-empty) to `COMMANDS`.

---

## 4. Added Guards (`anti-defensive-build` §5 / §6)

| Guard | What the user does, in ordinary use, that reaches it | User sees |
|---|---|---|
| `resolve_layout` rejects unknown `layout` (`400`) on `/api/viewport`, `/api/pick`, and `drawing_pdf` export (`R4`) | Boundary input validation on HTTP/WASM API (§2) | Plain 400 error on invalid layout parameter; valid layout renders/exports immediately |
| Filter `VIEWPORT` by `id >= 2`, `!status.is_off && dxf_status != Some(0)`, finite positive extents, and plan `view_direction` (`R1`) | Opens any real AutoCAD DWG/DXF (`sample_AC1032.dwg` always has `id = 1` overall viewport and may have turned-off or 3D viewports) | Only real active 2D Model Space windows project onto the sheet; `id = 1` never duplicates the sheet |
| Filter `info.layouts` to `has_content()` (`bbox.is_some()`) (`R1`/`R4`) | Opens Model-Space drawings containing default empty `Layout1` boilerplate (`demo-office-rev2.dxf`, `sample-bridge-pier.dxf`, ezdxf fixtures) | No empty layout tabs or extra chrome clutter on Model-Space-only drawings |
| `canDrawMarkup(tab)` (`tab.layout === "Model"`) at `setLayout`/`setTool`/`renderTools` + auto-switch to `"Model"` from Compare/Defect list (`W3`) | Views a Paper Space layout on a drawing with defects or Diff (§3 data integrity: prevents writing sheet coordinates into Model Space `.cad-markup.json`) | Defect drawing tools disable cleanly in Paper Space while `Save` and `Ctrl+Z` stay enabled; clicking a defect or Diff item switches back to `Model` automatically |

---

## 5. Left Out, and the Result (`anti-defensive-build` §5 / §6)

| Left out | What the user experiences because of it |
|---|---|
| Non-plan / 3D isometric `VIEWPORT` projections (`view_direction ≠ +Z`) | Viewport border draws on the sheet, while Model Space 2D geometry is not projected into tilted 3D viewports. |
| Polygonal / circular `VIEWPORT` clip boundaries (`clip_boundary_handle`) | Non-rectangular viewports clip to their rectangular bounding box (`center`, `width`, `height`). |
| Per-viewport freeze on parent `INSERT` containers (`vp.frozen_layers` checks leaf effective layer only) | Entities inside an `INSERT` placed on a VP-frozen layer whose own layer is not frozen remain visible inside that viewport. |
| Sub-glyph clipping of Model Space text straddling a viewport edge on HTML5 Canvas | Screen view keeps `CADV` v1 unchanged and shows Model Space text when its bbox center lies inside the viewport; `Vector Drawing PDF` clips text strictly to the viewport rectangle. |
| Synthetic white paper-sheet rectangle & printable-margin frame (`paper_width`/`plot_margin_*`) | Paper Space renders its CAD geometry, viewports, and title blocks directly without guessing unset DXF plot margins. |
| Separate Paper Space unit from `AcDbPlotSettings` code 72 (`plot_paper_units`) | Paper Space coordinates and `DI` measurement use the tab's active unit (changeable via `#unit-select`), avoiding wrong inch defaults on DXFs that omit code 72. |
| Paper Space Diff overlay, Takeoff, and Defect Markup | Takeoff in the sidebar always shows Model Space quantities; Diff and Defect Markup remain Model-Space-only and switch back to `Model` automatically when invoked from the UI. |
| CLI `--layout` flags on `cad render` / `cad pdf` / MCP tools | Paper Space viewing and active-layout PDF export ship in `cad serve` and WASM web; CLI/MCP `--layout` flags are deferred until needed. |

---

## 6. Verification Plan

1. **Per-Track Focused Checks (inside isolated worktrees, `$env:RUSTC_WRAPPER = ''`):**
   - **Track W1 (`V07-W1-Rust`):**
     - `cargo fmt --all -- --check`
     - `cargo check --locked --workspace --all-targets`
     - `cargo clippy --locked --workspace --all-targets -- -D warnings`
     - `cargo test --locked --workspace --all-targets`
     - `cargo clippy --locked -p cad -p cad-wasm --lib --target wasm32-unknown-unknown -- -D warnings`
   - **Track W2 (`V07-W2-Web`):**
     - `node --check web/wasm-worker.js`, `node --check web/i18n.js`, `node --check web/app.js`
     - `node --test web/cadv.test.mjs web/geom2d.test.mjs web/stl.test.mjs web/markup-store.test.mjs`
2. **Post-Merge Full Gates (`main`, `$env:RUSTC_WRAPPER = ''`):**
   - Full `AGENTS.md` suite: `cargo fmt --all -- --check`, `cargo check --locked --workspace --all-targets`, `cargo clippy --locked --workspace --all-targets -- -D warnings`, `cargo test --locked --workspace --all-targets`, `cargo clippy --locked -p cad -p cad-wasm --lib --target wasm32-unknown-unknown -- -D warnings`, `cargo deny --workspace check`, `cargo machete`.
   - Performance guard: `cargo run --release -- takeoff fixtures/local/bench_100k.dxf` (`< 1s`, zero Model Space regression).
   - WASM bundle build + strict-CSP check: `node scripts/build-web.mjs` + strict-CSP JS tests.
3. **Interactive Browser QA (Aside on local `node scripts/build-web.mjs --serve 18448` and `cad serve`):**
   - `?sample=folder` (`demo-sheets`): click `TITLE_BLOCK` row in `Attrs` → opens `A-101_1F.dxf`, switches automatically to `A1-101` tab in bottom-left statusbar, snaps directly onto `TITLE_BLOCK` (`A-101`, `1F LOBBY PLAN`, `REV.A`, `1:100`, `2026-12-10`), `A-TITLE` appears in Layers and toggles cleanly, `Export -> Vector Drawing PDF` downloads `A-101_1F-A1-101.pdf` with non-empty content.
   - Upload `fixtures/open/acadsharp-mit/sample_AC1032_ascii.dxf` (or `.dwg`): switch to Paper Space layout → Model Space geometry renders clipped inside the `VIEWPORT` rectangle, picking inside the viewport selects entities with Model Space length/area, `DI` measures with OSNAP.
   - Upload a Paper-Space-only DXF: opens directly into its first layout (no blank screen, no disclaimer toast).
   - `?sample=diff` & `?sample=bridge`: bottom-left layout strip stays hidden (empty boilerplate layouts filtered), Diff/Markup/Save unaffected, mobile `390×844` has `0px` horizontal overflow and `0` console errors.

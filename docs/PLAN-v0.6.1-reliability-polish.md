# Plan — BiteFoundry CAD v0.6.1 (Reliability, Accuracy & Craft Pass)

> **Goal:** Eliminate every confirmed data-loss trap, calculation inaccuracy, and high-ROI viewer/export defect across `cad serve` and WASM web (`bitefoundry.dev/cad/`) without expanding product scope or adding defensive bloat.
> **Size:** Core about **540 lines** across 2 sequential waves (`Wave 1 Rust ~275 lines`, `Wave 2 Web ~265 lines`; stop line `3 × N = 1,620 lines`, tests excluded).
> **Don't:** No multi-tab sync daemons, no IndexedDB storage of raw DWG/DXF binaries, no hardcoded layer-name blacklists (`A-TITLE`), no Side-by-Side/Swipe Diff suite, no DXF write-back/CAD editor clouds, no delete `confirm()` modals (Undo replaces them), no arbitrary Undo caps, no WASM crate code-splitting, no `ironcalc` in WASM, no disclaimer copy covering broken claims.
> **Done when:** All acceptance criteria in Waves 1–2 hold; all `AGENTS.md` Rust/WASM workspace gates (`--workspace`, `cargo deny`, `cargo machete`) + JS unit tests + `impeccable detect` pass; local `--serve 18448` QA and post-deploy live `bitefoundry.dev/cad/` QA pass with 0 console errors.
> **Objections:** One section per worker report with `file:line` evidence.

---

## 0. Triage Basis & Confirmed Facts

This plan synthesizes two independent external reviews of `bitefoundry.dev/cad/` (pre-v0.6) verified directly against the codebase (`C:\Users\user\source\cad` at `1846f5d` and `C:\Users\user\source\bitefoundry-site` at `162df64`):

- **Already resolved in v0.6 (`a6489a0`..`1846f5d`):** 2D OSNAP (`END`/`MID`), `ΔX`/`ΔY` & angle readout, multi-segment & closed-loop area measurement, adaptive 1-2-5 grid, 2D view rotation, small-measurement unit formatting, local 3D `STL`/`STEP`/`IGES`.
- **Confirmed false positive (not changed):** Reviewer #2 reported `POST /api/feedback → 403 Forbidden` because `bitefoundry-site/src/worker.js:126-139` blocks `HeadlessChrome`/`Playwright`/`curl` via `BOT_UA_RE`. Live human browser submissions return `201 Created` and persist to D1 `feedback`. Keep `BOT_UA_RE` (§3 security baseline).
- **Confirmed real defects addressed below:**
  1. **§3 Data Loss (P0):** WASM `Save` writes only to Worker RAM and clears `unsaved(tab)` (`web/app.js:1145`), disarming `beforeunload` (`web/app.js:2714`) so refresh silently wipes defects and photos; `importMarkupJson` (`web/app.js:1294-1305`) has the same trap.
  2. **Accuracy (P0):** Unitless drawings (`unit_assumed: true`, e.g., `Ground.dwg`) force `mm` with no web unit override (`web/app.js:1772`).
  3. **Accuracy (P0):** `compute_takeoff` (`src/takeoff.rs:144-169`) double-counts nested closed polylines on the same layer (`demo-office-rev2.dxf` `A-WALL`: `96 + 88.16 = 184.16 ㎡`; `Ground.dwg` `GROS$`: two concentric boundaries summed `2×` to `8,559,639 in²`).
  4. **CAD Fidelity & Usability (P1):** Raw `%%c`/`%%d`/`%%p`/`\U+XXXX` on `TEXT`/`ATTRIB` (`src/load.rs:697`), unfilled `SOLID` & unmapped `3DFACE` (`src/load.rs:535`), missing markup Undo + cross-kind defect numbering (`C-04` after `C-01`/`SP-02`/`L-03` at `web/app.js:1061`) + identical red stroke for all 8 defect kinds, light-mode `luminance >= 200` collapsing yellow/cyan/white to black (`web/app.js:486-493`, `src/render.rs:91`), PDF `paper_ink` converting only pure `(255,255,255)` (`src/pdf.rs:294-300`), Diff text-change zoom clipping via fixed `nearBox(x, y)` (`web/app.js:1584-1589`).
  5. **Export & Web Craft (P1–P2):** Report UTC milliseconds (`src/report.rs:206`), crop top-edge label clipping, PDF/XLSX ignoring `lang=ko`, hardcoded `TOTAL` rows without `=SUM()` formulas, side-by-side `Summary_Delta` breaking Excel filter/sort (`src/takeoff.rs:804-898`), empty `unit` in malformed markup JSON error (`web/app.js:1234`), enabled `Block Attributes Excel` on drawings with 0 attribute blocks (`web/app.js:2584`), silent blank screen on Paper-Space-only files, mobile `<= 900px` open sidebar eating 36% of height, `max-age=0` on 9.6 MiB WASM (`scripts/build-web.mjs:83-84`), empty `data:,` favicon, and Cloudflare Web Analytics auto-injected `beacon.min.js` tripping `CAD_CSP`.

---

## 1. Wave 1 — Rust Core Accuracy, Fidelity & Export Craft (`V061-W1-Rust`)

**Core estimate:** ~275 lines (excluding tests).
**Target files:** `src/geom.rs`, `src/spatial.rs`, `src/takeoff.rs`, `src/load.rs`, `src/diff.rs`, `src/pdf.rs`, `src/render.rs`, `src/report.rs`, `src/workspace.rs`, `src/serve.rs`, `crates/cad-wasm/src/workspace.rs`, `crates/cad-wasm/src/lib.rs`, `docs/PLAN.md` (comment sync if needed), plus unit/integration tests in `tests/` and `crates/cad-wasm/tests/contract.rs`.

### R1 — Outermost Closed-Shape Area in Takeoff with `FlatBvh` (`src/geom.rs`, `src/takeoff.rs`, ~40 lines)
- **Rule (explicit in code & column label):** Unhatched closed shapes (`Polyline { closed: true }`, `Circle`, full `Ellipse`, closed `Spline`) on the same layer count **outermost non-nested shapes only (`depth == 0`)** — any closed shape strictly contained inside a larger closed shape on the same layer is excluded so nested boundaries never double-count. Explicit CAD `HATCH` entities keep their exact `HatchStyle` (`Normal` odd-even holes, `Outer`, `Ignore`) in `hatch_area`.
  - **Why `depth == 0` instead of odd-even subtraction on unhatched polylines:** Loose closed polylines carry no hole topology. Odd-even subtraction turns `demo-office-rev2.dxf` `A-WALL` into `7.84 ㎡`, **but destroys real-world drawings**: `Ground.dwg` `GROS$` (two concentric exterior/interior gross perimeter boundaries) drops by **−99.6%** (`8,559,639 → 36,317`), and `A-EQPM-EXST` drops **−80.2%** (sinks/details inside counters). Outermost `depth == 0` eliminates double-counting across ALL real drawings without false hole subtraction:
    - `demo-office-rev2.dxf` `A-WALL`: `184.16 ㎡ → 96.00 ㎡` (exact 12m × 8m outer footprint).
    - `Ground.dwg` `GROS$`: `8,559,639 → ~4,297,978` (exact single gross floor footprint; 2× double-count removed, 99.6% annihilation avoided).
    - `sample-bridge-pier.dxf`: `OUTLINE 53.484 ㎡`, `FOOTING 12.300 ㎡` (unchanged).
    - `hatches_1.dxf`: `fills_again` still defers to `hatch_area` (unchanged).
- **Implementation (`src/geom.rs`, `src/takeoff.rs`):**
  - Expose `pub fn outermost_closed_area(items: &[(&EntityKind, Affine2d)]) -> f64` in `src/geom.rs`:
    - Collect closed segment loops, unsigned areas, and `Aabb`s via existing `for_each_seg` (`src/geom.rs:589`), `signed_area`, and `segs_bbox`.
    - Index loop `Aabb`s in existing `FlatBvh` (`src/spatial.rs`, same pattern as `src/diff.rs:544-557`).
    - For each loop `i` with `interior_point(&loops[i]) = Some(p)`, query `FlatBvh` at `Aabb::from_point(p)` for any strictly larger container `j` (`(areas[j], i) > (areas[i], j)`) with `contains(&loops[j], p)`. Sum `areas[i]` only when no container exists (no clamp needed; every summed area is non-negative).
  - In `src/takeoff.rs::compute_takeoff` (`src/takeoff.rs:137-170`), group non-hatch, non-`fills_again`, deduplicated closed leaves per layer and set `row.closed_polyline_area = geom::outermost_closed_area(&layer_closed) * area_scale`.
  - Label the XLSX column clearly: `"Closed Shape Area — Outermost ({unit}^2)"` (KO: `"닫힌 도형 면적(최외곽, {unit}^2)"`, column width `38.0`) and `"Hatch Area ({unit}^2)"` (`"해치 면적 ({unit}^2)"`), updating the header assertion in `tests/m2_takeoff_xlsx.rs:722-733`.
- **Verification:** Add tests in `tests/m2_takeoff_xlsx.rs` asserting `demo-office-rev2.dxf` `A-WALL = 96.00 ㎡`, `Ground.dwg` `GROS$` single-boundary outermost area (`4,297,978`), nested 3-ring synthetic test (outermost only), and `bridge_pier_matches_ground_truth_and_converts_units` unchanged; verify `bench_100k.dxf` takeoff timing via `cargo run --release` (`< 0.5s`) rather than a debug-profile test timer.

### R2 — Runtime Unit Override API & Persistent Tab Unit (`src/workspace.rs`, `src/serve.rs`, `crates/cad-wasm/src/workspace.rs`, `crates/cad-wasm/src/lib.rs`, ~60 lines)
- Reuse existing `Unit::from_cli_str` (`src/model.rs:36-45`) — do NOT add a duplicate parser.
- Store `unit: Option<Unit>` on `TabEntry` (`src/serve.rs:237`) and `MemTab` (`crates/cad-wasm/src/workspace.rs:121`), initialized to `ws.input_unit` / `None`, and pass it through `swap_tab` / `post_swap` (`src/serve.rs:683`, `crates/cad-wasm/src/workspace.rs:341`) so Diff swaps preserve the chosen unit.
- Add `POST /api/tabs/{id}/unit` accepting JSON `{"unit": "mm"|"cm"|"m"|"in"|"ft"}`:
  - Re-load the tab's drawing (and old drawing on Diff tabs) via existing `load_drawing` / `load_drawing_bytes` with `Some(unit)`, rebuild `TabCore` in place preserving `id` and `storage_key`, and return refreshed `info` JSON (`400` on unknown unit via `Unit::from_cli_str`, `404` on unknown tab).
  - Wire in `src/serve.rs` (`api_routes`), `crates/cad-wasm/src/workspace.rs` (`MemWorkspace::set_tab_unit`), and `crates/cad-wasm/src/lib.rs` (`WasmEngine::set_tab_unit`).
- **Content-addressed key for WASM IndexedDB (fixes B1):** Always compute `content_key = format!("{}/{}", &sha256_hex(&new.1)[..16], core.file_name)` inside `load_tab` (`crates/cad-wasm/src/workspace.rs:156`) for BOTH single uploads and folder tabs, store it on `MemTab`, and expose `"content_key": tab.content_key` in `MemWorkspace::info_json`. Keep Worker's internal `storage_key` unchanged.
- **WASM photo restore endpoint (for W1):** Add `MemWorkspace::restore_photo(tab, name, bytes)` + `WasmEngine::restore_photo(tab, name, bytes)` (`PUT /api/photos/{name}` in `web/wasm-worker.js` only, ~12 lines): validates `name` via existing `validate_relative_photo_path` and stores the JPEG bytes verbatim under `(tab.storage_key, name)` without re-encoding or changing `photo_path`.

### R3 — AutoCAD `TEXT`/`ATTRIB` Control Codes, `SOLID` Fill, `3DFACE` & Info Metadata (`src/load.rs`, `src/workspace.rs`, ~55 lines)
- **Control codes (`decode_cad_text`, ~35 lines in `src/load.rs`):**
  - Apply ONLY to `TEXT` (`text_kind` at `src/load.rs:697`, which `attribute_kind` already delegates to) and raw `ATTRIB` string values created in `Translator::entities` (`src/load.rs:343-390`, aggregated by `collect_attrs` at `:269`). Do **NOT** apply to `MTEXT`, `DIMENSION`, or `MultiLeader` because `acadrust 0.6.9`'s `parse_mtext` already decodes `%%c`/`%%d`/`%%p`/`\U+XXXX` (applying twice would corrupt literal `\\U+0041` and `%%u` in MTEXT). Do **NOT** reuse `parse_plain_text` for `TEXT` because it turns `\P`/`\p` into newlines, corrupting Windows paths like `D:\proj\plan.dwg`.
  - Decode: `%%c`/`%%C` → `'Ø'`, `%%d`/`%%D` → `'°'`, `%%p`/`%%P` → `'±'`, `%%%` → `'%'`, `%%u`/`%%U`/`%%o`/`%%O` → strip, `%%NNN` (3 ASCII digits `32..=126`) → char, `\U+XXXX` (4 hex digits, case-insensitive) → `char::from_u32` when valid Unicode scalar (else keep raw).
- **`EntityType::Solid(s)` (`src/load.rs:535`):** Emit filled `EntityKind::Hatch { style: HatchStyle::Ignore, loops: vec![HatchLoop { is_external: true, is_outermost: true, polyline: Some(verts), edges: Vec::new().into(), closed: true }], solid: true, pattern: SmolStr::new_static("SOLID"), acadrust_area: None }` in bow-tie `[1, 2, 4, 3]` order, deduplicating a repeated 3rd/4th corner for 3-vertex triangles.
- **`EntityType::Face3D(f)` (`src/load.rs`):** Map to a single closed plan-projected `EntityKind::Polyline` (`[1, 2, 3, 4]`, deduplicating repeated 3rd/4th corner) to preserve `Translator::kind()`'s 1:1 `handle → EntityKind` invariant for Diff and Pick (`invisible_edges` omitted; documented in §4).
- **Info metadata (`src/workspace.rs:155`):** Add `"has_attrs": !drawing.attrs.is_empty()` and `"paper_space_only": drawing.entities.is_empty() && drawing.layouts.iter().any(|l| !l.entities.is_empty())` to `info_json`. Also include `"has_attrs": !folder.attrs.sheets.is_empty()` in folder workspace JSON (`src/serve.rs` & `crates/cad-wasm/src/workspace.rs`).

### R4 — `TextChange.bbox` for Accurate Diff Text Zoom (`src/spatial.rs`, `src/diff.rs`, ~14 lines)
- Add `Serialize, Deserialize` derives to `Aabb` (`src/spatial.rs:36`).
- Add `#[serde(default, skip_serializing_if = "Option::is_none")] pub bbox: Option<Aabb>` to `TextChange` (`src/diff.rs:92`), keeping existing `x` and `y` fields intact.
- Populate `bbox` in `extract_text_changes` (`src/diff.rs:501`) as the union of `old.leaf.world_bbox` and `new.leaf.world_bbox` (whichever exist).
- Update the `TextChange` literal in `tests/m2_takeoff_xlsx.rs:807` (`bbox: None`).

### R5 — Export Craft: Shared Paper Ink, `ReportLang`, Excel `=SUM()` + Split Delta, Report Timestamps & Crop Headroom (`src/pdf.rs`, `src/render.rs`, `src/takeoff.rs`, `src/report.rs`, `src/workspace.rs`, ~105 lines)
- **Shared paper-ink contrast helper (`src/render.rs:88-96`, `src/pdf.rs:294-300`):**
  - Export `pub(crate) fn paper_ink(c: Rgba) -> Rgba` (shared by both `pdf::drawing_sheet` and `render::Theme::Light` so vector PDF AND inspection report crops both preserve yellow/cyan/green hues on white paper):
    - Low saturation (`max - min < 32`) with relative luminance `>= 180.0` → `INK` (`#111827`).
    - Chromatic colors with relative luminance `> 145.0` (yellow ACI 2, green ACI 3, cyan ACI 4) → scale RGB channels proportionally down to target luminance `~125.0`, preserving hue distinction and alpha.
- **PDF `ReportLang` wiring (`src/pdf.rs`, `src/workspace.rs`):**
  - Add `pub lang: ReportLang` to `PdfOptions` with an explicit manual `impl Default` returning `lang: ReportLang::En` (avoiding `#[derive(Default)]` flipping CLI PDFs to Korean since `ReportLang::default()` is `Ko`!). Update `tests/m2_pdf.rs:296-299` literal with `..PdfOptions::default()` and add a unit test pinning CLI default English labels.
  - Pass `lang: report_opts.lang` in `export_tab_bytes` (`src/workspace.rs:344`). Localize title-block field keys and Diff legend labels for `En` and `Ko`.
- **Excel `takeoff.xlsx` / `diff.xlsx` (`src/takeoff.rs`, `src/workspace.rs`):**
  - Pass `lang: ReportLang` into internal `build_workbook` (keeping CLI `write_takeoff_xlsx` / `write_diff_xlsx` defaulting to `ReportLang::En`; expose `takeoff_xlsx_bytes_with_lang` / `diff_xlsx_bytes_with_lang` called by `export_tab_bytes` with `report_opts.lang`).
  - Split `Summary_Delta` (`src/takeoff.rs:804-898`) into two single-table sheets — **`Block_Delta`** (`BLOCK_DELTA_ID = 4`) and **`Layer_Delta`** (`LAYER_DELTA_ID = 5`), shifting **`Changes`** to `CHANGES_ID = 6` — and iterate actual created `sheet_id`s in the freeze loop (`src/takeoff.rs:1036`).
  - Update affected tests/comments: `tests/m2_takeoff_xlsx.rs:777-798`, `tests/v02_attrs_grep.rs:440-449`, `src/takeoff.rs:927`, `docs/PLAN.md:180`.
  - On every `TOTAL` row where data row count `>= 1`, write `EditValue::Formula(format!("=SUM({col}2:{col}{last_data_row})"))` paired with a `CalcCellUpdate` (`FormulaWriteMode::PreserveExisting`, `value: Some(CellValue::Number(precomputed))`) in `CalcDiff` (verified compatible with `bitefoundry-xlsx v0.20.3` `default-features = false` — emits both `<f>` and cached `<v>` with zero `ironcalc` bloat; empty tables with 0 data rows keep literal `0`).
- **Inspection report polish (`src/report.rs`):**
  - Format `defect.updated_at` (`src/report.rs:206`): slice `YYYY-MM-DDTHH:MM...` into `YYYY-MM-DD HH:MM` (appending ` UTC` when ending in `Z`, ~10 lines pure string slicing, no `chrono`).
  - Add 15% top headroom in `crop_box` so top-edge dimension labels (e.g., `"12.0m"` on `L-03`) are not clipped.

---

## 2. Wave 2 — Web Reliability, Undo, Colors, Cache & Infra (`V061-W2-Web`)

**Core estimate:** ~265 lines (excluding tests).
**Target files:** `web/markup-store.js` (new), `web/app.js`, `web/i18n.js`, `web/index.html`, `web/styles.css`, `web/wasm-worker.js`, `web/geom2d.js`, `web/favicon.svg` (new), `scripts/build-web.mjs`, `src/serve.rs` (serve `/markup-store.js` and `/favicon.svg`), plus JS tests (`web/geom2d.test.mjs`, `web/markup-store.test.mjs`).
**Separate repo deploy update:** `C:\Users\user\source\bitefoundry-site\src\worker.js` + Cloudflare Web Analytics rule excluding `/cad/*`.

### W1 — Eliminate WASM Save Data-Loss Trap via Single-Store IndexedDB (`web/markup-store.js`, `web/wasm-worker.js`, `web/app.js`, `web/i18n.js`, ~95 lines)
- Create minimal zero-dep `web/markup-store.js` (~60 lines):
  - Single IndexedDB database `bitefoundry-cad-v1`, single object store `markups`, keyed by `tab.info.content_key` (`<sha256[..16]>/<file_name>`, valid for both single uploads and folder tabs — fixes B1).
  - Record shape: `{ markup: MarkupFile, photos: Record<string, ArrayBuffer>, savedAt: number }` (plain `ArrayBuffer` values for reliable structured-clone across all browsers).
  - Pure operations: `loadStoredMarkup(key)`, `saveStoredMarkup(key, markupFile, photos)`, `deleteStoredMarkup(key)` — each succeeds or throws a plain error (two outcomes).
- Wire `PUT /api/photos/{name}` in `web/wasm-worker.js` to `engine.restore_photo(tab, name, bytes)`.
- Wire in `web/app.js` (ONLY when `transport.mode === "wasm"`; `cad serve` disk save stays 100% unchanged):
  - **Shared persist helper `persistWasmMarkup(tab)`** (used by BOTH `save(tab)` AND `importMarkupJson(tab)` — fixes B2):
    - If `tab.markup.file.defects.length === 0`, call `deleteStoredMarkup(contentKey)` (so clearing all defects doesn't block future sample seeding); otherwise fetch every referenced photo's bytes via `GET /api/photos/{name}` (treating any photo fetch failure as `{ persisted: false }` so no incomplete record is ever written) and call `saveStoredMarkup(contentKey, tab.markup.file, photos)`.
    - Returns `{ persisted: true }` on success, `{ persisted: false }` on IDB or photo-read failure (quota/private mode).
  - **On `save(tab)`:**
    1. Run Worker `putMarkup(...)` as before (if Worker put fails, return `false`).
    2. In WASM mode, call `persistWasmMarkup(tab)`.
    3. If `persisted === true`, set `tab.savedEdits = saving` and toast `Saved in this browser` / `이 브라우저에 저장됨`.
    4. If `persisted === false`, **do NOT update `tab.savedEdits`** (keeps `beforeunload` armed!) and toast `Browser storage failed — use Export JSON to keep your work`.
    5. **Still return `true`** once Worker `putMarkup` succeeded so `exportMarkupJson` and PDF/DOCX report export (`web/app.js:1198, 1217`) are NEVER blocked by IndexedDB failure (fixes B2)!
  - **On `importMarkupJson(tab)` (`web/app.js:1294-1305`):** Call `persistWasmMarkup(tab)` after Worker `putMarkup`; if `persisted === true`, set `tab.savedEdits = tab.edits`; if `persisted === false`, call `edited(tab)` (so `edits !== savedEdits` holds even on a previously clean tab and `beforeunload` stays armed!) and warn.
  - **On `loadMarkup(tab)`:** When Worker returns empty defects (`file.defects.length === 0`), check `loadStoredMarkup(tab.info.content_key)`. If found AND `stored.markup.defects.length > 0`:
    1. Restore each stored photo via `PUT /api/photos/{name}`.
    2. Commit restored markup into Worker (`putMarkup`) so PDF/DOCX exports see it immediately.
    3. If `stored.markup.unit` differs from `UNITS[tab.info.unit]`, align the tab's unit via `setTabUnit` (see W2 / B3a).
    4. Toast `Restored saved markups from this browser` / `브라우저에 저장된 마크업을 복원했습니다`. (If stored defects are empty, skip restore so built-in sample `seedMarkup` still runs.)

### W2 — Inline Unit (`INSUNITS`) Switcher & Diff/Markup Unit Sync (`web/index.html`, `web/app.js`, `web/wasm-worker.js`, `web/i18n.js`, `web/styles.css`, ~45 lines)
- In `web/wasm-worker.js`: route `POST /api/tabs/{id}/unit` to `engine.set_tab_unit(id, unit)`.
- In `web/app.js`: render `#file-meta` on 2D tabs with an inline `<select id="unit-select">` (`mm`, `cm`, `m`, `in`, `ft`) plus `(assumed)` / `(추정)` suffix when `info.unit_assumed` is true (3D tabs stay read-only text).
- Implement `setTabUnit(tab, nextUnit, { syncMarkup = true } = {})`:
  1. Call `POST /api/tabs/{id}/unit` and replace `tab.info` with returned info.
  2. Reset stale Diff/selection state: `tab.cluster = -1; tab.picked = null;` (and reset active ruler only when `tab.id === activeTabId`, fixes B3c).
  3. If `syncMarkup && tab.markup?.file`: push a W3 undo snapshot before mutating if `defects.length > 0` (so manual `length_m`/`area_m2` overrides can be undone via `Ctrl+Z`), update `tab.markup.file.unit = UNITS[tab.info.unit]`, recompute `length_m`/`area_m2` via `measure(tab, d)` on every defect, and mark `edited`.
  4. When `tab.id === activeTabId`, call `renderActiveTab()` and `refresh()` so Layers, Takeoff, Diff clusters/text-changes, Inspector, Coords, and viewport tiles all refresh cleanly.
- In `loadMarkup(tab)` (both WASM and `cad serve`): if loaded markup has `defects.length > 0` and its `file.unit` maps to a different drawing unit than `tab.info.unit`, call `await setTabUnit(tab, markupUnitShort, { syncMarkup: false })` and show a one-line toast noting the tab unit was aligned to the markup's unit (fixes B3a without silently changing `--input-unit`).

### W3 — Markup Undo/Redo (`Ctrl+Z` / `Ctrl+Shift+Z`), Prefix Code Numbering & 8-Kind Colors (`web/app.js`, `web/styles.css`, ~45 lines)
- **Fix defect code numbering (`web/app.js:1061`, fixes B6):** Filter by code prefix `defects.filter((d) => d.code.startsWith(`${kind}-`))` (1 line!) so neither other kinds (`SP-02`, `L-03`) nor kind-edited defects (`C-01` changed to `SP`) cause skips or duplicate codes.
- **Undo/Redo stack:** Add `undo: []`, `redo: []` per 2D tab (structured clones of `tab.markup.file.defects`, no arbitrary count cap). Push snapshot before create, delete, property edit, vertex drag start (dropped if drag did not move), and JSON import.
  - `Ctrl+Z` / `Cmd+Z` (when not focused in `<input>`/`<textarea>`/`<select>`): if drafting a polygon with `>= 1` point, pop last draft vertex; otherwise pop `tab.undo` → push current to `tab.redo` → restore `defects` → mark `edited`.
  - `Ctrl+Shift+Z` / `Ctrl+Y`: redo.
- **8-kind visual distinction (`web/app.js:516-530`, `web/styles.css`):** Set `data-kind="${defect.kind}"` on defect SVG group/elements and style all 8 `DefectKind` codes (`C`, `MC`, `SC`, `SP`, `DL`, `L`, `EF`, `RE`) with 8 distinct, high-contrast strokes/badges in dark and light themes (~10 CSS lines).

### W4 — Light/Dark Color Contrast, Diff Text BBox Zoom & High-ROI UI Fixes (`web/app.js`, `web/geom2d.js`, `web/styles.css`, `web/i18n.js`, ~55 lines)
- **Hue-preserving `adjustCadColor(r, g, b, isLight)` (`web/geom2d.js`, wired into `cssColor` at `web/app.js:486-493`):**
  - **Light mode:** low-saturation bright (`max - min < 32 && lum >= 180`) → `#18181b`; chromatic high-luminance (`lum > 145`, yellow ACI 2, green ACI 3, cyan ACI 4) → scale RGB down proportionally to target `lum ≈ 120`.
  - **Dark mode:** very dark colors (`max < 64`) → `#d1d5db`; deep saturated low-luminance colors (`lum < 55`, e.g., ACI 5 blue `(0, 0, 255)`) → blend 45% toward white so they stay crisp on `#09090b`.
- **Diff text change jump (`web/app.js:1602`):** When `c.bbox` is present, fly to `c.bbox` padded by `Math.max(w, h, 0.5 / toM) * 0.5` instead of fixed `nearBox(tab.info, c.x, c.y)`.
- **Malformed Markup JSON missing `unit` (`web/app.js:1234-1236`):** Require `typeof candidate.unit === "string" && candidate.unit.trim().length > 0` before unit comparison (throw `jsonFormatError` on missing/blank unit).
- **Disable empty `Block Attributes Excel` (`web/app.js:2584`):** Enable `attrs_xlsx` only when `(scopeOf(wantedScope) === "folder" ? Boolean(workspace.folder?.has_attrs) : Boolean(tab?.info.has_attrs))`.
- **Paper-Space-only 1-line notice (`web/app.js`, `web/i18n.js`):** When `tab.info.paper_space_only` is true on open, show one plain toast (`Drawing geometry is in Paper Space layouts; layout view is not supported yet` / `도면 형상이 배치(Paper Space) 공간에만 있습니다. 배치 뷰는 추후 지원 예정입니다`).
- **Mobile `<= 900px` initial collapsed sidebar (`web/app.js`):** On boot, if `window.matchMedia("(max-width: 900px)").matches`, add `document.body.classList.add("sidebar-hidden")` and sync `toggle-sidebar` `aria-pressed="false"`. Since `index.html:23` already starts with `inspector-hidden`, `styles.css:830` gives the canvas 100% height immediately.

### W5 — Content-Hashed Immutable WASM Caching, Favicon & Cloudflare Beacon Cleanup (`scripts/build-web.mjs`, `web/index.html`, `web/favicon.svg`, `src/serve.rs`, `bitefoundry-site/src/worker.js`, ~25 lines)
- **`scripts/build-web.mjs`:**
  - After `wasm-opt`, hash `dist/web/pkg/cad_wasm_bg.wasm` (first 8 hex chars of SHA-256), delete any older `cad_wasm_bg*.wasm` in `dist/web/pkg/`, rename to `cad_wasm_bg.<hash>.wasm`, and replace the single `'cad_wasm_bg.wasm'` literal in `dist/web/pkg/cad_wasm.js` (`dist/web/pkg/cad_wasm.js:934`) with `'cad_wasm_bg.<hash>.wasm'` (asserting exactly 1 replacement).
  - Update `serve()` existence check (`scripts/build-web.mjs:64`) from `pkg/cad_wasm_bg.wasm` to `pkg/cad_wasm.js`.
  - Add `".svg": "image/svg+xml"` to `TYPES` (`scripts/build-web.mjs:18-22`).
  - Update cache rule (`scripts/build-web.mjs:83-84`): serve `^pkg\/cad_wasm_bg\.[0-9a-f]{8}\.wasm$` with `public, max-age=31536000, immutable` (keep `pkg/cad_wasm.js` at `public, max-age=0, must-revalidate`).
  - Copy `web/markup-store.js` and `web/favicon.svg` into `dist/web/`.
- **`web/index.html`, `web/favicon.svg`, `src/serve.rs`:** Replace `<link rel="icon" href="data:,">` with `<link rel="icon" type="image/svg+xml" href="./favicon.svg">` (~6-line SVG) and serve `/markup-store.js` and `/favicon.svg` in `src/serve.rs`.
- **Site deployment (`bitefoundry-site/src/worker.js` + Cloudflare dashboard):**
  - Match `/^\/cad\/pkg\/cad_wasm_bg\.[0-9a-f]{8}\.wasm$/` for `public, max-age=31536000, immutable`.
  - Clean stale `cad/pkg/cad_wasm_bg*.wasm` before syncing `dist/web` into `bitefoundry-site/cad/`.
  - Exclude `/cad/*` from Cloudflare Web Analytics auto-injection in the Cloudflare dashboard (eliminating `beacon.min.js` CSP errors while keeping strict `CAD_CSP` and first-party `/api/e` telemetry).

---

## 3. Added Guards (`anti-defensive-build` §5 / §6)

| Guard | What the user does, in ordinary use, that reaches it | User sees |
|---|---|---|
| IndexedDB failure keeps `beforeunload` armed while `save()` still returns `true` (`W1`) | Clicks Save or imports JSON in Private/Incognito mode or full browser storage (§3 user data protection) | Plain error toast advising `Export JSON`; reload still warns, and Export JSON / PDF / DOCX remain usable |
| `validate_relative_photo_path` on WASM photo restore (`R2`/`W1`) | Restoring saved IndexedDB photo entries into Worker memory (§3 path security baseline) | Invalid path rejected cleanly; valid photos restore intact |
| Empty-table check (`data_rows >= 1`) before writing `=SUM()` (`R5`) | Exports Takeoff/Diff Excel for a drawing with 0 blocks or 0 layers | Literal `0` in `TOTAL` row instead of invalid `=SUM(C2:C1)` |
| Missing `candidate.unit` schema check (`W4`) | Imports a hand-edited or incomplete `.cad-markup.json` | Clean format error instead of `"file uses , drawing uses meters"` |
| `has_attrs` disable on `Block Attributes Excel` (`W4`) | Opens Export menu on a drawing/folder with 0 block attributes | Menu item disabled instead of downloading an empty 2 KB `.xlsx` |
| `paper_space_only` 1-line notice (`R3`/`W4`) | Opens a DXF/DWG whose geometry exists only in Paper Space layouts | One plain notice explaining why Model Space is empty |
| `Unit::from_cli_str` whitelist on `POST /api/tabs/{id}/unit` (`R2`) | Input boundary check (§2) for unit override API | 400 on invalid unit; instant re-scaled drawing on valid unit |

---

## 4. Left Out, and the Result (`anti-defensive-build` §5 / §6)

| Left out | What the user experiences because of it |
|---|---|
| Full Paper Space (Layout) viewport & switching | Drawings with only Paper Space geometry show an empty canvas with a 1-line notice; deferred to dedicated `v0.7` milestone so coordinates/Diff/Takeoff are designed cleanly. |
| Odd-even hole subtraction on unhatched closed polylines | Unhatched nested polylines report outermost envelope (`depth == 0`, preventing double-counting AND preventing `Ground.dwg` `GROS$` from losing 99.6%); wall cross-sections with holes require a CAD `HATCH` entity. |
| Hardcoded layer-name exclusion (`A-TITLE`, `BORDER*`) in Takeoff | Title-block layers remain listed in Takeoff; users inspect per-layer rows accurately without silent magic filtering. |
| `3DFACE` per-edge `invisible_edges` flags | `3DFACE` projects as a closed outline polyline (preserving 1:1 handle keys for Diff/Pick); internal invisible diagonals are drawn as visible edges. |
| Backward compatibility alias for `Summary_Delta` sheet name | `diff.xlsx` replaces `Summary_Delta` with clean filterable `Block_Delta` and `Layer_Delta` sheets (breaking change for any external script hardcoding `Summary_Delta`). |
| Multi-tab browser IndexedDB conflict locking | Opening and saving the same drawing in two browser tabs simultaneously is last-write-wins. |
| Side-by-Side / Swipe / Status-Filter Diff suite | Diff remains a single color-coded overlay with cluster stepping and accurate text-change bbox zoom. |
| Generic CAD revision clouds / leaders / DXF write-back | Markup stays focused on non-destructive inspection sidecars (`.cad-markup.json` + PDF/DOCX reports), not a CAD drawing editor. |
| Multi-photo per defect & mobile `capture` schema rewrite | Each defect continues to attach 1 field photo (now persisted across refreshes in WASM IndexedDB). |
| Delete `confirm()` modal popups | Deleting a defect is immediate and instantly reversible via `Ctrl+Z`. |
| Window-drag multi-select & resizable sidebar splitters | Selection remains single-entity pick; sidebar keeps clean fixed widths and starts collapsed on mobile. |
| Raw DWG/DXF binary caching in IndexedDB / recent-files history | Refreshing still asks the user to reopen their drawing file; reopening the same file (single upload or folder entry) restores all saved markups and photos automatically via `content_key`. |
| Multi-bundle WASM code splitting | First visit downloads one ~2.35 MiB Brotli WASM; repeat visits load in ~0 ms from immutable browser cache. |
| Removing `BOT_UA_RE` on `/api/feedback` | Automated bots/headless scripts/curl still receive `403`; real human browsers submit feedback normally (`201`). |

---

## 5. Verification Plan

1. **Wave 1 Rust & WASM Workspace Gates (`$env:RUSTC_WRAPPER = ''`):**
   - `cargo fmt --all -- --check`
   - `cargo check --workspace --locked --all-targets`
   - `cargo clippy --workspace --locked --all-targets -- -D warnings`
   - `cargo clippy --locked --manifest-path crates/cad-wasm/Cargo.toml --target wasm32-unknown-unknown -- -D warnings`
   - `cargo nextest run --workspace --locked --all-targets` (covers `crates/cad-wasm/tests/contract.rs`!)
   - `cargo test --doc --locked`
   - `cargo deny --workspace check` & `cargo machete`
   - Targeted new tests: `demo-office-rev2.dxf` `A-WALL` outermost area (`96.00 ㎡`), `Ground.dwg` `GROS$` outermost single-perimeter area (`4,297,978`), 3-ring synthetic test, `POST /api/tabs/{id}/unit` + Diff swap unit retention + `content_key` stability on folder tabs, `decode_cad_text` (`TEXT`/`ATTRIB` decoded, `MTEXT` literal `\\U+0041` NOT double-decoded), `SOLID` filled hatch & `Face3D` load test, `TextChange.bbox` test, shared `paper_ink` (PDF + report crop) & `PdfOptions::default()` English pin & `ReportLang::Ko` test, XLSX `=SUM()` formula + cached `<v>` + `Block_Delta`/`Layer_Delta` tests, report timestamp format test; plus release timing check `cargo run --release -- takeoff bench_100k.dxf` (`< 0.5s`).
2. **Wave 2 Web & Local Build Gates (before site deploy):**
   - Individual `node --check` on every modified/new `.js`/`.mjs` file
   - `node --test web/cadv.test.mjs web/geom2d.test.mjs web/stl.test.mjs web/markup-store.test.mjs`
   - `node scripts/build-web.mjs` (verify single hashed `pkg/cad_wasm_bg.<hash>.wasm`, rewritten `pkg/cad_wasm.js`, and `--serve 18448` startup)
   - `node --disallow-code-generation-from-strings --test web/step-worker.test.mjs`
   - `impeccable detect --json --changed` returns `[]`
   - **Local Aside QA against `node scripts/build-web.mjs --serve 18448`** covering all scenarios below BEFORE deploying `bitefoundry-site`.
3. **Post-Deploy Live Aside QA on `https://bitefoundry.dev/cad/`:**
   - Bridge sample & folder sample: add Crack (`C-02`, not `C-04`), change `C-01` kind to `SP` and add another Crack (`C-03`, no duplicate `C-01`), upload photo, click Save → hard reload → reopen sample → verify defect + photo restored; delete → `Ctrl+Z` restores; verify unsaved edit triggers `beforeunload`; verify IndexedDB failure mock still allows Export JSON.
   - `Ground.dwg`: switch unit `mm (assumed)` → `m` → verify Takeoff (`GROS$` single perimeter), ruler, and Diff swap keep the unit; reload with saved markups → unit aligns automatically.
   - `demo-office-rev2.dxf`: verify `A-WALL` shows `96.00 ㎡`, light/dark mode keeps yellow/cyan/green/blue distinct, Diff text-change jump shows full string without clipping.
   - Export `takeoff.xlsx` / `diff.xlsx` / `diff.pdf` / `report.docx` in `ko` & `en` (verify `Block_Delta`/`Layer_Delta`, `=SUM()`, formatted timestamps, unclipped crop).
   - Mobile `390×844`: sidebar starts collapsed (100% canvas height with `inspector-hidden`), 0px horizontal overflow.
   - Network & console: `cad_wasm_bg.<hash>.wasm` returns `Cache-Control: public, max-age=31536000, immutable`; **0 console errors** (no Cloudflare `beacon.min.js` CSP violation).

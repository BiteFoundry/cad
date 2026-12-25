# Plan — BiteFoundry CAD v0.8 (Native `cad lint` + `cad sheets`)

> **Goal:** Add two native post-processing workflows across CLI, MCP, `cad serve`, and browser WASM — (1) `cad lint`, a deterministic drawing quality & standards checker with clickable canvas jumps and bilingual Excel/JSON output, and (2) `cad sheets`, automatic Paper Space & Model Space multi-frame detection exporting a multi-page (or CLI per-sheet) vector PDF and Sheet Register Excel — reusing the existing Rust engine with zero new dependencies.
> **Size:** Core about **1,250 lines** across two tracks (`Wave 1 Rust/WASM ~950 lines`, `Wave 2 Web UI ~300 lines`; stop line `3 × N = 3,750 lines`, tests excluded).
> **Don't:** No new Rust crates or npm packages (no ZIP crate in browser — browser exports a combined multi-page PDF; CLI also supports `--pdf-dir`), no DWG write/mutation (`cad sanitize` deferred), no fake-table parser (`cad table` deferred until real customer drawings arrive), no `unused-block` rule (dynamic `*U` blocks lack parent links in IR), no `--gap-tol-mm` / `max_gap_mm` / `disabled_rules` knob sprawl, no folder-scope HTTP/WASM `sheets_xlsx` (folder register stays CLI-only), no 8th topbar tab and no `#layout-tabs` `Sheets (N)` pill, no dead `Errors 0` pill in UI, no disclaimer copy covering missing features.
> **Done when:** All acceptance criteria in Section 6 hold on every named fixture and `demo-multi-sheet.dxf`; all `AGENTS.md` workspace gates (`cargo fmt --all -- --check`, `cargo check --locked --workspace --all-targets`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo nextest run --workspace --all-targets`, `cargo test --doc`, wasm32 `clippy`, `cargo deny check`, `cargo machete`), JS `node --test`, `node scripts/build-web.mjs`, and live browser QA pass with 0 console errors.
> **Objections:** One section per worker report with `file:line` evidence.

---

## 0. Search-First & Codebase Grounding

No external crate, plugin engine, or npm dependency is needed — every geometric, PDF, Excel, and MCP primitive already exists in `BiteFoundry/cad`:

1. **Duplicate geometry & Excel table reuse (`src/takeoff.rs:276-374`, `src/takeoff.rs:648-784`)**:
   - `OutlineKey` and `outline_keys(kind, xform, joint)` canonicalize lines, polylines, circles, arcs, ellipses, splines, and hatches on `GRID = 1e-6` (returning empty keys for `Text`/`Insert`, which callers skip with `!keys.is_empty()`). Exposing `OutlineKey` and `outline_keys` as `pub(crate)` reuses exact takeoff deduplication.
   - `takeoff::Table` / `Column` (`src/takeoff.rs:648-784`) already implement 3-phase `bitefoundry-xlsx` styled headers, column widths, number formats, and `=SUM(...)` rows. Exposing them as `pub(crate)` lets `src/lint.rs` and `src/sheets.rs` build styled bilingual workbooks cleanly.
2. **Drawing IR, ATTRIB flattening & layouts (`src/model.rs`, `src/load.rs:389-415`, `src/spatial.rs`)**:
   - `Drawing` already tracks `unit`, `unit_assumed`, `layers`, `blocks`, `entities`, `attrs: Vec<AttrInstance>`, `bvh: FlatBvh`, and indexed `layouts: Vec<LayoutSpace>` sorted by `tab_order`.
   - `src/load.rs:389-415` flattens visible `ATTRIB` entities as `EntityKind::Text` immediately following their owning `EntityKind::Insert` (`values.len()` trailing texts, or via `AttrInstance.handle` matching the owning `INSERT`). Lint rules must treat those trailing `ATTRIB` texts as belonging to their owning `INSERT` (preventing false `layer-zero`, false `empty-text` on optional blank tags, and double-reporting in `suspicious-text`).
   - `post_unit` (`src/serve.rs:742-766`) and `set_tab_unit` (`crates/cad-wasm/src/workspace.rs:363-383`) already rebuild `TabCore` via `build_tab_core`, so lint/sheets automatically refresh on unit changes with 0 extra lines.
3. **Multi-page vector PDF (`src/pdf.rs:560-630`, `src/fonts.rs:48-70`, `krilla 0.8`)**:
   - `Sheet::into_bytes` builds one `krilla::Document` with one `document.start_page_with(settings)` call. Extracting `Sheet::render_page(&mut self, document: &mut Document, text: &mut TextEngine, fit: PageFit)` lets multi-page `sheets_pdf_bytes` share ONE `TextEngine` (loaded once, avoiding repeated system-font scans and duplicate font embedding) and call `document.set_metadata(...)` once per document.
4. **WASM PDF font prefetch (`web/wasm-worker.js:9,126`)**:
   - `FONT_KINDS` controls which export kinds prefetch `fonts/cad-kr.ttf` before calling WASM. Adding `"sheets_pdf"` to `FONT_KINDS` guarantees Korean text shapes properly on the very first browser multi-sheet PDF export.
5. **Verified 7-tab topbar fit**:
   - Browser measurements on `dist/web` with 7 `#side-tabs` buttons (`Layers | Diff | Takeoff | Lint | Attrs | Search | Inspect`, including a 3-digit lint badge): `1280px` leaves `140px` spare (`84px` with `Save` visible), `1200px` leaves `44px`, and `390px` mobile renders `374px` in a single row with `0px` horizontal overflow in both EN and KO.

---

## 1. Frozen API Contract

1. **`GET /api/info` JSON additions (`src/workspace.rs:info_json`)**:
   - Keep all existing fields intact.
   - Add `"lint"` (computed once per tab in `build_tab_core`):
     ```json
     "lint": {
       "summary": { "errors": 0, "warnings": 3, "infos": 1, "total": 4 },
       "by_rule": { "duplicate-geometry": 1, "layer-zero": 1, "unclosed-polyline": 1, "empty-text": 1 },
       "findings": [
         {
           "rule": "unclosed-polyline",
           "severity": "warning",
           "layer": "A-WALL",
           "layout": "Model",
           "handle": "2A",
           "detail": "0.85 mm",
           "bbox": { "min_x": 0.0, "min_y": 0.0, "max_x": 12000.0, "max_y": 8000.0 }
         }
       ]
     }
     ```
     - **Per-rule cap (`100` findings per rule)** in `/api/info` so no noisy rule (e.g. `duplicate-geometry`) can starve `unit-assumed` or other rules; `by_rule` always holds the exact total count per rule (no separate `truncated` boolean needed). Full findings export via `lint_xlsx` and paginate via `cad_lint` MCP.
   - Add `"sheets"` (computed once per tab in `build_tab_core`):
     ```json
     "sheets": [
       {
         "index": 1,
         "sheet_no": "A-101",
         "title": "1F LOBBY PLAN",
         "scale": "1:100",
         "rev": "REV.A",
         "date": "2026-12-10",
         "layout": "Model",
         "source": "block_frame",
         "bbox": { "min_x": 0.0, "min_y": 0.0, "max_x": 84100.0, "max_y": 59400.0 }
       }
     ]
     ```
     - `source`: `"layout"` | `"block_frame"` | `"rect_frame"`.
2. **`POST /api/export` new `ExportKind` variants (`src/workspace.rs`, `src/serve.rs`, `crates/cad-wasm/`)**:
   - `kind=lint_xlsx` (`tab` scope) → 2-sheet bilingual Excel (`Summary`, `Findings`), extension `.xlsx`.
   - `kind=sheets_pdf` (`tab` scope) → multi-page vector PDF (1 page per detected sheet; `400 Bad Request` when `sheets.is_empty()`), extension `.pdf`.
   - `kind=sheets_xlsx` (`tab` scope in HTTP/WASM; folder register is CLI-only `cad sheets <folder> --xlsx`) → bilingual Sheet Register Excel (`Sheet_Register`), extension `.xlsx`.
3. **No new HTTP routes or `WasmEngine` method signatures**:
   - All browser data flows through existing `/api/info` and `/api/export?kind=...&scope=tab&tab=...&lang=...`.

---

## 2. Track W1 — Rust Core, CLI, MCP & HTTP/WASM Wiring (`V08-W1-Rust`)

**Core estimate:** ~950 lines (excluding tests).
**Owned files:** `src/lib.rs`, `src/takeoff.rs`, `src/pdf.rs`, `src/lint.rs` (new), `src/sheets.rs` (new), `src/workspace.rs`, `src/serve.rs`, `src/main.rs`, `src/mcp.rs`, `crates/cad-wasm/src/workspace.rs`, `crates/cad-wasm/tests/contract.rs`, `AGENTS.md` (update tool count note), `fixtures/local/demo-multi-sheet.dxf` (new), `fixtures/THIRD_PARTY_FIXTURES.md` (mention new synthetic fixture), plus tests `tests/v08_lint.rs`, `tests/v08_sheets.rs`, `tests/m5_mcp.rs`, `tests/v03_workspace.rs`.

### W1.1 — `src/lint.rs` (~280 lines)
- **Types**:
  - `Severity { Error, Warning, Info }`
  - `LintRules` (deserialized from optional `--rules <file.json>`):
    - `allowed_layer_prefixes: Vec<String>` (empty = disabled)
    - `forbidden_layers: Vec<String>` (case-insensitive match)
  - `LintOptions { rules: Option<LintRules> }`
  - `LintSummary { errors, warnings, infos, total }`
  - `LintFinding { rule: &'static str, severity: Severity, layer: SmolStr, layout: SmolStr, handle: Option<String>, detail: String, bbox: Option<Aabb> }`
  - `LintReport { file: String, unit: Unit, summary: LintSummary, by_rule: BTreeMap<String, usize>, findings: Vec<LintFinding> }`
- **6 Built-In Deterministic Rules** (+ optional `layer-name` when `LintRules` is given):
  1. `unit-assumed` (`Warning`): `drawing.unit_assumed` is true; `detail = drawing.unit.short_name()`, `bbox: None`.
  2. `layer-zero` (`Warning`): direct visible Model Space entity with `entity.style.layer == "0"`, **excluding** `EntityKind::Insert` AND **excluding** flattened `ATTRIB` texts (the trailing `Text` entities immediately following an `Insert` that match its `AttrInstance` count, consistent with excluding `Insert`).
  3. `duplicate-geometry` (`Warning`): Model Space geometry (skipping `*D`/`*T` anonymous subtrees, reusing `pub(crate) takeoff::outline_keys`) where **`!keys.is_empty()`** and `(effective_layer, is_hatch, keys)` already appeared.
     - **Block-definition deduplication**: track `seen_block_dups: HashSet<u64>` keyed on `leaf.entity.handle` for duplicates originating inside a block (`!leaf.key.instance_path.is_empty()`) so an internal duplicate inside a repeated block definition is reported **once per block definition entity** rather than N times per placement.
  4. `unclosed-polyline` (`Warning`): Model Space `EntityKind::Polyline { verts, closed: false }` with `verts.len() >= 3` where world length `len = geom::entity_length(kind, xform) > 0.0`, world endpoint gap `gap = p_first.dist(p_last)` satisfies **`gap <= gap_tol` AND `gap <= 0.05 * len`** (with fixed `gap_tol = 5.0 * Unit::Millimeters.scale_to(drawing.unit)`). Reports `detail = ""` when `gap == 0.0` (rendered as `"missing closed flag"` / `"닫힘 플래그 없음"` in UI & Excel), or `format!("{gap_mm:.2} mm")` when `gap > 0.0`, plus the polyline world bbox.
  5. `empty-text` (`Info`): direct or nested `EntityKind::Text { content, .. }` in Model Space or non-empty Paper Space layouts with `content.trim().is_empty()`, **skipping** flattened `ATTRIB` texts (so optional blank title-block attributes like an empty `REV` do not trigger false `empty-text` findings).
  6. `suspicious-text` (`Warning`): `EntityKind::Text { content, .. }` across Model Space and non-empty Paper Space layouts (which already includes visible flattened `ATTRIB` values — do **not** scan `drawing.attrs` a second time, avoiding duplicate reports!) containing `'\u{FFFD}'` or unresolved raw escape (`\M+`, `\U+`, or `%%` followed by an ASCII letter other than `c/d/p/u/o/C/D/P/U/O`). `detail` holds up to 32 chars of trimmed snippet.
  7. `layer-name` (`Error`, **only when `LintRules` is supplied**): checks each used layer (skipping `"0"` and `"Defpoints"` unless explicitly listed in `forbidden_layers`) against `allowed_layer_prefixes` and `forbidden_layers`.
- **Deterministic Sort**: `(severity, rule, layout, layer, handle)`.
- **Excel Export (`write_lint_xlsx`, `lint_xlsx_bytes_with_lang`)**: reuses `pub(crate) takeoff::Table`/`Column` for 2 styled bilingual sheets (`Summary` + `Findings`, frozen row 1).

### W1.2 — `src/sheets.rs` + `src/pdf.rs` multi-page helper (~340 lines)
- **Types (`src/sheets.rs`)**:
  - `SheetSource { Layout, BlockFrame, RectFrame }`
  - `DetectedSheet { index: usize, sheet_no: String, title: String, scale: String, rev: String, date: String, layout: SmolStr, source: SheetSource, bbox: Aabb }`
  - `SheetReport { file: String, unit: Unit, sheets: Vec<DetectedSheet> }`
  - `FolderSheetRow { file: String, sheet: DetectedSheet }` + `FolderSheetReport { files_scanned: usize, rows: Vec<FolderSheetRow>, errors: Vec<FileError> }`
- **Deterministic 3-Tier Detection (`detect_sheets(drawing: &Drawing) -> SheetReport`)**:
  - Shared containment helper `covered_model_entities(drawing, rects) -> usize`: for each candidate rect, query `drawing.bvh.query(rect)` (`src/spatial.rs:370`) and verify exact enclosure against `drawing.entity_bboxes[i]` (`min_x >= r.min_x && max_x <= r.max_x && min_y >= r.min_y && max_y <= r.max_y`), returning the count of distinct enclosed Model Space entity indices. Shared acceptance gate for **both** Tier 2 (`BlockFrame`) and Tier 3 (`RectFrame`): after dropping candidates strictly contained inside a larger candidate, emit the candidate set **only if `covered_count * 10 >= total_model * 9` (≥ 90% of Model Space entities covered)**. This scales to 24/40+ sheets and tolerates stray distant geometry while rejecting `demo-office` (`TITLE_BLOCK` 11–12%) and `sample_AC1032` (0.7%).
  1. **Tier 1 — Paper Space layouts (`SheetSource::Layout`)**:
     - Collect layouts with `layout.has_content()` (already sorted by `tab_order`), noting whether each layout has direct Paper Space entities (`!layout.entities.is_empty()`).
     - Layouts with direct Paper Space entities are always emitted. Viewport-only Paper Space layouts (`layout.entities.is_empty()`) are dropped whenever Model Space Tier 2 or Tier 3 detects frames (and treated as absent when deciding whether Tier 3 runs), so multi-frame Model Space drawings with a boilerplate `Layout1` viewport still detect their Model Space sheets cleanly.
  2. **Tier 2 — Model Space frame blocks (`SheetSource::BlockFrame`)**:
     - Scan top-level Model Space `EntityKind::Insert` (skipping `*D`/`*T` anonymous blocks) with finite `world_bbox` (`w > 0, h > 0`).
     - Split block name on non-alphanumeric separators (`-`, `_`, space, `/`) into lowercase tokens. Keyword match = any token in `{"title", "border", "frame", "sheet", "a0", "a1", "a2", "a3", "a4", "도곽", "표제란", "양식"}` (or substring match on Korean keywords `도곽`, `표제란`, `양식` and English `titleblock`, `title_block`).
     - Candidate passes if any of:
       - (a) keyword match (no aspect cap so elongated frames like `A1×2` pass), OR
       - (b) aspect ratio `max(w, h) / min(w, h)` in `1.15..=3.0` AND same block appears `>= 2` times at matching size (±2%) as mutually non-overlapping rectangles each enclosing `>= 2` other Model Space entities, OR
       - (c) aspect ratio in `1.15..=3.0` AND owning `INSERT` has `AttrInstance`.
     - Drop any candidate strictly contained inside a larger candidate (so a corner `TITLE_BLOCK` attaches metadata to its enclosing outer `BORDER` frame), then apply the shared **≥ 90% union Model Space coverage gate**.
  3. **Tier 3 — Model Space rectangular polylines (`SheetSource::RectFrame`)**:
     - **Evaluated ONLY when Tier 1 (excluding viewport-only boilerplate layouts) AND Tier 2 BOTH produced 0 sheets.**
     - Collect closed 4-vertex axis-aligned rectangular `Polyline`s (`all bulge == 0`, horizontal/vertical edges within `1e-3` rad, aspect ratio in `1.15..=3.0`), dropping nested rectangles, keeping only mutually disjoint outermost rectangles that each enclose `>= 2` other Model Space entities.
     - Apply the same shared **≥ 90% union Model Space coverage gate**.
       - Verified coverage on existing corpus: `Ground.dwg` 0.6%, `Level_2.dwg` 0.4%, `sample_AC1032` 11.9%, `hatches_1.dxf` 43.8%, `demo-office-rev2.dxf` 71.4% → **0 false positives**!
  4. **Reading-order sort (Model Space frames)**: group into horizontal bands (vertical overlap ≥ 50% of shorter frame height), sort bands top-to-bottom (`max_y` desc), left-to-right (`min_x` asc) within each band.
  5. **Metadata attachment (strict priority)**:
     - Candidate `AttrInstance`s for a sheet: matching `layout` (for `Layout`) or `pos` inside sheet `bbox` expanded by 1% (for `BlockFrame`/`RectFrame`).
     - Priority order: (1) the frame `INSERT` itself (matching `handle`), (2) keyword-named title-block `AttrInstance` inside the frame, (3) other `AttrInstance`s inside the frame.
     - Map tags case-insensitively: `sheet_no` (`DWG_NO`, `DWGNO`, `SHEET_NO`, `SHEET`, `NO`, `도면번호`, `도번`), `title` (`TITLE`, `DWG_NAME`, `SHEET_NAME`, `도면명`, `제목`), `scale` (`SCALE`, `축척`), `rev` (`REV`, `REVISION`, `개정`), `date` (`DATE`, `일자`, `작성일`). Fallback `sheet_no`: layout name (`Layout`) or `S-01`, `S-02`, ... (Model Space).
- **Multi-Page Vector PDF (`src/pdf.rs` + `src/sheets.rs`)**:
  - Extract `Sheet::render_page(&mut self, document: &mut Document, text: &mut TextEngine, fit: PageFit) -> Result<()>` from `Sheet::into_bytes`; create `TextEngine::new()` and call `document.set_metadata(...)` **once per document**.
  - Add `pub(crate) fn clipped_model_sheet<'a>(drawing: &'a Drawing, clip: Aabb, sheet: &DetectedSheet, opts: &PdfOptions) -> Sheet<'a>`:
    - Walks `spatial::walk_viewport(drawing, clip, 0.0, ...)` inside a single clipped `Pass`; inside `Sheet::render_page` (`src/pdf.rs:608`, where page scale `to_page` is known), expand the page-space clip rectangle by `+0.5 pt` for model-sheet clips so the outer frame border stroke is not half-clipped.
    - Uses `sheet.scale` in the title block's `SCALE` field when non-empty (instead of printing a conflicting fitted-to-paper ratio alongside the frame's own `1:100` label).
  - `sheets_pdf_bytes(drawing, report, opts)` writes 1 page per sheet into one `krilla::Document`.
  - `write_split_sheet_pdfs(drawing, report, opts, dir)` (CLI `--pdf-dir`, non-wasm32) writes sanitized `<nn>_<sheet_no>.pdf` per sheet via `write_atomic_config`.
- **Sheet Register Excel (`write_sheets_xlsx`, `sheets_xlsx_bytes_with_lang`, `folder_sheets_xlsx_bytes_with_lang`)**:
  - Reuses `pub(crate) takeoff::Table`/`Column` for 1 styled bilingual sheet `Sheet_Register` (frozen row 1).

### W1.3 — Fixture, CLI, MCP & Workspace/WASM Wiring (~330 lines)
- **New Synthetic Fixture (`fixtures/local/demo-multi-sheet.dxf`)**:
  - Explicit header `$INSUNITS = 4` (`mm`, so `unit-assumed` does not fire and total lint findings is exact `3`).
  - 3 side-by-side Model Space `FRAME_A1` blocks (`84100 × 59400 mm`, spaced horizontally) with `TITLE_BLOCK` attributes (`A-101` / `1F LOBBY PLAN` / `1:100` / `REV.A` / `2026-12-10`, `A-102` / `2F OFFICE PLAN` / `1:100` / empty `REV` / `2026-12-25`, `S-201` / `PIER ELEVATION` / `1:50` / `REV.C` / `2026-12-24`), plus 3 deterministic lint findings: 1 `layer-zero` line, 1 `duplicate-geometry` wall line, and 1 `unclosed-polyline` (gap `2.0 mm` on a `4000 mm` loop). Empty `REV` attribute verifies `empty-text` skips blank `ATTRIB` values!
- **`src/main.rs`**:
  - `cad lint <file> [--input-unit ...] [--rules <rules.json>] [--xlsx <out.xlsx>] [--json] [--fail-on error|warning]` (help note explicitly states built-in rules emit `warning`/`info`, so `--fail-on error` triggers only when `--rules` flags `layer-name` errors; exit code `2` when exceeded).
  - `cad sheets <path> [--input-unit ...] [--pdf <combined.pdf>] [--pdf-dir <dir>] [--fit a3] [--xlsx <register.xlsx>] [--json]` (`--pdf` and `--pdf-dir` require a single file; `--xlsx` and `--json` support both file and recursive folder via `batch::map_cad_files`).
  - Update `Command::Mcp --read-only` doc comment from `8` to `10` read-only tools.
- **`src/mcp.rs`**:
  - Add read-only `cad_lint` (`{ file, input_unit?, rules?, limit?, offset? }`, where `rules` is an optional JSON rules file path inside `PathScope`) and read-only `cad_sheets` (`{ path, input_unit?, limit?, offset? }` supporting file or directory inside `PathScope`).
  - Add `"lint_xlsx"`, `"sheets_pdf"`, `"sheets_xlsx"` to `src/mcp.rs`'s `ExportKind` enum (`src/mcp.rs:688-711`).
  - Update `tests/m5_mcp.rs` (read-only tool count `8 → 10`, total `10 → 12`; sheet-count assertions for `lint_xlsx` = 2 sheets, `sheets_xlsx` = 1 sheet; test `sheets_pdf` on `demo-multi-sheet.dxf` and assert error on a sheetless drawing).
- **`src/workspace.rs`, `src/serve.rs`, `crates/cad-wasm/src/workspace.rs`, `crates/cad-wasm/tests/contract.rs`, `tests/v03_workspace.rs`**:
  - Compute `lint` and `sheets` inside `build_tab_core`, expose in `info_json` (with 100-per-rule cap on `lint.findings`).
  - Wire `ExportKind::{LintXlsx, SheetsPdf, SheetsXlsx}` (all `tab` scope in HTTP/WASM); in `tests/v03_workspace.rs` and `crates/cad-wasm/tests/contract.rs`, verify all `10` export kinds (`sheets_pdf` on `demo-multi-sheet.dxf` → `200` + 3-page PDF, and on sheetless tab → `400`).

---

## 3. Track W2 — Web UI Integration (`V08-W2-Web`)

**Core estimate:** ~300 lines (including bilingual EN/KO i18n strings for all rules & labels).
**Owned files:** `web/index.html`, `web/styles.css`, `web/app.js`, `web/i18n.js`, `web/wasm-worker.js`, `web/samples/manifest.json`, `scripts/build-web.mjs`. *(Track W2 starts after W1 lands `fixtures/local/demo-multi-sheet.dxf`, OR executes in parallel against the frozen fixture name/contract and merges before `build-web.mjs` runs.)*

### W2.1 — Exact UI & Worker Changes
- **`web/wasm-worker.js`**: add `"sheets_pdf"` to `FONT_KINDS` (`:9`) so Korean glyphs load `fonts/cad-kr.ttf` on first multi-sheet PDF export.
- **`scripts/build-web.mjs`**: add `"demo-multi-sheet.dxf"` to `COPIES` (`fixtures/local/demo-multi-sheet.dxf → samples/demo-multi-sheet.dxf`).
- **`web/samples/manifest.json` + `web/index.html`**: add 1 sample card `"sheets"` (`Multi-sheet & Lint`, `demo-multi-sheet.dxf`, badge `SHEETS`).
- **Header `#side-tabs` (7 tabs total)**:
  - Add `<button type="button" data-side="lint"><span data-i18n="sideLint">Lint</span><span id="wf-lint-badge" class="wf-cnt" hidden></span></button>` between `Takeoff` and `Attrs`.
- **`#side-lint` pane (`web/index.html`, `web/app.js`, `web/i18n.js`)**:
  - Empty state when no active tab is open (e.g. folder-only workspace with no tab opened yet).
  - Compact summary chips — **hide any severity chip whose count is `0`** (so `Errors 0` is never shown as dead UI).
  - Clickable findings list using existing `jumpItem(...)`: clicking a finding with `bbox` calls `setLayout(tab, finding.layout)` and `flyTo(tab, paddedBbox)`.
  - Bottom CTA button `Export Lint Excel` (`lint_xlsx`).
- **Sheets inside `#side-attrs` + `#export-menu` (no 8th header tab, no `#layout-tabs` pill)**:
  - Top of `#side-attrs`: when `tab?.info.sheets?.length > 0`, show `Detected Sheets (N)` clickable jump list (`sheet_no · title`, clicking switches to `sheet.layout` or `flyTo(tab, sheet.bbox)`) + `Split PDF` (`sheets_pdf`) & `Register Excel` (`sheets_xlsx`) buttons.
  - `#export-menu`: add `Lint Report Excel` (`lint_xlsx`), `Split Sheets PDF` (`sheets_pdf`, disabled when `!tab?.info.sheets?.length`, dynamically appending `(N)`), and `Sheet Register Excel` (`sheets_xlsx`, disabled when `!tab?.info.sheets?.length`).
  - `exportFile` (`web/app.js:1348`): `lint_xlsx`, `sheets_pdf`, `sheets_xlsx` all use `scope = "tab"`.
  - AutoCAD `COMMANDS`: add `LINT` (opens `#side-lint`) and `SHEETS` (opens `#side-attrs` scrolled to top).

---

## 4. Added Guards (Anti-Defensive-Build Audit)

| Guard | What the user does, in ordinary use, that reaches it | User sees |
|---|---|---|
| `sheets.is_empty()` → `400` on `sheets_pdf` | Direct MCP/API call on a drawing with no detected frames | Clear error instead of empty 0-page PDF (UI disables button) |
| Per-rule cap (`100`/rule) in `/api/info.lint.findings` | User opens a noisy DWG with hundreds of `duplicate-geometry` hits (`Ground.dwg`) | Every rule stays visible in the UI list; `by_rule` shows full counts; `Lint Excel` exports all findings |
| Tier 2 & Tier 3 shared ≥ 90% union coverage gate | User opens a floor plan with rectangular room/outer walls (`Ground.dwg`, `demo-office-rev2.dxf`) OR a 24-sheet multi-frame drawing | Floor plan walls are never falsely treated as borders, while 24/40-sheet grids and stray-entity drawings still detect every sheet |
| `--fail-on error\|warning` exit code `2` | User runs `cad lint` in CI | Non-zero exit code when threshold exceeded (`--help` notes built-in rules emit warnings/infos) |
| Existing `check_output_collisions` & `write_atomic_config` | User runs CLI `--pdf`, `--pdf-dir`, `--xlsx` | Never overwrites input file or corrupts non-xlsx path |

---

## 5. Left Out, and the Result

- **No `unused-block` rule**: dynamic `*U` blocks lack parent links in IR; omitting it avoids false positives on real AutoCAD DWGs (`sample_AC1032`).
- **No `--gap-tol-mm`, `LintRules.max_gap_mm`, or `LintRules.disabled_rules`**: fixed `5.0 mm` ceiling combined with `<= 5%` relative polyline length ratio works cleanly across units without knob sprawl.
- **No folder-scope HTTP/WASM `sheets_xlsx`**: folder-wide sheet registers run via CLI `cad sheets <folder> --xlsx` and MCP `cad_sheets`; browser exports stay tab-scoped with zero extra server/WASM folder state.
- **No ZIP download in browser**: browser exports one multi-page `*-sheets.pdf`; CLI adds `--pdf-dir <dir>` for separate per-sheet PDF files.
- **No `#layout-tabs` `Sheets (N)` pill**: avoids duplicating a 4th entrypoint and avoids conflicting with `renderLayoutTabs`.
- **No DWG auto-fix (`cad sanitize`) or fake-table extraction (`cad table`)**: deferred per staged roadmap.

---

## 6. Acceptance Criteria (Fixture-Pinned Verification)

### Rust / Engine (`tests/v08_lint.rs`, `tests/v08_sheets.rs`, `tests/m5_mcp.rs`, `crates/cad-wasm/tests/contract.rs`)
1. **Lint zero-false-positive corpus assertions**:
   - `fixtures/open/contoso-cc0/Ground.dwg`: `unclosed-polyline == 0`, `duplicate-geometry == 641`, `unit-assumed == 1` (and present in `/api/info.lint.findings` despite `duplicate-geometry > 100`).
   - `fixtures/open/contoso-cc0/Level_2.dwg`: `unclosed-polyline == 9`, `duplicate-geometry == 552` (deduplicated once per block definition entity via `leaf.entity.handle`).
   - `fixtures/open/acadsharp-mit/sample_AC1032_ascii.dxf`: `ATTRIB` on `"0"` owned by `Layer1` `INSERT` is **not** flagged as `layer-zero`.
   - `fixtures/synth/bench_100k.dxf`: `duplicate-geometry == 0`.
   - `fixtures/local/demo-multi-sheet.dxf`: detects exact 3 intentional findings (`layer-zero == 1`, `duplicate-geometry == 1`, `unclosed-polyline == 1`), `unit-assumed == 0`, and `empty-text == 0` despite blank `REV` attribute.
   - `cad lint --rules` with `allowed_layer_prefixes: ["A-", "S-"]` emits `layer-name` (`Error`) and CLI exits `2` with `--fail-on error`.
2. **Sheets zero-false-positive corpus assertions**:
   - `Ground.dwg`: `0` sheets.
   - `Level_2.dwg`: `0` sheets.
   - `ezdxf-mit/hatches_1.dxf`: `0` sheets.
   - `demo-office-rev2.dxf`: `0` sheets.
   - `sample-bridge-pier.dxf`: `0` sheets.
   - `sample_AC1032_ascii.dxf`: `0` `RectFrame` sheets (only its Paper Space `Layout` sheets).
   - `fixtures/local/demo-sheets/*.dxf`: exact `1` `Layout` sheet per file (0 `RectFrame`), folder CLI `cad sheets fixtures/local/demo-sheets --xlsx` produces 3 rows (`A-101`, `A-102`, `S-201`).
   - `fixtures/local/demo-multi-sheet.dxf`: exact `3` `BlockFrame` sheets in reading order (`A-101`, `A-102`, `S-201`), `sheets_pdf_bytes` produces a **3-page** valid PDF (`page_count == 3`), CLI `--pdf-dir` writes 3 valid PDFs, `sheets_xlsx_bytes_with_lang(..., Ko)` writes Korean headers.
   - Programmatically generated synthetic DXF tests in `tests/v08_sheets.rs`: (a) **24-sheet grid** (6×4 `FRAME_A1`) detects all `24` sheets, and (b) **3-sheet + distant stray line** detects all `3` sheets.
3. **MCP & WASM contracts**:
   - `cad mcp --read-only` exposes `10` read tools (including `cad_lint`, `cad_sheets`), full stdio exposes `12` tools; `cad_export` accepts `lint_xlsx`, `sheets_pdf`, `sheets_xlsx`.
   - `crates/cad-wasm/tests/contract.rs` verifies all `10` export kinds (`sheets_pdf` on `demo-multi-sheet.dxf` → valid 3-page PDF, and on sheetless drawing → error).

### Web UI & Live QA
4. Loading `Multi-sheet & Lint` sample on `bitefoundry.dev/cad/` and `cadlint.pages.dev`:
   - `#wf-lint-badge` shows `3`, clicking a lint finding zooms to the entity, `Errors` pill is hidden (count 0), `Lint Excel` downloads valid `.xlsx`.
   - `Attrs` pane top shows `Detected Sheets (3)` (`A-101`, `A-102`, `S-201`), clicking a sheet zooms to its frame, `Split Sheets PDF (3)` downloads a valid 3-page PDF with Korean glyphs shaped (via `FONT_KINDS`), `Sheet Register Excel` downloads valid `.xlsx`.
   - `1280px` & `1440px` header has 0 clipped buttons; `390×844` mobile has `overflowPx == 0`; `consoleErrors == []`.

### Gates (`AGENTS.md` verbatim)
5. All workspace checks pass:
   - `cargo fmt --all -- --check`
   - `cargo check --locked --workspace --all-targets`
   - `cargo clippy --locked --workspace --all-targets -- -D warnings`
   - `cargo test --locked --workspace --all-targets` (or `cargo nextest run --locked --workspace --all-targets` + `cargo test --doc`)
   - `cargo clippy --locked -p cad -p cad-wasm --lib --target wasm32-unknown-unknown -- -D warnings`
   - `cargo deny --workspace check`
   - `cargo machete`
   - `node --test web/cadv.test.mjs web/geom2d.test.mjs web/markup-store.test.mjs web/step-worker.test.mjs web/stl.test.mjs`
   - `node scripts/build-web.mjs`

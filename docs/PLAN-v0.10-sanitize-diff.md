# Plan — BiteFoundry CAD v0.10 Track 4 (`cad sanitize`, Revision Clouds + `diff_docx` + Web Diff Filter, & 2 Micro-Polishes)

> **Goal:** Ship a real-world DWG/DXF privacy sanitizer (`cad sanitize` CLI + MCP), upgrade Diff outputs with CAD-standard revision clouds (PDF + Web), bilingual Design Revision Summary DOCX (`diff_docx`), and client-side Web Diff status filtering, plus apply the two small v0.8/v0.9 polishes — with zero new Cargo crates and verified round-trip safety.
> **Size:** Core about **490 lines** (`src/sanitize.rs` ~250 lines, `src/pdf.rs` + `src/report.rs` `diff_docx` ~160 lines, Web cloud + Diff filter + 2 micro-polishes ~80 lines; stop line `3 × N = 1,470 lines`, tests excluded).
> **Don't:** No WASM binding for `cad sanitize` in v1 (keeps 42,892 lines of `acadrust` writer code dead-code stripped from `cad_wasm_bg.wasm`); no wiping of `HeaderVariables.code_page` or functional Autodesk XDATA (`ACAD*`/`Ac*`/`GradientColor1ACI`/`GradientColor2ACI`/`ACAUTHENVIRON`/`HATCHBACKGROUNDCOLOR`) or `Unknown` object raw blobs; no scrubbing of visible drawing text content or arbitrary `Dictionary`/`Field`/`GeoData` rewrites in v1; no `--drop-layer` remap-to-0 mode (delete only); no overwriting an existing output file (refuse existing `output` on both CLI and MCP so no source drawing can be clobbered); no new `DiffReportOptions` struct (reuse `&ReportOptions`); no server-side Diff filter or WASM signature changes (client-side CADV `diffState` filter only); no `suspicious-text` dedup or `seen_in_blocks` sharing across geometry and text in `src/lint.rs`; no gitignored `fixtures/synth/*` dependency in CI tests.
> **Done when:** All acceptance criteria in Section 5 hold: `cad sanitize` scrubs metadata, paths, printer names, `ACAD_LAST_SAVED_VERSION_INFO`/`DWGPROPS`/`ACAD_PSEXT`, third-party XDATA, and `--drop-layer` entities while preserving AC1015 gradient hatches, Korean CP949/UTF-8 text, and entity equality across all corpus files; PDF & Web Diff draw outward scalloped revision clouds (`tests/m2_pdf.rs` updated for solid cloud paths); `diff_docx` produces bilingual A4 DOCX (with `diff_docx` in `web/wasm-worker.js` `FONT_KINDS`); Web Diff status chips filter canvas/pins/list cleanly preserving original `data-change` indices; `empty-text` dedup keeps `Ground.dwg` (`641`) & `Level_2.dwg` (`552`) duplicate counts untouched; all workspace, wasm32, JS, and local Aside QA gates pass.
> **Objections:** One section per worker report with `file:line` evidence.

---

## 0. Search-First & Empirical Grounding (Audited by Pi + Fable 5.2)

1. **`acadrust 0.6.9` Writers & Real Corpus Leaks Proved by Scratchpad Probes**:
   - `DwgWriter::write_to_vec` / `DxfWriter::{new,new_binary}::write_to_vec` are already in our dependency tree (`Cargo.toml:29`).
   - Reading DWG with `DwgReadOptions::default().without_roundtrip_data()` is **confirmed safe** (`dwg_document_builder.rs:3481,4260`; Arch/Unknown entities keep their separate `raw_dwg_data`).
   - **Critical traps proved by Fable's probes and fixed here**:
     - `doc.object_xdata.clear()` leaks 100% of object XDATA because `acadrust` writes `pub(crate)` `eed_by_handle` first → MUST call **`doc.remove_object_xdata_record(handle, app)`** (`document.rs:4460`) + clear `Layer.description`!
     - User path (`C:\Users\alber\...\sample_AC1032.dwg`), username (`alber`), and printer names (`MON-MUR-09-PRINT ...`, `HP OfficeJet ...`) leak via **four specific non-SummaryInfo carriers**: root dictionary `ACAD_LAST_SAVED_VERSION_INFO` XRecord, AC1015 `DWGPROPS` XRecord, `Layout.plot_printer_name` / `Layout.plot_style_sheet` / `Layout.raw_plot_settings_codes` (codes 2/7), and layout `ACAD_PSEXT` XDATA! Scrubbing all 4 was verified to keep entities identical and reduce leaks to 0!
     - `GradientColor1ACI`, `GradientColor2ACI`, `ACAUTHENVIRON`, `HATCHBACKGROUNDCOLOR` are functional Autodesk EED apps (stripping `GradientColor*` dropped AC1015 gradient hatches from 2→0!) → preserve them case-insensitively alongside `ACAD*`/`Ac*`!
     - `Unknown` object raw blobs MUST stay intact (clearing them triggers a hard `DATATABLE` write error) and be reported in `kept_opaque`.
     - Entity deletion uses public **`CadDocument::remove_entity`** (`document.rs:3944`; `DwgWriter`/`DxfWriter` cleanly skip removed handles left in `BlockRecord.entity_handles`, verified on 7 DWG/DXF cases).
     - `HeaderVariables.code_page` MUST stay untouched (emptying it corrupts pre-2007 Korean DWG to `ANSI_1252`).
     - AC1015 round-trip drops 5 R2004+ objects (`MultiLeaderStyle` 2→0, `TableStyle` 1→0, `Dictionary` −2 — R2000 predates AC1018 styles, `dwg_writer.rs:1355-1364`).
2. **Diff & Lint Traps Caught by Fable**:
   - `krilla` PDF surface is **y-down** (`src/pdf.rs:782`); `N = max(1, ceil(L / C))` strictly enforces `h <= C / 4`; offset tag above **top** scallops (`area.min_y - (C/4 + 2*k)`).
   - `tests/m2_pdf.rs:475,479-513` currently asserts dashed-box callouts (`d` count 2, dashed points ≥ 8) → update to solid cloud assertions (`d` count 1, `c` coords inside border).
   - `web/wasm-worker.js:9` `FONT_KINDS` already includes `"report_docx"` → MUST add `"diff_docx"`.
   - `src/lint.rs` MUST gate ONLY at `empty-text` push using a separate `seen_empty_text: HashSet<u64>` (sharing `seen_in_blocks` broke `Ground.dwg` 641→638 / `Level_2.dwg` 552→506!).

---

## 1. Frozen Contracts

### 1.1 `cad sanitize` (`src/sanitize.rs`, `#[cfg(not(target_arch = "wasm32"))]`, CLI + MCP write tool only)
```rust
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SanitizeOptions {
    /// Delete entities (Model, Paper Space, block definitions, and INSERT attributes) on these layers,
    /// remove matching LAYER table entries, and reset header current_layer / viewport frozen handles.
    #[serde(default)]
    pub drop_layers: Vec<String>,
    /// Preserve non-Autodesk entity/object XDATA instead of scrubbing it (default false: strip 3rd-party XDATA).
    #[serde(default)]
    pub keep_third_party_xdata: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SanitizeReport {
    pub input: String,
    pub output: String,
    pub format: String, // "dwg" | "dxf_ascii" | "dxf_binary"
    pub summary_fields_cleared: usize,
    pub header_fields_cleared: usize,
    pub preview_removed: bool,
    pub file_dependencies_removed: usize,
    pub external_paths_scrubbed: usize,
    pub xrecords_scrubbed: usize, // ACAD_LAST_SAVED_VERSION_INFO, DWGPROPS
    pub xdata_records_removed: usize,
    pub entities_dropped: usize,
    pub layers_dropped: usize,
    /// Intact opaque carriers reported honestly (Unknown objects by type_name, Ole2Frame, remaining 3rd-party APPIDs).
    pub kept_opaque: BTreeMap<String, usize>,
}
```
- **Exact scrub list (v1)**:
  1. `doc.summary_info`: clear all 9 fields (`title`, `subject`, `author`, `keywords`, `comments`, `last_saved_by`, `revision_number`, `hyperlink_base`, `custom_properties`).
  2. `doc.header` (**explicit allowlist ONLY**): clear `last_saved_by`, `hyperlink_base`, `project_name`, `menu_name`, `fingerprint_guid`, `version_guid`, and zero `create_date_julian`, `update_date_julian`, `universal_create_date_julian`, `universal_update_date_julian`, `total_editing_time`, `user_elapsed_time`. **Never touch `code_page`, `dim_post`, style/UCS/layer names, or geometry variables.**
  3. `doc.preview = None`; clear `BlockRecord.preview_data` and `BlockRecord.description`.
  4. `doc.file_dependencies.clear()`.
  5. **Root dictionary metadata XRecords & Layout printer/plot settings**:
     - Remove `ACAD_LAST_SAVED_VERSION_INFO` entry from root dictionary and remove its `XRecord` from `doc.objects`.
     - Clear string & timestamp entries in `DWGPROPS` `XRecord` (AC1015 author/date carrier), preserving the initial code-1 `"DWGPROPS COOKIE"` entry.
     - On every `ObjectType::Layout`: set `plot_printer_name = "none_device"`, clear `plot_style_sheet`, scrub raw plot settings codes `2` (printer) and `7` (style sheet) in `raw_plot_settings_codes`, and call `doc.remove_object_xdata_record(layout_handle, "ACAD_PSEXT")`.
  6. **External path scrubbing** (replace full paths with basename only): `BlockRecord.xref_path`, `ImageDefinition.file_name`, `RasterImage.file_path`, `UnderlayDefinition.file_path`, `PlotSettings.printer_name` & `current_style_sheet`, `TextStyle.font_file` & `big_font_file`.
  7. **Third-party XDATA** (when `!opts.keep_third_party_xdata`):
     - `is_autodesk_app(app)`: case-insensitive prefix `"acad"` or `"ac"` OR exact match `"gradientcolor1aci"`, `"gradientcolor2aci"`, `"acauthenviron"`, `"hatchbackgroundcolor"`.
     - For objects/tables: call **`doc.remove_object_xdata_record(handle, &app)`** (`document.rs:4460`) for every non-Autodesk app; also clear `Layer.description` on every layer.
     - For entities: remove non-Autodesk `ExtendedDataRecord`s from `common.extended_data` and matching `raw_dwg_eed` entries.
  8. **`--drop-layer` (delete only, case-insensitive match)**:
     - Refuse `"0"` (`Err`), and refuse any requested layer name absent from BOTH `doc.layers` AND every entity/attribute layer name (`Err`, catches typos while still allowing deletion of undeclared ghost layers shown in the viewer!).
     - Delete matching entities in Model Space, Paper Space, and block definitions via **`CadDocument::remove_entity`** (`document.rs:3944`); remove matching `Insert.attributes`; if a `Block` or `BlockEnd` marker sits on a dropped layer, reset its layer to `"0"`; remove matching `LAYER` table entry; reset `header.current_layer_name` / `current_layer_handle` to `"0"` if matched; remove dropped layer handle from `Viewport.frozen_layers`.
  9. **Opaque reporting**: count intact `ObjectType::Unknown` by `type_name`, `EntityType::Ole2Frame`, and remaining non-Autodesk `APPID`s into `report.kept_opaque`.
  10. **Overwrite safety**: `write_sanitized(input, output, opts)` refuses `output.exists()` (covers both `input == output` and clobbering any other drawing!) and refuses extension mismatch (`.dwg` → `.dwg`, `.dxf` → `.dxf` preserving ASCII vs binary via `b"AutoCAD Binary DXF"` sniff), writes atomically via `bitefoundry_runtime`.
- **CLI (`src/main.rs`)**: `cad sanitize <file> --out <output> [--drop-layer <name>]... [--keep-xdata] [--json]`.
- **MCP (`src/mcp.rs`)**: `McpToolDef::write("cad_sanitize", ...)` with `{ file, output, drop_layers?, keep_third_party_xdata? }` (confined via `PathScope`, refuses existing `output` and extension mismatch; available on stdio and HTTP with `--mcp-allow-write`). Update `tests/m5_mcp.rs:33,125,130` `WRITE_TOOLS` (2 → 3) and `AGENTS.md`.

### 1.2 Revision Clouds (PDF + Web)
- **Shared Bézier scallop** (skip degenerate edge `L <= 1e-3`): `N = max(1, ceil(L / C))` (web also caps `min(N, 200)`), `d = L / N <= C`, bulge `h = d / 4 <= C / 4`, handle `K = 5d / 12`, unit `u = (B - A) / L`, outward unit normal `n`:
  - `P1 = P0 + K * (0.6 * u + 0.8 * n)`
  - `P2 = P3 - K * (0.6 * u - 0.8 * n)`
- **PDF (`src/pdf.rs:952` `draw_callout`)**:
  - `C = 8.0 * k` pt, inset clamp bounds by `C / 4` so outward scallops stay strictly inside `callout_bounds`.
  - Corner order `[(min_x, min_y), (max_x, min_y), (max_x, max_y), (min_x, max_y)]` with `n = (dy/L, -dx/L)` (verified outward on all 4 edges in `krilla`'s y-down surface).
  - Solid `0.8 * k` pt stroke; tag placed at `area.min_y - (C / 4.0 + 2.0 * k)` above the **top** scallops.
  - Update `tests/m2_pdf.rs:475,479-513` (`d` operator count 2 → 1, assert `c` Bezier control/end coordinates lie inside page border).
- **Web (`web/geom2d.js`, `web/app.js:473`, `web/styles.css:1003`)**:
  - Export pure `cloudPath(corners, chord = 12)` in `web/geom2d.js` computing outward normal via centroid dot-product test (`N_MAX = 200`/edge, works at any camera rotation in y-down CSS px).
  - Render `<path class="cluster" d="...">` for the **selected cluster** in `paintOverlay`; solid stroke in `.cluster` CSS; unit-tested in `web/geom2d.test.mjs`.

### 1.3 Bilingual Design Revision Summary DOCX (`diff_docx`)
- Reuse existing **`&ReportOptions`** (`src/report.rs:148-155`) and **`DocxBuilder`** (`src/report.rs:522-650`) inside `src/report.rs` — zero new crates, zero new options structs!
- Functions (no unused `takeoff` param — `delta: &TakeoffDiff` carries all old/new/delta block & layer quantities!):
  - `pub fn diff_docx_bytes(report: &DiffReport, delta: &TakeoffDiff, opts: &ReportOptions) -> Result<Vec<u8>>`
  - `#[cfg(not(target_arch = "wasm32"))] pub fn write_diff_docx(report: &DiffReport, delta: &TakeoffDiff, opts: &ReportOptions, dst: &Path) -> Result<()>`
- Content (EN/KO via `ReportLang`): Title + metadata (`old → new`, unit, tol, and `opts.timestamp_utc` when `Some`, omitted when `None`) → Summary counts & quantity deltas table → Overview PNG (`render_diff_png` 1440×900 Light) → Change Areas table (`clusters`) → Text & Dimension Changes table (`text_changes`) → Non-zero Block & Layer Quantity Delta tables (`delta` in `Unit::Meters`, matching `DiffXlsx` at `src/workspace.rs:471-476`).
- Wiring: `ExportKind::DiffDocx` (`"diff_docx"` in `src/workspace.rs` & `src/mcp.rs`), `cad diff --docx <out.docx>` in `src/main.rs`, `<button data-kind="diff_docx">` in `web/index.html`, `EXPORTS.diff_docx = "-diff.docx"` in `web/app.js`, AND add `"diff_docx"` to `FONT_KINDS` in **`web/wasm-worker.js:9`**!

### 1.4 Web Diff Status Filter (Client-Side CADV Only)
- Add `diffStatuses: new Set(["added", "removed", "modified", "layer_changed"])` on `createTabState` (`web/app.js`).
- Make `#diff-counts` status pills in `renderDiffBar` toggle buttons (`aria-pressed`) — toggling redraws from existing `lastCadv` without any server/WASM re-fetch.
- In `web/cadv.js` `drawCadv(..., diffFilter)`: skip hidden `style.diffState` (`1=added, 2=removed, 3=modified, 4=layer_changed`; keep `0=unchanged` always visible) in fills, texts, AND segments — **always advancing `segAt` past hidden style runs** (`while (segAt < ids.length && ids[segAt + 4] === id) segAt += 5`).
- Filter `#overlay` text-change pins and `#change-list` / `#zone-list` in `paintOverlay` & `renderCompare`:
  - `TextChange` status rule: `c.old_text === null ? "added" : c.new_text === null ? "removed" : "modified"`.
  - Cluster visibility rule: visible iff the sum of counts across active `diffStatuses` is `> 0`.
  - Preserve each row's original `data-change` index `i` and match active-row highlight (`web/app.js:1824-1825`) by `Number(btn.dataset.change) === tab.selectedChangeIdx` (not DOM index!).

### 1.5 Two Micro-Polishes
1. **`src/lint.rs`**: add `seen_empty_text: HashSet<u64>` (separate from `seen_in_blocks`) and gate ONLY at the `empty-text` push inside `check_text` (`!is_attrib && (path.is_empty() || seen_empty_text.insert(leaf.entity.handle))`). Keeps `Ground.dwg` (`641`) & `Level_2.dwg` (`552`) unchanged; updates `tests/v08_lint.rs::each_rule_fires_on_what_it_names_and_on_nothing_else` (drops the 2 duplicate block rows at `:194-198`, updates summary `(0, 4, 5, 9)` → `(0, 4, 3, 7)` and `:202` `layouts[6..]` → `layouts[4..]`).
2. **`web/app.js:3046-3048`**: move `tab.agentFocus = ...` 2 lines up before `if (layout !== tab.layout) setLayout(...) else flyTo(...)` (order cleanup; no extra `requestPaint()` needed).

---

## 2. File Ownership for Parallel Execution

- **Wave 0 (Coordinator — shared with Track 2)**: adds `#[cfg(not(target_arch = "wasm32"))] pub mod sanitize;` and `pub mod tables;` in `src/lib.rs` with empty stubs.
- **Wave 1 (`W1-Sanitize` & `W1-Diff` — 100% disjoint from each other and from `W1-Release` & `W1-Tables`)**:
  - **`W1-Sanitize`**: owns `src/sanitize.rs`, `tests/v10_sanitize.rs` (constructing CP949 & UTF-8 Korean test DXFs inline in test bytes like `tests/m1_loader_corpus.rs:341-349`, zero reliance on gitignored `fixtures/synth/*`!).
  - **`W1-Diff`**: owns `src/pdf.rs`, `src/report.rs`, `src/lint.rs`, `tests/m2_pdf.rs`, `tests/v08_lint.rs`, `tests/v10_diff.rs`.
- **Wave 2 (`W2-CoreWire` & `W2-Web` — single shared Wave 2 workers across Tracks 1, 2, 4)**:
  - `W2-CoreWire`: `src/main.rs`, `src/mcp.rs`, `src/workspace.rs`, `tests/m5_mcp.rs` (`WRITE_TOOLS` 2 → 3), `crates/cad-wasm/tests/contract.rs`, `AGENTS.md`, `README.md`.
  - `W2-Web`: `web/geom2d.js`, `web/geom2d.test.mjs`, `web/cadv.js`, `web/cadv.test.mjs`, `web/wasm-worker.js` (`FONT_KINDS`), `web/index.html`, `web/styles.css`, `web/app.js`, `web/i18n.js`.

---

## 3. Added Guards (Anti-Defensive-Build Audit)

| Guard | What the user does, in ordinary use, that reaches it | User sees |
|---|---|---|
| Refuse existing `output` and extension mismatch on `cad sanitize` (CLI & MCP) | Runs `cad sanitize plan.dwg --out existing.dwg` or `.dwg` → `.dxf` | Clear error; neither the input nor any sibling drawing can be overwritten |
| Explicit header allowlist + keep Autodesk functional XDATA + preserve `Unknown` objects | Sanitizes Korean DWG or AC1015/AC1032 drawing | Korean encoding, gradient hatches, dimensions/MTEXT, and custom `DATATABLE` objects stay valid |
| Refuse `--drop-layer 0` and nonexistent `--drop-layer` names | Passes `"0"` or mistypes a layer name | Clear error instead of corrupting layer 0 or silently exiting 0 on a typo |
| Scrub `ACAD_LAST_SAVED_VERSION_INFO`, `DWGPROPS`, `Layout` printer/style/codes, `ACAD_PSEXT` | Sanitizes real DWG/DXF before external distribution | Reloaded file has 0 leaked user paths, usernames, or printer names |
| `ceil(L / C)` + `C / 4` bounds inset + skip `L <= 1e-3` on revision clouds | Diffs tiny or edge-hugging cluster in PDF/Web | Clouds stay strictly inside drawing border without zero-length division |
| `diff_docx` in `web/wasm-worker.js` `FONT_KINDS` | Downloads Diff DOCX in browser WASM mode | Overview PNG renders Korean/registered text cleanly |
| Separate `seen_empty_text` set in `src/lint.rs` | Lints real DWG with repeated blocks | Empty text inside a block reports once without changing `duplicate-geometry` counts |

---

## 4. Left Out, and the Result

- **WASM `cad sanitize`**: omitted in v1 to avoid pulling ~43k lines of `acadrust` encoders into `cad_wasm_bg.wasm`; available via CLI and MCP.
- **Scrubbing visible drawing text / arbitrary `Dictionary` / `Field` / `GeoData` rewrites**: omitted in v1 so drawing content is never damaged; intact opaque carriers (`Unknown`, `Ole2Frame`, third-party `APPID`) are reported in `SanitizeReport.kept_opaque`.
- **Drop-layer residual structures**: a block definition previously referenced by a dropped `INSERT` remains in `block_records` (unplaced), and an extension dictionary on a deleted entity may remain orphaned; neither renders or exposes the dropped layer name.
- **Server-side Diff status filter, pick filtering, and cluster-stepper index remapping**: omitted; client-side CADV toggle filters canvas, pins, and comparison lists instantly with zero Rust/WASM API churn.
- **Row caps / By-Layer extra section / cloud overlay inside `diff_docx` PNG**: omitted to keep `diff_docx` concise.

---

## 5. Acceptance Criteria & Verification

1. **`cad sanitize` (`tests/v10_sanitize.rs`)**:
   - Round-trips `Ground.dwg`, `Level_2.dwg`, `sample_AC1015.dwg`–`sample_AC1032.dwg`, `sample_AC1032_ascii.dxf`, `sample_AC1032_binary.dxf`, `demo-multi-sheet.dxf`, `demo-office-rev2.dxf`, `sample-bridge-pier.dxf`, plus inline-constructed CP949 & UTF-8 Korean DXF bytes (zero reliance on gitignored `fixtures/synth/*`!): asserts entity equality, object-type histogram (verifying AC1015 R2000 behavior + AC1015 gradient hatch count preserved!), and 100% exact decoded text preservation via `cad::load` (avoiding raw `MText.value` `\n` → `\P` normalization noise).
   - Verifies on reload that `Ground.dwg`, `Level_2.dwg`, and `sample_AC1015..AC1032` contain **0** `last_saved_by`, **0** leaked `C:\Users\alber\...` paths, **0** printer names (`MON-MUR-09-PRINT`, `HP OfficeJet`), **0** `DWGPROPS` author/date, empty `Layer.description` on all layers, no PNG/BMP preview, `UnderlayDefinition`/`ImageDefinition` basenames only, and `Unknown` objects reported in `kept_opaque`.
   - Verifies `--drop-layer A-ANNO`, `--drop-layer A-TITLE`, and `--drop-layer A-DIM` (24/28 entities inside block definitions!) on `demo-office-rev2.dxf` delete all matching entities/block entities/`INSERT` attributes/`LAYER` entry and reset header `current_layer` with 0 surviving references on reload; verifies `--drop-layer 0`, nonexistent layer name, and existing `output` path are rejected.
2. **Revision Clouds & `diff_docx` (`tests/v10_diff.rs`, `tests/m2_pdf.rs`, `web/geom2d.test.mjs`)**:
   - `tests/m2_pdf.rs` updated and passing (`d` operator count 1, `c` cloud coordinates strictly inside page border).
   - `diff_docx_bytes` (EN & KO) opens cleanly via `bitefoundry_docx::DocxDocument::from_bytes` (or temp file `open`), containing overview PNG, summary/cluster/text/takeoff tables, and localized headings.
   - `web/geom2d.test.mjs` verifies `cloudPath` outward normals, closed paths, zero-size & huge-box bounds (`N <= 200`), and rotation invariance.
3. **Web Diff Status Filter & Micro-Polishes (`web/cadv.test.mjs`, `tests/v08_lint.rs`, Aside QA)**:
   - `web/cadv.test.mjs` verifies `drawCadv` skips hidden `diffState` fills/segments/texts while accurately advancing `segAt`.
   - `tests/v08_lint.rs` passes with `Ground.dwg` `641`, `Level_2.dwg` `552`, and `each_rule_fires_on_what_it_names_and_on_nothing_else` `(0, 4, 3, 7)` (`layouts[4..]`).
   - Local Aside browser QA on `demo-office-rev1` vs `demo-office-rev2`: selecting a cluster draws revision cloud on canvas, toggling Added/Removed/Modified chips filters canvas/pins/list with accurate `data-change` highlight, `diff_docx` downloads valid `.docx` with Korean PNG text, `consoleErrors: []`.

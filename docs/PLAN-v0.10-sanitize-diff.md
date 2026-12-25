# Plan — BiteFoundry CAD v0.10 Track 4 (`cad sanitize`, Revision Clouds + `diff_docx` + Web Diff Filter, & 2 Micro-Polishes)

> **Goal:** Ship a real-world DWG/DXF privacy sanitizer (`cad sanitize` CLI + MCP), upgrade Diff outputs with CAD-standard revision clouds (PDF + Web), bilingual Design Revision Summary DOCX (`diff_docx`), and client-side Web Diff status filtering, plus fix the two small v0.8/v0.9 rough edges — with zero new Cargo crates and verified round-trip safety.
> **Size:** Core about **460 lines** (`src/sanitize.rs` ~220 lines, `src/pdf.rs` + `src/report.rs` `diff_docx` ~160 lines, Web cloud + Diff filter + 2 micro-polishes ~80 lines; stop line `3 × N = 1,380 lines`, tests excluded).
> **Don't:** No WASM binding for `cad sanitize` in v1 (keeps 42,892 lines of `acadrust` writer code dead-code stripped from `cad_wasm_bg.wasm`); no wiping of `HeaderVariables.code_page` or functional `ACAD*`/`Ac*` entity XDATA or `Unknown` object raw blobs (all proven to break DWG encoding/features!); no scrubbing of drawing text content or exhaustive `Dictionary`/`XRecord`/`Field`/`GeoData` rewrites in v1 (report kept opaque records in `SanitizeReport` instead); no `--drop-layer` remap-to-0 mode (delete only); no new `DiffReportOptions` struct (reuse `&ReportOptions`); no server-side Diff filter or WASM signature changes (client-side CADV `diffState` filter only); no `suspicious-text` dedup or `seen_in_blocks` sharing across geometry and text in `src/lint.rs` (gate ONLY at `empty-text` push!).
> **Done when:** All acceptance criteria in Section 5 hold: `cad sanitize` scrubs all targeted metadata/paths/3rd-party XDATA/dropped layers while round-tripping all DWG/DXF corpus files (including AC1015 object-count audit and Korean CP949/UTF-8 preservation) without overwriting inputs; PDF & Web Diff draw outward scalloped revision clouds; `diff_docx` produces bilingual A4 DOCX (with `diff_docx` registered in `web/wasm-worker.js` `FONT_KINDS`); Web Diff status chips toggle canvas/pins/list cleanly; `empty-text` dedup preserves exact `Ground.dwg` (`641`) & `Level_2.dwg` (`552`) duplicate counts; all workspace, wasm32, JS, and local Aside QA gates pass.
> **Objections:** One section per worker report with `file:line` evidence.

---

## 0. Search-First & Empirical Grounding (Audited by Pi + Fable 5.2)

1. **`acadrust 0.6.9` Writers Verified Directly on 15 Corpus Drawings**:
   - `DwgWriter::write_to_vec` / `DxfWriter::{new,new_binary}::write_to_vec` are already in our dependency tree (`Cargo.toml:29`).
   - Reading DWG with `DwgReadOptions::default().without_roundtrip_data()` is **confirmed safe** (`dwg_document_builder.rs:3481,4260`; Arch/Unknown entities keep their separate `raw_dwg_data`).
   - **Critical traps proved by Fable's scratchpad probes and resolved in this plan**:
     - `doc.object_xdata.clear()` leaks 100% of object XDATA because `acadrust` writes `pub(crate)` `eed_by_handle` first (`object_writer/common.rs:872-874`) → MUST call **`doc.remove_object_xdata_record(handle, app)`** (`document.rs:4460`) + clear `Layer.description`!
     - Clearing `Unknown` object raw bytes causes a hard `NotImplemented` write error on AC1015 `DATATABLE` → leave `Unknown` objects intact and report `(type_name, count)` in `SanitizeReport`.
     - Emptying `HeaderVariables.code_page` corrupts pre-2007 Korean DWG to `ANSI_1252` → use an **explicit scrub list** (never touch `code_page`, `dim_post`, style/linetype/layer/UCS names, `current_annotation_scale`).
     - Entity XDATA carries functional AutoCAD data (`ACAD`, `GradientColor1ACI`, `AcadAnnotative`, `ACAD_MLEADERVER`) → scrub **third-party app XDATA only** (preserving `ACAD*`/`Ac*` apps unless explicit future opt-in).
     - **AC1015 round-trip investigation**: Fable observed AC1015 objects 507→502 (`MultiLeaderStyle` 2→0, `TableStyle` 1→0, `Dictionary` −2 — AC1015/R2000 predates AC1018 MultiLeaderStyle/TableStyle, see `dwg_writer.rs:1355-1364`!). `tests/v10_sanitize.rs` must check entity equality + object-type histograms and explicitly document/assert AC1015's expected R2000 version behavior!
2. **Diff & Lint Traps Caught by Fable**:
   - `krilla` PDF surface is **y-down** (`src/pdf.rs:782`); use `N = max(1, ceil(L / C))` so scallop sagitta `h <= C / 4` is strictly guaranteed, and offset tag upward (`area.min_y - (C/4 + 2*k)`) above the **top** scallops.
   - `web/wasm-worker.js:9` `FONT_KINDS` already includes `"report_docx"` → **MUST add `"diff_docx"`** so browser overview PNG renders Korean/registered text!
   - `src/lint.rs` MUST NOT share `seen_in_blocks` before `check_text` (that inserted LINE/ARC handles on first placement and broke `Ground.dwg` 641→638 / `Level_2.dwg` 552→506!) — gate ONLY at the `empty-text` push inside `check_text`!

---

## 1. Frozen Contracts

### 1.1 `cad sanitize` (`src/sanitize.rs`, CLI + MCP write tool only)
```rust
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SanitizeOptions {
    /// Remove entities (Model, Paper Space, block definitions, and INSERT attributes) on these layers,
    /// remove matching LAYER table entries, and reset header current_layer / viewport frozen handles.
    #[serde(default)]
    pub drop_layers: Vec<String>,
    /// Also scrub non-Autodesk (`!ACAD*` && `!Ac*`) entity/object XDATA records (default true).
    #[serde(default = "default_true")]
    pub strip_third_party_xdata: bool,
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
    pub external_paths_scrubbed: usize, // xref_path, ImageDef, RasterImage, UnderlayDef, PlotSettings, TextStyle font paths
    pub xdata_records_removed: usize,
    pub entities_dropped: usize,
    pub layers_dropped: usize,
    /// Unmodified opaque carriers left intact so the file remains valid (e.g., Unknown objects, Ole2Frame, non-empty APPIDs).
    pub kept_opaque: BTreeMap<String, usize>,
}
```
- **Exact scrub list (v1 — crisp, zero corruption)**:
  1. `doc.summary_info`: clear all 9 fields (`title`, `subject`, `author`, `keywords`, `comments`, `last_saved_by`, `revision_number`, `hyperlink_base`, `custom_properties`).
  2. `doc.header` (**explicit allowlist ONLY**): clear `last_saved_by`, `hyperlink_base`, `project_name`, `fingerprint_guid`, `version_guid`, and zero `create_date_julian`, `update_date_julian`, `universal_create_date_julian`, `universal_update_date_julian`, `total_editing_time`, `user_elapsed_time`. **Never touch `code_page`, `dim_post`, style/UCS/layer names, or geometry variables.**
  3. `doc.preview = None`; clear `BlockRecord.preview_data` and `BlockRecord.description`.
  4. `doc.file_dependencies.clear()`.
  5. **External path scrubbing** (replace full paths with basename only so references stay non-empty/valid without leaking `C:\Users\...\ClientX\`): `BlockRecord.xref_path`, `ImageDefinition.file_name`, `RasterImage.file_path`, `UnderlayDefinition.file_path`, `PlotSettings.printer_name` & `current_style_sheet`, `TextStyle.font_file` & `big_font_file`.
  6. **Third-party XDATA** (when `strip_third_party_xdata` is true):
     - For objects/tables: collect `(handle, app_name)` from `doc.object_xdata` where `!is_autodesk_app(app_name)` (`!app.starts_with("ACAD") && !app.starts_with("Ac")`) and call **`doc.remove_object_xdata_record(handle, &app)`** (`document.rs:4460`); also clear `Layer.description` (which the writer otherwise re-emits as `AcAecLayerStandard`).
     - For entities: remove non-Autodesk `ExtendedDataRecord`s from `common.extended_data` (clearing `raw_dwg_eed` entries for removed apps).
  7. **`--drop-layer` (delete only, case-insensitive match, refusing `"0"`):**
     - Delete matching entities in Model Space, Paper Space, and block definitions; delete matching `Insert.attributes`; remove matching `LAYER` table entry; reset `header.current_layer_name` / `current_layer_handle` to `"0"` if matched; remove dropped layer handle from `Viewport.frozen_layers`.
  8. **Opaque reporting**: count intact `ObjectType::Unknown` by `type_name`, `EntityType::Ole2Frame`, and remaining third-party `APPID`s into `report.kept_opaque`.
  9. **Safety invariant**: `write_sanitized(input, output, opts)` refuses `canonical(input) == canonical(output)` and refuses extension mismatch (`.dwg` → `.dwg`, `.dxf` → `.dxf` preserving ASCII vs binary via `b"AutoCAD Binary DXF"` sniff), writes atomically.
- **CLI (`src/main.rs`)**: `cad sanitize <file> --out <output> [--drop-layer <name>]... [--keep-xdata] [--json]`.
- **MCP (`src/mcp.rs`)**: `McpToolDef::write("cad_sanitize", ...)` with `{ file, output, drop_layers?, strip_third_party_xdata? }` (confined via `PathScope`, refuses `file == output` and extension mismatch; available on stdio and HTTP with `--mcp-allow-write`).

### 1.2 Revision Clouds (PDF + Web)
- **Shared closed-form Bézier scallop**:
  - Per edge `A → B` of length `L` (skip if `L <= 1e-3`): `N = max(1, ceil(L / C))` (web also caps `min(N, 200)`), `d = L / N <= C`, bulge `h = d / 4 <= C / 4`, handle `K = 5d / 12`, unit `u = (B - A) / L`, outward unit normal `n`:
    - `P1 = P0 + K * (0.6 * u + 0.8 * n)`
    - `P2 = P3 - K * (0.6 * u - 0.8 * n)`
- **PDF (`src/pdf.rs:952` `draw_callout`)**:
  - `C = 8.0 * k` pt, inset clamp bounds by `C / 4` so outward scallops stay strictly inside `callout_bounds`.
  - Corner order `[(min_x, min_y), (max_x, min_y), (max_x, max_y), (min_x, max_y)]` with `n = (dy/L, -dx/L)` (verified outward on all 4 edges in `krilla`'s y-down page coordinates).
  - Solid `0.8 * k` pt stroke; tag positioned at `area.min_y - (C / 4.0 + 2.0 * k)` above the top scallops.
- **Web (`web/geom2d.js`, `web/app.js:473`, `web/styles.css:1003`)**:
  - Export pure `cloudPath(corners, chord = 12)` in `web/geom2d.js` computing outward normal via centroid dot-product test (works at any camera rotation in y-down CSS px, capped at `N_MAX = 200`/edge).
  - Render `<path class="cluster" d="...">` in `paintOverlay`; solid stroke in `.cluster` CSS; unit-tested in `web/geom2d.test.mjs`.

### 1.3 Bilingual Design Revision Summary DOCX (`diff_docx`)
- Reuse existing **`&ReportOptions`** (`src/report.rs:148-155`) and **`DocxBuilder`** (`src/report.rs:522-650`) inside `src/report.rs` — zero new crates, zero new options structs!
- Functions:
  - `pub fn diff_docx_bytes(report: &DiffReport, takeoff: &TakeoffReport, delta: &TakeoffDiff, opts: &ReportOptions) -> Result<Vec<u8>>`
  - `#[cfg(not(target_arch = "wasm32"))] pub fn write_diff_docx(..., dst: &Path) -> Result<()>`
- Content (EN/KO via `ReportLang`): Title + metadata (`old → new`, unit, tol, timestamp) → Summary counts & quantity deltas table → Overview PNG (`render_diff_png` at 1440×900 Light) → Change Areas table (`clusters`) → Text & Dimension Changes table (`text_changes`) → Block & Layer Quantity Delta tables (non-zero rows, matching `DiffXlsx` `Unit::Meters` convention in `src/workspace.rs:471-476`).
- Wiring: `ExportKind::DiffDocx` (`"diff_docx"` in `src/workspace.rs` & `src/mcp.rs`), `cad diff --docx <out.docx>` in `src/main.rs`, `<button data-kind="diff_docx">` in `web/index.html`, `EXPORTS.diff_docx = "-diff.docx"` in `web/app.js`, AND add `"diff_docx"` to `FONT_KINDS` in **`web/wasm-worker.js:9`**!

### 1.4 Web Diff Status Filter (Client-Side CADV Only)
- Add `diffStatuses: new Set(["added", "removed", "modified", "layer_changed"])` on `createTabState` (`web/app.js`).
- Make `#diff-counts` status pills in `renderDiffBar` toggle buttons (`aria-pressed`) — toggling redraws from existing `lastCadv` without any server/WASM re-fetch!
- In `web/cadv.js` `drawCadv(..., diffFilter)`: skip hidden `style.diffState` (`1=added, 2=removed, 3=modified, 4=layer_changed`; keep `0=unchanged` always visible) in fills, texts, AND segments — **always advancing `segAt` past hidden style runs** (`while (segAt < ids.length && ids[segAt + 4] === id) segAt += 5`).
- Filter `#overlay` text-change pins and `#change-list` / `#zone-list` in `paintOverlay` & `renderCompare` to match active status chips.

### 1.5 Two Micro-Polishes
1. **`src/lint.rs`**: add `seen_empty_text: HashSet<u64>` (separate from `seen_in_blocks`!) and gate ONLY inside `check_text` at the `empty-text` push site when `!leaf.key.instance_path.is_empty()` (`!is_attrib && (path.is_empty() || seen_empty_text.insert(leaf.entity.handle))`). Preserves `Ground.dwg` (`641`) and `Level_2.dwg` (`552`) duplicate counts untouched; updates `tests/v08_lint.rs::each_rule_fires_on_what_it_names_and_on_nothing_else` from `(0, 4, 5, 9)` → `(0, 4, 3, 7)` (`layouts[4..]`).
2. **`web/app.js:3046-3048`**: move `tab.agentFocus = ...` 2 lines up before `if (layout !== tab.layout) setLayout(...) else flyTo(...)` for clean ordering (no extra `requestPaint()` needed).

---

## 2. File Ownership for Parallel Execution

- **Wave 1 (`W1-Sanitize` & `W1-Diff` — 100% disjoint from each other and from `W1-Release` & `W1-Tables`!)**:
  - **`W1-Sanitize`**: creates `src/sanitize.rs`, `tests/v10_sanitize.rs` (testing round-trip on DWG/DXF corpus + entity/object checks + metadata/XDATA/path/`--drop-layer` scrub + Korean CP949/UTF-8 preservation).
  - **`W1-Diff`**: edits `src/pdf.rs` (revision cloud), `src/report.rs` (`diff_docx_bytes` / `write_diff_docx`), `src/lint.rs` + `tests/v08_lint.rs` (`empty-text` dedup), creates `tests/v10_diff.rs`.
- **Wave 2 (`W2-CoreWire` + `W2-Web`)**:
  - `W2-CoreWire`: wires `src/lib.rs`, `src/main.rs` (`cad sanitize`, `cad diff --docx`), `src/mcp.rs` (`cad_sanitize`, `diff_docx`), `src/workspace.rs` (`ExportKind::DiffDocx`), `crates/cad-wasm/tests/contract.rs`.
  - `W2-Web`: edits `web/geom2d.js`, `web/geom2d.test.mjs`, `web/cadv.js`, `web/cadv.test.mjs`, `web/wasm-worker.js` (`FONT_KINDS`), `web/index.html`, `web/styles.css`, `web/app.js`, `web/i18n.js`.

---

## 3. Added Guards (Anti-Defensive-Build Audit)

| Guard | What the user does, in ordinary use, that reaches it | User sees |
|---|---|---|
| Refuse `input == output` and extension change on `cad sanitize` | Runs `cad sanitize plan.dwg --out plan.dwg` or `.dwg` → `.dxf` | Clear error; original drawing is never overwritten or silently format-converted |
| Explicit header scrub allowlist + keep `ACAD*`/`Ac*` XDATA + preserve `Unknown` objects | Sanitizes real Korean DWG or AC1015/AC1032 drawing | Korean encoding, dimensions/MTEXT features, and custom `DATATABLE` objects stay valid and readable |
| Refuse `--drop-layer 0` | Passes `--drop-layer 0` | Clear error instead of breaking AutoCAD's required layer 0 |
| `ceil(L / C)` + `C / 4` bounds inset + skip `L <= 1e-3` on revision clouds | Diffs tiny or edge-hugging cluster in PDF/Web | Clouds never clip outside drawing border or divide by zero |
| `diff_docx` in `web/wasm-worker.js` `FONT_KINDS` | Downloads Diff DOCX in browser WASM mode | Overview PNG renders Korean/registered text cleanly |
| Separate `seen_empty_text` set in `src/lint.rs` | Lints real DWG with repeated blocks | Empty text inside a block reports once without disturbing `duplicate-geometry` counts |

---

## 4. Left Out, and the Result

- **WASM `cad sanitize`**: omitted in v1 to avoid pulling ~43k lines of `acadrust` encoders into `cad_wasm_bg.wasm`; available via CLI and MCP.
- **Scrubbing visible drawing text / `Dictionary` / `XRecord` / `Field` rewrites in `cad sanitize`**: omitted in v1 so drawing content is never damaged; opaque carriers (`Unknown`, `Ole2Frame`, third-party `APPID`) are listed in `SanitizeReport.kept_opaque`.
- **Server-side Diff status filter, pick filtering, and cluster-stepper index remapping**: omitted; client-side CADV status toggle filters canvas, pins, and comparison lists instantly with zero Rust/WASM API churn.
- **Row caps / By-Layer extra section / cloud overlay inside `diff_docx` PNG**: omitted to keep `diff_docx` concise and proportionate.

---

## 5. Acceptance Criteria & Verification

1. **`cad sanitize` (`tests/v10_sanitize.rs`)**:
   - Round-trips `Ground.dwg`, `Level_2.dwg`, `sample_AC1015.dwg`–`sample_AC1032.dwg`, `sample_AC1032_ascii.dxf`, `sample_AC1032_binary.dxf`, `korean_cp949.dxf`, `korean_utf8.dxf`, `demo-multi-sheet.dxf`, `demo-office-rev2.dxf`, `sample-bridge-pier.dxf` through `sanitize_bytes` → `acadrust` reload + `cad::load`: verifies entity equality, object-type histogram (explicitly checking AC1015 R2000 behavior), and 100% exact Korean text preservation.
   - Verifies `Ground.dwg` scrubs `last_saved_by`, GUIDs, PNG preview, and third-party `object_xdata` (`remove_object_xdata_record`) + `Layer.description` (confirming 0 `RAK` / `AcAecLayerStandard` leaked on reload!), while `sample_AC1032.dwg` scrubs `UnderlayDefinition`/`ImageDefinition` directory prefixes and preserves `Unknown` objects in `kept_opaque`.
   - Verifies `--drop-layer A-ANNO` and `--drop-layer A-TITLE` on `demo-office-rev2.dxf` delete all entities + `INSERT` attributes + `LAYER` entry and reset header `current_layer`, with 0 surviving references on reload; verifies `--drop-layer 0` and `input == output` are rejected.
2. **Revision Clouds & `diff_docx` (`tests/v10_diff.rs`, `web/geom2d.test.mjs`)**:
   - `diff_pdf_bytes` on `demo-office-rev1` vs `demo-office-rev2` emits valid PDF with cubic Bézier cloud paths clamped inside bounds.
   - `diff_docx_bytes` (EN & KO) opens cleanly via `bitefoundry_docx::DocxDocument::open`, containing overview PNG, summary/cluster/text/takeoff tables, and matching localized headings.
   - `web/geom2d.test.mjs` verifies `cloudPath` outward normals, closed paths, zero-size & huge-box bounds (`N <= 200`), and rotation invariance.
3. **Web Diff Status Filter & Micro-Polishes (`web/cadv.test.mjs`, `tests/v08_lint.rs`, Aside QA)**:
   - `web/cadv.test.mjs` verifies `drawCadv` skips hidden `diffState` fills/segments/texts while accurately advancing `segAt`.
   - `tests/v08_lint.rs` passes with `Ground.dwg` `641`, `Level_2.dwg` `552`, and `each_rule_fires_on_what_it_names_and_on_nothing_else` `(0, 4, 3, 7)`.
   - Local Aside browser QA on `demo-office-rev1` vs `demo-office-rev2`: revision clouds render on canvas, toggling Added/Removed/Modified chips filters canvas/pins/list cleanly, `diff_docx` downloads valid `.docx` with Korean PNG text, `consoleErrors: []`.

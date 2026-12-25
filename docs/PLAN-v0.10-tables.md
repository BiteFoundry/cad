# Plan — BiteFoundry CAD v0.10 Track 2 (`cad tables`: Native `ACAD_TABLE` + Fake CAD Schedules → Excel)

> **Goal:** Extract both native `ACAD_TABLE` entities and hand-drawn Korean/engineering fake CAD schedules (`LINE`/`LWPOLYLINE` + `TEXT`/`MTEXT`/`ATTRIB` grids) into structured row/column/merge data and styled multi-sheet `.xlsx` workbooks across CLI, MCP, HTTP, WASM, and Web UI — with zero new Cargo crates and zero false positives across the 29-drawing corpus.
> **Size:** Core about **420 lines** (`src/tables.rs` algorithm + XLSX writer ~350 lines, `src/load.rs`/`src/model.rs` native table capture ~70 lines; stop line `3 × N = 1,260 lines`, tests and wiring excluded).
> **Don't:** No 8th topbar workflow button (1280px `#side-tabs` is already 459px leaving only 165px for `#tabs`; place inside `#side-attrs` matching `Detected Sheets`); no narrow-sidebar HTML preview table or `#table-select` dropdown (jump list + `Tables Excel` button only); no redundant `/api/tables` HTTP route or WASM `tables_json` binding (`info["tables"]` summary is enough, matching `info["sheets"]`); no 14-column `Tables` index sheet or numeric-cell type guessing in `.xlsx` (one sheet per table, all values exact text strings); no `full-span ≥ 80%` gate or `th/row` bounds (proven to reject real Korean 배근표/재료마감표/기둥일람표); no `MAX_GRID`/`S > 250,000`/text-height CV/`--layout`/`--include-frames` bloat; no numeric `CellValue::numeric_value` reads (always `CellValue::display()` + `parse_mtext`).
> **Done when:** All acceptance criteria in Section 5 hold: native `ACAD_TABLE`s in `sample_AC1032_ascii.dxf`/`sample_AC1032.dwg`/`sample_AC1015_ascii.dxf` extract exact rows/cols/merges/decoded text; synthetic Korean schedule fixture `fixtures/local/demo-schedule-table.dxf` (double border, merged title + merged left category column, remarks row, overshoot line, nested window elevation, off-layer line) extracts every real schedule cleanly with 0 false positives; all floorplan/pier/multi-sheet/vector/100k fixtures (`Ground.dwg`, `Level_2.dwg`, `sample-bridge-pier.dxf`, `demo-multi-sheet.dxf`, `demo-office-rev2.dxf`, `3_us_main.dxf`, `bench_100k.dxf`) return 0 tables; generated `.xlsx` reopens cleanly via `bitefoundry-xlsx` with verified merges & freeze panes; all workspace, wasm32, and JS checks pass.
> **Objections:** One section per worker report with `file:line` evidence.

---

## 0. Search-First & Empirical Corpus Grounding (Audited by Pi + Fable 5.2)

1. **Search-First Decision — Build (Composing `Drawing` + `FlatBvh` + `bitefoundry-xlsx`)**:
   - No pure-Rust crate reconstructs `LINE`/`LWPOLYLINE` + `TEXT` grids into merged-cell Excel schedules.
   - `cad` already parses DWG/DXF (`acadrust 0.6.9`), indexes geometry (`FlatBvh` — measured 155ms debug on `bench_100k.dxf`'s 95,000 axis segments!), decodes CP949/UTF-8/`%%c`/`\U+`/MTEXT, and writes `.xlsx` on both native and WASM (`bitefoundry-xlsx v0.20.3`).
2. **Real Corpus & API Traps Verified Before Writing a Line**:
   - **`src/load.rs:589-600`**: `EntityType::Table` currently flattens into a `*T` `Insert` (pinned by `tests/m1_loader_corpus.rs:238`). Keep that `Insert` untouched and capture `NativeTable` into a side `Vec` inside that same match arm!
   - **Native cell formatting**: `CellValue::display()` (`acadrust .../table.rs:595-603`) returns formatted strings (`"60"`, `"35.00%"`, `"$100.00"`, `"CELL FORMAT 1"`) instead of raw radians/numbers, but does NOT strip MTEXT formatting codes — pass through `parse_mtext(raw, true).to_plain_text()` (matching `src/load.rs:896`).
   - **Native merges**: `Table::canonical_merged_ranges()` (`table.rs:1973-2030`) already merges `merge_width`/`merge_height` anchors, but only deduplicates identical ranges — add a 1-line non-overlap filter because `bitefoundry-xlsx` fails the whole workbook on overlapping merges (`struct_edit.rs:878`).
   - **Korean schedule traps proved on synthetic schedules**:
     - Measuring outer perimeter on raw segment endpoints breaks on a single 1.5mm overshoot or leader → measure perimeter on **clustered outermost grid levels (`xl[0]`, `xl[last]`, `yl[0]`, `yl[last]`)**.
     - `full-span ≥ 80%` rejects real Korean 배근표 & 2단 헤더 재료마감표 (merged left category col ≥16% + merged title/header ≥15%) → **drop `full-span`** and check **"every missing-wall cell union group is a solid rectangle with zero stray internal wall segments"**!
     - `th/row` lower bound rejects 10-line remarks rows and column/window schedules with cross-section drawings → **drop `th/row` bounds**!
     - `sheets::is_frame_name` rejects `A1-창호일람표`, `SCHEDULE-A3`, `TABLE_TITLE` → use a narrow table-only exclusion word list (`title`, `titleblock`, `도곽`, `표제란`).
     - Nested 2×2 window elevation inside a window schedule cell passes on its own → drop any candidate whose bbox is contained inside an accepted outer table's bbox!
     - Double-border strip cleanup needs ONLY 2 conditions: outer strip width `≤ 0.75 × local_h` AND zero text inside (works even when row/col lines extend to the outer border!).
   - **`bitefoundry-xlsx v0.20.3` exact behavior verified**:
     - `XlsxEdit::Merge(MergeEdit::Merge { sheet_id, range, allow_data_loss: false })` succeeds in the same structural batch as `SheetEdit::Add` (must run BEFORE `Set` values); `Set` on a covered cell silently writes hidden data, so writer MUST skip covered cells; `validate_sheet_name` allows `\n`, so `sheet_name` MUST take only the first line and scrub ASCII control chars + `: \ / ? * [ ]` + outer `'` within 31 chars!

---

## 1. Frozen Data Model & Algorithm Contract

### 1.1 Lean Data Model (`src/tables.rs`, re-exported from `src/lib.rs`)
```rust
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TableSource {
    Native,
    Grid,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct TableMerge {
    pub top_row: usize,
    pub left_col: usize,
    pub bottom_row: usize,
    pub right_col: usize,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TableCell {
    pub row: usize,
    pub col: usize,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ExtractedTable {
    pub layout: SmolStr,
    pub source: TableSource,
    pub handle: Option<String>,
    pub bbox: Aabb,
    pub rows: usize,
    pub cols: usize,
    /// Row-major non-empty text cells (top-left anchor only for merged cells; covered cells omitted).
    pub cells: Vec<TableCell>,
    /// Disjoint, non-single 0-based inclusive merge rectangles.
    pub merges: Vec<TableMerge>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TableReport {
    pub file: String,
    pub unit: Unit,
    pub tables: Vec<ExtractedTable>,
}
```
- **Zero duplicate span metadata**: merges live ONLY in `merges: Vec<TableMerge>` (not duplicated on `TableCell`).
- **`Drawing.tables: Vec<NativeTable>`** in `src/model.rs`: stores `{ layout, handle: u64, rows, cols, cells, merges }` collected directly in `src/load.rs:589` arm (Model Space + Paper Space layouts). `extract_tables(drawing: &Drawing) -> TableReport` resolves each native table's `bbox` from its matching `Insert` entity's `entity_bboxes` (falling back to insertion point + row/col sizes if empty).

### 1.2 Hybrid Detection Algorithm (`src/tables.rs`)
1. **Tier 1 (Native `ACAD_TABLE`)**:
   - Emit every non-empty `NativeTable` (`rows > 0 && cols > 0`).
   - Each cell text joins non-empty `parse_mtext(content.value.display(), true).to_plain_text()` trimmed strings with `"\n"`.
   - Filter `canonical_merged_ranges()` to valid non-single, non-overlapping `TableMerge`s; omit covered cells from `cells`.
   - Record all Tier 1 `handle`s in `native_handles: HashSet<u64>`.
2. **Tier 2 (Geometric Fake-Schedule Detector — Model Space + each non-empty Paper Space layout)**:
   - Walk leaves with `walk_all_leaves` / `walk_layout_leaves`. Skip `!leaf.style.visible` (`src/spatial.rs:672`) and skip any leaf whose `leaf.key.instance_path` contains a handle in `native_handles` (cleanly deduplicating `*T` blocks).
   - Collect visible `EntityKind::Text` leaves (`pos = leaf.xform.apply(pos)`, `h = height * leaf.xform.det().abs().sqrt()` fallback `max_abs_row_sum().sqrt()`, trimmed non-empty `content`). If space has `< 2` visible texts, skip space.
   - Collect axis-aligned straight segments (within `0.5°`, length `>= 0.20 * space_median_text_h`) from `Line` and straight (`bulge == 0.0`) segments of `Polyline`, tagging each segment with whether ALL its owning insert blocks match the narrow title-block exclusion list (`["title", "titleblock", "도곽", "표제란"]` case-insensitive exact/word match — NOT `sheets::is_frame_name`!).
   - Build `FlatBvh` over segments expanded by `tol = 0.30 * space_median_text_h`; union touching/intersecting segments via DSU into connected components (skip components with `< 6` segments or `< 2` texts inside component bbox).
   - For each candidate component:
     1. Recompute `local_h = median(text heights in bbox)` and `local_tol = 0.30 * local_h`.
     2. Cluster H coords → `yl` (ascending) and V coords → `xl` (ascending) within `local_tol`; require `xl.len() >= 3 && yl.len() >= 3` and `(xl.len() - 1) * (yl.len() - 1) <= 20_000`.
     3. **Double-border strip cleanup (2 conditions only)**: iteratively drop outermost `xl[0]`/`xl[last]` or `yl[0]`/`yl[last]` while strip width `<= 0.75 * local_h` AND zero text anchors lie inside the strip (still keeping `>= 3` levels per axis).
     4. **Outer perimeter gate on clustered outermost levels**: measure coverage along `[xl[0], xl[last]]` at `yl[0]` & `yl[last]`, and `[yl[0], yl[last]]` at `xl[0]` & `xl[last]` → require all 4 sides `>= 0.85`.
     5. **Solid-rectangle cell union (replaces `full-span` + fixpoint loop)**:
        - For each atomic band `(r, c)`, evaluate its 4 shared edges (wall present iff coverage `>= 0.60`).
        - Union adjacent atomic cells across absent shared walls (`< 0.60`).
        - **Reject component** if any resulting union component is NOT a solid filled rectangle (`count != (r1 - r0 + 1) * (c1 - c0 + 1)`) OR has any internal present wall segment (`>= 0.60`) inside its rectangle!
        - Require `merged_cells >= 4` (keeps `demo-multi-sheet.dxf`'s 3-cell floorplan box rejected).
     6. **Text assignment & fill gate**: assign visible texts by world anchor (`pos`) into merged cells (output row 0 = highest Y band, col 0 = lowest X band); sort texts within each cell by Y descending (grouping same-line within `0.5 * local_h` sorted by X ascending, joining fragments with `" "` and lines with `"\n"`). Require `filled_cells >= 2` and `filled_cells / merged_cells >= 0.15`.
     7. **Narrow title-block exclusion**: skip candidate if all its segments originate from an insert block matching the narrow title-block list (`title`, `titleblock`, `도곽`, `표제란`).
   - **Nested-table filter**: drop any Tier 2 candidate whose bbox is strictly contained inside another accepted (Tier 1 or Tier 2) table's bbox in the same layout (prevents window elevations inside schedule cells from duplicating as sub-tables!).
   - Sort final tables by `(layout order, bbox.max_y desc, bbox.min_x asc)`.

### 1.3 Excel Writer (`tables_xlsx_bytes` / `write_tables_xlsx`)
- One sheet per extracted table (NO 14-column index sheet!).
- Sheet name derived from first non-empty cell's **first line**, scrubbed of ASCII control chars + `: \ / ? * [ ]` + outer `'`, truncated to 31 chars (fallback `Table_1`, `Table_2`, ...; unique case-insensitively via shared `pub(crate)` helper in `src/attrs.rs`).
- 3-phase `bitefoundry-xlsx` write:
  1. **Structure**: `SheetEdit::Rename` (`Sheet1`) / `SheetEdit::Add` + disjoint `XlsxEdit::Merge(MergeEdit::Merge { sheet_id, range, allow_data_loss: false })`.
  2. **Values**: `XlsxEdit::Set` (`EditValue::Text`) ONLY for non-empty cells (never writing to covered merge cells!).
  3. **Styling**: whole-table `Format` (`border_outline: Thin`, `border_inner: Thin`, `vertical: Center`, `wrap_text: true`), row 1 bold + `#DDEBF7` fill, estimated column widths (`AxisEdit::Resize`, CJK=2 / ASCII=1, clamped `8..=60`), `PaneEdit::Freeze { rows: 1, cols: 0 }`.
- `tables_xlsx_bytes(report: &TableReport) -> Result<Vec<u8>>` compiles cleanly on `wasm32`; `write_tables_xlsx` is `#[cfg(not(target_arch = "wasm32"))]`.

### 1.4 CLI, MCP, HTTP/WASM, & Web UI Surface
- **CLI (`src/main.rs`)**: `cad tables <file> [--xlsx <out.xlsx>] [--json] [--input-unit <u >]`.
- **MCP (`src/mcp.rs`)**: `McpToolDef::read_only("cad_tables", ...)` taking `{ file, input_unit?, limit?, offset? }`, returning compact `{ file, unit, total_tables, offset, has_more, tables: [{ layout, source, handle?, bbox, rows: [[string]], merges }] }` (`rows` 2D string array keeps token size small under `DEFAULT_LIMIT = 50`!), PLUS `"tables_xlsx"` in `cad_export`. Update `tests/m5_mcp.rs` `READ_TOOLS` from 10 → 11 (inserting `"cad_tables"` right after `"cad_sheets"`).
- **HTTP / WASM (`src/workspace.rs`, `crates/cad-wasm`)**:
  - `TabCore.tables: TableReport`; `info["tables"]` carries compact summaries `[{ layout, source, bbox, rows, cols, title }]` (first cell's first line).
  - `ExportKind::TablesXlsx` (`"tables_xlsx"`) → handled automatically by `/api/export?kind=tables_xlsx` and `WasmEngine::export_bytes`.
- **Web UI (`web/index.html`, `web/app.js`, `web/i18n.js`, `web/styles.css`)**:
  - Inside `#side-attrs` (above `#attr-scope`, matching `#sheets`), add compact `#tables` section (hidden when 0 tables): heading `Tables (N)` / `일람표 (N)`, clickable jump list (`#table-list` using existing `jumpItem` → `setLayout` + `flyTo`), and `#tables-export` (`Tables Excel` / `일람표 Excel`) button.
  - Add `button[data-kind="tables_xlsx"]` to `#export-menu` (disabled when 0 tables), `EXPORTS.tables_xlsx = "-tables.xlsx"`, and `TABLES` command alias.

---

## 2. File Ownership for Parallel Execution

- **Wave 1 (`W1-Tables` — disjoint from Release, Sanitize, Diff)**:
  - Creates `src/tables.rs`, `fixtures/local/demo-schedule-table.dxf`, `tests/v10_tables.rs`.
  - Note: keeps `src/tables.rs` self-contained against existing `Drawing` + a small `pub struct NativeTable` defined in `src/tables.rs`; Wave 2 wires `Drawing.tables` in `src/model.rs` + `src/load.rs:589` (and adds the `pub(crate)` sheet-name helper in `src/attrs.rs`)! Wait: even cleaner — let `W1-Tables` own `src/model.rs`, `src/load.rs`, `src/attrs.rs`? Check overlap with `W1-Release`, `W1-Sanitize`, `W1-Diff`: **NONE of the other Wave 1 workers touch `src/model.rs`, `src/load.rs`, or `src/attrs.rs`!** So `W1-Tables` can own `src/model.rs`, `src/load.rs`, `src/attrs.rs`, `src/tables.rs`, `fixtures/local/demo-schedule-table.dxf`, `tests/v10_tables.rs` cleanly and run full native + geometric tests right inside Wave 1!
- **Wave 2 (`W2-CoreWire` + `W2-Web`)**:
  - `W2-CoreWire` wires `src/lib.rs`, `src/main.rs`, `src/mcp.rs`, `src/workspace.rs`, `tests/m5_mcp.rs`, `crates/cad-wasm/tests/contract.rs`.
  - `W2-Web` adds `#tables` in `#side-attrs`, `#export-menu` item, `TABLES` alias, EN/KO i18n.

---

## 3. Added Guards (Anti-Defensive-Build Audit)

| Guard | What the user does, in ordinary use, that reaches it | User sees |
|---|---|---|
| Outermost-level perimeter `>= 0.85` + solid-rectangle union with zero stray interior walls | Opens floorplans (`Ground.dwg`, `Level_2.dwg`), pier elevations, or multi-sheet drawings | Floorplan walls & room grids are rejected (0 false tables) while Korean merged-column/merged-header schedules pass |
| `merged_cells >= 4` + `filled >= 2` + `fill >= 0.15` | Opens floorplan with a 3-cell rectangle or empty 12×12 tile hatch grid | Empty/structural grids produce 0 false tables |
| Narrow title-block exclusion (`title`/`titleblock`/`도곽`/`표제란`) | Opens drawing with drawn `TITLE_BLOCK` | Title blocks stay in `Attrs`/`Sheets`, not duplicated as schedules (while `A1-창호일람표`/`SCHEDULE-A3` still pass!) |
| Drop nested candidates inside accepted table bbox | Opens window schedule containing 2×2 window elevations inside cells | Only the outer schedule is extracted, never nested drawings |
| Skip `!leaf.style.visible` and native `*T` handles | Drawing has off-layer draft lines or native `ACAD_TABLE` | Off-layer lines ignored; native tables never double-reported |
| Non-overlapping merge filter + skip covered cells + `rows * cols <= 20_000` + control-char sheet name scrub | Exports malformed native table or multiline title to `.xlsx` | Valid Excel workbook opens cleanly with zero `MergeDataLoss` / XML errors |

---

## 4. Left Out, and the Result

- **Open-sided (left/right borderless) schedules**: rejected cleanly in v1 (never half-extracted with missing outer columns); closed-border schedules cover the vast majority of Korean CAD schedules.
- **Rotated geometric fake schedules**: Tier 1 native `ACAD_TABLE` handles rotated tables; Tier 2 handles axis-aligned schedules only in v1.
- **Numeric type coercion in Excel**: every cell is exported as its exact text string (`"60"`, `"35.00%"`, `"D13@200"`, `"01"`) so zero formatting or leading zeros are lost.
- **HTML table preview in Web sidebar & `/api/tables` endpoint**: omitted to keep sidebar uncluttered and payload lean; users jump to tables on the canvas and export `.xlsx`.

---

## 5. Acceptance Criteria & Verification

1. **Native `ACAD_TABLE` tests (`tests/v10_tables.rs`)**:
   - `sample_AC1032_ascii.dxf`, `sample_AC1032.dwg`, `sample_AC1015_ascii.dxf` each yield exact 2 Model tables: `*T9` (`7×3`, merges `[(0,0,0,2), (4,0,5,2)]`) and `*T16` (`4×5`, merge `[(0,0,0,4)]`, formatted display values `"60"`, `"35.00%"`, `"$100.00"`, `"CELL FORMAT 1"` with MTEXT codes stripped).
   - Existing `tests/m1_loader_corpus.rs` `*T` insert assertions and takeoff totals remain 100% unchanged.
2. **Korean Fake Schedule Fixture (`fixtures/local/demo-schedule-table.dxf` + `tests/v10_tables.rs`)**:
   - Contains: (a) Korean 배근표 with double outer border (row/col lines extending to outer frame), merged title row, merged left category column (`구분` spanning 3 rows), 10-line remarks cell, 1.5mm overshoot line, and an off-layer line; (b) 창호일람표 with a 2×2 window elevation drawn inside one cell.
   - Asserts exact 2 extracted tables, exact row/col/merge/Korean cell text, 0 nested-elevation duplicates, and 0 off-layer corruption.
3. **Zero False-Positive Corpus Gate (`tests/v10_tables.rs`)**:
   - `Ground.dwg`, `Level_2.dwg`, `sample-bridge-pier.dxf`, `demo-multi-sheet.dxf`, `demo-office-rev2.dxf`, `3_us_main.dxf`, `bench_100k.dxf` all yield **0 tables** (and `bench_100k.dxf` finishes promptly via `FlatBvh`).
4. **Excel Round-Trip (`tests/v10_tables.rs`)**:
   - `tables_xlsx_bytes` reopens via `bitefoundry_xlsx::XlsxWorkbook::open`, verifying sheet count, sanitized sheet names (≤ 31 chars, no newlines), `view_meta().sheets[..].merges`, and exact cell text values.
5. **CLI / MCP / WASM / Web**:
   - `cad tables`, `cad_tables` MCP (`tests/m5_mcp.rs` `READ_TOOLS` updated to 11), `ExportKind::TablesXlsx` (`crates/cad-wasm/tests/contract.rs`), `wasm32` clippy, and local Aside browser QA verifying `#tables` in `Attrs` pane, jump, `Tables Excel` download, and `1280×800` `overflowPx: 0` / 0 clipped topbar buttons.

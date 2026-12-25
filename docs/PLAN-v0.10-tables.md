# Plan — BiteFoundry CAD v0.10 Track 2 (`cad tables`: Native `ACAD_TABLE` + Fake CAD Schedules → Excel)

> **Goal:** Extract both native `ACAD_TABLE` entities and hand-drawn Korean/engineering fake CAD schedules (`LINE`/`LWPOLYLINE` + `TEXT`/`MTEXT`/`ATTRIB` grids) into structured row/column/merge data and styled multi-sheet `.xlsx` workbooks across CLI, MCP, HTTP, WASM, and Web UI — with zero new Cargo crates and zero false positives across all 29 corpus drawings.
> **Size:** Core about **680 lines** (`src/tables.rs` Tier 1 + Tier 2 + XLSX writer ~600 lines, `src/model.rs`/`src/load.rs` native table capture ~80 lines; stop line `3 × N = 2,040 lines`, tests and wiring excluded).
> **Don't:** No 8th topbar workflow button (1280px `#side-tabs` is already 459px leaving only 165px for `#tabs`; place inside `#side-attrs` right below `#sheets`); no narrow-sidebar HTML preview table or `#table-select` dropdown (jump list + `Tables Excel` button only); no redundant `/api/tables` HTTP route or WASM `tables_json` binding (`info["tables"]` summary matches `info["sheets"]`); no 14-column `Tables` index sheet or numeric-cell type guessing in `.xlsx` (one sheet per table, all values exact text strings); no `full-span ≥ 80%` gate or `th/row` bounds (proven to reject real Korean 배근표/재료마감표/기둥일람표); no text-height CV / `--layout` / `--include-frames` bloat; no `CellValue::numeric_value` reads (always `CellValue::display()` + `parse_mtext`); no gitignored `fixtures/synth/bench_100k.dxf` dependency in CI tests.
> **Done when:** All acceptance criteria in Section 5 hold: every one of the 25 tracked corpus drawings (explicit list, never referencing gitignored `fixtures/synth/*`) matches its exact expected table count (9 `acadsharp-mit` files = 2 native tables each with exact merges & decoded display strings; other 16 tracked files = 0); synthetic Korean schedule fixture `fixtures/local/demo-schedule-table.dxf` extracts both schedules cleanly; synthetic large-grid perf test in `CARGO_TARGET_TMPDIR` returns 0 tables promptly via `FlatBvh`; generated `.xlsx` reopens cleanly via `XlsxWorkbook::from_bytes`; `cad_tables` MCP stays bounded under 32k chars with summary + `table: i` row pagination (`limit`); zero-table `tables_xlsx` fails cleanly with `"no tables were detected in this drawing"` (HTTP 400); all workspace, wasm32, JS, and local Aside QA gates pass.
> **Objections:** One section per worker report with `file:line` evidence.

---

## 0. Search-First & Empirical Corpus Grounding (Audited by Pi + Fable 5.2)

1. **Search-First Decision — Build (Composing `Drawing` + `FlatBvh` + `bitefoundry-xlsx`)**:
   - No pure-Rust crate reconstructs `LINE`/`LWPOLYLINE` + `TEXT` grids into merged-cell Excel schedules.
   - `cad` already parses DWG/DXF (`acadrust 0.6.9`), indexes geometry (`FlatBvh` — measured ~210ms debug on 95k segments), decodes CP949/UTF-8/`%%c`/`\U+`/MTEXT, and writes `.xlsx` on both native and WASM (`bitefoundry-xlsx v0.20.3`).
2. **Real Corpus & Spec Traps Verified Before Writing Code**:
   - **Native capture point**: `Translator::kind` (`src/load.rs:501`) takes `&self` and runs inside blocks before Model/layouts, so it cannot know the layout name. Capture `EntityType::Table` via a free helper called directly from `translate_document` right after `:125` (`"Model"`) and at `:149-150` (layout `name`), keeping `Translator::kind`'s `*T` `Insert` conversion (`:589-600`, pinned by `tests/m1_loader_corpus.rs:238`) untouched!
   - **Native bbox fallback**: compute fallback `bbox: Aabb` on `NativeTable` at load time from `insertion_point`, `horizontal_direction`, `total_width()`, and `total_height()` (`acadrust table.rs:2296-2303`) so even a table without a `*T` block never emits non-finite `Aabb::EMPTY`.
   - **Native formatting & merges**: pass `CellValue::display()` through `parse_mtext(raw, true).to_plain_text()`; filter `canonical_merged_ranges()` to valid non-single, non-overlapping `TableMerge`s (`bitefoundry-xlsx` rejects overlapping merges with `invalid merge`, `struct_edit.rs:878`).
   - **Tier 2 exact rules verified by scratchpad implementation**:
     - Title-block exclusion MUST check **"owning `instance_path` is non-empty AND ANY insert block matches"** (checking ALL on an empty path is vacuously true and rejects every top-level table!). Matching rule: lowercased alphanumeric-stripped full block name equals `"title"` or `"titleblock"`, OR contains `"도곽"` or `"표제란"` (so `TITLE_BLOCK`/`표제란`/`A1도곽` are excluded while `A1-TITLE`/`TABLE_TITLE`/`A1-창호일람표`/`SCHEDULE-A3` pass!).
     - DSU segment connectivity MUST test **exact segment-to-segment distance `<= tol`** (expanding both segment AABBs by `tol` bridges `2·tol` gaps and glues window elevations to cell borders!).
     - Outer perimeter (`>= 0.85` on all 4 sides) measured on **clustered outermost grid levels** (`xl[0]`, `xl[last]`, `yl[0]`, `yl[last]`).
     - **Solid-rectangle missing-wall union** replaces `full-span`: union adjacent atomic cells across walls with coverage `< 0.60`, then require every resulting group to be a solid filled rectangle with zero internal walls (`>= 0.60`), plus `merged_cells >= 4`, `filled >= 2`, `fill >= 0.15`.
     - Double-border strip cleanup uses **2 conditions only**: outermost strip width `<= 1.5 * local_h` AND zero text anchors inside strip.
     - Skip texts with degenerate transform (`det == 0.0`).
     - Drop any Tier 2 candidate whose bbox is contained inside an accepted (Tier 1 or Tier 2) table's bbox in the same layout.

---

## 1. Frozen Data Model & Algorithm Contract

### 1.1 Data Model (`src/model.rs` & `src/tables.rs`)
- **In `src/model.rs`** (shared with `Drawing` without circular imports):
  ```rust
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
  pub struct NativeTable {
      pub layout: SmolStr,
      pub handle: u64,
      /// Fallback bounds computed at load time from insertion_point + horizontal_direction + total_width/height.
      pub bbox: Aabb,
      pub rows: usize,
      pub cols: usize,
      pub cells: Vec<TableCell>,
      pub merges: Vec<TableMerge>,
  }
  ```
  Add `pub tables: Vec<NativeTable>` on `Drawing` (initialized empty in `Drawing::empty`).
- **In `src/tables.rs`**:
  ```rust
  #[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
  #[serde(rename_all = "snake_case")]
  pub enum TableSource {
      Native,
      Grid,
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
  - Helper `ExtractedTable::title(&self) -> String`: first non-empty cell's first line (trimmed), else `""` — used consistently by Excel sheet naming, `info["tables"]`, and MCP summary!

### 1.2 Hybrid Detection Algorithm (`src/tables.rs`)
1. **Tier 1 (Native `ACAD_TABLE`)**:
   - Collected in `src/load.rs` `translate_document` (`"Model"` after `:125`, layout `name` at `:149-150`) from `EntityType::Table(t)` where `rows > 0 && cols > 0 && rows * cols <= 20_000`.
   - Cell text: join non-empty `parse_mtext(c.value.display(), true).to_plain_text().trim()` across `cell.contents` with `"\n"`.
   - Merges: filter `t.canonical_merged_ranges()` to valid non-single, non-overlapping `TableMerge`s; omit covered cells from `cells`.
   - In `extract_tables(drawing: &Drawing) -> TableReport`: for each `NativeTable`, prefer matching `Insert` entity's non-empty `entity_bboxes` entry in the same space, falling back to `NativeTable.bbox` (guaranteed finite). Collect all Tier 1 `handle`s into `native_handles: HashSet<u64>`.
2. **Tier 2 (Geometric Fake-Schedule Detector — Model Space + each non-empty Paper Space layout)**:
   - Walk leaves with `walk_all_leaves` / `walk_layout_leaves`. Skip `!leaf.style.visible` and skip any leaf whose `leaf.key.instance_path` contains a handle in `native_handles`.
   - Collect visible `EntityKind::Text` leaves whose `leaf.xform.det().abs() > 1e-12`: `pos = leaf.xform.apply(pos)`, `h = height * leaf.xform.det().abs().sqrt()`, trimmed non-empty `content`. If space has `< 2` visible texts, skip space.
   - Collect axis-aligned straight segments (within `0.5°`, length `>= 0.20 * space_median_text_h`) from `Line` and straight (`bulge == 0.0`) segments of `Polyline`. Tag `from_title_block = !leaf.key.instance_path.is_empty() && leaf.key.instance_path.iter().any(|(h, _, _)| is_table_title_block(block_name_of(*h)))`, where `is_table_title_block(name)` checks: lowercased alphanumeric-stripped full name is `"title"` or `"titleblock"`, OR lowercased name contains `"도곽"` or `"표제란"`.
   - Build `FlatBvh` over segments; query neighbor pairs within `tol = 0.30 * space_median_text_h` and union **iff exact segment-to-segment distance `<= tol`** (collinear gap or H/V crossing within `tol`, never `2·tol`!). Skip components with `< 6` segments or `< 2` texts in component bbox.
   - For each candidate component:
     1. Recompute `local_h = median(text heights in bbox)` and `local_tol = 0.30 * local_h`.
     2. Cluster H coords → `yl` (ascending) and V coords → `xl` (ascending) within `local_tol`; require `xl.len() >= 3 && yl.len() >= 3` and `(xl.len() - 1) * (yl.len() - 1) <= 20_000` (sole grid size bound, matching Tier 1).
     3. **Double-border strip cleanup (2 conditions only)**: iteratively drop outermost `xl[0]`/`xl[last]` or `yl[0]`/`yl[last]` while strip width `<= 1.5 * local_h` AND zero text anchors lie inside the strip (preserving `>= 3` levels per axis).
     4. **Outermost-level perimeter gate**: measure coverage along `[xl[0], xl[last]]` at `yl[0]` & `yl[last]`, and `[yl[0], yl[last]]` at `xl[0]` & `xl[last]` → require all 4 sides `>= 0.85`.
     5. **Solid-rectangle missing-wall union**:
        - Evaluate each atomic band `(r, c)`'s shared internal edges (`wall_present` iff coverage `>= 0.60`).
        - Union adjacent atomic cells across absent shared walls (`< 0.60`).
        - **Reject component** if ANY resulting group is not a solid filled rectangle (`group.len() != (r1 - r0 + 1) * (c1 - c0 + 1)`) OR has ANY internal wall segment (`>= 0.60`) inside its rectangle!
        - Require `merged_cells >= 4`.
     6. **Text assignment & fill gate**: assign visible texts by world anchor (`pos`) into merged cells (output row 0 = highest Y band, col 0 = lowest X band); sort texts within each cell by Y descending (grouping same-line within `0.5 * local_h` sorted by X ascending, joining same-line fragments with `" "` and lines with `"\n"`). Require `filled_cells >= 2` and `filled_cells / merged_cells >= 0.15`.
     7. **Title-block exclusion**: skip candidate if every segment in the component has `from_title_block == true`.
   - **Nested-table filter**: drop any Tier 2 candidate whose bbox is strictly contained inside another accepted (Tier 1 or Tier 2) table's bbox in the same layout.
   - Sort final tables by `(layout order, bbox.max_y desc, bbox.min_x asc)`.

### 1.3 Excel Writer (`tables_xlsx_bytes` / `write_tables_xlsx`)
- When `report.tables.is_empty()`: return `Err(anyhow!("no tables were detected in this drawing"))` (HTTP/WASM translates to `ExportError::BadRequest`, HTTP 400, matching `sheets_pdf` at `src/workspace.rs:495-499`!).
- One sheet per extracted table (no index sheet).
- Sheet name: pass `t.title()` (falling back to `format!("Table_{}", i + 1)`) into shared `pub(crate)` `attrs::sheet_name` updated to scrub ASCII control chars (`\n`, `\r`, `\t`, `< 0x20`) in addition to `: \ / ? * [ ]` and outer `'` within 31 chars.
- 3-phase `bitefoundry-xlsx` write:
  1. **Structure**: `SheetEdit::Rename` (`Sheet1`) / `SheetEdit::Add` + disjoint `XlsxEdit::Merge(MergeEdit::Merge { sheet_id, range, allow_data_loss: false })`.
  2. **Values**: `XlsxEdit::Set` (`EditValue::Text`) ONLY for non-empty cells (never writing to covered merge cells!).
  3. **Styling**: whole-table `Format` (`border_outline: Thin`, `border_inner: Thin`, `vertical: Center`, `wrap_text: true`), row 1 bold + `#DDEBF7` fill, estimated column widths (`AxisEdit::Resize`, CJK=2 / ASCII=1, clamped `8..=60`), `PaneEdit::Freeze { rows: 1, cols: 0 }`.
- `tables_xlsx_bytes(report: &TableReport) -> Result<Vec<u8>>` compiles on `wasm32`; `write_tables_xlsx` is `#[cfg(not(target_arch = "wasm32"))]`.

### 1.4 CLI, MCP, HTTP/WASM, & Web UI Surface
- **CLI (`src/main.rs`)**: `cad tables <file> [--xlsx <out.xlsx>] [--json] [--input-unit <unit>]`.
- **MCP (`src/mcp.rs`)**:
  - `McpToolDef::read_only("cad_tables", ...)` taking `{ file, input_unit?, table?, limit?, offset? }` (and emits `call.saw` for live agent watch!):
    - **Without `table`**: pages table summaries `[{ index, layout, source, handle?, bbox, rows, cols, title }]` with `total_tables`, `offset`, `has_more` (stays tiny under 32k chars).
    - **With `table: <index>`**: pages rows of that table returning `{ index, layout, source, handle?, bbox, rows, cols, offset, has_more, merges: [[top, left, bottom, right]], grid: [[string]] }` (rectangular slice of rows, `""` for empty/covered cells; `merges` uses table-global 0-based row/col indices; narrowable via `limit` to stay well under 32k chars).
  - Add `"tables_xlsx"` to `cad_export` (fails with `"no tables were detected in this drawing"` if 0 tables).
  - Update tool count assertions in `tests/m5_mcp.rs:21-32,163` (`READ_TOOLS` 10 → 11, inserting `"cad_tables"` after `"cad_sheets"`), `tests/v09_agent_watch.rs:167` (`names.len()` 11 → 12), `src/main.rs:248`, `README.md:12-13,52`, `AGENTS.md:26`.
- **HTTP / WASM (`src/workspace.rs`, `crates/cad-wasm`)**:
  - `TabCore.tables: TableReport` (for uploaded tabs, `tables.file.clone_from(&name)` matching `src/workspace.rs:170-173`).
  - `info["tables"]` carries compact summaries `[{ layout, source, bbox, rows, cols, title }]`.
  - `ExportKind::TablesXlsx` (`"tables_xlsx"`) → returns `ExportError::BadRequest("no tables were detected in this drawing")` when empty, else `tables_xlsx_bytes(&tab.tables)`.
- **Web UI (`web/index.html`, `web/app.js`, `web/i18n.js`, `web/styles.css`)**:
  - Inside `#side-attrs` right after `#sheets` (`web/index.html:219-220`), add sibling `<section id="tables" hidden>`: heading `Tables (N)` / `일람표 (N)`, clickable jump list (`#table-list` using `jumpItem` → `if (t.layout !== tab.layout) setLayout(tab, t.layout, box); else flyTo(tab, box);`), and `#tables-export` (`Tables Excel` / `일람표 Excel`) button.
  - Add `button[data-kind="tables_xlsx"]` to `#export-menu` (disabled when `!(tab?.info.tables?.length)` at `web/app.js:3331-3332`), `EXPORTS.tables_xlsx = "-tables.xlsx"`, and `TABLES` command alias.

---

## 2. File Ownership for Parallel Execution

- **Wave 0 (Coordinator — 1 tiny scaffold commit before launching Wave 1)**:
  - Adds `pub mod tables;` and `#[cfg(not(target_arch = "wasm32"))] pub mod sanitize;` in `src/lib.rs` with empty `src/tables.rs` and `src/sanitize.rs` stubs so `W1-Tables` and `W1-Sanitize` compile and run their integration tests independently in parallel with zero `src/lib.rs` conflicts!
- **Wave 1 (`W1-Tables` — 100% disjoint from `W1-Release`, `W1-Sanitize`, `W1-Diff`)**:
  - Owns `src/model.rs`, `src/load.rs`, `src/attrs.rs` (control-char scrub in `pub(crate) fn sheet_name`), `src/tables.rs`, `fixtures/local/demo-schedule-table.dxf`, `tests/v10_tables.rs`.
- **Wave 2 (`W2-CoreWire` & `W2-Web` — single shared Wave 2 workers across Tracks 1, 2, 4)**:
  - `W2-CoreWire`: `src/main.rs`, `src/mcp.rs`, `src/workspace.rs`, `tests/m5_mcp.rs`, `tests/v09_agent_watch.rs`, `crates/cad-wasm/tests/contract.rs`, `README.md`, `AGENTS.md`.
  - `W2-Web`: `web/index.html`, `web/app.js`, `web/i18n.js`, `web/styles.css`.

---

## 3. Added Guards (Anti-Defensive-Build Audit)

| Guard | What the user does, in ordinary use, that reaches it | User sees |
|---|---|---|
| Outermost-level perimeter `>= 0.85` + solid-rectangle union with zero internal walls | Opens floorplans (`Ground.dwg`, `Level_2.dwg`), pier elevations, or multi-sheet drawings | Floorplans return 0 false tables while Korean merged-column/merged-header schedules pass |
| `merged_cells >= 4`, `filled >= 2`, `fill >= 0.15` | Opens floorplan with 3-cell rectangle or empty 12×12 hatch grid | Empty/structural boxes return 0 false tables |
| Narrow title-block exclusion (`title`/`titleblock`/`도곽`/`표제란`) | Opens drawing with drawn `TITLE_BLOCK` | Title blocks stay in `Attrs`/`Sheets`, while `A1-창호일람표`/`TABLE_TITLE`/`SCHEDULE-A3` still pass |
| Drop nested candidates inside accepted table bbox | Opens window schedule containing 2×2 window elevations inside cells | Only the outer schedule is extracted |
| Skip `!leaf.style.visible`, degenerate `det == 0` texts, and native `*T` handles | Drawing has off-layer draft lines or native `ACAD_TABLE` | Off-layer lines ignored; native tables never double-reported |
| Non-overlapping merge filter + skip covered cells + `rows * cols <= 20_000` + control-char sheet name scrub | Exports malformed native table or multiline title to `.xlsx` | Valid Excel workbook opens cleanly with zero `MergeDataLoss` / XML errors |
| Zero-table export rejection (`no tables were detected in this drawing`, HTTP 400) | Exports `tables_xlsx` on a drawing with no tables | Plain actionable error instead of empty workbook |

---

## 4. Left Out, and the Result

- **Open-sided (left/right borderless) schedules**: rejected cleanly in v1 (never half-extracted with missing outer columns).
- **Schedules sharing lines directly with an outer sheet border, touching a neighbor table via an overshoot, or with cell drawings glued directly to grid borders**: rejected cleanly because the merged union stops being a solid rectangle.
- **Standalone numbered rectangular grids (e.g. numbered 2×6 parking stalls)**: may match as a geometric grid table.
- **Rotated geometric fake schedules**: Tier 1 native `ACAD_TABLE` handles rotated tables; Tier 2 handles axis-aligned schedules only in v1.
- **Numeric type coercion in Excel**: every cell is exported as exact text (`"60"`, `"35.00%"`, `"D13@200"`, `"01"`) so formatting and leading zeros stay intact.
- **Empty thin outer bands (`<= 1.5 * local_h`)**: the double-border strip cleanup trims empty outermost rows/columns narrower than `1.5 * local_h` (zero text loss, fewer trailing blank bands).
- **Oversized native tables (`> 20,000` cells)**: skipped by both Tier 1 and Tier 2 to prevent degenerate memory/XLSX blow-ups.
- **HTML table preview in Web sidebar & `/api/tables` endpoint**: omitted; users jump to tables on the canvas and export `.xlsx`.

---

## 5. Acceptance Criteria & Verification

1. **Full 25-Tracked-Corpus Gate (`tests/v10_tables.rs`)**:
   - Uses an **explicit fixture list** (never a blind directory scan, and never references gitignored `fixtures/synth/*`) covering **all 25 tracked fixtures** in `fixtures/`: asserts all 9 `acadsharp-mit` drawings yield exact 2 native tables (`*T9` 7×3 merges `[(0,0,0,2), (4,0,5,2)]`; `*T16` 4×5 merge `[(0,0,0,4)]`, decoded display values `"60"`, `"35.00%"`, `"$100.00"`, `"CELL FORMAT 1"` with MTEXT stripped), and all remaining 16 tracked drawings (`Ground.dwg`, `Level_2.dwg`, `sample-bridge-pier.dxf`, `demo-multi-sheet.dxf`, `demo-office-rev1/2.dxf`, `demo-sheets/*`, `ezdxf-mit/*`) yield **0 tables**.
   - Verifies narrow title-block name matching unit test: `TITLE_BLOCK`, `TITLE`, `표제란`, `A1도곽` excluded; `A1-TITLE`, `TABLE_TITLE`, `A1-창호일람표`, `SCHEDULE-A3`, `DOOR_SCHEDULE_SHEET` accepted.
   - Existing `tests/m1_loader_corpus.rs` `*T` insert assertions and takeoff totals remain unchanged.
2. **Korean Fake Schedule Fixture (`fixtures/local/demo-schedule-table.dxf` + `tests/v10_tables.rs`)**:
   - Contains: (a) Korean 배근표 with double outer border (row/col lines extending to outer border), merged title row, merged left category column (`구분` spanning 3 rows), 10-line remarks cell, 1.5mm overshoot line, and an off-layer line; (b) 창호일람표 with a 2×2 window elevation drawn inside one cell (separated from grid walls by > `tol`).
   - Asserts exact 2 extracted tables, exact rows/cols/merges/Korean text, 0 nested-elevation duplicates, and 0 off-layer corruption.
3. **Large-Grid Performance & Fresh-CI Safety (`tests/v10_tables.rs`)**:
   - Generates a synthetic 10,000+ segment floorplan grid with a handful of room labels (and cells `<= 20_000` so BVH, clustering, and fill gates all execute rather than early-exiting on `< 2` texts) inside `CARGO_TARGET_TMPDIR` (zero dependency on gitignored `fixtures/synth/*`!) and asserts 0 tables returned cleanly.
4. **Excel Round-Trip (`tests/v10_tables.rs`)**:
   - `tables_xlsx_bytes` reopens via `bitefoundry_xlsx::XlsxWorkbook::from_bytes`, verifying sheet count, sanitized sheet names (≤ 31 chars, no `\n`/control chars), `view_meta().sheets[..].merges`, and exact cell text; 0-table report returns expected error.
5. **CLI / MCP / WASM / Web**:
   - `cad tables`, `cad_tables` MCP (both summary mode and `table: 0` row-paged `grid` mode under 32k chars; `tests/m5_mcp.rs` + `tests/v09_agent_watch.rs` updated), `ExportKind::TablesXlsx` (`crates/cad-wasm/tests/contract.rs`), `wasm32` clippy, and local Aside browser QA verifying `#tables` below `#sheets`, jump, `Tables Excel` download, and `1280×800` `overflowPx: 0` / 0 clipped topbar buttons.

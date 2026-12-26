# `cad` — Pure-Rust 2D CAD Engine, Diff, Quantity Takeoff, Field Markup & MCP Server

A single native Rust binary (`unsafe_code = "forbid"`) for real-world 2D CAD workflows (`DWG` R2000–R2018 & `DXF`):

- **Geometric & Semantic Revision Diff + Vector PDF**: Canonicalizes lines, mixed-bulge polylines, arcs, circles, ellipses, splines, hatches (`Normal`/`Outer`/`Ignore`), dimensions, leaders, multileaders, tables, solids, attributes, and text across nested `INSERT`/`MINSERT` blocks; reports `old -> new` text and dimension value changes in CLI, JSON, viewer, MCP, and a 5-sheet Excel workbook (`Changes` sheet); exports color-overlay vector PDFs with revision clouds around the change areas directly via `krilla 0.8` + `cosmic-text 0.19` (Korean/Unicode glyph shaping), and a bilingual A4 revision summary `.docx` (`cad diff --docx`, `diff_docx`).
- **Accurate Quantity Takeoff / BOM → `.xlsx`**: Counts user block placements (skipping `*D`/`*T` dimension/table anonymous subtrees), deduplicates stacked geometry on the same layer in world coordinates, removes hatch/outline double-counted areas, and writes styled 3-sheet (or 5-sheet diff) Excel workbooks via `bitefoundry-xlsx`.
- **Folder Block-Attribute Register (`cad attrs`) & Text Search (`cad grep`)**: Parallel `std::thread::scope` folder scanning across Model Space and Paper Space layouts — exports all attribute blocks (including title blocks) to one-sheet-per-block `.xlsx` workbooks (`cad attrs`) and searches text/attributes/dimensions/leaders/tables without an index (`cad grep`).
- **60fps Canvas 2D Browser Viewer (`cad serve`)**: Hardened loopback Axum 0.8 server (`bitefoundry-serve`) streaming 4-byte-aligned `CADV` v1 binary viewports from Rust `FlatBvh` to an embedded zero-bundler HTML5 Canvas 2D + SVG SPA (CSS transform 60fps gestures, clickable per-layer takeoff isolation, clickable text/dimension Diff jumps, visibility-matched `/api/pick`, and 2-point ruler).
- **Non-Destructive Field Defect Markup → A4 `.docx` & `.pdf`**: Stores defect annotations in model-space `f64` coordinates (`.cad-markup.json`, never normalized bbox coordinates) with SHA-256 ETag (`If-Match` / `If-None-Match: *` → 412), cross-process `.cad-markup.lock` (`std::fs::File::lock()`), atomic writes, 1600 px EXIF-corrected JPEG photo storage, and A4 `.docx` (`bitefoundry-docx`) / `.pdf` (`krilla`) inspection reports.
- **Drawing Quality & Standards Linter (`cad lint`)**: Deterministic 6-rule checker (`unit-assumed`, `layer-zero`, `duplicate-geometry`, `unclosed-polyline`, `empty-text`, `suspicious-text`) plus optional JSON layer rules (`--rules`, `--fail-on error|warning`) exporting bilingual 2-sheet `.xlsx` reports.
- **Multi-Sheet Frame Detection (`cad sheets`)**: Auto-detects Paper Space layouts and Model Space frame blocks/rectangles (behind a 90% Model Space union coverage gate), exporting combined multi-page or per-sheet (`--pdf-dir`) vector PDFs and bilingual `Sheet_Register` `.xlsx` workbooks across single files or folders.
- **Table & Schedule Extraction (`cad tables`)**: Reads native `ACAD_TABLE` entities and hand-drawn schedules (ruled `LINE`/`LWPOLYLINE` grids with `TEXT`/`MTEXT`/`ATTRIB` cells, such as Korean 일람표 and 배근표) into rows, columns, and merged cells across Model Space and Paper Space layouts, and exports one styled sheet per table to `.xlsx` with every value kept as exact text.
- **Privacy Sanitizer (`cad sanitize`)**: Writes a new DWG/DXF without author and summary fields, saved-by and timestamp header variables, preview thumbnails, full external paths, printer and plot-style names, and third-party XDATA, optionally deleting whole layers (`--drop-layer`). Geometry, visible text, the code page, and Autodesk's functional XDATA stay, the input is never changed, and an existing output is never replaced.
- **AI Agent MCP Server (`cad mcp` / `/mcp`)**: Built on `bitefoundry-mcp` with `PathScope` (`--root`), pagination under 32k chars, 17 stdio tools (11 read + 6 write, including `cad_grep`, `cad_lint`, `cad_sheets`, `cad_tables`, `cad_edit`, `cad_create_2d`, `cad_create_3d`; `--read-only` exposes the 11 read tools only), and `cad_render_png` returning visual PNG image blocks.
- **Live Agent Watch (`cad serve` + `/mcp`)**: Connect any Streamable HTTP MCP client to `http://127.0.0.1:<port>/mcp` with the session Bearer token, and the open viewer follows each tool call (`GET /api/agent-events` long-poll, in memory only) to the drawing and region the agent looked at; `cad_focus` lets the agent point at a region itself, turn the 2D view (`rotation`, clockwise degrees), or orbit a 3D model open in the viewer (`camera_3d`: `preset`, `azimuth`, `elevation`, `distance_factor`, `target`, `edges`, `part_id`) and, with `capture: true`, get the frame the connected browser draws as a PNG image block (it fails at once when no browser is connected; 2D images come from `cad_render_png`). `cad_viewer_state` tells whether a browser is connected and which 2D and 3D tabs it has open. Privacy: `cad_viewer_state` and `capture` show connected `/mcp` clients the 3D tabs open in the browser, including models uploaded from outside `--root`. HTTP `/mcp` offers the 11 read tools plus the live-only `cad_focus` and `cad_viewer_state`, and `cad serve --mcp-allow-write` adds the 6 write tools: `cad_markup_add`, `cad_export` (which replaces a same-extension file inside `--root`), `cad_sanitize` (which never replaces a file), `cad_edit` (which writes a new edited `.dxf` or `.dwg` file without overwriting existing files), and `cad_create_2d` and `cad_create_3d` (below), 19 tools in all.
- **Create from scratch over MCP (`cad_create_2d`, `cad_create_3d`)**: An agent draws a new `.dxf` or `.dwg` (lines, polylines, rectangles, circles, arcs, texts, and real aligned dimensions on layers with ACI colors, in `mm`, `cm`, `m`, `in`, or `ft`) or builds a multi-part 3D model (box, cylinder or strut, tube, cone, sphere, extrude, revolve, mesh; each part with a name and a `#rrggbb` color) saved as a VisCAM colored binary `.stl` whose header names its unit, and gets back the bounds, and for a model the area and volume of each part. A file that exists is never replaced. `append: true` adds a stage: `cad_create_2d` only to a drawing it made in the same session and that has not changed since (any other drawing is edited with `cad_edit` into a new file), `cad_create_3d` to any binary STL. With `cad serve --open --mcp-allow-write` the viewer reloads the drawing (`POST /api/agent-open` with `reload`, which leaves a tab with unsaved edits as it is) and fetches the model with its part names and exact colors (`GET /api/agent-model`).

## Quickstart

```sh
# Run without installing (Node 18+): the browser workspace, 1-command MCP auto-setup, or stdio MCP
npx @bitefoundry/cad
npx -y @bitefoundry/cad setup
npx @bitefoundry/cad serve drawing.dwg --open
npx @bitefoundry/cad mcp --root .

# Inspect a DWG or DXF drawing
cad info fixtures/open/contoso-cc0/Ground.dwg

# Geometric & semantic revision diff -> vector PDF + 5-sheet Excel delta (with Changes sheet)
# + A4 revision summary DOCX
cad diff fixtures/open/contoso-cc0/Ground.dwg fixtures/open/contoso-cc0/Level_2.dwg \
  --pdf diff.pdf --xlsx delta.xlsx --docx revision-summary.docx

# Extract all block attributes (title blocks, equipment tags) across a folder into Excel
cad attrs fixtures/open/acadsharp-mit --xlsx attributes.xlsx

# Search text, attributes, dimensions, multileaders, tables, and layouts across a folder
cad grep fixtures "MULTILEADER"

# Quantity takeoff -> 3-sheet Excel workbook
cad takeoff fixtures/local/sample-bridge-pier.dxf --xlsx quantities.xlsx

# Raster PNG & streaming SVG export (dark | light | plotter)
cad render fixtures/open/contoso-cc0/Ground.dwg --png floor.png --svg floor.svg --theme light

# Launch hardened localhost Canvas 2D viewer (with optional Diff mode)
cad serve fixtures/open/contoso-cc0/Level_2.dwg --diff fixtures/open/contoso-cc0/Ground.dwg --open

# Let an MCP client drive the viewer live; --mcp-allow-write also lets it add defects, export,
# and create drawings and 3D models from scratch
cad serve fixtures/local/demo-multi-sheet.dxf --open --mcp-allow-write

# Generate A4 DOCX & PDF field inspection reports
cad report fixtures/local/sample-bridge-pier.dxf --docx report.docx --pdf report.pdf

# Lint a drawing for quality/standards issues (optionally with JSON layer rules and CI exit code)
cad lint fixtures/local/demo-multi-sheet.dxf --xlsx lint.xlsx

# Auto-detect sheets -> combined or per-sheet vector PDF + Sheet Register Excel
cad sheets fixtures/local/demo-multi-sheet.dxf --pdf sheets.pdf --xlsx register.xlsx

# Extract native tables and drawn schedules -> one Excel sheet per table
cad tables fixtures/local/demo-schedule-table.dxf --xlsx schedules.xlsx

# Write a copy without author, path, printer, and third-party metadata (never overwrites a file)
cad sanitize fixtures/open/acadsharp-mit/sample_AC1032.dwg --out sample_clean.dwg

# Run stdio MCP server (add --read-only for the 11 read tools)
cad mcp --root .
```

## MCP Setup & 3-Way Cross-Check (`cad` ↔ `xlsx` ↔ `docx`)

```sh
# Auto-configure installed clients (Claude Code, Codex, Claude Desktop, Cursor, VS Code, Gemini CLI)
npx -y @bitefoundry/cad setup
```

Or add the stdio server manually:

```json
{ "mcpServers": { "cad": { "command": "npx", "args": ["-y", "@bitefoundry/cad", "mcp", "--root", "."] } } }
```

`cad mcp` offers 11 read tools and 6 write tools (`cad_markup_add`, `cad_export`, `cad_sanitize`, `cad_edit`, `cad_create_2d`, `cad_create_3d`); `--read-only` leaves the 11 read tools. With the BiteFoundry `xlsx` and `docx` MCP servers connected to the same folder, an agent can check a drawing against its bill of quantities and its specification. Mind the parameter names: `cad_export`, `cad_sanitize`, and `cad_edit` write to `output`, `cad_create_2d` and `cad_create_3d` to `file`, the `xlsx` and `docx` tools write to `output_path`, and `cad_sheets` and `cad_grep` read `path` where the other `cad` tools read `file`.

1. **Drawing vs BOQ (`cad` + `xlsx`)**: `cad_sheets` (`path`) → `cad_takeoff` (`blocks[]` / `layers[]`) + `cad_tables` (the summary, then `table: i` for its `grid`) → `xlsx_list_sheets` + `xlsx_get` (`mode: "formulas"`) + `xlsx_find` + `xlsx_trace` + `xlsx_errors` → `xlsx_set` with an explicit `output_path: "BOQ_checked.xlsx"`, then any follow-up `xlsx_comment` with `path: "BOQ_checked.xlsx"`, so the notes land on the edited copy and the original BOQ is never overwritten.
2. **Rebar / member callout vs structural spec (`cad` + `docx`)**: `cad_grep` (`path`) + `cad_query` (`text_contains`, which reads both `TEXT` and `MTEXT`) + `cad_measure` + `cad_render_png` → `docx_outline` + `docx_get` (`format: "annotated_md"`, `target`) before `docx_comments_edit` (`action: "add"`, `target`, `text`, `output_path`). To find which spec in a folder holds a term, run the CLI `docx index <dir>` once before `docx_search`.
3. **Revision diff vs change-order estimate & spec addendum (`cad` + `xlsx` + `docx`)**: `cad_diff` + `cad_export` (`kind: "diff_xlsx" | "diff_pdf" | "diff_docx"`, `output`) → `xlsx_get` / `xlsx_find` / `xlsx_set` (`output_path`) → `docx_diff` + `docx_compare` + `docx_sanitize` with `"accept_revisions": false` and `"remove_comments": false`, so the redlines and comments are still there when the file is shared.

## Verification

```sh
node scripts/sync-version.mjs --check
node --test web/*.test.mjs
cargo fmt --all -- --check
cargo clippy --profile ci --workspace --locked --all-targets -- -D warnings
cargo clippy --profile ci --workspace --locked --no-default-features --all-targets -- -D warnings
cargo nextest run --cargo-profile ci --workspace --all-targets
cargo test --workspace --profile ci --doc
cargo clippy --locked -p cad -p cad-wasm --lib --target wasm32-unknown-unknown -- -D warnings
cargo deny --workspace check
cargo machete --with-metadata
```

## License

[MIT](LICENSE). Third-party dependency notices (including `acadrust` under MPL-2.0 and `occt-import-js` under LGPL-2.1) are documented in [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md), and open-licensed test drawings under `fixtures/open/` are documented in [fixtures/THIRD_PARTY_FIXTURES.md](fixtures/THIRD_PARTY_FIXTURES.md).

AutoCAD and DWG are trademarks of Autodesk, Inc. This project is not affiliated with Autodesk. Names of third-party MCP clients are trademarks of their owners and are used only to describe compatibility; this project is not affiliated with or endorsed by them.

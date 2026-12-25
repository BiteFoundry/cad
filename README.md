# `cad` — Pure-Rust 2D CAD Engine, Diff, Quantity Takeoff, Field Markup & MCP Server

A single native Rust binary (`unsafe_code = "forbid"`) for real-world 2D CAD workflows (`DWG` R2000–R2018 & `DXF`):

- **Geometric & Semantic Revision Diff + Vector PDF**: Canonicalizes lines, mixed-bulge polylines, arcs, circles, ellipses, splines, hatches (`Normal`/`Outer`/`Ignore`), dimensions, leaders, multileaders, tables, solids, attributes, and text across nested `INSERT`/`MINSERT` blocks; reports `old -> new` text and dimension value changes in CLI, JSON, viewer, MCP, and a 5-sheet Excel workbook (`Changes` sheet); exports color-overlay vector PDFs directly via `krilla 0.8` + `cosmic-text 0.19` (Korean/Unicode glyph shaping).
- **Accurate Quantity Takeoff / BOM → `.xlsx`**: Counts user block placements (skipping `*D`/`*T` dimension/table anonymous subtrees), deduplicates stacked geometry on the same layer in world coordinates, removes hatch/outline double-counted areas, and writes styled 3-sheet (or 5-sheet diff) Excel workbooks via `bitefoundry-xlsx`.
- **Folder Block-Attribute Register (`cad attrs`) & Text Search (`cad grep`)**: Parallel `std::thread::scope` folder scanning across Model Space and Paper Space layouts — exports all attribute blocks (including title blocks) to one-sheet-per-block `.xlsx` workbooks (`cad attrs`) and searches text/attributes/dimensions/leaders/tables without an index (`cad grep`).
- **60fps Canvas 2D Browser Viewer (`cad serve`)**: Hardened loopback Axum 0.8 server (`bitefoundry-serve`) streaming 4-byte-aligned `CADV` v1 binary viewports from Rust `FlatBvh` to an embedded zero-bundler HTML5 Canvas 2D + SVG SPA (CSS transform 60fps gestures, clickable per-layer takeoff isolation, clickable text/dimension Diff jumps, visibility-matched `/api/pick`, and 2-point ruler).
- **Non-Destructive Field Defect Markup → A4 `.docx` & `.pdf`**: Stores defect annotations in model-space `f64` coordinates (`.cad-markup.json`, never normalized bbox coordinates) with SHA-256 ETag (`If-Match` / `If-None-Match: *` → 412), cross-process `.cad-markup.lock` (`std::fs::File::lock()`), atomic writes, 1600 px EXIF-corrected JPEG photo storage, and A4 `.docx` (`bitefoundry-docx`) / `.pdf` (`krilla`) inspection reports.
- **Drawing Quality & Standards Linter (`cad lint`)**: Deterministic 6-rule checker (`unit-assumed`, `layer-zero`, `duplicate-geometry`, `unclosed-polyline`, `empty-text`, `suspicious-text`) plus optional JSON layer rules (`--rules`, `--fail-on error|warning`) exporting bilingual 2-sheet `.xlsx` reports.
- **Multi-Sheet Frame Detection (`cad sheets`)**: Auto-detects Paper Space layouts and Model Space frame blocks/rectangles (behind a 90% Model Space union coverage gate), exporting combined multi-page or per-sheet (`--pdf-dir`) vector PDFs and bilingual `Sheet_Register` `.xlsx` workbooks across single files or folders.
- **AI Agent MCP Server (`cad mcp` / `/mcp`)**: Built on `bitefoundry-mcp` with `PathScope` (`--root`), pagination under 32k chars, 12 stdio tools (10 read + 2 write, including `cad_grep`, `cad_lint`, `cad_sheets`; `--read-only` exposes the 10 read tools only), and `cad_render_png` returning visual PNG image blocks.
- **Live Agent Watch (`cad serve` + `/mcp`)**: Connect any Streamable HTTP MCP client to `http://127.0.0.1:<port>/mcp` with the session Bearer token, and the open viewer follows each tool call (`GET /api/agent-events` long-poll, in memory only) to the drawing and region the agent looked at; `cad_focus` lets the agent point at a region itself. HTTP `/mcp` offers the 10 read tools plus `cad_focus`, and `cad serve --mcp-allow-write` adds `cad_markup_add` and `cad_export` (which replaces a same-extension file inside `--root`).

## Quickstart

```sh
# Inspect a DWG or DXF drawing
cad info fixtures/open/contoso-cc0/Ground.dwg

# Geometric & semantic revision diff -> vector PDF + 5-sheet Excel delta (with Changes sheet)
cad diff fixtures/open/contoso-cc0/Ground.dwg fixtures/open/contoso-cc0/Level_2.dwg \
  --pdf diff.pdf --xlsx delta.xlsx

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

# Let an MCP client drive the viewer live; --mcp-allow-write also lets it add defects and export
cad serve fixtures/local/demo-multi-sheet.dxf --open --mcp-allow-write

# Generate A4 DOCX & PDF field inspection reports
cad report fixtures/local/sample-bridge-pier.dxf --docx report.docx --pdf report.pdf

# Lint a drawing for quality/standards issues (optionally with JSON layer rules and CI exit code)
cad lint fixtures/local/demo-multi-sheet.dxf --xlsx lint.xlsx

# Auto-detect sheets -> combined or per-sheet vector PDF + Sheet Register Excel
cad sheets fixtures/local/demo-multi-sheet.dxf --pdf sheets.pdf --xlsx register.xlsx

# Run stdio MCP server (add --read-only for 10 read tools)
cad mcp --root .
```

## Verification

```sh
node --test web/cadv.test.mjs
cargo fmt --all -- --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked --all-targets
cargo deny check
cargo machete
```

## License

[MIT](LICENSE). Third-party dependency notices (including `acadrust` under MPL-2.0 and `occt-import-js` under LGPL-2.1) are documented in [THIRD_PARTY_NOTICES.txt](THIRD_PARTY_NOTICES.txt), and open-licensed test drawings under `fixtures/open/` are documented in [fixtures/THIRD_PARTY_FIXTURES.md](fixtures/THIRD_PARTY_FIXTURES.md).

AutoCAD and DWG are trademarks of Autodesk, Inc. This project is not affiliated with Autodesk. Names of third-party MCP clients are trademarks of their owners and are used only to describe compatibility; this project is not affiliated with or endorsed by them.

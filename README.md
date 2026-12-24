# `cad` — Pure-Rust 2D CAD Engine, Diff, Quantity Takeoff, Field Markup & MCP Server

A single native Rust binary (`unsafe_code = "forbid"`) for real-world 2D CAD workflows (`DWG` R2000–R2018 & `DXF`):

- **Geometric Revision Diff + Vector PDF**: Canonicalizes lines, mixed-bulge polylines, arcs, circles, ellipses, splines, hatches (`Normal`/`Outer`/`Ignore`), and text across nested `INSERT`/`MINSERT` blocks; matches with a 3-pass quantized-hash + 28-byte `FlatBvh` + composite-handle engine; exports color-overlay vector PDFs directly via `krilla 0.8` + `cosmic-text 0.19` (Korean/Unicode glyph shaping).
- **Quantity Takeoff / BOM → `.xlsx`**: Counts every block placement (including nested & `MINSERT`), computes per-layer lengths and closed-loop / `HatchStyle` areas in local `p - p0` coordinates, and writes styled 3-sheet (or 4-sheet delta) Excel workbooks via `bitefoundry-xlsx`.
- **60fps Canvas 2D Browser Viewer (`cad serve`)**: Hardened loopback Axum 0.8 server (`bitefoundry-serve`) streaming 4-byte-aligned `CADV` v1 binary viewports from Rust `FlatBvh` to an embedded zero-bundler HTML5 Canvas 2D + SVG SPA (CSS transform 60fps gestures, `evenodd` multi-loop hatches, visibility-matched `/api/pick`, layer toggles, Diff jump, and 2-point ruler).
- **Non-Destructive Field Defect Markup → A4 `.docx` & `.pdf`**: Stores defect annotations in model-space `f64` coordinates (`.cad-markup.json`, never normalized bbox coordinates) with SHA-256 ETag (`If-Match` / `If-None-Match: *` → 412), cross-process `.cad-markup.lock` (`std::fs::File::lock()`), atomic writes, 1600 px EXIF-corrected JPEG photo storage, and A4 `.docx` (`bitefoundry-docx`) / `.pdf` (`krilla`) inspection reports.
- **AI Agent MCP Server (`cad mcp` / `/mcp`)**: Built on `bitefoundry-mcp` with `PathScope` (`--root`), pagination under 32k chars, 9 stdio tools (7 read + 2 write; `--read-only` and HTTP `/mcp` expose the 7 read tools only), and `cad_render_png` returning visual PNG image blocks.

## Quickstart

```sh
# Inspect a DWG or DXF drawing
cad info fixtures/open/contoso-cc0/Ground.dwg

# Geometric revision diff -> vector PDF + 4-sheet Excel delta
cad diff fixtures/open/contoso-cc0/Ground.dwg fixtures/open/contoso-cc0/Level_2.dwg \
  --pdf diff.pdf --xlsx delta.xlsx

# Quantity takeoff -> 3-sheet Excel workbook
cad takeoff fixtures/local/sample-bridge-pier.dxf --xlsx quantities.xlsx

# Raster PNG & streaming SVG export (dark | light | plotter)
cad render fixtures/open/contoso-cc0/Ground.dwg --png floor.png --svg floor.svg --theme light

# Launch hardened localhost Canvas 2D viewer (with optional Diff mode)
cad serve fixtures/open/contoso-cc0/Level_2.dwg --diff fixtures/open/contoso-cc0/Ground.dwg --open

# Generate A4 DOCX & PDF field inspection reports
cad report fixtures/local/sample-bridge-pier.dxf --docx report.docx --pdf report.pdf

# Run stdio MCP server (add --read-only for 7 read tools)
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

MIT. Open-licensed test drawings under `fixtures/open/` are documented in [fixtures/THIRD_PARTY_FIXTURES.md](fixtures/THIRD_PARTY_FIXTURES.md).

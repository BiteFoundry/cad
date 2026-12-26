# Agent & Contributor Guidelines

Guidelines for humans and coding agents working in `BiteFoundry/cad`.

## Local verification (run before committing)

```sh
node scripts/sync-version.mjs --check
cargo fmt --all -- --check
cargo check --locked --workspace --all-targets
cargo clippy --locked --workspace --all-targets -- -D warnings
cargo test --locked --workspace --all-targets
cargo clippy --locked -p cad -p cad-wasm --lib --target wasm32-unknown-unknown -- -D warnings
cargo deny --workspace check
cargo machete
```

CI runs the same checks with `--profile ci` (`[profile.ci]`: `dev` without debug info) and `cargo nextest run --cargo-profile ci --workspace --all-targets`.

## Architecture & hygiene rules

- **Toolchain**: pinned via `rust-toolchain.toml` (`1.99.1`). Do not bypass `cargo fmt` or add crate-wide `#![allow(...)]`. `unsafe_code = "forbid"` is crate-enforced.
- **Shared crates**: reuse `BiteFoundry/bitefoundry-kit` (`v0.15.6`) and `BiteFoundry/bitefoundry-ooxml` (`v0.20.3`); do not duplicate MCP framing, HTTP security middleware, `path_scope`, atomic file writes, or OOXML writers.
- **Parser boundaries**: use `acadrust =0.6.9` with `default-features = false, features = ["parallel"]`, `DwgReadOptions::without_roundtrip_data()`, and `model_space_entities()`. Never call `acadrust::entities::Insert::explode` or enable the `render` feature (pulls `wgpu`). Do not trust `Insert::bounding_box()` or `LwPolyline::bounding_box()` for bulge/block extents; compute exact bottom-up bounds in `geom.rs`/`spatial.rs`.
- **Geometry & effective style**: resolve `Layer 0` and `ByBlock` inheritance once during traversal into effective style shared by Diff, Takeoff, Render, and Pick. Compute closed-loop areas in local coordinates (`p - p0`) before multiplying by `|det(A)|`. Handle `bulge` reversal, reflection (`det(A) < 0`), non-uniform scaling, and `HatchStyle` (`Normal`/`Outer`/`Ignore`) explicitly.
- **XLSX batching (`bitefoundry-xlsx v0.20.3`)**: rename `Sheet1` to `Summary`, then separate edits into three calls — (1) structure (`apply_in_memory`), (2) pure `XlsxEdit::Set` values (`apply_in_memory`), and (3) range `XlsxEdit::Format` + `XlsxEdit::Columns` + `XlsxEdit::Freeze` (`apply_edits_save`). Never interleave `Set` with per-row `Format`.
- **DOCX images (`bitefoundry-docx v0.20.3`)**: follow exact edit order — `SetPageSetup` (A4, 15 mm left/right margins) → `InsertTable` → `SetTableLayout` (`col_widths_dxa: Some(vec![5102, 5102])`) → `TableAddRow` → `InsertInlineImage` at the cell paragraph path. Pre-crop drawing views with `tiny-skia`, resize field photos to max 1600 px JPEG, and pass aspect-ratio-preserving `width_emu`/`height_emu` (`1 mm = 36,000 EMU`).
- **Sidecar & coordinates**: keep CAD geometry and `.cad-markup.json` coordinates in model-space `f64` with explicit unit (`mm` default when `$INSUNITS == 0`). Never store normalized bounding-box coordinates or base64 photo data URLs. Protect sidecar writes across `cad serve` and `cad mcp` processes with ETag (`If-Match` / `If-None-Match: *`), a separate fixed lock file (`<drawing_stem>.cad-markup.lock` via std `File::lock()`) around `re-read → ETag verify → write_atomic_no_follow`, and photo directory confinement (`PathScope`).
- **MCP images & HTTP policy**: implement `McpHandler::call_tool_response` returning `ToolCallResponse::from(output).with_image("image/png", png_base64)`. Keep HTTP `/mcp` read-only by default (11 read tools plus the viewer-only `cad_focus` and `cad_viewer_state`); `cad serve --mcp-allow-write` is the only opt-in to the 4 write tools `cad_markup_add`, `cad_export`, `cad_sanitize`, and `cad_edit`. `cad mcp` offers the same 11 read + 4 write tools, and `--read-only` leaves the 11. An MCP tool call never opens a tab: the `LiveViewerBridge` of `cad serve` only looks up open tabs and pushes to the in-memory agent feed.
- **Live viewer bridge (`cad_focus`, `cad_viewer_state`)**: `cad_focus` is 2D (`file` required, optional `layout`/`bbox`/`rotation` in clockwise degrees, output keys `focused`/`file`/`note` as in v0.9) or 3D (`camera_3d`, a `deny_unknown_fields` `Camera3d`, never mixed with `layout`/`bbox`/`rotation`); `capture: true` is 3D only and is awaited after `spawn_blocking`, since the browser draws the frame and posts it to `POST /api/agent-capture/{seq}` (`image/png`, 4 MiB). Keep `in_flight`, `last_poll`, and `pending_captures` inside the one `Mutex<FeedState>`; a capture fails at once with `no_viewer` unless a long poll is waiting or ended under 3 s ago, and `AgentFeed::close()` drops what is pending. `cad_viewer_state` and `capture` show `/mcp` clients the 3D tabs open in the browser, including uploads from outside `--root`. `PAGE_CSP` stays `default-src 'self'`: the BYOK agent (`web/agent-byok.js`) is for the WASM build only, whose `CAD_CSP` in `scripts/build-web.mjs` names the 3 LLM API origins.
- **Tables (`cad tables`, `cad_tables`, `tables_xlsx`)**: `tables::extract_tables` reads bounds, so give it an indexed drawing (`load_drawing` / `load_drawing_bytes`, never `load_raw`). A drawing without tables has no workbook: `"no tables were detected in this drawing"` (HTTP 400). `cad_tables` lists summaries, and with `table: i` pages `grid` rows under the 32k response cap (`GRID_CHARS`) with `merges` in rows and columns of the whole table; `workspace::table_page_json` is the one pager behind it, `GET /api/table`, and `WasmEngine::table_json`. Every `.xlsx` cell is exact text.
- **Sanitize (`cad sanitize`, `cad_sanitize`)**: native only (no WASM binding). Go through `sanitize::write_sanitized`, which never replaces an existing output and keeps the extension of the input.
- **Diff DOCX (`cad diff --docx`, `diff_docx`)**: reuse `ReportOptions`. The viewer and WASM export pass quantity deltas in meters like `diff_xlsx`; `cad diff --docx` honors `--out-unit`, and MCP `cad_export` does so when `out_unit` is given.
- **Versions & notices**: `Cargo.toml` holds the version. After a bump run `node scripts/sync-version.mjs` (`package.json`, `npm/cad-*/package.json`, `server.json`; LF JSON, compared byte for byte by `--check`) and hand-bump `crates/cad-wasm/Cargo.toml` with `Cargo.lock`. `THIRD_PARTY_NOTICES.md` is the one notices file; `cad serve` and the web build keep serving it at `/THIRD_PARTY_NOTICES.txt`.
- **Dependencies**: keep `Cargo.toml` lean; unused crates fail `cargo machete`, and advisories/licenses are checked by `cargo deny` (`deny.toml`).
- **Commits**: use Conventional Commits (`feat:`, `fix:`, `perf:`, `refactor:`, `docs:`, `ci:`, `chore:`).

# Agent & Contributor Guidelines

Guidelines for humans and coding agents working in `BiteFoundry/cad`.

## Local verification (run before committing)

```sh
cargo fmt --all -- --check
cargo check --locked --workspace --all-targets
cargo clippy --locked --workspace --all-targets -- -D warnings
cargo test --locked --workspace --all-targets
cargo clippy --locked -p cad -p cad-wasm --lib --target wasm32-unknown-unknown -- -D warnings
cargo deny --workspace check
cargo machete
```

## Architecture & hygiene rules

- **Toolchain**: pinned via `rust-toolchain.toml` (`1.99.1`). Do not bypass `cargo fmt` or add crate-wide `#![allow(...)]`. `unsafe_code = "forbid"` is crate-enforced.
- **Shared crates**: reuse `BiteFoundry/bitefoundry-kit` (`v0.15.6`) and `BiteFoundry/bitefoundry-ooxml` (`v0.20.3`); do not duplicate MCP framing, HTTP security middleware, `path_scope`, atomic file writes, or OOXML writers.
- **Parser boundaries**: use `acadrust =0.6.9` with `default-features = false, features = ["parallel"]`, `DwgReadOptions::without_roundtrip_data()`, and `model_space_entities()`. Never call `acadrust::entities::Insert::explode` or enable the `render` feature (pulls `wgpu`). Do not trust `Insert::bounding_box()` or `LwPolyline::bounding_box()` for bulge/block extents; compute exact bottom-up bounds in `geom.rs`/`spatial.rs`.
- **Geometry & effective style**: resolve `Layer 0` and `ByBlock` inheritance once during traversal into effective style shared by Diff, Takeoff, Render, and Pick. Compute closed-loop areas in local coordinates (`p - p0`) before multiplying by `|det(A)|`. Handle `bulge` reversal, reflection (`det(A) < 0`), non-uniform scaling, and `HatchStyle` (`Normal`/`Outer`/`Ignore`) explicitly.
- **XLSX batching (`bitefoundry-xlsx v0.20.3`)**: rename `Sheet1` to `Summary`, then separate edits into three calls — (1) structure (`apply_in_memory`), (2) pure `XlsxEdit::Set` values (`apply_in_memory`), and (3) range `XlsxEdit::Format` + `XlsxEdit::Columns` + `XlsxEdit::Freeze` (`apply_edits_save`). Never interleave `Set` with per-row `Format`.
- **DOCX images (`bitefoundry-docx v0.20.3`)**: follow exact edit order — `SetPageSetup` (A4, 15 mm left/right margins) → `InsertTable` → `SetTableLayout` (`col_widths_dxa: Some(vec![5102, 5102])`) → `TableAddRow` → `InsertInlineImage` at the cell paragraph path. Pre-crop drawing views with `tiny-skia`, resize field photos to max 1600 px JPEG, and pass aspect-ratio-preserving `width_emu`/`height_emu` (`1 mm = 36,000 EMU`).
- **Sidecar & coordinates**: keep CAD geometry and `.cad-markup.json` coordinates in model-space `f64` with explicit unit (`mm` default when `$INSUNITS == 0`). Never store normalized bounding-box coordinates or base64 photo data URLs. Protect sidecar writes across `cad serve` and `cad mcp` processes with ETag (`If-Match` / `If-None-Match: *`), a separate fixed lock file (`<drawing_stem>.cad-markup.lock` via std `File::lock()`) around `re-read → ETag verify → write_atomic_no_follow`, and photo directory confinement (`PathScope`).
- **MCP images & HTTP policy**: implement `McpHandler::call_tool_response` returning `ToolCallResponse::from(output).with_image("image/png", png_base64)`. Keep HTTP `/mcp` read-only by default (10 read tools plus the viewer-only `cad_focus`); `cad serve --mcp-allow-write` is the only opt-in to `cad_markup_add` and `cad_export`. An MCP tool call never opens a tab: the observer only looks up open tabs and pushes to the in-memory agent feed.
- **Dependencies**: keep `Cargo.toml` lean; unused crates fail `cargo machete`, and advisories/licenses are checked by `cargo deny` (`deny.toml`).
- **Commits**: use Conventional Commits (`feat:`, `fix:`, `perf:`, `refactor:`, `docs:`, `ci:`, `chore:`).

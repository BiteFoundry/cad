# Plan — BiteFoundry CAD v0.15 (Phase 1: Real-World DWG/DXF Fidelity & Plotting — CTB, XREF/Wipeout/Image, SHX/BigFont)

> **Goal:** Close the three biggest real-world DWG/DXF fidelity gaps against AutoCAD — (1) `.ctb` color-based plot style rendering & PDF export, (2) folder/directory `XREF` synthesis + `WIPEOUT` masking + `RASTER_IMAGE` underlays, and (3) pure-Rust `.shx` vector fonts including Korean BigFont (`whgtxt.shx`/`ghs.shx`) — reusing `acadrust 0.6.9` (`plot_style`, `code_page`) and `image 0.25` with **zero new Cargo crates** and **zero bundled copyrighted fonts**.
> **Size:** Core about **1,650 lines** across 3 clean waves (PlotStyle ~320 lines, XREF/Wipeout/Image ~580 lines, SHX/BigFont ~550 lines, Web/WASM ~200 lines; stop line `3 × N = 4,950 lines`, tests excluded).
> **Don't:** No new Cargo crates (`acadrust::plot_style::PlotStyleTable`, `acadrust::io::dxf::code_page`, `image 0.25`, `krilla 0.8` `raster-images` are already in `Cargo.toml`); no enabling `acadrust`'s `render` feature (`wgpu`/`fontdue`); no `.stb` named plot styles in v0.15 (deferred to §4); no bundling proprietary Autodesk `.shx` or `.ctb` files; no reading external files outside `PathScope` or the user's opened folder; no calling deprecated `Wipeout::is_frame_visible()`; no breaking existing `CADV` v1 payloads when no wipeouts or plot styles are active.
> **Done when:** All acceptance criteria in §5 pass: unit & integration tests cover CTB color+lineweight+screening (bypassing `paper_ink`/`adjustCadColor`) in PDF/PNG/CADV, cycle-safe XREF resolution with nested block-index remapping + unresolved XREF reporting, `WIPEOUT` ordered masking in CADV/PNG/PDF, sidecar `RASTER_IMAGE` drawing, and `shapes`/`unifont`/`bigfont` SHX stroke layout; all `AGENTS.md` verification gates (including `wasm32-unknown-unknown` clippy) pass; and Aside browser QA verifies Light/Dark plot preview, PDF export, and folder XREF/image loading with `consoleErrors: []`.
> **Objections:** One section per worker report with `file:line` evidence.

---

## 0. Search-First Findings (Verified Against `Cargo.toml` & `acadrust =0.6.9`)

1. **CTB Codec & Legacy Code-Page Encoder Already Exist in `acadrust 0.6.9` (Default Features)**:
   - `acadrust::plot_style::PlotStyleTable::from_bytes(name, raw)` parses binary `.ctb` tables and exposes `resolve_color(aci)`, `resolve_lineweight(aci)`, and `resolve_screening(aci)` (`acadrust/src/lib.rs:243`, `plot_style.rs:130,172,195,214`) — **REUSE directly**.
   - `acadrust::io::dxf::code_page::{encoding_from_code_page, LegacyEncoding}` (`acadrust/src/io/dxf/mod.rs:22`, `code_page.rs:142,196`) is already public — **REUSE** to encode Unicode `EntityKind::Text` strings into CP949/EUC-KR 2-byte indices for Korean BigFont `.shx` lookup with zero new crates!
   - **ACI gap verified (`src/model.rs:95-101,152-169`, `src/load.rs:79-89,583-586`)**: `RawStyle`, `LayerDef`, and `EffectiveStyle` currently flatten ACI `1..=255` to `Rgba` immediately, discarding the ACI needed for CTB lookup. Adding `pub aci: Option<u8>` preserves exact ACI through `Layer 0`/`ByBlock` inheritance without altering `ColorSpec::Fixed(Rgba)`.
2. **XREF, `WIPEOUT`, and `RASTER_IMAGE` Are Already Parsed by `acadrust 0.6.9`**:
   - Verified in `acadrust-0.6.9` & `src/sanitize.rs:225,241,248`: `block_record.xref_path`, `EntityType::Wipeout`, `CadDocument::wipeout_frame()` (`document.rs:2344`), `Wipeout::world_boundary_vertices()` (`entities/wipeout.rs:309-318`), `EntityType::RasterImage`, `ObjectType::ImageDefinition`, and `Layout.plot_style_sheet` (`sanitize.rs:214-216`).
   - `image 0.25` (`jpeg`, `png`) and `krilla 0.8` (`raster-images`) are already in `Cargo.toml:22-23`.
3. **SHX Stroke Fonts (`acadrust/src/render/shx.rs:14,143`)**:
   - `acadrust`'s `ShapeFont` is `pub(crate)` behind `#[cfg(feature = "render")]` (`wgpu`) and omits `"bigfont"` headers.
   - **Decision: BUILD a lean, WASM-safe `src/shx.rs`** supporting `shapes 1.0`, `unifont 1.0`, and `bigfont 1.0` using user-supplied `.shx` files only.

---

## 1. Frozen Contracts

### 1.1 Track 1A — Color-Based Plot Styles (`CTB`) (`src/plot_style.rs`, `src/model.rs`, `src/load.rs`, `src/render.rs`, `src/pdf.rs`)

1. **Single Frozen ACI Representation (`src/model.rs`, `src/load.rs`, `src/spatial.rs`)**:
   - Keep `ColorSpec::Fixed(Rgba)` UNCHANGED. Add `pub aci: Option<u8>` to `RawStyle` (`Default` = `None`), `LayerDef`, and `EffectiveStyle`.
   - `resolve_effective_style` (`src/spatial.rs:656-660`) propagates `aci` alongside `rgba` through `Layer 0` and `ByBlock`. TrueColor (`Color::Rgb`) entities carry `aci: None` so CTB never overrides TrueColor (matching AutoCAD).
   - Capture `Layout.plot_style_sheet` (`Option<SmolStr>`) on `LayoutSpace` so `/api/info` can surface a drawing's default `.ctb` name when present.
2. **Plot Style Spec & Application (`src/plot_style.rs`)**:
   ```rust
   #[derive(Debug, Clone, Default)]
   pub enum PlotStyleSpec {
       #[default]
       None,
       Monochrome, // ACI 1..=255 -> #111827, keep object lineweight; TrueColor untouched
       Grayscale,  // ACI 1..=255 -> BT.601 luminance gray, keep object lineweight
       Table(Arc<acadrust::plot_style::PlotStyleTable>),
   }
   ```
   - `load_ctb_bytes(name: &str, bytes: &[u8]) -> Result<PlotStyleSpec>`: refuses `.stb` plainly (`"named STB plot styles are not supported yet; upload a .ctb table"`), ensures `.ctb` suffix on `name` before calling `PlotStyleTable::from_bytes`.
   - `apply_plot_style(style: &EffectiveStyle, spec: &PlotStyleSpec, paper_bg: Rgba) -> (EffectiveStyle, bool)`:
     - Returns `(resolved_style, is_plot_styled)`.
     - For `Table(t)` when `style.aci` is `Some(aci @ 1..=255)`: resolves `color` via `t.resolve_color(aci)` (fallback to `style.rgba`), blends with `t.resolve_screening(aci)` toward `paper_bg` (`out = c * screen + bg * (1 - screen)`), and applies `t.resolve_lineweight(aci)` when `Some(mm)`.
   - **Theme ink bypass & Plot Preview paper ground (critical for screening & dark-mode fidelity!)**:
     - When `is_plot_styled` is `true`, **`src/pdf.rs:269` skips `paper_ink(...)`**, **`src/render.rs` skips `theme.ink(...)`** (using `paper_bg = Rgba::WHITE` in `CADV` and PDF), and **`CADV` sets header `flags` bit 1 (`CADV_FLAG_PLOT_STYLE = 0x0002`; bit 0 remains `diff_mode`!)** so `web/app.js:462-466` `cssColor` skips `adjustCadColor` AND renders `#canvas` + `STYLE_MASK` wipeouts on `#fbfbf8` paper white even in Dark Mode (so Monochrome `#111827` and 20% screened gray stay legible in both themes!).
3. **CLI, Serve, WASM & Web Wiring**:
   - `PdfOptions` (`src/pdf.rs`), `PngOptions` & `ViewportQuery` (`src/render.rs`) add `plot_style: PlotStyleSpec` (updating all `ViewportQuery`/`PngOptions`/`PdfOptions` literals cleanly in Wave 2).
   - CLI (`src/main.rs`): add `--ctb <monochrome|grayscale|path/to/file.ctb>` on existing `Pdf`, `Render`, and `Serve` subcommands (`src/main.rs:95,107,152`).
   - HTTP (`src/serve.rs`) & WASM (`crates/cad-wasm/src/lib.rs`, `web/wasm-worker.js`): `POST /api/plot-style` (upload `.ctb` keeping `.ctb` name in `name`), plus optional `plot_style` query param on `/api/viewport` and `/api/export`.
   - Web UI: Plot Style `<select>` (`Color`, `Monochrome`, `Grayscale`, uploaded `.ctb` tables + `Upload .ctb...`) inside `#export-menu` and a crisp `6px` chamfered `Plot` preview toggle button in `.toolstrip` (`DESIGN.md` compliant).

### 1.2 Track 1B — Ordered `WIPEOUT` Masking, Folder `XREF` Synthesis & `RASTER_IMAGE` (`src/model.rs`, `src/load.rs`, `src/render.rs`, `src/pdf.rs`, `web/cadv.js`)

1. **`WIPEOUT` Geometry & Draw-Order Contract**:
   - Add `pub wipeout_frame: i16` on `Drawing` (from `doc.wipeout_frame()` at `acadrust/src/document.rs:2344`: `0` = off, `1` = visible & plotted, `2` = visible in viewer only; NEVER call deprecated `Wipeout::is_frame_visible()`!).
   - Add `EntityKind::Wipeout { boundary: Box<[Point]> }` in `src/model.rs`.
   - In `src/load.rs`: call `wipeout.world_boundary_vertices()` (`acadrust/src/entities/wipeout.rs:309-318`); when `clip_type == WipeoutClipType::Rectangular` (2 diagonal corners), expand the 2 normalized clip vertices to 4 rectangle corners BEFORE applying `insertion_point` + `u_vector`/`v_vector`!
   - `src/diff.rs` & `src/takeoff.rs`: ignore `Wipeout` and `RasterImage` in geometric diff and length/area takeoff (0 length, 0 area, no spurious diff churn).
   - **PNG & PDF ordered masking (`src/render.rs:708-749`, `src/pdf.rs:848-893`)**: split the entity stream into chronological runs at each `Wipeout`; flush the current run (`fills → strokes → texts`), paint the wipeout's opaque background polygon (plus frame stroke when `wipeout_frame == 1` in PDF/PNG or `wipeout_frame != 0` in viewer), then start the next run!
   - **Frozen `CADV` v1 Wire Extension (`src/render.rs` + `web/cadv.js`)**:
     - Keep `HEADER_BYTES = 48` and ALL existing offsets (`styles`, `segs`, `fills`, `texts`) 100% unchanged!
     - Header offset `6..8` (`flags: u16`): bit `0` (`0x0001`) stays `diff_mode`; bit `1` (`0x0002`) = `CADV_FLAG_PLOT_STYLE`.
     - Style offset `9` (`diffState: u8`): low 4 bits (`diffState & 0x0F`) = existing `DiffStatus` (`0..4`, zero break on `cadv.js:108` or `tests/m3_render.rs:623,1125-1127`); bit `7` (`0x80`) = `STYLE_MASK` (client fills this polygon with `#fbfbf8` when `flags & 2`, else current theme `--ground` background color!).
     - Header offset `44..48` (`passCount: u32`, previously unused zero bytes at `src/render.rs:1369`): when `0`, client uses existing `paperStyleStart` behavior (100% backwards-compatible!). When `passCount > 0`, `passCount` `u32` exclusive style-index boundaries (`[b0, b1, ..., b_{k-1}]`, including `paperStyleStart` when a layout has Paper Space splits!) are appended strictly AFTER the `texts` section; `drawCadv` iterates `[0..b0]`, `[b0..b1]`, ..., `[b_{k-1}..styleCnt]`, drawing `fills → segments → texts` per pass so each wipeout's mask fill cleanly covers all prior runs' lines & text!
2. **Closure-Based Folder/Directory `XREF` Resolver with Block-Index Remapping (`src/load.rs`, `src/workspace.rs`, `src/serve.rs`, `crates/cad-wasm/src/workspace.rs`)**:
   - External file lookup uses a simple closure `resolve: &mut dyn FnMut(&str) -> Option<(String, Arc<[u8]>)>` (matching `read_photo` precedent in `src/workspace.rs:507-517`, WASM-safe with zero `std::fs` inside `load.rs`!):
     - **Native (`cad serve` / CLI)**: resolves relative path against the drawing's directory, then basename in that directory — **strictly confined by `PathScope`** (`src/serve.rs:308-309`; any `..` or absolute path escaping root returns `None`!). Single uploaded files pass a no-op resolver.
     - **WASM / Folder uploads**: extend folder upload filters (`web/app.js:2554`, `src/workspace.rs:615-623`, `src/serve.rs:515-517`, `crates/cad-wasm/src/workspace.rs:293`) to accept sidecar `.ctb`, `.shx`, `.png`, `.jpg`, `.jpeg` files into a separate `sidecars: HashMap<String, Arc<[u8]>>` map (never creating drawing tabs for sidecars!). Folder XREF resolution checks `files` by relative path then case-insensitive basename.
   - **Block-index remapping for nested `INSERT`s inside XREFs**:
     - Track `visited: HashSet<String>` (cycle guard; no arbitrary depth cap).
     - When `block_record.xref_path` resolves to an external `CadDocument`:
       1. Merge external layers into host `drawing.layers` prefixed `"{xref_name}|{layer_name}"` (matching AutoCAD!).
       2. Register ALL non-layout blocks of the external `CadDocument` into host `drawing.blocks` under unique names `"{xref_name}|{inner_block}"`, building a local `ext_block_index: HashMap<SmolStr, u32>` pointing to their new host indices!
       3. Translate external Model Space entities using `ext_block_index` (so nested `INSERT`s inside the XREF resolve to their own remapped blocks and NEVER drop or collide with host blocks!) into the host `BlockDef` for `block_record.name`.
     - Missing XREFs record `UnresolvedXref { block: SmolStr, path: SmolStr }` in `drawing.unresolved_xrefs` and expose in `/api/info`!
3. **`RASTER_IMAGE` Underlays (`src/model.rs`, `src/load.rs`, `src/render.rs`, `src/pdf.rs`, `web/app.js`)**:
   - Add `pub struct EmbeddedImage { pub name: SmolStr, pub mime: &'static str, pub bytes: Arc<[u8]>, pub width_px: u32, pub height_px: u32 }` and `EntityKind::RasterImage { origin: Point, u_vec: Point, v_vec: Point, size_px: (u32, u32), clip: Option<Box<[Point]>>, image_id: u32 }`.
   - `src/load.rs` resolves `ImageDefinition.file_name` through the same `resolve` closure (validating PNG/JPEG dimensions via `image 0.25`; missing images recorded in `drawing.unresolved_images: Vec<SmolStr>`).
   - `src/pdf.rs`: embeds PNG/JPEG via `krilla::image::Image` with affine transform & clip path.
   - `src/render.rs`: decodes into `tiny_skia::Pixmap` and draws under linework (skipping cleanly on allocation failure per `render.rs:669-679`).
   - HTTP/WASM/Web: expose `GET /api/image/{tab}/{id}` (and `WasmEngine::image_bytes` + `web/wasm-worker.js` route) plus `/api/info` `images` array (`[{ id, origin, u_vec, v_vec, size_px, clip }]`) so `web/app.js` draws decoded `ImageBitmap`s on `#canvas` underneath `drawCadv`!

### 1.3 Track 1C — Pure-Rust SHX & Korean BigFont Vector Font Engine (`src/shx.rs`, `src/load.rs`, `src/render.rs`, `src/pdf.rs`)

1. **Text Style Capture (`src/model.rs`, `src/load.rs`)**:
   - Add `pub struct TextStyleDef { pub font_file: SmolStr, pub big_font_file: SmolStr, pub width_factor: f64 }` and `pub text_styles: BTreeMap<SmolStr, TextStyleDef>` on `Drawing`.
   - Add `pub text_style: Option<SmolStr>` on `EntityKind::Text` (updating existing struct literals cleanly in Wave 1).
2. **SHX Parser & Stroke Layout (`src/shx.rs` — Zero New Crates, WASM-Safe)**:
   - Supports the 3 AutoCAD binary SHX headers: `AutoCAD-86 shapes 1.0`/`1.1`, `AutoCAD-86 unifont 1.0`, and `AutoCAD-86 bigfont 1.0` (lead-byte range table + 2-byte glyph directory).
   - Unicode → BigFont 2-byte lookup reuses `acadrust::io::dxf::code_page::encoding_from_code_page(&code_page)` (`LegacyEncoding::encode`), defaulting to `"ANSI_949"` when `code_page` is empty/UTF-8 so Korean `whgtxt.shx`/`ghs.shx` resolve Hangul codepoints with zero new crates!
   - Supports standard AutoCAD vector pen opcodes (`0x00`..`0x0E` + length-direction vector bytes, with subshape recursion guard of 16).
   - Frozen layout output struct (zero `crate::` imports inside `src/shx.rs` so `tests/v15_shx.rs` compiles cleanly via `#[path]`!):
     ```rust
     pub struct ShxStrokes {
         pub segments: Vec<((f64, f64), (f64, f64))>, // local coords: baseline Y=0, X in [0..width]
         pub width: f64,
         pub ascent: f64,
     }
     ```
     so `src/render.rs` and `src/pdf.rs` apply exact `TextAlign` (Left/Center/Right, Baseline/Bottom/Middle/Top) and multi-line MText line-pitch offsets!
   - Global `ShxRegistry` (`static SHX: LazyLock<RwLock<HashMap<String, Arc<ShxFont>>>>`, matching `src/fonts.rs:22`), populated by folder auto-discovery, `cad serve` `POST /api/fonts/shx`, and `WasmEngine::register_shx(name, bytes)`.
   - `shape_text_strokes(text: &str, height: f64, width_factor: f64, font_file: &str, big_font_file: &str, code_page: &str) -> Option<ShxStrokes>`: returns `Some(strokes)` only when the required `.shx` (or `.shx` + `big_font_file`) is registered; returns `None` otherwise so existing `cosmic-text` TTF (`cad-kr.ttf`) handles all unprovided fonts silently (no noisy missing-SHX warnings!).

---

## 2. Parallel & Staged Execution Ownership (3 Disjoint Waves — Zero Overlap)

- **Wave 1 (Parallel — Disjoint Modules, `--all-targets` Green at Wave End)**:
  - `V015-W1-Shx`: `src/shx.rs` (new: zero `crate::` imports; `shapes`/`unifont`/`bigfont` parser, `ShxStrokes`, `ShxRegistry`, `acadrust::io::dxf::code_page` Unicode→legacy encoding) + `tests/v15_shx.rs` (compiles & tests `src/shx.rs` standalone via `#[path = "../src/shx.rs"]`).
  - `V015-W1-ModelPlot`: `src/lib.rs` (`pub mod plot_style;`), `src/plot_style.rs` (new), `src/model.rs` (`aci`, `text_style`, `Wipeout`, `RasterImage`, `EmbeddedImage`, `UnresolvedXref`, `TextStyleDef`, `wipeout_frame`, `LayoutSpace.plot_style_sheet`), `src/spatial.rs`, `src/geom.rs`, `src/diff.rs`, `src/takeoff.rs`, `src/load.rs` (ACI, `text_style`, `Wipeout`, `RasterImage`, closure `XREF` resolver with block-index remapping), plus minimal stub match arms / struct literal updates ONLY in `src/render.rs:557`, `src/pdf.rs:945`, `src/tables.rs:921-928`, `tests/m1_geom_spatial.rs`, `tests/m1_loader_corpus.rs`, `tests/m2_diff.rs`, `tests/m2_pdf.rs`, `tests/m3_render.rs`.
- **Wave 2 (Rust Pipeline & WASM Bindings — After Wave 1 Merges)**:
  - `V015-W2-RustPipe` (ordered internally: 1. wire `pub mod shx;` + `plot_style` field & SHX into `render.rs`/`pdf.rs`, updating `ViewportQuery`/`PngOptions`/`PdfOptions` literals in `src/main.rs`, `src/report.rs`, `src/workspace.rs`, `tests/m3_render.rs`, `tests/m3_serve.rs`; 2. wipeout pass splitting + `CADV` `passCount`/`STYLE_MASK`/`CADV_FLAG_PLOT_STYLE` (bit 1) + `RasterImage` draw; 3. `workspace.rs` sidecars + `serve.rs` `PathScope` resolver/routes + `main.rs` `--ctb` + `crates/cad-wasm/` + `tests/v15_fidelity.rs`).
- **Wave 3 (Web UI & WASM Worker — After Wave 2 Freezes APIs)**:
  - `V015-W3-WebUI`: `web/cadv.js`, `web/cadv.test.mjs`, `web/wasm-worker.js`, `web/app.js`, `web/index.html`, `web/styles.css`, `web/i18n.js`.

---

## 3. Added Guards (Anti-Defensive-Build Audit)

| Guard | What the user does, in ordinary use, that reaches it | User sees |
|---|---|---|
| XREF `visited` cycle guard | Opens a folder where `A.dwg` XREFs `B.dwg` which XREFs `A.dwg` | Drawing opens cleanly; cycle breaks once without hang |
| Native `PathScope` check on XREF / image / SHX paths | Opens a DWG containing `C:\external\secret.png` or `..\..\other.dwg` | Paths outside `--root` are skipped; reported in unresolved list |
| SHX subshape recursion guard (16) | Uploads a malformed `.shx` file | Falls back cleanly to TTF text instead of stack overflow |
| Reject `.stb` upload with plain message | Uploads an `.stb` file instead of `.ctb` | Clear message stating only `.ctb` is supported in v0.15 |

---

## 4. Left Out, and the Result

- **Named plot-style tables (`.stb`)**: omitted in v0.15 — only `.ctb` color-based plot styles (plus built-in `monochrome`/`grayscale`) are supported; `.stb` uploads return an explicit error.
- **`SortEntitiesTable` (`DRAWORDER`)**: omitted — `Wipeout` masking follows entity file order (`spatial::walk_viewport`).
- **SVG `Wipeout` draw-order splitting (`render_drawing_svg`)**: omitted — viewer (`CADV`), PNG, and PDF split runs at wipeouts; SVG emits wipeout inside its layer group.
- **Bundling copyrighted `.shx`/`.ctb` files & noisy missing-SHX alerts**: omitted — users supply `.shx`/`.ctb` via folder or upload; unprovided SHX fonts silently fall back to `cosmic-text` TTF.
- **`Ole2Frame` rendering**: omitted — reported honestly in `skipped_types`.

---

## 5. Acceptance Criteria & Verification

1. **Rust Unit & Integration Tests**:
   - `plot_style`: `.ctb` binary parse, monochrome ACI→black, 20% screening producing light gray (NOT darkened by `paper_ink`!), mm lineweight override, and TrueColor bypass in PDF, PNG, and `CADV` (`flags & 2`).
   - `xref/wipeout/image`: folder load resolves sibling DXF XREF with `xref|layer` prefix and remapped nested `INSERT` blocks, breaks circular XREF cleanly, reports missing XREF, masks underlying geometry under `WIPEOUT` in CADV (`passCount` + `STYLE_MASK`), PNG, and PDF, and draws sidecar PNG `RasterImage` in PDF and PNG.
   - `shx`: decodes `shapes 1.0`, `unifont 1.0`, and `bigfont 1.0` (Korean CP949 via `acadrust::io::dxf::code_page`) into aligned `ShxStrokes`, and verifies against at least one real `.shx` font file if supplied during manual QA (falling back to TTF when absent).
2. **Full `AGENTS.md` Verification Gate**:
   - `node scripts/sync-version.mjs --check`
   - `cargo fmt --all -- --check`
   - `cargo check --locked --workspace --all-targets`
   - `cargo clippy --locked --workspace --all-targets -- -D warnings`
   - `cargo clippy --locked -p cad -p cad-wasm --lib --target wasm32-unknown-unknown -- -D warnings`
   - `cargo nextest run --workspace --locked --all-targets`
   - `cargo deny --workspace check && cargo machete`
   - `node --test web/*.test.mjs && node scripts/build-web.mjs`
3. **Live Aside Browser QA (`1440×900` & `390×844`, Light & Dark, `consoleErrors: []`, `overflowPx: 0`)**:
   - Switch Plot Style (`Color` → `Monochrome` → uploaded `.ctb` with screening) → verify live canvas respects `CADV_FLAG_PLOT_STYLE` (screening not darkened) & monochrome/CTB PDF downloads cleanly.
   - Open a multi-file folder with XREF + `WIPEOUT` + PNG underlay + `.shx` → verify composed rendering, masked wipeout region, and 0 console errors.

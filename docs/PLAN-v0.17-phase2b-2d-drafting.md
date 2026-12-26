# Plan — BiteFoundry CAD v0.17 (Phase 2B: Real-World 2D Drafting Completion — Solvers, Dimensions, Properties/Layers & DWG Export)

> **Goal:** Upgrade BiteFoundry CAD from basic 2D editing (`v0.16`) to everyday AutoCAD LT 2D drafting parity: add 8 geometric modification solvers (`OFFSET`, `TRIM`, `EXTEND`, `FILLET`, `CHAMFER`, `STRETCH`, `JOIN`, `BREAK`), `EXPLODE` & `ARRAY`, independent `DIMENSION` creation (`DIMLINEAR`, `DIMALIGNED`, `DIMRADIUS`, `DIMDIAMETER`) with fresh `*D` display-block generation (unlocking transforms & grips on those 4 dimension types), `HATCH` creation with real built-in `HatchPatternLine` definitions, **Properties (`Ctrl+1`)** + **Layer Manager (`LA`)** + **`MATCHPROP (MA)`**, and non-destructive native **`.dwg` export** via `acadrust::DwgWriter` — with **zero new Cargo crates or npm packages**.
> **Prerequisite Base:** The merged **`v0.16` Wave 2 integration commit** on `main` (which lands `TabCore.edit`, `ExportKind::ModifiedDxf`, `/api/edit*`, `/api/grips`, `/api/select-box`, `/api/query`, MCP `cad_edit`, BYOK `cad_query`/`cad_edit`, `tab.editQueue` + unit-change `edit.doc` preservation, and `cadlint-preview/functions/api/demo-agent.js` `MAX_TOOLS = 14`). Before launching `v0.17` Wave 1, the coordinator commits `#[path = "edit_geom.rs"] mod edit_geom;` and `#[path = "edit_annot.rs"] mod edit_annot;` hooks in `src/edit.rs` with empty stub files so both parallel Rust workers compile and test cleanly with zero file overlap.
> **Size:** Honest total implementation about **2,500 lines** non-test (core solvers ~850 + core annot/dim/props/dwg ~650 + Rust/WASM/HTTP/MCP wiring ~380 + Web UI ~620; stop line **4,140 lines**, tests excluded — stop and cut or split before crossing it; never trim §3 protections or tests to fit).
> **Don't:** No new Cargo crates or npm packages; no overwriting original `.dwg`/`.dxf` files in place; no removing `DwgReadOptions::without_roundtrip_data()` (`AGENTS.md` boundary); no silently dropping unsupported entities on DWG write or substituting DXF on error; no silently deleting an un-explodable entity when `explode_entity` returns empty; no downgrading unknown hatch pattern names to `SOLID`; no extra top-level BYOK tools (keep all ops inside the single flat `cad_edit` tool, total 13 tools); no breaking any of the 16 `sync-cad-v011.mjs` anchors; no shared `CARGO_TARGET_DIR` across parallel Rust worktrees; no Paper Space `MVIEW` editing, `BEDIT`, true wall-tracking associative dimensions (`AssocDimensionAssociation`), or external `.pat` file loading (all deferred cleanly to `v0.19`).
> **Done when:** All acceptance criteria in §5 pass: Rust unit & integration tests verify all 19 new `EditOp`s, `Dimension` (`Linear`/`Aligned`/`Radius`/`Diameter`) transforms + independent `*D` copy blocks, `DwgReader::read_with_stats()` reload with `recovered_errors == 0 && skipped_source_records == 0`, native `cad serve` + `cad-wasm` DWG export & reload, MCP + BYOK flat `cad_edit` (validating serialized Gemini schema), full `AGENTS.md` gates, `sync-cad-v011.mjs` anchor check, and live Aside QA with `consoleErrors: []`.
> **Objections:** One section per worker report with `file:line` evidence.

---

## 0. Search-First Findings (Verified Against `acadrust =0.6.9` & `v0.16`)

1. **`CadDocument::explode_entity` (`acadrust/src/document.rs:3722-3777`, `document/explode.rs:345-403,570-603`)**:
   - Compiles on both native and `wasm32-unknown-unknown`.
   - Returns an **empty `Vec`** for non-explodable entities (`LINE`, `CIRCLE`, `MINSERT`, `XREF`, non-explodable blocks) — callers MUST check `!children.is_empty()` before removing the original!
   - For `INSERT`, `explode_entity` already allocates fresh handles and rewires `xdictionary`, `ATTRIB`, and `SEQEND` — insert returned children directly via `doc.add_entity` (do NOT pass them through `clone_entity_fresh`!).
2. **`DwgWriter` (`acadrust/src/io/dwg/dwg_writer.rs:44-88,185-260,347-395`)**:
   - `DwgWriter::write_to_vec(&doc)` writes using `doc.version` and compiles on both native and `wasm32-unknown-unknown`.
   - `DwgWriter::write_diagnostics(&doc)` reports **only** `unnamed-table-record` warnings (empty on R12; does NOT report omitted entities!). Unsupported Arch/SPDS/Unknown entities without compatible roundtrip data return `Err` from `write_to_vec`.
   - `DwgReader::read()` discards recovery stats; tests MUST use `DwgReader::read_with_stats()` (`acadrust/src/io/read.rs:104-119`) and verify `recovered_errors == 0 && skipped_source_records == 0`.
3. **Dimensions & `*D` Display Blocks (`acadrust/src/entities/dimension.rs`, `entities/modification/explode/dimensions.rs:4-83,235-286,513-535`, `tables/block_record.rs:84-102`, `fields.rs:3322-3349`)**:
   - `DimensionLinear`, `DimensionAligned`, `DimensionRadius`, `DimensionDiameter` exist in `acadrust =0.6.9`.
   - `explode_entity` on a `Dimension` prefers its existing `block_name` (`document.rs:3738-3766`); passing a clone with `block_name = ""` reuses `acadrust`'s style/text/arrow generator cleanly without echoing stale `*D` geometry (supplementing Radius/Diameter arrowheads).
4. **Hatch & Linetype Tables (`acadrust/src/entities/hatch.rs:303-394,548-615`, `tables/layer.rs:152-221`, `types/color.rs:31-72`, `types/line_weight.rs:50-79`)**:
   - `HatchPattern::new(name)` initializes `lines: Vec::new()` — `AddHatch` must populate real `HatchPatternLine` entries for supported named patterns.
   - `Color::ByLayer` is ACI `256` (outside `u8`), `LineWeight` uses exact discrete DWG values (`0.00 mm`..`2.11 mm`, `ByLayer`, `ByBlock`, `Default`), and `LTYPE` table entries must exist so DWG writes valid `linetype_handle`s.

---

## 1. Frozen Contracts

### 1.1 Track A — Pure 2D Geometric Solvers (`src/edit_geom.rs`, submodule of `src/edit.rs`)
All handle-bearing inputs (`target`, `first`, `second`, `cutting_edges`, `boundary_edges`) pass through `super::resolve_all` (ATTRIB → owning INSERT promotion, dedup, Model Space check). Planar entities (`LwPolyline`, `Circle`, `Arc`) project WCS pick points into their entity OCS (`±Z` normals and `elevation` preserved); tilted non-XY OCS curves are refused plainly instead of corrupting projected ellipses into XY circles. Exact line–line, line–circle/arc, and circle/arc–circle/arc `f64` intersection solvers live in `src/edit_geom.rs` (not OSNAP's line-only helper), reusing `crate::geom::{reverse_polyline, transform_arc, transform_polyline_segments}`.

- **`Offset { handle, distance: f64, side_point: [f64; 2] }`**: `distance > 0`; offsets `Line` (parallel shift toward `side_point`), `Circle`/`Arc` (`radius ± distance`, refusing `<= 0`), and `LwPolyline` (straight + bulged segments, closed last segment, miter/arc join, dropping collapsed segments or failing cleanly if whole curve collapses) into a freshly allocated entity.
- **`Trim { target, cutting_edges: Vec<String>, pick_point: [f64; 2] }`**: computes exact `f64` intersections of `target` against `cutting_edges` (when empty, uses all visible Model Space entities per caller's `visible_layers` — HTTP passes active viewport `layers` filter with explicit-filter precedence matching `ViewportQuery::shows`; MCP uses file visibility). Deduplicates tangent/coincident hits, handles closed-curve cyclic intervals, removes the interval containing `pick_point`, and replaces `target` with 0, 1, or 2 entities (`Touched::removed` + `created`).
- **`Extend { target, boundary_edges: Vec<String>, pick_point: [f64; 2] }`**: extends the endpoint of `Line` or `Arc` nearest `pick_point` along its forward ray/arc sweep to the nearest finite intersection on `boundary_edges` (using the same visibility rule when empty).
- **`Fillet { first, second, radius: f64, pick1: [f64; 2], pick2: [f64; 2] }`**: `first != second`, `radius >= 0.0`. Uses `pick1`/`pick2` to choose kept branches and tangent fillet center for `Line`–`Line` and `Line`–`Arc`. Only fails when no geometric solution exists (no blanket parallel refusal). When `radius == 0.0`, trims/extends to a sharp corner with **no** zero-radius `Arc`.
- **`Chamfer { first, second, dist1: f64, dist2: f64, pick1: [f64; 2], pick2: [f64; 2] }`**: `first != second`, `dist1 >= 0.0 && dist2 >= 0.0`. Trims `first` by `dist1` and `second` by `dist2` toward the pick-selected intersection (supporting one-zero or both-zero sharp corners) and connects with a `Line` when either distance `> 0`.
- **`Stretch { handles: Vec<String>, crossing_box: [f64; 4], dx: f64, dy: f64 }`**: normalizes `[min_x, min_y, max_x, max_y]` (inclusive boundary). Moves only vertices inside `crossing_box` for `Line` and `LwPolyline` (preserving bulges); translates whole `Circle`, `Arc`, `Text`, `MText`, and `Insert` (including `Insert` attributes) whose center/insertion point lies inside `crossing_box`.
- **`Join { handles: Vec<String>, tol: f64 }`**: `tol >= 0.0`. Chains contiguous `Line`/`Arc`/`LwPolyline` entities within `tol` (reversing orientation as needed via `geom::reverse_polyline`, closing when endpoints meet, refusing ambiguous 3-way branches) into a single `LwPolyline` inheriting the first handle's layer/style.
- **`Break { handle, p1: [f64; 2], p2: [f64; 2] }`**: projects `p1`, `p2` onto `Line`/`Arc`/`Circle`/`LwPolyline`, removes the span between them (turning `Circle` into CCW `Arc` from `p2` to `p1`; when `p1 ≈ p2` on open curves, splits into two touching entities at that point).

### 1.2 Track B — Explode, Array, Independent Dimensions (`*D` Regen), Hatch, Properties, Layers & DWG Export (`src/edit_annot.rs`, submodule of `src/edit.rs`)
- **`Explode { handles: Vec<String> }`**: for each resolved handle, fetches `Arc<EntityType>` via `doc.get_entity_arc`, calls `doc.explode_entity(&entity)`. If returned `Vec` is empty (`LINE`/`CIRCLE`/`MINSERT`/`XREF`/non-explodable block), returns `Err` without removing the original! Otherwise inserts children directly via `doc.add_entity` (preserving `explode_entity`'s allocated handles & `ATTRIB`/`SEQEND` links), removes original, and records `Touched`.
- **`ArrayRect { handles, cols: usize, rows: usize, col_spacing: f64, row_spacing: f64 }`** & **`ArrayPolar { handles, cx, cy, count: usize, total_angle_deg: f64, rotate_items: bool }`**:
  - `cols >= 1 && rows >= 1` (`checked_mul` guards arithmetic overflow; original is cell `(0,0)`).
  - `count >= 1` (original is item `0`; when `|total_angle_deg| == 360.0` step is `total_angle_deg / count as f64` avoiding overlap, else `total_angle_deg / (count.saturating_sub(1).max(1)) as f64`; `rotate_items = false` translates each copy along the orbit without rotating its orientation).
  - Uses `clone_entity_fresh` (plus independent `*D` allocation when cloning a `Dimension`!).
- **Independent Dimensions + `*D` Display Block Lifecycle**:
  - `AddDimLinear { layer, p1: [f64; 2], p2: [f64; 2], line_pos: [f64; 2], angle_deg: f64, text_override: Option<String>, text_height: Option<f64> }`
  - `AddDimAligned { layer, p1: [f64; 2], p2: [f64; 2], line_pos: [f64; 2], text_override: Option<String>, text_height: Option<f64> }`
  - `AddDimRadius { layer, center: [f64; 2], chord_point: [f64; 2], text_override: Option<String>, text_height: Option<f64> }`
  - `AddDimDiameter { layer, p1: [f64; 2], p2: [f64; 2], text_override: Option<String>, text_height: Option<f64> }`
  - `rebuild_dimension_block(doc, dim_handle)`:
    1. Allocates a unique anonymous `*D<n>` `BlockRecord` (`BlockRecord`/BLOCK/ENDBLK handles set properly, modeled on `acadrust/src/fields.rs:3322-3349`). When replacing a `Dimension`'s own `*D` block that is not shared by another `Dimension`, removes its old child entities & member list cleanly; on `Copy`/`Mirror { keep_source: true }`/`Array*`, ALWAYS allocates a **fresh `*D<m>`** so the original's block is untouched!
    2. Applies `line_pos` via `Dimension::set_definition_point`, updates `actual_measurement = stored_measurement()` after transforms/grip edits (setting `text_user_positioned = true` whenever grip `3` `text_mid` is dragged so regeneration honors the user's text position!), computes geometry by exploding a `block_name = ""` clone via `acadrust`'s dimension generator (supplementing Radius/Diameter arrowheads & honoring `DimStyle`/`text_height`/`text_override`), sets each child's `owner_handle` to the `*D<n>` `BlockRecord`, and registers members once.
    3. Called automatically after `Move`/`Copy`/`Rotate`/`Scale`/`Mirror`/`MoveGrip` on `Linear`/`Aligned`/`Radius`/`Diameter` dimensions (unlocking them while keeping `Angular`/`Ordinate` refused cleanly with an actionable message). On `Erase` or `Explode` of a `Dimension`, if no remaining `Dimension` references its `*D<n>` block, purges its orphaned `*D<n>` child entities and block record cleanly.
    4. Exact Dimension `Grip` indices in both `grips()` and `move_grip()`: `Linear`/`Aligned` (`0: p1`, `1: p2`, `2: line_pos`, `3: text_mid`); `Radius` (`0: center`, `1: chord_point`); `Diameter` (`0: p1`, `1: p2`). Include `Dimension` & `Hatch` points in `EditSummary.bbox`.
- **`AddHatch { layer, boundary: Vec<[f64; 2]>, solid: bool, pattern: Option<String>, scale: Option<f64>, angle_deg: Option<f64>, color: Option<String> }`**:
  - Validates `boundary.len() >= 3` and constructs a closed `PolylineEdge` loop.
  - When `solid == true`, creates a solid hatch (`pattern`/`scale`/`angle_deg` are optional and ignored — NOT required or checked!). When `solid == false`, requires `scale > 0.0` (default `1.0`) and looks up `pattern` (case-insensitive) in built-in `HatchPatternLine` definitions (`ANSI31`, `ANSI32`, `ANSI37`, `CROSS`, `NET`, `DOTS`), scales/rotates (`angle_deg.unwrap_or(0.0).to_radians()`) into `Hatch.pattern.lines`, and **fails plainly on unknown pattern names** (never silently downgrading to `SOLID`).
  - Display scope: in `v0.17` pattern hatches continue to display with the existing translucent tint (`src/render.rs:509-521`); real scanline pattern rendering in `v0.18` (`src/hatch_pat.rs`) will read the exact `Hatch.pattern.lines` written here.
- **Properties & Layer Management Ops**:
  - Flat single-string JSON wire formats (100% compatible with `web/agent-byok.test.mjs` Gemini single-`type` walker AND Rust `EditOp` deserialization!):
    - `color: Option<String>` parsed directly into `acadrust::Color` (NOT `crate::model::ColorSpec`, which drops ACI vs TrueColor!): `"by_layer" | "by_block" | "aci:<1..255>" | "#RRGGBB"`. When changing color, clear BOTH entity `common.color_name = None` & `common.color_book_handle = None` and layer `color_name = None` & `book_name = None` so stale DXF group 430 color-book names are never emitted (`acadrust/src/io/dxf/writer/section_writer.rs:1422-1427,4033-4039`).
    - `lineweight: Option<String>` parsed into internal `LineWeight`: `"by_layer" | "by_block" | "default" | "0.00" | "0.05" | "0.09" | "0.13" | "0.15" | "0.18" | "0.20" | "0.25" | "0.30" | "0.35" | "0.40" | "0.50" | "0.53" | "0.60" | "0.70" | "0.80" | "0.90" | "1.00" | "1.06" | "1.20" | "1.40" | "1.58" | "2.00" | "2.11"`.
  - `SetProperties { handles: Vec<String>, layer: Option<String>, color: Option<String>, lineweight: Option<String>, linetype: Option<String> }`: updates entity properties + syncs `layer_handle` & `linetype_handle`, auto-registering preset `LineType` table entries (`CONTINUOUS`, `DASHED`, `CENTER`, `HIDDEN`, `DOT`) if referenced and absent (preserving any custom drawing linetypes!).
  - `UpsertLayer { name: String, color: Option<String>, lineweight: Option<String>, linetype: Option<String>, on: Option<bool>, frozen: Option<bool> }`
  - `DeleteLayer { name: String }`: case-insensitive lookup; refuses `"0"`, active `$CLAYER`, or any layer still referenced by Model Space, Paper Space, block-definition entities, or nested `ATTRIB`s (naming entity count). On successful deletion, strips the deleted layer's handle from every `Viewport.frozen_layers` across `doc` (matching `src/sanitize.rs:396-398`) so DWG/DXF writers never emit a dangling handle!
- **Non-Destructive Native DWG Export (`ExportKind::ModifiedDwg`)**:
  - `EditSession::export_dwg_bytes(&self) -> Result<(Vec<u8>, usize)>`: uses `&self.doc` directly when `self.doc.version >= AC1015` (R2000+); ONLY when pre-R2000 upgrade is required, clones `CadDocument`, verifies `!doc.has_version_locked_data(AC1027)` (failing plainly if version-locked data prevents safe upgrade!), sets `doc.version = AC1027`, and runs BOTH `DwgWriter::write_diagnostics(&export_doc)` (table-record `unnamed-table-record` warnings only!) AND `DwgWriter::write_to_vec(&export_doc)` on that exact `export_doc`. Encoding errors propagate plainly — never silently omit entities or substitute DXF!
  - `ExportKind::ModifiedDwg`: `("dwg", "application/acad")`, returns `BadRequest("drawing has no edits yet")` when `tab.edit.is_none()`.
  - Native HTTP (`src/serve.rs`) and WASM (`WasmEngine` + `web/wasm-worker.js`) both return binary `.dwg` bytes with header `X-Cad-Dwg-Diagnostics: <n>` (`web/transport.js:173` already passes worker headers through!).
  - MCP `cad_edit`: supports `.dxf` OR `.dwg` based on `output` extension, preserving `PathScope`, non-overwrite refusal, and `McpToolDef::write`.

### 1.3 Track C — Read-Side Props, Properties (`Ctrl+1`), Layer Manager (`LA`), Drafting Commands & BYOK (`web/`)
- **Read-side contracts (`src/workspace.rs`, `src/serve.rs`, `crates/cad-wasm/`, `web/wasm-worker.js`)**:
  - `GET /api/grips` & `GET /api/select-box` include `props: Record<string, EntityProps>` (`layer`, `color`: flat string `"by_layer" | "by_block" | "aci:<n>" | "#RRGGBB"`, `lineweight`: flat string `"by_layer" | "by_block" | "default" | "<mm>"`, `linetype`: string, plus editable single-entity `geom` fields for `Line`/`Circle`/`Arc`/`Text`/`MText`) so Properties & `MATCHPROP` read real document state without extra endpoints.
  - `/api/info` `layers` rows include `doc_on` (the document layer's real on/off flag, distinct from viewer temporary filter `tab.layers[].on`!), `frozen`, `color`, `lineweight`, `linetype` + top-level `linetypes: string[]` (all linetypes in `doc.line_types` merged with the 5 presets).
  - `POST /api/edit?tab=...` accepts optional `visible_layers?: string[]` in the JSON body (used by `Trim`/`Extend` when cutting/boundary edges are empty).
- **Context-sensitive UI (Zero Non-CAD Regression)**:
  - Outside `tab.tool === "cad"` and in 3D: `Ctrl+1` stays `toggleInspector()`, `LA` stays existing Layers/Parts drawer, and `click()` keeps markup behavior untouched!
  - Inside `tab.tool === "cad"`: `Ctrl+1` / `PR` focuses the **Properties** section inside the Inspector (`#cad-props`); `LA` opens **Layer Manager** (`#layer-mgr`, with discrete standard DWG lineweight picker + existing drawing linetypes + presets).
  - Dedicated per-command step input parser handles `0` (`Fillet R=0`, `Chamfer dist=0`), positive numbers, angles, counts, and text strings without forcing `0` through `parseCadInput`.
  - Command aliases in `tab.tool === "cad"`: `O`, `TR`, `EX`, `F`, `CHA`, `S`, `X`, `AR`, `J`, `BR`, `H`, `DLI`, `DAL`, `DRA`, `DDI`, `MA`, `PR`, `LA`.
  - Post-edit `tab.layers` reconciliation: remove deleted layers, refresh `color`/`doc_on`/`frozen` metadata from `/api/info` while keeping viewer temporary visibility toggles (`tab.layers[].on`) & isolate mode strictly separate from document `doc_on`/`frozen` (editing `doc_on`/`frozen` in Layer Manager commits `UpsertLayer`), prune removed handles from selection/grips, and await `tab.editQueue` before `modified_dxf`/`modified_dwg` download (surfacing non-zero `X-Cad-Dwg-Diagnostics` toast).
- **BYOK AI & White-Label Preservation**:
  - Keep **single flat `cad_edit` tool** (13 tools total, ZERO new top-level tools — `demo-agent.js` `MAX_TOOLS = 14` holds!), extending its flat properties cleanly for all 19 new ops; test both `geminiSchema` walker and actual serialized Gemini tool declaration in `web/agent-byok.test.mjs`.
  - Preserve all 16 `sync-cad-v011.mjs` anchors (`web/index.html:277-284,333,382,430`, `web/agent-byok.js:6,211,316`, `web/app.js:57,137,158,3856,4121,4481-4482`, `web/styles.css:1318-1319`, `web/i18n.js:161-166,560-565`).

---

## 2. Parallel Execution Ownership (2 Waves, Zero File Overlap)

- **Pre-Wave-1 Coordinator Hook (on post-`v0.16` `main`)**:
  - Add `#[path = "edit_geom.rs"] mod edit_geom;` and `#[path = "edit_annot.rs"] mod edit_annot;` with empty stub files `src/edit_geom.rs` and `src/edit_annot.rs` in `src/edit.rs` so both Wave 1 Rust workers inherit `super::` helpers and run `cargo nextest` immediately.
- **Wave 1 (2 Parallel Disjoint Rust Workers — separate `CARGO_TARGET_DIR` per worktree!)**:
  1. `V017-W1-GeomSolvers`: owns `src/edit_geom.rs` (8 pure 2D geometric solvers + exact curve intersections + unit tests).
  2. `V017-W1-AnnotDim`: owns `src/edit_annot.rs` (`Explode`, `ArrayRect`/`ArrayPolar`, 4 Dimensions + `rebuild_dimension_block`, `AddHatch` with built-in patterns, `SetProperties`/`UpsertLayer`/`DeleteLayer`, `export_dwg_bytes`, `entity_props` + unit tests).
- **Wave 2 (2 Parallel Disjoint Workers — launched after Wave 1 merges)**:
  1. `V017-W2-RustWire`: owns `src/edit.rs` (register 19 `EditOp` variants, unlock 4 Dimension types & grips, evolve `dimensions_and_unsupported_mirrors_are_refused` regression test), `src/workspace.rs` (`ExportKind::ModifiedDwg`, `/api/info` layer props & linetypes, `/api/grips`/`select-box` `props`), `src/serve.rs`, `src/mcp.rs` (`.dxf`/`.dwg` output + updated `cad_edit` schema), `crates/cad-wasm/`, `web/wasm-worker.js`, `tests/v17_drafting.rs`.
  2. `V017-W2-WebUI`: owns `web/app.js`, `web/agent-byok.js`, `web/agent-byok.test.mjs`, `web/index.html`, `web/styles.css`, `web/i18n.js` (honoring all 16 `sync-cad-v011.mjs` anchors).

---

## 3. Added Guards (Anti-Defensive-Build Audit)

| Guard | What the user does, in ordinary use, that reaches it | User sees |
|---|---|---|
| Non-overwrite export & MCP `PathScope`/`McpToolDef::write` (§3) | Exports edited drawing or runs AI `cad_edit` | Downloads new `.dxf`/`.dwg` or writes new file inside root; original untouched |
| Empty `explode_entity` guard (§3) | Runs `EXPLODE` on a `LINE`, `XREF`, or non-explodable block | Original entity is preserved; plain error explains why it cannot explode |
| `DeleteLayer` protection on `"0"`, active `$CLAYER`, or non-empty layers (§3) | Deletes a layer still holding entities/attributes | Plain error naming entity count; batch rolled back (unused `Defpoints` is allowed) |
| Offset radius `<= 0`, unsolvable Fillet/Chamfer, unknown Hatch pattern, non-planar tilted OCS | Inputs geometrically impossible offset/fillet or unsupported pattern name | Plain actionable error; atomic batch rolled back (never silent `SOLID` or broken circle) |
| `checked_mul` on `ArrayRect` (`cols >= 1, rows >= 1`) | Enters invalid 0 or overflowing grid counts | Plain error instead of integer overflow panic (no arbitrary `u16` cap) |
| `X-Cad-Dwg-Diagnostics` header + DWG write error propagation | Exports DWG with unnamed table records or unsupported proxy entity | Downloads `.dwg` with unnamed-table note, OR fails plainly on unsupported write (never silent drop) |
| `tab.editQueue` await before export & context-scoped `Ctrl+1`/`LA` | Clicks export right after edit, or presses `Ctrl+1`/`LA` outside CAD mode | Export includes latest edit; non-CAD viewer/3D shortcuts behave identically to `v0.16` |

---

## 4. Left Out, and the Result

- **True entity-tracking associative dimensions (`AssocDimensionAssociation`)**: deferred to `v0.19` — `v0.17` creates independent `DIMENSION` entities whose `*D` block updates when the dimension itself is moved/scaled/rotated/grip-dragged, not automatically when adjacent walls move.
- **Associative hatch re-flooding & HATCH vertex grips/stretch**: deferred to `v0.19` — moving a wall does not auto-recompute an existing `HATCH`; users erase & re-hatch.
- **`BLOCK` / `BEDIT` interactive block editor & `ATTEDIT` attribute-value editor**: deferred to `v0.19` — `EXPLODE` and `INSERT` transforms cover everyday block tweaks (`EditText` remains `TEXT`/`MTEXT` only).
- **In-place `.dwg` overwrite (`Ctrl+S` with `.bak`) & `Angular`/`Ordinate` dimension transforms**: deferred to `v0.19` — `v0.17` exports non-destructive `.dxf`/`.dwg` downloads and keeps `Angular`/`Ordinate` transform refusal explicit.
- **Package version bump (`Cargo.toml` / `sync-version.mjs`)**: separate release commit when cutting a release tag.

---

## 5. Acceptance Criteria & Verification

1. **Rust Tests (`src/edit.rs`, `tests/v17_drafting.rs`, `crates/cad-wasm/tests/contract.rs`)**:
   - Every solver (`Offset`, `Trim`, `Extend`, `Fillet` R>0 & R=0, `Chamfer`, `Stretch`, `Join`, `Break`) verified within geometric tolerance (`src/edit.rs:1071-1078` pattern) across straight, bulged, closed, and `±Z` OCS cases + DXF round-trip.
   - `Explode` succeeds on `Insert`/`LwPolyline` (preserving `ATTRIB`/`SEQEND` links) and refuses `LINE`/`XREF` without deleting them; `ArrayRect`/`ArrayPolar` (360° & partial angle, `rotate_items` both modes); all 4 `AddDim*` ops + `*D` generation + `Move`/`Copy`/`Rotate`/`Scale`/`Mirror`/`MoveGrip` regression test (verifying independent `*D` on copy and refusal on `Angular`/`Ordinate`); `AddHatch` (solid + built-in pattern lines + refusal on unknown pattern); `SetProperties` (ByLayer/ByBlock/ACI/RGB, `0.00 mm` & discrete lineweights, custom + preset linetypes); `UpsertLayer`/`DeleteLayer` (`"0"` & referenced refused, unused `Defpoints` allowed).
   - Native `cad serve` AND `cad-wasm` `ModifiedDwg` export reload cleanly via `DwgReader::read_with_stats()` with `recovered_errors == 0 && skipped_source_records == 0`, matching entity counts/handles/geometry, and `X-Cad-Dwg-Diagnostics` header propagation.
2. **JS & Full `AGENTS.md` Verification Gate**:
   - `node --test web/*.test.mjs` (13 tools, Gemini walker + serialized Gemini request check), static substring verification of all 16 `sync-cad-v011.mjs` anchors (without executing `sync-cad-v011.mjs`, which cleans deploy dirs immediately), `node scripts/sync-version.mjs --check`, `cargo fmt --check`, `cargo check --workspace --all-targets`, `cargo clippy` (native + `wasm32-unknown-unknown`), `cargo nextest run --workspace --locked --all-targets`, `cargo deny`, `cargo machete`, `node scripts/build-web.mjs`.
3. **Live Aside Browser QA (`1440×900` & `390×844`, Light & Dark, `consoleErrors: []`, `overflowPx: 0`)**:
   - Draw walls (`L`) → `O` offset → `F` fillet (`R=0` & `R>0`) → `TR` trim → `DLI` dimension + drag dimension grip → `Ctrl+1` Properties + `MA` MatchProp + `LA` Layer Manager → export `.dwg` & reload cleanly in browser WASM!

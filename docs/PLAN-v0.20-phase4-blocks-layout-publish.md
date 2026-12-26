# Plan: v0.20 (Phase 4) — Blocks/Attributes, Paper Space Layout & MVIEW/VPLAYER, Exact-Scale PUBLISH & Local Ctrl+S Save Loop (Rev. 5)

**Goal:** Close the remaining AutoCAD LT workflow gap in 2 parallel waves (3-way Wave 1 → 2-way Wave 2, zero file collisions per wave) across native Rust, CLI, HTTP `/api`, WASM, MCP, and Web UI — adding block/attribute authoring & drawing maintenance (Track A1), exact-scale multi-layout/folder PDF `PUBLISH` & atomic `.bak` `Ctrl+S` save + browser IndexedDB autosave (Track A2), and Paper Space layout/viewport editing with polygonal clipping & `VPLAYER` (Track A3).

**Execution Models:** Independent plan review by **Codex `gpt-6.3-astra` (`xhigh`) + `anti-defensive-build`**; parallel implementation workers by **Codex `gpt-6.3-astra` (`high`)**.

**Hard Constraints (`AGENTS.md` + `anti-defensive-build`):**
- `unsafe_code = "forbid"`, zero new Cargo dependencies (`cargo deny` + `cargo machete` clean; reuse `acadrust 0.6.9`, `krilla 0.8`, `tiny-skia 0.12`, `bitefoundry-runtime 0.15.6`).
- Verification commands match `AGENTS.md` exactly:
  - `cargo fmt --all -- --check`
  - `cargo check --locked --workspace --all-targets` & `--no-default-features`
  - `cargo clippy --locked --workspace --all-targets -- -D warnings` & `--no-default-features`
  - `cargo clippy --locked -p cad -p cad-wasm --lib --target wasm32-unknown-unknown -- -D warnings`
  - `cargo nextest run --locked --workspace --all-targets` & `cargo test --workspace --doc`
  - `cargo deny --workspace check`, `cargo machete --with-metadata`, `node --test web/*.test.mjs`, `node scripts/sync-version.mjs --check`, `node scripts/build-web.mjs`.
- No CADV v1 binary wire-format break (polygonal viewport clipping clips geometry in Rust before packing CADV).
- Keep BYOK at **13 tools** (under `cadlint-preview/functions/api/demo-agent.js` `MAX_TOOLS = 14`; extend `cad_edit` and `cad_query` flat schemas without union types or `additionalProperties`).
- Preserve all `sync-cad-v011.mjs` white-label anchors across `web/index.html`, `web/app.js`, `web/styles.css`, `web/i18n.js`, `web/agent-byok.js`, `web/cad-gen.js`, and `THIRD_PARTY_NOTICES.md`.
- **Size discipline:** Core estimates below exclude tests and existing-test contract updates. Stop and report if **non-test production code** in a track passes `3 ×` its core estimate.

---

## 1. Verified Codebase & `acadrust 0.6.9` Reuse Facts

Every contract below was verified directly against `main@b39bcb8` and `acadrust-0.6.9`:

- **Module layout (`src/edit.rs:21-24`)**: Sibling submodules of `src/edit.rs` use explicit `#[path = "..."]` attributes (`#[path = "edit_annot.rs"] mod edit_annot;`, `#[path = "edit_geom.rs"] mod edit_geom;`), because `src/edit.rs` is not `src/edit/mod.rs`.
- **Handles & ownership (`acadrust-0.6.9/src/document.rs`)**:
  - `doc.add_entity()` (`3517-3588`) registers an entity under its `common.owner_handle` (when set to an existing `BlockRecord`'s handle) or Model Space, updating `entity_index` and `BlockRecord.entity_handles`.
  - `doc.remove_entity()` (`3921-3974`) intentionally keeps the removed handle inside `BlockRecord.entity_handles` (only `entities_in_block()` skips missing handles). Any op deleting entities (`CreateBlock`, `Purge`, `Audit`, `DeleteLayout`) must also prune removed handles from surviving `BlockRecord.entity_handles` and `insert_handles`.
  - `src/edit.rs:912-929` `clone_entity_fresh` immediately inserts under the existing owner — do NOT reuse it blindly for cross-block or cross-document copies (`CreateBlock`, `CopyLayout`, `Wblock`).
- **Blocks, Attributes & Angular Dimensions (`acadrust-0.6.9`)**:
  - `Insert` (`entities/insert.rs:21-150`) uses `insert_point`, `x_scale()`/`set_x_scale()` (note: `set_x_scale(0.0)` clamps to small positive; use `set_scale_unchecked` in tests to construct zero-scale fixtures!), `attributes: Vec<AttributeEntity>`, `seqend_handle`.
  - `AttributeEntity::from_definition(&attdef, value)` and `AttributeEntity::set_value(value)` (`entities/attribute_entity.rs:122-178`) already exist and synchronize multiline `\P` values into `embedded_mtext` automatically. Reuse them! Do NOT assume `attdef_handle` round-trips through DXF/DWG files.
  - `Dimension::Angular3Pt(DimensionAngular3Pt)` (`entities/dimension.rs:525-568`) stores `base.actual_measurement`, **but** `entities/dimension.rs:663-687` & `entities/modification/transform.rs:641-660` clamp angles to `≤ π` and overwrite `base.actual_measurement` during transform! Therefore `redraw_dimension` must recompute the true sector sweep (including reflex angles `> π`) from `arc_point` and update `base.actual_measurement`, `*D` geometry, and display text together.
  - Existing `src/edit.rs:861-905` transform path is `transform_target → apply_transform → redraw_dimension` and `transform_all`. Existing tests `src/edit_annot.rs:1491-1515` and `src/edit.rs:1769-1806` explicitly test refusing `Angular3Pt` transforms — split them to assert `Angular3Pt` succeeds while keeping `Ordinate` (and `Angular2Ln` if not supported) refused.
- **Paper Space Layouts & Viewports (`acadrust-0.6.9`)**:
  - `Layout` (`objects/mod.rs:326-411`) fields are `plot_style_sheet`, `paper_width`, `paper_height`, `paper_size`, `plot_paper_units`, `min_limits`, `max_limits`, `raw_plot_settings_codes` (DXF writer `section_writer.rs:8015-8032` prefers `raw_plot_settings_codes` over struct fields when non-empty — clear `raw_plot_settings_codes` whenever layout plot settings are edited!).
  - `doc.add_layout(name)` (`document.rs:3989-4076`) checks duplicate names case-sensitively, creates `*Paper_Space*`, `Layout`, overall `Viewport (id = 1)`, and registers in `ACAD_LAYOUT`. Note: default `Layout1` created by `CadDocument::new()` (`document.rs:2114-2123`) does **not** create an overall `Viewport (id = 1)` — `add_viewport` must ensure an overall `id == 1` viewport exists before inserting the first `id >= 2` viewport so DWG R2004+ ID restoration (`dwg_document_builder.rs:956-985`) works cleanly!
  - `doc.add_entity_to_layout(entity, layout_name)` (`document.rs:3805-3864`) ALREADY registers a `Viewport` handle into `Layout.viewports` (do NOT append a duplicate!) AND auto-populates `vp.frozen_layers` with `frozen_in_new_viewport` layers when `vp.frozen_layers.is_empty()` — so `copy_layout` must restore the source viewport's exact `frozen_layers` (even if empty!) after `add_entity_to_layout`.
  - Both DXF (`section_reader.rs:17772-17776`, `section_writer.rs:5691-5703`) and DWG (`dwg_document_builder.rs:4903-4919`, `dwg_stream_writers/object_writer/entities.rs:2341-2397`) round-trip `Viewport.frozen_layers` and `Viewport.clip_boundary_handle` (group 340).
- **Existing `cad` Infrastructure Reused**:
  - `src/cad_gen.rs:98-116`: `pub struct PathLock` is already public (used by `Created2d.lock` / `Created3d.lock`); promote only `PathLock::on` to `pub(crate)` for cooperative cross-process path locking on local save.
  - `bitefoundry_runtime`: `write_atomic_config`, `write_atomic_no_follow`, `check_unlinked`, `PathScope`.
  - `web/markup-store.js`: IndexedDB pattern reused in WASM-only dynamically imported `web/draft-store.js`.

---

## 2. Parallel Wave & Ownership Plan (Zero File Overlap per Wave)

### Pre-Wave 1 Hook Commit (Coordinator, ~20 lines on `main`)
1. `src/lib.rs`: add `pub(crate) mod clip_poly;` and unconditional `pub mod publish;` (only `save_with_backup` and file-writing helpers inside `src/publish.rs` are `#[cfg(not(target_arch = "wasm32"))]`, so `cad-wasm` reuses `publish_pdf_bytes`, `PlotScale`, `PublishItem`, `PublishOptions`, and `expand_publish_targets` directly).
2. `src/edit.rs`: add sibling hooks matching lines 21-24:
   ```rust
   #[path = "edit_block.rs"]
   mod edit_block;
   #[path = "edit_layout.rs"]
   mod edit_layout;
   ```
   plus empty placeholder files `src/edit_block.rs`, `src/edit_layout.rs`, `src/clip_poly.rs`, `src/publish.rs`.
3. `src/cad_gen.rs`: keep `pub struct PathLock` unchanged and promote only `PathLock::on` to `pub(crate) fn on`.
4. `src/model.rs` & `src/load.rs`: add `pub paper_units_inches: bool` (defaults `false` = millimeters, so existing `..LayoutSpace::default()` literals require zero churn) and `pub fn paper_unit_mm(&self) -> f64` (`25.4` vs `1.0`) to `LayoutSpace`, populated in `src/load.rs` from `Layout.plot_paper_units == PlotPaperUnits::Inches.to_code()`. This lets Wave 1 Publish independently verify inch vs mm Paper Space scaling!

### Wave 1 — 3-Way Parallel Pure-Rust Workers (`Codex gpt-6.3-astra`, `high`)

| Worker | Branch | Owned Files (Exclusive) | Testing Mode | Core Estimate |
| --- | --- | --- | --- | --- |
| **`V020-W1-Blocks`** (Track A1) | `v020/w1-blocks` | `src/edit.rs`, `src/edit_block.rs`, `src/edit_annot.rs`, `tests/v16_edit.rs`, `crates/cad-wasm/tests/contract.rs` | Unit tests inside `#[cfg(test)] mod tests` in `src/edit.rs`, `src/edit_block.rs`, `src/edit_annot.rs`, plus updated `dirty` baseline assertions in `tests/v16_edit.rs:315,335` & `crates/cad-wasm/tests/contract.rs:1432-1435` so the full workspace `cargo nextest` passes independently in Wave 1 | ~520 LOC |
| **`V020-W1-Publish`** (Track A2) | `v020/w1-publish` | `src/publish.rs`, `src/pdf.rs`, `tests/v20_publish.rs` | Public API + real PDF coordinate-length assertions (Model `1:100` & Paper mm/inch `1:1`) in `tests/v20_publish.rs` + existing `tests/m2_pdf.rs`, `tests/v08_lint_sheets.rs` | ~340 LOC |
| **`V020-W1-Layout`** (Track A3) | `v020/w1-layout` | `src/edit_layout.rs`, `src/clip_poly.rs` | Unit tests inside `#[cfg(test)] mod tests` in `src/edit_layout.rs` & `src/clip_poly.rs` (full DXF/DWG round-trip & concave/hole polygon clip tests) | ~450 LOC |

> **Zero-Collision Verification for Wave 1:**
> - `V020-W1-Blocks` touches ONLY `src/edit.rs`, `src/edit_block.rs`, `src/edit_annot.rs`, `tests/v16_edit.rs`, `crates/cad-wasm/tests/contract.rs`.
> - `V020-W1-Publish` touches ONLY `src/publish.rs`, `src/pdf.rs`, `tests/v20_publish.rs`.
> - `V020-W1-Layout` touches ONLY `src/edit_layout.rs`, `src/clip_poly.rs`.
> - Intersection of all 3 sets = **∅**. Every worker compiles & runs full `cargo nextest` cleanly in its isolated worktree!

### Wave 2 — 2-Way Parallel Wiring & Web UI Workers (`Codex gpt-6.3-astra`, `high`)

Runs after Wave 1 merges cleanly to `main`:

| Worker | Branch | Owned Files (Exclusive) | Core Estimate |
| --- | --- | --- | --- |
| **`V020-W2-RustWire`** | `v020/w2-rust-wire` | `src/model.rs`, `src/load.rs`, `src/geom.rs`, `src/spatial.rs`, `src/plot_style.rs`, `src/render.rs`, `src/pdf.rs`, `src/edit.rs`, `src/workspace.rs`, `src/serve.rs`, `src/mcp.rs`, `src/main.rs`, `crates/cad-wasm/src/lib.rs`, `crates/cad-wasm/src/workspace.rs`, `crates/cad-wasm/tests/contract.rs`, `web/wasm-worker.js`, `tests/m1_geom_spatial.rs`, `tests/m1_loader_corpus.rs`, `tests/m2_pdf.rs`, `tests/m3_render.rs`, `tests/v03_workspace.rs`, `tests/v16_edit.rs`, `tests/v17_drafting.rs`, `tests/v20_wire.rs` | ~750 LOC |
| **`V020-W2-WebUI`** | `v020/w2-web-ui` | `web/index.html`, `web/app.js`, `web/styles.css`, `web/i18n.js`, `web/transport.js`, `web/agent-byok.js`, `web/draft-store.js`, `scripts/build-web.mjs`, `web/draft-store.test.mjs`, `web/agent-byok.test.mjs`, `web/geom2d.test.mjs` | ~700 LOC |

> **Zero-Collision Verification for Wave 2:**
> - `V020-W2-RustWire` owns all Rust crates + `web/wasm-worker.js` + Rust tests.
> - `V020-W2-WebUI` owns all browser JS/HTML/CSS + `scripts/build-web.mjs` + JS tests (`web/draft-store.js` is loaded ONLY in WASM mode via dynamic `import("./draft-store.js")` so `src/serve.rs` does not need to embed or route it!).
> - Intersection = **∅**.

---

## 3. Track Specifications & Exact Rust Contracts

### Track A1 (`src/edit.rs` + `src/edit_block.rs` + `src/edit_annot.rs`) — Blocks, Attributes, Angular Dim, Align, Purge, Audit, Wblock & `EditSession` Revisions

#### Shared `src/edit.rs` Updates Owned by `V020-W1-Blocks`
- **Central handle-pruning on entity removal**: after applying any batch in `src/edit.rs`, prune every handle in `touched.removed` from surviving `BlockRecord.entity_handles` and `insert_handles` (covering `ERASE`, `edit_geom` trim/break/join, `CreateBlock`, `Audit`, etc. in one place so normal edits never leave `orphan_handle`s!).
- **Monotonic non-reused revision IDs on `EditSession`**:
  - Each stored snapshot carries a unique `rev_id: u64` (`next_rev_id` starts at `1`, initial document snapshot has `rev_id = 0`, every new edit allocates `next_rev_id += 1` and never reuses an old ID!).
  - `saved_rev_id: Option<u64>` starts at `Some(0)`; `pub fn current_rev_id(&self) -> u64`, `pub fn dirty(&self) -> bool { Some(self.current_rev_id) != self.saved_rev_id }`, `pub fn mark_saved_rev(&mut self, rev_id: u64) { self.saved_rev_id = Some(rev_id); }` (and convenience `pub fn mark_saved(&mut self) { self.saved_rev_id = Some(self.current_rev_id); }` for atomic server-side save where the tab lock guarantees no newer edit occurred).
  - Scenario verified: Edit A (`rev=1`) → Save (`saved=1`, clean) → Undo (`rev=0`, dirty) → Edit B (`rev=2`, `saved=1`, dirty); AND export `rev=5` → edit `rev=6` → `mark_saved_rev(5)` keeps `dirty() == true` (`current=6 != saved=5`)!
- Wire `redraw_dimension` (`src/edit.rs:902-905`) for `Dimension::Angular3Pt` and update the existing `Angular3Pt` refusal test (`src/edit.rs:1769-1806`) to assert `Angular3Pt` transforms succeed (including reflex `270°`) while keeping `Ordinate`/`Angular2Ln` refused.

#### Shared Data Types (`pub(crate)` / `pub`)
```rust
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct AttDefSpec {
    pub tag: String,
    #[serde(default)]
    pub prompt: String,
    #[serde(default)]
    pub default_value: String,
    pub pos: [f64; 2], // relative to block base_point
    #[serde(default = "default_att_height")]
    pub height: f64,
    #[serde(default)]
    pub invisible: bool,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct AttrValueUpdate {
    pub tag: String,
    pub value: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct PurgeSummary {
    pub blocks: Vec<String>,
    pub layers: Vec<String>,
    pub linetypes: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct AuditIssue {
    pub code: &'static str, // "dangling_block" | "zero_scale_insert" | "zero_radius" | "non_finite_coord" | "degenerate_polyline" | "orphan_handle"
    pub handle: String,
    pub detail: String,
    pub fixed: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct AuditReport {
    pub checked_entities: usize,
    pub errors_found: usize,
    pub fixed: usize,
    pub issues: Vec<AuditIssue>,
}
```

#### Behavioral Contracts
1. **`create_block(doc, name, base_point, handles, attdefs, keep_source, touched)`**:
   - Rejects empty/whitespace name, `*`-prefixed anonymous names, or existing case-insensitive block name.
   - Requires non-empty `handles`, all resolvable to Model Space entities (refuses `Viewport` or non-Model-Space handles).
   - Allocates `BlockRecord` (`handle`, `block_entity_handle`, `block_end_handle`, `base_point = Vector3::ZERO`), registers it in `doc.block_records` **before** adding entities.
   - Clones each selected entity with fresh handles (and fresh nested `ATTRIB`/`SEQEND` handles if copying an `Insert`, setting `common.owner_handle = block_record.handle`), translates by `(-base_point[0], -base_point[1])` using `EntityType::apply_transform(&Transform::from_translation(Vector3::new(-base_point[0], -base_point[1], 0.0)))` (`acadrust-0.6.9/src/entities/modification/transform.rs:1542`, `types/transform.rs:434-438`, matching `src/edit.rs:498`), and adds via `doc.add_entity(...)`.
   - Adds each `AttDefSpec` as `AttributeDefinition` owned by `block_record.handle` (`flags.has_attributes = !attdefs.is_empty()`).
   - If `!keep_source`: removes source handles from Model Space **and prunes them from `*Model_Space`'s `entity_handles` (and any referenced `BlockRecord.insert_handles`)**, then calls `insert_block` at `base_point` with default attribute values, recording removed/created handles in `touched`.
   - If `keep_source`: leaves Model Space entities untouched.
2. **`insert_block(doc, name, layer, pos, scale_x, scale_y, rotation_deg, attr_values: &[AttrValueUpdate], touched)`**:
   - Looks up `BlockRecord` case-insensitively; refuses missing blocks, anonymous `*Model_Space`/`*Paper_Space*`, and non-finite or zero scale (`scale_x == 0.0 || scale_y == 0.0`).
   - Ensures `layer` exists in `doc.layers`.
   - Builds `Insert::new(actual_block_name, Vector3::new(pos[0], pos[1], 0.0))` with `set_x_scale(scale_x)`, `set_y_scale(scale_y)`, `set_z_scale(1.0)`, `rotation = rotation_deg.to_radians()`.
   - Computes block-to-world transform accounting for `BlockRecord.base_point`, `pos`, `(scale_x, scale_y)`, and `rotation_deg`. For every `AttributeDefinition` in `doc.entities_in_block(&actual_block_name)`:
     - Picks override from `attr_values` (case-insensitive tag match) else `attdef.default_value`.
     - Constructs via **`AttributeEntity::from_definition(attdef, value)`**, calls `set_value` if multiline, and transforms the full `AttributeEntity` — **including its `embedded_mtext` (insertion point, height, rotation/direction)** — using the block-to-world `Transform::from_matrix(matrix)` via `let mut e = EntityType::AttributeEntity(attrib); e.apply_transform(&Transform::from_matrix(matrix));` (note: `EntityType::AttributeEntity` is unboxed per `acadrust-0.6.9/src/entities/mod.rs:819`), extracts the transformed `AttributeEntity`, allocates `common.handle`, sets `common.owner_handle = insert_handle`, and appends to `insert.attributes`.
     - Allocates `insert.seqend_handle = Some(doc.allocate_handle())` when `!insert.attributes.is_empty()`.
   - Adds `Insert` via `doc.add_entity(...)` and appends `insert_handle` to `BlockRecord.insert_handles`.
3. **`edit_attributes(doc, handle, attr_values: &[AttrValueUpdate], touched)`**:
   - Resolves `handle` to Model Space `EntityType::Insert` (refuses non-`Insert` or missing handle).
   - Requires non-empty `attr_values`; validates **every** tag matches an existing `AttributeEntity` on that `Insert` (case-insensitive) before mutating; on unknown tag fails atomically listing available tags.
   - Mutates each matched attribute via **`attrib.set_value(new_val)`** (automatically keeping `embedded_mtext` and multiline `\P` in sync!).
   - Exports `pub(crate) fn insert_attributes(doc: &CadDocument, handle: Handle) -> Vec<(String, String, bool)>` (`(tag, value, invisible)`) for `/api/grips`.
4. **`add_dim_angular` & `DimensionAngular3Pt` transforms (`src/edit_annot.rs`)**:
   - In `src/edit_annot.rs`: adds `add_dim_angular(doc, layer, vertex, p1, p2, arc_point, text_override, text_height, touched)`:
     - Validates finite distinct rays `vertex → p1` and `vertex → p2` (`angle > 1e-6` rad) and `arc_point != vertex`.
     - Computes directed CCW angle sweep `sweep_rad ∈ (0, 2π)` for the sector containing `arc_point` (supporting **both acute/obtuse `< π` AND reflex `> π` sectors**, e.g. `270°`!).
     - Builds `Dimension::Angular3Pt(DimensionAngular3Pt)` with `angle_vertex`, `first_point`, `second_point`, `definition_point = arc_point`, `base.actual_measurement = sweep_rad`.
     - Synthesizes `*D<n>` block (2 extension lines, arc through `arc_point`, 2 tangent arrowheads, centered degree label `text_override` or `format!("{:.1}°", sweep_rad.to_degrees())`) using `edit_annot.rs`'s existing `*D` helpers.
   - Updates `redraw_dimension` & grip helpers in `src/edit_annot.rs` to support `Dimension::Angular3Pt`: after `apply_transform` (which in `acadrust` clamps `actual_measurement` to `≤ π`), recompute the true sector sweep from `(angle_vertex, first_point, second_point, definition_point)`, restore `base.actual_measurement = sweep_rad`, and regenerate `*D` geometry + display text! (Keep `Ordinate` and `Angular2Ln` explicitly refused in transforms, and split the existing refusal test so `Angular3Pt` is verified for move/copy/rotate/scale/mirror/grip including a `270°` reflex angle round-trip!)
5. **`align_entities(doc, handles, src1, dst1, src2, dst2, scale_to_fit, touched)`**:
   - Validates `|src2 - src1| > 1e-9` and `|dst2 - dst1| > 1e-9`.
   - Computes 2D rigid (or uniform-scaled when `scale_to_fit == true`) transform: translate `dst1 - src1`, rotate `atan2(dst2-dst1) - atan2(src2-src1)` about `dst1`, optional uniform scale `|dst2-dst1| / |src2-src1|` about `dst1`.
   - Applies via existing `super::transform_target` / `super::transform_all` (automatically triggering `redraw_dimension` on dimensions and rejecting unsupported targets atomically!).
6. **`purge_document(doc) -> PurgeSummary`**:
   - Computes full reachability closure starting from Model Space, every Paper Space `*Paper_Space*` block, all XREF blocks (`flags.is_xref || flags.is_xref_overlay`), and style tables:
     - **Referenced blocks**: `Insert.block_name`, `Dimension.block_name`, `Table` anonymous block (**`table.block_record_handle` preferred when non-null**, falling back to `table.block_name` — matching `src/load.rs:1185-1192`), `MultiLeader` handle-referenced block (**both `mleader.block_content_handle` and `mleader.context.block_content_handle`**, `acadrust-0.6.9/src/entities/multileader.rs:722,987`), and `DimStyle` arrow blocks (`dimblk`, `dimblk1`, `dimblk2`, `dimldrblk`), expanded transitively through nested block entities. Never purges `*Model_Space`, `*Paper_Space*`, or XREFs.
     - **Referenced layers**: layer of every surviving entity (including inside surviving blocks and inline `Insert.attributes`), every `Viewport.frozen_layers` handle, `doc.header.current_layer_name`, plus `"0"` and `"Defpoints"` (case-insensitive).
     - **Referenced linetypes**: linetype of every surviving entity (including inline `Insert.attributes`), every surviving layer, `doc.header.current_linetype_name`, plus `ByLayer`, `ByBlock`, and `Continuous` (case-insensitive).
   - Removes unreferenced block records (deleting their owned entities and pruning `entity_handles`), unused layers, and unused linetypes.
7. **`audit_document(doc, fix: bool) -> AuditReport`**:
   - Scans Model Space, Paper Space layouts, and user blocks:
     - `dangling_block`: `Insert` naming a block missing from `doc.block_records` (fix: remove `Insert` and prune from owner `entity_handles`).
     - `zero_scale_insert`: `Insert` with `!x_scale.is_finite() || !y_scale.is_finite() || !z_scale.is_finite() || x_scale == 0.0 || y_scale == 0.0 || z_scale == 0.0` (fix: replace each zero or non-finite scale component with `1.0` via `set_scale_unchecked`).
     - `zero_radius`: `Circle`/`Arc` with `!r.is_finite() || r <= 0.0` (fix: remove & prune).
     - `non_finite_coord`: `Line`/`Text`/`MText`/`LwPolyline`/`Insert` with any `NaN`/`Inf` coordinate (fix: remove & prune).
     - `degenerate_polyline`: `LwPolyline` with `< 2` vertices (fix: remove & prune).
     - `orphan_handle`: handle present in any `BlockRecord.entity_handles` where `doc.get_entity(h).is_none()` (fix: prune from `BlockRecord.entity_handles`).
   - Guarantee: running `audit_document(doc, true)` followed immediately by `audit_document(doc, false)` reports `errors_found == 0`.
8. **`wblock_bytes(doc, handles: &[Handle], block_name: Option<&str>, base_point: [f64; 2], as_dwg: bool) -> Result<(Vec<u8>, usize)>`**:
   - Exactly one of non-empty `handles` OR `block_name: Some(name)` must be supplied (rejects both or neither).
   - Builds a fresh `CadDocument` (`DxfVersion::AC1027`, copies `$INSUNITS` and `$MEASUREMENT`), copies transitively referenced `BlockRecord`s (with fresh handles & remapped `owner_handle` / nested `Insert` / `ATTRIB` / `SEQEND` / `*D` blocks), copies referenced `Layer`s, `LineType`s, `TextStyle`s, and `DimStyle`s.
   - When `block_name` is given: places that block's entities into the new document's `*Model_Space` shifted by `-(block.base_point + base_point)` (so the block's geometry sits cleanly at origin `(0, 0)` of the output drawing!). When `handles` is given: places cloned entities into `*Model_Space` shifted by `-base_point`.
   - Writes DXF (`diagnostics = 0`) or DWG reusing `src/edit_annot.rs:1026-1045`'s DWG version/diagnostics writer.

---

### Track A2 (`src/publish.rs` + `src/pdf.rs`) — Exact-Scale `PUBLISH` PDF & Atomic `.bak` Local Save

#### Paper Sizes & Scale Semantics (`src/pdf.rs` + `src/publish.rs`)
1. **Expand `PaperSize` (`src/pdf.rs:59-139`)**:
   - Add `A0` (`841.0 × 1189.0 mm`), `A1` (`594.0 × 841.0 mm`), `A2` (`420.0 × 594.0 mm`) alongside `A3`, `A4`, `Letter`, and `WxHmm`.
   - Promote `drawing_sheet` (`src/pdf.rs:193`) to `pub(crate)`.
2. **`PlotScale` (`src/publish.rs`, re-exported / accepted by `PdfOptions`)**:
   ```rust
   #[derive(Debug, Clone, Copy, PartialEq, Default)]
   pub enum PlotScale {
       #[default]
       Fit,
       /// Ratio `paper_mm : model_units` (both finite and > 0).
       Ratio { paper_mm: f64, model_units: f64 },
   }
   ```
   - `PlotScale::parse(spec)`: accepts `"fit"` or `"<paper>:<model>"` (e.g. `"1:1"`, `"1:50"`, `"1:100"`, `"1:200"`, `"2:1"`); rejects zero/negative/non-finite numbers.
   - **Exact Model Space vs Paper Space scale contract (eliminates double-scaling!)**:
     - **Model Space (`drawing_sheet`)**:
       - `PlotScale::Fit`: existing `fit_to_frame(bbox, frame)`.
       - `PlotScale::Ratio { paper_mm, model_units }`: `pt_per_unit = drawing.unit.to_meters() * 1000.0 * PT_PER_MM * (paper_mm / model_units)`. Center `bbox` inside `frame` (computing center as `Point::new((b.min_x + b.max_x) * 0.5, (b.min_y + b.max_y) * 0.5)` — note `Aabb` has no `.center()` method!) and push a page `frame` clip path in `Sheet::render_page` before drawing passes so oversized geometry stays strictly inside the drawing frame without overlapping the title block! Print exact `scale` label (e.g. `"1:100"`).
     - **Paper Space (`layout_sheet`)**:
       - Paper Space entities and viewport projections (`src/load.rs:958-977`) are ALREADY in paper coordinates (`layout.paper_unit_mm()`: `1.0` for mm, `25.4` for inches, populated in Pre-Wave 1 hook), with each viewport's model-to-paper ratio already baked in!
       - `PlotScale::Fit`: existing `fit_to_frame(layout.bbox, frame)`.
       - `PlotScale::Ratio { paper_mm, model_units }`: applies `pt_per_unit = layout.paper_unit_mm() * PT_PER_MM * (paper_mm / model_units)` **as the paper-sheet plot factor** (`1:1` plots 1 paper mm as 1 physical mm on the PDF, or 1 paper inch as 25.4 physical mm, preserving every viewport's own `1:N` scale intact without double-scaling!). Clips to `frame` identically.
3. **Explicit Plot Style Resolution & Exact Public Types (`src/publish.rs`)**:
   ```rust
   #[derive(Debug, Clone)]
   pub enum PublishPlotStyle {
       /// Auto-select each layout's `plot_style_sheet` from `sidecars`, else None.
       Auto,
       /// Explicitly disable plot styles (overrides layout's `plot_style_sheet`).
       None,
       /// Explicit override (Monochrome, Grayscale, or specific Table) for every sheet.
       Explicit(PlotStyleSpec),
   }

   #[derive(Debug, Clone)]
   pub struct PublishItem<'a> {
       pub drawing: &'a Drawing,
       /// `None` => Model Space; `Some(name)` => Paper Space layout `name`.
       pub layout: Option<String>,
       pub title: Option<String>,
       pub plot_style: PlotStyleSpec,
   }

   #[derive(Debug, Clone)]
   pub struct PublishOptions {
       pub fit: PageFit,
       pub scale: PlotScale,
       pub lang: ReportLang,
       pub title: Option<String>,
   }

   #[derive(Debug, Clone, Serialize)]
   pub struct SaveResult {
       pub path: String,
       pub backup_path: Option<String>,
       pub bytes: usize,
       pub sha256_prefix: String,
       #[serde(skip)]
       pub new_sha256: [u8; 32],
       #[serde(skip_serializing_if = "Option::is_none")]
       pub dwg_diagnostics: Option<usize>,
   }

   #[derive(Debug)]
   pub enum SaveError {
       Conflict(String),
       BadRequest(String),
       Io(anyhow::Error),
   }
   ```
   - Fixes the `workspace.rs:69-81` ambiguity where omitted style and `"none"` were indistinguishable!
4. **`publish_pdf_bytes(items: &[PublishItem], opts: &PublishOptions) -> Result<Vec<u8>>`**:
   - Refuses empty `items` cleanly.
   - Builds `Sheet` per item (`None` → `drawing_sheet`, `Some(layout_name)` → `layout_sheet` with error if layout missing), passes numeric `fixed_pt_per_unit: Option<f64>` + `clip_to_frame: bool` to `Sheet`, and emits a single multi-page PDF via shared `pdf::pages_pdf_bytes` (single `TextEngine`).
   - Also provides `expand_publish_targets(drawing, requested_layouts: Option<&[String]>, sidecars: &HashMap<String, PlotStyleSpec>, plot_style: &PublishPlotStyle)` (returns all `has_content()` Paper Space layouts in `tab_order` when `requested_layouts` is `None`/empty, falling back to Model Space `[None]` if none have content; errors if an explicitly requested layout name does not exist).
5. **Atomic Local Save with `.bak` Backup (`#[cfg(not(target_arch = "wasm32"))]`)**:
   - `pub fn save_with_backup(scope: &PathScope, raw_target: &Path, expected_canonical: &Path, expected_disk_sha256: &[u8; 32], new_bytes: &[u8], dwg_diagnostics: Option<usize>) -> Result<SaveResult, SaveError>`
   - `SaveError` distinguishes `Conflict(String)` (maps to HTTP `409`) from `BadRequest(String)` (`400`) and `Io(anyhow::Error)` (`500`).
   - Exact sequence (caller holds `PathLock::on(expected_canonical)` outside global `ws.state` lock!):
     1. Validate extension is `.dxf` or `.dwg` (caller guarantees `new_bytes` matches the target's own extension — NO cross-format overwrite!).
     2. `check_unlinked(raw_target, scope.root())` AND `scope.resolve(raw_target, false) == expected_canonical` (refuses symlinks or moved/escaped paths).
     3. Read current on-disk bytes of `expected_canonical`; if `NotFound` or `sha256(on_disk) != expected_disk_sha256`, return `SaveError::Conflict("drawing changed or removed on disk since it was opened — export a copy or reload first")` without writing anything!
     4. Compute `bak_path = expected_canonical.with_extension("bak")`, verify `check_unlinked(&bak_path, scope.root())`, and write the **original** `on_disk` bytes to `bak_path` via `write_atomic_no_follow` (if backup fails, abort without touching the original file!).
     5. Write `new_bytes` to `expected_canonical` via `write_atomic_no_follow`.
     6. Return `SaveResult { path, backup_path, bytes, sha256_prefix, new_sha256, dwg_diagnostics }`.

---

### Track A3 (`src/edit_layout.rs` + `src/clip_poly.rs`) — Paper Space Editing, MVIEW, Polygonal Clipping & VPLAYER

#### Polygonal Viewport Clipping (`src/clip_poly.rs` — pure 2D geometry, native + `wasm32`)
1. `pub fn point_in_polygon(p: Point, poly: &[Point]) -> bool`: even-odd ray-casting test (handles arbitrary convex & concave simple polygons).
2. `pub fn clip_segment_polygon(a: Point, b: Point, poly: &[Point]) -> Vec<(Point, Point)>`: ray-edge parameter intersection `t ∈ [0, 1]` + sorted dedup + midpoint-inside filter. Exact for **both convex and concave** polygons!
3. `pub fn decompose_polygon_to_convex(poly: &[Point]) -> Vec<Vec<Point>>`:
   - Fast path: if `is_convex(poly)` (rectangles, circles, convex polygons), returns `vec![poly.to_vec()]`.
   - Concave path (e.g. L-shaped detail viewport): ear-clipping triangulation returning convex triangles with consistent CCW winding.
4. `pub fn clip_polygon_convex(subject: &[Point], convex_clip: &[Point]) -> Vec<Point>`: Sutherland-Hodgman against a single convex polygon.
5. `pub fn clip_even_odd_loops(loops: &[&[Point]], clip_poly: &[Point]) -> Vec<Vec<Point>>`:
   - Collects all clipped outer & hole contours across every convex piece `C_k` of `decompose_polygon_to_convex(clip_poly)` (clipped via `clip_polygon_convex`) into **ONE flat `Vec<Vec<Point>>` belonging to ONE single CADV even-odd fill record**!
   - **Why ONE fill record preserves donut holes with zero AA seams:** `web/cadv.js:146-156` builds a single `Path2D` from all loops in a fill record and invokes `ctx.fill(path, "evenodd")` once; because triangles `C_k` are disjoint in interior, the even-odd parity of any point in `C_k` equals `(inside outer ^ inside hole)` with zero anti-aliasing seam along shared internal triangle edges! Stroked outlines are clipped separately by `clip_segment_polygon`. Apply the exact same single-record rule to `Wipeout` masks!
6. `pub fn circle_to_polygon(cx: f64, cy: f64, r: f64, segments: usize) -> Vec<Point>`: deterministic 64-segment closed ring for circular viewports.

#### Paper Space Layout & Viewport Ops (`src/edit_layout.rs`)
1. **`add_layout(doc, name, paper_mm: Option<[f64; 2]>, plot_style_sheet: Option<&str>) -> Result<Handle>`**:
   - Case-insensitive duplicate & `"Model"` check before calling `doc.add_layout(name)`.
   - Sets `Layout.min_limits = (0.0, 0.0)`, `Layout.max_limits = (w, h)`, `Layout.paper_width = w`, `Layout.paper_height = h` (default A3 landscape `420.0 × 297.0 mm`), `Layout.plot_paper_units = PlotPaperUnits::Millimeters.to_code()` (`i16`, `acadrust-0.6.9/src/objects/plot_settings.rs:28-31`), `Layout.paper_size` (e.g. `"ISO_A3_(420.00_x_297.00_MM)"` or `format!("Custom_{w:.0}x{h:.0}mm")`), sets `Layout.plot_style_sheet` if supplied, and clears `Layout.raw_plot_settings_codes` so DXF writer serializes the new struct fields.
2. **`copy_layout(doc, source_name, new_name) -> Result<Handle>`**:
   - Case-insensitive lookup of `source_name` (refusing `"Model"` or missing) and check `new_name` (refusing `"Model"` or duplicate).
   - Creates `new_name` via `doc.add_layout(new_name)`, copies `min_limits`, `max_limits`, `paper_width`, `paper_height`, **`paper_size`**, **`plot_paper_units`**, and `plot_style_sheet` (clearing `raw_plot_settings_codes`).
   - Collects all non-overall (`!(Viewport && vp.id == 1)`) entities from source's `*Paper_Space*` block, builds an `old_handle -> new_handle` remap map (including `clip_boundary_handle`!), clones entities in two passes (non-viewport entities first so `clip_boundary_handle` targets exist before viewports are added!), adds each via `doc.add_entity_to_layout(cloned, &new_name)`, and explicitly restores each cloned viewport's exact `frozen_layers` after `add_entity_to_layout` (preventing `frozen_in_new_viewport` from polluting an intentionally empty frozen list!). Does **not** manually duplicate entries in `Layout.viewports` since `add_entity_to_layout` already registers them.
3. **`rename_layout(doc, old_name, new_name) -> Result<()>`**:
   - Case-insensitive check refusing `"Model"` as old or new, missing `old_name`, or duplicate `new_name`.
   - Updates `Layout.name` and re-keys the entry in `ACAD_LAYOUT` dictionary cleanly.
4. **`delete_layout(doc, name) -> Result<Vec<Handle>>`**:
   - Case-insensitive check refusing `"Model"` or missing layout.
   - Removes all entities owned by the layout's `*Paper_Space*` `BlockRecord` via `doc.remove_entity`, removes the `Layout` from `doc.objects` and `ACAD_LAYOUT`.
   - **Default `*Paper_Space` invariant**: if deleting the layout whose block is the primary `*Paper_Space` (required by `acadrust`'s DWG writer `object_writer/mod.rs:42-56`), promote the next remaining Paper Space layout's block or keep an empty unlinked `*Paper_Space` shell / verify exact DWG & DXF round-trip in `edit_layout.rs` tests when deleting the first layout!
5. **`add_viewport(doc, spec: AddViewportSpec, touched) -> Result<Handle>`**:
   - `AddViewportSpec`: `{ layout, layer, center: [f64; 2], width, height, view_center: [f64; 2], scale: Option<f64>, view_height: Option<f64>, twist_deg: f64, locked: bool, frozen_layers: Vec<String>, clip_polygon: Option<Vec<[f64; 2]>>, clip_circle: Option<[f64; 3]> }`.
   - Rejects `"Model"`, missing layout, both `clip_polygon` AND `clip_circle` supplied simultaneously, invalid dimensions/radius/scale, or unknown layer in `frozen_layers`.
   - **Default `Layout1` invariant**: checks if the target layout already has an overall `Viewport (id == 1)`; if missing (e.g. default `Layout1` created by `CadDocument::new()`), synthesizes and adds the overall `id == 1` viewport first so DWG round-trip restores `id >= 2` properly!
   - **Correct order of bounds vs scale**: if `clip_polygon` (≥3 finite points) or `clip_circle` (`r > 0`) is given, creates the closed `LwPolyline` / `Circle` boundary in `layout` FIRST, computes the final boundary AABB → `(center, width, height)`, and **then** computes `view_height = height / scale` (when `scale` is given) so the requested `1:N` scale matches the actual clipped viewport height!
   - Sets `vp.id = max_id_in_layout.max(1) + 1` (`>= 2`), `vp.status = ViewportStatusFlags::default_on()`, `vp.status.locked = spec.locked`, `vp.status.non_rectangular_clipping = boundary_handle.is_some()`, `vp.clip_boundary_handle = boundary_handle.unwrap_or(Handle::NULL)`, `vp.dxf_status = Some(vp.id)`, `vp.custom_scale = scale.unwrap_or(height / view_height)`.
   - Adds via `doc.add_entity_to_layout(EntityType::Viewport(Box::new(vp)), &actual_layout_name)` and restores exact `frozen_layers` (preventing unwanted `frozen_in_new_viewport` injection when user specified explicit frozen layers!). Does NOT double-append `Layout.viewports`.
6. **`edit_viewport(doc, spec: EditViewportSpec, touched) -> Result<()>`**:
   - Finds `Viewport` (`id >= 2`) in `layout` by `handle`. Rejects both `clip_polygon` & `clip_circle`, or `clear_clip` combined with a new clip.
   - Updates optional `center`, `width`, `height`, `view_center`, `scale` (recomputing `view_height = vp.height / scale` & `custom_scale`), `view_height`, `twist_deg`, `locked`, `active` (updating `status.is_on`, `status.is_off`, **AND** `dxf_status = Some(if active { vp.id } else { 0 })` so `load.rs:984` & DXF writer agree!).
   - On `clear_clip: true`: clears `status.non_rectangular_clipping = false` and sets `clip_boundary_handle = Handle::NULL` without deleting the old boundary entity (preserving it if shared or user-drawn).
   - On new `clip_polygon` / `clip_circle`: creates new boundary entity in `layout`, updates `clip_boundary_handle` & `non_rectangular_clipping = true`, updates `center`/`width`/`height` to match new boundary AABB, and recalculates `view_height` if `scale` is set.
7. **`set_viewport_layers(doc, layout, viewport_handle, freeze: &[String], thaw: &[String], touched) -> Result<Vec<String>>`**:
   - Resolves `freeze` names case-insensitively against `doc.layers` (fails plainly if a `freeze` layer does not exist); resolves `thaw` names and removes matching handles from `vp.frozen_layers`; appends new `freeze` handles deduplicated. Returns sorted frozen layer names.

---

## 4. Wave 2 Integration Contracts (Rust Wire ↔ Web UI)

### 4.1 Model, Loader, Renderer & Pick Wiring (`V020-W2-RustWire`)
1. **`src/model.rs` & `src/load.rs`**:
   - `BlockDef` gains `pub attdefs: Vec<AttDefInfo>` (`{ tag, prompt, default_value, invisible }`) and `pub is_xref: bool`, populated on initial load AND after every edit so `/api/info` `blocks[]` is always identical.
   - `LayoutSpace` gains `pub paper_bbox: Option<Aabb>` (from `Layout.min_limits..max_limits` / `paper_width × paper_height`) so **empty Paper Space layouts** remain visible & editable in the UI tab bar without changing `LayoutSpace::has_content()` (preserving `tests/m1_loader_corpus.rs` and `cad sheets`!).
   - `LayoutViewport` gains `pub clip_polygon: Option<Vec<Point>>`, `pub view_center: Point`, `pub view_height: f64`, `pub scale: f64`, `pub twist_deg: f64`, `pub locked: bool`. In `src/load.rs`, when `vp.status.non_rectangular_clipping && !vp.clip_boundary_handle.is_null()`, resolves the referenced Paper Space entity (`LwPolyline`/`Polyline`/`Circle`/`Ellipse`/`Spline`) and flattens it to `clip_polygon` (`Vec<Point>` in paper space), keeping `clip_rect` as its AABB search envelope.
   - `LayerDef` / `RawStyle` / `EffectiveStyle` (`src/model.rs`, `src/spatial.rs:668-705`, `src/plot_style.rs:153-164`): preserve and inherit canonical `linetype_name: Option<SmolStr>` through `ByLayer`/`ByBlock` resolution so `QSELECT` filters by effective linetype name cleanly (updating existing struct literals in `tests/m1_geom_spatial.rs` and `tests/m2_pdf.rs`).
2. **`src/render.rs` & `src/pdf.rs` (Polygonal Viewport Clipping across all 4 outputs)**:
   - **PNG (`tiny-skia`)**: add `render_layout_png` (and share with `render_drawing_png` when a layout is specified); when `vp.clip_polygon` is `Some(poly)`, build a `tiny_skia::Mask` from `poly` (`FillRule::EvenOdd`) and apply to the entire viewport pass (lines, hatches, text, `XLINE`/`RAY`, `Wipeout`, `RasterImage`)!
   - **SVG**: when `vp.clip_polygon` is `Some(poly)`, wrap the viewport pass in `<g clip-path="url(#vpN)">` with `<clipPath id="vpN"><polygon points="..."/></clipPath>`.
   - **PDF (`src/pdf.rs`)**:
     - Upgrade `Pass.clip` from `Option<Aabb>` to `Option<ClipRegion>` (`Rect(Aabb)` | `Polygon(Vec<Point>)`), using `krilla` `surface.push_clip_path(&poly_path, &FillRule::EvenOdd)` nested cleanly inside any fixed-scale page `frame` clip!
     - Fix `src/pdf.rs:399-413` so `vp.is_layer_frozen(&style.layer)` filters `XLINE`/`RAY` in Paper Space viewports too!
     - When `vp.clip_polygon.is_some()`, do NOT also stroke the bounding `vp.clip_rect` frame (the Paper Space boundary entity draws the actual non-rectangular frame!).
   - **CADV (`src/render.rs`)**:
     - Upgrade `add_clipped` to accept `Option<ClipRef>` (`Rect(Aabb)` | `Polygon(&[Point])`).
     - Clip ALL linework, custom-linetype/hatch-pattern/SHX detail strokes, and wipeout masks via `clip_poly::clip_segment_polygon` (fixing the detail-stroke bypass!).
     - Clip multi-contour fills/hatches via `clip_poly::clip_even_odd_loops` (preserving donut holes & avoiding interior triangle seams!).
     - Text clipped by `point_in_polygon(bbox_center, poly)` (documented CADV v1 behavior; RasterImages in Paper Space remain behind CADV per `src/render.rs:1010-1014`).
     - When `vp.clip_polygon.is_some()`, omit the synthetic `vp.clip_rect` rectangle frame so only the actual Paper Space boundary entity draws.
3. **`src/geom.rs` & `src/workspace.rs` (Pick & Query)**:
   - Paper Space pick (`workspace.rs:625-646`): skip projected Model Space hits whose paper point fails `point_in_polygon(pt, poly)` when `vp.clip_polygon` is `Some(poly)`. Also allow picking a Paper Space viewport frame / boundary to return `{ handle, kind: "VIEWPORT", viewport: { ... } }` so clicking a viewport lets the user edit scale / `VPLAYER` directly!
   - Clicking an `ATTRIB` text on canvas resolves to its owning `INSERT` handle (matching `src/edit.rs:1106-1110`) and `/api/grips` returns `attributes: [{ tag, value, invisible }]`.
   - `EntityQuery` (`GET /api/query` & MCP `cad_query`) gains `block_name`, `color_aci` (effective ACI `1..=255`), `linetype` (case-insensitive name), `attr_tag`, `attr_value`:
     - When `block_name`, `attr_tag`, or `attr_value` is present: matches top-level `INSERT`s (requiring `attr_tag` and `attr_value` to match the **same** attribute on that `INSERT`), deduplicates by top-level `INSERT` handle **before** applying `offset`/`limit` pagination!

### 4.2 Transactional `EditSession` & New `EditOp`s (`src/edit.rs`)
- `EditSession` monotonic `rev_id` / `saved_rev_id` (`current_rev_id()`, `dirty()`, `mark_saved()`, `mark_saved_rev(rev_id)`) is implemented and tested (including `tests/v16_edit.rs` & `crates/cad-wasm/tests/contract.rs`) in Wave 1 `V020-W1-Blocks`; Wave 2 wires the 14 new `EditOp` variants and exposes `X-Cad-Edit-Rev: <rev_id>` on `modified_dxf`/`modified_dwg` exports (and `rev_id` in WASM export results).
- Add all 14 `EditOp` variants (`#[serde(tag = "op", rename_all = "snake_case")]`) using **flat, collision-free field names**:
  1. `CreateBlock { name, base_point: [f64; 2], handles: Vec<String>, #[serde(default)] attdefs: Vec<AttDefSpec>, #[serde(default)] keep_source: bool }`
  2. `InsertBlock { name, #[serde(default = "default_layer")] layer: String, pos: [f64; 2], #[serde(default = "default_one")] scale_x: f64, #[serde(default = "default_one")] scale_y: f64, #[serde(default)] rotation_deg: f64, #[serde(default)] attr_values: Vec<AttrValueUpdate> }`
  3. `EditAttributes { handle: String, attr_values: Vec<AttrValueUpdate> }`
  4. `AddDimAngular { #[serde(default = "default_layer")] layer: String, vertex: [f64; 2], p1: [f64; 2], p2: [f64; 2], arc_point: [f64; 2], text_override: Option<String>, text_height: Option<f64> }`
  5. `Align { handles: Vec<String>, src1: [f64; 2], dst1: [f64; 2], src2: [f64; 2], dst2: [f64; 2], #[serde(default)] scale_to_fit: bool }`
  6. `Purge {}`
  7. `Audit { #[serde(default)] fix: bool }` *(only mutates when `fix: true`)*
  8. `AddLayout { name: String, paper_mm: Option<[f64; 2]>, plot_style_sheet: Option<String> }`
  9. `CopyLayout { source: String, new_name: String }`
  10. `RenameLayout { old_name: String, new_name: String }`
  11. `DeleteLayout { name: String }`
  12. `AddViewport { layout: String, #[serde(default = "default_layer")] layer: String, center: [f64; 2], width: f64, height: f64, view_center: [f64; 2], scale: Option<f64>, view_height: Option<f64>, #[serde(default)] twist_deg: f64, #[serde(default)] locked: bool, #[serde(default)] frozen_layers: Vec<String>, clip_polygon: Option<Vec<[f64; 2]>>, clip_circle: Option<[f64; 3]> }`
  13. `EditViewport { layout: String, handle: String, center: Option<[f64; 2]>, width: Option<f64>, height: Option<f64>, view_center: Option<[f64; 2]>, scale: Option<f64>, view_height: Option<f64>, twist_deg: Option<f64>, locked: Option<bool>, active: Option<bool>, clip_polygon: Option<Vec<[f64; 2]>>, clip_circle: Option<[f64; 3]>, #[serde(default)] clear_clip: bool }`
  14. `SetViewportLayers { layout: String, handle: String, #[serde(default)] freeze: Vec<String>, #[serde(default)] thaw: Vec<String> }`
- **Layout editing permissions (`src/serve.rs` & `crates/cad-wasm/src/workspace.rs`)**:
  - Model Space entity ops remain restricted to `"Model"` (and non-Diff tabs).
  - The 7 layout/viewport ops (`add_layout`, `copy_layout`, `rename_layout`, `delete_layout`, `add_viewport`, `edit_viewport`, `set_viewport_layers`) plus `purge` and `audit` are allowed regardless of which layout tab is active (still refused on Diff tabs!).

### 4.3 Unified HTTP & WASM Path Protocol (`src/serve.rs`, `crates/cad-wasm/`, `web/wasm-worker.js`, `web/transport.js`)

Both HTTP (`serve.rs`) and WASM (`web/wasm-worker.js`) dispatch the **exact same HTTP-style paths** via `transport.js`'s existing `{ id, method, path, headers, body, parts }` envelope:

| Route | Mode | Request | Response |
| --- | --- | --- | --- |
| `POST /api/save?tab=<id>` | HTTP only | `{}` (explicit `tab` required; writes in original file's own `.dxf`/`.dwg` extension only) | `200 SaveResult` (`{ path, backup_path, bytes, sha256_prefix, dwg_diagnostics? }`) · `400` if uploaded/diff/clean (`!edit.dirty()`) · `409` if disk bytes changed/removed |
| `POST /api/mark-saved?tab=<id>` | HTTP (uploaded tabs) + WASM | `{ "rev_id": <u64> }` (the exact `X-Cad-Edit-Rev` exported & written before `writable.close()` resolved) | `200 { dirty: bool, saved_rev_id: u64, current_rev_id: u64 }` (calls `edit.mark_saved_rev(rev_id)`; if a newer edit occurred while writing, `dirty` stays `true`!) |
| `POST /api/publish` | HTTP + WASM | `{ scope: "tab" \| "folder", tab?: string, layouts?: string[], fit?: "a3"\|"a1"\|..., scale?: "fit"\|"1:100"\|..., plot_style?: "auto"\|"none"\|"monochrome"\|"grayscale"\|"<name>", lang?: "en"\|"ko" }` | `200 application/pdf` (`Content-Disposition: attachment; filename="...-publish.pdf"`) |
| `POST /api/wblock?tab=<id>` | HTTP + WASM | `{ handles?: string[], block?: string, base_point?: [x, y], format?: "dxf"\|"dwg" }` | `200` DXF or DWG bytes (+ `X-Cad-Dwg-Diagnostics` header when `dwg`) |
| `POST /api/audit?tab=<id>` | HTTP + WASM | `{ fix?: bool }` (`fix: false` is read-only with zero dirty/undo change; `fix: true` runs through `EditSession`!) | `200 { report: AuditReport, info?: Info, edit?: EditSummary }` |
| `POST /api/restore-draft?tab=<id>` | WASM only | Raw DXF bytes (`Content-Type: application/octet-stream`) | `200 { info, dirty: true }` (parses via DXF reader even if original tab was `.dwg`, preserving tab's `unit`, `content_key`, and folder XREF/sidecar resolver!) |

- **Folder Publish (`scope: "folder"`) deterministic contract**:
  - Works even when no tab is open (`tab` omitted).
  - Iterates folder drawings in deterministic sorted `name` order. For any drawing currently open in a tab that has an `EditSession` (`tab.core.edit.is_some()`), uses the live `tab.core.drawing` (so even an uploaded/WASM tab that was just saved to disk via File System Access API and marked clean still publishes its edited drawing instead of reverting to the original uploaded bytes!); otherwise loads from disk (HTTP, via `scope_resolver`) or stored uploaded bytes (WASM, via folder sidecar resolver).
  - If `layouts` is omitted/empty, expands each drawing's `has_content()` layouts (or Model Space fallback). If an unreadable drawing fails in folder mode, returns `400` naming the failing file cleanly.
- **`POST /api/save` per-tab serialization & original-hash safety (`src/serve.rs`)**:
  - `TabEntry` stores `raw_path: PathBuf` (captured **before** `scope.resolve` — in `POST /api/agent-open`, combine relative path with `scope.root()` just like `src/cad_gen.rs:236-248` prior to resolving!), and `disk_sha256: Option<[u8; 32]>` (hashed from the exact bytes read at open time, updated on save or disk reload).
  - `Workspace` holds a per-tab async gate using standard-library + Tokio primitives already in `Cargo.toml`: `tab_locks: std::sync::Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>` (clone the `Arc` and drop the `std::sync::Mutex` guard immediately before `.lock().await`; never hold the global `ws.state` lock during file I/O!). ALL single-tab mutating routes (`POST /api/save`, `POST /api/mark-saved`, `POST /api/edit`, `POST /api/edit/undo`, `POST /api/edit/redo`, `POST /api/audit` when `fix: true`, `POST /api/tabs/{id}/unit`, `POST /api/tabs/{id}/swap`, `DELETE /api/tabs/{id}`, and `POST /api/agent-open` reloading that tab) acquire that tab's `tokio::sync::Mutex` so a tab can **never** be replaced or closed between serialization, disk write, and state commit!
  - `savable` in `/api/info` is `true` **only** when `!tab.core.uploaded && tab.old_path.is_none() && tab.disk_sha256.is_some()` AND `ws.scope.resolve(&tab.raw_path, false).is_ok()`.
  - Handler sequence for `POST /api/save?tab=<id>`:
    1. Acquire per-tab async `tab_lock` (outside `ws.state`).
    2. Under `ws.state.read()`: clone live `Arc<TabEntry>`, verify `savable` AND `edit.as_ref().is_some_and(|e| e.dirty())` (`400` if clean or not savable), serialize `new_bytes` (+ `dwg_diagnostics` for `.dwg`) outside `ws.state`.
    3. Acquire `PathLock::on(&tab.canonical_path)` (serializing cooperative cross-process writers including `/mcp` `cad_create_*`!).
    4. Call `publish::save_with_backup(&ws.scope, &tab.raw_path, &tab.canonical_path, &disk_sha256, &new_bytes, dwg_diagnostics)` (verifies `check_unlinked` on `raw_path` & `.bak`, verifies on-disk hash still equals `disk_sha256`, writes original bytes to `<stem>.bak` via `write_atomic_no_follow`, then atomically writes `new_bytes` to target; returns `409` BEFORE writing if disk changed!).
    5. Under `ws.state.write()`: update live tab (`edit.mark_saved()`, `disk_sha256 = new_sha256`, `info["dirty"] = false`), then release `PathLock` and `tab_lock`. Because `tab_lock` remained held from step 1 through step 5, step 5 cannot observe a stale tab replacement!
- **`/api/info` additions (both HTTP & WASM)**:
  - `savable: bool` (always `false` in WASM)
  - `blocks: [{ name, attdefs: [{ tag, prompt, default_value, invisible }] }]` (sorted non-anonymous, non-XREF blocks)
  - `layouts` includes **all** Paper Space layouts (using `paper_bbox` as fallback `bbox` when empty) with `has_content: bool` and `viewports: [{ handle, center: [x,y], width, height, view_center: [x,y], view_height, scale, twist_deg, active, locked, non_rectangular, frozen_layers: [String] }]`.

### 4.4 MCP & CLI Extensions (`src/mcp.rs`, `src/main.rs`)
- **MCP (`src/mcp.rs`) — zero new top-level tools (stays 17 stdio / 19 HTTP)**:
  - `cad_edit`: accepts all 14 new `EditOp` variants (48 ops total).
  - `cad_query`: adds optional `block_name`, `color_aci`, `linetype`, `attr_tag`, `attr_value`.
  - `cad_export`: adds `kind: "publish_pdf" | "wblock_dxf" | "wblock_dwg"`:
    - `publish_pdf`: optional `layouts: [String]`, `fit: String` (default `"a3"`), `scale: String` (default `"fit"`), `plot_style: String` (default `"auto"`). Writes multi-page PDF to `output` (same existing same-extension safety contract inside `--root`).
    - `wblock_dxf` / `wblock_dwg`: accepts `handles: [String]` OR `block: String`, optional `base_point: [x, y]`, writes standalone drawing to `output` (returns `dwg_diagnostics` for `wblock_dwg`).
- **CLI (`src/main.rs`)**:
  - `cad publish <PATH> --out <PDF> [--fit a3] [--scale fit] [--layouts L1,L2] [--ctb <STYLE>] [--input-unit <U>] [--json]` — supports single drawing or folder; checks `check_output_collisions` so `--out` never overwrites an input drawing!
  - `cad purge <FILE> --out <FILE> [--json]` — refuses existing `--out` via `create_new` (never overwrites).
  - `cad audit <FILE> [--fix --out <FILE>] [--json]` — read-only report without `--fix`; with `--fix` requires `--out` and refuses existing `--out` via `create_new`.

### 4.5 Web UI & Browser Autosave (`V020-W2-WebUI`)
- **Draft & Layout UI**:
  - `web/index.html` uses the **existing `#layout-tabs`** container (`web/index.html:408`): adds `+` (New Layout) and active Paper Space layout actions (`Copy`, `Rename`, `Delete`, `+ MVIEW`, `VPLAYER`) when viewing or editing layouts.
  - Adds commands/dialogs: `B` (Block), `I` (Insert + attribute fields from `info.blocks`), `ATTEDIT` (inline editable attribute inputs inside `Ctrl+1` Properties when an `INSERT` or its `ATTRIB` text is selected), `DAN` (Angular Dim), `AL` (Align), `PU` (Purge), `AUDIT` (diagnostics modal + Fix button), `WBLOCK`, `QSELECT` (filter dialog using `/api/query` → selects returned handles on canvas), `PUBLISH` (multi-layout/folder PDF dialog with `A0`–`A4`/Letter, orientation, exact scale `Fit`/`1:10`..`1:500`/custom, plot style `Auto`/`None`/`Monochrome`/`Grayscale`/tables), `MVIEW` (rect / polygon / circle + scale), `VPLAYER` (per-viewport layer freeze toggle on selected viewport from `#layout-tabs` or `/api/info` `viewports[]` list!).
  - When a Paper Space layout is empty, render its paper rectangle (`paper_bbox`) so the user can place `MVIEW` viewports immediately.
  - BYOK (`web/agent-byok.js`): update `cad_edit` (48 flat ops with `scale_to_fit`, `attdefs`, `attr_values`, `clip_polygon`/`clip_circle`) & `cad_query` (`block_name`, `color_aci`, `linetype`, `attr_tag`, `attr_value`), keeping `BYOK_TOOLS.length === 13` and passing `web/agent-byok.test.mjs` flat-schema / no-union / no-`additionalProperties` checks! Update `web/app.js:5083-5096` so BYOK `cad_query` forwards all new fields and BYOK `cad_edit` respects active layout for layout ops.
- **True `Ctrl+S` Save & IndexedDB Autosave (`web/draft-store.js`)**:
  - `web/draft-store.js` (IndexedDB DB name `"cad-drafts-v1"`, store `"drafts"`, dynamically imported ONLY when `transport.mode === "wasm"`, copied into `dist/web` by `scripts/build-web.mjs`):
    - Keyed by `tab.info.content_key` (`<sha256[..16]>/<file_name>` — NOT ephemeral `tab_id`!).
    - Debounced 2s after edits, stamped with `editSeq`; ignores stale async writes if a save or discard completed in between.
    - No arbitrary size cap: on real IndexedDB `QuotaExceededError`, keeps any previous draft and shows a one-time manual-save toast.
    - On opening a drawing in WASM mode whose `content_key` has a saved draft, shows `#draft-restore` banner (`Restore` → `POST /api/restore-draft?tab=<id>` keeping `dirty = true` until saved/discarded; `Discard` → deletes draft from IndexedDB).
  - **Save button & `Ctrl+S` separation from Markup save**:
    - Drawing edits and markup edits track independent dirty flags (`tab.dirty` vs `tab.markupDirty`).
    - When `Ctrl+S` is pressed:
      - If `tab.markupDirty`: runs existing markup ETag save (`saveMarkup`, preserving `412` conflict banner).
      - If `tab.dirty`:
        - HTTP disk-backed (`tab.info.savable`): calls `POST /api/save?tab=<id>`; on `200`, marks clean and toasts `"Saved (backup: <name>.bak)"`; on `409`, keeps `dirty = true` and shows conflict toast instructing user to export a copy or reload.
        - WASM / uploaded: if `window.showSaveFilePicker` exists, exports modified DXF/DWG bytes together with its exact `rev_id` (`X-Cad-Edit-Rev`), writes via `FileSystemFileHandle` (reusing `tab.saveHandle` on subsequent `Ctrl+S`), and **only after `writable.close()` resolves**, calls `POST /api/mark-saved?tab=<id>` with `{ rev_id }`: deletes the IndexedDB draft and marks UI clean **only if the response returns `dirty === false`** (if a newer edit arrived while the file was writing, `dirty` stays `true` and the newer recovery draft is preserved!). On user `AbortError` cancel, does nothing — does NOT fall back to download and does NOT delete draft. On browsers without `showSaveFilePicker`, triggers DXF/DWG download and preserves the recovery draft until a confirmed save or explicit Discard (never deleting it on tab close!).
- **White-Label Anchor Preservation (`sync-cad-v011.mjs`)**:
  - Must keep all 27 string replacements intact across `web/index.html`, `web/app.js`, `web/styles.css`, `web/i18n.js`, `web/agent-byok.js`, `web/cad-gen.js`, and `THIRD_PARTY_NOTICES.md`.

---

## 5. Added Guards & Left Out (`anti-defensive-build`)

### Added Guards

| Guard | Ordinary trigger | User sees |
| --- | --- | --- |
| `POST /api/save` checks `savable`, `dirty()`, `check_unlinked` on target & `.bak`, per-tab async lock, `PathLock::on`, and on-disk SHA-256 before writing | User saves edits to a drawing modified externally, opened as upload/Diff, or behind a symlink | `409` conflict without overwriting external changes (or browser download/picker for uploads); symlinks refused |
| `.bak` written from prior on-disk bytes before replacing target | User presses `Ctrl+S` on a local `.dwg`/`.dxf` in `cad serve` | Previous file preserved as `<stem>.bak`; backup failure aborts before touching original |
| `purge_document` full reachability closure (`Model`, `Paper`, XREFs, `ACAD_TABLE` handle+name, `*D`, `MultiLeader` handles, `DimStyle`, header, `ATTRIB`, `VPLAYER` frozen layers, `"0"`, `"Defpoints"`) | User runs `PURGE` on any real architectural/MEP drawing | Never deletes used blocks, arrow blocks, or viewport-frozen layers |
| `delete_layout` / `rename_layout` / `copy_layout` refuse `"Model"` | User targets Model Space | Plain error `"cannot modify the Model layout"` |
| `cad publish` `check_output_collisions` & `cad purge`/`audit --fix` `create_new` | User points `cad publish --out` at an input drawing, or points `cad purge`/`audit --fix --out` at any existing file | Plain refusal without overwriting the input (publish) or any existing file (purge/audit) |
| `add_viewport` / `edit_viewport` reject simultaneous `clip_polygon` + `clip_circle` | Caller sends conflicting clip specs | Plain validation error; existing viewport unchanged |

### Left Out, and the Result
- **Interactive `BEDIT` isolated block-editor canvas**: Users define blocks (`BLOCK`), insert them (`INSERT`), edit attribute values (`ATTEDIT`), or explode & re-block (after running `PURGE` to free the old block name if reusing the same name).
- **Associative dimension/hatch wall-tracking**: `DIMANGULAR` regenerates its `*D` block when the dimension itself is moved/rotated/scaled/mirrored/grip-dragged (including reflex angles `> 180°`), not automatically when adjacent walls move.
- **Double-click `MSPACE` pan-inside-viewport gesture**: Users select viewports from `/api/info` / Paper Space frame click and edit `view_center`, `scale`, `twist_deg`, `locked`, and `VPLAYER` in Properties / Layer Manager.
- **Arbitrary IndexedDB size cap (cut per review)**: Large drawings autosave whenever browser quota permits; real `QuotaExceededError` degrades cleanly to manual `Ctrl+S`.
- **`PDFIMPORT` (vector PDF → DXF)**: Deferred to Phase 5 (`v0.21`) as an independent parser track.
- **Version bump (`Cargo.toml` / `sync-version.mjs`)**: Separate release commit after Wave 2 merges and Linux CI + Aside live QA pass.

---

## 6. Acceptance Criteria & Verification

1. **Wave 1 Tests (in each worker's isolated worktree)**:
   - `V020-W1-Blocks`: `src/edit.rs`, `src/edit_block.rs`, & `src/edit_annot.rs` `#[cfg(test)]` — `CreateBlock` (replace & `keep_source`, `ATTDEF`, `entity_handles` pruned), `InsertBlock` (`from_definition` + multiline `\P` + R2018+ `embedded_mtext` geometry transform verified for string, insertion point, height, & rotation across DXF/DWG round-trip!), `EditAttributes` (`set_value` + `embedded_mtext` + atomic unknown-tag error), `AddDimAngular` (acute + **`270°` reflex angle** survive move/rotate/scale/mirror/grip + DXF/DWG round-trip!), `Align` (rigid & `scale_to_fit`), `Purge` (protects nested blocks, DWG handle-only `ACAD_TABLE`, `MultiLeader` both handles, `DimStyle` arrows, `VPLAYER` frozen layers, header defaults), `Audit` (`0` and `NaN` scales via `set_scale_unchecked`, `ERASE` leaves 0 false orphans, `fix: true` followed by re-audit = 0 issues), `Wblock` (handles & named block with non-zero `base_point` to DXF & DWG), and monotonic `rev_id` save/undo/branch-edit `dirty()` regression!
   - `V020-W1-Publish`: `tests/v20_publish.rs` — `PlotScale::parse`, `A0`/`A1`/`A2` page sizes, **actual emitted PDF path length check** for Model Space `1:100` (`1000 mm` wall → `10 mm` on paper) AND Paper Space `1:1` (no double scaling on a `1:100` viewport!), explicit `PublishPlotStyle::None` overriding layout's `.ctb`/`.stb` vs `Auto` loading it, multi-layout + multi-file folder `publish_pdf_bytes`, `save_with_backup` (creates `.bak`, `409` on external disk modification, refuses symlinks and outside `--root`).
   - `V020-W1-Layout`: `src/clip_poly.rs` & `src/edit_layout.rs` `#[cfg(test)]` — `clip_poly` tests (convex, concave L-shape, circle 64-gon, **donut hatch hole preserved with zero internal seams**), `AddLayout` (`raw_plot_settings_codes` cleared), `CopyLayout` (remaps `clip_boundary_handle` & preserves empty `frozen_layers`), `RenameLayout`, `DeleteLayout` (including deleting the **first/default `*Paper_Space` layout** + DXF & DWG round-trip!), `AddViewport` on both new layout AND **default `Layout1`** (rectangular, L-polygon, circle, exact `1:N` scale computed after clip AABB, `VPLAYER` `frozen_layers` + DXF & DWG round-trip), `EditViewport` (`active` syncs `dxf_status`, `clear_clip` preserves shared boundary), `SetViewportLayers`.
2. **Wave 2 Integration & Full `AGENTS.md` Gate**:
   - `tests/v20_wire.rs`: loopback HTTP `POST /api/save` (`.bak` created, undo/redo `dirty` tracks `saved_revision`, `409` on external disk edit, uploaded/diff tab refused), `POST /api/publish` (multi-layout & folder including edited open tab), `POST /api/wblock`, `POST /api/audit` (read-only vs `fix: true`), polygonal L-shaped viewport visual regression (with donut hatch, text, `XLINE`/`RAY`, `RasterImage`, `Wipeout`, and frozen layer across PNG, PDF, SVG, CADV, and Paper Space pick!), `QSELECT` top-level `INSERT` dedup + same-attribute `attr_tag`/`attr_value`, CLI `cad publish`/`purge`/`audit`, MCP `cad_edit` (48 ops) + `cad_query` + `cad_export(publish_pdf | wblock_dxf | wblock_dwg)`.
   - Full `AGENTS.md` suite: `cargo fmt --all -- --check`, `cargo check` (default + `--no-default-features`), `cargo clippy -- -D warnings` (default + `--no-default-features` + `wasm32-unknown-unknown`), `cargo nextest run --locked --workspace --all-targets`, `cargo test --workspace --doc`, `cargo deny --workspace check`, `cargo machete --with-metadata`, `node --test web/*.test.mjs` (including `draft-store.test.mjs`, `agent-byok.test.mjs` 13 tools / 48 flat ops), `node scripts/sync-version.mjs --check`, `node scripts/build-web.mjs`, and `sync-cad-v011.mjs` verification (`UI_BRAND_HITS=0` excluding `@bitefoundry/cad`).
3. **Live Aside Browser QA**:
   - Local `cad serve` (`Ctrl+S` → `.bak` created, `#layout-tabs` New/Copy/MVIEW/VPLAYER, `ATTEDIT` in Properties, `PUBLISH` modal) AND deployed `bitefoundry.dev/cad/` + `cadlint.pages.dev/` (WASM IndexedDB draft restore/discard banner, `consoleErrors: []`, desktop & mobile overflow = 0).

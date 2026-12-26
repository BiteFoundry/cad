# Plan — BiteFoundry CAD v0.18 (Phase 3: Real-World DWG/DXF Visual Fidelity — Pattern Hatches, Custom Linetypes, Polyline Widths, DRAWORDER, Rich Entities & STB)

> **Goal:** Bring BiteFoundry CAD's 2D rendering across CADV WebGL/Canvas2D, PNG, SVG (geometry/linetypes/widths/patterns), and PDF into visual parity with AutoCAD for: (Stage 3A) real **patterned hatch lines** (`Hatch.pattern.lines`), **custom `LTYPE` dash patterns** (`LineType.elements` + `$LTSCALE` + `plinegen`), **constant & variable `LwPolyline` widths** (filled ribbons), and **`SortEntitiesTable` (`DRAWORDER`)** for vector entities & `WIPEOUT`s; and (Stage 3B) **`MultiLeader`**, **`MLINE`**, **`XLINE`/`RAY`**, **`POINT`** (`$PDMODE`/`$PDSIZE`), **`TOLERANCE`**, **`DynamicBlockProperty`** inspection in `/api/pick`, and **`.stb` named plot styles** — with **zero new Cargo crates or npm packages**.
> **Prerequisite Base & Execution Stages:** To stay proportionate under `anti-defensive-build` and prevent merge conflicts with `v0.16`/`v0.17`, Phase 3 executes in **two sequential stages** on top of merged `v0.16` + `v0.17` `main` (which populates real `Hatch.pattern.lines` in `AddHatch` and `LineType.elements` in `SetProperties`/`UpsertLayer`):
> - **Stage 3A** (Pattern Hatches, Custom Linetypes, Wide Polylines, `DRAWORDER`): ~**1,150 lines** non-test (stop line `3,450`). Its two pure geometry modules (`src/hatch_pat.rs`, `src/linetype.rs`) can be written in parallel with `v0.17` Wave 1 as standalone modules once thin module hooks are committed.
> - **Stage 3B** (Rich Entities, Dynamic Block Inspector & `.stb` Named Plot Styles): ~**1,050 lines** non-test (stop line `3,150`), executed cleanly after Stage 3A merges.
> **Don't:** No new Cargo crates or npm packages; no `acadrust` `render` feature activation (read-only reference only); no arbitrary fixed segment caps (`MAX_PATTERN_SEGS`, `MAX_DASH_SEGS`) or zoom-out linetype/TINT fallbacks (clip generation directly to the visible viewport/crop bounds instead!); no re-applying `pattern_angle`/`pattern_scale` onto `Hatch.pattern.lines` (already baked in by DXF/DWG); no exploding display geometry into ordinary `CadEntity` leaves (never duplicate `cad_grep` text or inflate `takeoff`/`diff` `LeafKey`s!); no breaking `CADV` v1 header offsets (`HEADER_BYTES = 48`, 12B style, 20B segment, offsets 40/44); no skipping `XLINE`/`RAY`/`POINT` via empty/sub-pixel BVH culling; no dropping `unsafe_code = "forbid"` or `DwgReadOptions::without_roundtrip_data()`; no deleting or weakening existing tests.
> **Done when:** All acceptance criteria in §5 pass across both Stage 3A and Stage 3B: rotated/vertical/holed pattern hatches (`ANSI31`, `CROSS`, `AR-CONC`), custom `LTYPE` + `$LTSCALE` + `plinegen`, constant & tapered `LwPolyline` widths (without takeoff inflation), `DRAWORDER` across PNG/PDF/CADV, `MultiLeader`/`MLINE`/`XLINE`/`RAY`/`POINT`/`TOLERANCE` without `cad_grep` duplication, Dynamic Block properties in `/api/pick`, real `is_stb = true` `.stb` plot styles across CLI/HTTP/WASM/Web, all migrated existing tests + `AGENTS.md` gates pass, and Aside QA passes with `consoleErrors: []`.
> **Objections:** One section per worker report with `file:line` evidence.

---

## 0. Search-First Findings (Verified Against `acadrust =0.6.9` & `HEAD = 372fca7`)

1. **`Hatch.pattern.lines` (`acadrust/src/entities/hatch.rs:338-394`, `entities/modification/explode/hatch.rs:118-148`, `io/dxf/writer/r12.rs:1738-1806`)**:
   - Both DXF and DWG readers already bake `pattern_angle` and `pattern_scale` (and double-hatch orthogonal lines) into `HatchPatternLine { angle, base_point, offset, dash_lengths }`. Do NOT re-apply `pattern_angle` or `pattern_scale`!
   - `offset` is a 2D vector in pattern/OCS XY (NOT rotated `(u, v)`): spacing perpendicular to `angle` is `offset · v`, per-row dash phase shift is `offset · u`, and `offset == (0, 0)` is a valid single pattern line!
2. **`SortEntitiesTable` (`acadrust/src/objects/sort_entities_table.rs:42-83,292-298`, `render/compile.rs:1549-1566,3640-3668`)**:
   - Match by `block_owner_handle` (NOT `owner_handle`, which is the extension dictionary!) and honor `$SORTENTS` bits (`4 | 16`).
   - Sort key for EVERY entity is `table.effective_sort_handle(entity.common().handle).value()` ascending (stable tie-break to file order) — unlisted entities sort by their own handle, NOT after listed ones!
   - Must sort raw `&EntityType` slices BEFORE `Translator::entities` runs (`src/load.rs:121,149,336,368`) so `INSERT` + trailing `ATTRIB` (`RawAttr.entity_idx` at `:513-535,675-719`) stay aligned!
3. **`LineType.elements` & `LwPolyline` widths (`src/load.rs:293,465-476,798-803`, `src/model.rs:113-177`, `src/spatial.rs:670-674`, `acadrust/src/entities/lwpolyline.rs:16-19,56-68`)**:
   - Currently `src/load.rs:293,465-476,798-803` collapses linetypes to 6 enums and drops `linetype_scale` / `$LTSCALE` / `plinegen`, and `src/load.rs:858-865` drops `constant_width` (group 43) and per-vertex `start_width`/`end_width`.
4. **`MultiLeader`, `MLine`, `XLine`/`Ray`, `Point`, `Tolerance`, `DynamicBlockProperty`, `.stb`**:
   - `translate_document` takes `&CadDocument` (cannot call `&mut self` `CadDocument::explode_entity`, and `explode_*_with_context` are `pub(crate)`!). Use public `EntityType::flatten()` for `MultiLeader` lines/default arrows/landing + `doc.block_records` (by handle) & `doc.get_entity()` (`acadrust/src/document.rs:1329`, `document/explode.rs:42-46,93-107`) for custom arrows/block content; look up `ObjectType::MLineStyle` in `doc.objects` by handle/name for `MLine`.
   - `DynamicBlockProperty`: `doc.dynamic_definition_for_insert(insert_handle)` returns `Option<Handle>`; when `Some(def_handle)`, call `doc.dynamic_block_properties(def_handle, Some(insert_handle))` for EVERY `Insert` (not just `RawAttr` ones with ATTRIBs!), ignoring lookup failures so a bad dynamic block never blocks drawing load.
   - `.stb`: entities carry `plotstyle_flags` + `plotstyle_handle` and layers carry `plotstyle_handle` (resolved via `doc.get_subdictionary("ACAD_PLOTSTYLENAME")` `DictionaryWithDefault.entries` + default entry). `PlotStyleTable::resolve_*` are ACI-only; STB must look up `table.named_entries.get(name)` directly, and `src/plot_style.rs:29-41` must NOT append `.ctb` to `.stb` filenames!

---

## 1. Frozen Contracts

### 1.1 Stage 3A — Pattern Hatches, Custom Linetypes, Wide Polylines & `DRAWORDER`

#### 1.1.1 Hatch Pattern Clipping Engine (`src/hatch_pat.rs`)
- Reuses `crate::spatial::{Point, Aabb}` and `crate::geom`'s existing hatch loop selection & flattening (`src/geom.rs:598-604,1110-1149`) — no duplicate `HatchStyle` or loop-nesting code.
- Given OCS-flattened loops, `HatchPatternLineDef { angle, base: Point, offset: Point, dashes: Box<[f64]> }` (with `pattern_angle`/`pattern_scale` already baked in — NEVER re-applied!), and the **visible clip bounds** `clip_ocs: Aabb`:
  - Basis `u = (cos θ, sin θ)`, `v = (-sin θ, cos θ)`.
  - `spacing = offset · v`, `phase_shift = offset · u`.
  - If `|spacing| <= 1e-9`: emit the single scanline through `base` (when `offset == (0,0)` or parallel offset, matching `acadrust/src/entities/modification/explode/hatch.rs:139-145`).
  - Otherwise compute the exact visible row index range `[k_min..=k_max]` by projecting `loops_bbox ∩ clip_ocs` onto `v`, step ONLY rows overlapping the visible area, compute exact polygon-edge intersections on each row (`EvenOdd` / selected loops), and clip the row's dash pattern (preserving exact global dash phase `k * phase_shift` across holes and across viewport edges!).
  - Zero-period or all-zero-dash definitions emit a single solid clipped line (mathematical termination condition; NO arbitrary fixed segment cap or `None → TINT` fallback! Only hatches that genuinely have empty `pattern.lines` use the existing translucent tint).
  - Clipping runs in the hatch's OCS before applying OCS/INSERT `Affine2d` transforms (`src/load.rs:1314-1326` keeps raw OCS loops + OCS matrix or stores local pattern def alongside OCS).

#### 1.1.2 Custom Linetypes & Wide Polyline Ribbons (`src/linetype.rs`)
- **Custom Linetypes**:
  - Store document/XREF-scoped `Vec<LinetypeDef>` (`dashes: Box<[f64]>`, `pattern_len: f64`) referenced by compact `LinetypeId` through `RawStyle` → `LayerDef`/parent `INSERT` → `EffectiveStyle` (so XREFs with same-named different linetypes never collide, and per-entity memory stays tiny).
  - Compute effective world scale ONCE (`doc.header.linetype_scale * entity.linetype_scale`, falling back to `1.0` only when non-positive); preserve `LwPolyline.plinegen` (when `false`, restart dash phase at each original polyline vertex, NOT at arc-flattening sub-vertices; when `true`, carry phase continuously across segments!).
  - `stroke_dashed_polyline(pts, original_breaks, closed, plinegen, dashes, scale, clip_world)`: skips dash cycles wholly outside `clip_world` while preserving exact cumulative arc-length phase (`t` offset), renders `0.0`-length dot elements visibly (tiny cap/dot segment without stalling the loop), and handles 0-period definitions as continuous (NO arbitrary `MAX_DASH_SEGS` cap and NO zoom-out substitution to built-in linetypes!).
- **Wide Polyline Ribbons**:
  - Store `constant_width: f64` and optional per-vertex `widths: Box<[(f64, f64)]>` on `EntityKind::Polyline` (preserving `0→10` / `10→0` zero-width tips cleanly). Active whenever `constant_width > 0.0` OR any vertex has `start_w > 0.0 || end_w > 0.0`.
  - Compute closed ribbon polygon(s) in local OCS geometry (flattening bulged/variable-width arcs to render tolerance with linear width interpolation — never falsely claiming exact circular arc offsets!), then apply OCS & INSERT `Affine2d` (handling non-uniform scale & reflection).
  - **Display vs Metric/Diff BBox separation**: compute the transformed ribbon display bbox in BOTH top-level `entity_bboxes` AND rotated/scaled `INSERT` leaf bounds (`src/spatial.rs:744-752`) so wide ribbons whose centerline sits just off-screen are NOT culled, while `geom::entity_length`, `entity_closed_area`, `takeoff`, and `diff` (`src/diff.rs:257,277-283`) explicitly use the centerline bbox & centerline metrics!

#### 1.1.3 `DRAWORDER` Sorting & Render Pass Preservation (`src/load.rs`, `src/render.rs`, `src/pdf.rs`)
- **Load-time sorting (`src/load.rs:121,149,336,368`)**:
  - For each space/block (Model Space, Paper Space layouts, block definitions, XREF Model Space), check `$SORTENTS` bits (`4 | 16`) and look up `ObjectType::SortEntitiesTable` by `block_owner_handle`.
  - When present, sort the raw `&EntityType` slice by `table.effective_sort_handle(entity.common().handle).value()` ascending (stable tie-break to original order) BEFORE `Translator::entities` runs (preserving `INSERT` + trailing `ATTRIB` index alignment!), and mark `has_draworder = true` on the space/block (propagating nested `BlockDef.has_draworder` to the rendered space so sorted blocks inside unsorted spaces still preserve order!).
- **Render-time order preservation (`src/render.rs`, `src/pdf.rs`)**:
  - When `has_draworder == false` (and no visited block has `has_draworder == true`): keep existing single-pass style/pen batching 100% unchanged (`tests/m3_render.rs`, `tests/v15_fidelity.rs`).
  - When `DRAWORDER` is active: batch ONLY **adjacent identical pens/styles**, flushing immediately on ANY pen/style change OR fill↔stroke↔text↔wipeout transition so same-kind overlapping strokes (`A → B → A` in different colors) AND fill/stroke interleavings keep exact order across PNG, PDF, and CADV (reusing CADV v1's existing `passes` / `next_layer()` / `paper_style_start` mechanism at `src/render.rs:1511-1521,1662-1684`; zero CADV header format change!). Scope: vector entities + `WIPEOUT` (web raster images remain behind CADV).

#### 1.1.4 Frozen CADV v1 & Multi-Backend Mapping (PNG, SVG, PDF, CADV)
- Header stays `48` bytes, style `12` bytes, segment `20` bytes, Paper Space split at offset 40, `passCount` at offset 44, relative `f32` coords untouched:
  - **Pattern hatch** (with non-empty `pattern.lines`): emit clipped world segments with `dash = 0` and skip default `TINT` fill across CADV, PNG, SVG, and PDF.
  - **Custom linetype** (non-builtin dash array): emit world-space clipped dash segments + dot markers with `dash = 0` (preventing double-dashing) across CADV, PNG, SVG, and PDF.
  - **Wide polyline**: emit closed ribbon fill loops (using existing fill pass, skipping redundant centerline/outline) across CADV, PNG, SVG, and PDF (`pdf.rs` shares the same geometry generator instead of diverging on `flatten_curve`).

### 1.2 Stage 3B — Rich Entities, Dynamic Block Inspector & `.stb` Named Plot Styles

#### 1.2.1 Logical vs Display Geometry Separation (Zero `grep`/`takeoff`/`diff` Pollution!)
- NEVER emit exploded arrows, leader legs, tolerance frames, or MLine parallel lines as ordinary `CadEntity` leaves (that would duplicate `cad_grep` hits, break `tests/v02_attrs_grep.rs`'s exact `9 × 15` / `15` counts, and pollute `LeafKey` in `diff`/`takeoff`!).
- Instead represent each rich entity as a single logical `EntityKind` variant (carrying its own display sub-geometry + single searchable text where applicable) so:
  - `cad_grep` AND `src/diff.rs:471-480` text comparison see each `MultiLeader`/`Tolerance` text **exactly once** (preserving existing MultiLeader text diff behavior!).
  - `takeoff` & `diff` preserve original handles without counting decorative arrowheads/caps/frames/points/rays.
  - `pick_entity` & `edit_pick_handle` resolve cleanly to the logical entity's handle.
- **Rich Entity Contracts**:
  - **`MultiLeader`**: read-only translation using public `EntityType::flatten()` for leader lines/landing/default arrowheads + resolving custom arrowhead/content block references via `doc.block_records` (by handle) & `doc.get_entity()` (keeping the single text string for `cad_grep` and `diff` without duplicating it!).
  - **`MLine`**: look up `ObjectType::MLineStyle` in `doc.objects` by handle/name; emit parallel element offsets, vertex miters, segment breaks, closure, and start/end caps (honoring cap suppression flags).
  - **`XLine` & `Ray`**: store `(origin, dir, infinite_both: bool)` in a dedicated space side-list (`drawing.infinite_entities`, plus block-level infinite list propagated through `INSERT` transforms & `DRAWORDER` order!) so they are **excluded from `world_bbox` and `takeoff`** yet ALWAYS visited during rendering (never skipped by empty BVH!). Clip analytically (`t ∈ (-∞, ∞)` for `XLine`, `t ≥ 0` for `Ray`) against the **actual** CADV overscan box, PNG crop box, PDF print bounds, or Paper Space viewport box (NOT `world_bbox + 10%`!).
  - **`Point`**: store `point_display_mode` (`$PDMODE`) and `point_display_size` (`$PDSIZE`) on `Drawing` plus point position & orientation; render exact AutoCAD PDMODE glyph (dot, cross, X, tick, circle/square combos) and exempt `Point` from CADV's `0.75 px` LOD bbox culling so points stay visible at all zoom levels (excluded from length/area takeoff).
  - **`Tolerance`**: decode `{\Fgdt;...}`, `%%v`, and `^J` into feature-control frame cells + text, resolving dimstyle by name (DXF) or handle (DWG), and render crisp bordered GD&T frame + text.

#### 1.2.2 Dynamic Block Properties in `/api/pick` Inspector
- In `src/load.rs`: for EVERY `Insert` entity (whether or not it has `ATTRIB`s!), unwrap `if let Some(def_handle) = doc.dynamic_definition_for_insert(insert_handle)` and call `doc.dynamic_block_properties(def_handle, Some(insert_handle))` (stored instance values — not re-evaluated live actions!; on lookup failure, record empty props without failing drawing load), filter by `show && visible`, format `BlockEvalValue` cleanly (honoring units/already-applied scale), and store `dynamic_props: Box<[(SmolStr, SmolStr)]>` directly on the `Insert` (or `Drawing` handle map).
- In `src/workspace.rs` (`pick_entity`): retain the picked leaf's `instance_path` on `Hit` so `/api/pick` includes `"dynamic_props": [{ "name", "value" }]` for the owning dynamic `Insert` (keeping top-level `"edit_handle"` separate!). Scope is `/api/pick` Inspector display in `web/app.js` (NOT `/api/attrs`).

#### 1.2.3 `.stb` Named Plot Styles (Full Pipeline)
- **Model & Inheritance (`src/model.rs`, `src/load.rs`, `src/spatial.rs`)**:
  - Add `PlotStyleSpec { ByLayer, ByBlock, Named(SmolStr) }` on `RawStyle` and `Option<SmolStr>` on `LayerDef` / `EffectiveStyle`.
  - Resolve `entity.plotstyle_flags`/`plotstyle_handle` and `layer.plotstyle_handle` via `doc.get_subdictionary("ACAD_PLOTSTYLENAME")` (`DictionaryWithDefault.entries` + default entry), resolving inheritance once in `spatial.rs:643-676` after effective layer resolution.
- **STB Lookup (`src/plot_style.rs`)**:
  - Keep `load_ctb_bytes` alias (calling shared `load_plot_style_bytes`) and fix `:29-41` so `.stb` filenames do NOT get `.ctb` appended (`named.stb.ctb` bug!).
  - Branch on `table.is_stb` BEFORE the ACI early return at `:53-55`: look up `table.named_entries.get(name)` (case-insensitive fallback), apply color (or object color when unspecified), screening toward paper color, and lineweight (`0`/`255` or out-of-range index keeps object weight; valid `N` reads `table.lineweights.get(N - 1)` and multiplies by `table.scale_factor.max(0.0)` ONLY when `table.apply_factor` is `true` — matching `acadrust/src/plot_style.rs:82-85,195-210`!).
  - Update `src/pdf.rs:293-297` so explicit STB color override applies even on TrueColor solid hatches (while preserving CTB's TrueColor passthrough!).
- **All 8 Entrypoints**:
  1. CLI `--ctb` (`src/main.rs:106-108,131-134,183-185,542-554`, PDF/PNG/serve — explicitly note SVG does not apply plot styles).
  2. HTTP `POST /api/plot-style` (`src/serve.rs:1625-1636`).
  3. Folder file classification (`src/workspace.rs:713-732`).
  4. Sidecar registration & local directory scan (`src/workspace.rs:817-841`).
  5. Layout default plot style (`src/workspace.rs:321-329`, `web/app.js:553-556`).
  6. WASM direct upload & folder registration (`crates/cad-wasm/src/workspace.rs:240-246,362-390`).
  7. Web folder & normal open drop handling (`web/app.js:34,2664-2672,2801`; `web/index.html:483` already accepts `.ctb,.stb`).
  8. UI labels/hints (`web/index.html:405`, `web/i18n.js:94,493`).

---

## 2. Two-Stage Parallel Execution & Existing-Test Ownership

### Stage 3A (Geometry & Rendering Fidelity — ~1,150 LOC)
- **Pre-3A-1 Coordinator Hook**: commit `pub mod hatch_pat; pub mod linetype;` in `src/lib.rs` together with empty stub files `src/hatch_pat.rs` and `src/linetype.rs` so both Wave 3A-1 workers compile and test cleanly with zero overlap.
- **Wave 3A-1 (2 Parallel Disjoint Rust Workers — separate `CARGO_TARGET_DIR` per worktree; can run alongside `v0.17` Wave 1 once the stub hooks are committed!)**:
  1. `V018A-W1-HatchPat`: owns `src/hatch_pat.rs` + unit tests (exact `offset · v` projection, `offset == 0`, visible-bounds row clipping, phase continuity across holes).
  2. `V018A-W1-LinetypeWidth`: owns `src/linetype.rs` + unit tests (`plinegen` on/off, visible-bounds dash stepping, visible dot elements, constant & variable `LwPolyline` ribbon generation & width bbox expansion).
- **Wave 3A-2 (1 Rust Integration Worker after `v0.16`+`v0.17`+3A-1 merge)**:
  1. `V018A-W2-WireRender`: owns `src/model.rs`, `src/spatial.rs` (`:744-752` ribbon display bbox for `INSERT` leaves), `src/geom.rs`, `src/load.rs` (custom linetypes, polyline widths, `Hatch.pattern.lines` OCS preservation, pre-translation `DRAWORDER` sort + nested block flag), `src/render.rs`, `src/pdf.rs`, `src/diff.rs` (`:257,277-283,665` centerline diff bbox & Polyline), `src/takeoff.rs` (`:309`), `src/edit.rs`/`src/tables.rs`/`src/sheets.rs`/`src/lint.rs` (struct/variant consumer updates), `tests/m1_geom_spatial.rs`, `tests/m1_loader_corpus.rs`, `tests/m2_diff.rs` (`:36-39`), `tests/m2_pdf.rs`, `tests/m2_takeoff_xlsx.rs` (`:269-275`), `tests/m3_render.rs`, `tests/v18a_fidelity.rs` (new).

### Stage 3B (Rich Entities, Dynamic Blocks & `.stb` — ~1,050 LOC, after Stage 3A merges)
- **Wave 3B-1 (2 Parallel Disjoint Workers)**:
  1. `V018B-W1-EntitiesStb`: owns `src/model.rs`, `src/spatial.rs`, `src/geom.rs`, `src/load.rs` (`MultiLeader`, `MLine`, `XLine`/`Ray`, `Point`, `Tolerance`, `dynamic_block_properties`, `PlotStyleSpec`), `src/plot_style.rs` (`.stb` lookup + migrate `:193-207`), `src/render.rs`, `src/pdf.rs`, `src/takeoff.rs`, `src/diff.rs` (`:471-480` MultiLeader text diff), `src/grep.rs`, `src/workspace.rs` (all `.stb` folder/sidecar/layout paths + `pick_entity` `instance_path`/`dynamic_props`), `src/serve.rs`, `src/main.rs`, `crates/cad-wasm/src/workspace.rs`, `crates/cad-wasm/tests/contract.rs`, `tests/m1_geom_spatial.rs` (`:790-797`), `tests/m1_loader_corpus.rs` (migrate `POINT` skipped expectations at `:978,998,1022-1023` to real load/render assertions), `tests/m2_pdf.rs` (`:377-384`), `tests/m3_render.rs` (`:88-110,128-135`), `tests/v02_attrs_grep.rs` (verify unchanged `9 × 15` / `15` counts!), `tests/v15_fidelity.rs` (migrate `:760-763` STB test using real `is_stb = true` + `named_entries`), `tests/v18b_entities_stb.rs` (new).
  2. `V018B-W1-WebUI`: owns `web/app.js` (render `dynamic_props` in Pick Inspector, accept `.stb` in folder/open/layout-default), `web/index.html` (`:405`), `web/i18n.js` (`:94,493`) — preserving all 16 `sync-cad-v011.mjs` anchors!

---

## 3. Added Guards (Anti-Defensive-Build Audit)

| Guard | What the user does, in ordinary use, that reaches it | User sees |
|---|---|---|
| Zero-period dash / zero-offset hatch termination | Opens a drawing with dot-only linetype or single-line hatch (`offset == 0`) | Draws single line / continuous stroke cleanly instead of infinite loop (NO arbitrary `MAX_PATTERN_SEGS`/`MAX_DASH_SEGS` cap!) |
| Viewport/crop-bounded scanline & dash stepping | Opens huge civil drawing or zooms into dense hatch/dashed road | Generates only visible segments with exact global phase — full pattern/linetype fidelity with zero OOM or TINT downgrade |
| `XLine`/`Ray` excluded from `world_bbox` & `takeoff`; `Point` excluded from length/area takeoff | Opens drawing with architectural grid rays or survey points | `Zoom Extents` frames the building and takeoff totals stay accurate |
| Logical vs display geometry separation (§3) | Runs `cad_grep`, `cad_takeoff`, or `cad_diff` on drawings with `MultiLeader`, `MLine`, wide polylines, or pattern hatches | Exact 1× text hits and uninflated lengths/areas/diff handles |
| Malformed/empty `.ctb`/`.stb` or unknown plot-style name `400` error | Uploads corrupt plot-style file or requests unregistered style | Plain `400` error explaining cause; valid `is_stb = true` `.stb` loads and applies cleanly |

---

## 4. Left Out, and the Result

- **Complex text/shape glyphs embedded inside `.lin` linetypes (`----GAS----`)**: deferred — numeric dash/space/dot patterns render accurately; text-bearing linetypes render their dash/space rhythm without embedded letters.
- **Web raster image interleaving inside `DRAWORDER`**: omitted — `DRAWORDER` orders all vector entities and `WIPEOUT`s across PNG/PDF/CADV; browser raster image underlays remain behind CADV.
- **Plot styles in CLI SVG export & Dynamic Block rows in `/api/attrs`**: omitted — `.ctb`/`.stb` apply across CLI PNG/PDF/serve, HTTP, WASM, and Web; `dynamic_props` show in the `/api/pick` Inspector when selecting a Dynamic Block.
- **External `.pat` / `.lin` upload & PDF/DWF/DGN `Underlay` raster rendering**: deferred to `v0.19`.

---

## 5. Acceptance Criteria & Verification

1. **Stage 3A Tests (`tests/v18a_fidelity.rs`, `tests/m3_render.rs`, `tests/m2_pdf.rs`)**:
   - Rotated `ANSI31` (45°), vertical `CROSS` (0°/90° including `offset=(-5,0)`!), and holed `AR-CONC` clip cleanly with exact phase continuity across holes in PNG, PDF, SVG, and CADV (and empty-`lines` hatches retain translucent tint).
   - Custom `LTYPE` (`[10.0, -3.0, 2.0, -3.0]`, plus `0.0` dots) + `$LTSCALE` + `plinegen` on/off draws scaled dashes with exact phase in PNG, PDF, SVG, and CADV.
   - Constant-width (`constant_width = 10`) AND variable-width (`0 → 10`, `10 → 0` arrows, bulged arcs) `LwPolyline`s paint filled ribbons (including when centerline sits just outside viewport!) without inflating `takeoff` length or `diff`.
   - `SortEntitiesTable` (`DRAWORDER`, testing both listed and unlisted entities sorted by `effective_sort_handle`) places an earlier solid hatch above a later line across PNG, PDF, and CADV without corrupting `INSERT`/`ATTRIB` binding.
2. **Stage 3B Tests (`tests/v18b_entities_stb.rs`, `tests/v02_attrs_grep.rs`, `tests/v15_fidelity.rs`, `tests/m1_loader_corpus.rs`, `crates/cad-wasm/tests/contract.rs`)**:
   - `MultiLeader` (lines + arrowheads + dogleg + block/text, preserving exact `9 × 15` / `15` `cad_grep` counts!), `MLine` (style offsets + miters + caps), `XLine`/`Ray` (clipped to actual viewport/crop/PDF bounds, excluded from `world_bbox` & takeoff), `Point` (`$PDMODE`/`$PDSIZE`, visible past `0.75 px` LOD), `Tolerance` (`{\Fgdt;...}`, `%%v`, `^J`), and `DynamicBlockProperty` in `/api/pick` (including ATTRIB-less dynamic doors/windows!).
   - Real `is_stb = true` `.stb` table with `named_entries` (nested `INSERT` + `ByLayer`/`ByBlock`/explicit `ACAD_PLOTSTYLENAME` lookup + TrueColor solid hatch override) verified across CLI `--ctb`, HTTP `POST /api/plot-style`, folder sidecar scan, WASM, and Web, while corrupt/empty `.stb` still returns `400`.
3. **Full `AGENTS.md` Verification Gate**:
   - `node scripts/sync-version.mjs --check`, `cargo fmt --all -- --check`, `cargo check --locked --workspace --all-targets`, `cargo clippy --locked --workspace --all-targets -- -D warnings`, `cargo clippy --locked -p cad -p cad-wasm --lib --target wasm32-unknown-unknown -- -D warnings`, `cargo test --locked --workspace --all-targets` / `cargo nextest run --workspace --locked --all-targets`, `cargo deny --workspace check`, `cargo machete`, `node --test web/*.test.mjs`, `node scripts/build-web.mjs`.
4. **Live Aside Browser QA (`1440×900` & `390×844`, Light & Dark, `consoleErrors: []`, `overflowPx: 0`)**:
   - Verify real-world drawings with patterned hatches, wide polylines, `DRAWORDER`, `MultiLeader`, Dynamic Block Inspector pick, and `.stb` upload/auto-selection.

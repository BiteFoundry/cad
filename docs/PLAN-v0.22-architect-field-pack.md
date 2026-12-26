# PLAN v0.22 — Architect Field Pack (Rev. 6)

**Date**: 2026-12-26
**Base Commit**: `0c4b57c` (`BiteFoundry/cad` `main`, after `v0.13.0` + UI craft refinement)
**Status**: Rev. 6 (all Wave 1 & Wave 2 contracts finalized; Round 5 B1 resolved)

---

## 0. Goal, Size Budget & Anti-Defensive Contract

```text
Goal: Add five field-requested architectural CAD workflows — AutoCAD Classic workspace preset, click-selection-to-AI context binding, hand-sketch image attachment with clarify-before-draft + 2D-to-3D wall extrusion, deterministic multi-discipline clash detection with RFI export, and 1:5/1:10 detail & trade first-pass AI review presets — across Rust core, HTTP/WASM/MCP, and Web UI with zero new Cargo dependencies.
Size:
  - W1-Extrude3D (`src/extrude3d.rs`): core ~340 lines (reusing `render::flatten_curve` and `mesh3d::pieces`)
  - W1-ClashRfi (`src/clash.rs`): core ~380 lines (reusing `render::flatten_curve`, `takeoff::tables_xlsx_bytes`, `revcloud::revcloud_box_polygon`)
  - W1-ByokMultimodal (`web/agent-byok.js`): core ~130 lines
  - W2-RustWire (workspace/serve/mcp/cad_gen/main/wasm/worker): core ~310 lines
  - W2-WebUI (`web/index.html`, `styles.css`, `app.js`, `i18n.js`, `stl.js`, `DESIGN.md`): core ~480 lines
  (Stop line 3x is a review ceiling, never a target to fill.)
Don't:
  - No new external Rust crates or npm/CDN assets (`PAGE_CSP` / `CAD_CSP`: `default-src 'self'`).
  - No arbitrary numeric caps (no 250k triangle cap, no 8-handle cap, no 25-selection cap, no 3-image cap, no 5.5 MiB cap, no 85% area / 1500mm / 165° / 40–600mm magic thresholds); enforce only real format/transport bounds (`u32` STL count, 6 MiB `demo-agent` UTF-8 request limit, strictly positive finite dimensions).
  - No `TabCore.last_clash` cache or silent fallback from overlay clash to single-drawing clash.
  - No repeated disclaimer prose; one shared plain pre-check scope line (`PRECHECK_NOTICE_*`) in the Clash panel and RFI Excel header.
  - No 8th top-level `.wf-seg` tab in `.topbar` (mount Clash inside `#side-lint` as `Lint | Clash`).
  - Preserve all 12 `sync-cad-v011.mjs` `mustReplace` anchor blocks verbatim.
Done when:
  - Common CAD features work identically in both `cad serve` (HTTP) and browser WASM: AutoCAD Classic workspace preset + crosshair + command history, 2D-to-3D wall extrude + STL download, multi-discipline clash (single & two-tab overlay) + revclouds + RFI Excel (`clash_xlsx`), CLI `cad clash` / `cad extrude`, and MCP `cad_clash` / `cad_extrude_3d` / `cad_export(clash_xlsx)` (HTTP MCP 2D detail capture uses `cad_render_png`; `cad_focus(capture:true)` remains 3D-only on HTTP and 2D+3D on WASM).
  - WASM-only AI features (`bitefoundry.dev/cad` & `cadlint.pages.dev`): `#byok-drawer` Selection-to-AI bar, multimodal sketch image attach/paste/drop, BYOK `cad_extrude_3d` & `cad_clash`, and first-pass AI review presets.
  - Verification passes:
      cargo fmt --all -- --check
      cargo check --locked --workspace --all-targets
      cargo clippy --workspace --all-targets -- -D warnings
      cargo clippy --locked -p cad -p cad-wasm --lib --target wasm32-unknown-unknown -- -D warnings
      cargo nextest run --workspace --all-targets
      node --test web/*.test.mjs
      node scripts/build-web.mjs
      node sync-cad-v011.mjs (UI_BRAND_HITS=0)
  - Aside live visual + functional QA passes at 1440×900 and 390×844 (`overflowPx === 0`, 0 console errors, `#byok-prompt`, `#byok-send`, and post-send `#byok-log` replies visible & scrollable in mobile drawer with pre-history chips + attachments + selection active simultaneously) in Nordic Light, Nordic Dark, and AutoCAD Classic.
Objections: one section per worker report, with `file:line` evidence.
```

---

## 1. Search-First Reuse Decisions

1. **2D Curve Flattening**: Reuse `crate::render::flatten_curve` (`src/render.rs:1152-1208`, `pub(crate)`) in both `extrude3d.rs` and `clash.rs` with physical flatness `5.0 * Unit::Millimeters.scale_to(drawing.unit)`.
2. **Nested Wall Loops & Hole Bridging**: Expose `crate::mesh3d::pieces` (`src/mesh3d.rs:475-516`) as `pub(crate)` in the Coordinator pre-Wave-1 prep commit so `extrude3d.rs` directly reuses odd-even parity depth detection, hole bridging, and `clip_poly::decompose_polygon_to_convex` on wall rings ONLY (never mixing columns into wall rings!).
3. **3D Mesh Envelope & World-Origin Restoration**: Reuse `Mesh3dBundle` (`src/mesh3d.rs:48-81`), `web/app.js`'s `readMesh → parseStl → disposeDrawingModel → switchView` (`web/app.js:3586-3620`), and extend `parseStl` (`web/stl.js:236-257`) to restore `origin_offset` onto `origin`, `bbox`, and `part.bbox` ONCE while leaving GPU `Float32Array` `positions` local.
4. **Clash Broad-Phase, Handles, XLSX & Revclouds**: Reuse `crate::spatial::{Aabb, FlatBvh, Point, walk_all_leaves, InsertGrid}` (`src/spatial.rs:374-449, 805-903`), `crate::edit::edit_pick_handle(&leaf)` (`src/edit.rs:1618-1621`), `crate::takeoff::tables_xlsx_bytes` (`src/lint.rs:575-654`), and `crate::revcloud::revcloud_box_polygon` + `EditOp::AddRevcloud` (`src/revcloud.rs:64-92`, `src/edit.rs:215-224`).
5. **MCP STL Persistence & XREF Loading**: Reuse `src/cad_gen.rs`'s `Target::claim` (`check_unlinked` → `PathScope::resolve` → `create_new`), `PathLock`, `sha256_hex`, and `CreatedModelUpdate`, plus `crate::workspace::load_drawing_in_scope` (`src/workspace.rs:1546-1556`) AFTER `call.path("file")?` / `call.optional_path("overlay_file")?` (`src/mcp.rs:1007-1023`).
6. **Multimodal BYOK & Free Trial**: All 4 adapters in `web/agent-byok.js` already format images for tool captures (`web/agent-byok.js:480-635`). OpenRouter's `deepseek/deepseek-v4.1-flash-1214` natively supports vision + tool calling, so `demo-agent.js` only updates `MAX_TOOLS = 16`.

---

## 2. Coordinator Prep Commit & 2-Wave Ownership Matrix (Zero Conflicts)

**Pre-Wave-1 Coordinator Prep Commit (on `main` before spawning Wave 1 worktrees)**:
- Register `pub mod extrude3d;` and `pub mod clash;` in `src/lib.rs` with empty compilable stub files (`src/extrude3d.rs`, `src/clash.rs`).
- Change `fn pieces` in `src/mesh3d.rs:475` to `pub(crate) fn pieces` (no behavioral change).
- Every Wave 1 worktree branches from this prep commit so all 3 workers independently pass full `--workspace` and `wasm32` checks with zero file overlap.

| Wave | Worker / Branch | Exclusive Owned Files (NO overlap within a Wave) |
|---|---|---|
| **Wave 1** | `V022-W1-Extrude3D` (`v022/w1-extrude3d`) | `src/extrude3d.rs`, `tests/v22_extrude3d.rs` (new) |
| **Wave 1** | `V022-W1-ClashRfi` (`v022/w1-clash-rfi`) | `src/clash.rs`, `tests/v22_clash.rs` (new) |
| **Wave 1** | `V022-W1-ByokMultimodal` (`v022/w1-byok-multimodal`) | `web/agent-byok.js`, `web/agent-byok.test.mjs` |
| *Merge 1* | Coordinator on `main` | Merge all 3 Wave 1 branches (0 conflicts) |
| **Wave 2** | `V022-W2-RustWire` (`v022/w2-rust-wire`) | `src/workspace.rs`, `src/serve.rs`, `src/mcp.rs`, `src/cad_gen.rs`, `src/main.rs`, `crates/cad-wasm/src/workspace.rs`, `crates/cad-wasm/src/lib.rs`, `web/wasm-worker.js`, `tests/m5_mcp.rs`, `tests/v09_agent_watch.rs`, `tests/v19_mcp_create.rs`, `tests/v20_wire.rs`, `tests/v22_wire.rs` (new) |
| **Wave 2** | `V022-W2-WebUI` (`v022/w2-web-ui`) | `web/index.html`, `web/styles.css`, `web/app.js`, `web/i18n.js`, `web/stl.js`, `web/stl.test.mjs`, `DESIGN.md` |
| *Merge 2* | Coordinator on `main` | Merge both Wave 2 branches, update `sync-cad-v011.mjs` & `cadlint-preview/functions/api/demo-agent.js` (`MAX_TOOLS = 16`), build WASM, sync, run full verification + Aside QA |

---

## 3. Exact Module Contracts

### 3.1 Track W1-Extrude3D (`src/extrude3d.rs`, `wasm32`-compatible)

**Public Types & Entrypoint**:
```rust
#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Extrude3dOptions {
    pub wall_height_mm: f64,       // default 2800.0
    pub wall_thickness_mm: f64,    // default 200.0
    pub door_height_mm: f64,       // default 2100.0
    pub window_sill_mm: f64,       // default 900.0
    pub window_head_mm: f64,       // default 2100.0
    pub include_slab: bool,        // default true
    pub slab_thickness_mm: f64,    // default 200.0
    pub wall_layers: Vec<String>,
    pub column_layers: Vec<String>,
    pub door_layers: Vec<String>,
    pub window_layers: Vec<String>,
    pub visible_layers: Option<Vec<String>>,
}

impl Default for Extrude3dOptions { /* explicit defaults matching comments above */ }

#[derive(Debug, Clone, Serialize)]
pub struct Extrude3dMeta {
    pub unit: Unit,
    pub wall_height_mm: f64,
    pub wall_thickness_mm: f64,
    /// Single source of truth for the XY shift `[min_x, min_y, 0.0]` subtracted before STL `f32` emission.
    pub origin_offset: [f64; 3],
    pub wall_segments: usize,
    pub wall_polygons: usize,
    pub columns: usize,
    pub doors: usize,
    pub windows: usize,
    pub slab_included: bool,
    pub fallback_generic_layers: bool,
    pub triangle_count: u32,
}

pub struct Extrude3dResult {
    pub bundle: Mesh3dBundle,
    pub meta: Extrude3dMeta,
}

impl Extrude3dResult {
    /// `[u32 LE meta len][UTF-8 JSON {"unit","parts","origin_offset","extrude"}][VisCAM binary STL]`
    pub fn to_http_envelope(&self) -> anyhow::Result<Vec<u8>>;
}

pub fn extrude_plan_to_mesh3d(
    drawing: &Drawing,
    opts: &Extrude3dOptions,
) -> anyhow::Result<Extrude3dResult>;
```

**Validation, Traversal & Geometry Rules**:
1. **Strict Input Validation (no silent clamping)**:
   - Scale mm → drawing units via `let mm = Unit::Millimeters.scale_to(drawing.unit);` (`src/model.rs:61-74`).
   - Return `Err` (mapped to HTTP `400`) if any numeric option is non-finite, `wall_height_mm <= 0.0`, `wall_thickness_mm <= 0.0`, `door_height_mm <= 0.0 || door_height_mm > wall_height_mm`, `window_sill_mm < 0.0 || window_head_mm > wall_height_mm || window_sill_mm >= window_head_mm`, or (`include_slab && slab_thickness_mm <= 0.0`).
2. **Visibility & `INSERT`/`MINSERT` Traversal (exact signature)**:
   - Traverse Model Space via `spatial::walk_all_leaves(drawing, &mut |leaf| { ... })` (`src/spatial.rs:894`, `&mut impl FnMut`). Inside the `()` callback, unpack with `let Some(kind) = leaf.entity.kind.logical() else { return };` (`src/model.rs:416`).
   - Visibility check matches `src/render.rs:702-707`: when `opts.visible_layers` is `Some(set)`, include only leaves whose `leaf.style.layer` is in `set`; when `None`, require `leaf.style.visible`.
   - Flatten curves via `crate::render::flatten_curve(kind, leaf.xform, 5.0 * mm, &mut breaks)` (`src/render.rs:1152-1208`). Track `breaks` and whether each source segment was originally straight (`Line`, or `Polyline` segment with `bulge == 0.0`) vs curved.
3. **Layer Classification (Explicit > Semantic > Safe Generic Fallback Only)**:
   - Explicit override lists (`wall_layers`, `column_layers`, `door_layers`, `window_layers`) match case-insensitively (exact or prefix) first.
   - Default skip list (excluded unless explicitly passed): `DIM`, `TEXT`, `ANNO`, `TITLE`, `BORDER`, `DEFPOINTS`, `GRID`, `AXIS`, `FURN`, `EQUIP`, `HATCH`, `REVCLOUD`, `치수`, `문자`, `표제`, `도곽`, `중심선`, `가구`, `설비`.
   - Default semantic buckets (case-insensitive substring on `leaf.style.layer`):
     - Columns: `COL`, `PILLAR`, `S-COL`, `A-COLS`, `기둥`
     - Doors: `DOOR`, `A-DOOR`, `문`, `출입`
     - Windows: `WIND`, `GLAZ`, `A-WIND`, `A-GLAZ`, `창`, `유리`
     - Walls: `WALL`, `A-WALL`, `S-WALL`, `PART`, `벽`, `칸막이`
   - **No blind fallback on MEP/Elec/Fire-only drawings**: Only if NO explicit `wall_layers`/`column_layers` were passed AND zero Wall/Column layers exist AND visible non-skip entities live only on generic/untyped layers (e.g. `0`, `A-GEOM`, or layers not classified as `Mech`/`Elec`/`Fire`/`Insul`), set `fallback_generic_layers = true` and extrude those generic lines/polylines as walls. Otherwise return a clear error naming the detected visible layers and advising to pass `wall_layers`.
4. **Independent Column Solids (NEVER mixed into wall `pieces()` rings)**:
   - Every closed loop (`Polyline` or `Circle`) on a Column layer (e.g. `COL-400` in `fixtures/local/demo-office-rev2.dxf:326-358,1074-1090`) is extruded independently as its own solid prism (`z = 0..H`, `#cbd5e1`) via `clip_poly::decompose_polygon_to_convex` + outward caps & sides — NEVER passed into the wall `mesh3d::pieces()` ring pool.
5. **Closed Wall Loops, Direction-Independent Parallel Double-Line Wall Pairing & Single-Line Walls**:
   - **Closed wall loops**: Feed closed wall loops ONLY through `crate::mesh3d::pieces(wall_rings)` (`src/mesh3d.rs:475-516`) so nested outer + inner wall contours (like `demo-office-rev2.dxf`, outer 47.17% / inner 43.32%) become outer CCW loops bridged to CW inner room cavities (never filling the room interior).
   - **Parallel double-line wall pairing (direction-sign independent, uniform spacing)**: Before thickening open straight wall segments to default `wall_thickness_mm`, consider pairs of straight wall segments `(s1, s2)` regardless of direction sign (`|dir1 · dir2| >= 0.9999`, i.e., `<= ~0.8°`) whose projected overlap span along the shared tangent has positive length `L > 0` and whose perpendicular distances at both overlap ends (`d0`, `d1`) are positive, consistent (`|d0 - d1| <= max(2.0 * mm, 0.02 * d_avg)`), and not wider than `2.0 * wall_thickness` (so real parallel wall faces such as `demo-office-rev2.dxf` handles `110` & `111`, both running `Y=2800..7800` at exact `150 mm` spacing, pair cleanly to **exact `150 mm` width** without swallowing independent parallel rooms across a corridor!). Sort candidate pairs by ascending spacing `d_avg` then descending overlap length `L`, greedily claim each segment's overlapped interval once (leaving any unpaired overhangs as single-line segments), and emit the paired solid wall strip using its exact measured width `d_avg`.
   - **Single-line walls & true corner junctions (no `165°` heuristic)**: Thicken unpaired open segments by `±wall_thickness / 2` (`z = 0..H`). At endpoints shared by `>= 2` **originally straight** wall segments (identified via `breaks` / original `EntityKind`, never at curve tessellation vertices), close the corner with an 8-sided beveled junction prism of radius `wall_thickness / 2` (`z = 0..H`).
6. **Door & Window Openings (Exact Z Intervals, Thicknesses, Both Gap & Continuous Cuts on Single-Line AND Double-Line/Closed Walls)**:
   - Cluster Door/Window entities by `INSERT` instance path (for blocks like `DOOR-900`) or spatial proximity (`150 * mm`).
   - **Wall-aligned orientation (never bbox aspect ratio)**: Match each opening cluster to the nearest wall span (paired double-line wall strip, single-line wall segment, closed-loop wall edge, or pair of opposing wall endpoints flanking an existing 2D gap) within `max(wall_thickness * 2.5, opening_bbox.max_side() * 0.6)`. Project the opening's geometry onto that wall tangent `u` to obtain `[t0, t1]`, and merge overlapping cut intervals along each wall span.
   - **Exact opening sub-prisms (skip any sub-prism with vertical span `z1 - z0 <= 1e-6 * mm`)**:
     - **Door**: lintel prism `[door_h .. H]` (`#e5e3dc`, wall thickness) + door leaf/threshold indicator `[0 .. door_h]` (`35.0 * mm` thick, centered in wall, `#b08968`).
     - **Window**: sill wall `[0 .. sill_h]` (`#e5e3dc`, wall thickness) + lintel prism `[head_h .. H]` (`#e5e3dc`, wall thickness) + glazing pane `[sill_h .. head_h]` (`30.0 * mm` thick, centered in wall, `#7dd3fc`).
   - **Apply identically to BOTH existing 2D gaps AND continuous walls, on BOTH single-line AND double-line/closed walls**:
     - **Existing 2D wall gap** (both single-line wall gaps such as `demo-office-rev2.dxf` `DOOR-900` handle `301` between lines `975-1002`, AND closed/double-line wall gaps): span the door/window opening sub-prisms directly across the gap using the measured local wall thickness `t_local` (or `wall_thickness` for single-line walls)!
     - **Continuous uncut wall** (single-line, paired double-line, or straight leg of a closed wall loop): split the wall strip along merged `[t0, t1]` **BEFORE** emitting wall caps and side quads so the cut jamb faces at `t0` and `t1` are closed watertight, then emit the opening sub-prisms in `[t0, t1]`!
7. **Triangulation, Winding, Floor Slab, Origin Shift & Binary STL**:
   - Strip consecutive duplicates & closing repeat vertex; normalize every cap loop to CCW (handling reflected `INSERT` transforms `det(xform) < 0`); fan-triangulate convex pieces for top (`+Z`) and reverse for bottom (`-Z`); emit outward side quads along outer CCW rings and hole CW rings.
   - Floor slab (`opts.include_slab`): rectangular prism at `z = -slab_t..0` padded by `wall_thickness` around extruded geometry extents (`#d6d3cb`).
   - Colors: Walls `#edece6`, Columns `#cbd5e1`, Lintels/Sills `#e5e3dc`, Door accent `#b08968`, Glazing `#7dd3fc`, Slab `#d6d3cb`.
   - **Origin shift (`origin_offset`)**: Compute `origin_offset = [min_x, min_y, 0.0]` in `f64` from extruded geometry extents and subtract it from all vertex positions BEFORE `f32` STL packing. Keep `Mesh3dSummary` (`src/mesh3d.rs:34-50`) untouched; `Extrude3dMeta.origin_offset` is the single source of truth, serialized as top-level `"origin_offset": [ox, oy, 0.0]` + `"extrude": Extrude3dMeta` in `Extrude3dResult::to_http_envelope()`. Standalone downloaded `.stl` files hold local-origin coordinates (`(0,0,0)` at plan `min_x, min_y`, floor `z=0`) for `f32` precision, with `origin_offset` reported in JSON/MCP/CLI metadata.
   - Exact binary STL layout: 80-byte header (`format!("CAD Binary STL; unit={}; origin=local-extrude", unit.short_name())`, preserving `web/stl.js:204-206` unit parsing while uniquely tagging local-origin extruded STLs so `cad_gen`'s append boundary refuses only extruded STLs without breaking external STL append!), `[80..84]` LE `u32` `triangle_count` (`u32::try_from`, no arbitrary 250k cap), `84 + 50 * triangle_count` bytes, unit-normalized non-NaN normals, VisCAM 15-bit RGB attribute words, and `parts` matching triangle runs 1:1.
8. **Regression Fixtures (`tests/v22_extrude3d.rs`)**: Pin exact verified geometry assertions on `fixtures/local/demo-office-rev2.dxf`: outer+inner `A-WALL` loops keep room interior centroid hollow, parallel lines `110`/`111` pair to exact `150 mm` width × `5,000 mm` length, `COL-400` extrudes as independent solid column prism, and `DOOR-900` handle `301` spans its `900 mm` single-line wall gap with lintel `[door_h..H]` + leaf `[0..door_h]`.

---

### 3.2 Track W1-ClashRfi (`src/clash.rs`, `wasm32`-compatible)

**Public Types & Entrypoints**:
```rust
pub const PRECHECK_NOTICE_EN: &str =
    "First-pass geometric coordination check; final code and engineering sign-off requires the responsible licensed engineer.";
pub const PRECHECK_NOTICE_KO: &str =
    "1차 사전 간섭 검토 결과입니다. 인허가·시공 최종 확인은 해당 분야 건축사·기술사가 검토하세요.";

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Discipline {
    Arch, Struct, Mech, Elec, Fire, Insul, Other,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ClashSource {
    Base,
    Overlay,
    Cross,
}

#[derive(Debug, Clone, Serialize)]
pub struct ClashEntityRef {
    pub source: ClashSource,         // Base or Overlay (identifies entity uniquely across two drawings)
    pub handle: String,              // Top-level Model Space hex handle via edit::edit_pick_handle(&leaf)
    pub layer: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ClashOptions {
    pub cluster_radius_mm: f64,      // default 500.0
    pub damper_search_mm: f64,       // default 600.0
    pub elec_wet_clearance_mm: f64,  // default 300.0
    pub fire_closure_tol_mm: f64,    // default 10.0
    pub insul_gap_tol_mm: f64,       // default 50.0
    /// When `Some(d)` in two-drawing mode, overrides auto layer classification for ALL visible overlay entities.
    pub overlay_discipline: Option<Discipline>,
    pub rules: Vec<String>,          // empty = all 5 rules
}

impl Default for ClashOptions { /* explicit defaults matching comments above */ }

#[derive(Debug, Clone, Serialize)]
pub struct ClashFinding {
    pub id: usize,
    pub rule: &'static str,
    pub severity: Severity,
    pub source: ClashSource,         // Base, Overlay, or Cross
    pub disciplines: [Discipline; 2],
    pub target_trade: Discipline,
    pub point: [f64; 2],             // Mean centroid of clustered raw hit points in base drawing units
    pub bbox: Aabb,
    pub hit_count: usize,
    pub layers: Vec<String>,
    pub handles: Vec<String>,        // "HEX" (single) or "base:HEX"/"overlay:HEX" (two-drawing)
    pub entities: Vec<ClashEntityRef>,
    pub detail: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct ClashSummary {
    pub errors: usize,
    pub warnings: usize,
    pub infos: usize,
    pub total: usize,
    pub by_rule: BTreeMap<String, usize>,
    pub by_trade: BTreeMap<String, usize>,
    pub disciplines_present: Vec<Discipline>,
    pub overlay_disjoint: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct ClashReport {
    pub file: String,
    pub overlay_file: Option<String>,
    pub unit: Unit,
    pub notice: &'static str,
    pub summary: ClashSummary,
    pub findings: Vec<ClashFinding>,
}

pub fn clash_single_drawing(drawing: &Drawing, file: &str, opts: &ClashOptions) -> anyhow::Result<ClashReport>;
pub fn clash_two_drawings(
    base: &Drawing,
    base_file: &str,
    overlay: &Drawing,
    overlay_file: &str,
    opts: &ClashOptions,
) -> anyhow::Result<ClashReport>;
pub fn clash_xlsx_bytes_with_lang(report: &ClashReport, lang: ReportLang) -> anyhow::Result<Vec<u8>>;
pub fn clash_revcloud_ops(
    report: &ClashReport,
    drawing_unit: Unit,
    layer: Option<&str>,
    color: Option<&str>,
) -> Vec<EditOp>;
```

**Exact Signatures, Rules, Excel Schema & Revcloud Spec**:
1. **Input validation**: Every numeric option must be finite and `>= 0.0`; unknown rule IDs in `opts.rules` return `Err`.
2. **Layer Classification & `overlay_discipline` Precedence**:
   - `Discipline::from_layer(&leaf.style.layer)` (case-insensitive):
     - `Fire`: prefix `F-`, or contains `FIRE`, `소방`, `방화`, `스프링클러`, `소화`
     - `Elec`: prefix `E-`, or contains `ELEC`, `LIGHT`, `POWER`, `PANEL`, `TRAY`, `전기`, `배선`, `전등`, `전열`, `분전반`
     - `Mech`: prefix `M-` or `P-`, or contains `HVAC`, `DUCT`, `PIPE`, `SAN`, `PLUMB`, `기계`, `설비`, `배관`, `덕트`, `위생`, `급수`, `배수`, `오수`
     - `Struct`: prefix `S-`, or contains `STRC`, `COL`, `BEAM`, `FOOT`, `구조`, `기둥`, `보`
     - `Insul`: contains `INSUL`, `THERM`, `단열`, `친환경`
     - `Arch`: prefix `A-`, or contains `WALL`, `DOOR`, `WIND`, `STAIR`, `건축`, `벽`, `문`, `창`
     - Else `Other`.
   - In two-drawing mode, when `opts.overlay_discipline` is `Some(d)`, ALL visible non-annotation entities of `overlay` take discipline `d`; when `None`, `overlay` uses `Discipline::from_layer`.
3. **Exact Traversal, Handles & Damper Anchors (Verified against HEAD `0c4b57c`)**:
   - Traverse visible Model Space leaves (`leaf.style.visible`) via `walk_all_leaves(drawing, &mut |leaf| { ... })` (`src/spatial.rs:894`), flattening curves via `crate::render::flatten_curve(kind, leaf.xform, 5.0 * mm, &mut breaks)`.
   - Extract top-level Model Space hex handle via `format!("{:X}", crate::edit::edit_pick_handle(&leaf))` (`src/edit.rs:1618-1621`) and deduplicate by `(source, handle)`.
   - Collect damper/firestop markers (`FD|FSD|DAMPER|FIRESTOP|방화댐퍼|방화충진`) from BOTH:
     - Visible `EntityKind::Text` (`leaf.world_bbox` center), AND
     - Visible `INSERT`/`MINSERT` block references by traversing `drawing.entities` (`src/model.rs:357-367,497-505,693-695`) using the exact signature of `InsertGrid::new` (`src/spatial.rs:415-449,997-1011`):
       ```rust
       let Some(grid) = InsertGrid::new(&entity.kind, &drawing.blocks, parent_xform) else {
           continue;
       };
       let cell = grid.cell_xform(col, row);
       let anchor = cell.apply(block.base_point);
       ```
       checking `&drawing.blocks[block_idx as usize].name`, and passing `cell` as `parent_xform` into nested block recursion!
4. **5 Deterministic Rules & Cross-Drawing Scope**:
   - Internal 2D primitives: `seg_seg_intersection` (proper crossings, endpoint touching, collinear overlap midpoint), `seg_seg_distance`, `seg_hits_polygon` (`clip_poly::point_in_polygon`), `FlatBvh` broad-phase (with `aabb.expand(clearance)` for clearance queries).
   - **Rule 1 `mep-struct-clash`** (**Error**, `target_trade = Mech`): `Mech` segment intersecting a `Struct` segment or closed `Struct` column/beam polygon.
   - **Rule 2 `fire-zone-unclosed`** (**Error**, `target_trade = Fire`): On fire-compartment layers (`F-ZONE`, `FIRE-WALL`, `방화구획`, `방화벽`), build an endpoint graph across all lines and polylines snapping vertices within `fire_closure_tol_mm * mm`; multi-segment closed loops have degree `>= 2` at every node and pass; any degree-`1` dead end reports `fire-zone-unclosed`.
   - **Rule 3 `mep-fire-penetration`** (**Warning**, `target_trade = Fire`): `Mech` OR `Elec` segment intersecting a `Fire` compartment segment with no damper/firestop marker (text or `INSERT` block from either drawing) within `damper_search_mm * mm`.
   - **Rule 4 `elec-wet-clash`** (**Warning**, `target_trade = Elec`): `Elec` segment/insert within `elec_wet_clearance_mm * mm` of a wet-plumbing entity (`P-`, `SAN`, `PLUMB`, `위생`, `급수`, `배수`, `오수`, `배관` — querying `FlatBvh` with `aabb.expand(clearance)`!) OR inside/intersecting a closed room polygon enclosing a wet-room text label (`화장실`, `욕실`, `BATH`, `WC`, `RESTROOM`).
   - **Rule 5 `insul-gap`** (**Info**, `target_trade = Insul`): Open degree-`1` endpoints of `Insul` runs whose nearest opposing `Insul` degree-`1` endpoint lies in `(insul_gap_tol_mm * mm .. 1200.0 * mm]` without an intervening `Arch` Door/Window bbox intersecting the gap chord.
   - **Two-Drawing Scope (`clash_two_drawings`)**: Scale `overlay` into `base.unit` via `overlay.unit.scale_to(base.unit)`. Compute relevant-geometry `Aabb`s (classified clash entities only) on `base` and scaled `overlay`, expanded by `max(elec_wet_clearance_mm, damper_search_mm) * mm`.
     - If disjoint: set `summary.overlay_disjoint = true`, skip ALL cross-drawing and overlay findings, and run only `base`'s single-drawing checks (all 5 enabled rules on `base` alone, `source: ClashSource::Base`) so misaligned overlay coordinates never enter `report.findings`.
     - If overlapping: run cross-drawing (`Cross`, `base × overlay` in both directions!) for Rules 1, 3, 4; run single-drawing boundary Rules 2 & 5 on `base` (`Base`) and `overlay` (`Overlay`).
   - **Clustering & Deterministic Sort**: Cluster raw hits of identical `(rule, source, disciplines)` within `cluster_radius_mm * mm` via union-find; `point` = mean centroid of raw hit points; sort by `(severity, rule, source, point[0].total_cmp, point[1].total_cmp, disciplines, first_layer, first_handle)` and assign 1-based `id`.
5. **RFI Excel Schema (`clash_xlsx_bytes_with_lang`)**:
   - 2-sheet workbook via `crate::takeoff::tables_xlsx_bytes`:
     - Sheet 1 (`Summary`): Key/Value rows for `File`, `Overlay File` (when present), `Unit`, `Notice` (`PRECHECK_NOTICE_EN` / `PRECHECK_NOTICE_KO`), `Errors`, `Warnings`, `Infos`, `Total`, `Overlay Disjoint` (when true), plus per-trade (`by_trade`) counts.
     - Sheet 2 (`Coordination RFI`): Columns `ID`, `Severity`, `Target Trade`, `Rule`, `Source`, `Disciplines`, `Layers`, `Handles`, `X`, `Y`, `Detail` (localized EN/KO headers via `lang.pick`).
6. **Clash Revclouds (`clash_revcloud_ops`)**:
   - Return empty `Vec` when `report.findings.is_empty()` (no redundant `overlay_disjoint` check because disjoint overlay findings are never emitted).
   - For each finding: compute positive padding `let padding = (f.bbox.max_side() * 0.15).max(250.0 * mm);`, call `let poly = crate::revcloud::revcloud_box_polygon(f.bbox, padding);` (`src/revcloud.rs:64-72`, ensuring point-sized bboxes still have valid non-zero area!), and emit `EditOp::AddRevcloud { points: poly.to_vec(), layer: layer.unwrap_or("A-CLASH-RFI").to_owned(), arc_length: None, bulge: None, color: Some(color.unwrap_or("aci:1").to_owned()), tag: Some(format!("RFI-{}", f.id)), text_height: Some(2.5 * mm) }` (exact `layer: String` type at `src/edit.rs:215-224`).

---

### 3.3 Track W1-ByokMultimodal (`web/agent-byok.js`, `web/agent-byok.test.mjs`)

1. **Extend `BYOK_TOOLS` (14 → 16 tools)** with strict Gemini-safe flat schemas (every array defines `items`; no `oneOf`/`anyOf`/`additionalProperties` on nested schemas):
   - `cad_extrude_3d`: `{ file?, wall_height_mm?, wall_thickness_mm?, door_height_mm?, window_sill_mm?, window_head_mm?, include_slab?, slab_thickness_mm?, wall_layers?, column_layers?, door_layers?, window_layers? }`
   - `cad_clash`: `{ file?, overlay_file?, cluster_radius_mm?, damper_search_mm?, elec_wet_clearance_mm?, fire_closure_tol_mm?, insul_gap_tol_mm?, overlay_discipline?, rules? }`
2. **Multimodal User Messages**:
   - Optional `images?: [{ mediaType, base64, name? }]` on `role: "user"` messages formatted cleanly across all 4 adapters (`CHAT_COMPLETIONS`, `openai` Responses API, `anthropic`, `gemini`).
   - Preserve exact anchor lines `export const BYOK_PROVIDERS = {\n  openai:` and `const ADAPTERS = {\n  openai: {` for `sync-cad-v011.mjs`.
3. **Single-Serialization 6 MiB Budget Check at `post` Boundary (`web/agent-byok.js:791-792, 842-863`)**:
   - Export `serializeRequestBody(provider, body)` which calls `JSON.stringify(body)` ONCE and, when `provider === "demo"` and `new TextEncoder().encode(payload).byteLength > 6 * 1024 * 1024`, throws a clear actionable error before `fetch`.
   - Pass `provider` into `post(fetchImpl, req, signal, provider)` (at `web/agent-byok.js:791, 862`) and send the returned `payload` string directly as `body: payload` (no `ReferenceError`, no double serialization!).
   - Test `serializeRequestBody("demo", ...)` directly in `web/agent-byok.test.mjs` at `6,291,456` bytes (allowed) vs `6,291,457` bytes (rejected) without depending on `sync-cad-v011.mjs`'s injected `demo` adapter.
4. **Selection Formatter & Review Presets**:
   - Export `formatSelectionContext({ file, layout, items, part3d })` formatting ALL selected 2D items (`handle`, optional `type`, optional `layer`, optional `bbox`, optional `text`) or 3D part (`part_id`, `name`, optional `bbox`) with no arbitrary count cap.
   - Export `REVIEW_PRESETS` (EN + KO):
     - `sketch`: Read attached hand sketch + verify opposite-side dimension closure; if any opening/dimension/wall thickness is ambiguous, ask concise numbered clarification questions FIRST (drafting a preliminary DXF with `cad_markup_add(kind: "RFI", geometry: "point", points: [[x, y]], note: "OPENING ? ...")` ONLY when the user explicitly requests an immediate draft); once confirmed, call `cad_create_2d` for the finalized floor plan (`현황 평면도`) and offer `cad_extrude_3d`.
     - `detail`: Run `cad_lint(profile: "compliance")` + `cad_query` + `cad_focus(capture: true)` on the open 1:5 / 1:10 detail view to check insulation/thermal bridge continuity, waterproofing/drip edge, joint callouts, and dimension/scale consistency → add `RV`/`RFI` markups via `cad_markup_add` and summarize with the single pre-check note.
     - `clash`: Run `cad_clash` + `cad_lint(profile: "compliance")`, focus top issues via `cad_focus`, mark critical coordination items via `cad_markup_add(kind: "RFI")`, and output a trade-by-trade (`구조`/`기계`/`소방`/`전기`/`친환경`) RFI summary with the single pre-check note.
     - `extrude`: Run `cad_extrude_3d` on the active 2D floor plan and inspect the generated 3D mass via `cad_focus(camera_3d, capture: true)` from `azimuth: 35` and `145` (`elevation: 24`).
5. **Tests (`web/agent-byok.test.mjs`)**: Update frozen tool count (`14` → `16`) and schema fixture assertions (`149-155, 634-649, 665, 691-707`), verify Gemini schema validity on all 16 tools, test multimodal `images` encoding on all 4 providers, test `demo` 6 MiB check at `post`, and test `formatSelectionContext`.

---

### 3.4 Track W2-RustWire (`workspace`, `serve`, `mcp`, `cad_gen`, `main`, `cad-wasm`, `wasm-worker`, tests)

1. **Strict Flat JSON Parsing (NO `#[serde(flatten)]` Swallowing Unknown Keys!)**:
   - In `src/workspace.rs`, implement `pub fn parse_clash_request(raw: &str) -> Result<ParsedClashRequest>` that parses JSON into a `serde_json::Map<String, Value>`, explicitly removes ONLY the allowed HTTP/WASM routing keys (`overlay_tab`, `layer`, `color`), validates their string types, and deserializes the remaining map directly into `ClashOptions` (preserving `#[serde(default, deny_unknown_fields)]` strictly so typos or stray `overlay_file` fail with `400 Bad Request`!).
   - Add `ExportKind::ClashXlsx` (`clash_xlsx`, `("xlsx", "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet")`).
   - Add stateless `extrude_tab_to_mesh3d`, `clash_tabs`, and `clash_revcloud_ops_for_tab` (no `TabCore.last_clash`!).
2. **`src/serve.rs` (Single-Lock Revcloud Commit — ZERO Double-Lock Deadlock!)**:
   - Add routes:
     - `POST /api/extrude-3d` (`tab` query + JSON `Extrude3dOptions`) → `200 OK` `application/octet-stream` (`Extrude3dResult::to_http_envelope()`).
     - `POST /api/clash` (`tab` query + JSON parsed by `parse_clash_request`) → `200 OK` JSON `ClashReport`.
     - `POST /api/clash-revclouds` (reuses `Query<EditTarget>` for `tab` + `layout`, plus JSON body parsed by `parse_clash_request`):
       - Acquire the base tab's Tokio edit lock **ONCE** (do NOT call `edit_tab` while already holding that lock!).
       - Read the base `Arc<TabEntry>` and optional overlay `Arc<TabEntry>` snapshot pointers (`base_snap`, `overlay_snap`) under `ws.read()`.
       - Validate editability via `check_editable(&base_snap.core, target.layout.as_deref())` (`src/workspace.rs:459-469`, matching `src/serve.rs:1851-1868` — rejecting Diff tabs AND non-Model Paper Space layouts with `400 Bad Request`!) BEFORE mutating anything.
       - Inside the existing `blocking` worker task: compute `clash_revcloud_ops_for_tab(&base_snap.core, overlay_snap.as_ref().map(|t| &t.core), ...)`:
         - **If `ops.is_empty()`**, return `200 OK` `{ "edit": null, "info": base_snap.core.info, "count": 0 }` immediately **WITHOUT** calling `apply_batch(&[])` (preserving undo/redo history!).
         - Otherwise obtain `EditSession` (`session` → `apply_batch(&ops)` → rebuild `edited` `TabEntry`, matching `src/serve.rs:1868-1879`), then inside a single `ws.write()` block verify BOTH `Arc::ptr_eq(&live_base, &base_snap)` AND (when `overlay_tab` is set) `Arc::ptr_eq(&live_overlay, &overlay_snap)` (returning `409 Conflict` if either tab changed or closed mid-flight!) before swapping in the edited tab!
   - In `post_export` (`src/serve.rs:2150-2179`): when `params.kind == ExportKind::ClashXlsx`, parse `body` with `parse_clash_request`. When `overlay_tab` is `None`/omitted, export single-drawing clash XLSX; when `overlay_tab` is `Some(id)`, resolve that tab and return `404` ONLY if that specified tab ID does not exist (never silently falling back when a tab ID was given!).
   - Propagate `origin_offset: Option<[f64; 3]>` from `CreatedModelUpdate` into `ModelMeta` (`src/serve.rs:767-772, 1623-1634`) and `/api/agent-model` JSON metadata prefix.
3. **`crates/cad-wasm/src/workspace.rs`, `crates/cad-wasm/src/lib.rs`, `web/wasm-worker.js`**:
   - Add `extrude_3d_bundle(tab, opts_json)`, `clash_json(tab, body_json)`, `clash_revclouds(tab, layout, body_json)` (running `check_editable(&base.core, layout)` to reject Diff & Paper Space layouts, returning `{ "edit": null, "info": base.core.info, "count": 0 }` without calling `apply_batch(&[])` when `ops.is_empty()`, otherwise running `session → apply_batch → edited` matching `crates/cad-wasm/src/workspace.rs:640-657`!), and dedicated `export_clash_xlsx(tab, body_json, lang)`.
   - Wire `POST /api/extrude-3d`, `POST /api/clash`, `POST /api/clash-revclouds` (`engine.clash_revclouds(tab, query.get("layout"), body ?? "{}")`, matching `web/wasm-worker.js:141-143`), and `POST /api/export` (`kind=clash_xlsx` → `engine.export_clash_xlsx(tab, body ?? "{}", query.get("lang"))`) in `web/wasm-worker.js`.
4. **`src/cad_gen.rs` (native-only)**:
   - Add `pub origin_offset: Option<[f64; 3]>` to `CreatedModelUpdate` (`src/cad_gen.rs:61-73`, `None` for `cad_create_3d`, `Some(meta.origin_offset)` for `cad_extrude_3d`).
   - Add `pub(crate) fn write_stl_bundle(scope: &PathScope, raw_file: &str, bundle: &Mesh3dBundle, origin_offset: Option<[f64; 3]>) -> McpResult<(CreatedModelUpdate, PathLock)>` reusing `Target::claim` (`check_unlinked` → `PathScope::resolve` → `create_new`), `PathLock`, `sha256_hex`, and `PartSlice`.
   - In `cad_gen::read_stl` (`src/cad_gen.rs:647-657`, append boundary), reject ONLY STL files whose 80-byte header contains `; origin=local-extrude` with a clear actionable error (`"cannot append unshifted cad_create_3d primitives onto a local-origin extruded STL"`), while leaving external STL append behavior (`tests/v19_mcp_create.rs:747-778`) 100% intact!
5. **`src/mcp.rs` & `src/main.rs`**:
   - Register **`cad_clash`** (pure read-only JSON): resolve `call.path("file")?` and `call.optional_path("overlay_file")?` FIRST (`src/mcp.rs:1007-1023`), load via `crate::workspace::load_drawing_in_scope` (`src/workspace.rs:1546-1556`), strip `file`/`overlay_file`/`input_unit`, then strictly deserialize remaining fields into `ClashOptions`.
     - Exact tool counts: stdio read-only **12**, stdio full **21**, HTTP read-only **14**, HTTP read-write **23**.
   - Register **`cad_extrude_3d`** (write tool): resolve `call.path("file")?` (`load_drawing_in_scope`), pass raw `out` string directly to `cad_gen::write_stl_bundle` (preserving `Target::claim`'s `check_unlinked -> PathScope::resolve -> create_new` order at `src/cad_gen.rs:223-235`!), notify `LiveViewerBridge` on HTTP MCP while holding `PathLock`, return `result.meta` + `rel_file`.
   - Extend MCP `cad_export` (`src/mcp.rs:615-645, 1475-1600`): add `ExportKind::ClashXlsx` (`"clash_xlsx"`, `.xlsx`), preserve required `output` (`call.path("output")?`) and optional `input_unit`/`plot_style`, add optional `overlay_file` (resolved via `call.optional_path("overlay_file")?`) + `lang` (`en`/`ko`) + `ClashOptions` fields to `cad_export` schema, include `ClashXlsx` in `src/mcp.rs:1594-1600`'s scoped loading branch, and strip ONLY the registered non-option keys (`file`, `overlay_file`, `kind`, `output`, `input_unit`, `plot_style`, `lang`) before strictly deserializing `ClashOptions`!
   - Add CLI subcommands in `src/main.rs`:
     - `cad clash <file> [--overlay <file2>] [--json] [--xlsx <out.xlsx>] [--lang ko|en]`
     - `cad extrude <file> -o <out.stl> [--height 2800] [--thickness 200] [--no-slab]`
6. **Tests**: Update tool-count/catalog tests in `tests/m5_mcp.rs`, `tests/v09_agent_watch.rs`, `tests/v19_mcp_create.rs`, `tests/v20_wire.rs`, and add `tests/v22_wire.rs` covering HTTP (0-clash no-undo-mutation, Paper Space `layout=Sheet` 400 rejection preserving edit history, overlay clash XLSX, concurrent edit 409, unknown JSON key 400, extrude envelope with `origin_offset`), MCP (stdio & HTTP), and CLI.

---

### 3.5 Track W2-WebUI (`web/index.html`, `web/styles.css`, `web/app.js`, `web/i18n.js`, `web/stl.js`, `web/stl.test.mjs`, `DESIGN.md`)

**CRITICAL — Preserve ALL 12 `sync-cad-v011.mjs` `mustReplace` Anchor Blocks Verbatim**:
- `index.html`: `<aside id="byok-drawer" ...> ... <ol id="byok-log"></ol>`, `<div class="sample-list">`, `<button id="agent-btn" class="text-btn" popovertarget="agent-menu"`
- `styles.css`: `.byok-fields { display: grid; grid-template-columns: auto minmax(0, 1fr); gap: 6px; }\n#byok-key { grid-column: 1 / -1; }`
- `app.js`: `$("byok-open").addEventListener("click", () => run(openByok));\n$("byok-close").addEventListener("click", () => ($("byok-drawer").hidden = true));`
- `i18n.js`: EN & KO `byokOpen..byokNote` consecutive blocks + `agentIdle` lines.

1. **World-Origin Restoration in `web/stl.js` + Unit Test (`web/stl.test.mjs`)**:
   - In `parseStl(data, fileName, meta)` (`web/stl.js:236-257`): read `const off = meta?.origin_offset ?? meta?.extrude?.origin_offset;`. When `Array.isArray(off) && off.length === 3 && off.every(Number.isFinite)`, shift `metrics.origin`, `metrics.bbox`, and each `part.bbox` by `off` ONCE while leaving `part.positions` (`Float32Array`) untouched (GPU-local!). Add a unit test in `web/stl.test.mjs` with `origin_offset: [1e9, 1e9, 0]` confirming world `bbox`/`origin` restore accurately while `positions` remain local `f32`.
2. **AutoCAD Classic Workspace Preset (`data-workspace="classic"`)**:
   - Topbar toggle button `#toggle-workspace` (16×16 stroke crosshair SVG, `aria-pressed`) beside `[data-toggle-theme]` + `CLASSIC`/`NORDIC` command bar aliases.
   - **Theme & Reload Persistence**: Add `setTheme(next, { persist = true } = {})`.
     - Entering Classic mode saves `localStorage("cad-workspace") = "classic"`, sets `document.documentElement.dataset.workspace = "classic"`, and calls `setTheme("dark", { persist: false })` (so `viewer3d.js`, `#grid`, and `draw()` ALL run dark without overwriting `localStorage("cad-theme")`!).
     - Exiting Classic mode sets `localStorage("cad-workspace") = "nordic"`, deletes `dataset.workspace`, and calls `setTheme(savedCadTheme, { persist: false })`.
     - On page reload (`start()`), check `localStorage("cad-workspace") === "classic"`: if so, restore `dataset.workspace = "classic"` + `setTheme("dark", { persist: false })`; clicking `[data-toggle-theme]` while in Classic mode exits Classic cleanly into the toggled Nordic theme.
   - **High-Contrast Classic Ink in `cssColor()`**: When `dataset.workspace === "classic"` and `!plotStyled`: preserve saturated colors (`#0000ff`, `#ff0000`, `#00ff00`, `#00ffff`, `#ffff00`, `#ff00ff`) verbatim; flip ONLY achromatic dark ink (`Math.max(r, g, b) - Math.min(r, g, b) <= 18 && Math.max(r, g, b) < 48`) to `#ffffff`. Preserve `plotStyled` untouched.
   - **Persistent Crosshair SVG Layer**: Dedicated sibling `<svg id="crosshair" aria-hidden="true" hidden>` directly after `<svg id="overlay">` inside `#stage` (`pointer-events: none`) so `overlay.replaceChildren()` never deletes it! Hide `#crosshair` on `pointerleave`, `pointercancel`, active pan/rotate drag, multi-touch, `viewMode === "3d"`, or Nordic mode.
   - Auto-enable `#cad-bar` on 2D drawings in Classic mode and show a 3-line docked Command History strip `#cmd-history` directly above `#cmd-bar` (hidden in Nordic mode).
3. **Selection-to-AI Bar (`#byok-selection`) & Message Injection**:
   - Collect selected 2D handles from `[...tab.sel.keys()]` + deduplicated `tab.picked ? [tab.picked.edit_handle ?? tab.picked.handle] : []`.
   - For each handle: prefer `tab.picked` (exact `bbox`, `type`, `layer`, `text`) when matching; otherwise read `tab.selProps.get(h)` (`layer`, `type: props.geom?.kind`, `text: props.geom?.text`), deriving `bbox` from grips ONLY for `props?.geom?.kind === "line"` (omitting optional `bbox` for polylines/arcs/texts/inserts when pick bbox is absent!).
   - For 3D tabs, read active `part = model.parts.find((p) => p.id === model.selectedPartId)` as `{ part_id: part.id, name: part.name, bbox: part.bbox }`.
   - **Message injection in `sendByok()`**: Build `const selCtx = currentSelectionContext();` via `byok.formatSelectionContext(...)`; send `const modelText = selCtx ? `${selCtx}\n\n${effectiveText}` : effectiveText;` in `byokMessages.push({ role: "user", text: modelText, images })`, while rendering only clean `displayText || effectiveText` (plus attached thumbnails) in `#byok-log`!
4. **Sketch Image Attachment + Paste + Isolated Drop in `#byok-drawer`**:
   - Add `#byok-attachments`, `#byok-attach` paperclip button, and `<input id="byok-file-img" type="file" accept="image/png,image/jpeg,image/webp" multiple hidden>`.
   - Support file picker, clipboard `paste` on `#byok-prompt`, and full drag isolation on `#byok-drawer`: on `dragenter`, `dragover`, and `drop` inside `#byok-drawer`, call `e.preventDefault(); e.stopPropagation(); $("drop-overlay").hidden = true;` so global CAD file drop (`web/app.js:6416-6437`) never triggers or leaves `#drop-overlay` visible!
   - Client-side canvas downscale (`maxEdge = 1280px`, JPEG `0.82`); allow `sendByok()` when `Boolean(text || pendingImages.length)` (localized default sketch prompt when image is sent with empty text).
5. **2D → 3D Wall Extrude UX**:
   - `#extrude-3d` tool button in `#dock-2d` + `EXTRUDE3D`/`WALL3D` Command bar aliases → `#cad-dlg` parameter form → `readMesh(path, { method: "POST", headers, body })` → `disposeDrawingModel(tab)` → mount `tab.model3d = { ..., generatedStl: stl, generatedFromExtrude: true }` → update `#view-dim-toggle` and `cad_focus(camera_3d)` (`web/app.js:1164, 4895-4902`) to check `Boolean(tab.info.mesh3d || tab.model3d)` → `switchView(tab, "3d")` → `#export-menu` `mesh_stl` downloads `tab.model3d.generatedStl` when `generatedFromExtrude` (and disposes `tab.model3d` if `generatedFromExtrude` on underlying 2D edit/reload).
   - Wire `byokTool("cad_extrude_3d", args)`.
6. **Multi-Discipline Clash & RFI Panel (inside `#side-lint`)**:
   - Crisp 2-button hairline switcher (`Lint | Clash`) inside `#side-lint` header (keeping `.topbar` at 7 tabs!).
   - Inside `#clash-pane`: optional 2nd open 2D tab `<select id="clash-overlay-tab">`, `Run Clash`, trade chips, clickable numbered `#clash-list` (with `.jump-num` badges & on-canvas pins), `Create Revclouds` (disabled unless `canCadEdit(tab)` per `web/app.js:1332`, calling `POST /api/clash-revclouds?tab=...&layout=...` with `tab.layout` per `web/app.js:1660-1669`), `Export RFI Excel` (`POST /api/export?kind=clash_xlsx` with flat JSON body `{ overlay_tab, ...options }`), and the single shared `PRECHECK_NOTICE_*` line.
   - Guard async responses against stale base OR overlay tabs (`web/app.js:3381-3389, 3593-3598`), and clear `tab.clash`, `tab.clashQuery`, and clash pins whenever EITHER tab is edited, undone, redone, unit-changed, reloaded, closed, or swapped.
   - Wire `byokTool("cad_clash", args)`: resolve optional `args.overlay_file` via `drawingNamed(args.overlay_file)` (`web/app.js:5596-5600`) into `overlay_tab: overlayTab.id` (returning a clear error if named file is not open!) and send `{ overlay_tab, ...options }` (without `file`/`overlay_file`) to `POST /api/clash`.
7. **AI First-Pass Review Presets & Mobile `390×844` Scrollable Drawer**:
   - Add compact single-row horizontally scrollable `#byok-presets` (`overflow-x: auto; flex-wrap: nowrap`) above `#byok-selection` with `Sketch → CAD`, `Detail 1:5/1:10`, `MEP/Fire Clash`, `3D Extrude`.
   - **Mobile `<= 900px` Scrollable Drawer (zero HTML anchor changes)**: At `@media (max-width: 900px)`, set `#byok-drawer { overflow-y: auto; }`, `#byok-log { flex: none; overflow: visible; }` (so conversation replies expand naturally inside the drawer's outer scroll instead of collapsing to 0px!), and pin `#byok-form { position: sticky; bottom: 0; background: var(--panel); padding-top: 6px; border-top: 1px solid var(--list-rule); z-index: 2; }` — guaranteeing `#byok-prompt`, `#byok-send`, AND post-send AI replies are 100% visible and readable on `390×844` even with pre-history chips + attachments + selection active simultaneously!
8. **Update `DESIGN.md`**: Document AutoCAD Classic tokens, `#crosshair`, `#cmd-history`, `#byok-selection`, `#byok-attachments`, `#byok-presets`, and `#side-lint` `Lint | Clash`.

---

## 4. Post-Wave-2 Sync & `cadlint-preview` Updates (Coordinator)

1. Update `C:\Users\user\source\cadlint-preview\functions\api\demo-agent.js`: set `const MAX_TOOLS = 16;` (exact match to `BYOK_TOOLS.length`; `deepseek/deepseek-v4.1-flash-1214` already supports vision + tool calling natively).
2. Run `node scripts/build-web.mjs` and `node sync-cad-v011.mjs`, verifying all 12 `mustReplace` anchors and `UI_BRAND_HITS=0`.

---

## 5. Added Guards & Left Out (`anti-defensive-build` §5/§6)

### Added Guards
| Guard | What the user does, in ordinary use, that reaches it | User sees |
|---|---|---|
| `extrude3d`: reject non-finite/non-positive dimensions or inverted `sill >= head` / `door > wall` | Enters invalid height or thickness in Extrude dialog or MCP call | Plain `400` error naming the invalid field (no silent clamping) |
| `extrude3d`: refuse blind fallback on MEP/Elec/Fire-only drawings | Runs 3D Wall Extrude on an electrical wiring or piping-only sheet | Clear error listing detected layers and advising `wall_layers` |
| `clash`: `overlay_disjoint` check on expanded relevant-entity bboxes (and skip revclouds for disjoint overlay) | Overlays two drawings with mismatched coordinate origins | Clear status notice that origins do not overlap; base drawing never polluted with misaligned revclouds |
| `clash`: no-op on 0 findings + single-lock concurrent edit check in `clash-revclouds` | Clicks Create Revclouds when 0 clashes or while editing overlay | Undo/redo history stays intact; `409 Conflict` if a tab changed mid-request |
| `clash`: strict flat JSON routing-key extraction before `ClashOptions` deserialization | Sends typo or stray key in Clash / Export request | `400 Bad Request` instead of silently ignoring options |
| `byok`: `demo` 6 MiB UTF-8 single-serialized request budget check at `post` | Sends large conversation + high-res photos in Free Trial mode | Actionable inline error before hitting proxy 413 |
| `clash`: single shared pre-check scope line (`PRECHECK_NOTICE_*`) | Views Clash panel or exports RFI Excel | One plain line stating final sign-off requires the licensed trade engineer |

### Left Out, and the Result
- **Photorealistic AI interior rendering**: Left out to avoid external image-gen API billing complexity; users can capture any 3D orbit view or export `.stl` for external renderers.
- **Full parametric 3D feature-tree kernel**: Left out; v0.22 targets architectural 2D plan → 3D mass extrusion without building a parametric B-rep solver.
- **Automatic coordinate registration for misaligned XREFs**: Left out; `clash_two_drawings` normalizes drawing units and flags disjoint origins (users can align via v0.20 `ALIGN`).
- **8th topbar workflow tab**: Left out to keep `.topbar` balanced; Clash sits inside `#side-lint` (`Lint | Clash`).

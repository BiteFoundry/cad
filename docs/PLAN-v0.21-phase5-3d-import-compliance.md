# Plan v0.21 — Phase 5 (Track B): 3D DWG/DXF, `.scr` / `PDFIMPORT`, `REVCLOUD` & Code Compliance Lint

**Status:** Rev. 5 (R1–R4 all findings + anti-defensive-build cuts addressed)  
**Target repo:** `BiteFoundry/cad` (`C:\Users\user\source\cad`, baseline `v0.12.0` / `7f77f06`)  
**Execution model:** 2-wave parallel worktrees with **Codex `gpt-6.3-astra` `high`** workers (100% disjoint file ownership per wave).

---

## 1. Goal & Size Budget (`anti-defensive-build`)

- **Goal:** Close the final three high-impact AutoCAD/BricsCAD workflow gaps in `BiteFoundry/cad` across CLI, MCP, local `cad serve`, and browser WASM (`bitefoundry.dev/cad/` & `cadlint.pages.dev/`):
  1. **Track B1 (`3D DWG/DXF`)**: Load, tessellate, project to 2D plan view, inspect in WebGL2 3D, and export to colored STL for `3DSOLID`, `BODY`, `REGION`, `SURFACE`, `MESH`, `POLYFACE`, `POLYMESH`, and `3DFACE` entities.
  2. **Track B2 (`Automation & PDF Import`)**: Run AutoCAD `.scr` batch scripts atomically on `EditSession`, and import vector PDF drawings (`PDFIMPORT`) into editable CAD entities (lines, polylines, curves, solid fills, text, colors, and `/OC` layers).
  3. **Track B3 (`REVCLOUD & Compliance Lint`)**: Create real AutoCAD bulged-polyline `REVCLOUD` entities (manual + one-click from `cad diff` change clusters) and run configurable drawing-standard / code-compliance lint profiles (`default`, `aia`, `iso13567`, `ks`, `compliance`).

- **Core size budget (production core excluding tests & thin wiring):**
  - `V021-W1-Mesh3D` (`src/mesh3d.rs`): **Core ~480 lines** (stop line: 1,440)
  - `V021-W1-PdfImport` (`src/pdf_import.rs`): **Core ~520 lines** (stop line: 1,560)
  - `V021-W1-Script` (`src/script.rs`): **Core ~420 lines** (stop line: 1,260)
  - `V021-W1-ComplianceRevcloud` (`src/revcloud.rs`, `src/lint.rs`, `src/lint_code.rs`): **Core ~460 lines** (stop line: 1,380)
  - `V021-W2-RustWire`: **Core ~580 lines** (stop line: 1,740)
  - `V021-W2-WebUI`: **Core ~520 lines** (stop line: 1,560)
  - Total core estimate: **~2,980 lines** across 6 bounded parallel worker briefs.

---

## 2. `search-first` Research & Dependency Decisions

**Hard constraints:** Rust 2024 (`1.99.1`), `unsafe_code = "forbid"`, must compile for native (`--no-default-features` included) AND `wasm32-unknown-unknown`, permissive license allowed by `deny.toml` (`MIT`, `Apache-2.0`, `BSD-*`, `ISC`, `MPL-2.0`, `Zlib`), lean WASM binary, zero regressions across existing 440 Rust + 161 JS tests.

**Channels searched:** Local repo (`src/`, `web/`, `Cargo.toml`, `Cargo.lock`, `deny.toml`, `acadrust-0.6.9` registry source), sibling `BiteFoundry/*` repos, and `crates.io` registry API (`hayro-syntax`, `hayro-interpret`, `hayro-cmap`, `lopdf`). (`.codegraph/` is not present in `source/cad`, so targeted ripgrep/file reads were used.)

### 2.1 Candidate Comparison

| Area | Candidate | Fit | Compat (WASM) | License | Integration Cost | Verdict |
| --- | --- | --- | --- | --- | --- | --- |
| **3D DWG/DXF** | Existing `acadrust 0.6.9` public `entities::acis::{SatDocument, SatFace, SatPlaneSurface, SatConeSurface, SatSphereSurface, SatTorusSurface, SatSplineSurface, upgrade_records_from_v400}` + `Mesh`/`PolyfaceMesh`/`PolygonMesh`/`Face3D` + pure-Rust `src/mesh3d.rs` emitting VisCAM binary STL for existing `web/stl.js` + `web/viewer3d.js` | 2 (already parses SAT text, binary SAB, all 3D mesh types, and includes `acis::primitives` for tests) | 2 (already compiles to `wasm32`) | 2 (`MPL-2.0`, already pinned) | 2 (**0 new Cargo crates**, reuses existing `viewer3d.js`, `stl.js`, and `[u32 LE][UTF-8 JSON][STL]` binary envelope) | **BUILD thin tessellator + REUSE `acadrust` & `viewer3d.js`** |
| **3D DWG/DXF** | Enable `acadrust` feature `render` (`acadrust::render::tess`) | 1 (`tess` is `pub(crate)`; public `compile` requires `wgpu`) | 0 (pulls `wgpu`, `pollster`, `fontdue`, `earcutr`) | 2 | 0 (violates `AGENTS.md` explicit rule against `acadrust/render`) | **REJECT** |
| **Vector PDF Import** | `hayro-syntax = "0.10"` (`default-features = false`) + thin `src/pdf_import.rs` | 2 (PDF 1.0–2.0 xref tables/streams, object streams, Flate/LZW/ASCII85/RLE filters, typed content stream operators, Form XObjects, `/OC` layers) | 2 (`no_std + alloc`, MSRV 1.92, zero `unsafe`; verified compiling for native + `wasm32` on `rustc 1.99.1`) | 2 (`Apache-2.0 OR MIT`) | 2 (**0 net-new transitive crates**: both `miniz_oxide 0.8.9` and `smallvec 1.16.7` are already in `Cargo.lock`) | **WRAP (`hayro-syntax 0.10`, `default-features = false`)** |
| **Vector PDF Import** | `hayro-interpret = "0.10"` | 1 (outlines font glyphs to curves via `hayro-font` instead of keeping CAD `TEXT`; pulls `moxcms` + `hayro-postscript` + `kurbo`) | 2 | 2 (`Apache-2.0 OR MIT`) | 1 (10 extra crates + WASM bloat) | **REJECT** |
| **Vector PDF Import** | `lopdf = "0.48"` | 2 | 1 (needs `wasm_js` feature) | 2 (`MIT`) | 0 (18 mandatory crates) | **REJECT** |
| **Vector PDF Import** | Custom raw PDF parser from scratch | 1 (fragile on PDF 1.5+ xref streams & `/ObjStm` used by AutoCAD/Revit/krilla) | 2 | 2 | 1 | **REJECT** |
| **`.scr` Runner** | Custom `src/script.rs` dispatching onto existing `EditSession` | 2 (direct map to `EditOp`s + staging `CadDocument` for `Point`/`MText` + single-step Undo) | 2 | 2 | 2 (0 new crates) | **BUILD over existing `EditSession`** |
| **`REVCLOUD` & Compliance Lint** | Extend `src/lint.rs` (`#[path = "lint_code.rs"]`) + `src/revcloud.rs` emitting AutoCAD bulged `LwPolyline` | 2 (real DXF/DWG entities, zero new `EntityKind` needed for clouds) | 2 | 2 | 2 (0 new crates) | **EXTEND existing `lint.rs` & `EditSession`** |

---

## 3. Pre-Wave 1 Orchestrator Hook Commit (~50 lines)

Applied on `main` **before** creating Wave 1 worktrees so all 4 Wave 1 workers compile & pass focused checks independently with zero merge conflicts:

1. **`Cargo.toml` & `Cargo.lock`**:
   - Add `hayro-syntax = { version = "0.10", default-features = false }` under `[dependencies]` (shared native + WASM).
   - Verify `cargo deny --workspace check` passes (`hayro-syntax` is `Apache-2.0 OR MIT`; `miniz_oxide` and `smallvec` are already in `Cargo.lock`).
2. **`src/lib.rs`**:
   - Export `pub mod mesh3d;`, `pub mod pdf_import;`, `pub mod revcloud;`, `pub mod script;` (empty stubs filled by Wave 1 workers).
   - *(Note: `lint_code.rs` is declared inside `src/lint.rs` via `#[path = "lint_code.rs"] mod lint_code;`, NOT in `src/lib.rs`.)*
3. **`src/model.rs`**:
   - Add `DimRecord` + `pub dimensions: Vec<DimRecord>` on `Drawing` (initialized `Vec::new()` in `Drawing::empty()`):
     ```rust
     /// Logical dimension metadata recorded at load time for compliance linting (`dim-override`).
     #[derive(Debug, Clone, PartialEq)]
     pub struct DimRecord {
         pub handle: u64,
         /// `"Model"` or Paper Space layout name.
         pub layout: SmolStr,
         pub layer: SmolStr,
         /// Stored measurement from `Dimension::stored_measurement()` (drawing units for linear;
         /// radians for angular).
         pub stored_measurement: f64,
         /// Explicit user override from `DimensionBase::text_override()`.
         pub override_text: Option<SmolStr>,
         pub is_angular: bool,
         pub bbox: Option<Aabb>,
     }
     ```
4. **`src/edit.rs`**:
   - Extract shared helper `fn commit_snapshot(&mut self, mut next: CadDocument, touched: Touched) -> EditSummary` inside `EditSession` that calls `prune_removed(&mut next, &touched.removed)` (using `&[Handle]` directly), allocates `rev_id`, pushes previous snapshot onto `self.undo` (respecting `MAX_UNDO`), clears `self.redo`, and returns `self.summary(touched)`. Both `apply_batch_with_visibility` and `commit_document` delegate to it.
   - Add `pub fn commit_document(&mut self, next: CadDocument, created: Vec<Handle>, modified: Vec<Handle>, removed: Vec<Handle>) -> EditSummary` (keeps internal handles as `acadrust::types::Handle`, matching `Touched` and `prune_removed`!).
   - Add `pub fn new_blank(unit: Unit) -> Self` on `EditSession` (initializing `CadDocument::with_version(DxfVersion::AC1027)`, `header.insertion_units` via `unit_to_insunits`, and `header.measurement = if matches!(unit, Unit::Inches | Unit::Feet) { 0 } else { 1 }`, matching `src/cad_gen.rs:447-455`; `cad_gen.rs` shares it in Wave 2).

---

## 4. Wave 1 — Four Parallel Workers (100% Disjoint File Ownership)

| Worker | Branch / Worktree | Owned Files (EXCLUSIVE) | Core Budget |
| --- | --- | --- | --- |
| `V021-W1-Mesh3D` | `v021/w1-mesh3d` | `src/mesh3d.rs`, `tests/v21_mesh3d.rs` | ~480 LOC |
| `V021-W1-PdfImport` | `v021/w1-pdf-import` | `src/pdf_import.rs`, `tests/v21_pdf_import.rs` | ~520 LOC |
| `V021-W1-Script` | `v021/w1-script` | `src/script.rs`, `tests/v21_script.rs` | ~420 LOC |
| `V021-W1-ComplianceRevcloud` | `v021/w1-compliance` | `src/revcloud.rs`, `src/lint.rs`, `src/lint_code.rs`, `tests/v21_compliance.rs` | ~460 LOC |

---

### 4.1 Track B1 — `V021-W1-Mesh3D` (`src/mesh3d.rs`, `tests/v21_mesh3d.rs`)

**Contract & public types:**
```rust
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Mesh3dPartMeta {
    pub name: String,
    pub layer: String,
    pub entity_type: String,
    pub handle: String,
    /// `#RRGGBB` resolved from entity/layer/ByBlock color.
    pub color: Option<String>,
    pub triangles: u32,
    pub bbox_min: [f64; 3],
    pub bbox_max: [f64; 3],
    pub area: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Mesh3dSummary {
    pub unit: Unit,
    pub part_count: usize,
    pub triangle_count: u32,
    pub entity_counts: BTreeMap<String, usize>,
    pub bbox_min: [f64; 3],
    pub bbox_max: [f64; 3],
    pub total_area: f64,
    pub parts: Vec<Mesh3dPartMeta>,
}

#[derive(Debug, Clone)]
pub struct Mesh3dBundle {
    pub summary: Mesh3dSummary,
    /// VisCAM colored binary STL (`CAD Binary STL; unit=<unit>`) compatible with `web/stl.js::parseStl`.
    pub stl_bytes: Arc<[u8]>,
}
```

**Public functions & exact geometry rules:**
1. `pub fn extract_mesh3d(doc: &CadDocument, unit: Unit) -> Option<Mesh3dBundle>`
   - Returns `None` when the document has zero 3D entities (`Solid3D`, `Body`, `Region`, `Surface`, `Mesh`, `PolyfaceMesh`, `PolygonMesh`, `Face3D`) — zero overhead on 2D drawings.
   - Walks Model Space entities and recursively expands `EntityType::Insert` blocks with **exact AutoCAD 3D transform composition**:
     - Track active recursion path (`HashSet<String>` of active block names — cycle guard only, NO arbitrary depth cap so legitimately nested blocks never drop!).
     - Transform order for a block member vertex `p`:
       1. Subtract owning block `base_point`: `p1 = p - block.base_point`
       2. Scale: `p2 = (p1.x * insert.x_scale(), p1.y * insert.y_scale(), p1.z * insert.z_scale())`
       3. Rectangular array offset: `p3 = p2 + (col * insert.column_spacing, row * insert.row_spacing, 0.0)`
       4. Z-rotation by `insert.rotation`: rotate `(p3.x, p3.y)` around Z
       5. OCS arbitrary-axis basis from `insert.normal` + translation by OCS-mapped `insert.insert_point`
       6. Compose with parent 3D affine matrix `M_parent` (tracking cumulative `det(3×3)`)
     - **Reflection handling**: whenever cumulative `det(3×3) < 0.0`, reverse triangle winding `(a, c, b)` so outward normals remain outward!
   - **Supported 3D entity extractors (preserving every part's individual color & identity — NO arbitrary 200-part auto-merge):**
     - **`Mesh`**: Triangulates each `MeshFace` (3 verts direct; `>= 4` verts projected onto Newell face normal and ear-clipped; degenerate/non-simple faces skipped cleanly rather than fan-faked).
     - **`PolyfaceMesh`**: Iterates `mesh.faces`; uses `face.is_triangle()` (handles both `index4 == 0` AND `index4 == index3`!), resolves 1-based `idx.unsigned_abs() as usize - 1` into `mesh.vertices`, emitting 1 triangle or 2 triangles.
     - **`PolygonMesh`**: Iterates `m_vertex_count × n_vertex_count` grid (`is_closed_m()` / `is_closed_n()` wrap), emitting 2 triangles per quad.
     - **`Face3D`**: Uses `face.corners()` (3 or 4 distinct corners, handling repeated first/third corner cleanly), emitting 1 or 2 triangles.
     - **`Solid3D`, `Body`, `Region`, `Surface`**:
       - Parses `acis_data.parse() -> Option<SatDocument>` (handles both text SAT and binary SAB via `acadrust`'s `SatParser`/`SabReader`).
       - Calls `acadrust::entities::acis::upgrade_records_from_v400(&mut sat_doc)` when `sat_doc.header.version.major < 7` so ACIS 4.0 edges get computed `start_param`/`end_param`!
       - Applies `sat_doc.placement()` (`world = scale * (p * M) + T`, flipping winding if `det(M) * scale < 0`) composed with enclosing `INSERT` 3D transform.
       - **Loop sampling**: Walks `SatFace` → `SatLoop` → circular `SatCoedge` chain (visited `SatPointer` set guard) → `SatEdge`:
         - Degenerate apex edge (`edge.curve().is_null()`, e.g., `build_cone` apex): emits the single vertex position (`start_vertex`) without failing the loop!
         - `SatStraightCurve`: segment `start → end`.
         - `SatEllipseCurve`: samples `[start_param, end_param]` (full `TAU` when `start_vertex == end_vertex` or `|end - start| >= TAU - 1e-6`, respecting edge + coedge `Sense`).
         - `SatIntCurve`: `sample_range(start, end, 16)` respecting `Sense`.
       - **Surface tessellators (boundary-trimmed; NO centroid fan that fakes over holes!):**
         - `SatPlaneSurface`: projects all face loops onto plane `(u, v)` basis, classifies outer vs hole loops by signed area & point-in-polygon containment, bridges holes to their enclosing outer loop, ear-clips, and orients triangles to match `plane.normal` flipped by `face.sense()`.
         - `SatConeSurface` (cylinders & cones, using `cone.center()`, `cone.axis()`, `cone.major_axis()`, `cone.ratio()`, `cone.sin_half_angle()`, `cone.cos_half_angle()`): maps face loops into `(theta, axial_s)` parameter space (handling `2π` seam unwrap and cone apex `r = 0`), trims the `(N_theta = 24..32) × N_s` grid against loop boundaries (for full `2π` loops between `s_min..s_max` emits exact cylinder/cone band/fan to apex; for trimmed cutouts clips grid cells against 2D `(theta, s)` loop polygons via ear-clipping), oriented by `face.sense()`.
         - `SatSphereSurface` & `SatTorusSurface`: when a face has **zero loops** (standard full sphere/torus from `acis::primitives::{build_sphere, build_torus}`), tessellates the full closed UV grid (`16 × 24` sphere, `24 × 16` torus); when loops are present, trims UV cells against loop polygons in `(u, v)` space, oriented by `face.sense()`.
         - `SatSplineSurface`: evaluates `SatBSplineSurface` via de Boor tensor-product grid (`12 × 12` default), trimmed against face loops when present, oriented by `face.sense()`.
         - Unrecognized surface subtype: skipped cleanly from shaded faces (no fake centroid fan covering holes); boundary edges still appear in 2D plan wireframe.
   - **VisCAM binary STL + binary envelope:**
     - 80-byte neutral header `"CAD Binary STL; unit=<unit>"` (`web/stl.js::parseStl` reads `unit=...` and VisCAM color words `0x8000 | (r>>3)<<10 | (g>>3)<<5 | (b>>3)`).
     - `pub fn stl_meta_json(&self) -> serde_json::Value` returns `{ "unit": "mm", "parts": [[name, "#RRGGBB" | null, triangles], ...] }`.
     - `pub fn to_http_envelope(&self) -> Result<Vec<u8>>` encodes `[u32 LE meta_utf8_len][meta_utf8_bytes][stl_bytes]` — matching `src/serve.rs:1629-1635` and `web/app.js:5055-5058` so Korean layer names and large part lists transmit cleanly over both HTTP and WASM without header `ByteString` errors!
2. `pub fn extract_plan_wireframe_2d(doc: &CadDocument) -> Vec<PlanWire3d>`
   - Returns **already world-transformed** 2D plan wireframes for every 3D entity in Model Space **including 3D entities inside `INSERT` blocks** (transforming full 3D coordinates FIRST via the exact 3D `INSERT` chain above, and projecting to XY LAST so tilted/rotated 3D block inserts project accurately!).
   - Each `PlanWire3d` carries `{ handle: u64, instance_path: Vec<(u64, u16, u16)>, kind_name: &'static str, layer: SmolStr, color: Color, edges: Vec<([f64; 2], [f64; 2])> }` (`instance_path` is empty for top-level Model Space entities and records `[(insert_handle, col, row), ...]` for block-nested 3D entities so multiple placements of the same block stay distinct and resolve to their owning top-level Model Space `INSERT`!):
     - `Solid3D`/`Body`/`Region`/`Surface`: ACIS edge curves transformed in 3D then projected to XY; for loopless or curved transformed faces (such as tilted/non-uniformly-scaled spheres & tori), computes candidate silhouette edges from the **world-transformed 3D tessellated mesh** (edges shared by a front-facing triangle `n.z > 0` and a back-facing triangle `n.z <= 0`, plus open mesh boundary edges) and removes sub-intervals occluded in XY by any projected mesh triangle whose interpolated Z at the interval midpoint is strictly closer to the camera (`z_tri > z_edge + 1e-5`) so hidden interior contours (such as a sideways torus's inner ring) never leak through; falls back to `solid.wires` (`Wire::points`) if ACIS data is absent/empty.
     - `Mesh`/`PolyfaceMesh`/`PolygonMesh`: unique undirected edges transformed in 3D then projected to XY (`PolyfaceMesh` skips invisible edges whose vertex index is negative).

**Tests (`tests/v21_mesh3d.rs`):**
- All 6 ACIS primitives (`build_box`, `build_cylinder`, `build_cone` incl. apex, `build_sphere` loopless, `build_torus` loopless, `build_wedge`), SAT text AND binary SAB (`SabWriter` → `Solid3D::from_sab`), ACIS v400 upgrade (`downgrade_records_to_v400` → parse & tessellate), verifying bounding boxes, surface area (`box` exact, `cylinder`/`sphere` within 3%), `stl_meta_json` triangle sum, and `to_http_envelope` with Korean layer name `"구조-3D"`.
- Planar face with hole (box with through-hole or planar region with inner loop): confirms hole is NOT covered by triangles!
- `Mesh`, `PolyfaceMesh` (incl. `index4 == index3` triangle & negative invisible edge), `PolygonMesh` (closed wrap), `Face3D` (3-corner repeated vertex & 4-corner quad).
- Tilted/rotated + mirrored (`x_scale = -1`) `INSERT` containing a `Solid3D` box: verifies 3D outward winding AND verifies `extract_plan_wireframe_2d` preserves Z-tilted projection extents!
- Pure 2D drawing returns `None`. `wasm32-unknown-unknown` clippy passes.

---

### 4.2 Track B2A — `V021-W1-PdfImport` (`src/pdf_import.rs`, `tests/v21_pdf_import.rs`)

**Contract & public types:**
```rust
#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct PdfImportOptions {
    /// 1-based page numbers to import; empty defaults to `[1]`.
    pub pages: Vec<usize>,
    /// Multiplier applied after converting PDF points (`1 pt = 25.4 / 72 mm`) to physical mm.
    /// E.g., `100.0` restores a `1:100` printed sheet to full-scale drawing dimensions.
    pub scale: f64,
    /// Optional prefix prepended to imported layer names (e.g. `"PDF_"`).
    pub layer_prefix: Option<String>,
    /// Import text runs as CAD `TEXT` entities (default `true`).
    pub import_text: bool,
    /// Import solid-filled paths as solid `HATCH` entities (default `true`).
    pub import_fills: bool,
    /// Maximum chord deviation in target drawing units when flattening cubic Beziers (default `0.25 mm` in target units).
    pub bezier_tol_mm: f64,
    /// Horizontal gap between multi-page sheets in paper mm before `scale` (default `50.0`).
    pub page_gap_mm: f64,
}

#[derive(Debug, Clone, Serialize)]
pub struct PdfImportSummary {
    pub page_count_total: usize,
    pub pages_imported: Vec<usize>,
    pub scale: f64,
    pub lines: usize,
    pub polylines: usize,
    pub hatches: usize,
    pub texts: usize,
    pub layers: Vec<String>,
    pub entity_count: usize,
}
```

**Public functions & exact PDF spec rules:**
1. `pub fn import_pdf_into_session(session: &mut EditSession, target_unit: Unit, pdf_bytes: &[u8], opts: &PdfImportOptions) -> Result<(PdfImportSummary, Option<EditSummary>)>`
   - Parses with `hayro_syntax::Pdf::new(pdf_bytes.to_vec())` (compatible with both `std::sync::Arc` and `alloc::rc::Rc` when `default-features = false`!). Rejects encrypted or non-PDF inputs with a clear error; rejects out-of-range page numbers (`1..=page_count`).
   - Uses the caller-supplied `target_unit: Unit` (from the active tab's `drawing.unit`, honoring any manual unit override when `$INSUNITS == 0`!) and computes `pt_to_unit = (25.4 / 72.0) * opts.scale * Unit::Millimeters.scale_to(target_unit)` so importing `72 pt` into an inch tab yields `1.0 in`!
   - For each requested page:
     - Uses `page.initial_transform(false)` (handling `CropBox`/`MediaBox` origin & `/Rotate` `0`/`90`/`180`/`270` per PDF spec!) composed with `pt_to_unit` and multi-page horizontal offset `page_offset_x`.
     - Walks content stream operators AND nested `/Subtype /Form` XObjects (`/Do`):
       - **Form XObjects**: active-object-id `HashSet` cycle guard (NO arbitrary depth cap!), saves/restores graphics state, concatenates Form `/Matrix` onto CTM, clips to Form `/BBox` (reusing `crate::clip_poly`!), and resolves fonts/color spaces/XObjects/OCGs from the Form's **own `/Resources` dict** (falling back to parent resources if absent).
       - **Graphics state stack (`q`/`Q`, `cm`, `CS`/`cs`, `SC`/`sc`/`SCN`/`scn`, `RG`/`rg`, `G`/`g`, `K`/`k`, `w`, `d`, `BDC`/`EMC`, `W`/`W*`)**:
         - Full 2D CTM stack (`[a, b, c, d, e, f]`).
         - Tracks active stroke/fill color space (`DeviceRGB`, `DeviceGray`, `DeviceCMYK`, `ICCBased` N-component fallback) and converts to sRGB `[u8; 3]`.
         - Tracks active clip stack (`W` nonzero / `W*` even-odd: first resolves self-intersecting/overlapping contours into clean non-intersecting boundary loops via the planar-arrangement rule below, then intersects with the active clip region via `crate::clip_poly`!).
         - Tracks active `/OC` layer stack (`BDC /OC /MCn` → lookup in active `/Resources /Properties` → OCG `/Name`, popped on `EMC`).
       - **Path construction & painting (`m`, `l`, `c`, `v`, `y`, `h`, `re`; `S`, `s`, `f`, `F`, `f*`, `B`, `B*`, `b`, `b*`, `n`)**:
         - Cubic Beziers (`c`, `v`, `y`): iterative stack-based de Casteljau subdivision measuring flatness by the **maximum distance of control points `p1, p2` from chord `(p0, p3)`** (when `dist(p0, p3) < 1e-9`, measures `max(dist(p1, p0), dist(p2, p0))` so closed teardrop Beziers like `0 0 m 100 0 0 100 0 0 c f` subdivide accurately instead of collapsing!), stopping when control-point deviation `<= bezier_tol_unit`.
         - Clips stroked paths segment-by-segment using **`crate::clip_poly::clip_segment_polygon`** and stitches contiguous visible intervals back into polylines so out-of-viewport PDF geometry from `PUBLISH` is accurately clipped!
         - Single 2-point open stroked subpath → `acadrust::entities::Line`; multi-point or closed stroked subpath → `acadrust::entities::LwPolyline`.
         - Filled paths (`f`/`F`/`f*`/`B`/`B*`/`b`/`b*`, when `opts.import_fills` is true): **implicitly closes open subpaths** per PDF spec, resolves actual filled regions via **2D planar arrangement** (splitting all subpath edges at mutual intersection points, evaluating left/right-offset sample points of each split sub-segment against the original closed loops using **nonzero winding `winding != 0`** for `f`/`F`/`B`/`b` and **even-odd parity `count % 2 == 1`** for `f*`/`B*`/`b*`, retaining only boundary segments where exactly one side is filled, and chaining them into clean non-intersecting outer/hole loops — so partially overlapping same-winding rectangles under `f` union cleanly without false holes!), clips resulting loops against the active clip polygon, constructs `let mut h = acadrust::entities::Hatch::solid();` with `HatchStyleType::Normal` boundary loops, and inserts as `EntityType::Hatch(Box::new(h))`!
       - **Text extraction (`BT`/`ET`, `Tm`, `Td`, `TD`, `T*`, `TL`, `Tc`, `Tw`, `Tz`, `Tf`, `Tj`, `TJ`, `'`, `"`)** (when `opts.import_text` is true):
         - Computes full text rendering matrix `M = CTM * Tm` (so rotated/scaled Form XObjects produce exact world position and rotation `atan2(M.b, M.a)`), and converts PDF em-box font size to CAD cap-height via `CAP_HEIGHT_EM = 0.72` (`height = hypot(M.c, M.d) * font_size * 0.72`, the exact inverse of `src/pdf.rs:1361,1514` so CAD→PDF→CAD round-trips preserve exact text height!).
         - Parses per-font `/ToUnicode` CMap (`begincodespacerange` byte lengths `1..=4`, `beginbfchar`, `beginbfrange` with UTF-16BE decoding for Korean/CJK/Unicode) with WinAnsi/PDFDocEncoding fallback.
         - Tracks font `/Widths` (or CID `/W` / default `0.6 * font_size`) and `TJ` displacement values (`-adj / 1000.0 * font_size * Tz`) to keep same-word glyph runs merged while advancing text position accurately and splitting widely separated columns into separate `TEXT` entities.
         - Skips texts whose anchor point falls outside the active clip polygon.
   - If zero vector/text entities were extracted (e.g., scanned raster-only PDF), does NOT push an empty Undo step — returns `(summary_with_zero_entities, None)`! Otherwise stages all entities into cloned `CadDocument` and commits via `session.commit_document(next, created, vec![], vec![])` (**one Undo step**).
2. `pub fn import_pdf_to_dxf(pdf_bytes: &[u8], target_unit: Unit, opts: &PdfImportOptions) -> Result<(Vec<u8>, PdfImportSummary)>`
   - Uses `EditSession::new_blank(target_unit)`, runs `import_pdf_into_session`, and exports DXF bytes.

**Tests (`tests/v21_pdf_import.rs`):**
- **Real `krilla` round-trip**: create a drawing with a known `2000 × 1000 mm` rectangle, a diagonal line, a solid hatch with a hole (donut), and English + Korean text (`"배관 일람표"`), export via `publish_pdf_bytes` at `1:100` scale, import back with `scale: 100.0`:
  - Verify relative dimensions/distances of the imported rectangle match `2000 × 1000 mm` within `1.0 mm` (accounting for page centering/margins).
  - Verify viewport clipping (`W`/`W*`) clips geometry outside the viewport frame!
  - Verify donut fill preserves its hole (multiple boundary loops, not filled solid!).
  - Verify Korean & English text decode accurately and text height matches within tolerance (accounting for `CAP_HEIGHT_EM = 0.72`).
- Target unit conversion test: importing into an `EditSession::new_blank(Unit::Inches)` converts `72 pt` → `1.0 in` (not `25.4 in`!).
- Form XObject with rotated `/Matrix`, `/BBox` clip, and its own `/Resources`; `/OC` layer mapping; raster-only/empty PDF leaves `EditSession` clean (`None` summary); single-step Undo removes all imported entities.
- `wasm32-unknown-unknown` clippy passes.

---

### 4.3 Track B2B — `V021-W1-Script` (`src/script.rs`, `tests/v21_script.rs`)

**Contract & public types:**
```rust
#[derive(Debug, Clone, Serialize)]
pub struct ScriptReport {
    pub lines_processed: usize,
    pub commands_run: usize,
    pub ops_applied: usize,
    pub created_handles: Vec<String>,
    pub modified_handles: Vec<String>,
    pub erased_handles: Vec<String>,
    pub warnings: Vec<String>,
}
```

**Public function & exact `.scr` semantics:**
- `pub fn run_script(session: &mut EditSession, script_text: &str) -> Result<(ScriptReport, Option<EditSummary>)>`
  - **Transactional semantics**: Clones `session.doc()` into a staging `EditSession::from_document(...)`. Executes commands sequentially so subsequent commands can reference earlier creations (`L`/`LAST` or hex handle). On any error, returns `Err("line <N> (<CMD>): <reason>")` leaving `session` untouched.
  - **No-op / read-only preservation**: If the script made **zero document mutations** (e.g., only comments, `ZOOM E`, `REGEN`, `AUDIT N`), does NOT call `session.commit_document` — preserves existing `session.dirty()` and `redo` history and returns `(report, None)`! Otherwise commits once via `session.commit_document(staged_doc, created, modified, removed)` returning `(report, Some(edit_summary))` (**one Undo step**).
  - **Autodesk `.scr` Lexer rules**:
    - `;` begins a comment to end of line (outside `"..."` quotes and `TEXT`/`MTEXT` body lines).
    - Both spaces AND newlines terminate tokens; **consecutive spaces** outside quotes emit explicit `Enter` tokens (so `MOVE L  0,0 10,0` terminates selection with the double-space just as AutoCAD does!).
    - Blank lines emit explicit `Enter` tokens; trailing whitespace before EOL on a non-empty line is normalized cleanly so `"LINE 0,0 10,0 \n"` behaves predictably without stray empty commands.
    - `"quoted strings"` preserve internal spaces (for layer names, block names, text).
    - Every token carries its 1-based `line` number.
  - **Coordinate parser**: `x,y` (or `x,y,z` taking XY), `@dx,dy`, `@dist<deg` (CCW from `+X`, requiring a prior `last_point`).
  - **Supported commands (case-insensitive, leading `_` / `-` accepted):**
    - **Draw**: `LINE`/`L`, `PLINE`/`PL` (`C` close), `RECTANG`/`REC`, `CIRCLE`/`C` (`R`/`D`), `ARC`/`A` (`C` center/start/end or 3-point), `TEXT`/`-TEXT`/`DT` (`pos`, `height`, `rotation`, rest-of-line text), `MTEXT`/`-MTEXT`/`MT` (adds `EntityType::MText` directly on the staging `CadDocument` with exact insertion point, height, width, and text content!), `HATCH`/`-HATCH`/`H`, `POINT`/`PO` (adds `EntityType::Point` directly on the staging `CadDocument`!).
    - **Dimensions**: `DIMLINEAR`/`DLI`, `DIMALIGNED`/`DAL`, `DIMRADIUS`/`DRA`, `DIMDIAMETER`/`DDI`, `DIMANGULAR`/`DAN`.
    - **Modify**: `MOVE`/`M`, `COPY`/`CO`/`CP`, `ROTATE`/`RO`, `SCALE`/`SC`, `MIRROR`/`MI`, `ERASE`/`E`, `OFFSET`/`O`, `FILLET`/`F` (`R` radius + targets), `CHAMFER`/`CHA` (`D` d1 d2 + targets), `EXPLODE`/`X`, `JOIN`/`J`, `ALIGN`/`AL`.
      - Selection tokens: `L`/`LAST`, `ALL`, `P`/`PREVIOUS`, or hex handle(s), ended by `Enter` (empty line or double-space!).
    - **Layer / Block / Layout / Maintenance**: `LAYER`/`-LAYER`/`LA` (`N`/`M`/`S`/`C`/`ON`/`OFF`/`F`/`T`/`L`/`LW`), `BLOCK`/`-BLOCK`/`B`, `INSERT`/`-INSERT`/`I`, `LAYOUT`/`-LAYOUT` (`N`/`C`/`R`/`D`), `MVIEW`/`MV`, `PURGE`/`-PURGE`/`PU`, `AUDIT` (`Y`/`N`).
    - **Batch no-ops**: `ZOOM`/`Z` (`E`/`A`/`W`+2pts), `REGEN`/`RE`, `FILEDIA`, `CMDECHO`, `OSMODE`, `ORTHOMODE`, `UNITS`, `LIMITS`, `QSAVE`/`SAVE` (records warning).
    - *(Wave 2 adds the 5-line `REVCLOUD` arm once `EditOp::AddRevcloud` is wired into `src/edit.rs`.)*

**Tests (`tests/v21_script.rs`):**
- Multi-command `.scr` exercising `-LAYER M`, `LINE`, `PLINE ... C`, `RECTANG`, `POINT`, `MTEXT`, `@dx,dy`, `@dist<deg`, single-line double-space `MOVE L  0,0 100,0`, `-BLOCK`, `-INSERT`, `PURGE`, `AUDIT Y`.
- Read-only / no-op script (`ZOOM E\nREGEN\nAUDIT N`) leaves `dirty() == false` and preserves an existing `redo` stack!
- Single-step Undo reverts the whole script; error on line 12 rolls back lines 1–11 cleanly and reports `line 12`.
- `wasm32-unknown-unknown` clippy passes.

---

### 4.4 Track B3 — `V021-W1-ComplianceRevcloud` (`src/revcloud.rs`, `src/lint.rs`, `src/lint_code.rs`, `tests/v21_compliance.rs`)

#### Part A: `src/revcloud.rs` (Real AutoCAD Revision Clouds)
- **Outward bulge math (verified against `src/geom.rs:365-378` & DXF spec)**:
  - `pub const DEFAULT_REVCLOUD_BULGE: f64 = 0.5206;`
  - `pub fn revcloud_vertices(polygon: &[[f64; 2]], arc_length: Option<f64>, bulge: f64) -> Result<Vec<([f64; 2], f64)>>`
    - Validates `>= 3` finite vertices and positive perimeter (`> 1e-9`).
    - Computes signed shoelace area (`ccw = area > 0.0`).
    - When `arc_length` is `None`, auto-sizes `arc_length = perimeter / 20.0` (no arbitrary clamp!). When the user passes an explicit `arc_length`, validates `arc_length > 0.0` and uses it directly without capping edge subdivision count!
    - Subdivides each edge of length `L` into `count = (L / arc_length).ceil().max(1.0) as usize` chords.
    - Sets vertex bulge = **`if ccw { bulge.abs() } else { -bulge.abs() }`**:
      - Verification on CCW edge `(0,0) → (10,0)` (`src/geom.rs:365-378`): `+0.5206` places center at `(5, +3.5)` and sweeps CCW through `(5, -2.603)` — strictly along the **outward normal** `(0, -1)`!
  - `pub fn revcloud_box_polygon(bbox: Aabb, padding: f64) -> [[f64; 2]; 4]`
  - `pub fn build_revcloud_lwpolyline(layer: &str, polygon: &[[f64; 2]], arc_length: Option<f64>, bulge: Option<f64>, color: Option<acadrust::types::Color>) -> Result<acadrust::entities::LwPolyline>`
  - `pub struct DiffRevcloudOptions { pub layer: String, pub color: Option<String>, pub padding_mm: f64, pub arc_length_mm: Option<f64>, pub tag_prefix: Option<String>, pub text_height_mm: Option<f64> }`
  - `pub struct RevcloudSpec { pub polygon: Vec<[f64; 2]>, pub arc_length: Option<f64>, pub label: Option<(String, [f64; 2], f64)> }`
  - `pub fn diff_revcloud_specs(diff: &DiffReport, drawing_unit: Unit, opts: &DiffRevcloudOptions) -> Vec<RevcloudSpec>`

#### Part B: `src/lint.rs` + `src/lint_code.rs` (Profiles & Deterministic Compliance Rules)
- **Backwards-compatible API (`LintOptions` unchanged!):**
  - `#[path = "lint_code.rs"] mod lint_code;` declared inside `src/lint.rs`.
  - `LintOptions` keeps its exact struct shape `pub struct LintOptions { pub rules: Option<LintRules> }` so `src/main.rs:1146`, `src/mcp.rs:1298`, and `tests/v08_lint.rs:51` compile unchanged in Wave 1!
  - Add helper constructor `LintOptions::from_profile(profile: LintProfile) -> Self` and `LintRules::with_profile_override(explicit: Option<LintProfile>, rules: Option<LintRules>) -> Option<LintRules>` enforcing exact precedence: **explicit `profile` → `rules.profile` → `Default`**, then overlaying any explicit `rules` fields on top!
  - Remove `Eq` from `LintRules` (keep `Debug, Clone, Default, PartialEq, Deserialize`, since `f64` fields do not implement `Eq`).
- **`LintProfile` enum** (`Default`, `Aia`, `Iso13567`, `Ks`, `Compliance` — `#[serde(rename_all = "lowercase")]` + `FromStr`):
  - `Default`: exact existing 7 drafting-hygiene rules.
  - `Aia`: `Default` + AIA CAD Layer Guidelines discipline prefixes (`A-`, `S-`, `M-`, `E-`, `P-`, `C-`, `L-`, `G-`, `I-`, `F-`, `T-`, `X-`, `Z-`).
  - `Iso13567`: `Default` + ISO 13567 layer code check.
  - `Ks`: `Default` + Korean KS/BIM discipline prefixes (`A-`, `S-`, `M-`, `E-`, `P-`, `C-`, `L-`, `F-`, `G-`, `X-`, `건축`, `구조`, `기계`, `전기`, `소방`, `토목`, `조경`, `공통`).
  - `Compliance`: `Default` + all 5 deterministic QA/compliance rules enabled with configurable defaults (`min_text_height_mm: 1.8`, `check_text_overlap: true`, `check_dim_override: true`, `dim_override_tolerance_pct: 1.0`, `required_title_tags: ["DWG_NO", "REV", "DATE"]`, and default clearance rules: `door` ≥ `900 mm`, `corridor` ≥ `1200 mm`, `stair` ≥ `1200 mm`).
- **5 New Deterministic Rules in `src/lint_code.rs`** (registered in `RULES` with EN + KO labels for UI & XLSX):
  1. **`text-overlap`** (`Warning`): Collects non-empty texts per space keyed by `(leaf.key.instance_path.clone(), leaf.entity.handle)` (disambiguating repeated placements of the same block handle while avoiding duplicate reports for block-internal overlaps via `seen_in_blocks`!), sorts by `min_x`, and sweep-line checks pairs whose intersection area exceeds `20%` of `min(area_a, area_b)`.
  2. **`text-height`** (`Warning`): Checks non-empty text entities whose physical printed height in mm (`paper_height * layout.paper_unit_mm()` in Paper Space, or `model_height / (per_mm * model_scale)` in Model Space) is below `min_text_height_mm`.
  3. **`title-block-missing`** (`Error`): Inspects BOTH `drawing.attrs` AND direct `INSERT` entities in Model/Paper Space (so title blocks with **zero** attributes are not silently missed!) whose block name matches a detected sheet title block or contains `TITLE`/`FRAME`/`표제` (case-insensitive). Flags each missing or blank `required_title_tags` tag.
  4. **`dim-override`** (`Error`): Inspects `drawing.dimensions: Vec<DimRecord>`. Strips MTEXT formatting codes (`\A1;`, `\H...;`), ignores `None`/empty/`"<>"`/overrides containing `"<>"`/non-numeric labels (`"EQ."`, `"TYP."`), parses numeric value + optional unit suffix (`mm`, `cm`, `m`, `in`, `ft`, `°`), converts linear override into the space's actual unit — **`drawing.unit` when `dim.layout == "Model"`, or `layout.paper_unit_mm()` (`25.4` for inches, `1.0` for mm, via `drawing.layout_by_name(&dim.layout)`) when in Paper Space!** — and converts angular `stored_measurement` radians → degrees, flagging when relative difference exceeds `dim_override_tolerance_pct`.
  5. **`clearance-min`** (`Error`): Deterministic opening/element width check for each configured `ClearanceRule` — **rotation-invariant & false-positive-safe**:
     - For matched `INSERT` blocks (`block_name` or `layer` matches pattern): measures opening width in **local block coordinates** (`block.local_bbox` scaled by `(sx.abs(), sy.abs())` — NEVER the 45°-rotated world AABB!), taking `max(local_w, local_h)` for door leaf/swing blocks; skips empty/ambiguous blocks (`local_bbox.is_none()` or zero size).
     - For matched standalone door-swing `ARC` entities (`60° <= sweep <= 120°`, `200 mm <= radius <= 2500 mm` on matched door layers): measures true radius in mm (rotation-invariant!).
     - For matched closed rectangular/corridor polylines on corridor/stair layers: computes oriented minimum width along the polyline's longest edge axis (rotation-invariant!) and skips irregular/ambiguous shapes rather than firing false errors.

**Tests (`tests/v21_compliance.rs`):**
- `revcloud_vertices` verified on BOTH CCW & CW convex squares AND a concave L-shaped polygon: every arc midpoint's dot product with its edge's **outward normal** is strictly positive!
- `diff_revcloud_specs` maps `DiffCluster`s into unit-converted cloud specs + tags.
- `LintProfile::Default` preserves exact 7-rule output; `Aia`/`Iso13567`/`Ks` layer checks verified.
- Positive & clean tests for all 5 rules, specifically including:
  - Title-block `INSERT` with **zero** attributes triggering `title-block-missing`
  - Same-handle block texts placed at two positions not falsely conflated in `text-overlap`
  - `dim-override` converting `"3.0 m"` against `3000 mm` (clean!) vs `"3.5 m"` against `3000 mm` (error!) and angular radians → degrees
  - **45°-rotated `1000 × 50 mm` door block passing `min_width_mm = 900.0` with ZERO false positive**, while an `800 × 50 mm` rotated door triggers `clearance-min`!
- XLSX export (`lint_xlsx_bytes_with_lang` EN & KO) includes new rule labels cleanly.

---

## 5. Wave 2 — Two Parallel Integration Workers (100% Disjoint File Ownership)

Executed **after** Wave 1 merges cleanly onto `main` and passes combined Wave 1 verification.

### 5.1 `V021-W2-RustWire` (Rust Backend, CLI, MCP, HTTP, WASM Worker & Regression Tests)

**Owned files (EXCLUSIVE):**
`src/model.rs`, `src/load.rs`, `src/spatial.rs`, `src/diff.rs`, `src/geom.rs`, `src/render.rs`, `src/takeoff.rs`, `src/edit.rs`, `src/cad_gen.rs` (share `EditSession::new_blank`), `src/script.rs` (5-line `REVCLOUD` arm), `src/workspace.rs`, `src/serve.rs`, `src/mcp.rs`, `src/main.rs`, `crates/cad-wasm/src/workspace.rs`, `crates/cad-wasm/src/lib.rs`, `web/wasm-worker.js`, `AGENTS.md`, `tests/v21_wire.rs`, `tests/m1_loader_corpus.rs`, `tests/m5_mcp.rs`, `tests/v17_drafting.rs`, `tests/v19_mcp_create.rs`, `tests/v20_wire.rs`, `crates/cad-wasm/tests/contract.rs`.

**Exact wiring:**
1. **3D DWG/DXF (`model.rs`, `load.rs`, `spatial.rs`, `diff.rs`, `geom.rs`, `render.rs`, `takeoff.rs`, `tests/m1_loader_corpus.rs`)**:
   - Add `EntityKind::SolidWire { kind_name: &'static str, parts: Box<[EntityKind]> }` (`logical()` → `None`, `drawn()` → `parts`, `type_name()` → `kind_name`). Update `diff.rs`, `geom.rs`, `render.rs`, `takeoff.rs`, and `tests/m1_loader_corpus.rs` exhaustive match (re-verifying corpus counts if any corpus drawing carries 3D entities).
   - Add `pub mesh3d: Option<Arc<crate::mesh3d::Mesh3dBundle>>` and `pub nested_solid_wires: Vec<NestedSolidWire>` (`instance_path: Vec<(u64, u16, u16)>`, `entity: CadEntity`, `bbox: Aabb`) on `Drawing`.
   - In `load.rs` & `spatial.rs`:
     - Record `DimRecord` (`d.base().text_override()`, `d.stored_measurement()`, `is_angular`, `layout`, `layer`, `bbox`) for every `EntityType::Dimension(d)` in Model Space and Paper Space layouts.
     - Do NOT flatten 3D block entities to XY inside `BlockDef`; instead consume `mesh3d::extract_plan_wireframe_2d(doc)`:
       - Entries with empty `instance_path` become regular Model Space `CadEntity` (`EntityKind::SolidWire`).
       - Entries with non-empty `instance_path` go into `drawing.nested_solid_wires`, are yielded by `spatial::walk_all_leaves` / `spatial::walk_viewport` with their preserved `LeafKey { instance_path, handle }` (so picking/selecting resolves the exact top-level Model Space `INSERT` handle for editing!), and expand the owning top-level `INSERT`'s `entity_bboxes` & `world_bbox` inside `spatial::index_drawing`!
     - Populate `drawing.mesh3d = crate::mesh3d::extract_mesh3d(doc, unit).map(Arc::new)`.
   - In `workspace.rs`:
     - Include `"mesh3d": bundle.summary` in `/api/info` JSON when `drawing.mesh3d.is_some()`.
     - Add `ExportKind::MeshStl` (`("stl", "model/stl")`).
2. **`EditOp::AddRevcloud` (49th op) & `script.rs` `REVCLOUD` arm (`edit.rs`, `script.rs`)**:
   - Add `EditOp::AddRevcloud { layer, points, arc_length, bulge, color, tag, text_height }` wired to `crate::revcloud::build_revcloud_lwpolyline` + optional `Text` callout.
   - Add `REVCLOUD` command arm in `src/script.rs`.
3. **HTTP (`src/serve.rs`) & WASM (`crates/cad-wasm/`, `web/wasm-worker.js`) parity**:
   - `GET /api/mesh3d?tab=<id>` & `WasmEngine::mesh3d_bundle(tab)` → returns binary envelope `[u32 LE meta_len][UTF-8 JSON meta][VisCAM STL]` (`application/octet-stream`), `400` if no 3D mesh!
   - `GET /api/lint?tab=<id>&profile=<default|aia|iso13567|ks|compliance>` & `WasmEngine::lint_json(tab, profile)` → recomputes `lint_drawing` with resolved profile and returns `LintReport::info_json()`.
   - `POST /api/export` (existing endpoint in `serve.rs:333`, `wasm-worker.js:183,198`, `web/app.js:2602-2603`) — accept optional `profile` alongside `kind: "lint_xlsx"` (recomputing `lint_drawing` with the selected profile before generating XLSX) and support `kind: "mesh_stl"`!
   - `POST /api/script?tab=<id>` & `WasmEngine::run_script(tab, body)` → runs `script::run_script`, rebuilds `TabCore` only when `EditSummary` is `Some`, returns `{ info, report, edit }`.
   - `POST /api/import-pdf?tab=<id>` & `WasmEngine::import_pdf(tab, name, pdf_bytes, opts_json)` → imports into active editable tab (passing `tab.drawing.unit` so manual unit overrides work, with Undo) or opens a new editable tab (`Unit::Millimeters`) when `tab` is omitted; returns `{ workspace, tab_id, info, summary, edit }`.
   - `POST /api/diff-revclouds?tab=<id>` & `WasmEngine::diff_revclouds(tab, opts_json)`:
     - Requires a Diff tab (`tab.diff.is_some()`).
     - Builds a fresh `EditSession` from the Diff tab's `new` drawing bytes, applies `EditOp::AddRevcloud` for every `DiffCluster` in one atomic batch (yielding `EditSummary` with `can_undo: true`, `dirty: true`), and opens a **new editable tab** `<stem>-revcloud.dxf`:
       - HTTP: registered as an uploaded-style tab (`uploaded = true`, `savable = false`, `disk_sha256 = None` — NEVER copies original `raw_path`/`canonical_path`/`disk_sha256`!).
       - WASM: registered with distinct `storage_key` & `content_key` hashed from the new DXF bytes (no collision with Diff tab keys!).
     - Returns `{ workspace, tab_id, info, edit, count }`.
4. **CLI (`src/main.rs`)**:
   - `cad script <file.scr> [--in <base.dxf|dwg>] --out <out.dxf|dwg> [--unit mm] [--json]`
   - `cad import-pdf <file.pdf> --out <out.dxf|dwg> [--pages 1,2] [--scale 1.0] [--layer-prefix PDF_] [--no-text] [--no-fills] [--json]`
   - `cad lint <file>` — add `--profile <default|aia|iso13567|ks|compliance>` (combinable with `--rules <file.json>` via `LintRules::with_profile_override`)
   - `cad diff <old> <new>` — add `--revcloud-out <out.dxf|dwg>` (refuses overwriting existing output; writes `new` drawing with `REVCLOUD` entities around every change cluster!)
   - `cad mesh3d <file> --out <out.stl> [--json]` (exports VisCAM STL + prints 3D summary)
   - `cad info <file>` — includes `mesh3d` summary when 3D geometry is present.
5. **MCP (`src/mcp.rs`, `AGENTS.md`, `tests/m5_mcp.rs`, `tests/v17_drafting.rs`, `tests/v19_mcp_create.rs`, `tests/v20_wire.rs`)**:
   - `cad_info`: includes `mesh3d` summary when present.
   - `cad_lint`: accepts `profile` (`default|aia|iso13567|ks|compliance`) AND `rules` as either a **file path string** (existing) OR an **inline JSON object**!
   - `cad_edit`: adds `add_revcloud` (**49 ops** total).
   - `cad_export`: extends existing `kind` enum with `"stl"` (exports 3D DWG/DXF to colored STL!).
   - Two write-gated MCP tools (`--mcp-allow-write` on HTTP; enabled on stdio; **11 read + 8 write = 19 stdio / 21 HTTP tools**):
     - `cad_script`: runs `.scr` text (or `script_file` inside `--root`) against optional `in_file` and writes `out_file` (refuses overwrite, bounded by `PathScope`).
     - `cad_import_pdf`: imports `in_file` (`.pdf` inside `--root`) to `out_file` (`.dxf` or `.dwg`, refuses overwrite).
   - Update tool/op count assertions and read-only HTTP refusal tests across `tests/m5_mcp.rs`, `tests/v17_drafting.rs`, `tests/v19_mcp_create.rs`, `tests/v20_wire.rs`, and `AGENTS.md`.

---

### 5.2 `V021-W2-WebUI` (Web Frontend & BYOK Agent)

**Owned files (EXCLUSIVE):**
`web/index.html`, `web/app.js`, `web/styles.css`, `web/i18n.js`, `web/transport.js`, `web/agent-byok.js`, `web/agent-byok.test.mjs`.

*(Zero overlap with `V021-W2-RustWire` — `web/wasm-worker.js` belongs strictly to `V021-W2-RustWire`!)*

**Exact UI/UX wiring:**
1. **3D DWG/DXF `2D | 3D` View Toggle**:
   - Compact `#view-dim-toggle` (`2D` / `3D`) in `#tools` (shown only when `tab.info.mesh3d?.triangle_count > 0`).
   - Store 3D state directly on the 2D drawing tab (`tab.viewMode = "2d" | "3d"`, `tab.model3d = null | { id: tab.id, file: tab.info.file, ...parsedStl, cam3d, ... }`) — **do NOT insert the 2D tab's ID into `tabs3d`** (so tab bars never duplicate and `closeTab` closes the 2D drawing cleanly!).
   - Update `cur3d()`, `agentTab3d()`, and `viewerState()` in `web/app.js` to resolve `tab.model3d` when a 2D drawing tab is in `"3d"` mode (or has a loaded `model3d` matching the requested `file`).
   - **Mode & lifecycle invariants**:
     - **2D shortcut isolation (`web/app.js:1258-1273,1841-1842`)**: Whenever `cur3d()` is active (standalone 3D tab OR 2D drawing tab with `tab.viewMode === "3d"`), disable all 2D CAD keyboard shortcuts (including Delete/Backspace erase) and 2D drafting/edit command dispatch, and cancel any active 2D CAD tool when switching to 3D mode.
     - **GPU cache disposal (`web/viewer3d.js:249-254,632-640`)**: Whenever a drawing tab is edited, undone/redone, reloaded, unit-changed, or closed, call `viewer3d.disposeTab(tab.id)` AND set `tab.model3d = null` so stale GPU buffers keyed by `tab.id` are never reused.
     - **Agent POV / `cad_focus` mode switching (`web/app.js:3488-3495,4790-4797`)**: In `showAgentEvent()`, when a 3D `camera_3d` event targets a 2D drawing tab with `tab.info.mesh3d?.triangle_count > 0`, ensure `tab.model3d` is loaded, switch `tab.viewMode = "3d"`, and mount `#stage3d` before applying the POV camera (so `cur3d() === model` holds even if the user had returned to 2D); conversely, a 2D `cad_focus` switches the tab back to `tab.viewMode = "2d"`.
   - Clicking `3D` fetches `GET /api/mesh3d?tab=<id>` (cached on `tab.model3d` until invalidated above), unpacks `[u32 LE meta_len][UTF-8 JSON meta][STL]` (reusing `web/app.js:5055-5058`), parses via `parseStl(stl, tab.info.file, meta)`, mounts in `#stage3d`, and sets `tab.viewMode = "3d"`. Clicking `2D` sets `tab.viewMode = "2d"` and returns cleanly to the 2D plan canvas.
   - Add `<button role="menuitem" data-kind="mesh_stl" data-i18n="expMeshStl">3D Mesh STL</button>` in `#export-menu` (shown only when `tab.info.mesh3d` is present).
2. **`PDFIMPORT` & `.scr` Script UI**:
   - Accept `.pdf,.scr` in `#pick-file` & drag-and-drop:
     - `.pdf` opens compact `#cad-dlg` `"Import Vector PDF"` (Pages, Scale `1:1 / 1:50 / 1:100 / 1:200 / Custom`, Import Text, Import Solid Fills, Target: New tab / Current drawing) → `POST /api/import-pdf`.
     - `.scr` (or `SCRIPT`/`SCR` command) opens `#cad-dlg` `"Run AutoCAD Script (.scr)"` with `<textarea>` & Run button → `POST /api/script`.
   - Register `PDFIMPORT`, `SCRIPT`/`SCR`, and `REVCLOUD`/`REVC` in command bar & command palette.
3. **`REVCLOUD` & Auto-Diff Revclouds UI**:
   - Add `REVCLOUD` to `#cad-annotate` select (`H DLI DAL DRA DDI DAN REVCLOUD`): 2-click rectangle or multi-point polygon + Enter with live SVG preview (`cloudPath`), dispatching `EditOp::AddRevcloud`.
   - In `#side-compare`: add `<button id="diff-revcloud-btn" class="subtle-btn pane-cta" hidden data-i18n="diffAddRevclouds">Create Revcloud Drawing</button>`, shown when `tab.mode === "diff" && tab.info.clusters?.length > 0` → calls `POST /api/diff-revclouds?tab=<id>`, activates the returned editable tab with Undo enabled (`edit` summary applied), and leaves the original Diff tab untouched!
4. **Compliance Lint Profile Selector UI**:
   - Add compact `<select id="lint-profile">` (`default`, `aia`, `iso13567`, `ks`, `compliance`) in `#side-lint` header → calls `GET /api/lint?tab=<id>&profile=<val>`, refreshes findings/chips/badge, and passes `profile` in the existing **`POST /api/export`** (`kind: "lint_xlsx"`) request and BYOK `cad_lint`!
   - Add EN + KO strings for all 5 new rules (`text-overlap`, `text-height`, `title-block-missing`, `dim-override`, `clearance-min`) and new controls in `web/i18n.js`.
5. **BYOK Agent Updates (`web/agent-byok.js`, `web/agent-byok.test.mjs`)**:
   - Add `profile` enum (`default|aia|iso13567|ks|compliance`) to `cad_lint` tool & execute via `/api/lint?tab=...&profile=...`.
   - Add `add_revcloud` to `cad_edit` tool (**49 ops** total).
   - Add `cad_script` tool (`{ file?, script }`) calling `/api/script`.
   - Update `web/agent-byok.test.mjs` for 14 BYOK tools / 49 ops and `cad_lint` profile pass-through.
6. **`sync-cad-v011.mjs` White-Label Safety**:
   - Preserve ALL 10 replacement anchors in `sync-cad-v011.mjs`: `index.html` (`#byok-drawer`, `.sample-list`, `#agent-btn`), `agent-byok.js` (`BYOK_PROVIDERS`, `ADAPTERS`), `app.js` (title/analytics/BYOK listeners), `styles.css` (`.byok-fields`), `i18n.js` (EN & KO BYOK blocks), `cad-gen.js` (STL header). Zero BiteFoundry brand strings in new UI copy.

---

## 6. Added Guards (`anti-defensive-build` §5)

| Guard | Ordinary-use trigger | User sees |
| --- | --- | --- |
| Active-stack cycle detection on `INSERT`, ACIS coedge loops, and PDF Form XObjects | Malformed/cyclic block, ACIS loop, or Form XObject | Cycle breaks cleanly; all valid sibling/repeated placements still render |
| Input validation on PDF bytes/page numbers and `REVCLOUD` polygon (`>= 3` finite verts, `arc_length > 0`) | User drops encrypted/corrupt PDF or passes invalid page/polygon | Plain actionable error before mutating state |
| `.scr` atomic staging & 1-based line error (no commit on read-only/no-op scripts) | User runs a script with a typo on line 14, or runs `ZOOM E` | Session & undo/redo untouched; `"line 14 (CIRCLE): expected positive radius"` |
| `cad_script` / `cad_import_pdf` / `cad diff --revcloud-out` path-scope & no-overwrite check (§3 user data + security) | Caller points outside `--root` or at an existing file | Action refused before writing; existing files preserved |
| `POST /api/diff-revclouds` opens new `savable=false` editable copy with distinct WASM keys | User clicks `"Create Revcloud Drawing"` in Diff view | Original Diff comparison and original file paths stay intact; new tab has full Undo |

---

## 7. Left Out, and the Result

- **Boolean CSG operations & ACIS B-rep authoring (`EXTRUDE`/`UNION`/`SUBTRACT` writing new `3DSOLID` entities)**: Left out — users inspect/export existing 3D DWG/DXF solids and create new 3D models via existing `cad_create_3d` (STL); editing existing ACIS B-rep topology in-place is not supported.
- **Raster PDF vectorization (OCR / bitmap tracing) & encrypted PDF decryption**: Left out — `PDFIMPORT` imports vector PDF paths, fills, and embedded text; scanned raster-only PDFs report `0` vector entities cleanly without pushing an empty Undo step.
- **Interactive AutoLISP (`.lsp`) runtime**: Left out — `.scr` executes AutoCAD command scripts; Lisp expressions return a plain line-numbered unsupported-command error.
- **Regional legal building-code certification engine (multi-story occupancy/fire-rating rule trees)**: Left out — `cad lint --profile compliance` runs deterministic, geometry-backed checks (`text-overlap`, `text-height`, `title-block-missing`, `dim-override`, rotation-invariant `clearance-min`) with JSON-overridable thresholds and skips ambiguous shapes rather than firing false errors.

---

## 8. Verification & Release Gate

After Wave 2 merges onto `main`:
1. Full `AGENTS.md` verification gate:
   - `cargo fmt --all -- --check`
   - `cargo check --locked --workspace --all-targets` & `--no-default-features`
   - `cargo clippy --locked --workspace --all-targets -- -D warnings`, `--no-default-features`, and `--target wasm32-unknown-unknown`
   - `cargo nextest run --locked --workspace --all-targets`
   - `cargo test --workspace --doc`
   - `cargo deny --workspace check` & `cargo machete --with-metadata`
   - `node --test web/*.test.mjs`
   - `node scripts/sync-version.mjs --check`
   - `node scripts/build-web.mjs`
2. Push `main` and confirm Linux `CI` + `Security Audit` green on GitHub Actions.
3. Sync & deploy both `https://bitefoundry.dev/cad/` and `https://cadlint.pages.dev/` (`UI_BRAND_HITS=0`) and run Aside live browser QA across 3D DWG/DXF `2D|3D` toggle, `PDFIMPORT`, `SCRIPT`, `REVCLOUD` + Diff Revclouds, and Compliance Lint profile selector.

# Plan — BiteFoundry CAD v0.16 (Phase 2A: Core Interactive 2D CAD Editor + Unified AI Editing)

> **Goal:** Turn BiteFoundry CAD from a read/inspect workstation into a working interactive 2D CAD editor — allowing engineers (via dedicated `cad` editing mode, Rust `f64` 8-mode OSNAP, `F8` Ortho, Polar tracking, `@dx,dy`/`@dist<deg` coordinate input, Window/Crossing selection, Grip drag, atomic Undo/Redo) and AI agents (`cad_query` + `cad_edit` in MCP and browser BYOK/Trial) to **draw and modify any existing DWG or DXF** in-memory through `acadrust::CadDocument` and export non-destructively to standard AC1027 DXF.
> **Size:** Core about **1,050 lines** across 2 clean waves (Wave 1: Rust `src/edit.rs` + `src/load.rs` + `web/geom2d.js` ~480 lines; Wave 2: API/WASM/MCP wiring + Interactive Editor UI ~570 lines; stop line `3 × N = 3,150 lines`, tests excluded).
> **Don't:** No overwriting the user's original `.dwg`/`.dxf` file in place (non-destructive DXF export only; DWG writing and `Offset`/`Trim`/`Extend`/`Fillet`/`Chamfer`/`Stretch`/`AddDimLinear`/`Explode` are explicitly deferred to Phase 2B `v0.17`); no removing `DwgReadOptions::without_roundtrip_data()` (`AGENTS.md` boundary preserved); no new JS module files (put `parseCadInput` + `constrainPoint` in existing `web/geom2d.js`, zero `serve.rs`/`build-web.mjs` `COPIES` churn); no `POST /api/new-drawing` endpoint (blank drawings open via existing `cadGen.buildDxf` → `openFiles`); no `f32` CADV OSNAP for editing (8-mode OSNAP runs in Rust `GET /api/snap` over `f64` `Drawing` + `FlatBvh`); no mutating block-internal leaf handles or Paper Space / Diff tabs; no new Cargo crates or npm packages.
> **Done when:** All acceptance criteria in §5 pass: Rust tests verify all 15 `EditOp` variants (`6` draw + `8` modify + `MoveGrip`), atomic batch rollback, `CadDocument::clone` Undo/Redo, fresh handle allocation on `Copy`/`Mirror`, block-root `INSERT` handle promotion, `Dimension` transform refusal, DXF export reload with 0 parse errors, and MCP `cad_edit` write-gating (`--mcp-allow-write` / `cad mcp --read-only`); JS unit tests verify `parseCadInput`, `constrainPoint`, and all 13 `BYOK_TOOLS` Gemini schemas; full `AGENTS.md` verification gates pass; and Aside browser QA runs an end-to-end draw + modify + grip drag + `Ctrl+Z` + AI `cad_query`/`cad_edit` + DXF export flow with `consoleErrors: []`.
> **Objections:** One section per worker report with `file:line` evidence.

---

## 0. Search-First Findings (Verified Against `acadrust =0.6.9` & `BiteFoundry/cad`)

1. **`acadrust 0.6.9` Supplies Native `CadDocument` Mutations & Shallow `Arc` Cloning**:
   - Verified directly in `acadrust-0.6.9`:
     - `CadDocument: Clone` clones entity storage shallowly via `Arc` (`acadrust/src/document.rs:1299, 1359-1366`, O(entities) `Arc` refcount bump), giving **atomic batch rollback and exact `Undo`/`Redo`** without touching `remove_entity`/`add_entity` block-record membership traps (`acadrust/src/document.rs:3921-3937, 3565-3572`)!
     - `Entity::apply_transform(&Transform)` (`entities/modification/{translate,rotate,transform}.rs`) and `CadDocument::mirror_entity(handle, p1, p2)` (`document/mirror.rs:11`, returning `bool` — false on unsupported entity types!).
     - `DxfWriter::new(&doc).write_to_vec()` writes standard DXF cleanly on both native and `wasm32-unknown-unknown` (`acadrust/src/lib.rs:286-287`).
2. **Existing Codebase Seams**:
   - `src/load.rs:59-63`: `translate_document` already uses `&doc` internally (`src/load.rs:106-110`); exporting `translate_document_ref(&CadDocument, PathBuf, Option<Unit>) -> Drawing` avoids re-parsing bytes on edits.
   - `crates/cad-wasm/src/workspace.rs:128`: `MemTab.source_bytes` already retains the raw file bytes; `EditSession` initializes lazily on first edit (zero read-only memory overhead).
   - `web/geom2d.js:86`: `snapToSegments` already lives in `web/geom2d.js`, making it the natural home for `parseCadInput` and `constrainPoint` with zero new files.
   - `src/mcp.rs:149-160, 420, 469-490`: `LiveViewerBridge` never reads drawings, `cad mcp` runs with `bridge: None`, and write tools register via `McpToolDef::write` (`cad serve --mcp-allow-write` / `cad mcp --read-only` per `AGENTS.md`). Therefore MCP `cad_edit` follows `cad_sanitize` (`file` + new `output` `.dxf`), while browser BYOK `cad_edit` edits the open tab's `EditSession`.

---

## 1. Frozen Contracts

### 1.1 Track 2A — Rust Transactional Edit Kernel, 8-Mode `f64` OSNAP & Grips (`src/edit.rs`, `src/load.rs`, `src/lib.rs`)

1. **Loader Borrowing (`src/load.rs`)**:
   - Make existing `read_document_bytes(file_name: &str, bytes: &[u8]) -> Result<CadDocument>` (`src/load.rs:223`) `pub` (keeps `DwgReadOptions::default().without_roundtrip_data()` per `AGENTS.md`!).
   - Export `pub fn translate_document_ref(doc: &CadDocument, source_path: PathBuf, unit_override: Option<Unit>) -> Drawing`.
2. **15 Core `EditOp` Variants (`src/edit.rs`)**:
   ```rust
   fn default_layer() -> String { "0".to_owned() }

   #[derive(Debug, Clone, Serialize, Deserialize)]
   #[serde(tag = "op", rename_all = "snake_case")]
   pub enum EditOp {
       // Draw (6) — always into Model Space; missing layer defaults to "0"
       AddLine { #[serde(default = "default_layer")] layer: String, x1: f64, y1: f64, x2: f64, y2: f64 },
       AddPolyline { #[serde(default = "default_layer")] layer: String, points: Vec<[f64; 2]>, #[serde(default)] closed: bool },
       AddRect { #[serde(default = "default_layer")] layer: String, x: f64, y: f64, w: f64, h: f64 },
       AddCircle { #[serde(default = "default_layer")] layer: String, cx: f64, cy: f64, r: f64 },
       AddArc { #[serde(default = "default_layer")] layer: String, cx: f64, cy: f64, r: f64, start_deg: f64, end_deg: f64 },
       AddText { #[serde(default = "default_layer")] layer: String, x: f64, y: f64, height: f64, #[serde(default)] rotation_deg: f64, text: String },
       // Modify (9) — handles are uppercase hex strings (e.g. "1A3") of top-level Model Space entities
       Move { handles: Vec<String>, dx: f64, dy: f64 },
       Copy { handles: Vec<String>, dx: f64, dy: f64 },
       Rotate { handles: Vec<String>, cx: f64, cy: f64, angle_deg: f64 },
       Scale { handles: Vec<String>, cx: f64, cy: f64, factor: f64 },
       Mirror { handles: Vec<String>, x1: f64, y1: f64, x2: f64, y2: f64, #[serde(default)] keep_source: bool },
       Erase { handles: Vec<String> },
       SetLayer { handles: Vec<String>, layer: String },
       EditText { handle: String, text: String, height: Option<f64> },
       MoveGrip { handle: String, grip_index: usize, x: f64, y: f64 },
   }
   ```
   - **Centralized handle normalization inside `apply_batch`** (protects both browser Window selection AND MCP `cad_edit`!): before running any modify op, resolve every handle in `handles`/`handle`: (a) if it refers to an `AttributeEntity` owned by an `Insert`, promote it to that owning `Insert`'s handle; (b) deduplicate promoted handles preserving order; (c) reject any handle whose owner is not Model Space (preventing block-definition mutation from raw `cad_query` leaf handles!).
   - **Auto-register layer**: if `layer` is non-empty and not in `doc.layers`, add a default `Layer` entry (ACI 7) before adding/moving entities onto it.
   - **Dimension guard**: `Move`, `Copy`, `Rotate`, `Scale`, `Mirror`, `MoveGrip` explicitly refuse `EntityType::Dimension` with an actionable error (`"dimension entities cannot be transformed in v0.16 because their *D display block would become stale"`).
   - **Mirror unsupported guard**: when `doc.mirror_entity(...)` returns `false`, return `Err` (never silently succeed!).
   - **Safe deep-copy for `Copy` & `Mirror { keep_source: true }`**: helper `clone_entity_fresh(doc, entity)` resets `common.handle = Handle::NULL`, clears `xdictionary_handle` and `reactors`, adds the cloned entity via `doc.add_entity` to get `new_handle`, and for `EntityType::Insert` allocates real fresh handles for every `attributes[i]` and `seqend_handle` via `doc.allocate_handle()` (`acadrust/src/document.rs:2387`) with `owner_handle = new_handle` (matching `acadrust/src/document/explode.rs:584-603`, ensuring distinct valid handles in memory AND on DXF write!).
   - **Atomic Batch & Shallow `Arc` Undo/Redo (`EditSession`)**:
     - `apply_batch(&mut self, ops: &[EditOp]) -> Result<EditSummary>`: clones `let mut next = self.doc.clone();` and runs every op on `next`. If ANY op fails, `next` is dropped and `self.doc` is completely untouched. On success, pushes old `self.doc` onto `undo` (constant ring limit `MAX_UNDO = 64`), clears `redo`, sets `self.doc = next`, sets `dirty = true`, and returns `EditSummary { dirty, can_undo, can_redo, created_handles, modified_handles, removed_handles, bbox }`.
     - `undo()` / `redo()` swap `self.doc` with top of `undo`/`redo` stacks in O(1).
     - `export_dxf_bytes(&self) -> Result<Vec<u8>>` calls `DxfWriter::new(&self.doc).write_to_vec()`.
3. **Frozen `Grip` JSON Schema & Index Order (`src/edit.rs`)**:
   ```rust
   #[derive(Debug, Clone, Serialize, Deserialize)]
   pub struct Grip { pub index: usize, pub kind: &'static str, pub x: f64, pub y: f64 }
   ```
   - Exact `grip_index` mapping (shared by `grips_for_entity`, `MoveGrip`, `GET /api/grips`, and `web/app.js`):
     - `Line`: `0: "endpoint"` (start), `1: "endpoint"` (end), `2: "midpoint"` (moves whole line by delta!)
     - `Circle`: `0: "center"` (moves center), `1: "quadrant"` (`+x`, resizes radius), `2: "quadrant"` (`+y`), `3: "quadrant"` (`-x`), `4: "quadrant"` (`-y`)
     - `Arc`: `0: "center"` (moves center), `1: "endpoint"` (updates `start_angle` + `radius`), `2: "endpoint"` (updates `end_angle` + `radius`)
     - `LwPolyline`: `0..vertices.len()` (`"vertex"`, moves vertex `i` in place)
     - `Text` / `MText` / `Insert`: `0: "insert"` (moves insertion point by delta)
4. **Block-Root Selection Promotion & `f64` 8-Mode OSNAP (`src/edit.rs` / `src/workspace.rs`)**:
   - **Selection handle promotion**: both `select_box(drawing, box, crossing, layers)` and `edit_pick_handle(leaf)` promote any leaf inside a block (`!leaf.key.instance_path.is_empty()`) to `leaf.key.instance_path[0].0` (the top-level Model Space `INSERT` handle per `src/spatial.rs:678-684`, `src/model.rs:478-482`), and `pick_entity` (`src/workspace.rs:477-483`) includes `"edit_handle"` (the promoted top-level handle) alongside existing `"handle"`, preventing accidental edits to shared block definitions!
   - **Rust `f64` 8-Mode OSNAP (`snap_point(drawing, world_pt, tol, last_pt, modes, layers) -> Option<SnapHit>`)**:
     - Queries `FlatBvh` within `tol` on exact `f64` Model Space geometry (including real `Circle`/`Arc` centers and 0°/90°/180°/270° quadrants, exact segment-segment intersections `int`, perpendicular foot from `last_pt`, `end`, `mid`, `node` on `Text`/`Insert`, and lowest-priority `nearest`).
     - Returns `{ x, y, kind: "end"|"mid"|"center"|"int"|"perp"|"quad"|"node"|"nearest" }`.

### 1.2 Track 2B — API, WASM, `wasm-worker.js` & MCP Wiring (`src/workspace.rs`, `src/serve.rs`, `src/mcp.rs`, `crates/cad-wasm/`, `web/wasm-worker.js`)

1. **`EditSession` Ownership & Fast Viewport Refresh**:
   - In `src/workspace.rs`: add `pub edit: Option<EditSession>` alongside `drawing` inside a shared mutable tab container (in `src/serve.rs`: `TabEntry` replaces immutable fields behind the existing `RwLock<Workspace>` swap on edit; in `crates/cad-wasm/src/workspace.rs`: `MemTab` owns `edit: Option<EditSession>`).
   - **Fast edit refresh (avoiding full takeoff/lint/sheets recompute per edit)**: on `POST /api/edit`, `undo`, `redo`, rebuild ONLY `drawing = spatial::index_drawing(translate_document_ref(&doc, ...))` and mark cached `/api/info` analytics stale (recomputed lazily when `/api/info` or an export is requested!).
   - **`post_unit` preservation**: when changing unit on an edited tab (`src/serve.rs:1040-1055`, `MemWorkspace::set_tab_unit`), re-translate from `edit.doc` if `edit.is_some()` instead of re-reading from disk!
   - **Model Space & non-Diff guard**: `/api/edit`, `/api/edit/undo`, `/api/edit/redo`, `/api/select-box`, `/api/grips` return HTTP `400` on Diff tabs or when `layout != "Model"`.
2. **Identical HTTP (`src/serve.rs`) & WASM (`crates/cad-wasm/src/lib.rs` + `web/wasm-worker.js`) Routes**:
   - `POST /api/edit?tab=...` (body `{ ops }`) → `EditSummary` JSON
   - `POST /api/edit/undo?tab=...` / `POST /api/edit/redo?tab=...` → `EditSummary` JSON
   - `GET /api/snap?tab=...&x=...&y=...&tol=...&modes=end,mid,...&last_x=...&last_y=...&layers=...` (`modes`: comma-separated subset of `end,mid,center,int,perp,quad,node,nearest`) → `SnapHit | null`
   - `GET /api/select-box?tab=...&min_x=...&min_y=...&max_x=...&max_y=...&crossing=0|1&layers=...` → `{ handles: string[], grips: Record<string, Grip[]> }`
   - `GET /api/grips?tab=...&handle=...` → `{ handle: string, grips: Grip[] }`
   - `GET /api/pick` (existing) adds `"edit_handle": string` (top-level promoted Model Space handle) so click selection directly requests `GET /api/grips?tab=...&handle=<edit_handle>`.
   - `GET /api/query?tab=...&layer=...&kind=...&bbox=min_x,min_y,max_x,max_y&limit=...` (`bbox`: comma-separated 4 floats) → entity summaries with top-level handles (reusing `cad_query` filter logic from `src/mcp.rs` so browser BYOK AI can inspect handles of lines/circles/arcs!)
   - `ExportKind::ModifiedDxf` added to `src/workspace.rs:88-101` (browser & serve pass `&EditSession` or serialize `doc` → `.dxf` attachment).
3. **MCP `cad_edit` (`src/mcp.rs`)**:
   - Registered with `McpToolDef::write` (governed by `cad serve --mcp-allow-write` and `cad mcp --read-only`, matching `AGENTS.md`).
   - Stateless file-based contract (matching `cad_sanitize` at `src/mcp.rs:469-490`): `{ file, output, operations }` — reads `file` within `PathScope`, refuses if `output` already exists or is not `.dxf`, runs `EditSession::apply_batch`, writes `DxfWriter::new(&doc)` atomically to `output`, returns `{ output, created_handles, modified_handles, removed_handles, bbox }`.

### 1.3 Track 2C — Interactive 2D Drafting UI & BYOK `cad_query` / `cad_edit` (`web/geom2d.js`, `web/app.js`, `web/agent-byok.js`, `web/index.html`, `web/styles.css`, `web/i18n.js`)

1. **Pure Helpers in Existing `web/geom2d.js` (+ `web/geom2d.test.mjs`)**:
   - `parseCadInput(raw, lastPoint, cursorDir)` → parses `x,y`, `@dx,dy`, `@dist<deg`, or bare positive `dist` along `cursorDir` (returns `[x, y]` or `null`).
   - `constrainPoint(rawPt, basePt, { ortho, polarStepDeg })` → returns `{ point, guideAngleDeg }` locking to `0°/90°` (`F8`) or polar increments (`15°/30°/45°/90°`).
2. **Conflict-Free Dedicated CAD Edit Mode (`tab.tool === "cad"` in `web/app.js`)**:
   - **Tool isolation**:
     - When `tab.tool !== "cad"` (normal viewer / `measure` / `DEFECT_TOOLS`), ALL existing pan, `Ctrl+Z` markup undo, `Delete` defect delete, `KeyR` view rotate, `KeyG` grid, and `Enter` finish behaviors stay 100% untouched!
     - Entering any Draw/Modify command (`L`, `PL`, `REC`, `C`, `A`, `T`, `M`, `CO`, `RO`, `SC`, `MI`, `E`, or clicking the `Draft` toggle in `.toolstrip`) switches `tab.tool = "cad"` (pan stays available via middle-drag, two-finger touch, or pressing `Esc` back to pan mode):
       - Left-click on empty canvas + drag → blue solid **Window** box (L→R) or green dashed **Crossing** box (R→L) via `GET /api/select-box`.
       - Left-click on entity → selects promoted top-level handle + renders blue Grip squares via `GET /api/grips`; dragging a grip previews live and commits `MoveGrip`.
       - Active draw/modify command queries throttled `GET /api/snap` (when `F3` OSNAP is on), draws AutoCAD snap glyphs + live rubber-band preview on `#overlay`, and commits `POST /api/edit`.
       - `Ctrl+Z` / `Ctrl+Y` (and `U` / `REDO`) invoke `/api/edit/undo` & `/api/edit/redo` while `tab.tool === "cad"`.
       - `Delete` / `E` commits `Erase` on selected handles while `tab.tool === "cad"`.
       - `Esc` cancels active command, then clears selection, then returns to pan/select cleanly.
   - **Command Bar (`#cmd-bar-input`) Priority**:
     - While a CAD command is active, `#cmd-bar-input` shows the live prompt (e.g. `LINE Specify next point:`) and `submitCmdBar` parses `parseCadInput(...)` BEFORE command lookup (never falling through to Command Palette or blurring mid-command!).
     - Single-key viewport shortcuts (`KeyR`, `KeyG`) are already suppressed when an input is focused; in `COMMANDS`, `R` stays View Rotate (`web/app.js:3117`) and entity Rotate uses `RO` exclusively!
   - **Blank Drawing**: Start workbench adds `New blank drawing` button building a minimal 12-line empty AC1027 DXF (`HEADER/$INSUNITS` + `LAYER 0` + empty `ENTITIES` + `EOF`) directly in `web/app.js` → `openFiles` → enters `tab.tool = "cad"` (zero edits to `web/cad-gen.js`!).
   - **Non-Destructive Export & Dirty State**: edited tabs show `•` dirty indicator and enable `Export Modified DXF` in `#export-menu`.
3. **Browser AI `cad_query` & `cad_edit` (`web/agent-byok.js` + `web/app.js`)**:
   - Add `cad_query` and flat `cad_edit` (exact union of all 15 `EditOp` fields, flat Gemini-safe types!) to `BYOK_TOOLS` (updating `web/agent-byok.test.mjs` frozen count 11 → 13 and verifying recursive Gemini schema walker passes!).
   - Add `"cad_edit"` to `AGENT_MUTATE_TOOLS` (`web/app.js:3207`) and clear `tab.generatedSpec = null` when `cad_edit` mutates a generated tab (so a later `cad_create_2d append` fails cleanly instead of discarding `cad_edit` work!).
   - Wire `cad_edit` into v0.13 step cards (`Edit` mineral-tinted badge) + live focus highlight + 2D stroke replay for newly added geometry!

---

## 2. Parallel Execution Ownership (2 Waves, Zero File Overlap per Wave)

- **Wave 1 (Parallel — Disjoint Engines)**:
  - `V016-W1-RustEdit`: `src/lib.rs`, `src/load.rs` (`pub fn read_document_bytes`, `translate_document_ref`), `src/edit.rs` (new: 15 `EditOp`s, `EditSession` shallow-`Arc` Undo/Redo, centralized handle normalization, `clone_entity_fresh`, `Grip`, `f64` 8-mode OSNAP, block-root promotion, `DxfWriter` export, unit tests).
  - `V016-W1-WebGeom`: `web/geom2d.js` (`parseCadInput`, `constrainPoint`), `web/geom2d.test.mjs` (unit tests).
- **Wave 2 (Parallel After Wave 1 — Disjoint Wiring)**:
  - `V016-W2-ApiMcp`: `src/workspace.rs` (`ExportKind::ModifiedDxf`, `EditSession` integration, lazy `/api/info` refresh, `select_box`, `pick` `edit_handle`, `query_entities`), `src/serve.rs` (new `/api/edit*`, `/api/snap`, `/api/select-box`, `/api/grips`, `/api/query`, `post_unit` edit preservation), `src/mcp.rs` (`McpToolDef::write` stateless `cad_edit`), `crates/cad-wasm/src/lib.rs` & `workspace.rs`, `web/wasm-worker.js`, `tests/m5_mcp.rs` (`WRITE_TOOLS` updated 3 → 4), `tests/v16_edit.rs`.
  - `V016-W2-EditorUI`: `web/app.js`, `web/agent-byok.js`, `web/agent-byok.test.mjs`, `web/index.html`, `web/styles.css`, `web/i18n.js`.

---

## 3. Added Guards (Anti-Defensive-Build Audit)

| Guard | What the user does, in ordinary use, that reaches it | User sees |
|---|---|---|
| Non-destructive DXF export only | Saves changes after editing a client's DWG/DXF | Downloads a new `.dxf`; original file is never overwritten |
| `McpToolDef::write` gate on MCP `cad_edit` | Runs `cad serve` (default) or `cad mcp --read-only` | MCP mutation refused unless `--mcp-allow-write` is passed |
| Block-root `INSERT` handle promotion + Model-Space / non-Diff check | Picks an entity inside a block or tries to edit in Paper Space / Diff tab | Edits the whole `INSERT` safely in Model Space, or gets a clear Model-Space-only message |
| `Dimension` transform refusal & `mirror_entity` false check | Selects a dimension and runs `Move`/`Rotate`, or mirrors an unsupported entity | Plain error naming the unsupported entity; batch rolled back atomically |

---

## 4. Left Out (Deferred Cleanly to Phase 2B `v0.17`), and the Result

- **2D Geometric Modification Solvers (`Offset`, `Trim`, `Extend`, `Fillet`, `Chamfer`, `Stretch`)**: deferred to `v0.17` — keeps v0.16 focused on rock-solid draw + transform + grip + AI editing (~1,050 lines vs monolithic 24-op drop).
- **`AddDimLinear`, `Explode`, `CreateLayer` standalone op, and `ModifiedDwg` export**: deferred to `v0.17` — avoids stale `*D` dimension blocks and preserves `AGENTS.md`'s `without_roundtrip_data()` invariant; new layers are created automatically when referenced in `Add*`/`SetLayer`, and all edits export losslessly as standard AC1027 DXF.
- **Associative Hatch regeneration & Dynamic Block parameters**: omitted — existing hatches and blocks remain intact or can be moved/erased as whole units.

---

## 5. Acceptance Criteria & Verification

1. **Rust Unit & Integration Tests**:
   - All 15 `EditOp` variants tested on real `CadDocument` + DXF export reload (0 parse errors, exact resulting coordinates/handles).
   - Atomic batch rollback: a failing second op leaves the first op unapplied.
   - `Copy` & `Mirror { keep_source: true }` on an `Insert` with attributes produce distinct valid handles with zero collisions.
   - `Undo` / `Redo` restores exact entity count and handles; `Dimension` transform returns explicit error; `apply_batch` promotes `ATTRIB` handles to their owning `Insert`, deduplicates handles, and rejects non-Model-Space (block-definition) handles; `select_box` promotes block leaf handles to `INSERT` root; `/api/edit` rejects Paper Space and Diff tabs.
   - `GET /api/snap` verifies all 8 OSNAP modes on exact `f64` lines/circles/arcs/texts.
   - MCP `cad_edit` writes new `.dxf` without overwriting existing files and is gated by `--mcp-allow-write` / `cad mcp --read-only`.
2. **Pure JS Unit Tests (`node --test web/*.test.mjs`)**:
   - `web/geom2d.test.mjs`: `parseCadInput` (`100,200`, `@100,-50`, `@500<45`, bare distance) and `constrainPoint` (Ortho `F8` & Polar tracking).
   - `web/agent-byok.test.mjs`: updated 13-tool contract (`cad_query` + `cad_edit`) passes recursive Gemini schema validation.
3. **Full `AGENTS.md` Verification Gate**:
   - `node scripts/sync-version.mjs --check`
   - `cargo fmt --all -- --check`
   - `cargo check --locked --workspace --all-targets`
   - `cargo clippy --locked --workspace --all-targets -- -D warnings`
   - `cargo clippy --locked -p cad -p cad-wasm --lib --target wasm32-unknown-unknown -- -D warnings`
   - `cargo nextest run --workspace --locked --all-targets`
   - `cargo deny --workspace check && cargo machete`
   - `node --test web/*.test.mjs && node scripts/build-web.mjs`
4. **Live Aside Browser QA (`1440×900` & `390×844`, Light & Dark, `consoleErrors: []`, `overflowPx: 0`)**:
   - Open an existing DXF → toggle `Draft` (`tab.tool = "cad"`), draw `L` with `@1000,0` & `F8` Ortho, draw `C`, drag a blue Grip handle, `Ctrl+Z`/`Ctrl+Y`, run AI `cad_query` + `cad_edit` on an existing entity, and export modified `.dxf` + reload it cleanly!

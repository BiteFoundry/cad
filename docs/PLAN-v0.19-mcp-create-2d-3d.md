# Plan — BiteFoundry CAD v0.19 (MCP `cad_create_2d` & `cad_create_3d`, VisCAM Colored Binary STL & Live Viewer Sync)

> **Goal:** Give external CLI and Desktop AI agents (Claude Code, Codex, Claude Desktop, Cursor, VS Code, Gemini CLI) via `cad mcp` (stdio) and `cad serve --open --mcp-allow-write` (HTTP `/mcp`) the exact same zero-base 2D drafting (`cad_create_2d`) and 3D multi-part construction (`cad_create_3d`) capabilities that Web BYOK already has — saving standard `.dxf`/`.dwg` and **VisCAM colored binary `.stl`** on disk with **zero new Cargo crates or npm packages**, and streaming live 2D/3D updates (exact 24-bit part colors, part names, `append: true` staged reveal, and immediate `cad_focus(camera_3d, capture: true)`) directly into `cad serve`'s browser viewer.
> **Milestone vs Release Version:** Feature plan milestone is **v0.19**; after v0.19 lands on top of `Cargo.toml` `0.10.0` (which already contains v0.15–v0.18), the next published crate/npm release will be **`v0.11.0`** (`@bitefoundry/cad@0.11.0`).
> **Scope & Size:** ~**780 non-test LOC** across Rust + JS (stop line `2,340`), cleanly split into two disjoint worktree workers on post-Stage-3B `main` (`e680749`).
> **Don't:** No new Cargo crates or npm packages; no embedding `cad-gen.js` into `src/serve.rs`; no sidecar or lock files written inside the user's `--root` folder beside `.stl`/`.dxf`; no loading drawings synchronously inside `LiveViewerBridge::on_action()`; no overwriting arbitrary existing files when `append: false` or silently mutating external user drawings via `cad_create_2d(append: true)`; no duplicating DXF/DWG serialization (compose `cad_create_2d` on existing `EditSession` + `EditOp`); no changing `cad_edit`'s existing non-auto-opening behavior; no changing existing `AgentEvent` JSON keys when new fields are unset (`tests/v09_agent_watch.rs:246-264`); no breaking `web/step-worker.test.mjs` `computeMeshMetrics` parity; no dropping `unsafe_code = "forbid"`.
> **Done when:** All acceptance criteria in §5 pass — `cad_create_2d` (`.dxf`/`.dwg`, in-session `append: true`, exact unit & full drawing bbox), `cad_create_3d` (all 8 shape types matching `web/cad-gen.js` + non-adjacent self-intersection check on `extrude`, VisCAM 15-bit RGB binary `.stl`, `append: true`, exact shell-welded metrics), live `cad serve` 2D reload via `POST /api/agent-open` (preserving unsaved edits) and 3D live sync via `GET /api/agent-model` (length-prefixed binary body, seq-ordered `heardAgent` before captures, fresh GPU tab ID + `disposeTab`, camera preservation on append), updated `web/stl.js` & `web/cad-gen.js`, updated MCP docs/counts, full `AGENTS.md` gates, and live Aside QA.
> **Objections:** One section per worker report with `file:line` evidence.

---

## 0. Search-First Findings (Verified Against `HEAD = e680749`)

1. **`src/edit.rs:92-100,235-243,281-288,329-343,400-409`, `src/edit_annot.rs:176-188,249-278,649-664,1023-1045`, `src/model.rs:15-74`**:
   - `CadDocument::with_version(DxfVersion::AC1027)` sets AC1027 (unlike `CadDocument::new()` which defaults to AC1032); unit fields are `doc.header.insertion_units` and `doc.header.measurement`.
   - `EditSession::from_document(doc)` and `EditSession::from_bytes(file_name, &bytes)` are `pub`; `UpsertLayer.color` is `Option<String>` (`Some(format!("aci:{color}"))`), `AddText` uses `rotation_deg`, `export_dwg_bytes()` returns `Result<(Vec<u8>, usize)>`, and `Unit::short_name()` formats `"mm" | "cm" | "m" | "in" | "ft"` (whereas `Unit`'s `Serialize` outputs `"millimeters"` etc.).
   - `ensure_layer()` already auto-creates undeclared layers during `apply_batch`; only layers explicitly declared in `layers` (with ACI color) need `EditOp::UpsertLayer`.
   - `EditSummary.bbox` is grip bounds (omitting arc extrema and text); full 2D `bbox` must come from indexing the resulting `Drawing` (`load_drawing_bytes` → `drawing.world_bbox`).
2. **`src/mcp.rs:94-116,184-196,267-285`, `src/serve.rs:204-215,577-595,704-798,1379-1420`**:
   - `LiveViewerBridge` is strictly non-loading (`AGENTS.md:29`); `POST /api/agent-open` already handles opening drawings on the browser's request, and `api_routes()` already applies Bearer/origin auth.
   - `bitefoundry_runtime::PathScope::check_unlinked` rejects symlinks before canonicalization; `std::fs::OpenOptions::create_new(true)` atomically prevents overwriting existing files; per-path cross-process locking via `<std::env::temp_dir()>/bitefoundry-cad-<sha256(canonical)>.lock` using `File::lock()` serializes concurrent appends across HTTP + stdio without leaving lock files in `--root` and without triggering Windows `ERROR_SHARING_VIOLATION` during `write_atomic_no_follow`.
3. **`web/app.js:1551-1581,1822-1824,3016-3047,3302-3337,4145-4231,4435-4516,4893-4922`, `web/viewer3d.js:249-253,632-660,775`, `web/stl.js:11-215`, `web/cad-gen.js:224-404`**:
   - `applyWorkspace()` + `openTab(sameId)` does NOT re-fetch `/api/info` for an already-open tab; reloading an existing 2D tab must follow `editTab()`'s refresh path while preserving `unsaved`/`unsettled` markup.
   - Viewer state push is `pushAgentState()` (150ms debounced; add an `{ immediate: true }` mode).
   - 3D reveal is `viewer3d.startReveal(fromCount, durationMs, signal)`, and GPU meshes are cached by tab ID (`viewer3d.disposeTab(oldId)` + new tab ID required on replacement).
   - `heardAgent(events)` currently processes all `capture` events BEFORE iterating `events`, which breaks `cad_create_3d` + `cad_focus(capture: true)` in the same poll batch.

---

## 1. Frozen Contracts

### 1.1 Rust 2D & 3D Generation Engine (`src/cad_gen.rs`, `#[cfg(not(target_arch = "wasm32"))]`)

#### 1.1.1 File Creation, Symlink Safety & Append Serialization (Shared by 2D & 3D)
- **Path validation**: resolve parent inside `PathScope`, check `bitefoundry_runtime::check_unlinked(&target, scope.root())` so symlink targets are refused before canonicalization.
- **New create (`append == false`)**: atomically claim destination with `OpenOptions::new().write(true).create_new(true)` (removing the file on write error) so concurrent MCP calls can never overwrite an existing file or clobber each other.
- **Append (`append == true`)**: reject symlink targets via `bitefoundry_runtime::check_unlinked(&target, scope.root())`, acquire an exclusive cross-process OS `File::lock()` on `<std::env::temp_dir()>/bitefoundry-cad-<sha256(canonical_path)>.lock` spanning read → modify → `write_atomic_no_follow` **and** keep the RAII lock guard alive until `LiveViewerBridge::on_action(action)` publishes session metadata and the `AgentEvent`, guaranteeing identical ordering across disk, `model_meta`, and `AgentEvent.seq` (zero lock files inside `--root`; zero Windows rename sharing violation).

#### 1.1.2 `cad_create_2d` (Composed on `EditSession`)
- **Input schema (parity with Web BYOK `cad_create_2d`, plus `.dwg`)**:
  - `file` (required string): `.dxf` or `.dwg` path inside `--root`.
  - `unit` (optional `"mm" | "cm" | "m" | "in" | "ft"`): default `"mm"` for new drawings. On `append: true`, the existing drawing's `insertion_units` (via `Unit::from_insunits`, fallback `Unit::Millimeters`) ALWAYS wins (matching Web BYOK; if the caller passes a different `unit`, reject with `invalid_params` rather than silently rescaling or misinterpreting coordinates!).
  - `append` (optional `bool`, default `false`):
    - **`append == false`**: creates a new `CadDocument::with_version(DxfVersion::AC1027)` with `doc.header.insertion_units = unit_to_insunits(unit)` (a 5-unit helper inside `src/cad_gen.rs`: `mm=4, cm=5, m=6, in=1, ft=2`) and `doc.header.measurement = if matches!(unit, Unit::Inches | Unit::Feet) { 0 } else { 1 }`, records `(canonical_path, sha256_hex(&written))` in `CadMcpHandler`'s session `created_2d: Mutex<HashMap<PathBuf, String>>`.
    - **`append == true`**: permitted ONLY when `created_2d` contains `canonical_path` **and** inside the append lock the `sha256_hex` of the bytes read from disk matches the last hash recorded by `cad_create_2d` (then updates the stored hash to the new written bytes), guaranteeing external user DWGs / binary DXFs and externally edited files are NEVER silently stripped or overwritten. External drawings must be edited via `cad_edit` to a new `output` file (error message states this plainly).
  - `layers` (optional array of `{ name: String, color?: u8 (1..=255, default 7) }`): emit `EditOp::UpsertLayer { name, color: Some(format!("aci:{color}")), .. }` ONLY for layers explicitly listed in `layers` (`ensure_layer()` handles undeclared layers automatically).
  - `entities` (required non-empty array):
    - `line`: `x1, y1, x2, y2`, optional `layer` (default `"A-GEOM"`). Deduplicate identical segments (either direction, `1e-6` rounding key) on the same layer within the batch.
    - `polyline`: `points: [[x, y], ...]` (`>= 2`), optional `closed: bool` (auto-closes & drops duplicate terminal vertex when `len >= 4` and last ≈ first within `1e-9`).
    - `rect`: `x, y, w (>0), h (>0)`.
    - `circle`: `cx, cy, r (>0)`.
    - `arc`: `cx, cy, r (>0), start_deg, end_deg`.
    - `text`: `x, y, text` (non-empty single-line sanitized), optional `height (>0, default 200.0 / to_mm)`, optional `rotation` → `AddText.rotation_deg` (default `0.0`).
    - `dim`: `x1, y1, x2, y2` (distinct), optional `offset` (finite non-zero, default `400.0 / to_mm`), optional `text`, optional `height (>0, default (dist * 0.035).max(12.0 / to_mm))` → `EditOp::AddDimAligned` (`line_pos = mid + (-uy, ux) * offset`, `text_override`, `text_height: Some(height)`).
- **Export & Output**:
  - `.dxf` → `session.export_dxf_bytes()`; `.dwg` → `let (bytes, dwg_diagnostics) = session.export_dwg_bytes()?`.
  - Compute full `bbox` from `load_drawing_bytes(&file_name, &bytes, None)` (`drawing.world_bbox`, capturing arc extrema & text bounds accurately) and return `unit: unit.short_name()`:
    `{ created, appended, file, unit, bytes, entity_count, layer_count, created_handles, bbox, dwg_diagnostics? }`.

#### 1.1.3 `cad_create_3d` (Pure Rust Mesh Builder + VisCAM Colored Binary STL)
- **Input schema (exact parity with `web/cad-gen.js` & `web/cad-gen.test.mjs`)**:
  - `file` (required string): `.stl` path inside `--root`.
  - `unit` (optional `"mm" | "cm" | "m" | "in" | "ft"`): default `"mm"` on new; on `append: true`, inherits existing unit from header/session (rejecting conflicting explicit unit just like 2D).
  - `append` (optional `bool`, default `false`).
  - `parts` (required non-empty array of `{ name?, color? ("#RRGGBB"), type, ... }`):
    1. `box`: `size: [x, y, z]` (`> 0`), optional `center`.
    2. `cylinder`: `radius (> 0)` + either axis mode (`height > 0`, optional `axis: "x"|"y"|"z"` default `"z"`, `center`, `segments` clamped `8..=64` default `32`) OR strut mode (`from: [x,y,z]`, `to: [x,y,z]` distinct, `segments` clamped `8..=64` default `24`; strut ignores `rotate_deg` and `center`, and applies `translate`, matching `web/cad-gen.js:368-378`!).
    3. `tube`: `outer_radius > inner_radius > 0`, `height > 0`, optional `axis`, `center`, `segments` clamped `8..=64` default `32` (closed hollow ring lathe).
    4. `cone`: `bottom_radius >= 0`, optional `top_radius >= 0` (default `0.0`), `bottom_radius + top_radius > 0`, `height > 0`, optional `axis`, `center`, `segments` clamped `8..=64` default `32`.
    5. `sphere`: `radius > 0`, optional `center`, `segments` clamped `8..=48` default `24` (matches BYOK clamping of `64 -> 48` without erroring).
    6. `extrude`: `profile: [[x, y], ...]` (`>= 3` simple polygon — explicitly verify NO non-adjacent edges intersect or touch before ear-clipping so bow-tie polygons like `[[0,0],[4,3],[0,3],[2,0]]` are rejected!), `depth > 0`, optional `z0` (default `0.0`).
    7. `revolve`: `profile: [[r, z], ...]` (`>= 2`, all `r >= 0`, at least one `r > 0`, non-zero enclosed volume; open profile caps at axis, closed loop forms hollow ring), optional `segments` clamped `8..=64` default `32`.
    8. `mesh`: `vertices: [[x, y, z], ...]` (`>= 4`), `faces: [[i, j, k], ...]` (`>= 4`, valid vertex indices).
    - Segment counts round & clamp cleanly to shape bounds (matching `web/cad-gen.js`, no redundant refusal!).
    - Transform order: for non-placed shapes, apply `rotate_deg: [rx, ry, rz]` around X → Y → Z, then `center + translate`; for placed shapes (`cylinder` strut), apply `translate` only.
- **VisCAM / SolidView Colored Binary STL Format**:
  - 80-byte ASCII header: `"BiteFoundry CAD Binary STL; unit=<unit>"` (zero-padded to 80 bytes; NEVER writes Magics `"COLOR="` prefix!).
  - `u32` LE triangle count (checked against `u32::MAX` overflow) + `50` bytes per triangle (`[nx, ny, nz, ax, ay, az, bx, by, bz, cx, cy, cz]` `f32` LE + `u16` LE `attr`).
  - VisCAM 15-bit RGB attribute: `Some([r, g, b])` → `0x8000 | ((u16::from(r >> 3)) << 10) | ((u16::from(g >> 3)) << 5) | u16::from(b >> 3)`; `None` → `0x0000` (e.g. `#475569` = `(71,85,105)` → `r5=8, g5=10, b5=13` → `0xA14D`).
- **Metrics & Session Part Tracking (Solving M8 Honestly!)**:
  - Compute per-part and total `bbox`, `triangles`, `area`, and `volume` in `f64` using the **exact same algorithm as `web/stl.js` `computeMeshMetrics`**: compute a single model-wide `origin` and welding `grid = diag * 1e-6 || 1.0` across ALL parts (existing + newly appended), and evaluate every part against that unified `origin`/`grid` (open mesh → `volume: null`, disjoint shells wound either way → positive sum, nested shell inside odd depth → subtracted cavity!).
  - In `CadMcpHandler`, maintain a per-canonical-path session map `created_3d: Mutex<HashMap<PathBuf, CreatedModelState>>` storing `(content_sha256_prefix, unit, Vec<PartSlice>)` where `PartSlice` holds `{ name, color, triangles }`.
  - On `append: true`:
    - Validate existing file is a valid binary STL (`len >= 84 && 84 + count * 50 == len`), verify every existing triangle's coordinates/normals are finite (`f32::is_finite()`), reject Materialise Magics files (`COLOR=` in the 80-byte ASCII header, case-insensitive) with `invalid_params` rather than mixing VisCAM and Magics encodings, verify `u32` total triangle count does not overflow, parse header unit (defaulting to `"mm"` when no `; unit=...` header is present), and compute `existing_sha256_prefix`.
    - If `created_3d` has a matching `(canonical_path, existing_sha256_prefix)` entry, start from its `Vec<PartSlice>` and append the new parts; otherwise seed existing part slices by VisCAM color runs (or single `"Existing"` slice if uncolored) and append the new parts.
    - Recompute unified full-model metrics across all slices (existing + new) from the combined triangles so `stats` matches `computeMeshMetrics()` 100%, and update `created_3d` with the new `sha256_prefix` and full `Vec<PartSlice>` while still holding the per-path append lock!
  - Output JSON: `{ created, appended, file, unit, bytes, bbox, stats: { parts, triangles, area, volume }, added_parts: [{ name, color, triangles, area, volume, bbox }] }` (`stats.volume` is `null` if any part has `volume == null`; saved `.stl` coordinates use IEEE-754 `f32`).

### 1.2 Live Viewer Sync in `cad serve --open --mcp-allow-write`

- **Single Compact Action Payload (`src/mcp.rs`, `src/serve.rs`)**:
  - `AgentAction` adds ONLY two optional fields (omitted from `AgentEvent` JSON when unset so `tests/v09_agent_watch.rs:246-264` stays 100% unchanged!):
    - `reload_file: bool` (set `true` by `cad_create_2d`; triggers `AgentEvent.reload_file = true`, `skip_serializing_if = "std::ops::Not::not"`).
    - `created_model: Option<CreatedModelUpdate>` (`{ path: PathBuf, rel_file: String, unit: String, appended: bool, sha256_prefix: String, total_triangles: u32, parts: Vec<PartSlice> }`) set by `cad_create_3d` (published while the per-path append lock is still held!).
      - In `Workspace::on_action` (non-blocking, zero file I/O!): stores `(sha256_prefix, unit, parts)` in `WorkspaceState.model_meta` keyed by canonical `path`, and emits `AgentEvent` with `model_file: Some(rel_file)`, `model_update: Some(ModelUpdateKind::Created | ModelUpdateKind::Appended)` (`skip_serializing_if = "Option::is_none"`), `model_triangles: Some(total_triangles)` (`skip_serializing_if = "Option::is_none"`), and `camera_3d: (!appended).then(|| Camera3d { preset: Some("iso".into()), .. })` (so initial create frames Iso, while `append: true` preserves the user's orbit camera!).
- **2D Reload Route (`POST /api/agent-open` in `src/serve.rs`)**:
  - Extend `FolderOpen` with `#[serde(default)] reload: bool`.
  - When `reload == true`: load the fresh `TabEntry` on `blocking(...)` first, THEN acquire `let mut state = ws.write();` and search for an existing tab matching `tab.canonical_path == path && tab.old_path.is_none() && tab.core.edit.is_none()` (re-checking under the write lock and preferring an unedited plain tab over any edited tab for the same path — zero TOCTOU race and zero duplicate tabs on repeated appends!).
    - If found: replace that unedited `TabEntry` in place keeping `tab.id` and `info["tab_id"]`, return `{ tab_id, reloaded: true, workspace }`.
    - If not found (either no tab exists yet, or every open tab for `path` has `core.edit.is_some()`): preserve any edited tab untouched and insert the fresh disk drawing as a new tab (`reloaded: false`).
  - **Reverse race protection in `edit_tab()` (`src/serve.rs:403,1514-1527`)**: capture `let expected = Arc::clone(&original);` before `blocking(move || ...)`, and before replacing `state.tabs[at]` verify `if !Arc::ptr_eq(&state.tabs[at], &expected) { return Err(ApiError::conflict("tab changed during edit")); }` so an in-flight edit never silently clobbers a concurrently reloaded drawing.
- **3D Model Fetch Route (`GET /api/agent-model?file=<rel>` in `src/serve.rs` inside authenticated `api_routes()`)**:
  - Confines `file` via `PathScope::resolve(..., true)`, checks `.stl` extension (rejecting others with `400`/`403`), reads `.stl` bytes on `blocking(...)`, computes `sha256_prefix`, and looks up `WorkspaceState.model_meta`.
  - Only attaches `meta` (`{ unit, parts: [[name, color, triangles], ...] }`) when BOTH `canonical_path` AND `sha256_prefix` match (preventing stale metadata after external overwrite!).
  - Returns a single binary HTTP body (`application/octet-stream`): **`[u32_le meta_json_len][meta_json_utf8_bytes][raw_stl_bytes]`** (`meta_json_len = 0` when no matching metadata). Zero HTTP header size limits (works with 10,000+ Korean part names!) and zero base64 overhead!
- **Browser Live Handling (`web/app.js`)**:
  - **`heardAgent(events)` strict `seq` order**:
    1. Iterate `events` in exact `seq` order (NEVER run captures ahead of model updates!).
    2. For `event.reload_file` (`cad_create_2d`): call `POST /api/agent-open` `{ file: event.file, reload: true }`, set `event.tab_id = tab_id` from the response (so `showAgentView(event)` focuses the disk tab, not a protected edited tab!), call `applyWorkspace(workspace)`; if `reloaded && tabsMap.has(tab_id)`, refresh `/api/info`, layers, selection, underlay cache, and viewport (reusing `editTab()`'s refresh helper while preserving `unsaved` / `unsettled` markup state!); else call `openTab(tab_id)`.
    3. For `event.model_update` (`"created" | "appended"`): fetch `GET /api/agent-model?file=<encodeURIComponent(event.model_file)>` via `api()` (using existing Bearer token path!), unpack `[u32_le metaLen][metaJson][stlBytes]`. Only when `meta` is present (so external replacement never gets wrongly truncated) and `event.model_triangles` is less than the STL's current triangle count (e.g. Stage 1 and Stage 2 arrived in the same poll batch!), copy the prefix `stlBytes.slice(0, 84 + targetTris * 50)`, update the binary STL triangle count header via `new DataView(copy.buffer).setUint32(80, targetTris, true)`, and slice `meta.parts` to the exact prefix summing to `targetTris` so Stage 1 renders Stage 1 and Stage 2 reveals Stage 2's added parts! Parse via `parseStl(slicedStlBytes, displayName, slicedMeta)`.
       - Key the 3D tab by `model.modelKey = event.model_file` (normalized root-relative path; display title = basename). `viewerState()` reports `file: model.modelKey ?? model.file` for every 3D tab! Generated/update events match ONLY by exact `model.modelKey === event.model_file`; basename fallback in `agentTab3d()` applies only when matching a user-uploaded 3D tab by bare filename.
       - Allocate a fresh tab ID and call `viewer3d.disposeTab(old.id)` (never mutating GPU cache under the same ID!).
       - On `"appended"`: preserve prior camera `azimuth`/`elevation` (recomputing fit distance for the expanded bbox) and kick off `viewer3d.startReveal(prevPartCount, ...)` **without awaiting** animation completion so the next `/api/agent-events` long-poll never stalls past the 3s grace window!
       - Call `pushAgentState({ immediate: true })` immediately so `cad_viewer_state` reflects the new tab right away.
    4. For `event.capture`: snap and POST `/api/agent-capture/${event.seq}` right at its exact `seq` slot (so `cad_create_3d` + `cad_focus(capture: true)` in one poll batch always captures the newly installed model!).
  - **Initial `watchAgent()` bootstrap**: on the initial `/api/agent-events` snapshot, if there is a recent `model_update` event whose `model_file` is not yet open in `tabs3d`, fetch and open that latest model once (without capture) so `cad serve --open` launched right after or during `cad_create_3d` still displays it!

### 1.3 VisCAM Colored Binary STL in `web/stl.js` & `web/cad-gen.js`

- **`web/stl.js` `parseStl(bytes, fileName, meta = null)`**:
  - Parses binary STL header (80 bytes):
    - Detects explicit unit `/;\s*unit=(mm|cm|m|in|ft)\b/i` (`unitAssumed: false` when matched, `true` otherwise; `meta?.unit` overrides when provided).
    - Detects Materialise Magics header (`/\bCOLOR=/i.test(header)`) so Magics files are NOT mis-decoded as VisCAM!
  - Part splitting priority:
    1. If `meta?.parts` is supplied and `sum(part.triangles) === triangles`: slice exact named parts with full 24-bit `#RRGGBB` → `[r/255, g/255, b/255]` colors.
    2. Else if binary STL (non-Magics) and any triangle has `(attr & 0x8000) !== 0`: decode VisCAM 15-bit RGB (`(attr & 0x8000) ? [((attr >> 10) & 31) / 31, ((attr >> 5) & 31) / 31, (attr & 31) / 31] : null`, treating any `(attr & 0x8000) === 0` as `null` even if lower bits are set!) and group contiguous identical-`attr` runs into colored parts (`Part 1`, `Part 2`, ...).
    3. Else: single uncolored part (100% backward-compatible with all existing `web/stl.test.mjs` & `web/step-worker.test.mjs` tests!).
- **`web/cad-gen.js` `encodeBinaryStl(rawParts, unit = "mm")`**:
  - Writes `"BiteFoundry CAD Binary STL; unit=" + unit` in the 80-byte header and packs VisCAM 15-bit RGB (`0x8000 | ((Math.round(r * 255) >> 3) << 10) | ((Math.round(g * 255) >> 3) << 5) | (Math.round(b * 255) >> 3)`) into each triangle's 2-byte attribute word when `part.color` is non-null (`0x0000` when `null`).
  - Update `create3dByok()` in `web/app.js:4893-4895` to call `encodeBinaryStl(rawParts, unit)`.
  - Update the two assertions in `web/cad-gen.test.mjs:663,684-707` to assert the new header, VisCAM `0xA14D` attribute on colored `#475569` parts, and `0x0000` on uncolored parts.

---

## 2. Parallel Execution Plan (2 Disjoint Workers on Base `e680749`)

- **Worker 1 (`V019-W1-RustGenMcp`)**:
  - Owns: `src/lib.rs` (`#[cfg(not(target_arch = "wasm32"))] pub mod cad_gen;`), `src/cad_gen.rs` (new), `src/mcp.rs` (register `cad_create_2d`, `cad_create_3d`, `created_2d`/`created_3d` session state, `AgentAction` extensions), `src/serve.rs` (`POST /api/agent-open` `reload: bool` preserving `core.edit`, `WorkspaceState.model_meta`, `GET /api/agent-model` length-prefixed binary body inside `api_routes()`, `AgentEvent` optional fields), `src/main.rs` (help text), `AGENTS.md`, `README.md`, `tests/m5_mcp.rs` (updated tool counts: stdio 17 total / 11 RO, HTTP 19 total / 13 RO), `tests/v09_agent_watch.rs` (verify unchanged keys), `tests/v19_mcp_create.rs` (new).
- **Worker 2 (`V019-W1-WebStlSync`)**:
  - Owns: `web/stl.js`, `web/stl.test.mjs`, `web/cad-gen.js`, `web/cad-gen.test.mjs`, `web/app.js` (`heardAgent` strict `seq` order, `reload_file` refresh preserving unsaved markup, `model_update` binary unpack + fresh tab ID + `disposeTab` + camera preserve + non-blocking `startReveal`, `pushAgentState({ immediate: true })`, initial bootstrap recovery, `create3dByok` `encodeBinaryStl(rawParts, unit)`).
  - Zero file overlap with Worker 1!

---

## 3. Added Guards (Anti-Defensive-Build Audit)

| Guard | What the user does, in ordinary use, that reaches it | User sees |
|---|---|---|
| `check_unlinked` + `create_new(true)` (`O_EXCL`) on `append: false` | Agent names an existing drawing or two calls race on the same path | Plain `invalid_params` error; existing user file is never overwritten |
| Temp-dir per-path `File::lock()` on `append: true` | Two MCP clients append to the same file concurrently | Clean serialized writes with zero lock files in `--root` and zero Windows sharing errors |
| Session `created_2d` ownership gate on `cad_create_2d(append: true)` | Agent tries `cad_create_2d(append: true)` on an existing external DWG/binary DXF | Plain error directing to `cad_edit` with a new `output` path; external originals never lose roundtrip/thumbnail/binary format |
| `tab.core.edit.is_some()` check in `POST /api/agent-open` (`reload: true`) | Agent appends to a 2D drawing while the user has unsaved browser edits in that tab | User's edited tab stays intact; updated disk copy opens in a new tab |
| `PathScope` + `.stl` check + `sha256_prefix` match on `GET /api/agent-model` | Viewer fetches generated STL (or file was replaced externally) | Confined to `--root`; stale metadata is dropped cleanly and falls back to VisCAM colors in the STL bytes |
| Non-adjacent edge self-intersection check in `extrude` + finite/positive/index checks | Agent sends a bow-tie polygon or `r <= 0` | Per-item validation error (`parts[i]: ...`); no broken STL written |

---

## 4. Left Out, and the Result

- **`.glb` / `.3mf` / STEP writing from `cad_create_3d`**: deferred — VisCAM colored binary `.stl` works everywhere with zero new crates, and `cad serve` carries exact 24-bit RGB + part names in memory.
- **Auto-opening `cad_edit` output tabs in `cad serve`**: kept out of v0.19 scope to avoid changing existing `cad_edit` viewer behavior without a separate decision.
- **Magics `COLOR=` STL writing**: omitted — VisCAM encoding is written; incoming Magics headers are detected and not mis-decoded as VisCAM.
- **2D pen-stroke replay over HTTP MCP**: omitted — 2D `cad_create_2d` live-reloads cleanly with mutation highlight & Agent View focus; 3D `append: true` runs live `startReveal`.

---

## 5. Acceptance Criteria & Verification

1. **Rust Tests (`tests/v19_mcp_create.rs`, `tests/m5_mcp.rs`, `tests/v09_agent_watch.rs`)**:
   - `cad_create_2d` creates AC1027 `.dxf` and `.dwg` with `insertion_units` & `measurement`, all 7 entity types (`dim` → real `Dimension::Aligned` + `*D` block), full drawing `bbox`, `unit.short_name()`, 0 `cad_lint` warnings on the acceptance blueprint drawing, in-session `append: true` succeeds (inheriting unit and rejecting conflicting unit), refuses overwrite on `append: false`, refuses `append: true` on external drawings, and is refused when read-only (`--mcp-allow-write` off).
   - `cad_create_3d` builds all 8 shapes (including strut `translate`-only, `cone` default `top_radius = 0`, `sphere` clamped to 48, `extrude` rejecting bow-tie self-intersection `[[0,0],[4,3],[0,3],[2,0]]`), writes VisCAM 15-bit RGB (`#475569` → `0xA14D`, uncolored → `0x0000`) + unit header, computes shell-welded cavity-aware `volume` (`null` on open mesh), appends cleanly (`append: true` accumulating parts & updating `sha256_prefix`), refuses overwrite on `append: false` and non-binary STL on `append: true`.
   - `cad serve` live bridge integration test: `cad_create_2d` emits `reload_file: true` without loading in `on_action`, `POST /api/agent-open { file, reload: true }` reloads unedited tabs in-place and opens a new tab when `core.edit` exists; `cad_create_3d` Stage 1 + Stage 2 (`append: true`) serves valid `[u32 meta_len][meta][stl]` from authenticated `GET /api/agent-model` (including Korean part names, dropping stale metadata on external overwrite, rejecting traversal/non-`.stl`), emits `camera_3d: iso` on create and `None` on append; `tests/v09_agent_watch.rs` exact event keys remain green.
2. **JS Tests (`web/stl.test.mjs`, `web/cad-gen.test.mjs`)**:
   - `encodeBinaryStl(rawParts, unit)` → `parseStl` round-trips VisCAM `0xA14D` color + unit (`unitAssumed: false`), keeps `0x0000` on uncolored parts, ignores Magics `COLOR=` headers and `(attr & 0x8000) === 0` low bits, and `parseStl(bytes, name, meta)` applies exact 24-bit RGB + part names when triangle counts match.
3. **Full `AGENTS.md` Verification Gate + Aside Live QA**:
   - `sync-version`, `fmt`, `check`, native + `wasm32` `clippy -D warnings`, full `nextest` (0 skip), `cargo deny`, `cargo machete`, `node --test web/*.test.mjs`, `node scripts/build-web.mjs`, and live Aside browser QA on `cad serve --open --mcp-allow-write` + `bitefoundry.dev/cad/` + `cadlint.pages.dev/`.

# Plan — BiteFoundry CAD v0.16 + v0.15 Polish (Combined Parallel Execution Plan)

> **Goal:** Execute the Fable-approved Phase 2A interactive 2D CAD editor + AI `cad_query`/`cad_edit` plan ([PLAN-v0.16-phase2-2d-cad-editor.md](PLAN-v0.16-phase2-2d-cad-editor.md)) alongside the three remaining `v0.15` polish items — (2A) auto-opening single-drawing+sidecar drops, (2B) `cad serve` folder scan XREF parity with `cad-wasm`, and (2C) post-deploy live `.ctb`/editing QA + refreshed `v0.15+v0.16` 1080p MP4/720p GIF demo — in two zero-overlap parallel waves with zero extra Cargo crates or npm packages.
> **Size:** Delta on top of `PLAN-v0.16` (~1,050 lines) is about **70 core lines** (`src/batch.rs` ~12, `src/workspace.rs` ~15, `src/serve.rs` ~25, `src/load.rs` ~4, `web/app.js` ~12, `demo-agent.js` ~2); combined stop line `3 × 1,120 = 3,360 lines`, tests excluded.
> **Don't:** No reopening settled `v0.16` core edit/OSNAP/UI contracts in `PLAN-v0.16-phase2-2d-cad-editor.md` (except the explicit overrides in §1 below); no separate worker for the `v0.15` polish; no wrapper duplicates (`translate_document_ref` or `map_named_cad_files_with` — evolve existing functions directly); no stale/lazy `/api/info` cache state (rebuild `TabCore` cleanly via `build_tab_core` on edit); no dropping folder XREFs or `RasterImage`s on edit/undo/redo/unit-change; no breaking `sync-cad-v011.mjs` anchors; no silent 13th-tool truncation in `demo-agent.js` (`MAX_TOOLS` `12 → 14`); no bundling third-party `.shx` files; no overwriting original `.dwg`/`.dxf` files.
> **Done when:** All acceptance criteria in `PLAN-v0.16` §5 plus §5 below pass: `EditSession: Send + Sync` verified, `cad serve` folder `grep`/`attrs` match `cad-wasm` on XREF text/attrs using `--root` `PathScope`, single-CAD+sidecar drop opens the drawing tab directly, edited folder drawings keep XREFs/images + `content_key` + updated layers/underlays after edit & unit change, `cadlint.pages.dev` exposes all 13 tools (`cad_query` + `cad_edit`) with `UI_BRAND_HITS=0`, full `AGENTS.md` gates pass, Aside QA passes live, and refreshed demo media (`dist/cadlint-demo-1080p.mp4` + `dist/cadlint-demo-720p.gif`) is captured.
> **Objections:** One section per worker report with `file:line` evidence.

---

## 0. Post-`v0.15` Integration Deltas Verified Against `HEAD` (`021de47`)

1. **`src/load.rs:81-86, 406` (`v0.15` `ResolveFile` parameter)**:
   - `translate_document` borrows `doc` internally (`src/load.rs:111-165`) and takes `resolve: &mut ResolveFile<'_>`. Making `translate_document` `pub` and changing its first parameter from `CadDocument` to `&CadDocument` (updating its 2 callers at `:47`, `:73`) plus making `read_document_bytes` (`:406`) `pub` avoids cloning `CadDocument` AND prevents creating a resolver-less convenience wrapper that could accidentally drop XREFs on edit!
2. **`src/workspace.rs:782-809` & `src/serve.rs:404-415, 569-608, 893-943` (Reusable Resolvers + Item 2B)**:
   - Disk `PathScope` resolution currently lives inline inside `load_drawing_in_scope` (`src/workspace.rs:782-809`), and uploaded-folder resolution lives inline inside `FolderState::load` (`src/serve.rs:404-415`). Extracting each into a reusable resolver helper lets tab load, folder scan (`local_folder` / `upload_folder` → `load_folder`), and edit refresh share one implementation with zero duplicated `PathScope` code!
   - `local_folder` (`src/serve.rs:893-912`) currently constructs a folder-local scope instead of using the server's `--root` `PathScope` (`:466`, `:1198`). Disk folder scans MUST use `--root` `PathScope` so folder `grep`/`attrs` match tab loading identically.
3. **Post-Edit Refresh & Serialization (`src/serve.rs:351,370-372,1142-1168`, `crates/cad-wasm/src/workspace.rs:220-221`, `web/app.js:204-213,504-520,2228-2236,3977-3994`)**:
   - Web caches `tab.info`, `tab.layers`, and `tab.underlays`; `visibilityParams` sends a `layers=` whitelist once any layer is toggled (`web/app.js:204-213`). Therefore edit/undo/redo MUST refresh `/api/info`, merge new layers into `tab.layers`, clear `tab.underlays`, and serialize per-tab edit requests in web (matching `folderSent` at `web/app.js:2656`).
   - Replacing `TabEntry` / `MemTab` must preserve `v0.15` fields (`folder`, `plot_styles`, `unit`, `canonical_path`, `info["tab_id"]`, and WASM's original `info["content_key"]` hash for IndexedDB markups).
   - Storing `edit: Option<EditSession>` on `TabCore` gives `export()` (`src/serve.rs:1734-1735`) direct access to `edit.doc` for `ExportKind::ModifiedDxf`.
   - Any committed edit (manual OR AI `cad_edit`) sets `tab.generated = false` (overriding `PLAN-v0.16` §1.3.3 `generatedSpec = null`), avoiding both silent overwrite after manual edits and `TypeError` on `old.layers` (`web/app.js:3984`).
4. **Item 2A (`web/app.js:2664-2709, 3034-3044`) & Trial Proxy (`demo-agent.js:5, 64`)**:
   - Dropping 1 CAD file + sidecars (`!asFolder && cad.length === 1`) sends `mode=folder` so sidecars load, then calls `await openFolderFile(next.folder.files[0]); return cur();` to open the drawing tab immediately.
   - `cadlint-preview/functions/api/demo-agent.js:5` caps `MAX_TOOLS = 12`; bumping to `14` prevents silently slicing off the 13th tool (`cad_edit`).

---

## 1. Frozen Contracts (Additive / Overrides to `PLAN-v0.16-phase2-2d-cad-editor.md` §1)

### 1.1 Loader, `EditSession` Ownership & Refresh (`src/load.rs`, `src/edit.rs`, `src/workspace.rs`, `src/serve.rs`, `crates/cad-wasm/`)
- **`src/load.rs`**:
  - `pub fn read_document_bytes(file_name: &str, bytes: &[u8]) -> Result<CadDocument>` (`DwgReadOptions::default().without_roundtrip_data()` preserved).
  - `pub fn translate_document(doc: &CadDocument, source_path: PathBuf, input_unit_override: Option<Unit>, resolve: &mut ResolveFile<'_>) -> Drawing` (replaces owned `doc` signature; update callers at `:47`, `:73`, `:1846`, `:1912`; NO resolver-less `translate_document_ref` wrapper!).
- **`src/edit.rs`**:
  - Derive `Clone` on `EditSession` (`EditSession: Clone + Send + Sync`, verified by compile-time assert in unit tests) and store undo/redo snapshots as `Arc<CadDocument>` so replacing `Arc<TabEntry>` in `cad serve` is O(1) per snapshot instead of cloning up to 64 documents!
- **Reusable resolvers**:
  - Extract `pub fn scope_resolver<'a>(path: &'a Path, scope: &'a PathScope) -> impl FnMut(&str) -> Option<(String, Arc<[u8]>)> + 'a` in `src/workspace.rs` (accepts the opened drawing `path`, canonicalizes host internally so returning the opened name matches `file_key` for Windows `\\?\` cycle detection at `src/load.rs:101,347`; edit refresh passes `&tab.path`).
  - Extract `FolderState::resolver_for(&self, name: &str)` in `src/serve.rs` (shared by uploaded folder scan, `FolderState::load`, and uploaded-folder edit refresh). Standalone uploaded tabs pass `&mut |_| None`.
  - WASM reuses existing `folder_resolver` (`crates/cad-wasm/src/workspace.rs:164-180`).
- **No stale/lazy `/api/info` state (override of `PLAN-v0.16` §1.2.1)**:
  - Put `pub edit: Option<EditSession>` on `TabCore` (`src/workspace.rs`) so `export_tab_bytes` (`ExportKind::ModifiedDxf` added to exhaustive matches at `src/workspace.rs:127-144, 638-684` and `web/app.js:1587-1592, 4406-4410`) accesses `edit.doc` directly!
  - On `POST /api/edit`, `/api/edit/undo`, `/api/edit/redo`, and `set_tab_unit`: re-translate via `translate_document(&edit.doc, original_source_path, unit_override, &mut resolver)` (keeping original `source_path` so XREF cycle detection holds!), run `spatial::index_drawing(&mut drawing)`, rebuild `TabCore` cleanly via `build_tab_core` (attaching the updated `edit` session), and preserve:
    - Native `TabEntry`: `id`, `path`, `canonical_path`, `unit`, `folder`, `plot_styles`, `info["tab_id"]`.
    - WASM `MemTab`: `id`, `storage_key`, `source_bytes`, `unit`, `info["tab_id"]`, and original `info["content_key"]` hash (`crates/cad-wasm/src/workspace.rs:130-141, 220-221`; markup & photos live on `MemWorkspace` keyed by `storage_key`, so replacing `tab.core` keeps them attached).
- **Web post-edit refresh & edit serialization (`web/app.js`)**:
  - Chain per-tab edit/undo/redo requests (`tab.editQueue`, matching `folderSent` at `web/app.js:2656`) so overlapping edits cannot race `cad serve`'s `Arc<TabEntry>` swap.
  - After every successful `/api/edit`, `/api/edit/undo`, `/api/edit/redo`: fetch `/api/info?tab=...`, replace `tab.info`, append any new layer names from `tab.info.layers` into `tab.layers` with `on: true` (preserving existing layer toggle states!), clear `tab.underlays` (evicting erased `RasterImage` bitmaps), set `tab.generated = false` and `tab.generatedBlob = null` (both manual AND AI `cad_edit`!), and redraw viewport + overlay.

### 1.2 Item 2B — `cad serve` Folder Scan XREF Parity (`src/batch.rs`, `src/serve.rs`)
- **`src/batch.rs`**: change `map_named_cad_files` directly to accept a custom loader closure `load: impl Fn(&Path, &str) -> Result<Drawing> + Sync` (updating its 2 callers: `src/batch.rs:69` passes `|path, _| load_drawing(path, input_unit)`, and `src/serve.rs:925` passes the scope/folder loader; CLI `map_cad_files` is unchanged!).
- **`src/serve.rs`**:
  - `local_folder` (`:893-912`) keeps its folder-local scope for file collection (`collect_cad_files_in_scope`) and relative display names, and passes the server's `--root` `PathScope` ONLY to the loader closure (`|path, _| load_drawing_in_scope(path, input_unit, root_scope)`) inside `load_folder`.
  - `upload_folder` (`:569-608`) builds `FolderState` (with `entries`, `sidecars`, `plot_styles`) first and scans via `load_folder` using its single `FolderState::resolver_for(name)` closure (each thread builds its own `FnMut` resolver inside `load`).

### 1.3 Item 2A — Single Drawing + Sidecar Auto-Open (`web/app.js`)
- In `openFiles` (`web/app.js:2664-2709`): keep `const folder = asFolder || cad.length > 2 || sidecars.length > 0;`. When `folder && !asFolder && cad.length === 1`: after `applyWorkspace(next)`, run `await openFolderFile(next.folder.files[0]); return cur();` (so single-drawing+sidecar drops open the drawing tab directly!).

### 1.4 Trial Proxy, Docs & Demo Refresh (`cadlint-preview`, `AGENTS.md`, `README.md`, `dist/`)
- **`cadlint-preview/functions/api/demo-agent.js`**: bump `MAX_TOOLS` `12 → 14`.
- **`sync-cad-v011.mjs` anchor preservation (`V016-W2-EditorUI` invariant)**: do NOT alter anchor blocks at `web/i18n.js:161,560` (`byokOpen..byokNote`), `web/app.js:158,3856,4121,4481`, `web/index.html:277-284,333,382`, `web/styles.css:1318`, or `export const BYOK_PROVIDERS = {\n  openai:` (`web/agent-byok.js:6`); keep identifier names `SYSTEM_PROMPT` and `ADAPTERS.openai` (`web/agent-byok.js:211,316`; their contents may be extended for `cad_query`/`cad_edit`).
- **Coordinator docs update (after Wave 2 merges)**: update `AGENTS.md:29` and `README.md:14,15,66,76` (3 → 4 write tools, 14 → 15 stdio tools).
- **Demo media**: after live deployment & Aside QA, record refreshed `dist/cadlint-demo-1080p.mp4` (`1920×1080`, 30fps, H.264 BT.709 `yuv420p` `+faststart`) and `dist/cadlint-demo-720p.gif` (`1280×720`, 12fps).

---

## 2. Two-Wave Parallel Execution Ownership (Zero File Overlap per Wave)

### Wave 1 (2 Parallel Disjoint Workers — Base `021de47`)
- **`V016-W1-RustEdit`** (`claude-fable-5-2` `high`):
  - Owns: `src/lib.rs`, `src/load.rs` (`pub fn read_document_bytes`, `pub fn translate_document(&CadDocument, ...)`), `src/edit.rs` (new: 15 `EditOp`s, `EditSession: Send + Sync`, shallow-`Arc` Undo/Redo, centralized handle normalization, `clone_entity_fresh`, `Grip`, `f64` 8-mode OSNAP, block-root promotion, `DxfWriter` export, unit tests).
- **`V016-W1-WebGeom`** (`claude-fable-5-2` `high`):
  - Owns: `web/geom2d.js` (`parseCadInput`, `constrainPoint`), `web/geom2d.test.mjs`.

### Wave 2 (2 Parallel Disjoint Workers — Launched After Wave 1 Merges)
- **`V016-W2-ApiMcp`** (`claude-fable-5-2` `high`):
  - Owns: `src/batch.rs` (Item 2B), `src/workspace.rs` (`scope_resolver`, `TabCore.edit`, `ExportKind::ModifiedDxf`, `select_box`, `pick` `edit_handle`, `query_entities`), `src/serve.rs` (v0.16 routes + Item 2B `local_folder`/`upload_folder` XREF parity + `TabEntry` field preservation), `src/mcp.rs` (`McpToolDef::write` stateless `cad_edit`), `crates/cad-wasm/src/lib.rs`, `crates/cad-wasm/src/workspace.rs` (preserving `content_key` + `folder_resolver`), `crates/cad-wasm/tests/contract.rs`, `web/wasm-worker.js`, `tests/m5_mcp.rs` (`WRITE_TOOLS` 3 → 4), `tests/v15_fidelity.rs` (Item 2B serve folder grep XREF test with explicit `--root` + TEXT inside XREF), `tests/v16_edit.rs` (new).
- **`V016-W2-EditorUI`** (`claude-fable-5-2` `high`):
  - Owns: `web/app.js` (`tab.tool = "cad"`, `tab.editQueue`, post-edit `/api/info` + `tab.layers` merge + `tab.underlays` clear + `tab.generated = false`, `EXPORTS` `modified_dxf`, Item 2A single-CAD+sidecar auto-open), `web/agent-byok.js` (`cad_query` + flat `cad_edit`, 13 tools), `web/agent-byok.test.mjs` (`11 → 13` + Gemini schema check), `web/index.html`, `web/styles.css`, `web/i18n.js`.

### Post-Wave-2 Integration, Docs, Deploy & Media (Coordinator)
- Cherry-pick both Wave 2 commits → update `AGENTS.md` & `README.md` tool counts → run full `AGENTS.md` gate (`sync-version`, `fmt`, `check`, `clippy` native + `wasm32`, `nextest`, `deny`, `machete`, `node --test`, `build-web.mjs`).
- Update `cadlint-preview/functions/api/demo-agent.js` (`MAX_TOOLS = 14`), sync via `sync-cad-v011.mjs` (`UI_BRAND_HITS=0`), push `cad` + `bitefoundry-site`, deploy both sites via `wrangler`.
- Live Aside QA + refreshed `dist/cadlint-demo-1080p.mp4` & `dist/cadlint-demo-720p.gif`.

---

## 3. Added Guards (Anti-Defensive-Build Audit)

- All `v0.16` guards remain frozen in `PLAN-v0.16-phase2-2d-cad-editor.md` §3.
- **No new guards added by this delta** (per-tab `editQueue` is request ordering matching `folderSent`, not a refusal/cap).

---

## 4. Left Out, and the Result

- **All `v0.17` deferrals in `PLAN-v0.16` §4** (`Offset`/`Trim`/`Extend`/`Fillet`/`Chamfer`/`Stretch`, `AddDimLinear`, `Explode`, `ModifiedDwg`).
- **XREF parse caching across folder hosts / edits**: omitted — opening a folder re-parses an XREF for each host that references it, and edit/undo/redo re-reads resolved XREF files (`src/load.rs:350`). Acceptable for typical project folders; cache only if measured slow.
- **Old-folder WASM tab XREF retention after opening a second folder**: omitted — `MemTab` holds no folder handle (`crates/cad-wasm/src/workspace.rs:469-475`), so editing an old-folder tab after replacing the workspace folder drops its XREFs (matching existing `set_tab_unit` behavior).
- **Auto-opening 2 CAD files + sidecar as Diff**: omitted — stays in folder mode so host+XREF+image bundles work.
- **Bundling real `.shx` files in repo**: omitted — real `.shx` QA stays user-supplied; binary `.ctb` upload QA uses `PlotStyleTable::to_bytes()`.

---

## 5. Acceptance Criteria & Verification (Additive to `PLAN-v0.16` §5)

1. **`tests/v15_fidelity.rs` (Item 2B)**: `cad serve` with an explicit `--root` opening a disk sub-folder (with a shared XREF sitting outside the sub-folder but inside `--root`, plus `../../outside.dxf` outside `--root`) and an uploaded folder where `host.dxf` XREFs `refs/A.dxf` (both XREFs containing a `TEXT` entity) returns the XREF text under `host.dxf` in `GET /api/grep?scope=folder`, matching `crates/cad-wasm/tests/contract.rs:1098-1102`, while blocking `../../outside.dxf`.
2. **`tests/v16_edit.rs` & `crates/cad-wasm/tests/contract.rs`**:
   - Compile-time `Send + Sync` check on `EditSession`.
   - Editing a folder-loaded drawing with a resolved XREF or `RasterImage` preserves XREF layers, `images`, `tab_id`, and WASM `content_key` after `POST /api/edit`, `undo`, `redo`, and `set_tab_unit`.
   - Creating an entity on a brand-new layer appears in the subsequent `/api/info` `layers` list.
3. **Live Aside Browser QA**:
   - Dropping 1 DXF + 1 generated `.ctb` file auto-opens the drawing tab immediately and makes the `.ctb` selectable in `#plot-style` (Item 2A + Item 2C).
   - Full `v0.16` flow (`Draft` mode, `L` with `@1000,0` & `F8`, `C`, blue Grip drag, `Ctrl+Z`/`Ctrl+Y`, editing onto a new layer while layer filter is active, AI `cad_query` + `cad_edit`, Modified DXF export & reload) passes on `cadlint.pages.dev` with `consoleErrors: []` and `overflowPx: 0`.
4. **Refreshed Demo Media**: `dist/cadlint-demo-1080p.mp4` (`1920×1080`, `yuv420p` BT.709 `+faststart`) and `dist/cadlint-demo-720p.gif` (`1280×720`, 12fps) verified cleanly.

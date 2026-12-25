# Plan — BiteFoundry CAD v0.12 (Zero-Base & Live-Assembled 2D DXF / 3D Models for Browser AI Agent)

> **Goal:** Let the in-browser AI agent (`web/agent-byok.js`, WASM mode) create and incrementally build (`append: true`) real 2D DXF drawings (`cad_create_2d`) and watertight multi-part colored 3D assemblies (`cad_create_3d`) from zero-base (even on an empty Start screen), mount them live into the viewer with synchronized Agent View + amber edit highlights, verify them via `cad_lint`/`cad_takeoff`/`cad_tables`/360° `cad_focus(capture: true)`, and download the generated `.dxf` or `.stl` file — with zero new Rust crates, zero npm packages, and zero changes to `src/serve.rs` or `crates/cad-wasm`.
> **Size:** Core about **420 lines** (`web/cad-gen.js` ~300 lines using a unified manifold lathe helper, `web/agent-byok.js` + `web/app.js` + `web/index.html` + `web/i18n.js` + `scripts/build-web.mjs` ~120 lines; stop line `3 × N = 1,260 lines`, tests excluded).
> **Don't:** No raw LLM-authored DXF group codes or raw ASCII STL text; no new Rust crates or npm dependencies; no `src/serve.rs` or `crates/cad-wasm` edits (`web/cad-gen.js` is WASM-only, dynamically imported alongside `agent-byok.js`); no arbitrary entity/part/triangle count caps (only `segments` clamp); no polymorphic schema types (single type per field for Gemini compatibility); no same-name 3D part merging; no boolean CSG kernel; no overwriting user-uploaded tabs or unsaved markup tabs; no topbar buttons; no crate version bump; no `bitefoundry` strings inside `web/cad-gen.js`, `web/app.js`, or `web/i18n.js`.
> **Done when:** All acceptance criteria in §5 pass: `web/cad-gen.test.mjs` verifies all 7 DXF entity types (including chained `dim` dedup, closing-vertex `polyline` normalization, and `\r\n` sanitization), all 7 parametric 3D primitives (including `cylinder` `from`/`to` and closed-loop vs open-capped `revolve`) via real `computeMeshMetrics` watertightness + analytical volume checks, and `encodeBinaryStl` ↔ `parseStl` round-trip; a generated DXF with chained dimensions loads cleanly in `target/debug/cad.exe` (`info` + `lint` 0 findings); `web/agent-byok.test.mjs` passes including a recursive Gemini-schema keyword validator; `node --test web/*.test.mjs` & `node scripts/build-web.mjs` pass (`dist/web/cad-gen.js` present); and live Aside browser QA builds a multi-stage 2D DXF and multi-stage 3D assembly (`append: true`) from a blank Start screen, orbits 360° with `capture: true`, replaces cleanly without tab flicker, and downloads `.dxf`/`.stl` with `consoleErrors: []`.
> **Objections:** One section per worker report with `file:line` evidence.

---

## 0. Search-First & Verified Codebase Grounding

1. **Decision — Reuse Existing Pipelines + Add One Pure Zero-Dependency JS Generator (`web/cad-gen.js`)**:
   - **2D DXF pipeline (`web/app.js:2478` `openFiles`)**: Existing `openFiles([{ file, path }])` returns the opened tab state (`web/app.js:2512-2515`), clears `showingStart`, fits the view (`web/app.js:2189-2192`), and routes through `WasmTransport` → `cad-wasm` → Rust `load_drawing` (`acadrust`). Empirically verified against `target/debug/cad.exe` (`info`/`lint`/`takeoff`/`grep`/`render`): minimal AC1027 UTF-8 DXF (`HEADER` `$ACADVER AC1027` + `$INSUNITS`, `TABLES` `LAYER`, `ENTITIES`, `EOF`, handles from `1`, no subclass markers needed) loads cleanly with Korean/Unicode `TEXT`, layer colors (`62`), all 5 `$INSUNITS`, and `0` lint findings.
   - **3D Assembly / STL pipeline (`web/stl.js:17` `computeMeshMetrics`, `web/app.js:70` `tabs3d`)**: `computeMeshMetrics(rawParts)` ALREADY accepts multi-part colored meshes `{ name, color, positions, normals: null, indices }` (`Float64Array` positions, `Uint32Array` indices), computes `origin`, `bbox`, per-part `area`/`volume`, and `isWatertight`, and mounts into `tabs3d` + `viewer3d`. Add `computeMeshMetrics` to `web/app.js:8` (`import { computeMeshMetrics, parseStl } from "./stl.js"`).
   - **Zero-base Start screen**: `#empty-state` (`web/styles.css:875`, `z-index: 5`) sits below `#byok-drawer` and `#agent-pip` (`web/styles.css:1219`, `z-index: 6`), so the AI Agent opens cleanly on a blank screen with 0 open tabs.
   - **Export wiring (`web/app.js`)**: 4 exact touchpoints verified: `renderScopes()` (`:2735`), `COMMANDS` `EXPORT` (`:3066`, `:3086`, `:3887`), `export-menu` `beforetoggle` (`:3979-3983`), and `export-menu` `click` (`:3989-3995`).
   - **WASM `agentTabId` fallback (`web/app.js:3200-3209`)**: After replacing a 2D tab, old events in `#agent-log` hold the superseded `tab_id`. Because WASM has no `/api/agent-open` route (`web/wasm-worker.js:136`), check `workspace.tabs.find((t) => t.file === event.file)?.id` before calling `/api/agent-open`.

---

## 1. Frozen Contracts

### 1.1 Pure Geometry Module (`web/cad-gen.js`)

Zero DOM, zero external dependencies, ES module dynamically imported in WASM mode only (added to `scripts/build-web.mjs:26` `COPIES`, NEVER embedded in `src/serve.rs`).

Frozen exports (exact 3 functions):
```js
export function buildDxf(spec);            // -> { file, text, entityCount, layerCount }
export function buildMesh3d(spec);         // -> { file, unit, rawParts }
export function encodeBinaryStl(rawParts); // -> Uint8Array (standard binary STL)
```

#### A. `buildDxf(spec)` Contract
- Input: `{ file, unit = "mm", layers = [], entities }`
  - `file`: non-empty string; internal sanitizer strips path separators/control chars and ensures `.dxf` suffix.
  - `unit`: `"mm" | "cm" | "m" | "in" | "ft"` (`$INSUNITS`: `4 | 5 | 6 | 1 | 2`). Unknown unit throws.
  - `layers`: optional array of `{ name: string, color?: integer }` (`color` is ACI integer `1..255`, default `7`).
  - `entities`: required non-empty array. Omitted `layer` defaults to `"A-GEOM"` (avoids `layer-zero` lint warnings). Every referenced layer not in `layers` is auto-registered with ACI `7`.
  - **DXF framing safety**: replace `\r`/`\n` with spaces in layer names and `TEXT` strings.
  - **7 supported entity types** (validate finite numbers and positive dimensions; throw naming `entities[i]` on bad input; default sizes scale by `1 / unitToMm` where `mm=1, cm=10, m=1000, in=25.4, ft=304.8`):
    1. `line`: `{ type: "line", layer?, x1, y1, x2, y2 }` → `LINE`
    2. `polyline`: `{ type: "polyline", layer?, points: [[x,y], ...], closed? }` (≥ 2 finite pairs). If `points.length >= 4` and last point equals first point within `1e-9`, strip the duplicate last point and set `closed = true` (prevents `cad_lint` `unclosed-polyline` findings without collapsing `[a, b, a]`) → `LWPOLYLINE` (`70 = closed ? 1 : 0`).
    3. `rect`: `{ type: "rect", layer?, x, y, w, h }` (`w > 0, h > 0`) → closed 4-vertex `LWPOLYLINE`
    4. `circle`: `{ type: "circle", layer?, cx, cy, r }` (`r > 0`) → `CIRCLE`
    5. `arc`: `{ type: "arc", layer?, cx, cy, r, start_deg, end_deg }` (`r > 0`, counter-clockwise degrees) → `ARC`
    6. `text`: `{ type: "text", layer?, x, y, text, height?, rotation? }` (non-empty `text`, default `height = 200 / unitToMm`, `rotation = 0`) → `TEXT`
    7. `dim`: `{ type: "dim", layer?, x1, y1, x2, y2, offset?, text?, height? }` (non-zero span; constant default `offset = 400 / unitToMm`, default `height = Math.max(dist * 0.035, 12 / unitToMm)`) → emits 2 extension `LINE`s + 1 dimension `LINE` + 2 diagonal tick `LINE`s + centered `TEXT` (`text ?? String(Math.round(dist * 100) / 100)`).
  - **Line deduplication**: before emitting `LINE` entities, deduplicate identical `(layer, endpointA, endpointB)` pairs (direction-independent, coordinates rounded to `1e-6`) so chained consecutive `dim` calls never trigger `cad_lint` `duplicate-geometry`!
  - **Return fields**: `file` (sanitized `.dxf`), `text` (AC1027 UTF-8 DXF string), `entityCount` (exact count of emitted DXF entities after `dim` expansion and `LINE` dedup), `layerCount` (number of layers written to the `LAYER` table; note the engine's `cad_info` also includes implicit layer `"0"`).

#### B. `buildMesh3d(spec)` & `encodeBinaryStl(rawParts)` Contract
- Input: `{ file, unit = "mm", parts }`
  - `file`: non-empty string; internal sanitizer strips path separators/control chars and ensures `.stl` suffix.
  - `unit`: `"mm" | "cm" | "m" | "in" | "ft"` (default `"mm"`).
  - `parts`: required non-empty array. **1 item in `parts` = 1 `rawPart` (NO same-name merging)** so abutting/overlapping primitives never break `computeMeshMetrics` manifold checks or volume subtraction! Unnamed items get `"Part 1"`, `"Part 2"`, etc.
  - `color`: optional `"#rrggbb"` hex string → `[r/255, g/255, b/255]` (`0..1`), else `null`.
  - **Transform order (frozen)**:
    1. Build primitive in local coordinates (`box`, `cylinder` [axis mode], `tube`, `cone`, `sphere` centered at `[0,0,0]`; `cylinder` [`from`/`to` mode] built directly between `from` and `to`; `extrude` at `[x, y, z0..z0+depth]`; `revolve` around Z; `mesh` at `vertices`).
    2. If `rotate_deg: [rx, ry, rz]` is supplied, apply `Rx(rx)` then `Ry(ry)` then `Rz(rz)` in degrees around `[0,0,0]` (for `cylinder` in `from`/`to` mode, `rotate_deg` and `center` are ignored; `translate` still applies).
    3. Add `center` (for primitives that take `center`) and `translate: [dx, dy, dz]`.
  - **Unified manifold `lathe(profile, segments, axis)` helper** backs `cylinder`, `tube`, `cone`, `sphere`, and `revolve`:
    - If first and last `[r, z]` points are equal within `1e-9`: **closed loop** (e.g. `tube` or hollow ring `revolve`) → zero axis caps.
    - Otherwise: **open profile** → single shared axis vertex where `r === 0` (e.g. `sphere` poles, `cone` apex), flat cap fan where an endpoint has `r > 0`.
    - Signed-volume check automatically flips triangle winding if negative, guaranteeing outward CCW orientation!
  - **8 primitives (7 parametric primitives guaranteed `isWatertight: true` in `computeMeshMetrics`; `mesh` passes caller faces as-is)**:
    1. `box`: `size: [sx, sy, sz]` (`> 0`), optional `center`.
    2. `cylinder`:
       - **Axis mode**: `radius > 0`, `height > 0`, `segments` (clamped `8..64`, default `32`), `axis` (`"x"|"y"|"z"`, default `"z"`), optional `center`.
       - **Point-to-point strut/cable mode**: `from: [x1,y1,z1]`, `to: [x2,y2,z2]` (non-zero length), `radius > 0`, `segments` (`8..64`, default `24`). Orthonormal basis `(u, v, dir)` connects `from` to `to` directly with zero Euler-angle error!
    3. `tube`: `outer_radius > inner_radius > 0`, `height > 0`, `segments` (`8..64`, default `32`), `axis`, optional `center`.
    4. `cone`: `bottom_radius >= 0`, `top_radius >= 0` (default `0`, at least one `> 0`), `height > 0`, `segments` (`8..64`, default `32`), `axis`, optional `center`.
    5. `sphere`: `radius > 0`, `segments` (clamped `8..48`, default `24`, using `latSegments = segments` so 24×24 achieves ~98.4% exact volume), optional `center`.
    6. `extrude`: `profile: [[x,y], ...]` (≥ 3 finite points, strips duplicate closing vertex, enforces CCW via signed area, rejects zero-area/collinear polygon, ear-clipping triangulation + watertight side walls), `depth > 0`, `z0` (default `0`).
    7. `revolve`: `profile: [[r,z], ...]` (≥ 2 points, `r >= 0`, at least one `r > 0`), `segments` (`8..64`, default `32`). Closed loop when first == last point; otherwise caps open ends cleanly.
    8. `mesh`: `vertices: [[x,y,z], ...]` (≥ 4), `faces: [[i,j,k], ...]` (≥ 4 valid 0-based indices).
- `rawParts` matches `web/stl.js:17`: `[{ name, color, positions: Float64Array, normals: null, indices: Uint32Array }]`.
- `encodeBinaryStl(rawParts)`: 80-byte constant `"Binary STL"` header + `u32` LE triangle count + `50` bytes/triangle (`f32` unit normal + 3×`f32` vertices + `u16 0`).

### 1.2 Frozen Gemini-Safe Tool Schemas & Descriptions (`web/agent-byok.js`)

Every property uses a single JSON Schema type (NO `oneOf`, `anyOf`, `const`, `$ref`, `exclusiveMinimum`, or empty objects) so OpenAI, Anthropic, and Gemini all accept the exact same declarations:

- **Frozen `cad_create_2d` description**: `"Create a new 2D DXF drawing from scratch (no open file needed), or set append: true to add layers and entities stage by stage to an existing agent-generated tab. Entity fields by type: line (x1,y1,x2,y2), polyline (points [[x,y],...], closed?), rect (x,y,w,h), circle (cx,cy,r), arc (cx,cy,r,start_deg,end_deg CCW), text (x,y,text,height?,rotation?), dim (x1,y1,x2,y2,offset?,text?,height?). Omitted layer defaults to A-GEOM; default sizes scale with unit."`
- **Frozen `cad_create_3d` description**: `"Create a new watertight multi-part colored 3D model from scratch (no open file needed), or set append: true to add parts stage by stage to an existing agent-generated 3D tab. Part fields by type: box (size [sx,sy,sz], center?), cylinder (axis mode: radius,height,axis?,center?; OR strut/cable mode: from [x,y,z], to [x,y,z], radius — ignores rotate_deg/center), tube (outer_radius,inner_radius,height,axis?,center?), cone (bottom_radius,top_radius?,height,axis?,center?), sphere (radius,center?), extrude (profile [[x,y],...] simple polygon, depth, z0?), revolve (profile [[r,z],...] around Z; repeat first point at end for a closed hollow ring, otherwise open ends cap to axis), mesh (vertices, faces). Transform order: local shape -> rotate_deg [rx,ry,rz] -> +center +translate. Each item is its own part with optional hex color #rrggbb."`

```js
// cad_create_2d parameters:
{
  type: "object",
  required: ["file", "entities"],
  properties: {
    file: { type: "string", description: "Output .dxf file name (e.g. cable-bridge.dxf)" },
    unit: { type: "string", enum: ["mm", "cm", "m", "in", "ft"] },
    append: { type: "boolean", description: "If true, append layers and entities onto the existing agent-generated tab with this file name so the user watches it build stage by stage." },
    layers: {
      type: "array",
      items: {
        type: "object",
        required: ["name"],
        properties: {
          name: { type: "string" },
          color: { type: "integer", minimum: 1, maximum: 255, description: "AutoCAD ACI color: 1=red, 2=yellow, 3=green, 4=cyan, 5=blue, 6=magenta, 7=white, 8=gray, 30=orange" },
        },
      },
    },
    entities: {
      type: "array",
      minItems: 1,
      items: {
        type: "object",
        required: ["type"],
        properties: {
          type: { type: "string", enum: ["line", "polyline", "rect", "circle", "arc", "text", "dim"] },
          layer: { type: "string" },
          x1: { type: "number" }, y1: { type: "number" }, x2: { type: "number" }, y2: { type: "number" },
          points: { type: "array", minItems: 2, items: { type: "array", minItems: 2, maxItems: 2, items: { type: "number" } } },
          closed: { type: "boolean" },
          x: { type: "number" }, y: { type: "number" }, w: { type: "number" }, h: { type: "number" },
          cx: { type: "number" }, cy: { type: "number" }, r: { type: "number" },
          start_deg: { type: "number", description: "Counter-clockwise start angle in degrees" },
          end_deg: { type: "number", description: "Counter-clockwise end angle in degrees" },
          text: { type: "string" },
          height: { type: "number" },
          rotation: { type: "number" },
          offset: { type: "number" },
        },
      },
    },
  },
}

// cad_create_3d parameters:
{
  type: "object",
  required: ["file", "parts"],
  properties: {
    file: { type: "string", description: "Output .stl file name (e.g. cable-bridge.stl)" },
    unit: { type: "string", enum: ["mm", "cm", "m", "in", "ft"] },
    append: { type: "boolean", description: "If true, append new parts onto the existing agent-generated 3D tab with this file name for live multi-stage assembly." },
    parts: {
      type: "array",
      minItems: 1,
      items: {
        type: "object",
        required: ["type"],
        properties: {
          name: { type: "string" },
          color: { type: "string", description: "Hex RGB color like #c84b31, #3b6ea5, #d4a437, #475569" },
          type: { type: "string", enum: ["box", "cylinder", "tube", "cone", "sphere", "extrude", "revolve", "mesh"] },
          size: { type: "array", minItems: 3, maxItems: 3, items: { type: "number" } },
          center: { type: "array", minItems: 3, maxItems: 3, items: { type: "number" } },
          translate: { type: "array", minItems: 3, maxItems: 3, items: { type: "number" } },
          rotate_deg: { type: "array", minItems: 3, maxItems: 3, items: { type: "number" } },
          radius: { type: "number" },
          outer_radius: { type: "number" },
          inner_radius: { type: "number" },
          bottom_radius: { type: "number" },
          top_radius: { type: "number" },
          height: { type: "number" },
          segments: { type: "integer", minimum: 8, maximum: 64 },
          axis: { type: "string", enum: ["x", "y", "z"] },
          from: { type: "array", minItems: 3, maxItems: 3, items: { type: "number" }, description: "For cylinder strut/cable: start point [x,y,z]" },
          to: { type: "array", minItems: 3, maxItems: 3, items: { type: "number" }, description: "For cylinder strut/cable: end point [x,y,z]" },
          profile: { type: "array", minItems: 2, items: { type: "array", minItems: 2, maxItems: 2, items: { type: "number" } }, description: "For extrude: 2D polygon [[x,y],...]; for revolve: radial profile [[r,z],...] (repeat first point at end for closed hollow ring)" },
          depth: { type: "number" },
          z0: { type: "number" },
          vertices: { type: "array", minItems: 4, items: { type: "array", minItems: 3, maxItems: 3, items: { type: "number" } } },
          faces: { type: "array", minItems: 4, items: { type: "array", minItems: 3, maxItems: 3, items: { type: "integer", minimum: 0 } } },
        },
      },
    },
  },
}
```

- `SYSTEM_PROMPT` adds 2 concise bullets:
  - Zero-base creation: call `cad_create_2d` (2D DXF) or `cad_create_3d` (colored multi-part 3D assembly) even when no tabs are open. For intricate designs, build incrementally in 2–4 visible stages using `append: true` (foundation/frame → main structure → cables/details using `cylinder` `from`/`to` where helpful) so the user watches it construct live.
  - Self-check: verify generated 2D with `cad_lint`/`cad_info` and generated 3D with `cad_focus` (`camera_3d`, `capture: true`), refining with the `file` name returned by the tool if needed.

### 1.3 Viewer Lifecycle, Safe Disambiguation, `heardAgent` Events & Export (`web/app.js`, `web/index.html`, `web/i18n.js`, `scripts/build-web.mjs`)

- **Dynamic import**: `cadGen ??= await import("./cad-gen.js")` inside `create2dByok` / `create3dByok` (added to `scripts/build-web.mjs:26` `COPIES`).
- **Safe filename collision & `append: true` handling (fixes B2 & N2)**:
  - Helper `uniqueFileName(file, existingNames)`: if `file` is not in `existingNames`, return `file`; else try `stem-2.ext`, `stem-3.ext`, ... until unused.
  - Validate the incoming delta (`buildDxf` / `buildMesh3d` on the incoming arguments) FIRST so validation error indices (`entities[i]` / `parts[i]`) match the caller's payload and never corrupt `existing.generatedSpec`!
  - **If `append: true`**:
    - Match `existing` by `file` + `generated === true` (if none exists, throw `"no generated tab named <file> to append to"`).
    - Build a **new** immutable merged spec object keeping `existing.generatedSpec.unit` (2D: merge `layers` by name + concatenate `entities`; 3D: concatenate `parts`), then build the merged DXF / 3D model.
    - If `existing` is 2D and `unsaved(existing)` is true (user has unsaved markups on it), open the merged drawing under `uniqueFileName(...)` (`stem-2.dxf`) without deleting `existing` (preserves user data while delivering the full merged drawing); otherwise replace `existing` cleanly.
  - **If `!append`**:
    - Replace `existing` ONLY when `existing.generated === true && !unsaved(existing)` (for 3D tabs, `existing.generated === true`).
    - If `existing` exists and is NOT replaceable, rename via `uniqueFileName(...)` so two open tabs never share a filename.
- **Flicker-free 3D replacement & smooth growing camera (fixes B1)**:
  - Always allocate a **fresh** `newId = "m" + (++modelSeq)` in `tabs3d` (never reuse `oldId`!), store `{ id: newId, kind: "3d", file, format: "stl", unit, ...model, tool: "orbit", edges: true, measurePts: [], selectedPartId: null, generated: true, generatedBlob: blob, generatedSpec: mergedSpec }`.
  - When `append: true` and `oldModel?.cam3d` exists: preserve `azimuth` and `elevation` from `oldModel.cam3d`, set `target: [0, 0, 0]`, and fit `distance` to the updated model via `resolveCamera3d(newModel, { azimuth: oldModel.cam3d.azimuth, elevation: oldModel.cam3d.elevation }, aspect)` so the viewing angle stays smooth while a growing structure automatically pulls back to remain framed!
  - Call `await openTab(newId)` FIRST, then `viewer3d.disposeTab(oldId)` + `tabs3d.delete(oldId)` + `renderTabs()` + `renderScopes()`.
- **2D replacement**:
  - Open new DXF via `openFiles([{ file: dxfFile, path: targetFile }])` → attach `tab.generated = true; tab.generatedBlob = blob; tab.generatedSpec = mergedSpec`. If replacing `oldId !== tab.id`, `DELETE /api/tabs/${encodeURIComponent(oldId)}` and `applyWorkspace(closed.workspace)`. Always use `tab.info.file` in tool output & `heardAgent` event!
- **Live Agent View & Amber Edit Events (`heardAgent`, fixes B2)**:
  - `cad_create_2d` calls `await heardAgent([{ tool: "cad_create_2d", file: tab.info.file, tab_id: tab.id, layout: "Model", bbox: spaceBbox(tab, "Model"), summary: `${tab.info.file} (${entityCount} entities)`, mutated: true }])`.
  - `cad_create_3d` calls `await heardAgent([{ tool: "cad_create_3d", model_file: file, camera_3d: { preset: "iso" }, summary: `${file} (${model.stats.parts} parts, ${model.stats.triangles} tris)`, mutated: true }])`.
- **Compact Tool Return JSON (fixes N6)**:
  - `cad_create_2d` returns `{ created: !replaced, appended: Boolean(append), replaced: Boolean(oldId), file: tab.info.file, unit: tab.info.unit, entity_count: entityCount, layer_count: layerCount, bbox: spaceBbox(tab, "Model") }`.
  - `cad_create_3d` returns `{ created: !replaced, appended: Boolean(append), replaced: Boolean(oldId), file, unit, bbox: model.bbox, stats: model.stats, added_parts: addedSlice.map((p) => ({ id: p.id, name: p.name, triangles: p.triangles, area: p.area, volume: p.volume, bbox: p.bbox })) }` (returning only newly added parts keeps responses well under the 24k char budget across multi-stage appends!).
- **`agentTabId` WASM fallback (fixes N6)**:
  - In `agentTabId(event)` (`web/app.js:3200-3209`), check `workspace.tabs.find((t) => t.file === event.file)?.id` before falling back to `POST /api/agent-open`.
- **Export wiring (exact 4 spots per N4)**:
  1. `web/app.js:2735` (`renderScopes()`): `$("export").disabled = (Boolean(cur3d()) && !cur3d().generatedBlob) || (!cur3d() && !cur() && !folder);`
  2. `web/app.js:3086` and `web/app.js:3887` (`anyData` checks in command palette & command bar): allow `anyData` when `Boolean(cur3d()?.generatedBlob)` in addition to `(!cur3d() && (cur() || workspace.folder))`.
  3. `web/app.js:3979-3983` (`export-menu` `beforetoggle`): handle `action === "download_generated"` explicitly (`item.disabled = !Boolean((cur() ?? cur3d())?.generatedBlob)`).
  4. `web/app.js:3989-3995` (`export-menu` `click`): handle `action === "download_generated"` explicitly (`const d = cur() ?? cur3d(); if (d?.generatedBlob) download(d.generatedBlob, d.kind === "3d" ? d.file : d.info.file);`).
  5. `web/index.html` `#export-menu`: add `<button role="menuitem" class="wasm-only" data-action="download_generated" data-i18n="expDownloadGenerated">Download Generated CAD</button>` + EN/KO `expDownloadGenerated` in `web/i18n.js` (`"Download Generated CAD"` / `"생성된 CAD 다운로드"`).

---

## 2. Parallel Execution Ownership (2 Disjoint Workers — Zero File Overlap!)

- **`V012-W1-Gen`**: `web/cad-gen.js` (new), `web/cad-gen.test.mjs` (new).
- **`V012-W1-Wire`**: `web/agent-byok.js`, `web/agent-byok.test.mjs`, `web/app.js`, `web/index.html`, `web/i18n.js`, `scripts/build-web.mjs`.
- **Coordinator Deploy Sync (outside `BiteFoundry/cad`, after merge & verification)**: sync `dist/web` (including `cad-gen.js`) to `bitefoundry-site/cad/` and `cadlint-preview/public/` (keeping `UI_BRAND_HITS=0` and updating `cadlint.pages.dev` starter chips with gorgeous live multi-stage construction demos: `3D 사장교 실시간 시공`, `3D 터빈 어셈블리`, `2D 정밀 도면`).

---

## 3. Added Guards (Anti-Defensive-Build Audit)

| Guard | What the user does, in ordinary use, that reaches it | User sees |
|---|---|---|
| Strip `\r`/`\n` in DXF `TEXT` and layer names | Agent emits multiline note in a DXF `text` entity | Single-line text renders cleanly instead of corrupting DXF group codes |
| Default omitted 2D layer to `"A-GEOM"`, auto-register layers, dedup identical `LINE`s, close repeated-endpoint `polyline` | Agent creates chained `dim` or omits layer table entries | Clean DXF with `0` spurious `cad_lint` warnings |
| Clamp `segments` (`8..64`, sphere `8..48`) + finite/positive dimension validation | Agent passes `segments: 500`, `radius: 0`, or zero-area `extrude` | Browser stays responsive; actionable error names exact index so agent fixes it next turn |
| Replace only `generated === true && !unsaved`; disambiguate colliding filename (`stem-2.ext`) | Agent picks a filename matching a user-uploaded drawing or a drawing with unsaved markups | User data stays untouched and tools always resolve the unambiguous new tab name |
| `append: true` requires an existing `generated === true` tab and merges immutably | Agent calls `append: true` with a misspelled filename or bad delta part | Plain actionable error naming the missing tab or invalid delta index; existing tab stays intact |

---

## 4. Left Out, and the Result

- **Desktop AutoCAD compatibility for minimal AC1027 DXF**: not verified in AutoCAD (minimal `HEADER + TABLES/LAYER + ENTITIES + EOF` is verified against this viewer's `acadrust` loader only).
- **Boolean CSG & interior holes in `extrude` (`subtract` / `holes`)**: omitted — `extrude` supports simple polygons without interior holes; axial bores use `tube` or closed-loop `revolve`, and complex assemblies combine multiple parts.
- **Per-part names and colors inside downloaded `.stl`**: omitted — standard binary `.stl` carries triangle geometry only (multi-part colors and names remain live inside the viewer).
- **Native DXF `DIMENSION` / `HATCH` / `SPLINE` entities and `cad serve` MCP `cad_create_*` tools**: omitted — `dim` draws universal `LINE`+`TEXT` drafting graphics, and local MCP agents already write files directly into `--root`.

---

## 5. Acceptance Criteria & Verification

1. **Pure JS Unit Tests (`web/cad-gen.test.mjs` + `web/agent-byok.test.mjs`, via `node --test web/*.test.mjs`)**:
   - `buildDxf`: all 7 entity types, all 5 `$INSUNITS`, ACI colors, auto-registered layers, default `"A-GEOM"`, `\r\n` sanitization, repeated-endpoint `polyline` normalization, chained `dim` `LINE` dedup, invalid-input errors.
   - `buildMesh3d`: all 7 parametric primitives (`box`, `cylinder` axis mode AND `from`/`to` strut mode, `tube`, `cone` pointed & frustum, `sphere`, `extrude` concave & CW-wound, `revolve` open-capped & closed-loop) + `mesh`, `rotate_deg` + `translate`, `#rrggbb` colors, asserting `computeMeshMetrics(rawParts).stats.isWatertight === true` and analytical volume within 2% (`1e-6` for `box`/`extrude`) for all 7 parametric primitives.
   - `encodeBinaryStl`: round-trips through `parseStl` (`web/stl.js`) asserting identical triangle count, `isWatertight: true`, and approximate f32 volume/bbox match (`1e-3` relative tolerance).
   - `web/agent-byok.test.mjs`: updated 11-tool contract + recursive Gemini schema walker verifying ONLY Gemini-supported schema keywords appear at schema-object nodes (skipping property-name keys inside `properties` maps) in `functionDeclarations`.
2. **Real Rust Engine DXF Compatibility Verification**:
   - Feed a `buildDxf`-generated multi-layer drawing (with Korean text, `rect`, `circle`, `arc`, `polyline`, and **chained consecutive `dim`**) directly into `target/debug/cad.exe info` and `cad.exe lint` — assert exit code 0, expected entity/layer counts, and **0 lint findings**.
3. **Full Verification Gate**:
   - `node --test web/*.test.mjs`, `node scripts/build-web.mjs` (`dist/web/cad-gen.js` present), `cargo fmt --all -- --check`, `cargo check --workspace --locked --all-targets`, `cargo clippy --workspace --locked --all-targets -- -D warnings`, `cargo nextest run --workspace --locked --test v09_agent_watch --test m3_serve --test m5_mcp`.
4. **Live Aside Browser QA (`1280×800`, `consoleErrors: []`, `overflowPx: 0`, `sideTabs === 7`)**:
   - Starting from a **completely empty Start screen** (0 open tabs):
     - Multi-stage `cad_create_2d` (Stage 1 create → Stage 2 `append: true` adding dimensions/details) → opens DXF cleanly with amber `Edited · cad_create_2d` indicator + toast, runs `cad_lint` with 0 warnings, replaces without duplicate tabs, downloads valid `.dxf` via `Export → Download Generated CAD`.
     - Multi-stage `cad_create_3d` (Stage 1 base/towers → Stage 2 `append: true` adding `cylinder(from, to)` cables/details) → mounts colored multi-part 3D assembly without blank-stage flicker, shows amber `Edited · cad_create_3d` indicator + `#agent-pip`, captures real `1024×640` PNG via `cad_focus(camera_3d, capture: true)`, downloads valid `.stl` via `Export → Download Generated CAD`.

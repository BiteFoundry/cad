# Plan — BiteFoundry CAD v0.11 (360° Agent View, Live 3D Camera Capture & Web BYOK Agent)

> **Goal:** Ship all three unimplemented agent pillars together — **(Track A)** independent 360° **Agent View** (`PiP` / `POV` / `Off`) + MCP 2D rotation & 3D WebGL2 orbit control with live PNG vision capture, **(Track B)** 1-click `npx @bitefoundry/cad` local agent connect in public WASM builds (keeping white-labeled `cadlint.pages.dev` `BRAND_HITS=0`), and **(Track C)** a client-side **BYOK AI Agent** (`web/agent-byok.js`, OpenAI / Anthropic / Gemini) driving the exact same 360° Agent View directly in the browser — with zero new Rust crates or npm dependencies.
> **Size:**
> - **Track A + B (360° Agent View, Live MCP 3D Capture Bridge & Public WASM `npx` Connect):** core about **540 lines** (`Rust + cad-wasm ~230`, `Web ~310`; stop line `3 × N = 1,620 lines`, tests excluded).
> - **Track C (Client-Side BYOK AI Agent, 3 official HTTPS providers):** core about **380 lines** (`web/agent-byok.js ~290`, `web/app.js` + `web/index.html` + `web/styles.css` + `web/i18n.js` ~90; stop line `3 × N = 1,140 lines`, tests excluded).
> - **Combined core budget:** ~**920 lines** (stop line `2,760 lines`, tests excluded).
> **Don't:** No second WebGL2 context (share the existing single WebGL2 context in `web/viewer3d.js` and blit to a 2D `<canvas id="agent-pip-canvas">`); no new Rust crates or npm packages; no topbar `#side-tabs` button; no 2D `capture: true` (2D already has headless `cad_render_png`); no Ollama/loopback BYOK provider (default CORS 403s on HTTPS origins without `OLLAMA_ORIGINS` and Safari blocks HTTPS→loopback); no `localStorage` API-key persistence (`sessionStorage` only — same-origin marketing pages allow `'unsafe-inline'`); no triple mode controls or `Sync` button; no `cad-brand` meta tag or `bitefoundry` strings inside `web/app.js`/`web/i18n.js`; no scraping/proxying of third-party web AI subscriptions; no bumping crate version (`0.10.0` stays until release cut).
> **Done when:** All acceptance criteria in Section 5 hold: `cad_viewer_state` reports `connected: bool` and open 2D/3D tabs; `cad_focus` accepts 2D clockwise `rotation` (0–360°) and 3D `camera_3d` + `capture: true` returning real `1024×640` PNG image blocks from the connected browser (even while the user views a 2D tab, failing in 0ms if no viewer is connected); `#agent-pip` shows the agent's independent 2D rotated viewport (without aborting the user's main viewport) or 3D 360° orbit smoothly; `POV` rides along and auto-releases on user drag; `web/agent-byok.js` (dynamic-imported in WASM mode only) passes mocked-fetch tests for OpenAI/Anthropic/Gemini + live `--serve` CSP/round-trip QA; all `AGENTS.md` verification commands (`fmt`, `check`, `clippy`, `wasm32`, `nextest`, `doc`, `machete`, `deny`, `sync-version --check`), JS tests, and live Aside QA pass.
> **Objections:** One section per worker report with `file:line` evidence.

---

## 0. Search-First & Verified Codebase Grounding

1. **Decision — Compose & Extend Existing Primitives (Zero New Crates / Zero npm Deps)**:
   - **`web/viewer3d.js`** (563 lines) owns a pure WebGL2 3D engine with `tab.cam3d = { target, distance, azimuth, elevation }`, `PRESETS = { iso, top, front, right }`, and per-tab GPU buffers (`gpu: Map`). Factoring `camera(tab3d, cam3d, aspect)` and `paint(tab3d, cam, w, h)` out of `draw()` lets `renderSnapshot` render any 3D tab's agent camera at an explicit `(w, h)` even while `stage3d.hidden` (`clientWidth === 0`), blit via `dstCtx.drawImage(canvas, 0, canvas.height - h, w, h, 0, 0, w, h)`, and restore the active user tab synchronously with `draw()` (never rAF `redraw()`).
   - **`web/app.js`** renders 2D rotation via CSS transform (`:343`) around upright `drawCadv` (`web/cadv.js:166,172` resets `ctx.setTransform` per text). Parameterizing `app.js`'s `draw(cadv, view, dpr, target, diffFilter)` onto an upright offscreen canvas and rotate-blitting into `#agent-pip-canvas` rotates both lines AND text cleanly without touching `web/cadv.js`.
   - **`web/transport.js`** (`WasmTransport`) currently uses a single `#pendingViewport` slot — keying it by `options.slot ?? "main"` lets `#agent-pip` fetch `slot: "agent-pip"` without aborting the user's main canvas viewport.
   - **`src/mcp.rs:122-148`** (`call_tool_response`) is already `async` (`BoxFuture`); **`src/serve.rs:284-286`** already exposes `/api/agent-events`, `/api/agent-info`, `/api/agent-open` behind `bitefoundry_serve::harden_router`, and **`Workspace`** lives at `src/serve.rs:293` with **`FeedState`** at `src/serve.rs:564-569`.
   - **`web/app.js:2519-2522`**: `cad serve` (`http` mode) opens STL 3D files (not STEP/IGES, which require the WASM web viewer's OCCT worker). Track A MCP 3D QA uses a new synthetic STL fixture created by `W1-Rust` (`fixtures/local/demo-bracket.stl`); STEP/IGES 3D inspection runs in WASM + Track C BYOK.
2. **CSP Grounding Verified Across All 3 Hosts**:
   - `src/serve.rs:71` (`PAGE_CSP`): stays strictly `default-src 'self'; img-src 'self' blob: data:; frame-ancestors 'none'` (Track C BYOK is WASM-only; `cad serve` users connect local MCP clients).
   - `scripts/build-web.mjs:16-18` (`CAD_CSP` for `--serve` local preview), `bitefoundry-site/src/worker.js:210-211` (`/cad/*`), and `cadlint-preview/public/_headers:7`: widen `connect-src` ONLY to the 3 official HTTPS CORS LLM APIs:
     `connect-src 'self' https://api.openai.com https://api.anthropic.com https://generativelanguage.googleapis.com`
     (zero `*`, zero trackers, zero loopback mixed-content, zero outbound bytes unless the user enters a key and clicks Send).

---

## 1. Frozen Contracts

### 1.1 Track A — 360° Agent View & Live 3D Camera Capture Bridge

#### A. Rust Live Bridge, `FeedState`, & MCP Schema (`src/mcp.rs`, `src/serve.rs`, `src/workspace.rs`)
- **`Camera3d` (`src/mcp.rs`)**:
  ```rust
  #[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
  #[serde(deny_unknown_fields)]
  pub struct Camera3d {
      #[serde(default, skip_serializing_if = "Option::is_none")]
      pub preset: Option<String>,       // "iso" | "top" | "bottom" | "front" | "back" | "left" | "right"
      #[serde(default, skip_serializing_if = "Option::is_none")]
      pub azimuth: Option<f64>,         // degrees, normalized [0, 360)
      #[serde(default, skip_serializing_if = "Option::is_none")]
      pub elevation: Option<f64>,       // degrees, validated [-90, 90]
      #[serde(default, skip_serializing_if = "Option::is_none")]
      pub distance_factor: Option<f64>, // multiplier vs fit distance, validated [0.05, 20.0]
      #[serde(default, skip_serializing_if = "Option::is_none")]
      pub target: Option<[f64; 3]>,     // file coordinates [x, y, z], all finite
      #[serde(default, skip_serializing_if = "Option::is_none")]
      pub edges: Option<bool>,
      #[serde(default, skip_serializing_if = "Option::is_none")]
      pub part_id: Option<String>,
  }
  ```
- **Extended `AgentAction` / `AgentEvent`** (all new fields `skip_serializing_if = "Option::is_none"` or `is_false` so v0.9 JSON stays backward-compatible):
  - `rotation: Option<f64>`: 2D clockwise rotation in degrees `[0, 360)` (matches `cam.rot` clockwise radians in `web/geom2d.js:3-4`).
  - `camera_3d: Option<Camera3d>`.
  - `model_file: Option<String>`: filename of an open client-side 3D tab when `camera_3d` targets a 3D model.
  - `capture: bool`: `true` ONLY for `cad_focus` with `camera_3d` and `capture: true`.
- **Single-Mutex `FeedState` (`src/serve.rs:564-569`)**:
  - Hold `last_seq`, `closed`, `events`, `in_flight: usize`, `last_poll: Option<Instant>`, and `pending_captures: HashMap<u64, oneshot::Sender<Vec<u8>>>` inside **one `Mutex<FeedState>`** (zero lock-ordering hazards).
  - `wait_since`: increment `in_flight` and refresh `last_poll = Some(Instant::now())` on entry; RAII drop guard decrements `in_flight` and refreshes `last_poll = Some(Instant::now())` on exit.
  - `is_connected(&self) -> bool`: `in_flight > 0 || last_poll.is_some_and(|t| t.elapsed() < Duration::from_secs(3))` (eliminates false `no_viewer` gaps between 25s long-polls while the browser awaits `heardAgent`!).
  - `close(&self)`: sets `closed = true`, drains `pending_captures` (dropping senders so awaiting `cad_focus` unblocks immediately on `Ctrl+C`), calls `notify_waiters()`.
- **Async `LiveViewerBridge` (`src/mcp.rs`, `src/serve.rs`)**:
  - Replace bare `AgentObserver` closure in `CadMcpHandler::with_observer` (or add `LiveViewerBridge` trait implemented by `Arc<Workspace>`):
    - `on_action(&self, action: AgentAction)`: pushes non-capture event (called after `spawn_blocking` completes).
    - `viewer_state(&self) -> Value`: returns `{ "connected": bool, "active_tab": Option<String>, "tabs": [...] }` from `Workspace.viewer_state` + `agent_feed.is_connected()`.
    - `capture_3d(&self, action: AgentAction) -> BoxFuture<'_, McpResult<Vec<u8>>>`:
      1. Inside the single `FeedState` lock: if `!state.is_connected()` return `Err(McpError::coded("no_viewer", "no browser viewer is currently connected to cad serve"))`; assign `seq`, push `AgentEvent` (`capture: true`), insert `(seq, tx)` into `pending_captures`, `notify_waiters()`.
      2. Await `tokio::time::timeout(Duration::from_secs(10), rx)` in the async segment of `call_tool_response` (outside `spawn_blocking`!). On timeout or dropped channel, remove `seq` from `pending_captures` and return `McpError::coded("capture_timeout", "browser viewer did not return a 3D frame within 10s (confirm a 3D tab is open)")`.
- **Live-only MCP tools (`tool_defs(true)` — `cad serve` only; stdio `cad mcp` stays 11 read + 3 write!)**:
  1. **`cad_viewer_state`** (`McpToolDef::read_only`): takes no required args; returns `bridge.viewer_state()`.
  2. **`cad_focus`** (`McpToolDef::read_only`, extended):
     - Schema properties: `file?`, `layout?`, `bbox?`, `rotation?`, `camera_3d?`, `capture?`, `note?`.
     - **2D path** (`camera_3d` absent): `file` required (confined via `PathScope`), optional `layout`, `bbox` (validated non-empty), `rotation` (finite, normalized `rem_euclid(360.0)`), `note`. Reject `capture: true` without `camera_3d` with `invalid_params` (`"capture is supported with camera_3d only; use cad_render_png for 2D"`). **Preserves exact v0.9 JSON output `{ "focused": true, "file": name, "note": note }`** (plus `"rotation"` ONLY when supplied) so `tests/v09_agent_watch.rs:201-204` stays 100% green!
     - **3D path** (`camera_3d` present): reject if any of `layout`/`bbox`/`rotation` is also set (`invalid_params`). `file` optional (filename of an open 3D tab; browser fallback order when omitted: active tab if 3D → most recently opened 3D tab `[...tabs3d.values()].at(-1)`). Validate `Camera3d` (`preset` in the 7 allowed names, finite numbers, `elevation` in `-90.0..=90.0`, `distance_factor` in `0.05..=20.0`). When `capture == true`, await `bridge.capture_3d(action)` and return `ToolCallResponse::from(json_structured(&out)?).with_image("image/png", STANDARD.encode(png))`.
- **New HTTP routes on `api_routes()` (`src/serve.rs`, all behind `harden_router` Bearer auth; added to `tests/m3_serve.rs` 401/403 route lists!)**:
  - `POST /api/agent-state` (axum default 2 MiB limit): accepts `{ active_tab: Option<String>, tabs: [{ id, file, kind: "2d"|"3d", format?, unit?, layout?, bbox?, parts?: [{ id, name, visible, bbox }] }] }`, stores in `Workspace.viewer_state`.
  - `POST /api/agent-capture/{seq}` (4 MiB body limit): requires `Content-Type: image/png` and PNG magic bytes `\x89PNG\r\n\x1a\n`; resolves `pending_captures.remove(&seq)` (returns `204` on match, `404` on unknown/expired `seq`). Multi-window rule: a browser window that does NOT have the requested 3D tab open simply ignores the capture request without posting, so another open window holding that tab can answer cleanly!
  - `GET /api/table?tab=<id>&table=<i>&offset=<n>&limit=<m>`: calls shared `workspace::table_page_json` (returns exact `src/mcp.rs:976-980` shape: `{ index, layout, source, handle?, bbox, rows, cols, offset, has_more, merges, grid }`, 24k char budget, `400`/`404` on invalid index/tab).

#### B. Web 360° Agent View UI (`web/viewer3d.js`, `web/transport.js`, `web/app.js`, `web/index.html`, `web/styles.css`, `web/i18n.js`)
- **`web/viewer3d.js`** (with unit tests for exported pure `resolveCamera3d` & `shortestAzimuthDelta` in new **`web/viewer3d.test.mjs`**!):
  - Extend `PRESETS` to 7 views: `iso [-45, 35.264]`, `top [-90, 90]`, `bottom [-90, -90]`, `front [-90, 0]`, `back [90, 0]`, `right [0, 0]`, `left [180, 0]`.
  - Export pure `shortestAzimuthDelta(fromDeg, toDeg)` (`((to - from + 540) % 360 + 360) % 360 - 180`) and `resolveCamera3d(tab3d, spec, aspect)` (handles preset + overrides + `distance_factor` + file→model `origin` offset for `target`, clamps `elevation` `[-90, 90]`).
  - Refactor internal `draw()` into `camera(tab3d, cam3d, aspect)` + `paint(tab3d, cam, w, h)` (no `drawOverlay`), keeping `draw()` as a thin wrapper calling `paint` + `drawOverlay` on the active mounted tab.
  - Add **`renderSnapshot(tab3d, cam3d, dstCanvas)`**:
    - Lazily creates `gl`/`programs` and `gpu` resources for `tab3d` on the single shared WebGL2 canvas (even if `stage3d.hidden` or `tab !== tab3d`!).
    - Reads target pixel dimensions `w = dstCanvas.width`, `h = dstCanvas.height`. If `canvas.width < w || canvas.height < h`, temporarily enlarges `canvas.width`/`height` to `Math.max(canvas.width, w)` / `Math.max(canvas.height, h)`.
    - Renders `paint(tab3d, camera(tab3d, cam3d, w / h), w, h)` with `gl.viewport(0, 0, w, h)`.
    - Blits WebGL bottom-left `(0, 0, w, h)` → 2D top-left via `dstCtx.drawImage(canvas, 0, canvas.height - h, w, h, 0, 0, w, h)`.
    - Restores `canvas` size if enlarged and immediately invokes synchronous `draw()` for the user's mounted 3D tab (if any; never rAF `redraw()`!).
  - Add `animateCamera3d(from, to, durationMs, onStep)` using `shortestAzimuthDelta`, snapping immediately if `prefers-reduced-motion: reduce` or `durationMs === 0`.
- **`web/transport.js`**:
  - Key `WasmTransport`'s `#pendingViewport` map by `options.slot ?? "main"` (default `"main"`, PiP passes `slot: "agent-pip"`) so PiP fetches NEVER abort user main-canvas fetches!
- **Independent Agent View & `#agent-pip` (`web/app.js`, `web/index.html`, `web/styles.css`, `web/i18n.js`)**:
  - **2D PiP rotation without touching `web/cadv.js`**: parameterize `app.js`'s `draw(cadv, view, dpr, targetCanvas, diffFilter)` to draw upright onto an offscreen 2D canvas, then clear `#agent-pip-canvas`, translate to center, `ctx.rotate(agentCam.rot)`, and `drawImage` centered (rotates lines, fills, hatches, AND text identically to main canvas!).
  - **Single clean mode control**: `#agent-menu` replaces the single `Follow agent` checkbox with a 3-way segmented control **`Off` | `PiP` | `POV`** (default `PiP`), and `#agent-pip` header has compact **`POV`** (expand to full main view) and **`×`** (hide PiP → `Off`) buttons — zero redundant statusbar pill, zero `Sync` button, zero topbar button!
  - **Floating `#agent-pip`** (`320×200` CSS px bottom-right inside `.canvas-area`, `hidden` until first agent event): live dot + `"Agent View"` + compact angle HUD (`2D · 90°` or `3D · Az 120° El 25°`) + `<canvas id="agent-pip-canvas">` + single-line tool/summary footer.
  - **`POV` auto-release**: when `agentViewMode === "pov"`, top-center pill shows `"Agent POV"` + `[Back to PiP]`; first pointerdown/wheel on `#stage` or `#stage3d` immediately switches `agentViewMode` to `"pip"` so user drag is never fought.
  - **Capture batch handling (`heardAgent`)**: iterate **every** event in `events` with `event.capture === true` (regardless of `Off` mode or active draft/measure guard!) — resolve the target 3D tab in strict order: (1) tab matching `event.model_file` (when present), (2) active tab if it is 3D (`cur3d()`), (3) most recently opened 3D tab (`[...tabs3d.values()].at(-1)`). Stay silent ONLY when `model_file` does not match any open 3D tab on this window or `tabs3d.size === 0` (so another open window holding that 3D tab can answer!). Render synchronously via `viewer3d.renderSnapshot(tab3d, cam3d, offscreen1024x640)`, convert via `toBlob("image/png")`, and `POST /api/agent-capture/${event.seq}`! (No rAF wait → works even in hidden/background tabs!)
  - **Browser state push (`POST /api/agent-state`)**: debounced `150ms` on tab open/close/activate/3D load in `http` mode.

### 1.2 Track B — Public WASM Local Agent Quick-Connect (`2-A`)
- In `web/index.html`:
  - Remove `http-only` from `#agent-btn` so the bottom statusbar `Agent` button is visible in BOTH `http` and `wasm` modes.
  - Inside `#agent-menu`, keep the `http-only` Live Watch controls AND add a single self-contained **`<div id="agent-connect" class="wasm-only">`** holding the 2 literal commands (`<code>npx @bitefoundry/cad serve drawing.dwg --open</code>` and `<code>claude mcp add cad -- npx -y @bitefoundry/cad mcp --root .</code>`) with generic `data-copy` buttons.
- In `web/app.js`: attach one generic `[data-copy]` click handler (copies `btn.dataset.copy` or sibling `code.textContent` + toast). Zero `cad-brand` meta tag, zero `isWhiteLabel`, zero `bitefoundry` strings in `web/app.js` or `web/i18n.js`! White-label `cadlint.pages.dev` sync simply removes `<div id="agent-connect">...</div>` (preserving `BRAND_HITS=0` automatically).

### 1.3 Track C — In-Browser BYOK AI Agent (`2-B`, `web/agent-byok.js`, WASM-Only)
- **Table Row Endpoint (`src/workspace.rs`, `src/serve.rs`, `crates/cad-wasm/src/{lib,workspace}.rs`, `web/wasm-worker.js`)**:
  - Extract shared `pub fn table_page_json(tables: &TableReport, table_index: usize, offset: usize, limit: usize) -> Result<Value, String>` in `src/workspace.rs` (reused by `src/mcp.rs` `cad_tables`, `src/serve.rs` `GET /api/table`, and `crates/cad-wasm` `WasmEngine::table_json(tab: Option<String>, table: usize, offset: Option<usize>, limit: Option<usize>) -> Js<String>`!).
  - `web/wasm-worker.js` routes `GET /api/table` to `engine.table_json(...)`.
- **Frozen Export Contract of `web/agent-byok.js` (loaded ONLY via dynamic `await import("./agent-byok.js")` in `wasm` mode; added to `scripts/build-web.mjs:26` `COPIES`, NEVER embedded in `src/serve.rs`!)**:
  ```js
  export const BYOK_PROVIDERS = {
    openai:    { label: "OpenAI",    defaultModel: "gpt-5.2" },
    anthropic: { label: "Anthropic", defaultModel: "claude-sonnet-5-6" },
    gemini:    { label: "Gemini",    defaultModel: "gemini-2.5-pro" },
  };
  export const BYOK_TOOLS = [ /* 8 tool defs with frozen schemas below */ ];
  ```
  - **Frozen `BYOK_TOOLS` input schemas (shared contract between `W1-BYOK` schema declarations and `W1-Web` `executeTool`)**:
    - Every tool accepts optional `file?: string` (open tab filename; defaults to active tab).
    - `cad_viewer_state`: `{}` (no args).
    - `cad_info`, `cad_takeoff`, `cad_lint`, `cad_diff`: `{ file? }` (no extra args).
    - `cad_tables`: `{ file?, table?, offset?, limit? }`.
    - `cad_grep`: `{ file?, query }` (`query` required string).
    - `cad_focus`: exact §1.1 schema `{ file?, layout?, bbox?, rotation?, camera_3d?, capture?, note? }`.
  ```js
  export function loadByokKey(provider, storage = globalThis.sessionStorage);
  export function saveByokKey(provider, key, storage = globalThis.sessionStorage);
  export async function runByokAgent({
    provider,      // "openai" | "anthropic" | "gemini"
    model,         // string (defaults to BYOK_PROVIDERS[provider].defaultModel; editable in UI)
    apiKey,        // string (non-empty)
    messages,      // [{ role: "user"|"assistant", text: string }]
    executeTool,   // async (name, args) => { json: object, pngBase64?: string }
    signal,        // AbortSignal
    fetchImpl,     // defaults to globalThis.fetch (mockable in tests!)
    maxTurns = 12,
    onEvent,       // (ev: { type: "tool_start", name, args } | { type: "tool_end", name, summary } | { type: "text", text } | { type: "error", message }) => void
  }); // returns { text: string, turns: number }
  ```
- **Provider Protocol Rules (verified)**:
  - Cap every serialized tool JSON result to **24,000 chars** (truncating with `truncated: true` if oversized, e.g., large `/api/info`).
  - **OpenAI (`https://api.openai.com/v1/chat/completions`)**: `Authorization: Bearer <key>`, standard `tools` (`type: "function"`). Because OpenAI's `tool` role does not accept image blocks, attach any returned `pngBase64` in an immediate follow-up `role: "user"` message containing `{ type: "image_url", image_url: { url: "data:image/png;base64,..." } }`!
  - **Anthropic (`https://api.anthropic.com/v1/messages`)**: `x-api-key`, `anthropic-version: 2023-06-01`, `anthropic-dangerous-direct-browser-access: true`; execute tools ONLY when `stop_reason === "tool_use"` (emit `error` event on `"refusal"` or `"max_tokens"`); preserve full assistant `content` blocks (including any `thinking` blocks) verbatim when appending the turn back into `messages`; never send `temperature` or forced `tool_choice`; return tool results as `tool_result` content array containing `{ type: "text", text: jsonStr }` plus `{ type: "image", source: { type: "base64", media_type: "image/png", data: pngBase64 } }` when present.
  - **Gemini (`https://generativelanguage.googleapis.com/v1beta/models/<model>:generateContent`)**: `x-goog-api-key`; pass `functionDeclarations`, return `functionResponse` JSON; when `pngBase64` is present, append a `user` turn part `{ inlineData: { mimeType: "image/png", data: pngBase64 } }` (works across all Gemini vision models regardless of multimodal `functionResponse` model gates!).
- **Key Security & UI**:
  - Keys live strictly in **`sessionStorage`** (wiped on tab close; zero `localStorage` persistence).
  - Compact collapsible **Agent Chat drawer** toggled from `#agent-menu` in `wasm` mode (0 topbar buttons), showing provider/model/key inputs, prompt box, `[Send]`/`[Stop]`, compact tool trace, and driving the exact same `#agent-pip` / `POV` / `#agent-log` whenever BYOK calls `cad_focus` (2D rotation or 3D 360° `camera_3d` + `capture: true`)!

---

## 2. Parallel Execution Ownership (Single 3-Way Parallel Wave — 100% Disjoint Files!)

- **`V011-W1-Rust`**:
  - `src/workspace.rs` (`table_page_json`), `src/mcp.rs` (`Camera3d`, `LiveViewerBridge`, `cad_viewer_state`, extended `cad_focus`, reuse `table_page_json`), `src/serve.rs` (`FeedState` `in_flight`/`last_poll`/`pending_captures`, `/api/agent-state`, `/api/agent-capture/{seq}`, `/api/table`), `crates/cad-wasm/src/{lib,workspace}.rs`, `crates/cad-wasm/tests/contract.rs`, `tests/v09_agent_watch.rs`, `tests/m5_mcp.rs`, `tests/m3_serve.rs`, `fixtures/local/demo-bracket.stl`, `scripts/build-web.mjs` (`COPIES` add `agent-byok.js`, `CAD_CSP` add 3 HTTPS LLM origins), `README.md` (including 1-sentence privacy note that `cad_viewer_state` / `capture` expose open browser 3D tabs to MCP), `AGENTS.md`.
- **`V011-W1-BYOK`**:
  - `web/agent-byok.js` (strictly adhering to the frozen §1.3 export contract), `web/agent-byok.test.mjs`.
- **`V011-W1-Web`**:
  - `web/viewer3d.js`, `web/viewer3d.test.mjs` (new), `web/transport.js` (keyed `#pendingViewport`), `web/wasm-worker.js` (`GET /api/table`), `web/app.js` (Agent View `PiP`/`POV`/`Off`, 2D upright+rotate PiP, 3D `renderSnapshot` PiP + `1024×640` capture, `POST /api/agent-state`, generic `[data-copy]`, dynamic `import("./agent-byok.js")` drawer wiring), `web/index.html`, `web/styles.css`, `web/i18n.js`.
- **Coordinator Deploy Sync (after merge & verification)**:
  - Update `connect-src` in `bitefoundry-site/src/worker.js` (`/cad/*`) and `cadlint-preview/public/_headers` to the exact 3 HTTPS LLM origins, and strip `<div id="agent-connect">...</div>` during `cadlint.pages.dev` white-label sync.

---

## 3. Added Guards (Anti-Defensive-Build Audit)

| Guard | What the user does, in ordinary use, that reaches it | User sees |
|---|---|---|
| `in_flight > 0 \|\| last_poll < 3s` check on `cad_focus(capture: true)` | Calls `cad_focus(camera_3d, capture: true)` before opening browser, or back-to-back between long-polls | Immediate `no_viewer` error when no browser is open; zero false failures between rapid sequential calls |
| 10s capture timeout + `AgentFeed::close()` drain on `pending_captures` | Closes browser mid-capture or presses `Ctrl+C` on `cad serve` | MCP call unblocks cleanly and server shuts down in < 1s |
| 4 MiB body limit + `image/png` magic bytes on `POST /api/agent-capture/{seq}` | Connected browser posts rendered 3D frame | Valid PNG delivered to MCP client; unknown/expired `seq` returns 404 |
| Target-tab silence rule across multiple browser windows | Has two browser windows open to `cad serve`, only one holding the 3D STL | Window without the 3D tab stays silent; window with the tab answers cleanly |
| `#[serde(deny_unknown_fields)]` on `Camera3d` + range checks (`elevation` `-90..=90`, `distance_factor` `0.05..=20.0`) + reject mixed 2D/3D args | Agent passes a typo or mixes `bbox` + `camera_3d` | Clear `invalid_params` error |
| Auto-release `POV` → `PiP` on user pointer/wheel input | User grabs mouse to inspect a detail while in Agent POV | Main view smoothly yields to user while Agent View stays live in PiP |
| Keyed `#pendingViewport` slot (`"agent-pip"`) in `web/transport.js` | User pans main 2D canvas while Agent PiP updates | Neither fetch aborts the other |
| `sessionStorage`-only key storage + 3-origin HTTPS `connect-src` allowlist | Uses BYOK Agent drawer in browser | Keys vanish on tab close; zero keys or drawings sent to BiteFoundry; no `localStorage` exposure to same-origin pages |
| 24,000-char tool JSON cap in `web/agent-byok.js` | Runs BYOK `cad_info` on large drawing | Model context never overflows |

---

## 4. Left Out, and the Result

- **STEP / IGES via `cad serve` MCP**: omitted (`cad serve` handles 2D DWG/DXF + 3D STL; STEP/IGES 3D inspection runs in WASM + Track C BYOK).
- **2D `capture: true` on `cad_focus`**: omitted because `cad_render_png` already renders 2D headless PNGs.
- **Ollama / loopback BYOK provider**: omitted because default Ollama rejects HTTPS origins (`OLLAMA_ORIGINS`) and Safari blocks HTTPS→loopback; local users connect local agents via `cad serve` MCP instead.
- **`localStorage` "Remember key" toggle, `Sync` view button, statusbar mode duplicate, and 50/50 split-screen**: omitted for security and minimal chrome.
- **Crate version bump**: stays at `0.10.0` until the v0.11 release tag cut.

---

## 5. Acceptance Criteria & Verification

1. **Rust / MCP / WASM Tests (`tests/v09_agent_watch.rs`, `tests/m5_mcp.rs`, `tests/m3_serve.rs`, `crates/cad-wasm/tests/contract.rs`)**:
   - `cad_viewer_state` returns `connected: bool` + open 2D/3D tabs posted via `POST /api/agent-state` (`401`/`403` auth checked in `tests/m3_serve.rs`).
   - `cad_focus` accepts clockwise 2D `rotation` (normalizing `-90` → `270`), preserves exact v0.9 `{ focused, file, note }` output, accepts `camera_3d` with `#[serde(deny_unknown_fields)]`, rejects mixed 2D/3D args and `capture: true` without `camera_3d`.
   - `cad_focus(camera_3d, capture: true)` fails in `< 50ms` when disconnected; succeeds even across sequential rapid calls via `last_poll < 3s` when a watcher posts valid PNG to `POST /api/agent-capture/{seq}`; `AgentFeed::close()` unit test verifies pending captures unblock immediately on shutdown.
   - `GET /api/table` and `WasmEngine::table_json` return exact `cad_tables` row-paged shape.
   - Stdio `cad mcp` stays 11 read + 3 write; `cad serve` exposes 13 read (`+ cad_focus`, `+ cad_viewer_state`) + 3 write (when `--mcp-allow-write`).
2. **JS Unit Tests (`web/viewer3d.test.mjs`, `web/agent-byok.test.mjs`, existing `web/*.test.mjs`)**:
   - `web/viewer3d.test.mjs`: `shortestAzimuthDelta` across `350° → 10°` (`+20°`), `10° → 350°` (`-20°`), `±180°`; `resolveCamera3d` across all 7 presets, overrides, `distance_factor`, and `origin` target offset.
   - `web/agent-byok.test.mjs`: mocked-fetch round-trips for OpenAI (image via follow-up `user` message), Anthropic (`anthropic-dangerous-direct-browser-access` header + `tool_result` image block), Gemini (`inlineData` image part), 24k char JSON truncation, `AbortController` stop, and `sessionStorage` key load/save.
3. **Live Browser QA (`cad serve` + `node scripts/build-web.mjs --serve`, Aside Browser at `1280×800`)**:
   - **Local `cad serve` + External Streamable HTTP MCP**: open a 2D drawing + upload `fixtures/local/demo-bracket.stl`, leave user on the 2D tab!
     - `cad_viewer_state` reports `connected: true`, the 2D tab, AND `demo-bracket.stl`.
     - `cad_focus(rotation: 90, ...)` on 2D → `#agent-pip` opens showing rotated 2D lines + rotated text while user's main 2D camera stays untouched!
     - `cad_focus(camera_3d: { azimuth: 0|120|240, elevation: 25 }, capture: true)` while user is STILL on the 2D tab → each call returns a real `1024×640` PNG (`\x89PNG`) with distinct bytes across the 3 angles while `#agent-pip` updates live with `3D · Az ...` HUD!
     - Switch to `POV` → verify main 3D view follows agent; drag mouse → verify auto-release back to `PiP`!
   - **WASM Preview (`node scripts/build-web.mjs --serve`)**: verify Track B `<div id="agent-connect">` copy button works, Track C BYOK drawer loads dynamically, a dummy-key probe against all 3 providers (OpenAI / Anthropic / Gemini) reaches upstream HTTP 401/400 JSON (proving CSP + CORS preflight both pass with zero CSP violations!), and a mocked BYOK tool turn (including `cad_focus(camera_3d, capture: true)` on `demo-bracket.step`) drives `#agent-pip` cleanly with `consoleErrors: []`, `overflowPx: 0`, `topbarButtons === 7`, `clippedTabs === 0`.
4. **Full `AGENTS.md` Verification Gate**:
   - `cargo fmt --all -- --check`
   - `cargo check --workspace --locked --all-targets`
   - `cargo check --workspace --locked --no-default-features --all-targets`
   - `cargo clippy --workspace --locked --all-targets -- -D warnings`
   - `cargo clippy --workspace --locked --no-default-features --all-targets -- -D warnings`
   - `cargo clippy --locked -p cad -p cad-wasm --lib --target wasm32-unknown-unknown -- -D warnings`
   - `cargo nextest run --workspace --locked --all-targets`
   - `cargo test --workspace --locked --doc`
   - `cargo machete --with-metadata`
   - `cargo deny --workspace check`
   - `node scripts/sync-version.mjs --check`
   - `node --test web/*.test.mjs`
   - `node scripts/build-web.mjs`

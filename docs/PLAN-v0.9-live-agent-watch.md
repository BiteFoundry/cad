# Plan — BiteFoundry CAD v0.9 (Live Agent Watch + Frictionless MCP Distribution)

> **Goal:** Let users connect their own AI agent (Claude Code, Codex, Cursor, Claude Desktop, or any standard MCP client) to a running `cad serve` viewer over standard Streamable HTTP MCP (`POST /mcp`) and watch the agent's inspections, searches, measurements, lint findings, and defect markups happen live on the browser canvas — plus package `cad` with the same 1-line npm/MCP distribution (`docs/MCP.md`, `server.json`, `glama.json`, 6-platform release) as sibling BiteFoundry apps.
> **Size:** Core about **420 lines** across two tracks (`Track A Live Agent Watch: Rust ~210 lines + Web ~130 lines`, `Track B MCP Docs & Distribution metadata ~80 lines`; stop line `3 × N = 1,260 lines`, tests excluded).
> **Don't:** No new Rust crates or npm runtime packages (use existing `tokio` + `axum::Json` long-poll instead of adding `futures-core`/`tokio-stream` SSE dependencies), no third-party AI SDKs or embedded LLM API keys, no scraping/proxying of Claude/ChatGPT/Gemini consumer web sessions, no cross-origin `https://` → `http://127.0.0.1` bridge from public web pages, no agent-to-browser bidirectional chat UI (the user's own CLI/desktop agent IS the chat interface), no query-string Bearer tokens, no speculative session-replay persistence on disk.
> **Done when:** An external MCP client calling `POST /mcp` on `cad serve` causes the open browser viewer to automatically switch/open the target drawing, fly smoothly to the inspected bbox, highlight the target region, and live-reload markups on `cad_markup_add` (under `--mcp-allow-write`); `Follow Agent` toggle pauses/resumes camera moves; all Rust/WASM/JS gates pass; live local browser QA verifies end-to-end tool call → canvas movement with 0 console errors.
> **Objections:** One section per worker report with `file:line` evidence.

---

## 0. Search-First, Security & Legal Grounding

1. **Zero ToS / Trademark / Security Risk Architecture**:
   - `cad` exposes only the open **Model Context Protocol (MCP)** (`cad mcp` stdio and `cad serve` `POST /mcp`). Users connect their own official MCP clients; `cad` never stores third-party API keys, never touches consumer web cookies/OAuth sessions, and never opens a cross-origin localhost bridge from public HTTPS pages.
   - Public static WASM pages (`bitefoundry.dev/cad/`) stay 100% client-side and link to the 1-line local `cad serve --open` install/launch command when the user wants live local AI agent control.
2. **Existing Primitives Reused Directly**:
   - `bitefoundry_serve::default_http_mcp_config("cad", ...)` (`bitefoundry-serve v0.15.6`) already provides `.with_read_only(bool)` so `cad serve --mcp-allow-write` toggles write tools (`cad_markup_add`, `cad_export`) with 1 line.
   - `bitefoundry_serve::harden_router` already enforces loopback Host, Origin/Sec-Fetch-Site, and `Authorization: Bearer <token>` on every `/api/*` and `/mcp` route.
   - `web/transport.js` (`HttpTransport.request`) already attaches `Authorization: Bearer <token>` on every HTTP request — long-polling `GET /api/agent-events?since=<seq>` inherits full Bearer auth with zero tokens in URL query strings.
   - `web/app.js` already has `flyTo(tab, box)`, `setLayout(tab, layout)`, `openTab(id)`, and `loadMarkup(tab)` for smooth animated camera navigation and markup refresh.
   - BiteFoundry's 6-platform release & npm wrapper pattern is already established in `BiteFoundry/teams` (`package.json`, `npm/`, `scripts/sync-version.mjs`, `server.json`, `glama.json`, `docs/MCP.md`).

---

## 1. Frozen API Contract

1. **CLI flag on `cad serve` (`src/main.rs`, `src/serve.rs`)**:
   - Add `--mcp-allow-write` (bool, default `false`): keeps `/mcp` read-only by default (preserving existing security posture), and allows `cad_markup_add` + `cad_export` over `/mcp` when explicitly opted in by the user.
2. **Event Schema & Long-Poll Endpoint (`GET /api/agent-events`)**:
   - Query: `?since=<u64>` (default `0`).
   - Protected by existing `harden_router` (`Authorization: Bearer <token>`).
   - Behavior: if the in-memory ring buffer (`cap = 64`) contains events with `seq > since`, returns immediately (`200 OK`); otherwise awaits `tokio::sync::Notify` up to `25s` and returns `200 OK` with `{ "seq": latest_seq, "events": [] }` (clean keep-alive loop).
   - Response JSON:
     ```json
     {
       "seq": 12,
       "events": [
         {
           "seq": 12,
           "ts_ms": 1798189200000,
           "tool": "cad_lint",
           "tab_id": "t1",
           "file": "demo-office-rev2.dxf",
           "layout": "Model",
           "bbox": { "min_x": 0.0, "min_y": 0.0, "max_x": 12000.0, "max_y": 8000.0 },
           "layer": "A-WALL",
           "reload_markup": false,
           "summary": "4 findings (3 warnings, 1 info)"
         }
       ]
     }
     ```
3. **Connection Info Endpoint (`GET /api/agent-info`, HTTP `cad serve` only)**:
   - Protected by `Authorization: Bearer <token>`.
   - Returns `{ "mcp_url": "http://127.0.0.1:<port>/mcp", "read_only": true|false, "root": "<display_root>" }` (browser already holds the session token from `<meta name="cad-token">` so the UI can assemble copyable client commands without exposing anything to untrusted origins).
4. **Optional Explicit Viewer Control Tool in `src/mcp.rs` (only when live observer is attached, i.e. `cad serve`)**:
   - Keep existing 10 (or v0.8's 12) MCP tools working identically in stdio `cad mcp` (no dead viewer tool in headless stdio mode!).
   - Every existing MCP tool automatically emits an `AgentEvent` on success whenever an observer hook is attached:
     - `cad_info`, `cad_takeoff`, `cad_sheets` → `file`, drawing `world_bbox`, summary
     - `cad_query`, `cad_grep`, `cad_lint` → `file`, first/union match `bbox` + `layout` + `layer`, summary
     - `cad_measure` → `file`, measured `bbox` or `point_a..point_b` `bbox`, `layer`, summary
     - `cad_diff` → `new_file`, top changed cluster `bbox`, summary
     - `cad_render_png` → `file`, rendered `bbox`, summary
     - `cad_markup_add` → `file`, defect points `bbox`, `reload_markup: true`, summary
     - `cad_export` → `file`, output filename summary
   - Plus 1 read-only tool `cad_focus` (registered only when `cad serve` live observer is attached): `{ file, layout?, bbox?, layer?, note? }` so an agent can deliberately point the user's screen at a specific detail, isolate a layer, and show a 1-line note!

---

## 2. Track A — Live Agent Watch (`V09-W1-Rust` + `V09-W2-Web`)

### A1 — Rust Event Bus & Workspace Sync (`src/mcp.rs`, `src/serve.rs`, `src/main.rs`, ~210 lines)
- **`AgentFeed` (`src/serve.rs`, ~65 lines)**:
  - `Mutex<VecDeque<AgentEvent>>` (capacity 64) + `AtomicU64` sequence counter + `tokio::sync::Notify`.
  - `push(event)` assigns `seq`, evicts oldest past 64, calls `notify_waiters()`.
  - `wait_since(since, timeout)` returns all buffered events with `seq > since` immediately, or waits on `notified()` (registered *before* checking the buffer to avoid lost wakeups!) up to 25s.
- **Observer Hook on `CadMcpHandler` (`src/mcp.rs`, ~95 lines)**:
  - Add `observer: Option<Arc<dyn Fn(AgentAction) + Send + Sync>>` to `CadMcpHandler` (`None` in stdio `cad mcp`, `Some(...)` in `cad serve`).
  - `run_tool` returns `(ToolCallResponse, Option<AgentAction>)` — zero change to tool schemas or stdio outputs.
  - When `observer` is `Some`, register `cad_focus` (read-only) so the agent can explicitly point/highlight on screen.
- **Workspace Auto-Tab Lookup (`src/serve.rs`, ~50 lines)**:
  - Observer resolves `action.file` against `Workspace` open tabs by canonical path; if not yet open and it's a valid CAD file inside `args.root`, opens it as a new tab (`Workspace::open_local_path`) and includes its `tab_id` in `AgentEvent`.
  - Mount `GET /api/agent-events` and `GET /api/agent-info` inside `api_routes()`.
  - Print the ready-to-copy HTTP MCP URL (`POST http://127.0.0.1:<port>/mcp`) in `cad serve` startup banner alongside the browser URL.

### A2 — Browser Live Follow & Agent Popover (`web/index.html`, `web/styles.css`, `web/app.js`, `web/i18n.js`, ~130 lines)
- **Long-Poll Client (`web/app.js`, HTTP mode only)**:
  - Start background `pollAgentEvents()` loop when `transport.mode === "http"`.
  - On each event:
    - Append to in-memory `agentLog` (cap 20 in UI) and update statusbar pill (`Agent: <tool> — <summary>`).
    - If `followAgent` is ON:
      - If `event.tab_id` is new (not in `workspace.tabs`), refresh `/api/workspace` first.
      - Activate `event.tab_id` (if different from active tab or on Start).
      - If `event.layout` is set, switch layout via `setLayout(tab, event.layout)`.
      - If `event.bbox` is set, smoothly `flyTo(tab, paddedBox)` and render a temporary crisp dashed highlight box (`#overlay .agent-focus`, auto-fades after 3s).
      - If `event.reload_markup`, refresh `/api/markup` for that tab and repaint canvas + inspector!
- **Minimal UI Chrome**:
  - Topbar right (next to `Export`, shown in HTTP `cad serve` mode; in WASM mode shows quiet `Connect Agent` info popover with 1-line `npx @bitefoundry/cad serve --open` copy button):
    - Button `#agent-btn` (`popovertarget="agent-menu"`) with subtle green pulse dot while an event arrived in the last 10s.
    - Popover `#agent-menu`:
      - `Follow agent camera` checkbox (default checked)
      - 1-click copy buttons for **Claude Code** (`claude mcp add --transport http cad ...`) and **Generic MCP JSON** (`url` + `Authorization: Bearer` header)
      - Clickable recent agent actions list (click any past action to re-focus its `bbox`).

---

## 3. Track B — BiteFoundry Standard MCP Docs & Release Packaging (~80 lines + workflow)

Execute right after Track A passes verification (reusing `six-platform-rust-release` skill & `BiteFoundry/teams` templates):
1. **`docs/MCP.md`**: Complete tool reference (12 stdio tools + live `cad_focus`), Claude Code / Codex / Cursor / Claude Desktop setup snippets, `--read-only` & `--mcp-allow-write` security model.
2. **`server.json` & `glama.json`**: Official MCP Registry & Glama metadata.
3. **`package.json`, `npm/`, `scripts/sync-version.mjs`, `.github/workflows/release.yml`**: 6-platform native binary release + `@bitefoundry/cad` npm wrapper so `npx -y @bitefoundry/cad serve --open` and `npx -y @bitefoundry/cad mcp --root .` work with zero Rust toolchain!

---

## 4. Added Guards (Anti-Defensive-Build Audit)

| Guard | What the user does, in ordinary use, that reaches it | User sees |
|---|---|---|
| `harden_router` Bearer + Host + Origin checks on `/api/agent-events` & `/api/agent-info` | Any browser/agent request to `cad serve` | Untrusted sites cannot read live agent feed or MCP token |
| `--mcp-allow-write` opt-in (default `read_only: true` on `/mcp`) | User starts `cad serve` without `--mcp-allow-write` | HTTP MCP stays read-only unless user explicitly enables agent writes |
| `Follow agent` toggle | User pans/inspects manually while agent runs in background | Turning toggle off stops camera hijacking while still updating activity pill & markups |
| Ring buffer cap (64 events) + 25s long-poll timeout | Long `cad serve` session idle for hours | Bounded memory; clean reconnect without hanging HTTP connections |

---

## 5. Left Out, and the Result

- **No embedded chat box / LLM client in the web viewer**: Users keep their own Claude Code, Codex, Cursor, or Claude Desktop session — zero API key management, zero AI vendor ToS risk, zero duplicated chat UI.
- **No public HTTPS → localhost bridge**: Public `bitefoundry.dev/cad/` stays sandboxed WASM; local AI agent watch runs same-origin via `cad serve --open`.
- **No SSE / WebSocket dependency**: Long-poll over existing `axum::Json` + `tokio::sync::Notify` delivers identical `<1 ms` wakeups with zero new Cargo dependencies and zero query-string token exposure.
- **No disk persistence of agent event log**: Closing `cad serve` clears the in-memory activity feed cleanly.

---

## 6. Verification Plan

1. **Rust unit & integration tests (`tests/v09_agent_watch.rs`)**:
   - Start `cad serve` test server (`start_test_server`), call `POST /mcp` (`cad_lint`, `cad_grep`, `cad_focus`, `cad_markup_add` under `--mcp-allow-write`), and assert `GET /api/agent-events?since=0` immediately returns matching `AgentEvent`s with exact `tab_id`, `bbox`, `reload_markup`, and monotonic `seq`.
   - Assert `POST /mcp` refuses `cad_markup_add` when `--mcp-allow-write` is false.
   - Assert `/api/agent-events` rejects missing/wrong Bearer token (`401`).
2. **Live local browser QA (Aside REPL against `cad serve --mcp-allow-write`)**:
   - Open viewer in browser, send real `POST /mcp` JSON-RPC calls (`cad_lint`, `cad_focus`, `cad_markup_add`), verify browser canvas automatically moves camera, renders highlight box, and displays newly added defect pin without page refresh — `consoleErrors: []`.
3. **All repo gates** (`fmt`, `clippy --workspace -D warnings`, `nextest`, `doc`, `deny`, `machete`, JS tests).

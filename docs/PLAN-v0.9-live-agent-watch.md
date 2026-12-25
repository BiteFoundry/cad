# Plan — BiteFoundry CAD v0.9 (Live Agent Watch for `cad serve`)

> **Prerequisite:** `v0.8` (`docs/PLAN-v0.8-lint-sheets.md`) merged to `main` (so `cad_lint` and `cad_sheets` exist in `src/mcp.rs` and `src/serve.rs` / `web/*` edits do not collide).
> **Goal:** Let users connect any standard Streamable HTTP MCP client (verified with Claude Code and raw JSON-RPC HTTP clients) to a running local `cad serve` viewer (`POST /mcp`) and watch the agent's inspections, searches, measurements, lint findings, and defect markups live on the browser canvas — with zero new Cargo/npm dependencies and clean graceful shutdown.
> **Size:** Core about **500 lines** (`Rust ~290 lines`, `Web ~210 lines`; stop line `3 × N = 1,500 lines`, tests excluded).
> **Don't:** No new Rust crates or npm packages (use existing `tokio` `sync`/`time` + `axum::Json` long-poll instead of SSE/WebSocket crates), no server-side auto-tab loading on MCP tool calls (only the browser requests opening a tab when `Follow` is ON), no third-party AI SDKs or embedded LLM API keys, no scraping/proxying of consumer web AI sessions, no cross-origin `https://` → `http://127.0.0.1` bridge, no query-string Bearer tokens, no topbar button (use the bottom statusbar so 1200px topbar stays untouched), no unlaunched `npx @bitefoundry/cad` copy button in public WASM pages (npm/MCP Registry distribution belongs to a separate `v0.10` release plan with explicit publish approval), no disk persistence of agent event logs.
> **Done when:** All acceptance criteria in Section 5 hold: calling `POST /mcp` on `cad serve` pushes ordered events to `GET /api/agent-events`, causes the open browser (with `Follow` ON) to open/switch to the drawing, fly smoothly to the inspected `bbox`, draw a 3-second `agent-focus` highlight inside `paintOverlay`, and either live-reload clean markups or raise `#conflict` when unsaved edits exist; `Ctrl+C` shuts down immediately (< 1s) with an active long-poll open; all `AGENTS.md` workspace gates, JS unit tests, and live local browser + real `claude mcp add` QA pass with 0 console errors.
> **Objections:** One section per worker report with `file:line` evidence.

---

## 0. Search-First, Security & Codebase Grounding

1. **Standard MCP Protocol Boundary**:
   - `cad serve` exposes only standard Streamable HTTP MCP (`POST /mcp`) over loopback (`127.0.0.1`) behind `bitefoundry_serve::harden_router` (Host → Origin/Sec-Fetch-Site → CORS → `Authorization: Bearer <token>`, `bitefoundry-serve/src/server.rs:57-69`).
   - Browser-based cross-origin MCP clients are intentionally rejected (`403`) by Origin checks; local CLI/desktop MCP clients connect directly to `http://127.0.0.1:<port>/mcp` with the session Bearer token.
   - `cad` never stores third-party AI keys or touches third-party consumer web sessions.
2. **Existing Primitives Reused Directly**:
   - `bitefoundry_serve::default_http_mcp_config("cad", ...).with_read_only(!args.mcp_allow_write)` (`bitefoundry-serve/src/mcp.rs:35-51`) toggles HTTP MCP write tools (`cad_markup_add`, `cad_export`) with one line.
   - `web/transport.js:22-24` (`HttpTransport.request`) sends `Authorization: Bearer <token>` on every request, so long-polling `GET /api/agent-events?since=<seq>` stays header-authenticated with zero query-string token leaks.
   - `src/serve.rs:775-807` (`post_folder_open`) and `web/app.js:2670-2680` (`openFolderFile`) already establish the blocking-load + write-lock recheck pattern for opening a tab safely without holding the workspace lock.
   - `web/app.js:2692-2701` (`jumpTo`), `web/app.js:1796` (`nearBox`), `web/app.js:456-465` (`paintOverlay`), and `web/app.js:1305-1307` (`#conflict` banner) already handle layout/bbox navigation, overlay redraws, and unsaved-markup protection.
   - `Cargo.toml:37`: explicitly enable `tokio = { version = "1", features = ["macros", "net", "rt-multi-thread", "signal", "sync", "time"] }` (adding `"sync"` and `"time"` directly instead of relying on transitive crates).

---

## 1. Frozen API Contract

1. **CLI flag on `cad serve` (`src/main.rs`, `src/serve.rs`)**:
   - Add `--mcp-allow-write` (bool, default `false`) on `Command::Serve` (and default `false` on the no-arg `cad` launch at `src/main.rs:257`).
   - `--help` notes explicitly: enables `cad_markup_add` and `cad_export` over HTTP `/mcp` (note `cad_export` overwrites existing same-extension files inside `--root`).
2. **Event Schema & Long-Poll Endpoint (`GET /api/agent-events`, HTTP `cad serve` only)**:
   - Query: optional `?since=<u64>`. Protected by `harden_router` (`Authorization: Bearer <token>`).
   - Stored inside `AgentFeed` (held on `Workspace`, keeping `Router<Arc<Workspace>>` unchanged):
     - Single `Mutex<FeedState>` holding `{ next_seq: u64, closed: bool, events: VecDeque<AgentEvent> }` (ring cap 64) + `tokio::sync::Notify`. Sequence assignment happens **inside the `Mutex`** so concurrent MCP calls never invert `seq` order or drop events.
     - **Immediate snapshot when `since` is omitted**: returns the current buffered events and latest `seq` immediately without waiting (even when empty), so the browser seeds `agentLog` and starts live long-polling right away.
     - **Long-poll when `since` is present (`wait_since(since, 25s)`)**: registers `let notified = notify.notified();` **before** locking `state` (zero lost wakeups). Returns immediately if `closed` or any buffered event has `seq > since`; otherwise awaits `tokio::time::timeout(25s, notified)`.
     - Shutdown: `run_server` passes `with_graceful_shutdown(async move { shutdown_signal().await; ws.agent_feed.close(); })` so `Ctrl+C` wakes all active long-polls and exits immediately (< 1s).
   - Response JSON:
     ```json
     {
       "seq": 12,
       "events": [
         {
           "seq": 12,
           "tool": "cad_lint",
           "tab_id": "t1",
           "file": "plans/floor2.dxf",
           "layout": "Model",
           "bbox": { "min_x": 0.0, "min_y": 0.0, "max_x": 12000.0, "max_y": 8000.0 },
           "reload_markup": false,
           "summary": "4 findings (3 warnings, 1 info)"
         }
       ]
     }
     ```
     - `tab_id`: `Option<String>` — populated via read-lock lookup against `TabEntry.canonical_path` ONLY when already open (observer **never** parses or loads files!).
     - `file`: `Option<String>` — root-relative POSIX path (`PathScope` confined) for file-scoped tools; `None` for folder-wide `cad_sheets` (log-only).
     - `layout`: `Option<String>` (`"Model"` or Paper Space layout name).
     - `bbox`: `Option<Aabb>` object `{ min_x, min_y, max_x, max_y }`.
3. **Browser-Driven Tab Open (`POST /api/agent-open`, HTTP `cad serve` only)**:
   - Protected by `harden_router`. Body: `{ "file": "<root-relative path>" }`.
   - Confines `file` through `Workspace.scope` (`PathScope::resolve`), verifies `is_cad_name`, checks existing tabs by `TabEntry.canonical_path` (returning existing tab ID if already open), else parses on `tokio::task::spawn_blocking` (lock dropped during load!) and re-checks canonical path under write lock before inserting (matching `post_folder_open`, `src/serve.rs:775-807`).
   - Returns `{ "tab_id": "t2", "workspace": { "tabs": [...], "folder": ... } }`.
4. **Connection Info Endpoint (`GET /api/agent-info`, HTTP `cad serve` only)**:
   - Protected by `harden_router`. Returns `{ "read_only": true|false }`. Browser derives `mcp_url` from `${location.origin}/mcp` and already holds the session token from `<meta name="cad-token">`.
5. **Live MCP Observer & `cad_focus` Tool (`src/mcp.rs`)**:
   - `CadMcpHandler::with_observer(root, observer)` attaches an `Arc<dyn Fn(AgentAction) + Send + Sync>` used ONLY by `cad serve` (stdio `cad mcp` keeps `observer: None`, so stdio exposes zero dead viewer tools).
   - Every existing MCP tool emits an `AgentAction` on success (inside `spawn_blocking` after tool execution; observer only pushes to `AgentFeed` with a fast read-lock tab lookup, never blocking async workers):
     - `cad_info`, `cad_takeoff`, `cad_markup_list`, single-file `cad_sheets` → `file`, drawing `world_bbox`, summary
     - `cad_query`, `cad_lint` → `file`, first match/finding `bbox` + `layout`, summary
     - `cad_grep` → first match `file`, `layout`, `bbox`, summary
     - `cad_measure` → `file`, measured `bbox` or `point_a..point_b` bbox, summary
     - `cad_diff` → `new_file`, top changed cluster `bbox`, summary
     - `cad_render_png` → `file`, rendered `bbox`, summary
     - `cad_markup_add` → `file`, defect points `bbox`, `reload_markup: true`, summary
     - `cad_export` → `file`, exported filename summary
     - folder-wide `cad_sheets` → `file: None`, log-only summary
   - When `observer` is `Some`, register 1 additional read-only tool **`cad_focus`**:
     - Input schema: `{ file: string, layout?: string, bbox?: [min_x, min_y, max_x, max_y], note?: string }` (array bbox matching `src/mcp.rs:125`; validates `min_x <= max_x && min_y <= max_y` since `Aabb::new` does not normalize and `serde_json` already rejects non-finite JSON numbers).
     - Confines `file` via `Call::confine`, emits `AgentAction` with `bbox` converted to `Aabb`, and returns `{ "focused": true, "file": ..., "note": ... }`.

---

## 2. Implementation Tracks (Sequential or Parallel on Disjoint Files)

### Track W1 — Rust Event Bus, Observer & Routes (~290 lines)
**Owned files:** `Cargo.toml`, `src/mcp.rs`, `src/serve.rs`, `src/main.rs`, `AGENTS.md`, `README.md`, `tests/v09_agent_watch.rs` (new), `tests/m3_serve.rs`.
- **`Cargo.toml`**: add `"sync"`, `"time"` to `tokio` features.
- **`src/serve.rs`**:
  - Store `scope: PathScope` and `agent_feed: AgentFeed` on `Workspace`; compute `canonical_path: PathBuf` once inside `load_tab` (`src/serve.rs:478-501`, via `std::fs::canonicalize` falling back to raw path) so CLI open, `post_swap`, `post_unit`, and uploads all stay consistent.
  - Add `GET /api/agent-events`, `GET /api/agent-info`, `POST /api/agent-open` to `api_routes()`.
  - Configure `mcp_router` with `.with_read_only(!args.mcp_allow_write)` and `CadMcpHandler::with_observer(...)`.
  - Wire `agent_feed.close()` into `with_graceful_shutdown`.
  - Print `MCP: http://127.0.0.1:<port>/mcp` (read-only or read-write) in `run_server` startup output.
- **`src/mcp.rs`**:
  - Add `AgentAction` struct, `with_observer` constructor, `cad_focus` tool (registered only when `observer.is_some()`), and action extraction per tool.
- **`src/main.rs` & docs**:
  - Add `--mcp-allow-write` to `Command::Serve`, pass `mcp_allow_write: false` on bare `cad` launch (`src/main.rs:257`), update `src/main.rs:139` & `AGENTS.md:26` read-tool wording, and add third-party MCP client trademark sentence in `README.md`.

### Track W2 — Web Live Follow & Statusbar Agent Popover (~210 lines)
**Owned files:** `web/index.html`, `web/styles.css`, `web/app.js`, `web/i18n.js`.
- **Long-Poll Loop (`web/app.js`, HTTP mode only)**:
  - Runs only when `transport.mode === "http"`.
  - On startup, fetches `GET /api/agent-events` **without `since`** to immediately seed `agentLog` (cap 20) and `lastSeq` without moving the camera.
  - Then loops on `GET /api/agent-events?since=${lastSeq}`: every response is live! Appends all received events to `agentLog`, processes `reload_markup` for affected open tabs, and follows **only the last event** for camera/tab navigation.
  - Event-handling errors are caught separately (toast/ignore) and do **not** terminate the poll loop; if the `fetch("/api/agent-events...")` transport itself fails, stops polling without retrying and marks `#agent-btn` label as disconnected (`Agent offline` / `에이전트 연결 끊김`) so no repeated console errors fire after `cad serve` shuts down.
- **Safe Follow Navigation & Overlay Highlight (`web/app.js`)**:
  - Skip tab/layout/camera movement when `!followAgent` OR while user is actively drawing/measuring (`draft.length > 0` or `ruler.points.length > 0 && !ruler.finished`).
  - Whenever `event.file` is present and `!workspace.tabs.some((t) => t.id === event.tab_id)` (covering new files, closed tabs, or multi-window tabs), call `POST /api/agent-open { file }`, update `workspace`, and open the returned `tab_id`.
  - Reuse `jumpTo` pattern (`web/app.js:2692-2701`): default to `"Model"` only when `event.layout` is absent/empty; if `event.layout` names a layout that does not exist on the tab, skip navigation rather than silently jumping elsewhere; compute padded box (using `nearBox` for point/zero-width bboxes), call `setLayout(tab, target, box)` or `flyTo(tab, box)`.
  - Store `tab.agentFocus = { box, layout, expiresAt }` on `tab` state and render `rect(box, "agent-focus")` inside `paintOverlay` (`web/app.js:456-465`) with a 3-second cleanup timer so `flyTo` redraws never erase the highlight.
  - **Unsaved markup protection**: on `event.reload_markup`, if `unsaved(tab)` is true, set `tab.conflict = true` and unhide `#conflict` only when `tab.id === activeTabId` (`web/app.js:1306-1307`) instead of calling `loadMarkup(tab)`; otherwise call `loadMarkup(tab)` to render new defect pins live.
  - Render all agent strings (`summary`, `file`, `tool`) strictly via `textContent` (never `innerHTML`).
- **Statusbar Popover (`web/index.html`, `web/styles.css`, `web/i18n.js`)**:
  - Add `.http-only` (`body.is-wasm .http-only { display: none; }`) button `#agent-btn` (`popovertarget="agent-menu"`) in the **bottom statusbar** beside `Ctrl+K` — **zero changes to topbar width**.
  - Subtle pulse dot active for 10s after each event + short status label (`Agent` / `Agent: <tool>`).
  - Popover `#agent-menu`:
    - `Follow agent` checkbox (default checked)
    - Masked token display (`Bearer ••••••••`) + 1-line note that port & token change on each `cad serve` run + 1-click copy buttons for **Claude Code** (`claude mcp add --transport http ...`) and **Generic HTTP MCP JSON** (injects real token only into clipboard on click; plain text labels only, no third-party logos)
    - Clickable recent agent activity list (last 20 events; clicking re-focuses that event's tab/bbox).

---

## 3. Added Guards (Anti-Defensive-Build Audit)

| Guard | What the user does, in ordinary use, that reaches it | User sees |
|---|---|---|
| `harden_router` Bearer + Host + Origin checks on `/api/agent-events`, `/api/agent-info`, `/api/agent-open` | Every local/remote request to `cad serve` | Untrusted sites receive `401`/`403`; token never appears in URLs |
| `--mcp-allow-write` opt-in (default `read_only: true`) | User runs `cad serve` without `--mcp-allow-write` | HTTP `/mcp` stays read-only until explicitly opted in (`AGENTS.md:26`) |
| Unsaved-markup conflict guard on `reload_markup` | User has unsaved defect edits while agent runs `cad_markup_add` | Existing `#conflict` banner opens instead of silently erasing user edits |
| Skip auto-navigation during active `draft` / `ruler` | User is mid-polygon or mid-measurement when agent runs a tool | Current drawing/ruler is preserved; activity pill still updates |
| `Follow agent` toggle | User pans manually while agent runs | Camera stays under user control; activity log & clean markups still update |
| `AgentFeed::close()` in `with_graceful_shutdown` + stop polling on error | User presses `Ctrl+C` while browser tab is open | Server exits immediately (< 1s); browser stops polling with 0 repeated console errors |
| Ring buffer cap (64), UI `agentLog` cap (20), 25s long-poll timeout, 10s pulse indicator | Long idle or busy `cad serve` session | Bounded memory, clean reconnects, quiet indicator when idle |
| Inverted bbox check on `cad_focus` (`min_x <= max_x && min_y <= max_y`) | Agent passes inverted bbox to `cad_focus` (`Aabb::new` does not normalize) | Clean `InvalidParams` error instead of inverted camera box |

---

## 4. Left Out, and the Result

- **npm / 6-platform release / `docs/MCP.md` / `server.json` / `glama.json` / public WASM `Connect Agent` button**: split into a separate `v0.10` release plan so Track A never advertises an unbuilt `@bitefoundry/cad` package and external publishing gets explicit owner sign-off.
- **Live watch over stdio `cad mcp`**: stdio runs in a separate process without `cad serve`; live canvas following applies to HTTP `POST /mcp` on `cad serve` only.
- **Diff overlay auto-loading on `cad_diff` events**: `AgentEvent` carries `new_file` (not `old_file`), so `Follow` focuses `new_file` at the top changed cluster without creating a synthetic diff tab.
- **Matching browser-uploaded temp tabs**: tabs opened via browser file upload live in a session temp directory and do not match on-disk paths under `--root`, so agent actions on the on-disk copy open the canonical on-disk file in its own tab.
- **Layer isolation on agent events**: `Follow` moves camera and draws a 3-second highlight box without mutating the user's layer visibility toggles.
- **Embedded chat UI / LLM client / disk persistence**: users drive their own MCP client; closing `cad serve` clears the in-memory feed.

---

## 5. Acceptance Criteria & Verification

1. **Rust integration tests (`tests/v09_agent_watch.rs` & `tests/m3_serve.rs`)**:
   - Add `/api/agent-events`, `/api/agent-info`, and `POST /api/agent-open` to `tests/m3_serve.rs` auth/origin rejection table (`401`/`403` without valid Bearer/Origin).
   - Empty buffer: `GET /api/agent-events` (no `since`) returns immediately with `{ seq: 0, events: [] }`.
   - `start_test_server` with CLI-opened `demo-multi-sheet.dxf` (`t1`) and `mcp_allow_write: false`: calling `cad_lint`, `cad_grep`, `cad_focus` via `POST /mcp` wakes `GET /api/agent-events?since=0` immediately with monotonic `seq`, `tab_id == Some("t1")` (matching canonical path even on Windows `\\?\`), `bbox`, and `summary`; `POST /api/agent-open` for the same file also returns `t1` without opening a duplicate tab; `cad_markup_add` is refused.
   - `start_test_server` with `mcp_allow_write: true`: `cad_markup_add` succeeds and emits `reload_markup: true`; `POST /api/agent-open` opens another valid file under `--root` cleanly and rejects paths outside `--root` (`403`) or non-CAD files (`400`).
   - `AgentFeed::close()` wakes an in-flight `wait_since` call promptly (well under the 25s timeout, e.g. `< 2s`).
   - `cad_focus` rejects inverted bbox (`min_x > max_x` or `min_y > max_y`).
2. **Live local browser + real MCP client QA**:
   - Run `cad serve fixtures/local/demo-multi-sheet.dxf --mcp-allow-write`, open browser via Aside REPL, connect via copied `claude mcp add --transport http` snippet (verify token is masked visually in popover), verify the **very first** tool call after page load (`cad_lint`) moves the camera immediately, then invoke `cad_focus` and `cad_markup_add` — verify `.agent-focus` renders, defect pin appears live without refresh, `Follow` OFF pauses navigation, `#conflict` fires when unsaved edits exist, and `consoleErrors: []`.
   - Verify `Ctrl+C` exits `cad serve` cleanly (< 2s) with browser tab open, `#agent-btn` shows offline state without console error spam, and 2nd session reconnection note is clear.
3. **All `AGENTS.md` workspace gates**:
   - `cargo fmt --all -- --check`
   - `cargo check --locked --workspace --all-targets`
   - `cargo clippy --locked --workspace --all-targets -- -D warnings`
   - `cargo test --locked --workspace --all-targets`
   - `cargo clippy --locked -p cad -p cad-wasm --lib --target wasm32-unknown-unknown -- -D warnings`
   - `cargo deny --workspace check`
   - `cargo machete`
   - `node --test web/*.test.mjs`

# Plan v0.5 (Phase 1): `/cad/` Pulse Analytics, In-App Feedback & Discovery

```text
Goal: Track anonymous `/cad/` funnel events in BiteFoundry Pulse without distorting existing metrics, collect in-app user feedback in D1 with a Pulse web triage inbox, and link `/cad/` across bitefoundry.dev and share metadata.
Size: core about 260 lines across `cad` (~115) and `bitefoundry-site` (~145); stop and report if non-test code passes 780 lines.
Don't: capture drawing contents, filenames, paths, or coordinates; join feedback rows to analytics `vid`; weaken `CAD_CSP`; add third-party analytics SDKs, email/webhook pipelines, or GitHub public-repo polling while `BiteFoundry/cad` is private.
Done when: `/cad/` sends non-identifying funnel events to `/api/e` (WASM web only) without inflating Pulse `Selects` or `Outbound`, users can submit feedback via `/api/feedback` (EN/KO UI, keyboard-isolated `<dialog>` with inline errors), `pulse.bitefoundry.dev` displays the CAD funnel and Feedback Inbox with `Done`/`Reopen` toggling, `scripts/pulse.mjs` prints read-only CAD funnel and Feedback Inbox summaries, all `AGENTS.md` gates and local `pulse-worker` mutation tests pass, live production D1 rows + unauthenticated rejection + authenticated `Done`/`Reopen` on `pulse.bitefoundry.dev` are verified (reporting incomplete / handing off for CF Access sign-in if no live session exists), and synthetic QA rows are cleaned up.
Objections: one section in the report, with file:line evidence.
```

---

## 1. Architecture & Privacy Invariant

`/cad/` promises **"All drawings stay in your browser · No server upload"**. Phase 1 preserves that literally:

1. **Zero CSP change**: `CAD_CSP` in `bitefoundry-site/src/worker.js:130` already allows `connect-src 'self'`. Both `POST /api/e` and `POST /api/feedback` are same-origin on `https://bitefoundry.dev`.
2. **WASM web only**: Telemetry (`track()`) and the Feedback trigger (`.wasm-only`) only activate when `transport.mode === "wasm"` (completely off in `cad serve`). Telemetry also skips `navigator.webdriver`, non-HTTP(S), and `localhost` / `127.0.0.1`.
3. **Never transmit drawing data, never link contacts to analytics**:
   - `/api/e` sends fixed action enums for `e`/`a`/`t`, plus the standard attribution query/referrer host (`ref`/`utm_source`, `utm_campaign`/`utm_medium`, external referrer host — identical to `bitefoundry-site/app.js:779-801`). No filenames, paths, entity counts, or drawing bytes.
   - `/api/feedback` only sends the user's explicit form fields (`category`, `message`, optional `contact`) plus `lang` (`en|ko`) and coarse view state (`context` ∈ `empty|normal|diff`).
   - Feedback rate-limiting uses a **separate domain-separated daily hash** (`rl_hash = dailyVisitorHash(kstDay, ip, ua, "feedback:" + salt)`) so `feedback` rows can never be joined to anonymous `events.vid`.

---

## 2. Workstream A — `/cad/` Funnel Telemetry → Pulse

### A1. Event contract (reuses `POST /api/e`, protects existing Pulse metrics)

`bitefoundry-site/src/worker.js:1` defines `ALLOWED_EVENTS = new Set(["pv", "copy", "app", "out", "video"])` and stores `{ e, a, t, r, c }` in D1 `events` (`schema.sql`).

| Trigger in `cad/web/app.js` | `e` | `a` | `t` (target) | Notes |
|---|---|---|---|---|
| Initial page load (`start()`) | `pv` | `cad` | `/cad` | Worker normalizes trailing `/` to `/cad`; includes attribution `r`/`c`. |
| Sample opened (`openFiles` with `sampleId`) | `app` | `cad` | `sample:<id>` | `diff`, `bridge`, `folder`, `dwg`. Recorded inside `openFiles` after `/api/open` succeeds. |
| Own drawing opened (`openFiles` without `sampleId`) | `app` | `cad` | `open:single` / `open:diff` / `open:folder` | Recorded inside `openFiles` after `/api/open` succeeds (folder returns `null`, so track before return, never via truthiness). `openFolderFile` is intra-folder navigation and does not emit `open:*`. |
| Export succeeds (`exportFile`, `exportMarkupJson`) | `app` | `cad` | `export:<kind>` | e.g. `export:diff_pdf`, `export:report_docx`, `export:takeoff_xlsx`, `export:markup_json`. |
| Language switched (`toggleLang`) | `app` | `cad` | `lang:ko` / `lang:en` | Measures EN vs KO usage. |
| Feedback saved (`submitFeedback` after `201` with numeric `id`) | `app` | `cad` | `feedback:<category>` | Fires only after real `201 { ok: true, id }` response from `/api/feedback` (never on silent honeypot responses). |
| Footer `BiteFoundry` home link clicked | `app` | `cad` | `nav:home` | Internal same-site navigation; **not** `out` (keeps Pulse `Outbound` strictly for GitHub/npm/Releases). |

**Existing Pulse metric protection**:
- In both `bitefoundry-site/pulse-worker/worker.js` and `bitefoundry-site/scripts/pulse.mjs`, change the existing `apps` query's `selects` expression to `SUM(CASE WHEN event = 'app' AND app != 'cad' THEN 1 ELSE 0 END) AS selects` so CAD internal actions do not inflate suite-rail `Selects`.
- Existing `engaged` (`MAX(CASE WHEN event IN ('copy','out','app','video') ...)`) continues to count each interactive CAD visitor once per day without double-counting.

### A2. Implementation in `cad/web/app.js` (~40 lines)

- Add `ANALYTICS_CTX` (reads `?ref`/`utm_source`, `utm_campaign`/`utm_medium`, external referrer host once at boot, max 64 chars) and `track(event, target)`.
- Guard: `if (transport.mode !== "wasm" || navigator.webdriver || !/^https?:$/.test(location.protocol) || /^(localhost|127\.0\.0\.1)$/.test(location.hostname)) return;`.
- Deliver via `navigator.sendBeacon("/api/e", new Blob([body], { type: "application/json" }))` with `fetch("/api/e", { method: "POST", headers: { "content-type": "application/json" }, body, keepalive: true }).catch(() => {})` fallback.
- Pass `sampleId = null` as an explicit parameter to `openFiles(items, asFolder = false, folderName, sampleId = null)` (called as `openFiles(items, Boolean(folder), folder, id)` from `loadSample(id)`). Keep `loadingSample` strictly for sample double-click debouncing; never use it to classify telemetry.

---

## 3. Workstream B — In-App Feedback Channel + D1 Backend

### B1. D1 schema (`bitefoundry-site/schema.sql`)

Append idempotent table and indexes to `schema.sql`:

```sql
CREATE TABLE IF NOT EXISTS feedback (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  ts INTEGER NOT NULL,
  day TEXT NOT NULL,
  rl_hash TEXT NOT NULL DEFAULT '',
  app TEXT NOT NULL DEFAULT 'cad',
  category TEXT NOT NULL DEFAULT 'other',
  message TEXT NOT NULL,
  contact TEXT NOT NULL DEFAULT '',
  lang TEXT NOT NULL DEFAULT 'en',
  context TEXT NOT NULL DEFAULT 'empty',
  country TEXT NOT NULL DEFAULT '',
  device TEXT NOT NULL DEFAULT '',
  status TEXT NOT NULL DEFAULT 'new'
);

CREATE INDEX IF NOT EXISTS idx_feedback_status_id ON feedback(status, id DESC);
CREATE INDEX IF NOT EXISTS idx_feedback_day_rl ON feedback(day, rl_hash);
```

### B2. Endpoint `POST /api/feedback` (`bitefoundry-site/src/worker.js`, ~70 lines)

Route `if (path === "/api/feedback") return handleFeedback(request, env);`:

- **Method**: `POST` only (else `405`).
- **Same-origin & anti-bot boundary**:
  - `origin` (if present) must be in `ALLOWED_ORIGINS`; `sec-fetch-site` (if present) must be `same-origin`.
  - Reject empty UA or `BOT_UA_RE.test(ua)` with `403`.
- **Body byte cap**: Read raw bytes via `await request.arrayBuffer()`; reject `buf.byteLength > 8192` with `413 { error: "Message too long." }`, then UTF-8 decode and `JSON.parse`.
- **Honeypot**: If `cleanStr(body?.website, 64)` is non-empty, return `201 { ok: true }` without writing to D1.
- **Validation**:
  - `category`: must be in `{"bug", "feature", "compat", "other"}` (fallback `"other"`).
  - `message`: `String(body?.message ?? "").trim()`; reject empty (`length === 0`) or `> 2000` chars with `400 { error: "Please enter a message (up to 2,000 characters)." }`.
  - `contact`: optional string trimmed, max 120 chars.
  - `app`: fixed `"cad"` server-side for Phase 1.
  - `lang`: `"ko"` if `body?.lang === "ko"`, else `"en"`.
  - `context`: must be in `{"empty", "normal", "diff"}` (fallback `"empty"`).
- **Per-visitor daily cap (owner policy: 5/day, unlinkable to `events.vid`)**:
  - Compute `rlHash = await dailyVisitorHash(kstDay, ip, ua, `feedback:${salt}`)`.
  - `SELECT COUNT(*) AS n FROM feedback WHERE day = ?1 AND rl_hash = ?2`; if `n >= 5`, return `429 { error: "Daily feedback limit reached. Email hello@bitefoundry.dev." }`.
- **Insert & response**:
  - Insert row (`status = 'new'`), return `201 { ok: true, id }` with `cache-control: no-store`.

### B3. Minimalist in-app UI (`cad/web/{index.html,styles.css,i18n.js,app.js}`, ~75 lines)

Preserves the uncluttered 38px topbar and `impeccable detect` = `[]`:

- **Entry points** (all `.wasm-only` so `cad serve` offline binary hides them):
  1. Empty-state note (`#empty-state .empty-note`): quiet inline button `Feedback` beside `BiteFoundry`.
  2. Status bar (`.statusbar`): quiet `.text-btn.wasm-only` `Feedback` beside `Ctrl+K`.
  3. Command palette (`Ctrl+K`): `FEEDBACK` command (`wasmOnly: true`, filtered out when `transport.mode !== "wasm"`).
- **Modal (`<dialog id="feedback-dialog">`)**:
  - Reuses `#cmd-palette`'s monochrome `<dialog>` tokens (`--menu-bg`, `--rule-strong`, `--backdrop`) in both dark and light themes.
  - Fields:
    - Category `<select>` (`Bug`, `Feature request`, `DWG / DXF compatibility`, `Other` — EN/KO in `i18n.js`).
    - Message `<textarea rows="4" maxlength="2000" required>`.
    - Optional contact `<input type="text" maxlength="120">`.
    - Hidden honeypot input (`name="website"`, `tabindex="-1"`, `autocomplete="off"`, hidden via `.sr-trap`).
    - Inline error slot `<p id="feedback-error" class="feedback-error" role="alert" hidden></p>` **inside** the `<dialog>` (never relies on `#toast` while the modal top-layer is open).
    - 1-line note: `"Drawing files are never attached."` / `"도면 파일은 첨부되지 않습니다."`.
    - Footer: `Cancel` + `Send` (`button.primary`, disabled while submitting).
  - **Keyboard isolation**:
    - At the top of the global `document.addEventListener("keydown", ...)` in `cad/web/app.js`, add `if ($("feedback-dialog").open) return;` so `Ctrl+K`, `Ctrl+1`, `[`, `/`, `Enter`, `Delete`, and `Escape` never leak into the drawing stage or command palette while the feedback modal is open (native `<dialog>` `Escape` closes only the modal).
  - **Transport**: Calls same-origin `fetch("/api/feedback", { method: "POST", headers: { "content-type": "application/json" }, body })` directly — **never** `apiJson()` (which targets the WASM worker).
  - **Two outcomes**:
    - `201`: close dialog, reset form; if `typeof data?.id === "number"`, fire `track("app", "feedback:" + category)`; show `#toast` confirmation (`"Thanks — feedback sent."` / `"피드백을 보냈습니다. 감사합니다."`).
    - Non-2xx or network error: keep user's message/contact intact and show actionable error inside `#feedback-error` (with `hello@bitefoundry.dev` fallback on `429`/5xx/network failure).

---

## 4. Workstream C — Pulse Dashboard & Local CLI Integration

### C1. `bitefoundry-site/pulse-worker/worker.js` (`https://pulse.bitefoundry.dev`)

1. **`GET /api/stats` additions** (3 SQL statements added to `Promise.all`):
   - **Q1 (`cadSummary`)**: Direct aggregation over `events WHERE app = 'cad' AND day >= ?1` (no `LIMIT` truncation):
     - `pv`, `uv` (`event = 'pv'`)
     - `sample_uv`, `sample_events` (`event = 'app' AND target LIKE 'sample:%'`)
     - `own_uv`, `own_events` (`event = 'app' AND target LIKE 'open:%'`)
     - `export_uv`, `export_events` (`event = 'app' AND target LIKE 'export:%'`)
     - `feedback_events` (`event = 'app' AND target LIKE 'feedback:%'`)
   - **Q2 (`cadTargets`)**: Display-only breakdown `SELECT target, COUNT(*) AS n FROM events WHERE app = 'cad' AND event = 'app' AND day >= ?1 GROUP BY target ORDER BY n DESC LIMIT 20`.
   - **Q3 (`feedback`)**: `SELECT id, ts, day, category, message, contact, lang, context, country, device, status FROM feedback ORDER BY id DESC` (primary-key index scan, no arbitrary `LIMIT` cap in Phase 1; `newFeedbackCount` is computed directly from `feedback.filter(r => r.status === 'new').length`, and `New` / `Done` / `All` tabs filter client-side so any item marked `Done` always remains visible and reopenable).
2. **New authenticated route `POST /api/feedback/status`**:
   - Guarded by `verifyAccessJwt(request, env)` at the top of `fetch()`.
   - Verifies `sec-fetch-site` is absent or `"same-origin"` and `content-type` includes `"application/json"` (else `403`/`415`).
   - Validates positive integer `id` and `status` ∈ `{"new", "done"}` (else `400`).
   - Executes `UPDATE feedback SET status = ?1 WHERE id = ?2` (returns `404` if `meta.changes === 0`, else `200 { ok: true }` with `cache-control: no-store`).
3. **Dashboard UI additions**:
   - **Viral Link Builder** (`#b-app`): add `<option value="cad/">/cad/ (CAD Web App)</option>`, and exclude `"cad/"` from `#app-` hash mode in `buildLink()`.
   - **Header badge**: show amber `N NEW FEEDBACK` badge when `newFeedbackCount > 0`.
   - **CAD Web App Funnel card**: KPI strip (`UV`, `PV`, `Sample opens`, `Own drawings`, `Exports`, `Feedback (period)`) + top action breakdown chips.
   - **Feedback Inbox card**: `New (N)` / `Done` / `All` filter pills; **all user-supplied fields (`message`, `contact`, `category`, `context`, `lang`, `country`, `device`) escaped with `esc()`**; multi-line `message` (`white-space: pre-wrap; max-width: 480px`); 1-click `Done` / `Reopen` button calling `POST /api/feedback/status` and refreshing the inbox.

### C2. `bitefoundry-site/scripts/pulse.mjs` (read-only CLI)

- Append **4 statements** to `queryD1Batch` (bringing the batch from 8 to 12 statements, destructured explicitly as `[..., cadSummaryRows, cadTargetRows, fbCountRows, fbRecentRows]`):
  1. CAD funnel summary (`WHERE app = 'cad' AND day >= '${startDay}'`, same direct aggregation as Q1).
  2. Top 8 CAD targets (display-only).
  3. Unread feedback count (`WHERE status = 'new'`).
  4. Latest 5 feedback rows (`WHERE status = 'new' ORDER BY id DESC LIMIT 5`).
- Also update existing `appRows` query (`scripts/pulse.mjs:114`) with `AND app != 'cad'` for `selects`.
- Print `[1b] CAD Web App (/cad/)` and `[1c] Feedback Inbox (read-only; triage at https://pulse.bitefoundry.dev)`.

---

## 5. Workstream D — Site Discovery, Share Metadata & Privacy Notice

1. **`cad/web/index.html`** + **`cad/web/app.js`**:
   - Add `<meta name="description">`, `<link rel="canonical" href="https://bitefoundry.dev/cad/">`, OpenGraph (`og:type`, `og:title`, `og:description`, `og:url`, `og:image` → `https://bitefoundry.dev/assets/og-bitefoundry.png`), and `twitter:card`.
   - Set `<title>BiteFoundry CAD — Browser DWG &amp; DXF Viewer, Diff &amp; Takeoff</title>` and restore `DEFAULT_TITLE` in `cad/web/app.js` when no tab is open.
2. **`bitefoundry-site/index.html`**:
   - Add `<a href="/cad/" class="nav-link">CAD</a>` in `.nav-links` (line 103).
   - Add `<a href="/cad/">CAD (Web)</a>` in `.footer-links` (line 807).
   - Add JSON-LD `ListItem` #16 for `BiteFoundry CAD Web App` → `https://bitefoundry.dev/cad/`.
3. **`bitefoundry-site/llms.txt`**:
   - Add a concise `## Browser CAD App` entry pointing to `https://bitefoundry.dev/cad/`.
4. **`bitefoundry-site/privacy/index.html`**:
   - Add 2 lines in the contact/telemetry section documenting the optional `/cad/` in-app feedback form (stores submitted message, category, optional email, coarse UI language/mode; never attaches drawing files; unlinkable to anonymous analytics events).

---

## 6. Added Guards

| Guard | What the user does, in ordinary use, that reaches it | User sees |
|---|---|---|
| Telemetry disabled in `cad serve`, `webdriver`, non-HTTP(S), `localhost`/`127.0.0.1` | Runs `cad serve` locally or runs local static preview / automated tests | Zero network requests to `/api/e`; offline binary stays offline |
| Feedback UI gated by `.wasm-only` (and `FEEDBACK` command gated by `transport.mode === "wasm"`) | Runs `cad serve` locally without `bitefoundry.dev` backend | No broken Feedback button or command in offline binary |
| Global `keydown` early return while `#feedback-dialog.open` | Presses `Ctrl+K`, `Escape`, `Delete`, or `/` inside feedback dialog | Drawing selection/draft and command palette are unaffected; `Escape` closes only the dialog |
| `POST /api/feedback` origin, `sec-fetch-site: same-origin`, UA check | Cross-site script or scraper posts to `/api/feedback` | `403` rejected (§3 security baseline) |
| `POST /api/feedback` UTF-8 byte cap `8192 B`, non-empty trimmed message `<= 2000` chars, contact `<= 120` chars | Submits blank text or oversized paste | Inline error inside `<dialog>` with draft preserved |
| `POST /api/feedback` honeypot (`website`) + `5/day/rl_hash` D1 cap (owner policy) | Spam bot fills hidden field, or user submits a 6th time in one KST day | Bot gets silent `201` (not stored); human sees `429` inline with `hello@bitefoundry.dev` fallback |
| Separate `rl_hash` (domain `"feedback:" + salt`) | Submits feedback with optional email | Contact email cannot be linked to anonymous `events.vid` |
| `POST /api/feedback/status` CF Access JWT + `same-origin` + JSON + positive integer `id` + `new|done` enum | Owner clicks `Done`/`Reopen` on `pulse.bitefoundry.dev` | Status updates; unauthorized or cross-site requests get `403` (§3 security baseline) |

---

## 7. Left Out, and the Result

- **Dedicated CAD OG image (`og-cad.png`)**: Reuses existing `og-bitefoundry.png` for Phase 1 so link previews work immediately.
- **GitHub `cad` repo in `pulse-worker` / `pulse.mjs` `REPOS`**: `BiteFoundry/cad` is currently `private`, while `pulse-worker` queries `?type=public`. Add `"cad"` in Phase 2 if/when the repo goes public.
- **Email/Slack webhook push notifications on feedback**: Feedback lands in D1 and shows an amber `N NEW FEEDBACK` badge in `pulse.bitefoundry.dev` and `scripts/pulse.mjs`.
- **Screenshot / DXF attachment upload in Feedback**: Omitted to keep the `"No server upload"` invariant absolute; users sharing sample drawings email `hello@bitefoundry.dev`.
- **CLI status-mutation subcommand in `scripts/pulse.mjs`**: Triage (`Done`/`Reopen`) lives in `pulse.bitefoundry.dev`; `scripts/pulse.mjs` stays strictly read-only.
- **Standalone marketing landing page (`/cad-about`)**: `/cad/` itself is the interactive product; nav, footer, JSON-LD, OG meta, `sitemap.xml`, and `llms.txt` drive discovery directly to it.

---

## 8. Execution & Verification Sequence

1. **Repo 1 (`BiteFoundry/cad`)**:
   - Edit `web/index.html`, `web/styles.css`, `web/i18n.js`, `web/app.js`.
   - Run **all** `AGENTS.md` gates (`$env:RUSTC_WRAPPER = ''`):
     - `cargo fmt --all -- --check`
     - `cargo check --locked --workspace --all-targets`
     - `cargo clippy --locked --workspace --all-targets -- -D warnings`
     - `cargo test --locked --workspace --all-targets`
     - `cargo clippy --locked -p cad -p cad-wasm --lib --target wasm32-unknown-unknown -- -D warnings`
     - `cargo deny --workspace check`
     - `cargo machete`
     - Individual `node --check` on `web/i18n.js`, `web/app.js`, `web/transport.js`, `web/wasm-worker.js`, `scripts/build-web.mjs` + `node --test web/cadv.test.mjs`
     - `impeccable detect --json --changed` (`[]`)
     - `node scripts/build-web.mjs`
   - Commit & push `BiteFoundry/cad` `main`.
2. **Repo 2 (`BiteFoundry/bitefoundry-site`)**:
   - Sync `cad/dist/web` → `bitefoundry-site/cad/`.
   - Edit `schema.sql`, `src/worker.js`, `pulse-worker/worker.js`, `scripts/pulse.mjs`, `index.html`, `llms.txt`, `privacy/index.html`.
   - Run `node --check` individually on `src/worker.js`, `pulse-worker/worker.js`, `scripts/pulse.mjs`.
   - Run a local Node unit check on the `pulse-worker` status-toggle handler + SQL queries (mock D1 + valid/invalid payloads + `Done` → `Reopen` round-trip) so the authenticated mutation path is verified deterministically even before hitting live CF Access.
   - Apply D1 schema migration **first**:
     `npx wrangler d1 execute bitefoundry-analytics --remote --file=schema.sql`
   - Deploy **both** Workers:
     - `npx wrangler deploy` (`bitefoundry-suite` → `bitefoundry.dev`)
     - `Set-Location pulse-worker; npx wrangler deploy` (`bitefoundry-pulse` → `pulse.bitefoundry.dev`)
   - Commit & push `bitefoundry-site` `master`.
3. **End-to-End Live Production Verification**:
   - **Aside Browser on `https://bitefoundry.dev/cad/?lang=en&utm_campaign=qa-v05-live`**:
     - Open page (`pv`), load `Revision diff` (`sample:diff`), toggle `한국어` (`lang:ko`), open Feedback dialog and verify `Escape`/`Ctrl+K` do not affect the stage, submit blank message (verify inline validation), select category `Other` and submit tagged QA feedback (`[QA-v05-live]`), verify `201` + numeric `id` + toast + dialog closes.
     - Check responsive layout at desktop and `390px` mobile width (EN & KO, dark & light) — `0px` horizontal overflow, `0` console errors.
   - **D1, `scripts/pulse.mjs` & `pulse.bitefoundry.dev` verification**:
     - Query D1 directly for `utm_campaign = 'qa-v05-live'` and verify the exact stored `events` rows (`pv`, `sample:diff`, `lang:ko`, `feedback:other`) and `feedback` row (confirming `feedback.rl_hash != events.vid`!).
     - Run `node scripts/pulse.mjs --days 1 --no-github` and confirm `[1b] CAD Web App` and `[1c] Feedback Inbox` render cleanly without inflating `Selects` or `Outbound`.
     - Verify unauthenticated `POST https://pulse.bitefoundry.dev/api/feedback/status` is rejected (`302`/`403`).
     - Verify live authenticated `CAD Web App Funnel`, `Feedback Inbox`, and `Done` → `Reopen` round-trip on the `[QA-v05-live]` row at `https://pulse.bitefoundry.dev` in Aside (required for full completion; if CF Access prompts for login, hand off the tab for sign-in or explicitly report live authenticated triage as pending).
     - Delete ONLY the synthetic `utm_campaign = 'qa-v05-live'` rows from `events` and `[QA-v05-live]` row from `feedback` in D1 so production metrics stay clean.

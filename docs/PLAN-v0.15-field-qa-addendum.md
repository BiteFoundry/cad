# Plan — BiteFoundry CAD v0.15 Field-QA Addendum (TrueColor Pastel Fills, 2D Visual Capture, Paginated Diff, Design-Review Markups)

> **Goal:** Fold four fixes from live engineering QA on `cadlint.pages.dev` directly into `v0.15`: (1) preserve TrueColor solid hatch fills (`#F8FAFC`, `#FFF1F2`) without black inversion in PDF, Light PNG, and Light browser canvas while keeping Dark Mode and Plotter theme behavior intact; (2) enable 2D `cad_focus(..., capture: true)` PNG inspection for the browser AI agent sharing the PiP render path; (3) expose `diff_by_layer` and `takeoff_delta` in `/api/info` and make `cad_diff` summary-first & paginated (fixed 20-row pages matching MCP) with `maxTurns = 24` and `finish_reason: "length"` handling; and (4) add general design-review markup kinds (`RFI`, `RV`, `LN`) across Rust, MCP, reports, CSS tokens, and BYOK UI.
> **Size:** Core about **240 lines** across Rust (~95 lines) and Web/Trial Proxy (~145 lines); stop line `3 × N = 720 lines`, tests excluded.
> **Don't:** No new Cargo crates or npm packages; no breaking changes to existing `.cad-markup.json` files or `CADV` v1 `diffState & 0x0F` status bits; no bypassing `adjustCadColor` in Dark Mode or `RenderTheme::Plotter` fills; no setting `STYLE_LITERAL_COLOR` on diff payloads; no sending `max_tokens` to `api.openai.com` (`gpt-5.2` rejects it); no changing `MAX_TOOLS` in `demo-agent.js` (still 11 tools); no `limit` param / `"all"`/`"summary"` split / `has_more` / `additionalProperties: false` on `cad_diff`; no mutating DOM `dataset.theme` during 2D capture; no changing MCP `cad_focus` 2D error (MCP already has `cad_render_png`).
> **Done when:** All acceptance criteria in §5 pass: Rust tests verify TrueColor solid hatch preservation vs ACI 7 / ByLayer-fallback / Plotter behavior and `RFI`/`RV`/`LN` across markup, report, and MCP; JS tests verify `formatDiffResult` pagination over real `diff_by_layer`/`takeoff_delta`/`clusters`/`text_changes` keys, `finish_reason: "length"`, `STYLE_LITERAL_COLOR` (`0x40`), and updated `BYOK_TOOLS` Gemini schema validation; full `AGENTS.md` gates pass; and Aside QA verifies 2D `cad_focus(capture: true)` (including real `pngBase64.length` measurement), paginated `cad_diff`, `RFI`/`RV`/`LN` markups, and pastel TrueColor PDF export with `consoleErrors: []`.
> **Objections:** One section per worker report with `file:line` evidence.

---

## 0. Search-First Findings (Verified Against Live Codebase)

1. **TrueColor Pastel Hatch Black-Inversion (`src/render.rs:90-121`, `src/pdf.rs:269,869-883`, `src/spatial.rs:657-658`, `web/geom2d.js:112-122`)**:
   - `paper_ink(c)` turns any low-saturation (`max-min < 32`) bright (`luminance >= 180`) color into `#111827`, blackening pastel TrueColor solid hatches (`#F8FAFC`, `#FFF1F2`) in PDF, Light PNG, and Light browser canvas (`adjustCadColor`).
   - `src/spatial.rs:657-658` currently resolves undeclared ByLayer and parentless ByBlock to `(Rgba::WHITE, None)` instead of AutoCAD's default ACI 7 `(Rgba::WHITE, Some(7))`. Changing those two fallbacks to `Some(7)` guarantees `aci: None` strictly means TrueColor!
   - `EntityType::Solid` translates to `EntityKind::Hatch { solid: true, .. }` (`src/load.rs:964-982`), so one predicate covers both `HATCH` and `SOLID`.
2. **2D `cad_focus` Visual Capture (`web/app.js:435,462-466,3401-3450,3756-3775`, `web/transport.js:96-100`)**:
   - All three BYOK adapters (`openai`/OpenRouter, `anthropic`, `gemini`) and OpenRouter `deepseek/deepseek-v4.1-flash-1214` already support `pngBase64` image attachment.
   - `web/app.js:3767` blocks 2D capture (`if (capture) throw new Error(...)`), while `pipAgent2d` (`web/app.js:3401-3450`) already renders arbitrary 2D `(tab, layout, bbox, rotation)` frames.
   - `web/transport.js:96-100` aborts prior in-flight requests sharing a `slot`, so capture MUST use its own `slot: "agent-capture"` (never `"agent-pip"`), pass explicit `light` & `diffFilter` arguments to `draw`/`cssColor`, and share one 2D render helper with `pipAgent2d`.
3. **`cad_diff` Missing Takeoff/Layer Deltas & Long-Review Cutoffs (`src/workspace.rs:188-271`, `src/mcp.rs:54,830-884`, `web/app.js:3932,3949-3952`, `web/agent-byok.js:216,274,470`, `cadlint-preview/functions/api/demo-agent.js:4-6`)**:
   - `tab.info.diff_layers` ONLY holds `{ name, color, visible }` for the UI layer list (`src/workspace.rs:222-229,262-268`). Real per-layer counts (`DiffReport.by_layer`) and quantity deltas (`TakeoffDiff` in `TabCore.takeoff_delta`) are NOT emitted into `/api/info` at all, so browser `cad_diff` never returned quantity deltas!
   - Exposing `info["diff_by_layer"]` and `info["takeoff_delta"]` in `build_tab_core` (`src/workspace.rs:188-198`, shared by `cad-wasm` at `crates/cad-wasm/src/workspace.rs:178`), excluding them from `cad_info` (`web/app.js:3932`), and formatting `cad_diff` with fixed 20-row pages (`DIFF_ROWS = 20`, matching `src/mcp.rs:54`) guarantees every call fits well under `TOOL_JSON_CAP = 24_000`.
   - `runByokAgent` defaults to `maxTurns = 12` (`web/agent-byok.js:470`), `ADAPTERS.openai.read` (`:274`) ignores `finish_reason === "length"`, and `demo-agent.js:4-6` caps `MAX_MESSAGES = 60`, `MAX_TOKENS = 12000`.
4. **Design-Review Markup Kinds (`src/markup.rs:32-69`, `src/report.rs:404`, `src/mcp.rs:429-431`, `web/i18n.js:785`, `web/styles.css:82-84,159-161,996-1003`, `web/app.js:564,3431-3432`)**:
   - Adding `RFI`, `RV`, `LN` to `DefectKind` propagates cleanly across Rust, `src/mcp.rs:429-431`, `src/report.rs:404`, `web/i18n.js:785`, and `web/agent-byok.js:98`. Main overlay colors live in `web/styles.css` (`--kind-*` tokens + `[data-kind="..."]` selectors), and `pipAgent2d` (`web/app.js:3431-3432`) should read the same token instead of hardcoding red.

---

## 1. Frozen Contracts

### 1.1 TrueColor Solid Hatch Preservation (`src/spatial.rs`, `src/pdf.rs`, `src/render.rs`, `web/cadv.js`, `web/app.js`)

- **ACI fallback fix (`src/spatial.rs:657-658`)**: change undeclared `ByLayer` and parentless `ByBlock` fallbacks from `(Rgba::WHITE, None)` to `(Rgba::WHITE, Some(7))` so `aci: None` strictly means TrueColor.
- **Predicate**: `is_truecolor_solid_hatch(kind, style) := matches!(kind, EntityKind::Hatch { solid: true, .. }) && style.aci.is_none()`.
- **PDF (`src/pdf.rs`) & Light PNG/SVG (`src/render.rs`)**:
  - In `pdf::leaf_shape`: when `is_truecolor_solid_hatch` is true, skip `paper_ink(...)` and keep `leaf.style.rgba` verbatim (ACI 7 and all non-solid entities keep `paper_ink`).
  - In `render::Shape::themed` (shared by PNG and `write_drawing_svg`): bypass `paper_ink` **ONLY when `theme == RenderTheme::Light && is_truecolor_solid_hatch`** (leaving `RenderTheme::Dark` dark-lift and `RenderTheme::Plotter` `#E5E7EB` fill untouched — preserves `tests/m3_render.rs:262`). Update `tests/m3_render.rs:430-434` white solid hatch fixture to `aci: Some(7)` so `:454` (`fill="#111827"`) stays intact.
- **Browser Canvas (`CADV` wire + `web/cadv.js` + `web/app.js`)**:
  - Reserve style byte 9 (`diffState: u8`) **bit 6 (`0x40`) = `STYLE_LITERAL_COLOR`** (alongside low 4 bits `0x0F` = `DiffStatus` and v0.15 bit 7 `0x80` = `STYLE_MASK`).
  - `CadvPacker` sets `0x40` on normal drawing payloads ONLY when `is_truecolor_solid_hatch` is true (NEVER on `pack_diff_viewport_cadv`).
  - `web/cadv.js` decodes `diffState: raw & 0x0F`, `literalColor: Boolean(raw & 0x40)`, `isMask: Boolean(raw & 0x80)` on each style (updating `web/cadv.test.mjs:89-92` expectations).
  - `web/app.js` `cssColor(style, { light, plotStyled })` skips `adjustCadColor` ONLY when **`plotStyled || (light && style.literalColor)`** — so Dark Mode still lifts dark TrueColor fills (`max < 64`) while Light Mode preserves pastel TrueColor fills verbatim!

### 1.2 2D `cad_focus` Visual Capture (`web/app.js`, `web/agent-byok.js`)

- Extract one shared helper `render2dFrame(tab, { layout, bbox, rotation, width, height, dpr, slot, drawFocusBox })` used by BOTH `pipAgent2d` (`slot: "agent-pip"`, `drawFocusBox: true`) and `capture2dPng` (`slot: "agent-capture"`, `960 × 720`, `dpr: 1`, `drawFocusBox: false`, explicit `diffFilter: tab.mode === "diff" ? tab.diffStatuses : null`), rendering in the active page theme (Light by default) so CSS `--kind-*` markup tokens always match canvas contrast cleanly without mutating DOM `dataset.theme`, including `RasterImage` underlays and Model Space markups.
- In `focusByok` (`web/app.js:3756`): remove the 3D-only capture error; when `capture` is true on 2D, await `capture2dPng(...)` and return `pngBase64`.
- Update `cad_focus` description & `SYSTEM_PROMPT` (`web/agent-byok.js:65,85,208-212`) so the agent knows `capture: true` works on both 2D (`bbox`/`layout`) and 3D (`camera_3d`) views.

### 1.3 Real Takeoff/Layer Deltas, Fixed-Page `cad_diff` & Long-Review Reliability (`src/workspace.rs`, `web/app.js`, `web/agent-byok.js`, `cadlint-preview/functions/api/demo-agent.js`)

- **Rust `/api/info` enrichment (`src/workspace.rs:188-198`, shared with `cad-wasm`)**:
  - Inside `build_tab_core`, when `diff` and `takeoff_delta` are `Some`:
    - Add `info["diff_by_layer"]`: sorted by total changes desc (`added + removed + modified + layer_changed`, matching `src/mcp.rs:832-842`), each row `{ layer, unchanged, added, removed, modified, layer_changed }`.
    - Add `info["takeoff_delta"]`: serialized `TakeoffDiff` (`out_unit`, `delta_block_instances`, `delta_length`, `delta_area`, `blocks`, `layers` with `delta_length`/`delta_area` per `src/takeoff.rs:77-97`).
  - In `web/app.js:3932`, destructure `diff_by_layer = []`, `takeoff_delta = null`, `diff_summary = null` alongside `clusters`, `text_changes`, `diff_layers` so `cad_info` stays slim.
- **`cad_diff` schema (`web/agent-byok.js:37-40`, flat Gemini-safe, no `additionalProperties`)**:
  ```js
  {
    type: "object",
    properties: {
      file: { type: "string" },
      section: { type: "string", enum: ["by_layer", "takeoff_layers", "takeoff_blocks", "clusters", "text_changes"] },
      offset: { type: "integer" },
    },
  }
  ```
- **Pure `formatDiffResult(info, args)` helper in `web/agent-byok.js` (fixed page size `DIFF_ROWS = 20`, matching `src/mcp.rs:54`)**:
  - Filters `by_layer` to changed layers (`added + removed + modified + layer_changed > 0`, sorted largest first), `takeoff_layers` to changed rows (`delta_length !== 0 || delta_area !== 0`, sorted by `|delta_length|` desc, then `|delta_area|` desc), `takeoff_blocks` to `delta !== 0` (sorted by `|delta|` desc). Omits UI-only `diff_layers` (`{name, color, visible}`) completely.
  - When `section` is omitted (overview call): returns `{ diff_mode, old_file, new_file, unit, summary: diff_summary, takeoff: { out_unit, delta_block_instances, delta_length, delta_area, changed_layer_rows, changed_block_rows }, by_layer_total, by_layer (top 20), takeoff_layers_total, takeoff_layers (top 20), takeoff_blocks_total, takeoff_blocks (top 20), clusters_total, clusters (top 20), text_changes_total, text_changes (top 20) }`.
  - When `section` is specified: returns `{ diff_mode, section, offset, total, rows (slice [offset .. offset + 20]) }`.
  - Update `cad_diff` tool description (`web/agent-byok.js:38`) and `SYSTEM_PROMPT` (`:207`, `:213`) to state that `cad_diff` returns top 20 changed rows with totals and accepts `section` + `offset` for paging.
- **Long multi-tool reviews**:
  - Raise default `maxTurns` in `runByokAgent` (`web/agent-byok.js:470`) from `12` → `24`.
  - In `ADAPTERS.openai.read` (`web/agent-byok.js:274`): when `data?.choices?.[0]?.finish_reason === "length"`, return `error: "Model stopped at the output token limit before finishing (finish_reason: length)"` (preserving any `text` already emitted and preventing truncated tool-call JSON retry loops!).
  - In `cadlint-preview/functions/api/demo-agent.js` (during §2.3 deploy sync): raise `MAX_MESSAGES` `60 → 120` and `MAX_TOKENS` `12000 → 16000` (keep `MAX_TOOLS = 12` unchanged; `MAX_BODY_BYTES` stays 6 MiB unless QA measurement of dense 2D captures shows adjustment is needed).

### 1.4 General Design-Review Markup Kinds (`src/markup.rs`, `src/report.rs`, `src/mcp.rs`, `web/i18n.js`, `web/styles.css`, `web/app.js`, `web/agent-byok.js`)

- Extend `DefectKind` (`src/markup.rs:32`) with:
  - `RFI`: KO `"설계질의"`, EN `"RFI"`
  - `RV`: KO `"설계검토"`, EN `"Design Review"`
  - `LN`: KO `"도면린트"`, EN `"Drawing Lint"`
- Update `kind_counts` in `src/report.rs:404` and `cad_markup_add` schema enum + description in `src/mcp.rs:429-431` and `web/agent-byok.js:98,209`.
- Update `KIND_CODES` in `web/i18n.js:785` to `["C", "MC", "SC", "SP", "DL", "L", "EF", "RE", "RFI", "RV", "LN"]` with EN/KO `kindRFI`, `kindRV`, `kindLN`.
- Add 3 design-review `--kind-*` CSS tokens in `web/styles.css` (`:84-85` Light, `:160-161` Dark) + 3 `[data-kind="..."]` selectors (`:996-1003`):
  - `--kind-RFI`: Light `#4338ca` / Dark `#818cf8` (indigo)
  - `--kind-RV`: Light `#475569` / Dark `#94a3b8` (drafting slate)
  - `--kind-LN`: Light `#4d7c0f` / Dark `#a3e635` (olive-lime)
- In `render2dFrame` (`web/app.js`, shared by PiP and 2D capture): resolve each defect's stroke/fill color from `--kind-${defect.kind}` (fallback `--defect`) instead of hardcoding red!

---

## 2. Execution Plan (Folded Into `v0.15` With Zero Extra Waves)

1. **Wave 2 Integration Patch (Rust — immediately after `V015-W2-RustPipe` merges to `main`, ~95 lines)**:
   - Owned files: `src/spatial.rs` (`:657-658` `Some(7)`), `src/pdf.rs`, `src/render.rs`, `src/workspace.rs` (`diff_by_layer` + `takeoff_delta`), `src/markup.rs`, `src/report.rs`, `src/mcp.rs` (`:429-431`), `PRODUCT.md` (`:37`), plus tests in `tests/v15_fidelity.rs`, `tests/m4_markup_report.rs`, `tests/m5_mcp.rs`, `tests/v03_workspace.rs`, `crates/cad-wasm/tests/contract.rs`, `tests/m3_render.rs` (`:430-434` `aci: Some(7)` + `diff_state & 0x0F` if needed), and `tests/m1_geom_spatial.rs` (`:819` `Some(7)`).
2. **Wave 3 (`V015-W3-WebUI` — single Fable 5.2 `high` worker owning all `web/*`, combining `v0.15` WebUI + §1.1–§1.4)**:
   - Owned files: `web/cadv.js`, `web/cadv.test.mjs`, `web/wasm-worker.js`, `web/agent-byok.js`, `web/agent-byok.test.mjs`, `web/app.js`, `web/index.html`, `web/styles.css`, `web/i18n.js`.
3. **Deploy Sync (`cadlint-preview` + `bitefoundry-site`)**:
   - Update `cadlint-preview/functions/api/demo-agent.js` (`MAX_MESSAGES = 120`, `MAX_TOKENS = 16000`).
   - Re-apply the `demo` trial provider patch into `cadlint-preview/public/agent-byok.js` via `C:\Users\user\.gemini\antigravity-cli\brain\d5ebd4ee-0f18-4e6d-aa62-eff60c44b5dd\scratch\sync-cad-v011.mjs` so `finish_reason === "length"`, `maxTurns = 24`, `formatDiffResult`, 2D capture, and `RFI`/`RV`/`LN` reach `cadlint.pages.dev` cleanly!

---

## 3. Added Guards (Anti-Defensive-Build Audit)

| Guard | What the user does, in ordinary use, that reaches it | User sees |
|---|---|---|
| `finish_reason === "length"` check in `ADAPTERS.openai.read` | Runs a long multi-tool drawing audit requesting an exhaustive report | Keeps all text emitted so far plus a clear token-limit notice instead of looping on truncated tool-call JSON |
| Dedicated `slot: "agent-capture"` in `render2dFrame` | Calls `cad_focus(capture: true)` right after a tool that triggers PiP redraw | Capture completes cleanly instead of aborting against the PiP request |

---

## 4. Left Out, and the Result

- **TrueColor non-solid (curve/text/pattern) `paper_ink` bypass**: omitted — bright yellow or near-white TrueColor lines still darken via `paper_ink` so white-paper drawings stay legible; only `Hatch { solid: true }` with TrueColor (`aci: None`) preserves literal pastel fills.
- **Server-side MCP `cad_focus` 2D capture**: omitted — MCP already provides `cad_render_png` for 2D visual inspection, and existing MCP tests pin the `cad_focus` 2D hint; browser BYOK gets full 2D `cad_focus(capture: true)`.
- **`MAX_TOOLS` bump in `demo-agent.js`**: omitted — tool count remains 11 in v0.15; bump when v0.16 adds tools.
- **Streaming SSE tokens in `demo-agent.js` / `agent-byok.js`**: omitted — `maxTurns = 24`, `MAX_TOKENS = 16000`, `MAX_MESSAGES = 120`, and fixed-page `cad_diff` solve the observed truncation without protocol churn.

---

## 5. Acceptance Criteria & Verification

1. **Rust Tests**:
   - `tests/v15_fidelity.rs`: DXF with a TrueColor `#F8FAFC` solid hatch, an ACI 7 white solid hatch, and an undeclared-layer solid hatch exports to PDF / Light PNG / Plotter PNG / CADV: `#F8FAFC` stays light pastel in PDF & Light PNG (`STYLE_LITERAL_COLOR = 0x40` in CADV), ACI 7 and undeclared-layer hatch darken on white paper, and Plotter PNG still fills `#E5E7EB`.
   - `tests/m4_markup_report.rs` & `tests/m5_mcp.rs`: `DefectKind::{RFI, RV, LN}` serialize/deserialize in `.cad-markup.json`, appear in EN/KO `kind_counts` and DOCX/PDF reports, and pass MCP `cad_markup_add`.
   - `tests/v03_workspace.rs` & `crates/cad-wasm/tests/contract.rs`: diff tab `/api/info` exposes `diff_by_layer` and `takeoff_delta` (with real `delta_length`/`delta_area` keys).
2. **JS Unit Tests (`node --test web/*.test.mjs`)**:
   - `web/cadv.test.mjs`: `parseCadv` decodes `passCount` boundaries, `STYLE_MASK` (`0x80`), `STYLE_LITERAL_COLOR` (`0x40`), `CADV_FLAG_PLOT_STYLE` (`0x02`), and `diffState & 0x0F`.
   - `web/agent-byok.test.mjs`: `formatDiffResult` over real `diff_summary` / `diff_by_layer` / `takeoff_delta` / 602 `text_changes` returns compact overview (< 24,000 chars) with top 20 changed `by_layer` & `takeoff_layers` intact, and pages `section: "text_changes"` with `offset: 20`; `finish_reason: "length"` emits error after keeping emitted text; `BYOK_TOOLS` passes recursive Gemini schema check.
3. **Full `AGENTS.md` Gate + Live Aside QA**:
   - All `AGENTS.md` checks (`fmt`, `check`, `clippy` native + `wasm32`, `nextest`, `deny`, `machete`, `node --test`, `build-web.mjs`) pass.
   - Live Aside QA verifies 2D `cad_focus(capture: true)` PNG generation (measuring real `pngBase64.length` on a dense drawing against `MAX_BODY_BYTES`), paginated `cad_diff`, `RFI`/`RV`/`LN` markups & non-overlapping Light/Dark colors, and pastel TrueColor solid hatch in Light/Dark canvas & PDF with `consoleErrors: []`.

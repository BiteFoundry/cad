---
name: BiteFoundry CAD — Nordic Drafting & Obsidian Atelier
description: Soft-chamfered precision CAD workstation pairing a satin slate-indigo frame, inset drafting sheets, AutoCAD muscle memory, and one-glance engineering workflows.
colors:
  slate-header-top: "#1f2f44"
  slate-header-bottom: "#182536"
  slate-header-border: "#101926"
  slate-header-ink: "#e4edf8"
  slate-header-muted: "#9eb3cc"
  pearl-tray: "#eef0ec"
  panel-white: "#ffffff"
  panel-tint: "#f4f5f1"
  drafting-sheet: "#fbfbf8"
  mineral-rule: "#d9ddd5"
  mineral-rule-strong: "#c2c8bc"
  ink-primary: "#17202a"
  ink-secondary: "#435060"
  ink-muted: "#5a6676"
  accent-slate: "#1b293b"
  accent-signal: "#3b5ccc"
  diff-added: "#1d5bd6"
  diff-modified: "#c2590a"
  diff-removed: "#c93338"
  diff-layer-changed: "#7c3aed"
  defect-red: "#d13438"
  dark-tray: "#0e131b"
  dark-panel: "#151d29"
  dark-sheet: "#0b0f16"
  dark-ink: "#eef3f9"
  dark-cobalt: "#5b9cf6"
  dark-amber: "#f0b248"
typography:
  heading:
    fontFamily: "\"Public Sans\", \"Pretendard\", \"Apple SD Gothic Neo\", \"Noto Sans KR\", \"Malgun Gothic\", system-ui, sans-serif"
    fontSize: "22px"
    fontWeight: 600
    lineHeight: 1.25
    letterSpacing: "-0.02em"
  panel-title:
    fontFamily: "\"Public Sans\", \"Pretendard\", \"Apple SD Gothic Neo\", \"Noto Sans KR\", \"Malgun Gothic\", system-ui, sans-serif"
    fontSize: "12px"
    fontWeight: 600
    lineHeight: 1.4
  body:
    fontFamily: "\"Public Sans\", \"Pretendard\", \"Apple SD Gothic Neo\", \"Noto Sans KR\", \"Malgun Gothic\", system-ui, sans-serif"
    fontSize: "12.5px"
    fontWeight: 400
    lineHeight: 1.44
  mono-data:
    fontFamily: "\"Cascadia Mono\", Consolas, ui-monospace, monospace"
    fontSize: "11px"
    fontWeight: 500
    lineHeight: 1.2
rounded:
  xs: "4px"
  sm: "6px"
  md: "8px"
  lg: "10px"
  full: "999px"
spacing:
  xs: "4px"
  sm: "8px"
  md: "12px"
  lg: "16px"
  xl: "24px"
components:
  topbar:
    backgroundColor: "{colors.slate-header-bottom}"
    textColor: "{colors.slate-header-ink}"
    height: "48px"
    padding: "0 12px"
  workflow-tab-active:
    backgroundColor: "{colors.panel-white}"
    textColor: "{colors.accent-slate}"
    rounded: "{rounded.sm}"
    height: "26px"
    padding: "0 10px"
  tool-button-active:
    backgroundColor: "{colors.accent-slate}"
    textColor: "{colors.panel-white}"
    rounded: "{rounded.sm}"
    height: "28px"
    padding: "0 9px"
  panel-card:
    backgroundColor: "{colors.panel-white}"
    textColor: "{colors.ink-primary}"
    rounded: "{rounded.lg}"
  canvas-sheet:
    backgroundColor: "{colors.drafting-sheet}"
    rounded: "{rounded.lg}"
  command-bar:
    backgroundColor: "{colors.panel-white}"
    textColor: "{colors.ink-primary}"
    rounded: "{rounded.md}"
    height: "34px"
    padding: "0 12px"
  cta-export:
    backgroundColor: "#f8fafc"
    textColor: "{colors.accent-slate}"
    rounded: "7px"
    height: "28px"
    padding: "0 11px"
---

# Design System: BiteFoundry CAD — Nordic Drafting & Obsidian Atelier

## Overview

**Creative North Star: "The Precision Drafting Studio"**

BiteFoundry CAD replaces generic floating SaaS chrome with a tactile, architectural engineering workstation built around AutoCAD muscle memory. In its default **Nordic Drafting** light appearance, a committed satin slate-indigo header anchors warm pearl-stone workspace trays and gently inset 10px-rounded vellum drafting sheets so the engineering drawing owns the viewport while controls stay quiet, flat, and unmistakable. Switching to **Obsidian Atelier** dark mode preserves the exact geometry and tonal separation in brushed midnight slate, luminous cobalt active tools, and warm gold-amber revision signals.

The system explicitly rejects floating frosted-glass docks, 999px pill-everywhere chrome, decorative eyebrow labels, nested cards, middle-dot copy chains, and marketing landing hero screens. Every chrome region serves a concrete engineering job: document switching (including an AutoCAD-native `Start` tab), one-glance workflow discovery (`Layers`, `Diff`, `Takeoff`, `Lint`, `Attrs`, `Search`, `Inspect`), docked drafting tools, live on-canvas numbered callout pins, an interactive `Command:` bar, and a `Model` / Paper Space status strip.

**Key Characteristics:**
- Committed satin slate-indigo top frame paired with warm pearl-stone trays and 10px-inset drafting sheets.
- Soft 6px–8px chamfered controls with crisp 1px mineral hairlines and zero frosted-glass blur.
- Self-hosted variable `Public Sans` paired with tabular monospace for coordinates, aliases, and schedules.
- Exact 1:1 semantic parity between UI Diff counters/pins and the Rust `CADV` / PDF vector renderer.

## Colors

Restrained architectural neutrals frame the drawing while chromatic ink is reserved strictly for active tool focus, engineering deltas, layer swatches, and defect codes.

### Primary
- **Satin Slate Indigo** (`#1f2f44` to `#182536`): Anchors the 48px workstation header and primary active actions in Light mode (`#1b293b` active fill).
- **Signal Indigo** (`#3b5ccc` Light / `#5b9cf6` Dark): Highlights toggle-on switches (`Grid`, `Edges`, `OSNAP`), focus rings, and the `Command:` prompt prefix.

### Semantic Engineering Signals
- **Revision Added Cobalt** (`#1d5bd6` Light / `#5b9cf6` Dark): Added geometry counters and overlays, matching `src/render.rs` and `src/pdf.rs`.
- **Revision Modified Amber** (`#c2590a` Light / `#f0b248` Dark): Modified geometry counters, numbered Diff ledger badges, and interactive on-canvas callout pins.
- **Revision Removed / Defect Red** (`#c93338` Light / `#f87171` Dark): Removed items, destructive actions, and the Compass North needle.
- **Layer Changed Violet** (`#7c3aed` Light / `#c084fc` Dark): Entities whose layer changed between revisions.

### Neutral
- **Pearl Tray** (`#eef0ec` Light / `#0e131b` Dark): Cushioned 8px workspace tray separating header, toolstrip, panels, canvas sheet, and command bar.
- **Elevated Surface** (`#ffffff` Light / `#151d29` Dark): Docked toolstrip, left workflow palette, right properties inspector, compass dial, and command bar.
- **Drafting Sheet** (`#fbfbf8` Light / `#0b0f16` Dark): Warm ivory (Light) and deep midnight slate (Dark) inset canvas matching WebGL2 3D clear colors seamlessly.
- **Mineral Hairline** (`#d9ddd5` Light / `rgb(255 255 255 / 0.09)` Dark): 1px structural boundaries replacing drop shadows.

### Named Rules
**The Renderer Parity Rule.** Every Diff color badge, pin, and legend in the DOM must match the Rust `CADV` and PDF vector renderer hues so engineers never translate between two color vocabularies.
**The Chrome Quarantine Rule.** Decorative color never enters headers, trays, or inactive rows; chromatic ink signals only active state, geometry deltas, layer identity, or defect classification.

## Typography

**UI Face:** Self-hosted variable `"Public Sans"` (`400`–`700`, `web/fonts/public-sans-latin*.woff2`, embedded in `cad serve` and cached immutable in WASM) with Korean fallbacks (`"Pretendard"`, `"Apple SD Gothic Neo"`, `"Noto Sans KR"`, `"Malgun Gothic"`, `system-ui`, `sans-serif`) strictly ordered after Latin so Windows never falls back to coarse CJK Latin glyphs.
**Data & Command Face:** `"Cascadia Mono"`, `Consolas`, `ui-monospace`, `monospace` with tabular numerals strictly for coordinates, AutoCAD command aliases, takeoff schedules, and revision counts.

### Hierarchy
- **Start Heading** (`600`, `22px`, `1.25` line-height, `-0.02em` tracking): Direct task heading on the `Start` tab inside the drafting sheet.
- **Panel Heading** (`600`, `12px`, `1.4` line-height): Sticky tinted headers (`Quantity Takeoff`, `Block Attributes`, `Search Drawing`, `Text & Dimension Changes`).
- **UI Body** (`400`/`500`, `12.5px`, `1.44` line-height): Primary controls, tab titles, ledger entries, and form labels.
- **Mono Data & Controls** (`500`/`600`, `11px`, `1.2` line-height): Strict `11px` floor across all functional badges, aliases, table headers, coordinates, and status controls.

## Layout

- **Desktop Header (`> 1180px`):** Balanced 3-track CSS grid (`minmax(0, 1fr) auto minmax(0, 1fr)`) at `48px` height keeping the segmented workflow switcher dead-center while inactive document tabs gracefully compress (`min-width: 72px`) and the active tab stays unclipped (`flex: 0 0 auto`).
- **Workspace Tray:** `8px 10px 7px` cushioned padding with `8px` vertical/horizontal gaps separating the `38px` docked toolstrip, `<main>` split workspace (`292px` left palette, `minmax(0, 1fr)` drafting sheet, optional `260px` right inspector), `34px` docked `Command:` bar, and `26px` bottom AutoCAD status bar.
- **Responsive Breakpoints:**
  - `≤ 1180px`: `.topbar` wraps cleanly with `#side-tabs` spanning full width below document tabs and utility actions; `<kbd>` alias hints hide inside the toolstrip.
  - `≤ 900px`: `.toolstrip` wraps cleanly onto two aligned rows (tools + contextual Diff bar), `<main>` stacks the drafting sheet above the `36%` bottom palette, and `Start` collapses cleanly from 2 columns to 1 column.
  - `≤ 560px`: Tool buttons compact to `29px` icons, workflow count badges and brand mark tuck away, maintaining `0px` horizontal overflow at `390×844`.

## Elevation & Depth

Tonal layering and 1px hairline borders carry 90% of spatial hierarchy; shadows remain whisper-quiet structural lifts rather than dramatic floating clouds.

- **Card Shadow (Light):** `0 1px 3px rgb(27 41 59 / 0.05)` on toolstrip, panels, and command bar (`inset 0 1px 0 rgb(255 255 255 / 0.04)` in Dark mode).
- **Canvas Shadow (Light):** `0 1px 4px rgb(27 41 59 / 0.06)` framing the inset drafting sheet.
- **Compass Elevation:** `0 2px 8px rgb(27 41 59 / 0.10)` Light / `0 3px 10px rgb(0 0 0 / 0.45)` Dark on the 48×48 top-right 2D compass dial.
- **Popover / Dialog Elevation:** `0 12px 32px rgb(27 41 59 / 0.16)` Light / `0 12px 32px rgb(0 0 0 / 0.55)` Dark for `#export-menu`, `#cmd-palette`, and `#feedback-dialog`.

**The Zero-Flash Theme Rule.** Theme transitions disable button color transition durations for a single reflow frame (`.no-theme-transition`) so dark/light toggles snap atomically without white buttons lagging behind the dark canvas.

## Shapes

- **10px** rounded inset drafting sheet (`.canvas-area`) and docked workspace panels (`#sidebar`, `#inspector`).
- **8px–9px** rounded horizontal bars (`.toolstrip`, `.wf-seg`, `.cmdbar`, `.start-action`, `.sample-item`).
- **6px–7px** chamfered interactive controls (buttons, tabs, inputs, layout tabs, workflow segments).
- **50%** reserved strictly for circular spatial instruments (`#compass`, numbered Diff jump badges `.jump-num`, and on-canvas `.diff-pin` markers).

## Components

- **Satin Header & Workflow Switcher:** Recessed translucent track (`rgba(9,15,24,0.36)`) holding `Layers`/`Parts`, `Diff`, `Takeoff`, `Attrs`, `Search`, and `Inspect`. Active segment flips to crisp solid white (`#ffffff` / `#1b293b` ink) in Light and elevated slate (`#223047` / `#eef3f9`) in Dark; disabled tabs remain legible muted cool-slate (`rgb(192 208 228 / 0.62)`).
- **Docked AutoCAD Toolstrip:** Solid `38px` elevated card replacing floating docks. Active tool uses solid `--accent` fill; toggle switches (`Grid`, `Edges`) use subtle `--accent-tint` with `--accent-tint-bd` border; inline `#defect-bar` expands seamlessly inside the bar when Inspect mode is active.
- **Numbered Revision Ledger & On-Canvas Callout Pins:** Circular numbered badges (`1`–`N`) in `#change-list` pair 1:1 with clickable SVG `.diff-pin` circles anchored on the 2D canvas; selecting either highlights and flies to the corresponding text or dimension change.
- **2D Satin Compass Ring:** `48×48px` circular dial pinned top-right (`14px` inset) on 2D drawings only; drag around ring for continuous rotation, click when rotated to reset `0°` or at `0°` to step `90°`, keyboard accessible (`Enter`/`Space`).
- **Docked AutoCAD Command Bar:** Always-visible `34px` bar directly above `.statusbar` executing AutoCAD aliases (`DI`, `ZE`, `LA`, `R`, `ROT0`, `G`, `MODEL`, `LAYOUT`, `DIFF`, `TAKEOFF`, `FIND`, `ATTRS`, `OPEN`, `COMPARE`, `EXPORT`) on `Enter` with `ArrowUp` history recall and `Escape` blur back to canvas.
- **Start Workbench Tab:** Always-available `Start` tab inside the real CAD header opening a clean 2-column hairline-divided start workbench inside the inset sheet (file/compare/folder actions left, 5 real interactive sample workbenches right, zero nested cards).

## Do's and Don'ts

### Do:
- **Do** keep every functional UI string at `11px` or larger (`12px+` for body prose and descriptions) and use `Public Sans` before CJK fallbacks.
- **Do** preserve `1px` mineral borders, `6px`–`10px` chamfered radii, and flat tonal elevation across every new panel or control.
- **Do** route all new CAD actions through both visible toolbar/workflow controls and AutoCAD aliases in `COMMANDS` so `#cmd-bar-input` and `Ctrl+K` stay in sync.
- **Do** verify every UI change in both Nordic Drafting Light and Obsidian Atelier Dark at `1440×900` and `390×844` (`0px` horizontal overflow).

### Don't:
- **Don't** introduce floating frosted-glass docks, `999px` pill button groups, decorative eyebrow labels, middle-dot copy chains, or nested bordered cards inside `.canvas-area`.
- **Don't** fetch external CDN fonts, scripts, or images; keep all assets self-hosted under `web/` and embedded in `src/serve.rs` (`default-src 'self'`).
- **Don't** let inactive tabs clip the active drawing tab or let horizontal overflow silently slice header or toolstrip controls on narrow viewports.

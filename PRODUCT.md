# Product

<!-- impeccable:product-schema 1 -->

## Platform

web

## Users

- **Primary:** Architecture, civil, structural, and MEP engineers reviewing DWG/DXF drawing revisions, verifying dimensional and text changes, running quantity takeoffs, and checking block attributes or sheet folders — alongside general CAD users opening DWG/DXF/STL/STEP files quickly without installing desktop CAD.
- **Secondary:** Field/bridge inspection engineers marking defects with site photos on drawings and exporting A4 DOCX/PDF inspection reports.

## Product Purpose

BiteFoundry CAD is a local browser-side and desktop-served CAD workstation for inspecting, comparing, measuring, taking off quantities from, and marking up real-world engineering drawings (`DWG` R2000–R2018, `DXF`) and 3D models (`STL`, `STEP`, `IGES`) with zero server upload. Success means an AutoCAD-fluent engineer can open a drawing and immediately operate it without tutorials, while discovering BiteFoundry's engineering extras (Revision Diff, Quantity Takeoff, Block Attributes & Multi-sheet Search, Defect Markup, 3D Orbit/Measure, and Vector PDF/Excel/DOCX export) within seconds.

## Positioning

Pure-Rust WebAssembly CAD engine (`unsafe_code = "forbid"`) running 100% locally in the browser and identically through local `cad serve`: authentic AC1032 DWG parsing, Model Space + Paper Space layouts, semantic text/dimension + geometric Revision Diff, deduplicated Quantity Takeoff, cross-sheet block attribute register, non-destructive model-space defect markup with IndexedDB persistence, 3D STL/STEP/IGES viewing, and direct vector PDF / 6-sheet Excel / A4 DOCX export — with zero server upload and zero cloud lock-in.

## Operating Context

- **Where & when:** Engineering office workstations, review meetings, dual-monitor setups, laptops, and field tablets/phones under both bright office/site daylight and dim review environments.
- **Mental model & rituals:** AutoCAD desktop muscle memory — command aliases (`ZE`, `DI`, `R`, `G`, `LA`, `MODEL`, `LAYOUT`, `FIND`), bottom-left `Model` / Paper Space layout tabs, top-right compass ring for 2D orientation, bottom status bar with live world coordinates, `GRID`, `OSNAP`, drawing units (`mm`/`cm`/`m`/`in`/`ft`), and rotation indicator.
- **First-entry Start experience:** Opening `bitefoundry.dev/cad/` with no file loaded acts like AutoCAD's Start tab inside the real CAD workspace shell — immediate file/folder/compare opening and one-click sample workflows, not a marketing landing page.
- **Same UI everywhere:** Zero-bundler vanilla HTML/CSS/ES-modules shared identically between static WASM deployment (`bitefoundry.dev/cad/`) and embedded `cad serve`.

## Capabilities and Constraints

- **Supported formats:** 2D `DWG` (R2000–R2018), `DXF` (Model Space + Paper Space layouts, CP949/UTF-8, AutoCAD control codes `%%c`/`%%d`/`%%p`/`\U+XXXX`); 3D `STL`, `STEP`/`STP`, `IGES`/`IGS`.
- **Core CAD operations:** 60fps pan/zoom/rotate (90° button, `Alt+drag`, top-right compass ring), OSNAP endpoint/midpoint distance & polygon area measurement (`DI`), layer filter/toggle/isolate, entity pick & property inspection, unit override, command palette (`Ctrl+K`) + AutoCAD command aliases, Model/Paper Space layout switching.
- **BiteFoundry engineering workflows:**
  1. **Revision Diff:** 2-drawing overlay (Added / Removed / Modified / Layer Changed), clickable Text & Dimension change list, Change Area stepper, Swap old/new, Diff Overlay PDF & 6-sheet Diff Excel.
  2. **Quantity Takeoff:** Per-layer deduplicated length & net area + block placement counts, click-to-isolate layer, Takeoff Excel.
  3. **Block Attributes & Folder Search:** Multi-sheet folder scan, per-block attribute register with cross-sheet jump (including Paper Space title blocks), full-text search across drawings, Attributes Excel.
  4. **Defect & Design-Review Markup:** 8 facility defect kinds (Crack, Micro-crack, Spalling, Delamination, Leakage, Efflorescence, Rebar Exposure, Scaling) plus 3 design-review kinds (RFI, Design Review, Drawing Lint), Line/Area/Point geometry in world coordinates, site photos, Undo/Redo, IndexedDB auto-save + JSON export/import, A4 DOCX & PDF reports.
  5. **3D Viewer:** Orbit/pan/zoom, edge overlay, orthographic/isometric view presets (`Iso`, `Top`, `Front`, `Right`), 3D distance measurement, volume/surface-area readout.
  6. **Export suite:** Diff Overlay PDF, Diff & Takeoff Excel, Quantity Takeoff Excel, Block Attributes Excel, Vector Drawing PDF, Inspection Report DOCX/PDF, Defect JSON.
- **Strict technical constraints:**
  - Zero external CDN dependencies or third-party runtime assets (`default-src 'self'`, strict CSP); self-hosted/system fonts only.
  - Zero server upload in browser mode; identical HTML/CSS/JS served by both Cloudflare Workers WASM bundle and `cad serve` (`include_str!`).
  - Full Dark and Light theme support (both crisp and high-contrast for CAD linework).
  - English default UI with instant Korean (`한국어`) language toggle.
  - Responsive behavior down to mobile (`390×844`) with zero horizontal overflow.

## Brand Commitments

- **Product name:** BiteFoundry CAD (part of the BiteFoundry suite at `bitefoundry.dev/cad/`).
- **Voice:** Direct, technical, concise engineering language — no marketing fluff, no AI-generated buzzwords, no decorative filler.
- **Existing assets:** Local SVG favicon ([web/favicon.svg](web/favicon.svg)), self-hosted Korean drawing font (`web/fonts/cad-kr.ttf`), real sample fixtures (`demo-office-rev1/2.dxf`, `sample-bridge-pier.dxf`, `demo-sheets/`, `Ground.dwg`, `demo-bracket.step`).

## Evidence on Hand

- Real interactive samples bundled in `web/samples/`:
  - Revision diff (`demo-office-rev1.dxf` vs `demo-office-rev2.dxf` — Added 3, Modified 14, 4 text/dim changes, 2 change areas)
  - Bridge inspection (`sample-bridge-pier.dxf` + pre-authored defects & markup JSON)
  - 3-sheet architectural/structural folder (`A-101_1F.dxf`, `A-102_2F.dxf`, `S-201_PIER.dxf` with `TITLE_BLOCK` Paper Space layouts)
  - Real DWG (`Ground.dwg`, 26 layers)
  - 3D STEP (`demo-bracket.step`)
- Do not invent customer counts, testimonials, pricing, or external benchmarks.

## Product Principles

1. **AutoCAD muscle memory first:** An engineer who knows AutoCAD should know where commands, layouts, coordinates, compass, and layers live on the first second.
2. **Differentiators visible, never buried:** Revision Diff, Quantity Takeoff, Block Attributes, Defect Inspection, and Export should announce themselves cleanly as first-class engineering workflows without turning the viewport into a cluttered dashboard.
3. **Canvas owns the screen:** The engineering drawing or 3D model is the primary object; chrome stays flat, crisp, restrained, and subordinate to linework.
4. **Honest precision over SaaS polish:** Flat 1px drafting borders, tabular numbers, clear active/disabled/unsaved states, and zero glassmorphism, decorative pills, or marketing chrome.
5. **Local-first transparency:** Works identically offline in WASM and on `cad serve`, keeping file privacy and persistence states explicit.

## Accessibility & Inclusion

- Full keyboard navigation for command palette/aliases, tabs, layout strip, compass (`Enter`/`Space`), and toolbar actions with visible `:focus-visible` outlines.
- ≥4.5:1 text contrast in both Dark and Light themes, `prefers-reduced-motion: reduce` support, and full EN/KO localization.

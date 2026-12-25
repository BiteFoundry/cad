---
version: 1
slug: "web-index-html"
primary_target: "web/index.html"
related_targets: ["web/styles.css","web/app.js","web/i18n.js"]
---

# Surface Brief — BiteFoundry CAD Workstation

- **Scope:** Full web CAD workstation (`web/index.html`, `web/styles.css`, `web/app.js`, `web/i18n.js`) shared identically between static browser WASM (`bitefoundry.dev/cad/`) and local `cad serve`.
- **Mode:** Operate
- **Audience:** Architecture, civil, structural, and MEP engineers reviewing DWG/DXF revisions, running quantity takeoffs, inspecting block attributes/folders, marking field defects, and viewing 3D STEP/STL models alongside general AutoCAD-fluent users.
- **Job:** Open drawings or 3D models immediately inside an AutoCAD-fluent workstation, navigate with desktop muscle memory (command bar/aliases, Model/Layout tabs, top-right compass, OSNAP/Grid status), and discover BiteFoundry engineering workflows (Diff, Takeoff, Attrs, Inspect, 3D, Export) within one second.
- **Constraints:** Zero external CDN dependencies, strict `default-src 'self'` CSP, zero server upload, full Light & Dark themes, EN default + KO toggle, 0px horizontal overflow down to 390x844 mobile, 100% parity with existing Rust/WASM APIs and tests.

## Direction contract

- **THESIS:** Replace the generic monochrome SaaS floating-dock viewer with a precision-crafted AutoCAD-fluent engineering workstation (**Nordic Drafting**) that pairs a satin slate-indigo header, soft-inset drafting surfaces, and an always-visible docked AutoCAD command bar with one-glance workflow tabs for Revision Diff, Quantity Takeoff, Block Attributes, Defect Inspection, and 3D models.
- **OWN-WORLD:** Committed satin slate-indigo top frame (`#1b293b`–`#1f2f44`) anchoring warm pearl-stone workspace trays (`#eef0ec`), elevated white 10px-inset drafting sheets (`#fbfbf8`), 6px chamfered controls, hairline mineral borders (`#d9ddd5`), self-hosted `Public Sans` technical grotesque UI typography, indigo-cobalt active controls (`#3b5ccc`), Rust renderer-matched Light Diff semantics (`#1d5bd6` cobalt Added, `#c2590a` burnt-amber Modified matching `src/render.rs` and `src/pdf.rs`), and a paired Obsidian Atelier dark mode (`#0e131b` / `#151d29` / `#0b0f16` with `#5b9cf6` cobalt and `#f0b248` amber). Zero floating frosted pills, zero eyebrow labels, zero middle-dot chains.
- **STORY:** An engineer lands inside a live CAD workspace (`Start` tab active inside the real chrome), opens their own DWG/DXF/STEP/STL or launches one of five real sample workflows, immediately recognizes AutoCAD commands, layout tabs, coordinates, and compass, switches between View/Diff/Takeoff/Attrs/Inspect/3D from the header segmented bar, clicks numbered change rows to fly straight to revisions, and exports vector PDF, Excel, or DOCX locally.
- **FIRST VIEWPORT:** 48px satin slate-indigo header (BF CAD mark, Start + open document tabs + open trigger on left; segmented workflow bar `View | Diff | Takeoff | Attrs | Inspect | 3D` centered; Unit selector, primary Export CTA, EN/KO, and Light/Dark toggle on right), 38px elevated AutoCAD drafting & contextual action bar, cushioned workspace tray holding a 276px rounded-10px left ledger/palette card beside an unobstructed 10px-inset drafting sheet with top-right satin compass ring (and optional right inspector card), a docked 34px AutoCAD `Command:` input bar, and a 24px bottom status strip with `Model` / Paper Space layout tabs on the left and live coordinates, Grid, OSNAP, rotation, and Local WASM status on the right.
- **FORM:** Nordic Drafting (refined hybrid of ISO 5457 Blueprint Ledger #1 and ISOM Course & Terrain, evolved from `nordic-hybrid.html` chosen by user on round 2), seed:ab25709ae1aaefb0.
- **FINISH:** unreviewed and undocumented is unfinished; this build ends with the finish review, the verdict, DESIGN.md, and every shipping raster carrying its provenance

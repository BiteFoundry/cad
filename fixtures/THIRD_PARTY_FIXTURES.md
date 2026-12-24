# Third-Party Open-Licensed CAD Test Fixtures

All external drawings in `fixtures/open/` are sourced from repositories with verified permissive licenses:

| Directory | Upstream Repository | License | Contents |
|---|---|---|---|
| `open/contoso-cc0/` | `https://github.com/Azure-Samples/am-creator-indoor-data-examples` (`Drawing Package 2.0/Sample - Contoso Drawing Package.zip`) | **CC0-1.0** | Real AutoCAD 2020 multi-floor architectural floor plans (`Ground.dwg`, `Level_2.dwg`) |
| `open/acadsharp-mit/` | `https://github.com/DomCR/ACadSharp` (`samples/`) | **MIT** | Multi-version DWG (`AC1015` R2000 – `AC1032` R2018) + identical ASCII/Binary DXF pairs |
| `open/ezdxf-mit/` | `https://github.com/mozman/ezdxf` (`examples_dxf/`, `examples/edgeminer/`, `integration_tests/data/`) | **MIT** | Clockwise-arc HATCH, HATCH islands/issues, nested blocks + dimensions, closed arc loops, large vector geometry, Unicode DXF |
| `local/sample-bridge-pier.dxf` | Local BiteFoundry `wishket-demos/bridge-inspection-mvp` | **MIT** | Synthetic bridge pier inspection drawing |
| `synth/` | Generated deterministically by `cad spike` | **MIT** | Ground-truth torture tests (nested INSERT/MINSERT, bulge ±1, HATCH with hole, Korean CP949/UTF-8/`\M+3`/`\U+`, 100k-entity benchmark) |

# Third-Party Open-Licensed CAD Test Fixtures

All external drawings in `fixtures/open/` are sourced from repositories with verified permissive licenses:

| Directory | Upstream Repository | License | Contents |
|---|---|---|---|
| `open/contoso-cc0/` | `https://github.com/Azure-Samples/am-creator-indoor-data-examples` (`Drawing Package 2.0/Sample - Contoso Drawing Package.zip`) | **CC0-1.0** | Real AutoCAD 2020 multi-floor architectural floor plans (`Ground.dwg`, `Level_2.dwg`) |
| `open/acadsharp-mit/` | `https://github.com/DomCR/ACadSharp` (`samples/`) | **MIT** | Multi-version DWG (`AC1015` R2000 – `AC1032` R2018) + identical ASCII/Binary DXF pairs |
| `open/ezdxf-mit/` | `https://github.com/mozman/ezdxf` (`examples_dxf/`, `examples/edgeminer/`, `integration_tests/data/`) | **MIT** | Clockwise-arc HATCH, HATCH islands/issues, nested blocks + dimensions, closed arc loops, large vector geometry, Unicode DXF |
| `local/` | Synthetic drawings and 3D meshes authored for this repository (`demo-office-rev1/2.dxf`, `sample-bridge-pier.dxf`, `demo-sheets/*.dxf`, `demo-multi-sheet.dxf`, `demo-schedule-table.dxf`, `demo-bracket.stl`) | **MIT** | Synthetic office, multi-sheet layout, bridge pier inspection, Model Space multi-frame (three `FRAME_A1` sheets with three `cad lint` findings), drawn Korean schedule (배근표 and 창호일람표 for `cad tables`), and asymmetric L-bracket 3D STL demo fixtures |
| `synth/` | Generated deterministically by `cad spike` | **MIT** | Ground-truth torture tests (nested INSERT/MINSERT, bulge ±1, HATCH with hole, Korean CP949/UTF-8/`\M+3`/`\U+`, 100k-entity benchmark) |

---

## Upstream License Texts

### ACadSharp (`fixtures/open/acadsharp-mit/`)

```text
MIT License

Copyright (c) 2021 Albert Domenech

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.
```

### ezdxf (`fixtures/open/ezdxf-mit/`)

```text
MIT License

Copyright (c) 2020 Manfred Moitzi

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.
```

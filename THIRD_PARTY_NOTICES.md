BiteFoundry CAD — Third-Party Licenses & Notices
================================================

Trademarks
----------
AutoCAD and DWG are trademarks of Autodesk, Inc. This project is not affiliated
with or endorsed by Autodesk, Inc.


1. acadrust 0.6.9 (Mozilla Public License 2.0)
----------------------------------------------
  Author:     Hakan AK
  License:    MPL-2.0 (https://mozilla.org/MPL/2.0/)
  Repository: https://github.com/hakanaktt/acadrust
  Crate:      https://crates.io/crates/acadrust/0.6.9

  Used unmodified as a Rust dependency for DWG and DXF parsing in both native
  CLI/server builds and the browser WebAssembly build. Source code for
  acadrust 0.6.9 is available at the upstream repository and crates.io links
  above under the terms of the MPL-2.0.


2. occt-import-js 0.0.23 & Open CASCADE Technology (LGPL-2.1 + OCCT Exception)
------------------------------------------------------------------------------
  Used in the browser WebAssembly build as an isolated Web Worker module for
  client-side STEP and IGES import. Full LGPL-2.1 modification notice, exact
  upstream commit hashes, rebuild instructions, license texts, and
  corresponding source links are served alongside the vendor bundle at:
    ./vendor/occt-0.0.23-csp1/NOTICE.txt
    ./vendor/occt-0.0.23-csp1/license.occt-import-js.txt
    ./vendor/occt-0.0.23-csp1/license.occt.txt
    ./vendor/occt-0.0.23-csp1/OCCT_LGPL_EXCEPTION.txt


3. Fonts (SIL Open Font License 1.1)
------------------------------------
  - Public Sans (U.S. Web Design System):
    Copyright 2015 The Public Sans Project Authors (https://github.com/uswds/public-sans)
  - NanumGothic (Copyright (c) 2010, NHN Corporation, bundled as ./fonts/cad-kr.ttf
    in the web WASM distribution)
  Full SIL Open Font License 1.1 text: ./fonts/OFL.txt (web/fonts/OFL.txt).


4. Open-Licensed Sample & Test Drawings
---------------------------------------
  - Ground.dwg / Level_2.dwg: sourced from Azure Samples
    (https://github.com/Azure-Samples/am-creator-indoor-data-examples),
    licensed under CC0-1.0.
  - Test fixtures from ACadSharp (Copyright (c) 2021 Albert Domenech, MIT) and
    ezdxf (Copyright (c) 2020 Manfred Moitzi, MIT) are documented with full
    license texts in fixtures/THIRD_PARTY_FIXTURES.md.

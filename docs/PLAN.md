# `BiteFoundry/cad` 구현계획서 (v0.1 MVP — Rev 3)

```text
Goal: DWG/DXF 도면을 pure-Rust로 파싱·색인해 기하 Diff(벡터 PDF), 물량산출(XLSX), Canvas 2D 브라우저 뷰어 + 현장 결함 마크업(A4 DOCX/PDF), AI MCP 서버를 단일 바이너리 `cad`로 제공한다.
Size: Core 약 7,200줄 (Rust 약 6,050줄 + Web 약 1,150줄), 배선 포함 목표 ~10,800줄, 정지선 3× (~21,600줄). 테스트 코드 별도.
Don't: CAD 원본 파일 쓰기/편집, sqlite 캐시, TUI/네이티브 창, ironcalc 재계산, rstar 중복 도입, 다중 사용자 잠금/저널/복구 프레임워크, 1-caller 크레이트 분리, 임의 상한(재귀 깊이·서식 건수·해상도 캡·truncated 상태)·불필요 플래그/설정 스키마.
Done when: M1~M5 종료 기준을 모두 만족하고, 공개 실도면 19종(Contoso CC0 DWG 포함) + 합성 10만 엔티티 도면에서 정확도·성능 회귀 테스트(실제 assertion 기반)와 `cargo fmt`/`clippy -D warnings`/`test`/`deny`/`machete`가 통과한다.
Objections: 아래 6절에 기록(실측 근거 및 파일 경로 포함).
```

---

## 0. Phase 0 실측 확정 사항 (완료)

Phase 0 스파이크([`src/spike.rs`](../src/spike.rs), [`src/spatial.rs`](../src/spatial.rs))에서 공개 라이선스(`CC0-1.0` / `MIT`) 실도면 19종 + 합성 10만 엔티티 도면으로 아래 사항을 검증 완료했다.

- **파서**: `acadrust =0.6.9` (`default-features = false, features = ["parallel"]`) — 공개 실도면 **19/19 로드 성공(0 실패)**, `AC1015`/`AC1032` DWG↔ASCII DXF↔Binary DXF **163/163 엔티티 종류별 개수 일치** *(실제 기하 동치 검증은 M2 회귀 테스트 assertion에서 수행)*.
- **한글**: R2000 `ANSI_949` raw CP949, `\M+3xxxx`(EUC-KR), `\U+xxxx`, R2018 UTF-8, `MTEXT` 서식 제거(`parse_mtext(&value, true).to_plain_text()`) 전부 정상 복원.
- **기하**: 2단 중첩 `INSERT`(기준점·음수 미러·비균등 축척·90° 회전), `3×2 MINSERT`, `LWPOLYLINE` bulge ±1(호 길이 `π`, 면적 `π`), 구멍 뚫린 `HATCH`(10×10 − 2×2 = `96.0`), Paper Space 격리 통과. `sample-bridge-pier.dxf` 검산(`OUTLINE` 172.252002 m / 53.484 ㎡, `FOOTING` 12.300 ㎡) 일치.
- **성능 (`--release`)**:
  - `bench_100k.dxf` (10만 엔티티, 6.86 MB): 로드 **145.0 ms**, 28B `FlatBvh` 빌드 **18.71 ms** (노드 448 KiB / 인덱스 포함 총 ~839 KiB), 10% 줌 질의 **1.4 µs**
  - `contoso-cc0/Ground.dwg` (실제 AutoCAD 2020 25,569 엔티티): 로드 **22.5 ms**, BVH **5.32 ms**, 10% 줌 질의 **2.8 µs**
- **확정된 정책**:
  1. 브라우저 렌더러: **Astra안** — Rust `FlatBvh` 가시 영역 **바이너리 typed-array 스트림(`CADV`)** → **HTML5 Canvas 2D 배치 드로잉** + 드래그/핀치 중 CSS transform 60fps + 결함·선택·측정 **SVG 오버레이**.
  2. 단위 정책: `$INSUNITS == 0`인 입력은 기본 **`mm`** 가정(`--input-unit mm|cm|m|in|ft`로 입력 단위 강제 지정, `--out-unit mm|cm|m|in|ft`로 출력 환산 단위 지정).
  3. DOCX 보고서 현장 사진: 긴 변 **1600 px JPEG (quality 85)** 자동 리사이즈 후 임베드.

---

## 1. 패키지 구조 & 의존성

### 1.1 단일 Cargo 패키지 (Single Crate, Single Binary)

모든 모듈의 호출자가 `cad` 하나뿐이므로 워크스페이스 분할 없이 단일 패키지(`bin` + `lib`, `web/` SPA 정적 자산 `include_bytes!` 내장)로 구성한다.

```text
C:\Users\user\source\cad\
├── Cargo.toml
├── rust-toolchain.toml          # 1.99.1 (rustfmt, clippy)
├── deny.toml                    # MPL-2.0, bitefoundry-kit, bitefoundry-ooxml 허용
├── AGENTS.md
├── docs/PLAN.md
├── fixtures/
│   ├── THIRD_PARTY_FIXTURES.md  # CC0-1.0 / MIT 출처 명세
│   ├── open/                    # Contoso CC0 DWG, ACadSharp MIT, ezdxf MIT (18종)
│   ├── local/                   # sample-bridge-pier.dxf (교량 기준 도면)
│   └── synth/                   # 결정론적 테스트·10만 벤치 생성물
├── src/
│   ├── lib.rs                   # 공개 API re-export (통합 테스트용)
│   ├── main.rs                  # clap CLI 진입점
│   ├── model.rs                 # f64 CAD IR (Drawing, BlockDef, Entity, EffectiveStyle, Unit)
│   ├── load.rs                  # acadrust -> model 변환 (OCS, MTEXT, 스타일, 순환 블록 차단)
│   ├── geom.rs                  # bulge 원호·반전·비균등 축척, 로컬 좌표 면적, 평탄화, 픽 거리
│   ├── spatial.rs               # 28B FlatBvh + Affine2d + 지연 Block/MInsert 순회 + 정확한 bbox
│   ├── diff.rs                  # 기하 Diff 엔진 (단위 통일, 정규화, 해시 후보 + BVH/handle 매칭)
│   ├── takeoff.rs               # 물량산출 집계 + bitefoundry-xlsx 3단계 호출 출력
│   ├── pdf.rs                   # krilla 0.8 + cosmic-text 0.19 벡터 Diff PDF & A4 보고서 PDF
│   ├── render.rs                # tiny-skia 0.12 PNG + 스트리밍 SVG + CADV 바이너리 뷰포트 패커
│   ├── markup.rs                # 모델 좌표 .cad-markup.json 사이드카 I/O + ETag/직렬화 + 사진 리사이즈
│   ├── report.rs                # bitefoundry-docx A4 결함 보고서 생성 (레이아웃 + 비율 유지 이미지)
│   ├── serve.rs                 # bitefoundry-serve Axum 0.8 + SPA 인증 부트스트랩 + /api/* + /mcp
│   ├── mcp.rs                   # bitefoundry-mcp stdio(9도구) / HTTP(7읽기도구)
│   └── spike.rs                 # Phase 0 회귀/벤치 서브커맨드 유지
├── web/                         # Vite + React 19 + TS (bridge-inspection-mvp UI 계승)
│   ├── package.json
│   └── src/
│       ├── api/viewport.ts      # CADV 바이너리 파서(고정 TypedArray + 가변 DataView) + API 클라이언트
│       ├── canvas/CanvasView.tsx # Canvas 2D 스타일 배치 + evenodd 해치 + CSS transform 60fps 제스처
│       ├── canvas/MarkupOverlay.tsx # SVG 결함·선택·측정 오버레이 (모델 f64 좌표)
│       ├── panels/              # 레이어 토글, Diff 필터/점프, 물량 요약, 결함 Inspector
│       └── App.tsx
└── tests/
    ├── corpus_regression.rs     # 공개 19종 + 교량 검산 + 한글/기하/HATCH 스타일 assertion 회귀
    ├── diff_takeoff.rs          # Diff 경계/불변성 + XLSX 재파싱 검증
    ├── pdf_docx_report.rs       # PDF/DOCX 생성 + DocxDocument::open() 무결성 검증
    └── serve_mcp.rs             # Axum SPA 초기 로드/인증 + /api/viewport + /api/pick + If-Match 412 + MCP 테스트
```

### 1.2 검증된 의존성 목록 (`Cargo.toml`)

| 크레이트 | 버전 / 태그 | 활성화 feature | 용도 |
|---|---|---|---|
| `acadrust` | `=0.6.9` | `default-features = false`, `["parallel"]` | DWG/DXF 읽기 (`render` 끄고 wgpu 차단) |
| `bitefoundry-runtime` | `git tag = "v0.15.6"` | `default-features = false`, `["cli", "desktop"]` | `path_scope`, `write_atomic_no_follow`, `open_external_url`, `sanitize_filename` |
| `bitefoundry-mcp` | `git tag = "v0.15.6"` | 기본 | stdio JSON-RPC 2.0 MCP, `McpHandler::call_tool_response`, `ToolCallResponse::with_image`, `--read-only` |
| `bitefoundry-serve` | `git tag = "v0.15.6"` | `["mcp"]` | Axum 0.8 `harden_router`(Host/CSRF/CORS/Bearer) + read-only `/mcp` |
| `bitefoundry-xlsx` | `git tag = "v0.20.3"` | `default-features = false` | 물량산출 `.xlsx` 생성 (`calc`·`tui` 제외) |
| `bitefoundry-docx` | `git tag = "v0.20.3"` | `default-features = false` | A4 결함 보고서 `.docx` 생성 (`tui` 제외) |
| `krilla` | `0.8` | `default-features = false`, `["raster-images"]` | 순수 Rust 벡터 PDF (`krilla::surface::Surface::set_stroke` / `draw_path` / `draw_glyphs`) |
| `tiny-skia` | `0.12` | `default-features = false`, `["std", "simd", "png-format"]` | 도면 크롭 PNG / MCP 이미지 / `cad render` |
| `cosmic-text` | `0.19` | 기본 | 한글/영문 텍스트 shaping → `krilla::surface::Surface::draw_glyphs` & `tiny-skia` |
| `image` | `0.25` | `default-features = false`, `["jpeg", "png"]` | 현장 사진 긴 변 1600 px JPEG 리사이즈 |
| `base64` | `0.22` | 기본 | `ToolCallResponse::with_image("image/png", png_base64)` 인코딩 |
| `axum` / `tokio` | `0.8` / `1` | `rt-multi-thread`, `net`, `macros`, `signal` (`axum`: `multipart` 포함) | `cad serve` HTTP + 사진 업로드 + `cad mcp` |
| `clap`, `serde`, `serde_json`, `smol_str` | 최신 락 | `clap/derive`, `serde/derive`, `serde_json/float_roundtrip`, `smol_str/serde` | CLI, 정확한 `f64` JSON 왕복, 저할당 문자열 |
| `anyhow`, `foldhash`, `sha2` | 최신 락 | 기본 | 에러, 저할당 해시맵, 사이드카 ETag 해시 |

> **릴리스 프로파일**: `opt-level = 3`, `lto = "thin"`, `codegen-units = 1`, `strip = true` (전역 `opt-level = "s"` 금지).

---

## 2. 핵심 모듈 설계 & 데이터 계약

### 2.1 CAD 원본 IR & 로더 (`model.rs`, `load.rs`, `geom.rs`)

- **좌표 정책**: 모델 내부는 전량 **`f64` 모델 공간(`+Y` 위)** 유지. 측량 좌표(수억 mm) 도면에서도 면적은 **첫 정점을 뺀 로컬 좌표 `(p − p0)`**로 계산해 `f64` 소실 오차를 제거한다.
- **단위 (`Unit`)**: `$INSUNITS` 매핑(`1=in, 2=ft, 4=mm, 5=cm, 6=m`, 미지원/0은 기본 `mm` + `unit_assumed: true` 표시). `--input-unit`으로 입력 단위 강제, `--out-unit`으로 집계·측정 출력 단위 환산.
- **지원 엔티티 (`EntityKind`)**:
  - `Line { a, b }`
  - `Polyline { verts: Box<[(Point, f64)]>, closed: bool }` *(bulge 원본 보존)*
  - `Circle { center, radius }`
  - `Arc { center, radius, start_rad, end_rad }` *(CCW `[0, 2π)` 정규화)*
  - `Ellipse { center, major_axis, ratio, start_param, end_param }`
  - `Spline { degree, closed, control_points, weights: Option<Box<[f64]>>, knots, fit_points: Box<[Point]>, sampled: Box<[Point]> }` *(로더에서 rational weights·fit points를 반영해 정밀 샘플링 완료)*
  - `Hatch { style: HatchStyle, loops: Box<[HatchLoop]>, solid: bool, pattern: SmolStr, acadrust_area: Option<f64> }` *(`HatchStyle = Normal | Outer | Ignore` 보존!)*
  - `Text { pos, height, rotation, align: TextAlign, content: SmolStr, is_mtext: bool }` *(`MTEXT`는 `parse_mtext(&value, true).to_plain_text()` 평문, 줄바꿈 `\n` 유지)*
  - `Insert { block_idx: u32, origin, sx, sy, rotation, ocs: Affine2d, cols: u16, rows: u16, col_spacing, row_spacing }` *(지연 참조 — `acadrust::entities::Insert::explode` 미사용)*
- **유효 레이어 & 스타일 상속 (`EffectiveStyle`)**:
  - 블록 순회 시 `layer == "0"`인 내부 엔티티는 **상위 `INSERT`의 유효 레이어를 상속**하고, `ByBlock` 색·선폭·선종도 상위 `INSERT` 스타일을 재귀적으로 상속해 확정한다.
  - 확정된 `(effective_layer, rgba, lineweight_mm, linetype: Solid|Dashed|DashDot|Center|Hidden|Dot)`를 Diff·물량·렌더·픽 4곳이 **단일 진실(SSOT)**로 공유한다.
- **bulge · 반전 · 비균등 축척 수학 계약 (`geom.rs`)**:
  1. **경로 역순(`reverse_polyline`)**: bulge는 시작 정점에 귀속되므로, 역순 시 새 출발 정점 `i'`의 bulge는 원래 이전 세그먼트의 부호 반전(`-orig_bulge`)으로 이동한다.
  2. **반사 변환(`det(A) < 0`)**: 유사변환(`|sx| == |sy|`)에서 `det(A) < 0`이면 모든 bulge 부호를 반전하고, CCW `Arc`는 변환 후 시작·끝 각도를 교환해 CCW를 유지한다.
  3. **비균등 축척(`|sx| != |sy|`)**: 원/호/bulge 세그먼트에 비균등 축척이 걸리면 원래 bulge를 재사용하지 않고 **타원호로 변환하거나 기하 오차 기준(chord error)으로 변환된 곡선을 적분·평탄화**한다.
  4. **폐합 면적**: 로컬 좌표(`p - p0`)에서 shoelace + bulge 활꼴 보정을 계산한 뒤 `|det(A)|`를 **단 한 번** 곱한다.
- **로더 필수 규칙 (`load.rs`)**:
  1. DWG는 `DwgReadOptions::default().without_roundtrip_data()` 사용.
  2. Model Space는 `doc.model_space_entities()`만 순회.
  3. `acadrust`의 `Insert::bounding_box()`(삽입점만 반환)와 `LwPolyline::bounding_box()`(정점만 사용, bulge 돌출 누락)를 **신뢰하지 않고**, `geom.rs`에서 원호/bulge 극점과 하위 블록·`MINSERT` 전체 범위를 바닥부터(bottom-up) 직접 계산한다.
  4. 블록 재귀 탐색 시 **활성 조상 방문 스택(cycle stack)**으로 순환 참조만 차단(임의 깊이 캡 없음; 순환 블록명은 `skipped_cycles`에 기록).
  5. 미지원 엔티티는 `skipped_types: BTreeMap<SmolStr, usize>`에 집계해 `cad info`에서 표시.
  6. OCS(`normal != +Z`)는 Arbitrary Axis Algorithm으로 2D 변환 행렬에 합성.

### 2.2 공간 인덱스 & 지연 블록 순회 (`spatial.rs`)

- **정확한 `INSERT`/`MINSERT` 셀 변환 계약** (배열 간격 `dc, dr`에는 `INSERT`의 축척 `S`를 곱하지 않음):
  ```text
  world(p) = parent( origin + R(rot) · ( [col·dc, row·dr] + S(sx, sy) · (p − base) ) )
  ```
  *(OCS가 있을 경우 블록/인스턴스 변환에 합성)*
- **배열 후보 범위 계산**:
  - `parent · translate(origin) · R(rot)`의 역변환으로 `view`를 회전 전 배열 좌표계로 옮긴 뒤, 축척된 블록 bbox(`S · (block_bbox − base)`)와 비교해 교차하는 `(col, row)` 구간만 순회 (음수 간격 `dc < 0`/`dr < 0` 및 0 간격 안전 처리).
- **회전 시 LOD 보정**:
  - `min_extent`를 블록 로컬 좌표로 넘길 때 `max(|sx|, |sy|)` 대신 합성 선형변환 `[[a, b], [c, d]]`의 **최대 절대 행합 `max(|a|+|b|, |c|+|d|)`**으로 나눠 회전으로 인한 과도한 컬링을 방지한다.
- **개별 후보 재검사**:
  - `FlatBvh::query()`는 교차 리프의 전체 인덱스를 반환하므로, 호출자가 각 엔티티의 실제 `f64` bbox(뷰포트) 및 정밀 점-도형 거리(픽)를 반드시 재검사한다.
- **LOD 범위 제한**: `min_extent > 0`은 화면 뷰어/래스터 전용. Diff·물량·벡터 PDF는 항상 `min_extent = 0.0` 또는 원본 직접 순회.

### 2.3 기하 Diff 엔진 (`diff.rs`)

- **단위 & 허용오차**: `old`를 `new`의 단위로 환산. 기본 물리 허용오차는 **`1.0 mm`**를 비교 도면 단위로 환산한 값(`--tol` 지정 시 비교 단위 그대로 사용).
- **가상 전개 (Flat Leaf Stream)**: 두 도면의 Model Space + `Insert`/`MInsert`를 `Affine2d`와 유효 레이어/스타일로 전개한 리프 목록 생성. 각 리프는 **`(instance_path, col, row, entity_handle)` 복합 키**를 가져 블록 내부 handle 충돌을 방지한다.
- **전 지원 엔티티 정규화 규칙**:
  - `Line`: 끝점 사전순 정렬(`a <= b`).
  - `Polyline` (open): 양방향 중 사전순 작은 방향 선택(역순 시 B2 bulge 반전 규칙 적용).
  - `Polyline` (closed): 사전순 최소 정점으로 회전 + CCW 통일(역순 시 bulge 반전).
  - `Circle` / `Arc` / `Ellipse`: 중심·반지름·축·각도 `[0, 2π)` 정규화.
  - `Spline`: `sampled` 점열 정규화(열림/닫힘 규칙 동일).
  - `Hatch`: `HatchStyle` + 루프들을 개별 정규화 후 루프 사전순 정렬(루프 순서 독립 비교).
  - `Text`: `(pos, content.trim(), height, rotation)` 모두 비교(회전·높이 변경 감지).
- **정확한 2단계 매칭 + 핸들 추적**:
  1. **Pass 1 (해시 후보 생성 + 실거리 검증)**: 양자화 키는 **후보 생성용**으로만 쓰고, 반드시 **동일 유효 레이어**와 **실제 물리 허용오차(`tol`)**를 검증해 통과한 쌍만 1:1 소비(`Unchanged`). 위치·크기는 거리 `tol`, 원호 각도는 `tol / radius`, 동일 현의 bulge 편차는 **`현 길이 × |Δbulge| / 2 <= tol`**(일반 경우 변환된 곡선의 실제 거리 오차 검증)로 비교.
  2. **Pass 2 (BVH 근접 매칭 — 경계 버킷 분할 완전 해소)**: Pass 1 미일치 항목을 `new` 미일치 BVH(`tol` 확장)에서 검색:
     - **1순위**: **같은 유효 레이어 + `tol` 이내 기하 일치** → **`Unchanged`** *(버킷 경계 분할 오판정 제거!)*
     - **2순위**: **다른 유효 레이어 + `tol` 이내 기하 일치** → **`LayerChanged`**
     - 동률 후보는 거리 오름차순 + 원래 인덱스 순으로 결정론적 1:1 소비.
  3. **Pass 3 (복합 핸들 추적)**: 여전히 남은 미일치 중 동일한 `(instance_path, col, row, handle)` 쌍이 존재하면(큰 이동·형상/텍스트 속성 수정) → **`Modified`**(`old_geom` + `new_geom` 쌍 보존).
  4. **잔여**: `old` 잔여 → **`Removed`**, `new` 잔여 → **`Added`**.
- **출력 (`DiffReport`)**: 요약 카운트, 레이어별 증감, `TakeoffDiff`(블록·연장·면적 Δ), 변경 구역 클러스터 bbox 목록(PDF 요약표 및 `/api/info` 점프용).

### 2.4 물량산출 & Excel 출력 (`takeoff.rs`)

- **집계 규칙**:
  - **블록 수량**: 지연 `Insert`/`MInsert` 재귀 순회로 `(block_name, effective_layer)`별 실제 배치 수 집계.
  - **레이어별 총연장**: `Line`, `Polyline`(bulge 원호 길이 `r·|θ|`), `Arc`, `Circle`, `Ellipse`, `Spline` 합산 (비균등 축척 변환 반영).
  - **면적**:
    - 닫힌 `Polyline`: 로컬 좌표(`p − p0`) shoelace + bulge 활꼴 × `|det(A)|`. 해치 없는 닫힌 도형은 레이어별 최외곽(`depth == 0`)만 합산해 중첩 외곽선을 이중 집계하지 않음(`geom::outermost_closed_area`).
    - `Hatch`: **`HatchStyle` (`Normal` / `Outer` / `Ignore`)**을 반영한 공용 루프 면적 계산 사용(`Outer`는 최외곽+1단 구멍만 차감, `Normal`은 포함 깊이 홀짝 교대, `Ignore`는 최외곽만 합산). `acadrust::entities::Hatch::area()`와 회귀 테스트로 교차 검증.
- **`bitefoundry-xlsx v0.20.3` 3단계 분리 호출** (`patch.rs` O(N²) 재파싱 회피):
  - `XlsxWorkbook::create_blank()` 생성 시 기본 존재하는 `Sheet1`을 `Summary`로 Rename한 뒤 나머지 시트(`Blocks`, `Layers_Length_Area`, Diff 시 단일 표 시트 `Block_Delta`·`Layer_Delta`, `cad diff --xlsx`는 `Changes`까지)를 추가해 3·5·6개 시트 구성.
  - **1단계 (`apply_in_memory`)**: 시트 Rename + `XlsxEdit::Sheet(SheetEdit::Add { sheet_id, .. })` 구조 편집.
  - **2단계 (`apply_in_memory`)**: 순수 `XlsxEdit::Set` 전용 배치 — 헤더·데이터 행을 Rust 계산 확정 값(`EditValue::Text` / `EditValue::Number`)으로 기록 (`ironcalc` 미사용). 데이터 행이 1개 이상인 합계 행은 `EditValue::Formula("=SUM(...)")` + `CalcDiff`의 캐시 값(`CalcCellUpdate`, `FormulaWriteMode::PreserveExisting`)으로 기록하고, 데이터가 없으면 리터럴 `0`.
  - **3단계 (`apply_edits_save(dst, edits, opts)`)**: 범위 `XlsxEdit::Format`(헤더 강조, `#,##0.000`, 테두리) + `XlsxEdit::Columns(AxisEdit::Resize { .. })` + `XlsxEdit::Freeze(PaneEdit::Freeze { .. })` 일괄 저장.
  - 검증: 테스트에서 `XlsxWorkbook::open()` 재파싱으로 시트 수·값·합계 검증.

### 2.5 벡터 PDF & 래스터/SVG 출력 (`pdf.rs`, `render.rs`)

- **벡터 PDF (`pdf.rs` — `krilla 0.8` 직접 드로잉)**:
  - `krilla-svg`/`resvg`/`usvg` 미사용. `Surface::set_stroke` → `Surface::draw_path` 및 `Surface::set_fill` (`FillRule::EvenOdd` — 다중 루프 해치 구멍 지원) → `Surface::draw_path`, 텍스트는 `cosmic-text 0.19` shaping + `fontdb` 캐시 → `Surface::draw_glyphs`.
  - 한글 폰트 우선순위: `Malgun Gothic` → `Apple SD Gothic Neo` → `Noto Sans CJK KR` → 시스템 sans-serif.
  - 용지 맞춤(`PageFit`: `a4`/`a3`/`letter`/`:landscape`/`:portrait`/`WxHmm`). 선폭 `(mm * 72.0 / 25.4).max(0.25)`.
  - **Diff 색상 규약**: `Unchanged` 회색 `#9CA3AF`(0.55), `Removed` 빨강 `#DC2626`, `Added` 파랑 `#2563EB`, `Modified` 주황 `#D97706`, `LayerChanged` 보라 `#7C3AED`.
  - 도곽·표제란·Diff 범례·변경 수량 요약 박스 포함.
- **래스터 PNG & 스트리밍 SVG (`render.rs`)**:
  - `tiny-skia 0.12` 래스터러(`FillRule::EvenOdd` 적용): 픽스맵 할당 시 바이트 크기 계산 후 `Vec::try_reserve_exact` + `Pixmap::from_vec`으로 OOM만 안전하게 오류 반환(임의 해상도 캡 없음).
  - 용도: `cad render` (`--png` / `--svg` 각각 독립 실행 가능), DOCX/PDF 결함 확대 크롭 PNG, MCP `cad_render_png`.

### 2.6 브라우저 Canvas 2D 뷰어 & `CADV` 바이너리 프로토콜 (`serve.rs`, `web/`)

#### `CADV` 바이너리 뷰포트 프로토콜 (`GET /api/viewport?min_x=&min_y=&max_x=&max_y=&px_w=&px_h=&layers=&mode=normal|diff`)

- 서버는 뷰포트를 **1.3× overscan** 확장하고 화면 렌더링 전용 LOD(`min_extent = world_per_pixel * 0.75`)로 `FlatBvh`를 질의.
- **4바이트 정렬 보장 Little-Endian `ArrayBuffer` (`Content-Type: application/octet-stream`)**:
  ```text
  Header (48 bytes, 8-byte aligned):
    magic:      [u8; 4] = b"CADV"
    version:    u16     = 1
    flags:      u16     (bit0 = diff_mode)
    origin_x:   f64     (뷰포트 원점 X — f32 떨림 차단)
    origin_y:   f64     (뷰포트 원점 Y)
    style_cnt:  u32
    seg_cnt:    u32     (모든 선분/평탄화 호/폴리라인/해치 외곽)
    fill_cnt:   u32     (다중 루프 해치 레코드 수)
    text_cnt:   u32     (화면 높이 >= 5 px 텍스트만)
    reserved:   u64

  Section 1 — Styles (style_cnt × 12 bytes, 4-byte aligned):
    rgba:       u32     (R,G,B,A)
    width_px:   f32
    dash_kind:  u8      (0=Solid, 1=Dashed, 2=DashDot, 3=Center, 4=Hidden, 5=Dot)
    diff_state: u8      (0=Normal/Unchanged, 1=Added, 2=Removed, 3=Modified, 4=LayerChanged)
    layer_id:   u16

  Section 2 — Segments (seg_cnt × 20 bytes, style_id 사전 정렬, 4-byte aligned):
    [x0: f32, y0: f32, x1: f32, y1: f32, style_id: u32]
    * 브라우저는 동일 ArrayBuffer 오프셋에 Float32Array(좌표 0..4) + Uint32Array(stride 5, offset 4) 뷰를 병용해 zero-copy 읽기.

  Section 3 — Multi-Contour Fills (fill_cnt records, DataView 읽기):
    style_id:   u32
    loop_cnt:   u32     (HatchStyle에 따라 선별된 외곽+아일랜드 루프 수)
    for each loop:
      vert_cnt: u32
      [x: f32, y: f32] × vert_cnt
    * 브라우저는 하나의 Path2D에 모든 루프 sub-path를 추가한 뒤 ctx.fill(path, "evenodd") 호출!

  Section 4 — Texts (text_cnt records, little-endian DataView 읽기):
    x: f32, y: f32, height: f32, rot_rad: f32,
    style_id: u32, align_flags: u8 (h_align 0..2, v_align 0..3), pad: [u8; 3],
    byte_len: u32, utf8_bytes[byte_len] (4바이트 패딩 불필요 — DataView 순차 파싱)
    * MTEXT `\n`은 height × 1.25 줄간격으로 다중 fillText 렌더링.
  ```
- **60fps 인터랙션 & 동일 가시성 픽**:
  - 드래그/휠/핀치 중 기존 `<canvas>` 비트맵에 CSS `transform: translate3d(...) scale(...)` 적용(16.7 ms 이내 60fps), 제스처 종료 시 `AbortController`로 `/api/viewport` 갱신.
  - `GET /api/pick?x=&y=&tol=&layers=&mode=normal|diff`는 `/api/viewport`와 **동일한 `layers`/`mode` 가시성 필터**를 적용해 숨긴 도형 선택을 방지.
  - `GET /api/info`에 레이어 목록, 단위, 바운딩 박스, Diff 모드 시 **변경 구역 점프 bbox 목록** 포함.
- **`cad serve --open` 인증 & Origin 부트스트랩 계약 (`bitefoundry-serve`)**:
  1. `127.0.0.1:0`(또는 지정 포트)에 `TcpListener`를 먼저 바인딩해 실제 `port`를 확정.
  2. 확정된 `http://127.0.0.1:<port>`를 `ServeOptions.allowed_origins`에 등록한 뒤 `HardenedServeConfig::from_options(&opts)`로 구성하고, 여기서 생성된 세션 Bearer 인증 정보를 SPA와 `harden_router`가 공유.
  3. **라우트 분리**:
     - 정적 SPA 진입점(`/`, `/assets/*`)은 `127.0.0.1` 루프백 전용으로 제공하되, `index.html` 응답에 세션 토큰을 메타 태그/부트스트랩 스크립트로 주입(외부 Origin은 `Host` 가드 + `Sec-Fetch-Site`로 차단).
     - `/api/*`와 `/mcp`는 전량 `bitefoundry_serve::harden_router` 통과(Host 가드 + Origin/CSRF 가드 + constant-time Bearer 검증). 브라우저 클라이언트는 모든 `/api/*` 요청에 `Authorization: Bearer <token>` 헤더 전송.

### 2.7 현장 결함 사이드카 & A4 보고서 (`markup.rs`, `report.rs`)

- **사이드카 경로 & 모델 좌표 스키마**: `<drawing_stem>.cad-markup.json`, 사진 디렉터리 `<drawing_stem>.cad-photos/`. 좌표는 **모델 공간 `f64` + 단위** 고정(정규화 좌표 금지).
- **외부 편집·동시 저장 충돌 보호 (ETag + 직렬화)**:
  - 사이드카 로드 시 파일 바이트의 `SHA-256` 해시를 `etag`로 계산해 브라우저에 반환 (`"etag": "<hex>"`, 파일 미존재 시 `null`).
  - 브라우저 저장(`PUT /api/markup`) 시:
    - 기존 파일 갱신: `If-Match: <etag>` 필수.
    - 최초 생성: `If-None-Match: *` 필수.
  - HTTP(`cad serve`)와 stdio(`cad mcp`)는 별도 프로세스이므로, 공용 저장 함수(`markup.rs`)가 **교체 대상과 분리된 고정 잠금 파일(`<drawing_stem>.cad-markup.lock`, Rust std `File::lock()`)**을 획득한 상태에서 **최신 파일 재읽기 → ETag 일치 검증 → `write_atomic_no_follow` 교체** 구간만 직렬화한다. 불일치 시 **HTTP `412 Precondition Failed`** (MCP는 conflict 오류) 반환 + 기존 파일 보존 + 새로고침 안내.
- **사진 업로드 & 경로 격리**:
  - `bridge-inspection-mvp`의 base64 Data URL 방식은 제거. 전용 **`POST /api/photos` (`multipart/form-data`, 라우트별 `DefaultBodyLimit::max(25 * 1024 * 1024)` 설정)**로 업로드.
  - 서버가 고유 파일명(`sanitize_filename` + `def_<id>_<short_hash>.jpg`)을 부여하고 `image` 크레이트로 **긴 변 1600 px 이하 JPEG(q=85)** 리사이즈 후 `<drawing_stem>.cad-photos/` 안에 저장.
  - 사진 교체 시 **새 사진을 먼저 저장 → 사이드카 JSON 교체 성공 후에만 구 사진 정리** (실패 시 기존 사진 유실 0).
  - 사이드카 읽기·보고서 생성 시 외부 JSON의 `photo_path`도 반드시 `<drawing_stem>.cad-photos/` 및 `PathScope` 내부인지 검증.
- **A4 보고서 (`report.rs` — `bitefoundry-docx v0.20.3` & `pdf.rs` 공용 `ReportData`)**:
  - **고정 표 생성 순서**: `DocEdit::SetPageSetup`(A4 `210 × 297 mm`, 좌우 여백 각 `15 mm` → 본문 가용 폭 `180 mm`) → `DocEdit::InsertTable` → `DocEdit::SetTableLayout` (`col_widths_dxa: Some(vec![5102, 5102])`, 각 90 mm) → `DocEdit::TableAddRow` → 셀 내부 문단 경로에 `DocEdit::InsertInlineImage`.
  - 이미지 삽입: **`80 × 60 mm` 박스 안에서 원본 종횡비(aspect ratio)를 유지해 `width_emu`/`height_emu` (`1 mm = 36,000 EMU`) 계산** — 세로 사진 찌그러짐 방지.
  - 전체 외관조사망도는 가로 폭 `176 mm` 이내 비율 유지로 삽입.
  - 테스트에서 `DocxDocument::open()` 재파싱으로 표·이미지 관계 무결성 검증.

### 2.8 CLI & AI MCP 인터페이스 (`main.rs`, `mcp.rs`)

#### CLI 서브커맨드
```sh
cad info <file> [--input-unit mm|cm|m|in|ft] [--json]
cad diff <old> <new> [--tol <num>] [--input-unit ...] [--out-unit ...] [--pdf out.pdf] [--xlsx delta.xlsx] [--json]
cad takeoff <file> [--input-unit ...] [--out-unit ...] [--xlsx out.xlsx] [--json]
cad render <file> [--png out.png] [--svg out.svg] [--width 1920] [--height 1080] [--theme dark|light|plotter]
cad serve <file> [--diff <old_file>] [--port 0] [--open] [--root <dir>]
cad report <file> [--markup <file.cad-markup.json>] [--docx out.docx] [--pdf out.pdf]
cad mcp [--root <dir>] [--read-only]
cad spike [--fixtures fixtures]
```
*(단, `cad render`는 `--png`와 `--svg` 중 하나 이상 필수, 각각 독립 실행 가능.)*

#### MCP 도구 9종 및 전송별 권한 정책

`McpHandler::call_tool_response`를 구현하며, `cad_render_png`는 `ToolCallResponse::from(output).with_image("image/png", png_base64)`로 이미지를 반환한다. 텍스트 응답은 `bitefoundry-mcp` 32,000자 상한에 맞춰 `limit`/`offset` 페이지네이션과 요약 집계를 기본 제공한다.

| 실행 방식 | 노출 도구 수 | 쓰기 도구(`cad_markup_add`, `cad_export`) |
|---|---:|---|
| `cad mcp` (stdio 기본) | **9개** | 허용 (`--root` 경계 + 원본 덮어쓰기 차단) |
| `cad mcp --read-only` (stdio) | **7개** | 거부 (`ReadOnlyPolicy`) |
| `cad serve` `/mcp` (HTTP 기본) | **7개** | 거부 (`bitefoundry-serve` 기본 read-only 정책 유지, 별도 HTTP 쓰기 플래그 미추가) |

- **읽기 7종**: `cad_info`, `cad_query`, `cad_measure`, `cad_diff`, `cad_takeoff`, `cad_render_png` (`with_image`), `cad_markup_list`
- **쓰기 2종** *(사이드카·결과물 전용, 원본 DWG/DXF 절대 수정 불가)*: `cad_markup_add`, `cad_export`

---

## 3. Anti-Defensive-Build 명세

### 3.1 모듈별 Core 라인 수 추정

| 모듈 | Core 추정 줄 | 비고 |
|---|---:|---|
| `model.rs` + `load.rs` | 850 | CAD IR, `acadrust` 변환, OCS, 유효 스타일, 순환 블록 스택 |
| `geom.rs` | 500 | bulge 호·반전·비균등 축척, 로컬 좌표 면적, 평탄화, 픽 거리 |
| `spatial.rs` | 450 | Phase 0 `FlatBvh`(완료) + 지연 `Insert`/`MInsert` 순회 + 정확한 bbox |
| `diff.rs` | 550 | 전 도형 정규화, 해시 후보 + 실거리 검증 + BVH/핸들 매칭 |
| `takeoff.rs` | 450 | 블록·연장·`HatchStyle` 면적 + `bitefoundry-xlsx` 3단계 분리 호출 |
| `pdf.rs` | 700 | `krilla` Surface 직접 드로잉 + `cosmic-text` 한글 + Diff 도곽/범례 + 보고서 PDF |
| `render.rs` | 650 | `tiny-skia` PNG + 스트리밍 SVG + `CADV` 바이너리 패커 |
| `markup.rs` + `report.rs` | 600 | 사이드카 ETag/직렬화 + 1600 px JPEG 리사이즈 + `bitefoundry-docx` A4 보고서 |
| `serve.rs` + `mcp.rs` + `main.rs` | 900 | Axum SPA 부트스트랩/API, MCP 9도구, CLI |
| `spike.rs` | 400 | Phase 0 회귀·벤치 러너 (완료) |
| `web/` (TS/React) | 1,150 | Canvas 2D 렌더러 + `bridge-inspection-mvp` 제스처/결함 SVG UI 이식 |
| **합계** | **7,200** | 배선 포함 목표 ~10,800줄 / **정지선 21,600줄 (테스트 제외)** |

### 3.2 Added guards

| Guard | Ordinary trigger (일반 사용에서 닿는 조건) | User sees |
|---|---|---|
| 파일 읽기·파서 오류 진단 | 손상/암호화/미지원 DWG·DXF 열기 | `cad: cannot read <path>: <원인>` (exit 1) |
| 단위 미지정 안내 | `$INSUNITS == 0` 도면으로 물량/Diff 실행 (예: Contoso DWG) | 기본 `mm` 적용 + 경고 1줄(`assumed mm; pass --input-unit to override`) |
| 순환 블록 참조 차단 | 자기 참조 블록이 포함된 도면 로드 | 해당 순환 `INSERT`만 생략하고 `cad info`에 블록명 표시 |
| 입력·복수 출력 경로 충돌 차단 | `cad diff a.dwg b.dwg --pdf a.dwg` 또는 `--docx out --pdf out` 실수 (정규화 경로 별칭 포함) | `output path collides with input or another output`, 기존 원본 보존 |
| 사이드카 ETag(`If-Match` / `If-None-Match`) + 별도 잠금 파일 직렬화 + 사진 선저장 | 브라우저 구버전 저장·`serve`/`mcp` 동시 저장·외부 편집·사진 교체 중 오류 | HTTP `412`(또는 MCP conflict) + 재로드 안내, 기존 마크업·사진 보존 |
| `PathScope` (`--root`) & `harden_router` + 사진 디렉터리 귀속 검증 | 작업 폴더 밖 경로 접근, 외부 사이트 CSRF, 인증 없는 `/api` 접근, 잘못된 `photo_path` | `path outside root` / HTTP `401`·`403` (정상 브라우저 SPA 접속은 부트스트랩 토큰으로 통과) |
| 미지원 엔티티 요약 집계 | `ACAD_PROXY_ENTITY`·`OLE2FRAME` 포함 도면 로드 | `cad info`에 `skipped: ...` 1줄 집계 |
| 픽스맵 크기/할당 실패 처리 (`try_reserve_exact`) | 메모리 한도를 넘는 극단적 PNG 크기 요청 | `image WxH too large to allocate` (임의 해상도 상한은 두지 않음) |

### 3.3 Left out, and the result

| v0.1 MVP 제외 항목 | 사용자가 경험하는 결과 |
|---|---|
| `sililand` 공용 2D 크레이트 선행 추출 | `sililand v0.13.0` 회귀 위험 0, `cad` 독립 빠른 출시 |
| CAD 원본 파일 쓰기/편집 (CLI & MCP) | 원본 DWG/DXF는 절대 수정되지 않음. 변경·결함은 사이드카와 결과물로만 남김 |
| `bitefoundry-sqlite` 캐시 | CLI 실행마다 도면을 다시 파싱 (10만 엔티티 145 ms). `cad serve`는 메모리 유지 |
| TUI 뷰어 & 네이티브 `winit` 창 | 도면 탐색은 `cad serve` 브라우저 탭 또는 `cad render --png` 사용 |
| WebGL 렌더러 | Canvas 2D + `CADV` 바이너리 스트림 + CSS transform으로 60fps 제공 |
| `ironcalc` Excel 수식 재계산 | 물량 XLSX 합계가 확정 숫자로 저장됨 (엑셀에서 셀 수정 시 합계 자동 변동 없음) |
| Paper Space / 레이아웃 뷰포트 / XREF / SHX / CTB | Model Space만 처리, 글꼴은 시스템 한글 폰트, 선폭은 엔티티/레이어 기준 |
| PDF 선택적 레이어 토글(OCG) | `krilla 0.8` 미지원 — Diff PDF는 색 겹침 1쪽 + 범례로 출력 |
| 자동 도면 좌표 정합(Registration) | 동일 좌표계 두 도면을 비교. 기준점이 다른 도면은 사전에 맞춰 입력 |
| 다중 사용자 잠금·작업 큐·복구 저널·플러그인·설정 파일 | 로컬 개인 작업(단일 머신 `serve`/`mcp` 간 사이드카 잠금 파일만 유지), 실패한 CLI 명령은 재실행으로 복구 |

---

## 4. 마일스톤 실행 로드맵 (M1 → M5)

**핵심 전략**: 1주차(M1~M2)에 **"두 도면을 넣으면 변경점 벡터 PDF + 물량 증감 XLSX가 나오는" 첫 포트폴리오 데모**를 완성하고, 2~3주차(M3~M5)에 **Canvas 2D 뷰어 + 현장 마크업 + A4 DOCX/PDF 보고서 + AI MCP**를 마감한다.

### M1. Core CAD IR + 정확한 계층 BVH + `cad info` (2일)
- **작업**: `model.rs`, `load.rs`, `geom.rs`, `spatial.rs`(bottom-up 블록 bbox + 회전 `MINSERT` + 행합 LOD), `main.rs` (`cad info [--json]`).
- **종료 기준**:
  - 공개 실도면 19종 전원 `cad info` 통과(실제 assertion 테스트).
  - 중첩 `INSERT`(음수 미러·비균등 축척·기준점), 회전 `MINSERT`(음수/0 간격 포함), OCS 반전 호, `bulge` 역순/반사, `(10⁸, 10⁸)` 측량 좌표 1×1 정사각형 면적 `= 1.0`, `hatches_1.dxf` 해치 `277`(`Outer = 69.099274`) 단위 테스트 통과.
  - `Layer 0` / `ByBlock` 유효 스타일 상속 테스트 통과.

### M2. 기하 Diff + 물량산출 + 벡터 PDF + XLSX (4일 — ★ 1차 포트폴리오 데모 완성)
- **작업**: `diff.rs`, `takeoff.rs` (`bitefoundry-xlsx` 3단계 분리 호출), `pdf.rs` (`krilla 0.8` Surface API + `cosmic-text 0.19`), `main.rs` (`cad diff`, `cad takeoff`).
- **종료 기준**:
  - 동일 도면 Diff → 변경 **0건** (`Ground.dwg` vs 자신, `sample-bridge-pier.dxf` vs 자신), 및 `AC1032.dwg` vs `AC1032_ascii.dxf` 기하 비교 검증.
  - 경계 버킷 분할(`0.45·tol` vs `0.55·tol` 동일 레이어 → `Unchanged`), 선분 방향 반전, 폐합선 시작점 회전(양·음 bulge 혼합), `LayerChanged`, `Text` 높이/회전 변경, 동일 handle 큰 이동(`Modified`), 중복 선분 개수 변경 테스트 전원 통과.
  - `sample-bridge-pier.dxf` 물량산출이 `OUTLINE` `172.252002 m` / `53.484 ㎡`, `FOOTING` `12.300 ㎡`와 일치하고, 생성 `.xlsx`가 `XlsxWorkbook::open()` 재파싱(정확히 3시트/Diff 4시트, `Sheet1` 잔존 0) 통과.
  - `cad diff Ground.dwg Level_2.dwg --pdf diff.pdf`가 한글 표제란·범례·`EvenOdd` 해치 포함 벡터 PDF를 **3초 이내** 생성.
  - `bench_100k.dxf` 물량 < 200 ms, 이미 열린 두 도면 Diff < 500 ms.

### M3. `cad serve` Canvas 2D 바이너리 뷰어 (4일)
- **작업**: `render.rs`(`CADV` 바이너리 패커 + `tiny-skia` PNG + 스트리밍 SVG), `serve.rs`(`bitefoundry-serve` SPA 토큰 부트스트랩 + `/api/info`, `/api/viewport`, `/api/pick`), `web/`(`CanvasView.tsx` `Float32Array`/`Uint32Array` + `DataView` 파서, `fill("evenodd")`, 레이어 토글, Diff 점프, 거리 측정 자).
- **종료 기준**:
  - `cad serve fixtures/open/contoso-cc0/Ground.dwg --open`에서 실제 브라우저 초기 페이지가 200으로 로드되고, 인증된 `/api/info`·`/api/viewport`·`/api/pick` 호출 성공(무토큰 `/api/*`는 401, 외부 Origin은 403).
  - `bench_100k.dxf` 및 `Ground.dwg`에서 드래그·휠·핀치 입력 프레임 **p95 ≤ 16.7 ms**, `/api/viewport` **< 20 ms**, `/api/pick` **< 5 ms**, 숨긴 레이어는 `/api/pick`에서 제외됨을 확인.
  - 한글 Text 포함 `CADV` 응답에서 `TypedArray` 정렬 오류(`RangeError`) 0건, 3중 사각형 `hatches_1.dxf` 해치가 `evenodd` 구멍 뚫림으로 정상 표시.
  - `cad render --png` / `cad render --svg` 단독 실행 통과.

### M4. 현장 결함 마크업 + A4 DOCX / PDF 보고서 (4일)
- **작업**: `markup.rs` (모델 `f64` 좌표 + ETag `If-Match`/`If-None-Match` + 고정 잠금 파일 `.cad-markup.lock` 직렬화 + `POST /api/photos` 25MB multipart + 1600 px JPEG 리사이즈 + 선저장/후교체), `web/` `MarkupOverlay.tsx` + `InspectorPanel`, `report.rs` (`bitefoundry-docx` `SetPageSetup` → `InsertTable` → `SetTableLayout(5102, 5102)` → `TableAddRow` → 비율 유지 `InsertInlineImage`), `pdf.rs` A4 보고서 PDF.
- **종료 기준**:
  - 결함 5건 + 실제 5 MB+ 현장 사진 업로드 → 저장 → 재오픈 시 동일 모델 좌표 복원 + 리사이즈 JPEG 확인.
  - 도면 외곽 바깥에 새 엔티티를 추가한 리비전에서도 기존 결함 좌표가 **0.000 mm** 밀리지 않음.
  - 구 ETag로 `PUT /api/markup` 호출 시 HTTP **412** 반환 + 기존 파일 보존, 디렉터리 탈출 `photo_path` 거부.
  - `cad report` 생성 `.docx`가 `DocxDocument::open()` 재파싱 통과, 세로/가로 사진 모두 종횡비 유지 및 90 mm 열 내부 수용, 동시 생성 `.pdf` 정상 렌더링.

### M5. AI Agent MCP 서버 + 실도면 마감 검증 (3일)
- **작업**: `mcp.rs` (`call_tool_response` + `ToolCallResponse::with_image` + `base64` + `PathScope` + 페이지네이션), `cad mcp` stdio(9도구 / `--read-only` 7도구) + `cad serve` `/mcp`(read-only 7도구), `README.md` 작성, 최종 전수 검증.
- **종료 기준**:
  - stdio MCP 9개 도구(`--read-only` 시 쓰기 2종 거부) 및 HTTP `/mcp` 7개 읽기 도구 성공·쓰기 2종 거부 통합 테스트 통과.
  - `cad_render_png`가 유효 PNG Base64 이미지 블록을 반환함을 테스트로 확인.
  - BiteFoundry 전체 검증 통과:
    ```sh
    cargo fmt --all -- --check
    cargo check --locked --all-targets
    cargo clippy --all-targets -- -D warnings
    cargo test --locked --all-targets
    cargo deny check
    cargo machete
    ```

---

## 5. 성능 목표 & 계측 기준 (100k 엔티티 + 실제 AutoCAD DWG)

| 항목 | Phase 0 실측 | v0.1 목표 | 비고 |
|---|---:|---:|---|
| 100k DXF 파싱 + 모델 | **145.0 ms** | < 1,500 ms | 이미 10배 여유 |
| 100k `FlatBvh` 빌드 | **18.71 ms** | < 100 ms | 노드 448 KiB / 인덱스 포함 총 ~839 KiB |
| 10% 줌 뷰포트 질의 | **1.4 µs** | < 5 ms | 3,500배 여유 |
| `/api/viewport` 바이너리 패킹 (10k seg) | — (M3 계측) | < 15 ms | 200 KB `ArrayBuffer` |
| 브라우저 팬/줌 입력 프레임 p95 | — (M3 계측) | ≤ 16.7 ms | CSS transform + rAF |
| 이미 열린 100k 두 도면 Diff | — (M2 계측) | < 500 ms | 해시 후보 + 실거리 + BVH |
| 100k 물량산출 집계 | — (M2 계측) | < 200 ms | 지연 블록 순회 |
| 벡터 Diff PDF 출력 (`Ground.dwg`) | — (M2 계측) | < 3,000 ms | `krilla 0.8` Surface 직접 경로 |

---

## 6. 검증된 리스크 & 대응 (Objections)

1. **`acadrust =0.6.9` API 주의점**:
   - `acadrust::entities::Insert::explode`는 대배열에서 빈 목록 반환 가능 → **미사용**, `spatial.rs`의 자체 지연 순회 사용.
   - `Insert::bounding_box()`는 삽입점만, `LwPolyline::bounding_box()`는 정점만 사용 → `geom.rs`에서 원호 극점과 하위 블록 전체 범위를 직접 계산.
   - `doc.entities()`는 블록 내부 중복 포함 → **반드시 `model_space_entities()` 사용**.
   - 릴리스 첫 빌드는 약 2분 30초 소요 → 개발 중엔 `cargo test`(dev), Windows `sccache` 연결 끊김 시 `RUSTC_WRAPPER=""`.
2. **`bitefoundry-xlsx v0.20.3` 배치 성능**:
   - 혼합 배치 O(N²) 회피를 위해 **구조 편집 → 순수 `XlsxEdit::Set` → 서식/열너비/틀고정 저장** 3단계로 호출을 분리하고, 기본 `Sheet1`을 `Summary`로 Rename한다.
3. **`bitefoundry-docx v0.20.3` 테이블 폭 & 사진 업로드**:
   - 기본 A4 2열 폭이 79.604 mm로 80 mm보다 좁고 `SetTableLayout`은 기존 표를 대상으로 하므로 **`SetPageSetup`(여백 15 mm) → `InsertTable` → `SetTableLayout`(`col_widths_dxa: Some(vec![5102, 5102])`) → `TableAddRow` → 비율 유지 `InsertInlineImage`** 순서를 고정한다. 사진은 Axum 기본 2 MB 한도에 걸리지 않도록 전용 multipart 경로(25 MB)로 받는다.
4. **Canvas 2D vs PDF/PNG 시각 일치성**:
   - 스타일 팔레트(`rgba`, `width_px`, `dash_kind`, `diff_state`), 평탄화 세그먼트, `HatchStyle` 선별 루프를 Rust가 단일 진실(SSOT)로 계산해 `CADV`·`krilla`·`tiny-skia`에 동일하게 공급한다.

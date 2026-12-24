# `BiteFoundry/cad` v0.2 구현 설계서

```text
Goal: 치수·속성·레이아웃 문자가 누락되지 않는 정확한 2D CAD 엔진 위에, 문자·치수 값 기반 Diff, 폴더 단위 속성 엑셀 일람표(`cad attrs`), 인덱스 없는 폴더 검색(`cad grep` + MCP)을 추가한다.
Size: core 약 550줄; 전체 생산 코드 변경이 3 x 550 = 1,650줄을 넘기면 중단하고 보고
Don't: 영속 인덱스·캐시·sha256 지문, lint/QA 규칙 엔진·TOML 프로파일, Paper Space 뷰포트 렌더러, HTML 대시보드, --crops PNG, --rename-plan, 정규식 검색, 새 Cargo 의존성(rayon 등), 면피 문구(disclaimer)
Done when: P0-a, P0-b, F1, F2, F3 수용 기준 전부 충족 + cargo fmt/clippy/test/deny/machete + node --test web/cadv.test.mjs 전항목 통과
Objections: 보고서 한 섹션에 file:line 근거와 함께 기재
```

> 기준선: v0.1 MVP (`main` `080f036`, 120 테스트 통과, [PLAN.md](./PLAN.md)).
> 설계 원칙: `anti-defensive-build` 준수, `unsafe_code = "forbid"`, 기존 `EntityKind` 9개 변형 유지(렌더/PDF/CADV 파급 최소화).

---

## 1. v0.2 범위 요약 및 라인 예산

| 순서 | 작업 | 핵심 산출 | Core 추정 | 3×N 정지선 |
|---|---|---|---:|---:|
| **P0-a** | 로더 구멍 메우기 | `DIMENSION`, `LEADER`, `MLEADER`, `ATTRIB`, `SOLID`, `TABLE`(`*T` INSERT) + Paper Space 레이아웃 엔티티/속성 적재 | ~95줄 | 285줄 |
| **P0-b** | Takeoff 신뢰 회복 | 월드 좌표 동일 레이어 중복 1회 계산 + 해치·경계선 이중 면적 제거 + 뷰어 전 레이어 총합 제거 및 레이어 행 클릭 격리 | ~75줄 | 225줄 |
| **F1** | `cad diff` 시맨틱 변경 내역 | 문자·치수 `이전값 → 이후값` 목록 (CLI · JSON · XLSX `Changes` 시트 · 뷰어 클릭 점프 · MCP) | ~140줄 | 420줄 |
| **F2** | `cad attrs` | 폴더/파일 병렬 속성 추출 → 블록명별 시트 `.xlsx` 일람표 (표제란 포함) | ~150줄 | 450줄 |
| **F3** | `cad grep` + MCP `cad_grep` | 인덱스 없는 폴더 문자 검색 (모델+레이아웃+속성+치수+MLEADER+TABLE) + `--json` + MCP | ~90줄 | 270줄 |
| **합계** | | | **~550줄** | **1,650줄** |

*참고: `cad info`에 외부 참조(XREF)·SHX 폰트·이미지 경로를 나열하는 10줄 확장은 별도 `preflight` 명령 대신 필요 시 후속 소패치로 분리한다.*

---

## 2. 데이터 모델 최소 확장 (`src/model.rs`)

기존 `EntityKind` 9개(`Line`, `Polyline`, `Circle`, `Arc`, `Ellipse`, `Spline`, `Hatch`, `Text`, `Insert`)와 `BlockDef`는 **건드리지 않는다.** 따라서 `geom.rs`, `render.rs`, `pdf.rs`, `report.rs`, `web/cadv.js`의 기하 분기는 그대로 동작한다.

```rust
// INSERT의 ATTRIB 구조화 레코드 (cad attrs 전용)
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AttrInstance {
    pub layout: SmolStr,                 // "Model" 또는 Layout.name (예: "Layout1")
    pub block_name: SmolStr,             // 원본 블록명 (예: "TITLE_BLOCK")
    pub layer: SmolStr,                  // 정규화된 레이어명
    pub handle: u64,                     // 부모 INSERT 핸들
    pub pos: Point,                      // INSERT 삽입점 (x, y)
    pub values: Vec<(SmolStr, SmolStr)>, // (tag, value) 원본 순서
}

// Paper Space 레이아웃별 엔티티 (cad grep 전용, Model Space 렌더와 격리)
#[derive(Debug, Clone, Default)]
pub struct LayoutSpace {
    pub name: SmolStr,
    pub entities: Vec<CadEntity>,
}
```

`Drawing`에 2개 필드 추가:
- `pub attrs: Vec<AttrInstance>`
- `pub layouts: Vec<LayoutSpace>`

---

## 3. 항목별 상세 설계

### P0-a. 로더 구멍 메우기 (`src/model.rs`, `src/load.rs`, `src/spatial.rs`)

**무엇을 고치는가**
1. **`EntityType::Dimension(d)`**: `d.base().block_name`이 `drawing.block_index`에 존재하면 원점 `EntityKind::Insert` (`scale = 1, rot = 0, ocs = IDENTITY`)로 번역한다. 익명 `*D` 블록은 이미 `doc.block_records`에 포함되어 `drawing.blocks`로 번역되므로, 중첩·회전 블록 안의 치수까지 제자리에 그려지고 Diff·Grep에 잡힌다.
   - 익명 블록이 비어 있거나 없는 경우에만 `d.base().text` (또는 포맷된 `actual_measurement`)를 `text_middle_point`의 `EntityKind::Text`로 폴백한다.
2. **`EntityType::Leader(l)`**: `l.vertices`를 열린 `EntityKind::Polyline`으로 번역한다.
3. **`EntityType::MultiLeader(m)`**: `m.context.has_text_contents`일 때 `parse_mtext(&m.context.text_string, true).to_plain_text()`를 `text_location`·`text_height`·`text_rotation`의 `EntityKind::Text { is_mtext: true }`로 번역한다.
4. **`EntityType::Solid(s)`**: DXF SOLID 나비넥타이 정점 순서 `[first_corner, second_corner, fourth_corner, third_corner]`를 닫힌 `EntityKind::Polyline`으로 번역한다.
5. **`EntityType::Insert(i)` 속성(`i.attributes`)**:
   - 비어 있지 않으면 `Drawing.attrs`에 `AttrInstance`를 기록한다(`layout = current_space`).
   - 동시에 각 `AttributeEntity`를 `EntityKind::Text`로 출력한다(`horizontal_alignment`·`vertical_alignment`·`alignment_point`를 `text_kind`와 동일한 규칙으로 반영, `visible = !a.common.invisible && !a.flags.invisible`). 이로써 속성이 렌더·Diff·Grep에 자동으로 포함된다.
6. **`EntityType::Table(t)`**: `t.block_name`(`*T…`)을 `t.insertion_point`, 축척 `1.0`, 회전 `horizontal_direction.y.atan2(horizontal_direction.x)`, `ocs(t.normal, t.insertion_point.z)`의 `EntityKind::Insert`로 번역한다(실제 `sample_AC1032_ascii.dxf`의 `*T9` 블록 실측 검증 완료: 열 너비·행 높이와 정확히 일치, 셀 문자 겹침·Diff 핸들 충돌 없음).
7. **Paper Space 레이아웃 적재**:
   - `doc.objects`에서 `ObjectType::Layout(l)`의 `handle → l.name` 매핑을 만든다.
   - `doc.block_records` 중 `br.is_paper_space()`인 레코드마다 레이아웃명(`layout_names.get(&br.layout)` 폴백 `br.name`)을 구하고, 동일한 `Translator`로 `doc.entities_in_block(&br.name)`을 번역해 `Drawing.layouts`와 `Drawing.attrs`에 담는다.
   - `Drawing.entities`와 `Drawing.bvh`는 **Model Space 전용을 유지**하므로 기존 렌더링·PDF·Takeoff·Diff 좌표계를 오염시키지 않는다.
8. **치수/표 익명 블록의 BOM 오염 차단 (`src/spatial.rs`)**:
   - `walk_all_inserts`는 블록명이 `*D` 또는 `*T`로 시작하면 **집계와 하위 블록 하강을 모두 생략**한다(`*D` 치수 블록 안의 `_ArchTick`/`_BoxBlank` 화살촉 블록이 `Blocks` 시트에 새는 것을 막고, 동적 블록 `*U18`/`*U19` 등은 정상 유지). 렌더·Diff·Grep용 `walk_all_leaves`는 그대로 순회한다.

**수용 기준 (Done when)**
- `sample_AC1032.dwg`의 `cad info` `skipped_types`에 `DIMENSION_*`, `LEADER`, `MULTILEADER`, `ATTRIB`, `SOLID`, `ACAD_TABLE`이 없다.
- `dimension_in_nested_blocks.dxf` 렌더에 치수 4개가 블록 회전을 따라 표시되고, `cad takeoff`의 `Blocks`에 `*D*`·`_ArchTick`은 없으며 `sample_AC1032.dwg`의 `*U18`·`*U19`는 유지된다.
- 합성 DXF 테스트에서 Paper Space 레이아웃에 놓인 `TEXT`와 `INSERT+ATTRIB`가 `Drawing.layouts`·`Drawing.attrs`에 레이아웃명과 함께 적재된다.
- `tests/m1_loader_corpus.rs`의 19개 코퍼스 `CORPUS` 기대 엔티티 수를 신규 적재 수치로 갱신하고 전 테스트 통과.

---

### P0-b. Takeoff 신뢰 회복 (`src/takeoff.rs`, `web/app.js`, `web/styles.css`)

**무엇을 고치는가**
1. **동일 레이어 완전 중복 도형 1회 계산 + 해치·경계선 공존 이중 면적 제거 (`src/takeoff.rs`)**:
   - 모든 서명은 **`leaf.xform` 적용 후 월드 좌표**(`1e-6` 도면 단위 양자화)로 계산한다(같은 블록을 여러 번 삽입하면 서로 다른 월드 위치이므로 정상 횟수만큼 집계).
   - **동일 레이어 완전 중복 제외**: `(effective_layer, canonical_world_signature)` `HashSet`으로 완전 동일한 기하(`Line`, `Polyline`, `Circle`, `Arc`, `Ellipse`, `Spline`, `Hatch`)는 첫 번째만 집계하고 중복은 `entity_count`, `total_length`, `closed_polyline_area`, `hatch_area`에서 모두 제외한다(`Text`는 길이·면적 0이므로 기하 중복 제외 없이 `entity_count`만 증가).
   - **같은 레이어 해치 + 경계선 이중 면적 제거 (~15줄)**: 먼저 레이어별 `EntityKind::Hatch` 루프 경계의 월드 서명 집합을 만든다(엣지형 루프는 `diff.rs:739` `hatch_boundary` 로직 공용화). 같은 레이어에서 해치 루프 서명과 일치하는 비-해치 닫힌 도형은 `total_length`(둘레)만 더하고 `closed_polyline_area`에서는 뺀다(외곽선과 섬 폴리선 모두 빠지고 해치 면적만 남음).
   - *구현 시 확인*: `Ground.dwg`의 `A-DOOR-EXST`에 해치+경계선 공존이 있으므로 `tests/m2_takeoff_xlsx.rs`의 `delta_xlsx_round_trips` 검증 수치를 확인한다(PIER `53.484`는 불변).
2. **뷰어 패널 개편 및 레이어 행 클릭 격리 (`web/app.js`, `web/styles.css`)**:
   - `#takeoff`에서 전 레이어 합산 3줄(`총 연장`, `총 면적`, `블록 N개`)을 제거한다(**결정 2 = A 확정**: `TakeoffReport.total_block_instances` 및 XLSX `Summary`/`Blocks` TOTAL 행과 기존 `m2_takeoff_xlsx.rs` 테스트는 유지).
   - 대신 레이어별 산출표(`레이어 | 연장 (m) | 면적 (㎡)`)를 표시하고, **레이어 행을 클릭하면 해당 레이어만 캔버스에 표시(격리)** 한다. 같은 행을 다시 클릭하면 격리 전 레이어 체크 상태로 복원한다. (기존 `/api/viewport?layers=...` 재사용, 백엔드 API 변경 없음.)

**수용 기준 (Done when)**
- 동일 레이어에 같은 닫힌 폴리선 2개를 겹쳐 둔 테스트 도면에서 `compute_takeoff`의 면적과 길이가 1회분만 나온다.
- 같은 레이어에 `HATCH`와 그 외곽(및 섬) 경계 폴리선이 공존할 때 `total_area`가 2배가 되지 않고 해치 면적 1회분만 나온다.
- 같은 블록을 2곳에 삽입하면 2회분 모두 집계된다(월드 좌표 서명 검증).
- `cad serve` 뷰어의 `#takeoff` 패널에 전 레이어 총합과 `블록 N개` 헤드라인이 없고, 레이어별 행을 클릭하면 그 레이어만 켜지고 다시 클릭하면 원복된다.

---

### F1. `cad diff` 문자·치수 변경 내역 (`src/diff.rs`, `src/takeoff.rs`, `src/main.rs`, `src/serve.rs`, `src/mcp.rs`, `web/app.js`)

**데이터 구조 (`src/diff.rs`)**
```rust
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TextChange {
    pub kind: SmolStr,              // "TXT" (일반/속성), "MTEXT", "DIM"
    pub cluster_id: Option<usize>,
    pub layer: SmolStr,
    pub old_text: Option<SmolStr>,  // Added이면 None
    pub new_text: Option<SmolStr>,  // Removed이면 None
    pub x: f64,
    pub y: f64,
}
```
`DiffReport`에 `pub text_changes: Vec<TextChange>` 추가.

**추출 규칙 (`extract_text_changes`)**
1. **`DIM` 판별용 `*D` INSERT 핸들 집합 (~6줄)**: `old`·`new` 양쪽 도면에서 블록명이 `*D`로 시작하는 `INSERT`의 핸들 집합(`HashSet<u64>`)을 한 번씩 구축한다. leaf의 `key.instance_path`에 이 집합의 핸들이 하나라도 포함되면 `kind = "DIM"`, 아니면 `is_mtext`에 따라 `"MTEXT"` / `"TXT"`.
2. **직접 매칭 (`Modified`)**: `item.status == DiffStatus::Modified`이고 `old`, `new`가 모두 `EntityKind::Text`이며 공백 정규화 문자열이 다르면 `old_text = Some(old)`, `new_text = Some(new)`로 기록한다.
3. **`Removed` + `Added` 짝짓기 (2단계 — 치수 경로 우선)**:
   - **1단계(경로 일치 우선)**: `instance_path`가 비어 있지 않고 `old.key.instance_path == new.key.instance_path`인 미매칭 `Removed`·`Added` 문자 leaf 쌍을 즉시 짝짓는다(치수값이 `3000 → 3200`으로 바뀌어 익명 `*D` 블록이 재생성되고 문자 중점이 `Δ/2 = 100` 이동해도, 부모 `DIMENSION` 엔티티 핸들이 유지되면 오탐 없이 정확히 짝지어짐).
   - **2단계(거리 폴백)**: 1단계에서 짝지어지지 않은 블록 밖(또는 핸들 미보존) `Removed`·`Added` 문자 leaf에 한해 같은 레이어이고 거리가 `max(tol * 20.0, height.max(1.0) * 2.5)` 이하이며 문자열이 다른 쌍을 최근접 그리디로 짝짓는다.
   - 여전히 짝이 없는 `Removed`/`Added` 문자 leaf는 각각 `new_text: None` / `old_text: None`으로 기록한다.
4. **클러스터 연결 & 정렬**: `(x, y)`가 포함되는 `DiffCluster.id`를 연결하고, `(cluster_id.unwrap_or(usize::MAX), layer, y, x)` 순으로 정렬한다.
5. **Diff 원점 이동 자동 보정**: **결정 1 = A 확정(제외 유지, `PLAN.md:347`)** — WBLOCK/복사 재발급 시 미발동 및 멀티시트 시트 추가 시 오보정 위험이 크므로 넣지 않는다.

**출력 연동**
- **CLI (`cad diff`)**: `print_diff`에 변경 목록 출력 (`DIM  DIM-LAYER  3000 -> 3200  (1000.0, 5000.0)`), `--json`에 `"text_changes"` 포함.
- **XLSX (`cad diff --xlsx`)**: `write_takeoff_xlsx(report, delta, changes: Option<&[TextChange]>, dst)`로 인자 1개 확장. `changes`가 `Some`일 때 `Changes` 시트(`Cluster`, `Kind`, `Layer`, `Old`, `New`, `X`, `Y`) 추가. 기존 `cad takeoff` 및 기존 테스트는 `None` 전달로 시트 구조 불변.
- **뷰어 (`cad serve --diff`)**: `/api/info`에 `text_changes` 포함. Diff 사이드바에 변경 목록을 표시하고 행 클릭 시 해당 `(x, y)` 주변으로 `fitTo` 줌 이동.
- **MCP (`cad_diff`)**: `text_changes` 상위 `DIFF_ROWS`건과 `total_text_changes` 포함.

**수용 기준 (Done when)**
- 문자를 `D13@200` → `D13@150`으로 고친 두 도면에서 `cad diff`가 `TXT ... D13@200 -> D13@150` 행을 낸다.
- 치수를 바꾼 두 도면(익명 `*D` 블록 핸들 변경 포함)에서 `DIM ... <old> -> <new>` 행이 나온다.
- `cad diff --xlsx` 결과에 `Changes` 시트가 생성된다.
- `cad serve --diff`에서 변경 행 클릭 시 해당 좌표로 카메라가 이동한다.

---

### F2. `cad attrs <폴더|파일> --xlsx out.xlsx` (`src/batch.rs`, `src/attrs.rs`, `src/main.rs`)

**공용 폴더 병렬 순회 (`src/batch.rs`, ~35줄 — F2·F3 공유)**
- 입력이 파일이면 `[file]`, 디렉터리이면 재귀 순회하여 `.dwg` / `.dxf`(대소문자 무시) 목록을 경로 오름차순으로 수집한다.
- `std::thread::scope`로 `available_parallelism()` 개수만큼 워커 스레드를 띄워 병렬 처리한다(`rayon` 등 새 의존성 없음).
- 읽기 실패한 파일은 결과에 `Err((path, cause))`로 수집하고 나머지는 끝까지 처리한다. 호출자는 실패 건마다 `eprintln!("cannot read {}: {cause}", path.display())`를 출력하고, 결과 저장 후 종료 코드 `1`로 종료한다.

**`cad attrs` (`src/attrs.rs`, ~115줄)**
- CLI: `cad attrs <path> [--xlsx <out.xlsx>] [--json] [--input-unit <unit>]`
- 각 파일의 `Drawing.attrs`를 수집해 `block_name`별로 그룹화한다.
- 블록명마다 엑셀 시트 1개를 생성한다:
  - 고정 열: `File`, `Layout`, `Block`, `Layer`, `Handle`, `X`, `Y`
  - 동적 열: 해당 블록에서 관찰된 모든 `tag`의 중복 제거 정렬 목록(없으면 빈 셀)
  - `bitefoundry-xlsx v0.20.3` 3단계 배치(헤더 스타일·1행 고정·자동 열 너비), 기존 출력 경로 충돌 및 덮어쓰기 안전 검사 재사용.
- **엑셀 시트명 정리 가드**: 금지 문자(`\ / ? * [ ] :`)를 `_`로 치환, 31자 절단, 중복 시 `_2`, `_3` 접미사 부여. 원본 블록명은 `Block` 열에 원형 그대로 유지.
- `--xlsx`가 없고 `--json`이면 JSON 출력, 둘 다 없으면 stdout에 블록별 행 수 요약 출력.

**수용 기준 (Done when)**
- `cad attrs fixtures/open/acadsharp-mit/sample_AC1032.dwg --xlsx out.xlsx` 실행 시 `MyBlock` 시트에 `ATTINFO=17`, `my_block_v2` 시트에 태그 3개 열이 채워진다.
- 폴더 입력 시 모든 읽을 수 있는 파일의 속성 인스턴스가 블록별 시트에 합쳐진다.
- 손상된 `.dwg`가 섞인 폴더에서 stderr에 실패 원인을 출력하고, 정상 파일의 엑셀은 저장한 뒤 종료 코드 `1`을 반환한다.

---

### F3. `cad grep <폴더|파일> <문자>` + MCP `cad_grep` (`src/grep.rs`, `src/main.rs`, `src/mcp.rs`)

**검색 구현 (`src/grep.rs`, ~60줄)**
- `src/batch.rs`의 폴더 병렬 순회를 그대로 재사용한다(영속 인덱스·캐시·sha256 없음).
- 각 `Drawing`에서 검색하는 범위:
  1. Model Space 전체(`walk_all_leaves`, `layout = "Model"`): `TEXT`, `MTEXT`, `ATTRIB`, `DIMENSION`(`*D` 블록 문자), `MLEADER`, `TABLE` 셀 문자.
  2. 모든 `Drawing.layouts` Paper Space 엔티티(블록 중첩 전개 포함, `layout = layout.name`).
- 매칭 규칙: 대소문자 무시 부분 문자열(`to_lowercase().contains(&needle)` — 정규식 없음).
- 출력 형식:
  - 기본 stdout: `<file>:<layout>:<handle_hex>:<layer>:(<x:.1>,<y:.1>): <text>`
  - `--json`: `[{ "file", "layout", "handle", "layer", "x", "y", "text" }]`
  - 실패 파일이 있으면 stderr 기록 + 종료 코드 `1`.

**MCP `cad_grep` (`src/mcp.rs`, ~30줄)**
- 읽기 전용 10번째 도구(`McpToolDef::read_only`).
- 입력 스키마: `{ "path": "<루트 내 파일 또는 폴더>", "query": "<검색어>", "input_unit"?, "limit"?, "offset"? }`
- `self.scope` (`PathScope`)로 `path` 경계 검사 + 디렉터리 순회 시 루트 밖을 가리키는 심볼릭 링크 거부(§3 보안 기준선).
- 응답: `{ "matches": [...], "total_matches": N, "files_scanned": M, "errors": [...] }`.

**수용 기준 (Done when)**
- `cad grep fixtures "MULTILEADER"`가 파일·레이아웃·핸들·레이어·좌표·문자를 출력한다.
- `sample_AC1032.dwg`의 속성 값 `17`, `dimension_in_nested_blocks.dxf`의 치수 문자, Paper Space 레이아웃 문자가 모두 검색된다.
- `--json`이 동일한 레코드를 출력한다.
- MCP `cad_grep`이 루트 내 폴더에서는 동일 결과를 반환하고, 루트 밖 경로는 거부한다.

---

## 4. `anti-defensive-build` 가드 및 컷 목록

### Added guards

| 가드 | 평상시 사용자가 이걸 만나는 상황 | 사용자가 보는 것 |
|---|---|---|
| 폴더 명령에서 읽기 실패 파일 건너뛰고 계속 + 종료 코드 1 | 아카이브에 손상 파일이나 미지원 구버전 DWG가 섞여 있을 때 | stderr에 `cannot read <파일>: <원인>` 한 줄, 나머지 정상 출력, exit code 1 |
| 엑셀 시트 이름 정리 (금지 문자 치환, 31자 절단, 중복 접미사) | 블록 이름이 31자를 넘거나 `*`, `/`, `$`, `:` 등을 포함할 때 | 잘린 시트명, `Block` 열에는 원본 블록명 그대로 |
| MCP `cad_grep`의 `PathScope` 경계 검사 | 에이전트가 서버 루트 밖 경로 또는 루트 밖 심볼릭 링크를 넘길 때 | 기존 MCP 도구와 동일한 거부 오류 (§3 보안 기준선) |

### Left out, and the result

| 뺀 것 | 사용자가 겪는 결과 |
|---|---|
| 영속 인덱스·캐시·sha256 지문 | `cad grep` 실행 시마다 폴더를 다시 읽음 (1,000장이면 수 초~수십 초) |
| `cad lint` / `cad qa` 규칙 엔진·TOML 프로파일·`--fail-on` | 도면 표준 검사는 없음 (AutoCAD `PURGE`/`OVERKILL`/표준검사기 사용) |
| `--crops` PNG, HTML 대시보드, 다중 포맷 동시 출력 | `grep`은 텍스트/JSON, `attrs`는 XLSX/JSON. 위치 확인은 `cad serve`로 파일 열기 |
| 표제란 불일치 규칙·프로파일 매핑·`--rename-plan` | 파일명·도면번호 대조는 엑셀 필터로 수행. 일반 `TEXT` 표제란은 `grep`으로 검색 |
| 정규식 검색 | 대소문자 무시 부분 문자열만 지원 |
| Paper Space 뷰포트 렌더·멀티시트 PDF | 레이아웃 문자·속성은 검색·추출되지만 화면/PDF 렌더는 Model Space만 표시 |
| `cad clash`, Room 폴리곤화, RevCloud 추출 | 없음 |

*실제 한계 1줄*: SHX 글꼴은 시스템 글꼴로 대체되어 글자 폭이 원본과 다릅니다.

---

## 5. 쇼케이스 데모 2종 (v0.2 마무리 시 갱신)

1. **현실적 3곳 설계변경 건축 Diff 데모**: 치수 포함 평면도에서 벽 이동 + 문 블록 추가 + 치수/주기(`D13@200 → D13@150`) 변경 → `cad serve --diff`에서 변경 목록 클릭 점프 + `Changes` 시트 포함 XLSX + 벡터 PDF.
2. **표제란 속성 폴더 일람표 + 한국 교량 안전점검 데모**: 속성 표제란이 들어간 공개/합성 DWG 폴더 5~10장 → `cad attrs` 1초 엑셀 일람표 + `cad grep` 다중 도면 검색 + 교량 교각 마크업 DOCX/PDF.

---

## 6. 확정된 설계 결정 (Fable 5.2 High 재검수 반영 완료)

| 번호 | 쟁점 | 확정 선택 | 근거 |
|---|---|---|---|
| **결정 1** | **Diff 원점 이동 자동 보정** | **A — 제외 유지** (`PLAN.md:347`) | 핸들 재발급(복사/WBLOCK/BIM 재출력) 시 미발동, 멀티시트 시트 추가 시 오보정 위험. 핸들 보존 쌍은 Pass 3이 이미 `Modified` 문자 변경을 뽑음 |
| **결정 2** | **`total_block_instances` 표기** | **A — 뷰어 UI에서만 제거** | XLSX `Blocks` TOTAL은 Count 열의 실제 합이며, 기존 CLI·MCP·테스트 계약 보존(`anti-defensive-build` §3). 뷰어 `#takeoff`의 "블록 N개" 헤드라인만 제거 |
| **검수 반영** | **이음새 4건** | **전항목 반영 완료** | ① `walk_all_inserts` `*D`/`*T` 접두사 서브트리 생략(`*U` 유지·`_ArchTick` 차단) ② `TABLE` `*T` 블록 INSERT 번역 ③ 월드 좌표 서명 + 같은 레이어 해치/경계선 중복 면적 제거 ④ `*D` INSERT 핸들 집합 + `instance_path` 우선 짝짓기 |

---

## 7. 병렬 구현 Wave 계획 (결정 확정 후)

1. **Wave 1 (선행 계약 + P0)**:
   - `W1-Loader`: P0-a (`model.rs`, `load.rs`, `spatial.rs`, `tests/m1_loader_corpus.rs` 갱신) — 단독 선행 머지 (모델·로더가 F1·F2·F3의 공통 토대)
2. **Wave 2 (병렬 3워커, OCI Claude Opus 5.6 `high` worktree)**:
   - `W2-Takeoff-Ui`: P0-b (`takeoff.rs` 중복 제거 + `web/app.js`·`web/styles.css` 레이어별 표 & 클릭 격리)
   - `W2-Diff-Changes`: F1 (`diff.rs` `TextChange` + `serve.rs` + `web/app.js` 클릭 점프 + `takeoff.rs` `Changes` 시트)
     - *주의*: `takeoff.rs`·`web/app.js` 충돌을 피하려면 P0-b와 F1을 1개 워커로 묶거나, `W2-Takeoff-Diff`(P0-b + F1)와 `W2-Batch-Attrs-Grep`(F2 + F3) **2워커 병렬**로 파일 소유권을 100% 비중첩 분리!
   - **비중첩 2워커 병렬안 (충돌 0)**:
     - **Worker A (`V02-Takeoff-Diff`)**: `src/takeoff.rs`, `src/diff.rs`, `src/serve.rs`, `web/app.js`, `web/styles.css`, `tests/m2_takeoff_xlsx.rs`, `tests/m2_diff.rs`, `tests/m3_serve.rs`
     - **Worker B (`V02-Batch-Attrs-Grep`)**: `src/batch.rs`, `src/attrs.rs`, `src/grep.rs`, `src/mcp.rs`, `tests/v02_attrs_grep.rs`, `tests/m5_mcp.rs`
3. **Wave 3 (통합 + CLI + 검증)**:
   - `src/lib.rs`, `src/main.rs` CLI 배선 (`cad attrs`, `cad grep`, `cad diff` 출력), 데모 2종, 전 게이트(`cargo fmt/clippy/test/deny/machete`, `node --test`, 브라우저 실사).

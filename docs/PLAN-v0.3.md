# `BiteFoundry/cad` v0.3 구현 설계서 — AutoCAD-Killer 로컬 워크스페이스 앱

```text
Goal: 무인자 `cad`(브라우저 자동 실행) 또는 `cad serve [file|dir] [--open]`로 여는 무설치 드래그앤드롭 로컬 CAD 워크스페이스(멀티 탭, 폴더 속성/검색 점프, 원클릭 7종 내보내기, AutoCAD 단축키·명령 팔레트, 선택 도형 연장·면적 표시)를 구현한다.
Size: core 약 1,250줄(백엔드 ~450줄 + 프론트엔드 JS/HTML/CSS ~800줄); 전체 생산 코드 변경이 3 x 1,250 = 3,750줄을 넘기면 중단하고 보고
Don't: 클라우드 멀티유저 인증·DB·영속 히스토리, 서버 측 active_tab 상태, scope=auto 분기, Space+드래그 팬, DWG 편집·저장, Tauri/Electron 패키징, 프론트엔드 번들러·외부 CDN 의존성, 새 Cargo 의존성, 면피 문구(disclaimer)
Done when: B1~B4(백엔드) 및 F0~F4(프론트엔드) 수용 기준 전부 충족 + 기존 tests/m3_serve.rs 및 신규 v0.3 워크스페이스 테스트 + cargo fmt/clippy/test/deny/machete + node --test web/cadv.test.mjs + impeccable detect(0 findings) 전항목 통과
Objections: 보고서 한 섹션에 file:line 근거와 함께 기재
```

> 기준선: v0.2 + UI polish (`main` `6dc528f`, 152 Rust 테스트 + 3 Node 테스트 통과, [PLAN-v0.2.md](./PLAN-v0.2.md)).
> 설계 원칙: `anti-defensive-build` 준수, `unsafe_code = "forbid"`, 기존 CLI/MCP 및 `bitefoundry-serve` 보안 모델(`127.0.0.1` + 64자 세션 토큰 + Host/Origin/Sec-Fetch-Site + 엄격한 CSP) 그대로 유지.
> 단계적 배포 전략: v0.3에서 **로컬 웹 워크스페이스(1단계)**를 완성한 뒤, 후속 마일스톤에서 동일 `web/` 자산과 Rust 코어를 그대로 감싸 **Tauri 2 네이티브 데스크톱 앱(2단계)**으로 패키징한다.

---

## 1. v0.3 범위 요약 및 라인 예산

| 파트 | 작업 | 핵심 산출 | Core 추정 | 3×N 정지선 |
|---|---|---|---:|---:|
| **B1** | 무인자 워크스페이스 기동 + 멀티 탭·소유권·커밋 규칙 | `cad` 무인자(`open: true`) / `cad serve [file\|dir]`(`--open` 기본 false), `Workspace` (`RwLock` + `Arc<TabEntry>` + `FolderState` + `SessionTempDir`), sidecar `drawing_file` 소유권 검사, `/api/workspace`, `/api/open`, `DELETE /api/tabs/{id}`, `POST /api/tabs/{id}/swap` | ~300줄 | 900줄 |
| **B2** | 인메모리 속성·검색 + 폴더 파일 열기 | `attrs_from_drawing`, `collect_drawing_texts`/`grep_drawing`, 폴더 적재 시 단일 패스 캐시, `GET /api/attrs`, `GET /api/grep`(`GrepReport`), `POST /api/folder/open` | ~90줄 | 270줄 |
| **B3** | 통합 7종 내보내기 API | `POST /api/export?kind=...` (`diff_pdf`, `diff_xlsx`, `takeoff_xlsx`, `attrs_xlsx`, `drawing_pdf`, `report_docx`, `report_pdf`) + 기존 `/api/report` 호환 유지 | ~55줄 | 165줄 |
| **B4** | 선택 도형 연장·면적 반환 | `Hit.xform` 보존, `/api/pick`에 `length`·`area` 추가 (`geom::entity_length`, `geom::entity_closed_area`) | ~15줄 | 45줄 |
| **F0** | 프론트 탭별 상태 격리 리팩터 + 비동기 레이스 차단 + CSS | 완전한 `TabState` 분리, 초기 생성 vs DOM 재렌더 분리, `loadMarkup`/사진 업로드/요청 시퀀스 레이스 차단, DOM/`ResizeObserver` 1회 바인딩, 워크스페이스 CSS | ~300줄 | 900줄 |
| **F1** | 시작 화면·드래그앤드롭·멀티 탭 바 | `#stage` 내부 `#empty-state`(빈 캔버스 입력 차단), 전역 드롭 + `readEntries()` 반복 수집 + 명시적 상대경로 전송, 상단 탭 바 + `전/후 교체` | ~180줄 | 540줄 |
| **F2** | 좌측 4탭 사이드바 (`비교`·`레이어·물량`·`속성`·`검색`) | 레이어 필터 + 속성 표/클릭 점프(Paper Space 분기 포함) + 폴더/도면 문자 검색/클릭 점프 + 폴더 파일 목록 | ~190줄 | 570줄 |
| **F3** | 원클릭 `내보내기 ▾` 메뉴 + 선택 연장·면적 | 툴바 바깥 팝오버(7종, 탭 0개 폴더 `attrs_xlsx` 포함) + 우측 `#inspector` 도형 연장·면적 표시 | ~60줄 | 180줄 |
| **F4** | AutoCAD 손기억 + 하단 24px 상태바 | 휠 더블클릭 `ZE`(`!moved`), `Ctrl+K`/`/` 명령 팔레트(`preventDefault`), `Ctrl+1` 우측 패널 토글(데스크톱/모바일 분리), 하단 상태바 | ~80줄 | 240줄 |
| **합계** | | | **~1,270줄** | **3,810줄** |

---

## 2. 백엔드 설계 (`src/main.rs`, `src/markup.rs`, `src/batch.rs`, `src/attrs.rs`, `src/grep.rs`, `src/serve.rs`)

### B1. CLI 기동, 멀티 탭 워크스페이스, Sidecar 소유권, 커밋 규칙

**CLI 진입점 (`src/main.rs`) & 기동 로그 (`src/serve.rs`)**
- `Cli.cmd`를 `Option<Command>`로 변경한다.
  - 서브커맨드 없이 **`cad`만 실행**하면 `open: true`로 빈 워크스페이스를 기동해 기본 브라우저를 바로 연다(`file: None, diff_old: None, port: 0, open: true, root: current_dir()`). `cad --help`는 기존처럼 서브커맨드 목록을 표시한다.
- **`cad serve [file]`**: `file`을 `Option<PathBuf>`로 변경하고 `--diff`에 `#[arg(long, requires = "file")]`를 건다. `--open`의 기본값은 기존과 동일하게 **`false`**를 유지한다(스크립트·CI·테스트 및 기존 `cad serve <file>` 동작 보존; 브라우저 자동 오픈이 필요하면 `cad` 또는 `cad serve --open`).
- **`--root` 기본값과 기동 대상 분기 (`src/main.rs:336-343`, `src/serve.rs:65-68`, `App::load` → `Workspace::load`)**:
  - `file == None` → `root = std::env::current_dir()?`, 빈 워크스페이스, 로그 `"Serving CAD workspace at {origin} (Ctrl+C to stop)"`.
  - `file == Some(p)`이고 `p.is_dir()` → `--diff`와 동시 지정 시 오류 반환, `root = p.clone()`(부모 폴더가 `/mcp`에 노출되지 않도록 디렉터리 자신), `PathScope::new(&p)` + `batch::collect_cad_files_in_scope(&p, &scope)`로 초기 `FolderState` 적재(`uploaded = false`), 로그 `"Serving folder {} at {origin} (Ctrl+C to stop)"`.
  - `file == Some(p)`이고 파일이면 → `root = p.parent().filter(|d| !d.as_os_str().is_empty()).map(Path::to_path_buf).unwrap_or(current_dir()?)`, 초기 탭 `t1`(또는 `--diff`와 함께 Diff 탭 `t1`, `uploaded = false`) 적재, 로그 `"Serving {} at {origin} (Ctrl+C to stop)"`.
- `ServeArgs.file`을 `Option<PathBuf>`로 바꾼다(`tests/m3_serve.rs:49`의 구조체 생성 1줄만 `Some(file.to_path_buf())`로 갱신, 기존 단언 전부 유지).

**워크스페이스 상태 (`src/serve.rs`)**
```rust
struct Workspace {
    input_unit: Option<Unit>,
    session_tmp: SessionTempDir,          // 첫 업로드 시 1회 생성, 직접 생성한 디렉터리만 Drop 시 삭제
    state: std::sync::RwLock<WorkspaceState>,
}

struct WorkspaceState {
    next_id: u64,
    next_folder_seq: u64,
    tabs: Vec<Arc<TabEntry>>,             // 서버는 active_tab을 두지 않음 (클라이언트가 ?tab= 명시)
    folder: Option<Arc<FolderState>>,
}

struct TabEntry {
    id: String,                           // "t1", "t2", ...
    path: PathBuf,                        // 실제 디스크 경로 또는 session_tmp 경로
    old_path: Option<PathBuf>,            // Diff 모드일 때 이전 버전 경로 (swap용)
    uploaded: bool,                       // 브라우저 업로드 출처 여부 (폴더/단일 생성 시 확정)
    drawing: Drawing,
    diff: Option<DiffReport>,
    takeoff: TakeoffReport,               // 로드 시 1회 계산 (info_json과 XLSX가 공용, 업로드 시 표시명 치환)
    takeoff_delta: Option<TakeoffDiff>,   // Diff 로드 시 1회 계산 (old_drawing 메모리 미보유, 표시명 치환)
    info: Value,
}

struct FolderEntry {
    name: String,                         // POSIX `/` 구분자로 통일된 논리 상대 경로 ("sub/A-101.dxf")
    path: PathBuf,                        // 디스크 실제 경로 또는 session_tmp 내 파일별 격리 경로
}

struct FolderState {
    label: String,                        // 폴더명 또는 "열린 도면 (N개)"
    uploaded: bool,                       // 업로드 폴더 출처 여부 (folder/open 시 탭으로 그대로 전달)
    files: Vec<FolderEntry>,
    attrs: AttrsReport,                   // 로드 시 단일 병렬 패스 캐시 (file = FolderEntry.name)
    texts: Vec<GrepMatch>,                // 동일 병렬 패스에서 수집한 전 도면 문자 캐시
    errors: Vec<FileError>,               // 읽기 실패 파일 목록 (file = FolderEntry.name, 임시 경로 미노출)
}
```

**락·커밋 규율 (`src/serve.rs`)**
- `RwLock`을 잡은 채 `.await`하거나 같은 락을 재획득하는 헬퍼를 절대 호출하지 않는다.
- `load_drawing`, `diff_drawings`, `pack_*_cadv`, PDF/XLSX/DOCX 생성은 모두 락 밖 `spawn_blocking`에서 수행한다.
- 상태 변경은 짧은 `write()` 구간 1회에서 원자적으로 확정한다:
  - **탭 생성 (`POST /api/open` 단일/비교)**: 로드 완료 후 `write()`에서 `next_id += 1`로 ID를 부여하고 `tabs.push`.
  - **폴더 파일 열기 (`POST /api/folder/open`)**: (1) `read()`로 `FolderEntry` 조회 및 이미 열린 비-Diff 동일 `path` 탭이 있으면 즉시 반환 → (2) 없으면 락 밖에서 `load_drawing` → (3) `write()`에서 **동일 `path` 비-Diff 탭을 다시 확인**해 그사이 더블클릭으로 이미 생겼으면 방금 로드한 사본을 버리고 기존 `tab_id` 반환, 없으면 `next_id += 1`로 등록.
  - **전/후 교체 (`POST /api/tabs/{id}/swap`)**: (1) `read()`로 원본 탭의 `(path, old_path, uploaded)` 추출 → (2) 락 밖에서 역순 Diff `TabEntry` 로드 → (3) `write()`에서 **원본 `id`가 아직 `tabs`에 존재하는지 확인**한 뒤에만 원본을 제거하고 새 `tab_id`로 교체(교체 도중 닫힌 탭이면 방금 로드한 탭을 버리고 `404` 반환).
  - **폴더 교체 (`POST /api/open` `mode=folder`)**: `write()`에서 `folder = Some(new_folder)`로 교체(프론트는 폴더 업로드 요청을 1개씩 직렬화).

**동일 stem DWG/DXF Sidecar 소유권 보호 (`src/markup.rs`, `src/serve.rs`, §3 사용자 데이터 보호)**
- **업로드 폴더**: 각 파일을 파일별 고유 디렉터리 `session_tmp/folder-<seq>/<index:04>/<정규화 파일명>`에 저장하고, 논리 상대 경로는 `FolderEntry.name`에만 보관한다. 따라서 같은 폴더의 `A/plan.dwg`와 `A/plan.dxf`가 서로 다른 물리 디렉터리(`0000/plan.dwg` vs `0001/plan.dxf`)를 써서 `.cad-markup.json`과 `.cad-photos/`가 절대 충돌하지 않는다.
- **로컬 디스크 폴더 (`cad serve <dir>`, `cad serve <file>`)**: 기존 `<stem>.cad-markup.json` / `<stem>.cad-photos/` 형식을 그대로 유지하되, `src/markup.rs`에서 소유권을 강제한다:
  - `load_markup(drawing_path, ...)`: 기존 sidecar가 존재하고 `file.drawing_file`이 비어 있지 않으며 `drawing_path.file_name()`과 다르면 소유권 충돌 오류 반환.
  - `save_markup(drawing_path, markup, condition)`: `markup.drawing_file`이 `drawing_path.file_name()`과 일치하는지 확인하고, 락 안에서 기존 sidecar가 다른 `drawing_file` 소유이면 거부.
  - `store_field_photo(drawing_path, ...)`: 기존 sidecar가 다른 `drawing_file` 소유이면 사진 저장 거부.
  - `src/serve.rs`는 이 소유권 충돌을 `409 Conflict`로 반환한다(다른 도면의 결함을 읽거나 덮어쓰지 않음; 프론트는 도면 열람은 유지하되 해당 탭의 결함 편집/저장만 비활성화하고 충돌 사유 표시).

**임시 경로 비노출 & `info_json` 단일 계산 (`src/serve.rs`)**
- `info_json(drawing, &takeoff, old_and_diff)`는 이미 계산된 `&TakeoffReport`를 인자로 받아 중복 `compute_takeoff()` 호출을 없앤다.
- 업로드 탭 생성 시 `takeoff.file`, `takeoff_delta.{old_file, new_file}`, `diff.{old_file, new_file}`를 표시 파일명(`file_name`)으로 치환하고, 폴더 읽기 오류 `FileError.file`과 오류 메시지도 `FolderEntry.name` 기준으로 정리해 `%TEMP%` 경로가 UI·XLSX·PDF 어디에도 노출되지 않게 한다.

**명시적 `?tab=<id>` 규약 + 기존 테스트 100% 호환**
- 모든 신규 라우트는 기존 `api_routes()` 안에 등록해 `bitefoundry_serve::harden_router`(Bearer + Host/Origin/Sec-Fetch-Site)를 그대로 통과시킨다(`page_routes()`는 정적 자산 전용 유지).
- 모든 탭 범위 엔드포인트(`GET /api/info`, `GET /api/viewport`, `GET /api/pick`, `GET/PUT /api/markup`, `POST /api/photos`, `GET /api/photos/{name}`, `POST /api/report`, `POST /api/export`, `GET /api/attrs`, `GET /api/grep`)는 선택 쿼리 `?tab=<id>`를 받는다.
- 프론트엔드는 모든 탭 범위 요청에 **항상 `?tab=<id>`를 명시**한다.
- `?tab=` 생략은 레거시 `tests/m3_serve.rs` 호환 전용으로 `tabs.first()`만 조회한다. 없는 `tab=<id>`나 열린 탭이 없을 때는 `404`를 반환한다. 단, `GET /api/attrs`, `GET /api/grep`, `POST /api/export?kind=attrs_xlsx`에서 `scope=folder`일 때는 탭을 조회하지 않고 열린 폴더만 참조한다(탭 0개 + 폴더만 열린 상태 지원).
- `GET /api/info` 응답 JSON은 기존 키를 유지하고 `"tab_id"`와 `"uploaded"` 2개만 추가한다.

**신규 워크스페이스 API**
1. `GET /api/workspace`
   - 응답:
     ```json
     {
       "tabs": [{ "id": "t1", "file": "rev2.dxf", "old_file": "rev1.dxf", "diff_mode": true, "uploaded": false }],
       "folder": { "label": "demo-sheets", "uploaded": false, "files": ["sub/A-101_1F.dxf", "A-102_2F.dxf"] }
     }
     ```
2. `POST /api/open` (`DefaultBodyLimit::max(OPEN_BODY_LIMIT)`, `OPEN_BODY_LIMIT = 256 * 1024 * 1024`; 기존 `/api/photos` 25 MiB 제한 유지)
   - `multipart/form-data`:
     - 단일 도면: `file` 1개 → 새 탭 생성 후 `{ "opened_tab": id, "workspace": ... }` 반환.
     - 변경 비교: `old` + `new` 각 1개 → Diff 탭 생성 후 `{ "opened_tab": id, "workspace": ... }` 반환.
     - 폴더/다중 파일: `mode=folder`, 선택 필드 `folder_name`, 그리고 파일마다 짝지은 텍스트 필드 `paths`(상대 경로) + 파일 필드 `files`(내용). 유효한 `.dwg`/`.dxf`가 0개면 `400`.
   - **OS 독립 경로 정규화 & 중복 방지 (§3)**:
     - 단일/비교 업로드: 파일명에서 마지막 `/`·`\` 뒤 basename을 취해 `bitefoundry_runtime::sanitize_filename`을 적용한 뒤 확장자가 `.dwg`/`.dxf`(대소문자 무시)인지 검사(아니면 `400`). 내용 해시 디렉터리 `session_tmp/<sha256 앞 16자>/<정규화 파일명>`에 저장해 동명 비교(`rev1/plan.dwg` vs `rev2/plan.dwg`) 충돌과 세션 내 재드롭 유지를 동시에 해결한다.
     - 폴더 업로드: `paths` 문자열을 `/`와 `\` 모두로 분할해 빈 조각·`.`·`..`·Windows 드라이브 접두(`C:` 등 첫 조각의 `:` 포함)를 거부/제거하고, 남은 각 조각에 `sanitize_filename`을 적용한다. 마지막 조각의 정규화 후 확장자가 `.dwg`/`.dxf`가 아니면 건너뛴다. 논리 상대명(`parts.join("/")`)이 이미 쓰였으면 확장자 앞에 `_2`, `_3`을 붙여 조용한 덮어쓰기를 방지한다. 물리 파일은 `session_tmp/folder-<seq>/<index:04>/<마지막 조각>`에 격리 저장한다.
3. `DELETE /api/tabs/{id}` → 해당 탭 제거, 갱신된 `workspace` JSON 반환. 없는 id는 `404`.
4. `POST /api/tabs/{id}/swap` → 역순 Diff를 **새 `tab_id`**로 로드·교체하고 `{ "tab_id": new_id, "workspace": ... }` 반환. Diff 탭이 아니면 `400`, 처리 중 원본이 닫혔으면 `404`.

### B2. 인메모리 속성·검색 + 폴더 파일 열기 (`src/batch.rs`, `src/attrs.rs`, `src/grep.rs`, `src/serve.rs`)

**인메모리 공용 헬퍼**
- `src/batch.rs`: `pub fn map_named_cad_files<T, F>(entries: &[(PathBuf, String)], input_unit: Option<Unit>, f: F) -> (Vec<T>, Vec<FileError>)` (~20줄, `map_cad_files`가 위임해 로직 중복 제거; `FileError.file`에도 논리 표시명 그대로 기록).
- `src/attrs.rs`: `pub fn attrs_from_drawing(file_label: &str, drawing: &Drawing) -> AttrsReport`, `pub fn group_attr_rows(files_scanned: usize, rows: Vec<AttrRow>, errors: Vec<FileError>) -> AttrsReport` (~25줄, `extract_attrs`와 공유).
- `src/grep.rs`:
  - `pub fn collect_drawing_texts(file_label: &str, drawing: &Drawing) -> Vec<GrepMatch>` (~25줄, Model Space + Paper Space 레이아웃 전체 문자 추출).
  - `pub fn grep_drawing(file_label: &str, drawing: &Drawing, query: &str) -> GrepReport` (대소문자 무시 부분 문자열 필터링, `grep_files`와 공유).
- `FolderState` 적재 시 `map_named_cad_files` **단일 병렬 패스**로 `(Vec<AttrRow>, Vec<GrepMatch>)`를 함께 뽑아 `folder.attrs`, `folder.texts`, `folder.errors`를 채운다. 이후 폴더 검색은 디스크 재파싱 없이 `folder.texts`를 메모리에서 필터링한다.

**HTTP 엔드포인트 (`src/serve.rs`)**
1. `GET /api/attrs?scope=tab|folder&tab=<id>`
   - `scope=folder`: 열린 `folder.attrs` 반환(폴더 없으면 빈 `AttrsReport`).
   - `scope=tab`(기본값): 지정 `tab`의 `attrs_from_drawing(&file_name(&tab.path), &tab.drawing)` 반환.
2. `GET /api/grep?q=<query>&scope=tab|folder&tab=<id>`
   - 빈 `q`는 `400`.
   - 응답 형식은 `scope`와 무관하게 기존 **`GrepReport` JSON**(`{ "query", "files_scanned", "matches", "errors" }`)으로 통일한다.
   - `scope=tab`(기본값): `grep_drawing(&file_name(&tab.path), &tab.drawing, q)`.
   - `scope=folder`: `folder.texts`에서 `to_lowercase().contains(&needle)` 필터링 + `files_scanned = folder.files.len()`, `errors = folder.errors`.
3. `POST /api/folder/open` (JSON `{ "file": "<FolderEntry.name>" }`)
   - `FolderState.files`에서 `entry.name == req.file`인 항목만 허용(임의 경로 차단, 없으면 `404`).
   - 이미 같은 `path`의 비-Diff 탭이 있으면 그 `tab_id` 반환, 아니면 새 탭 로드(`uploaded = folder.uploaded`, 위 write-lock 중복 재확인 규칙 적용) 후 `{ "tab_id": id, "workspace": ... }` 반환.

### B3. 통합 7종 내보내기 (`src/serve.rs`)

- `POST /api/export?kind=<kind>&tab=<id>&scope=tab|folder`
- 지원 `kind`:

| `kind` | 호출 함수 | 요구 조건 | Content-Type |
|---|---|---|---|
| `diff_pdf` | `pdf::write_diff_pdf` | 지정 탭이 Diff 모드 | `application/pdf` |
| `diff_xlsx` | `takeoff::write_diff_xlsx(&tab.takeoff, delta, &diff.text_changes, ...)` | 지정 탭이 Diff 모드 | `...spreadsheetml.sheet` |
| `takeoff_xlsx` | `takeoff::write_takeoff_xlsx(&tab.takeoff, None, ...)` | 지정 탭 존재 | `...spreadsheetml.sheet` |
| `attrs_xlsx` | `attrs::write_attrs_xlsx` | `scope=folder`면 폴더(탭 0개 가능), `scope=tab`이면 탭 존재 | `...spreadsheetml.sheet` |
| `drawing_pdf` | `pdf::write_drawing_pdf` | 지정 탭 존재 | `application/pdf` |
| `report_docx` | `report::write_inspection_docx` | 지정 탭 존재 | `...wordprocessingml.document` |
| `report_pdf` | `report::write_inspection_pdf` | 지정 탭 존재 | `application/pdf` |

- `Content-Disposition` 헤더는 고정 ASCII 파일명(`attachment; filename="cad-export.<ext>"`)을 쓰고, 실제 도면명 기반 파일명(`<stem>-diff.xlsx` 등)은 클라이언트 `<a download>`에서 지정한다.
- 기존 `POST /api/report?format=docx|pdf`는 동일한 내부 헬퍼로 위임해 `tests/m3_serve.rs` 계약을 유지한다.

### B4. 선택 도형 연장·면적 (`src/serve.rs`)

- `Hit<'a>`에 `xform: Affine2d` 필드 추가(Diff·일반 분기 모두 `leaf.xform`).
- `pick()`에서 `geom::entity_length(hit.kind, hit.xform)`와 `geom::entity_closed_area(hit.kind, hit.xform)`을 계산해 `> 0.0`인 값만 JSON에 `"length"`와 `"area"`(도면 원본 단위 기준)로 추가한다(`HATCH`는 `length == 0`이므로 `area`만 포함, `LINE`은 `length`만 포함).

---

## 3. 프론트엔드 설계 (`web/index.html`, `web/styles.css`, `web/app.js`)

> 제약: `PAGE_CSP` 유지(인라인 `<script>`/`style=` 문자열·인라인 이벤트 속성 금지, 외부 CDN 금지, 번들러 없음). SVG 강조는 CSS class(`.search-hit`)만 사용. 기존 다크 drafting 팔레트(`--ground: #0c1017`, `--panel: #121821`, `--accent: #2dd4bf`)와 `impeccable` Operate 기준 준수.

### F0. 프론트 탭별 상태 격리 리팩터 & 비동기 레이스 차단 (`web/app.js`, `web/styles.css`)

- **완전한 탭 상태 객체 (`tabsMap: Map<string, TabState>`, `activeTabId: string | null`)**:
  - 모든 탭별 상태를 `TabState`로 이동한다:
    `{ id, info, layers, isolated, mode, cluster, cam, fitScale, tool, defectKind, markup, markupReady, markupBlocked, conflict, edits, savedEdits, pendingPhotos, selectedId, picked, searchHit, pickSeq }`.
  - 현재 탭 접근자 `const cur = () => tabsMap.get(activeTabId) ?? null;`.
- **초기 상태 생성 vs UI 재렌더 분리**:
  - `createTabState(id, info)`는 탭 최초 생성 시 1회만 호출해 `mode = info.diff_mode ? "diff" : "normal"`, `tool = "select"`, `defectKind = "C"`, `isolated = null`, `cluster = -1`, `markupReady = false`, `markupBlocked = null`, `conflict = false`, `pendingPhotos = 0`으로 초기화한다.
  - `renderActiveTab()`은 현재 `cur()` 상태를 DOM에 반영할 뿐 상태를 리셋하지 않는다:
    - `renderTakeoff(tab)`은 기존 `setIsolated(null)` 호출을 제거하고 현재 `tab.isolated` 하이라이트를 그대로 반영한다.
    - `renderDiffBar(tab)`은 `tab.mode`를 덮어쓰지 않고 현재 `tab.mode`·`tab.cluster`·`tab.info.diff_summary`를 표시한다.
    - `#conflict` 배너는 `cur()?.conflict`를 반영한다.
- **탭 전환·빈 상태 전환 정리 (`activateTab(id | null)`)**:
  1. 진행 중 `request?.abort()`, `clearTimeout(settleTimer)`, `flight += 1`.
  2. 활성 포인터 캡처 해제, `pointers.clear()`, `drag = null`, `draft = []`, `ruler = []`, `hover = null`, `frame = null`, `lastMidClick = null`.
  3. `<canvas>` 비트맵 즉시 지우기(`clearRect`) 및 `#overlay.replaceChildren()`.
  4. `activeTabId = id` 설정 후 툴바·탭 바·사이드바·인스펙터·상태바 재렌더; `cur()`가 있으면 `refresh()`.
- **비동기 레이스 차단**:
  - `loadMarkup(tab)`이 끝날 때까지(`tab.markupReady === false`) 또는 소유권 충돌(`tab.markupBlocked`) 상태에서는 결함 작성 도구(`line`/`polygon`/`point`)와 인스펙터 결함 편집을 비활성화해 초기 로드가 사용자 편집을 덮어쓰지 못하게 한다.
  - `refresh(tab)`, `pickAt(tab, pt)`, `loadMarkup(tab)`, `edited(tab, defect)`, `save(tab)`, `uploadPhoto(tab, defect, file)`, `showPhoto(tab, defectId, img, path)`는 모두 시작 시점의 `tab`(및 `defectId`)을 인자로 받아 내부 호출까지 그대로 전달하며, `await` 완료 후 `tab.id === activeTabId`일 때만 DOM/버튼을 갱신한다.
  - `tab.pendingPhotos`: 사진 업로드 시작 시 `+1`, `finally`에서 `-1`. 업로드 진행 중(`pendingPhotos > 0`)에는 `report_docx`/`report_pdf` 내보내기 시 토스트 안내 후 중단하고, 탭 닫기·교체·`beforeunload`는 `tab.edits !== tab.savedEdits || tab.pendingPhotos > 0`을 모두 미완료 작업으로 간주한다.
  - 동일 탭 내 중복 요청 경쟁 방지: `tab.pickSeq`, 전역 `grepSeq`, `attrsSeq`를 증가시켜 최신 시퀀스 응답만 반영한다. `showPhoto(tab, defectId, img, path)`는 응답 후 `tab.id === activeTabId && tab.selectedId === defectId && img.isConnected`일 때만 `img.src`를 설정한다(불일치 시 Blob URL 생성 없이 반환).
- **모든 탭 범위 API에 `?tab=${encodeURIComponent(tab.id)}` 명시**.
- **초기화 부트스트랩 & 리스너 1회 바인딩**:
  - 앱 시작 시 `GET /api/workspace`를 먼저 호출하고, `workspace.tabs.length > 0`일 때만 첫 탭의 `/api/info?tab=<id>`를 요청한다(빈 워크스페이스·폴더 전용 시작 시 404 없음).
  - `diff-toggle`, `cluster-prev`, `cluster-next`, `ResizeObserver`, `beforeunload`, `keydown`, 전역 드래그앤드롭 리스너는 부팅 시 **단 1회**만 등록한다. `beforeunload`는 `[...tabsMap.values()].some((t) => t.edits !== t.savedEdits || t.pendingPhotos > 0)`을 검사한다.
  - `cur() === null`일 때 `#stage`의 모든 입력 핸들러(`pointerdown`, `pointermove`, `pointerup`, `pointercancel`, `wheel`, `dblclick`)와 `cameraChanged`, `refresh`, `fitTo`, `ResizeObserver` 콜백은 진입부에서 즉시 반환한다(`if (!cur()) return;`). 또한 탭 전용 툴바(`tools`, `fit`, `save`, `diff-group`)와 팔레트 명령을 비활성화하고, 폴더 기능(`열기`, `폴더`, `검색`, `속성`, `attrs_xlsx` 내보내기)은 그대로 동작한다.

### F1. 시작 화면·전역 드래그앤드롭·멀티 탭 바

- **상단 탭 바 (`#tabbar`, 34px)**:
  - 열린 탭 목록(`파일명`, Diff 탭 소형 배지 `비교`, 미저장 표시 점, `×` 닫기 버튼) + 우측 `+ 도면` 버튼 + `폴더` 버튼.
  - 미저장 편집 또는 진행 중 사진 업로드가 있는 탭을 닫거나 `전/후 교체`할 때 `confirm("저장하지 않은 결함 기록(또는 업로드 중인 사진)이 있습니다. 계속할까요?")`로 확인한다(§3).
- **시작 화면 (`#empty-state`)**:
  - `#stage` 내부의 절대 오버레이(`position: absolute; inset: 0; z-index: 5`)로 배치해 캔버스 영역에만 표시하며, F0의 `if (!cur()) return;` 진입 가드로 `#stage` 버블링·휠·더블클릭·`ResizeObserver` 호출을 차단한다(좌측 4탭 사이드바·상단 탭 바·하단 상태바는 탭 0개 폴더 모드에서도 정상 조작 가능).
  - 제목: `DWG · DXF 도면을 여기에 놓으세요`
  - 안내 1줄: `파일 1개는 뷰어 · 파일 2개는 변경 비교 · 3개 이상이나 폴더는 속성 일람표와 문자 검색으로 열립니다`
  - 버튼 3개: `도면 열기`(primary), `2개 도면 비교`, `폴더 열기`
- **전역 드래그앤드롭 (`window` `dragenter`/`dragover`/`dragleave`/`drop`)**:
  - 모든 파일 드래그 이벤트에 `e.preventDefault()`를 걸어 브라우저 파일 이탈을 막고 `#drop-overlay`를 표시한다.
  - 디렉터리 드롭 탐색 시 `FileSystemDirectoryReader.readEntries()`가 빈 배열을 반환할 때까지 반복 호출(Chromium 100개 단위 분할 대응)해 재귀 상대 경로를 수집한다. 폴더 선택(`<input webkitdirectory>`)은 `file.webkitRelativePath || file.name`을 사용한다.
  - 전송 전 `.dwg`/`.dxf`만 선별하고, 폴더 모드는 파일마다 `form.append("paths", relPath)`와 `form.append("files", file)`을 쌍으로 전송한다. 폴더 교체 요청은 진행 중 플래그로 직렬화한다.
  - 분기 규칙: 1파일 → 단일 탭 / 2파일(비-폴더) → Diff 탭(`lastModified` 오름차순, 같으면 자연수 파일명 오름차순 + 1클릭 `전/후 교체`) / 3개 이상 낱개 파일 또는 디렉터리 → 폴더 모드(`folder_name = "열린 도면 (N개)"` 또는 루트 폴더명).
  - `413` 응답 시 토스트: `"업로드 요청이 256 MB를 넘습니다. 터미널에서 cad serve <폴더>로 열어 주세요."`

### F2. 좌측 4탭 사이드바 (`비교` · `레이어·물량` · `속성` · `검색`)

- 좌측 패널(`272px`) 상단에 4개 세그먼트 탭 배치(기본 전환: Diff 탭 → `비교`, 단일 도면 → `레이어·물량`, 폴더만 열림 → `검색`).
- **`비교` 탭**: 비-Diff 상태에서는 안내 + `2개 도면 비교` 버튼; Diff 탭에서는 `문자·치수 변경` 목록(`flyTo`) + `변경 구역` 목록(`fitTo`).
- **`레이어·물량` 탭**: 레이어 목록 상단 1줄 필터 입력(`레이어 필터...`) + `켜기`/`끄기` + 체크박스 목록 + `#takeoff` 표(행 클릭 레이어 격리) + 접이식 블록 개수.
- **`속성` 탭**: 범위 토글(`현재 도면` / `폴더 전체 (N장)`, 폴더가 있을 때만 표시; 탭 0개이면 자동으로 `폴더 전체`) + 블록 선택 `<select>` + 컴팩트 속성 표 + `Excel 내보내기` 버튼.
  - 행 클릭: 폴더 범위일 때는 `row.file` 그대로 `POST /api/folder/open`으로 탭을 열어 활성화(basename 비교 금지). `row.layout === "Model"`이면 `(row.x, row.y)`로 `flyTo` + `.search-hit` 강조; `row.layout !== "Model"`(Paper Space)이면 기존 `.search-hit`를 제거하고 도면 탭만 연 뒤 토스트(`"레이아웃(${row.layout}) 항목이라 도면만 열었습니다"`).
- **`검색` 탭**: 검색어 입력창(`Enter` 또는 검색 버튼 실행) + 범위 토글(`현재 도면` / `폴더 전체`, 탭 0개이면 자동 `폴더 전체`).
  - 검색어가 비어 있고 폴더가 열려 있으면 `열린 폴더 (N장)` 도면 목록 표시(클릭 시 `POST /api/folder/open`).
  - 결과 행 클릭: `속성` 탭과 동일한 파일 열기 + `layout === "Model"` 분기 + `.search-hit` 강조.

### F3. 원클릭 `내보내기 ▾` 메뉴 & 선택 도형 연장·면적

- 툴바 우측 `내보내기 ▾` 버튼: `.toolbar`의 `overflow-x: auto`에 잘리지 않도록 `#export-menu`를 **툴바 바깥(body 직하위 또는 native `popover`)**에 배치해 버튼 기준 좌표로 띄운다(바깥 클릭/`Esc` 닫힘):
  - `변경 비교 PDF` (`diff_pdf`, Diff 탭 활성)
  - `변경·물량 Excel (5시트)` (`diff_xlsx`, Diff 탭 활성)
  - `물량 산출 Excel` (`takeoff_xlsx`, 탭 활성)
  - `속성 일람표 Excel` (`attrs_xlsx`, `scope=folder`이면 탭 0개여도 활성·`tab=` 생략; `scope=tab`이면 탭 활성)
  - `도면 벡터 PDF` (`drawing_pdf`, 탭 활성)
  - 구분선
  - `결함 보고서 DOCX` / `결함 보고서 PDF` (`report_docx` / `report_pdf`, 탭 활성; `tab.pendingPhotos > 0`이면 안내 후 중단, 미저장 편집 있으면 `await save(tab)` 후 생성)
- 우측 `#inspector` `pickDetails(hit)`:
  - `hit.length > 0`이면 `연장` 행(`lengthLabel(hit.length)`) 추가.
  - `hit.area > 0`이면 `면적` 행(`areaLabel(hit.area)`, ㎡ 및 원본 단위²) 추가.
- 브라우저 업로드 탭(`tab.info.uploaded === true`)에서 결함 저장 완료 토스트는 `"임시 세션에 저장했습니다"`로 표시한다(로컬 디스크 파일·로컬 폴더 파일은 기존 `"저장했습니다"`).

### F4. AutoCAD 손기억 & 하단 24px 상태바

- **휠 더블클릭 전체 보기 (`ZE`)**: `pointerup`에서 `ended.button === 1 && !ended.moved`인 두 번의 클릭이 `350ms` 이내·`6px` 이내로 들어오면 `fitTo(tab, tab.info.world_bbox)` 실행(중간 버튼 팬을 더블클릭으로 오인하지 않음, 탭 전환 시 기록 초기화).
- **`Ctrl+K` / `/` 명령 팔레트 (`#cmd-palette`)**:
  - `Ctrl+K`는 `e.preventDefault()` 호출; `/` 및 하단 상태바 `명령` 버튼으로도 오픈.
  - 팔레트 입력창이 열린 동안 `Enter`·`Esc`·`↑`·`↓`는 팔레트에서 소비(`stopPropagation`)해 캔버스 핸들러로 전달되지 않게 한다.
  - AutoCAD 별칭 + 한국어 동시 매칭: `ZE`, `DI`, `LAYISO`, `LAYON`, `LAYOFF`, `FIND`, `ATTRS`, `COMPARE`, `OPEN`, `FOLDER`, `INSPECTOR`, `EXPORT`(탭 없는 상태에서는 탭 전용 항목 비활성화).
- **`Ctrl+1` 우측 속성 패널 토글**: `e.preventDefault()` + `body.inspector-hidden` 토글. 데스크톱(`> 900px`)은 `main` 3열 → 2열로 캔버스 확장, 모바일(`≤ 900px`)은 기존 2×2 레이아웃에서 우측 패널만 숨기고 좌측 패널을 전폭으로 확장하는 규칙을 분리한다.
- **하단 24px 상태바 (`footer.statusbar`)**:
  - 기존 플로팅 `#coords` 제거 후 고정 하단 바로 이동(좌: 좌표+단위 / 중: 활성 레이어 격리 배지+`해제`, 폴더 배지 / 우: `Ctrl+1 속성`, `Ctrl+K 명령`).

---

## 4. `anti-defensive-build` 가드 및 컷 목록

### Added guards

| 가드 | 평상시 사용자가 이걸 만나는 상황 | 사용자가 보는 것 |
|---|---|---|
| 업로드 상대경로 OS 독립 정규화(조각별 `sanitize_filename` + 확장자 검증 + 중복명 접미사) & 물리 격리 | `.bak`/`.pdf` 혼재 폴더나 특수문자·중복명 파일을 드래그앤드롭할 때 | 폴더의 비-CAD 파일은 조용히 제외, 단일/비교 비-CAD 파일은 400 토스트, 동명/정규화 충돌 파일은 덮어쓰지 않고 모두 유지 (§3) |
| 동일 stem DWG/DXF sidecar `drawing_file` 소유권 검사 | 로컬 폴더에 `plan.dwg`와 `plan.dxf`가 함께 있고 한쪽에 결함을 저장한 뒤 다른 쪽을 열 때 | 소유권 불일치 시 409 알림, 다른 도면 결함을 덮어쓰거나 섞지 않음 (§3 사용자 데이터 보호) |
| `/api/open` 본문 상한 `256 MiB` 설정 | Axum 기본 2 MB 제한을 넘는 실제 건축 DWG나 도면 폴더를 올릴 때 | 정상 업로드; 초과 시 `cad serve <폴더>` 안내 토스트 |
| `SessionTempDir` Drop 정리 (직접 생성한 세션 폴더만) | `Ctrl+C`로 서버를 정상 종료할 때 | 세션 임시 업로드 폴더 삭제(창 강제 종료 시에는 OS 임시 폴더에 남음) |
| `POST /api/folder/open`의 `FolderState.files` 화이트리스트 + 로컬 폴더 `PathScope` | 폴더 검색/속성 결과 클릭으로 다른 도면 탭을 열 때 | 열린 폴더 범위 안의 도면만 열림; 임의 경로·외부 심볼릭 링크 차단 (§3) |
| 미저장 결함·진행 중 사진 업로드 확인(`confirm`, `beforeunload`, 보고서 대기 안내) | 편집·업로드 중 탭 `×`, `전/후 교체`, 창 닫기, 보고서 내보내기를 누를 때 | 확인창/안내 표시로 결함·사진 유실 방지 (§3 사용자 데이터 보호) |
| `Content-Disposition` 고정 ASCII 파일명 | 한글 파일명(`평면도_1층.dwg`)을 내보낼 때 | HTTP 헤더 오류 없이 정상 다운로드, 브라우저는 한글 파일명으로 저장 |

### Left out, and the result

| 뺀 것 | 사용자가 겪는 결과 |
|---|---|
| 브라우저 업로드 파일의 세션 간 영구 저장 | 단일·비교 업로드는 같은 세션 재드롭에서는 유지되고 폴더 재드롭은 새 사본이 되며 서버를 끄면 사라짐(도면 옆 영구 저장은 `cad serve <파일\|폴더>` 또는 v0.4 Tauri 앱 사용) |
| 서버 재시작 시 열린 탭/최근 파일 복원 | 서버를 다시 켜면 빈 시작 화면에서 다시 열어야 함 |
| 다중 탭 동시 분할 뷰(Split View) | 한 번에 1개 탭 캔버스만 표시(탭 바로 즉시 전환) |
| 2개 이상 폴더 동시 마운트 | 새 폴더를 열면 기존 폴더 워크스페이스를 교체(열려 있던 개별 도면 탭은 유지) |
| Paper Space 캔버스 렌더 및 좌표 점프 | 레이아웃 속성·검색 행 클릭 시 도면 탭만 열고 Model Space 좌표로 이동하지 않음 |
| CAD 도형 편집·DWG 다시 쓰기 | 뷰어·비교·물량·속성·검색·결함 마크업·내보내기 전용 |
| Tauri 2 네이티브 설치 패키지 | v0.3은 단일 바이너리 `cad` + 로컬 브라우저로 동작(Tauri 패키징은 다음 마일스톤) |

---

## 5. 수용 기준 (Done when)

1. **무인자 실행·빈 상태·`--open` 계약**: `cad`(무인자)는 `open: true`로, `cad serve`(무인자)는 `open: false`(기존 `--open` 선택)로 빈 워크스페이스를 기동하고 `GET /api/workspace`가 `tabs: []`를 반환한다. `cad serve <dir>`는 `root = <dir>` 및 `PathScope`로 초기 폴더 워크스페이스를 적재하며, `--diff`와 디렉터리 동시 지정은 오류를 반환한다.
2. **업로드·동명 비교·하위폴더·동일 stem·탭·교체**: `POST /api/open`으로 1파일, **같은 파일명(`plan.dwg`) 2파일 Diff**, 하위 디렉터리 및 동일 stem(`A/plan.dwg` + `A/plan.dxf`) 포함 폴더를 올릴 수 있고, `POST /api/tabs/{id}/swap`(새 `tab_id` 발급 + 원본 존재 검증 + 기존 탭 제거)과 `DELETE /api/tabs/{id}`가 정상 동작하며, 경로 탈출(`../`, 절대경로, 드라이브 접두)이 차단·정규화된다.
3. **업로드 탭 결함·사진·보고서 왕복 & 소유권 격리**: 브라우저 업로드 탭(업로드 폴더에서 연 탭 포함)에서 **`POST /api/photos?tab=<id>` → 반환된 `photo_path` 반영 → `PUT /api/markup?tab=<id>`(ETag) → `POST /api/export?kind=report_pdf&tab=<id>`** 왕복이 성공하고, exported XLSX/PDF 및 `FileError`에 임시 경로가 노출되지 않는다. 로컬 폴더에 `plan.dwg`와 `plan.dxf`가 공존할 때 한쪽 sidecar를 다른 쪽이 읽거나 덮어쓰지 못한다(`409`).
4. **속성·검색·폴더 열기(탭 0개 포함)**: `GET /api/attrs`와 `GET /api/grep?q=...`(`GrepReport` 형식)가 `scope=tab` 및 `scope=folder`(탭 0개 상태 포함, 인메모리 캐시)에서 정확한 JSON을 반환하고, `POST /api/folder/open`이 하위 디렉터리 포함 폴더 내 파일만 탭으로 열며 동시 요청에도 중복 탭을 만들지 않는다.
5. **통합 7종 내보내기**: `POST /api/export?kind=...`로 7종 포맷(`diff_pdf`, `diff_xlsx`, `takeoff_xlsx`, `attrs_xlsx`, `drawing_pdf`, `report_docx`, `report_pdf`)이 모두 유효한 매직 바이트(`%PDF-` 또는 `PK\x03\x04`)로 내려오며, 탭 0개 폴더 모드에서 `attrs_xlsx&scope=folder`가 성공하고, 비-Diff 탭에서 `diff_*` 요청 시 `400`을 반환한다.
6. **선택 도형 연장·면적**: `GET /api/pick`이 `LINE`에 `length`, 닫힌 `POLYLINE`/`CIRCLE`에 `length`+`area`, `HATCH`에 `area`(length 생략)를 반환한다.
7. **보안·호환 회귀**: 신규 `/api/*` 엔드포인트 전부가 토큰 없음 `401`, 외부 Origin `403`을 반환한다. 기존 `tests/m3_serve.rs` 8개 테스트 포함 전체 Rust 테스트 + `node --test web/cadv.test.mjs` 통과.
8. **프론트엔드 UI/UX 검증**:
   - `1440×900` 및 `390×844`에서 빈 시작 화면(포인터 차단), 탭 0개 폴더 워크스페이스, 멀티 탭 전환 시 미저장 결함·레이어 격리·도구·충돌 배너 격리, Diff 4탭 사이드바, 속성/검색 점프(Paper Space 분기 포함), 툴바 밖 `내보내기 ▾` 메뉴, `Ctrl+K` 명령 팔레트, `Ctrl+1` 패널 토글, 하단 24px 상태바, 선택 도형 연장·면적 표시가 콘솔 에러 0건으로 동작.
   - `impeccable detect --json --changed` 0건.

---

## 6. 구현 Wave 계획 (OCI Claude Opus 5.6 `high` worktree)

`main`에 빈 워크스페이스 미지원 중간 상태가 머물지 않도록 통합 브랜치(`v0.3`)에서 2-Wave를 순차 통합한 뒤 전체 검증 통과 시 `main`에 머지한다:

1. **Wave 1 — `V03-Backend`** (`src/main.rs`, `src/markup.rs`, `src/batch.rs`, `src/attrs.rs`, `src/grep.rs`, `src/serve.rs`, `tests/m3_serve.rs`, `tests/v03_workspace.rs`):
   - B1~B4 전체 구현 + HTTP 계약 통합 테스트(`v03_workspace.rs`) + 전체 Rust 게이트 통과.
2. **Wave 2 — `V03-Frontend`** (`web/index.html`, `web/styles.css`, `web/app.js`):
   - Wave 1 커밋 기반으로 F0~F4 구현 + 실제 브라우저(`impeccable shot` / Aside) `1440×900`·`390×844` 시각 검증 + `impeccable detect` 0건 확인.
3. **최종 독립 검수**: 로컬 **GPT-6.3 Astra `xhigh`** (`anti-defensive-build`) 교차 모델 코드 리뷰 → `APPROVE` 후 `main` 머지.

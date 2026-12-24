# `BiteFoundry/cad` v0.4 구현 설계서 — 100% 브라우저 WASM 웹 앱 (`bitefoundry.dev/cad/`)

```text
Goal: 기존 `web/` UI·UX를 포크하지 않고 Rust 코어를 WebAssembly(`wasm32-unknown-unknown`) Web Worker로 구동해 `https://bitefoundry.dev/cad/`에서 무설치·무전송(100% 브라우저 로컬) 전체 기능 체험이 가능한 웹 CAD 앱을 완성한다.
Size: core 약 1,470줄(기존 `serve.rs` 이동 ~260줄 + 신규 생산 코드 ~1,210줄: Rust 인메모리/폰트/공용 코어 ~330줄 + `crates/cad-wasm` ~390줄 + 프론트 `transport.js`/`wasm-worker.js`/샘플·JSON 입출력 ~390줄 + `scripts/build-web.mjs`·`bitefoundry-site` 라우팅 ~100줄); 전체 생산 코드 변경(이동 포함 diff 기준)이 3 x 1,470 = 4,410줄을 넘기면 중단하고 보고
Don't: 외부 백엔드 업로드 서버, `web/` UI 포크(이중 HTML/CSS/JS), 인라인 `<script>`/`style=`, 외부 CDN 폰트·스크립트 의존성, 프론트엔드 번들러(Vite/Webpack), 로그인·DB·클라우드 저장, 인위적 기능 잠금/워터마크/임의 WASM 파일 크기 상한, Tauri 패키징, `dist/` 산출물 git 커밋, 면피 문구(disclaimer)
Done when: W1(Rust 코어 인메모리·공용 워크스페이스·`cad-wasm` 호스트 테스트 + Node 24 실제 `.wasm` 런타임 7종 export 검증 + 전체 워크스페이스 Rust 게이트) + W2(`transport.js`·`wasm-worker.js`·샘플 4종·마크업 JSON 입출력·`build-web.mjs`·파일별 `node --check`·실제 브라우저 E2E 및 `impeccable detect` 0건) + 기존 `cad serve` / CLI / MCP 회귀 테스트 전항목 통과
Objections: 보고서 한 섹션에 file:line 근거와 함께 기재
```

> 기준선: v0.3 미니멀리즘 UI + Light/Dark 테마 (`main` `5b124c8`, 159 Rust 테스트 + 3 Node 테스트 통과, `impeccable detect` 0건, [PLAN-v0.3.md](./PLAN-v0.3.md)).
> 사전 검증 완료 (2026-12-25 `wasm-spike`, Rust `1.99.1`): `acadrust =0.6.9`, `bitefoundry-xlsx v0.20.3`, `bitefoundry-docx v0.20.3`, `krilla 0.8.2`, `cosmic-text 0.19.0` (`wasm-web`), `tiny-skia 0.12.0`, `image 0.25.10`, `wasm-bindgen =0.2.131` 전 크레이트가 `[lints.rust] unsafe_code = "forbid"` 상태에서 `wasm32-unknown-unknown` 릴리스 링크까지 무오류 통과. 기본 release 기준 Brotli `1.71 MB` (`wasm-release` 프로파일 적용 시 추가 절감).
> 설계 원칙: `anti-defensive-build` 준수, `unsafe_code = "forbid"` 유지, **웹 체험판(`bitefoundry.dev/cad/`) = 로컬 `cad serve` = 향후 Tauri 2 데스크톱 앱**이 동일한 `web/` UI와 동일한 Rust 코어를 공유한다.

---

## 1. v0.4 범위 요약 및 라인 예산

| 파트 | 작업 | 핵심 산출 | 이동 코드 | 신규 Core | 3×N 정지선 |
|---|---|---|---:|---:|---:|
| **R1** | `Cargo.toml` 워크스페이스 + 타깃별 의존성/게이팅 + 공용 폰트 로더 + 테스트 폰트 확보 | `Cargo.toml` (`members = [".", "crates/cad-wasm"]`, `default-members = ["."]`, `[profile.wasm-release]`), `#[cfg(not(target_arch = "wasm32"))]` 모듈/import 게이팅(`attrs`/`grep`/`pdf`/`report`/`markup`/`load`/`lib`), `src/fonts.rs` (`register_font_bytes -> Result<usize>`, 단일 폰트 슬롯 + `generation`), `web/fonts/{cad-kr.ttf,OFL.txt}` | ~0줄 | ~100줄 | 300줄 |
| **R2** | 코어 모듈 인메모리 바이트 API 추출 + DOCX UTC 시각 주입 | `load_drawing_bytes`, `takeoff_xlsx_bytes`, `diff_xlsx_bytes`, `attrs_xlsx_bytes`, `drawing_pdf_bytes`, `diff_pdf_bytes`, `inspection_docx_bytes` (`ReportOptions.timestamp_utc`로 WASM `SystemTime::now()` panic 방지), `inspection_pdf_bytes`, `encode_field_photo` | ~0줄 | ~170줄 | 510줄 |
| **R3** | 공용 워크스페이스 코어 (`src/workspace.rs`) | `Mode`, `Scope`, `Visibility`, `ExportKind`, `TabCore`(`uploaded` 분기 보존), `info_json`, `pick_entity`, `viewport_cadv`, `export_tab_bytes`(불변 조건 5종 유지), `is_cad_name`, `folder_upload_name`, `sanitize_name`을 `src/serve.rs`와 `crates/cad-wasm`이 공유 | ~260줄 | ~60줄 | 960줄 |
| **R4** | `crates/cad-wasm` 인메모리 워크스페이스 & `wasm-bindgen` 진입점 + 실제 `.wasm` 런타임 테스트 | `MemWorkspace` (탭/폴더/ETag 마크업/EXIF-safe JPEG 사진/7종 내보내기/구조화 HTTP-동등 오류) + `#[wasm_bindgen] WasmEngine` + 호스트 `cargo test -p cad-wasm` + Node 24 실제 `.wasm` 7종 export 검증 | ~0줄 | ~390줄 | 1,170줄 |
| **F1** | `web/transport.js` + `web/wasm-worker.js` + 상대경로 전환 | `HttpTransport` vs `WasmTransport` (단일 비행 FIFO 큐, 순서 보존 `FormData` 배열 직렬화, `/api/viewport` 최신 1건 병합 + 지연 폐기, Worker 치명 오류 시 `t1` 재사용 금지, 최초 PDF/보고서 내보내기 시 `cad-kr.ttf` 지연 로드 및 `response.ok`+face 검증), `./` 상대경로 통일 | ~0줄 | ~250줄 | 750줄 |
| **F2** | 세일즈용 시작 화면 샘플 4종 + 웹 마크업 JSON 트랜잭션 입출력 | `#empty-state`에 WASM 전용 모노크롬 샘플 버튼 4개 + `?sample=<id>` 딥링크 + Rev1/Rev2 고정 순서 + `etag === null` 조건부 교량 시딩 + `#export-menu`의 `data-action` 분리 마크업 JSON 저장/트랜잭션 불러오기 | ~0줄 | ~140줄 | 420줄 |
| **D1** | 빌드·로컬 프리뷰 스크립트 + `bitefoundry-site` `/cad/` 라우팅 준비 | `scripts/build-web.mjs` (`--locked` + `wasm-release` + `wasm-bindgen` + 선택 `wasm-opt` + 정적 번들 `dist/web/` + `--serve` 프리뷰) + `bitefoundry-site` `/cad`→`/cad/` 301·CAD CSP(HTML+Worker)·재검증 캐시 정책 | ~0줄 | ~100줄 | 300줄 |
| **합계** | | | **~260줄** | **~1,210줄** | **4,410줄** |

---

## 2. Rust 코어 & WASM 엔진 설계 (`R1`~`R4`)

### R1. `Cargo.toml` 워크스페이스 구조, 타깃 게이팅 및 `src/fonts.rs`

**워크스페이스 구성 (`Cargo.toml`, `crates/cad-wasm/Cargo.toml`)**
- 루트 `Cargo.toml`에 워크스페이스를 선언하되 `default-members = ["."]`로 두어 기존 루트 명령의 기본 대상을 유지한다. 단, 검증 게이트는 `--workspace`를 명시해 `cad-wasm`도 빠짐없이 검사한다(§6 참조).
- 루트 `cad`의 의존성을 타깃별로 분리한다:
  - 공용 `[dependencies]`: `anyhow`, `base64`, `bitefoundry-docx`, `bitefoundry-xlsx`, `foldhash`, `image`, `krilla`, `serde`, `serde_json`, `sha2`, `smol_str`.
  - `[target.'cfg(not(target_arch = "wasm32"))'.dependencies]`: `acadrust = { version = "=0.6.9", default-features = false, features = ["parallel"] }`, `axum`, `bitefoundry-mcp`, `bitefoundry-runtime`, `bitefoundry-serve`, `clap`, `cosmic-text = "0.19"`, `tiny-skia = { version = "0.12", default-features = false, features = ["std", "simd", "png-format"] }`, `tokio`.
  - `[target.'cfg(target_arch = "wasm32")'.dependencies]`: `acadrust = { version = "=0.6.9", default-features = false }`, `cosmic-text = { version = "0.19", default-features = false, features = ["std", "swash", "wasm-web"] }`, `tiny-skia = { version = "0.12", default-features = false, features = ["std", "png-format"] }`.
- `[profile.wasm-release]` 추가 (기존 네이티브 `[profile.release]`의 `opt-level = 3` 유지):
  ```toml
  [profile.wasm-release]
  inherits = "release"
  opt-level = "s"
  lto = true
  codegen-units = 1
  strip = true
  panic = "abort"
  ```
- `crates/cad-wasm/Cargo.toml`:
  - `edition = "2024"`, `license = "MIT"`, `[lib] crate-type = ["cdylib", "rlib"]`, `[lints.rust] unsafe_code = "forbid"`.
  - 직접 사용하는 크레이트만 선언(`cad = { path = "../.." }`, `serde`, `serde_json`, `wasm-bindgen = "=0.2.131"`; `sha2`·`smol_str`·`js-sys`·`web-sys` 등 미사용 선언 금지 → `cargo machete` 통과). Wave 1에서 `Cargo.lock`을 `wasm-bindgen =0.2.131`(및 연동 `js-sys`)으로 갱신·고정한다.

**`wasm32` 모듈 및 import 게이팅 (누락 방지 목록)**
- `src/lib.rs`: 크로스 플랫폼(`attrs`, `diff`, `fonts`, `geom`, `grep`, `load`, `markup`, `model`, `pdf`, `render`, `report`, `spatial`, `takeoff`, `workspace`) / `#[cfg(not(target_arch = "wasm32"))]`(`batch`, `mcp`, `serve`, `spike`).
- `FileError`는 `src/model.rs`에 정의하고 `src/batch.rs`에서 `pub use crate::model::FileError;`로 재노출하며, `src/batch.rs:10`의 미사용 `serde::{Deserialize, Serialize}` import를 제거한다.
- **`src/grep.rs`**: `FileError`를 `crate::model::FileError`에서 import. `std::path::{Path, PathBuf}`, `anyhow::{Result, ensure}`, `crate::batch::{collect_cad_files, display_name, map_cad_files}`, `crate::model::Unit`, `grep_path`, `grep_files`를 `#[cfg(not(target_arch = "wasm32"))]`로 게이팅한다.
- **`src/attrs.rs`**: `FileError`를 `crate::model::FileError`에서 import. `std::path::Path`, `anyhow::Context`, `crate::batch::{collect_cad_files, display_name, map_cad_files}`, `crate::model::Unit`, `extract_attrs`, `write_attrs_xlsx`를 `#[cfg(not(target_arch = "wasm32"))]`로 게이팅한다(`anyhow::Result`는 `attrs_xlsx_bytes`를 위해 공용 유지).
- **`src/load.rs`**: `std::path::Path`, `load_raw`, `load_drawing`, `read_document`를 `#[cfg(not(target_arch = "wasm32"))]`로 게이팅하고 `load_raw_bytes`, `load_drawing_bytes`, `translate_document`를 크로스 플랫폼으로 둔다.
- **`src/pdf.rs`**: `std::path::Path`는 PDF 제목·파일명(`file_name(Path::new(...))`) 생성에 쓰이므로 **공용 유지**하고, `bitefoundry_runtime::write_atomic_config`, `write_drawing_pdf`, `write_diff_pdf`, `Sheet::write`만 `#[cfg(not(target_arch = "wasm32"))]`로 게이팅한다.
- **`src/report.rs`**: `std::path::Path`, `bitefoundry_runtime::write_atomic_config`, `crate::markup::resolve_photo_path`, `field_photo`, `write_inspection_docx`, `write_inspection_pdf`를 `#[cfg(not(target_arch = "wasm32"))]`로 게이팅한다.
- **`src/markup.rs`**: `std::fs`, `std::io::ErrorKind`, `std::path::{Component, Path, PathBuf}`, `use bitefoundry_runtime::{...};` 전체(`PathScope`, `check_unlinked`, `hex_encode`, `sanitize_filename`, `write_atomic_no_follow`), 공개 디스크 함수(`sidecar_path_for`, `lock_path_for`, `photos_dir_for`, `load_markup`, `save_markup`, `append_defect`, `store_field_photo`, `resolve_photo_path`) 및 비공개 디스크 헬퍼(`check_photo_paths`, `check_owner`, `check_sidecar_owner`, `read_sidecar`, `write_sidecar`, `lock_sidecar`, `src/markup.rs:303-375`)를 모두 `#[cfg(not(target_arch = "wasm32"))]`로 게이팅한다.

**공용 폰트 로더 (`src/fonts.rs`) + 테스트 폰트 자산 (`web/fonts/`)**
- `web/fonts/cad-kr.ttf` (SIL OFL 1.1 **NanumGothic Regular**, 전 한글 11,172자 포함)와 `web/fonts/OFL.txt`를 **Wave 1**에서 확보해 호스트/WASM 테스트와 Wave 2 배포 번들이 동일 자산을 사용한다.
- `PREFERRED_FAMILIES`: `["Malgun Gothic", "Apple SD Gothic Neo", "Pretendard", "Noto Sans CJK KR", "Noto Sans KR", "NanumGothic", "Nanum Gothic", "DejaVu Sans"]`.
- 단일 폰트 슬롯 `static REGISTERED_FONT: Mutex<Option<Vec<u8>>>` + `static FONT_GEN: AtomicU64`:
  - `pub fn register_font_bytes(bytes: Vec<u8>) -> Result<usize>`: 임시 `fontdb::Database`에 `load_font_data(bytes.clone())`를 적용해 실제로 추가된 face 수(`db.len()`)가 0이면 `Err(anyhow!("no valid font face found"))`를 반환한다(손상 파일·HTML 404 본문 등록 차단). `faces > 0`일 때만 `REGISTERED_FONT`에 저장하고 `FONT_GEN.fetch_add(1, Ordering::Release)` 후 `Ok(faces)`를 반환한다.
  - `pub fn generation() -> u64`.
  - `pub fn new_font_system() -> (FontSystem, Option<String>)`:
    - `#[cfg(not(target_arch = "wasm32"))]`: `FontSystem::new()` + `REGISTERED_FONT`가 있으면 `db_mut().load_font_data(...)`.
    - `#[cfg(target_arch = "wasm32")]`: `FontSystem::new_with_locale_and_db("ko-KR".to_string(), fontdb::Database::new())` + `REGISTERED_FONT`가 있으면 `db_mut().load_font_data(...)`.
    - `PREFERRED_FAMILIES` 중 DB에 존재하는 첫 패밀리 이름을 `Some(String)`으로 반환하고, 없으면 DB 첫 face의 첫 패밀리 이름을 반환한다(빈 DB면 `None` → `Family::SansSerif`).
- `src/render.rs`, `src/pdf.rs`, `src/report.rs`의 각 텍스트 엔진은 기존 `family: Family<'static>` 대신 **`family: Option<String>`**을 소유하고 shaping 호출 시 `let family = self.family.as_deref().map_or(Family::SansSerif, Family::Name);`로 `Attrs::new().family(family)`를 구성한다(수명 오류 방지).
- `src/render.rs`의 `TextEngine::shared()`는 `generation: u64`를 함께 보관하고 `fonts::generation() != engine.generation`이면 `TextEngine`을 재생성한다.

### R2. 코어 모듈 인메모리 바이트 API 추출

모든 기존 파일 경로 기반 공개 API 시그니처와 동작은 그대로 유지한다.

1. **`src/load.rs`**:
   - `pub fn load_raw_bytes(file_name: &str, bytes: &[u8], input_unit_override: Option<Unit>) -> Result<Drawing>`
   - `pub fn load_drawing_bytes(file_name: &str, bytes: &[u8], input_unit_override: Option<Unit>) -> Result<Drawing>`
   - `read_document_bytes(file_name, bytes)`는 확장자(`.dwg` / `.dxf`, 대소문자 무시)로 분기한다:
     - `"dwg"` → `DwgReader::from_stream_with_options(Cursor::new(bytes), DwgReadOptions::default().without_roundtrip_data()).read()` (`from_stream_with_options`는 `Self`를 반환)
     - `"dxf"` → `DxfReader::from_reader(Cursor::new(bytes.to_vec())).and_then(|r| r.read())` (`from_reader`는 `Result<Self>`를 반환하며 `R: 'static` 필요)
     - 오류는 `anyhow!("cannot read {file_name}: {cause}")`로 변환한다.
   - `translate_document(doc: CadDocument, source_path: PathBuf, input_unit_override: Option<Unit>) -> Drawing`을 `load_raw`와 `load_raw_bytes`가 공유한다.
2. **`src/takeoff.rs`**:
   - `pub fn takeoff_xlsx_bytes(report: &TakeoffReport, delta: Option<&TakeoffDiff>) -> Result<Vec<u8>>`
   - `pub fn diff_xlsx_bytes(report: &TakeoffReport, delta: &TakeoffDiff, changes: &[TextChange]) -> Result<Vec<u8>>`
   - 공통 빌더가 `XlsxWorkbook::create_blank()?` → `workbook.apply_in_memory(&structure, &CalcDiff::default(), opts)?` → `workbook.apply_in_memory(&values, &CalcDiff::default(), opts)?`를 수행하고, 바이트 경로는 `let (bytes, _) = workbook.apply_edits_bytes(&styling, opts)?; Ok(bytes)`, 파일 경로는 기존 `dst.exists()` 검사 + `create_dir_all` 후 `workbook.apply_edits_save(dst, &styling, opts)`를 유지한다.
3. **`src/attrs.rs`**:
   - `pub fn attrs_xlsx_bytes(report: &AttrsReport) -> Result<Vec<u8>>`: 동일하게 `apply_in_memory(&structure, &CalcDiff::default(), opts)?`, `apply_in_memory(&values, &CalcDiff::default(), opts)?`, `let (bytes, _) = workbook.apply_edits_bytes(&styling, opts)?; Ok(bytes)`.
4. **`src/pdf.rs`**:
   - `pub fn drawing_pdf_bytes(drawing: &Drawing, opts: &PdfOptions) -> Result<Vec<u8>>`
   - `pub fn diff_pdf_bytes(report: &DiffReport, opts: &PdfOptions) -> Result<Vec<u8>>`
   - 소비 메서드는 Clippy 1.99 `wrong_self_convention` 규칙에 맞춰 **`Sheet::into_bytes(mut self, fit: PageFit) -> Result<Vec<u8>>`**로 명명한다. 네이티브 `Sheet::write`는 `self.into_bytes(fit)` 결과를 `write_atomic_config(dst, &bytes)`로 기록한다.
5. **`src/report.rs`**:
   - `ReportOptions`에 `pub timestamp_utc: Option<String>` 필드를 추가하고(`Default`는 `None`), 구조체 리터럴로 직접 생성하는 네이티브 호출부 2곳(`src/main.rs:618`, `src/mcp.rs:744-747`)에 `..ReportOptions::default()`(또는 `timestamp_utc: None`)를 추가한다.
   - **WASM `SystemTime::now()` panic 방지**: `bitefoundry-docx v0.20.3`의 `apply_edits_bytes`는 `EditOptions.timestamp_utc == None`일 때 `std::time::SystemTime::now()`를 호출해 `wasm32-unknown-unknown`에서 panic한다. 따라서 `DocxDocument::create_blank()?.apply_edits_bytes(&docx.edits, &EditOptions { timestamp_utc: opts.timestamp_utc.clone(), ..EditOptions::default() })`로 호출하고, WASM Worker가 항상 `YYYY-MM-DDTHH:MM:SSZ` 형식의 UTC 시각을 넘긴다.
   - `pub fn inspection_docx_bytes<F>(drawing: &Drawing, markup: &MarkupFile, opts: &ReportOptions, read_photo: F) -> Result<Vec<u8>> where F: Fn(&str) -> Result<Vec<u8>>`
   - `pub fn inspection_pdf_bytes<F>(drawing: &Drawing, markup: &MarkupFile, opts: &ReportOptions, read_photo: F) -> Result<Vec<u8>> where F: Fn(&str) -> Result<Vec<u8>>`
   - `read_photo`는 `defect.photo_path`가 `Some(photo_path)`일 때만 호출되며, 참조 사진이 없으면 **`Err(...)`를 그대로 전파**한다(`Ok(None)`으로 삼키지 않아 `tests/m4_markup_report.rs:423-435` 계약을 보존).
   - `inspection_docx_bytes`는 `let (bytes, _) = DocxDocument::create_blank()?.apply_edits_bytes(&docx.edits, &edit_opts)?; Ok(bytes)`로 `DocxError`를 `anyhow::Result<Vec<u8>>`로 변환한다.
6. **`src/markup.rs`**:
   - 크로스 플랫폼 유지: `DefectKind`, `DefectGeometry`, `Defect`, `MarkupFile`, `LoadedMarkup`, `SaveCondition`, `SaveError`, `OwnershipError`, `pub fn sha256_hex(bytes: &[u8]) -> String`(순수 Rust hex 변환), `pub fn encode_field_photo(raw_bytes: &[u8]) -> Result<Vec<u8>>`(EXIF 방향 보정 + 1600px Lanczos3 + JPEG q=85), `pub fn check_owner_name(drawing_name: &str, owner: &str) -> std::result::Result<(), OwnershipError>`, `pub fn photos_dir_name(drawing_name: &str) -> String`, `pub fn validate_relative_photo_path(drawing_name: &str, photo_path: &str) -> Result<String>`(반환값은 검증된 파일명).

### R3. 공용 워크스페이스 코어 (`src/workspace.rs`)

`src/serve.rs`와 `crates/cad-wasm`이 동일한 계약으로 동작하도록 순수 로직을 `src/workspace.rs`로 추출한다:
- 공용 타입: `Mode` (`Normal`/`Diff`), `Scope` (`Tab`/`Folder`), `Visibility`, `ExportKind` (`file_type()`), `TabCore` (`file_name`, `old_file_name`, `uploaded`, `drawing`, `diff`, `takeoff`, `takeoff_delta`, `info`), `ExportError` (`BadRequest(String)`, `Conflict(String)`, `Internal(String)`).
- **`build_tab_core`의 기존 `uploaded` 계약 유지**:
  - `uploaded == true`일 때만 `takeoff.file`, `diff.{old_file, new_file}`, `takeoff_delta.{old_file, new_file}`를 basename(`file_name`)으로 치환한다.
  - `uploaded == false`(로컬 디스크 파일·폴더)일 때는 기존 `src/serve.rs:455-470`과 동일하게 원본 경로를 유지해 `tests/v03_workspace.rs` 및 로컬 Excel/JSON 경로 계약을 보존한다.
  - 로컬 물리 경로(`path: PathBuf`, `old_path: Option<PathBuf>`)는 `src/serve.rs::TabEntry`가 그대로 소유한다.
- **공용 함수**:
  - `info_json(drawing, &takeoff, old_and_diff)`
  - `pick_entity(tab: &TabCore, at: Point, tol: f64, near: Aabb, shown: &Visibility) -> Option<Value>`
  - `viewport_cadv(tab: &TabCore, view: Aabb, px_w: u32, px_h: u32, shown: &Visibility, overscan: f64) -> Vec<u8>`
  - `export_tab_bytes<LM, RP>(kind: ExportKind, tab: &TabCore, report_opts: &ReportOptions, load_markup: LM, read_photo: RP) -> std::result::Result<Vec<u8>, ExportError>`
    - 불변 조건 5종 고정:
      1. `load_markup`는 오직 `ExportKind::ReportDocx`와 `ExportKind::ReportPdf`에서만 호출한다.
      2. `load_markup`가 `OwnershipError`를 반환하면 `ExportError::Conflict`(HTTP `409`)로 매핑한다.
      3. `read_photo` 오류(참조된 사진 누락 포함)는 삼키지 않고 오류로 반환한다.
      4. `scope=folder` 무탭 허용은 `ExportKind::AttrsXlsx`에만 적용한다.
      5. `src/serve.rs`는 `/api/report`의 `"inspection-report.<ext>"`와 `/api/export`의 `"cad-export.<ext>"` 다운로드명 및 MIME을 그대로 유지한다.
  - `is_cad_name(name: &str) -> bool`, `sanitize_name(raw: &str, fallback: &str) -> String`, `folder_upload_name(raw: &str) -> Option<String>`, `dedup_folder_name(name: &str, used: &mut HashSet<String>) -> String`(`_2`, `_3` 접미사 공용화).

### R4. `crates/cad-wasm` (`MemWorkspace` + `WasmEngine`)

**구조 (`crates/cad-wasm/src/workspace.rs`, `crates/cad-wasm/src/lib.rs`)**
- `MemWorkspace`: 순수 Rust 구조체(호스트 `cargo test -p cad-wasm`으로 전 메서드 검증 가능).
  - 오류: `#[derive(Serialize)] pub struct MemError { pub status: u16, pub message: String }` (HTTP `400`/`404`/`409`/`412`/`500`과 1:1 일치).
  - 상태:
    - `next_id: u64`, `next_folder_seq: u64`
    - `tabs: Vec<MemTab>` (`id`, `storage_key`, `source_bytes: Arc<[u8]>`, `old_source_bytes: Option<Arc<[u8]>>`, `core: TabCore`; 탭 닫기 시 즉시 해제)
    - `folder: Option<MemFolder>` (`seq`, `label`, `files: Vec<MemFolderEntry { name, storage_key, bytes: Arc<[u8]> }>`, `attrs: AttrsReport`, `texts: Vec<GrepMatch>`, `errors: Vec<FileError>`)
    - `staging_folder: Option<(Option<String>, Vec<(String, Vec<u8>)>)>`: `js_sys` 의존성 없이 다중 파일 바이트를 FFI로 전달하기 위한 스트리밍 빌더(`begin_folder` → `push_folder_file`* → `finish_folder`). `finish_folder`가 `400`(유효한 `.dwg`/`.dxf` 0건)으로 실패해도 **기존 `self.folder`를 유지**하고 `staging_folder`만 비운다(`tests/v03_workspace.rs:557-668`과 동일 계약).
    - `markups: HashMap<String, Vec<u8>>` (`storage_key` → `MarkupFile` JSON)
    - `photos: HashMap<(String, String), Vec<u8>>` (`(storage_key, file_name)` → EXIF 보정·1600px JPEG)
  - **`storage_key` 격리 규칙 (`serve.rs`와 동일)**:
    - 단일/비교 탭: `format!("{}/{}", &sha256_hex(bytes)[..16], safe_name)`.
    - 폴더 내 파일: `format!("folder-{seq}/{idx:04}/{base}")` (`A/plan.dwg`와 `A/plan.dxf` 완전 격리 + `dedup_folder_name`으로 중복명 `_2` 부여).
- **WASM 엔드포인트 전체 계약 (호스트·Worker·프론트 1:1 고정)**:

| 경로 / 메서드 | 입력 계약 | 성공 응답 계약 | 오류 상태 |
|---|---|---|---|
| `GET /api/workspace` | 없음 | `{ tabs, folder }` | - |
| `POST /api/open` | 순서가 보존된 `parts[]`: 단일 `file`, 비교 `old`+`new`, 또는 `mode=folder` + `paths[]`·`files[]` 쌍 + 선택 `folder_name` | `{ opened_tab, workspace }` | `400` (비-CAD/빈 폴더/필드 누락) |
| `DELETE /api/tabs/{id}` | 경로 `id` | `{ workspace }` | `404` |
| `POST /api/tabs/{id}/swap` | 경로 `id` (원래 위치에 새 `tab_id` 발급) | `{ tab_id, workspace }` | `400` (비-Diff), `404` |
| `POST /api/folder/open` | JSON `{ file }` (동일 `storage_key` 비-Diff 탭 중복 방지) | `{ tab_id, workspace }` | `404`, `400` |
| `GET /api/info?tab=` | `tab` | `info` JSON (`tab_id`, `uploaded` 포함) | `404` |
| `GET /api/viewport?...` | `tab`, `min_x/y`, `max_x/y`, `px_w/h`, `mode`, `layers?` | `Response(CADV bytes, "application/octet-stream")` | `400` (비유한 좌표), `404` |
| `GET /api/pick?...` | `tab`, `x`, `y`, `tol`, `mode`, `layers?` | `{ hit }` (`length`/`area`/`text`/`diff_status` 포함) | `400`, `404` |
| `GET /api/attrs?scope=&tab=` | `scope=tab\|folder`, `tab?` | `AttrsReport` | `404` (`scope=tab` 미존재) |
| `GET /api/grep?q=&scope=&tab=` | `q`, `scope=tab\|folder`, `tab?` | `GrepReport` | `400` (빈 `q`), `404` |
| `GET /api/markup?tab=` | `tab` | `{ etag, file }` | `404` |
| `PUT /api/markup?tab=` | `tab`, `If-Match`(따옴표 `"` 제거) 또는 `If-None-Match: *`, JSON `MarkupFile` | `{ etag }` + `ETag` 헤더 | `400` (조건 헤더 누락/잘못된 `photo_path`/잘못된 JSON), `404`, `409` (`drawing_file` 불일치), `412` (ETag 불일치) |
| `POST /api/photos?tab=` | `tab`, `parts[]` (`defect_id`, `file`) | `{ photo_path }` | `400`, `404` |
| `GET /api/photos/{name}?tab=` | `tab`, URL-디코딩된 `name` | `Response(JPEG bytes, "image/jpeg")` | `400` (안전하지 않은 이름), `404` |
| `POST /api/export?kind=&scope=&tab=` | `kind`, `scope?`, `tab?`, UTC 시각(`YYYY-MM-DDTHH:MM:SSZ`) | `Response(bytes, MIME + Content-Disposition)` | `400` (비-Diff `diff_*`), `404`, `500` |

- **`#[wasm_bindgen] pub struct WasmEngine`** (`crates/cad-wasm/src/lib.rs`):
  - `register_font(&mut self, bytes: &[u8]) -> Result<usize, JsValue>` (0 face 시 `Err` 반환).
  - 위 표의 모든 연산을 `MemWorkspace`에 위임하고, `Err(MemError)`는 JSON `{"status":...,"message":...}`로 `JsValue`에 직렬화한다.

---

## 3. 프론트엔드 트랜스포트 & 세일즈 웹 UX 설계 (`F1`~`F2`)

> 불변 조건:
> 1. **`web/index.html`, `web/styles.css`, `web/app.js`, `web/cadv.js`는 `cad serve`와 `bitefoundry.dev/cad/`에서 완전히 동일한 파일**이다(포크 금지).
> 2. 현재 극단적 미니멀리즘(Pure Obsidian Dark `#09090b` / Architectural Vellum Light `#fafafa`, 38px 단일 탑바, 플로팅 4아이콘 독, 자동 숨김 인스펙터, `impeccable detect` = `[]`)을 그대로 유지한다.
> 3. 인라인 `<script>`·`style=` 속성·외부 CDN 금지(엄격한 CSP 준수; 기존 DOM `element.style.*` CSSOM 속성 설정은 MDN `style-src` 규격상 허용).

### F1. `web/transport.js` + `web/wasm-worker.js` + 상대경로 통일

- **상대경로 전환 (`web/index.html`, `web/app.js`, `src/serve.rs`)**:
  - `web/index.html`: `href="./styles.css"`, `src="./app.js"`.
  - `web/app.js`: `import { clipSegment, parseCadv } from "./cadv.js";`, `import { createTransport } from "./transport.js";`.
  - `src/serve.rs`: `page_routes()`의 기존 `request_guard_middleware` 적용 전 라우터에 `"/transport.js"` 1줄 추가. WASM 산출물·`wasm-worker.js`·폰트·샘플은 네이티브 `cad` 바이너리에 포함하지 않는다.
- **모드 자동 판별 (`web/transport.js`)**:
  - `const token = document.querySelector('meta[name="cad-token"]')?.content ?? "";`
  - `token && token !== "__CAD_TOKEN__"` → **`HttpTransport`** (`mode: "http"`, `openLimit: 256 * 1024 * 1024`).
  - 그 외(정적 웹 배포 `bitefoundry.dev/cad/`) → **`WasmTransport`** (`mode: "wasm"`, `openLimit: null` — 임의 상한 없음).
- **`FormData` 순서 보존 직렬화**:
  - `options.body instanceof FormData`이면 키별 객체로 접지 않고 **순서 유지 배열** `parts = []`로 변환한다: 각 항목을 `{ name, value }` 또는 `{ name, filename: file.name, bytes: await file.arrayBuffer() }`로 push하고, 모든 `bytes` `ArrayBuffer`를 `postMessage`의 `transferList`에 포함한다.
- **단일 비행(single-flight) FIFO 큐 · `/api/viewport` 병합 · 안전한 취소/오류 복구**:
  - Worker는 한 번에 **정확히 1개의 `inFlight` 요청**만 처리하며 모든 요청에 단조 증가 `reqId`를 붙인다(`FormData` 직렬화 및 `ensureFont()`도 같은 직렬화 순서 안에 포함).
  - 일반 요청은 FIFO `queue`에 넣고, `/api/viewport` 요청은 단일 `pendingViewport` 슬롯에 보관한다(대기 중 이전 `/api/viewport`가 있으면 즉시 `DOMException("Aborted", "AbortError")`로 거부하고 최신 1건으로 교체 → 최신 viewport 1건 유지).
  - `options.signal`이 abort된 경우:
    - 큐 대기 중이면 즉시 큐에서 제거하고 `AbortError`로 거부한다.
    - **`inFlight` 실행 중이면** 호출자의 Promise만 즉시 `AbortError`로 거부하고 `inFlight.aborted = true`를 표시한다. **Worker의 `inFlight.reqId` 응답 메시지가 도착해 폐기되기 전에는 다음 요청을 보내지 않는다**(동기 WASM의 지연 응답이 다음 요청에 잘못 연결되는 레이스 차단).
  - **Worker 오류·재초기화 정책 (탭 ID `t1` 충돌 방지)**:
    - **초기 부팅 실패**(엔진 초기화 완료 전 `.wasm` fetch/compile 오류): 대기 요청 전부 거부, 실패한 Worker 종료, 다음 사용자 동작 시 재시도 허용(열린 탭 0개이므로 ID 충돌 없음).
    - **사용 중 Worker 크래시/소실**(`initialized === true` 이후 `worker.onerror` 또는 비동기 치명 예외): `crashed = true`로 고정하고 실행/대기 중인 모든 요청을 거부한다. **새 `MemWorkspace`(`t1` 재시작)를 기존 `tabsMap`에 몰래 연결하지 않고**, 상단 배너/토스트로 `"엔진이 중단되었습니다. 결함 기록은 JSON 저장으로 내려받은 뒤 페이지를 새로고침하세요."`를 안내한다(JSON 저장은 클라이언트 메모리의 `tab.markup.file`에서 직접 동작).
- **PDF/보고서 한글 폰트 지연 로드 (`wasm-worker.js`)**:
  - `POST /api/export`에서 `kind`가 `drawing_pdf`, `diff_pdf`, `report_pdf`, `report_docx`일 때만 `ensureFont()` 실행.
  - `ensureFont()`는 `./fonts/cad-kr.ttf`를 `fetch`해 **`if (!res.ok) throw ...`**를 확인한 뒤 `engine.register_font(new Uint8Array(await res.arrayBuffer()))`를 호출한다. **Rust에서 face 등록이 성공한 경우에만 `fontLoaded = true`를 캐시**한다. 실패 시 캐시하지 않아 네트워크 복구 후 재시도할 수 있으며, `"PDF 한글 폰트를 불러오지 못했습니다. 네트워크 연결 후 다시 시도하세요."` 오류를 반환한다.
  - 초기 페이지 진입과 `.xlsx` 내보내기에서는 폰트를 다운로드하지 않는다.
- **WASM 첫 로딩 UX**:
  - `#empty-state`는 HTML/CSS로 즉시 표시된다. 초기화 중 사용자가 샘플 클릭이나 파일 드롭을 하면 워커 준비를 기다리는 동안 `#toast`에 `"엔진 준비 중…"`을 표시했다가 완료 시 해제한다.

### F2. 시작 화면 원클릭 샘플 4종 + `?sample=` 딥링크 + 웹 마크업 JSON 트랜잭션 입출력

**원클릭 내장 샘플 4종 (WASM 모드 전용, `web/samples/manifest.json`)**
- 모두 라이선스가 검증된 리포 내 도면(`fixtures/THIRD_PARTY_FIXTURES.md`)을 사용한다:

| `id` | 버튼 라벨 | 포함 파일 | 크기 | 실측 검증 포인트 |
|---|---|---|---:|---|
| `diff` | `설계변경 비교` | `demo-office-rev1.dxf` → `demo-office-rev2.dxf` (MIT) | 18 KB | TXT 2건 + DIM 2건 변경, 변경 구역, 5시트 Diff Excel, Diff PDF (`old`/`new` 순서 고정) |
| `bridge` | `교량 결함 점검` | `sample-bridge-pier.dxf` (MIT, `$INSUNITS = 6` → `m`) + 사전 결함 3건(`bridge-pier.cad-markup.json`, `"unit": "meters"`) | 42 KB | 결함 핀·편집기, A4 한국어 결함 보고서 DOCX/PDF, 마크업 JSON 저장/불러오기 |
| `folder` | `3장 폴더` | `demo-sheets/{A-101_1F,A-102_2F,S-201_PIER}.dxf` (MIT) | 5 KB | 표제란 속성 3건(Paper Space → 도면 탭 열기 + 레이아웃 안내), `SLAB` 검색(Model Space 좌표 점프), 일람표 Excel |
| `dwg` | `실제 DWG` | `contoso-cc0/Ground.dwg` (CC0-1.0) | 1.29 MB | AutoCAD 2020 바이너리 `.dwg` 25,569개 엔티티 브라우저 로컬 파싱·뷰어·물량산출 |

- `#empty-state` 확장 (`body.is-wasm`일 때만 표시, `cad serve`에서는 `hidden` 유지):
  - 기존 버튼 3개(`도면 열기`, `비교`, `폴더`) 아래 `20px` 간격으로 모노크롬 샘플 버튼 4개 1줄(`.sample-row`, `font-size: 12px`) 배치.
  - 그 아래 1줄(`--muted`, `11.5px`): `모든 도면은 브라우저 안에서 로컬 처리됩니다 · 서버 전송 없음` + 구분점 + `<a class="quiet-link" href="/">BiteFoundry</a>`.
- **샘플 열기 및 안전한 교량 시딩 규칙 (`web/app.js`)**:
  - `openFiles(...)`는 생성한 `TabState`(폴더 모드면 `null`)를 반환하고, `openTab(id)`는 진행 중인 `loadMarkup(tab)` Promise를 `tab.markupPromise`에 보관한다.
  - `diff` 샘플은 `File` 생성 시 `lastModified`를 `rev1: 1`, `rev2: 2`로 고정하거나 `openDiffFiles(oldFile, newFile)`로 직접 전달해 `byAge` 정렬에 의존하지 않고 항상 `rev1 → rev2` 순서를 보장한다.
  - 샘플 버튼 클릭은 `loadingSample` 플래그로 직렬화하고, `?sample=` 딥링크는 허용 목록(`diff`, `bridge`, `folder`, `dwg`)만 처리한다.
  - `bridge` 샘플 시딩: `const tab = await openFiles(...);` → `await tab.markupPromise;` → `cur()`를 재조회하지 않고 **`tab` 참조 기준**으로 `tabsMap.has(tab.id) && !closingTabs.has(tab.id) && !tab.locked && tab.markupReady && tab.markup.etag === null && tab.edits === 0`일 때만 `tab.locked = true; syncMarkupLock(tab, true);`로 잠근 뒤 `If-None-Match: *`로 `PUT /api/markup?tab=<id>` 시딩한다(`finally`에서 `tab.locked = false; syncMarkupLock(tab, false);` 해제 — 시딩 응답 대기 중 사용자 편집 혼입 방지, 삭제 후 저장해 `etag !== null`이 된 도면에는 절대 재시딩하지 않음). 성공 시 `tabsMap.has(tab.id)` 확인 후 `tab.markup = { etag, file }` 반영, `412`는 조용히 무시.

**웹 마크업 JSON 저장 / 불러오기 (WASM 모드 전용, `#export-menu`)**
- `body.is-wasm`에서만 `#export-menu` 하단에 구분선 + 2개 항목 표시하되, 기존 `data-kind` 내보내기 핸들러와 섞이지 않도록 **`data-action="export_markup_json"` / `data-action="import_markup_json"`**으로 분리한다.
- **`export_markup_json`**:
  - 활성 탭(`tab`)에서 `canEditMarkup(tab)`이거나 Worker 크래시 상태일 때 활성.
  - Worker가 정상이고 `unsaved(tab)`이면 먼저 `if (!(await save(tab))) return;`로 저장 성공을 확인한다. Worker 크래시 상태라면 메모리 `tab.markup.file`을 그대로 내려받아 작업을 보존한다.
  - `<stem>.cad-markup.json` 파일 다운로드.
- **`import_markup_json` (잠금 기반 트랜잭션 교체)**:
  - `!canEditMarkup(tab)` 또는 `closingTabs.has(tab.id)`이면 실행하지 않고, `unsettled(tab)`(`unsaved(tab) || tab.pendingPhotos > 0`)이면 `confirm(UNSAVED)` 확인 후 진행한다.
  - 확인 직후 비동기 작업(사진 존재 조회·`PUT /api/markup`) 진입 전에 **`tab.locked = true; syncMarkupLock(tab, true);`**로 대상 탭의 편집·닫기·교체를 잠그고 `finally`에서 `tab.locked = false; syncMarkupLock(tab, false);`로 해제해 비동기 교체 도중 추가 편집이 유실되지 않게 한다.
  - 선택한 `.json`을 **별도 `candidate` 객체**로 파싱하고 검증한다(저장 성공 전까지 `tab.markup.file` 불변):
    1. `candidate.schema_version === 1` 및 `Array.isArray(candidate.defects)` 확인.
    2. 단위 일치 검증: `tab.info.unit` (`"mm"|"cm"|"m"|"in"|"ft"`)에 대응하는 `Unit` 문자열(`"millimeters"|"centimeters"|"meters"|"inches"|"feet"`)과 `candidate.unit`이 다르면 좌표 오차 방지를 위해 즉시 오류 토스트 후 중단.
    3. 도면 소유자 확인: `candidate.drawing_file`이 비어 있지 않고 `tab.info.file`과 대소문자 무시로 다르면 `confirm("이 결함 기록은 '...' 도면용입니다. 현재 도면에 불러올까요?")` 확인 후 진행(거부 시 중단, 수락 시 `candidate.drawing_file = tab.info.file`).
    4. 각 결함 항목의 `id`/`code`/`kind`(`KINDS` 키)/`geometry`(`line`|`polygon`|`point`), `points.length >= MIN_POINTS[geometry]` 및 모든 `[x, y]` 유한 숫자 검증.
    5. `photo_path`가 있는 결함은 현재 탭 세션(`GET /api/photos/{name}?tab=...`) 존재 여부를 확인해 **실제로 세션에 없는 사진만 `null`로 정리**한다(세션에 이미 올라간 사진은 유지).
  - 조건부 저장: `PUT /api/markup?tab=<id>` (`If-Match` / `If-None-Match` — Rust `MarkupFile` 역직렬화도 동시 통과).
  - **`PUT` 성공(`200`) 후에만** (`tabsMap.has(tab.id)` 확인) `tab.markup = { etag, file: candidate }`, `tab.savedEdits = tab.edits`, `tab.selectedId = null`을 반영하고 인스펙터·캔버스를 갱신한다(`412`/`400`/`409` 실패 시 기존 `tab.markup.file` 100% 보존). 정리된 사진이 있으면 `"결함 N건을 불러왔습니다 (현장 사진은 다시 첨부해 주세요)"`, 없으면 `"결함 N건을 불러왔습니다"` 토스트 표시.

---

## 4. 빌드·프리뷰 스크립트 및 `bitefoundry-site` 통합 설계 (`D1`)

**`scripts/build-web.mjs` (Node 24 내장 모듈 전용, npm 의존성 0)**
- `node scripts/build-web.mjs`:
  1. `wasm-bindgen --version`이 `0.2.131`인지 검증(불일치/미설치 시 `cargo binstall wasm-bindgen-cli@0.2.131` 안내 후 비정상 종료).
  2. `cargo build --locked --manifest-path crates/cad-wasm/Cargo.toml --target wasm32-unknown-unknown --profile wasm-release` 실행.
  3. `wasm-bindgen --target web --no-typescript --out-dir dist/web/pkg target/wasm32-unknown-unknown/wasm-release/cad_wasm.wasm` 실행.
  4. `wasm-opt`가 `PATH`에 있으면 `wasm-opt -Oz` 적용(없으면 건너뛰고 원시/gzip/brotli 용량 출력).
  5. `web/{index.html,styles.css,app.js,cadv.js,transport.js,wasm-worker.js}`, `web/samples/*` + `fixtures/`의 샘플 4종, `web/fonts/{cad-kr.ttf,OFL.txt}`를 `dist/web/`에 복사.
- `node scripts/build-web.mjs --serve [port]`:
  - `dist/web/`을 `http://127.0.0.1:<port>/cad/`에 마운트하고 `/cad` → `/cad/` 301 리다이렉트(`search` 유지), `application/wasm` MIME, 프로덕션과 동일한 `CAD_CSP` 헤더(HTML 및 `wasm-worker.js` 포함)를 붙여 로컬 브라우저 E2E에 사용한다.
- `.gitignore`에 `/dist/` 추가.

**`bitefoundry-site` 배포 준비 (`C:\Users\user\source\bitefoundry-site`, 실제 수정·배포는 사용자 승인 후 수행)**
- `dist/web/` 산출물을 `bitefoundry-site/cad/`로 동기화.
- `bitefoundry-site/src/worker.js` 수정 위치: **canonical host/HTTPS 리다이렉트 직후, `STATIC_HTML_PAGES` 및 일반 정적 폴백 이전**:
  - `if (path === "/cad") return Response.redirect(`${url.origin}/cad/${url.search}`, 301);` (`?sample=diff` 보존).
  - `path === "/cad/"` 또는 `path.startsWith("/cad/")`:
    - `CAD_CSP`: `default-src 'self'; script-src 'self' 'wasm-unsafe-eval'; style-src 'self'; font-src 'self'; img-src 'self' blob: data:; connect-src 'self'; worker-src 'self'; frame-ancestors 'none'; base-uri 'self'; form-action 'self'`
    - `_headers`의 전역 CSP를 `withSecurityHeaders(res, { "content-security-policy": CAD_CSP, ... })`의 두 번째 인자(`extraHeaders`)로 **명시 교체**해 `/cad/`(HTML)와 `/cad/wasm-worker.js`(Worker 독립 CSP)를 포함한 `/cad/*` 전체에 적용한다.
    - **고정 파일명 ABI 불일치 방지 캐시 정책**:
      - `/cad/`·`/cad/*.js`·`/cad/*.css`·`/cad/pkg/*`: `cache-control: public, max-age=0, must-revalidate` (ETag 조건부 재검증으로 JS glue와 `.wasm`이 항상 같은 배포 버전으로 함께 갱신됨; `.wasm`에는 `content-type: application/wasm` 명시).
      - `/cad/fonts/*`: `cache-control: public, max-age=31536000, immutable`.
      - `/cad/samples/*`: `cache-control: public, max-age=86400`.
- 배포 단계 검증(사용자 승인 후 실행): `wrangler dev` 또는 실배포 응답에서 `/cad?sample=diff` → `301` `/cad/?sample=diff`, `/cad/` 및 `/cad/wasm-worker.js`의 `content-security-policy` 헤더(`'wasm-unsafe-eval'`, `blob:`, `worker-src 'self'`), `/cad/pkg/cad_wasm_bg.wasm`의 `application/wasm` 및 `max-age=0, must-revalidate`를 확인한다.

---

## 5. `anti-defensive-build` 가드 및 컷 목록

### Added guards

| 가드 | 평상시 사용자가 이걸 만나는 상황 | 사용자가 보는 것 |
|---|---|---|
| `/api/viewport` 최신 1건 병합 + `inFlight` 취소 응답 폐기 + 단일 비행 FIFO | 웹 뷰어에서 빠르게 팬·줌하거나 도면 열기 직후 조작할 때 | 구 프레임 누적이나 지연 응답 혼입 없이 최신 viewport 1건 유지 |
| Worker 초기 부팅 실패 재시도 / 사용 중 크래시 시 `t1` 재사용 금지 | 네트워크 오류로 첫 로딩에 실패하거나 실행 중 엔진이 중단될 때 | 초기 실패는 재시도로 복구, 사용 중 중단은 기존 편집을 JSON으로 백업할 수 있게 유지하고 새 `t1`과 섞지 않음 (§3) |
| `TextEngine` 폰트 `generation` 갱신 + `response.ok` 및 `faces > 0` 등록 검증 | 웹에서 도면 열람 후 PDF/결함 보고서를 처음 내보낼 때(또는 오프라인 실패 후 재시도) | 지정 폰트(`cad-kr.ttf`)의 한글·영문 글리프가 누락 없이 출력되고, 404/손상 폰트로 빈 PDF를 만들지 않음 |
| `MemWorkspace` `storage_key` 격리 + `photo_path` 검증 + ETag `412` + `drawing_file` `409` | 동명 Rev1/Rev2 비교, 같은 폴더 내 `plan.dwg`/`plan.dxf`, 결함 편집·저장 시 | `cad serve`와 동일한 데이터 격리 및 충돌 보호 (§3) |
| 웹 마크업 JSON 트랜잭션 불러오기(단위·소유자·스키마 검증 + 세션 미존재 사진만 정리 + 저장 성공 후 반영) | 데스크톱 `.cad-markup.json`이나 잘못된 JSON을 웹으로 불러올 때 | 오류 시 기존 결함 100% 유지, 정상 시 누락 사진만 정리해 404/보고서 실패 방지 (§3) |
| `loadingSample` 직렬화 + `etag === null` 조건부 최초 시딩 + `?sample=` 허용 목록 | 샘플 버튼을 연타하거나 결함을 모두 삭제·저장한 교량 샘플을 다시 열 때 | 중복 탭 생성 방지 및 삭제 저장한 빈 결함 목록의 원치 않는 복원 방지 |
| `/cad` → `/cad/` 301 리다이렉트(`search` 유지) + HTML/Worker `CAD_CSP` + `must-revalidate` 캐시 | `https://bitefoundry.dev/cad` 또는 `?sample=diff` 접속 및 신규 배포 직후 재방문 시 | `./` 상대경로·Worker·WASM·Blob 이미지 정상 동작 및 JS/WASM 버전 일치 |
| `build-web.mjs`의 `wasm-bindgen 0.2.131` 버전 검사 | 로컬에서 웹 번들을 빌드할 때 | ABI 불일치 대신 정확한 설치 명령 안내 |

### Left out, and the result

| 뺀 것 | 사용자가 겪는 결과 |
|---|---|
| WASM 전용 임의 파일 크기 상한(예: 64 MiB) | 브라우저 메모리가 허용하는 한 큰 도면·폴더도 제한 없이 시도 가능; 실제 메모리 부족 시 Worker 오류로 안내 |
| IndexedDB / OPFS 자동 영속 저장 | 브라우저 탭을 닫거나 새로고침하면 열린 도면과 결함이 초기화됨(보존은 `결함 기록 JSON 저장` 또는 로컬 `cad` CLI 사용) |
| WASM 멀티스레드 (`SharedArrayBuffer` + `COOP`/`COEP` 헤더) | 단일 스레드 Web Worker로 동작하므로 UI는 멈추지 않으나 대형 폴더 파싱은 네이티브 `cad`보다 느림 |
| `bitefoundry-site` 전용 마케팅 래퍼/배너/텔레메트리 코드의 `web/app.js` 혼입 | `web/`은 순수 워크스페이스 UI만 유지해 향후 Tauri 2 데스크톱 앱에 그대로 재사용 |
| PDF 폰트의 초기 페이지 선로드 | 첫 PDF/보고서 내보내기 1회에만 `cad-kr.ttf`를 지연 다운로드하는 대신 초기 페이지 진입 시 폰트 다운로드 0 |
| Tauri 2 네이티브 설치 패키지 | v0.4는 웹 체험판(`bitefoundry.dev/cad/`)과 기존 로컬 `cad` 단일 바이너리까지 완료(데스크톱 패키징은 v0.5) |

---

## 6. 수용 기준 (Done when)

1. **전체 워크스페이스 Rust 게이트 (`R1`~`R4`)**:
   ```sh
   cargo fmt --all -- --check
   cargo check --locked --workspace --all-targets
   cargo clippy --locked --workspace --all-targets -- -D warnings
   cargo test --locked --workspace --all-targets
   cargo clippy --locked -p cad -p cad-wasm --lib --target wasm32-unknown-unknown -- -D warnings
   cargo deny --workspace check
   cargo machete
   ```
   기존 `tests/m3_serve.rs`(8개), `tests/v03_workspace.rs`(7개), `tests/m4_markup_report.rs`(사진 누락 오류 포함) 전항목 회귀 0.
2. **코어 인메모리 & `cad-wasm` 계약 + 실제 `.wasm` 런타임 검증 (`R2`~`R4`)**:
   - `cargo test --locked -p cad-wasm`이 단일 열기, 동명 Diff + `swap_tab`(원래 위치 새 ID), 폴더 스트리밍 적재(중복명 `_2` + 실패 시 기존 폴더 유지) + `open_folder_file`(중복 탭 방지 + 동일 stem 격리), `viewport_cadv`, `pick_json`(연장·면적), `attrs_json`/`grep_json`(탭 0개 폴더 포함), `get/put_markup`(조건 헤더 누락 400 / 잘못된 `photo_path` 400 / `drawing_file` 409 / ETag 412), `upload_photo`/`get_photo`(EXIF·JPEG), `register_font`(0 face 거부 + `web/fonts/cad-kr.ttf` 성공), 7종 `export_bytes`(DOCX UTC 시각 주입 + 한글 PDF/DOCX) 전항목을 통과한다.
   - **Node 24 실제 `.wasm` 런타임 스모크 테스트**: `wasm-release` + `wasm-bindgen --target web`으로 생성된 `cad_wasm_bg.wasm`을 Node 24에서 `initSync`로 직접 로드해 DWG/DXF 열기, `register_font(cad-kr.ttf)`, 결함·사진 등록, **7종 `export_bytes`(`report_docx` 포함) 실행**이 panic 없이 유효한 매직 바이트(`%PDF-`, `PK\x03\x04`)와 내장 폰트를 생성함을 검증한다.
3. **프론트엔드 단일 코드베이스 & 실제 브라우저 E2E (`F1`~`F2`, `D1`)**:
   - 파일별 구문 검사(`node --check web/app.js`, `node --check web/transport.js`, `node --check web/wasm-worker.js`, `node --check scripts/build-web.mjs` 개별 실행) 및 `node --test web/cadv.test.mjs` 통과.
   - **`cad serve` 회귀 확인**: 로컬 `cad serve` 실행 시 `HttpTransport` 자동 선택, 샘플 행·WASM 전용 JSON 메뉴 숨김, 기존 전체 기능 콘솔 에러 0건.
   - **WASM 정적 프리뷰 (`node scripts/build-web.mjs --serve`) 실제 브라우저 검증 (`1440×900` 및 `390×844`, 다크/라이트 양쪽)**:
     - `/cad` → `/cad/` 301 및 `/cad?sample=diff` → `/cad/?sample=diff` 301 동작, HTML 및 `wasm-worker.js`에 `CAD_CSP` 적용, CSP 위반 0건, 콘솔 에러 0건, 외부 네트워크 요청 0건.
     - 4개 샘플 실측 확인: `diff`(Rev1→Rev2 고정, TXT 2건·DIM 2건, 5시트 `diff_xlsx`·`diff_pdf` 다운로드), `bridge`(단위 `m`, 결함 3건 시딩·삭제 후 저장 시 재시딩 안 됨·보고서 PDF/DOCX 최초 1회 `cad-kr.ttf` 지연 로드·JSON 저장/트랜잭션 불러오기), `folder`(표제란 3건 클릭 시 도면 열기+레이아웃 토스트, `SLAB` 검색 클릭 시 Model Space 점프, `attrs_xlsx` 다운로드), `dwg`(`Ground.dwg` 25,569 엔티티 로드·팬/줌·물량산출).
     - `impeccable detect --json --changed` 0건.

---

## 7. 구현 Wave 계획 (로컬 Claude Code Fable 5.2 High 워크트리 + GPT-6.3 Astra `xhigh` 검수)

`main`에 중간 상태를 남기지 않도록 통합 브랜치(`v0.4-web`)에서 2-Wave 순차 통합 후 검증 완료 시 `main`에 머지하고, `bitefoundry-site` 반영·배포는 사용자 최종 확인 후 수행한다:

1. **Wave 1 — `V04-Core-Wasm`** (`Cargo.toml`, `Cargo.lock`, `src/{lib,main,mcp,fonts,model,load,markup,takeoff,attrs,grep,pdf,report,render,workspace,batch,serve}.rs`, `crates/cad-wasm/**`, `web/fonts/{cad-kr.ttf,OFL.txt}`, `tests/*`):
   - R1~R4 구현 + 호스트 워크스페이스 전체 게이트 + `wasm32-unknown-unknown` 릴리스 빌드 + Node 24 실제 `.wasm` 7종 export 런타임 스모크 테스트 통과.
2. **Wave 2 — `V04-Web-App`** (`web/{index.html,styles.css,app.js,transport.js,wasm-worker.js}`, `web/samples/*`, `scripts/build-web.mjs`, `.gitignore`, `src/serve.rs` `/transport.js` 1줄):
   - Wave 1 커밋 기반으로 F1~F2 + D1(`build-web.mjs`) 구현 + 파일별 `node --check` + `cad serve` 회귀 + `dist/web/` 정적 브라우저 E2E(`1440×900`·`390×844` Dark/Light) + `impeccable detect` 0건 확인.
3. **최종 독립 검수**: 로컬 **GPT-6.3 Astra `xhigh`** (`anti-defensive-build`) 교차 모델 코드 리뷰 → `APPROVE` 후 `main` 머지 → 사용자 승인 시 `bitefoundry-site/cad/` 반영 및 Cloudflare 배포(Worker 라우팅·CSP·MIME·캐시 검증 포함).

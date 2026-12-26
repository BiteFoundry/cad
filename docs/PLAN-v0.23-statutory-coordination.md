# v0.23 Implementation Plan — Statutory-Grounded 2D Drawing Coordination & Checklist (Rev. 4)

- **Date**: 2026-12-26 (**Rev. 4** — resolves all 5 Blocking Issues from `Review-PlanV023-Astra` Round 3)
- **Target Repo**: `BiteFoundry/cad` (`HEAD` `d4508b1` — unverified v0.22 `clash` fully removed)
- **Statutory Basis (Committed Primary-Source Reports)**:
  - [01-fire-and-evacuation.md](legal-research/01-fire-and-evacuation.md) — 건축법 시행령(2026-11-12), 피난·방화구조 규칙(2026-10-06), 품질인정 고시(2025-09-19), NFTC 102/103/501A(2026-07-01)
  - [02-electrical-kec.md](legal-research/02-electrical-kec.md) — 한국전기설비규정 KEC(2026-01-05), KDS 32/KCS 32(2026-03-01), 안전보건규칙(2025-09-01), NFPC 102/304/602(2026-03~05)
  - [03-energy-insulation-details.md](legal-research/03-energy-insulation-details.md) — 건축물의 에너지절약설계기준(2026-07-08), 공동주택 결로 방지를 위한 설계기준(2026-06-26), KCS 41 40/42/55/56
  - [04-struct-mep-liability.md](legal-research/04-struct-mep-liability.md) — 건축법 제67조·시행령 제91조의3(2026-11-12), 건축물의 설계도서 작성기준(2026-11-30), 기계설비 기술기준(2026-07-08), 건축사법(2026-09-18)

---

## 0. Product Positioning, Legal Boundaries & Size Budget

```text
Goal: Build a statutory-grounded 2D drawing coordination & checklist assistant (`src/coord/*`) anchored in 2026 Korean statutes/KEC/KDS/KCS, explicit user-confirmed layer roles, transparent coverage reporting, strict Tier A/B/C separation, and complete Prep/HTTP/WASM/MCP/BYOK/CLI contracts.
Size: Core about 1,150 lines across `src/coord/*` (types, collector/classifier, alignment & overlap rules, coordination queries, premise-gated statutory checks, 3-sheet XLSX + opt-in Revcloud export) + ~520 lines wiring (`workspace`, `serve`, `mcp`, `main`, `cad-wasm`, `wasm-worker`, `web/*`). Stop and cut if non-test additions exceed 2,600 lines.
Don't: output "적합"/"부적합"/"합격"/"이상 없음"; mark Z-ambiguous beam crossings or fire-line breaks as Error; emit Tier A findings without explicit role/premise confirmation; invent unverified thresholds (no 300mm wet clearance, no 600mm damper radius, no 40㎡ bathroom cap, no insulation gap caps, no "KDS 4%/h/3/3d", no "KCS 150/300mm waterproofing upturn"); hide fire crossings when a tag exists; use `#[serde(flatten)]` with `deny_unknown_fields`; dump unreviewed revclouds; add a full 별표1 U-value calculation engine; or add an 8th topbar tab.
Done when: Prep commit compiles cleanly on native & wasm32, all 14 rule IDs + regression matrix pass native & wasm32 Clippy/tests/contract tests, MCP counts hit exact 12/21 (stdio) & 14/23 (HTTP), BYOK hits exact 16 tools (matching `demo-agent.js MAX_TOOLS = 16`), all 12 `sync-cad-v011.mjs` anchors stay verbatim, and live dual-site QA passes.
Objections: Record any cut guard or statutory scope question in the worker report with file:line and legal-research reference.
```

### Legal Constraints vs Product Copy Policy ([04-struct-mep-liability.md §3.2, §3.5](legal-research/04-struct-mep-liability.md))
- **Direct Statutory Constraints [원문]**:
  - **「건축물의 설계도서 작성기준」 11.4** (고시 제2026-669호, **2026-11-30 시행**, 시행령 제91조의3① 대상 및 2024-12-31 신설 적용례): 구조도서는 건축구조기술사 책임 작성, 설계자는 구조도서와 타 설계도서와의 **정합성 확인** 및 수정·검증 요청 권한·역할을 가짐.
  - **건축사법 제12조②**: 비건축사가 건축사업무 수행을 표방·표시하는 행위 금지 → `"AI 건축사"`, `"설계 검토 대행"`, `"자동 인허가 검토"` 표현 금지.
  - **표시광고법 제3조 / 인공지능기본법 제31조(2026-07-21 시행)**: 거짓·과장 표시 금지 및 생성형 AI(BYOK 요약) 사전 고지·결과물 표시 필요.
- **Product Copy Policy [제안 — Report 04 §3.5]**:
  - Do NOT output `"법규 적합/부적합"`, `"합격/불합격"`, `"이상 없음"`, `"책임: 기계"`, or pick which drawing is authoritative when two drawings disagree (작성기준 제9호 does not rank conflicting drawings).
  - Always report **what was checked, what layers were unclassified, and what premises were missing** even when `items.is_empty()`.
- **One-Line Shared Scope Header (`SCOPE_NOTICE_EN` / `SCOPE_NOTICE_KO`)** — included in JSON `CoordReport.scope_notice`, UI header, AND inside **every** sheet of `coord_xlsx`:
  - **KO**: `"평면 도면의 겹침과 입력된 조건만 비교합니다. 구조 안전과 법규 적합 여부는 판정하지 않습니다."`
  - **EN**: `"Compares 2D plan geometry and supplied premises only; does not determine structural safety or statutory compliance."`

---

## 1. Coordinator Prep Commit Contract (`src/report.rs`, `src/coord/types.rs`, `src/coord/mod.rs`)

Before branching Wave 1 worktrees, Coordinator commits:
1. **`src/report.rs:31, 54-59`**: Update `use serde::{Deserialize, Serialize};` at line 31 and add `Serialize` to `#[derive(..., Serialize, Deserialize)]` on `ReportLang` (with `#[serde(rename_all = "lowercase")]` matching its existing `Deserialize` representation).
2. **`src/lib.rs`**: Register `pub mod coord;`.
3. **`src/coord/mod.rs`** + **5 empty submodule files** (`src/coord/classify.rs`, `src/coord/align.rs`, `src/coord/queries.rs`, `src/coord/statutory.rs`, `src/coord/export.rs`): Declare `pub mod types; pub mod classify; pub mod align; pub mod queries; pub mod statutory; pub mod export;` in `src/coord/mod.rs` so the crate compiles immediately on native & wasm32 and Wave 1 external integration tests (`tests/v23_coord.rs`, `tests/v23_statutory.rs`) can import submodule functions directly without waiting for `run_coord`! Do **NOT** `pub use` unimplemented submodule items in Prep; `pub use` and `pub fn run_coord` are added by Coordinator right after Wave 1 merge!
4. **`src/coord/types.rs`**: Complete, directly compilable public data structures, explicit `Default` impls, full `CollectedSheet::new` body, `AlignOutput`, `QueryOutput`, `StatutoryOutput`, `compute_fingerprint`, and `RevcloudError`.

### 1.1 Complete Compilable Public Types (`src/coord/types.rs`)

```rust
pub const SCOPE_NOTICE_EN: &str =
    "Compares 2D plan geometry and supplied premises only; does not determine structural safety or statutory compliance.";
pub const SCOPE_NOTICE_KO: &str =
    "평면 도면의 겹침과 입력된 조건만 비교합니다. 구조 안전과 법규 적합 여부는 판정하지 않습니다.";

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LayerRole {
    // Structural
    Column,               // Full-height vertical column
    Beam,                 // Ceiling-level horizontal beam
    StructWall,           // Structural / RC / shear wall (full-height)
    Slab,                 // Section/detail slab (explicitly recognized in insulation continuity!)
    Foundation,           // Below floor — excluded from floor-level MEP overlaps
    Grid,                 // Axis / gridlines — never structural member
    // Architectural & Envelopes
    ArchWall,
    ArchDoor,
    ArchWindow,
    RoomBoundary,         // Confirmed room boundary polygon (separate from FloorBoundary & Unclassified!)
    Shaft,                // General AD/PD/PS/CORE shaft
    ElecShaft,            // EPS / TPS electrical shaft (KDS 32 10 11 4.4.1(2))
    ElecRoom,             // 전기실 / 발전설비실 / 중앙감시실 (KDS 32 10 11)
    EscapeStair,          // Confirmed 피난계단 ONLY (KEC 241.17.5 마목 — NOT general stairs!)
    EmergencyElevator,    // Confirmed 비상용 승강기 (KEC 241.17.5 마목)
    CombustibleStorage,   // Confirmed 가연성·인화성 물질 보관장소 (KEC 241.17.5 라목)
    FloorBoundary,        // Confirmed outer floor boundary polygon (for hydrant 25m; NEVER wet room!)
    HydrantExcluded,      // Confirmed hydrant installation exclusion area
    // Fire
    FireZone,             // 방화구획 (시행령 제46조) — strictly separate from FireWall!
    FireWall,             // 방화벽 (시행령 제57조)
    FireShutter,          // 자동방화셔터
    FirePipe,             // 소화배관 / 스프링클러 (included in column & penetration checks!)
    FireDuct,             // 제연덕트 (included in column & penetration checks!)
    Hydrant,              // 옥내소화전 방수구
    // Mechanical / Plumbing / Gas
    MechDuct,             // 환기·냉난방 공조 덕트
    MechPipe,             // 일반 기계배관
    WetPipe,              // 급수·배수·오수·위생 배관 (excludes 가스배관!)
    GasPipe,              // 가스배관 (general run — non-contact check only!)
    GasMeter,             // 가스계량기 (KEC 232.3.7 3바: 600mm / 300mm)
    GasJoint,             // 가스관 나사·플랜지 등 이음부 (KEC 232.3.7 3바: 600mm / 150mm, welded excluded)
    Riser,                // 수직 입상관 (full-height vertical!)
    // Electrical
    ElecTray,             // 케이블트레이 / 버스덕트 (actual routed path; included in column checks!)
    ElecConduit,          // 전선관 / 배선
    ElecPanel,            // 일반 분전반 / 배전반 (NOT auto-treated as 전력량계/개폐기!)
    ElecMeterSwitchgear,  // 전력량계 / 개폐기 (exact target of KEC 232.3.7 3바(1) 600mm!)
    ElecSwitch,           // 점멸기 (KEC 234.6의 4)
    ElecOutlet,           // 콘센트 / 접속기 (KEC 234.5의 1 "라")
    EvCharger,            // 지하주차장 전기차 충전장치 (KEC 241.17.5)
    // Energy / Insulation
    Insul,                // 단열재 / 결로방지재 (lines, closed polygons, AND hatches!)
    // Non-clash / Unmapped
    Ignore,               // DIM, ANNO, TITLE, BORDER, DEFPOINTS, FURN, EQUIP (TEXT entities still scanned separately!)
    Unclassified,         // Explicitly counted in CoverageReport
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Trade { Arch, Struct, Mech, Fire, Elec, Energy }

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CoordSource { Base, Overlay, Cross }

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FindingKind {
    ConfirmedOverlap,     // Tier A: confirmed roles + full-height geometry overlap
    AlignmentMismatch,    // Tier A: confirmed roles + aligned two-drawing Column/Shaft discrepancy
    PremiseThreshold,     // Tier A: confirmed roles + supplied premises exceed verified statutory threshold
    DraftingNotice,       // Non-violation correction notice (e.g. legacy 갑종/을종 방화문)
    CoordinationQuery,    // Tier B: candidate point + missing_info + neutral trade question
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RuleStrength {
    Statute, Notice, FireTechCode, DesignStandard, StandardSpec, Geometric, UserSpec,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
pub struct Citation {
    pub authority: &'static str,
    pub clause: &'static str,
    pub effective_date: &'static str,
    pub strength: RuleStrength,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct CoordEntityRef {
    pub source: CoordSource,                 // Base or Overlay
    pub handle: String,                      // Top-level Model Space hex handle via edit::edit_pick_handle(&leaf)
    pub leaf_handle: String,                 // Leaf entity hex handle via leaf.key.handle (disambiguates multi-entity INSERTs!)
    pub instance_path: Vec<(u64, u16, u16)>, // Disambiguates arrayed/repeated INSERT instances
    pub layer: String,
    pub role: LayerRole,
}

#[derive(Debug, Clone, Serialize)]
pub struct LayerSuggestion {
    pub layer: String,
    pub entity_count: usize,
    pub hatch_count: usize,
    pub suggested_role: LayerRole,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LayerOverride {
    pub layer: String,
    pub role: LayerRole,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum FloorBand { UpTo10F, Floor11Plus }

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum EnergyRegion { Jungbu1, Jungbu2, Nambu, Jeju }

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CondensationRegion { Jungbu1, Jungbu2, Nambu }

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum InsulAssembly { ExteriorWall, TopRoof, LowestFloor, HeatedInterfloor }

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum InsulExposure { Direct, Indirect }

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum InsulGrade { Ga, Na, Da, Ra }

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InsulationSpecCheck {
    pub label: String,
    pub assembly: InsulAssembly,
    pub exposure: InsulExposure,
    pub residential_apt: bool,
    pub underfloor_heating: Option<bool>,     // Required when assembly == LowestFloor
    pub grade: InsulGrade,
    pub thickness_mm: f64,
    pub source_ref: Option<CoordEntityRef>,   // Matches uniquely by (source, handle, leaf_handle, instance_path); else table-only (point/bbox None)
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct PlenumPremises {
    pub floor_height_mm: Option<f64>,
    pub beam_depth_mm: Option<f64>,
    pub ceiling_height_mm: Option<f64>,
    pub duct_height_mm: Option<f64>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ProjectPremises {
    pub floor: Option<String>,
    pub base_revision: Option<String>,
    pub overlay_revision: Option<String>,
    pub permit_application_date: Option<String>,           // YYYY-MM-DD (건축허가 신청일)
    pub housing_approval_application_date: Option<String>, // YYYY-MM-DD (사업계획승인 신청일)
    pub housing_units: Option<u32>,
    // Cross-drawing Tier A confirmation
    pub overlay_same_floor_scale_aligned: Option<bool>,    // Required for Cross Tier A (except floor-to-floor shaft mode)
    pub shaft_floor_to_floor: Option<bool>,                // Explicit floor-to-floor shaft comparison mode
    // Real-route & riser Tier A confirmation (Rules 3-4)
    pub services_real_route_confirmed: Option<bool>,
    pub risers_through_floor_confirmed: Option<bool>,
    // Fire compartment area premises (Rule 11)
    pub article46_1_applies: Option<bool>,
    pub centerline_boundary_confirmed: Option<bool>,
    pub floor_band: Option<FloorBand>,
    pub has_auto_extinguishing: Option<bool>,
    pub non_combustible_interior_finish: Option<bool>,     // Required only when floor_band == Floor11Plus
    pub no_article46_2_exemption: Option<bool>,
    // EV charger clearance premises (Rule 10 — handles KEC 2026-01-05 transitional rule cleanly!)
    pub self_propelled_underground_parking: Option<bool>,
    pub ev_kec_2026_applies: Option<bool>,                 // Confirms 2026-01-05 KEC EV rule applies (after checking 부칙 제2조 permit/electrical-plan/approval dates)
    pub ev_same_floor_confirmed: Option<bool>,
    pub ev_measurement_origin_confirmed: Option<bool>,     // != Some(true) -> downgrades to Tier B CoordinationQuery
    // Hydrant 25m premises (Rule 13)
    pub hydrant_set_complete: Option<bool>,
    // Energy & Condensation regions (explicitly separate!)
    pub energy_region: Option<EnergyRegion>,
    pub condensation_region: Option<CondensationRegion>,
    pub insulation_checks: Vec<InsulationSpecCheck>,
    pub plenum: PlenumPremises,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct CoordOptions {
    pub base_layers: Vec<LayerOverride>,
    pub overlay_layers: Vec<LayerOverride>,
    pub use_suggested_defaults: bool,
    pub roles_confirmed: bool,             // Explicit user confirmation of layer roles; when false, ALL Tier A findings downgrade to CoordinationQuery!
    pub align_tol_mm: f64,
    pub size_tol_mm: f64,
    pub match_radius_mm: f64,
    pub cluster_radius_mm: f64,
    pub rules: Vec<String>,
    pub premises: ProjectPremises,
}

impl Default for CoordOptions {
    fn default() -> Self {
        Self {
            base_layers: Vec::new(),
            overlay_layers: Vec::new(),
            use_suggested_defaults: true,
            roles_confirmed: false,
            align_tol_mm: 20.0,
            size_tol_mm: 20.0,
            match_radius_mm: 1000.0,
            cluster_radius_mm: 500.0,
            rules: Vec::new(),
            premises: ProjectPremises::default(),
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct SkippedRule {
    pub rule: &'static str,
    pub reason: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct OriginShiftSuspect {
    pub dx: f64,
    pub dy: f64,
    pub matched_pairs: usize,
    pub total_pairs: usize,
    pub residual_max: f64,
}

#[derive(Debug, Clone, Serialize)]
pub struct CoverageReport {
    pub roles_confirmed_by_user: bool,
    pub rules_run: Vec<&'static str>,
    pub rules_skipped_missing_premises: Vec<SkippedRule>,
    pub rules_skipped_no_geometry: Vec<SkippedRule>,
    pub checked_roles: Vec<LayerRole>,
    pub checked_entities: usize,
    pub base_mapped_layers: usize,
    pub base_unclassified_layers: Vec<String>,
    pub base_unclassified_entities: usize,
    pub overlay_mapped_layers: usize,
    pub overlay_unclassified_layers: Vec<String>,
    pub overlay_unclassified_entities: usize,
    pub hatches_inspected: usize,
    pub hatches_skipped: usize,
    pub overlay_disjoint: bool,
    pub origin_shift_suspected: Option<OriginShiftSuspect>,
}

#[derive(Debug, Clone, Serialize)]
pub struct CoordItem {
    pub id: usize,
    pub fingerprint: String,               // Deterministic SHA-256 hex of (rule, source, sorted entity refs w/ leaf_handle + instance_path, quantized point, quantized bbox)
    pub rule: &'static str,
    pub kind: FindingKind,
    pub source: CoordSource,
    pub floor: Option<String>,
    pub fact: String,
    pub missing_info: Vec<String>,
    pub question: String,
    pub consult_trades: Vec<Trade>,
    pub citations: Vec<Citation>,
    pub point: Option<[f64; 2]>,
    pub bbox: Option<Aabb>,
    pub hit_count: usize,
    pub layers: Vec<String>,
    pub handles: Vec<String>,
    pub entities: Vec<CoordEntityRef>,
}

#[derive(Debug, Clone, Serialize)]
pub struct CoordReport {
    pub file: String,
    pub overlay_file: Option<String>,
    pub floor: Option<String>,
    pub base_revision: Option<String>,
    pub overlay_revision: Option<String>,
    pub unit: Unit,
    pub lang: ReportLang,
    pub scope_notice: &'static str,
    pub coverage: CoverageReport,
    pub items: Vec<CoordItem>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SelectedCoordItem {
    pub id: usize,
    pub fingerprint: String,               // REQUIRED! Missing -> 400 Bad Request; mismatch -> 409 Conflict
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RevcloudError {
    BadRequest(String),                    // HTTP 400 / WASM bad_request (unknown ID, bbox == None, invalid options)
    Conflict(String),                      // HTTP 409 / WASM conflict (fingerprint mismatch!)
}
```

### 1.2 Shared Collector & Submodule Outputs (`src/coord/types.rs`)

```rust
#[derive(Debug, Clone)]
pub struct CollectedShape {
    pub entity: CoordEntityRef,
    pub bbox: Aabb,
    pub points: Vec<Point>,
    pub holes: Vec<Vec<Point>>,
    pub closed: bool,
    pub from_hatch: bool,
    pub is_circle: bool,
    pub is_block_anchor: bool,
}

#[derive(Debug, Clone)]
pub struct CollectedText {
    pub source: CoordSource,
    pub handle: String,
    pub leaf_handle: String,
    pub instance_path: Vec<(u64, u16, u16)>,
    pub layer: String,
    pub content: String,
    pub pos: Point,
    pub bbox: Aabb,
}

#[derive(Debug, Clone)]
pub struct CollectedBlock {
    pub source: CoordSource,
    pub handle: String,
    pub instance_path: Vec<(u64, u16, u16)>,
    pub layer: String,
    pub role: LayerRole,
    pub block_name: String,
    pub anchor: Point,
    pub bbox: Aabb,
}

#[derive(Debug, Clone)]
pub struct CollectedSheet {                // No #[derive(Default)] (Unit & CoordSource are non-Default)
    pub source: CoordSource,
    pub file: String,
    pub unit: Unit,
    pub shapes: Vec<CollectedShape>,
    pub texts: Vec<CollectedText>,
    pub blocks: Vec<CollectedBlock>,
    pub mapped_layers: usize,
    pub unclassified_layers: Vec<String>,
    pub unclassified_entities: usize,
    pub hatches_inspected: usize,
    pub hatches_skipped: usize,
}

impl CollectedSheet {
    pub fn new(source: CoordSource, file: impl Into<String>, unit: Unit) -> Self {
        Self {
            source,
            file: file.into(),
            unit,
            shapes: Vec::new(),
            texts: Vec::new(),
            blocks: Vec::new(),
            mapped_layers: 0,
            unclassified_layers: Vec::new(),
            unclassified_entities: 0,
            hatches_inspected: 0,
            hatches_skipped: 0,
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct AlignOutput {
    pub items: Vec<CoordItem>,
    pub rules_run: Vec<&'static str>,
    pub skipped_no_geometry: Vec<SkippedRule>,
    pub origin_shift_suspected: Option<OriginShiftSuspect>,
}

#[derive(Debug, Clone, Default)]
pub struct QueryOutput {
    pub items: Vec<CoordItem>,
    pub rules_run: Vec<&'static str>,
    pub skipped_no_geometry: Vec<SkippedRule>,
}

#[derive(Debug, Clone, Default)]
pub struct StatutoryOutput {
    pub items: Vec<CoordItem>,
    pub rules_run: Vec<&'static str>,
    pub skipped_missing_premises: Vec<SkippedRule>,
    pub skipped_no_geometry: Vec<SkippedRule>,
}
```

### 1.3 Public Submodule Entrypoints (Directly Testable in Wave 1)
- `pub fn classify::suggest_layer_map(drawing: &Drawing) -> Vec<LayerSuggestion>`
- `pub fn classify::collect_sheet(drawing: &Drawing, file: &str, source: CoordSource, scale_to_base: f64, overrides: &[LayerOverride], use_suggested_defaults: bool) -> CollectedSheet`
- `pub fn align::run_align(base: &CollectedSheet, overlay: Option<&CollectedSheet>, opts: &CoordOptions, lang: ReportLang) -> AlignOutput`
- `pub fn queries::run_queries(base: &CollectedSheet, overlay: Option<&CollectedSheet>, opts: &CoordOptions, lang: ReportLang, cross_allowed: bool) -> QueryOutput`
- `pub fn statutory::run_statutory(base: &CollectedSheet, overlay: Option<&CollectedSheet>, opts: &CoordOptions, lang: ReportLang, cross_allowed: bool) -> StatutoryOutput`
- `pub fn export::coord_xlsx_bytes_with_lang(report: &CoordReport) -> anyhow::Result<Vec<u8>>`
- `pub fn export::coord_revcloud_ops(report: &CoordReport, drawing_unit: Unit, selected: &[SelectedCoordItem], layer: Option<&str>, color: Option<&str>) -> Result<Vec<EditOp>, RevcloudError>`
- `pub fn compute_fingerprint(rule: &str, source: CoordSource, entities: &[CoordEntityRef], point: Option<[f64; 2]>, bbox: Option<Aabb>) -> String` (shared deterministic helper in `types.rs`, using SHA-256 hex over canonical `rule` + `source` + sorted `(source, handle, leaf_handle, instance_path)` + quantized `point` (`1e-3`) + quantized `bbox` (`min_x, min_y, max_x, max_y` rounded to `1e-3`) so center-preserving `Scale` edits change the fingerprint and trigger `409 Conflict`!)
- *(Added by Coordinator after Wave 1 merge)* `pub fn coord::run_coord(base: &Drawing, base_file: &str, overlay: Option<(&Drawing, &str)>, opts: &CoordOptions, lang: ReportLang) -> anyhow::Result<CoordReport>`:
  - Runs `collect_sheet` → `run_align` → determines `cross_allowed = align_out.origin_shift_suspected.is_none() && !overlay_disjoint` → runs `run_queries(..., cross_allowed)` & `run_statutory(..., cross_allowed)`.
  - Enforces **three global post-pass invariants uniformly across Groups A, B, and C**:
    1. **Origin-shift / disjoint Cross holdback**: Whenever `!cross_allowed`, **drop ALL `CoordSource::Cross` items** across Groups A, B, and C.
    2. **Unconfirmed-role Tier A downgrade**: Whenever `!opts.roles_confirmed`, downgrade any `ConfirmedOverlap` / `AlignmentMismatch` / `PremiseThreshold` item to `CoordinationQuery` with `"레이어 역할 미확인(추정 분류)"` / `"Layer roles unconfirmed (auto-suggested)"` appended to `missing_info`.
    3. **Unconfirmed-Cross-alignment Tier A downgrade**: Whenever `item.source == CoordSource::Cross` AND `opts.premises.overlay_same_floor_scale_aligned != Some(true)` (with the **sole exception** of Rule 2 `shaft-alignment-diff` when `opts.premises.shaft_floor_to_floor == Some(true)`), downgrade any `ConfirmedOverlap` / `AlignmentMismatch` / `PremiseThreshold` item across Groups A, B, and C to `CoordinationQuery` with `"중첩 도면 동일 층·축척·정렬 미확인"` / `"Overlay floor, scale, and alignment unconfirmed"` appended to `missing_info`.
  - Sorts deterministically, assigns 1-based `id`, and populates `fingerprint` via `compute_fingerprint` (including `bbox`!).

---

## 2. Exact 14-Rule Catalog & Verified Statutory Contracts

### Collector Rules (`src/coord/classify.rs`)
1. **Text collected independently of `LayerRole::Ignore`**: `EntityKind::Text` on `A-TEXT`, `M-TEXT`, `0`, etc. ALWAYS populates `CollectedSheet.texts`, while `M-TEXT` leader lines stay `Ignore`.
2. **Hatches (`src/geom.rs:1167, 1199`)**: Use `geom::select_hatch_loops(style, loops)` + `geom::flatten_hatch_loop(&loops[i], xform, 5.0 * mm)` preserving EvenOdd holes & implicit closure for `Column`, `Shaft`, `ElecShaft`, `StructWall`, `Slab`, `Insul`, `RoomBoundary`, `FloorBoundary`, `HydrantExcluded`; count `hatches_inspected` & `hatches_skipped`.
3. **INSERT/MINSERT Anchors (`src/spatial.rs:415, 445`)**: Traverse `drawing.entities` recursively with `InsertGrid::new` + `cell_xform` (reusing `src/load.rs:720-750` cycle-guard pattern) capturing `block_name`, `anchor`, `bbox`, `handle`, `instance_path`.
4. **Word-Token Classifier (`suggest_layer_map`)**:
   - Split on ASCII delimiters (`-`, `_`, `/`, `.`, ` `, `(`, `)`) and match whole tokens / full Korean compound terms (NEVER bare `"보"`, `"문"`, `"창"`, `"COL"`, `"FD"` substrings!).
   - Exact precedence: (1) `Ignore`/`Grid`/`Foundation` (`S-GRID`, `S-FOOTING`, `M-TEXT`, `A-COLOR`), (2) `GasMeter`/`GasJoint`/`GasPipe` before `WetPipe`, (3) `Insul` (`보온단열`, `결로방지재`, `S-INSUL`, `A-WALL-INSU`) before `Struct`/`Arch`, (4) `FireZone` (`F-ZONE`, `A-FIRE-ZONE`, `방화구획`) strictly separate from `FireWall` (`FIRE-WALL`, `A-WALL-FIRE`, `방화벽`), (5) `FirePipe` (`F-SPKL`, `F-SPRK`, `소화배관`, `스프링클러`) / `FireDuct` (`F-DUCT`, `제연덕트`) / `E-FIRE` (`ElecConduit`), (6) `Column` / `Beam` / `StructWall` (`A-WALL-RC`, `S-WALL`, `옹벽`, `내력벽`) / `Slab` (`S-SLAB`, `SLAB`, `슬래브`), (7) `ElecRoom` / `ElecShaft` / `EscapeStair` (ONLY explicit `피난계단`/`ESCAPE-STAIR`, never plain `STAIR`!) / `EmergencyElevator` / `CombustibleStorage` / `Shaft`, (8) `ElecMeterSwitchgear` (`전력량계`, `개폐기`, `WH-METER`, `SWITCHGEAR`) separate from `ElecPanel` (`분전반`, `배전반`, `PANEL`), `ElecTray` / `ElecSwitch` / `ElecOutlet` / `EvCharger` / `ElecConduit`, (9) `MechDuct` / `WetPipe` / `MechPipe` / `Riser`, (10) `RoomBoundary` / `FloorBoundary` / `HydrantExcluded` / `ArchDoor` / `ArchWindow` / `ArchWall`, else `Unclassified`.

### Group A — 2D Alignment & Full-Height Geometry (4 Rules, `src/coord/align.rs`)

*(Tier A `ConfirmedOverlap`/`AlignmentMismatch` requires `opts.roles_confirmed == true` AND, for Cross findings, `premises.overlay_same_floor_scale_aligned == Some(true)` — except floor-to-floor `shaft-alignment-diff` when `premises.shaft_floor_to_floor == Some(true)`; otherwise automatically emits `CoordinationQuery` with explicit `missing_info`!)*

| # | Rule ID | Exact Behavior & Citations |
|---|---|---|
| 1 | `arch-struct-column-diff` | Two drawings (`Column` polygons/hatches on both). One-to-one greedy matching within `match_radius_mm` (default `1000mm`, user geometric setting). **Uniform-shift check**: if `matched_pairs >= 3` AND `>= 60%` of matched pairs share `(dx, dy)` (`hypot(dx, dy) > align_tol_mm` and max residual Euclidean distance `<= 25 mm`), populate `origin_shift_suspected` and **hold back ALL Cross checks**! Otherwise report missing/extra columns, center offset `> align_tol_mm`, or size diff `> size_tol_mm`. Citations: `[작성기준 11.4 (2026-11-30, Notice)]`. |
| 2 | `shaft-alignment-diff` | Two drawings (`Shaft` or `ElecShaft` polygons/hatches). Same one-to-one matching + `origin_shift_suspected` guard; notes intentional floor-to-floor offset is a coordination check. Citations: `ElecShaft` → `[작성기준 11.4 (2026-11-30, Notice), KDS 32 10 11 4.4.1(2) (2026-03-01, DesignStandard)]`; general `Shaft` → `[작성기준 11.4 (2026-11-30, Notice), Geometric]`. |
| 3 | `service-column-overlap` | Single or two drawings (`MechDuct`, `MechPipe`, `WetPipe`, `GasPipe`, `FirePipe`, `FireDuct`, `ElecTray`, `ElecConduit` × closed `Column` polygon/hatch). Emits `ConfirmedOverlap` ONLY when `opts.roles_confirmed` AND (`premises.services_real_route_confirmed == Some(true)` for `ElecConduit`; real-routed ducts/pipes/trays) AND (if Cross: `overlay_same_floor_scale_aligned == Some(true)`); else `CoordinationQuery`! Citations: piping/ducts → `[설비기준규칙 제17조①2 (2026-08-24, Statute)]`; electrical trays/conduits → `[작성기준 11.4 (2026-11-30, Notice), Geometric]`. |
| 4 | `riser-struct-overlap` | Single or two drawings (`Riser` circles/blocks × closed `Column` or closed `Beam` polygon). Emits `ConfirmedOverlap` ONLY when `opts.roles_confirmed` AND `premises.risers_through_floor_confirmed == Some(true)` AND target is a closed polygon AND (if Cross: `overlay_same_floor_scale_aligned == Some(true)`); centerline-only `Beam` line OR `risers_through_floor_confirmed != Some(true)` emits `CoordinationQuery`! Citations: `[기계설비 기술기준 별표 15 2(4) (2026-07-08, Notice)]`. |

### Group B — Statutory-Cited Coordination Queries (5 Rules, `src/coord/queries.rs`)

| # | Rule ID | Exact Behavior & Citations |
|---|---|---|
| 5 | `service-beam-and-wall-query` | **(a) Beam crossing**: Horizontal services × `Beam` → `CoordinationQuery` (UI collapses by rule ID; no extra wire bool!). Lists `missing_info: ["보춤", "층고", "유효 천장고", "설비 레벨", "단열 두께"]`. When ALL 4 `PlenumPremises` fields are supplied, appends `estimated_plenum_margin_mm` as user-input calculation. Cites `[피난방화규칙 제16조 (2026-10-06, Statute — 거실 반자높이 2.1m; 관람·집회실 200㎡↑ 4m·기계환기 예외), 설비기준규칙 제17조①2 (2026-08-24, Statute)]`. **(b) Structural wall crossing / lengthwise overlap**: Services crossing or running lengthwise inside `StructWall` (`A-WALL-RC`, `S-WALL`) → `CoordinationQuery` (`[설비기준규칙 제17조①2, 주택건설기준규정 제43조① (2026-11-07, Statute)]`). |
| 6 | `fire-compartment-crossing` | Inspects ALL `MechDuct`, `FireDuct`, `MechPipe`, `WetPipe`, `GasPipe`, `FirePipe`, `ElecTray`, `ElecConduit` crossing `FireZone`, PLUS vertical `Riser` floor-to-floor penetration query (P7), PLUS `FireWall` crossings as a distinct query citing `시행령 제57조`! **Context-safe tag matching**: exclude `FD <digits>A`, `FD-<digits>`, `FSD-<digits>` BEFORE tokenization; match damper (`DAMPER`/`방화댐퍼`) and firestop (`FIRESTOP`/`방화채움`/`방화충진`) tags separately (standalone `FD` flags legend ambiguity!). Bind each tag to at most 1 nearest crossing and **NEVER suppress** any crossing! Ducts ask BOTH damper (비차열 1시간, 연기·불꽃 감지, 시험성적서 **2년 유효**, 반도체공장 예외 및 제연 전용 풍도 확인) AND firestop; Pipes/Cables/Risers ask firestop quality approval (`품질인정서`, no 2-year damper note). Endpoint-only touch notes `"관통 여부 확인 필요"` (P11). Citations: `[피난방화규칙 제14조②2·3 (2026-10-06, Statute), 건축자재등 품질인정 및 관리기준 제35조 (2025-09-19, Notice)]`. |
| 7 | `fire-boundary-continuity` | Checks `FireZone` ONLY (strictly separate from `FireWall`!). Deduplicates coincident overlapping segments first (S4); snaps T-junctions onto interior segments (S1); treats intersections with `ArchWall`, `StructWall`, `ArchDoor`, `FireShutter` as drawing-continuity closures (S2–S3, noting regular walls/doors prove drafting continuity only, not fire rating!). Open ends emit `CoordinationQuery`. Citations: `[건축법 시행령 제46조① (2026-11-12, Statute)]`. |
| 8 | `elec-wet-gas-room-query` | **(a) Wet-room smallest enclosing confirmed room polygon**: For each text matching `욕실|샤워실|화장실|BATH|SHOWER|WC|TOILET|RESTROOM`, search ONLY closed `RoomBoundary`, `ArchWall`, or `StructWall` room polygons (NEVER `FloorBoundary`, NEVER `Unclassified` — ZERO arbitrary 40㎡ cap!). If no confirmed room polygon encloses the label, skip wet-room interior attribution and record reason in `rules_skipped_no_geometry` (eliminating the 18m floor-outline bug!). Inside `욕실|샤워실|BATH|SHOWER`: `ElecSwitch` → `PremiseThreshold` when `roles_confirmed` (else `CoordinationQuery`, KEC `234.6의 4`, citing `KEC 241.14 소세력 회로` exception!). Inside any wet room: group `ElecOutlet` 1 per room as `CoordinationQuery` (KEC `234.5의 1 "라"`: `15mA·0.03s RCD` OR `3kVA 이하 절연변압기` OR `누전차단기 부착 콘센트` + 접지극 방적형). NEVER warn on ceiling lights/fans/conduits! **(b) Gas clearance (KEC `232.3.7의 3 "바"`)**: exact 3 pairs — `GasMeter|GasJoint` ↔ `ElecMeterSwitchgear` `< 600mm`, `GasMeter` ↔ `ElecSwitch|ElecOutlet` `< 300mm`, `GasJoint` ↔ `ElecSwitch|ElecOutlet` `< 150mm` → `CoordinationQuery` asking 3D distance & welded-joint exemption (NEVER applied to plain `GasPipe` or `ElecPanel`!). **(c) Wiring–pipe crossing**: direct intersection of `ElecTray|ElecConduit` × `WetPipe|GasPipe` → `CoordinationQuery` (KEC `232.3.7의 2 "마"` non-contact & `3 "나"` condensation; ZERO 300mm magic number!). **(d) Wet pipe inside/over `ElecRoom`**: `WetPipe` overlapping `ElecRoom` → `CoordinationQuery` (`KDS 32 10 11 4.1.2(3), 4.2.2(5), 4.5.2(1)`, noting performance wording). |
| 9 | `insul-continuity-query` | Collects `Insul` from open lines/polylines AND **closed polygons & hatches** (`geom::flatten_hatch_loop`). If 0 `Insul` shapes exist → `rules_skipped_no_geometry`! Detects facing discontinuities along aligned runs on the same insulation layer using ONLY floating-point snap epsilon (`1e-3 * mm`, **ZERO 50..1200mm or 1..1500mm magic caps**!). Inspects intervening geometry along the gap chord and classifies context in `fact`: `ArchDoor`/`ArchWindow` (OR any `CollectedBlock` whose `block_name` matches door/window tokens even on layer `0`!), `Slab`, `StructWall`, `Column`, or `"미확인 개입 형상(<layer>)"`. Citations: `[에너지절약설계기준 제6조제4호나목 (2026-07-08, Notice), KCS 41 42 01 3.1(5) (2021-08-13, StandardSpec)]`. |

### Group C — Premise-Gated Conditional Checks (5 Independent Rule IDs, `src/coord/statutory.rs`)

| # | Rule ID | Required Premises & Geometry | Verified 2026 Criterion & Exact Output |
|---|---|---|---|
| 10 | `ev-charger-clearance` | `self_propelled_underground_parking == Some(true)` AND `ev_kec_2026_applies == Some(true)` AND `ev_same_floor_confirmed == Some(true)` + `EvCharger` & (`EscapeStair` / `EmergencyElevator` / `CombustibleStorage`). | Horizontal distance `< 3,000 mm` to `EscapeStair` / `EmergencyElevator` (**마목**), `< 10,000 mm` to `CombustibleStorage` (**라목**). Emits `PremiseThreshold` ONLY when `opts.roles_confirmed` AND `ev_measurement_origin_confirmed == Some(true)`; else `CoordinationQuery`! Citations: `[KEC 241.17.5의 2 "라"·"마" (2026-01-05, Notice)]`. |
| 11 | `fire-zone-area-limit` | `article46_1_applies == Some(true)` AND `centerline_boundary_confirmed == Some(true)` AND `floor_band.is_some()` AND `has_auto_extinguishing.is_some()` AND `no_article46_2_exemption == Some(true)` AND (`Floor11Plus` → `non_combustible_interior_finish.is_some()`) + closed `FireZone` polygons. | Limits (규칙 제14조① 1·3호): `UpTo10F` `1,000 / 3,000 ㎡`; `Floor11Plus` non-combustible `500 / 1,500 ㎡`, else `200 / 600 ㎡`. Emits `PremiseThreshold` (when `roles_confirmed`) only on exceedance; notes centerline basis (시행령 제119조①3). Citations: `[피난방화규칙 제14조① (2026-10-06, Statute), 건축법 시행령 제119조①3 (2026-11-12, Statute)]`. |
| 12 | `legacy-fire-door-term` | `permit_application_date >= "2021-08-07"` + scanned `CollectedSheet.texts`. | Flags `"갑종"`/`"을종"` paired with `"방화문"` as `DraftingNotice`: explains 2021-08-07 repeal, specifies `60분+ / 60분 방화문` for fire compartments (and `30분 방화문` only for designated stair openings). Citations: `[건축법 시행령 제64조 (2026-11-12, Statute), 제46조①2]`. |
| 13 | `hydrant-coverage-25m` | `hydrant_set_complete == Some(true)` + closed `FloorBoundary` (minus optional `HydrantExcluded`) + `Hydrant` anchors. | Checks vertices + interior `1,000 mm` sample grid (sampling grid step reported in `fact`); flags points `> 25,000 mm` straight-line from every hydrant (`PremiseThreshold` when `roles_confirmed`, NEVER full-area compliance!). Citations: `[NFTC 102 2.4.2.1 (2026-07-01, FireTechCode)]`. |
| 14 | `insul-table3-check` | `energy_region.is_some()` AND `!insulation_checks.is_empty()` (`underfloor_heating.is_some()` required for `LowestFloor`). | Exact verified **176-cell 별표3 table** (`03-energy-insulation-details.md §1.3`). When `thickness_mm < table3_mm`, emits `CoordinationQuery`: *"사용자 입력 두께 N mm가 별표3 기준 M mm 미만입니다. 별표3 경로 미충족 — 별표1 열관류율 계산서 또는 KS F 2277 시험성적서로 적합 여부를 확인하세요."* Resolves `source_ref` uniquely by `(source, handle, leaf_handle, instance_path)`; if `None` or non-unique, `point = None`, `bbox = None` (excluded from Revclouds!). When `housing_units >= Some(500)` and `housing_approval_application_date >= Some("2026-06-26")` and `condensation_region.is_none()`, records a `rules_skipped_missing_premises` reminder that condensation region (`중부1/중부2/남부`, Jeju & Daegu Gunwi → `남부`) is separate from `energy_region`. Citations: `[에너지절약설계기준 제6조제1호다목·별표3 (2026-07-08, Notice)]`. |

---

## 3. Unified Transport Contracts, Bounded Paging & Export

### 3.1 Exact Request / Response Contracts (ZERO `#[serde(flatten)]`!)

| Surface | Endpoint / Tool | Request Shape | Response Shape |
|---|---|---|---|
| **HTTP** | `GET /api/coord-layers?tab=t1&overlay_tab=t2` | Query params | `{ "base": LayerSuggestion[], "overlay": LayerSuggestion[] }` |
| **HTTP** | `POST /api/coord?tab=t1&lang=ko` | `{ "overlay_tab"?: string, "options"?: CoordOptions }` | `200 OK` JSON `CoordReport` |
| **HTTP** | `POST /api/export?kind=coord_xlsx&tab=t1&lang=ko` | Same body; dedicated branch in `post_export` (does **NOT** change `workspace::export_tab_bytes` or WASM `export_bytes`!) | `200 OK` `.xlsx` bytes |
| **HTTP** | `POST /api/coord-revclouds?tab=t1&layout=Model&lang=ko` | `{ "overlay_tab"?: string, "options"?: CoordOptions, "selected": SelectedCoordItem[], "layer"?: string, "color"?: string }` (`selected` REQUIRED; each `fingerprint: String` REQUIRED!) | `200 OK` `{ "applied": usize, "edit": EditSummary | null, "info": DrawingInfo }` (`400` on missing `selected`/unknown ID/`bbox == None`/Diff/Paper Space; `409` on fingerprint mismatch or mid-flight base/overlay edit or overlay close!) |
| **WASM** | **`WasmEngine`** (`crates/cad-wasm/src/lib.rs:37`) + `web/wasm-worker.js` | `coord_layers_json(tab, overlay_tab)`, `coord_json(tab, body_json, lang)`, `coord_revclouds(tab, layout, body_json, lang)`, `export_coord_xlsx(tab, body_json, lang)` | Exact HTTP parity (maps `RevcloudError::BadRequest` → 400, `RevcloudError::Conflict` → 409!) |
| **MCP** | `cad_coord` (read-only) + `cad_export(kind: "coord_xlsx")` | Uses `Call::load_scoped` for both files (all top-level keys strictly declared per `src/mcp.rs:286-289`!). **`cad_coord` input**: `required: ["file"]`; optional: `overlay_file?: string`, `mode?: "layers" \| "run"` (default `"run"`), `options?: CoordOptions`, `lang?: "en" \| "ko"` (default `"en"`), `input_unit?: string`, `offset?: usize`, `limit?: usize`. **`cad_export` input**: preserves `required: ["file", "kind", "output"]` & existing `input_unit`/`plot_style`/`out_unit`; adds `"coord_xlsx"` to `kind` enum + optional `overlay_file?: string`, `lang?: "en" \| "ko"`, `options?: CoordOptions` (same `CoordOptions` passed into `run_coord` + `coord_xlsx_bytes_with_lang`; rejected with invalid-params if `options` is passed for non-`coord_xlsx` kinds!). `cad_coord(mode: "layers")` returns paged `{ base_total, base_offset, base, overlay_total, overlay_offset, overlay, next_offset }`; `cad_coord(mode: "run")` returns compact `CoverageSummary` (counts + `rules_run` + `rules_skipped_*` + `origin_shift_suspected`, moving unbounded layer lists to `mode: "layers"`) + `items` greedily packed under **`24_000` bytes** (`next_offset: Option<usize>`). | Exact MCP counts: stdio **12/21**, HTTP **14/23** |
| **BYOK** | `cad_coord` (`BYOK_TOOLS` 15 → **16**, exact match to `demo-agent.js MAX_TOOLS = 16`!) | Gemini-safe flat schema (`mode: "layers" \| "run"`, `file?`, `overlay_file?`, `lang?`, `base_layers?: [{layer, role}]`, `overlay_layers?: [{layer, role}]`, `roles_confirmed?`, `rules?`, `premises?`, `offset?`, `limit?`). Same compact `CoverageSummary` + greedy item packing under **`18_000` bytes** (`next_offset`) so 1,200 unclassified layers NEVER trigger 24k truncation! | Compact paged JSON |
| **CLI** | `cad coord <file>` | `[--overlay <file2>] [--layers-json <path\|json>] [--premises-json <path\|json>] [--roles-confirmed] [--lang ko\|en] [--json] [--xlsx <out.xlsx>] [--input-unit <unit>]`. Uses `load_with_sidecars`. `--roles-confirmed` sets `options.roles_confirmed = true` (default `false`); `--layers-json` accepts `{ base_layers?: LayerOverride[], overlay_layers?: LayerOverride[] }`; `--premises-json` deserializes `ProjectPremises` strictly. | Text / JSON / 3-sheet XLSX |

### 3.2 Revcloud Single-Lock & Staleness Protection (`src/serve.rs`, `crates/cad-wasm`, `web/app.js`)
1. Missing `selected` or missing `fingerprint` → `400 Bad Request`. Empty `selected: []` → `200 OK { applied: 0, edit: null, info }` WITHOUT calling `EditSession::apply_batch(&[])` (`src/edit.rs:592-642`).
2. `coord_revcloud_ops` deduplicates `selected` by `id`, returns `RevcloudError::BadRequest` on unknown ID or `bbox.is_none()`, and returns `RevcloudError::Conflict` on any `fingerprint` mismatch!
3. Server acquires `ws.lock_tab(&base_id)` **ONCE** (never calling `edit_tab` inside!), reads `base_snap` + optional `overlay_snap` under `ws.read()`, checks `check_editable(&base_snap.core, target.layout.as_deref())`, computes & applies ops in `blocking` ONLY when `!ops.is_empty()`, then in one `ws.write()` checks base (`404` if closed, `409` if ptr changed) AND overlay (`409` if changed OR closed mid-flight!).
4. Web UI enqueues the ENTIRE Revcloud request+response inside `tab.editQueue` (matching `web/app.js:1687-1700`!), snapshots BOTH base & overlay via `drawingSnapshot` (`web/app.js:3460-3464`), and calls `acceptEdit` ONLY when `res.applied > 0 && res.edit != null`!

### 3.3 3-Sheet Bilingual Coordination Checklist Excel (`src/coord/export.rs`)
- Reuses `crate::takeoff::tables_xlsx_bytes(Vec<(&str, Table)>)` without modifying `src/takeoff.rs`:
  - Sheet 1 (`Summary & Coverage`): Scope Notice, base/overlay file names, revisions, floor, unit, counts by `FindingKind`, `rules_run`, `rules_skipped_*`, unclassified layer counts & names, `origin_shift_suspected`.
  - Sheet 2 (`Coordination Checklist`) & Sheet 3 (`Statutory References`): Row 1 = frozen column headers (`src/takeoff.rs:726-735, 1187-1193`), **Row 2 = `"SCOPE"` / `"범위 안내"` row** containing `report.scope_notice` + summary coverage so detached sheets always retain the scope notice!
  - Sheet 2 localized columns: `ID`, `Kind`, `Floor`, `Source`, `X`, `Y`, `Layers`, `Handles`, `Observed Fact`, `Missing Info`, `Question`, `Consult Trades (Draft)`, `Citations`, `Reply`, `Responder`, `Reply Date`, `Status` (default `"미확인"` / `"Open"`).
  - Sheet 3 deduplicated references covering all 7 `RuleStrength` variants (including `FireTechCode`).

---

## 4. Parallel 2-Wave Execution Plan & Complete Empirical Regression Matrix

### Wave 1 (3 Disjoint Parallel Workers — Codex `gpt-6.3-astra` `high`, branching from Prep Commit)
1. **`V023-W1-CoordCore`** (`v023/w1-coord-core`):
   - **Owns**: `src/coord/classify.rs`, `src/coord/align.rs`, `src/coord/queries.rs`, `tests/v23_coord.rs`.
   - **Regression Matrix (`tests/v23_coord.rs`)**: Calls `suggest_layer_map`, `collect_sheet`, `run_align`, `run_queries` directly across ALL Report 01–04 Group A/B cases:
     - Report 01: `S0` (closed box ok), `S1` (T-junction ok), `S2` (exterior wall ok), `S3` (door closure ok), `S4` (duplicate open lines detected), `P0` (`M-DUCT`), `P1`/`P2`/`P10` (`F-SPKL`/`F-DUCT`/`E-FIRE`), `P3`/`P4`/`P5` (`FD 100A`, `FSD-1`, nearby damper never hides adjacent pipe), `P6` (`M-TEXT` leader ignored), `P7` (riser penetration query), `P8`/`P9` (`A-WALL-FIRE` separate from `A-FIRE-ZONE`), `P11` (endpoint touch noted).
     - Report 02: bath ceiling light (0 warnings), 20×20m `FloorBoundary`/`Unclassified` outline enclosing 2×2m `RoomBoundary` bath with 18m-away wire (0 false alarms!), 250mm parallel pipe/conduit (0 false alarms), `GasMeter` 500mm to `ElecMeterSwitchgear` (detected!), `샤워실`/`TOILET` detected, bath `ElecSwitch` vs `ElecOutlet` separated, `ElecRoom` wet pipe detected!
     - Report 03: closed-polygon & hatch `Insul` gaps detected, 40mm gap detected (no lower/upper magic cap!), `결로방지재`/`보온단열`/`S-INSUL`/`A-WALL-INSU` classified as `Insul`, 0-insulation drawing → `rules_skipped_no_geometry`, layer-`0` window INSERT block + `Slab` + unclassified intervening entity annotated accurately in `fact`!
     - Report 04: `Column` vs `Beam` separated (`ConfirmedOverlap` vs `CoordinationQuery` with `roles_confirmed: true`, and downgraded when `roles_confirmed: false`!), `S-GRID`/`S-FOOTING`/`보일러`/`A-COLOR` NOT structural, `F-SPRK`/`E-TRAY` × `Column`, `A-WALL-RC` crossing, `Riser` × closed `Beam` (only `ConfirmedOverlap` when `risers_through_floor_confirmed == Some(true)`!), Arch–Struct column 300mm diff, uniform shift across `>= 60%` of `>= 3` columns sets `origin_shift_suspected` & holds Cross items (while 3 shifted out of 10 reports the 3 real diffs!), hatched `Column` detected!
2. **`V023-W1-StatutoryExport`** (`v023/w1-statutory-export`):
   - **Owns**: `src/coord/statutory.rs`, `src/coord/export.rs`, `tests/v23_statutory.rs`.
   - **Regression Matrix (`tests/v23_statutory.rs`)**: Calls `run_statutory`, `coord_xlsx_bytes_with_lang`, `coord_revcloud_ops` with synthetic `CollectedSheet`s covering all Group C rules (`ev-charger-clearance` 3m 마목 / 10m 라목 + `ev_kec_2026_applies` + downgrade when origin unconfirmed; `fire-zone-area-limit` all 6 cells + skip on missing premises; `legacy-fire-door-term` pre/post `2021-08-07`; `hydrant-coverage-25m` with `HydrantExcluded`; `insul-table3-check` 176-cell matrix including `LowestFloor` heated/unheated + separate condensation region notice + `leaf_handle` disambiguation + table-only `bbox == None` rejected by Revclouds!), 3-sheet bilingual EN/KO XLSX (verifying Row 2 scope notice on Sheets 2 & 3 + `FireTechCode` on Sheet 3), and `RevcloudError::BadRequest` vs `RevcloudError::Conflict`.
3. **`V023-W1-ByokCoord`** (`v023/w1-byok-coord`):
   - **Owns**: `web/agent-byok.js`, `web/agent-byok.test.mjs`.
   - **Scope**: Add Gemini-safe `cad_coord` (`BYOK_TOOLS` 15 → **16**), upgrade `REVIEW_PRESETS.detail` + `SYSTEM_PROMPT` (`web/agent-byok.js:380-383, 394` — stop calling `cad_lint(profile: "compliance")` as a detail checker; ask premises + check vapor barrier, firestop, fire-spread-prevention band, project spec precedence without inventing KCS numbers!), add `REVIEW_PRESETS.coord`, update `web/agent-byok.test.mjs:411-412, 757, 774, 800`, and preserve `sync-cad-v011.mjs` anchors at lines 6 & 568 verbatim!

*(Coordinator merges Wave 1, adds `run_coord` + `pub use` in `src/coord/mod.rs` + end-to-end `run_coord` integration test in `tests/v23_coord.rs`, and verifies native + wasm32 Clippy & tests before launching Wave 2.)*

### Wave 2 (2 Disjoint Parallel Workers — Codex `gpt-6.3-astra` `high`)
4. **`V023-W2-RustWire`** (`v023/w2-rust-wire`):
   - **Owns**: `src/workspace.rs`, `src/serve.rs`, `src/mcp.rs`, `src/main.rs`, `crates/cad-wasm/src/workspace.rs`, `crates/cad-wasm/src/lib.rs`, `crates/cad-wasm/tests/v23_coord.rs` (WASM contract parity tests!), `web/wasm-worker.js`, `tests/m5_mcp.rs` (`:24,141,208` + `names[11..]`/`names[14..]` slice shifts!), `tests/v09_agent_watch.rs` (`:185-186`), `tests/v19_mcp_create.rs` (`:1029,1057,1068`), `tests/v20_wire.rs` (`:472`), `tests/v23_wire.rs`, `AGENTS.md`.
   - **Scope**: Wire HTTP/WASM/MCP/CLI per §3.1–§3.2 (`Call::load_scoped` for MCP, `load_with_sidecars` for CLI, `TabCore.drawing` for WASM), verify HTTP & `WasmEngine` contract parity (including 1,200 unclassified layers staying strictly under 24k/32k MCP/BYOK caps via `mode: "layers"` paging + `CoverageSummary`, 400 on missing fingerprint / table-only item, **409 + 0-edit/untouched-undo on center-preserving `Scale` changing only `bbox` while keeping handle & center point**, 409 on stale fingerprint / mid-flight overlay close, 0-op empty `selected: []` leaving redo untouched!), verify exact MCP tool counts (`12/21` stdio, `14/23` HTTP).
5. **`V023-W2-WebUI`** (`v023/w2-web-ui`):
   - **Owns**: `web/index.html`, `web/styles.css`, `web/app.js`, `web/i18n.js`, `DESIGN.md`.
   - **Scope**:
     - `#side-lint` hairline switch `Lint | Coord` (`role="group"`, `padding: 8px 10px`, keeping 7 topbar tabs).
     - `#coord-pane`: `#coord-overlay-tab`, collapsible Layer Role confirmation table (loaded from `/api/coord-layers`, sets `roles_confirmed: true` only when user explicitly confirms!), collapsible Project Premises panel (ALL Tier A confirmation checkboxes: `overlay_same_floor_scale_aligned`, `shaft_floor_to_floor`, `services_real_route_confirmed`, `risers_through_floor_confirmed` + ALL Group C fields + ALL 4 `PlenumPremises` fields + separate `energy_region` & `condensation_region`!), sending the **exact same `CoordOptions` payload** to `/api/coord`, `/api/export?kind=coord_xlsx`, and `/api/coord-revclouds`! `Run Check`, `origin_shift_suspected` alert, always-visible Coverage bar, grouped `#coord-list` (Tier A expanded; `service-beam-and-wall-query` collapsed by default in UI by rule ID), per-item opt-in checkboxes (disabled for `bbox == None` table-only items!) + `Create Selected Revclouds` (sending `{ id, fingerprint }` inside `tab.editQueue` with `drawingSnapshot` guard on both tabs and `acceptEdit` only when `applied > 0 && edit != null`), `Export Checklist Excel`, and `SCOPE_NOTICE_*`.
     - Add `[data-preset="coord"]` in `#byok-presets` and wire `byokTool("cad_coord", args)` with 18k char paging budget.
     - Preserve ALL 12 `sync-cad-v011.mjs` anchors verbatim (`index.html:342,413,473`, `app.js:6524`, `styles.css:1424`, `i18n.js:264,281,916,933`) and strict `PAGE_CSP`/`CAD_CSP`.

---

## 5. Added Guards & Left Out (`anti-defensive-build` §5/§6)

### Added Guards
| Guard | Ordinary-Use Trigger | User Sees |
|---|---|---|
| `origin_shift_suspected` (`>= 3` & `>= 60%` columns shifted uniformly, residual `<= 25mm`) | Overlays Arch & Struct drawings with 300mm origin offset | One origin-offset alert holding back polluted Cross checks (without hiding 3 real shifted columns out of 10) |
| Tier A downgrade when `!roles_confirmed` or unconfirmed Cross alignment/riser | Runs check directly with auto-suggested layer roles | All items clearly presented as `CoordinationQuery` listing unconfirmed roles/alignment in `missing_info` |
| Always-visible `CoverageReport` + `rules_skipped_*` + bounded MCP/BYOK `CoverageSummary` | Custom layers (even 1,200 unclassified layers) or missing premises | Exact counts & skipped rules without blowing 24k/32k AI caps or faking "0 issues" |
| Confirmed room-boundary-only wet-room check (no `FloorBoundary`, no 40㎡ cap) | Floor plan has outer boundary around bathroom | Only fixtures inside confirmed room polygons are inspected, never rooms 18m away |
| Non-suppression + context-safe tag filter (`FD 100A`, `FD-1`, `FSD-1`) | Floor drain or damper sits near adjacent pipes | Pipe crossing remains visible in checklist with firestop/certificate reminder |
| Mandatory `selected` `{id, fingerprint}` + `leaf_handle` + single-lock `Arc::ptr_eq` + no `apply_batch(&[])` | Edits overlay between check and Revcloud, or selects 0 items | Clean `409` on stale selection/mid-flight change or close; undo/redo untouched on 0 ops |
| Strict non-flattened `deny_unknown_fields` JSON + Gemini-safe `LayerOverride[]` | Typos option key or calls `cad_coord` via Gemini | Plain `400` error; Gemini preserves full layer-override schema |

### Left Out (Tier C — Permanently Excluded from 2D Automated Pass/Fail)
- **Full 별표1 U-value calculation engine & nationwide auto city→condensation-region database**: Left out; 별표3 is a direct 176-cell lookup citing 별표1 calculation/test report as the alternative compliance path, and condensation region is entered explicitly (`중부1/중부2/남부`).
- **Structural capacity, reinforcement, sleeve sizing (`4%`, `h/3`, `3d`)**: Not in KDS 14 20 body; reserved for licensed structural engineer (`건축구조기술사`).
- **Final statutory compliance / permit approval (`적합`/`부적합`), 3D corner TDR, KS F 8414 facade test, fire door/damper/firestop certificates, unverified KCS waterproofing upturn heights (`150/300mm`)**: Cannot be decided from 2D CAD alone.
- **Separate server report persistence / workflow state machine / `default_collapsed` wire field**: Left out; Excel checklist columns (`Open`/`미확인` → human closes) and UI rule-ID grouping handle review state cleanly with zero server state.

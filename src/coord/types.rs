//! Shared public types, collector model, and deterministic fingerprinting for `src/coord`.

use std::fmt;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::model::Unit;
use crate::report::ReportLang;
use crate::spatial::{Aabb, Point};

pub const SCOPE_NOTICE_EN: &str = "Compares 2D plan geometry and supplied premises only; does not determine structural safety or statutory compliance.";
pub const SCOPE_NOTICE_KO: &str =
    "평면 도면의 겹침과 입력된 조건만 비교합니다. 구조 안전과 법규 적합 여부는 판정하지 않습니다.";

pub const ALL_RULE_IDS: &[&str] = &[
    "arch-struct-column-diff",
    "shaft-alignment-diff",
    "service-column-overlap",
    "riser-struct-overlap",
    "service-beam-and-wall-query",
    "fire-compartment-crossing",
    "fire-boundary-continuity",
    "elec-wet-gas-room-query",
    "insul-continuity-query",
    "ev-charger-clearance",
    "fire-zone-area-limit",
    "legacy-fire-door-term",
    "hydrant-coverage-25m",
    "insul-table3-check",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LayerRole {
    // Structural
    Column,
    Beam,
    StructWall,
    Slab,
    Foundation,
    Grid,
    // Architectural & Envelopes
    ArchWall,
    ArchDoor,
    ArchWindow,
    RoomBoundary,
    Shaft,
    ElecShaft,
    ElecRoom,
    EscapeStair,
    EmergencyElevator,
    CombustibleStorage,
    FloorBoundary,
    HydrantExcluded,
    // Fire
    FireZone,
    FireWall,
    FireShutter,
    FirePipe,
    FireDuct,
    Hydrant,
    // Mechanical / Plumbing / Gas
    MechDuct,
    MechPipe,
    WetPipe,
    GasPipe,
    GasMeter,
    GasJoint,
    Riser,
    // Electrical
    ElecTray,
    ElecConduit,
    ElecPanel,
    ElecMeterSwitchgear,
    ElecSwitch,
    ElecOutlet,
    EvCharger,
    // Energy / Insulation
    Insul,
    // Non-clash / Unmapped
    Ignore,
    Unclassified,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Trade {
    Arch,
    Struct,
    Mech,
    Fire,
    Elec,
    Energy,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CoordSource {
    Base,
    Overlay,
    Cross,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FindingKind {
    ConfirmedOverlap,
    AlignmentMismatch,
    PremiseThreshold,
    DraftingNotice,
    CoordinationQuery,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RuleStrength {
    Statute,
    Notice,
    FireTechCode,
    DesignStandard,
    StandardSpec,
    Geometric,
    UserSpec,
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
    pub source: CoordSource,
    pub handle: String,
    pub leaf_handle: String,
    pub instance_path: Vec<(u64, u16, u16)>,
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
pub enum FloorBand {
    UpTo10F,
    Floor11Plus,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum EnergyRegion {
    Jungbu1,
    Jungbu2,
    Nambu,
    Jeju,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CondensationRegion {
    Jungbu1,
    Jungbu2,
    Nambu,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum InsulAssembly {
    ExteriorWall,
    TopRoof,
    LowestFloor,
    HeatedInterfloor,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum InsulExposure {
    Direct,
    Indirect,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum InsulGrade {
    Ga,
    Na,
    Da,
    Ra,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InsulationSpecCheck {
    pub label: String,
    pub assembly: InsulAssembly,
    pub exposure: InsulExposure,
    pub residential_apt: bool,
    pub underfloor_heating: Option<bool>,
    pub grade: InsulGrade,
    pub thickness_mm: f64,
    pub source_ref: Option<CoordEntityRef>,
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
    pub permit_application_date: Option<String>,
    pub housing_approval_application_date: Option<String>,
    pub housing_units: Option<u32>,
    pub overlay_same_floor_scale_aligned: Option<bool>,
    pub shaft_floor_to_floor: Option<bool>,
    pub services_real_route_confirmed: Option<bool>,
    pub risers_through_floor_confirmed: Option<bool>,
    pub article46_1_applies: Option<bool>,
    pub centerline_boundary_confirmed: Option<bool>,
    pub floor_band: Option<FloorBand>,
    pub has_auto_extinguishing: Option<bool>,
    pub non_combustible_interior_finish: Option<bool>,
    pub no_article46_2_exemption: Option<bool>,
    pub self_propelled_underground_parking: Option<bool>,
    pub ev_kec_2026_applies: Option<bool>,
    pub ev_same_floor_confirmed: Option<bool>,
    pub ev_measurement_origin_confirmed: Option<bool>,
    pub hydrant_set_complete: Option<bool>,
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
    pub roles_confirmed: bool,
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

impl CoordOptions {
    pub fn rule_enabled(&self, id: &str) -> bool {
        self.rules.is_empty() || self.rules.iter().any(|r| r == id)
    }

    pub fn validate(&self) -> anyhow::Result<()> {
        for (field, value) in [
            ("align_tol_mm", self.align_tol_mm),
            ("size_tol_mm", self.size_tol_mm),
            ("match_radius_mm", self.match_radius_mm),
            ("cluster_radius_mm", self.cluster_radius_mm),
        ] {
            anyhow::ensure!(
                value.is_finite() && value >= 0.0,
                "{field} must be finite and non-negative"
            );
        }
        for (field, value) in [
            (
                "plenum.floor_height_mm",
                self.premises.plenum.floor_height_mm,
            ),
            ("plenum.beam_depth_mm", self.premises.plenum.beam_depth_mm),
            (
                "plenum.ceiling_height_mm",
                self.premises.plenum.ceiling_height_mm,
            ),
            ("plenum.duct_height_mm", self.premises.plenum.duct_height_mm),
        ] {
            if let Some(v) = value {
                anyhow::ensure!(v.is_finite() && v >= 0.0, "{field} must be finite and >= 0");
            }
        }
        for check in &self.premises.insulation_checks {
            anyhow::ensure!(
                check.thickness_mm.is_finite() && check.thickness_mm > 0.0,
                "insulation_checks[{}].thickness_mm must be finite and positive",
                check.label
            );
        }
        for rule in &self.rules {
            anyhow::ensure!(
                ALL_RULE_IDS.contains(&rule.as_str()),
                "unknown coordination rule: {rule}"
            );
        }
        Ok(())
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
    pub fingerprint: String,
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
    pub fingerprint: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RevcloudError {
    BadRequest(String),
    Conflict(String),
}

impl fmt::Display for RevcloudError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::BadRequest(msg) | Self::Conflict(msg) => f.write_str(msg),
        }
    }
}

impl std::error::Error for RevcloudError {}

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
pub struct CollectedSheet {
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

fn quantize_1e3(v: f64) -> i64 {
    if !v.is_finite() {
        return 0;
    }
    (v * 1000.0).round() as i64
}

/// Deterministic SHA-256 hex fingerprint over rule, source, canonical sorted entity refs
/// (including `leaf_handle` & `instance_path`), quantized `point` (`1e-3`), and quantized `bbox`
/// (`1e-3`) so center-preserving `Scale` edits invalidate stale Revcloud selections with `409`.
pub fn compute_fingerprint(
    rule: &str,
    source: CoordSource,
    entities: &[CoordEntityRef],
    point: Option<[f64; 2]>,
    bbox: Option<Aabb>,
) -> String {
    let mut hasher = Sha256::new();
    hasher.update(rule.as_bytes());
    hasher.update(b"|");
    hasher.update(format!("{source:?}").as_bytes());
    hasher.update(b"|");
    let mut keys: Vec<_> = entities
        .iter()
        .map(|e| {
            let path: Vec<String> = e
                .instance_path
                .iter()
                .map(|(h, c, r)| format!("{h:X}:{c}:{r}"))
                .collect();
            format!(
                "{:?}:{}:{}:{}",
                e.source,
                e.handle,
                e.leaf_handle,
                path.join("/")
            )
        })
        .collect();
    keys.sort();
    keys.dedup();
    for key in keys {
        hasher.update(key.as_bytes());
        hasher.update(b";");
    }
    hasher.update(b"|");
    if let Some([x, y]) = point {
        hasher.update(format!("{},{}", quantize_1e3(x), quantize_1e3(y)).as_bytes());
    }
    hasher.update(b"|");
    if let Some(b) = bbox {
        hasher.update(
            format!(
                "{},{},{},{}",
                quantize_1e3(b.min_x),
                quantize_1e3(b.min_y),
                quantize_1e3(b.max_x),
                quantize_1e3(b.max_y)
            )
            .as_bytes(),
        );
    }
    let digest = hasher.finalize();
    let mut hex = String::with_capacity(64);
    for byte in digest {
        use std::fmt::Write as _;
        let _ = write!(&mut hex, "{byte:02x}");
    }
    hex
}

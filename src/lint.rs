//! Deterministic drawing checks (`cad lint`): what a drafter fixes before a drawing is issued,
//! and the two-sheet workbook that lists the findings.

use std::collections::{BTreeMap, BTreeSet};
#[cfg(not(target_arch = "wasm32"))]
use std::path::Path;

#[cfg(not(target_arch = "wasm32"))]
use anyhow::Context;
use anyhow::Result;
use bitefoundry_xlsx::EditValue;
use foldhash::{HashMap, HashMapExt, HashSet, HashSetExt};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use smol_str::SmolStr;

use crate::diff;
use crate::geom;
use crate::model::{CadEntity, Drawing, EntityKind, Unit};
use crate::report::ReportLang;
use crate::spatial::{Aabb, Affine2d, VisitedLeaf, walk_all_leaves, walk_layout_leaves};
use crate::takeoff::{self, Column, QUANTITY_FMT, Table, name_col, number_col, outline_keys, text};

#[path = "lint_code.rs"]
mod lint_code;

/// Findings of one rule that `/api/info` lists; `by_rule` counts them all.
const INFO_FINDINGS_PER_RULE: usize = 100;

/// Rule id, English label, Korean label.
const RULES: [(&str, &str, &str); 12] = [
    ("unit-assumed", "Drawing unit assumed", "도면 단위 가정"),
    ("layer-zero", "Entity on layer 0", "레이어 0 객체"),
    ("duplicate-geometry", "Duplicate geometry", "중복 도형"),
    (
        "unclosed-polyline",
        "Unclosed polyline",
        "닫히지 않은 폴리라인",
    ),
    ("empty-text", "Empty text", "빈 문자"),
    ("suspicious-text", "Broken text encoding", "깨진 문자"),
    (
        "layer-name",
        "Layer name not allowed",
        "허용되지 않는 레이어 이름",
    ),
    ("text-overlap", "Overlapping text", "문자 겹침"),
    ("text-height", "Text too small", "문자 높이 부족"),
    (
        "title-block-missing",
        "Missing title block field",
        "표제란 항목 누락",
    ),
    (
        "dim-override",
        "Dimension override mismatch",
        "치수 재정의 불일치",
    ),
    ("clearance-min", "Insufficient clearance", "유효 폭 부족"),
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Severity {
    Error,
    Warning,
    Info,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LintProfile {
    #[default]
    Default,
    Aia,
    Iso13567,
    Ks,
    Compliance,
}

impl LintProfile {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Default => "default",
            Self::Aia => "aia",
            Self::Iso13567 => "iso13567",
            Self::Ks => "ks",
            Self::Compliance => "compliance",
        }
    }
}

impl std::str::FromStr for LintProfile {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        [
            Self::Default,
            Self::Aia,
            Self::Iso13567,
            Self::Ks,
            Self::Compliance,
        ]
        .into_iter()
        .find(|p| p.as_str().eq_ignore_ascii_case(s))
        .ok_or_else(|| {
            format!("unknown lint profile '{s}', expected default, aia, iso13567, ks or compliance")
        })
    }
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ClearanceRule {
    /// Case-insensitive substring of a layer or block name.
    pub pattern: String,
    pub min_width_mm: f64,
}

/// Overrides from `--rules <file.json>`.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct LintRules {
    /// A non-empty list replaces the profile's layer prefixes, ignoring case.
    pub allowed_layer_prefixes: Vec<String>,
    /// Layers that must not be used, whatever the letter case.
    pub forbidden_layers: Vec<String>,
    pub profile: Option<LintProfile>,
    pub min_text_height_mm: Option<f64>,
    /// Denominator of the printed Model Space scale (1:N).
    pub model_scale: Option<f64>,
    pub check_text_overlap: Option<bool>,
    pub check_dim_override: Option<bool>,
    pub dim_override_tolerance_pct: Option<f64>,
    pub required_title_tags: Option<Vec<String>>,
    /// A non-empty list replaces the profile's width checks.
    pub clearances: Vec<ClearanceRule>,
}

impl LintRules {
    /// Choose the profile before applying individual overrides from the file.
    pub fn with_profile_override(
        explicit: Option<LintProfile>,
        rules: Option<Self>,
    ) -> Option<Self> {
        let mut rules = rules.or_else(|| explicit.map(|_| Self::default()))?;
        let profile = explicit.or(rules.profile).unwrap_or_default();
        rules.profile = Some(profile);
        let prefixes: &[&str] = match profile {
            LintProfile::Aia => &[
                "A-", "S-", "M-", "E-", "P-", "C-", "L-", "G-", "I-", "F-", "T-", "X-", "Z-",
            ],
            LintProfile::Ks => &[
                "A-", "S-", "M-", "E-", "P-", "C-", "L-", "F-", "G-", "X-", "건축", "구조", "기계",
                "전기", "소방", "토목", "조경", "공통",
            ],
            LintProfile::Compliance => {
                rules.min_text_height_mm.get_or_insert(1.8);
                rules.check_text_overlap.get_or_insert(true);
                rules.check_dim_override.get_or_insert(true);
                rules.dim_override_tolerance_pct.get_or_insert(1.0);
                rules
                    .required_title_tags
                    .get_or_insert_with(|| vec!["DWG_NO".into(), "REV".into(), "DATE".into()]);
                if rules.clearances.is_empty() {
                    rules.clearances = [("door", 900.0), ("corridor", 1200.0), ("stair", 1200.0)]
                        .map(|(pattern, min_width_mm)| ClearanceRule {
                            pattern: pattern.into(),
                            min_width_mm,
                        })
                        .into();
                }
                &[]
            }
            _ => &[],
        };
        if rules.allowed_layer_prefixes.is_empty() {
            rules.allowed_layer_prefixes = prefixes.iter().map(|&s| s.to_owned()).collect();
        }
        Some(rules)
    }
}

#[derive(Debug, Clone, Default)]
pub struct LintOptions {
    pub rules: Option<LintRules>,
}

impl LintOptions {
    pub fn from_profile(profile: LintProfile) -> Self {
        Self {
            rules: LintRules::with_profile_override(Some(profile), None),
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub struct LintSummary {
    pub errors: usize,
    pub warnings: usize,
    pub infos: usize,
    pub total: usize,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct LintFinding {
    pub rule: &'static str,
    pub severity: Severity,
    pub layer: SmolStr,
    /// `"Model"` or the Paper Space layout name; empty for a finding about the whole drawing.
    pub layout: SmolStr,
    /// Uppercase hex handle of the entity.
    pub handle: Option<String>,
    pub detail: String,
    pub bbox: Option<Aabb>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct LintReport {
    pub file: String,
    pub unit: Unit,
    pub summary: LintSummary,
    /// Every finding of each rule that fired.
    pub by_rule: BTreeMap<String, usize>,
    /// Sorted by severity, rule, layout, layer, and handle.
    pub findings: Vec<LintFinding>,
}

/// Read the layer standard of `cad lint --rules`.
#[cfg(not(target_arch = "wasm32"))]
pub fn load_lint_rules(path: &Path) -> Result<LintRules> {
    let raw = std::fs::read(path).with_context(|| format!("cannot read {}", path.display()))?;
    serde_json::from_slice(&raw)
        .with_context(|| format!("invalid lint rules in {}", path.display()))
}

/// Check an indexed [`Drawing`]. Block attribute values belong to their `INSERT`: they are
/// neither entities on layer 0 nor empty texts.
pub fn lint_drawing(drawing: &Drawing, opts: &LintOptions) -> LintReport {
    let mut findings = Vec::new();
    if drawing.unit_assumed {
        findings.push(LintFinding {
            rule: "unit-assumed",
            severity: Severity::Warning,
            layer: SmolStr::default(),
            layout: SmolStr::default(),
            handle: None,
            detail: drawing.unit.short_name().to_owned(),
            bbox: None,
        });
    }

    let rules = LintRules::with_profile_override(None, opts.rules.clone()).unwrap_or_default();
    let mut texts = Vec::new();
    let mut seen_overlaps = HashSet::new();
    let attribs = attrib_entities(drawing);
    let annotations = diff::insert_handles(drawing, &["*D", "*T"]);
    let per_mm = Unit::Millimeters.scale_to(drawing.unit);
    let model = SmolStr::new_static("Model");
    let mut used_layers: BTreeSet<SmolStr> = BTreeSet::new();
    let mut seen = HashSet::new();
    let mut seen_in_blocks: HashSet<u64> = HashSet::new();
    let mut seen_empty_text: HashSet<u64> = HashSet::new();
    walk_all_leaves(drawing, &mut |leaf| {
        used_layers.insert(leaf.style.layer.clone());
        let kind = &leaf.entity.kind;
        let is_attrib = attribs.contains(&std::ptr::from_ref(leaf.entity));
        let path = &leaf.key.instance_path;
        if path.is_empty() && !is_attrib && leaf.entity.style.layer == "0" {
            let detail = kind.type_name().to_owned();
            findings.push(finding(
                "layer-zero",
                Severity::Warning,
                &model,
                &leaf,
                detail,
            ));
        }
        if !path.iter().any(|(insert, ..)| annotations.contains(insert)) {
            let (keys, _) = outline_keys(kind, leaf.xform, per_mm);
            let is_hatch = matches!(kind, EntityKind::Hatch { .. });
            // A copy inside a block is one mistake, however often the block is placed.
            if !keys.is_empty()
                && !seen.insert((leaf.style.layer.clone(), is_hatch, keys))
                && (path.is_empty() || seen_in_blocks.insert(leaf.entity.handle))
            {
                let detail = kind.type_name().to_owned();
                let duplicate = "duplicate-geometry";
                findings.push(finding(duplicate, Severity::Warning, &model, &leaf, detail));
            }
        }
        if let Some(gap) = open_gap(kind, leaf.xform, 5.0 * per_mm) {
            let gap_mm = gap / per_mm;
            // No gap to measure: only the closed flag is missing.
            let detail = if gap_mm < 0.005 {
                String::new()
            } else {
                format!("{gap_mm:.2} mm")
            };
            let unclosed = "unclosed-polyline";
            findings.push(finding(unclosed, Severity::Warning, &model, &leaf, detail));
        }
        check_text(
            &mut findings,
            &mut seen_empty_text,
            &model,
            &leaf,
            is_attrib,
        );
        lint_code::collect_text(&rules, &mut texts, leaf);
    });
    let model_mm = 1.0 / (per_mm * rules.model_scale.unwrap_or(1.0));
    lint_code::check_texts(
        &rules,
        &model,
        model_mm,
        &mut texts,
        &mut seen_overlaps,
        &mut findings,
    );
    for layout in drawing.layouts.iter().filter(|l| l.has_content()) {
        walk_layout_leaves(drawing, layout, &mut |leaf| {
            used_layers.insert(leaf.style.layer.clone());
            let is_attrib = attribs.contains(&std::ptr::from_ref(leaf.entity));
            check_text(
                &mut findings,
                &mut seen_empty_text,
                &layout.name,
                &leaf,
                is_attrib,
            );
            lint_code::collect_text(&rules, &mut texts, leaf);
        });
        lint_code::check_texts(
            &rules,
            &layout.name,
            layout.paper_unit_mm(),
            &mut texts,
            &mut seen_overlaps,
            &mut findings,
        );
    }
    if opts.rules.is_some() {
        findings.extend(layer_name_findings(&rules, &used_layers));
        lint_code::check_entities(drawing, &rules, &mut findings);
    }

    findings.sort_by_cached_key(|f| {
        let handle = f.handle.as_deref();
        let handle = handle.and_then(|h| u64::from_str_radix(h, 16).ok());
        (
            f.severity,
            f.rule,
            f.layout.clone(),
            f.layer.clone(),
            handle,
        )
    });
    let mut by_rule: BTreeMap<String, usize> = BTreeMap::new();
    let mut summary = LintSummary {
        total: findings.len(),
        ..LintSummary::default()
    };
    for f in &findings {
        *by_rule.entry(f.rule.to_owned()).or_default() += 1;
        match f.severity {
            Severity::Error => summary.errors += 1,
            Severity::Warning => summary.warnings += 1,
            Severity::Info => summary.infos += 1,
        }
    }
    LintReport {
        file: drawing.source_path.display().to_string(),
        unit: drawing.unit,
        summary,
        by_rule,
        findings,
    }
}

fn finding(
    rule: &'static str,
    severity: Severity,
    layout: &SmolStr,
    leaf: &VisitedLeaf,
    detail: String,
) -> LintFinding {
    LintFinding {
        rule,
        severity,
        layer: leaf.style.layer.clone(),
        layout: layout.clone(),
        handle: Some(format!("{:X}", leaf.entity.handle)),
        detail,
        bbox: Some(leaf.world_bbox),
    }
}

/// The `ATTRIB` texts, which the loader lists right after their `INSERT`. They are told apart
/// by where they are kept, since a drawing may repeat a handle.
fn attrib_entities(drawing: &Drawing) -> HashSet<*const CadEntity> {
    let counts: HashMap<u64, usize> = drawing
        .attrs
        .iter()
        .map(|a| (a.handle, a.values.len()))
        .collect();
    let blocks = drawing.blocks.iter().map(|b| &b.entities);
    let layouts = drawing.layouts.iter().map(|l| &l.entities);
    let mut attribs = HashSet::new();
    for entities in blocks.chain([&drawing.entities]).chain(layouts) {
        for (i, insert) in entities.iter().enumerate() {
            if let EntityKind::Insert { .. } = insert.kind
                && let Some(&count) = counts.get(&insert.handle)
            {
                let values = entities[i + 1..].iter().take(count);
                attribs.extend(values.map(std::ptr::from_ref));
            }
        }
    }
    attribs
}

/// The distance between the ends of an open polyline that was meant to close: at most `gap_tol`
/// and 5% of its length.
fn open_gap(kind: &EntityKind, xform: Affine2d, gap_tol: f64) -> Option<f64> {
    let EntityKind::Polyline {
        verts,
        closed: false,
        ..
    } = kind
    else {
        return None;
    };
    let [(first, _), _, .., (last, _)] = verts[..] else {
        return None;
    };
    let len = geom::entity_length(kind, xform);
    let gap = xform.apply(first).dist(xform.apply(last));
    (len > 0.0 && gap <= gap_tol && gap <= 0.05 * len).then_some(gap)
}

/// `seen_empty_text` holds the blank texts of blocks: one is one finding, however often its
/// block is placed.
fn check_text(
    findings: &mut Vec<LintFinding>,
    seen_empty_text: &mut HashSet<u64>,
    layout: &SmolStr,
    leaf: &VisitedLeaf,
    is_attrib: bool,
) {
    let Some(EntityKind::Text { content, .. }) = leaf.entity.kind.logical() else {
        return;
    };
    let shown = content.trim();
    if shown.is_empty() {
        // A title block may leave a field such as REV blank.
        let path = &leaf.key.instance_path;
        if !is_attrib && (path.is_empty() || seen_empty_text.insert(leaf.entity.handle)) {
            findings.push(finding(
                "empty-text",
                Severity::Info,
                layout,
                leaf,
                String::new(),
            ));
        }
    } else if is_suspicious(shown) {
        let detail = shown.chars().take(32).collect();
        findings.push(finding(
            "suspicious-text",
            Severity::Warning,
            layout,
            leaf,
            detail,
        ));
    }
}

/// A character that could not be decoded, or an escape left as it was written: `\M+`, `\U+`,
/// or `%%` before a letter that is not one of the codes `c d p u o`.
fn is_suspicious(text: &str) -> bool {
    let is_unknown_code = |(at, _): (usize, &str)| {
        let next = text[at + 2..].chars().next();
        next.is_some_and(|c| c.is_ascii_alphabetic() && !"cdpuoCDPUO".contains(c))
    };
    text.contains('\u{FFFD}')
        || text.contains("\\M+")
        || text.contains("\\U+")
        || text.match_indices("%%").any(is_unknown_code)
}

/// One finding for each used layer the standard refuses. Layers `0` and `Defpoints` need no
/// prefix, and are refused only when the standard forbids them by name.
fn layer_name_findings(rules: &LintRules, used_layers: &BTreeSet<SmolStr>) -> Vec<LintFinding> {
    let lowercase = |names: &[String]| -> Vec<String> {
        names.iter().map(|name| name.to_lowercase()).collect()
    };
    let allowed = lowercase(&rules.allowed_layer_prefixes);
    let forbidden = lowercase(&rules.forbidden_layers);
    let mut findings = Vec::new();
    for layer in used_layers {
        let name = layer.to_lowercase();
        let has_prefix = allowed.is_empty() || allowed.iter().any(|p| name.starts_with(p));
        let detail = if forbidden.contains(&name) {
            "forbidden layer"
        } else if name == "0" || name == "defpoints" {
            continue;
        } else if !has_prefix {
            "prefix not allowed"
        } else if rules.profile == Some(LintProfile::Iso13567)
            && allowed.is_empty()
            && !iso_layer_code(&name)
        {
            "invalid ISO 13567 layer code"
        } else {
            continue;
        };
        findings.push(LintFinding {
            rule: "layer-name",
            severity: Severity::Error,
            layer: layer.clone(),
            layout: SmolStr::default(),
            handle: None,
            detail: detail.to_owned(),
            bbox: None,
        });
    }
    findings
}

/// ISO 13567-2 mandatory fields: agent (2), element (6), presentation (2).
fn iso_layer_code(name: &str) -> bool {
    if name.len() < 10
        || !name
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_'))
    {
        return false;
    }
    // Unused characters pad the right of a field. A catalogue may omit the agent.
    let field = |s: &str| {
        let code = s.trim_end_matches('_');
        !code.is_empty() && !code.contains('_')
    };
    (&name[..2] == "__" || field(&name[..2])) && field(&name[2..8]) && field(&name[8..10])
}

impl LintReport {
    /// The `lint` of `/api/info`: at most 100 findings of each rule, so that a rule with
    /// hundreds of them leaves the other rules in the list. `by_rule` still counts every finding.
    pub fn info_json(&self) -> Value {
        let mut listed: HashMap<&str, usize> = HashMap::new();
        let findings: Vec<&LintFinding> = self
            .findings
            .iter()
            .filter(|f| {
                let count = listed.entry(f.rule).or_default();
                *count += 1;
                *count <= INFO_FINDINGS_PER_RULE
            })
            .collect();
        json!({ "summary": self.summary, "by_rule": self.by_rule, "findings": findings })
    }
}

/// Write the `Summary` and `Findings` sheets, labelled in English. An existing `dst` is replaced
/// only if it is a readable workbook.
#[cfg(not(target_arch = "wasm32"))]
pub fn write_lint_xlsx(report: &LintReport, dst: &Path) -> Result<()> {
    takeoff::write_tables_xlsx(lint_tables(report, ReportLang::En), dst)
}

/// [`write_lint_xlsx`] as the bytes of the workbook, labelled in `lang`. Sheet names and rule
/// ids stay English in both languages.
pub fn lint_xlsx_bytes_with_lang(report: &LintReport, lang: ReportLang) -> Result<Vec<u8>> {
    takeoff::tables_xlsx_bytes(lint_tables(report, lang))
}

fn lint_tables(report: &LintReport, lang: ReportLang) -> Vec<(&'static str, Table)> {
    let t = |en: &'static str, ko: &'static str| lang.pick(en, ko);
    let label = |rule: &str| {
        let known = RULES.iter().find(|(id, ..)| *id == rule);
        known.map_or("", |(_, en, ko)| lang.pick(en, ko))
    };
    let count = |n: usize| EditValue::Number(n as f64);
    let n = &report.summary;
    let mut summary = vec![
        vec![text(t("File", "파일")), text(&report.file)],
        vec![text(t("Unit", "단위")), text(report.unit.short_name())],
        vec![text(t("Errors", "오류")), count(n.errors)],
        vec![text(t("Warnings", "경고")), count(n.warnings)],
        vec![text(t("Infos", "정보")), count(n.infos)],
        vec![text(t("Total", "합계")), count(n.total)],
    ];
    let by_rule = report.by_rule.iter();
    summary.extend(by_rule.map(|(rule, findings)| vec![text(label(rule)), count(*findings)]));

    let row = |f: &LintFinding| {
        let severity = match f.severity {
            Severity::Error => t("Error", "오류"),
            Severity::Warning => t("Warning", "경고"),
            Severity::Info => t("Info", "정보"),
        };
        let detail = match (f.rule, f.detail.as_str()) {
            ("unclosed-polyline", "") => t("missing closed flag", "닫힘 플래그 없음"),
            (_, detail) => detail,
        };
        let mut row = vec![
            text(severity),
            text(f.rule),
            text(label(f.rule)),
            text(&f.layout),
            text(&f.layer),
            text(f.handle.as_deref().unwrap_or_default()),
            text(detail),
        ];
        match f.bbox {
            Some(b) => row.extend([b.min_x, b.min_y, b.max_x, b.max_y].map(EditValue::Number)),
            None => row.extend(std::iter::repeat_n(text(""), 4)),
        }
        row
    };
    let wide = |header: &str, width: f64| Column {
        width,
        ..name_col(header)
    };
    let findings = Table {
        sheet_id: 2,
        first_col: 1,
        cols: vec![
            wide(t("Severity", "심각도"), 12.0),
            wide(t("Rule", "규칙"), 22.0),
            name_col(t("Description", "설명")),
            wide(t("Layout", "배치"), 16.0),
            wide(t("Layer", "레이어"), 24.0),
            wide(t("Handle", "핸들"), 12.0),
            name_col(t("Detail", "상세")),
            number_col("Min X", QUANTITY_FMT),
            number_col("Min Y", QUANTITY_FMT),
            number_col("Max X", QUANTITY_FMT),
            number_col("Max Y", QUANTITY_FMT),
        ],
        rows: report.findings.iter().map(row).collect(),
        has_total: false,
    };
    let summary = Table {
        sheet_id: 1,
        first_col: 1,
        cols: vec![name_col(t("Item", "항목")), wide(t("Value", "값"), 48.0)],
        rows: summary,
        has_total: false,
    };
    vec![("Summary", summary), ("Findings", findings)]
}

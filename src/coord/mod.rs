//! Statutory-grounded 2D drawing coordination & checklist (`v0.23`).

pub mod align;
pub mod classify;
pub mod export;
pub mod queries;
pub mod statutory;
pub mod types;

use std::collections::BTreeSet;

use anyhow::Result;
use serde::Serialize;

use crate::model::{Drawing, Unit};
use crate::report::ReportLang;
use crate::spatial::Aabb;

pub use align::run_align;
pub use classify::{collect_sheet, suggest_layer_map};
pub use export::{coord_revcloud_ops, coord_xlsx_bytes_with_lang};
pub use queries::run_queries;
pub use statutory::run_statutory;
pub use types::*;

fn relevant_extent(sheet: &CollectedSheet, margin: f64) -> Aabb {
    let mut extent = Aabb::EMPTY;
    for s in &sheet.shapes {
        if !matches!(s.entity.role, LayerRole::Ignore | LayerRole::Unclassified) {
            extent = extent.union(s.bbox);
        }
    }
    for b in &sheet.blocks {
        if !matches!(b.role, LayerRole::Ignore | LayerRole::Unclassified) {
            extent = extent.union(b.bbox);
        }
    }
    if extent.is_empty() {
        extent
    } else {
        extent.expand(margin)
    }
}

fn push_unique(vec: &mut Vec<String>, msg: &str) {
    if !vec.iter().any(|existing| existing == msg) {
        vec.push(msg.to_owned());
    }
}

fn is_tier_a(kind: FindingKind) -> bool {
    matches!(
        kind,
        FindingKind::ConfirmedOverlap
            | FindingKind::AlignmentMismatch
            | FindingKind::PremiseThreshold
    )
}

/// Run the full v0.23 2D drawing coordination & statutory checklist pipeline across Groups A, B, and C,
/// enforcing global origin-shift holdback, unconfirmed-role downgrade, unconfirmed-Cross downgrade,
/// deterministic ordering, and quantized-bbox fingerprinting.
pub fn run_coord(
    base: &Drawing,
    base_file: &str,
    overlay: Option<(&Drawing, &str)>,
    opts: &CoordOptions,
    lang: ReportLang,
) -> Result<CoordReport> {
    opts.validate()?;
    let mm = Unit::Millimeters.scale_to(base.unit);
    let base_sheet = collect_sheet(
        base,
        base_file,
        CoordSource::Base,
        1.0,
        &opts.base_layers,
        opts.use_suggested_defaults,
    );
    let overlay_sheet = overlay.map(|(ov, ov_file)| {
        collect_sheet(
            ov,
            ov_file,
            CoordSource::Overlay,
            ov.unit.scale_to(base.unit),
            &opts.overlay_layers,
            opts.use_suggested_defaults,
        )
    });

    let margin = opts.match_radius_mm.max(600.0) * mm;
    let base_ext = relevant_extent(&base_sheet, margin);
    let overlay_disjoint = overlay_sheet.as_ref().is_some_and(|ov| {
        let ov_ext = relevant_extent(ov, margin);
        !base_ext.is_empty() && !ov_ext.is_empty() && !base_ext.intersects(ov_ext)
    });

    let active_overlay = if overlay_disjoint {
        None
    } else {
        overlay_sheet.as_ref()
    };

    let align_out = run_align(&base_sheet, active_overlay, opts, lang);
    let cross_allowed = !overlay_disjoint && align_out.origin_shift_suspected.is_none();
    let query_out = run_queries(&base_sheet, active_overlay, opts, lang, cross_allowed);
    let stat_out = run_statutory(&base_sheet, active_overlay, opts, lang, cross_allowed);

    let mut rules_run = Vec::new();
    for id in align_out
        .rules_run
        .into_iter()
        .chain(query_out.rules_run)
        .chain(stat_out.rules_run)
    {
        if !rules_run.contains(&id) {
            rules_run.push(id);
        }
    }

    let mut skipped_no_geometry = align_out.skipped_no_geometry;
    skipped_no_geometry.extend(query_out.skipped_no_geometry);
    skipped_no_geometry.extend(stat_out.skipped_no_geometry);

    let skipped_missing_premises = stat_out.skipped_missing_premises;

    let mut items = Vec::new();
    items.extend(align_out.items);
    items.extend(query_out.items);
    items.extend(stat_out.items);

    // Global post-pass invariant #1: hold back ALL Cross items when origin shift or disjoint.
    if !cross_allowed {
        items.retain(|item| item.source != CoordSource::Cross);
    }

    // Global post-pass invariants #2 & #3: enforce Tier A downgrades uniformly across Groups A/B/C.
    let role_missing = lang.pick(
        "Layer roles unconfirmed (auto-suggested)",
        "레이어 역할 미확인(추정 분류)",
    );
    let cross_missing = lang.pick(
        "Overlay floor, scale, and alignment unconfirmed",
        "중첩 도면 동일 층·축척·정렬 미확인",
    );
    let cross_aligned = opts.premises.overlay_same_floor_scale_aligned == Some(true);
    let shaft_f2f = opts.premises.shaft_floor_to_floor == Some(true);

    for item in &mut items {
        if !opts.roles_confirmed && is_tier_a(item.kind) {
            item.kind = FindingKind::CoordinationQuery;
            push_unique(&mut item.missing_info, role_missing);
        }
        let shaft_f2f_exception = item.rule == "shaft-alignment-diff" && shaft_f2f;
        if item.source == CoordSource::Cross
            && !cross_aligned
            && !shaft_f2f_exception
            && is_tier_a(item.kind)
        {
            item.kind = FindingKind::CoordinationQuery;
            push_unique(&mut item.missing_info, cross_missing);
        }
        if item.floor.is_none() {
            item.floor = opts.premises.floor.clone();
        }
        item.fingerprint = compute_fingerprint(
            item.rule,
            item.source,
            &item.entities,
            item.point,
            item.bbox,
        );
    }

    items.sort_by(|a, b| {
        (a.kind, a.rule, a.source)
            .cmp(&(b.kind, b.rule, b.source))
            .then_with(|| match (a.point, b.point) {
                (Some(pa), Some(pb)) => pa[0].total_cmp(&pb[0]).then(pa[1].total_cmp(&pb[1])),
                (Some(_), None) => std::cmp::Ordering::Less,
                (None, Some(_)) => std::cmp::Ordering::Greater,
                (None, None) => std::cmp::Ordering::Equal,
            })
            .then_with(|| a.fingerprint.cmp(&b.fingerprint))
    });
    for (idx, item) in items.iter_mut().enumerate() {
        item.id = idx + 1;
    }

    let mut checked_roles = BTreeSet::new();
    let mut checked_entities = 0usize;
    for sheet in std::iter::once(&base_sheet).chain(overlay_sheet.iter()) {
        for s in &sheet.shapes {
            if !matches!(s.entity.role, LayerRole::Ignore | LayerRole::Unclassified) {
                checked_roles.insert(s.entity.role);
                checked_entities += 1;
            }
        }
        for b in &sheet.blocks {
            if !matches!(b.role, LayerRole::Ignore | LayerRole::Unclassified) {
                checked_roles.insert(b.role);
                checked_entities += 1;
            }
        }
    }

    let (
        overlay_mapped_layers,
        overlay_unclassified_layers,
        overlay_unclassified_entities,
        ov_hi,
        ov_hs,
    ) = match &overlay_sheet {
        Some(ov) => (
            ov.mapped_layers,
            ov.unclassified_layers.clone(),
            ov.unclassified_entities,
            ov.hatches_inspected,
            ov.hatches_skipped,
        ),
        None => (0, Vec::new(), 0, 0, 0),
    };

    let coverage = CoverageReport {
        roles_confirmed_by_user: opts.roles_confirmed,
        rules_run,
        rules_skipped_missing_premises: skipped_missing_premises,
        rules_skipped_no_geometry: skipped_no_geometry,
        checked_roles: checked_roles.into_iter().collect(),
        checked_entities,
        base_mapped_layers: base_sheet.mapped_layers,
        base_unclassified_layers: base_sheet.unclassified_layers,
        base_unclassified_entities: base_sheet.unclassified_entities,
        overlay_mapped_layers,
        overlay_unclassified_layers,
        overlay_unclassified_entities,
        hatches_inspected: base_sheet.hatches_inspected + ov_hi,
        hatches_skipped: base_sheet.hatches_skipped + ov_hs,
        overlay_disjoint,
        origin_shift_suspected: align_out.origin_shift_suspected,
    };

    Ok(CoordReport {
        file: base_file.to_owned(),
        overlay_file: overlay.map(|(_, f)| f.to_owned()),
        floor: opts.premises.floor.clone(),
        base_revision: opts.premises.base_revision.clone(),
        overlay_revision: opts.premises.overlay_revision.clone(),
        unit: base.unit,
        lang,
        scope_notice: lang.pick(SCOPE_NOTICE_EN, SCOPE_NOTICE_KO),
        coverage,
        items,
    })
}

/// Compact coverage summary for MCP/BYOK responses (omits unbounded unclassified layer-name arrays,
/// which are paged via `mode: "layers"`).
#[derive(Debug, Clone, Serialize)]
pub struct CoverageSummary {
    pub roles_confirmed_by_user: bool,
    pub rules_run: Vec<&'static str>,
    pub rules_skipped_missing_premises: Vec<SkippedRule>,
    pub rules_skipped_no_geometry: Vec<SkippedRule>,
    pub checked_roles: Vec<LayerRole>,
    pub checked_entities: usize,
    pub base_mapped_layers: usize,
    pub base_unclassified_layer_count: usize,
    pub base_unclassified_entities: usize,
    pub overlay_mapped_layers: usize,
    pub overlay_unclassified_layer_count: usize,
    pub overlay_unclassified_entities: usize,
    pub hatches_inspected: usize,
    pub hatches_skipped: usize,
    pub overlay_disjoint: bool,
    pub origin_shift_suspected: Option<OriginShiftSuspect>,
}

impl From<&CoverageReport> for CoverageSummary {
    fn from(c: &CoverageReport) -> Self {
        Self {
            roles_confirmed_by_user: c.roles_confirmed_by_user,
            rules_run: c.rules_run.clone(),
            rules_skipped_missing_premises: c.rules_skipped_missing_premises.clone(),
            rules_skipped_no_geometry: c.rules_skipped_no_geometry.clone(),
            checked_roles: c.checked_roles.clone(),
            checked_entities: c.checked_entities,
            base_mapped_layers: c.base_mapped_layers,
            base_unclassified_layer_count: c.base_unclassified_layers.len(),
            base_unclassified_entities: c.base_unclassified_entities,
            overlay_mapped_layers: c.overlay_mapped_layers,
            overlay_unclassified_layer_count: c.overlay_unclassified_layers.len(),
            overlay_unclassified_entities: c.overlay_unclassified_entities,
            hatches_inspected: c.hatches_inspected,
            hatches_skipped: c.hatches_skipped,
            overlay_disjoint: c.overlay_disjoint,
            origin_shift_suspected: c.origin_shift_suspected.clone(),
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct PagedCoordRun {
    pub file: String,
    pub overlay_file: Option<String>,
    pub unit: Unit,
    pub lang: ReportLang,
    pub scope_notice: &'static str,
    pub coverage: CoverageSummary,
    pub total_items: usize,
    pub offset: usize,
    pub next_offset: Option<usize>,
    pub items: Vec<CoordItem>,
}

/// Greedily pack coordination items under `max_bytes` UTF-8 JSON size while ALWAYS preserving the
/// full compact `CoverageSummary` (safe even with 1,200+ unclassified layers).
pub fn page_coord_run(
    report: &CoordReport,
    offset: usize,
    limit: Option<usize>,
    max_bytes: usize,
) -> PagedCoordRun {
    let total_items = report.items.len();
    let start = offset.min(total_items);
    let max_count = limit.unwrap_or(usize::MAX);
    let mut out = PagedCoordRun {
        file: report.file.clone(),
        overlay_file: report.overlay_file.clone(),
        unit: report.unit,
        lang: report.lang,
        scope_notice: report.scope_notice,
        coverage: CoverageSummary::from(&report.coverage),
        total_items,
        offset: start,
        next_offset: None,
        items: Vec::new(),
    };
    let mut used = serde_json::to_vec(&out).map_or(0, |v| v.len());
    for item in report.items[start..].iter().take(max_count) {
        let item_bytes = serde_json::to_vec(item).map_or(0, |v| v.len()) + 2;
        if !out.items.is_empty() && used + item_bytes > max_bytes {
            break;
        }
        used += item_bytes;
        out.items.push(item.clone());
    }
    let end = start + out.items.len();
    if end < total_items {
        out.next_offset = Some(end);
    }
    out
}

#[derive(Debug, Clone, Serialize)]
pub struct PagedCoordLayers {
    pub base_total: usize,
    pub base_offset: usize,
    pub base: Vec<LayerSuggestion>,
    pub overlay_total: usize,
    pub overlay_offset: usize,
    pub overlay: Vec<LayerSuggestion>,
    pub next_offset: Option<usize>,
}

/// Page `base` and `overlay` layer suggestions under `max_bytes` UTF-8 JSON size.
pub fn page_coord_layers(
    base: &[LayerSuggestion],
    overlay: &[LayerSuggestion],
    offset: usize,
    limit: Option<usize>,
    max_bytes: usize,
) -> PagedCoordLayers {
    let base_total = base.len();
    let overlay_total = overlay.len();
    let total = base_total + overlay_total;
    let start = offset.min(total);
    let max_count = limit.unwrap_or(usize::MAX);
    let base_offset = start.min(base_total);
    let overlay_offset = start.saturating_sub(base_total).min(overlay_total);
    let mut out = PagedCoordLayers {
        base_total,
        base_offset,
        base: Vec::new(),
        overlay_total,
        overlay_offset,
        overlay: Vec::new(),
        next_offset: None,
    };
    let mut used = serde_json::to_vec(&out).map_or(0, |v| v.len());
    let mut taken = 0usize;
    for idx in start..total {
        if taken >= max_count {
            break;
        }
        let (is_base, suggestion) = if idx < base_total {
            (true, &base[idx])
        } else {
            (false, &overlay[idx - base_total])
        };
        let bytes = serde_json::to_vec(suggestion).map_or(0, |v| v.len()) + 2;
        if taken > 0 && used + bytes > max_bytes {
            break;
        }
        used += bytes;
        taken += 1;
        if is_base {
            out.base.push(suggestion.clone());
        } else {
            out.overlay.push(suggestion.clone());
        }
    }
    let end = start + taken;
    if end < total {
        out.next_offset = Some(end);
    }
    out
}

//! Optional physical and annotation checks on the indexed drawing.

use acadrust::entities::mtext_format::parse_mtext;
use foldhash::{HashMap, HashSet, HashSetExt};
use smol_str::SmolStr;

use super::{LintFinding, LintRules, Severity, finding};
use crate::model::{CadEntity, DimRecord, Drawing, EntityKind, Unit};
use crate::sheets::{SheetSource, detect_sheets};
use crate::spatial::{Aabb, Point, VisitedLeaf, intersect_aabb};

pub(super) fn collect_text<'a>(
    rules: &LintRules,
    texts: &mut Vec<VisitedLeaf<'a>>,
    leaf: VisitedLeaf<'a>,
) {
    if (rules.check_text_overlap == Some(true) || rules.min_text_height_mm.is_some())
        && let Some(EntityKind::Text { content, .. }) = leaf.entity.kind.logical()
        && !content.trim().is_empty()
    {
        texts.push(leaf);
    }
}

pub(super) fn check_texts(
    rules: &LintRules,
    layout: &SmolStr,
    mm: f64,
    texts: &mut Vec<VisitedLeaf<'_>>,
    seen_in_blocks: &mut HashSet<(u64, u64)>,
    findings: &mut Vec<LintFinding>,
) {
    if let Some(min) = rules.min_text_height_mm {
        for leaf in texts.iter() {
            if let Some(EntityKind::Text {
                height, rotation, ..
            }) = leaf.entity.kind.logical()
            {
                // Transform the text's vertical axis, including non-uniform INSERT scale.
                let (sin, cos) = rotation.sin_cos();
                let m = leaf.xform;
                let h = height * (m.b * cos - m.a * sin).hypot(m.d * cos - m.c * sin) * mm;
                if h < min {
                    findings.push(finding(
                        "text-height",
                        Severity::Warning,
                        layout,
                        leaf,
                        format!("{h:.2} mm < {min} mm"),
                    ));
                }
            }
        }
    }
    if rules.check_text_overlap == Some(true) {
        let mut seen = HashSet::new();
        texts.retain(|leaf| seen.insert(leaf.key.clone()));
        texts.sort_by(|a, b| a.world_bbox.min_x.total_cmp(&b.world_bbox.min_x));
        let area = |b: Aabb| b.width() * b.height();
        for (i, a) in texts.iter().enumerate() {
            for b in &texts[i + 1..] {
                if b.world_bbox.min_x >= a.world_bbox.max_x {
                    break;
                }
                let Some(shared) = intersect_aabb(a.world_bbox, b.world_bbox) else {
                    continue;
                };
                if area(shared) <= 0.2 * area(a.world_bbox).min(area(b.world_bbox)) {
                    continue;
                }
                // Two texts in the same definition collide once, even if another
                // placement reverses their left-to-right order.
                let (x, y) = (a.entity.handle, b.entity.handle);
                if !a.key.instance_path.is_empty()
                    && a.key.instance_path == b.key.instance_path
                    && !seen_in_blocks.insert((x.min(y), x.max(y)))
                {
                    continue;
                }
                findings.push(finding(
                    "text-overlap",
                    Severity::Warning,
                    layout,
                    b,
                    format!("overlaps {x:X}"),
                ));
            }
        }
    }
    texts.clear();
}

pub(super) fn check_entities(
    drawing: &Drawing,
    rules: &LintRules,
    findings: &mut Vec<LintFinding>,
) {
    if rules.check_dim_override == Some(true) {
        let tolerance = rules.dim_override_tolerance_pct.unwrap_or(1.0);
        for dim in &drawing.dimensions {
            let Some((shown, measured)) = dimension_values(drawing, dim) else {
                continue;
            };
            if (shown - measured).abs() > measured.abs() * tolerance / 100.0 {
                findings.push(LintFinding {
                    rule: "dim-override",
                    severity: Severity::Error,
                    layer: dim.layer.clone(),
                    layout: dim.layout.clone(),
                    handle: Some(format!("{:X}", dim.handle)),
                    detail: format!("displayed {shown}, measured {measured}"),
                    bbox: dim.bbox,
                });
            }
        }
    }
    let tags = rules.required_title_tags.as_deref().unwrap_or_default();
    if !tags.is_empty() {
        check_titles(drawing, tags, findings);
    }
    if !rules.clearances.is_empty() {
        check_clearances(drawing, rules, findings);
    }
}

/// Both values in degrees or in the dimension's own space units.
fn dimension_values(drawing: &Drawing, dim: &DimRecord) -> Option<(f64, f64)> {
    let text = parse_mtext(dim.override_text.as_ref()?, true).to_plain_text();
    let text = text.trim();
    if text.is_empty() || text.contains("<>") {
        return None;
    }
    let number = text.trim_end_matches(|c: char| c.is_ascii_alphabetic() || c == '°');
    let suffix = &text[number.len()..];
    let shown = number.trim_end().parse::<f64>().ok()?;
    let measured = dim.stored_measurement;
    if dim.is_angular {
        return matches!(suffix, "" | "°").then_some((shown, measured.to_degrees()));
    }
    let scale = if suffix.is_empty() {
        1.0
    } else {
        let unit = Unit::from_cli_str(suffix)?;
        if dim.layout == "Model" {
            unit.scale_to(drawing.unit)
        } else {
            unit.scale_to(Unit::Millimeters) / drawing.layout_by_name(&dim.layout)?.paper_unit_mm()
        }
    };
    Some((shown * scale, measured))
}

fn check_titles(drawing: &Drawing, tags: &[String], findings: &mut Vec<LintFinding>) {
    // Sheet detection exposes frame bounds. Recover their block names so the
    // same definition on another sheet also gets checked.
    let sheets = detect_sheets(drawing);
    let mut names = HashSet::new();
    for (entity, bbox) in drawing.entities.iter().zip(&drawing.entity_bboxes) {
        if let EntityKind::Insert { block_idx, .. } = entity.kind
            && sheets
                .sheets
                .iter()
                .any(|s| s.source == SheetSource::BlockFrame && s.bbox == *bbox)
        {
            names.insert(&drawing.blocks[block_idx as usize].name);
        }
    }
    let mut attrs: HashMap<_, _> = drawing
        .attrs
        .iter()
        .map(|a| ((&a.layout, a.handle), a))
        .collect();
    let mut check = |layout: &SmolStr,
                     layer: &SmolStr,
                     handle: u64,
                     name: &SmolStr,
                     values: &[(SmolStr, SmolStr)],
                     bbox: Option<Aabb>| {
        let upper = name.to_ascii_uppercase();
        if names.contains(name) || ["TITLE", "FRAME", "표제"].iter().any(|p| upper.contains(p)) {
            for tag in tags {
                if !values
                    .iter()
                    .any(|(k, v)| k.eq_ignore_ascii_case(tag) && !v.trim().is_empty())
                {
                    findings.push(LintFinding {
                        rule: "title-block-missing",
                        severity: Severity::Error,
                        layer: layer.clone(),
                        layout: layout.clone(),
                        handle: Some(format!("{handle:X}")),
                        detail: format!("{name}: {tag}"),
                        bbox,
                    });
                }
            }
        }
    };
    for (layout, _, entity, bbox) in direct_entities(drawing) {
        if let EntityKind::Insert { block_idx, .. } = entity.kind {
            let values = attrs
                .remove(&(layout, entity.handle))
                .map_or(&[][..], |a| a.values.as_slice());
            check(
                layout,
                &entity.style.layer,
                entity.handle,
                &drawing.blocks[block_idx as usize].name,
                values,
                bbox,
            );
        }
    }
    for a in attrs.into_values() {
        check(
            &a.layout,
            &a.layer,
            a.handle,
            &a.block_name,
            &a.values,
            Some(Aabb::from_point(a.pos)),
        );
    }
}

fn direct_entities(
    drawing: &Drawing,
) -> impl Iterator<Item = (&SmolStr, f64, &CadEntity, Option<Aabb>)> {
    static MODEL: SmolStr = SmolStr::new_static("Model");
    let model = (
        &MODEL,
        drawing.unit.scale_to(Unit::Millimeters),
        &drawing.entities,
        &drawing.entity_bboxes,
    );
    let layouts = drawing
        .layouts
        .iter()
        .map(|l| (&l.name, l.paper_unit_mm(), &l.entities, &l.entity_bboxes));
    std::iter::once(model)
        .chain(layouts)
        .flat_map(|(layout, mm, entities, boxes)| {
            entities.iter().enumerate().map(move |(i, e)| {
                (
                    layout,
                    mm,
                    e,
                    boxes.get(i).copied().filter(|b| !b.is_empty()),
                )
            })
        })
}

fn check_clearances(drawing: &Drawing, rules: &LintRules, findings: &mut Vec<LintFinding>) {
    // Allow for rounding in the angle subtraction and rotated width projection.
    let roundoff = 8.0 * f64::EPSILON;
    let swings = (60_f64.to_radians() - roundoff)..=(120_f64.to_radians() + roundoff);
    let door = |name: &str| name.to_ascii_lowercase().contains("door");
    for rule in &rules.clearances {
        let pattern = rule.pattern.to_lowercase();
        let matches = |name: &str| name.to_lowercase().contains(&pattern);
        for (layout, mm, entity, bbox) in direct_entities(drawing) {
            let layer = &entity.style.layer;
            let width = match &entity.kind {
                EntityKind::Insert {
                    block_idx, sx, sy, ..
                } => {
                    let block = &drawing.blocks[*block_idx as usize];
                    let Some(b) = block.local_bbox else { continue };
                    if !matches(&block.name) && !matches(layer) {
                        continue;
                    }
                    let (w, h) = (b.width() * sx.abs(), b.height() * sy.abs());
                    if w == 0.0 || h == 0.0 {
                        continue;
                    }
                    if door(&block.name) || door(layer) {
                        w.max(h) * mm
                    } else {
                        w.min(h) * mm
                    }
                }
                EntityKind::Arc {
                    radius,
                    start_rad,
                    end_rad,
                    ..
                } if matches(layer)
                    && door(layer)
                    && swings.contains(&(end_rad - start_rad))
                    && (200.0..=2500.0).contains(&(radius * mm)) =>
                {
                    radius * mm
                }
                EntityKind::Polyline {
                    verts,
                    closed: true,
                    ..
                } if matches(layer) && !door(layer) => {
                    let Some(width) = rectangle_width(verts) else {
                        continue;
                    };
                    width * mm
                }
                _ => continue,
            };
            if width < rule.min_width_mm * (1.0 - roundoff) {
                findings.push(LintFinding {
                    rule: "clearance-min",
                    severity: Severity::Error,
                    layer: layer.clone(),
                    layout: layout.clone(),
                    handle: Some(format!("{:X}", entity.handle)),
                    detail: format!("{}: {width:.2} mm < {} mm", rule.pattern, rule.min_width_mm),
                    bbox,
                });
            }
        }
    }
}

/// Opposite edges must cancel and the adjacent sides must be perpendicular.
/// Project the short side onto the normal of the long side.
fn rectangle_width(verts: &[(Point, f64)]) -> Option<f64> {
    let verts = match verts {
        [first, _, _, _, last] if first.0 == last.0 => &verts[..4],
        _ => verts,
    };
    let [(a, 0.0), (b, 0.0), (c, 0.0), (d, 0.0)] = *verts else {
        return None;
    };
    let (ux, uy) = (b.x - a.x, b.y - a.y);
    let (vx, vy) = (d.x - a.x, d.y - a.y);
    let (u, v) = (a.dist(b), a.dist(d));
    if u == 0.0
        || v == 0.0
        || (ux * vx + uy * vy).abs() > 1e-8 * u * v
        || (c.x - b.x - vx).hypot(c.y - b.y - vy) > 1e-8 * u.min(v)
    {
        return None;
    }
    Some((ux * vy - uy * vx).abs() / u.max(v))
}

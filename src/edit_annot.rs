//! Explode, array, independent dimensions, hatch, properties, layers, and DWG export (v0.17 Phase 2B).

use acadrust::entities::{
    Arc, AttachmentPoint, BoundaryEdge, BoundaryPath, Dimension, DimensionAligned,
    DimensionAngular3Pt, DimensionBase, DimensionDiameter, DimensionLinear, DimensionRadius,
    EntityCommon, Hatch, HatchPattern, HatchPatternLine, Line, MText, PolylineEdge, Solid,
};
use acadrust::tables::{AppId, BlockRecord, DimStyle, LineType, LineTypeElement};
use acadrust::types::{Color, DxfVersion, Handle, LineWeight, Transform, Vector2, Vector3};
use acadrust::xdata::{ExtendedDataRecord, XDataValue};
use acadrust::{CadDocument, DwgWriter, EntityType};
use anyhow::{Result, anyhow, bail};
use serde::Serialize;

use super::{Grip, Touched, clone_entity_fresh, ensure_layer, entity_mut, resolve_all};
use crate::load::{ocs, xy};
use crate::spatial::Point;

fn at(p: [f64; 2]) -> Vector3 {
    Vector3::new(p[0], p[1], 0.0)
}

fn entity_arc(doc: &CadDocument, handle: Handle) -> Result<std::sync::Arc<EntityType>> {
    doc.get_entity_arc(handle)
        .ok_or_else(|| anyhow!("no entity has handle {handle:X}"))
}

// ── Explode and array ───────────────────────────────────────────────────────

/// Replace each entity by the simpler ones it is made of. One that has nothing to explode into
/// fails the operation and stays as it is.
pub(super) fn apply_explode(
    doc: &mut CadDocument,
    handles: &[String],
    touched: &mut Touched,
) -> Result<()> {
    for handle in resolve_all(doc, handles)? {
        let entity = entity_arc(doc, handle)?;
        let parts = doc.explode_entity(&entity);
        if parts.is_empty() {
            bail!(
                "entity {handle:X} ({}) cannot be exploded: it is a single object, a MINSERT, an xref, or a block that does not allow it",
                entity.as_entity().entity_type()
            );
        }
        // The parts carry handles of their own, which their attributes and SEQENDs refer to.
        for part in parts {
            let part = doc
                .add_entity(part)
                .map_err(|cause| anyhow!("cannot add a part of entity {handle:X}: {cause}"))?;
            touched.created.push(part);
        }
        doc.remove_entity(handle);
        touched.removed.push(handle);
        if let EntityType::Dimension(dimension) = &*entity {
            purge_orphan_dim_block(doc, &dimension.base().block_name);
        }
    }
    Ok(())
}

/// Add a copy of `source` moved by `by`. The copy of a dimension draws a `*D` block of its own.
fn add_copy(
    doc: &mut CadDocument,
    touched: &mut Touched,
    source: Handle,
    by: &Transform,
) -> Result<()> {
    let entity = entity_arc(doc, source)?;
    let copy = clone_entity_fresh(doc, &entity)?;
    entity_mut(doc, copy)?.apply_transform(by);
    if matches!(*entity, EntityType::Dimension(_)) {
        rebuild_dimension_block(doc, copy, true)?;
    }
    touched.created.push(copy);
    Ok(())
}

/// Copy the entities into a grid of `cols` by `rows`, whose cell (0, 0) is the original.
pub(super) fn apply_array_rect(
    doc: &mut CadDocument,
    handles: &[String],
    cols: usize,
    rows: usize,
    col_spacing: f64,
    row_spacing: f64,
    touched: &mut Touched,
) -> Result<()> {
    if cols == 0 || rows == 0 {
        bail!("an array needs at least 1 column and 1 row, not {cols} x {rows}");
    }
    let cells = cols
        .checked_mul(rows)
        .ok_or_else(|| anyhow!("an array of {cols} x {rows} is too large"))?;
    for handle in resolve_all(doc, handles)? {
        for cell in 1..cells {
            let (col, row) = ((cell % cols) as f64, (cell / cols) as f64);
            let by = Vector3::new(col * col_spacing, row * row_spacing, 0.0);
            add_copy(doc, touched, handle, &Transform::from_translation(by))?;
        }
    }
    Ok(())
}

/// Copy the entities around `(cx, cy)` into `count` items, the original being the first. A full
/// turn is shared between all of them; any other angle runs from the first item to the last.
/// Items that do not rotate keep their orientation while their first grip travels the orbit.
#[allow(clippy::too_many_arguments)]
pub(super) fn apply_array_polar(
    doc: &mut CadDocument,
    handles: &[String],
    cx: f64,
    cy: f64,
    count: usize,
    total_angle_deg: f64,
    rotate_items: bool,
    touched: &mut Touched,
) -> Result<()> {
    if count == 0 {
        bail!("a polar array needs a count of at least 1");
    }
    let step = if total_angle_deg.abs() == 360.0 {
        total_angle_deg / count as f64
    } else {
        total_angle_deg / (count.saturating_sub(1).max(1)) as f64
    };
    for handle in resolve_all(doc, handles)? {
        let entity = entity_arc(doc, handle)?;
        let mut grips = super::grips(&entity);
        if grips.is_empty() {
            grips = dimension_grips(&entity);
        }
        let center = entity.as_entity().bounding_box().center();
        let base = grips.first().map_or(xy(center), |g| Point::new(g.x, g.y));
        for item in 1..count {
            let angle = (step * item as f64).to_radians();
            let by = if rotate_items {
                Transform::from_rotation_with_origin(Vector3::UNIT_Z, angle, at([cx, cy]))
            } else {
                let (sin, cos) = angle.sin_cos();
                let (dx, dy) = (base.x - cx, base.y - cy);
                let moved = [cx + dx * cos - dy * sin, cy + dx * sin + dy * cos];
                Transform::from_translation(at([moved[0] - base.x, moved[1] - base.y]))
            };
            add_copy(doc, touched, handle, &by)?;
        }
    }
    Ok(())
}

// ── Dimensions ──────────────────────────────────────────────────────────────

/// A dimension measured along the direction `angle_deg`, its line through `line_pos`. Its text
/// reads the measured value unless `text_override` replaces it, where `<>` stands for the value,
/// at the height of its style unless `text_height` gives one.
#[allow(clippy::too_many_arguments)]
pub(super) fn apply_add_dim_linear(
    doc: &mut CadDocument,
    layer: &str,
    p1: [f64; 2],
    p2: [f64; 2],
    line_pos: [f64; 2],
    angle_deg: f64,
    text_override: Option<&str>,
    text_height: Option<f64>,
    touched: &mut Touched,
) -> Result<()> {
    let linear = DimensionLinear::rotated(at(p1), at(p2), angle_deg.to_radians());
    let mut dim = Dimension::Linear(linear);
    dim.set_definition_point(at(line_pos));
    add_dimension(doc, layer, dim, text_override, text_height, touched)
}

/// A dimension measured from `p1` to `p2`, its line parallel to them through `line_pos`.
#[allow(clippy::too_many_arguments)]
pub(super) fn apply_add_dim_aligned(
    doc: &mut CadDocument,
    layer: &str,
    p1: [f64; 2],
    p2: [f64; 2],
    line_pos: [f64; 2],
    text_override: Option<&str>,
    text_height: Option<f64>,
    touched: &mut Touched,
) -> Result<()> {
    let mut dim = Dimension::Aligned(DimensionAligned::new(at(p1), at(p2)));
    dim.set_definition_point(at(line_pos));
    add_dimension(doc, layer, dim, text_override, text_height, touched)
}

/// A dimension from the `center` of a circle or an arc to `chord_point` on it.
pub(super) fn apply_add_dim_radius(
    doc: &mut CadDocument,
    layer: &str,
    center: [f64; 2],
    chord_point: [f64; 2],
    text_override: Option<&str>,
    text_height: Option<f64>,
    touched: &mut Touched,
) -> Result<()> {
    let dim = Dimension::Radius(DimensionRadius::new(at(center), at(chord_point)));
    add_dimension(doc, layer, dim, text_override, text_height, touched)
}

/// A dimension across a circle from `p1` to the opposite point `p2`.
pub(super) fn apply_add_dim_diameter(
    doc: &mut CadDocument,
    layer: &str,
    p1: [f64; 2],
    p2: [f64; 2],
    text_override: Option<&str>,
    text_height: Option<f64>,
    touched: &mut Touched,
) -> Result<()> {
    let dim = Dimension::Diameter(DimensionDiameter::new(at(p1), at(p2)));
    add_dimension(doc, layer, dim, text_override, text_height, touched)
}

#[allow(dead_code, clippy::too_many_arguments)] // Wave 2 dispatches AddDimAngular.
pub(super) fn add_dim_angular(
    doc: &mut CadDocument,
    layer: &str,
    vertex: [f64; 2],
    p1: [f64; 2],
    p2: [f64; 2],
    arc_point: [f64; 2],
    text_override: Option<&str>,
    text_height: Option<f64>,
    touched: &mut Touched,
) -> Result<()> {
    let mut dim = DimensionAngular3Pt::new(at(vertex), at(p1), at(p2));
    dim.definition_point = at(arc_point);
    angular_sector(&dim)?;
    add_dimension(
        doc,
        layer,
        Dimension::Angular3Pt(dim),
        text_override,
        text_height,
        touched,
    )
}

/// The counterclockwise sector that includes the arc grip, even after a reflection.
fn angular_sector(d: &DimensionAngular3Pt) -> Result<(f64, f64, f64)> {
    use std::f64::consts::TAU;
    let [a, b, p] =
        [d.first_point, d.second_point, d.definition_point].map(|point| point - d.angle_vertex);
    for v in [a, b, p] {
        let length = v.x.hypot(v.y);
        if !length.is_finite() || length == 0.0 {
            bail!("angular dimension needs finite endpoints and an arc point away from the vertex");
        }
    }
    let [first, second, arc] = [a, b, p].map(|v| v.y.atan2(v.x));
    let sweep = (second - first).rem_euclid(TAU);
    if sweep.min(TAU - sweep) <= 1e-6 {
        bail!("angular dimension needs two distinct rays");
    }
    let radius = p.x.hypot(p.y);
    Ok(if (arc - first).rem_euclid(TAU) <= sweep {
        (first, sweep, radius)
    } else {
        (second, TAU - sweep, radius)
    })
}

fn angular_parts(d: &DimensionAngular3Pt, start: f64, radius: f64, height: f64) -> Vec<EntityType> {
    let center = d.angle_vertex;
    let sweep = d.base.actual_measurement;
    let end = start + sweep;
    let unit = |angle: f64| Vector3::new(angle.cos(), angle.sin(), 0.0);
    let at_radius = |p: Vector3| center + (p - center).normalize() * radius;
    let label = d
        .base
        .text_override()
        .map(str::to_owned)
        .unwrap_or_else(|| format!("{:.1}°", sweep.to_degrees()));
    let pos = if d.base.text_user_positioned {
        d.base.text_middle_point
    } else {
        center + unit(start + sweep / 2.0) * radius
    };
    let mut text = MText::with_value(label, pos).with_height(height);
    text.attachment_point = AttachmentPoint::MiddleCenter;
    vec![
        EntityType::Line(Line::from_points(d.first_point, at_radius(d.first_point))),
        EntityType::Line(Line::from_points(d.second_point, at_radius(d.second_point))),
        EntityType::Arc(Arc::from_center_radius_angles(center, radius, start, end)),
        EntityType::MText(Box::new(text)),
    ]
}

/// The factor a dimension style sizes its text by.
fn dim_scale(style: Option<&DimStyle>) -> f64 {
    let scale = style.map_or(1.0, |style| style.dimscale.abs());
    if scale.is_finite() && scale > 0.0 {
        scale
    } else {
        1.0
    }
}

/// The text height a dimension overrides its style with: DIMTXT (140) in its `ACAD` `DSTYLE`
/// extended data, where a CAD program keeps a per-dimension style override.
fn dimtxt_override(base: &DimensionBase) -> Option<f64> {
    let values = &base.common.extended_data.get_record("ACAD")?.values;
    let is_dstyle = |v: &XDataValue| matches!(v, XDataValue::String(s) if s == "DSTYLE");
    let overrides = &values[values.iter().position(is_dstyle)?..];
    overrides.windows(2).find_map(|pair| match pair {
        [XDataValue::Integer16(140), XDataValue::Real(height)] => Some(*height),
        _ => None,
    })
}

fn add_dimension(
    doc: &mut CadDocument,
    layer: &str,
    mut dimension: Dimension,
    text_override: Option<&str>,
    text_height: Option<f64>,
    touched: &mut Touched,
) -> Result<()> {
    let layer = ensure_layer(doc, layer)?;
    let base = dimension.base_mut();
    base.common.layer = layer;
    base.set_text_override(text_override.map(str::to_owned));
    if let Some(current) = doc.dim_styles.get(&doc.header.current_dimstyle_name) {
        base.style_name.clone_from(&current.name);
    }
    if let Some(height) = text_height {
        let scale = dim_scale(doc.dim_styles.get(&base.style_name));
        let mut record = ExtendedDataRecord::new("ACAD");
        record.values = vec![
            XDataValue::String("DSTYLE".to_owned()),
            XDataValue::ControlString("{".to_owned()),
            XDataValue::Integer16(140),
            XDataValue::Real(height / scale),
            XDataValue::ControlString("}".to_owned()),
        ];
        base.common.extended_data.upsert_record(record);
        if !doc.app_ids.contains("ACAD") {
            let mut acad = AppId::acad();
            acad.handle = doc.allocate_handle();
            doc.app_ids.add_or_replace(acad);
        }
    }
    let handle = doc
        .add_entity(EntityType::Dimension(Box::new(dimension)))
        .map_err(|cause| anyhow!("cannot add dimension: {cause}"))?;
    rebuild_dimension_block(doc, handle, false)?;
    touched.created.push(handle);
    Ok(())
}

/// True for the dimensions whose `*D` block [`rebuild_dimension_block`] can redraw, which are the
/// ones that can be moved, copied, and dragged.
pub(super) fn is_supported_dim_transform(entity: &EntityType) -> bool {
    let EntityType::Dimension(dimension) = entity else {
        return false;
    };
    matches!(
        **dimension,
        Dimension::Linear(_)
            | Dimension::Aligned(_)
            | Dimension::Radius(_)
            | Dimension::Diameter(_)
            | Dimension::Angular3Pt(_)
    )
}

fn is_dim_block(name: &str) -> bool {
    (name.get(..2)).is_some_and(|prefix| prefix.eq_ignore_ascii_case("*D"))
}

/// Whether a dimension other than `except` draws the block `name`.
fn dim_block_in_use(doc: &CadDocument, name: &str, except: Handle) -> bool {
    doc.entities().any(|entity| match entity {
        EntityType::Dimension(d) => {
            let base = d.base();
            base.common.handle != except && base.block_name.eq_ignore_ascii_case(name)
        }
        _ => false,
    })
}

/// A filled arrowhead with its tip at `tip`, pointing away from `toward`, styled as `like`.
fn arrowhead(
    tip: Vector3,
    toward: Vector3,
    size: f64,
    normal: Vector3,
    like: &EntityCommon,
) -> EntityType {
    let along = (toward - tip).normalize();
    // The default closed arrow is one third of its length wide.
    let side = normal.normalize().cross(&along).normalize() * (size / 6.0);
    let back = tip + along * size;
    let mut solid = Solid::triangle(tip, back + side, back - side);
    solid.common = EntityCommon {
        handle: Handle::NULL,
        ..like.clone()
    };
    EntityType::Solid(solid)
}

fn refresh_measurement(dimension: &mut Dimension) -> Result<Option<(f64, f64)>> {
    let line_pos = dimension.definition_point();
    dimension.set_definition_point(line_pos);
    // acadrust recomputes a minor angle on transform, losing a reflex sector.
    if let Dimension::Angular3Pt(d) = dimension {
        let (start, sweep, radius) = angular_sector(d)?;
        d.base.actual_measurement = sweep;
        Ok(Some((start, radius)))
    } else {
        dimension.base_mut().actual_measurement = dimension.stored_measurement();
        Ok(None)
    }
}

/// Redraw the anonymous `*D` block that shows the dimension `dim_handle`, from its points, its
/// style, and its text. The block it already draws is refilled when no other dimension shares
/// it; with `force_new_block`, as for a copy, or when it is shared, the dimension gets a new block
/// and the old one is left as it was.
pub(super) fn rebuild_dimension_block(
    doc: &mut CadDocument,
    dim_handle: Handle,
    force_new_block: bool,
) -> Result<()> {
    let entity = doc.get_entity_mut(dim_handle);
    let Some(EntityType::Dimension(dimension)) = entity.filter(|e| is_supported_dim_transform(e))
    else {
        bail!(
            "entity {dim_handle:X} is not a linear, aligned, radius, diameter, or three-point angular dimension: only those can be drawn again after an edit"
        );
    };
    let sector = refresh_measurement(dimension)?;

    // Without a block to echo, exploding the dimension generates its geometry.
    let mut probe = dimension.clone();
    let old_block = std::mem::take(&mut probe.base_mut().block_name);
    let style = doc.dim_styles.get(&probe.base().style_name);
    let arrow_size = style
        .map(|style| (style.dimasz * style.dimscale).abs())
        .filter(|size| size.is_finite() && *size > 0.0)
        .unwrap_or(2.5);
    let text_height = dimtxt_override(probe.base()).map(|height| height * dim_scale(style));
    // The generator draws arrowheads on linear and aligned dimensions only.
    let mut arrows = match &*probe {
        Dimension::Radius(d) => vec![(d.definition_point, d.angle_vertex)],
        Dimension::Diameter(d) => vec![
            (d.definition_point, d.angle_vertex),
            (d.angle_vertex, d.definition_point),
        ],
        _ => Vec::new(),
    };
    let normal = probe.base().normal;
    let mut parts = if let (Dimension::Angular3Pt(d), Some((start, radius))) = (&*probe, sector) {
        for (angle, sign) in [(start, 1.0), (start + d.base.actual_measurement, -1.0)] {
            let (sin, cos) = angle.sin_cos();
            let tip = d.angle_vertex + Vector3::new(cos, sin, 0.0) * radius;
            arrows.push((tip, tip + Vector3::new(-sin, cos, 0.0) * sign));
        }
        angular_parts(
            d,
            start,
            radius,
            style.map_or(2.5, |s| s.dimtxt * dim_scale(style)),
        )
    } else {
        doc.explode_entity(&EntityType::Dimension(probe))
    };
    let mut text_at = None;
    for part in &mut parts {
        if let EntityType::MText(text) = part {
            text.height = text_height.unwrap_or(text.height);
            text_at = Some(text.insertion_point);
        }
    }
    if let Some(like) = parts.first().map(|part| part.common().clone()) {
        let heads = arrows.into_iter();
        parts.extend(heads.map(|(tip, toward)| arrowhead(tip, toward, arrow_size, normal, &like)));
    }

    let own = if force_new_block
        || !is_dim_block(&old_block)
        || dim_block_in_use(doc, &old_block, dim_handle)
    {
        None
    } else {
        let record = doc.block_records.get_mut(&old_block);
        record.map(|r| {
            (
                r.name.clone(),
                r.handle,
                std::mem::take(&mut r.entity_handles),
            )
        })
    };
    let (name, owner) = if let Some((name, owner, stale)) = own {
        for handle in stale {
            doc.remove_entity(handle);
        }
        (name, owner)
    } else {
        let mut n = doc.block_records.len();
        while doc.block_records.contains(&format!("*D{n}")) {
            n += 1;
        }
        let mut record = BlockRecord::new(format!("*D{n}"));
        record.handle = doc.allocate_handle();
        record.block_entity_handle = doc.allocate_handle();
        record.block_end_handle = doc.allocate_handle();
        record.flags.anonymous = true;
        let named = (record.name.clone(), record.handle);
        doc.block_records
            .add(record)
            .map_err(|cause| anyhow!("cannot add block {}: {cause}", named.0))?;
        named
    };
    for mut part in parts {
        part.common_mut().owner_handle = owner;
        doc.add_entity(part)
            .map_err(|cause| anyhow!("cannot draw dimension {dim_handle:X}: {cause}"))?;
    }
    if let Some(EntityType::Dimension(dimension)) = doc.get_entity_mut(dim_handle) {
        let base = dimension.base_mut();
        base.block_name = name;
        if !base.text_user_positioned {
            base.text_middle_point = text_at.unwrap_or(base.text_middle_point);
        }
    }
    Ok(())
}

/// Delete the `*D` block `block_name` and what it holds once no dimension draws it, as after the
/// dimension that did was erased or exploded.
pub(super) fn purge_orphan_dim_block(doc: &mut CadDocument, block_name: &str) {
    if !is_dim_block(block_name) || dim_block_in_use(doc, block_name, Handle::NULL) {
        return;
    }
    let Some(record) = doc.block_records.remove(block_name) else {
        return;
    };
    let markers = [record.block_entity_handle, record.block_end_handle];
    for handle in record.entity_handles.into_iter().chain(markers) {
        doc.remove_entity(handle);
    }
}

/// Grips of a dimension, in the index order [`move_dimension_grip`] reads them by. Linear and
/// aligned: the two measured points, the point the dimension line runs through, and the middle
/// of the text. Radius: the center and the point on the curve. Diameter: its two ends. Empty for
/// any other entity.
pub(super) fn dimension_grips(entity: &EntityType) -> Vec<Grip> {
    let EntityType::Dimension(dimension) = entity else {
        return Vec::new();
    };
    let points = match &**dimension {
        Dimension::Linear(d) => vec![
            ("endpoint", d.first_point),
            ("endpoint", d.second_point),
            ("dimline", d.definition_point),
            ("text", d.base.text_middle_point),
        ],
        Dimension::Aligned(d) => vec![
            ("endpoint", d.first_point),
            ("endpoint", d.second_point),
            ("dimline", d.definition_point),
            ("text", d.base.text_middle_point),
        ],
        Dimension::Angular3Pt(d) => vec![
            ("endpoint", d.first_point),
            ("endpoint", d.second_point),
            ("center", d.angle_vertex),
            ("dimline", d.definition_point),
            ("text", d.base.text_middle_point),
        ],
        Dimension::Radius(d) => vec![("center", d.angle_vertex), ("endpoint", d.definition_point)],
        Dimension::Diameter(d) => {
            vec![
                ("endpoint", d.angle_vertex),
                ("endpoint", d.definition_point),
            ]
        }
        _ => Vec::new(),
    };
    let grip = |(index, (kind, p)): (usize, (&'static str, Vector3))| Grip {
        index,
        kind,
        x: p.x,
        y: p.y,
    };
    points.into_iter().enumerate().map(grip).collect()
}

/// Drag grip `index` of a dimension to `to`; a dragged text stays where it was put. False when
/// the entity has no such grip. The block that shows the dimension is redrawn by
/// [`rebuild_dimension_block`].
pub(super) fn move_dimension_grip(entity: &mut EntityType, index: usize, to: Point) -> bool {
    let EntityType::Dimension(dimension) = entity else {
        return false;
    };
    let point = match (&mut **dimension, index) {
        (Dimension::Linear(d), 0) => &mut d.first_point,
        (Dimension::Linear(d), 1) => &mut d.second_point,
        (Dimension::Linear(d), 2) => &mut d.definition_point,
        (Dimension::Aligned(d), 0) => &mut d.first_point,
        (Dimension::Aligned(d), 1) => &mut d.second_point,
        (Dimension::Aligned(d), 2) => &mut d.definition_point,
        (Dimension::Angular3Pt(d), 0) => &mut d.first_point,
        (Dimension::Angular3Pt(d), 1) => &mut d.second_point,
        (Dimension::Angular3Pt(d), 2) => &mut d.angle_vertex,
        (Dimension::Angular3Pt(d), 3) => &mut d.definition_point,
        (Dimension::Angular3Pt(DimensionAngular3Pt { base, .. }), 4)
        | (Dimension::Linear(DimensionLinear { base, .. }), 3)
        | (Dimension::Aligned(DimensionAligned { base, .. }), 3) => {
            base.text_user_positioned = true;
            &mut base.text_middle_point
        }
        (Dimension::Radius(d), 0) => &mut d.angle_vertex,
        (Dimension::Radius(d), 1) => &mut d.definition_point,
        (Dimension::Diameter(d), 0) => &mut d.angle_vertex,
        (Dimension::Diameter(d), 1) => &mut d.definition_point,
        _ => return false,
    };
    (point.x, point.y) = (to.x, to.y);
    refresh_measurement(dimension).is_ok()
}

/// The size of the built-in hatch patterns and linetypes, which are drawn in inches for a drawing
/// in English units and in millimeters for a metric one (`$MEASUREMENT`), as `acad` and `acadiso`
/// define them.
fn pattern_unit(doc: &CadDocument) -> f64 {
    if doc.header.measurement == 1 {
        25.4
    } else {
        1.0
    }
}

// ── Hatch ───────────────────────────────────────────────────────────────────

/// One line family of a hatch pattern as `acad.pat` lists it, in inches: the angle in degrees, the origin,
/// the step to the next line along and across the line, and the dashes (none: a solid line).
type PatLine = (f64, [f64; 2], [f64; 2], &'static [f64]);

const HATCH_PATTERNS: &[(&str, &[PatLine])] = &[
    ("ANSI31", &[(45.0, [0.0, 0.0], [0.0, 0.125], &[])]),
    (
        "ANSI32",
        &[
            (45.0, [0.0, 0.0], [0.0, 0.375], &[]),
            (45.0, [0.176_776_695, 0.0], [0.0, 0.375], &[]),
        ],
    ),
    (
        "ANSI37",
        &[
            (45.0, [0.0, 0.0], [0.0, 0.125], &[]),
            (135.0, [0.0, 0.0], [0.0, 0.125], &[]),
        ],
    ),
    (
        "CROSS",
        &[
            (0.0, [0.0, 0.0], [0.25, 0.25], &[0.125, -0.375]),
            (90.0, [0.0625, -0.0625], [0.25, 0.25], &[0.125, -0.375]),
        ],
    ),
    (
        "NET",
        &[
            (0.0, [0.0, 0.0], [0.0, 0.125], &[]),
            (90.0, [0.0, 0.0], [0.0, 0.125], &[]),
        ],
    ),
    (
        "DOTS",
        &[(0.0, [0.0, 0.0], [0.03125, 0.0625], &[0.0, -0.0625])],
    ),
];

/// Hatch the closed polygon `boundary`: filled when `solid`, which reads no pattern, scale, or
/// angle, and otherwise with the lines of the built-in pattern `pattern` names in any case.
#[allow(clippy::too_many_arguments)]
pub(super) fn apply_add_hatch(
    doc: &mut CadDocument,
    layer: &str,
    boundary: &[[f64; 2]],
    solid: bool,
    pattern: Option<&str>,
    scale: Option<f64>,
    angle_deg: Option<f64>,
    color: Option<&str>,
    touched: &mut Touched,
) -> Result<()> {
    if boundary.len() < 3 {
        bail!(
            "a hatch boundary needs at least 3 points, not {}",
            boundary.len()
        );
    }
    let mut hatch = if solid {
        Hatch::solid()
    } else {
        let scale = scale.unwrap_or(1.0);
        if scale <= 0.0 || scale.is_nan() {
            bail!("hatch scale must be greater than 0, not {scale}");
        }
        let name = pattern.unwrap_or_default();
        let known = HATCH_PATTERNS
            .iter()
            .find(|(known, _)| known.eq_ignore_ascii_case(name));
        let Some((name, lines)) = known else {
            let names: Vec<_> = HATCH_PATTERNS.iter().map(|(name, _)| *name).collect();
            bail!(
                "unknown hatch pattern {name:?}: the built-in patterns are {}",
                names.join(", ")
            );
        };
        let unit = pattern_unit(doc);
        let mut pattern = HatchPattern::new(*name);
        pattern.lines = (lines.iter())
            .map(|&(angle_deg, origin, [along, across], dashes)| {
                let angle = angle_deg.to_radians();
                let (sin, cos) = angle.sin_cos();
                let step = Vector2::new(along * cos - across * sin, along * sin + across * cos);
                HatchPatternLine {
                    angle,
                    base_point: Vector2::new(origin[0], origin[1]) * unit,
                    offset: step * unit,
                    dash_lengths: dashes.iter().map(|dash| dash * unit).collect(),
                }
            })
            .collect();
        let mut hatch = Hatch::with_pattern(pattern);
        hatch.set_pattern_scale(scale);
        hatch.set_pattern_angle(angle_deg.unwrap_or(0.0).to_radians());
        hatch
    };
    let vertices = boundary.iter().map(|&[x, y]| Vector2::new(x, y)).collect();
    let mut path = BoundaryPath::external();
    path.add_edge(BoundaryEdge::Polyline(PolylineEdge::new(vertices, true)));
    hatch.add_path(path);
    if let Some(color) = color {
        hatch.common.color = parse_color(color)?;
    }
    hatch.common.layer = ensure_layer(doc, layer)?;
    let handle = doc
        .add_entity(EntityType::Hatch(Box::new(hatch)))
        .map_err(|cause| anyhow!("cannot add hatch: {cause}"))?;
    touched.created.push(handle);
    Ok(())
}

// ── Properties and layers ───────────────────────────────────────────────────

fn parse_color(text: &str) -> Result<Color> {
    let rgb = |hex: &str| {
        let is_hex = hex.len() == 6 && hex.bytes().all(|b| b.is_ascii_hexdigit());
        let value = is_hex.then(|| i32::from_str_radix(hex, 16).ok()).flatten();
        value.map(Color::from_true_color_value)
    };
    let color = match text {
        "by_layer" => Some(Color::ByLayer),
        "by_block" => Some(Color::ByBlock),
        _ => match text.strip_prefix("aci:") {
            Some(index) => index.parse().ok().filter(|i| *i > 0).map(Color::Index),
            None => text.strip_prefix('#').and_then(rgb),
        },
    };
    color.ok_or_else(|| {
        anyhow!("invalid color {text:?}: expected by_layer, by_block, aci:<1..255>, or #RRGGBB")
    })
}

fn color_text(color: Color) -> String {
    match color {
        Color::ByLayer | Color::None => "by_layer".to_owned(),
        Color::ByBlock => "by_block".to_owned(),
        Color::Index(index) => format!("aci:{index}"),
        Color::Rgb { r, g, b } => format!("#{r:02X}{g:02X}{b:02X}"),
    }
}

fn parse_lineweight(text: &str) -> Result<LineWeight> {
    let weight = match text {
        "by_layer" => Some(LineWeight::ByLayer),
        "by_block" => Some(LineWeight::ByBlock),
        "default" => Some(LineWeight::Default),
        _ => {
            let hundredths = text.parse::<f64>().ok().map(|mm| (mm * 100.0).round());
            let weight = hundredths.map(|v| LineWeight::Value(v as i16));
            // Only the widths a drawing can store have an index of their own.
            weight.filter(|w| {
                format!("{:.2}", f64::from(w.value()) / 100.0) == text && w.to_dwg_index() < 24
            })
        }
    };
    weight.ok_or_else(|| {
        anyhow!(
            "invalid lineweight {text:?}: expected by_layer, by_block, default, or a standard width in mm from \"0.00\" to \"2.11\""
        )
    })
}

pub(super) fn lineweight_text(weight: LineWeight) -> String {
    match weight {
        LineWeight::ByLayer => "by_layer".to_owned(),
        LineWeight::ByBlock => "by_block".to_owned(),
        LineWeight::Default => "default".to_owned(),
        LineWeight::Value(v) => format!("{:.2}", f64::from(v) / 100.0),
    }
}

/// Linetypes registered on first use, with the dash lengths of `acad.lin` in inches.
const LINETYPES: &[(&str, &str, &[f64])] = &[
    ("CONTINUOUS", "Solid line", &[]),
    (
        "DASHED",
        "Dashed __ __ __ __ __ __ __ __ __ __ __ __ __ _",
        &[0.5, -0.25],
    ),
    (
        "CENTER",
        "Center ____ _ ____ _ ____ _ ____ _ ____ _ ____",
        &[1.25, -0.25, 0.25, -0.25],
    ),
    (
        "HIDDEN",
        "Hidden __ __ __ __ __ __ __ __ __ __ __ __ __ __",
        &[0.25, -0.125],
    ),
    (
        "DOT",
        "Dot . . . . . . . . . . . . . . . . . . . . . . . .",
        &[0.0, -0.25],
    ),
];

/// The name the linetype table spells `name` by, and its handle. A linetype the drawing has is
/// used as it is; a preset it lacks is registered.
fn ensure_linetype(doc: &mut CadDocument, name: &str) -> Result<(String, Option<Handle>)> {
    let name = match name {
        "by_layer" => "ByLayer",
        "by_block" => "ByBlock",
        name => name,
    };
    if let Some(existing) = doc.line_types.get(name) {
        let handle = Some(existing.handle).filter(|handle| !handle.is_null());
        return Ok((existing.name.clone(), handle));
    }
    if matches!(name, "ByLayer" | "ByBlock") {
        return Ok((name.to_owned(), None));
    }
    let preset = LINETYPES
        .iter()
        .find(|(preset, ..)| preset.eq_ignore_ascii_case(name));
    let Some(&(preset, description, lengths)) = preset else {
        bail!(
            "no linetype is named {name:?}: use one the drawing has, or CONTINUOUS, DASHED, CENTER, HIDDEN, or DOT"
        );
    };
    let unit = pattern_unit(doc);
    let mut entry = LineType::new(preset);
    entry.handle = doc.allocate_handle();
    entry.description = description.to_owned();
    entry.elements = (lengths.iter())
        .map(|&length| LineTypeElement {
            length: length * unit,
            complex: None,
        })
        .collect();
    entry.pattern_length = lengths.iter().map(|length| length.abs() * unit).sum();
    let handle = entry.handle;
    doc.line_types
        .add(entry)
        .map_err(|cause| anyhow!("cannot add linetype {preset}: {cause}"))?;
    Ok((preset.to_owned(), Some(handle)))
}

/// Set the properties that are given on each entity and leave the others as they are.
pub(super) fn apply_set_properties(
    doc: &mut CadDocument,
    handles: &[String],
    layer: Option<&str>,
    color: Option<&str>,
    lineweight: Option<&str>,
    linetype: Option<&str>,
    touched: &mut Touched,
) -> Result<()> {
    let color = color.map(parse_color).transpose()?;
    let lineweight = lineweight.map(parse_lineweight).transpose()?;
    let linetype = linetype
        .map(|name| ensure_linetype(doc, name))
        .transpose()?;
    let layer = layer.map(|name| ensure_layer(doc, name)).transpose()?;
    let layer = layer.map(|name| {
        let handle = doc.layers.get(&name).map(|layer| layer.handle);
        (name, handle.filter(|handle| !handle.is_null()))
    });
    for handle in resolve_all(doc, handles)? {
        let common = entity_mut(doc, handle)?.common_mut();
        if let Some((name, layer_handle)) = &layer {
            common.layer.clone_from(name);
            common.layer_handle = *layer_handle;
        }
        if let Some(color) = color {
            common.color = color;
            // A color-book name would outlive the color it named.
            common.color_name = None;
            common.color_book_handle = None;
        }
        common.line_weight = lineweight.unwrap_or(common.line_weight);
        if let Some((name, linetype_handle)) = &linetype {
            common.linetype.clone_from(name);
            common.linetype_handle = *linetype_handle;
        }
        touched.modified.push(handle);
    }
    Ok(())
}

/// Create the layer `name`, or find it in any case, and set the properties that are given.
pub(super) fn apply_upsert_layer(
    doc: &mut CadDocument,
    name: &str,
    color: Option<&str>,
    lineweight: Option<&str>,
    linetype: Option<&str>,
    on: Option<bool>,
    frozen: Option<bool>,
) -> Result<()> {
    let color = color.map(parse_color).transpose()?;
    let lineweight = lineweight.map(parse_lineweight).transpose()?;
    let linetype = linetype
        .map(|name| ensure_linetype(doc, name))
        .transpose()?;
    let name = ensure_layer(doc, name)?;
    let layer = doc
        .layers
        .get_mut(&name)
        .ok_or_else(|| anyhow!("no layer is named {name:?}"))?;
    if let Some(color) = color {
        layer.color = color;
        layer.color_name = None;
        layer.book_name = None;
    }
    layer.line_weight = lineweight.unwrap_or(layer.line_weight);
    if let Some((linetype, _)) = linetype {
        layer.line_type = linetype;
    }
    layer.flags.off = on.map_or(layer.flags.off, |on| !on);
    layer.flags.frozen = frozen.unwrap_or(layer.flags.frozen);
    Ok(())
}

/// Delete the layer `name`, found in any case. Layer 0, the current layer, and a layer that an
/// entity or an attribute anywhere in the drawing is on are kept, and the deletion fails.
pub(super) fn apply_delete_layer(doc: &mut CadDocument, name: &str) -> Result<()> {
    let layer = doc
        .layers
        .get(name)
        .ok_or_else(|| anyhow!("no layer is named {name:?}"))?;
    let (name, handle) = (layer.name.clone(), layer.handle);
    if name == "0" {
        bail!("layer 0 cannot be deleted");
    }
    let current = &doc.header;
    if name.eq_ignore_ascii_case(&current.current_layer_name)
        || (!handle.is_null() && handle == current.current_layer_handle)
    {
        bail!("layer {name} is the current layer and cannot be deleted");
    }
    let on_layer = |common: &EntityCommon| common.layer.eq_ignore_ascii_case(&name);
    // A block definition outlives the layer of its BLOCK and ENDBLK markers.
    let is_marker = |e: &EntityType| matches!(e, EntityType::Block(_) | EntityType::BlockEnd(_));
    let held: usize = (doc.entities())
        .filter(|entity| !is_marker(entity))
        .map(|entity| {
            let attributes = match entity {
                EntityType::Insert(i) => {
                    i.attributes.iter().filter(|a| on_layer(&a.common)).count()
                }
                _ => 0,
            };
            usize::from(on_layer(entity.common())) + attributes
        })
        .sum();
    if held > 0 {
        bail!("layer {name} still holds {held} entities: move or erase them before deleting it");
    }
    // Only what names the layer is rewritten, so the rest stays shared with the undo history.
    let naming: Vec<Handle> = (doc.entities())
        .filter(|entity| match entity {
            EntityType::Viewport(viewport) => viewport.frozen_layers.contains(&handle),
            marker => is_marker(marker) && on_layer(marker.common()),
        })
        .map(|entity| entity.common().handle)
        .collect();
    let layer0 = doc.layers.get("0").map(|layer| layer.handle);
    for entity in naming {
        match doc.get_entity_mut(entity) {
            Some(EntityType::Viewport(viewport)) => viewport.frozen_layers.retain(|h| *h != handle),
            Some(marker) => {
                let common = marker.common_mut();
                common.layer = "0".to_owned();
                common.layer_handle = layer0;
            }
            None => {}
        }
    }
    doc.layers.remove(&name);
    Ok(())
}

/// The geometry of an entity that a properties panel edits, in world coordinates and degrees.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum EntityGeom {
    Line {
        x1: f64,
        y1: f64,
        x2: f64,
        y2: f64,
    },
    Circle {
        cx: f64,
        cy: f64,
        r: f64,
    },
    Arc {
        cx: f64,
        cy: f64,
        r: f64,
        start_deg: f64,
        end_deg: f64,
    },
    Text {
        x: f64,
        y: f64,
        height: f64,
        rotation_deg: f64,
        text: String,
    },
    MText {
        x: f64,
        y: f64,
        height: f64,
        rotation_deg: f64,
        text: String,
    },
}

/// The properties of an entity as [`apply_set_properties`] takes them: `color` is `by_layer`,
/// `by_block`, `aci:<n>`, or `#RRGGBB`; `lineweight` is `by_layer`, `by_block`, `default`, or mm.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct EntityProps {
    pub layer: String,
    pub color: String,
    pub lineweight: String,
    pub linetype: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub geom: Option<EntityGeom>,
}

/// Properties of the Model Space entity `handle_hex` names, which is the INSERT of an ATTRIB.
pub(super) fn entity_props(doc: &CadDocument, handle_hex: &str) -> Result<EntityProps> {
    let handle = resolve_all(doc, &[handle_hex])?[0];
    let entity = entity_arc(doc, handle)?;
    let geom = match &*entity {
        EntityType::Line(l) => Some(EntityGeom::Line {
            x1: l.start.x,
            y1: l.start.y,
            x2: l.end.x,
            y2: l.end.y,
        }),
        EntityType::Circle(c) => {
            let center = ocs(c.normal, c.center.z).apply(xy(c.center));
            Some(EntityGeom::Circle {
                cx: center.x,
                cy: center.y,
                r: c.radius,
            })
        }
        EntityType::Arc(a) => {
            let center = ocs(a.normal, a.center.z).apply(xy(a.center));
            Some(EntityGeom::Arc {
                cx: center.x,
                cy: center.y,
                r: a.radius,
                start_deg: a.start_angle.to_degrees(),
                end_deg: a.end_angle.to_degrees(),
            })
        }
        EntityType::Text(t) => {
            let p = ocs(t.normal, t.insertion_point.z).apply(xy(t.insertion_point));
            Some(EntityGeom::Text {
                x: p.x,
                y: p.y,
                height: t.height,
                rotation_deg: t.rotation.to_degrees(),
                text: t.value.clone(),
            })
        }
        // MTEXT is placed in world coordinates.
        EntityType::MText(t) => Some(EntityGeom::MText {
            x: t.insertion_point.x,
            y: t.insertion_point.y,
            height: t.height,
            rotation_deg: t.rotation.to_degrees(),
            text: t.value.clone(),
        }),
        _ => None,
    };
    let common = entity.common();
    let linetype = match common.linetype.as_str() {
        "" => "ByLayer",
        name => name,
    };
    Ok(EntityProps {
        layer: common.layer.clone(),
        color: color_text(common.color),
        lineweight: lineweight_text(common.line_weight),
        linetype: linetype.to_owned(),
        geom,
    })
}

// ── DWG export ──────────────────────────────────────────────────────────────

/// The document as a DWG file of its own version, with the number of table records the writer
/// reports that other readers may refuse. A drawing older than R2000, which the writer has no
/// layout for, is written as R2013.
pub(super) fn export_dwg_bytes(doc: &CadDocument) -> Result<(Vec<u8>, usize)> {
    let upgraded;
    let export_doc = if doc.version >= DxfVersion::AC1015 {
        doc
    } else {
        let mut clone = doc.clone();
        if clone.has_version_locked_data(DxfVersion::AC1027) {
            bail!(
                "cannot write DWG: the drawing is {:?} and holds data only that version can store",
                doc.version
            );
        }
        clone.version = DxfVersion::AC1027;
        upgraded = clone;
        &upgraded
    };
    let diagnostics = DwgWriter::write_diagnostics(export_doc).len();
    let bytes = DwgWriter::write_to_vec(export_doc)
        .map_err(|cause| anyhow!("cannot write DWG: {cause}"))?;
    Ok((bytes, diagnostics))
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use acadrust::entities::{Circle, DimensionAngular2Ln, DimensionOrdinate, Text, Viewport};
    use acadrust::{DwgReader, DxfWriter};
    use serde_json::json;

    use super::*;
    use crate::load::read_document_bytes;

    /// A block ROOM holding an INSERT of TAG with one attribute beside a polyline, placed once
    /// next to a line and a closed polyline with one bulged side. The TAG block is marked on
    /// the layer MARK and its line is on the layer INBLOCK.
    const NESTED: &str = "0 SECTION\n2 BLOCKS
        0 BLOCK\n8 MARK\n2 TAG\n70 2\n10 0\n20 0
        0 LINE\n5 A1\n8 INBLOCK\n10 0\n20 0\n11 4\n21 0
        0 ENDBLK\n8 MARK
        0 BLOCK\n8 0\n2 ROOM\n70 0\n10 0\n20 0
        0 INSERT\n5 A2\n8 0\n66 1\n2 TAG\n10 1\n20 1
        0 ATTRIB\n5 A3\n8 ATTR\n10 2\n20 2\n40 1\n1 D-01\n2 NO\n70 0
        0 SEQEND\n5 A4\n8 0
        0 LWPOLYLINE\n5 A5\n8 0\n90 2\n70 0\n10 0\n20 0\n10 5\n20 0
        0 ENDBLK\n8 0
        0 ENDSEC
        0 SECTION\n2 ENTITIES
        0 INSERT\n5 B1\n8 0\n2 ROOM\n10 10\n20 10
        0 LINE\n5 B5\n8 0\n10 0\n20 0\n11 100\n21 0
        0 LWPOLYLINE\n5 B7\n8 0\n90 3\n70 1\n10 0\n20 50\n42 1\n10 10\n20 50\n10 10\n20 60
        0 ENDSEC\n0 EOF";

    fn nested() -> CadDocument {
        let lines = NESTED.lines().map(str::trim).filter(|l| !l.is_empty());
        let pairs = lines.map(|l| l.split_once(' ').unwrap());
        let text: String = pairs
            .map(|(code, value)| format!("{code}\r\n{value}\r\n"))
            .collect();
        read_document_bytes("nested.dxf", text.as_bytes()).unwrap()
    }

    fn handle(hex: &str) -> Handle {
        Handle::new(u64::from_str_radix(hex, 16).unwrap())
    }

    fn hex(handles: &[Handle]) -> Vec<String> {
        handles.iter().map(|h| format!("{h:X}")).collect()
    }

    fn add_line(doc: &mut CadDocument, from: [f64; 2], to: [f64; 2]) -> Handle {
        let line = Line::from_points(at(from), at(to));
        doc.add_entity(EntityType::Line(line)).unwrap()
    }

    fn round(v: f64) -> f64 {
        (v * 1e6).round() / 1e6 + 0.0
    }

    /// The grips of an entity, which are the points that define it.
    fn points(doc: &CadDocument, handle: Handle) -> Vec<(f64, f64)> {
        let entity = doc.get_entity(handle).unwrap();
        let mut grips = super::super::grips(entity);
        grips.extend(dimension_grips(entity));
        grips.iter().map(|g| (round(g.x), round(g.y))).collect()
    }

    fn dim(doc: &CadDocument, handle: Handle) -> &Dimension {
        match doc.get_entity(handle) {
            Some(EntityType::Dimension(dimension)) => dimension,
            other => panic!("a dimension, not {other:?}"),
        }
    }

    /// What the `*D` block of a dimension holds.
    fn drawn(doc: &CadDocument, handle: Handle) -> Vec<&EntityType> {
        let record = doc.block_records.get(&dim(doc, handle).base().block_name);
        let members = record.unwrap().entity_handles.iter();
        members.map(|h| doc.get_entity(*h).unwrap()).collect()
    }

    fn drawn_text(doc: &CadDocument, handle: Handle) -> &MText {
        let text = drawn(doc, handle).into_iter().find_map(|part| match part {
            EntityType::MText(text) => Some(&**text),
            _ => None,
        });
        text.unwrap()
    }

    fn arrowheads(doc: &CadDocument, handle: Handle) -> Vec<(f64, f64)> {
        let solids = drawn(doc, handle)
            .into_iter()
            .filter_map(|part| match part {
                EntityType::Solid(solid) => Some((solid.first_corner.x, solid.first_corner.y)),
                _ => None,
            });
        solids.collect()
    }

    fn four_dimensions(doc: &mut CadDocument) -> [Handle; 4] {
        let mut t = Touched::default();
        let (o, to) = ([0.0, 0.0], [10.0, 5.0]);
        apply_add_dim_linear(doc, "DIM", o, to, [5.0, 8.0], 0.0, None, None, &mut t).unwrap();
        let (to, noted) = ([3.0, 4.0], Some("W <>"));
        apply_add_dim_aligned(doc, "DIM", o, to, [-4.0, 3.0], noted, Some(7.0), &mut t).unwrap();
        apply_add_dim_radius(doc, "DIM", o, [0.0, 5.0], None, None, &mut t).unwrap();
        apply_add_dim_diameter(doc, "DIM", [-5.0, 0.0], [5.0, 0.0], None, None, &mut t).unwrap();
        t.created.try_into().unwrap()
    }

    #[test]
    fn explode_keeps_nested_attributes_and_leaves_a_line_alone() {
        let mut doc = nested();
        let mut t = Touched::default();
        apply_explode(&mut doc, &["B1".to_owned()], &mut t).unwrap();
        assert_eq!(hex(&t.removed), ["B1"]);
        assert!(doc.get_entity(handle("B1")).is_none());
        let [tag, side] = t.created[..] else {
            panic!("an INSERT and a polyline, not {:?}", t.created);
        };
        // The nested INSERT is placed where the exploded one drew it, under handles of its own
        // that its attribute and its SEQEND follow.
        let Some(EntityType::Insert(insert)) = doc.get_entity(tag) else {
            panic!("an INSERT, not {:?}", doc.get_entity(tag));
        };
        assert_eq!((insert.insert_point.x, insert.insert_point.y), (11.0, 11.0));
        let [attribute] = &insert.attributes[..] else {
            panic!("one attribute, not {:?}", insert.attributes);
        };
        assert_eq!(
            (attribute.tag.as_str(), attribute.value.as_str()),
            ("NO", "D-01")
        );
        assert_eq!(attribute.common.owner_handle, tag);
        let fresh = [attribute.common.handle, insert.seqend_handle.unwrap()];
        for old in ["A2", "A3", "A4", "B1"] {
            assert!(!fresh.contains(&handle(old)) && tag != handle(old), "{old}");
        }
        assert_eq!(points(&doc, side), [(10.0, 10.0), (15.0, 10.0)]);
        let model_space = doc.block_records.get("*Model_Space").unwrap();
        for part in [tag, side] {
            assert!(model_space.entity_handles.contains(&part));
            assert_eq!(
                doc.get_entity(part).unwrap().common().owner_handle,
                model_space.handle
            );
        }
        // The block definition is as it was.
        assert_eq!(
            doc.block_records.get("ROOM").unwrap().entity_handles.len(),
            2
        );

        let mut t = Touched::default();
        apply_explode(&mut doc, &["B7".to_owned()], &mut t).unwrap();
        let kinds = t.created.iter().map(|h| doc.get_entity(*h).unwrap());
        let kinds: Vec<_> = kinds.map(|e| e.as_entity().entity_type()).collect();
        assert_eq!(kinds, ["ARC", "LINE", "LINE"]);
        assert!(doc.get_entity(handle("B7")).is_none());

        let mut t = Touched::default();
        let err = apply_explode(&mut doc, &["B5".to_owned()], &mut t).unwrap_err();
        assert!(
            err.to_string()
                .starts_with("entity B5 (LINE) cannot be exploded"),
            "{err}"
        );
        assert_eq!(points(&doc, handle("B5"))[..2], [(0.0, 0.0), (100.0, 0.0)]);
        assert!(t.created.is_empty() && t.removed.is_empty());
    }

    #[test]
    fn arrays_fill_a_grid_and_an_orbit() {
        let mut doc = CadDocument::new();
        let line = add_line(&mut doc, [10.0, 0.0], [11.0, 0.0]);
        let one = [format!("{line:X}")];
        let starts = |doc: &CadDocument, copies: &[Handle]| -> Vec<[(f64, f64); 2]> {
            let ends = copies.iter().map(|h| points(doc, *h));
            ends.map(|p| [p[0], p[1]]).collect()
        };

        let mut t = Touched::default();
        apply_array_rect(&mut doc, &one, 3, 2, 10.0, 5.0, &mut t).unwrap();
        let grid = [
            [(20.0, 0.0), (21.0, 0.0)],
            [(30.0, 0.0), (31.0, 0.0)],
            [(10.0, 5.0), (11.0, 5.0)],
            [(20.0, 5.0), (21.0, 5.0)],
            [(30.0, 5.0), (31.0, 5.0)],
        ];
        assert_eq!(starts(&doc, &t.created), grid);
        assert_eq!(points(&doc, line)[..2], [(10.0, 0.0), (11.0, 0.0)]);
        // A count of zero and one too large to hold are refused, with nothing copied.
        let refusals = [
            (
                0,
                3,
                "an array needs at least 1 column and 1 row, not 0 x 3",
            ),
            (
                3,
                0,
                "an array needs at least 1 column and 1 row, not 3 x 0",
            ),
            (
                usize::MAX,
                2,
                "an array of 18446744073709551615 x 2 is too large",
            ),
        ];
        for (cols, rows, refusal) in refusals {
            let mut t = Touched::default();
            let err = apply_array_rect(&mut doc, &one, cols, rows, 1.0, 1.0, &mut t).unwrap_err();
            assert_eq!(err.to_string(), refusal);
            assert!(t.created.is_empty());
        }

        // A full turn is shared between the items; they turn with it.
        let mut t = Touched::default();
        apply_array_polar(&mut doc, &one, 0.0, 0.0, 4, 360.0, true, &mut t).unwrap();
        let turned = [
            [(0.0, 10.0), (0.0, 11.0)],
            [(-10.0, 0.0), (-11.0, 0.0)],
            [(0.0, -10.0), (0.0, -11.0)],
        ];
        assert_eq!(starts(&doc, &t.created), turned);
        let mut t = Touched::default();
        apply_array_polar(&mut doc, &one, 0.0, 0.0, 2, -360.0, true, &mut t).unwrap();
        assert_eq!(starts(&doc, &t.created), [[(-10.0, 0.0), (-11.0, 0.0)]]);

        // Any other angle ends on the last item; items that do not rotate stay level.
        let mut t = Touched::default();
        apply_array_polar(&mut doc, &one, 0.0, 0.0, 3, 90.0, false, &mut t).unwrap();
        let level = [
            [(7.071068, 7.071068), (8.071068, 7.071068)],
            [(0.0, 10.0), (1.0, 10.0)],
        ];
        assert_eq!(starts(&doc, &t.created), level);
        let mut t = Touched::default();
        apply_array_polar(&mut doc, &one, 0.0, 0.0, 3, 90.0, true, &mut t).unwrap();
        assert_eq!(starts(&doc, &t.created)[1], [(0.0, 10.0), (0.0, 11.0)]);

        let mut t = Touched::default();
        apply_array_polar(&mut doc, &one, 0.0, 0.0, 1, 90.0, true, &mut t).unwrap();
        assert!(t.created.is_empty());
        let err = apply_array_polar(&mut doc, &one, 0.0, 0.0, 0, 90.0, true, &mut t).unwrap_err();
        assert_eq!(err.to_string(), "a polar array needs a count of at least 1");
    }

    #[test]
    fn an_arrayed_dimension_draws_a_block_of_its_own() {
        let mut doc = CadDocument::new();
        let [linear, ..] = four_dimensions(&mut doc);
        let before: Vec<Handle> = drawn(&doc, linear)
            .iter()
            .map(|e| e.common().handle)
            .collect();
        let mut t = Touched::default();
        apply_array_rect(&mut doc, &[format!("{linear:X}")], 2, 1, 100.0, 0.0, &mut t).unwrap();
        let [copy] = t.created[..] else {
            panic!("one copy, not {:?}", t.created);
        };
        assert_ne!(
            dim(&doc, copy).base().block_name,
            dim(&doc, linear).base().block_name
        );
        let after: Vec<Handle> = drawn(&doc, linear)
            .iter()
            .map(|e| e.common().handle)
            .collect();
        assert_eq!(after, before);
        assert_eq!(drawn(&doc, copy).len(), before.len());
        let text = drawn_text(&doc, copy).insertion_point;
        assert_eq!((text.x, text.y), (105.0, 8.0));
        assert_eq!(points(&doc, copy)[..2], [(100.0, 0.0), (110.0, 5.0)]);
    }

    #[test]
    fn dimensions_draw_their_block_and_redraw_it_after_a_grip_edit() {
        let mut doc = CadDocument::new();
        let all = four_dimensions(&mut doc);
        let [linear, aligned, radius, diameter] = all;
        let measured = all.map(|h| round(dim(&doc, h).base().actual_measurement));
        assert_eq!(measured, [10.0, 5.0, 5.0, 10.0]);
        let mut names = Vec::new();
        for h in all {
            let base = dim(&doc, h).base();
            assert_eq!(base.common.layer, "DIM");
            let record = doc.block_records.get(&base.block_name).unwrap();
            assert!(
                record.name.starts_with("*D") && record.flags.anonymous,
                "{record:?}"
            );
            let own = [
                record.handle,
                record.block_entity_handle,
                record.block_end_handle,
            ];
            assert!(own.iter().all(|h| h.is_valid()) && own[0] != own[1] && own[1] != own[2]);
            let parts = drawn(&doc, h);
            assert!(!parts.is_empty());
            for part in parts {
                assert_eq!(part.common().owner_handle, record.handle);
                assert_eq!(part.common().layer, "DIM");
            }
            assert!(is_supported_dim_transform(doc.get_entity(h).unwrap()));
            names.push(record.name.clone());
        }
        names.dedup();
        assert_eq!(names.len(), 4);

        // The text reads the measured value, or the override around it at the height asked for.
        assert!(
            drawn_text(&doc, linear).value.ends_with("10.00"),
            "{:?}",
            drawn_text(&doc, linear)
        );
        let noted = drawn_text(&doc, aligned);
        assert!(noted.value.ends_with("W 5.00"), "{noted:?}");
        assert_eq!(noted.height, 7.0);
        assert_ne!(drawn_text(&doc, linear).height, 7.0);
        // Every dimension line ends in arrowheads, on a radius at the curve only.
        assert_eq!(arrowheads(&doc, linear), [(0.0, 8.0), (10.0, 8.0)]);
        assert_eq!(arrowheads(&doc, radius), [(0.0, 5.0)]);
        assert_eq!(arrowheads(&doc, diameter), [(5.0, 0.0), (-5.0, 0.0)]);

        let linear_grips = [(0.0, 0.0), (10.0, 5.0), (5.0, 8.0), (5.0, 8.0)];
        assert_eq!(points(&doc, linear), linear_grips);
        assert_eq!(
            points(&doc, aligned),
            [(0.0, 0.0), (3.0, 4.0), (-4.0, 3.0), (-2.5, 5.0)]
        );
        assert_eq!(points(&doc, radius), [(0.0, 0.0), (0.0, 5.0)]);
        assert_eq!(points(&doc, diameter), [(-5.0, 0.0), (5.0, 0.0)]);
        let kinds = dimension_grips(doc.get_entity(linear).unwrap());
        let kinds: Vec<_> = kinds.iter().map(|g| (g.index, g.kind)).collect();
        assert_eq!(
            kinds,
            [
                (0, "endpoint"),
                (1, "endpoint"),
                (2, "dimline"),
                (3, "text")
            ]
        );

        // A dragged point changes the measurement; the same block is drawn again.
        let block = dim(&doc, linear).base().block_name.clone();
        let stale: Vec<Handle> = drawn(&doc, linear)
            .iter()
            .map(|e| e.common().handle)
            .collect();
        let drag = |doc: &mut CadDocument, h: Handle, index: usize, to: (f64, f64)| {
            let moved =
                move_dimension_grip(entity_mut(doc, h).unwrap(), index, Point::new(to.0, to.1));
            rebuild_dimension_block(doc, h, false).unwrap();
            moved
        };
        assert!(drag(&mut doc, linear, 1, (20.0, 5.0)));
        assert_eq!(dim(&doc, linear).base().actual_measurement, 20.0);
        assert_eq!(dim(&doc, linear).base().block_name, block);
        assert!(stale.iter().all(|h| doc.get_entity(*h).is_none()));
        assert!(drawn_text(&doc, linear).value.ends_with("20.00"));
        assert_eq!(points(&doc, linear)[3], (10.0, 8.0));
        assert!(!dim(&doc, linear).base().text_user_positioned);
        // A dragged text stays where it was put, also when the dimension line moves.
        assert!(drag(&mut doc, linear, 3, (3.0, 12.0)));
        assert!(dim(&doc, linear).base().text_user_positioned);
        assert!(drag(&mut doc, linear, 2, (5.0, 9.0)));
        let text = drawn_text(&doc, linear).insertion_point;
        assert_eq!((text.x, text.y), (3.0, 12.0));
        assert_eq!(
            points(&doc, linear),
            [(0.0, 0.0), (20.0, 5.0), (5.0, 9.0), (3.0, 12.0)]
        );
        assert_eq!(arrowheads(&doc, linear), [(0.0, 9.0), (20.0, 9.0)]);
        assert!(drag(&mut doc, radius, 1, (3.0, 4.0)) && drag(&mut doc, diameter, 0, (-7.0, 0.0)));
        assert_eq!(dim(&doc, radius).base().actual_measurement, 5.0);
        assert_eq!(arrowheads(&doc, radius), [(3.0, 4.0)]);
        assert_eq!(dim(&doc, diameter).base().actual_measurement, 12.0);
        assert_eq!(
            doc.block_records
                .iter()
                .filter(|r| r.name.starts_with("*D"))
                .count(),
            4
        );
        // The override height holds through a redraw.
        assert!(drag(&mut doc, aligned, 0, (0.0, 0.0)));
        assert_eq!(drawn_text(&doc, aligned).height, 7.0);
        assert!(!drag(&mut doc, linear, 4, (0.0, 0.0)) && !drag(&mut doc, radius, 2, (0.0, 0.0)));
        let line = add_line(&mut doc, [0.0, 0.0], [1.0, 0.0]);
        assert!(!move_dimension_grip(
            entity_mut(&mut doc, line).unwrap(),
            0,
            Point::ZERO
        ));

        // A forced redraw leaves the old block as it was, which is then no dimension's.
        let kept: Vec<Handle> = drawn(&doc, linear)
            .iter()
            .map(|e| e.common().handle)
            .collect();
        rebuild_dimension_block(&mut doc, linear, true).unwrap();
        assert_ne!(dim(&doc, linear).base().block_name, block);
        assert_eq!(doc.block_records.get(&block).unwrap().entity_handles, kept);
        assert!(kept.iter().all(|h| doc.get_entity(*h).is_some()));
        purge_orphan_dim_block(&mut doc, &block);
        assert!(doc.block_records.get(&block).is_none());
        assert!(kept.iter().all(|h| doc.get_entity(*h).is_none()));
        // A block a dimension still draws is kept, as is a block that is not a dimension's.
        let block = dim(&doc, radius).base().block_name.clone();
        purge_orphan_dim_block(&mut doc, &block);
        purge_orphan_dim_block(&mut doc, "*Model_Space");
        assert!(doc.block_records.get(&block).is_some() && doc.get_entity(line).is_some());
        let parts: Vec<Handle> = drawn(&doc, radius)
            .iter()
            .map(|e| e.common().handle)
            .collect();
        doc.remove_entity(radius);
        purge_orphan_dim_block(&mut doc, &block);
        assert!(doc.block_records.get(&block).is_none());
        assert!(parts.iter().all(|h| doc.get_entity(*h).is_none()));

        // An exploded dimension leaves its drawing in Model Space and no block behind.
        let block = dim(&doc, diameter).base().block_name.clone();
        let mut t = Touched::default();
        apply_explode(&mut doc, &[format!("{diameter:X}")], &mut t).unwrap();
        assert_eq!(
            (t.created.len(), t.removed.as_slice()),
            (4, &[diameter][..])
        );
        let model_space = doc.block_records.get("*Model_Space").unwrap().handle;
        for part in &t.created {
            assert_eq!(
                doc.get_entity(*part).unwrap().common().owner_handle,
                model_space
            );
        }
        assert!(doc.block_records.get(&block).is_none());
    }

    #[test]
    fn angular_grips_redraw_the_arc_arrows_and_centered_label() {
        let mut doc = CadDocument::new();
        let mut touched = Touched::default();
        let vertex = [0.0, 0.0];
        let x = [2.0, 0.0];
        let y = [-2.0, 2.0];
        for (end, arc) in [
            (vertex, x),
            (x, y),
            (y, vertex),
            ([4.0, 1e-8], y),
            ([f64::NAN, 1.0], y),
        ] {
            assert!(
                add_dim_angular(&mut doc, "0", vertex, x, end, arc, None, None, &mut touched)
                    .is_err()
            );
        }
        assert_eq!(doc.entity_count(), 0);
        add_dim_angular(
            &mut doc,
            "0",
            vertex,
            x,
            y,
            [0.0, 10.0],
            Some("Corner"),
            Some(2.0),
            &mut touched,
        )
        .unwrap();
        let h = touched.created[0];
        assert_eq!(drawn(&doc, h).len(), 6);
        assert_eq!(arrowheads(&doc, h).len(), 2);
        assert_eq!(drawn_text(&doc, h).value, "Corner");
        assert_eq!(
            round(dim(&doc, h).base().actual_measurement.to_degrees()),
            135.0
        );
        assert_eq!(dimension_grips(doc.get_entity(h).unwrap()).len(), 5);
        for (index, p) in [
            (1, Point::new(0.0, 5.0)),
            (3, Point::new(-5.0, 0.0)),
            (4, Point::new(7.0, 9.0)),
        ] {
            assert!(move_dimension_grip(
                doc.get_entity_mut(h).unwrap(),
                index,
                p
            ));
            rebuild_dimension_block(&mut doc, h, false).unwrap();
        }
        assert_eq!(
            round(dim(&doc, h).base().actual_measurement.to_degrees()),
            270.0
        );
        assert_eq!(drawn_text(&doc, h).insertion_point, at([7.0, 9.0]));
        assert_eq!(drawn_text(&doc, h).value, "Corner");
    }

    #[test]
    fn two_line_angular_and_ordinate_dimensions_are_not_redrawn() {
        let mut doc = CadDocument::new();
        let (o, x, y) = (at([0.0, 0.0]), at([5.0, 0.0]), at([0.0, 5.0]));
        let others = [
            Dimension::Ordinate(DimensionOrdinate::x_ordinate(x, y)),
            Dimension::Angular2Ln(DimensionAngular2Ln::new(o, x, y)),
        ];
        for other in others {
            let entity = EntityType::Dimension(Box::new(other));
            assert!(!is_supported_dim_transform(&entity));
            assert!(dimension_grips(&entity).is_empty());
            let added = doc.add_entity(entity).unwrap();
            let err = rebuild_dimension_block(&mut doc, added, false).unwrap_err();
            assert!(
                err.to_string()
                    .contains("is not a linear, aligned, radius, diameter, or three-point angular"),
                "{err}"
            );
            assert_eq!(dim(&doc, added).base().block_name, "");
            // Its copies in an array are refused with it.
            let mut t = Touched::default();
            let copied =
                apply_array_rect(&mut doc, &[format!("{added:X}")], 2, 1, 1.0, 1.0, &mut t);
            assert!(copied.is_err());
        }
        let line = add_line(&mut doc, [0.0, 0.0], [1.0, 0.0]);
        assert!(!is_supported_dim_transform(doc.get_entity(line).unwrap()));
        assert!(rebuild_dimension_block(&mut doc, line, false).is_err());
    }

    #[test]
    fn a_hatch_is_solid_or_a_built_in_pattern() {
        let mut doc = CadDocument::new();
        let square = [[0.0, 0.0], [10.0, 0.0], [10.0, 10.0], [0.0, 10.0]];
        let hatch = |doc: &CadDocument, h: Handle| match doc.get_entity(h) {
            Some(EntityType::Hatch(hatch)) => (**hatch).clone(),
            other => panic!("a hatch, not {other:?}"),
        };
        // A solid fill reads no pattern, scale, or angle, whatever they are.
        let mut t = Touched::default();
        apply_add_hatch(
            &mut doc, "FILL", &square, true, None, None, None, None, &mut t,
        )
        .unwrap();
        let color = Some("aci:1");
        apply_add_hatch(
            &mut doc,
            "FILL",
            &square,
            true,
            Some("NOPE"),
            Some(-1.0),
            Some(f64::NAN),
            color,
            &mut t,
        )
        .unwrap();
        for (h, color) in t.created.iter().zip([Color::ByLayer, Color::Index(1)]) {
            let solid = hatch(&doc, *h);
            assert!(
                solid.is_solid && solid.pattern.name == "SOLID" && solid.pattern.lines.is_empty()
            );
            assert_eq!(
                (solid.common.layer.as_str(), solid.common.color),
                ("FILL", color)
            );
            let [path] = &solid.paths[..] else {
                panic!("one loop, not {:?}", solid.paths);
            };
            assert!(path.flags.is_external() && path.flags.is_polyline());
            let [BoundaryEdge::Polyline(edge)] = &path.edges[..] else {
                panic!("a polyline, not {:?}", path.edges);
            };
            assert!(edge.is_closed);
            let corners: Vec<_> = edge.vertices.iter().map(|v| [v.x, v.y]).collect();
            assert_eq!(corners, square);
        }

        // A pattern is found in any case and written with its scale and angle applied.
        let mut t = Touched::default();
        apply_add_hatch(
            &mut doc,
            "FILL",
            &square,
            false,
            Some("ansi31"),
            Some(2.0),
            Some(45.0),
            None,
            &mut t,
        )
        .unwrap();
        let lined = hatch(&doc, t.created[0]);
        assert!(!lined.is_solid && lined.pattern.name == "ANSI31");
        assert_eq!(
            (lined.pattern_scale, round(lined.pattern_angle.to_degrees())),
            (2.0, 45.0)
        );
        let [line] = &lined.pattern.lines[..] else {
            panic!("one line family, not {:?}", lined.pattern.lines);
        };
        assert_eq!(round(line.angle.to_degrees()), 90.0);
        assert_eq!((round(line.offset.x), round(line.offset.y)), (-0.25, 0.0));
        assert!(line.dash_lengths.is_empty());
        for (name, families) in [
            ("ANSI31", 1),
            ("ANSI32", 2),
            ("ANSI37", 2),
            ("CROSS", 2),
            ("NET", 2),
            ("DOTS", 1),
        ] {
            let mut t = Touched::default();
            apply_add_hatch(
                &mut doc,
                "FILL",
                &square,
                false,
                Some(name),
                None,
                None,
                None,
                &mut t,
            )
            .unwrap();
            let lined = hatch(&doc, t.created[0]);
            assert_eq!(
                (lined.pattern.name.as_str(), lined.pattern.lines.len()),
                (name, families)
            );
            assert_eq!((lined.pattern_scale, lined.pattern_angle), (1.0, 0.0));
        }
        let mut t = Touched::default();
        apply_add_hatch(
            &mut doc,
            "FILL",
            &square,
            false,
            Some("Cross"),
            Some(4.0),
            None,
            None,
            &mut t,
        )
        .unwrap();
        let cross = hatch(&doc, t.created[0]).pattern.lines;
        assert_eq!(cross[0].dash_lengths, [0.5, -1.5]);
        assert_eq!((cross[0].offset.x, cross[0].offset.y), (1.0, 1.0));
        assert_eq!(
            (round(cross[1].offset.x), round(cross[1].offset.y)),
            (-1.0, 1.0)
        );
        assert_eq!(
            (cross[1].base_point.x, cross[1].base_point.y),
            (0.25, -0.25)
        );

        // A metric drawing draws the same patterns in millimeters.
        doc.header.measurement = 1;
        let mut t = Touched::default();
        apply_add_hatch(
            &mut doc,
            "FILL",
            &square,
            false,
            Some("CROSS"),
            None,
            None,
            None,
            &mut t,
        )
        .unwrap();
        let cross = hatch(&doc, t.created[0]).pattern.lines;
        assert_eq!((cross[0].offset.x, cross[0].offset.y), (6.35, 6.35));
        assert_eq!(
            cross[0]
                .dash_lengths
                .iter()
                .map(|d| round(*d))
                .collect::<Vec<_>>(),
            [3.175, -9.525]
        );
        assert_eq!(
            (cross[1].base_point.x, cross[1].base_point.y),
            (1.5875, -1.5875)
        );
        doc.header.measurement = 0;

        // An unknown pattern is refused, never drawn solid.
        let count = doc.entity_count();
        let mut t = Touched::default();
        let mut refused = |pattern, scale, boundary: &[[f64; 2]]| {
            apply_add_hatch(
                &mut doc, "FILL", boundary, false, pattern, scale, None, None, &mut t,
            )
            .unwrap_err()
            .to_string()
        };
        let unknown = "unknown hatch pattern \"BRICK\": the built-in patterns are ANSI31, ANSI32, ANSI37, CROSS, NET, DOTS";
        assert_eq!(refused(Some("BRICK"), None, &square), unknown);
        assert!(refused(None, None, &square).starts_with("unknown hatch pattern \"\""));
        assert_eq!(
            refused(Some("NET"), Some(0.0), &square),
            "hatch scale must be greater than 0, not 0"
        );
        assert_eq!(
            refused(Some("NET"), None, &square[..2]),
            "a hatch boundary needs at least 3 points, not 2"
        );
        assert!(t.created.is_empty());
        assert_eq!(doc.entity_count(), count);
    }

    #[test]
    fn set_properties_takes_every_color_lineweight_and_linetype_form() {
        let mut doc = CadDocument::new();
        let line = add_line(&mut doc, [0.0, 0.0], [1.0, 0.0]);
        let one = [format!("{line:X}")];
        let mut t = Touched::default();
        let mut set = |doc: &mut CadDocument, layer, color, lineweight, linetype| {
            apply_set_properties(doc, &one, layer, color, lineweight, linetype, &mut t)
        };
        let common = |doc: &CadDocument| doc.get_entity(line).unwrap().common().clone();
        let props = |doc: &CadDocument| entity_props(doc, &one[0]).unwrap();

        let rgb = Color::Rgb {
            r: 255,
            g: 128,
            b: 0,
        };
        let colors = [
            ("by_block", Color::ByBlock),
            ("aci:1", Color::Index(1)),
            ("aci:255", Color::Index(255)),
            ("#FF8000", rgb),
            ("by_layer", Color::ByLayer),
        ];
        for (text, color) in colors {
            set(&mut doc, None, Some(text), None, None).unwrap();
            assert_eq!(
                (common(&doc).color, props(&doc).color.as_str()),
                (color, text)
            );
        }
        for text in [
            "aci:0", "aci:256", "aci:", "#12345", "#GGGGGG", "#+12345", "red", "ByLayer", "",
        ] {
            let err = set(&mut doc, None, Some(text), None, None).unwrap_err();
            assert!(err.to_string().starts_with("invalid color"), "{err}");
        }
        // A color-book name goes with the color it named, and only then.
        let named = |doc: &mut CadDocument| {
            let common = entity_mut(doc, line).unwrap().common_mut();
            common.color_name = Some("PANTONE 300 C".to_owned());
            common.color_book_handle = Some(Handle::new(0x99));
        };
        named(&mut doc);
        set(&mut doc, None, None, Some("0.25"), None).unwrap();
        assert!(common(&doc).color_name.is_some() && common(&doc).color_book_handle.is_some());
        set(&mut doc, None, Some("aci:3"), None, None).unwrap();
        assert_eq!(
            (common(&doc).color_name, common(&doc).color_book_handle),
            (None, None)
        );
        assert_eq!(common(&doc).line_weight, LineWeight::Value(25));

        let widths = [
            0, 5, 9, 13, 15, 18, 20, 25, 30, 35, 40, 50, 53, 60, 70, 80, 90, 100, 106, 120, 140,
            158, 200, 211,
        ];
        let mut weights: Vec<_> = widths
            .map(|w| (format!("{:.2}", f64::from(w) / 100.0), LineWeight::Value(w)))
            .into();
        weights.push(("by_block".to_owned(), LineWeight::ByBlock));
        weights.push(("default".to_owned(), LineWeight::Default));
        weights.push(("by_layer".to_owned(), LineWeight::ByLayer));
        assert_eq!(
            (weights[0].0.as_str(), weights[23].0.as_str()),
            ("0.00", "2.11")
        );
        for (text, weight) in &weights {
            set(&mut doc, None, None, Some(text), None).unwrap();
            assert_eq!(
                (common(&doc).line_weight, props(&doc).lineweight.as_str()),
                (*weight, text.as_str())
            );
        }
        for text in ["0.26", "0.5", "2.12", "-0.25", "thick", "ByLayer", ""] {
            let err = set(&mut doc, None, None, Some(text), None).unwrap_err();
            assert!(err.to_string().starts_with("invalid lineweight"), "{err}");
        }

        // A linetype of the drawing is used as it is; a preset it lacks is registered.
        let mut custom = LineType::new("Hidden");
        custom.handle = doc.allocate_handle();
        custom.elements = vec![LineTypeElement::dash(1.0), LineTypeElement::space(2.0)];
        let custom_handle = custom.handle;
        doc.line_types.add(custom).unwrap();
        set(&mut doc, None, None, None, Some("HIDDEN")).unwrap();
        assert_eq!(common(&doc).linetype, "Hidden");
        assert_eq!(common(&doc).linetype_handle, Some(custom_handle));
        let lengths = |doc: &CadDocument, name: &str| -> Vec<f64> {
            let entry = doc.line_types.get(name).unwrap();
            assert!(entry.handle.is_valid());
            entry.elements.iter().map(|e| e.length).collect()
        };
        assert_eq!(lengths(&doc, "HIDDEN"), [1.0, -2.0]);
        let presets: [(&str, &[f64]); 3] = [
            ("dashed", &[0.5, -0.25]),
            ("Center", &[1.25, -0.25, 0.25, -0.25]),
            ("DOT", &[0.0, -0.25]),
        ];
        for (name, dashes) in presets {
            assert!(doc.line_types.get(name).is_none());
            set(&mut doc, None, None, None, Some(name)).unwrap();
            let entry = doc.line_types.get(name).unwrap();
            assert_eq!(entry.name, name.to_uppercase());
            assert_eq!(lengths(&doc, name), dashes);
            assert_eq!(
                entry.pattern_length,
                dashes.iter().map(|d| d.abs()).sum::<f64>()
            );
            assert_eq!(
                (common(&doc).linetype, common(&doc).linetype_handle),
                (entry.name.clone(), Some(entry.handle))
            );
            assert_eq!(props(&doc).linetype, entry.name);
        }
        let types = doc.line_types.len();
        set(&mut doc, None, None, None, Some("continuous")).unwrap();
        assert_eq!(common(&doc).linetype, "Continuous");
        set(&mut doc, None, None, None, Some("by_layer")).unwrap();
        assert_eq!(common(&doc).linetype, "ByLayer");
        assert_eq!(doc.line_types.len(), types);
        let err = set(&mut doc, None, None, None, Some("ZIGZAG")).unwrap_err();
        assert!(
            err.to_string()
                .starts_with("no linetype is named \"ZIGZAG\""),
            "{err}"
        );

        // A metric drawing gets the dash lengths in millimeters.
        let mut metric = CadDocument::new();
        metric.header.measurement = 1;
        assert_eq!(ensure_linetype(&mut metric, "hidden").unwrap().0, "HIDDEN");
        assert_eq!(lengths(&metric, "HIDDEN"), [6.35, -3.175]);
        assert_eq!(
            round(metric.line_types.get("HIDDEN").unwrap().pattern_length),
            9.525
        );

        // A layer is created when it is new and named as the table spells it.
        set(&mut doc, Some("walls"), None, None, None).unwrap();
        set(&mut doc, Some("WALLS"), None, None, None).unwrap();
        let walls = doc.layers.get("walls").unwrap().handle;
        assert!(walls.is_valid());
        assert_eq!(
            (common(&doc).layer.as_str(), common(&doc).layer_handle),
            ("walls", Some(walls))
        );
        // Properties that are not given stay as they were.
        assert_eq!(
            (common(&doc).color, common(&doc).line_weight),
            (Color::Index(3), LineWeight::ByLayer)
        );
        assert!(t.modified.iter().all(|h| *h == line) && !t.modified.is_empty());
    }

    #[test]
    fn layers_are_upserted_and_deleted_when_nothing_is_on_them() {
        let mut doc = nested();
        let upsert = apply_upsert_layer;
        upsert(
            &mut doc,
            "A-WALL",
            Some("aci:3"),
            Some("0.50"),
            Some("center"),
            Some(false),
            Some(true),
        )
        .unwrap();
        let layer = doc.layers.get("a-wall").unwrap().clone();
        assert_eq!(
            (layer.name.as_str(), layer.color, layer.line_weight),
            ("A-WALL", Color::Index(3), LineWeight::Value(50))
        );
        assert_eq!(
            (
                layer.line_type.as_str(),
                layer.flags.off,
                layer.flags.frozen
            ),
            ("CENTER", true, true)
        );
        assert!(layer.handle.is_valid() && doc.line_types.get("CENTER").is_some());
        // The same layer in another case: what is given changes, the rest stays.
        let count = doc.layers.len();
        let entry = doc.layers.get_mut("A-WALL").unwrap();
        (entry.color_name, entry.book_name) = (Some("RAL 1000".to_owned()), Some("RAL".to_owned()));
        upsert(
            &mut doc,
            "a-wall",
            Some("#102030"),
            None,
            None,
            Some(true),
            None,
        )
        .unwrap();
        let layer = doc.layers.get("A-WALL").unwrap().clone();
        assert_eq!(
            layer.color,
            Color::Rgb {
                r: 16,
                g: 32,
                b: 48
            }
        );
        assert_eq!((layer.color_name, layer.book_name), (None, None));
        assert_eq!(
            (layer.line_weight, layer.flags.off, layer.flags.frozen),
            (LineWeight::Value(50), false, true)
        );
        assert_eq!(
            (layer.handle, doc.layers.len()),
            (doc.layers.get("a-wall").unwrap().handle, count)
        );
        assert!(upsert(&mut doc, "BAD", Some("blue"), None, None, None, None).is_err());
        assert!(doc.layers.get("BAD").is_none());

        let refused = |doc: &mut CadDocument, name: &str| {
            apply_delete_layer(doc, name).unwrap_err().to_string()
        };
        assert_eq!(refused(&mut doc, "0"), "layer 0 cannot be deleted");
        assert_eq!(refused(&mut doc, "NOPE"), "no layer is named \"NOPE\"");
        doc.header.current_layer_name = "a-wall".to_owned();
        assert_eq!(
            refused(&mut doc, "A-WALL"),
            "layer A-WALL is the current layer and cannot be deleted"
        );
        doc.header.current_layer_name = "0".to_owned();
        // A layer is held by an entity in Model Space, in a block, or by an attribute.
        let line = add_line(&mut doc, [0.0, 0.0], [1.0, 1.0]);
        let mut t = Touched::default();
        let two = [format!("{line:X}"), "B5".to_owned()];
        apply_set_properties(&mut doc, &two, Some("A-WALL"), None, None, None, &mut t).unwrap();
        let held = "layer A-WALL still holds 2 entities: move or erase them before deleting it";
        assert_eq!(refused(&mut doc, "a-wall"), held);
        for name in ["INBLOCK", "ATTR", "MARK"] {
            upsert(&mut doc, name, None, None, None, None, None).unwrap();
        }
        assert!(refused(&mut doc, "inblock").starts_with("layer INBLOCK still holds 1 entities"));
        assert!(refused(&mut doc, "Attr").starts_with("layer ATTR still holds 1 entities"));
        assert_eq!(doc.layers.len(), count + 3);

        // An emptied layer goes, and with it its place in the frozen lists of viewports.
        apply_set_properties(&mut doc, &two, Some("0"), None, None, None, &mut t).unwrap();
        let (wall, other) = (
            doc.layers.get("A-WALL").unwrap().handle,
            doc.layers.get("ATTR").unwrap().handle,
        );
        let mut viewport = Viewport::new();
        viewport.frozen_layers = vec![wall, other];
        let viewport = doc
            .add_paper_space_entity(EntityType::Viewport(Box::new(viewport)))
            .unwrap();
        apply_delete_layer(&mut doc, "a-wall").unwrap();
        assert!(doc.layers.get("A-WALL").is_none());
        let Some(EntityType::Viewport(viewport)) = doc.get_entity(viewport) else {
            panic!("a viewport");
        };
        assert_eq!(viewport.frozen_layers, [other]);
        // The markers of a block do not hold their layer, and Defpoints is a layer like any other.
        apply_delete_layer(&mut doc, "mark").unwrap();
        assert!(doc.entities().all(|e| e.common().layer != "MARK"));
        upsert(&mut doc, "Defpoints", None, None, None, None, None).unwrap();
        apply_delete_layer(&mut doc, "DEFPOINTS").unwrap();
        assert!(doc.layers.get("Defpoints").is_none());
        assert_eq!(doc.layers.len(), count + 1);
    }

    #[test]
    fn entity_props_reads_what_a_properties_panel_edits() {
        let mut doc = nested();
        let line = add_line(&mut doc, [1.0, 2.0], [3.0, 4.0]);
        let circle = Circle::from_center_radius(at([5.0, 6.0]), 2.0);
        let circle = doc.add_entity(EntityType::Circle(circle)).unwrap();
        let (start, end) = (30f64.to_radians(), 120f64.to_radians());
        let arc =
            acadrust::entities::Arc::from_center_radius_angles(at([7.0, 8.0]), 3.0, start, end);
        let arc = doc.add_entity(EntityType::Arc(arc)).unwrap();
        let text = Text::with_value("hello", at([1.0, 30.0]))
            .with_height(2.5)
            .with_rotation(90f64.to_radians());
        let text = doc.add_entity(EntityType::Text(text)).unwrap();
        let mut note = MText::with_value("note", at([2.0, 40.0])).with_height(3.5);
        note.rotation = 45f64.to_radians();
        let note = doc.add_entity(EntityType::MText(Box::new(note))).unwrap();
        let mut t = Touched::default();
        let styled = [format!("{line:X}")];
        apply_set_properties(
            &mut doc,
            &styled,
            Some("WALL"),
            Some("#0A0B0C"),
            Some("0.35"),
            Some("dashed"),
            &mut t,
        )
        .unwrap();

        let props = |h: Handle| entity_props(&doc, &format!("{h:X}")).unwrap();
        let read = |h: Handle| {
            let mut geom = serde_json::to_value(props(h).geom).unwrap();
            for value in geom.as_object_mut().unwrap().values_mut() {
                if let Some(number) = value.as_f64() {
                    *value = json!(round(number));
                }
            }
            geom
        };
        let styled = json!({
            "layer": "WALL", "color": "#0A0B0C", "lineweight": "0.35", "linetype": "DASHED",
            "geom": {"kind": "line", "x1": 1.0, "y1": 2.0, "x2": 3.0, "y2": 4.0},
        });
        assert_eq!(serde_json::to_value(props(line)).unwrap(), styled);
        assert_eq!(
            read(circle),
            json!({"kind": "circle", "cx": 5.0, "cy": 6.0, "r": 2.0})
        );
        let arc_geom = json!({"kind": "arc", "cx": 7.0, "cy": 8.0, "r": 3.0, "start_deg": 30.0, "end_deg": 120.0});
        assert_eq!(read(arc), arc_geom);
        let text_geom = json!({"kind": "text", "x": 1.0, "y": 30.0, "height": 2.5, "rotation_deg": 90.0, "text": "hello"});
        assert_eq!(read(text), text_geom);
        let note_geom = json!({"kind": "mtext", "x": 2.0, "y": 40.0, "height": 3.5, "rotation_deg": 45.0, "text": "note"});
        assert_eq!(read(note), note_geom);
        // An entity without editable geometry has its properties only.
        let plain = json!({"layer": "0", "color": "by_layer", "lineweight": "by_layer", "linetype": "ByLayer"});
        assert_eq!(serde_json::to_value(props(handle("B7"))).unwrap(), plain);
        assert_eq!(serde_json::to_value(props(handle("B1"))).unwrap(), plain);
        let err = entity_props(&doc, "A1").unwrap_err();
        assert!(err.to_string().contains("is not in Model Space"), "{err}");
    }

    /// Everything this module adds to a drawing, in one document.
    fn drafted() -> CadDocument {
        let mut doc = nested();
        let [linear, _, radius, _] = four_dimensions(&mut doc);
        let mut t = Touched::default();
        let square = [[0.0, 0.0], [10.0, 0.0], [10.0, 10.0], [0.0, 10.0]];
        apply_add_hatch(
            &mut doc,
            "FILL",
            &square,
            true,
            None,
            None,
            None,
            Some("#102030"),
            &mut t,
        )
        .unwrap();
        apply_add_hatch(
            &mut doc,
            "FILL",
            &square,
            false,
            Some("CROSS"),
            Some(2.0),
            Some(30.0),
            None,
            &mut t,
        )
        .unwrap();
        apply_upsert_layer(
            &mut doc,
            "A-WALL",
            Some("aci:3"),
            Some("0.50"),
            Some("CENTER"),
            None,
            Some(true),
        )
        .unwrap();
        apply_upsert_layer(&mut doc, "GONE", None, None, None, None, None).unwrap();
        apply_delete_layer(&mut doc, "GONE").unwrap();
        let styled = ["B5".to_owned(), format!("{radius:X}")];
        apply_set_properties(
            &mut doc,
            &styled,
            Some("A-WALL"),
            Some("#FF8000"),
            Some("0.35"),
            Some("DASHED"),
            &mut t,
        )
        .unwrap();
        apply_explode(&mut doc, &["B1".to_owned(), "B7".to_owned()], &mut t).unwrap();
        apply_array_rect(
            &mut doc,
            &[format!("{linear:X}"), "B5".to_owned()],
            2,
            2,
            50.0,
            40.0,
            &mut t,
        )
        .unwrap();
        apply_array_polar(
            &mut doc,
            &[format!("{radius:X}")],
            20.0,
            20.0,
            3,
            360.0,
            true,
            &mut t,
        )
        .unwrap();
        assert!(move_dimension_grip(
            entity_mut(&mut doc, linear).unwrap(),
            3,
            Point::new(4.0, 11.0)
        ));
        rebuild_dimension_block(&mut doc, linear, false).unwrap();
        doc
    }

    /// What a round trip must keep: each Model Space entity by handle with its type, layer,
    /// color, and linetype, and for a dimension the entities its block draws it with.
    fn inventory(doc: &CadDocument) -> Vec<(u64, String, String, Color, String, usize)> {
        let mut rows: Vec<_> = (doc.model_space_entities())
            .map(|entity| {
                let common = entity.common();
                let parts = match entity {
                    EntityType::Dimension(d) => {
                        let record = doc.block_records.get(&d.base().block_name).unwrap();
                        let parts = record.entity_handles.iter();
                        parts.filter(|h| doc.get_entity(**h).is_some()).count()
                    }
                    _ => 0,
                };
                let kind = entity.as_entity().entity_type().to_owned();
                let linetype = common.linetype.to_uppercase();
                (
                    common.handle.value(),
                    kind,
                    common.layer.clone(),
                    common.color,
                    linetype,
                    parts,
                )
            })
            .collect();
        rows.sort_by_key(|row| row.0);
        rows
    }

    #[test]
    fn a_drafted_drawing_survives_dxf_and_dwg_export() {
        let doc = drafted();
        let rows = inventory(&doc);
        let dimensions = rows.iter().filter(|row| row.5 > 0).count();
        assert_eq!((rows.len(), dimensions), (20, 9), "{rows:#?}");

        let dxf = DxfWriter::new(&doc).write_to_vec().unwrap();
        let back = read_document_bytes("out.dxf", &dxf).unwrap();
        assert_eq!(
            back.notifications.error_count(),
            0,
            "{:?}",
            back.notifications
        );
        assert_eq!(inventory(&back), rows);

        assert!(doc.version >= DxfVersion::AC1015, "{:?}", doc.version);
        let (bytes, diagnostics) = export_dwg_bytes(&doc).unwrap();
        assert_eq!(diagnostics, 0);
        let read = |bytes: Vec<u8>| {
            let outcome = DwgReader::from_stream(Cursor::new(bytes))
                .read_with_stats()
                .unwrap();
            let stats = &outcome.stats;
            assert_eq!(
                (stats.recovered_errors, stats.skipped_source_records),
                (0, 0),
                "{stats:?}"
            );
            outcome.document
        };
        let back = read(bytes);
        assert_eq!(back.version, doc.version);
        assert_eq!(inventory(&back), rows);
        // What the edits set is what the file holds.
        let layer = back.layers.get("A-WALL").unwrap();
        assert_eq!(
            (layer.color, layer.line_weight, layer.flags.frozen),
            (Color::Index(3), LineWeight::Value(50), true)
        );
        assert_eq!(layer.line_type.to_uppercase(), "CENTER");
        assert!(back.layers.get("GONE").is_none());
        let dashed = back.line_types.get("DASHED").unwrap();
        assert_eq!(
            dashed.elements.iter().map(|e| e.length).collect::<Vec<_>>(),
            [0.5, -0.25]
        );
        let Some(EntityType::Line(line)) = back.get_entity(handle("B5")) else {
            panic!("a line");
        };
        assert_eq!(line.common.line_weight, LineWeight::Value(35));
        let hatches = back.model_space_entities().filter_map(|e| match e {
            EntityType::Hatch(hatch) => Some(&**hatch),
            _ => None,
        });
        let hatches: Vec<&Hatch> = hatches.collect();
        let cross = hatches.iter().find(|h| !h.is_solid).unwrap();
        assert_eq!(
            (cross.pattern.name.as_str(), cross.pattern.lines.len()),
            ("CROSS", 2)
        );
        assert_eq!(cross.pattern.lines[0].dash_lengths, [0.25, -0.75]);
        assert_eq!(round(cross.pattern.lines[0].angle.to_degrees()), 30.0);
        assert_eq!(hatches.iter().filter(|h| h.is_solid).count(), 1);
        let moved = (back.model_space_entities())
            .filter_map(|e| match e {
                EntityType::Dimension(d) if d.base().text_user_positioned => {
                    Some(d.base().text_middle_point)
                }
                _ => None,
            })
            .map(|p| (p.x, p.y));
        assert_eq!(moved.collect::<Vec<_>>(), [(4.0, 11.0)]);

        // A drawing older than R2000 is written as R2013, and stays what it was.
        let mut old = doc.clone();
        old.version = DxfVersion::AC1014;
        let (bytes, diagnostics) = export_dwg_bytes(&old).unwrap();
        assert_eq!((diagnostics, old.version), (0, DxfVersion::AC1014));
        let back = read(bytes);
        assert_eq!(back.version, DxfVersion::AC1027);
        assert_eq!(inventory(&back), rows);
    }
}

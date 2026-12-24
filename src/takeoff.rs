//! Quantity takeoff / BOM aggregation (per-block counts, per-layer lengths & areas)
//! and 3-phase `bitefoundry-xlsx v0.20.3` workbook export.
//!
//! Implemented by M2 Worker 4 (`M2-Takeoff-Xlsx`).

use std::collections::BTreeMap;
use std::f64::consts::{PI, TAU};
#[cfg(not(target_arch = "wasm32"))]
use std::path::Path;

#[cfg(not(target_arch = "wasm32"))]
use anyhow::Context;
use anyhow::Result;
use bitefoundry_xlsx::{
    AxisEdit, BorderEdge, BorderLineStyle, CalcDiff, CellCoord, CellRange, EditOptions, EditValue,
    PaneEdit, PatchField, SheetEdit, StyleColor, StylePatch, XlsxEdit, XlsxWorkbook,
};
use foldhash::{HashMap, HashMapExt, HashSet, HashSetExt};
use serde::{Deserialize, Serialize};
use smol_str::SmolStr;

use crate::diff::{self, TextChange};
use crate::geom;
use crate::model::{Drawing, EntityKind, HatchEdge, Unit};
use crate::spatial::{Affine2d, Point, walk_all_inserts, walk_all_leaves};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TakeoffOptions {
    /// Target output unit for lengths (`out_unit`) and areas (`out_unit^2`).
    /// When `None`, uses `drawing.unit`.
    pub out_unit: Option<Unit>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BlockCountRow {
    pub block_name: SmolStr,
    pub layer: SmolStr,
    pub count: usize,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LayerTakeoffRow {
    pub layer: SmolStr,
    pub entity_count: usize,
    pub total_length: f64,
    pub closed_polyline_area: f64,
    pub hatch_area: f64,
    pub total_area: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TakeoffReport {
    pub file: String,
    pub input_unit: Unit,
    pub unit_assumed: bool,
    pub out_unit: Unit,
    pub blocks: Vec<BlockCountRow>,
    pub layers: Vec<LayerTakeoffRow>,
    pub total_block_instances: usize,
    pub total_length: f64,
    pub total_area: f64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BlockDeltaRow {
    pub block_name: SmolStr,
    pub layer: SmolStr,
    pub old_count: usize,
    pub new_count: usize,
    pub delta: i64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LayerDeltaRow {
    pub layer: SmolStr,
    pub old_length: f64,
    pub new_length: f64,
    pub delta_length: f64,
    pub old_area: f64,
    pub new_area: f64,
    pub delta_area: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TakeoffDiff {
    pub old_file: String,
    pub new_file: String,
    pub out_unit: Unit,
    pub blocks: Vec<BlockDeltaRow>,
    pub layers: Vec<LayerDeltaRow>,
    pub delta_block_instances: i64,
    pub delta_length: f64,
    pub delta_area: f64,
}

/// Compute quantity takeoff for an indexed [`Drawing`].
///
/// Dimension and table graphics are left out. Geometry drawn twice in one place on a layer counts
/// once, and the outline of a hatch on its own layer adds its length but not its area again.
pub fn compute_takeoff(drawing: &Drawing, opts: TakeoffOptions) -> TakeoffReport {
    let out_unit = opts.out_unit.unwrap_or(drawing.unit);
    let lin_scale = drawing.unit.scale_to(out_unit);
    let area_scale = lin_scale * lin_scale;

    let mut counts: BTreeMap<(SmolStr, SmolStr), usize> = BTreeMap::new();
    walk_all_inserts(drawing, &mut |name, style, placements| {
        *counts
            .entry((SmolStr::new(name), style.layer.clone()))
            .or_default() += placements;
    });
    let blocks: Vec<BlockCountRow> = counts
        .into_iter()
        .map(|((block_name, layer), count)| BlockCountRow {
            block_name,
            layer,
            count,
        })
        .collect();

    let annotations = diff::insert_handles(drawing, &["*D", "*T"]);
    let joint = Unit::Millimeters.scale_to(drawing.unit);
    let mut hatched: HashMap<SmolStr, HashSet<OutlineKey>> = HashMap::new();
    let mut leaves = Vec::new();
    walk_all_leaves(drawing, &mut |leaf| {
        let mut path = leaf.key.instance_path.iter();
        if path.any(|(insert, ..)| annotations.contains(insert)) {
            return;
        }
        let kind = &leaf.entity.kind;
        let (keys, hatch_outlines) = outline_keys(kind, leaf.xform, joint);
        if !hatch_outlines.is_empty() {
            let layer = hatched.entry(leaf.style.layer.clone()).or_default();
            layer.extend(hatch_outlines);
        }
        leaves.push((leaf, keys));
    });

    let mut by_layer: BTreeMap<SmolStr, LayerTakeoffRow> = BTreeMap::new();
    let mut seen = HashSet::new();
    for (leaf, keys) in leaves {
        let kind = &leaf.entity.kind;
        let is_hatch = matches!(kind, EntityKind::Hatch { .. });
        let fills_again = !is_hatch
            && (hatched.get(&leaf.style.layer))
                .is_some_and(|outlines| keys.iter().any(|k| outlines.contains(k)));
        // Texts have no outline.
        if !keys.is_empty() && !seen.insert((leaf.style.layer.clone(), is_hatch, keys)) {
            continue;
        }
        let row = by_layer
            .entry(leaf.style.layer)
            .or_insert_with_key(|layer| LayerTakeoffRow {
                layer: layer.clone(),
                entity_count: 0,
                total_length: 0.0,
                closed_polyline_area: 0.0,
                hatch_area: 0.0,
                total_area: 0.0,
            });
        row.entity_count += 1;
        row.total_length += geom::entity_length(kind, leaf.xform) * lin_scale;
        let area = geom::entity_closed_area(kind, leaf.xform) * area_scale;
        if is_hatch {
            row.hatch_area += area;
        } else if !fills_again {
            row.closed_polyline_area += area;
        }
    }
    let mut layers: Vec<LayerTakeoffRow> = by_layer.into_values().collect();
    for row in &mut layers {
        row.total_area = row.closed_polyline_area + row.hatch_area;
    }

    TakeoffReport {
        file: drawing.source_path.display().to_string(),
        input_unit: drawing.unit,
        unit_assumed: drawing.unit_assumed,
        out_unit,
        total_block_instances: blocks.iter().map(|b| b.count).sum(),
        total_length: layers.iter().map(|l| l.total_length).sum(),
        total_area: layers.iter().map(|l| l.total_area).sum(),
        blocks,
        layers,
    }
}

/// Grid of [`OutlineKey`] in drawing units.
const GRID: f64 = 1e-6;

/// Canonical world outline on the [`GRID`]. Full circles and full ellipses stay analytic so
/// non-uniform scaling never splits them into mismatched chords or merges them with polygons.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
enum OutlineKey {
    /// `[cx, cy, a, b, (a - b) * cos(2θ), (a - b) * sin(2θ)]` in world coordinates.
    FullEllipse([i64; 6]),
    /// Open or closed curve: `(closed, [[x, y, bulge], ...])`.
    Path(bool, Vec<[i64; 3]>),
}

/// Returns `(dedupe_keys, hatch_boundary_keys)`. For `Hatch`, `dedupe_keys` uses the loops
/// selected by `HatchStyle` (so `Normal` and `Ignore` hatches do not collapse), while
/// `hatch_boundary_keys` keeps every loop so matching outline polylines do not double-count area.
fn outline_keys(
    kind: &EntityKind,
    xform: Affine2d,
    joint: f64,
) -> (Vec<OutlineKey>, Vec<OutlineKey>) {
    match kind {
        EntityKind::Line { a, b } => (
            vec![path_key(&[(*a, 0.0), (*b, 0.0)], false, xform)],
            Vec::new(),
        ),
        EntityKind::Polyline { verts, closed } => {
            (vec![path_key(verts, *closed, xform)], Vec::new())
        }
        EntityKind::Spline {
            sampled, closed, ..
        } => {
            let verts: Vec<_> = sampled.iter().map(|&p| (p, 0.0)).collect();
            (vec![path_key(&verts, *closed, xform)], Vec::new())
        }
        EntityKind::Circle { center, radius } => (
            vec![full_ellipse_key(
                *center,
                Point::new(*radius, 0.0),
                Point::new(0.0, *radius),
                xform,
            )],
            Vec::new(),
        ),
        EntityKind::Arc {
            center,
            radius,
            start_rad,
            end_rad,
        } => {
            let edge = HatchEdge::Arc {
                center: *center,
                radius: *radius,
                start_rad: *start_rad,
                end_rad: *end_rad,
                ccw: true,
            };
            (
                vec![path_key(&diff::edge_path(&edge), false, xform)],
                Vec::new(),
            )
        }
        EntityKind::Ellipse {
            center,
            major_axis,
            ratio,
            start_param,
            end_param,
        } => {
            if (ccw_sweep(*start_param, *end_param) - TAU).abs() < 1e-6 {
                let minor = Point::new(-major_axis.y * *ratio, major_axis.x * *ratio);
                return (
                    vec![full_ellipse_key(*center, *major_axis, minor, xform)],
                    Vec::new(),
                );
            }
            let verts = diff::edge_path(&HatchEdge::EllipseArc {
                center: *center,
                major_axis: *major_axis,
                ratio: *ratio,
                start_param: *start_param,
                end_param: *end_param,
                ccw: true,
            });
            (vec![path_key(&verts, false, xform)], Vec::new())
        }
        EntityKind::Hatch { style, loops, .. } => {
            let all: Vec<_> = loops
                .iter()
                .map(|l| hatch_loop_key(l, joint, xform))
                .collect();
            let selected = geom::select_hatch_loops(*style, loops);
            let mut dedupe: Vec<_> = selected.into_iter().map(|i| all[i].clone()).collect();
            dedupe.sort_unstable();
            (dedupe, all)
        }
        EntityKind::Text { .. } | EntityKind::Insert { .. } => (Vec::new(), Vec::new()),
    }
}

fn ccw_sweep(start: f64, end: f64) -> f64 {
    if end > start {
        (end - start).min(TAU)
    } else {
        TAU - (start - end) % TAU
    }
}

fn hatch_loop_key(loop_: &crate::model::HatchLoop, joint: f64, xform: Affine2d) -> OutlineKey {
    if loop_.polyline.is_none()
        && let Some(key) = full_ellipse_hatch_loop(&loop_.edges, xform)
    {
        return key;
    }
    let local = diff::hatch_boundary(loop_, joint, xform);
    path_key(&local, true, xform)
}

/// Detect one or more `EllipseArc` edges that share the same ellipse and cover one full turn.
fn full_ellipse_hatch_loop(edges: &[HatchEdge], xform: Affine2d) -> Option<OutlineKey> {
    let HatchEdge::EllipseArc {
        center: c0,
        major_axis: u0,
        ratio: r0,
        ..
    } = *edges.first()?
    else {
        return None;
    };
    let v0 = Point::new(-u0.y * r0, u0.x * r0);
    let u0_sq = u0.x * u0.x + u0.y * u0.y;
    let v0_sq = v0.x * v0.x + v0.y * v0.y;
    if u0_sq <= GRID * GRID || v0_sq <= GRID * GRID {
        return None;
    }
    let ref_key = full_ellipse_key(c0, u0, v0, Affine2d::IDENTITY);
    let param_of = |p: Point| -> f64 {
        let d = Point::new(p.x - c0.x, p.y - c0.y);
        let cx = (d.x * u0.x + d.y * u0.y) / u0_sq;
        let cy = (d.x * v0.x + d.y * v0.y) / v0_sq;
        cy.atan2(cx).rem_euclid(TAU)
    };

    let mut intervals: Vec<(f64, f64)> = Vec::new();
    let mut raw_sweep = 0.0;
    for edge in edges {
        let HatchEdge::EllipseArc {
            center,
            major_axis,
            ratio,
            start_param,
            end_param,
            ccw,
        } = *edge
        else {
            return None;
        };
        let minor = Point::new(-major_axis.y * ratio, major_axis.x * ratio);
        if full_ellipse_key(center, major_axis, minor, Affine2d::IDENTITY) != ref_key {
            return None;
        }
        let sweep = if ccw {
            ccw_sweep(start_param, end_param)
        } else {
            ccw_sweep(end_param, start_param)
        };
        raw_sweep += sweep;
        if sweep >= TAU - 1e-6 {
            intervals.push((0.0, TAU));
            continue;
        }
        let at = |s: f64| {
            Point::new(
                center.x + s.cos() * major_axis.x + s.sin() * minor.x,
                center.y + s.cos() * major_axis.y + s.sin() * minor.y,
            )
        };
        let mid_s = if ccw {
            start_param + sweep * 0.5
        } else {
            start_param - sweep * 0.5
        };
        let (a, b, m) = (
            param_of(at(start_param)),
            param_of(at(end_param)),
            param_of(at(mid_s)),
        );
        // Pick the arc between `a` and `b` that contains `m`.
        let (lo, hi) = if ccw_sweep(a, m) <= ccw_sweep(a, b) + 1e-6 {
            (a, b)
        } else {
            (b, a)
        };
        if lo <= hi {
            intervals.push((lo, hi));
        } else {
            intervals.push((lo, TAU));
            intervals.push((0.0, hi));
        }
    }
    if raw_sweep > TAU + 1e-4 {
        return None;
    }
    intervals.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut covered = 0.0;
    let mut cur: Option<(f64, f64)> = None;
    for (lo, hi) in intervals {
        match cur {
            Some((c_lo, c_hi)) if lo <= c_hi + 1e-5 => cur = Some((c_lo, c_hi.max(hi))),
            Some((c_lo, c_hi)) => {
                covered += c_hi - c_lo;
                cur = Some((lo, hi));
            }
            None => cur = Some((lo, hi)),
        }
    }
    if let Some((c_lo, c_hi)) = cur {
        covered += c_hi - c_lo;
    }
    (covered >= TAU - 1e-5).then(|| full_ellipse_key(c0, u0, v0, xform))
}

fn full_ellipse_key(center: Point, local_u: Point, local_v: Point, xform: Affine2d) -> OutlineKey {
    let linear =
        |p: Point| Point::new(xform.a * p.x + xform.b * p.y, xform.c * p.x + xform.d * p.y);
    let q = |v: f64| (v / GRID).round() as i64;
    let c = xform.apply(center);
    let (u, v) = (linear(local_u), linear(local_v));
    let mxx = u.x * u.x + v.x * v.x;
    let mxy = u.x * u.y + v.x * v.y;
    let myy = u.y * u.y + v.y * v.y;
    let trace = mxx + myy;
    let delta = mxx - myy;
    let disc = delta.hypot(2.0 * mxy);
    let a = ((trace + disc) * 0.5).max(0.0).sqrt();
    let b = ((trace - disc) * 0.5).max(0.0).sqrt();
    // `(a - b) * (cos 2θ, sin 2θ)` = `(mxx - myy, 2 mxy) / (a + b)`: smooth, 0/π-free, reflection-symmetric.
    let scale = a + b;
    let (c2, s2) = if scale > GRID {
        (delta / scale, (2.0 * mxy) / scale)
    } else {
        (0.0, 0.0)
    };
    OutlineKey::FullEllipse([q(c.x), q(c.y), q(a), q(b), q(c2), q(s2)])
}

fn path_key(local_verts: &[(Point, f64)], closed: bool, xform: Affine2d) -> OutlineKey {
    if closed {
        let mut local = local_verts.to_vec();
        while local.len() > 1 && local[0].0.dist(local[local.len() - 1].0) <= GRID {
            local.pop();
        }
        if let Some((c, r)) = full_circle(&local) {
            return full_ellipse_key(c, Point::new(r, 0.0), Point::new(0.0, r), xform);
        }
    }
    let path = diff::Path::new(local_verts, closed, xform);
    let (mut verts, closed) = (path.verts, path.closed);
    if closed {
        while verts.len() > 1 && verts[0].0.dist(verts[verts.len() - 1].0) <= GRID {
            verts.pop();
        }
    } else if let Some(last) = verts.last_mut() {
        last.1 = 0.0;
    }
    let starts = if closed { verts.len() } else { 1 };
    let least_ring = |verts: &[(Point, f64)]| {
        let ring: Vec<_> = verts
            .iter()
            .map(|&(p, bulge)| [p.x, p.y, bulge].map(|v| (v / GRID).round() as i64))
            .collect();
        let twice = [ring.as_slice(), &ring].concat();
        let rotations = (0..starts).map(|i| &twice[i..i + ring.len()]);
        rotations.min().unwrap_or_default().to_vec()
    };
    let reversed = geom::reverse_polyline(&verts, closed);
    OutlineKey::Path(closed, least_ring(&verts).min(least_ring(&reversed)))
}

/// Center and radius when the arcs of a closed path make up one circle.
fn full_circle(verts: &[(Point, f64)]) -> Option<(Point, f64)> {
    let mut circle: Option<(Point, f64)> = None;
    let mut sweep = 0.0;
    for (i, &(a, bulge)) in verts.iter().enumerate() {
        if bulge == 0.0 {
            return None;
        }
        let b = verts[(i + 1) % verts.len()].0;
        let (dx, dy, k) = (b.x - a.x, b.y - a.y, (1.0 - bulge * bulge) / (4.0 * bulge));
        let center = Point::new(a.x + dx / 2.0 - dy * k, a.y + dy / 2.0 + dx * k);
        let (c, _) = *circle.get_or_insert((center, a.dist(center)));
        if c.dist(center) > GRID {
            return None;
        }
        sweep += 4.0 * bulge.atan();
    }
    circle.filter(|_| (sweep.abs() - 2.0 * PI).abs() < 1e-6)
}

/// Compute quantity delta between two takeoff reports (converting `old` to `new.out_unit` if needed).
pub fn diff_takeoff(old: &TakeoffReport, new: &TakeoffReport) -> TakeoffDiff {
    let lin_scale = old.out_unit.scale_to(new.out_unit);
    let area_scale = lin_scale * lin_scale;

    let mut counts: BTreeMap<(&SmolStr, &SmolStr), (usize, usize)> = BTreeMap::new();
    for b in &old.blocks {
        counts.entry((&b.block_name, &b.layer)).or_default().0 = b.count;
    }
    for b in &new.blocks {
        counts.entry((&b.block_name, &b.layer)).or_default().1 = b.count;
    }

    // `(length, area)` of the old and new side.
    type Quantities = (f64, f64);
    let mut quantities: BTreeMap<&SmolStr, (Quantities, Quantities)> = BTreeMap::new();
    for l in &old.layers {
        quantities.entry(&l.layer).or_default().0 =
            (l.total_length * lin_scale, l.total_area * area_scale);
    }
    for l in &new.layers {
        quantities.entry(&l.layer).or_default().1 = (l.total_length, l.total_area);
    }

    TakeoffDiff {
        old_file: old.file.clone(),
        new_file: new.file.clone(),
        out_unit: new.out_unit,
        blocks: counts
            .into_iter()
            .map(
                |((block_name, layer), (old_count, new_count))| BlockDeltaRow {
                    block_name: block_name.clone(),
                    layer: layer.clone(),
                    old_count,
                    new_count,
                    delta: new_count as i64 - old_count as i64,
                },
            )
            .collect(),
        layers: quantities
            .into_iter()
            .map(
                |(layer, ((old_length, old_area), (new_length, new_area)))| LayerDeltaRow {
                    layer: layer.clone(),
                    old_length,
                    new_length,
                    delta_length: new_length - old_length,
                    old_area,
                    new_area,
                    delta_area: new_area - old_area,
                },
            )
            .collect(),
        delta_block_instances: new.total_block_instances as i64 - old.total_block_instances as i64,
        delta_length: new.total_length - old.total_length * lin_scale,
        delta_area: new.total_area - old.total_area * area_scale,
    }
}

const SUMMARY_ID: u32 = 1;
const BLOCKS_ID: u32 = 2;
const LAYERS_ID: u32 = 3;
const DELTA_ID: u32 = 4;
const CHANGES_ID: u32 = 5;

const COUNT_FMT: &str = "#,##0";
const QUANTITY_FMT: &str = "#,##0.000";
const NAME_WIDTH: f64 = 32.0;
const NUMBER_WIDTH: f64 = 20.0;

/// One table with its header on row 1; the TOTAL row, when present, is the last of `rows`.
struct Table {
    sheet_id: u32,
    first_col: u32,
    cols: Vec<Column>,
    rows: Vec<Vec<EditValue>>,
    has_total: bool,
}

struct Column {
    header: String,
    width: f64,
    num_fmt: Option<&'static str>,
}

fn name_col(header: &str) -> Column {
    Column {
        header: header.to_owned(),
        width: NAME_WIDTH,
        num_fmt: None,
    }
}

fn number_col(header: impl Into<String>, num_fmt: &'static str) -> Column {
    Column {
        header: header.into(),
        width: NUMBER_WIDTH,
        num_fmt: Some(num_fmt),
    }
}

fn text(s: &str) -> EditValue {
    EditValue::Text(s.to_owned())
}

fn int(n: usize) -> EditValue {
    EditValue::Number(n as f64)
}

fn range(row0: u32, col0: u32, row1: u32, col1: u32) -> CellRange {
    CellRange {
        start: CellCoord {
            row: row0,
            col: col0,
        },
        end: CellCoord {
            row: row1,
            col: col1,
        },
    }
}

impl Table {
    fn last_row(&self) -> u32 {
        self.rows.len() as u32 + 1
    }

    fn last_col(&self) -> u32 {
        self.first_col + self.cols.len() as u32 - 1
    }

    fn push_values(self, edits: &mut Vec<XlsxEdit>) {
        let header = self
            .cols
            .into_iter()
            .map(|c| EditValue::Text(c.header))
            .collect();
        for (row, values) in (1..).zip(std::iter::once(header).chain(self.rows)) {
            for (col, value) in (self.first_col..).zip(values) {
                edits.push(XlsxEdit::Set {
                    sheet_id: self.sheet_id,
                    coord: CellCoord { row, col },
                    value,
                });
            }
        }
    }

    fn push_formats(&self, edits: &mut Vec<XlsxEdit>) {
        let sheet_id = self.sheet_id;
        let (first_col, last_col, last_row) = (self.first_col, self.last_col(), self.last_row());
        edits.push(XlsxEdit::Format {
            sheet_id,
            range: range(1, first_col, 1, last_col),
            patch: StylePatch {
                bold: PatchField::Set(true),
                fill_color: PatchField::Set(StyleColor::Rgb("FFDDEBF7".to_owned())),
                border_bottom: PatchField::Set(thin_edge()),
                ..StylePatch::default()
            },
        });
        for (col, column) in (first_col..).zip(&self.cols) {
            edits.push(XlsxEdit::Columns(AxisEdit::Resize {
                sheet_id,
                start: col,
                end: col,
                size: column.width,
            }));
            if let Some(num_fmt) = column.num_fmt
                && last_row >= 2
            {
                edits.push(num_format(sheet_id, range(2, col, last_row, col), num_fmt));
            }
        }
        if self.has_total {
            edits.push(XlsxEdit::Format {
                sheet_id,
                range: range(last_row, first_col, last_row, last_col),
                patch: StylePatch {
                    bold: PatchField::Set(true),
                    border_top: PatchField::Set(thin_edge()),
                    border_bottom: PatchField::Set(thin_edge()),
                    ..StylePatch::default()
                },
            });
        }
    }
}

fn thin_edge() -> BorderEdge {
    BorderEdge {
        style: BorderLineStyle::Thin,
        color: None,
    }
}

fn num_format(sheet_id: u32, range: CellRange, num_fmt: &str) -> XlsxEdit {
    XlsxEdit::Format {
        sheet_id,
        range,
        patch: StylePatch {
            num_fmt: PatchField::Set(num_fmt.to_owned()),
            ..StylePatch::default()
        },
    }
}

fn summary_table(report: &TakeoffReport) -> Table {
    let unit = report.out_unit.short_name();
    let unique_blocks = report
        .blocks
        .chunk_by(|a, b| a.block_name == b.block_name)
        .count();
    let row = |label: &str, value: EditValue| vec![text(label), value];
    Table {
        sheet_id: SUMMARY_ID,
        first_col: 1,
        cols: vec![
            name_col("Item"),
            Column {
                width: 48.0,
                ..name_col("Value")
            },
        ],
        rows: vec![
            row("File", text(&report.file)),
            row("Input Unit", text(report.input_unit.short_name())),
            row(
                "Unit Assumed",
                text(if report.unit_assumed { "Yes" } else { "No" }),
            ),
            row("Output Unit", text(unit)),
            row("Total Block Instances", int(report.total_block_instances)),
            row(
                &format!("Total Length ({unit})"),
                EditValue::Number(report.total_length),
            ),
            row(
                &format!("Total Area ({unit}^2)"),
                EditValue::Number(report.total_area),
            ),
            row("Unique Blocks", int(unique_blocks)),
            row("Active Layers", int(report.layers.len())),
        ],
        has_total: false,
    }
}

fn blocks_table(report: &TakeoffReport) -> Table {
    let mut rows: Vec<_> = report
        .blocks
        .iter()
        .map(|b| vec![text(&b.block_name), text(&b.layer), int(b.count)])
        .collect();
    rows.push(vec![
        text("TOTAL"),
        text(""),
        int(report.total_block_instances),
    ]);
    Table {
        sheet_id: BLOCKS_ID,
        first_col: 1,
        cols: vec![
            name_col("Block Name"),
            name_col("Layer"),
            number_col("Count", COUNT_FMT),
        ],
        rows,
        has_total: true,
    }
}

fn layers_table(report: &TakeoffReport) -> Table {
    let unit = report.out_unit.short_name();
    let row = |label: &str, entities: usize, quantities: [f64; 4]| {
        let mut row = vec![text(label), int(entities)];
        row.extend(quantities.map(EditValue::Number));
        row
    };
    let layers = &report.layers;
    let mut rows: Vec<_> = layers
        .iter()
        .map(|l| {
            let quantities = [
                l.total_length,
                l.closed_polyline_area,
                l.hatch_area,
                l.total_area,
            ];
            row(&l.layer, l.entity_count, quantities)
        })
        .collect();
    rows.push(row(
        "TOTAL",
        layers.iter().map(|l| l.entity_count).sum(),
        [
            report.total_length,
            layers.iter().map(|l| l.closed_polyline_area).sum(),
            layers.iter().map(|l| l.hatch_area).sum(),
            report.total_area,
        ],
    ));
    Table {
        sheet_id: LAYERS_ID,
        first_col: 1,
        cols: vec![
            name_col("Layer"),
            number_col("Entities", COUNT_FMT),
            number_col(format!("Length ({unit})"), QUANTITY_FMT),
            Column {
                width: 28.0,
                ..number_col(format!("Polyline/Shape Area ({unit}^2)"), QUANTITY_FMT)
            },
            number_col(format!("Hatch Area ({unit}^2)"), QUANTITY_FMT),
            number_col(format!("Total Area ({unit}^2)"), QUANTITY_FMT),
        ],
        rows,
        has_total: true,
    }
}

/// Block and layer deltas side by side, so one frozen header row serves both.
fn delta_tables(delta: &TakeoffDiff) -> [Table; 2] {
    let unit = delta.out_unit.short_name();
    let mut block_rows: Vec<_> = delta
        .blocks
        .iter()
        .map(|b| {
            vec![
                text(&b.block_name),
                text(&b.layer),
                int(b.old_count),
                int(b.new_count),
                EditValue::Number(b.delta as f64),
            ]
        })
        .collect();
    block_rows.push(vec![
        text("TOTAL"),
        text(""),
        int(delta.blocks.iter().map(|b| b.old_count).sum()),
        int(delta.blocks.iter().map(|b| b.new_count).sum()),
        EditValue::Number(delta.delta_block_instances as f64),
    ]);
    let blocks = Table {
        sheet_id: DELTA_ID,
        first_col: 1,
        cols: vec![
            name_col("Block"),
            name_col("Layer"),
            number_col("Old", COUNT_FMT),
            number_col("New", COUNT_FMT),
            number_col("Delta", COUNT_FMT),
        ],
        rows: block_rows,
        has_total: true,
    };

    let row = |label: &str, quantities: [f64; 6]| {
        let mut row = vec![text(label)];
        row.extend(quantities.map(EditValue::Number));
        row
    };
    let layers = &delta.layers;
    let mut layer_rows: Vec<_> = layers
        .iter()
        .map(|l| {
            let quantities = [
                l.old_length,
                l.new_length,
                l.delta_length,
                l.old_area,
                l.new_area,
                l.delta_area,
            ];
            row(&l.layer, quantities)
        })
        .collect();
    layer_rows.push(row(
        "TOTAL",
        [
            layers.iter().map(|l| l.old_length).sum(),
            layers.iter().map(|l| l.new_length).sum(),
            delta.delta_length,
            layers.iter().map(|l| l.old_area).sum(),
            layers.iter().map(|l| l.new_area).sum(),
            delta.delta_area,
        ],
    ));
    let quantity_col =
        |name: &str, unit: &str| number_col(format!("{name} ({unit})"), QUANTITY_FMT);
    let area_unit = format!("{unit}^2");
    let layers = Table {
        sheet_id: DELTA_ID,
        first_col: blocks.last_col() + 2,
        cols: vec![
            name_col("Layer"),
            quantity_col("Old Len", unit),
            quantity_col("New Len", unit),
            quantity_col("Delta Len", unit),
            quantity_col("Old Area", &area_unit),
            quantity_col("New Area", &area_unit),
            quantity_col("Delta Area", &area_unit),
        ],
        rows: layer_rows,
        has_total: true,
    };
    [blocks, layers]
}

fn changes_table(changes: &[TextChange]) -> Table {
    let row = |c: &TextChange| {
        vec![
            c.cluster_id.map_or_else(|| text(""), int),
            text(&c.kind),
            text(&c.layer),
            text(c.old_text.as_deref().unwrap_or_default()),
            text(c.new_text.as_deref().unwrap_or_default()),
            EditValue::Number(c.x),
            EditValue::Number(c.y),
        ]
    };
    Table {
        sheet_id: CHANGES_ID,
        first_col: 1,
        cols: vec![
            number_col("Cluster", COUNT_FMT),
            name_col("Kind"),
            name_col("Layer"),
            name_col("Old"),
            name_col("New"),
            number_col("X", QUANTITY_FMT),
            number_col("Y", QUANTITY_FMT),
        ],
        rows: changes.iter().map(row).collect(),
        has_total: false,
    }
}

/// Write a styled `.xlsx` workbook via `bitefoundry-xlsx v0.20.3` 3-phase batching.
/// Produces 3 sheets (`Summary`, `Blocks`, `Layers_Length_Area`) or 4 sheets (`Summary_Delta`)
/// when `delta` is `Some`. An existing `dst` is replaced only if it is a readable workbook.
#[cfg(not(target_arch = "wasm32"))]
pub fn write_takeoff_xlsx(
    report: &TakeoffReport,
    delta: Option<&TakeoffDiff>,
    dst: &Path,
) -> Result<()> {
    write_workbook(report, delta, None, dst)
}

/// [`write_takeoff_xlsx`] with `delta`, plus a `Changes` sheet listing text and dimension `changes`.
#[cfg(not(target_arch = "wasm32"))]
pub fn write_diff_xlsx(
    report: &TakeoffReport,
    delta: &TakeoffDiff,
    changes: &[TextChange],
    dst: &Path,
) -> Result<()> {
    write_workbook(report, Some(delta), Some(changes), dst)
}

/// [`write_takeoff_xlsx`] as the bytes of the workbook.
pub fn takeoff_xlsx_bytes(report: &TakeoffReport, delta: Option<&TakeoffDiff>) -> Result<Vec<u8>> {
    workbook_bytes(report, delta, None)
}

/// [`write_diff_xlsx`] as the bytes of the workbook.
pub fn diff_xlsx_bytes(
    report: &TakeoffReport,
    delta: &TakeoffDiff,
    changes: &[TextChange],
) -> Result<Vec<u8>> {
    workbook_bytes(report, Some(delta), Some(changes))
}

#[cfg(not(target_arch = "wasm32"))]
fn write_workbook(
    report: &TakeoffReport,
    delta: Option<&TakeoffDiff>,
    changes: Option<&[TextChange]>,
    dst: &Path,
) -> Result<()> {
    if dst.exists() {
        XlsxWorkbook::open(dst).with_context(|| {
            format!(
                "not overwriting {}: it is not a readable .xlsx workbook",
                dst.display()
            )
        })?;
    } else if let Some(parent) = dst.parent() {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("cannot create directory {}", parent.display()))?;
    }
    let (workbook, styling) = build_workbook(report, delta, changes)?;
    workbook
        .apply_edits_save(dst, &styling, EditOptions::default())
        .with_context(|| format!("cannot save {}", dst.display()))?;
    Ok(())
}

fn workbook_bytes(
    report: &TakeoffReport,
    delta: Option<&TakeoffDiff>,
    changes: Option<&[TextChange]>,
) -> Result<Vec<u8>> {
    let (workbook, styling) = build_workbook(report, delta, changes)?;
    let (bytes, _) = workbook.apply_edits_bytes(&styling, EditOptions::default())?;
    Ok(bytes)
}

/// The workbook with its sheets and values, and the styling edits that finish it.
fn build_workbook(
    report: &TakeoffReport,
    delta: Option<&TakeoffDiff>,
    changes: Option<&[TextChange]>,
) -> Result<(XlsxWorkbook, Vec<XlsxEdit>)> {
    let mut tables = vec![
        summary_table(report),
        blocks_table(report),
        layers_table(report),
    ];
    let mut structure = vec![
        XlsxEdit::Sheet(SheetEdit::Rename {
            sheet_id: SUMMARY_ID,
            new_name: "Summary".to_owned(),
        }),
        add_sheet("Blocks", BLOCKS_ID),
        add_sheet("Layers_Length_Area", LAYERS_ID),
    ];
    if let Some(delta) = delta {
        tables.extend(delta_tables(delta));
        structure.push(add_sheet("Summary_Delta", DELTA_ID));
    }
    if let Some(changes) = changes {
        tables.push(changes_table(changes));
        structure.push(add_sheet("Changes", CHANGES_ID));
    }

    let mut styling = Vec::new();
    for table in &tables {
        table.push_formats(&mut styling);
    }
    // The Summary value column mixes text, counts, and quantities.
    styling.extend([
        num_format(SUMMARY_ID, range(6, 2, 6, 2), COUNT_FMT),
        num_format(SUMMARY_ID, range(7, 2, 8, 2), QUANTITY_FMT),
        num_format(SUMMARY_ID, range(9, 2, 10, 2), COUNT_FMT),
    ]);
    for sheet_id in BLOCKS_ID..=structure.len() as u32 {
        styling.push(XlsxEdit::Freeze(PaneEdit::Freeze {
            sheet_id,
            rows: 1,
            cols: 0,
        }));
    }
    let mut values = Vec::new();
    for table in tables {
        table.push_values(&mut values);
    }

    let opts = EditOptions::default();
    let mut workbook = XlsxWorkbook::create_blank()?;
    workbook.apply_in_memory(&structure, &CalcDiff::default(), opts)?;
    workbook.apply_in_memory(&values, &CalcDiff::default(), opts)?;
    Ok((workbook, styling))
}

fn add_sheet(name: &str, sheet_id: u32) -> XlsxEdit {
    XlsxEdit::Sheet(SheetEdit::Add {
        name: name.to_owned(),
        after_sheet_id: None,
        sheet_id: Some(sheet_id),
    })
}

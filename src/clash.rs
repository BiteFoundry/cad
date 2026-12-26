//! Multi-discipline 2D CAD clash detection & coordination RFI (`v0.22` Track W1-ClashRfi).

use std::collections::{BTreeMap, BTreeSet};

use anyhow::{Result, ensure};
use bitefoundry_xlsx::EditValue::Number;
use serde::{Deserialize, Serialize};

use crate::clip_poly::point_in_polygon;
use crate::edit::{self, EditOp};
use crate::geom::{clip_segment, midpoint};
use crate::lint::Severity;
use crate::model::{CadEntity, Drawing, EffectiveStyle, EntityKind, Unit};
use crate::report::ReportLang;
use crate::spatial::{
    Aabb, Affine2d, FlatBvh, InsertGrid, Point, resolve_effective_style, walk_all_leaves,
};
use crate::takeoff::{self, Column, QUANTITY_FMT, Table, int, name_col, number_col, text};

use Discipline::*;

pub const PRECHECK_NOTICE_EN: &str = "First-pass geometric coordination check; final code and engineering sign-off requires the responsible licensed engineer.";
pub const PRECHECK_NOTICE_KO: &str =
    "1차 사전 간섭 검토 결과입니다. 인허가·시공 최종 확인은 해당 분야 건축사·기술사가 검토하세요.";

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Discipline {
    Arch,
    Struct,
    Mech,
    Elec,
    Fire,
    Insul,
    Other,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ClashSource {
    Base,
    Overlay,
    Cross,
}

#[derive(Debug, Clone, Serialize)]
pub struct ClashEntityRef {
    pub source: ClashSource,
    pub handle: String,
    pub layer: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ClashOptions {
    pub cluster_radius_mm: f64,
    pub damper_search_mm: f64,
    pub elec_wet_clearance_mm: f64,
    pub fire_closure_tol_mm: f64,
    pub insul_gap_tol_mm: f64,
    /// When `Some(d)` in two-drawing mode, overrides auto layer classification for ALL visible overlay entities.
    pub overlay_discipline: Option<Discipline>,
    pub rules: Vec<String>,
}

impl Default for ClashOptions {
    fn default() -> Self {
        Self {
            cluster_radius_mm: 500.0,
            damper_search_mm: 600.0,
            elec_wet_clearance_mm: 300.0,
            fire_closure_tol_mm: 10.0,
            insul_gap_tol_mm: 50.0,
            overlay_discipline: None,
            rules: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct ClashFinding {
    pub id: usize,
    pub rule: &'static str,
    pub severity: Severity,
    pub source: ClashSource,
    pub disciplines: [Discipline; 2],
    pub target_trade: Discipline,
    pub point: [f64; 2],
    pub bbox: Aabb,
    pub hit_count: usize,
    pub layers: Vec<String>,
    pub handles: Vec<String>,
    pub entities: Vec<ClashEntityRef>,
    pub detail: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct ClashSummary {
    pub errors: usize,
    pub warnings: usize,
    pub infos: usize,
    pub total: usize,
    pub by_rule: BTreeMap<String, usize>,
    pub by_trade: BTreeMap<String, usize>,
    pub disciplines_present: Vec<Discipline>,
    pub overlay_disjoint: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct ClashReport {
    pub file: String,
    pub overlay_file: Option<String>,
    pub unit: Unit,
    pub notice: &'static str,
    pub summary: ClashSummary,
    pub findings: Vec<ClashFinding>,
}

const STRUCT: &str = "mep-struct-clash";
const ZONE: &str = "fire-zone-unclosed";
const PENETRATION: &str = "mep-fire-penetration";
const WET: &str = "elec-wet-clash";
const GAP: &str = "insul-gap";

impl ClashOptions {
    fn validate(&self) -> Result<()> {
        for (field, value) in [
            ("cluster_radius_mm", self.cluster_radius_mm),
            ("damper_search_mm", self.damper_search_mm),
            ("elec_wet_clearance_mm", self.elec_wet_clearance_mm),
            ("fire_closure_tol_mm", self.fire_closure_tol_mm),
            ("insul_gap_tol_mm", self.insul_gap_tol_mm),
        ] {
            ensure!(
                value.is_finite() && value >= 0.0,
                "{field} must be finite and non-negative"
            );
        }
        for rule in &self.rules {
            ensure!(
                [STRUCT, ZONE, PENETRATION, WET, GAP].contains(&rule.as_str()),
                "unknown clash rule: {rule}"
            );
        }
        Ok(())
    }

    fn enabled(&self, rule: &str) -> bool {
        self.rules.is_empty() || self.rules.iter().any(|id| id == rule)
    }
}

fn contains(s: &str, words: &[&str]) -> bool {
    words.iter().any(|word| s.contains(word))
}

fn wet_pipe(s: &str) -> bool {
    s.starts_with("P-") || contains(s, &["SAN", "PLUMB", "위생", "급수", "배수", "오수", "배관"])
}

fn opening(s: &str) -> bool {
    contains(s, &["DOOR", "WIND", "문", "창"])
}

fn damper(s: &str) -> bool {
    contains(
        s,
        &["FD", "FSD", "DAMPER", "FIRESTOP", "방화댐퍼", "방화충진"],
    )
}

impl Discipline {
    pub fn from_layer(layer: &str) -> Self {
        let s = layer.to_ascii_uppercase();
        if s.starts_with("F-") || contains(&s, &["FIRE", "소방", "방화", "스프링클러", "소화"])
        {
            Fire
        } else if s.starts_with("E-")
            || contains(&s, &["ELEC", "LIGHT", "POWER", "PANEL", "TRAY"])
            || contains(&s, &["전기", "배선", "전등", "전열", "분전반"])
        {
            Elec
        } else if s.starts_with("M-")
            || wet_pipe(&s)
            || contains(&s, &["HVAC", "DUCT", "PIPE", "기계", "설비", "덕트"])
        {
            Mech
        } else if s.starts_with("S-")
            || contains(&s, &["STRC", "COL", "BEAM", "FOOT", "구조", "기둥", "보"])
        {
            Struct
        } else if contains(&s, &["INSUL", "THERM", "단열", "친환경"]) {
            Insul
        } else if s.starts_with("A-")
            || opening(&s)
            || contains(&s, &["WALL", "STAIR", "건축", "벽"])
        {
            Arch
        } else {
            Other
        }
    }
}

struct Shape {
    entity: ClashEntityRef,
    trade: Discipline,
    bbox: Aabb,
    points: Vec<Point>,
    closed: bool,
    zone: bool,
    wet: bool,
}

impl Shape {
    fn segments(&self) -> impl Iterator<Item = [Point; 2]> + '_ {
        self.points.array_windows::<2>().copied()
    }
}

#[derive(Default)]
struct Sheet {
    shapes: Vec<Shape>,
    dampers: Vec<Point>,
    openings: Vec<Aabb>,
    trades: BTreeSet<Discipline>,
}

impl Sheet {
    fn collect(
        drawing: &Drawing,
        source: ClashSource,
        scale: f64,
        force: Option<Discipline>,
    ) -> Self {
        let mut sheet = Sheet::default();
        let mm = Unit::Millimeters.scale_to(drawing.unit);
        let units = Affine2d {
            a: scale,
            d: scale,
            ..Affine2d::IDENTITY
        };
        let mut labels = Vec::new();
        walk_all_leaves(drawing, &mut |leaf| {
            if !leaf.style.visible {
                return;
            }
            let bbox = units.apply_aabb(leaf.world_bbox);
            let kind = &leaf.entity.kind;
            if let EntityKind::Text { content, .. } = kind {
                let s = content.to_ascii_uppercase();
                if damper(&s) {
                    sheet.dampers.push(midpoint(bbox));
                }
                if contains(&s, &["화장실", "욕실", "BATH", "WC", "RESTROOM"]) {
                    labels.push(midpoint(bbox));
                }
                return;
            }
            let layer = &leaf.style.layer;
            let trade = force.unwrap_or_else(|| Discipline::from_layer(layer));
            let key = layer.to_ascii_uppercase();
            if trade == Arch && opening(&key) {
                sheet.openings.push(bbox);
            }
            let Some((mut points, closed)) =
                crate::render::flatten_curve(kind, leaf.xform, 5.0 * mm, &mut Vec::new())
            else {
                return;
            };
            if points.len() < 2 || (trade == Other && !closed) {
                return;
            }
            for p in &mut points {
                *p = units.apply(*p);
            }
            if closed && points.first() != points.last() {
                points.push(points[0]);
            }
            sheet.shapes.push(Shape {
                entity: ClashEntityRef {
                    source,
                    handle: format!("{:X}", edit::edit_pick_handle(&leaf)),
                    layer: layer.to_string(),
                },
                trade,
                bbox,
                points,
                closed,
                zone: trade == Fire
                    && contains(&key, &["F-ZONE", "FIRE-WALL", "방화구획", "방화벽"]),
                wet: trade == Mech && wet_pipe(&key),
            });
        });
        sheet.shapes.retain_mut(|s| {
            if s.closed
                && matches!(s.trade, Arch | Other)
                && labels.iter().any(|&p| {
                    s.bbox.intersects(Aabb::from_point(p)) && point_in_polygon(p, &s.points)
                })
            {
                s.wet = true;
                if s.trade == Other && force.is_none() {
                    s.trade = Arch;
                }
            }
            s.trade != Other
        });
        sheet.inserts(
            drawing,
            &drawing.entities,
            units,
            None,
            &mut Vec::new(),
            (source, force),
        );
        sheet.trades.extend(sheet.shapes.iter().map(|s| s.trade));
        sheet
    }

    // INSERTs have no leaf of their own. Keep the outer handle and each cell's actual anchor.
    fn inserts(
        &mut self,
        drawing: &Drawing,
        entities: &[CadEntity],
        parent_xform: Affine2d,
        parent: Option<(&EffectiveStyle, u64)>,
        path: &mut Vec<u32>,
        (source, force): (ClashSource, Option<Discipline>),
    ) {
        for entity in entities.iter().filter(|e| e.visible) {
            let Some(grid) = InsertGrid::new(&entity.kind, &drawing.blocks, parent_xform) else {
                continue;
            };
            let style = resolve_effective_style(drawing, &entity.style, parent.map(|p| p.0));
            if !style.visible || path.contains(&grid.block_idx) {
                continue;
            }
            let block = &drawing.blocks[grid.block_idx as usize];
            let name = block.name.to_ascii_uppercase();
            let handle = parent.map_or(entity.handle, |p| p.1);
            let trade = force.unwrap_or_else(|| Discipline::from_layer(&style.layer));
            let layer = style.layer.to_ascii_uppercase();
            path.push(grid.block_idx);
            for (col, row) in
                (0..grid.rows).flat_map(|row| (0..grid.cols).map(move |col| (col, row)))
            {
                let cell = grid.cell_xform(col, row);
                let anchor = cell.apply(block.base_point);
                if damper(&name) {
                    self.dampers.push(anchor);
                }
                if trade == Arch && (opening(&layer) || opening(&name)) {
                    self.openings.push(
                        block
                            .local_bbox
                            .map_or(Aabb::from_point(anchor), |b| cell.apply_aabb(b)),
                    );
                }
                let wet = trade == Mech && wet_pipe(&layer);
                if trade == Elec || wet {
                    self.shapes.push(Shape {
                        entity: ClashEntityRef {
                            source,
                            handle: format!("{handle:X}"),
                            layer: style.layer.to_string(),
                        },
                        trade,
                        bbox: Aabb::from_point(anchor),
                        points: vec![anchor, anchor],
                        closed: false,
                        zone: false,
                        wet,
                    });
                }
                self.inserts(
                    drawing,
                    &block.entities,
                    cell,
                    Some((&style, handle)),
                    path,
                    (source, force),
                );
            }
            path.pop();
        }
    }

    fn extent(&self, margin: f64) -> Aabb {
        self.shapes
            .iter()
            .fold(Aabb::EMPTY, |b, s| b.union(s.bbox))
            .expand(margin)
    }
}

type Segment = [Point; 2];

fn bounds([a, b]: Segment) -> Aabb {
    Aabb::from_point(a).union(Aabb::from_point(b))
}

fn seg_seg_intersection([a, b]: Segment, [c, d]: Segment) -> Option<Point> {
    let (rx, ry, sx, sy) = (b.x - a.x, b.y - a.y, d.x - c.x, d.y - c.y);
    let den = rx * sy - ry * sx;
    let (u, v) = (
        (c.x - a.x) * sy - (c.y - a.y) * sx,
        (c.x - a.x) * ry - (c.y - a.y) * rx,
    );
    if den == 0.0 {
        if u != 0.0 || v != 0.0 {
            return None;
        }
        let (p, q) = clip_segment(a, b, bounds([c, d]))?;
        return Some(midpoint(bounds([p, q])));
    }
    let t = u / den;
    ((0.0..=1.0).contains(&t) && (0.0..=1.0).contains(&(v / den)))
        .then(|| Point::new(a.x + t * rx, a.y + t * ry))
}

fn by_distance(a: &(f64, Point), b: &(f64, Point)) -> std::cmp::Ordering {
    a.0.total_cmp(&b.0)
        .then(a.1.x.total_cmp(&b.1.x))
        .then(a.1.y.total_cmp(&b.1.y))
}

// Also return the midpoint of the shortest connector for the RFI pin.
fn seg_seg_distance(ab: Segment, cd: Segment) -> (f64, Point) {
    if let Some(p) = seg_seg_intersection(ab, cd) {
        return (0.0, p);
    }
    let project = |p: Point, [a, b]: Segment| {
        let (x, y) = (b.x - a.x, b.y - a.y);
        let t = if a == b {
            0.0
        } else {
            (((p.x - a.x) * x + (p.y - a.y) * y) / (x * x + y * y)).clamp(0.0, 1.0)
        };
        let q = Point::new(a.x + t * x, a.y + t * y);
        (p.dist(q), midpoint(bounds([p, q])))
    };
    [
        project(ab[0], cd),
        project(ab[1], cd),
        project(cd[0], ab),
        project(cd[1], ab),
    ]
    .into_iter()
    .min_by(by_distance)
    .unwrap()
}

fn seg_hits_polygon(seg: Segment, polygon: &Shape) -> Option<Point> {
    let [a, b] = seg;
    if a == b {
        return point_in_polygon(a, &polygon.points).then_some(a);
    }
    crate::clip_poly::clip_segment_polygon(a, b, &polygon.points)
        .first()
        .map(|&(p, q)| midpoint(bounds([p, q])))
        .or_else(|| {
            polygon
                .segments()
                .find_map(|edge| seg_seg_intersection(seg, edge))
        })
}

struct Hit<'a> {
    rule: &'static str,
    a: &'a Shape,
    b: &'a Shape,
    bbox: Aabb,
}

impl Hit<'_> {
    fn key(&self) -> (&'static str, ClashSource, [Discipline; 2]) {
        let source = if self.a.entity.source == self.b.entity.source {
            self.a.entity.source
        } else {
            ClashSource::Cross
        };
        (self.rule, source, [self.a.trade, self.b.trade])
    }
}

// Directed join: only mechanical and electrical runs initiate pair queries.
fn pairs<'a>(
    left: &'a Sheet,
    right: &'a Sheet,
    opts: &ClashOptions,
    mm: f64,
    hits: &mut Vec<Hit<'a>>,
) {
    let index = FlatBvh::build(&right.shapes.iter().map(|s| s.bbox).collect::<Vec<_>>());
    let clearance = opts.elec_wet_clearance_mm * mm;
    let protected = |p: Point| {
        left.dampers
            .iter()
            .chain(&right.dampers)
            .any(|q| q.dist(p) <= opts.damper_search_mm * mm)
    };
    for a in left
        .shapes
        .iter()
        .filter(|s| matches!(s.trade, Mech | Elec))
    {
        let electrical = a.trade == Elec && opts.enabled(WET);
        for seg in a.segments() {
            let query = bounds(seg).expand(if electrical { clearance } else { 0.0 });
            index.query(query, 0.0, &mut |i| {
                let b = &right.shapes[i as usize];
                if !query.intersects(b.bbox) {
                    return;
                }
                let mut hit = |rule, p| {
                    hits.push(Hit {
                        rule,
                        a,
                        b,
                        bbox: Aabb::from_point(p),
                    })
                };
                if electrical && b.wet {
                    if b.trade == Arch {
                        if let Some(p) = seg_hits_polygon(seg, b) {
                            hit(WET, p);
                        }
                    } else if let Some((distance, p)) = b
                        .segments()
                        .map(|edge| seg_seg_distance(seg, edge))
                        .min_by(by_distance)
                        && distance <= clearance
                    {
                        hit(WET, p);
                    }
                } else if seg[0] != seg[1]
                    && a.trade == Mech
                    && b.trade == Struct
                    && opts.enabled(STRUCT)
                {
                    if b.closed {
                        if let Some(p) = seg_hits_polygon(seg, b) {
                            hit(STRUCT, p);
                        }
                    } else {
                        for p in b
                            .segments()
                            .filter_map(|edge| seg_seg_intersection(seg, edge))
                        {
                            hit(STRUCT, p);
                        }
                    }
                } else if seg[0] != seg[1] && b.zone && opts.enabled(PENETRATION) {
                    for p in b
                        .segments()
                        .filter_map(|edge| seg_seg_intersection(seg, edge))
                    {
                        if !protected(p) {
                            hit(PENETRATION, p);
                        }
                    }
                }
            });
        }
    }
}

// Union-find over true radial neighbors. BVH leaf buckets may include extra candidates.
fn components(
    points: &[Point],
    radius: f64,
    compatible: impl Fn(usize, usize) -> bool,
) -> Vec<Vec<usize>> {
    fn root(parent: &mut [usize], mut i: usize) -> usize {
        while i != parent[i] {
            parent[i] = parent[parent[i]];
            i = parent[i];
        }
        i
    }
    let boxes: Vec<_> = points.iter().copied().map(Aabb::from_point).collect();
    let index = FlatBvh::build(&boxes);
    let mut parent: Vec<_> = (0..points.len()).collect();
    for (i, bbox) in boxes.iter().enumerate() {
        index.query(bbox.expand(radius), 0.0, &mut |j| {
            let j = j as usize;
            if j < i && compatible(i, j) && points[i].dist(points[j]) <= radius {
                let (a, b) = (root(&mut parent, i), root(&mut parent, j));
                parent[a] = b;
            }
        });
    }
    let mut groups = BTreeMap::new();
    for i in 0..points.len() {
        groups
            .entry(root(&mut parent, i))
            .or_insert_with(Vec::new)
            .push(i);
    }
    groups.into_values().collect()
}

fn dead_ends<'a>(
    shapes: impl Iterator<Item = &'a Shape>,
    snap: f64,
) -> Vec<(Point, Point, &'a Shape)> {
    let mut ends = Vec::new();
    for s in shapes {
        for [a, b] in s.segments() {
            ends.extend([(a, b, s), (b, a, s)]);
        }
    }
    // Each incident edge contributes one endpoint, so a singleton is a dead end.
    let vertices: Vec<_> = ends.iter().map(|e| e.0).collect();
    components(&vertices, snap, |_, _| true)
        .into_iter()
        .filter(|group| group.len() == 1)
        .map(|group| ends[group[0]])
        .collect()
}

fn boundaries<'a>(sheet: &'a Sheet, opts: &ClashOptions, mm: f64, hits: &mut Vec<Hit<'a>>) {
    if opts.enabled(ZONE) {
        let zones = sheet.shapes.iter().filter(|s| s.zone);
        for (p, _, a) in dead_ends(zones, opts.fire_closure_tol_mm * mm) {
            hits.push(Hit {
                rule: ZONE,
                a,
                b: a,
                bbox: Aabb::from_point(p),
            });
        }
    }
    if !opts.enabled(GAP) {
        return;
    }
    let runs = sheet.shapes.iter().filter(|s| s.trade == Insul);
    let open = dead_ends(runs, 0.0);
    let boxes: Vec<_> = open.iter().map(|e| Aabb::from_point(e.0)).collect();
    let index = FlatBvh::build(&boxes);
    let facing = |p: Point, prev: Point, q: Point| {
        (p.x - prev.x) * (q.x - p.x) + (p.y - prev.y) * (q.y - p.y) > 0.0
    };
    let max_gap = 1200.0 * mm;
    let mut seen = BTreeSet::new();
    for (i, &(p, prev, a)) in open.iter().enumerate() {
        let mut nearest = None;
        index.query(boxes[i].expand(max_gap), 0.0, &mut |j| {
            let (q, next, _) = open[j as usize];
            if facing(p, prev, q) && facing(q, next, p) {
                let candidate = (p.dist(q), j as usize);
                if nearest.is_none_or(|n| candidate < n) {
                    nearest = Some(candidate);
                }
            }
        });
        if let Some((distance, j)) = nearest
            && distance > opts.insul_gap_tol_mm * mm
            && distance <= max_gap
            && seen.insert((i.min(j), i.max(j)))
        {
            let (q, _, b) = open[j];
            if !sheet
                .openings
                .iter()
                .any(|&bbox| clip_segment(p, q, bbox).is_some())
            {
                hits.push(Hit {
                    rule: GAP,
                    a,
                    b,
                    bbox: bounds([p, q]),
                });
            }
        }
    }
}

fn cluster(hits: &[Hit], radius: f64, paired: bool) -> Vec<ClashFinding> {
    let points: Vec<_> = hits.iter().map(|h| midpoint(h.bbox)).collect();
    let groups = components(&points, radius, |i, j| hits[i].key() == hits[j].key());
    let mut findings = Vec::with_capacity(groups.len());
    for group in groups {
        let (rule, source, disciplines) = hits[group[0]].key();
        let (severity, target_trade, detail) = match rule {
            STRUCT => (Severity::Error, Mech, "Mechanical run intersects structure"),
            ZONE => (Severity::Error, Fire, "Open fire compartment boundary"),
            PENETRATION => (
                Severity::Warning,
                Fire,
                "Compartment crossing without a nearby damper or firestop",
            ),
            WET => (
                Severity::Warning,
                Elec,
                "Electrical equipment or wiring near plumbing or in a wet room",
            ),
            GAP => (Severity::Info, Insul, "Gap between insulation runs"),
            _ => unreachable!(),
        };
        let mut bbox = Aabb::EMPTY;
        let mut entities = BTreeMap::new();
        let mut layers = BTreeSet::new();
        let mut sum = Point::ZERO;
        for &i in &group {
            let h = &hits[i];
            bbox = bbox.union(h.bbox);
            sum.x += points[i].x;
            sum.y += points[i].y;
            for e in [&h.a.entity, &h.b.entity] {
                entities.entry((e.source, &e.handle)).or_insert(e);
                layers.insert(e.layer.clone());
            }
        }
        let n = group.len() as f64;
        let handles = entities
            .values()
            .map(|e| {
                if !paired {
                    return e.handle.clone();
                }
                let prefix = if e.source == ClashSource::Base {
                    "base"
                } else {
                    "overlay"
                };
                format!("{prefix}:{}", e.handle)
            })
            .collect();
        findings.push(ClashFinding {
            id: 0,
            rule,
            severity,
            source,
            disciplines,
            target_trade,
            point: [sum.x / n, sum.y / n],
            bbox,
            hit_count: group.len(),
            layers: layers.into_iter().collect(),
            handles,
            entities: entities.into_values().cloned().collect(),
            detail: detail.to_owned(),
        });
    }
    findings.sort_by(|a, b| {
        (a.severity, a.rule, a.source)
            .cmp(&(b.severity, b.rule, b.source))
            .then(a.point[0].total_cmp(&b.point[0]))
            .then(a.point[1].total_cmp(&b.point[1]))
            .then(a.disciplines.cmp(&b.disciplines))
            .then(a.layers.first().cmp(&b.layers.first()))
            .then(a.handles.first().cmp(&b.handles.first()))
    });
    for (i, f) in findings.iter_mut().enumerate() {
        f.id = i + 1;
    }
    findings
}

pub fn clash_single_drawing(
    drawing: &Drawing,
    file: &str,
    opts: &ClashOptions,
) -> Result<ClashReport> {
    check(drawing, file, None, opts)
}

pub fn clash_two_drawings(
    base: &Drawing,
    base_file: &str,
    overlay: &Drawing,
    overlay_file: &str,
    opts: &ClashOptions,
) -> Result<ClashReport> {
    check(base, base_file, Some((overlay, overlay_file)), opts)
}

fn check(
    base: &Drawing,
    file: &str,
    other: Option<(&Drawing, &str)>,
    opts: &ClashOptions,
) -> Result<ClashReport> {
    opts.validate()?;
    let mm = Unit::Millimeters.scale_to(base.unit);
    let margin = opts.elec_wet_clearance_mm.max(opts.damper_search_mm) * mm;
    let first = Sheet::collect(base, ClashSource::Base, 1.0, None);
    let second = other.map(|(overlay, _)| {
        Sheet::collect(
            overlay,
            ClashSource::Overlay,
            overlay.unit.scale_to(base.unit),
            opts.overlay_discipline,
        )
    });
    let overlay_disjoint = second
        .as_ref()
        .is_some_and(|s| !first.extent(margin).intersects(s.extent(margin)));
    let mut hits = Vec::new();
    boundaries(&first, opts, mm, &mut hits);
    let mut trades = first.trades.clone();
    if let Some(s) = &second
        && !overlay_disjoint
    {
        trades.extend(&s.trades);
        boundaries(s, opts, mm, &mut hits);
        pairs(&first, s, opts, mm, &mut hits);
        pairs(s, &first, opts, mm, &mut hits);
    } else {
        pairs(&first, &first, opts, mm, &mut hits);
    }
    let findings = cluster(&hits, opts.cluster_radius_mm * mm, other.is_some());
    let mut summary = ClashSummary {
        errors: 0,
        warnings: 0,
        infos: 0,
        total: findings.len(),
        by_rule: BTreeMap::new(),
        by_trade: BTreeMap::new(),
        disciplines_present: trades.into_iter().collect(),
        overlay_disjoint,
    };
    for f in &findings {
        match f.severity {
            Severity::Error => summary.errors += 1,
            Severity::Warning => summary.warnings += 1,
            Severity::Info => summary.infos += 1,
        }
        *summary.by_rule.entry(f.rule.to_owned()).or_default() += 1;
        *summary
            .by_trade
            .entry(format!("{:?}", f.target_trade).to_ascii_lowercase())
            .or_default() += 1;
    }
    Ok(ClashReport {
        file: file.to_owned(),
        overlay_file: other.map(|(_, name)| name.to_owned()),
        unit: base.unit,
        notice: PRECHECK_NOTICE_EN,
        summary,
        findings,
    })
}

pub fn clash_xlsx_bytes_with_lang(report: &ClashReport, lang: ReportLang) -> Result<Vec<u8>> {
    let t = |en: &'static str, ko: &'static str| lang.pick(en, ko);
    let n = &report.summary;
    let mut rows = vec![vec![text(t("File", "파일")), text(&report.file)]];
    if let Some(file) = &report.overlay_file {
        rows.push(vec![text(t("Overlay File", "중첩 파일")), text(file)]);
    }
    rows.extend([
        vec![text(t("Unit", "단위")), text(report.unit.short_name())],
        vec![
            text(t("Notice", "안내")),
            text(t(PRECHECK_NOTICE_EN, PRECHECK_NOTICE_KO)),
        ],
        vec![text(t("Errors", "오류")), int(n.errors)],
        vec![text(t("Warnings", "경고")), int(n.warnings)],
        vec![text(t("Infos", "정보")), int(n.infos)],
        vec![text(t("Total", "합계")), int(n.total)],
    ]);
    if n.overlay_disjoint {
        rows.push(vec![
            text(t("Overlay Disjoint", "중첩 영역 불일치")),
            text(t("Yes", "예")),
        ]);
    }
    rows.extend(
        n.by_trade
            .iter()
            .map(|(trade, count)| vec![text(trade), int(*count)]),
    );
    let summary = Table {
        sheet_id: 1,
        first_col: 1,
        cols: vec![
            name_col(t("Key", "항목")),
            Column {
                width: 120.0,
                ..name_col(t("Value", "값"))
            },
        ],
        rows,
        has_total: false,
    };
    let row = |f: &ClashFinding| {
        let severity = match f.severity {
            Severity::Error => t("Error", "오류"),
            Severity::Warning => t("Warning", "경고"),
            Severity::Info => t("Info", "정보"),
        };
        let [a, b] = f.disciplines;
        vec![
            int(f.id),
            text(severity),
            text(&format!("{:?}", f.target_trade)),
            text(f.rule),
            text(&format!("{:?}", f.source)),
            text(&format!("{a:?} / {b:?}")),
            text(&f.layers.join(", ")),
            text(&f.handles.join(", ")),
            Number(f.point[0]),
            Number(f.point[1]),
            text(&f.detail),
        ]
    };
    let rfi = Table {
        sheet_id: 2,
        first_col: 1,
        cols: vec![
            number_col(t("ID", "번호"), "0"),
            name_col(t("Severity", "심각도")),
            name_col(t("Target Trade", "담당 공종")),
            name_col(t("Rule", "규칙")),
            name_col(t("Source", "출처")),
            name_col(t("Disciplines", "관련 공종")),
            name_col(t("Layers", "레이어")),
            name_col(t("Handles", "핸들")),
            number_col("X", QUANTITY_FMT),
            number_col("Y", QUANTITY_FMT),
            name_col(t("Detail", "상세")),
        ],
        rows: report.findings.iter().map(row).collect(),
        has_total: false,
    };
    takeoff::tables_xlsx_bytes(vec![("Summary", summary), ("Coordination RFI", rfi)])
}

pub fn clash_revcloud_ops(
    report: &ClashReport,
    drawing_unit: Unit,
    layer: Option<&str>,
    color: Option<&str>,
) -> Vec<EditOp> {
    let mm = Unit::Millimeters.scale_to(drawing_unit);
    report
        .findings
        .iter()
        .map(|f| {
            let padding = (f.bbox.max_side() * 0.15).max(250.0 * mm);
            let poly = crate::revcloud::revcloud_box_polygon(f.bbox, padding);
            EditOp::AddRevcloud {
                points: poly.to_vec(),
                layer: layer.unwrap_or("A-CLASH-RFI").to_owned(),
                arc_length: None,
                bulge: None,
                color: Some(color.unwrap_or("aci:1").to_owned()),
                tag: Some(format!("RFI-{}", f.id)),
                text_height: Some(2.5 * mm),
            }
        })
        .collect()
}

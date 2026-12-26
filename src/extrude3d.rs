//! Floor-plan massing in drawing units. Only the packed STL is translated to a local origin.

use std::collections::{BTreeMap, BTreeSet};

use acadrust::types::{Vector2 as V, Vector3};
use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};

use crate::clip_poly::{circle_to_polygon, decompose_polygon_to_convex, point_in_polygon};
use crate::mesh3d::{Mesh3dBundle, Mesh3dPartMeta, Mesh3dSummary, pieces};
use crate::model::{Drawing, EntityKind, Unit};
use crate::spatial::{Aabb, FlatBvh, Point as P, walk_all_leaves};

#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Extrude3dOptions {
    pub wall_height_mm: f64,
    pub wall_thickness_mm: f64,
    pub door_height_mm: f64,
    pub window_sill_mm: f64,
    pub window_head_mm: f64,
    pub include_slab: bool,
    pub slab_thickness_mm: f64,
    pub wall_layers: Vec<String>,
    pub column_layers: Vec<String>,
    pub door_layers: Vec<String>,
    pub window_layers: Vec<String>,
    pub visible_layers: Option<Vec<String>>,
}

impl Default for Extrude3dOptions {
    fn default() -> Self {
        Self {
            wall_height_mm: 2800.,
            wall_thickness_mm: 200.,
            door_height_mm: 2100.,
            window_sill_mm: 900.,
            window_head_mm: 2100.,
            include_slab: true,
            slab_thickness_mm: 200.,
            wall_layers: vec![],
            column_layers: vec![],
            door_layers: vec![],
            window_layers: vec![],
            visible_layers: None,
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct Extrude3dMeta {
    pub unit: Unit,
    pub wall_height_mm: f64,
    pub wall_thickness_mm: f64,
    pub origin_offset: [f64; 3],
    pub wall_segments: usize,
    pub wall_polygons: usize,
    pub columns: usize,
    pub doors: usize,
    pub windows: usize,
    pub slab_included: bool,
    pub fallback_generic_layers: bool,
    pub triangle_count: u32,
}

#[derive(Debug)]
pub struct Extrude3dResult {
    pub bundle: Mesh3dBundle,
    pub meta: Extrude3dMeta,
}

impl Extrude3dResult {
    pub fn to_http_envelope(&self) -> Result<Vec<u8>> {
        let mut json = self.bundle.stl_meta_json();
        json["origin_offset"] = serde_json::to_value(self.meta.origin_offset)?;
        json["extrude"] = serde_json::to_value(&self.meta)?;
        let meta = serde_json::to_vec(&json)?;
        let mut out = u32::try_from(meta.len())?.to_le_bytes().to_vec();
        out.extend(meta);
        out.extend_from_slice(&self.bundle.stl_bytes);
        Ok(out)
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Role {
    Wall,
    Column,
    Door,
    Window,
    Generic,
    Trade,
    Skip,
}

impl Extrude3dOptions {
    fn validate(&self) -> Result<()> {
        let h = self.wall_height_mm;
        let t = self.wall_thickness_mm;
        let d = self.door_height_mm;
        let (s, w) = (self.window_sill_mm, self.window_head_mm);
        let slab = self.slab_thickness_mm;
        ensure!(
            h.is_finite() && h > 0.,
            "wall_height_mm must be finite and positive"
        );
        ensure!(
            t.is_finite() && t > 0.,
            "wall_thickness_mm must be finite and positive"
        );
        ensure!(
            d > 0. && d <= h,
            "require 0 < door_height_mm <= wall_height_mm"
        );
        ensure!(
            s >= 0. && s < w && w <= h,
            "require 0 <= window_sill_mm < window_head_mm <= wall_height_mm"
        );
        ensure!(
            slab.is_finite() && (!self.include_slab || slab > 0.),
            "slab_thickness_mm must be finite and positive for a slab"
        );
        Ok(())
    }

    fn role(&self, name: &str) -> Role {
        use Role::*;
        let n = name.to_uppercase();
        for (list, role) in [
            (&self.wall_layers, Wall),
            (&self.column_layers, Column),
            (&self.door_layers, Door),
            (&self.window_layers, Window),
        ] {
            if list.iter().any(|s| n.starts_with(&s.to_uppercase())) {
                return role;
            }
        }
        let has = |keys: &str| keys.split_whitespace().any(|k| n.contains(k));
        if has("DIM TEXT ANNO TITLE BORDER DEFPOINTS GRID AXIS FURN EQUIP HATCH REVCLOUD")
            || has("치수 문자 표제 도곽 중심선 가구 설비")
        {
            Skip
        } else if has("COL PILLAR 기둥") {
            Column
        } else if has("DOOR 문 출입") {
            Door
        } else if has("WIND GLAZ 창 유리") {
            Window
        } else if has("WALL PART 벽 칸막이") {
            Wall
        } else if ["F-", "E-", "M-", "P-"].iter().any(|p| n.starts_with(p))
            || has("MEP MECH HVAC DUCT PIPE SAN PLUMB 기계 배관 덕트 위생 급수 배수 오수")
            || has("ELEC LIGHT POWER PANEL TRAY 전기 배선 전등 전열 분전반")
            || has("FIRE 소방 방화 스프링클러 소화 INSUL THERM 단열 친환경")
        {
            Trade
        } else {
            Generic
        }
    }
}

struct Curve {
    role: Role,
    layer: String,
    handle: u64,
    path: Vec<(u64, u16, u16)>,
    bounds: Aabb,
    points: Vec<P>,
    straight: Vec<bool>,
    closed: bool,
}

fn collect(drawing: &Drawing, opts: &Extrude3dOptions, mm: f64) -> Result<(Vec<Curve>, bool)> {
    let mut curves = vec![];
    let mut visible = BTreeSet::new();
    let mut generic = opts.wall_layers.is_empty() && opts.column_layers.is_empty();
    walk_all_leaves(drawing, &mut |leaf| {
        let Some(kind) = leaf.entity.kind.logical() else {
            return;
        };
        let layer = leaf.style.layer.to_string();
        if !opts
            .visible_layers
            .as_ref()
            .map_or(leaf.style.visible, |set| set.contains(&layer))
        {
            return;
        }
        visible.insert(layer.clone());
        let role = opts.role(&layer);
        generic &= matches!(role, Role::Generic | Role::Skip);
        if matches!(role, Role::Skip | Role::Trade)
            || (role == Role::Generic
                && !matches!(kind, EntityKind::Line { .. } | EntityKind::Polyline { .. }))
        {
            return;
        }
        let mut breaks = vec![];
        let Some((mut points, closed)) =
            crate::render::flatten_curve(kind, leaf.xform, 5. * mm, &mut breaks)
        else {
            return;
        };
        if points.len() < 2 {
            return;
        }
        let mut straight = vec![matches!(kind, EntityKind::Line { .. }); points.len()];
        if let EntityKind::Polyline { verts, .. } = kind {
            for (i, (_, bulge)) in breaks.into_iter().zip(verts.iter()) {
                straight[i] = *bulge == 0.;
            }
        }
        if closed && (matches!(kind, EntityKind::Circle { .. }) || points.first() == points.last())
        {
            points.pop();
        }
        if role == Role::Column {
            clean_ring(&mut points);
            if !closed || points.len() < 3 {
                return;
            }
        }
        curves.push(Curve {
            role,
            layer,
            handle: crate::edit::edit_pick_handle(&leaf),
            path: leaf.key.instance_path,
            bounds: Aabb::from_points(points.iter().copied()).unwrap(),
            points,
            straight,
            closed,
        });
    });
    curves.retain(|c| generic || c.role != Role::Generic);
    ensure!(
        curves
            .iter()
            .any(|c| matches!(c.role, Role::Wall | Role::Column | Role::Generic)),
        "No walls or columns on visible layers {visible:?}. Pass wall_layers to select wall geometry."
    );
    Ok((curves, generic))
}

fn v(p: P) -> V {
    V::new(p.x, p.y)
}
fn point(p: V) -> P {
    P::new(p.x, p.y)
}

#[derive(Clone, Copy)]
struct Line {
    a: V,
    u: V,
    len: f64,
    src: usize,
    straight: bool,
}

impl Line {
    fn new(a: P, b: P, src: usize, straight: bool) -> Self {
        Self {
            a: v(a),
            u: (v(b) - v(a)).normalize(),
            len: a.dist(b),
            src,
            straight,
        }
    }
    fn at(self, t: f64) -> V {
        self.a + self.u * t
    }
    fn project(self, p: V) -> f64 {
        (p - self.a).dot(&self.u)
    }
    fn normal(self) -> V {
        V::new(-self.u.y, self.u.x)
    }
    fn rect(self, lo: f64, hi: f64, width: f64) -> Vec<P> {
        let (a, b, n) = (self.at(lo), self.at(hi), self.normal() * (width / 2.));
        [a - n, b - n, b + n, a + n].map(point).to_vec()
    }
}

#[derive(Clone, Copy)]
struct Span {
    axis: Line,
    width: f64,
    // For a closed wall, the two boundary edges that a through-cut reconnects.
    faces: Option<[usize; 2]>,
}

fn ordered(a: f64, b: f64) -> (f64, f64) {
    (a.min(b), a.max(b))
}

// Complement of the union, also used to keep unpaired overhangs.
fn remaining(len: f64, mut used: Vec<(f64, f64)>) -> Vec<(f64, f64)> {
    used.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut start: f64 = 0.;
    let mut free = vec![];
    for (a, b) in used.into_iter().chain([(len, len)]) {
        if start < a.min(len) {
            free.push((start, a.min(len)));
        }
        start = start.max(b);
    }
    free
}

fn spans(lines: &[Line], t: f64, mm: f64, rings: Option<&[Curve]>) -> Vec<Span> {
    let closed = rings.is_some();
    let boxes: Vec<_> = lines
        .iter()
        .map(|s| Aabb::from_point(point(s.a)).union(Aabb::from_point(point(s.at(s.len)))))
        .collect();
    let index = FlatBvh::build(&boxes);
    let mut pairs = vec![];
    for (i, &s) in lines.iter().enumerate().filter(|(_, s)| s.straight) {
        // An explicit contour already defines its thickness. Its opposite
        // face lies on that contour or a nested ring within its bounds.
        let view = rings.map_or_else(|| boxes[i].expand(2. * t), |c| c[s.src].bounds);
        index.query(view, 0., &mut |j| {
            let j = j as usize;
            let b = lines[j];
            let dot = s.u.dot(&b.u);
            if (j <= i && (!closed || s.src == b.src))
                || !b.straight
                || dot.abs() < 0.9999
                || (closed && dot > 0.)
            {
                return;
            }
            let x = s.project(b.a);
            let (a0, a1) = ordered(x, x + b.len * dot);
            let (lo, hi) = (a0.max(0.), a1.min(s.len));
            if hi <= lo {
                return;
            }
            let distance = |p| s.u.cross(&(b.at((p - x) / dot) - s.a));
            let (d0, d1) = (distance(lo), distance(hi));
            let d = d0.midpoint(d1);
            if d0 * d1 > 0.
                && (if closed {
                    d > 0.
                } else {
                    d0.abs().max(d1.abs()) <= 2. * t
                })
                && (d0 - d1).abs() <= (2. * mm).max(0.02 * d.abs())
            {
                pairs.push((d, lo, hi, i, j));
            }
        });
    }
    pairs.sort_by(|a, b| {
        a.0.abs()
            .total_cmp(&b.0.abs())
            .then((b.2 - b.1).total_cmp(&(a.2 - a.1)))
    });
    let mut used = vec![vec![]; lines.len()];
    let mut walls = vec![];
    let eps = 1e-6 * mm;
    for (d, lo, hi, i, j) in pairs {
        let (s, b) = (lines[i], lines[j]);
        let (x, dot) = (s.project(b.a), s.u.dot(&b.u));
        let mut taken = used[i].clone();
        taken.extend(
            used[j]
                .iter()
                .map(|&(p, q)| ordered(x + p * dot, x + q * dot)),
        );
        for (a, z) in remaining(s.len, taken) {
            let (a, z) = (a.max(lo), z.min(hi));
            if z - a <= eps {
                continue;
            }
            used[i].push((a, z));
            used[j].push(ordered((a - x) / dot, (z - x) / dot));
            walls.push(Span {
                axis: Line {
                    a: s.at(a) + s.normal() * (d / 2.),
                    len: z - a,
                    ..s
                },
                width: d.abs(),
                faces: closed.then_some([i, j]),
            });
        }
    }
    if !closed {
        for (&s, taken) in lines.iter().zip(used) {
            for (a, b) in remaining(s.len, taken) {
                if b - a > eps {
                    walls.push(Span {
                        axis: Line {
                            a: s.at(a),
                            len: b - a,
                            ..s
                        },
                        width: t,
                        faces: None,
                    });
                }
            }
        }
    }
    walls
}

struct Opening {
    src: usize,
    bbox: Aabb,
    pts: Vec<P>,
}

fn cluster(groups: &mut Vec<Opening>, curves: &[Curve], src: usize, mm: f64) {
    let c = &curves[src];
    let mut opening = Opening {
        src,
        bbox: c.bounds,
        pts: c.points.clone(),
    };
    let mut i = 0;
    while i < groups.len() {
        let other = &curves[groups[i].src];
        if c.role == other.role
            && c.path == other.path
            && (!c.path.is_empty() || groups[i].bbox.expand(150. * mm).intersects(opening.bbox))
        {
            let g = groups.remove(i);
            opening.bbox = opening.bbox.union(g.bbox);
            opening.pts.extend(g.pts);
            opening.src = g.src;
            i = 0;
        } else {
            i += 1;
        }
    }
    groups.push(opening);
}

// A gap is a virtual host between facing ends of collinear strips. Check the
// projected symbol against both jambs so a distant extension cannot attract it.
fn host(g: &Opening, walls: &[Span], t: f64, mm: f64) -> Option<(usize, f64, f64)> {
    let b = g.bbox;
    let center = V::new(b.min_x.midpoint(b.max_x), b.min_y.midpoint(b.max_y));
    let mut best = (2.5 * t).max(b.max_side() * 0.6);
    let mut hit = None;
    let eps = 1e-6 * mm;
    for (i, w) in walls.iter().enumerate() {
        let s = w.axis;
        let offset = s.u.cross(&(center - s.a)).abs() - w.width / 2.;
        let cross = if w.faces.is_some() {
            offset.abs()
        } else {
            offset.max(0.)
        };
        let x = s.project(center);
        if cross > best {
            continue;
        }
        let (lo, hi) = g
            .pts
            .iter()
            .map(|&p| s.project(v(p)))
            .fold((f64::INFINITY, f64::NEG_INFINITY), |(a, b), p| {
                (a.min(p), b.max(p))
            });
        if hi - lo <= eps {
            continue;
        }
        let end = x.clamp(0., s.len);
        let mut gap = None;
        if (x - end).abs() > eps && s.straight && lo <= end + eps && hi >= end - eps {
            for r in walls.iter().map(|w| w.axis) {
                if !r.straight
                    || r.u.dot(&s.u).abs() < 0.9999
                    || s.u.cross(&(r.a - s.a)).abs() > 2. * mm
                {
                    continue;
                }
                let (a, b) = ordered(s.project(r.a), s.project(r.at(r.len)));
                if x < 0. && (lo - eps..=x).contains(&b) {
                    gap = Some((b, 0.));
                }
                if x > s.len && (x..=hi + eps).contains(&a) {
                    gap = Some((s.len, a));
                }
            }
        }
        let distance = if gap.is_some() {
            cross
        } else {
            cross.hypot(x - end)
        };
        let (lo, hi) = gap.unwrap_or((lo.max(0.), hi.min(s.len)));
        if hi - lo > eps && (distance < best || (hit.is_none() && distance == best)) {
            best = distance;
            hit = Some((i, lo, hi));
        }
    }
    hit
}

fn edges(r: &[P]) -> impl Iterator<Item = (P, P)> + '_ {
    r.iter().copied().zip(r.iter().copied().cycle().skip(1))
}

fn clean_ring(r: &mut Vec<P>) {
    r.dedup();
    if r.len() > 1 && r.first() == r.last() {
        r.pop();
    }
}

fn clockwise(r: &[P]) -> bool {
    let o = v(r[0]);
    edges(r)
        .map(|(a, b)| (v(a) - o).cross(&(v(b) - o)))
        .sum::<f64>()
        < 0.
}

// Directed boundaries keep wall material on the left. At a cut, walk across
// each jamb to the opposite face instead of continuing through the opening.
#[derive(Default)]
struct Contours {
    lines: Vec<Line>,
    next: Vec<usize>,
    cuts: Vec<Vec<(f64, usize, usize)>>,
    vertices: Vec<P>,
}

impl Contours {
    fn add(&mut self, c: &Curve, src: usize, hole: bool) {
        let start = self.lines.len();
        let reverse = clockwise(&c.points) != hole;
        for (i, (a, b)) in edges(&c.points).enumerate() {
            if a == b {
                continue;
            }
            let (a, b) = if reverse { (b, a) } else { (a, b) };
            self.lines.push(Line::new(a, b, src, c.straight[i]));
        }
        if reverse {
            self.lines[start..].reverse();
        }
        for i in start..self.lines.len() {
            self.next.push(if i + 1 == self.lines.len() {
                start
            } else {
                i + 1
            });
            self.cuts.push(vec![]);
            self.vertices.push(point(self.lines[i].a));
        }
    }

    fn cut(&mut self, [i, j]: [usize; 2], s: Line, lo: f64, hi: f64) {
        let k = self.vertices.len();
        for (idx, edge) in [i, j].into_iter().enumerate() {
            let face = self.lines[edge];
            let at = |x| (x - s.project(face.a)) / s.u.dot(&face.u);
            let (a, b) = ordered(at(lo), at(hi));
            self.cuts[edge].push((a, k + 2 * idx, k + 2 * idx + 1));
            self.vertices.extend([point(face.at(a)), point(face.at(b))]);
        }
        self.next.extend([k + 3, 0, k + 1, 0]);
    }

    fn rings(mut self) -> Vec<Vec<P>> {
        for (i, cuts) in self.cuts.iter_mut().enumerate() {
            cuts.sort_by(|a, b| b.0.total_cmp(&a.0));
            for &(_, a, b) in cuts.iter() {
                self.next[b] = self.next[i];
                self.next[i] = a;
            }
        }
        let mut rings = vec![];
        for mut i in 0..self.next.len() {
            let mut ring = vec![];
            while self.next[i] != usize::MAX {
                ring.push(self.vertices[i]);
                i = std::mem::replace(&mut self.next[i], usize::MAX);
            }
            clean_ring(&mut ring);
            if ring.len() >= 3 {
                rings.push(ring);
            }
        }
        rings
    }
}

type Material = (&'static str, u32);
const WALL: Material = ("Wall", 0xedece6);
const COLUMN: Material = ("Column", 0xcbd5e1);

struct Prism {
    rings: Vec<Vec<P>>,
    src: usize,
    material: Material,
    z: [f64; 2],
}

impl Prism {
    fn new(mut ring: Vec<P>, src: usize, material: Material, z: [f64; 2]) -> Self {
        clean_ring(&mut ring);
        if clockwise(&ring) {
            ring.reverse();
        }
        Self {
            rings: vec![ring],
            src,
            material,
            z,
        }
    }

    fn triangles(&self, mut emit: impl FnMut([Vector3; 3])) {
        let [low, high] = self.z;
        let top = |p: P| Vector3::new(p.x, p.y, high);
        let base = |p: P| Vector3::new(p.x, p.y, low);
        let caps = if self.material == WALL {
            pieces(self.rings.clone())
        } else {
            decompose_polygon_to_convex(&self.rings[0])
        };
        for mut cap in caps {
            if clockwise(&cap) {
                cap.reverse();
            }
            for &[b, c] in cap[1..].array_windows() {
                emit([cap[0], b, c].map(top));
                emit([cap[0], c, b].map(base));
            }
        }
        for (a, b) in self.rings.iter().flat_map(|r| edges(r)) {
            emit([base(a), base(b), top(b)]);
            emit([base(a), top(b), top(a)]);
        }
    }
}

fn pack(solids: Vec<Prism>, curves: &[Curve], mut meta: Extrude3dMeta) -> Result<Extrude3dResult> {
    let unit = meta.unit;
    let [ox, oy, _] = meta.origin_offset;
    let mut bytes = format!(
        "CAD Binary STL; unit={}; origin=local-extrude",
        unit.short_name()
    )
    .into_bytes();
    bytes.resize(84, 0);
    let mut parts = vec![];
    let mut entity_counts = BTreeMap::new();
    let mut bbox_min = [f64::INFINITY; 3];
    let mut bbox_max = [f64::NEG_INFINITY; 3];
    for solid in solids {
        let (kind, rgb) = solid.material;
        let attr = 0x8000 | ((rgb >> 19) << 10) | (((rgb >> 11) & 31) << 5) | ((rgb >> 3) & 31);
        let mut lo = [f64::INFINITY; 3];
        let mut hi = [f64::NEG_INFINITY; 3];
        let mut area = 0.;
        let start = bytes.len();
        solid.triangles(|tri| {
            let [a, b, c] = tri.map(|p| {
                Vector3::new(
                    (p.x - ox) as f32 as f64,
                    (p.y - oy) as f32 as f64,
                    p.z as f32 as f64,
                )
            });
            let n = (b - a).cross(&(c - a));
            if n == Vector3::ZERO {
                return;
            }
            area += n.length() / 2.;
            for p in tri {
                for (k, x) in [p.x, p.y, p.z].into_iter().enumerate() {
                    lo[k] = lo[k].min(x);
                    hi[k] = hi[k].max(x);
                }
            }
            for p in [n.normalize(), a, b, c] {
                for x in [p.x, p.y, p.z] {
                    bytes.extend((x as f32).to_le_bytes());
                }
            }
            bytes.extend((attr as u16).to_le_bytes());
        });
        ensure!(
            area.is_finite(),
            "geometry exceeds binary STL coordinate range"
        );
        let triangles = u32::try_from((bytes.len() - start) / 50)?;
        if triangles == 0 {
            continue;
        }
        for k in 0..3 {
            bbox_min[k] = bbox_min[k].min(lo[k]);
            bbox_max[k] = bbox_max[k].max(hi[k]);
        }
        let (layer, handle) = curves
            .get(solid.src)
            .map(|c| (c.layer.clone(), format!("{:X}", c.handle)))
            .unwrap_or_default();
        *entity_counts.entry(kind.to_owned()).or_default() += 1;
        parts.push(Mesh3dPartMeta {
            name: format!("{kind} {layer} {handle}").trim_end().into(),
            layer,
            entity_type: kind.into(),
            handle,
            color: Some(format!("#{rgb:06x}")),
            triangles,
            bbox_min: lo,
            bbox_max: hi,
            area,
        });
    }
    let triangle_count = u32::try_from((bytes.len() - 84) / 50)?;
    bytes[80..84].copy_from_slice(&triangle_count.to_le_bytes());
    meta.triangle_count = triangle_count;
    let summary = Mesh3dSummary {
        unit,
        part_count: parts.len(),
        triangle_count,
        entity_counts,
        bbox_min,
        bbox_max,
        total_area: parts.iter().map(|p| p.area).sum(),
        parts,
    };
    Ok(Extrude3dResult {
        bundle: Mesh3dBundle {
            summary,
            stl_bytes: bytes.into(),
        },
        meta,
    })
}

pub fn extrude_plan_to_mesh3d(
    drawing: &Drawing,
    opts: &Extrude3dOptions,
) -> Result<Extrude3dResult> {
    opts.validate()?;
    let unit = drawing.unit;
    let mm = Unit::Millimeters.scale_to(unit);
    let (h, t) = (opts.wall_height_mm * mm, opts.wall_thickness_mm * mm);
    let (curves, fallback_generic_layers) = collect(drawing, opts, mm)?;
    let mut solids = vec![];
    let mut contours = Contours::default();
    let mut open = vec![];
    let mut groups = vec![];
    let mut corners = BTreeMap::new();
    let mut wall_polygons = 0;
    let mut columns = 0;
    for (src, c) in curves.iter().enumerate() {
        match c.role {
            Role::Door | Role::Window => cluster(&mut groups, &curves, src, mm),
            Role::Column => {
                solids.push(Prism::new(c.points.clone(), src, COLUMN, [0., h]));
                columns += 1;
            }
            _ if c.closed && c.points.len() >= 3 => {
                let depth = curves
                    .iter()
                    .filter(|r| {
                        !std::ptr::eq(c, *r)
                            && r.closed
                            && matches!(r.role, Role::Wall | Role::Generic)
                            && point_in_polygon(c.points[0], &r.points)
                    })
                    .count();
                contours.add(c, src, depth % 2 == 1);
                wall_polygons += 1;
            }
            _ => {
                for (i, &[a, b]) in c.points.array_windows().enumerate() {
                    if a == b {
                        continue;
                    }
                    let straight = c.straight[i];
                    open.push(Line::new(a, b, src, straight));
                    if !straight {
                        continue;
                    }
                    for p in [a, b] {
                        let count = corners
                            .entry(((p.x + 0.).to_bits(), (p.y + 0.).to_bits()))
                            .or_insert(0);
                        *count += 1;
                        if *count == 2 {
                            let bevel = circle_to_polygon(p.x, p.y, t / 2., 8);
                            solids.push(Prism::new(bevel, src, WALL, [0., h]));
                        }
                    }
                }
            }
        }
    }
    let mut walls = spans(&open, t, mm, None);
    let wall_segments = walls.len();
    if !groups.is_empty() {
        walls.extend(spans(&contours.lines, t, mm, Some(&curves)));
    }
    let mut cuts = vec![vec![]; walls.len()];
    for g in groups {
        if let Some((i, a, b)) = host(&g, &walls, t, mm) {
            cuts[i].push((a, b, g.src));
        }
    }
    let (mut doors, mut windows) = (0, 0);
    for (w, mut intervals) in walls.into_iter().zip(cuts) {
        let s = w.axis;
        intervals.sort_by(|a, b| a.0.total_cmp(&b.0));
        let mut merged: Vec<(f64, f64, usize)> = vec![];
        for (a, b, src) in intervals {
            if let Some(last) = merged.last_mut()
                && a < last.1
            {
                last.1 = last.1.max(b);
            } else {
                merged.push((a, b, src));
            }
        }
        if w.faces.is_none() {
            for (a, b) in remaining(s.len, merged.iter().map(|&(a, b, _)| (a, b)).collect()) {
                solids.push(Prism::new(s.rect(a, b, w.width), s.src, WALL, [0., h]));
            }
        }
        for (a, b, src) in merged {
            if let Some(faces) = w.faces
                && a < s.len
                && b > 0.
            {
                contours.cut(faces, s, a.max(0.), b.min(s.len));
            }
            let mut add = |z0: f64, z1: f64, width, material| {
                if z1 - z0 > 1e-6 * mm {
                    solids.push(Prism::new(s.rect(a, b, width), src, material, [z0, z1]));
                }
            };
            let head = if curves[src].role == Role::Door {
                doors += 1;
                let d = opts.door_height_mm * mm;
                add(0., d, 35. * mm, ("Door", 0xb08968));
                d
            } else {
                windows += 1;
                let (sill, head) = (opts.window_sill_mm * mm, opts.window_head_mm * mm);
                add(0., sill, w.width, ("Sill", 0xe5e3dc));
                add(sill, head, 30. * mm, ("Window", 0x7dd3fc));
                head
            };
            add(head, h, w.width, ("Lintel", 0xe5e3dc));
        }
    }
    if let Some(first) = contours.lines.first() {
        let src = first.src;
        let rings = contours.rings();
        if !rings.is_empty() {
            solids.push(Prism {
                rings,
                src,
                material: WALL,
                z: [0., h],
            });
        }
    }
    let mut ext = Aabb::from_points(
        solids
            .iter()
            .flat_map(|s| s.rings.iter().flatten().copied()),
    )
    .ok_or_else(|| {
        anyhow::anyhow!(
            "No wall lines or closed columns. Pass wall_layers to select wall geometry."
        )
    })?;
    if opts.include_slab {
        ext = ext.expand(t);
        let Aabb {
            min_x: x,
            min_y: y,
            max_x: r,
            max_y: u,
        } = ext;
        solids.push(Prism::new(
            vec![P::new(x, y), P::new(r, y), P::new(r, u), P::new(x, u)],
            curves.len(),
            ("Slab", 0xd6d3cb),
            [-opts.slab_thickness_mm * mm, 0.],
        ));
    }
    pack(
        solids,
        &curves,
        Extrude3dMeta {
            unit,
            wall_height_mm: opts.wall_height_mm,
            wall_thickness_mm: opts.wall_thickness_mm,
            origin_offset: [ext.min_x, ext.min_y, 0.],
            wall_segments,
            wall_polygons,
            columns,
            doors,
            windows,
            slab_included: opts.include_slab,
            fallback_generic_layers,
            triangle_count: 0,
        },
    )
}

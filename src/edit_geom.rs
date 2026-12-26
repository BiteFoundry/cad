//! 2D geometric modification solvers (v0.17 Phase 2B): offset, trim, extend, fillet, chamfer,
//! stretch, join, and break over LINE, ARC, CIRCLE, and LWPOLYLINE. Every curve is solved as
//! exact lines and circles in the plane it is stored in, so a ±Z extrusion and its elevation
//! survive an edit; a curve in a tilted plane is refused.

use std::collections::HashSet;
use std::f64::consts::{PI, TAU};

use acadrust::entities::{Arc as ArcEntity, Line, LwPolyline, LwVertex};
use acadrust::types::{Handle, Transform, Vector2, Vector3};
use acadrust::{CadDocument, EntityType};
use anyhow::{Result, anyhow, bail};

use super::Touched;
use crate::geom;
use crate::load::{ocs, xy};
use crate::spatial::{Affine2d, Point};

/// Points nearer than this are one point, and a length below it is no length.
const EPS: f64 = 1e-7;

fn pt([x, y]: [f64; 2]) -> Point {
    Point::new(x, y)
}

fn sub(a: Point, b: Point) -> Point {
    Point::new(a.x - b.x, a.y - b.y)
}

/// `a + v * k`.
fn along(a: Point, v: Point, k: f64) -> Point {
    Point::new(a.x + v.x * k, a.y + v.y * k)
}

fn dot(a: Point, b: Point) -> f64 {
    a.x * b.x + a.y * b.y
}

fn cross(a: Point, b: Point) -> f64 {
    a.x * b.y - a.y * b.x
}

/// `v` turned a quarter counterclockwise.
fn perp(v: Point) -> Point {
    Point::new(-v.y, v.x)
}

fn unit(v: Point) -> Point {
    let len = v.x.hypot(v.y);
    if len == 0.0 {
        v
    } else {
        along(Point::ZERO, v, 1.0 / len)
    }
}

fn angle(v: Point) -> f64 {
    v.y.atan2(v.x)
}

/// One piece of a curve, with a direction of travel. A position on it is a parameter `u`: 0 at
/// its start, 1 at its end, and beyond those on the line or circle that carries it.
#[derive(Debug, Clone, Copy)]
enum Seg {
    Line(Point, Point),
    /// From the angle `start` about `c` over `sweep` radians, counterclockwise when positive. A
    /// circle sweeps `TAU`.
    Arc {
        c: Point,
        r: f64,
        start: f64,
        sweep: f64,
    },
}

impl Seg {
    /// A polyline segment: a line, or the arc of `bulge = tan(sweep / 4)`.
    fn bulged(a: Point, b: Point, bulge: f64) -> Self {
        if bulge.abs() < 1e-12 {
            return Self::Line(a, b);
        }
        let chord = sub(b, a);
        let c = along(
            along(a, chord, 0.5),
            perp(chord),
            (1.0 / bulge - bulge) / 4.0,
        );
        Self::Arc {
            c,
            r: c.dist(a),
            start: angle(sub(a, c)),
            sweep: 4.0 * bulge.atan(),
        }
    }

    fn bulge(&self) -> f64 {
        match *self {
            Self::Line(..) => 0.0,
            Self::Arc { sweep, .. } => (sweep / 4.0).tan(),
        }
    }

    fn length(&self) -> f64 {
        match *self {
            Self::Line(a, b) => a.dist(b),
            Self::Arc { r, sweep, .. } => r * sweep.abs(),
        }
    }

    /// The share of the segment that `EPS` is.
    fn slack(&self) -> f64 {
        EPS / self.length().max(EPS)
    }

    fn at(&self, u: f64) -> Point {
        match *self {
            Self::Line(a, b) => along(a, sub(b, a), u),
            Self::Arc { c, r, start, sweep } => {
                let (sin, cos) = (start + u * sweep).sin_cos();
                Point::new(c.x + r * cos, c.y + r * sin)
            }
        }
    }

    /// The unit direction of travel at `u`.
    fn tangent(&self, u: f64) -> Point {
        match *self {
            Self::Line(a, b) => unit(sub(b, a)),
            Self::Arc { start, sweep, .. } => {
                let (sin, cos) = (start + u * sweep).sin_cos();
                along(Point::ZERO, Point::new(-sin, cos), sweep.signum())
            }
        }
    }

    /// The parameter of the point of the carrier nearest `p`. Around a circle it is the one
    /// nearest the arc: what lies before the start is negative.
    fn param(&self, p: Point) -> f64 {
        match *self {
            Self::Line(a, b) => {
                let d = sub(b, a);
                let len2 = dot(d, d);
                if len2 == 0.0 {
                    0.0
                } else {
                    dot(sub(p, a), d) / len2
                }
            }
            Self::Arc {
                c, start, sweep, ..
            } => {
                let turns = TAU / sweep.abs();
                let turned = ((angle(sub(p, c)) - start) * sweep.signum()).rem_euclid(TAU);
                let u = turned / sweep.abs();
                if u > (1.0 + turns) / 2.0 {
                    u - turns
                } else {
                    u
                }
            }
        }
    }

    /// Whether `u` is on the segment, its ends included.
    fn has(&self, u: f64) -> bool {
        let slack = self.slack();
        (-slack..=1.0 + slack).contains(&u)
    }

    /// The carrier from `u0` to `u1`.
    fn part(&self, u0: f64, u1: f64) -> Self {
        match *self {
            Self::Line(..) => Self::Line(self.at(u0), self.at(u1)),
            Self::Arc { c, r, start, sweep } => Self::Arc {
                c,
                r,
                start: start + u0 * sweep,
                sweep: sweep * (u1 - u0),
            },
        }
    }

    /// The segment moved `d` to the left of its travel, to the right when negative. `None` for
    /// an arc that shrinks to nothing and a line with no direction.
    fn offset(&self, d: f64) -> Option<Self> {
        match *self {
            Self::Line(a, b) => {
                let left = perp(unit(sub(b, a)));
                (a != b).then(|| Self::Line(along(a, left, d), along(b, left, d)))
            }
            Self::Arc { c, r, start, sweep } => {
                let r = r - d * sweep.signum();
                (r > EPS).then_some(Self::Arc { c, r, start, sweep })
            }
        }
    }

    /// The segment under `m`, which turns or mirrors but never scales.
    fn map(&self, m: Affine2d) -> Self {
        match *self {
            Self::Line(a, b) => Self::Line(m.apply(a), m.apply(b)),
            Self::Arc { c, r, sweep, .. } => {
                let center = m.apply(c);
                Self::Arc {
                    c: center,
                    r,
                    start: angle(sub(m.apply(self.at(0.0)), center)),
                    sweep: sweep * m.det().signum(),
                }
            }
        }
    }
}

/// Where the lines through `a0`-`a1` and `b0`-`b1` cross. `None` for parallel lines.
fn line_line(a0: Point, a1: Point, b0: Point, b1: Point) -> Option<Point> {
    let (da, db) = (sub(a1, a0), sub(b1, b0));
    let den = cross(da, db);
    if den.abs() <= 1e-12 * da.x.hypot(da.y) * db.x.hypot(db.y) {
        return None;
    }
    Some(along(a0, da, cross(sub(b0, a0), db) / den))
}

/// Where the line through `p`-`q` meets the circle: twice, or once where it is tangent.
fn line_circle(p: Point, q: Point, c: Point, r: f64) -> Vec<Point> {
    if p == q {
        return Vec::new();
    }
    let dir = unit(sub(q, p));
    let foot = along(p, dir, dot(sub(c, p), dir));
    let away = foot.dist(c);
    if away > r + EPS {
        Vec::new()
    } else if away >= r - EPS {
        vec![foot]
    } else {
        let half = (r * r - away * away).sqrt();
        vec![along(foot, dir, -half), along(foot, dir, half)]
    }
}

/// Where two circles meet: twice, or once where they are tangent. Concentric circles never do.
fn circle_circle(c1: Point, r1: f64, c2: Point, r2: f64) -> Vec<Point> {
    let d = c1.dist(c2);
    if d <= EPS || d > r1 + r2 + EPS || d < (r1 - r2).abs() - EPS {
        return Vec::new();
    }
    let toward = unit(sub(c2, c1));
    let a = (d * d + r1 * r1 - r2 * r2) / (2.0 * d);
    let mid = along(c1, toward, a);
    if d >= r1 + r2 - EPS || d <= (r1 - r2).abs() + EPS {
        return vec![mid];
    }
    let half = (r1 * r1 - a * a).max(0.0).sqrt();
    vec![
        along(mid, perp(toward), half),
        along(mid, perp(toward), -half),
    ]
}

/// Where the carriers of two segments meet: the whole line of a line, the whole circle of an arc.
fn meet(a: &Seg, b: &Seg) -> Vec<Point> {
    match (*a, *b) {
        (Seg::Line(a0, a1), Seg::Line(b0, b1)) => line_line(a0, a1, b0, b1).into_iter().collect(),
        (Seg::Line(p, q), Seg::Arc { c, r, .. }) | (Seg::Arc { c, r, .. }, Seg::Line(p, q)) => {
            line_circle(p, q, c, r)
        }
        (Seg::Arc { c: c1, r: r1, .. }, Seg::Arc { c: c2, r: r2, .. }) => {
            circle_circle(c1, r1, c2, r2)
        }
    }
}

/// Where `cutters` meet the curve `target`, as sorted curve parameters: the index of a segment
/// plus the parameter on it. A tangent touch counts once, and so do edges that meet the curve
/// at one point. `cyclic` says the last segment ends where the first starts.
fn hits(target: &[Seg], cutters: &[Seg], cyclic: bool) -> Vec<f64> {
    let n = target.len() as f64;
    let mut found = Vec::new();
    for (i, seg) in target.iter().enumerate() {
        let slack = seg.slack();
        for cutter in cutters {
            for p in meet(seg, cutter) {
                let u = seg.param(p);
                if seg.has(u) && cutter.has(cutter.param(p)) {
                    let u = if u < slack {
                        0.0
                    } else if u > 1.0 - slack {
                        1.0
                    } else {
                        u
                    };
                    let t = i as f64 + u;
                    found.push((if cyclic { t % n } else { t }, p));
                }
            }
        }
    }
    found.sort_by(|a, b| a.0.total_cmp(&b.0));
    found.dedup_by(|a, b| a.1.dist(b.1) <= EPS && (a.0 - b.0).abs() < 0.5);
    found.into_iter().map(|(t, _)| t).collect()
}

/// The curve parameter of the point of `segs` nearest `p`.
fn nearest(segs: &[Seg], p: Point) -> f64 {
    let mut best = (f64::INFINITY, 0.0);
    for (i, seg) in segs.iter().enumerate() {
        let u = seg.param(p).clamp(0.0, 1.0);
        let dist = seg.at(u).dist(p);
        if dist < best.0 {
            best = (dist, i as f64 + u);
        }
    }
    best.1
}

/// The map to world XY from the plane a curve of `entity` is stored in. Only an extrusion of ±Z
/// makes it a rigid one, which leaves a circle a circle.
fn plane(entity: Handle, normal: Vector3, elevation: f64) -> Result<Affine2d> {
    let m = ocs(normal, elevation);
    if m.det().abs() < 1.0 - 1e-9 {
        bail!(
            "entity {entity:X} lies in a tilted plane (its extrusion is not ±Z), where a 2D edit would distort it"
        );
    }
    Ok(m)
}

/// The geometry of a LINE, ARC, CIRCLE, or LWPOLYLINE in the plane it is stored in, with the
/// map from that plane to world XY. Its parameters run the same in both.
struct Curve {
    segs: Vec<Seg>,
    closed: bool,
    to_world: Affine2d,
}

impl Curve {
    fn of(entity: &EntityType) -> Result<Self> {
        let handle = entity.common().handle;
        let plane = |normal: Vector3, elevation: f64| plane(handle, normal, elevation);
        let (segs, closed, to_world) = match entity {
            EntityType::Line(l) => {
                let line = Seg::Line(xy(l.start), xy(l.end));
                (vec![line], false, Affine2d::IDENTITY)
            }
            EntityType::Circle(c) => {
                let circle = Seg::Arc {
                    c: xy(c.center),
                    r: c.radius,
                    start: 0.0,
                    sweep: TAU,
                };
                (vec![circle], true, plane(c.normal, c.center.z)?)
            }
            EntityType::Arc(a) => {
                let sweep = (a.end_angle - a.start_angle).rem_euclid(TAU);
                let arc = Seg::Arc {
                    c: xy(a.center),
                    r: a.radius,
                    start: a.start_angle,
                    sweep: if sweep == 0.0 { TAU } else { sweep },
                };
                (vec![arc], false, plane(a.normal, a.center.z)?)
            }
            EntityType::LwPolyline(p) => {
                let n = p.vertices.len();
                let at = |i: usize| {
                    Point::new(p.vertices[i % n].location.x, p.vertices[i % n].location.y)
                };
                let count = if n < 2 {
                    0
                } else if p.is_closed {
                    n
                } else {
                    n - 1
                };
                let segs = (0..count).map(|i| Seg::bulged(at(i), at(i + 1), p.vertices[i].bulge));
                (segs.collect(), p.is_closed, plane(p.normal, p.elevation)?)
            }
            other => bail!(
                "entity {handle:X} is {}, not a LINE, ARC, CIRCLE, or LWPOLYLINE",
                other.as_entity().entity_type()
            ),
        };
        if segs.is_empty() {
            bail!("polyline {handle:X} has no segment");
        }
        Ok(Self {
            segs,
            closed,
            to_world,
        })
    }

    fn world(&self) -> Vec<Seg> {
        self.segs.iter().map(|s| s.map(self.to_world)).collect()
    }

    /// The world point `p` in the plane of the curve.
    fn local(&self, p: Point) -> Point {
        self.to_world.inverse().map_or(p, |m| m.apply(p))
    }

    /// The point at a curve parameter.
    fn at(&self, t: f64) -> Point {
        let i = (t.ceil() - 1.0).max(0.0);
        self.segs[i as usize % self.segs.len()].at(t - i)
    }

    /// Whether `p`, in the plane of the curve, is to the left of its travel. Beside a corner
    /// the segment that `p` stands more squarely off decides.
    fn left_of(&self, p: Point) -> bool {
        let mut best = (f64::INFINITY, 0.0_f64);
        for seg in &self.segs {
            let u = seg.param(p).clamp(0.0, 1.0);
            let off = sub(p, seg.at(u));
            let (dist, across) = (off.x.hypot(off.y), cross(seg.tangent(u), off));
            if dist < best.0 - EPS || (dist <= best.0 + EPS && across.abs() > best.1.abs()) {
                best = (dist.min(best.0), across);
            }
        }
        best.1 >= 0.0
    }

    /// The open curve as world polyline vertices, each with the bulge toward the next.
    fn world_vertices(&self) -> Vec<(Point, f64)> {
        let mut verts: Vec<_> = self.segs.iter().map(|s| (s.at(0.0), s.bulge())).collect();
        verts.push((self.at(self.segs.len() as f64), 0.0));
        geom::transform_polyline_segments(&verts, false, self.to_world, EPS)
    }
}

fn get(doc: &CadDocument, handle: Handle) -> Result<&EntityType> {
    doc.get_entity(handle)
        .ok_or_else(|| anyhow!("no entity has handle {handle:X}"))
}

/// The Model Space entity `hex` names, with its curve.
fn fetch(doc: &CadDocument, hex: &str) -> Result<(EntityType, Curve)> {
    let entity = get(doc, super::resolve_all(doc, &[hex])?[0])?;
    Ok((entity.clone(), Curve::of(entity)?))
}

/// The two different entities a corner is made between: lines, and arcs where `arcs` allows.
fn pair(
    doc: &CadDocument,
    first: &str,
    second: &str,
    what: &str,
    arcs: bool,
) -> Result<[(EntityType, Curve); 2]> {
    if super::resolve_all(doc, &[first, second])?.len() != 2 {
        bail!("{what} needs two different entities, not {first} twice");
    }
    let both = [fetch(doc, first)?, fetch(doc, second)?];
    for (entity, _) in &both {
        let fits = match entity {
            EntityType::Line(_) => true,
            EntityType::Arc(_) => arcs,
            _ => false,
        };
        if !fits {
            bail!(
                "entity {:X} is {}, which {what} cannot join: it takes a LINE{}",
                entity.common().handle,
                entity.as_entity().entity_type(),
                if arcs { " or an ARC" } else { "" }
            );
        }
    }
    Ok(both)
}

/// World Z of the plane a curve entity is stored in.
fn level(entity: &EntityType) -> f64 {
    match entity {
        EntityType::Line(l) => l.start.z,
        EntityType::Circle(c) => c.center.z * c.normal.z.signum(),
        EntityType::Arc(a) => a.center.z * a.normal.z.signum(),
        EntityType::LwPolyline(p) => p.elevation * p.normal.z.signum(),
        _ => 0.0,
    }
}

/// Vertex `i` of `polyline`, with its widths, moved to `at` and given `bulge`.
fn vertex_like(polyline: &LwPolyline, i: usize, at: Point, bulge: f64) -> LwVertex {
    LwVertex {
        location: Vector2::new(at.x, at.y),
        bulge,
        ..polyline.vertices[i % polyline.vertices.len()]
    }
}

/// A copy of `source` cut down to its `curve` from the parameter `t0` on to `t1`: around the
/// loop when the curve is closed and `t1` is not past `t0`, and along the carrier when a line
/// or an arc is asked for more than it has. A circle leaves an arc.
fn piece(source: &EntityType, curve: &Curve, t0: f64, t1: f64) -> EntityType {
    let n = curve.segs.len() as f64;
    let t1 = if curve.closed && t1 <= t0 { t1 + n } else { t1 };
    let mut out = source.clone();
    if let EntityType::Circle(c) = source {
        let mut arc = ArcEntity::from_center_radius_angles(c.center, c.radius, 0.0, 0.0);
        (arc.common, arc.normal, arc.thickness) = (c.common.clone(), c.normal, c.thickness);
        out = EntityType::Arc(arc);
    }
    match &mut out {
        EntityType::Line(l) => {
            let (start, end) = (l.start, l.end);
            (l.start, l.end) = (start + (end - start) * t0, start + (end - start) * t1);
        }
        EntityType::Arc(a) => {
            if let Seg::Arc { start, sweep, .. } = curve.segs[0].part(t0, t1) {
                a.start_angle = start.rem_euclid(TAU);
                a.end_angle = (start + sweep).rem_euclid(TAU);
            }
        }
        EntityType::LwPolyline(p) => {
            let mut vertices = Vec::new();
            let mut t = t0;
            while t1 - t > 1e-12 {
                let i = t.floor();
                let stop = (i + 1.0).min(t1);
                let part = curve.segs[i as usize % curve.segs.len()].part(t - i, stop - i);
                vertices.push(vertex_like(p, i as usize, part.at(0.0), part.bulge()));
                t = stop;
            }
            vertices.push(vertex_like(p, t1.ceil() as usize, curve.at(t1), 0.0));
            p.vertices = vertices;
            p.is_closed = false;
        }
        _ => {}
    }
    out
}

/// Put the `ranges` of its curve in place of `source`, each as an entity of its own.
fn replace(
    doc: &mut CadDocument,
    touched: &mut Touched,
    source: &EntityType,
    curve: &Curve,
    ranges: &[(f64, f64)],
) -> Result<()> {
    let handle = source.common().handle;
    doc.remove_entity(handle);
    touched.removed.push(handle);
    for &(t0, t1) in ranges {
        let part = piece(source, curve, t0, t1);
        touched.created.push(super::clone_entity_fresh(doc, &part)?);
    }
    Ok(())
}

/// Cut or lengthen `source` itself to one range of its curve.
fn reshape(
    doc: &mut CadDocument,
    touched: &mut Touched,
    source: &EntityType,
    curve: &Curve,
    (t0, t1): (f64, f64),
) -> Result<()> {
    let handle = source.common().handle;
    *super::entity_mut(doc, handle)? = piece(source, curve, t0, t1);
    touched.modified.push(handle);
    Ok(())
}

/// Add `entity` on the layer and in the style of `like`, without the data attached to it.
fn add_like(
    doc: &mut CadDocument,
    touched: &mut Touched,
    like: &EntityType,
    mut entity: EntityType,
) -> Result<()> {
    let common = entity.common_mut();
    *common = like.common().clone();
    common.extended_data = Default::default();
    common.graphic_data = None;
    touched
        .created
        .push(super::clone_entity_fresh(doc, &entity)?);
    Ok(())
}

/// World segments of the edges that cut `target` or stop it: the ones named, or with none named
/// every other curve Model Space shows. `visible_layers`, when given, alone decides what is
/// shown, as it does for a viewport; without it the layers of the file do.
fn edge_segs(
    doc: &CadDocument,
    target: &EntityType,
    edges: &[String],
    visible_layers: Option<&HashSet<String>>,
) -> Result<Vec<Seg>> {
    let target = target.common().handle;
    let mut out = Vec::new();
    for handle in super::resolve_all(doc, edges)? {
        if let Some(edge) = doc.get_entity(handle).filter(|_| handle != target) {
            out.extend(Curve::of(edge)?.world());
        }
    }
    if !edges.is_empty() {
        return Ok(out);
    }
    for entity in doc.model_space_entities() {
        let common = entity.common();
        let shown = match visible_layers {
            Some(layers) => layers.contains(common.layer.as_str()),
            None => doc.layers.get(&common.layer).is_none_or(|l| l.is_visible()),
        };
        if common.handle != target
            && !common.invisible
            && shown
            && let Ok(curve) = Curve::of(entity)
        {
            out.extend(curve.world());
        }
    }
    Ok(out)
}

/// `curve` moved `d` to its left, to its right when negative, with the entity segment each part
/// came from. A corner is mitered where the neighbors still meet and rounded about the old
/// vertex where they part; a segment the move turns around is dropped. `None` when nothing is
/// left, or when what is left no longer joins up.
fn offset_segs(curve: &Curve, d: f64) -> Option<Vec<(usize, Seg)>> {
    let total = curve.segs.len();
    let moved = curve.segs.iter().enumerate();
    let mut parts: Vec<(usize, Seg)> = moved
        .filter_map(|(i, seg)| Some((i, seg.offset(d)?)))
        .collect();
    loop {
        let n = parts.len();
        if n == 0 || (curve.closed && total > 1 && n < 2) {
            return None;
        }
        let joints = if n == 1 {
            0
        } else if curve.closed {
            n
        } else {
            n - 1
        };
        // Where each part is to meet the next; `None` where their carriers never do.
        let corner = |j: usize| {
            let (a, b) = (parts[j].1, parts[(j + 1) % n].1);
            let (end, start) = (a.at(1.0), b.at(0.0));
            if end.dist(start) <= EPS {
                return Some(end);
            }
            let near = along(end, sub(start, end), 0.5);
            let crossings = meet(&a, &b).into_iter();
            crossings.min_by(|p, q| p.dist(near).total_cmp(&q.dist(near)))
        };
        let corners: Vec<Option<Point>> = (0..joints).map(corner).collect();
        let cut = |(k, &(i, seg)): (usize, &(usize, Seg))| {
            let before = if curve.closed && joints > 0 {
                corners[(k + n - 1) % n]
            } else {
                k.checked_sub(1).and_then(|j| corners[j])
            };
            let after = corners.get(k).copied().flatten();
            let u0 = before.map_or(0.0, |p| seg.param(p));
            let u1 = after.map_or(1.0, |p| seg.param(p));
            (u1 - u0 > seg.slack()).then(|| (i, seg.part(u0, u1)))
        };
        let kept: Vec<(usize, Seg)> = parts.iter().enumerate().filter_map(cut).collect();
        if kept.len() < n {
            parts = kept;
            continue;
        }
        let mut out = Vec::with_capacity(n);
        for (k, &(i, seg)) in kept.iter().enumerate() {
            out.push((i, seg));
            if k < joints && corners[k].is_none() {
                let (next_i, next) = kept[(k + 1) % n];
                // Only neighbors in the entity share the vertex a rounded corner turns about.
                if (i + 1) % total != next_i {
                    return None;
                }
                let c = curve.segs[i].at(1.0);
                let (start, end) = (angle(sub(seg.at(1.0), c)), angle(sub(next.at(0.0), c)));
                let turn = -d.signum();
                let sweep = turn * ((end - start) * turn).rem_euclid(TAU);
                if sweep.abs() > PI + 1e-9 {
                    return None;
                }
                let r = d.abs();
                out.push((i, Seg::Arc { c, r, start, sweep }));
            }
        }
        return Some(out);
    }
}

/// Add a copy of the LINE, ARC, CIRCLE, or LWPOLYLINE `handle` at `distance` from it, on the side
/// of `side_point`.
pub(super) fn apply_offset(
    doc: &mut CadDocument,
    handle: &str,
    distance: f64,
    side_point: [f64; 2],
    touched: &mut Touched,
) -> Result<()> {
    if distance.is_nan() || distance <= 0.0 {
        bail!("offset distance must be greater than 0, not {distance}");
    }
    let (source, curve) = fetch(doc, handle)?;
    let left = curve.left_of(curve.local(pt(side_point)));
    let d = if left { distance } else { -distance };
    let parts = offset_segs(&curve, d).ok_or_else(|| {
        anyhow!(
            "offsetting entity {:X} by {distance} toward that side collapses it",
            source.common().handle
        )
    })?;
    let mut copy = source.clone();
    match (&mut copy, parts[0].1) {
        (EntityType::Line(l), Seg::Line(a, b)) => {
            (l.start.x, l.start.y, l.end.x, l.end.y) = (a.x, a.y, b.x, b.y);
        }
        (EntityType::Circle(c), Seg::Arc { r, .. }) => c.radius = r,
        (EntityType::Arc(a), Seg::Arc { r, .. }) => a.radius = r,
        (EntityType::LwPolyline(p), _) => {
            let vertex = |&(i, seg): &(usize, Seg)| vertex_like(p, i, seg.at(0.0), seg.bulge());
            let mut vertices: Vec<LwVertex> = parts.iter().map(vertex).collect();
            if let (false, Some(&(i, last))) = (curve.closed, parts.last()) {
                vertices.push(vertex_like(p, i + 1, last.at(1.0), 0.0));
            }
            p.vertices = vertices;
        }
        _ => {}
    }
    touched.created.push(super::clone_entity_fresh(doc, &copy)?);
    Ok(())
}

/// Cut from `target` the stretch under `pick_point`, between the nearest places on either side
/// where a cutting edge meets it. What is left of it replaces it as up to two new entities.
pub(super) fn apply_trim(
    doc: &mut CadDocument,
    target: &str,
    cutting_edges: &[String],
    pick_point: [f64; 2],
    visible_layers: Option<&HashSet<String>>,
    touched: &mut Touched,
) -> Result<()> {
    let (source, curve) = fetch(doc, target)?;
    let handle = source.common().handle;
    let world = curve.world();
    let cutters = edge_segs(doc, &source, cutting_edges, visible_layers)?;
    let cuts = hits(&world, &cutters, curve.closed);
    let pick = nearest(&world, pt(pick_point));
    let below = cuts.iter().copied().rfind(|&t| t <= pick);
    let above = cuts.iter().copied().find(|&t| t > pick);
    let keep: Vec<(f64, f64)> = if curve.closed {
        let [first, .., last] = cuts[..] else {
            bail!("entity {handle:X} is closed, and the cutting edges do not cross it twice");
        };
        // What is left runs from the cut past the pick, around the loop, to the cut before it.
        vec![(above.unwrap_or(first), below.unwrap_or(last))]
    } else {
        if cuts.is_empty() {
            bail!("no cutting edge meets entity {handle:X}");
        }
        let n = world.len() as f64;
        let sides = [(0.0, below.unwrap_or(0.0)), (above.unwrap_or(n), n)];
        sides.into_iter().filter(|(from, to)| to > from).collect()
    };
    replace(doc, touched, &source, &curve, &keep)
}

/// Lengthen the LINE or ARC `target` from its end nearest `pick_point`, along its own line or
/// circle, as far as the first boundary edge in the way.
pub(super) fn apply_extend(
    doc: &mut CadDocument,
    target: &str,
    boundary_edges: &[String],
    pick_point: [f64; 2],
    visible_layers: Option<&HashSet<String>>,
    touched: &mut Touched,
) -> Result<()> {
    let (source, curve) = fetch(doc, target)?;
    let handle = source.common().handle;
    if !matches!(source, EntityType::Line(_) | EntityType::Arc(_)) {
        bail!(
            "entity {handle:X} is {}, and only a LINE or an ARC can be extended",
            source.as_entity().entity_type()
        );
    }
    let seg = curve.world()[0];
    let pick = pt(pick_point);
    let from_end = seg.at(1.0).dist(pick) < seg.at(0.0).dist(pick);
    let end = if from_end { 1.0 } else { 0.0 };
    // An arc runs on around its circle, at most until it closes; a line never comes back.
    let turns = match seg {
        Seg::Line(..) => f64::INFINITY,
        Seg::Arc { sweep, .. } => TAU / sweep.abs(),
    };
    let boundaries = edge_segs(doc, &source, boundary_edges, visible_layers)?;
    let reached = boundaries.iter().flat_map(|edge| {
        let on_edge = meet(&seg, edge).into_iter();
        on_edge.filter(|p| edge.has(edge.param(*p)))
    });
    let ahead = reached.filter_map(|p| {
        let u = seg.param(p);
        let u = if seg.has(u) {
            f64::NAN
        } else if from_end == (u > 1.0) {
            u
        } else if from_end {
            u + turns
        } else {
            u - turns
        };
        u.is_finite().then_some(u)
    });
    let to = ahead
        .min_by(|a, b| (a - end).abs().total_cmp(&(b - end).abs()))
        .ok_or_else(|| anyhow!("no boundary edge lies ahead of that end of entity {handle:X}"))?;
    let range = if from_end { (0.0, to) } else { (to, 1.0) };
    reshape(doc, touched, &source, &curve, range)
}

/// Whether a segment cut at `u` keeps what lies after it: the side `pick` is on, and with the
/// pick at the cut itself the longer one.
fn keeps_forward(seg: Seg, u: f64, pick: Point) -> bool {
    let picked = seg.param(pick).clamp(0.0, 1.0);
    if picked == u { u < 0.5 } else { picked > u }
}

/// End the one segment of `curve` at the world point `at`, keeping the side of `pick`.
fn end_at(
    doc: &mut CadDocument,
    touched: &mut Touched,
    (source, curve): &(EntityType, Curve),
    at: Point,
    pick: Point,
) -> Result<()> {
    let seg = curve.world()[0];
    let u = seg.param(at);
    let range = if keeps_forward(seg, u, pick) {
        (u, 1.0)
    } else {
        (0.0, u)
    };
    reshape(doc, touched, source, curve, range)
}

/// Round the corner between two LINE or ARC entities with an arc of `radius` tangent to both,
/// cutting or lengthening each to where the arc touches it and keeping the side picked. A
/// radius of 0 makes a sharp corner and adds nothing. Parallel lines are joined by a half
/// circle across the gap between them.
pub(super) fn apply_fillet(
    doc: &mut CadDocument,
    first: &str,
    second: &str,
    radius: f64,
    pick1: [f64; 2],
    pick2: [f64; 2],
    touched: &mut Touched,
) -> Result<()> {
    if !(0.0..).contains(&radius) {
        bail!("fillet radius must be 0 or more, not {radius}");
    }
    let [one, two] = pair(doc, first, second, "fillet", true)?;
    let (a, b) = (one.1.world()[0], two.1.world()[0]);
    let (p1, p2) = (pt(pick1), pt(pick2));
    let (h1, h2) = (one.0.common().handle, two.0.common().handle);
    // Where the fillet touches each entity, the arc from the first touch to the second, and the
    // side of the second entity to keep.
    let parallel = matches!((a, b), (Seg::Line(..), Seg::Line(..))) && meet(&a, &b).is_empty();
    let (t1, t2, arc, p2) = if parallel {
        // A half circle from the end of the first line nearest its pick, across the gap.
        let t1 = if a.at(0.0).dist(p1) <= a.at(1.0).dist(p1) {
            a.at(0.0)
        } else {
            a.at(1.0)
        };
        let t2 = b.at(b.param(t1));
        if t1.dist(t2) <= EPS {
            bail!("entities {h1:X} and {h2:X} lie on one line, which leaves no corner to fillet");
        }
        let c = along(t1, sub(t2, t1), 0.5);
        let outward = sub(t1, a.at(0.5));
        let sweep = if cross(sub(t1, c), outward) > 0.0 {
            PI
        } else {
            -PI
        };
        let (r, start) = (c.dist(t1), angle(sub(t1, c)));
        let arc = Seg::Arc { c, r, start, sweep };
        // The second line keeps what runs beside the first, not what overshoots it.
        (t1, t2, Some(arc), along(t2, outward, -1.0))
    } else {
        // The center keeps `radius` from both carriers: beside a line, inside or outside a circle.
        let centers = |seg: Seg| -> Vec<Seg> {
            match seg {
                Seg::Line(..) => {
                    let sides = [radius, -radius].into_iter();
                    sides.filter_map(|d| seg.offset(d)).collect()
                }
                Seg::Arc { c, r, start, sweep } => {
                    let radii = [r + radius, (r - radius).abs()].into_iter();
                    let circle = |r: f64| Seg::Arc { c, r, start, sweep };
                    radii.filter(|&r| r > EPS).map(circle).collect()
                }
            }
        };
        let touch = |seg: Seg, center: Point| match seg {
            Seg::Line(..) => seg.at(seg.param(center)),
            Seg::Arc { c, r, .. } => {
                let out = unit(sub(center, c));
                let ends = [along(c, out, r), along(c, out, -r)].into_iter();
                let off = |p: &Point| (p.dist(center) - radius).abs();
                ends.min_by(|p, q| off(p).total_cmp(&off(q))).unwrap_or(c)
            }
        };
        // The direction along `seg` from the touch `t` into what is kept of it.
        let kept = |seg: Seg, t: Point, pick: Point| {
            let u = seg.param(t);
            let way = if keeps_forward(seg, u, pick) {
                1.0
            } else {
                -1.0
            };
            along(Point::ZERO, seg.tangent(u), way)
        };
        let mut best: Option<(f64, Point, Point, Point)> = None;
        for (la, lb) in centers(a)
            .into_iter()
            .flat_map(|la| centers(b).into_iter().map(move |lb| (la, lb)))
        {
            for c in meet(&la, &lb) {
                let (t1, t2) = (touch(a, c), touch(b, c));
                // A fillet leaves each entity running away from the other touch, so that the
                // short arc between the touches carries one smoothly into the other.
                let chord = sub(t2, t1);
                let smooth = radius == 0.0
                    || (dot(kept(a, t1, p1), chord) < 0.0 && dot(kept(b, t2, p2), chord) > 0.0);
                let score = t1.dist(p1) + t2.dist(p2);
                if smooth && best.is_none_or(|(held, ..)| score < held) {
                    best = Some((score, c, t1, t2));
                }
            }
        }
        let Some((_, c, t1, t2)) = best else {
            bail!("no fillet of radius {radius} joins entities {h1:X} and {h2:X} at those picks");
        };
        let (from, to) = (sub(t1, c), sub(t2, c));
        let arc = Seg::Arc {
            c,
            r: radius,
            start: angle(from),
            sweep: cross(from, to).atan2(dot(from, to)),
        };
        (t1, t2, Some(arc).filter(|arc| arc.length() > EPS), p2)
    };
    end_at(doc, touched, &one, t1, p1)?;
    end_at(doc, touched, &two, t2, p2)?;
    if let Some(Seg::Arc { c, r, start, sweep }) = arc {
        let (from, to) = (start.min(start + sweep), start.max(start + sweep));
        let center = Vector3::new(c.x, c.y, level(&one.0));
        let arc = ArcEntity::from_center_radius_angles(
            center,
            r,
            from.rem_euclid(TAU),
            to.rem_euclid(TAU),
        );
        add_like(doc, touched, &one.0, EntityType::Arc(arc))?;
    }
    Ok(())
}

/// Cut the corner between two LINE entities: `first` ends `dist1` short of where the two would
/// meet and `second` `dist2` short, each on the side picked, with a line across the gap unless
/// both distances are 0.
#[allow(clippy::too_many_arguments)]
pub(super) fn apply_chamfer(
    doc: &mut CadDocument,
    first: &str,
    second: &str,
    dist1: f64,
    dist2: f64,
    pick1: [f64; 2],
    pick2: [f64; 2],
    touched: &mut Touched,
) -> Result<()> {
    if !(0.0..).contains(&dist1) || !(0.0..).contains(&dist2) {
        bail!("chamfer distances must be 0 or more, not {dist1} and {dist2}");
    }
    let [one, two] = pair(doc, first, second, "chamfer", false)?;
    let (a, b) = (one.1.world()[0], two.1.world()[0]);
    let Some(&corner) = meet(&a, &b).first() else {
        bail!(
            "entities {:X} and {:X} are parallel, which leaves no corner to chamfer",
            one.0.common().handle,
            two.0.common().handle
        );
    };
    // Both cuts are settled before either line changes.
    let mut cuts = Vec::new();
    for ((source, _), seg, dist, pick) in [(&one, a, dist1, pick1), (&two, b, dist2, pick2)] {
        let u = seg.param(corner);
        let step = dist / seg.length();
        let forward = keeps_forward(seg, u, pt(pick));
        let cut = if forward { u + step } else { u - step };
        let range = if forward { (cut, 1.0) } else { (0.0, cut) };
        if range.1 <= range.0 {
            bail!(
                "a chamfer distance of {dist} leaves nothing of entity {:X}",
                source.common().handle
            );
        }
        cuts.push((seg.at(cut), range));
    }
    for ((source, curve), &(_, range)) in [&one, &two].into_iter().zip(&cuts) {
        reshape(doc, touched, source, curve, range)?;
    }
    if dist1 > 0.0 || dist2 > 0.0 {
        let z = level(&one.0);
        let at = |p: Point| Vector3::new(p.x, p.y, z);
        let bevel = Line::from_points(at(cuts[0].0), at(cuts[1].0));
        add_like(doc, touched, &one.0, EntityType::Line(bevel))?;
    }
    Ok(())
}

/// Move by `(dx, dy)` what `crossing_box` holds of the entities: the ends of a LINE and the
/// vertices of an LWPOLYLINE that are in it, each on its own, and the whole of a CIRCLE, ARC,
/// TEXT, MTEXT, or INSERT whose center or insertion point is. The edge of the box is inside.
pub(super) fn apply_stretch(
    doc: &mut CadDocument,
    handles: &[String],
    crossing_box: [f64; 4],
    dx: f64,
    dy: f64,
    touched: &mut Touched,
) -> Result<()> {
    let [x0, y0, x1, y1] = crossing_box;
    let inside = |p: Point| {
        (x0.min(x1)..=x0.max(x1)).contains(&p.x) && (y0.min(y1)..=y0.max(y1)).contains(&p.y)
    };
    for handle in super::resolve_all(doc, handles)? {
        let entity = super::entity_mut(doc, handle)?;
        let mut moved = false;
        match entity {
            EntityType::Line(l) => {
                for end in [&mut l.start, &mut l.end] {
                    if inside(xy(*end)) {
                        (end.x, end.y) = (end.x + dx, end.y + dy);
                        moved = true;
                    }
                }
            }
            EntityType::LwPolyline(p) => {
                let to_world = ocs(p.normal, p.elevation);
                let at = |v: &LwVertex| to_world.apply(Point::new(v.location.x, v.location.y));
                // Only a polyline with a vertex to move has to lie flat.
                if p.vertices.iter().any(|v| inside(at(v))) {
                    let back = plane(handle, p.normal, p.elevation)?.inverse();
                    for vertex in &mut p.vertices {
                        let from = at(vertex);
                        if let (true, Some(back)) = (inside(from), back) {
                            let to = back.apply(Point::new(from.x + dx, from.y + dy));
                            vertex.location = Vector2::new(to.x, to.y);
                        }
                    }
                    moved = true;
                }
            }
            EntityType::Circle(_)
            | EntityType::Arc(_)
            | EntityType::Text(_)
            | EntityType::MText(_)
            | EntityType::Insert(_) => {
                let anchor = super::grips(entity).into_iter().next();
                if anchor.is_some_and(|g| inside(Point::new(g.x, g.y))) {
                    let by = Vector3::new(dx, dy, 0.0);
                    entity.apply_transform(&Transform::from_translation(by));
                    moved = true;
                }
            }
            _ => {}
        }
        if moved {
            touched.modified.push(handle);
        }
    }
    Ok(())
}

/// Chain LINE, ARC, and open LWPOLYLINE entities whose ends lie within `tol` of each other into
/// one LWPOLYLINE on the layer and in the style of the first, closed when its two ends meet.
pub(super) fn apply_join(
    doc: &mut CadDocument,
    handles: &[String],
    tol: f64,
    touched: &mut Touched,
) -> Result<()> {
    if !(0.0..).contains(&tol) {
        bail!("join tolerance must be 0 or more, not {tol}");
    }
    let all = super::resolve_all(doc, handles)?;
    if all.len() < 2 {
        bail!("join needs at least two entities");
    }
    let mut paths = Vec::new();
    for &handle in &all {
        let curve = Curve::of(get(doc, handle)?)?;
        if curve.closed {
            bail!("entity {handle:X} is closed, which leaves it no end to join at");
        }
        paths.push((handle, curve.world_vertices()));
    }
    let first = get(doc, all[0])?.clone();
    let mut chain = paths.remove(0).1;
    // The chain grows at its tail, and is turned around when nothing more meets it there.
    let mut turned = 0;
    while !paths.is_empty() && turned < 2 {
        let tail = chain[chain.len() - 1].0;
        let ends = paths
            .iter()
            .enumerate()
            .flat_map(|(i, (_, path))| [(i, false, path[0].0), (i, true, path[path.len() - 1].0)]);
        let meeting: Vec<_> = ends.filter(|(_, _, p)| p.dist(tail) <= tol).collect();
        match meeting[..] {
            [] => {
                chain = geom::reverse_polyline(&chain, false);
                turned += 1;
            }
            [(i, backward, _)] => {
                let (_, mut path) = paths.remove(i);
                if backward {
                    path = geom::reverse_polyline(&path, false);
                }
                let last = chain.len() - 1;
                chain[last].1 = path[0].1;
                chain.extend_from_slice(&path[1..]);
                turned = 0;
            }
            _ => bail!(
                "more than two of the entities to join meet at ({}, {}), where the chain could run either way",
                tail.x,
                tail.y
            ),
        }
    }
    if let Some((handle, _)) = paths.first() {
        bail!("entity {handle:X} ends within {tol} of no end of the chain");
    }
    let closed = chain.len() > 2 && chain[0].0.dist(chain[chain.len() - 1].0) <= tol;
    if closed {
        chain.pop();
    }
    let vertex = |&(p, bulge): &(Point, f64)| LwVertex::with_bulge(Vector2::new(p.x, p.y), bulge);
    let mut joined = LwPolyline::new();
    joined.vertices = chain.iter().map(vertex).collect();
    joined.is_closed = closed;
    joined.elevation = level(&first);
    for handle in all {
        doc.remove_entity(handle);
        touched.removed.push(handle);
    }
    add_like(doc, touched, &first, EntityType::LwPolyline(joined))
}

/// Remove from the LINE, ARC, CIRCLE, or LWPOLYLINE `handle` what lies between the points of it
/// nearest `p1` and `p2`, leaving up to two new entities in its place. A circle loses its part
/// counterclockwise from `p1` to `p2`; a closed polyline the part from `p1` on to `p2` in the order
/// of its vertices. Where the two points are one, an open curve is split in two there.
pub(super) fn apply_break(
    doc: &mut CadDocument,
    handle: &str,
    p1: [f64; 2],
    p2: [f64; 2],
    touched: &mut Touched,
) -> Result<()> {
    let (source, curve) = fetch(doc, handle)?;
    let world = curve.world();
    let n = world.len() as f64;
    let (t1, t2) = (nearest(&world, pt(p1)), nearest(&world, pt(p2)));
    let keep: Vec<(f64, f64)> = if curve.closed {
        let circle = matches!(source, EntityType::Circle(_));
        if circle && t1 == t2 {
            bail!(
                "the two break points fall on one point of circle {:X}, which leaves no part to remove",
                source.common().handle
            );
        }
        // A circle is stored clockwise when its extrusion is -Z.
        let (from, to) = if circle && curve.to_world.det() < 0.0 {
            (t1, t2)
        } else {
            (t2, t1)
        };
        vec![(from % n, to % n)]
    } else {
        let sides = [(0.0, t1.min(t2)), (t1.max(t2), n)];
        sides.into_iter().filter(|(from, to)| to > from).collect()
    };
    replace(doc, touched, &source, &curve, &keep)
}

#[cfg(test)]
mod tests {
    use acadrust::DxfWriter;
    use acadrust::entities::{Circle, Text};
    use acadrust::tables::Layer;

    use super::*;
    use crate::load::read_document_bytes;

    const DOWN: Vector3 = Vector3 {
        x: 0.0,
        y: 0.0,
        z: -1.0,
    };

    fn put(doc: &mut CadDocument, entity: EntityType) -> String {
        format!("{:X}", doc.add_entity(entity).unwrap())
    }

    fn line(doc: &mut CadDocument, [x1, y1, x2, y2]: [f64; 4]) -> String {
        let at = |x, y| Vector3::new(x, y, 0.0);
        let line = Line::from_points(at(x1, y1), at(x2, y2));
        put(doc, EntityType::Line(line))
    }

    fn circle(doc: &mut CadDocument, [cx, cy, r]: [f64; 3]) -> String {
        let circle = Circle::from_center_radius(Vector3::new(cx, cy, 0.0), r);
        put(doc, EntityType::Circle(circle))
    }

    fn arc(doc: &mut CadDocument, [cx, cy, r, start_deg, end_deg]: [f64; 5]) -> String {
        let (start, end) = (start_deg.to_radians(), end_deg.to_radians());
        let center = Vector3::new(cx, cy, 0.0);
        let arc = ArcEntity::from_center_radius_angles(center, r, start, end);
        put(doc, EntityType::Arc(arc))
    }

    /// A polyline of `[x, y, bulge]` vertices.
    fn pline(doc: &mut CadDocument, vertices: &[[f64; 3]], closed: bool) -> String {
        let vertex = |&[x, y, bulge]: &[f64; 3]| LwVertex::with_bulge(Vector2::new(x, y), bulge);
        let mut polyline = LwPolyline::new();
        polyline.vertices = vertices.iter().map(vertex).collect();
        polyline.is_closed = closed;
        put(doc, EntityType::LwPolyline(polyline))
    }

    fn handle(hex: &str) -> Handle {
        Handle::new(u64::from_str_radix(hex, 16).unwrap())
    }

    fn entity<'a>(doc: &'a CadDocument, hex: &str) -> &'a EntityType {
        doc.get_entity(handle(hex)).unwrap()
    }

    fn round(v: f64) -> f64 {
        (v * 1e6).round() / 1e6 + 0.0
    }

    /// The grips of an entity, which are the world points that define it: the ends of a line
    /// and then its middle, the center of an arc and then its ends, the vertices of a polyline.
    fn points(doc: &CadDocument, hex: &str) -> Vec<(f64, f64)> {
        let grips = super::super::grips_for_entity(doc, hex).unwrap();
        grips.iter().map(|g| (round(g.x), round(g.y))).collect()
    }

    /// The vertices of a polyline as stored, each `(x, y, bulge)`.
    fn vertices(doc: &CadDocument, hex: &str) -> Vec<(f64, f64, f64)> {
        let EntityType::LwPolyline(p) = entity(doc, hex) else {
            panic!("{hex} is not a polyline");
        };
        let vertex = |v: &LwVertex| (round(v.location.x), round(v.location.y), round(v.bulge));
        p.vertices.iter().map(vertex).collect()
    }

    /// The world point halfway along a one-segment entity.
    fn middle(doc: &CadDocument, hex: &str) -> (f64, f64) {
        let at = Curve::of(entity(doc, hex)).unwrap().world()[0].at(0.5);
        (round(at.x), round(at.y))
    }

    /// The handles a solver created, and those it removed.
    fn changes(touched: &mut Touched) -> (Vec<String>, Vec<String>) {
        let hex = |handles: &mut Vec<Handle>| -> Vec<String> {
            handles.drain(..).map(|h| format!("{h:X}")).collect()
        };
        (hex(&mut touched.created), hex(&mut touched.removed))
    }

    fn message(result: Result<()>) -> String {
        result.unwrap_err().to_string()
    }

    #[test]
    fn carriers_meet_exactly_and_a_tangent_touch_is_one_point() {
        let at = |x: f64, y: f64| Point::new(x, y);
        let rounded = |hits: Vec<Point>| -> Vec<(f64, f64)> {
            let mut hits: Vec<_> = hits.iter().map(|p| (round(p.x), round(p.y))).collect();
            hits.sort_by(|a, b| a.partial_cmp(b).unwrap());
            hits
        };
        let circle = |c: Point, r: f64| Seg::Arc {
            c,
            r,
            start: 0.0,
            sweep: TAU,
        };
        let x_axis = Seg::Line(at(0.0, 0.0), at(1.0, 0.0));
        // Lines meet where their carriers do, beyond their ends; parallel ones never.
        let rising = Seg::Line(at(4.0, 2.0), at(5.0, 3.0));
        assert_eq!(rounded(meet(&x_axis, &rising)), [(2.0, 0.0)]);
        assert!(meet(&x_axis, &Seg::Line(at(0.0, 1.0), at(9.0, 1.0))).is_empty());
        // A line crosses a circle twice, touches it once, or misses it.
        let five = circle(at(0.0, 3.0), 5.0);
        assert_eq!(rounded(meet(&x_axis, &five)), [(-4.0, 0.0), (4.0, 0.0)]);
        assert_eq!(rounded(meet(&five, &x_axis)), [(-4.0, 0.0), (4.0, 0.0)]);
        assert_eq!(
            rounded(meet(&x_axis, &circle(at(7.0, 5.0), 5.0))),
            [(7.0, 0.0)]
        );
        assert!(meet(&x_axis, &circle(at(0.0, 6.0), 5.0)).is_empty());
        // Two circles do the same, and concentric ones never meet.
        let other = circle(at(8.0, 3.0), 5.0);
        assert_eq!(rounded(meet(&five, &other)), [(4.0, 0.0), (4.0, 6.0)]);
        assert_eq!(
            rounded(meet(&five, &circle(at(8.0, 3.0), 3.0))),
            [(5.0, 3.0)]
        );
        assert_eq!(
            rounded(meet(&five, &circle(at(2.0, 3.0), 3.0))),
            [(5.0, 3.0)]
        );
        assert!(meet(&five, &circle(at(0.0, 3.0), 2.0)).is_empty());
        assert!(meet(&five, &circle(at(20.0, 3.0), 5.0)).is_empty());
        // Only what falls on both segments is a hit, and two edges through one point hit once.
        let quarter = Seg::Arc {
            c: at(0.0, 0.0),
            r: 5.0,
            start: 0.0,
            sweep: TAU / 4.0,
        };
        let cutters = [
            Seg::Line(at(3.0, 0.0), at(3.0, 9.0)),
            Seg::Line(at(0.0, 4.0), at(9.0, 4.0)),
            Seg::Line(at(-3.0, 0.0), at(-3.0, 9.0)),
        ];
        let found = hits(&[quarter], &cutters, false);
        assert_eq!(found.len(), 1, "{found:?}");
        let on = quarter.at(found[0]);
        assert_eq!((round(on.x), round(on.y)), (3.0, 4.0));
    }

    #[test]
    fn offset_copies_a_line_a_circle_and_an_arc_to_the_picked_side() {
        let mut doc = CadDocument::new();
        let mut t = Touched::default();
        let l = line(&mut doc, [0.0, 0.0, 10.0, 0.0]);
        let c = circle(&mut doc, [0.0, 0.0, 5.0]);
        let a = arc(&mut doc, [20.0, 0.0, 5.0, 0.0, 90.0]);
        apply_offset(&mut doc, &l, 2.0, [5.0, 5.0], &mut t).unwrap();
        apply_offset(&mut doc, &l, 2.0, [5.0, -1.0], &mut t).unwrap();
        apply_offset(&mut doc, &c, 2.0, [1.0, 0.0], &mut t).unwrap();
        apply_offset(&mut doc, &c, 2.0, [9.0, 0.0], &mut t).unwrap();
        apply_offset(&mut doc, &a, 1.0, [21.0, 1.0], &mut t).unwrap();
        apply_offset(&mut doc, &a, 1.0, [30.0, 30.0], &mut t).unwrap();
        assert!(t.modified.is_empty());
        let (new, removed) = changes(&mut t);
        assert!(removed.is_empty());
        let [up, down, inner, outer, small, large] = &new[..] else {
            panic!("six copies, not {new:?}");
        };
        assert_eq!(points(&doc, up), [(0.0, 2.0), (10.0, 2.0), (5.0, 2.0)]);
        assert_eq!(points(&doc, down), [(0.0, -2.0), (10.0, -2.0), (5.0, -2.0)]);
        assert_eq!(points(&doc, inner)[..2], [(0.0, 0.0), (3.0, 0.0)]);
        assert_eq!(points(&doc, outer)[..2], [(0.0, 0.0), (7.0, 0.0)]);
        // An arc keeps its center and its angles.
        assert_eq!(points(&doc, small), [(20.0, 0.0), (24.0, 0.0), (20.0, 4.0)]);
        assert_eq!(points(&doc, large), [(20.0, 0.0), (26.0, 0.0), (20.0, 6.0)]);
        // The originals stay as they were.
        assert_eq!(points(&doc, &l), [(0.0, 0.0), (10.0, 0.0), (5.0, 0.0)]);
        assert_eq!(points(&doc, &a), [(20.0, 0.0), (25.0, 0.0), (20.0, 5.0)]);

        // A circle cannot shrink to nothing or past it, and a distance must be positive.
        for (distance, side) in [(5.0, [1.0, 0.0]), (6.0, [1.0, 0.0])] {
            let refused = message(apply_offset(&mut doc, &c, distance, side, &mut t));
            assert!(refused.contains("collapses it"), "{refused}");
        }
        for distance in [0.0, -1.0, f64::NAN] {
            let refused = message(apply_offset(&mut doc, &c, distance, [9.0, 0.0], &mut t));
            assert!(refused.contains("must be greater than 0"), "{refused}");
        }
        assert!(t.created.is_empty());
    }

    #[test]
    fn offset_miters_polyline_corners_keeps_bulges_and_drops_what_collapses() {
        let mut doc = CadDocument::new();
        let mut t = Touched::default();
        let mut offset = |doc: &mut CadDocument, hex: &str, distance: f64, side: [f64; 2]| {
            apply_offset(doc, hex, distance, side, &mut t)?;
            Ok(changes(&mut t).0.remove(0))
        };
        let corners = [
            [0.0, 0.0, 0.0],
            [10.0, 0.0, 0.0],
            [10.0, 10.0, 0.0],
            [0.0, 10.0, 0.0],
        ];
        let rect = pline(&mut doc, &corners, true);
        let inside = offset(&mut doc, &rect, 1.0, [5.0, 5.0]).unwrap();
        let inner = [
            (1.0, 1.0, 0.0),
            (9.0, 1.0, 0.0),
            (9.0, 9.0, 0.0),
            (1.0, 9.0, 0.0),
        ];
        assert_eq!(vertices(&doc, &inside), inner);
        let outside = offset(&mut doc, &rect, 1.0, [5.0, -3.0]).unwrap();
        let outer = [
            (-1.0, -1.0, 0.0),
            (11.0, -1.0, 0.0),
            (11.0, 11.0, 0.0),
            (-1.0, 11.0, 0.0),
        ];
        assert_eq!(vertices(&doc, &outside), outer);
        assert!(matches!(entity(&doc, &outside), EntityType::LwPolyline(p) if p.is_closed));
        // Past the middle every side turns around, and nothing is left.
        let refused = message(offset(&mut doc, &rect, 6.0, [5.0, 5.0]).map(drop));
        assert!(refused.contains("collapses it"), "{refused}");

        // A slot: two lines joined by half circles, which stay tangent at any distance.
        let slot = [
            [0.0, 0.0, 0.0],
            [10.0, 0.0, 1.0],
            [10.0, 10.0, 0.0],
            [0.0, 10.0, 1.0],
        ];
        let slot = pline(&mut doc, &slot, true);
        let wider = offset(&mut doc, &slot, 1.0, [5.0, -2.0]).unwrap();
        let wide = [
            (0.0, -1.0, 0.0),
            (10.0, -1.0, 1.0),
            (10.0, 11.0, 0.0),
            (0.0, 11.0, 1.0),
        ];
        assert_eq!(vertices(&doc, &wider), wide);
        let narrower = offset(&mut doc, &slot, 1.0, [5.0, 5.0]).unwrap();
        let narrow = [
            (0.0, 1.0, 0.0),
            (10.0, 1.0, 1.0),
            (10.0, 9.0, 0.0),
            (0.0, 9.0, 1.0),
        ];
        assert_eq!(vertices(&doc, &narrower), narrow);
        // Its half circles have a radius of 5, and further inside nothing of it is left.
        assert!(offset(&mut doc, &slot, 5.5, [5.0, 5.0]).is_err());

        // A short bevel between two walls turns around 3 inside them and is dropped; the
        // walls then meet each other.
        let bevel = [
            [0.0, 0.0, 0.0],
            [10.0, 0.0, 0.0],
            [11.0, 1.0, 0.0],
            [11.0, 10.0, 0.0],
        ];
        let bevel = pline(&mut doc, &bevel, false);
        let kept = offset(&mut doc, &bevel, 0.5, [5.0, 5.0]).unwrap();
        assert_eq!(vertices(&doc, &kept).len(), 4);
        let dropped = offset(&mut doc, &bevel, 3.0, [5.0, 5.0]).unwrap();
        assert_eq!(
            vertices(&doc, &dropped),
            [(0.0, 3.0, 0.0), (8.0, 3.0, 0.0), (8.0, 10.0, 0.0)]
        );

        // Where a line doubles back its two sides never meet, and the corner is rounded.
        let spike = pline(
            &mut doc,
            &[[0.0, 0.0, 0.0], [10.0, 0.0, 0.0], [4.0, 0.0, 0.0]],
            false,
        );
        let around = offset(&mut doc, &spike, 1.0, [2.0, 3.0]).unwrap();
        let round_end = [
            (0.0, 1.0, 0.0),
            (10.0, 1.0, -1.0),
            (10.0, -1.0, 0.0),
            (4.0, -1.0, 0.0),
        ];
        assert_eq!(vertices(&doc, &around), round_end);

        // A line into an arc that bends away: outside the bend each is lengthened to the miter.
        let bend = (PI / 8.0).tan();
        let hook = pline(
            &mut doc,
            &[[0.0, 0.0, 0.0], [10.0, 0.0, -bend], [5.0, -5.0, 0.0]],
            false,
        );
        let outside = offset(&mut doc, &hook, 1.0, [5.0, 3.0]).unwrap();
        let miter = (round(5.0 + 35.0_f64.sqrt()), 1.0);
        let got = vertices(&doc, &outside);
        assert_eq!((got[0], (got[1].0, got[1].1)), ((0.0, 1.0, 0.0), miter));
        assert_eq!((got[2].0, got[2].1), (5.0, -6.0));
        // The lengthened arc still turns about (5, 0) with a radius of 6.
        let Seg::Arc { c, r, .. } = Curve::of(entity(&doc, &outside)).unwrap().segs[1] else {
            panic!("the second segment is an arc");
        };
        assert_eq!((round(c.x), round(c.y), round(r)), (5.0, 0.0, 6.0));
    }

    #[test]
    fn a_mirrored_plane_is_kept_and_a_tilted_one_refused() {
        let mut doc = CadDocument::new();
        let mut t = Touched::default();
        // An extrusion of -Z stores x mirrored: these run from (0, 0) by (10, 0) to (10, 10).
        let at = |x: f64, y: f64| Vector2::new(x, y);
        let mut wall = LwPolyline::from_points(vec![at(0.0, 0.0), at(-10.0, 0.0), at(-10.0, 10.0)]);
        (wall.normal, wall.elevation) = (DOWN, 2.0);
        let wall = put(&mut doc, EntityType::LwPolyline(wall));
        assert_eq!(points(&doc, &wall), [(0.0, 0.0), (10.0, 0.0), (10.0, 10.0)]);
        apply_offset(&mut doc, &wall, 1.0, [5.0, 3.0], &mut t).unwrap();
        let inside = changes(&mut t).0.remove(0);
        assert_eq!(points(&doc, &inside), [(0.0, 1.0), (9.0, 1.0), (9.0, 10.0)]);
        let EntityType::LwPolyline(p) = entity(&doc, &inside) else {
            panic!("a polyline");
        };
        assert_eq!((p.normal, p.elevation), (DOWN, 2.0));
        assert_eq!(vertices(&doc, &inside)[1], (-9.0, 1.0, 0.0));

        // A circle about world (30, 0), cut by the x axis and picked at its top.
        let mut ring = Circle::from_center_radius(Vector3::new(-30.0, 0.0, 3.0), 5.0);
        ring.normal = DOWN;
        let ring = put(&mut doc, EntityType::Circle(ring));
        let axis = line(&mut doc, [20.0, 0.0, 40.0, 0.0]);
        apply_trim(&mut doc, &ring, &[axis], [30.0, 5.0], None, &mut t).unwrap();
        let lower = changes(&mut t).0.remove(0);
        let mut ends = points(&doc, &lower);
        assert_eq!(ends.remove(0), (30.0, 0.0));
        ends.sort_by(|a, b| a.partial_cmp(b).unwrap());
        assert_eq!(ends, [(25.0, 0.0), (35.0, 0.0)]);
        assert_eq!(middle(&doc, &lower), (30.0, -5.0));
        let EntityType::Arc(a) = entity(&doc, &lower) else {
            panic!("an arc");
        };
        assert_eq!((a.normal, a.center.z), (DOWN, 3.0));

        // A break leaves the same world arc of a circle whichever way it is stored.
        let mut flipped = Circle::from_center_radius(Vector3::new(-30.0, 40.0, 0.0), 5.0);
        flipped.normal = DOWN;
        let flipped = put(&mut doc, EntityType::Circle(flipped));
        let plain = circle(&mut doc, [30.0, 40.0, 5.0]);
        for ring in [&flipped, &plain] {
            apply_break(&mut doc, ring, [35.0, 40.0], [30.0, 45.0], &mut t).unwrap();
            let left = changes(&mut t).0.remove(0);
            let mut ends = points(&doc, &left).split_off(1);
            ends.sort_by(|a, b| a.partial_cmp(b).unwrap());
            assert_eq!(ends, [(30.0, 45.0), (35.0, 40.0)], "{ring}");
            let below_left = (round(30.0 - 12.5_f64.sqrt()), round(40.0 - 12.5_f64.sqrt()));
            assert_eq!(middle(&doc, &left), below_left, "{ring}");
        }

        // An arc from world (15, 60) clockwise to (20, 65) runs on to a boundary below it.
        let mut bow = ArcEntity::from_center_radius_angles(
            Vector3::new(-20.0, 60.0, 0.0),
            5.0,
            0.0,
            PI / 2.0,
        );
        bow.normal = DOWN;
        let bow = put(&mut doc, EntityType::Arc(bow));
        let floor = line(&mut doc, [20.0, 57.0, 30.0, 57.0]);
        apply_extend(&mut doc, &bow, &[floor], [20.0, 65.0], None, &mut t).unwrap();
        assert_eq!(
            points(&doc, &bow),
            [(20.0, 60.0), (15.0, 60.0), (24.0, 57.0)]
        );
        assert!(matches!(entity(&doc, &bow), EntityType::Arc(a) if a.normal == DOWN));
        assert_eq!(std::mem::take(&mut t.modified), [handle(&bow)]);

        // A tilted circle shows as an ellipse, which no solver takes for a circle.
        let tilt = Vector3::new(0.0, 0.6, 0.8);
        let mut leaning = Circle::from_center_radius(Vector3::new(0.0, 80.0, 0.0), 5.0);
        leaning.normal = tilt;
        let leaning = put(&mut doc, EntityType::Circle(leaning));
        let mut ramp = LwPolyline::from_points(vec![at(0.0, 80.0), at(10.0, 80.0)]);
        ramp.normal = tilt;
        let ramp = put(&mut doc, EntityType::LwPolyline(ramp));
        let flat = line(&mut doc, [10.0, 80.0, 20.0, 80.0]);
        let across = line(&mut doc, [-10.0, 80.0, 10.0, 80.0]);
        let before = points(&doc, &ramp);
        // A box around the far end of the ramp, as the plan shows it.
        let (x, y) = before[1];
        let held = [x - 1.0, y - 1.0, x + 1.0, y + 1.0];
        let refusals = [
            apply_offset(&mut doc, &leaning, 1.0, [0.0, 80.0], &mut t),
            apply_trim(
                &mut doc,
                &leaning,
                std::slice::from_ref(&across),
                [0.0, 85.0],
                None,
                &mut t,
            ),
            apply_trim(
                &mut doc,
                &across,
                std::slice::from_ref(&leaning),
                [0.0, 80.0],
                None,
                &mut t,
            ),
            apply_break(&mut doc, &leaning, [5.0, 80.0], [0.0, 85.0], &mut t),
            apply_stretch(
                &mut doc,
                std::slice::from_ref(&ramp),
                held,
                1.0,
                0.0,
                &mut t,
            ),
            apply_join(&mut doc, &[ramp.clone(), flat], 0.0, &mut t),
        ];
        for refused in refusals.map(message) {
            assert!(refused.contains("tilted plane"), "{refused}");
        }
        // A stretch that holds no vertex of the ramp has nothing of it to distort.
        apply_stretch(
            &mut doc,
            std::slice::from_ref(&ramp),
            [50.0, 50.0, 60.0, 60.0],
            1.0,
            0.0,
            &mut t,
        )
        .unwrap();
        assert_eq!(points(&doc, &ramp), before);
        assert!(t.created.is_empty() && t.modified.is_empty() && t.removed.is_empty());
    }

    #[test]
    fn trim_removes_the_picked_stretch_between_cutting_edges() {
        let mut doc = CadDocument::new();
        let mut t = Touched::default();
        let at3 = line(&mut doc, [3.0, -5.0, 3.0, 100.0]);
        let at7 = line(&mut doc, [7.0, -5.0, 7.0, 100.0]);
        let both = [at3.clone(), at7.clone()];
        // Between two edges: two pieces are left, under handles of their own.
        let through = line(&mut doc, [0.0, 0.0, 10.0, 0.0]);
        apply_trim(&mut doc, &through, &both, [5.0, 0.0], None, &mut t).unwrap();
        assert!(doc.get_entity(handle(&through)).is_none());
        let (new, removed) = changes(&mut t);
        assert_eq!(removed, [through]);
        let [left, right] = &new[..] else {
            panic!("two pieces, not {new:?}");
        };
        assert_eq!(points(&doc, left)[..2], [(0.0, 0.0), (3.0, 0.0)]);
        assert_eq!(points(&doc, right)[..2], [(7.0, 0.0), (10.0, 0.0)]);
        // Past the last edge: one piece.
        let over = line(&mut doc, [0.0, 2.0, 10.0, 2.0]);
        apply_trim(&mut doc, &over, &both, [9.0, 2.0], None, &mut t).unwrap();
        let (new, _) = changes(&mut t);
        assert_eq!(new.len(), 1);
        assert_eq!(points(&doc, &new[0])[..2], [(0.0, 2.0), (7.0, 2.0)]);
        // From one edge to the other and no further: nothing is left.
        let span = line(&mut doc, [3.0, 4.0, 7.0, 4.0]);
        apply_trim(&mut doc, &span, &both, [5.0, 4.0], None, &mut t).unwrap();
        assert_eq!(changes(&mut t), (vec![], vec![span.clone()]));
        assert!(doc.get_entity(handle(&span)).is_none());
        // An edge that never reaches the target cuts nothing.
        let apart = line(&mut doc, [20.0, 0.0, 30.0, 0.0]);
        let refused = message(apply_trim(
            &mut doc,
            &apart,
            &both,
            [25.0, 0.0],
            None,
            &mut t,
        ));
        assert!(refused.contains("no cutting edge meets"), "{refused}");

        // A circle opens into the arc on the far side of the edge.
        let ring = circle(&mut doc, [5.0, 40.0, 5.0]);
        let chord = line(&mut doc, [-5.0, 40.0, 15.0, 40.0]);
        let touching = line(&mut doc, [-5.0, 45.0, 15.0, 45.0]);
        let refused = message(apply_trim(
            &mut doc,
            &ring,
            std::slice::from_ref(&touching),
            [5.0, 35.0],
            None,
            &mut t,
        ));
        assert!(refused.contains("do not cross it twice"), "{refused}");
        // The touch is a cut all the same: with the chord it bounds the quarter picked.
        let edges = [chord.clone(), touching];
        let ring2 = circle(&mut doc, [5.0, 40.0, 5.0]);
        apply_trim(&mut doc, &ring2, &edges, [4.0, 45.0], None, &mut t).unwrap();
        let rest = changes(&mut t).0.remove(0);
        assert_eq!(points(&doc, &rest), [(5.0, 40.0), (0.0, 40.0), (5.0, 45.0)]);
        let low = 12.5_f64.sqrt();
        assert_eq!(middle(&doc, &rest), (round(5.0 + low), round(40.0 - low)));
        apply_trim(&mut doc, &ring, &[chord], [5.0, 45.0], None, &mut t).unwrap();
        let lower = changes(&mut t).0.remove(0);
        assert_eq!(
            points(&doc, &lower),
            [(5.0, 40.0), (0.0, 40.0), (10.0, 40.0)]
        );
        assert_eq!(middle(&doc, &lower), (5.0, 35.0));

        // A closed polyline opens at the cuts, and runs on through its first vertex.
        let corners = [
            [0.0, 60.0, 0.0],
            [10.0, 60.0, 0.0],
            [10.0, 70.0, 0.0],
            [0.0, 70.0, 0.0],
        ];
        let rect = pline(&mut doc, &corners, true);
        apply_trim(&mut doc, &rect, &both, [5.0, 60.0], None, &mut t).unwrap();
        let open = changes(&mut t).0.remove(0);
        let around = [
            (7.0, 60.0),
            (10.0, 60.0),
            (10.0, 70.0),
            (0.0, 70.0),
            (0.0, 60.0),
            (3.0, 60.0),
        ];
        assert_eq!(points(&doc, &open), around);
        assert!(matches!(entity(&doc, &open), EntityType::LwPolyline(p) if !p.is_closed));

        // A slot cut twice through one of its half circles: the rest of the arc keeps its
        // center, in two shorter bulges.
        let slot = [
            [0.0, 80.0, 0.0],
            [10.0, 80.0, 1.0],
            [10.0, 90.0, 0.0],
            [0.0, 90.0, 1.0],
        ];
        let slot = pline(&mut doc, &slot, true);
        let knife = line(&mut doc, [13.0, 75.0, 13.0, 95.0]);
        apply_trim(&mut doc, &slot, &[knife], [15.0, 85.0], None, &mut t).unwrap();
        let cut = changes(&mut t).0.remove(0);
        let short = round(10.0_f64.sqrt() - 3.0);
        let rest = [
            (13.0, 89.0, short),
            (10.0, 90.0, 0.0),
            (0.0, 90.0, 1.0),
            (0.0, 80.0, 0.0),
            (10.0, 80.0, short),
            (13.0, 81.0, 0.0),
        ];
        assert_eq!(vertices(&doc, &cut), rest);
    }

    /// A line to cut or lengthen beside an edge on a layer that is on, one on a layer that is
    /// off, a text, and a tilted circle.
    fn layered() -> (CadDocument, String, String) {
        let mut doc = CadDocument::new();
        for name in ["SHOWN", "HIDDEN"] {
            let mut layer = Layer::new(name);
            layer.handle = doc.allocate_handle();
            if name == "HIDDEN" {
                layer.turn_off();
            }
            doc.layers.add(layer).unwrap();
        }
        let long = line(&mut doc, [0.0, 0.0, 10.0, 0.0]);
        let short = line(&mut doc, [0.0, 10.0, 2.0, 10.0]);
        let shown = line(&mut doc, [4.0, -5.0, 4.0, 15.0]);
        let hidden = line(&mut doc, [6.0, -5.0, 6.0, 15.0]);
        for (hex, layer) in [(&shown, "SHOWN"), (&hidden, "HIDDEN")] {
            let entity = doc.get_entity_mut(handle(hex)).unwrap();
            entity.common_mut().layer = layer.to_owned();
        }
        let note = Text::with_value("note", Vector3::new(8.0, 0.0, 0.0));
        put(&mut doc, EntityType::Text(note));
        let mut leaning = Circle::from_center_radius(Vector3::new(8.0, 0.0, 0.0), 1.0);
        leaning.normal = Vector3::new(0.0, 0.6, 0.8);
        put(&mut doc, EntityType::Circle(leaning));
        (doc, long, short)
    }

    #[test]
    fn quick_trim_and_extend_take_the_edges_that_are_shown() {
        let none: [String; 0] = [];
        let only = |layers: &[&str]| -> HashSet<String> {
            layers.iter().map(|&layer| layer.to_owned()).collect()
        };
        // Without a filter the layers of the file decide: the edge on the layer that is off
        // is no edge. A filter decides alone, and shows that layer when it names it.
        let cases = [
            (None, 4.0),
            (Some(only(&["0", "HIDDEN"])), 6.0),
            (Some(only(&["SHOWN"])), 4.0),
        ];
        for (filter, x) in cases {
            let mut t = Touched::default();
            let (mut doc, long, short) = layered();
            apply_trim(&mut doc, &long, &none, [9.0, 0.0], filter.as_ref(), &mut t).unwrap();
            let left = changes(&mut t).0.remove(0);
            assert_eq!(
                points(&doc, &left)[..2],
                [(0.0, 0.0), (x, 0.0)],
                "{filter:?}"
            );
            apply_extend(
                &mut doc,
                &short,
                &none,
                [2.0, 10.0],
                filter.as_ref(),
                &mut t,
            )
            .unwrap();
            assert_eq!(
                points(&doc, &short)[..2],
                [(0.0, 10.0), (x, 10.0)],
                "{filter:?}"
            );
            assert_eq!(t.modified, [handle(&short)]);
        }
        // A filter that shows no edge leaves nothing to cut at or to reach.
        let mut t = Touched::default();
        let (mut doc, long, short) = layered();
        let nothing = Some(only(&["0"]));
        assert!(apply_trim(&mut doc, &long, &none, [9.0, 0.0], nothing.as_ref(), &mut t).is_err());
        assert!(
            apply_extend(
                &mut doc,
                &short,
                &none,
                [2.0, 10.0],
                nothing.as_ref(),
                &mut t
            )
            .is_err()
        );
    }

    #[test]
    fn extend_runs_a_line_or_an_arc_on_to_the_first_boundary_ahead() {
        let mut doc = CadDocument::new();
        let mut t = Touched::default();
        let near = line(&mut doc, [10.0, -5.0, 10.0, 5.0]);
        let far = line(&mut doc, [20.0, -5.0, 20.0, 5.0]);
        let behind = line(&mut doc, [-3.0, -5.0, -3.0, 5.0]);
        let walls = [far, near, behind];
        let short = line(&mut doc, [0.0, 0.0, 5.0, 0.0]);
        apply_extend(&mut doc, &short, &walls, [4.0, 0.0], None, &mut t).unwrap();
        assert_eq!(points(&doc, &short)[..2], [(0.0, 0.0), (10.0, 0.0)]);
        apply_extend(&mut doc, &short, &walls, [1.0, 0.0], None, &mut t).unwrap();
        assert_eq!(points(&doc, &short)[..2], [(-3.0, 0.0), (10.0, 0.0)]);
        assert_eq!(t.modified, [handle(&short), handle(&short)]);
        assert!(t.created.is_empty() && t.removed.is_empty());
        // Already on the nearest wall, the end goes on to the next.
        apply_extend(&mut doc, &short, &walls, [9.0, 0.0], None, &mut t).unwrap();
        assert_eq!(points(&doc, &short)[..2], [(-3.0, 0.0), (20.0, 0.0)]);
        // Nothing lies beyond the last wall, and a wall the line would miss is none.
        let refused = message(apply_extend(
            &mut doc,
            &short,
            &walls,
            [19.0, 0.0],
            None,
            &mut t,
        ));
        assert!(refused.contains("no boundary edge lies ahead"), "{refused}");
        let high = line(&mut doc, [0.0, 9.0, 5.0, 9.0]);
        assert!(apply_extend(&mut doc, &high, &walls, [4.0, 9.0], None, &mut t).is_err());

        // An arc runs on around its circle: its end forward, its start backward.
        let bow = arc(&mut doc, [0.0, 20.0, 5.0, 0.0, 90.0]);
        let shelf = line(&mut doc, [-10.0, 17.0, 0.0, 17.0]);
        let post = line(&mut doc, [3.0, 10.0, 3.0, 19.0]);
        let stops = [shelf, post];
        apply_extend(&mut doc, &bow, &stops, [0.0, 25.0], None, &mut t).unwrap();
        assert_eq!(points(&doc, &bow), [(0.0, 20.0), (5.0, 20.0), (-4.0, 17.0)]);
        apply_extend(&mut doc, &bow, &stops, [5.0, 20.0], None, &mut t).unwrap();
        assert_eq!(points(&doc, &bow), [(0.0, 20.0), (3.0, 16.0), (-4.0, 17.0)]);

        // Only a line or an arc has an end to run on from.
        let ring = circle(&mut doc, [0.0, 50.0, 5.0]);
        let refused = message(apply_extend(
            &mut doc,
            &ring,
            &walls,
            [5.0, 50.0],
            None,
            &mut t,
        ));
        assert!(
            refused.contains("only a LINE or an ARC can be extended"),
            "{refused}"
        );
    }

    #[test]
    fn fillet_rounds_a_corner_between_lines_and_sharpens_it_at_radius_zero() {
        let mut doc = CadDocument::new();
        let mut t = Touched::default();
        // Two lines that end at their corner.
        let floor = line(&mut doc, [0.0, 0.0, 10.0, 0.0]);
        let wall = line(&mut doc, [10.0, 0.0, 10.0, 10.0]);
        apply_fillet(
            &mut doc,
            &floor,
            &wall,
            2.0,
            [5.0, 0.0],
            [10.0, 5.0],
            &mut t,
        )
        .unwrap();
        assert_eq!(t.modified, [handle(&floor), handle(&wall)]);
        let round_corner = changes(&mut t).0.remove(0);
        assert_eq!(points(&doc, &floor)[..2], [(0.0, 0.0), (8.0, 0.0)]);
        assert_eq!(points(&doc, &wall)[..2], [(10.0, 2.0), (10.0, 10.0)]);
        assert_eq!(
            points(&doc, &round_corner),
            [(8.0, 2.0), (8.0, 0.0), (10.0, 2.0)]
        );
        assert!(matches!(entity(&doc, &round_corner), EntityType::Arc(a) if a.radius == 2.0));

        // Two lines that cross: the picks choose which of the four corners is rounded.
        let across = line(&mut doc, [-10.0, 20.0, 10.0, 20.0]);
        let upright = line(&mut doc, [0.0, 10.0, 0.0, 30.0]);
        apply_fillet(
            &mut doc,
            &across,
            &upright,
            2.0,
            [5.0, 20.0],
            [0.0, 25.0],
            &mut t,
        )
        .unwrap();
        let round_corner = changes(&mut t).0.remove(0);
        assert_eq!(points(&doc, &across)[..2], [(2.0, 20.0), (10.0, 20.0)]);
        assert_eq!(points(&doc, &upright)[..2], [(0.0, 22.0), (0.0, 30.0)]);
        assert_eq!(
            points(&doc, &round_corner),
            [(2.0, 22.0), (0.0, 22.0), (2.0, 20.0)]
        );
        let across = line(&mut doc, [-10.0, 20.0, 10.0, 20.0]);
        let upright = line(&mut doc, [0.0, 10.0, 0.0, 30.0]);
        apply_fillet(
            &mut doc,
            &across,
            &upright,
            2.0,
            [-5.0, 20.0],
            [0.0, 15.0],
            &mut t,
        )
        .unwrap();
        let round_corner = changes(&mut t).0.remove(0);
        assert_eq!(points(&doc, &across)[..2], [(-10.0, 20.0), (-2.0, 20.0)]);
        assert_eq!(points(&doc, &upright)[..2], [(0.0, 10.0), (0.0, 18.0)]);
        assert_eq!(
            points(&doc, &round_corner),
            [(-2.0, 18.0), (0.0, 18.0), (-2.0, 20.0)]
        );

        // A radius of 0 closes a gap and cuts an overshoot to a sharp corner, with no arc.
        let short = line(&mut doc, [0.0, 40.0, 8.0, 40.0]);
        let long = line(&mut doc, [10.0, 35.0, 10.0, 50.0]);
        t.modified.clear();
        apply_fillet(
            &mut doc,
            &short,
            &long,
            0.0,
            [4.0, 40.0],
            [10.0, 45.0],
            &mut t,
        )
        .unwrap();
        assert_eq!(points(&doc, &short)[..2], [(0.0, 40.0), (10.0, 40.0)]);
        assert_eq!(points(&doc, &long)[..2], [(10.0, 40.0), (10.0, 50.0)]);
        assert_eq!(t.modified, [handle(&short), handle(&long)]);
        assert_eq!(changes(&mut t), (vec![], vec![]));
        let arcs = |doc: &CadDocument| {
            let all = doc.model_space_entities();
            all.filter(|e| matches!(e, EntityType::Arc(_))).count()
        };
        assert_eq!(arcs(&doc), 3);

        // A radius the lines are too short for has no solution, and neither has one entity
        // with itself, by whichever of its names.
        let refused = message(apply_fillet(
            &mut doc,
            &short,
            &long,
            100.0,
            [4.0, 40.0],
            [10.0, 45.0],
            &mut t,
        ));
        assert!(refused.contains("no fillet of radius 100"), "{refused}");
        let padded = format!(" {} ", short.to_lowercase());
        let refused = message(apply_fillet(
            &mut doc,
            &short,
            &padded,
            1.0,
            [4.0, 40.0],
            [5.0, 40.0],
            &mut t,
        ));
        assert!(
            refused.contains("needs two different entities"),
            "{refused}"
        );
        let refused = message(apply_fillet(
            &mut doc,
            &short,
            &long,
            -1.0,
            [4.0, 40.0],
            [10.0, 45.0],
            &mut t,
        ));
        assert!(refused.contains("must be 0 or more"), "{refused}");
        let ring = circle(&mut doc, [50.0, 50.0, 5.0]);
        let refused = message(apply_fillet(
            &mut doc,
            &short,
            &ring,
            1.0,
            [4.0, 40.0],
            [55.0, 50.0],
            &mut t,
        ));
        assert!(refused.contains("it takes a LINE or an ARC"), "{refused}");
        assert_eq!((points(&doc, &short)[1], arcs(&doc)), ((10.0, 40.0), 3));
    }

    #[test]
    fn fillet_joins_parallel_lines_and_a_line_with_an_arc() {
        let mut doc = CadDocument::new();
        let mut t = Touched::default();
        // Parallel lines have no corner, but a half circle across the gap joins them, at the
        // end of the first nearest its pick and whatever the radius asked for.
        for radius in [0.0, 1.0, 50.0] {
            let lower = line(&mut doc, [0.0, 0.0, 10.0, 0.0]);
            let upper = line(&mut doc, [0.0, 4.0, 12.0, 4.0]);
            apply_fillet(
                &mut doc,
                &lower,
                &upper,
                radius,
                [9.0, 0.0],
                [11.0, 4.0],
                &mut t,
            )
            .unwrap();
            let cap = changes(&mut t).0.remove(0);
            assert_eq!(
                points(&doc, &lower)[..2],
                [(0.0, 0.0), (10.0, 0.0)],
                "{radius}"
            );
            assert_eq!(
                points(&doc, &upper)[..2],
                [(0.0, 4.0), (10.0, 4.0)],
                "{radius}"
            );
            assert_eq!(
                points(&doc, &cap),
                [(10.0, 2.0), (10.0, 0.0), (10.0, 4.0)],
                "{radius}"
            );
            assert_eq!(middle(&doc, &cap), (12.0, 2.0), "{radius}");
            apply_fillet(
                &mut doc,
                &upper,
                &lower,
                radius,
                [1.0, 4.0],
                [1.0, 0.0],
                &mut t,
            )
            .unwrap();
            let cap = changes(&mut t).0.remove(0);
            assert_eq!(
                points(&doc, &cap),
                [(0.0, 2.0), (0.0, 4.0), (0.0, 0.0)],
                "{radius}"
            );
            assert_eq!(middle(&doc, &cap), (-2.0, 2.0), "{radius}");
        }
        // Lines on one line have neither a corner nor a gap.
        let ahead = line(&mut doc, [0.0, 10.0, 4.0, 10.0]);
        let behind = line(&mut doc, [6.0, 10.0, 9.0, 10.0]);
        let refused = message(apply_fillet(
            &mut doc,
            &ahead,
            &behind,
            1.0,
            [3.0, 10.0],
            [7.0, 10.0],
            &mut t,
        ));
        assert!(refused.contains("lie on one line"), "{refused}");

        // A line through the left half of a circle about (10, 25): the corner at (7, 21), with
        // the line kept below it and the arc kept above it.
        let scene = |doc: &mut CadDocument| {
            let post = line(doc, [7.0, 15.0, 7.0, 30.0]);
            let bow = arc(doc, [10.0, 25.0, 5.0, 90.0, 270.0]);
            (post, bow)
        };
        let (post, bow) = scene(&mut doc);
        apply_fillet(&mut doc, &post, &bow, 1.0, [7.0, 17.0], [5.0, 25.0], &mut t).unwrap();
        let round_corner = changes(&mut t).0.remove(0);
        // The fillet lies beside the line and outside the circle, a radius from each.
        let y = 25.0 - 20.0_f64.sqrt();
        let on_bow = (
            round(10.0 - 4.0 * 5.0 / 6.0),
            round(25.0 - 20.0_f64.sqrt() * 5.0 / 6.0),
        );
        assert_eq!(
            points(&doc, &round_corner),
            [(6.0, round(y)), (7.0, round(y)), on_bow]
        );
        assert_eq!(points(&doc, &post)[..2], [(7.0, 15.0), (7.0, round(y))]);
        assert_eq!(points(&doc, &bow), [(10.0, 25.0), (10.0, 30.0), on_bow]);
        // Picked the other way round, the same corner is found from the arc.
        let (post, bow) = scene(&mut doc);
        apply_fillet(&mut doc, &bow, &post, 1.0, [5.0, 25.0], [7.0, 17.0], &mut t).unwrap();
        let round_corner = changes(&mut t).0.remove(0);
        assert_eq!(
            points(&doc, &round_corner),
            [(6.0, round(y)), (7.0, round(y)), on_bow]
        );
        // At a radius of 0 both end at the crossing nearest the picks.
        let (post, bow) = scene(&mut doc);
        apply_fillet(&mut doc, &post, &bow, 0.0, [7.0, 17.0], [5.0, 25.0], &mut t).unwrap();
        assert_eq!(changes(&mut t), (vec![], vec![]));
        assert_eq!(points(&doc, &post)[..2], [(7.0, 15.0), (7.0, 21.0)]);
        assert_eq!(
            points(&doc, &bow),
            [(10.0, 25.0), (10.0, 30.0), (7.0, 21.0)]
        );
        // Two arcs that cross at (4, 3), each kept above the crossing: the fillet sits in the
        // notch between them, outside both circles.
        let left = arc(&mut doc, [0.0, 0.0, 5.0, 0.0, 90.0]);
        let right = arc(&mut doc, [8.0, 0.0, 5.0, 90.0, 180.0]);
        apply_fillet(&mut doc, &left, &right, 1.0, [0.0, 5.0], [8.0, 5.0], &mut t).unwrap();
        let notch = changes(&mut t).0.remove(0);
        let rise = 20.0_f64.sqrt();
        let (on_left, on_right) = (
            (round(4.0 * 5.0 / 6.0), round(rise * 5.0 / 6.0)),
            (round(8.0 - 4.0 * 5.0 / 6.0), round(rise * 5.0 / 6.0)),
        );
        assert_eq!(points(&doc, &left), [(0.0, 0.0), on_left, (0.0, 5.0)]);
        assert_eq!(points(&doc, &right), [(8.0, 0.0), (8.0, 5.0), on_right]);
        assert_eq!(
            points(&doc, &notch),
            [(4.0, round(rise)), on_left, on_right]
        );
        assert_eq!(middle(&doc, &notch), (4.0, round(rise - 1.0)));
        // A line that never comes within reach of the circle has no fillet with it.
        let (_, bow) = scene(&mut doc);
        let away = line(&mut doc, [-20.0, 15.0, -20.0, 30.0]);
        assert!(
            apply_fillet(
                &mut doc,
                &away,
                &bow,
                1.0,
                [-20.0, 17.0],
                [5.0, 25.0],
                &mut t
            )
            .is_err()
        );
    }

    #[test]
    fn chamfer_cuts_a_corner_by_two_distances_either_of_which_may_be_zero() {
        let mut doc = CadDocument::new();
        let mut t = Touched::default();
        let corner = |doc: &mut CadDocument| {
            let floor = line(doc, [0.0, 0.0, 10.0, 0.0]);
            let wall = line(doc, [10.0, 0.0, 10.0, 10.0]);
            (floor, wall)
        };
        let (floor, wall) = corner(&mut doc);
        apply_chamfer(
            &mut doc,
            &floor,
            &wall,
            2.0,
            3.0,
            [5.0, 0.0],
            [10.0, 5.0],
            &mut t,
        )
        .unwrap();
        assert_eq!(t.modified, [handle(&floor), handle(&wall)]);
        let bevel = changes(&mut t).0.remove(0);
        assert_eq!(points(&doc, &floor)[..2], [(0.0, 0.0), (8.0, 0.0)]);
        assert_eq!(points(&doc, &wall)[..2], [(10.0, 3.0), (10.0, 10.0)]);
        assert_eq!(points(&doc, &bevel)[..2], [(8.0, 0.0), (10.0, 3.0)]);
        // One distance of 0 leaves that line whole, and the bevel runs to the corner.
        let (floor, wall) = corner(&mut doc);
        apply_chamfer(
            &mut doc,
            &floor,
            &wall,
            2.0,
            0.0,
            [5.0, 0.0],
            [10.0, 5.0],
            &mut t,
        )
        .unwrap();
        let bevel = changes(&mut t).0.remove(0);
        assert_eq!(points(&doc, &wall)[..2], [(10.0, 0.0), (10.0, 10.0)]);
        assert_eq!(points(&doc, &bevel)[..2], [(8.0, 0.0), (10.0, 0.0)]);
        // Both at 0 make the corner sharp: a gap is closed, an overshoot cut, nothing added.
        let short = line(&mut doc, [0.0, 20.0, 8.0, 20.0]);
        let long = line(&mut doc, [10.0, 15.0, 10.0, 30.0]);
        apply_chamfer(
            &mut doc,
            &short,
            &long,
            0.0,
            0.0,
            [4.0, 20.0],
            [10.0, 25.0],
            &mut t,
        )
        .unwrap();
        assert_eq!(changes(&mut t), (vec![], vec![]));
        assert_eq!(points(&doc, &short)[..2], [(0.0, 20.0), (10.0, 20.0)]);
        assert_eq!(points(&doc, &long)[..2], [(10.0, 20.0), (10.0, 30.0)]);
        // The side of the corner each line keeps is the one picked.
        apply_chamfer(
            &mut doc,
            &short,
            &long,
            1.0,
            1.0,
            [4.0, 20.0],
            [10.0, 25.0],
            &mut t,
        )
        .unwrap();
        let bevel = changes(&mut t).0.remove(0);
        assert_eq!(points(&doc, &bevel)[..2], [(9.0, 20.0), (10.0, 21.0)]);

        let (floor, wall) = corner(&mut doc);
        let before = (points(&doc, &floor), points(&doc, &wall));
        let refused = message(apply_chamfer(
            &mut doc,
            &floor,
            &wall,
            1.0,
            11.0,
            [5.0, 0.0],
            [10.0, 5.0],
            &mut t,
        ));
        assert!(refused.contains("leaves nothing of entity"), "{refused}");
        let refused = message(apply_chamfer(
            &mut doc,
            &floor,
            &floor,
            1.0,
            1.0,
            [5.0, 0.0],
            [6.0, 0.0],
            &mut t,
        ));
        assert!(
            refused.contains("needs two different entities"),
            "{refused}"
        );
        let refused = message(apply_chamfer(
            &mut doc,
            &floor,
            &wall,
            -1.0,
            1.0,
            [5.0, 0.0],
            [10.0, 5.0],
            &mut t,
        ));
        assert!(refused.contains("must be 0 or more"), "{refused}");
        let level = line(&mut doc, [0.0, 5.0, 10.0, 5.0]);
        let refused = message(apply_chamfer(
            &mut doc,
            &floor,
            &level,
            1.0,
            1.0,
            [5.0, 0.0],
            [5.0, 5.0],
            &mut t,
        ));
        assert!(refused.contains("are parallel"), "{refused}");
        let bow = arc(&mut doc, [0.0, 50.0, 5.0, 0.0, 90.0]);
        let refused = message(apply_chamfer(
            &mut doc,
            &floor,
            &bow,
            1.0,
            1.0,
            [5.0, 0.0],
            [5.0, 50.0],
            &mut t,
        ));
        assert!(refused.contains("it takes a LINE"), "{refused}");
        assert_eq!((points(&doc, &floor), points(&doc, &wall)), before);
    }

    /// A block TAG placed once at (10, 10) with two attributes.
    const TAGGED: &str = "0 SECTION\n2 BLOCKS
        0 BLOCK\n8 0\n2 TAG\n70 2\n10 0\n20 0
        0 LINE\n5 A1\n8 0\n10 0\n20 0\n11 4\n21 0
        0 ENDBLK\n8 0
        0 ENDSEC
        0 SECTION\n2 ENTITIES
        0 INSERT\n5 B1\n8 0\n66 1\n2 TAG\n10 10\n20 10
        0 ATTRIB\n5 B2\n8 0\n10 11\n20 11\n40 1\n1 D-01\n2 NO\n70 0
        0 ATTRIB\n5 B3\n8 0\n10 11\n20 12\n40 1\n1 oak\n2 MAT\n70 0
        0 SEQEND\n5 B4\n8 0
        0 ENDSEC\n0 EOF";

    #[test]
    fn stretch_moves_the_vertices_and_the_anchors_inside_the_box() {
        let lines = TAGGED.lines().map(str::trim).filter(|l| !l.is_empty());
        let pairs = lines.map(|l| l.split_once(' ').unwrap());
        let text: String = pairs
            .map(|(code, value)| format!("{code}\r\n{value}\r\n"))
            .collect();
        let mut doc = read_document_bytes("tagged.dxf", text.as_bytes()).unwrap();
        let mut t = Touched::default();
        let half = line(&mut doc, [0.0, 10.0, 9.0, 10.0]);
        let on_edge = line(&mut doc, [8.0, 8.0, 0.0, 0.0]);
        let outside = line(&mut doc, [0.0, 5.0, 7.0, 5.0]);
        let bent = pline(
            &mut doc,
            &[[0.0, 12.0, 0.0], [10.0, 12.0, 1.0], [10.0, 20.0, 0.0]],
            false,
        );
        let ring = circle(&mut doc, [11.0, 9.0, 3.0]);
        let far_ring = circle(&mut doc, [14.0, 10.0, 3.0]);
        let bow = arc(&mut doc, [9.0, 11.0, 30.0, 0.0, 90.0]);
        let note = Text::with_value("note", Vector3::new(9.0, 9.0, 0.0));
        let note = put(&mut doc, EntityType::Text(note));
        let insert = "B1".to_owned();
        let all = [
            &half, &on_edge, &outside, &bent, &ring, &far_ring, &bow, &note, &insert,
        ];
        let all = all.map(String::clone);
        // The box is given from its upper right corner, and holds what lies on its edge.
        apply_stretch(&mut doc, &all, [12.0, 12.0, 8.0, 8.0], 2.0, 3.0, &mut t).unwrap();
        let moved = [&half, &on_edge, &bent, &ring, &bow, &note, &insert].map(|hex| handle(hex));
        assert_eq!(t.modified, moved);
        assert!(t.created.is_empty() && t.removed.is_empty());
        // One end of a line follows; the other stays, as does a line the box holds no end of.
        assert_eq!(points(&doc, &half)[..2], [(0.0, 10.0), (11.0, 13.0)]);
        assert_eq!(points(&doc, &on_edge)[..2], [(10.0, 11.0), (0.0, 0.0)]);
        assert_eq!(points(&doc, &outside)[..2], [(0.0, 5.0), (7.0, 5.0)]);
        // A vertex takes its bulge along.
        let stretched = [(0.0, 12.0, 0.0), (12.0, 15.0, 1.0), (10.0, 20.0, 0.0)];
        assert_eq!(vertices(&doc, &bent), stretched);
        // A circle, an arc, and a text move whole when the box holds their anchor, however
        // far the rest reaches; a circle that only overlaps the box stays.
        assert_eq!(points(&doc, &ring)[..2], [(13.0, 12.0), (16.0, 12.0)]);
        assert_eq!(points(&doc, &far_ring)[0], (14.0, 10.0));
        assert_eq!(
            points(&doc, &bow),
            [(11.0, 14.0), (41.0, 14.0), (11.0, 44.0)]
        );
        assert_eq!(points(&doc, &note), [(11.0, 12.0)]);
        // An INSERT takes its attributes along.
        let EntityType::Insert(placed) = entity(&doc, &insert) else {
            panic!("an INSERT");
        };
        assert_eq!(points(&doc, &insert), [(12.0, 13.0)]);
        let tags: Vec<_> = placed
            .attributes
            .iter()
            .map(|a| xy(a.insertion_point))
            .collect();
        assert_eq!(tags, [Point::new(13.0, 14.0), Point::new(13.0, 15.0)]);
        // An attribute names its INSERT.
        apply_stretch(
            &mut doc,
            &["B2".to_owned()],
            [0.0, 0.0, 20.0, 20.0],
            -2.0,
            -3.0,
            &mut t,
        )
        .unwrap();
        assert_eq!(points(&doc, &insert), [(10.0, 10.0)]);
    }

    #[test]
    fn join_chains_lines_arcs_and_polylines_into_one_polyline() {
        let mut doc = CadDocument::new();
        let mut t = Touched::default();
        let floor = line(&mut doc, [0.0, 0.0, 10.0, 0.0]);
        doc.get_entity_mut(handle(&floor))
            .unwrap()
            .common_mut()
            .layer = "WALL".to_owned();
        let bow = arc(&mut doc, [10.0, 5.0, 5.0, 270.0, 90.0]);
        // The roof runs against the chain, and is turned around.
        let roof = line(&mut doc, [0.0, 10.0, 10.0, 10.0]);
        let parts = [floor.clone(), roof.clone(), bow.clone()];
        apply_join(&mut doc, &parts, 1e-9, &mut t).unwrap();
        let (new, removed) = changes(&mut t);
        assert_eq!(removed, parts);
        assert!(
            parts
                .iter()
                .all(|hex| doc.get_entity(handle(hex)).is_none())
        );
        let open = new[0].clone();
        let chain = [
            (0.0, 0.0, 0.0),
            (10.0, 0.0, 1.0),
            (10.0, 10.0, 0.0),
            (0.0, 10.0, 0.0),
        ];
        assert_eq!(vertices(&doc, &open), chain);
        let EntityType::LwPolyline(p) = entity(&doc, &open) else {
            panic!("a polyline");
        };
        assert_eq!((p.common.layer.as_str(), p.is_closed), ("WALL", false));
        // The side that ends where the chain began closes it.
        let side = line(&mut doc, [0.0, 0.0, 0.0, 10.0]);
        apply_join(&mut doc, &[open, side], 1e-9, &mut t).unwrap();
        let closed = changes(&mut t).0.remove(0);
        assert_eq!(vertices(&doc, &closed), chain);
        assert!(matches!(entity(&doc, &closed), EntityType::LwPolyline(p) if p.is_closed));
        // A closed polyline has no end left to join at.
        let more = line(&mut doc, [0.0, 0.0, -5.0, 0.0]);
        let refused = message(apply_join(&mut doc, &[closed, more.clone()], 1e-9, &mut t));
        assert!(refused.contains("is closed"), "{refused}");

        // A polyline drawn against the chain is reversed, and its bulge with it.
        let run = line(&mut doc, [20.0, 0.0, 30.0, 0.0]);
        let back = pline(&mut doc, &[[30.0, 10.0, -1.0], [30.0, 0.0, 0.0]], false);
        apply_join(&mut doc, &[run, back], 0.0, &mut t).unwrap();
        let hook = changes(&mut t).0.remove(0);
        assert_eq!(
            vertices(&doc, &hook),
            [(20.0, 0.0, 0.0), (30.0, 0.0, 1.0), (30.0, 10.0, 0.0)]
        );

        // Ends further apart than the tolerance do not join; within it they do.
        let pair = |doc: &mut CadDocument| {
            [
                line(doc, [0.0, 40.0, 10.0, 40.0]),
                line(doc, [10.5, 40.0, 20.0, 40.0]),
            ]
        };
        let apart = pair(&mut doc);
        let refused = message(apply_join(&mut doc, &apart, 0.1, &mut t));
        assert!(refused.contains("of no end of the chain"), "{refused}");
        apply_join(&mut doc, &apart, 1.0, &mut t).unwrap();
        let bridged = changes(&mut t).0.remove(0);
        assert_eq!(
            points(&doc, &bridged),
            [(0.0, 40.0), (10.0, 40.0), (20.0, 40.0)]
        );

        // Three ends at one point leave no single way on, whichever entity comes first.
        let spokes = [
            line(&mut doc, [50.0, 0.0, 60.0, 0.0]),
            line(&mut doc, [60.0, 0.0, 70.0, 5.0]),
            line(&mut doc, [60.0, 0.0, 70.0, -5.0]),
        ];
        for first in 0..3 {
            let mut order = spokes.clone();
            order.rotate_left(first);
            let refused = message(apply_join(&mut doc, &order, 1e-9, &mut t));
            assert!(refused.contains("could run either way"), "{refused}");
        }
        assert!(
            spokes
                .iter()
                .all(|hex| doc.get_entity(handle(hex)).is_some())
        );
        let refused = message(apply_join(&mut doc, &[more.clone(), more], 1e-9, &mut t));
        assert!(refused.contains("at least two entities"), "{refused}");
        assert!(apply_join(&mut doc, &spokes[..2], -1.0, &mut t).is_err());
        assert_eq!(changes(&mut t), (vec![], vec![]));
    }

    #[test]
    fn break_removes_the_span_between_two_points_or_splits_at_one() {
        let mut doc = CadDocument::new();
        let mut t = Touched::default();
        let mut broken = |doc: &mut CadDocument, hex: &str, p1: [f64; 2], p2: [f64; 2]| {
            apply_break(doc, hex, p1, p2, &mut t)?;
            let (new, removed) = changes(&mut t);
            assert_eq!(removed, [hex]);
            Ok(new)
        };
        // The points are taken to the line, in either order.
        let through = line(&mut doc, [0.0, 0.0, 10.0, 0.0]);
        let new = broken(&mut doc, &through, [7.0, -1.0], [3.0, 1.0]).unwrap();
        assert_eq!(new.len(), 2);
        assert_eq!(points(&doc, &new[0])[..2], [(0.0, 0.0), (3.0, 0.0)]);
        assert_eq!(points(&doc, &new[1])[..2], [(7.0, 0.0), (10.0, 0.0)]);
        // One point twice splits the line into two that touch there.
        let split = line(&mut doc, [0.0, 10.0, 10.0, 10.0]);
        let new = broken(&mut doc, &split, [4.0, 10.0], [4.0, 10.0]).unwrap();
        assert_eq!(new.len(), 2);
        assert_eq!(points(&doc, &new[0])[..2], [(0.0, 10.0), (4.0, 10.0)]);
        assert_eq!(points(&doc, &new[1])[..2], [(4.0, 10.0), (10.0, 10.0)]);
        // A second point past the end takes the end off.
        let cut = line(&mut doc, [0.0, 20.0, 10.0, 20.0]);
        let new = broken(&mut doc, &cut, [6.0, 20.0], [15.0, 20.0]).unwrap();
        assert_eq!(new.len(), 1);
        assert_eq!(points(&doc, &new[0])[..2], [(0.0, 20.0), (6.0, 20.0)]);

        // A circle loses the part counterclockwise from the first point to the second.
        let ring = circle(&mut doc, [0.0, 40.0, 5.0]);
        let refused = message(broken(&mut doc, &ring, [5.0, 40.0], [9.0, 40.0]).map(drop));
        assert!(refused.contains("fall on one point of circle"), "{refused}");
        let new = broken(&mut doc, &ring, [5.0, 40.0], [0.0, 45.0]).unwrap();
        assert_eq!(new.len(), 1);
        assert_eq!(
            points(&doc, &new[0]),
            [(0.0, 40.0), (0.0, 45.0), (5.0, 40.0)]
        );
        let low = round(12.5_f64.sqrt());
        assert_eq!(middle(&doc, &new[0]), (-low, round(40.0 - 12.5_f64.sqrt())));
        // An arc is left as two arcs about the same center.
        let bow = arc(&mut doc, [0.0, 60.0, 5.0, 0.0, 180.0]);
        let new = broken(&mut doc, &bow, [3.0, 64.0], [-3.0, 64.0]).unwrap();
        assert_eq!(new.len(), 2);
        assert_eq!(
            points(&doc, &new[0]),
            [(0.0, 60.0), (5.0, 60.0), (3.0, 64.0)]
        );
        assert_eq!(
            points(&doc, &new[1]),
            [(0.0, 60.0), (-3.0, 64.0), (-5.0, 60.0)]
        );

        // A closed polyline opens: what follows the first point, up to the second, goes.
        let corners = [
            [0.0, 80.0, 0.0],
            [10.0, 80.0, 0.0],
            [10.0, 90.0, 0.0],
            [0.0, 90.0, 0.0],
        ];
        let rect = pline(&mut doc, &corners, true);
        let new = broken(&mut doc, &rect, [5.0, 80.0], [10.0, 85.0]).unwrap();
        let rest = [
            (10.0, 85.0),
            (10.0, 90.0),
            (0.0, 90.0),
            (0.0, 80.0),
            (5.0, 80.0),
        ];
        assert_eq!(points(&doc, &new[0]), rest);
        assert!(matches!(entity(&doc, &new[0]), EntityType::LwPolyline(p) if !p.is_closed));
        // Split in the middle of a half circle, each half keeps a quarter of it.
        let hook = [
            [0.0, 100.0, 0.0],
            [10.0, 100.0, 1.0],
            [10.0, 110.0, 0.0],
            [0.0, 110.0, 0.0],
        ];
        let hook = pline(&mut doc, &hook, false);
        let new = broken(&mut doc, &hook, [15.0, 105.0], [15.0, 105.0]).unwrap();
        let quarter = round((PI / 8.0).tan());
        let first = [
            (0.0, 100.0, 0.0),
            (10.0, 100.0, quarter),
            (15.0, 105.0, 0.0),
        ];
        let second = [
            (15.0, 105.0, quarter),
            (10.0, 110.0, 0.0),
            (0.0, 110.0, 0.0),
        ];
        assert_eq!(
            (vertices(&doc, &new[0]), vertices(&doc, &new[1])),
            (first.to_vec(), second.to_vec())
        );
    }

    #[test]
    fn what_the_solvers_leave_survives_a_dxf_round_trip() {
        let mut doc = CadDocument::new();
        let mut t = Touched::default();
        let slot = [
            [0.0, 0.0, 0.0],
            [10.0, 0.0, 1.0],
            [10.0, 10.0, 0.0],
            [0.0, 10.0, 1.0],
        ];
        let slot = pline(&mut doc, &slot, true);
        apply_offset(&mut doc, &slot, 1.0, [5.0, -3.0], &mut t).unwrap();
        let knife = line(&mut doc, [13.0, -5.0, 13.0, 15.0]);
        apply_trim(
            &mut doc,
            &slot,
            std::slice::from_ref(&knife),
            [15.0, 5.0],
            None,
            &mut t,
        )
        .unwrap();
        let ring = circle(&mut doc, [30.0, 0.0, 5.0]);
        apply_break(&mut doc, &ring, [35.0, 0.0], [30.0, 5.0], &mut t).unwrap();
        let short = line(&mut doc, [0.0, 30.0, 5.0, 30.0]);
        let wall = line(&mut doc, [10.0, 25.0, 10.0, 45.0]);
        apply_extend(
            &mut doc,
            &short,
            std::slice::from_ref(&wall),
            [5.0, 30.0],
            None,
            &mut t,
        )
        .unwrap();
        apply_fillet(
            &mut doc,
            &short,
            &wall,
            2.0,
            [2.0, 30.0],
            [10.0, 40.0],
            &mut t,
        )
        .unwrap();
        let roof = line(&mut doc, [0.0, 45.0, 10.0, 45.0]);
        apply_chamfer(
            &mut doc,
            &wall,
            &roof,
            1.0,
            2.0,
            [10.0, 40.0],
            [2.0, 45.0],
            &mut t,
        )
        .unwrap();
        apply_stretch(
            &mut doc,
            std::slice::from_ref(&roof),
            [-1.0, 44.0, 1.0, 46.0],
            -2.0,
            0.0,
            &mut t,
        )
        .unwrap();
        let run = line(&mut doc, [0.0, 60.0, 10.0, 60.0]);
        let bow = arc(&mut doc, [10.0, 65.0, 5.0, 270.0, 90.0]);
        apply_join(&mut doc, &[run, bow], 1e-9, &mut t).unwrap();
        let mut mirrored =
            ArcEntity::from_center_radius_angles(Vector3::new(-50.0, 0.0, 1.0), 5.0, 0.0, 2.0);
        mirrored.normal = DOWN;
        let mirrored = put(&mut doc, EntityType::Arc(mirrored));
        apply_offset(&mut doc, &mirrored, 1.0, [50.0, 0.0], &mut t).unwrap();

        let bytes = DxfWriter::new(&doc).write_to_vec().unwrap();
        let back = read_document_bytes("out.dxf", &bytes).unwrap();
        assert_eq!(
            back.notifications.error_count(),
            0,
            "{:?}",
            back.notifications
        );
        let hexes = |doc: &CadDocument| {
            let all = doc.model_space_entities();
            let mut hexes: Vec<_> = all.map(|e| format!("{:X}", e.common().handle)).collect();
            hexes.sort();
            hexes
        };
        let written = hexes(&doc);
        assert_eq!(written.len(), 12);
        assert_eq!(hexes(&back), written);
        for hex in &written {
            assert_eq!(points(&back, hex), points(&doc, hex), "{hex}");
            if matches!(entity(&doc, hex), EntityType::LwPolyline(_)) {
                assert_eq!(vertices(&back, hex), vertices(&doc, hex), "{hex}");
            }
        }
        // Everything a solver made or changed is named, and nothing it removed is left.
        assert!(
            t.created
                .iter()
                .chain(&t.modified)
                .all(|h| doc.get_entity(*h).is_some() || t.removed.contains(h))
        );
        assert!(t.removed.iter().all(|h| doc.get_entity(*h).is_none()));
    }
}

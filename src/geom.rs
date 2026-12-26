//! CAD 2D geometry math: bulge arcs, reversal/reflection/non-uniform scaling,
//! local-coordinate closed-loop & `HatchStyle` areas, exact bounding boxes,
//! curve flattening, and point-to-entity pick distance.
//!
//! Every curve is reduced to line segments and [`ArcSeg`]s. An affine map turns an [`ArcSeg`]
//! into another [`ArcSeg`], so mirrored and non-uniformly scaled arcs need no special cases.

use std::f64::consts::{FRAC_PI_2, PI, TAU};

use crate::linetype::{WideVertex, effective_segment_widths, ribbon_display_bbox};
use crate::model::{CadEntity, EntityKind, HatchEdge, HatchLoop, HatchStyle, TextAlign};
use crate::spatial::{Aabb, Affine2d, FlatBvh, Point};

/// Bulges below this are straight: the sagitta is under `1e-9` of the chord.
const MIN_BULGE: f64 = 1e-9;

fn sub(a: Point, b: Point) -> Point {
    Point::new(a.x - b.x, a.y - b.y)
}

fn cross(a: Point, b: Point) -> f64 {
    a.x * b.y - a.y * b.x
}

fn dot(a: Point, b: Point) -> f64 {
    a.x * b.x + a.y * b.y
}

fn norm(a: Point) -> f64 {
    a.x.hypot(a.y)
}

/// `k * a + l * b`
fn combine(k: f64, a: Point, l: f64, b: Point) -> Point {
    Point::new(k * a.x + l * b.x, k * a.y + l * b.y)
}

fn linear(m: Affine2d, p: Point) -> Point {
    Point::new(m.a * p.x + m.b * p.y, m.c * p.x + m.d * p.y)
}

/// Whether `u`, `v` are perpendicular and equally long, i.e. span a circle.
fn is_circular(u: Point, v: Point) -> bool {
    let (uu, vv) = (dot(u, u), dot(v, v));
    let eps = 1e-9 * (uu + vv);
    (uu - vv).abs() <= eps && dot(u, v).abs() <= eps
}

/// Whether `xform` maps circles to circles (uniform scale, rotation, optional mirror).
fn is_similarity(xform: Affine2d) -> bool {
    is_circular(Point::new(xform.a, xform.c), Point::new(xform.b, xform.d))
}

/// `t - sin(t)` without cancellation for the tiny sweeps of near-straight bulges.
fn sweep_minus_sin(t: f64) -> f64 {
    if t.abs() < 0.05 {
        let t2 = t * t;
        t * t2 / 6.0 * (1.0 - t2 / 20.0 * (1.0 - t2 / 42.0))
    } else {
        t - t.sin()
    }
}

/// CCW sweep in `(0, 2pi]` from `start` to `end`; equal angles are a full turn.
fn ccw_sweep(start: f64, end: f64) -> f64 {
    if end > start {
        end - start
    } else {
        TAU - (start - end) % TAU
    }
}

fn signed_sweep(start: f64, end: f64, ccw: bool) -> f64 {
    if ccw {
        ccw_sweep(start, end)
    } else {
        -ccw_sweep(end, start)
    }
}

/// Circular or elliptical arc `p(s) = centre + u cos(s) + v sin(s)` for `s` from 0 to `sweep`,
/// anchored at its start point so that huge radii and survey coordinates keep full precision.
#[derive(Debug, Clone, Copy)]
struct ArcSeg {
    p0: Point,
    u: Point,
    v: Point,
    sweep: f64,
}

impl ArcSeg {
    fn ellipse(center: Point, major: Point, ratio: f64, start: f64, sweep: f64) -> Self {
        let minor = Point::new(-major.y * ratio, major.x * ratio);
        let (sin, cos) = start.sin_cos();
        let u = combine(cos, major, sin, minor);
        Self {
            p0: Point::new(center.x + u.x, center.y + u.y),
            u,
            v: combine(-sin, major, cos, minor),
            sweep,
        }
    }

    fn circle(center: Point, radius: f64, start: f64, sweep: f64) -> Self {
        Self::ellipse(center, Point::new(radius, 0.0), 1.0, start, sweep)
    }

    fn center(&self) -> Point {
        sub(self.p0, self.u)
    }

    fn at(&self, s: f64) -> Point {
        let half = (s / 2.0).sin();
        let d = combine(-2.0 * half * half, self.u, s.sin(), self.v);
        Point::new(self.p0.x + d.x, self.p0.y + d.y)
    }

    fn end(&self) -> Point {
        self.at(self.sweep)
    }

    fn transform(&self, m: Affine2d) -> Self {
        Self {
            p0: m.apply(self.p0),
            u: linear(m, self.u),
            v: linear(m, self.v),
            sweep: self.sweep,
        }
    }

    fn reversed(&self) -> Self {
        let (sin, cos) = self.sweep.sin_cos();
        Self {
            p0: self.end(),
            u: combine(cos, self.u, sin, self.v),
            v: combine(-sin, self.u, cos, self.v),
            sweep: -self.sweep,
        }
    }

    /// Parameters strictly inside the sweep where the coordinate with components
    /// `(u, v)` turns around, ascending.
    fn extrema(&self, u: f64, v: f64) -> impl Iterator<Item = f64> {
        let phase = v.atan2(u);
        let (lo, hi) = (self.sweep.min(0.0), self.sweep.max(0.0));
        let first = ((lo - phase) / PI).floor() as i64;
        let last = ((hi - phase) / PI).ceil() as i64;
        (first..=last)
            .map(move |k| phase + k as f64 * PI)
            .filter(move |&s| s > lo && s < hi)
    }

    fn bbox(&self) -> Aabb {
        let ends = Aabb::from_point(self.p0).union(Aabb::from_point(self.end()));
        self.extrema(self.u.x, self.v.x)
            .chain(self.extrema(self.u.y, self.v.y))
            .fold(ends, |acc, s| acc.union(Aabb::from_point(self.at(s))))
    }

    fn length(&self) -> f64 {
        if is_circular(self.u, self.v) {
            return norm(self.u) * self.sweep.abs();
        }
        let tol = 1e-12 * (norm(self.u) + norm(self.v));
        let panels = (self.sweep.abs() / FRAC_PI_2).ceil().max(1.0) as usize;
        let step = self.sweep.abs() / panels as f64;
        let sign = self.sweep.signum();
        (0..panels)
            .map(|i| {
                let a = i as f64 * step;
                self.integrate_speed(sign, a, a + step, self.gauss_speed(sign, a, a + step), tol)
            })
            .sum()
    }

    /// Five-point Gauss-Legendre integral of `|p'(s)|` over `[a, b]`.
    fn gauss_speed(&self, sign: f64, a: f64, b: f64) -> f64 {
        const NODES: [(f64, f64); 5] = [
            (0.0, 0.568_888_888_888_888_9),
            (0.538_469_310_105_683_1, 0.478_628_670_499_366_5),
            (-0.538_469_310_105_683_1, 0.478_628_670_499_366_5),
            (0.906_179_845_938_664, 0.236_926_885_056_189_1),
            (-0.906_179_845_938_664, 0.236_926_885_056_189_1),
        ];
        let (mid, half) = ((a + b) / 2.0, (b - a) / 2.0);
        let speed = |s: f64| norm(combine(-s.sin(), self.u, s.cos(), self.v));
        half * NODES
            .iter()
            .map(|&(x, w)| w * speed(sign * (mid + half * x)))
            .sum::<f64>()
    }

    fn integrate_speed(&self, sign: f64, a: f64, b: f64, whole: f64, tol: f64) -> f64 {
        let mid = (a + b) / 2.0;
        let left = self.gauss_speed(sign, a, mid);
        let right = self.gauss_speed(sign, mid, b);
        if (left + right - whole).abs() > tol {
            self.integrate_speed(sign, a, mid, left, tol)
                + self.integrate_speed(sign, mid, b, right, tol)
        } else {
            left + right
        }
    }

    fn distance(&self, q: Point) -> f64 {
        let (lo, hi) = (self.sweep.min(0.0), self.sweep.max(0.0));
        let ends = q.dist(self.p0).min(q.dist(self.end()));
        if is_circular(self.u, self.v) {
            let from_start = sub(q, self.p0);
            let w = combine(1.0, from_start, 1.0, self.u);
            let s = dot(w, self.v).atan2(dot(w, self.u));
            let on_arc = [s - TAU, s, s + TAU].iter().any(|s| (lo..=hi).contains(s));
            return if on_arc {
                // |w| - |u|, factored so that huge radii of near-straight bulges do not cancel.
                dot(from_start, combine(1.0, from_start, 2.0, self.u)).abs()
                    / (norm(w) + norm(self.u))
            } else {
                ends
            };
        }
        // Squared distance is a degree-2 trigonometric polynomial in s, so 1/64-turn samples
        // separate its (at most two) minima; golden-section search then refines each one.
        let n = (hi / TAU * 64.0 - lo / TAU * 64.0).ceil().max(2.0) as usize;
        let step = (hi - lo) / n as f64;
        let dist = |s: f64| q.dist(self.at(s));
        let samples: Vec<f64> = (0..=n).map(|i| dist(lo + i as f64 * step)).collect();
        (1..n)
            .filter(|&i| samples[i] <= samples[i - 1] && samples[i] <= samples[i + 1])
            .map(|i| {
                let s = lo + i as f64 * step;
                golden_min(&dist, s - step, s + step)
            })
            .chain([
                ends,
                golden_min(&dist, lo, lo + step),
                golden_min(&dist, hi - step, hi),
            ])
            .fold(f64::INFINITY, f64::min)
    }

    /// Parameter steps that keep every chord within `max_chord_err` of the arc.
    fn steps(&self, max_chord_err: f64) -> usize {
        let (uu, vv, uv) = (
            dot(self.u, self.u),
            dot(self.v, self.v),
            dot(self.u, self.v),
        );
        let major = (((uu + vv) + (uu - vv).hypot(2.0 * uv)) / 2.0).sqrt();
        // Chord error of a step h is at most major * (1 - cos(h / 2)).
        let step = 4.0 * (max_chord_err / (2.0 * major)).min(0.25).sqrt().asin();
        (self.sweep.abs() / step).ceil().max(1.0) as usize
    }

    fn flatten(&self, max_chord_err: f64) -> Vec<Point> {
        let n = self.steps(max_chord_err);
        (0..=n)
            .map(|i| self.at(self.sweep * (i as f64 / n as f64)))
            .collect()
    }

    /// Exact parameter values `s` in `(lo, hi)` where `x(s) = target` (if `!is_y`) or `y(s) = target`.
    fn axis_hits(&self, is_y: bool, target: f64, out: &mut Vec<f64>) {
        let (u, v, c) = if is_y {
            (self.u.y, self.v.y, self.center().y)
        } else {
            (self.u.x, self.v.x, self.center().x)
        };
        let amp = u.hypot(v);
        if amp == 0.0 {
            return;
        }
        let ratio = (target - c) / amp;
        if ratio.abs() > 1.0 {
            return;
        }
        let (lo, hi) = (self.sweep.min(0.0), self.sweep.max(0.0));
        let phase = v.atan2(u);
        let delta = ratio.acos();
        for base in [phase + delta, phase - delta] {
            let k0 = ((lo - base) / TAU).ceil() as i64;
            let k1 = ((hi - base) / TAU).floor() as i64;
            for k in k0..=k1 {
                let s = base + k as f64 * TAU;
                if s > lo && s < hi {
                    out.push(s);
                }
            }
        }
    }

    /// Shortest exact distance from `q` to the portion of this arc inside `clip`.
    fn distance_clipped(&self, q: Point, clip: Aabb) -> f64 {
        let (lo, hi) = (self.sweep.min(0.0), self.sweep.max(0.0));
        let mut splits = vec![lo, hi];
        self.axis_hits(false, clip.min_x, &mut splits);
        self.axis_hits(false, clip.max_x, &mut splits);
        self.axis_hits(true, clip.min_y, &mut splits);
        self.axis_hits(true, clip.max_y, &mut splits);
        splits.sort_unstable_by(f64::total_cmp);
        let mut best = f64::INFINITY;
        for w in splits.windows(2) {
            let (s0, s1) = (w[0], w[1]);
            if s1 - s0 <= 1e-12 {
                continue;
            }
            if !clip.intersects(Aabb::from_point(self.at((s0 + s1) / 2.0))) {
                continue;
            }
            let (sin, cos) = s0.sin_cos();
            let piece = Self {
                p0: self.at(s0),
                u: combine(cos, self.u, sin, self.v),
                v: combine(-sin, self.u, cos, self.v),
                sweep: s1 - s0,
            };
            best = best.min(piece.distance(q));
        }
        best
    }

    /// X coordinates where the arc crosses the horizontal line at `y` (half-open in y).
    fn crossings(&self, y: f64, out: &mut Vec<f64>) {
        let phase = self.v.y.atan2(self.u.y);
        let amplitude = self.u.y.hypot(self.v.y);
        let (lo, hi) = (self.sweep.min(0.0), self.sweep.max(0.0));
        let mut from = lo;
        for to in self.extrema(self.u.y, self.v.y).chain([hi]) {
            if (self.at(from).y > y) != (self.at(to).y > y) {
                // y(s) = centre.y + amplitude * cos(s - phase) is monotone on this piece.
                let k = (((from + to) / 2.0 - phase) / PI).floor();
                let sign = if k.rem_euclid(2.0) == 0.0 { 1.0 } else { -1.0 };
                let w = ((y - self.center().y) / amplitude).clamp(-1.0, 1.0);
                out.push(self.at(phase + k * PI + (sign * w).acos()).x);
            }
            from = to;
        }
    }
}

fn golden_min(f: &impl Fn(f64) -> f64, mut a: f64, mut b: f64) -> f64 {
    const G: f64 = 0.618_033_988_749_894_9;
    let (mut c, mut d) = (b - G * (b - a), a + G * (b - a));
    let (mut fc, mut fd) = (f(c), f(d));
    for _ in 0..60 {
        if fc < fd {
            (b, d, fd) = (d, c, fc);
            c = b - G * (b - a);
            fc = f(c);
        } else {
            (a, c, fc) = (c, d, fd);
            d = a + G * (b - a);
            fd = f(d);
        }
    }
    fc.min(fd)
}

#[derive(Debug, Clone, Copy)]
enum Seg {
    Line(Point, Point),
    Arc(ArcSeg),
}

impl Seg {
    fn bulge(a: Point, b: Point, bulge: f64) -> Self {
        if bulge.abs() < MIN_BULGE {
            return Self::Line(a, b);
        }
        let d = sub(b, a);
        // Centre = chord midpoint + left normal * (1 - bulge^2) / (4 * bulge).
        let k = (1.0 - bulge * bulge) / (4.0 * bulge);
        let u = Point::new(-d.x / 2.0 + d.y * k, -d.y / 2.0 - d.x * k);
        Self::Arc(ArcSeg {
            p0: a,
            u,
            v: Point::new(-u.y, u.x),
            sweep: 4.0 * bulge.atan(),
        })
    }

    fn start(&self) -> Point {
        match self {
            Self::Line(a, _) => *a,
            Self::Arc(arc) => arc.p0,
        }
    }

    fn end(&self) -> Point {
        match self {
            Self::Line(_, b) => *b,
            Self::Arc(arc) => arc.end(),
        }
    }

    fn transform(&self, m: Affine2d) -> Self {
        match self {
            Self::Line(a, b) => Self::Line(m.apply(*a), m.apply(*b)),
            Self::Arc(arc) => Self::Arc(arc.transform(m)),
        }
    }

    fn reversed(&self) -> Self {
        match self {
            Self::Line(a, b) => Self::Line(*b, *a),
            Self::Arc(arc) => Self::Arc(arc.reversed()),
        }
    }

    fn bbox(&self) -> Aabb {
        match self {
            Self::Line(a, b) => Aabb::from_point(*a).union(Aabb::from_point(*b)),
            Self::Arc(arc) => arc.bbox(),
        }
    }

    fn length(&self) -> f64 {
        match self {
            Self::Line(a, b) => a.dist(*b),
            Self::Arc(arc) => arc.length(),
        }
    }

    fn distance(&self, q: Point) -> f64 {
        match self {
            Self::Line(a, b) => {
                let (d, w) = (sub(*b, *a), sub(q, *a));
                let len2 = dot(d, d);
                let t = if len2 > 0.0 {
                    (dot(w, d) / len2).clamp(0.0, 1.0)
                } else {
                    0.0
                };
                norm(combine(1.0, w, -t, d))
            }
            Self::Arc(arc) => arc.distance(q),
        }
    }

    /// Signed area swept from `origin` (Green's theorem).
    fn area_from(&self, origin: Point) -> f64 {
        let chord = cross(sub(self.start(), origin), sub(self.end(), origin)) / 2.0;
        match self {
            Self::Line(..) => chord,
            Self::Arc(arc) => chord + cross(arc.u, arc.v) * sweep_minus_sin(arc.sweep) / 2.0,
        }
    }
}

fn polyline_segs(verts: &[(Point, f64)], closed: bool) -> impl Iterator<Item = Seg> {
    let n = verts.len();
    // A single vertex is kept as a zero-length segment so that it still has a position.
    let count = if closed || n == 1 { n } else { n.max(1) - 1 };
    (0..count).map(move |i| Seg::bulge(verts[i].0, verts[(i + 1) % n].0, verts[i].1))
}

fn signed_area(segs: impl IntoIterator<Item = Seg>) -> f64 {
    let mut segs = segs.into_iter().peekable();
    let Some(origin) = segs.peek().map(Seg::start) else {
        return 0.0;
    };
    segs.map(|s| s.area_from(origin)).sum()
}

/// Transformed hatch boundary as a head-to-tail closed chain. Edges stored against the
/// running direction are reversed, and gaps between edges are bridged by straight lines.
fn loop_segs(loop_: &HatchLoop, xform: Affine2d) -> Vec<Seg> {
    let mut edges: Vec<Vec<Seg>> = match &loop_.polyline {
        Some(verts) => vec![polyline_segs(verts, true).collect()],
        None => loop_.edges.iter().map(edge_segs).collect(),
    };
    edges.retain(|e| !e.is_empty());
    let ends = |e: &[Seg]| (e[0].start(), e[e.len() - 1].end());
    let gap = |p: Point, e: &[Seg]| p.dist(ends(e).0).min(p.dist(ends(e).1));

    let mut chain: Vec<Seg> = Vec::new();
    for i in 0..edges.len() {
        let (start, end) = ends(&edges[i]);
        let backwards = match (chain.last(), edges.get(i + 1)) {
            (Some(prev), _) => prev.end().dist(end) < prev.end().dist(start),
            (None, Some(next)) => gap(start, next) < gap(end, next),
            (None, None) => false,
        };
        if backwards {
            edges[i].reverse();
            edges[i].iter_mut().for_each(|s| *s = s.reversed());
        }
        if let Some(tail) = chain.last().map(Seg::end)
            && tail != edges[i][0].start()
        {
            chain.push(Seg::Line(tail, edges[i][0].start()));
        }
        chain.append(&mut edges[i]);
    }
    if let (Some(first), Some(last)) = (chain.first(), chain.last())
        && last.end() != first.start()
    {
        chain.push(Seg::Line(last.end(), first.start()));
    }
    chain.iter_mut().for_each(|s| *s = s.transform(xform));
    chain
}

/// Edge angles are true angles from the edge's start to its end; `ccw` gives the direction.
fn edge_segs(edge: &HatchEdge) -> Vec<Seg> {
    match edge {
        HatchEdge::Line { a, b } => vec![Seg::Line(*a, *b)],
        HatchEdge::Arc {
            center,
            radius,
            start_rad,
            end_rad,
            ccw,
        } => vec![Seg::Arc(ArcSeg::circle(
            *center,
            *radius,
            *start_rad,
            signed_sweep(*start_rad, *end_rad, *ccw),
        ))],
        HatchEdge::EllipseArc {
            center,
            major_axis,
            ratio,
            start_param,
            end_param,
            ccw,
        } => vec![Seg::Arc(ArcSeg::ellipse(
            *center,
            *major_axis,
            *ratio,
            *start_param,
            signed_sweep(*start_param, *end_param, *ccw),
        ))],
        HatchEdge::Spline { points } => points.windows(2).map(|w| Seg::Line(w[0], w[1])).collect(),
    }
}

/// Sorted x coordinates where a closed chain crosses the horizontal line at `y`.
fn crossings<'a>(segs: impl IntoIterator<Item = &'a Seg>, y: f64) -> Vec<f64> {
    let mut xs = Vec::new();
    for seg in segs {
        match seg {
            Seg::Line(a, b) => {
                if (a.y > y) != (b.y > y) {
                    xs.push(a.x + (y - a.y) / (b.y - a.y) * (b.x - a.x));
                }
            }
            Seg::Arc(arc) => arc.crossings(y, &mut xs),
        }
    }
    xs.sort_unstable_by(f64::total_cmp);
    xs
}

/// Even-odd containment in one or more closed chains.
fn contains<'a>(segs: impl IntoIterator<Item = &'a Seg>, q: Point) -> bool {
    crossings(segs, q.y).iter().filter(|&&x| x > q.x).count() % 2 == 1
}

fn segs_bbox(segs: &[Seg]) -> Option<Aabb> {
    segs.iter().map(Seg::bbox).reduce(Aabb::union)
}

/// A point well inside a closed chain, away from its vertices.
fn interior_point(segs: &[Seg]) -> Option<Point> {
    let b = segs_bbox(segs)?;
    let y = b.min_y + 0.487_3 * b.height();
    crossings(segs, y)
        .as_chunks::<2>()
        .0
        .iter()
        .max_by(|a, b| (a[1] - a[0]).total_cmp(&(b[1] - b[0])))
        .map(|w| Point::new((w[0] + w[1]) / 2.0, y))
}

/// Unsigned area and nesting depth (0 = outermost) of each loop.
fn loop_areas_and_depths(loops: &[Vec<Seg>]) -> Vec<(f64, usize)> {
    let areas: Vec<f64> = loops
        .iter()
        .map(|segs| signed_area(segs.iter().copied()).abs())
        .collect();
    let boxes: Vec<Option<Aabb>> = loops.iter().map(|segs| segs_bbox(segs)).collect();
    (0..loops.len())
        .map(|i| {
            let Some(p) = interior_point(&loops[i]) else {
                return (areas[i], 0);
            };
            let depth = (0..loops.len())
                .filter(|&j| {
                    (areas[j], i) > (areas[i], j)
                        && boxes[j].is_some_and(|b| b.intersects(Aabb::from_point(p)))
                        && contains(&loops[j], p)
                })
                .count();
            (areas[i], depth)
        })
        .collect()
}

fn is_filled_depth(style: HatchStyle, depth: usize) -> bool {
    match style {
        HatchStyle::Normal => true,
        HatchStyle::Outer => depth <= 1,
        HatchStyle::Ignore => depth == 0,
    }
}

fn all_loop_segs(loops: &[HatchLoop], xform: Affine2d) -> Vec<Vec<Seg>> {
    loops.iter().map(|l| loop_segs(l, xform)).collect()
}

/// Corners of a conservative text box: one text height per ASCII character, 1.5 per wide
/// (e.g. Hangul) character, 5/3 line pitch, and 0.35 descender.
fn text_corners(
    pos: Point,
    height: f64,
    rotation: f64,
    align: TextAlign,
    content: &str,
) -> [Point; 4] {
    let line_width = |line: &str| -> f64 {
        line.chars()
            .map(|c| if c.is_ascii() { 1.0 } else { 1.5 })
            .sum()
    };
    let width = height * content.lines().map(line_width).fold(0.0, f64::max);
    let extra_lines = content.lines().count().max(1) - 1;
    let total = height * (1.35 + extra_lines as f64 * 5.0 / 3.0);
    let left = match align.h_align {
        1 => -width / 2.0,
        2 => -width,
        _ => 0.0,
    };
    let top = match align.v_align {
        1 => total,
        2 => total / 2.0,
        3 => 0.0,
        _ => height,
    };
    let place = Affine2d::from_insert(pos, Point::ZERO, 1.0, 1.0, rotation);
    [
        Point::new(left, top - total),
        Point::new(left + width, top - total),
        Point::new(left + width, top),
        Point::new(left, top),
    ]
    .map(|p| place.apply(p))
}

/// Visit the transformed boundary of a leaf entity; `Insert` has none.
fn for_each_seg(kind: &EntityKind, xform: Affine2d, visit: &mut impl FnMut(Seg)) {
    // A multileader, a multiline, and a tolerance are bounded and picked by what they draw.
    if let [first, ..] = kind.drawn()
        && !std::ptr::eq(first, kind)
    {
        return (kind.drawn().iter()).for_each(|part| for_each_seg(part, xform, visit));
    }
    let mut emit = |s: Seg| visit(s.transform(xform));
    match kind {
        EntityKind::Line { a, b } => emit(Seg::Line(*a, *b)),
        EntityKind::Polyline { verts, closed, .. } => {
            polyline_segs(verts, *closed).for_each(emit);
        }
        EntityKind::Circle { center, radius } => {
            emit(Seg::Arc(ArcSeg::circle(*center, *radius, 0.0, TAU)));
        }
        EntityKind::Arc {
            center,
            radius,
            start_rad,
            end_rad,
        } => emit(Seg::Arc(ArcSeg::circle(
            *center,
            *radius,
            *start_rad,
            ccw_sweep(*start_rad, *end_rad),
        ))),
        EntityKind::Ellipse {
            center,
            major_axis,
            ratio,
            start_param,
            end_param,
        } => emit(Seg::Arc(ArcSeg::ellipse(
            *center,
            *major_axis,
            *ratio,
            *start_param,
            ccw_sweep(*start_param, *end_param),
        ))),
        EntityKind::Spline {
            sampled, closed, ..
        } => {
            sampled.windows(2).for_each(|w| emit(Seg::Line(w[0], w[1])));
            if let (Some(first), Some(last)) = (sampled.first(), sampled.last())
                && (*closed || sampled.len() == 1)
            {
                emit(Seg::Line(*last, *first));
            }
        }
        EntityKind::Hatch { loops, .. } => loops
            .iter()
            .flat_map(|l| loop_segs(l, Affine2d::IDENTITY))
            .for_each(emit),
        EntityKind::Text {
            pos,
            height,
            rotation,
            align,
            content,
            ..
        } => {
            let c = text_corners(*pos, *height, *rotation, *align, content);
            (0..4).for_each(|i| emit(Seg::Line(c[i], c[(i + 1) % 4])));
        }
        EntityKind::Wipeout { boundary } => closed_ring(boundary).for_each(emit),
        EntityKind::RasterImage {
            origin,
            u_vec,
            v_vec,
            size_px,
            clip,
            ..
        } => match clip {
            Some(clip) => closed_ring(clip).for_each(emit),
            None => {
                let (w, h) = (f64::from(size_px.0), f64::from(size_px.1));
                let corner = |i: f64, j: f64| {
                    Point::new(
                        origin.x + u_vec.x * w * i + v_vec.x * h * j,
                        origin.y + u_vec.y * w * i + v_vec.y * h * j,
                    )
                };
                let frame = [
                    corner(0.0, 0.0),
                    corner(1.0, 0.0),
                    corner(1.0, 1.0),
                    corner(0.0, 1.0),
                ];
                closed_ring(&frame).for_each(emit);
            }
        },
        EntityKind::Point { pos, .. } => emit(Seg::Line(*pos, *pos)),
        EntityKind::Insert { .. }
        | EntityKind::MultiLeader { .. }
        | EntityKind::MLine { .. }
        | EntityKind::SolidWire { .. }
        | EntityKind::Tolerance { .. } => {}
    }
}

/// The sides of the polygon `pts`, its last corner joined to its first.
fn closed_ring(pts: &[Point]) -> impl Iterator<Item = Seg> + '_ {
    let next = pts.iter().cycle().skip(1);
    pts.iter().zip(next).map(|(a, b)| Seg::Line(*a, *b))
}

/// Exact bounding box of a transformed leaf entity (conservative for `Text`).
/// Returns `None` for `Insert` or empty geometry.
pub fn entity_bbox(kind: &EntityKind, xform: Affine2d) -> Option<Aabb> {
    let mut bbox: Option<Aabb> = None;
    for_each_seg(kind, xform, &mut |s| {
        bbox = Some(bbox.map_or(s.bbox(), |b| b.union(s.bbox())));
    });
    bbox
}

/// The vertices of a polyline that is drawn as a filled ribbon, each with the widths of the
/// segment leaving it, and whether it closes. `None` for any other entity.
pub fn wide_vertices(kind: &EntityKind) -> Option<(Vec<WideVertex>, bool)> {
    let EntityKind::Polyline {
        verts,
        closed,
        constant_width,
        widths,
        ..
    } = kind
    else {
        return None;
    };
    if !kind.is_wide_polyline() {
        return None;
    }
    let wide = verts.iter().enumerate().map(|(i, &(pos, bulge))| {
        let (start_width, end_width) =
            effective_segment_widths(*constant_width, widths.get(i).copied());
        WideVertex {
            pos,
            bulge,
            start_width,
            end_width,
        }
    });
    Some((wide.collect(), *closed))
}

/// Bounds of what a leaf draws: [`entity_bbox`], widened to the ribbon of a wide polyline, which
/// is seen while its centerline is not. Lengths, areas, takeoff, and Diff stay on [`entity_bbox`].
pub fn entity_display_bbox(kind: &EntityKind, xform: Affine2d) -> Option<Aabb> {
    let ribbon =
        wide_vertices(kind).map(|(verts, closed)| ribbon_display_bbox(&verts, closed, xform));
    ribbon
        .filter(|bbox| !bbox.is_empty())
        .or_else(|| entity_bbox(kind, xform))
}

/// Exact local bounding box for a non-`Insert` entity (including bulge/arc extrema).
/// Returns `None` for `Insert` (handled bottom-up by `spatial::index_drawing`) or degenerate empty geometry.
pub fn entity_local_bbox(entity: &CadEntity) -> Option<Aabb> {
    entity_bbox(&entity.kind, Affine2d::IDENTITY)
}

/// Length of a CCW circular arc.
pub fn arc_length(radius: f64, start_rad: f64, end_rad: f64) -> f64 {
    radius * ccw_sweep(start_rad, end_rad)
}

/// Length of a CCW elliptical arc.
pub fn ellipse_arc_length(major_axis: Point, ratio: f64, start_param: f64, end_param: f64) -> f64 {
    let sweep = ccw_sweep(start_param, end_param);
    ArcSeg::ellipse(Point::ZERO, major_axis, ratio, start_param, sweep).length()
}

/// World length of a transformed curve; 0 for `Hatch`, `Text`, `Wipeout`, `RasterImage`,
/// `Point`, and `Insert`. A multiline has the length of its path, not of the lines it draws.
pub fn entity_length(kind: &EntityKind, xform: Affine2d) -> f64 {
    let Some(kind) = kind.logical() else {
        return 0.0;
    };
    let is_curve = !matches!(
        kind,
        EntityKind::Hatch { .. }
            | EntityKind::Text { .. }
            | EntityKind::Wipeout { .. }
            | EntityKind::RasterImage { .. }
            | EntityKind::Point { .. }
    );
    let mut total = 0.0;
    if is_curve {
        for_each_seg(kind, xform, &mut |s| total += s.length());
    }
    total
}

/// World area enclosed by a closed polyline/spline, circle, full ellipse, or hatch; otherwise 0.
pub fn entity_closed_area(kind: &EntityKind, xform: Affine2d) -> f64 {
    let is_closed = match kind {
        EntityKind::Hatch { style, loops, .. } => return hatch_area(*style, loops, xform),
        EntityKind::Polyline { closed, .. } | EntityKind::Spline { closed, .. } => *closed,
        EntityKind::Circle { .. } => true,
        EntityKind::Ellipse {
            start_param,
            end_param,
            ..
        } => (ccw_sweep(*start_param, *end_param) - TAU).abs() < 1e-6,
        _ => false,
    };
    if !is_closed {
        return 0.0;
    }
    let mut segs = Vec::new();
    for_each_seg(kind, Affine2d::IDENTITY, &mut |s| segs.push(s));
    signed_area(segs).abs() * xform.det().abs()
}

fn aabb_contains(outer: Aabb, inner: Aabb, eps: f64) -> bool {
    outer.min_x <= inner.min_x + eps
        && outer.max_x >= inner.max_x - eps
        && outer.min_y <= inner.min_y + eps
        && outer.max_y >= inner.max_y - eps
}

fn seg_chords(segs: &[Seg], max_chord_err: f64) -> Vec<(Point, Point)> {
    let mut out = Vec::with_capacity(segs.len());
    for seg in segs {
        match seg {
            Seg::Line(a, b) => out.push((*a, *b)),
            Seg::Arc(arc) => {
                let pts = arc.flatten(max_chord_err);
                for w in pts.windows(2) {
                    out.push((w[0], w[1]));
                }
            }
        }
    }
    out
}

fn point_to_chord_sq(p: Point, a: Point, b: Point) -> f64 {
    let ab = sub(b, a);
    let len_sq = dot(ab, ab);
    let t = if len_sq > 0.0 {
        (dot(sub(p, a), ab) / len_sq).clamp(0.0, 1.0)
    } else {
        0.0
    };
    let d = sub(p, Point::new(a.x + ab.x * t, a.y + ab.y * t));
    dot(d, d)
}

/// Exact circle `(center, radius)` when `segs` is a single full circular arc.
fn as_full_circle(segs: &[Seg]) -> Option<(Point, f64)> {
    let [Seg::Arc(arc)] = segs else {
        return None;
    };
    if arc.sweep.abs() >= TAU - 1e-6 && is_circular(arc.u, arc.v) {
        Some((arc.center(), norm(arc.u)))
    } else {
        None
    }
}

/// True when two line segments strictly cross (not merely touching at endpoints or boundaries).
fn chords_properly_cross(a: Point, b: Point, c: Point, d: Point, eps: f64) -> bool {
    let ab = sub(b, a);
    let cd = sub(d, c);
    let (o1, o2) = (cross(ab, sub(c, a)), cross(ab, sub(d, a)));
    let (o3, o4) = (cross(cd, sub(a, c)), cross(cd, sub(b, c)));
    let (t1, t2) = (eps * norm(ab), eps * norm(cd));
    ((o1 > t1 && o2 < -t1) || (o1 < -t1 && o2 > t1))
        && ((o3 > t2 && o4 < -t2) || (o3 < -t2 && o4 > t2))
}

/// Parameter `t` in `(0, 1)` where `p` lies on the open segment `(a, b)` within `eps`.
fn param_on_chord(p: Point, a: Point, b: Point, eps: f64) -> Option<f64> {
    let ab = sub(b, a);
    let len_sq = dot(ab, ab);
    if len_sq <= 0.0 {
        return None;
    }
    let t = dot(sub(p, a), ab) / len_sq;
    if t <= 1e-9 || t >= 1.0 - 1e-9 {
        return None;
    }
    let proj = Point::new(a.x + ab.x * t, a.y + ab.y * t);
    let d = sub(p, proj);
    (dot(d, d) <= eps * eps).then_some(t)
}

/// True when `inner` lies completely inside (or on the boundary of) `outer`.
fn loop_contained_in(inner: &[Seg], outer: &[Seg], outer_bbox: Aabb) -> bool {
    let scale = outer_bbox.max_side().max(1.0);
    let eps = 1e-6 * scale;
    if let (Some((ci, ri)), Some((co, ro))) = (as_full_circle(inner), as_full_circle(outer)) {
        return ci.dist(co) + ri <= ro + eps;
    }
    let has_arcs = inner.iter().chain(outer).any(|s| matches!(s, Seg::Arc(_)));
    let chord_err = (1e-5 * scale).max(1e-6);
    let in_chords = seg_chords(inner, chord_err);
    let out_chords = seg_chords(outer, chord_err);
    let cross_eps = if has_arcs { eps + 2.0 * chord_err } else { eps };
    let boundary_tol = (eps * 4.0).max(if has_arcs { chord_err * 2.0 } else { 0.0 });
    let boundary_sq = boundary_tol * boundary_tol;
    let mut splits = Vec::new();
    for &(a, b) in &in_chords {
        splits.clear();
        splits.push(0.0);
        splits.push(1.0);
        for &(c, d) in &out_chords {
            if chords_properly_cross(a, b, c, d, cross_eps) {
                return false;
            }
            if let Some(t) = param_on_chord(c, a, b, boundary_tol) {
                splits.push(t);
            }
            if let Some(t) = param_on_chord(d, a, b, boundary_tol) {
                splits.push(t);
            }
        }
        splits.sort_unstable_by(f64::total_cmp);
        for w in splits.windows(2) {
            if w[1] - w[0] < 1e-7 {
                continue;
            }
            let t = 0.5 * (w[0] + w[1]);
            let mid = Point::new(a.x + (b.x - a.x) * t, a.y + (b.y - a.y) * t);
            let on_boundary = out_chords
                .iter()
                .any(|&(c, d)| point_to_chord_sq(mid, c, d) <= boundary_sq);
            if !on_boundary && !contains(outer, mid) {
                return false;
            }
        }
    }
    true
}

/// World area of the closed shapes among `items` (closed polylines and splines, circles, full
/// ellipses) that lie inside no larger one: nested outlines of one layer count once, as their
/// outermost shape. Loose closed curves carry no hole topology, so nothing is subtracted; a
/// region with holes is a `Hatch`, which is left out here and measured by [`hatch_area`].
pub fn outermost_closed_area(items: &[(&EntityKind, Affine2d)]) -> f64 {
    let mut loops: Vec<Vec<Seg>> = Vec::new();
    let mut areas: Vec<f64> = Vec::new();
    let mut boxes: Vec<Aabb> = Vec::new();
    for &(kind, xform) in items {
        let area = match kind {
            EntityKind::Hatch { .. } => 0.0,
            _ => entity_closed_area(kind, xform),
        };
        let mut segs = Vec::new();
        if area > 0.0 {
            for_each_seg(kind, xform, &mut |s| segs.push(s));
        }
        if let Some(bbox) = segs_bbox(&segs) {
            loops.push(segs);
            areas.push(area);
            boxes.push(bbox);
        }
    }
    let bvh = FlatBvh::build(&boxes);
    (0..loops.len())
        .filter(|&i| {
            let Some(p) = interior_point(&loops[i]) else {
                return true;
            };
            let at = Aabb::from_point(p);
            let mut is_nested = false;
            bvh.query(at, 0.0, &mut |j| {
                let j = j as usize;
                if is_nested || i == j || areas[j] <= areas[i] * (1.0 + 1e-9) {
                    return;
                }
                let eps = 1e-6 * boxes[j].max_side().max(1.0);
                if aabb_contains(boxes[j], boxes[i], eps)
                    && contains(&loops[j], p)
                    && loop_contained_in(&loops[i], &loops[j], boxes[j])
                {
                    is_nested = true;
                }
            });
            !is_nested
        })
        .map(|i| areas[i])
        .sum()
}

/// Exact length and closed area (computed in local `p - p0` coordinates) of a polyline with bulge.
/// The area is unsigned, and 0 for an open polyline.
pub fn polyline_length_and_area(verts: &[(Point, f64)], closed: bool) -> (f64, f64) {
    let length = polyline_segs(verts, closed).map(|s| s.length()).sum();
    let area = if closed {
        signed_area(polyline_segs(verts, true)).abs()
    } else {
        0.0
    };
    (length, area)
}

/// Reverse a polyline while properly shifting and negating each segment's bulge.
pub fn reverse_polyline(verts: &[(Point, f64)], closed: bool) -> Vec<(Point, f64)> {
    let n = verts.len();
    (0..n)
        .map(|i| {
            let bulge = if closed || i + 1 < n {
                0.0 - verts[(2 * n - 2 - i) % n].1
            } else {
                0.0
            };
            (verts[n - 1 - i].0, bulge)
        })
        .collect()
}

/// Transform a bulge polyline. A similarity keeps exact bulges (negated when mirrored); any other
/// transform flattens each bulge segment to `max_chord_err`.
pub fn transform_polyline_segments(
    verts: &[(Point, f64)],
    closed: bool,
    xform: Affine2d,
    max_chord_err: f64,
) -> Vec<(Point, f64)> {
    if is_similarity(xform) {
        let sign = if xform.det() < 0.0 { -1.0 } else { 1.0 };
        return verts
            .iter()
            .map(|&(p, b)| (xform.apply(p), sign * b))
            .collect();
    }
    let mut out = Vec::new();
    for seg in polyline_segs(verts, closed) {
        match seg.transform(xform) {
            Seg::Line(a, _) => out.push((a, 0.0)),
            Seg::Arc(arc) => {
                let pts = arc.flatten(max_chord_err);
                out.extend(pts[..pts.len() - 1].iter().map(|&p| (p, 0.0)));
            }
        }
    }
    if let (false, true, Some(last)) = (closed, verts.len() > 1, verts.last()) {
        out.push((xform.apply(last.0), 0.0));
    }
    out
}

/// Transform a CCW circular arc to `(center, radius, start_rad, end_rad)`, still CCW with
/// `start_rad` in `[0, 2pi)`. `None` when the result is elliptical; use [`flatten_arc`] then.
pub fn transform_arc(
    center: Point,
    radius: f64,
    start_rad: f64,
    end_rad: f64,
    xform: Affine2d,
) -> Option<(Point, f64, f64, f64)> {
    if !is_similarity(xform) {
        return None;
    }
    let sweep = ccw_sweep(start_rad, end_rad);
    let arc = ArcSeg::circle(center, radius, start_rad, sweep).transform(xform);
    let first = if xform.det() < 0.0 {
        arc.reversed().u
    } else {
        arc.u
    };
    let start = first.y.atan2(first.x).rem_euclid(TAU);
    Some((xform.apply(center), norm(arc.u), start, start + sweep))
}

/// Flatten a transformed bulge segment, both endpoints included.
pub fn flatten_bulge_arc(
    a: Point,
    b: Point,
    bulge: f64,
    xform: Affine2d,
    max_chord_err: f64,
) -> Vec<Point> {
    match Seg::bulge(a, b, bulge).transform(xform) {
        Seg::Line(a, b) => vec![a, b],
        Seg::Arc(arc) => arc.flatten(max_chord_err),
    }
}

/// Flatten a transformed CCW circular arc, both endpoints included.
pub fn flatten_arc(
    center: Point,
    radius: f64,
    start_rad: f64,
    end_rad: f64,
    xform: Affine2d,
    max_chord_err: f64,
) -> Vec<Point> {
    let major = Point::new(radius, 0.0);
    flatten_ellipse(
        center,
        major,
        1.0,
        (start_rad, end_rad),
        xform,
        max_chord_err,
    )
}

/// Flatten a transformed CCW elliptical arc over `(start, end)` parameters, both endpoints included.
pub fn flatten_ellipse(
    center: Point,
    major_axis: Point,
    ratio: f64,
    (start, end): (f64, f64),
    xform: Affine2d,
    max_chord_err: f64,
) -> Vec<Point> {
    ArcSeg::ellipse(center, major_axis, ratio, start, ccw_sweep(start, end))
        .transform(xform)
        .flatten(max_chord_err)
}

/// Flatten a transformed hatch boundary to an implicitly closed polygon (last point != first).
pub fn flatten_hatch_loop(loop_: &HatchLoop, xform: Affine2d, max_chord_err: f64) -> Vec<Point> {
    let mut out: Vec<Point> = Vec::new();
    for seg in loop_segs(loop_, xform) {
        match seg {
            Seg::Line(a, _) => out.push(a),
            Seg::Arc(arc) => {
                let mut pts = arc.flatten(max_chord_err);
                pts.pop();
                out.append(&mut pts);
            }
        }
    }
    // Rounding between adjacent edges leaves near-duplicate joints.
    out.dedup_by(|a, b| a.dist(*b) <= max_chord_err * 1e-3);
    while out.len() > 1 && out[0].dist(out[out.len() - 1]) <= max_chord_err * 1e-3 {
        out.pop();
    }
    out
}

/// Compute `Hatch` area respecting `HatchStyle` (`Normal`, `Outer`, `Ignore`) in local coordinates,
/// multiplied by `|det(xform)|`.
pub fn hatch_area(style: HatchStyle, loops: &[HatchLoop], xform: Affine2d) -> f64 {
    let local: f64 = loop_areas_and_depths(&all_loop_segs(loops, Affine2d::IDENTITY))
        .into_iter()
        .filter(|&(_, depth)| is_filled_depth(style, depth))
        .map(|(area, depth)| if depth % 2 == 0 { area } else { -area })
        .sum();
    local * xform.det().abs()
}

/// Select the boundary loops to fill with `EvenOdd` rule according to `HatchStyle`.
pub fn select_hatch_loops(style: HatchStyle, loops: &[HatchLoop]) -> Vec<usize> {
    loop_areas_and_depths(&all_loop_segs(loops, Affine2d::IDENTITY))
        .into_iter()
        .enumerate()
        .filter(|&(_, (_, depth))| is_filled_depth(style, depth))
        .map(|(i, _)| i)
        .collect()
}

/// The parameters between `from` and `to` at which `a + t * d` is inside `r` (Liang-Barsky).
fn clip_params(a: Point, d: Point, mut from: f64, mut to: f64, r: Aabb) -> Option<(f64, f64)> {
    for (d, lo, hi) in [
        (d.x, r.min_x - a.x, r.max_x - a.x),
        (d.y, r.min_y - a.y, r.max_y - a.y),
    ] {
        if d == 0.0 {
            if lo > 0.0 || hi < 0.0 {
                return None;
            }
            continue;
        }
        let (enter, leave) = if d > 0.0 {
            (lo / d, hi / d)
        } else {
            (hi / d, lo / d)
        };
        (from, to) = (from.max(enter), to.min(leave));
    }
    (from <= to).then_some((from, to))
}

/// Part of the segment `a`-`b` inside `r`.
pub(crate) fn clip_segment(a: Point, b: Point, r: Aabb) -> Option<(Point, Point)> {
    let d = Point::new(b.x - a.x, b.y - a.y);
    let (from, to) = clip_params(a, d, 0.0, 1.0, r)?;
    let at = |t: f64| Point::new(a.x + t * d.x, a.y + t * d.y);
    Some((
        if from > 0.0 { at(from) } else { a },
        if to < 1.0 { at(to) } else { b },
    ))
}

/// Part of an `XLINE` or a `RAY` inside the finite `r`: of `origin + t * dir` for every `t`
/// when `infinite_both`, and for `t >= 0` otherwise. `None` for one that misses `r` or has no
/// direction.
pub fn clip_infinite(
    origin: Point,
    dir: Point,
    infinite_both: bool,
    r: Aabb,
) -> Option<(Point, Point)> {
    let from = if infinite_both {
        f64::NEG_INFINITY
    } else {
        0.0
    };
    let (from, to) = clip_params(origin, dir, from, f64::INFINITY, r)?;
    let at = |t: f64| Point::new(origin.x + t * dir.x, origin.y + t * dir.y);
    (from.is_finite() && to.is_finite()).then(|| (at(from), at(to)))
}

/// Minimum distance to the closed viewport boundary.
pub(crate) fn boundary_distance(p: Point, poly: &[Point]) -> f64 {
    poly.iter()
        .zip(poly.iter().cycle().skip(1))
        .map(|(&a, &b)| Seg::Line(a, b).distance(p))
        .fold(f64::INFINITY, f64::min)
}

pub(crate) fn midpoint(r: Aabb) -> Point {
    Point::new((r.min_x + r.max_x) * 0.5, (r.min_y + r.max_y) * 0.5)
}

/// Shared by viewport `CADV` packing and viewport picking so both agree on which texts show.
pub(crate) fn bbox_center_in(bbox: Aabb, clip: Aabb) -> bool {
    let middle = midpoint(bbox);
    clip.intersects(Aabb::from_point(middle))
}

/// Shortest Euclidean distance from `query` (inside `clip`) to the portion of `kind` actually
/// visible inside `clip`. Returns `f64::INFINITY` when the entity is clipped away completely.
pub fn point_to_entity_distance_clipped(
    query: Point,
    kind: &EntityKind,
    xform: Affine2d,
    clip: Aabb,
) -> f64 {
    if matches!(kind, EntityKind::Text { .. }) {
        let Some(bbox) = entity_bbox(kind, xform) else {
            return f64::INFINITY;
        };
        if !bbox_center_in(bbox, clip) {
            return f64::INFINITY;
        }
        return point_to_entity_distance(query, kind, xform);
    }
    let mut segs = Vec::new();
    match kind {
        EntityKind::Hatch { style, loops, .. } => {
            let selected = select_hatch_loops(*style, loops);
            segs.extend(selected.iter().flat_map(|&i| loop_segs(&loops[i], xform)));
            if contains(&segs, query) {
                return 0.0;
            }
        }
        _ => for_each_seg(kind, xform, &mut |s| segs.push(s)),
    }
    let mut best = f64::INFINITY;
    for seg in segs {
        match seg {
            Seg::Line(a, b) => {
                if let Some((ca, cb)) = clip_segment(a, b, clip) {
                    best = best.min(Seg::Line(ca, cb).distance(query));
                }
            }
            Seg::Arc(arc) => {
                let abox = arc.bbox();
                if aabb_contains(clip, abox, 0.0) {
                    best = best.min(arc.distance(query));
                } else if abox.intersects(clip) {
                    best = best.min(arc.distance_clipped(query, clip));
                }
            }
        }
    }
    best
}

/// Shortest Euclidean distance from world `query` point to a transformed leaf `EntityKind`.
/// 0 inside a hatch's filled region or a text box; infinite for `Insert` and empty geometry.
pub fn point_to_entity_distance(query: Point, kind: &EntityKind, xform: Affine2d) -> f64 {
    let mut segs = Vec::new();
    match kind {
        EntityKind::Hatch { style, loops, .. } => {
            let selected = select_hatch_loops(*style, loops);
            segs.extend(selected.iter().flat_map(|&i| loop_segs(&loops[i], xform)));
        }
        _ => for_each_seg(kind, xform, &mut |s| segs.push(s)),
    }
    let is_area = matches!(kind, EntityKind::Hatch { .. } | EntityKind::Text { .. });
    if is_area && contains(&segs, query) {
        return 0.0;
    }
    segs.iter()
        .map(|s| s.distance(query))
        .fold(f64::INFINITY, f64::min)
}

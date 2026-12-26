//! Custom linetype dash stepping and wide polyline ribbon geometry (v0.18 Stage 3A).

use std::f64::consts::{PI, TAU};

use crate::geom::clip_segment;
use crate::spatial::{Aabb, Affine2d, Point};

/// A scaled pattern period at or below this draws as a continuous line.
const MIN_PERIOD: f64 = 1e-9;
/// Shortest visible dot.
const MIN_DOT: f64 = 1e-6;
/// Bulges below this are straight, as in [`crate::geom`].
const MIN_BULGE: f64 = 1e-9;
/// An outer join reaching farther than this many half-widths from its vertex is beveled.
const MITER_LIMIT: f64 = 4.0;

/// Dash pattern of one linetype: `d > 0` is a dash, `d < 0` a gap, `d == 0` a dot.
#[derive(Debug, Clone, PartialEq)]
pub struct LinetypeDef {
    pub dashes: Box<[f64]>,
    pub pattern_len: f64,
}

/// `$LTSCALE` times the entity linetype scale, or `1.0` when that is not a positive number.
pub fn effective_ltscale(header_ltscale: f64, entity_ltscale: f64) -> f64 {
    let scale = header_ltscale * entity_ltscale;
    if scale.is_finite() && scale > 0.0 {
        scale
    } else {
        1.0
    }
}

/// Appends the visible dashes of the polyline `pts` to `out`.
///
/// `original_breaks` lists, ascending, the indices in `pts` of the vertices the polyline had
/// before its arcs were flattened. With `plinegen` off the pattern restarts at each of them; with
/// it on, the pattern runs on along the whole polyline. Only the part inside `clip_world` is
/// stepped, at the phase it has in the unclipped polyline. A pattern without a period (no
/// elements, dots only, zero scale) draws continuous segments.
#[allow(clippy::too_many_arguments)]
pub fn stroke_dashed_polyline(
    pts: &[Point],
    original_breaks: &[usize],
    closed: bool,
    plinegen: bool,
    def: &LinetypeDef,
    scale: f64,
    dot_len: f64,
    clip_world: Option<Aabb>,
    out: &mut Vec<(Point, Point)>,
) {
    let n = pts.len();
    if n < 2 {
        return;
    }
    let period = def.dashes.iter().map(|d| d.abs()).sum::<f64>() * scale;
    let dashed = period.is_finite() && period > MIN_PERIOD;
    let dot = dot_len.max(MIN_DOT);
    let mut phase = 0.0;
    for i in 0..if closed { n } else { n - 1 } {
        let (a, b) = (pts[i], pts[(i + 1) % n]);
        if !plinegen && original_breaks.binary_search(&i).is_ok() {
            phase = 0.0;
        }
        let len = a.dist(b);
        if len <= 0.0 {
            continue;
        }
        let visible = match clip_world {
            Some(clip) => clip_segment(a, b, clip),
            None => Some((a, b)),
        };
        if !dashed {
            out.extend(visible);
            continue;
        }
        if let Some((from, to)) = visible {
            let unit = Point::new((b.x - a.x) / len, (b.y - a.y) / len);
            let (s0, s1) = (a.dist(from), a.dist(to));
            let start_phase = (phase + s0) % period;
            dash_span(a, unit, (s0, s1), start_phase, def, scale, dot, out);
        }
        phase = (phase + len) % period;
    }
}

/// Dashes of the stretch `[s0, s1)` of the segment leaving `a` along `unit`, where the pattern is
/// `phase` into its period at `s0`.
#[allow(clippy::too_many_arguments)]
fn dash_span(
    a: Point,
    unit: Point,
    (s0, s1): (f64, f64),
    phase: f64,
    def: &LinetypeDef,
    scale: f64,
    dot: f64,
    out: &mut Vec<(Point, Point)>,
) {
    let at = |s: f64| Point::new(a.x + unit.x * s, a.y + unit.y * s);
    let count = def.dashes.len();
    // Element `i` is the one `phase` falls in, `used` of it already behind `s0`.
    let (mut i, mut used) = (0, phase);
    loop {
        let len = def.dashes[i].abs() * scale;
        if used < len || (len == 0.0 && used == 0.0) {
            break;
        }
        used -= len;
        i = (i + 1) % count;
    }
    let mut s = s0;
    while s < s1 {
        let dash = def.dashes[i];
        if dash == 0.0 {
            out.push((at(s - dot / 2.0), at(s + dot / 2.0)));
        } else {
            let end = s + dash.abs() * scale - used;
            if dash > 0.0 {
                out.push((at(s), at(end.min(s1))));
            }
            s = end;
        }
        used = 0.0;
        i = (i + 1) % count;
    }
}

/// Polyline vertex with the widths of the segment that starts at it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct WideVertex {
    pub pos: Point,
    pub bulge: f64,
    pub start_width: f64,
    pub end_width: f64,
}

/// True when a polyline draws as a filled ribbon rather than a hairline.
pub fn has_polyline_width(constant_width: f64, widths: &[(f64, f64)]) -> bool {
    constant_width > 0.0 || widths.iter().any(|&(sw, ew)| sw > 0.0 || ew > 0.0)
}

/// Start and end width of one segment: its own widths when either is set (so `(0, 10)` and
/// `(10, 0)` stay tapers), else the constant width of the polyline.
pub fn effective_segment_widths(constant_width: f64, vert_width: Option<(f64, f64)>) -> (f64, f64) {
    match vert_width {
        Some((sw, ew)) if sw > 0.0 || ew > 0.0 => (sw, ew),
        _ => (constant_width, constant_width),
    }
}

fn sub(a: Point, b: Point) -> Point {
    Point::new(a.x - b.x, a.y - b.y)
}

fn cross(a: Point, b: Point) -> f64 {
    a.x * b.y - a.y * b.x
}

/// `p + k * dir`
fn offset(p: Point, dir: Point, k: f64) -> Point {
    Point::new(p.x + dir.x * k, p.y + dir.y * k)
}

#[derive(Clone, Copy)]
struct ArcPart {
    center: Point,
    radius: f64,
    start: f64,
    sweep: f64,
    /// Larger of the two half-widths.
    half: f64,
}

/// Outline of one polyline segment. Index `0` is the left side, `1` the right side.
struct RibbonSeg {
    start: Point,
    chord: f64,
    /// Outline points from the start of the segment to its end.
    sides: [Vec<Point>; 2],
    /// Direction of each outline at the start and at the end of the segment.
    dirs: [[Point; 2]; 2],
    /// Centerline direction at the start and at the end.
    tangents: [Point; 2],
    /// Half-width at the start and at the end.
    half: [f64; 2],
    arc: Option<ArcPart>,
}

fn ribbon_seg(v: WideVertex, b: Point, chord_err: f64) -> Option<RibbonSeg> {
    let a = v.pos;
    let chord = a.dist(b);
    if chord <= 0.0 {
        return None;
    }
    let half = [v.start_width / 2.0, v.end_width / 2.0];
    let unit = Point::new((b.x - a.x) / chord, (b.y - a.y) / chord);
    let left = Point::new(-unit.y, unit.x);
    if v.bulge.abs() < MIN_BULGE {
        let l = [offset(a, left, half[0]), offset(b, left, half[1])];
        let r = [offset(a, left, -half[0]), offset(b, left, -half[1])];
        let dirs = [sub(l[1], l[0]), sub(r[1], r[0])];
        return Some(RibbonSeg {
            start: a,
            chord,
            sides: [l.to_vec(), r.to_vec()],
            dirs: [dirs, dirs],
            tangents: [unit, unit],
            half,
            arc: None,
        });
    }
    let sweep = 4.0 * v.bulge.atan();
    let radius = chord / (2.0 * (sweep / 2.0).sin().abs());
    let to_center = chord / 4.0 * (1.0 / v.bulge - v.bulge);
    let center = offset(
        Point::new((a.x + b.x) / 2.0, (a.y + b.y) / 2.0),
        left,
        to_center,
    );
    let start = (a.y - center.y).atan2(a.x - center.x);
    // The left of the travel direction faces the center of a CCW arc.
    let ccw = sweep.signum();
    let arc = ArcPart {
        center,
        radius,
        start,
        sweep,
        half: half[0].max(half[1]),
    };
    // Keep the outer edge, the one that strays farthest from its chords, within tolerance.
    let step = 2.0 * (1.0 - (chord_err / (radius + arc.half)).min(1.0)).acos();
    let steps = (sweep.abs() / step).ceil().max(1.0) as usize;
    let radial = |t: f64| {
        let (sin, cos) = (start + sweep * t).sin_cos();
        Point::new(cos, sin)
    };
    let side = |sign: f64| -> Vec<Point> {
        (0..=steps)
            .map(|k| {
                let t = k as f64 / steps as f64;
                let h = half[0] + (half[1] - half[0]) * t;
                offset(center, radial(t), radius - sign * ccw * h)
            })
            .collect()
    };
    let tangent = |t: f64| {
        let r = radial(t);
        Point::new(-r.y * ccw, r.x * ccw)
    };
    let tangents = [tangent(0.0), tangent(1.0)];
    Some(RibbonSeg {
        start: a,
        chord,
        sides: [side(1.0), side(-1.0)],
        dirs: [[tangents[0]; 2], [tangents[1]; 2]],
        tangents,
        half,
        arc: Some(arc),
    })
}

/// Joins the end of segment `i` to the start of segment `j` where their widths agree: each side
/// meets in one corner point, unless that corner lies too far out (acute outer corner) or beyond
/// the shorter segment (inner corner), which leaves the square ends of both segments in place.
fn join(segs: &mut [RibbonSeg], i: usize, j: usize) {
    let (prev, next) = (&segs[i], &segs[j]);
    let half = prev.half[1];
    if half <= 0.0 || (half - next.half[0]).abs() > 1e-9 * half.max(1.0) {
        return;
    }
    let turn = cross(prev.tangents[1], next.tangents[0]);
    let mut corners = [None; 2];
    for (side, corner) in corners.iter_mut().enumerate() {
        let (p, dp) = (
            prev.sides[side][prev.sides[side].len() - 1],
            prev.dirs[1][side],
        );
        let (q, dq) = (next.sides[side][0], next.dirs[0][side]);
        let den = cross(dp, dq);
        if den.abs() <= 1e-12 * dp.x.hypot(dp.y) * dq.x.hypot(dq.y) {
            continue;
        }
        let x = offset(p, dp, cross(sub(q, p), dq) / den);
        // The left side is the outer side of a right turn.
        let outer = (side == 0) == (turn < 0.0);
        let reach = if outer {
            MITER_LIMIT * half
        } else {
            prev.chord.min(next.chord)
        };
        if x.dist(next.start) <= reach {
            *corner = Some(x);
        }
    }
    for (side, corner) in corners.into_iter().enumerate() {
        if let Some(x) = corner {
            let last = segs[i].sides[side].len() - 1;
            segs[i].sides[side][last] = x;
            segs[j].sides[side][0] = x;
        }
    }
}

fn ribbon_segs(verts: &[WideVertex], closed: bool, chord_err: f64) -> Vec<RibbonSeg> {
    let n = verts.len();
    let count = if closed { n } else { n.saturating_sub(1) };
    let mut segs: Vec<RibbonSeg> = (0..count)
        .filter_map(|i| ribbon_seg(verts[i], verts[(i + 1) % n].pos, chord_err))
        .collect();
    for i in 1..segs.len() {
        join(&mut segs, i - 1, i);
    }
    if closed && segs.len() > 1 {
        let last = segs.len() - 1;
        join(&mut segs, last, 0);
    }
    segs
}

/// Appends the fill outline of a wide polyline to `out`, in the coordinates of `verts`: the left
/// side forward, then the right side back. Fill it with the nonzero winding rule, since the
/// outline of a tight bend overlaps itself. Arcs are flattened so that no outline strays more
/// than `chord_err` from the true curve, with the width changing linearly along the arc.
pub fn polyline_ribbon_polygons(
    verts: &[WideVertex],
    closed: bool,
    chord_err: f64,
    out: &mut Vec<Vec<Point>>,
) {
    let segs = ribbon_segs(verts, closed, chord_err);
    if segs.is_empty() {
        return;
    }
    let mut poly: Vec<Point> = segs
        .iter()
        .flat_map(|s| s.sides[0].iter().copied())
        .collect();
    poly.extend(
        segs.iter()
            .rev()
            .flat_map(|s| s.sides[1].iter().rev().copied()),
    );
    poly.dedup();
    out.push(poly);
}

pub fn transform_ribbon_polygons(polys: &[Vec<Point>], xform: Affine2d) -> Vec<Vec<Point>> {
    polys
        .iter()
        .map(|poly| poly.iter().map(|&p| xform.apply(p)).collect())
        .collect()
}

/// Bounds of the circle arc of `arc` at radius `rho` after `xform`.
fn arc_bbox(arc: &ArcPart, rho: f64, xform: Affine2d) -> Aabb {
    let at = |t: f64| {
        let (sin, cos) = t.sin_cos();
        Aabb::from_point(xform.apply(offset(arc.center, Point::new(cos, sin), rho)))
    };
    let mut bbox = at(arc.start).union(at(arc.start + arc.sweep));
    // The mapped x and y each peak twice a turn.
    for peak in [xform.b.atan2(xform.a), xform.d.atan2(xform.c)] {
        for t in [peak, peak + PI] {
            if ((t - arc.start) * arc.sweep.signum()).rem_euclid(TAU) <= arc.sweep.abs() {
                bbox = bbox.union(at(t));
            }
        }
    }
    bbox
}

/// Bounds of the ribbon of a wide polyline after `xform`, joins included. They hold the outline
/// [`polyline_ribbon_polygons`] gives at any tolerance, and are exact unless an arc tapers, which
/// is bounded at its larger width.
pub fn ribbon_display_bbox(verts: &[WideVertex], closed: bool, xform: Affine2d) -> Aabb {
    let mut bbox = Aabb::EMPTY;
    for seg in ribbon_segs(verts, closed, f64::INFINITY) {
        for &p in seg.sides.iter().flatten() {
            bbox = bbox.union(Aabb::from_point(xform.apply(p)));
        }
        if let Some(arc) = seg.arc {
            for rho in [arc.radius - arc.half, arc.radius + arc.half] {
                bbox = bbox.union(arc_bbox(&arc, rho, xform));
            }
        }
    }
    bbox
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::geom::flatten_bulge_arc;

    fn def(dashes: &[f64]) -> LinetypeDef {
        LinetypeDef {
            dashes: dashes.into(),
            pattern_len: dashes.iter().map(|d| d.abs()).sum(),
        }
    }

    fn p(x: f64, y: f64) -> Point {
        Point::new(x, y)
    }

    #[allow(clippy::too_many_arguments)]
    fn stroke(
        pts: &[Point],
        breaks: &[usize],
        closed: bool,
        plinegen: bool,
        dashes: &[f64],
        scale: f64,
        clip: Option<Aabb>,
    ) -> Vec<(Point, Point)> {
        let mut out = Vec::new();
        stroke_dashed_polyline(
            pts,
            breaks,
            closed,
            plinegen,
            &def(dashes),
            scale,
            0.5,
            clip,
            &mut out,
        );
        out
    }

    /// X ranges of dashes drawn along the X axis.
    fn x_spans(segs: &[(Point, Point)]) -> Vec<(f64, f64)> {
        segs.iter().map(|(a, b)| (a.x, b.x)).collect()
    }

    fn assert_spans(got: &[(f64, f64)], want: &[(f64, f64)]) {
        assert_eq!(got.len(), want.len(), "{got:?} vs {want:?}");
        for (g, w) in got.iter().zip(want) {
            assert!(
                (g.0 - w.0).abs() < 1e-9 && (g.1 - w.1).abs() < 1e-9,
                "{got:?} vs {want:?}"
            );
        }
    }

    fn total_len(segs: &[(Point, Point)]) -> f64 {
        segs.iter().map(|(a, b)| a.dist(*b)).sum()
    }

    /// Drawn length of a `[5, -5]` pattern over a run of length `len`.
    fn half_on(len: f64) -> f64 {
        (len / 10.0).floor() * 5.0 + (len % 10.0).min(5.0)
    }

    #[test]
    fn ltscale_is_the_product_or_one() {
        assert_eq!(effective_ltscale(2.0, 0.5), 1.0);
        assert_eq!(effective_ltscale(2.0, 3.0), 6.0);
        assert_eq!(effective_ltscale(0.0, 3.0), 1.0);
        assert_eq!(effective_ltscale(-1.0, 3.0), 1.0);
        assert_eq!(effective_ltscale(f64::NAN, 3.0), 1.0);
        assert_eq!(effective_ltscale(f64::INFINITY, 3.0), 1.0);
    }

    #[test]
    fn custom_dash_follows_ltscale() {
        let line = [p(0.0, 0.0), p(72.0, 0.0)];
        let pattern = [10.0, -3.0, 2.0, -3.0];
        let scale = effective_ltscale(2.0, 1.0);
        let got = stroke(&line, &[0, 1], false, false, &pattern, scale, None);
        assert_spans(
            &x_spans(&got),
            &[(0.0, 20.0), (26.0, 30.0), (36.0, 56.0), (62.0, 66.0)],
        );
        let unscaled = stroke(&line, &[0, 1], false, false, &pattern, 1.0, None);
        assert_eq!(unscaled.len(), 8);
        assert_spans(&x_spans(&unscaled[..2]), &[(0.0, 10.0), (13.0, 15.0)]);
    }

    #[test]
    fn dots_are_visible_and_do_not_stall() {
        let line = [p(0.0, 0.0), p(18.0, 0.0)];
        let got = stroke(
            &line,
            &[0, 1],
            false,
            true,
            &[5.0, -2.0, 0.0, -2.0],
            1.0,
            None,
        );
        assert_spans(
            &x_spans(&got),
            &[(0.0, 5.0), (6.75, 7.25), (9.0, 14.0), (15.75, 16.25)],
        );
        // Dots and gaps only.
        let line = [p(0.0, 0.0), p(10.0, 0.0)];
        let got = stroke(&line, &[0, 1], false, true, &[0.0, -4.0], 1.0, None);
        assert_spans(&x_spans(&got), &[(-0.25, 0.25), (3.75, 4.25), (7.75, 8.25)]);
        // Two dots at one place, then a gap.
        let got = stroke(&line, &[0, 1], false, true, &[0.0, 0.0, -6.0], 1.0, None);
        assert_eq!(got.len(), 4);
        // A dot is never shorter than the visible minimum.
        let mut out = Vec::new();
        stroke_dashed_polyline(
            &line,
            &[],
            false,
            true,
            &def(&[0.0, -4.0]),
            1.0,
            0.0,
            None,
            &mut out,
        );
        assert_eq!(out.len(), 3);
        assert!(out.iter().all(|(a, b)| a.dist(*b) >= MIN_DOT * 0.99));
    }

    #[test]
    fn plinegen_off_restarts_only_at_original_vertices() {
        // Straight run whose odd points stand for arc-flattening sub-vertices.
        let pts = [
            p(0.0, 0.0),
            p(7.0, 0.0),
            p(14.0, 0.0),
            p(21.0, 0.0),
            p(28.0, 0.0),
        ];
        let breaks = [0, 2, 4];
        let on = stroke(&pts, &breaks, false, true, &[5.0, -5.0], 1.0, None);
        assert_spans(
            &x_spans(&on),
            &[
                (0.0, 5.0),
                (10.0, 14.0),
                (14.0, 15.0),
                (20.0, 21.0),
                (21.0, 25.0),
            ],
        );
        let off = stroke(&pts, &breaks, false, false, &[5.0, -5.0], 1.0, None);
        assert_spans(
            &x_spans(&off),
            &[(0.0, 5.0), (10.0, 14.0), (14.0, 19.0), (24.0, 28.0)],
        );
    }

    #[test]
    fn plinegen_across_a_flattened_arc() {
        // A 37 long line, which ends inside a gap, then a quarter arc of radius 100 flattened to short chords.
        let arc = flatten_bulge_arc(
            p(37.0, 0.0),
            p(137.0, 100.0),
            (PI / 8.0).tan(),
            Affine2d::IDENTITY,
            0.001,
        );
        assert!(arc.len() > 20, "chords are shorter than a dash");
        let mut pts = vec![p(0.0, 0.0)];
        pts.extend(&arc);
        let breaks = [0, 1, pts.len() - 1];
        let arc_len: f64 = arc.windows(2).map(|w| w[0].dist(w[1])).sum();

        let on = stroke(&pts, &breaks, false, true, &[5.0, -5.0], 1.0, None);
        assert!((total_len(&on) - half_on(37.0 + arc_len)).abs() < 1e-6);
        let off = stroke(&pts, &breaks, false, false, &[5.0, -5.0], 1.0, None);
        assert!((total_len(&off) - (half_on(37.0) + half_on(arc_len))).abs() < 1e-6);
        assert!((total_len(&on) - total_len(&off)).abs() > 0.5);
        // The arc starts on a fresh dash only with plinegen off.
        let starts_at_arc = |segs: &[(Point, Point)]| {
            segs.iter()
                .any(|(a, b)| a.dist(arc[0]) < 1e-9 && b.dist(arc[1]) < 1e-9)
        };
        assert!(starts_at_arc(&off));
        assert!(!starts_at_arc(&on));
    }

    #[test]
    fn clipped_dashes_match_the_unclipped_ones() {
        let pts = [
            p(0.0, 0.0),
            p(50.0, 0.0),
            p(50.0, 40.0),
            p(120.0, 40.0),
            p(120.0, -30.0),
            p(60.0, 20.0),
        ];
        let clip = Aabb::new(40.0, 10.0, 100.0, 60.0);
        for pattern in [&[10.0, -3.0, 2.0, -3.0][..], &[7.0, -2.0, 0.0, -2.0]] {
            for (closed, plinegen) in [(false, true), (true, true), (false, false)] {
                let breaks = [0, 1, 2, 3, 4, 5];
                let visible = |segs: Vec<(Point, Point)>| -> Vec<(Point, Point)> {
                    segs.into_iter()
                        .filter_map(|(a, b)| clip_segment(a, b, clip))
                        .filter(|(a, b)| a.dist(*b) > 1e-7)
                        .collect()
                };
                let want = visible(stroke(&pts, &breaks, closed, plinegen, pattern, 1.0, None));
                let all = stroke(&pts, &breaks, closed, plinegen, pattern, 1.0, Some(clip));
                // Nothing is emitted for the two segments outside the clip box.
                let grown = clip.expand(0.5);
                assert!(all.iter().all(|(a, b)| {
                    grown.intersects(Aabb::from_point(*a)) && grown.intersects(Aabb::from_point(*b))
                }));
                let got = visible(all);
                assert!(!want.is_empty());
                assert_eq!(got.len(), want.len());
                for (g, w) in got.iter().zip(&want) {
                    assert!(
                        g.0.dist(w.0) < 1e-7 && g.1.dist(w.1) < 1e-7,
                        "{g:?} vs {w:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn zero_period_draws_continuous_segments() {
        let pts = [p(0.0, 0.0), p(10.0, 0.0), p(10.0, 10.0)];
        for (dashes, scale) in [
            (&[][..], 1.0),
            (&[0.0][..], 1.0),
            (&[5.0, -5.0][..], 0.0),
            (&[5.0, -5.0][..], 1e-12),
            (&[5.0, -5.0][..], f64::NAN),
        ] {
            let open = stroke(&pts, &[0, 1, 2], false, false, dashes, scale, None);
            assert_eq!(open, vec![(pts[0], pts[1]), (pts[1], pts[2])]);
            let closed = stroke(&pts, &[0, 1, 2], true, true, dashes, scale, None);
            assert_eq!(closed.len(), 3);
            let clip = Aabb::new(-1.0, -1.0, 4.0, 4.0);
            let clipped = stroke(&pts, &[0, 1, 2], false, false, dashes, scale, Some(clip));
            assert_eq!(clipped, vec![(p(0.0, 0.0), p(4.0, 0.0))]);
        }
        assert!(stroke(&pts[..1], &[0], true, true, &[5.0, -5.0], 1.0, None).is_empty());
    }

    fn wide(x: f64, y: f64, bulge: f64, start_width: f64, end_width: f64) -> WideVertex {
        WideVertex {
            pos: p(x, y),
            bulge,
            start_width,
            end_width,
        }
    }

    fn ribbon(verts: &[WideVertex], closed: bool, chord_err: f64) -> Vec<Point> {
        let mut out = Vec::new();
        polyline_ribbon_polygons(verts, closed, chord_err, &mut out);
        assert_eq!(out.len(), 1);
        out.remove(0)
    }

    fn area(poly: &[Point]) -> f64 {
        let n = poly.len();
        let twice: f64 = (0..n).map(|i| cross(poly[i], poly[(i + 1) % n])).sum();
        twice.abs() / 2.0
    }

    fn bounds(poly: &[Point]) -> Aabb {
        Aabb::from_points(poly.iter().copied()).unwrap()
    }

    fn assert_box(got: Aabb, want: Aabb, eps: f64) {
        let close = (got.min_x - want.min_x).abs() <= eps
            && (got.min_y - want.min_y).abs() <= eps
            && (got.max_x - want.max_x).abs() <= eps
            && (got.max_y - want.max_y).abs() <= eps;
        assert!(close, "{got:?} vs {want:?}");
    }

    fn holds(outer: Aabb, poly: &[Point]) -> bool {
        poly.iter().all(|q| {
            q.x >= outer.min_x && q.x <= outer.max_x && q.y >= outer.min_y && q.y <= outer.max_y
        })
    }

    #[test]
    fn constant_width_applies_when_vertex_widths_are_zero() {
        assert!(has_polyline_width(10.0, &[(0.0, 0.0), (0.0, 0.0)]));
        assert!(has_polyline_width(10.0, &[]));
        assert!(has_polyline_width(0.0, &[(0.0, 0.0), (0.0, 3.0)]));
        assert!(has_polyline_width(0.0, &[(3.0, 0.0)]));
        assert!(!has_polyline_width(0.0, &[(0.0, 0.0)]));
        assert_eq!(
            effective_segment_widths(10.0, Some((0.0, 0.0))),
            (10.0, 10.0)
        );
        assert_eq!(effective_segment_widths(10.0, None), (10.0, 10.0));
        assert_eq!(
            effective_segment_widths(10.0, Some((0.0, 10.0))),
            (0.0, 10.0)
        );
        assert_eq!(
            effective_segment_widths(10.0, Some((10.0, 0.0))),
            (10.0, 0.0)
        );
        assert_eq!(effective_segment_widths(0.0, Some((0.0, 0.0))), (0.0, 0.0));

        let (sw, ew) = effective_segment_widths(10.0, Some((0.0, 0.0)));
        let verts = [wide(0.0, 0.0, 0.0, sw, ew), wide(100.0, 0.0, 0.0, sw, ew)];
        let poly = ribbon(&verts, false, 0.01);
        assert!((area(&poly) - 1000.0).abs() < 1e-9);
        assert_box(bounds(&poly), Aabb::new(0.0, -5.0, 100.0, 5.0), 1e-12);
        assert_box(
            ribbon_display_bbox(&verts, false, Affine2d::IDENTITY),
            Aabb::new(0.0, -5.0, 100.0, 5.0),
            1e-12,
        );
    }

    #[test]
    fn tapered_arrows_keep_their_zero_width_tip() {
        let grow = ribbon(
            &[
                wide(0.0, 0.0, 0.0, 0.0, 10.0),
                wide(20.0, 0.0, 0.0, 0.0, 0.0),
            ],
            false,
            0.01,
        );
        assert!((area(&grow) - 100.0).abs() < 1e-9);
        assert!(
            grow.contains(&p(0.0, 0.0))
                && grow.contains(&p(20.0, 5.0))
                && grow.contains(&p(20.0, -5.0))
        );
        let shrink = ribbon(
            &[
                wide(0.0, 0.0, 0.0, 10.0, 0.0),
                wide(20.0, 0.0, 0.0, 0.0, 0.0),
            ],
            false,
            0.01,
        );
        assert!((area(&shrink) - 100.0).abs() < 1e-9);
        assert!(
            shrink.contains(&p(20.0, 0.0))
                && shrink.contains(&p(0.0, 5.0))
                && shrink.contains(&p(0.0, -5.0))
        );
        // A 2 wide shaft with a 10 wide head: the shoulders stay square.
        let arrow = [
            wide(0.0, 0.0, 0.0, 2.0, 2.0),
            wide(30.0, 0.0, 0.0, 10.0, 0.0),
            wide(40.0, 0.0, 0.0, 0.0, 0.0),
        ];
        let poly = ribbon(&arrow, false, 0.01);
        assert!((area(&poly) - 110.0).abs() < 1e-9);
        for q in [
            p(30.0, 1.0),
            p(30.0, 5.0),
            p(40.0, 0.0),
            p(30.0, -5.0),
            p(30.0, -1.0),
        ] {
            assert!(poly.contains(&q), "{q:?} missing from {poly:?}");
        }
        assert_box(
            ribbon_display_bbox(&arrow, false, Affine2d::IDENTITY),
            Aabb::new(0.0, -5.0, 40.0, 5.0),
            1e-12,
        );
    }

    #[test]
    fn bulged_wide_arc_is_an_annulus_sector() {
        // CCW half circle of radius 10 about the origin, 4 wide.
        let verts = [
            wide(10.0, 0.0, 1.0, 4.0, 4.0),
            wide(-10.0, 0.0, 0.0, 0.0, 0.0),
        ];
        let poly = ribbon(&verts, false, 0.001);
        assert!((area(&poly) - 40.0 * PI).abs() < 0.05);
        assert!(poly.iter().all(|q| {
            let r = q.x.hypot(q.y);
            q.y > -1e-9 && r > 8.0 - 1e-9 && r < 12.0 + 1e-9
        }));
        let bbox = ribbon_display_bbox(&verts, false, Affine2d::IDENTITY);
        assert_box(bbox, Aabb::new(-12.0, 0.0, 12.0, 12.0), 1e-9);
        // The same arc drawn clockwise bulges the other way.
        let cw = [
            wide(10.0, 0.0, -1.0, 4.0, 4.0),
            wide(-10.0, 0.0, 0.0, 0.0, 0.0),
        ];
        let bbox = ribbon_display_bbox(&cw, false, Affine2d::IDENTITY);
        assert_box(bbox, Aabb::new(-12.0, -12.0, 12.0, 0.0), 1e-9);
        // A tapering arc: the width grows linearly along the arc.
        let taper = ribbon(
            &[
                wide(10.0, 0.0, 1.0, 0.0, 4.0),
                wide(-10.0, 0.0, 0.0, 0.0, 0.0),
            ],
            false,
            0.001,
        );
        assert!((area(&taper) - 20.0 * PI).abs() < 0.05);
        assert!(taper.contains(&p(10.0, 0.0)));
    }

    #[test]
    fn closed_wide_rectangle_wraps_around() {
        let verts = [
            wide(0.0, 0.0, 0.0, 10.0, 10.0),
            wide(100.0, 0.0, 0.0, 10.0, 10.0),
            wide(100.0, 50.0, 0.0, 10.0, 10.0),
            wide(0.0, 50.0, 0.0, 10.0, 10.0),
        ];
        let poly = ribbon(&verts, true, 0.01);
        assert!((area(&poly) - 3000.0).abs() < 1e-9);
        assert_box(bounds(&poly), Aabb::new(-5.0, -5.0, 105.0, 55.0), 1e-9);
        for q in [p(-5.0, -5.0), p(105.0, 55.0), p(5.0, 5.0), p(95.0, 45.0)] {
            assert!(
                poly.iter().any(|v| v.dist(q) < 1e-9),
                "{q:?} missing from {poly:?}"
            );
        }
        // Left open, the first and last ends stay square.
        let open = ribbon(&verts, false, 0.01);
        assert!((area(&open) - 2500.0).abs() < 1e-9);
    }

    #[test]
    fn acute_corner_is_beveled_within_the_miter_limit() {
        let verts = [
            wide(0.0, 0.0, 0.0, 10.0, 10.0),
            wide(100.0, 0.0, 0.0, 10.0, 10.0),
            wide(0.0, 1.0, 0.0, 0.0, 0.0),
        ];
        let poly = ribbon(&verts, false, 0.01);
        assert!(bounds(&poly).max_x <= 100.0 + MITER_LIMIT * 5.0);
        let bbox = ribbon_display_bbox(&verts, false, Affine2d::IDENTITY);
        assert!(bbox.max_x <= 100.0 + MITER_LIMIT * 5.0);
        assert!(holds(bbox, &poly));
    }

    #[test]
    fn display_bbox_holds_the_transformed_ribbon() {
        let verts = [
            wide(0.0, 0.0, 0.0, 6.0, 6.0),
            wide(40.0, 0.0, 0.6, 6.0, 6.0),
            wide(70.0, 30.0, -1.3, 6.0, 0.0),
            wide(20.0, 60.0, 0.0, 0.0, 12.0),
            wide(-10.0, 25.0, 0.2, 12.0, 6.0),
        ];
        let xforms = [
            Affine2d::IDENTITY,
            // Non-uniform scale under a rotation.
            Affine2d::from_insert(p(5.0, -3.0), p(1.0, 2.0), 3.0, 0.5, 0.7),
            // Mirrored and non-uniform.
            Affine2d::from_insert(p(-40.0, 12.0), Point::ZERO, -2.0, 0.75, -2.1),
            Affine2d::from_insert(Point::ZERO, Point::ZERO, 1.0, -1.0, 0.0),
        ];
        for xform in xforms {
            for closed in [false, true] {
                let bbox = ribbon_display_bbox(&verts, closed, xform);
                let centerline =
                    Aabb::from_points(verts.iter().map(|v| xform.apply(v.pos))).unwrap();
                assert!(bbox.min_x < centerline.min_x && bbox.max_y > centerline.max_y);
                for chord_err in [5.0, 0.5, 0.01] {
                    let mut local = Vec::new();
                    polyline_ribbon_polygons(&verts, closed, chord_err, &mut local);
                    let shown = transform_ribbon_polygons(&local, xform);
                    assert_eq!(shown.len(), local.len());
                    assert!(
                        holds(bbox.expand(1e-9), &shown[0]),
                        "{xform:?} {closed} {chord_err}"
                    );
                }
            }
        }
        // Constant widths give exact bounds: a fine flattening comes within its tolerance of them.
        let constant = [
            wide(0.0, 0.0, 0.0, 6.0, 6.0),
            wide(40.0, 0.0, 0.6, 6.0, 6.0),
            wide(70.0, 30.0, -1.3, 6.0, 6.0),
            wide(20.0, 60.0, 0.0, 0.0, 0.0),
        ];
        for xform in xforms {
            let mut local = Vec::new();
            polyline_ribbon_polygons(&constant, false, 1e-4, &mut local);
            let shown = transform_ribbon_polygons(&local, xform);
            assert_box(
                ribbon_display_bbox(&constant, false, xform),
                bounds(&shown[0]),
                0.01,
            );
        }
    }
}

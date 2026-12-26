//! Paper-space polygon clipping. Input rings may repeat their first vertex.
#![cfg_attr(
    not(test),
    allow(dead_code, reason = "renderer and pick wiring in wave 2")
)]

use crate::spatial::Point;

fn edges(poly: &[Point]) -> impl Iterator<Item = (Point, Point)> {
    poly.last()
        .into_iter()
        .chain(poly)
        .zip(poly)
        .map(|(&a, &b)| (a, b))
}

fn side(a: Point, b: Point, p: Point) -> f64 {
    (b.x - a.x) * (p.y - a.y) - (b.y - a.y) * (p.x - a.x)
}

fn twice_area(poly: &[Point]) -> f64 {
    edges(poly).map(|(a, b)| side(poly[0], a, b)).sum()
}

fn at(a: Point, b: Point, t: f64) -> Point {
    if t == 1.0 {
        return b;
    }
    Point::new(a.x + (b.x - a.x) * t, a.y + (b.y - a.y) * t)
}

/// Even-odd containment including the boundary, so coincident strokes survive.
pub fn point_in_polygon(p: Point, poly: &[Point]) -> bool {
    if poly.len() < 3 {
        return false;
    }
    let mut inside = false;
    for (a, b) in edges(poly) {
        let d = side(a, b, p);
        if d == 0.0
            && (a.x.min(b.x)..=a.x.max(b.x)).contains(&p.x)
            && (a.y.min(b.y)..=a.y.max(b.y)).contains(&p.y)
        {
            return true;
        }
        if (a.y > p.y) != (b.y > p.y) && (d > 0.0) == (b.y > a.y) {
            inside = !inside;
        }
    }
    inside
}

/// Split at every crossing, retaining runs in the original segment direction.
pub fn clip_segment_polygon(a: Point, b: Point, poly: &[Point]) -> Vec<(Point, Point)> {
    if a == b || poly.len() < 3 {
        return Vec::new();
    }
    let mut cuts = vec![0.0, 1.0];
    for (c, d) in edges(poly) {
        let (u, v) = (side(a, b, c), side(a, b, d));
        let t = if u == 0.0 {
            // Each vertex is visited once, including both ends of collinear edges.
            if (b.x - a.x).abs() > (b.y - a.y).abs() {
                (c.x - a.x) / (b.x - a.x)
            } else {
                (c.y - a.y) / (b.y - a.y)
            }
        } else if v != 0.0 && (u > 0.0) != (v > 0.0) {
            let s = side(c, d, a);
            s / (s - side(c, d, b))
        } else {
            continue;
        };
        if (0.0..=1.0).contains(&t) {
            cuts.push(t);
        }
    }
    cuts.sort_unstable_by(f64::total_cmp);
    cuts.dedup();
    let mut out = Vec::new();
    for &[lo, hi] in cuts.array_windows() {
        if point_in_polygon(at(a, b, lo.midpoint(hi)), poly) {
            let start = at(a, b, lo);
            let end = at(a, b, hi);
            if let Some((_, last)) = out.last_mut()
                && *last == start
            {
                *last = end;
            } else {
                out.push((start, end));
            }
        }
    }
    out
}

fn is_convex(poly: &[Point], winding: f64) -> bool {
    let n = poly.len();
    (0..n).all(|i| side(poly[i], poly[(i + 1) % n], poly[(i + 2) % n]) * winding >= 0.0)
}

/// Keep a convex clip intact. Otherwise peel CCW ears from a simple polygon.
pub fn decompose_polygon_to_convex(poly: &[Point]) -> Vec<Vec<Point>> {
    let area = twice_area(poly);
    if area == 0.0 {
        return Vec::new();
    }
    let mut ring = poly.to_vec();
    ring.dedup();
    let closed = ring.first() == ring.last();
    if closed {
        ring.pop();
    }
    if is_convex(&ring, area.signum()) {
        if closed {
            ring.push(ring[0]);
        }
        return vec![ring];
    }
    if area < 0.0 {
        ring.reverse();
    }
    let mut pieces = Vec::new();
    while ring.len() > 3 {
        let n = ring.len();
        let Some(i) = (0..n).find(|&i| {
            let (a, b, c) = (ring[(i + n - 1) % n], ring[i], ring[(i + 1) % n]);
            side(a, b, c) > 0.0
                && !ring.iter().any(|&p| {
                    p != a
                        && p != b
                        && p != c
                        && side(a, b, p) >= 0.0
                        && side(b, c, p) >= 0.0
                        && side(c, a, p) >= 0.0
                })
        }) else {
            return Vec::new();
        };
        pieces.push(vec![ring[(i + n - 1) % n], ring[i], ring[(i + 1) % n]]);
        ring.remove(i);
    }
    pieces.push(ring);
    pieces
}

/// Sutherland-Hodgman clipping against either winding of a convex ring.
pub fn clip_polygon_convex(subject: &[Point], convex_clip: &[Point]) -> Vec<Point> {
    let area = twice_area(convex_clip);
    if area == 0.0 {
        return Vec::new();
    }
    let mut out = subject.to_vec();
    let mut input = Vec::new();
    for (a, b) in edges(convex_clip) {
        if out.len() < 3 {
            return Vec::new();
        }
        std::mem::swap(&mut input, &mut out);
        out.clear();
        for (p, q) in edges(&input) {
            let from = side(a, b, p) * area.signum();
            let to = side(a, b, q) * area.signum();
            if (from < 0.0 && to > 0.0) || (from > 0.0 && to < 0.0) {
                out.push(at(p, q, from / (from - to)));
            }
            if to >= 0.0 {
                out.push(q);
            }
        }
    }
    if out.len() < 3 {
        out.clear();
    }
    out
}

/// Submit all pieces and holes together in one even-odd fill. Shared triangle
/// edges cancel in the path before anti-aliasing.
pub fn clip_even_odd_loops(loops: &[&[Point]], clip_poly: &[Point]) -> Vec<Vec<Point>> {
    let mut out = Vec::new();
    for piece in decompose_polygon_to_convex(clip_poly) {
        for contour in loops {
            let clipped = clip_polygon_convex(contour, &piece);
            if !clipped.is_empty() {
                out.push(clipped);
            }
        }
    }
    out
}

pub fn circle_to_polygon(cx: f64, cy: f64, r: f64, segments: usize) -> Vec<Point> {
    if segments < 3 {
        return Vec::new();
    }
    let mut points = Vec::with_capacity(segments + 1);
    for i in 0..segments {
        let (sin, cos) = (std::f64::consts::TAU * i as f64 / segments as f64).sin_cos();
        points.push(Point::new(cx + r * cos, cy + r * sin));
    }
    points.push(points[0]);
    points
}

#[cfg(test)]
mod tests {
    use super::*;
    const P: fn(f64, f64) -> Point = Point::new;

    fn l_shape() -> Vec<Point> {
        vec![
            P(0., 0.),
            P(6., 0.),
            P(6., 2.),
            P(2., 2.),
            P(2., 6.),
            P(0., 6.),
        ]
    }

    fn square(lo: f64, hi: f64) -> [Point; 4] {
        [P(lo, lo), P(hi, lo), P(hi, hi), P(lo, hi)]
    }

    #[test]
    fn convex_both_windings_and_boundary_strokes() {
        let mut rect = square(0., 4.);
        for _ in 0..2 {
            assert_eq!(decompose_polygon_to_convex(&rect), [rect.to_vec()]);
            let clipped = clip_polygon_convex(&square(-1., 2.), &rect);
            assert_eq!(twice_area(&clipped), 8.);
            assert_eq!(
                clip_segment_polygon(P(5., 0.), P(-1., 0.), &rect),
                [(P(4., 0.), P(0., 0.))]
            );
            assert_eq!(
                clip_segment_polygon(P(-1., -1.), P(5., 5.), &rect),
                [(P(0., 0.), P(4., 4.))]
            );
            assert!(clip_segment_polygon(P(-1., 1.), P(1., -1.), &rect).is_empty());
            assert!(clip_polygon_convex(&square(4., 7.), &rect).is_empty());
            rect.reverse();
        }
    }

    #[test]
    fn concave_segment_has_two_visible_intervals() {
        let mut poly = l_shape();
        assert!(!point_in_polygon(P(3., 3.), &poly));
        assert!(point_in_polygon(P(2., 2.), &poly));
        assert_eq!(
            clip_segment_polygon(P(-1., 6.), P(6., -1.), &poly),
            [(P(0., 5.), P(2., 3.)), (P(3., 2.), P(5., 0.))]
        );
        poly.reverse();
        poly.push(poly[0]);
        let pieces = decompose_polygon_to_convex(&poly);
        assert_eq!(pieces.len(), 4);
        assert!(pieces.iter().all(|p| p.len() == 3 && twice_area(p) > 0.));
        assert_eq!(pieces.iter().map(|p| twice_area(p)).sum::<f64>(), 40.);
    }

    #[test]
    fn donut_one_even_odd_fill_across_shared_edges() {
        let l = l_shape();
        let outer = square(-1., 7.);
        let hole = square(0.5, 1.5);
        let loops = clip_even_odd_loops(&[&outer, &hole], &l);
        let filled = |p| {
            loops
                .iter()
                .filter(|ring| point_in_polygon(p, ring))
                .count()
                % 2
                == 1
        };
        // Probe both sides of internal diagonals across the arms and the hole.
        for x in 0..60 {
            for y in 0..60 {
                let p = P((x as f64 + 0.31) / 10., (y as f64 + 0.47) / 10.);
                assert_eq!(
                    filled(p),
                    point_in_polygon(p, &l) && !point_in_polygon(p, &hole),
                    "{p:?}"
                );
            }
        }
        assert!(loops.len() > 4);
        let mask = clip_even_odd_loops(&[&outer], &l);
        assert_eq!(mask.len(), 4);
        // The three internal diagonals are each traced in both directions.
        let sides: Vec<_> = mask.iter().flat_map(|ring| edges(ring)).collect();
        let paired = sides
            .iter()
            .filter(|(a, b)| {
                sides
                    .iter()
                    .any(|(c, d)| a.dist(*d) < 1e-12 && b.dist(*c) < 1e-12)
            })
            .count();
        assert_eq!(paired, 6);
        assert!((mask.iter().map(|ring| twice_area(ring)).sum::<f64>() - 40.).abs() < 1e-10);
    }

    #[test]
    fn closed_circle_is_one_convex_piece() {
        let ring = circle_to_polygon(3., 4., 2., 64);
        assert_eq!(ring.len(), 65);
        assert_eq!(ring[0], ring[64]);
        assert_eq!(
            decompose_polygon_to_convex(&ring),
            std::slice::from_ref(&ring)
        );
        assert!(ring.iter().all(|p| (p.dist(P(3., 4.)) - 2.).abs() < 1e-12));
        let clipped = clip_segment_polygon(P(-1., 4.), P(7., 4.), &ring);
        assert_eq!(clipped.len(), 1);
        assert!(clipped[0].0.dist(P(1., 4.)) < 1e-12);
        assert!(clipped[0].1.dist(P(5., 4.)) < 1e-12);
    }

    #[test]
    fn degenerate_and_offset_rings() {
        for poly in [&[][..], &[Point::ZERO], &[Point::ZERO, P(1., 1.)]] {
            assert!(decompose_polygon_to_convex(poly).is_empty());
            assert!(clip_segment_polygon(P(-1., 0.), P(1., 0.), poly).is_empty());
        }
        let translated: Vec<_> = l_shape()
            .into_iter()
            .map(|p| P(p.x + 1e10, p.y - 1e10))
            .collect();
        assert_eq!(decompose_polygon_to_convex(&translated).len(), 4);
    }
}

//! Patterned hatch scanline clipping engine (v0.18 Stage 3A).
//!
//! Pure geometry: OCS boundary polygons (already selected by `HatchStyle` and flattened by
//! `crate::geom`) plus pattern definition lines in, visible line segments out.

use crate::spatial::{Aabb, Point};

/// Below this, a row spacing or a dash period counts as zero.
const EPS: f64 = 1e-9;

/// One definition line of a hatch pattern, as DXF/DWG store it.
#[derive(Debug, Clone, PartialEq)]
pub struct HatchPatternLineDef {
    /// Angle in radians (already baked by DXF/DWG — NEVER re-apply pattern_angle!).
    pub angle_rad: f64,
    pub base: Point,
    /// 2D offset vector in OCS XY (already scaled by DXF/DWG — NEVER re-apply pattern_scale!).
    pub offset: Point,
    /// Positive = dash, negative = space, 0.0 = dot.
    pub dashes: Box<[f64]>,
}

/// Append the pattern segments of `lines` that lie inside `loops` (even-odd, each loop
/// implicitly closed) and inside `clip_ocs`, all in the hatch's OCS.
///
/// Only the rows and dash cycles that reach `clip_ocs` are visited, and every dash sits at its
/// global position along its row, so a sub-box yields the full result cut to that box. A dot
/// (`0.0` dash) is emitted as a zero-length segment.
pub fn clip_hatch_pattern(
    loops: &[Vec<Point>],
    lines: &[HatchPatternLineDef],
    clip_ocs: Aabb,
    out: &mut Vec<(Point, Point)>,
) {
    if lines.is_empty() {
        return;
    }
    let Some(bbox) = Aabb::from_points(loops.iter().flatten().copied()) else {
        return;
    };
    let vis = Aabb::new(
        bbox.min_x.max(clip_ocs.min_x),
        bbox.min_y.max(clip_ocs.min_y),
        bbox.max_x.min(clip_ocs.max_x),
        bbox.max_y.min(clip_ocs.max_y),
    );
    if vis.is_empty() {
        return;
    }
    let corners = [
        Point::new(vis.min_x, vis.min_y),
        Point::new(vis.max_x, vis.min_y),
        Point::new(vis.max_x, vis.max_y),
        Point::new(vis.min_x, vis.max_y),
    ];

    // Boundary vertices in the (u, v) frame of the current definition line.
    let mut rotated: Vec<Vec<(f64, f64)>> = Vec::with_capacity(loops.len());
    let mut hits: Vec<f64> = Vec::new();

    for line in lines {
        let (sin, cos) = line.angle_rad.sin_cos();
        let (u, v) = (Point::new(cos, sin), Point::new(-sin, cos));
        let spacing = dot(line.offset, v);
        let phase_shift = dot(line.offset, u);
        let period: f64 = line.dashes.iter().map(|d| d.abs()).sum();

        rotated.clear();
        rotated.extend(
            loops
                .iter()
                .map(|l| l.iter().map(|&p| (dot(p, u), dot(p, v))).collect()),
        );

        let (base_u, base_v) = (dot(line.base, u), dot(line.base, v));
        let (k_min, k_max) = if spacing.abs() <= EPS {
            (0, 0)
        } else {
            let (lo, hi) = corners.iter().fold((f64::MAX, f64::MIN), |(lo, hi), &c| {
                let k = (dot(c, v) - base_v) / spacing;
                (lo.min(k), hi.max(k))
            });
            (lo.ceil() as i64, hi.floor() as i64)
        };

        for k in k_min..=k_max {
            let v_k = base_v + k as f64 * spacing;
            let u_0 = base_u + k as f64 * phase_shift;
            // The stretch of this row inside the visible box.
            let row = Point::new(v_k * v.x, v_k * v.y);
            let Some((clip_a, clip_b)) = slab(row.x, u.x, vis.min_x, vis.max_x)
                .zip(slab(row.y, u.y, vis.min_y, vis.max_y))
                .map(|((a0, b0), (a1, b1))| (a0.max(a1), b0.min(b1)))
            else {
                continue;
            };
            if clip_a > clip_b {
                continue;
            }

            hits.clear();
            for poly in &rotated {
                let mut a = match poly.last() {
                    Some(&last) => last,
                    None => continue,
                };
                for &b in poly {
                    // Half-open in v: a vertex on the row belongs to one of its two edges only.
                    if (a.1 <= v_k) != (b.1 <= v_k) {
                        hits.push(a.0 + (v_k - a.1) / (b.1 - a.1) * (b.0 - a.0));
                    }
                    a = b;
                }
            }
            hits.sort_unstable_by(f64::total_cmp);

            let at = |t: f64| Point::new(row.x + t * u.x, row.y + t * u.y);
            for &[hit_a, hit_b] in hits.as_chunks::<2>().0 {
                let (u_a, u_b) = (hit_a.max(clip_a), hit_b.min(clip_b));
                if u_a > u_b {
                    continue;
                }
                if period <= EPS {
                    if u_a < u_b {
                        out.push((at(u_a), at(u_b)));
                    }
                    continue;
                }
                // Start at the dash cycle that holds `u_a`, counted from the row origin.
                let mut cycle = ((u_a - u_0) / period).floor();
                while u_0 + cycle * period <= u_b {
                    let mut pos = u_0 + cycle * period;
                    for &d in &line.dashes {
                        let end = pos + d.abs();
                        if d > 0.0 {
                            let (s, e) = (pos.max(u_a), end.min(u_b));
                            if s < e {
                                out.push((at(s), at(e)));
                            }
                        } else if d == 0.0 && (u_a..=u_b).contains(&pos) {
                            out.push((at(pos), at(pos)));
                        }
                        pos = end;
                    }
                    cycle += 1.0;
                }
            }
        }
    }
}

fn dot(a: Point, b: Point) -> f64 {
    a.x * b.x + a.y * b.y
}

/// Parameter range where `origin + t * dir` stays within `[min, max]` on one axis.
fn slab(origin: f64, dir: f64, min: f64, max: f64) -> Option<(f64, f64)> {
    if dir == 0.0 {
        return (min..=max)
            .contains(&origin)
            .then_some((f64::NEG_INFINITY, f64::INFINITY));
    }
    let (a, b) = ((min - origin) / dir, (max - origin) / dir);
    Some((a.min(b), a.max(b)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f64::consts::{FRAC_PI_2, FRAC_PI_4};

    const TOL: f64 = 1e-9;
    const EVERYWHERE: Aabb = Aabb::new(-1e6, -1e6, 1e6, 1e6);

    fn def(
        angle_rad: f64,
        base: (f64, f64),
        offset: (f64, f64),
        dashes: &[f64],
    ) -> HatchPatternLineDef {
        HatchPatternLineDef {
            angle_rad,
            base: Point::new(base.0, base.1),
            offset: Point::new(offset.0, offset.1),
            dashes: dashes.into(),
        }
    }

    fn rect(x0: f64, y0: f64, x1: f64, y1: f64) -> Vec<Point> {
        vec![
            Point::new(x0, y0),
            Point::new(x1, y0),
            Point::new(x1, y1),
            Point::new(x0, y1),
        ]
    }

    fn clip(
        loops: &[Vec<Point>],
        lines: &[HatchPatternLineDef],
        clip_ocs: Aabb,
    ) -> Vec<(Point, Point)> {
        let mut out = Vec::new();
        clip_hatch_pattern(loops, lines, clip_ocs, &mut out);
        out
    }

    fn total_len(segs: &[(Point, Point)]) -> f64 {
        segs.iter().map(|(a, b)| a.dist(*b)).sum()
    }

    /// Horizontal segments as sorted `(y, x0, x1)`.
    fn spans(segs: &[(Point, Point)]) -> Vec<(f64, f64, f64)> {
        let mut v: Vec<_> = segs
            .iter()
            .map(|(a, b)| {
                assert!((a.y - b.y).abs() < TOL);
                (a.y, a.x.min(b.x), a.x.max(b.x))
            })
            .collect();
        v.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.total_cmp(&b.1)));
        v
    }

    fn assert_spans(got: &[(f64, f64, f64)], want: &[(f64, f64, f64)]) {
        assert_eq!(got.len(), want.len(), "got {got:?}\nwant {want:?}");
        for (g, w) in got.iter().zip(want) {
            assert!(
                (g.0 - w.0).abs() < TOL && (g.1 - w.1).abs() < TOL && (g.2 - w.2).abs() < TOL,
                "got {got:?}\nwant {want:?}"
            );
        }
    }

    #[test]
    fn ansi31_rotated_45_degrees() {
        // ANSI31 at scale 1: 45 deg lines 3.175 apart, offset stored rotated.
        let s = 3.175;
        let off = (-s * FRAC_PI_4.sin(), s * FRAC_PI_4.cos());
        let segs = clip(
            &[rect(0.0, 0.0, 10.0, 10.0)],
            &[def(FRAC_PI_4, (0.0, 0.0), off, &[])],
            EVERYWHERE,
        );

        // Rows cross the square where |k * s| is below the half diagonal.
        let half_diag = 50f64.sqrt();
        let rows = 2 * (half_diag / s).floor() as usize + 1;
        assert_eq!(segs.len(), rows);
        let mut want_len = 0.0;
        for k in -((rows / 2) as i64)..=(rows / 2) as i64 {
            want_len += 2.0 * (half_diag - (k as f64 * s).abs());
        }
        assert!((total_len(&segs) - want_len).abs() < 1e-6);
        for (a, b) in &segs {
            assert!(
                ((b.y - a.y) - (b.x - a.x)).abs() < TOL,
                "not 45 deg: {a:?} {b:?}"
            );
            for p in [a, b] {
                assert!((-TOL..=10.0 + TOL).contains(&p.x) && (-TOL..=10.0 + TOL).contains(&p.y));
            }
        }
    }

    #[test]
    fn cross_keeps_the_vertical_family() {
        // The 90 deg family steps along -x: offset.y is 0, the spacing is offset . v = 5.
        let loops = [rect(0.0, 0.0, 20.0, 10.0)];
        let horizontal = def(0.0, (0.0, 2.5), (0.0, 5.0), &[]);
        let vertical = def(FRAC_PI_2, (2.5, 0.0), (-5.0, 0.0), &[]);

        let h = clip(&loops, std::slice::from_ref(&horizontal), EVERYWHERE);
        assert_spans(&spans(&h), &[(2.5, 0.0, 20.0), (7.5, 0.0, 20.0)]);

        let v = clip(&loops, std::slice::from_ref(&vertical), EVERYWHERE);
        let mut xs: Vec<f64> = v
            .iter()
            .map(|(a, b)| {
                assert!((a.x - b.x).abs() < TOL);
                assert!((a.y.min(b.y)).abs() < TOL && (a.y.max(b.y) - 10.0).abs() < TOL);
                a.x
            })
            .collect();
        xs.sort_by(f64::total_cmp);
        assert_eq!(xs.len(), 4);
        for (x, want) in xs.iter().zip([2.5, 7.5, 12.5, 17.5]) {
            assert!((x - want).abs() < TOL);
        }

        assert_eq!(clip(&loops, &[horizontal, vertical], EVERYWHERE).len(), 6);
    }

    #[test]
    fn brick_dashes_keep_phase_across_a_hole() {
        // Dash 6, gap 2, every other row shifted by 4 (offset . u), with a hole over x 9..15.
        let loops = [rect(0.0, 0.0, 24.0, 4.0), rect(9.0, 0.5, 15.0, 3.5)];
        let segs = clip(
            &loops,
            &[def(0.0, (0.0, 1.0), (4.0, 2.0), &[6.0, -2.0])],
            EVERYWHERE,
        );
        assert_spans(
            &spans(&segs),
            &[
                // y = 1: dashes start at 0, 8, 16.
                (1.0, 0.0, 6.0),
                (1.0, 8.0, 9.0),
                (1.0, 16.0, 22.0),
                // y = 3: dashes start at -4, 4, 12, 20.
                (3.0, 0.0, 2.0),
                (3.0, 4.0, 9.0),
                (3.0, 15.0, 18.0),
                (3.0, 20.0, 24.0),
            ],
        );
    }

    #[test]
    fn shared_vertices_on_a_row_count_once() {
        // The row y = 5 runs through two vertices of the diamond and along the hole's top edge.
        let diamond = vec![
            Point::new(5.0, 0.0),
            Point::new(10.0, 5.0),
            Point::new(5.0, 10.0),
            Point::new(0.0, 5.0),
        ];
        let segs = clip(
            &[diamond, rect(4.0, 3.0, 6.0, 5.0)],
            &[def(0.0, (0.0, 0.0), (0.0, 5.0), &[])],
            EVERYWHERE,
        );
        assert_spans(&spans(&segs), &[(5.0, 0.0, 10.0)]);
    }

    #[test]
    fn zero_offset_is_a_single_line() {
        let loops = [rect(0.0, 0.0, 10.0, 10.0)];
        let segs = clip(&loops, &[def(0.0, (3.0, 4.0), (0.0, 0.0), &[])], EVERYWHERE);
        assert_spans(&spans(&segs), &[(4.0, 0.0, 10.0)]);
        // An offset along the line has no spacing either.
        let segs = clip(&loops, &[def(0.0, (3.0, 4.0), (7.0, 0.0), &[])], EVERYWHERE);
        assert_spans(&spans(&segs), &[(4.0, 0.0, 10.0)]);
    }

    #[test]
    fn dots_are_emitted_and_the_row_ends() {
        let loops = [rect(0.0, 0.0, 10.0, 2.0)];
        // Dot, then a gap of 2.5: dots at 1, 3.5, 6, 8.5.
        let segs = clip(
            &loops,
            &[def(0.0, (1.0, 1.0), (0.0, 0.0), &[0.0, -2.5])],
            EVERYWHERE,
        );
        assert_spans(
            &spans(&segs),
            &[
                (1.0, 1.0, 1.0),
                (1.0, 3.5, 3.5),
                (1.0, 6.0, 6.0),
                (1.0, 8.5, 8.5),
            ],
        );
        // Dash, gap, dot, gap.
        let segs = clip(
            &loops,
            &[def(0.0, (0.0, 1.0), (0.0, 0.0), &[2.0, -1.0, 0.0, -1.0])],
            EVERYWHERE,
        );
        assert_spans(
            &spans(&segs),
            &[
                (1.0, 0.0, 2.0),
                (1.0, 3.0, 3.0),
                (1.0, 4.0, 6.0),
                (1.0, 7.0, 7.0),
                (1.0, 8.0, 10.0),
            ],
        );
    }

    #[test]
    fn zero_period_is_one_solid_line() {
        let loops = [rect(0.0, 0.0, 10.0, 2.0)];
        for dashes in [&[0.0][..], &[0.0, 0.0], &[0.0, -0.0]] {
            let segs = clip(
                &loops,
                &[def(0.0, (0.0, 1.0), (0.0, 0.0), dashes)],
                EVERYWHERE,
            );
            assert_spans(&spans(&segs), &[(1.0, 0.0, 10.0)]);
        }
    }

    #[test]
    fn sub_box_matches_the_full_result_cut_to_it() {
        let loops = [rect(0.0, 0.0, 100.0, 40.0), rect(30.0, 10.0, 50.0, 30.0)];
        let lines = [def(0.0, (0.3, 0.7), (1.7, 3.0), &[5.0, -2.0, 0.0, -2.0])];
        let sub = Aabb::new(21.3, 8.2, 77.7, 33.1);

        let full = clip(&loops, &lines, EVERYWHERE);
        let cut: Vec<(f64, f64, f64)> = spans(&full)
            .into_iter()
            .filter(|&(y, x0, x1)| {
                (sub.min_y..=sub.max_y).contains(&y) && x1 >= sub.min_x && x0 <= sub.max_x
            })
            .map(|(y, x0, x1)| (y, x0.max(sub.min_x), x1.min(sub.max_x)))
            .collect();
        let got = spans(&clip(&loops, &lines, sub));
        assert!(got.len() > 20 && got.len() < full.len());
        assert_spans(&got, &cut);

        // Rotated lines stay inside the sub-box and on the rows of the full result.
        let lines = [def(FRAC_PI_4, (0.0, 0.0), (-2.0, 2.0), &[3.0, -1.0])];
        let (full, got) = (clip(&loops, &lines, EVERYWHERE), clip(&loops, &lines, sub));
        assert!(!got.is_empty());
        for (a, b) in &got {
            for p in [a, b] {
                assert!((sub.min_x - TOL..=sub.max_x + TOL).contains(&p.x));
                assert!((sub.min_y - TOL..=sub.max_y + TOL).contains(&p.y));
            }
            // Each piece lies within one dash of the full result.
            assert!(full.iter().any(|(fa, fb)| {
                let len = fa.dist(*fb);
                fa.dist(*a) + a.dist(*fb) < len + 1e-7 && fa.dist(*b) + b.dist(*fb) < len + 1e-7
            }));
        }
    }

    #[test]
    fn nothing_without_loops_lines_or_overlap() {
        let loops = [rect(0.0, 0.0, 10.0, 10.0)];
        let lines = [def(0.0, (0.0, 0.0), (0.0, 1.0), &[])];
        assert!(clip(&[], &lines, EVERYWHERE).is_empty());
        assert!(clip(&loops, &[], EVERYWHERE).is_empty());
        assert!(clip(&loops, &lines, Aabb::new(20.0, 20.0, 30.0, 30.0)).is_empty());
    }
}

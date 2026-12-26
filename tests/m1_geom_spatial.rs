//! M1 regressions: bulge/reflection/hatch geometry math and hierarchical block traversal.

use std::f64::consts::{FRAC_PI_2, FRAC_PI_4, PI, TAU};
use std::path::PathBuf;

use cad::geom::*;
use cad::model::*;
use cad::spatial::*;

const ID: Affine2d = Affine2d::IDENTITY;

fn pt(x: f64, y: f64) -> Point {
    Point::new(x, y)
}

#[track_caller]
fn assert_near(actual: f64, expected: f64, tol: f64) {
    assert!(
        (actual - expected).abs() <= tol,
        "actual {actual}, expected {expected}"
    );
}

#[track_caller]
fn assert_box(actual: Aabb, expected: Aabb, tol: f64) {
    assert_near(actual.min_x, expected.min_x, tol);
    assert_near(actual.min_y, expected.min_y, tol);
    assert_near(actual.max_x, expected.max_x, tol);
    assert_near(actual.max_y, expected.max_y, tol);
}

fn scale(sx: f64, sy: f64) -> Affine2d {
    Affine2d::from_insert(Point::ZERO, Point::ZERO, sx, sy, 0.0)
}

fn entity(handle: u64, layer: &str, kind: EntityKind) -> CadEntity {
    CadEntity {
        handle,
        style: RawStyle {
            layer: layer.into(),
            ..RawStyle::default()
        },
        visible: true,
        kind,
    }
}

fn line(handle: u64, layer: &str, a: Point, b: Point) -> CadEntity {
    entity(handle, layer, EntityKind::Line { a, b })
}

fn insert(block_idx: u32, origin: Point) -> EntityKind {
    EntityKind::Insert {
        block_idx,
        origin,
        sx: 1.0,
        sy: 1.0,
        rotation: 0.0,
        ocs: ID,
        cols: 1,
        rows: 1,
        col_spacing: 0.0,
        row_spacing: 0.0,
    }
}

fn drawing(blocks: Vec<(&str, Point, Vec<CadEntity>)>, entities: Vec<CadEntity>) -> Drawing {
    let mut d = Drawing::empty(PathBuf::new(), Unit::Millimeters, false);
    for (name, base_point, entities) in blocks {
        d.block_index.insert(name.into(), d.blocks.len() as u32);
        d.blocks.push(BlockDef {
            name: name.into(),
            base_point,
            entities,
            ..BlockDef::default()
        });
    }
    d.entities = entities;
    index_drawing(&mut d);
    d
}

fn layer(d: &mut Drawing, name: &str, color: Rgba, on: bool) {
    let def = LayerDef {
        name: name.into(),
        color,
        aci: None,
        lineweight_mm: 0.5,
        linetype: ResolvedLineType::Center,
        on,
        frozen: false,
        linetype_name: None,
        linetype_id: None,
        plot_style: None,
    };
    d.layers.insert(name.into(), def);
}

fn all_leaves(d: &Drawing) -> Vec<VisitedLeaf<'_>> {
    let mut out = Vec::new();
    walk_all_leaves(d, &mut |leaf| out.push(leaf));
    out
}

fn viewport(d: &Drawing, view: Aabb, min_extent: f64) -> Vec<VisitedLeaf<'_>> {
    let mut out = Vec::new();
    walk_viewport(d, view, min_extent, &mut |leaf| out.push(leaf));
    out
}

fn keys(leaves: &[VisitedLeaf]) -> Vec<LeafKey> {
    leaves.iter().map(|l| l.key.clone()).collect()
}

fn polyline_loop(pts: &[Point]) -> HatchLoop {
    HatchLoop {
        is_external: true,
        is_outermost: false,
        polyline: Some(pts.iter().map(|&p| (p, 0.0)).collect()),
        edges: Box::default(),
        closed: true,
    }
}

fn rect_loop(b: Aabb) -> HatchLoop {
    polyline_loop(&[
        pt(b.min_x, b.min_y),
        pt(b.max_x, b.min_y),
        pt(b.max_x, b.max_y),
        pt(b.min_x, b.max_y),
    ])
}

fn hatch(style: HatchStyle, loops: Vec<HatchLoop>) -> EntityKind {
    EntityKind::Hatch {
        style,
        loops: loops.into(),
        solid: true,
        pattern: "SOLID".into(),
        acadrust_area: None,
        pattern_lines: Box::default(),
        ocs: cad::spatial::Affine2d::IDENTITY,
    }
}

// --- 1. local-coordinate area ---------------------------------------------------------------

#[test]
fn unit_square_at_survey_coordinates_has_exact_area() {
    let o = 1e8;
    let square = [
        (pt(o, o), 0.0),
        (pt(o + 1.0, o), 0.0),
        (pt(o + 1.0, o + 1.0), 0.0),
        (pt(o, o + 1.0), 0.0),
    ];
    let (length, area) = polyline_length_and_area(&square, true);
    assert_near(area, 1.0, 1e-9);
    assert_near(length, 4.0, 1e-9);
    assert_eq!(polyline_length_and_area(&square, false).1, 0.0);
    let loops = [rect_loop(Aabb::new(o, o, o + 1.0, o + 1.0))];
    assert_near(hatch_area(HatchStyle::Normal, &loops, ID), 1.0, 1e-9);
}

#[test]
fn tiny_bulges_do_not_disturb_area_or_distance() {
    for bulge in [1e-12, 1e-8, 1e-5] {
        let d = 1e5;
        let verts = [
            (pt(0.0, 0.0), bulge),
            (pt(d, 0.0), 0.0),
            (pt(d, d), 0.0),
            (pt(0.0, d), 0.0),
        ];
        // Circular segment area is d^2 * bulge / 3 to first order.
        let area = polyline_length_and_area(&verts, true).1;
        assert_near(
            area,
            d * d * (1.0 + bulge / 3.0),
            20.0 * d * d * bulge * bulge + 0.02,
        );
        let kind = EntityKind::Polyline {
            verts: verts[..2].into(),
            closed: false,
            plinegen: false,
            constant_width: 0.0,
            widths: Box::default(),
        };
        let q = pt(d / 2.0, 10.0);
        let dist = point_to_entity_distance(q, &kind, ID);
        assert_near(dist, 10.0 + bulge * d / 2.0, 1e-4);
    }
}

// --- bounding boxes ---------------------------------------------------------------------------

#[test]
fn bounding_boxes_include_curve_extrema() {
    // CCW semicircle from (0,0) to (2,0) bulges downwards; the clockwise one upwards.
    for (bulge, expected) in [
        (1.0, Aabb::new(0.0, -1.0, 2.0, 0.0)),
        (-1.0, Aabb::new(0.0, 0.0, 2.0, 1.0)),
    ] {
        let kind = EntityKind::Polyline {
            verts: [(pt(0.0, 0.0), bulge), (pt(2.0, 0.0), 0.0)].into(),
            closed: false,
            plinegen: false,
            constant_width: 0.0,
            widths: Box::default(),
        };
        let b = entity_local_bbox(&entity(1, "0", kind)).unwrap();
        assert_box(b, expected, 1e-12);
    }
    let arc = EntityKind::Arc {
        center: pt(10.0, 0.0),
        radius: 2.0,
        start_rad: 1.5 * PI + FRAC_PI_4,
        end_rad: 2.0 * PI + 0.75 * PI,
    };
    let h = 2.0 * FRAC_PI_4.sin();
    assert_box(
        entity_bbox(&arc, ID).unwrap(),
        Aabb::new(10.0 - h, -h, 12.0, 2.0),
        1e-12,
    );
    let ellipse = EntityKind::Ellipse {
        center: pt(1.0, 1.0),
        major_axis: pt(3.0, 3.0),
        ratio: 0.5,
        start_param: 0.0,
        end_param: TAU,
    };
    let r = (9.0_f64 + 2.25).sqrt();
    assert_box(
        entity_bbox(&ellipse, ID).unwrap(),
        Aabb::new(1.0 - r, 1.0 - r, 1.0 + r, 1.0 + r),
        1e-12,
    );
    let empty = EntityKind::Polyline {
        verts: Box::default(),
        closed: true,
        plinegen: false,
        constant_width: 0.0,
        widths: Box::default(),
    };
    assert_eq!(entity_bbox(&empty, ID), None);
    assert_eq!(entity_bbox(&insert(0, Point::ZERO), ID), None);
}

#[test]
fn text_box_follows_alignment_rotation_and_line_count() {
    let text = |rotation, align, content: &str| EntityKind::Text {
        pos: pt(10.0, 20.0),
        height: 2.0,
        rotation,
        align,
        content: content.into(),
        is_mtext: true,
        text_style: None,
    };
    let top_left = TextAlign {
        h_align: 0,
        v_align: 3,
    };
    let one = entity_bbox(&text(0.0, top_left, "ABCD"), ID).unwrap();
    assert_box(one, Aabb::new(10.0, 17.3, 18.0, 20.0), 1e-9);
    let two = entity_bbox(&text(0.0, top_left, "ABCD\nEF"), ID).unwrap();
    assert!(two.height() > one.height() + 2.0);
    let turned = text(FRAC_PI_2, top_left, "ABCD");
    assert_box(
        entity_bbox(&turned, ID).unwrap(),
        Aabb::new(10.0, 20.0, 12.7, 28.0),
        1e-9,
    );
    assert_eq!(point_to_entity_distance(pt(11.0, 24.0), &turned, ID), 0.0);
    assert_near(
        point_to_entity_distance(pt(8.0, 24.0), &turned, ID),
        2.0,
        1e-9,
    );
}

// --- 2. reversal ------------------------------------------------------------------------------

#[test]
fn reversing_mixed_bulges_preserves_the_curve() {
    let verts = [
        (pt(0.0, 0.0), 0.5),
        (pt(4.0, 0.0), -0.3),
        (pt(5.0, 3.0), 0.0),
        (pt(2.0, 6.0), 1.2),
        (pt(-1.0, 3.0), -0.4),
    ];
    for closed in [false, true] {
        let mut verts = verts;
        if !closed {
            verts[4].1 = 0.0;
        }
        let reversed = reverse_polyline(&verts, closed);
        let (l0, a0) = polyline_length_and_area(&verts, closed);
        let (l1, a1) = polyline_length_and_area(&reversed, closed);
        assert_near(l1, l0, 1e-12);
        assert_near(a1, a0, 1e-12);
        assert_eq!(reverse_polyline(&reversed, closed), verts);
        // Every point of the reversed curve lies on the original one.
        let original = EntityKind::Polyline {
            verts: verts.into(),
            closed,
            plinegen: false,
            constant_width: 0.0,
            widths: Box::default(),
        };
        let segments = if closed { 5 } else { 4 };
        for i in 0..segments {
            let ((a, bulge), b) = (reversed[i], reversed[(i + 1) % 5].0);
            for p in flatten_bulge_arc(a, b, bulge, ID, 1e-3) {
                assert_near(point_to_entity_distance(p, &original, ID), 0.0, 1e-9);
            }
        }
    }
}

// --- 3. reflection and non-uniform scale --------------------------------------------------------

#[test]
fn reflection_flips_bulges_and_keeps_arcs_ccw() {
    let mirror = scale(-2.0, 2.0);
    let verts = [
        (pt(0.0, 0.0), 0.5),
        (pt(4.0, 0.0), -0.25),
        (pt(4.0, 4.0), 0.0),
    ];
    let mapped = transform_polyline_segments(&verts, true, mirror, 1e-3);
    assert_eq!(
        mapped,
        [
            (pt(0.0, 0.0), -0.5),
            (pt(-8.0, 0.0), 0.25),
            (pt(-8.0, 8.0), 0.0)
        ]
    );
    let (l0, a0) = polyline_length_and_area(&verts, true);
    let (l1, a1) = polyline_length_and_area(&mapped, true);
    assert_near(l1, 2.0 * l0, 1e-12);
    assert_near(a1, 4.0 * a0, 1e-12);

    // 30..80 degrees mirrored in the y axis becomes 100..150 degrees.
    let (start, end) = (30f64.to_radians(), 80f64.to_radians());
    let (c, r, s, e) = transform_arc(pt(1.0, 1.0), 3.0, start, end, mirror).unwrap();
    assert_eq!(c, pt(-2.0, 2.0));
    assert_near(r, 6.0, 1e-12);
    assert_near(s, 100f64.to_radians(), 1e-12);
    assert_near(e, 150f64.to_radians(), 1e-12);
    assert_eq!(transform_arc(c, r, s, e, scale(2.0, 3.0)), None);
}

#[test]
fn non_uniform_scale_turns_circles_into_ellipses() {
    let xform = scale(2.0, 3.0);
    let circle = EntityKind::Circle {
        center: pt(5.0, 7.0),
        radius: 1.5,
    };
    let area = PI * 1.5 * 1.5;
    assert_near(entity_closed_area(&circle, ID), area, 1e-12);
    assert_near(entity_closed_area(&circle, xform), 6.0 * area, 1e-9);
    // Complete elliptic integral via the arithmetic-geometric mean: a = 4.5, b = 3.
    let perimeter = ellipse_perimeter(4.5, 3.0);
    assert_near(entity_length(&circle, xform), perimeter, 1e-9);
    assert_near(
        ellipse_arc_length(pt(0.0, 4.5), 3.0 / 4.5, 0.0, TAU),
        perimeter,
        1e-9,
    );
    // A flat ellipse degenerates to twice its axis, without endless subdivision.
    assert_near(entity_length(&circle, scale(1.0, 0.0)), 6.0, 1e-9);
    assert_near(arc_length(2.0, 0.0, PI), TAU, 1e-12);
    assert_box(
        entity_bbox(&circle, xform).unwrap(),
        Aabb::new(7.0, 16.5, 13.0, 25.5),
        1e-12,
    );

    let half_disc = [(pt(0.0, 0.0), 1.0), (pt(2.0, 0.0), 0.0)];
    let flat = transform_polyline_segments(&half_disc, true, xform, 1e-5);
    assert!(flat.iter().all(|&(_, bulge)| bulge == 0.0));
    let (length, area) = polyline_length_and_area(&flat, true);
    assert_near(area, 6.0 * PI / 2.0, 1e-3);
    assert_near(length, 4.0 + ellipse_perimeter(3.0, 2.0) / 2.0, 1e-3);
}

fn ellipse_perimeter(a: f64, b: f64) -> f64 {
    let (mut x, mut y) = (a, b);
    let (mut sum, mut pow) = ((a * a - b * b) / 2.0, 1.0);
    for _ in 0..20 {
        let (x1, y1) = ((x + y) / 2.0, (x * y).sqrt());
        let c = (x - y) / 2.0;
        sum += pow * c * c;
        pow *= 2.0;
        (x, y) = (x1, y1);
    }
    TAU * (a * a - sum) / x
}

#[test]
fn distances_and_boxes_match_dense_sampling_under_any_transform() {
    let shapes = [
        EntityKind::Arc {
            center: pt(1.0, 2.0),
            radius: 3.0,
            start_rad: 5.0,
            end_rad: 8.5,
        },
        EntityKind::Ellipse {
            center: pt(-1.0, 0.5),
            major_axis: pt(4.0, 1.0),
            ratio: 0.2,
            start_param: 5.5,
            end_param: 2.0,
        },
        EntityKind::Polyline {
            verts: [
                (pt(0.0, 0.0), 0.7),
                (pt(3.0, 1.0), -2.0),
                (pt(1.0, 4.0), 0.0),
            ]
            .into(),
            closed: false,
            plinegen: false,
            constant_width: 0.0,
            widths: Box::default(),
        },
    ];
    let xforms = [
        ID,
        scale(-2.0, 2.0),
        Affine2d::from_insert(pt(3.0, -4.0), pt(1.0, 1.0), 2.0, -0.5, 0.6).then(scale(1.0, 3.0)),
    ];
    for shape in &shapes {
        for xform in xforms {
            let samples = match shape {
                EntityKind::Polyline { verts, .. } => (0..2)
                    .flat_map(|i| {
                        flatten_bulge_arc(verts[i].0, verts[i + 1].0, verts[i].1, xform, 1e-7)
                    })
                    .collect(),
                EntityKind::Arc {
                    center,
                    radius,
                    start_rad,
                    end_rad,
                } => flatten_arc(*center, *radius, *start_rad, *end_rad, xform, 1e-7),
                EntityKind::Ellipse {
                    center,
                    major_axis,
                    ratio,
                    start_param,
                    end_param,
                } => {
                    let range = (*start_param, *end_param);
                    flatten_ellipse(*center, *major_axis, *ratio, range, xform, 1e-7)
                }
                _ => unreachable!(),
            };
            let sampled_box = Aabb::from_points(samples.iter().copied()).unwrap();
            assert_box(entity_bbox(shape, xform).unwrap(), sampled_box, 2e-7);
            let sampled_length: f64 = samples.windows(2).map(|w| w[0].dist(w[1])).sum();
            assert_near(entity_length(shape, xform), sampled_length, 1e-5);
            for i in 0..60 {
                let q = pt(f64::from(i % 10) * 2.3 - 9.0, f64::from(i / 10) * 3.1 - 8.0);
                let expected = samples
                    .iter()
                    .map(|p| p.dist(q))
                    .fold(f64::INFINITY, f64::min);
                assert_near(point_to_entity_distance(q, shape, xform), expected, 2e-3);
            }
        }
    }
}

// --- 4. hatch styles --------------------------------------------------------------------------

/// Boundary of hatch `277` in `fixtures/open/ezdxf-mit/hatches_1.dxf`.
fn hatch_277() -> Vec<HatchLoop> {
    [
        [
            (58.33809692989601, 33.6311482708309),
            (46.47850232088688, 33.6311482708309),
            (46.47850232088688, 24.55745401864423),
            (58.33809692989601, 24.55745401864423),
        ],
        [
            (48.93221163052121, 31.66926847088318),
            (56.29333924233228, 31.66926847088318),
            (56.29333924233228, 26.437588866356),
            (48.93221163052121, 26.437588866356),
        ],
        [
            (50.96979743926704, 30.0512185637455),
            (54.23287514755617, 30.0512185637455),
            (54.23287514755617, 27.87703870764637),
            (50.96979743926704, 27.87703870764637),
        ],
    ]
    .iter()
    .map(|v| polyline_loop(&v.map(|(x, y)| pt(x, y))))
    .collect()
}

#[test]
fn hatch_styles_select_loops_by_nesting_depth() {
    let mut loops = hatch_277();
    for (style, area, selected) in [
        (HatchStyle::Outer, 69.099274, vec![0, 1]),
        (HatchStyle::Normal, 76.193792, vec![0, 1, 2]),
        (HatchStyle::Ignore, 107.610335, vec![0]),
    ] {
        assert_near(hatch_area(style, &loops, ID), area, 1e-4);
        assert_near(
            hatch_area(style, &loops, scale(-2.0, 3.0)),
            6.0 * area,
            1e-3,
        );
        assert_eq!(select_hatch_loops(style, &loops), selected);
    }
    // Nesting comes from geometry, not from loop order.
    loops.reverse();
    assert_near(hatch_area(HatchStyle::Outer, &loops, ID), 69.099274, 1e-4);
    assert_eq!(select_hatch_loops(HatchStyle::Ignore, &loops), [2]);

    let (ring, hole, island) = (pt(47.5, 29.0), pt(50.0, 29.0), pt(52.0, 29.0));
    let dist = |q, style| point_to_entity_distance(q, &hatch(style, hatch_277()), ID);
    assert_eq!(dist(ring, HatchStyle::Outer), 0.0);
    assert_near(dist(hole, HatchStyle::Normal), 0.96979743926704, 1e-9);
    assert_eq!(dist(island, HatchStyle::Normal), 0.0);
    assert!(dist(island, HatchStyle::Outer) > 2.0);
    assert_eq!(dist(hole, HatchStyle::Ignore), 0.0);
}

#[test]
fn curved_hatch_edges_close_regardless_of_edge_direction() {
    let arc = |start_rad, end_rad, ccw| HatchEdge::Arc {
        center: pt(3.0, 0.0),
        radius: 2.0,
        start_rad,
        end_rad,
        ccw,
    };
    let edge_loop = |edges: Vec<HatchEdge>| HatchLoop {
        is_external: true,
        is_outermost: true,
        polyline: None,
        edges: edges.into(),
        closed: true,
    };
    let split_circles = [
        vec![arc(0.0, PI, true), arc(PI, TAU, true)],
        vec![arc(PI, 0.0, false), arc(TAU, PI, false)],
        vec![arc(0.0, PI, true), arc(TAU, PI, false)],
        vec![arc(0.0, TAU, true)],
    ];
    for edges in split_circles {
        let loops = vec![edge_loop(edges)];
        assert_near(hatch_area(HatchStyle::Normal, &loops, ID), 4.0 * PI, 1e-9);
        let polygon = flatten_hatch_loop(&loops[0], ID, 1e-4);
        let verts: Vec<_> = polygon.iter().map(|&p| (p, 0.0)).collect();
        assert_near(polyline_length_and_area(&verts, true).1, 4.0 * PI, 2e-3);
        let kind = hatch(HatchStyle::Normal, loops);
        assert_box(
            entity_bbox(&kind, ID).unwrap(),
            Aabb::new(1.0, -2.0, 5.0, 2.0),
            1e-12,
        );
        // The centre lies exactly on the seam between the two halves.
        assert_eq!(point_to_entity_distance(pt(3.0, 0.0), &kind, ID), 0.0);
        assert_near(point_to_entity_distance(pt(7.0, 0.0), &kind, ID), 2.0, 1e-9);
    }
    let square = flatten_hatch_loop(
        &rect_loop(Aabb::new(0.0, 0.0, 1.0, 1.0)),
        scale(2.0, 3.0),
        0.1,
    );
    assert_eq!(
        square,
        [pt(0.0, 0.0), pt(2.0, 0.0), pt(2.0, 3.0), pt(0.0, 3.0)]
    );
}

// --- 5. MINSERT ---------------------------------------------------------------------------------

#[test]
fn rotated_minsert_cells_are_exact_and_never_missed() {
    let base = pt(1.0, 2.0);
    let (a, b) = (pt(1.0, 2.0), pt(3.0, 3.0));
    let origin = pt(100.0, 50.0);
    let (sx, sy) = (2.0, 3.0);
    let mirrored_ocs = scale(-1.0, 1.0);
    for (rotation, dc, dr, ocs) in [
        (FRAC_PI_4, 10.0, 8.0, ID),
        (FRAC_PI_4, -10.0, 8.0, ID),
        (-1.1, 5.0, -8.0, mirrored_ocs),
        (FRAC_PI_4, 0.0, 8.0, ID),
        (0.3, 0.0, 0.0, ID),
    ] {
        let array = EntityKind::Insert {
            block_idx: 0,
            origin,
            sx,
            sy,
            rotation,
            ocs,
            cols: 3,
            rows: 2,
            col_spacing: dc,
            row_spacing: dr,
        };
        let d = drawing(
            vec![("B", base, vec![line(7, "0", a, b)])],
            vec![entity(1, "0", array)],
        );
        let leaves = all_leaves(&d);
        assert_eq!(leaves.len(), 6);
        let (sin, cos) = rotation.sin_cos();
        for leaf in &leaves {
            let [(1, col, row)] = leaf.key.instance_path[..] else {
                panic!("unexpected path {:?}", leaf.key);
            };
            for p in [a, b] {
                let x = f64::from(col) * dc + sx * (p.x - base.x);
                let y = f64::from(row) * dr + sy * (p.y - base.y);
                let placed = pt(origin.x + cos * x - sin * y, origin.y + sin * x + cos * y);
                assert!(leaf.xform.apply(p).dist(ocs.apply(placed)) < 1e-12);
            }
        }
        let world = d.world_bbox.unwrap();
        let mut visible = 0;
        for ix in 0..40 {
            for iy in 0..40 {
                let x = world.min_x + world.width() * f64::from(ix) / 40.0;
                let y = world.min_y + world.height() * f64::from(iy) / 40.0;
                let view = Aabb::new(x, y, x + 0.7, y + 0.7);
                let found = viewport(&d, view, 0.0);
                assert!(found.iter().all(|l| l.world_bbox.intersects(view)));
                let found = keys(&found);
                for leaf in &leaves {
                    let passes_through_view = (0..=200).any(|i| {
                        let s = f64::from(i) / 200.0;
                        let p = pt(a.x + s * (b.x - a.x), a.y + s * (b.y - a.y));
                        Aabb::from_point(leaf.xform.apply(p)).intersects(view)
                    });
                    assert!(!passes_through_view || found.contains(&leaf.key));
                }
                visible += found.len();
            }
        }
        assert!(visible > 0);
    }
}

#[test]
fn lod_does_not_cull_rotated_blocks_that_are_still_large_enough() {
    // A 45-degree line inside a block rotated by -45 degrees is sqrt(2) times longer in world x.
    let mut kind = insert(0, Point::ZERO);
    if let EntityKind::Insert { rotation, .. } = &mut kind {
        *rotation = -FRAC_PI_4;
    }
    let diagonal = line(2, "0", Point::ZERO, pt(1.0, 1.0));
    let d = drawing(
        vec![("B", Point::ZERO, vec![diagonal])],
        vec![entity(1, "0", kind)],
    );
    let view = Aabb::new(-10.0, -10.0, 10.0, 10.0);
    assert_eq!(viewport(&d, view, 1.4).len(), 1);
    assert_eq!(viewport(&d, view, 1.5).len(), 0);
    let world = viewport(&d, view, 0.0)[0].world_bbox;
    assert_box(world, Aabb::new(0.0, 0.0, 2f64.sqrt(), 0.0), 1e-12);
}

// --- 6. cycles ----------------------------------------------------------------------------------

#[test]
fn block_cycles_are_skipped_without_losing_siblings() {
    let blocks = || {
        vec![
            (
                "A",
                Point::ZERO,
                vec![
                    line(10, "0", pt(0.0, 0.0), pt(1.0, 0.0)),
                    entity(11, "0", insert(1, pt(10.0, 0.0))),
                    line(12, "0", pt(0.0, 5.0), pt(1.0, 5.0)),
                ],
            ),
            (
                "B",
                Point::ZERO,
                vec![
                    entity(20, "0", insert(0, pt(100.0, 0.0))),
                    line(21, "0", pt(0.0, 0.0), pt(1.0, 0.0)),
                ],
            ),
        ]
    };
    let handles =
        |d: &Drawing| -> Vec<u64> { all_leaves(d).iter().map(|l| l.key.handle).collect() };

    let via_a = drawing(blocks(), vec![entity(1, "0", insert(0, Point::ZERO))]);
    assert_eq!(handles(&via_a), [10, 21, 12]);
    assert_eq!(via_a.skipped_cycles, ["A", "B"]);
    assert_eq!(via_a.world_bbox, Some(Aabb::new(0.0, 0.0, 11.0, 5.0)));

    // Entering the same cycle at B still reaches A's lines, and culling agrees.
    let via_b = drawing(blocks(), vec![entity(1, "0", insert(1, Point::ZERO))]);
    assert_eq!(handles(&via_b), [10, 12, 21]);
    assert_eq!(via_b.world_bbox, Some(Aabb::new(0.0, 0.0, 101.0, 5.0)));
    assert_eq!(
        viewport(&via_b, Aabb::new(100.2, 4.0, 100.5, 6.0), 0.0).len(),
        1
    );
}

#[test]
fn deep_non_cyclic_nesting_has_no_depth_limit() {
    let depth = 200;
    let names: Vec<String> = (0..depth).map(|i| format!("N{i}")).collect();
    let blocks = (0..depth)
        .map(|i| {
            let content = if i + 1 == depth {
                line(999, "0", Point::ZERO, pt(1.0, 0.0))
            } else {
                entity(i as u64, "0", insert(i as u32 + 1, pt(1.0, 0.0)))
            };
            (names[i].as_str(), Point::ZERO, vec![content])
        })
        .collect();
    let d = drawing(blocks, vec![entity(1000, "0", insert(0, Point::ZERO))]);
    assert!(d.skipped_cycles.is_empty());
    assert_eq!(d.world_bbox, Some(Aabb::new(199.0, 0.0, 200.0, 0.0)));
    assert_eq!(all_leaves(&d)[0].key.instance_path.len(), depth);
}

// --- 7. effective style -------------------------------------------------------------------------

#[test]
fn layer_zero_and_by_block_inherit_through_two_blocks() {
    let red = Rgba::rgb(255, 0, 0);
    let green = Rgba::rgb(0, 255, 0);
    let by_block = RawStyle {
        layer: "0".into(),
        color: ColorSpec::ByBlock,
        aci: None,
        lineweight: LineWeightSpec::ByBlock,
        linetype: LineTypeSpec::ByBlock,
        linetype_name: None,
        linetype_id: None,
        linetype_scale: 1.0,
        plot_style: PlotStyleBinding::ByBlock,
    };
    let seg = |handle, style: RawStyle| CadEntity {
        handle,
        style,
        visible: true,
        kind: EntityKind::Line {
            a: Point::ZERO,
            b: pt(1.0, 1.0),
        },
    };
    let own_layer = RawStyle {
        layer: "PIPE".into(),
        ..RawStyle::default()
    };
    let mut d = drawing(
        vec![
            (
                "INNER",
                Point::ZERO,
                vec![
                    seg(1, by_block.clone()),
                    seg(2, RawStyle::default()),
                    seg(3, own_layer),
                ],
            ),
            (
                "OUTER",
                Point::ZERO,
                vec![CadEntity {
                    handle: 4,
                    style: by_block.clone(),
                    visible: true,
                    kind: insert(0, Point::ZERO),
                }],
            ),
        ],
        vec![
            CadEntity {
                handle: 5,
                style: RawStyle {
                    layer: "WALL".into(),
                    color: ColorSpec::Fixed(red),
                    aci: Some(1),
                    lineweight: LineWeightSpec::Mm(0.7),
                    linetype: LineTypeSpec::Resolved(ResolvedLineType::Hidden),
                    linetype_name: None,
                    linetype_id: None,
                    linetype_scale: 1.0,
                    plot_style: PlotStyleBinding::Named("Heavy".into()),
                },
                visible: true,
                kind: insert(1, Point::ZERO),
            },
            seg(6, by_block),
        ],
    );
    layer(&mut d, "WALL", green, true);
    layer(&mut d, "PIPE", Rgba::BLACK, false);
    d.layers.get_mut("WALL").unwrap().aci = Some(3);
    d.layers.get_mut("WALL").unwrap().plot_style = Some("Thin".into());
    // The color index goes where the color goes: ByBlock from the INSERT, ByLayer from the layer.
    // So does the named plot style, which a top-level ByBlock and a layer without one leave out.
    let style =
        |layer: &str, (rgba, aci), lineweight_mm, linetype, (visible, plot): (_, Option<&str>)| {
            EffectiveStyle {
                layer: layer.into(),
                rgba,
                aci,
                lineweight_mm,
                linetype,
                visible,
                linetype_name: None,
                linetype_id: None,
                linetype_scale: 1.0,
                plot_style: plot.map(Into::into),
            }
        };
    let styles: Vec<_> = all_leaves(&d).into_iter().map(|l| l.style).collect();
    assert_eq!(
        styles,
        [
            style(
                "WALL",
                (red, Some(1)),
                0.7,
                ResolvedLineType::Hidden,
                (true, Some("Heavy"))
            ),
            style(
                "WALL",
                (green, Some(3)),
                0.5,
                ResolvedLineType::Center,
                (true, Some("Thin"))
            ),
            style(
                "PIPE",
                (Rgba::BLACK, None),
                0.5,
                ResolvedLineType::Center,
                (false, None)
            ),
            style(
                "0",
                (Rgba::WHITE, Some(7)),
                0.25,
                ResolvedLineType::Solid,
                (true, None)
            ),
        ]
    );
    d.layers.get_mut("WALL").unwrap().linetype_name = Some("DASH-CENTER".into());
    d.entities[0].style.linetype_name = Some("HIDDEN2".into());
    let leaves = all_leaves(&d);
    assert_eq!(leaves[0].style.linetype_name.as_deref(), Some("HIDDEN2"));
    assert_eq!(
        leaves[1].style.linetype_name.as_deref(),
        Some("DASH-CENTER")
    );
    // Hiding the outer INSERT's layer hides everything below it.
    d.layers.get_mut("WALL").unwrap().frozen = true;
    let visible: Vec<_> = all_leaves(&d).iter().map(|l| l.style.visible).collect();
    assert_eq!(visible, [false, false, false, true]);
}

// --- 8. picking ---------------------------------------------------------------------------------

#[test]
fn pick_respects_filter_visibility_and_tolerance() {
    let mut d = drawing(
        vec![(
            "B",
            Point::ZERO,
            vec![line(20, "0", pt(0.0, 0.0), pt(10.0, 0.0))],
        )],
        vec![
            line(1, "HIDDEN", pt(0.0, 0.1), pt(10.0, 0.1)),
            line(2, "WALL", pt(0.0, 0.5), pt(10.0, 0.5)),
            entity(3, "PIPE", insert(0, pt(0.0, 1.0))),
        ],
    );
    layer(&mut d, "HIDDEN", Rgba::WHITE, false);
    let q = pt(5.0, 0.0);
    let pick = |tol, filter: Option<&dyn Fn(&str) -> bool>| {
        pick_nearest(&d, q, tol, filter).map(|(leaf, dist)| (leaf.key.handle, dist))
    };
    assert_eq!(pick(2.0, None), Some((2, 0.5)));
    // The block line sits on layer 0 and is matched by its inherited layer.
    assert_eq!(pick(2.0, Some(&|l| l == "PIPE")), Some((20, 1.0)));
    assert_eq!(pick(2.0, Some(&|l| l == "HIDDEN")), None);
    assert_eq!(pick(0.4, None), None);
}

#[test]
fn wipeouts_and_raster_images_have_bounds_and_no_quantity() {
    let mask = EntityKind::Wipeout {
        boundary: [pt(0.0, 0.0), pt(4.0, 0.0), pt(4.0, 3.0)].into(),
    };
    let image = |clip: Option<&[Point]>| EntityKind::RasterImage {
        origin: pt(10.0, 0.0),
        u_vec: pt(0.5, 0.5),
        v_vec: pt(-0.25, 0.25),
        size_px: (8, 4),
        clip: clip.map(Into::into),
        image_id: 0,
    };
    // Twice as wide, moved by (100, 0).
    let xform = Affine2d::from_insert(pt(100.0, 0.0), Point::ZERO, 2.0, 1.0, 0.0);
    assert_eq!(entity_bbox(&mask, ID), Some(Aabb::new(0.0, 0.0, 4.0, 3.0)));
    assert_eq!(
        entity_bbox(&mask, xform),
        Some(Aabb::new(100.0, 0.0, 108.0, 3.0))
    );
    // The frame of a turned image: 8 px along (0.5, 0.5), 4 px along (-0.25, 0.25).
    let whole = image(None);
    assert_eq!(
        entity_bbox(&whole, ID),
        Some(Aabb::new(9.0, 0.0, 14.0, 5.0))
    );
    assert_eq!(
        entity_bbox(&whole, xform),
        Some(Aabb::new(118.0, 0.0, 128.0, 5.0))
    );
    // A clipped image reaches no further than its clip polygon.
    let clipped = image(Some(&[pt(10.0, 0.0), pt(12.0, 2.0), pt(11.0, 3.0)]));
    assert_eq!(
        entity_bbox(&clipped, ID),
        Some(Aabb::new(10.0, 0.0, 12.0, 3.0))
    );
    for kind in [&mask, &whole, &clipped] {
        assert_eq!(
            (entity_length(kind, ID), entity_closed_area(kind, ID)),
            (0.0, 0.0)
        );
    }

    let wall = line(1, "WALL", pt(0.0, 0.0), pt(10.0, 0.0));
    let d = drawing(
        Vec::new(),
        vec![wall, entity(2, "WALL", mask), entity(3, "IMG", whole)],
    );
    assert_eq!(d.world_bbox, Some(Aabb::new(0.0, 0.0, 14.0, 5.0)));
    let report = cad::takeoff::compute_takeoff(&d, cad::takeoff::TakeoffOptions::default());
    let rows: Vec<_> = (report.layers.iter())
        .map(|row| (row.layer.as_str(), row.entity_count, row.total_length))
        .collect();
    assert_eq!(rows, [("WALL", 1, 10.0)]);
}

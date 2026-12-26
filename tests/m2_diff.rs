//! M2 regressions: geometric diff matching, tolerances, layer deltas, and change clusters.

use std::f64::consts::{FRAC_PI_2, PI, TAU};
use std::path::{Path, PathBuf};

use cad::diff::*;
use cad::load::load_drawing;
use cad::model::*;
use cad::spatial::*;

fn pt(x: f64, y: f64) -> Point {
    Point::new(x, y)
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

fn line_kind(a: Point, b: Point) -> EntityKind {
    EntityKind::Line { a, b }
}

fn line(handle: u64, layer: &str, a: Point, b: Point) -> CadEntity {
    entity(handle, layer, line_kind(a, b))
}

fn poly(verts: &[(f64, f64, f64)], closed: bool) -> EntityKind {
    EntityKind::Polyline {
        verts: verts.iter().map(|&(x, y, b)| (pt(x, y), b)).collect(),
        closed,
        plinegen: false,
        constant_width: 0.0,
        widths: Box::default(),
    }
}

fn arc(center: Point, radius: f64, start_rad: f64, end_rad: f64) -> EntityKind {
    EntityKind::Arc {
        center,
        radius,
        start_rad,
        end_rad,
    }
}

fn text(content: &str, height: f64, rotation: f64) -> EntityKind {
    EntityKind::Text {
        pos: pt(100.0, 100.0),
        height,
        rotation,
        align: TextAlign::default(),
        content: content.into(),
        is_mtext: false,
        text_style: None,
    }
}

fn insert(block_idx: u32, origin: Point, sx: f64, sy: f64) -> EntityKind {
    EntityKind::Insert {
        block_idx,
        origin,
        sx,
        sy,
        rotation: 0.0,
        ocs: Affine2d::IDENTITY,
        cols: 1,
        rows: 1,
        col_spacing: 0.0,
        row_spacing: 0.0,
    }
}

fn drawing_with(unit: Unit, blocks: Vec<Vec<CadEntity>>, entities: Vec<CadEntity>) -> Drawing {
    let mut d = Drawing::empty(PathBuf::from("test.dxf"), unit, false);
    d.blocks = blocks
        .into_iter()
        .map(|entities| BlockDef {
            entities,
            ..BlockDef::default()
        })
        .collect();
    d.entities = entities;
    index_drawing(&mut d);
    d
}

fn drawing(entities: Vec<CadEntity>) -> Drawing {
    drawing_with(Unit::Millimeters, Vec::new(), entities)
}

fn diff(old: &Drawing, new: &Drawing) -> DiffReport {
    diff_drawings(old, new, DiffOptions::default())
}

/// `[unchanged, added, removed, modified, layer_changed]`
fn counts(r: &DiffReport) -> [usize; 5] {
    let s = &r.summary;
    [s.unchanged, s.added, s.removed, s.modified, s.layer_changed]
}

/// Diff of one entity against another under unrelated handles, so that only geometry can match.
fn is_unchanged(old: EntityKind, new: EntityKind) -> bool {
    let r = diff(
        &drawing(vec![entity(1, "A", old)]),
        &drawing(vec![entity(2, "A", new)]),
    );
    match counts(&r) {
        [1, 0, 0, 0, 0] => true,
        [0, 1, 1, 0, 0] => false,
        other => panic!("unexpected counts {other:?}"),
    }
}

fn load(path: &str) -> Drawing {
    load_drawing(Path::new(path), None).unwrap()
}

// ── Real drawings ───────────────────────────────────────────────────────────

#[test]
fn identical_drawings_have_no_changes() {
    for path in [
        "fixtures/open/contoso-cc0/Ground.dwg",
        "fixtures/local/sample-bridge-pier.dxf",
    ] {
        let d = load(path);
        let r = diff(&d, &d);
        let [unchanged, changes @ ..] = counts(&r);
        assert!(unchanged > 0, "{path}");
        assert_eq!(changes, [0; 4], "{path}");
        assert_eq!(r.items.len(), unchanged, "{path}");
        assert!(r.clusters.is_empty(), "{path}");
    }
}

#[test]
fn every_open_fixture_matches_itself() {
    for dir in ["fixtures/open/acadsharp-mit", "fixtures/open/ezdxf-mit"] {
        for file in std::fs::read_dir(dir).unwrap() {
            let path = file.unwrap().path();
            let d = load(path.to_str().unwrap());
            let r = diff(&d, &d);
            assert_eq!(counts(&r)[1..], [0; 4], "{}", path.display());
            assert!(r.text_changes.is_empty(), "{}", path.display());
        }
    }
}

#[test]
fn dwg_and_dxf_of_the_same_drawing() {
    let old = load("fixtures/open/acadsharp-mit/sample_AC1032.dwg");
    let new = load("fixtures/open/acadsharp-mit/sample_AC1032_ascii.dxf");
    assert_eq!(counts(&diff(&old, &new)), [253, 0, 0, 0, 0]);
}

// ── Matching ────────────────────────────────────────────────────────────────

#[test]
fn quantization_boundary_does_not_split_a_match() {
    let at = |handle, x| drawing(vec![line(handle, "A", pt(x, 0.0), pt(x, 500.0))]);
    let r = diff(&at(1, 0.45), &at(2, 0.55));
    assert_eq!(r.tol, 1.0);
    assert_eq!(counts(&r), [1, 0, 0, 0, 0]);
}

#[test]
fn moves_up_to_the_tolerance_are_unchanged() {
    let at = |x| line_kind(pt(x, 0.0), pt(x, 500.0));
    assert!(is_unchanged(at(0.0), at(1.0)));
    assert!(!is_unchanged(at(0.0), at(1.01)));
}

#[test]
fn zero_tolerance_compares_exactly() {
    let old = drawing(vec![
        line(1, "A", pt(0.0, 0.0), pt(500.0, 0.0)),
        line(2, "A", pt(0.0, 9.0), pt(500.0, 9.0)),
    ]);
    let new = drawing(vec![
        line(1, "A", pt(500.0, 0.0), pt(0.0, 0.0)),
        line(2, "A", pt(0.0, 9.001), pt(500.0, 9.0)),
    ]);
    let r = diff_drawings(&old, &new, DiffOptions { tol: Some(0.0) });
    assert_eq!(counts(&r), [1, 0, 0, 1, 0]);
}

#[test]
fn duplicate_lines_are_counted() {
    let l = |handle| line(handle, "A", pt(0.0, 0.0), pt(100.0, 0.0));
    let (two, one) = (drawing(vec![l(1), l(2)]), drawing(vec![l(9)]));
    assert_eq!(counts(&diff(&two, &one)), [1, 0, 1, 0, 0]);
    assert_eq!(counts(&diff(&one, &two)), [1, 1, 0, 0, 0]);
}

#[test]
fn layer_change_is_reported_on_the_new_layer() {
    let on = |layer| drawing(vec![line(1, layer, pt(0.0, 0.0), pt(100.0, 0.0))]);
    let r = diff(&on("WALL"), &on("DEMO"));
    assert_eq!(counts(&r), [0, 0, 0, 0, 1]);
    assert_eq!(r.by_layer.len(), 1);
    assert_eq!(r.by_layer["DEMO"].layer_changed, 1);
}

/// The first old leaf could take the only new leaf as a layer change, but the second one still
/// has it on its own layer, just across a bucket boundary.
#[test]
fn unchanged_matches_win_over_layer_changes() {
    let l = |handle, layer, x| line(handle, layer, pt(x, 0.0), pt(x, 500.0));
    let old = drawing(vec![l(1, "A", 0.55), l(2, "B", 0.45)]);
    let new = drawing(vec![l(3, "B", 0.55)]);
    let r = diff(&old, &new);
    assert_eq!(counts(&r), [1, 0, 1, 0, 0]);
    assert_eq!(r.items[0].status, DiffStatus::Removed);
    assert_eq!(r.items[1].status, DiffStatus::Unchanged);
}

#[test]
fn large_move_with_the_same_handle_is_modified() {
    let at = |x| drawing(vec![line(7, "A", pt(x, 0.0), pt(x + 100.0, 0.0))]);
    let r = diff(&at(0.0), &at(5000.0));
    assert_eq!(counts(&r), [0, 0, 0, 1, 0]);
    let (old, new) = (r.items[0].old.as_ref(), r.items[0].new.as_ref());
    assert_eq!(old.unwrap().world_bbox.min_x, 0.0);
    assert_eq!(new.unwrap().world_bbox.min_x, 5000.0);
    assert_eq!(r.world_bbox, Some(Aabb::new(0.0, 0.0, 5100.0, 0.0)));
}

#[test]
fn a_handle_reused_by_another_type_is_not_a_modification() {
    let old = drawing(vec![line(7, "A", pt(0.0, 0.0), pt(100.0, 0.0))]);
    let new = drawing(vec![entity(7, "A", text("room", 250.0, 0.0))]);
    assert_eq!(counts(&diff(&old, &new)), [0, 1, 1, 0, 0]);
}

/// Both cells hold the block line with the same handle; only the cell tells them apart.
#[test]
fn minsert_cells_are_tracked_separately() {
    let array_at = |x: f64| {
        let mut array = insert(0, pt(x, 0.0), 1.0, 1.0);
        if let EntityKind::Insert {
            cols, col_spacing, ..
        } = &mut array
        {
            (*cols, *col_spacing) = (2, 1000.0);
        }
        drawing_with(
            Unit::Millimeters,
            vec![vec![line(0x10, "A", pt(0.0, 0.0), pt(0.0, 50.0))]],
            vec![entity(0x20, "A", array)],
        )
    };
    let cell = |leaf: &Option<DiffLeaf>| leaf.as_ref().unwrap().key.instance_path[0];

    let r = diff(&array_at(0.0), &array_at(300.0));
    assert_eq!(counts(&r), [0, 0, 0, 2, 0]);
    for item in &r.items {
        assert_eq!(cell(&item.old), cell(&item.new));
    }

    // Moved by one cell: old cell 1 is where new cell 0 is. The leftovers are different cells.
    let r = diff(&array_at(0.0), &array_at(1000.0));
    assert_eq!(counts(&r), [1, 1, 1, 0, 0]);
    assert_eq!(cell(&r.items[0].old), (0x20, 0, 0));
    assert_eq!(cell(&r.items[2].new), (0x20, 1, 0));
}

#[test]
fn units_are_converted_to_the_new_drawing() {
    let in_unit = |unit, k: f64, handle| {
        let entities = vec![
            line(handle, "A", pt(1200.0 * k, 0.0), pt(3400.0 * k, 0.0)),
            entity(
                handle + 1,
                "A",
                arc(pt(0.0, 0.0), 500.0 * k, 0.3, FRAC_PI_2),
            ),
        ];
        drawing_with(unit, Vec::new(), entities)
    };
    let (mm, m) = (
        in_unit(Unit::Millimeters, 1.0, 1),
        in_unit(Unit::Meters, 0.001, 11),
    );
    let r = diff(&mm, &m);
    assert_eq!((r.unit, r.tol), (Unit::Meters, 0.001));
    assert_eq!(counts(&r), [2, 0, 0, 0, 0]);
    let old = r.items[0].old.as_ref().unwrap();
    assert!((old.world_bbox.max_x - 3.4).abs() < 1e-12);
    assert!((old.xform.a - 0.001).abs() < 1e-15);

    let r = diff(&m, &mm);
    assert_eq!((r.unit, r.tol), (Unit::Millimeters, 1.0));
    assert_eq!(counts(&r), [2, 0, 0, 0, 0]);
}

// ── Canonical geometry ──────────────────────────────────────────────────────

#[test]
fn line_direction_is_ignored() {
    let (a, b) = (pt(0.0, 0.0), pt(300.0, 400.0));
    assert!(is_unchanged(line_kind(a, b), line_kind(b, a)));
    // Endpoints whose lexicographic order flips within tolerance.
    assert!(is_unchanged(
        line_kind(pt(0.0, 0.0), pt(0.1, 500.0)),
        line_kind(pt(0.1, 0.0), pt(0.0, 500.0)),
    ));
}

#[test]
fn bulges_compare_by_sagitta() {
    let with_bulge = |b| {
        let kind = poly(&[(0.0, 0.0, b), (1000.0, 0.0, 0.0)], false);
        drawing(vec![entity(1, "A", kind)])
    };
    let old = with_bulge(0.010);
    assert_eq!(counts(&diff(&old, &with_bulge(0.011))), [1, 0, 0, 0, 0]);
    assert_eq!(counts(&diff(&old, &with_bulge(0.015))), [0, 0, 0, 1, 0]);
}

#[test]
fn polyline_start_vertex_and_direction_are_ignored() {
    let v = [
        (0.0, 0.0, 0.5),
        (1000.0, 0.0, -0.3),
        (1000.0, 800.0, 0.0),
        (300.0, 900.0, 0.2),
    ];
    let mut rotated = v;
    rotated.rotate_left(2);
    // Each bulge moves to the other end of its segment and changes sign.
    let reversed = [
        (300.0, 900.0, 0.0),
        (1000.0, 800.0, 0.3),
        (1000.0, 0.0, -0.5),
        (0.0, 0.0, -0.2),
    ];
    let mut wrong = rotated;
    wrong[2].2 = -wrong[2].2;
    assert!(is_unchanged(poly(&v, true), poly(&rotated, true)));
    assert!(is_unchanged(poly(&v, true), poly(&reversed, true)));
    assert!(!is_unchanged(poly(&v, true), poly(&wrong, true)));
    assert!(!is_unchanged(poly(&v, true), poly(&v, false)));

    assert!(is_unchanged(poly(&v, false), poly(&reversed, false)));
    assert!(!is_unchanged(poly(&v, false), poly(&rotated, false)));
}

#[test]
fn circles_and_arcs() {
    let circle = |x, radius| EntityKind::Circle {
        center: pt(x, 0.0),
        radius,
    };
    assert!(is_unchanged(circle(0.0, 500.0), circle(0.9, 500.9)));
    assert!(!is_unchanged(circle(0.0, 500.0), circle(0.0, 501.1)));

    let o = pt(0.0, 0.0);
    let base = || arc(o, 1000.0, 6.0, TAU + 1.0);
    assert!(is_unchanged(base(), arc(o, 1000.0, 6.0005, TAU + 1.0)));
    assert!(!is_unchanged(base(), arc(o, 1000.0, 6.002, TAU + 1.0)));
    // The complementary arc shares both endpoints.
    assert!(!is_unchanged(
        arc(o, 1000.0, 0.0, PI),
        arc(o, 1000.0, PI, TAU)
    ));
}

/// Each block instance against the same geometry drawn in place.
#[test]
fn mirrored_and_stretched_blocks_match_plain_geometry() {
    let instance = |kind, sx, sy| {
        let block = vec![entity(1, "A", kind)];
        let entities = vec![entity(2, "A", insert(0, pt(0.0, 0.0), sx, sy))];
        drawing_with(Unit::Millimeters, vec![block], entities)
    };
    let plain = |kind| drawing(vec![entity(3, "A", kind)]);
    let o = pt(0.0, 0.0);
    let ellipse = |start_param, end_param| EntityKind::Ellipse {
        center: o,
        major_axis: pt(1000.0, 0.0),
        ratio: 0.5,
        start_param,
        end_param,
    };
    let circle = EntityKind::Circle {
        center: o,
        radius: 500.0,
    };
    let bulged = |b| poly(&[(0.0, 0.0, b), (1000.0, 0.0, 0.0)], false);
    for (block, plain_kind) in [
        (
            instance(arc(o, 500.0, 0.2, 1.0), -1.0, 1.0),
            arc(o, 500.0, PI - 1.0, PI - 0.2),
        ),
        (instance(circle, 2.0, 1.0), ellipse(0.0, TAU)),
        (
            instance(arc(o, 500.0, 0.2, 1.0), 2.0, 1.0),
            ellipse(0.2, 1.0),
        ),
        (instance(bulged(0.4), 1.0, -1.0), bulged(-0.4)),
        // Sub-tolerance stretch: exact bulges on one side only.
        (instance(bulged(0.4), 1.0005, 1.0), bulged(0.4)),
    ] {
        let r = diff(&block, &plain(plain_kind));
        assert_eq!(counts(&r), [1, 0, 0, 0, 0], "{:?}", r.items);
    }
    let r = diff(&instance(bulged(0.4), 1.0, 1.1), &plain(bulged(0.4)));
    assert_eq!(counts(&r), [0, 1, 1, 0, 0]);
}

#[test]
fn splines_compare_by_curve() {
    let spline = |pts: &[(f64, f64)], closed| EntityKind::Spline {
        degree: 3,
        closed,
        control_points: Box::default(),
        weights: None,
        knots: Box::default(),
        fit_points: Box::default(),
        sampled: pts.iter().map(|&(x, y)| pt(x, y)).collect(),
    };
    let open = [(0.0, 0.0), (300.0, 200.0), (700.0, 100.0)];
    let mut reversed = open;
    reversed.reverse();
    let mut bent = open;
    bent[1].1 += 5.0;
    assert!(is_unchanged(spline(&open, false), spline(&reversed, false)));
    assert!(!is_unchanged(spline(&open, false), spline(&bent, false)));

    // Closed samples repeat the start point.
    let closed = [(0.0, 0.0), (300.0, 200.0), (700.0, 100.0), (0.0, 0.0)];
    let shifted = [(300.0, 200.0), (700.0, 100.0), (0.0, 0.0), (300.0, 200.0)];
    assert!(is_unchanged(spline(&closed, true), spline(&shifted, true)));
}

#[test]
fn hatch_loop_order_is_ignored() {
    let square = |x: f64, y: f64, side: f64| HatchLoop {
        is_external: true,
        is_outermost: false,
        polyline: Some(
            [(x, y), (x + side, y), (x + side, y + side), (x, y + side)]
                .map(|(x, y)| (pt(x, y), 0.0))
                .into(),
        ),
        edges: Box::default(),
        closed: true,
    };
    // The 1000 mm square again, as edges of mixed direction starting at another corner.
    let edge = |a: (f64, f64), b: (f64, f64)| HatchEdge::Line {
        a: pt(a.0, a.1),
        b: pt(b.0, b.1),
    };
    let edge_square = HatchLoop {
        polyline: None,
        edges: [
            edge((1000.0, 0.0), (1000.0, 1000.0)),
            edge((0.0, 1000.0), (1000.0, 1000.0)),
            edge((0.0, 1000.0), (0.0, 0.0)),
            edge((1000.0, 0.0), (0.0, 0.0)),
        ]
        .into(),
        ..square(0.0, 0.0, 1000.0)
    };
    let hatch = |style, loops: Vec<HatchLoop>| EntityKind::Hatch {
        style,
        loops: loops.into(),
        solid: true,
        pattern: "SOLID".into(),
        acadrust_area: None,
        pattern_lines: Box::default(),
        ocs: cad::spatial::Affine2d::IDENTITY,
    };
    let (outer, a, b) = (
        square(0.0, 0.0, 1000.0),
        square(100.0, 100.0, 200.0),
        square(600.0, 600.0, 200.0),
    );
    let base = || {
        let loops = vec![outer.clone(), a.clone(), b.clone()];
        hatch(HatchStyle::Normal, loops)
    };
    let reordered = vec![b.clone(), edge_square, a.clone()];
    assert!(is_unchanged(base(), hatch(HatchStyle::Normal, reordered)));

    let moved_hole = vec![outer.clone(), a.clone(), square(600.0, 610.0, 200.0)];
    assert!(!is_unchanged(base(), hatch(HatchStyle::Normal, moved_hole)));
    let same = vec![outer.clone(), a.clone(), b.clone()];
    assert!(!is_unchanged(base(), hatch(HatchStyle::Outer, same)));
    let without_hole = vec![outer.clone(), a.clone()];
    assert!(!is_unchanged(
        base(),
        hatch(HatchStyle::Normal, without_hole)
    ));
}

#[test]
fn text_edits_are_detected() {
    let with = |kind| drawing(vec![entity(1, "T", kind)]);
    let old = with(text("거실 101", 250.0, 0.0));
    for (kind, expected) in [
        (text(" 거실 101 ", 250.0, 0.0), [1, 0, 0, 0, 0]),
        (text("거실 101", 250.5, TAU), [1, 0, 0, 0, 0]),
        (text("거실 102", 250.0, 0.0), [0, 0, 0, 1, 0]),
        (text("거실 101", 300.0, 0.0), [0, 0, 0, 1, 0]),
        (text("거실 101", 250.0, 0.1), [0, 0, 0, 1, 0]),
    ] {
        let r = diff(&old, &with(kind.clone()));
        assert_eq!(counts(&r), expected, "{kind:?}");
    }
}

// ── Text and dimension changes ──────────────────────────────────────────────

fn text_at(handle: u64, content: &str, x: f64, y: f64) -> CadEntity {
    let mut kind = text(content, 250.0, 0.0);
    if let EntityKind::Text { pos, .. } = &mut kind {
        *pos = pt(x, y);
    }
    entity(handle, "T", kind)
}

/// `(kind, old, new, x, y)`
type Change<'a> = (&'a str, Option<&'a str>, Option<&'a str>, f64, f64);

fn changes(r: &DiffReport) -> Vec<Change<'_>> {
    r.text_changes
        .iter()
        .map(|c| {
            (
                c.kind.as_str(),
                c.old_text.as_deref(),
                c.new_text.as_deref(),
                c.x,
                c.y,
            )
        })
        .collect()
}

#[test]
fn edited_text_is_listed_with_both_values() {
    let old = drawing(vec![
        text_at(1, "D13@200", 0.0, 0.0),
        text_at(2, "moved", 0.0, 9000.0),
        text_at(3, "same", 0.0, 20_000.0),
    ]);
    // The same handle, then a new handle nearby.
    for handle in [1, 50] {
        let new = drawing(vec![
            text_at(handle, " D13@150 ", 40.0, 0.0),
            text_at(2, "moved", 5000.0, 9000.0),
            text_at(3, "same", 0.0, 20_000.0),
        ]);
        let r = diff(&old, &new);
        assert_eq!(
            changes(&r),
            [("TXT", Some("D13@200"), Some("D13@150"), 40.0, 0.0)]
        );
        let c = &r.text_changes[0];
        assert_eq!(c.layer, "T");
        let cluster = &r.clusters[c.cluster_id.unwrap() - 1];
        assert!(cluster.min_x <= 40.0 && cluster.max_x >= 40.0);
        // The box holds the old and the new text whole, not only the point `(x, y)`.
        let box_of = |d: &Drawing| cad::geom::entity_bbox(&d.entities[0].kind, Affine2d::IDENTITY);
        let both = box_of(&old).unwrap().union(box_of(&new).unwrap());
        assert_eq!(c.bbox, Some(both));
        assert!(both.min_x <= 0.0 && both.max_x > 40.0 && both.height() > 0.0);
        let json = serde_json::to_value(c).unwrap();
        assert_eq!(json["bbox"]["max_x"], both.max_x);
    }
}

#[test]
fn edited_dimension_pairs_through_its_insert() {
    // Editing the dimension gives it a new `*D` block and moves the text by half the difference.
    // `first` is the first handle in the block.
    let dimension = |name: &str, first: u64, width: f64, value: &str| {
        let mut d = Drawing::empty(PathBuf::from("dim.dxf"), Unit::Millimeters, false);
        d.blocks = vec![
            BlockDef {
                name: name.into(),
                entities: vec![
                    line(first, "DIM", pt(0.0, 0.0), pt(width, 0.0)),
                    text_at(first + 1, value, width / 2.0, 50.0),
                    text_at(first + 2, "(TYP)", width / 2.0, -900.0),
                ],
                ..BlockDef::default()
            },
            BlockDef {
                name: "ROOM".into(),
                entities: vec![entity(0x30, "DIM", insert(0, pt(0.0, 0.0), 1.0, 1.0))],
                ..BlockDef::default()
            },
        ];
        // Once in Model Space and once inside a user block.
        d.entities = vec![
            entity(0x20, "DIM", insert(0, pt(0.0, 0.0), 1.0, 1.0)),
            entity(0x21, "ROOMS", insert(1, pt(0.0, 90_000.0), 1.0, 1.0)),
        ];
        index_drawing(&mut d);
        d
    };
    let old = dimension("*D5", 0x100, 3000.0, "3000");
    let new = dimension("*D9", 0x200, 3200.0, "3200");
    let edit = |y| ("DIM", Some("3000"), Some("3200"), 1600.0, y);
    assert_eq!(changes(&diff(&old, &new)), [edit(50.0), edit(90_050.0)]);
}

#[test]
fn added_and_removed_texts_have_one_value() {
    let mut note = text_at(2, "NOTE\n 1", 70_000.0, 0.0);
    if let EntityKind::Text { is_mtext, .. } = &mut note.kind {
        *is_mtext = true;
    }
    let old = drawing(vec![text_at(1, "A", 0.0, 0.0)]);
    let r = diff(&old, &drawing(vec![note]));
    let mut found = changes(&r);
    found.sort_by(|a, b| a.0.cmp(b.0));
    assert_eq!(
        found,
        [
            ("MTEXT", None, Some("NOTE 1"), 70_000.0, 0.0),
            ("TXT", Some("A"), None, 0.0, 0.0),
        ]
    );
    // A text on one side only has the box of that text.
    let boxes: Vec<_> = r.text_changes.iter().map(|c| c.bbox.unwrap()).collect();
    assert!(
        boxes
            .iter()
            .all(|b| b.width() > 0.0 && b.width() < 10_000.0)
    );
    // A change saved before the box was added still reads.
    let mut json = serde_json::to_value(&r.text_changes[0]).unwrap();
    json.as_object_mut().unwrap().remove("bbox");
    let read: cad::diff::TextChange = serde_json::from_value(json).unwrap();
    assert_eq!(read.bbox, None);
}

/// Re-created texts that only moved are no edits, and do not steal the partner of one.
#[test]
fn a_moved_text_is_not_paired_with_another() {
    let old = drawing(vec![text_at(1, "101", 0.0, 0.0)]);
    let new = drawing(vec![
        text_at(8, "102", 100.0, 0.0),
        text_at(9, "101", 300.0, 0.0),
    ]);
    assert_eq!(
        changes(&diff(&old, &new)),
        [("TXT", None, Some("102"), 100.0, 0.0)]
    );
}

#[test]
fn edited_text_inside_regular_block_pairs_through_its_insert() {
    let block_doc = |text_handle, x, content| {
        let mut d = Drawing::empty(PathBuf::from("block.dxf"), Unit::Millimeters, false);
        d.blocks.push(BlockDef {
            name: "TITLE_BLOCK".into(),
            entities: vec![text_at(text_handle, content, x, 0.0)],
            ..BlockDef::default()
        });
        d.entities.push(entity(
            0x50,
            "TITLE",
            EntityKind::Insert {
                block_idx: 0,
                origin: Point::new(1000.0, 500.0),
                sx: 1.0,
                sy: 1.0,
                rotation: 0.0,
                ocs: Affine2d::IDENTITY,
                cols: 1,
                rows: 1,
                col_spacing: 0.0,
                row_spacing: 0.0,
            },
        ));
        index_drawing(&mut d);
        d
    };
    let old = block_doc(0x100, 0.0, "A-101");
    let new = block_doc(0x200, 100.0, "A-102");
    assert_eq!(
        changes(&diff(&old, &new)),
        [("TXT", Some("A-101"), Some("A-102"), 1100.0, 500.0)]
    );
}

// ── Clusters ────────────────────────────────────────────────────────────────

#[test]
fn separated_changes_form_two_clusters() {
    let l = |handle, x: f64, y: f64| line(handle, "A", pt(x, y), pt(x + 100.0, y));
    let old = drawing(vec![
        l(1, 0.0, 0.0),
        l(2, 50_000.0, 50_000.0),
        l(3, 100_000.0, 100_000.0),
    ]);
    let new = drawing(vec![
        l(2, 50_000.0, 50_000.0),
        l(3, 100_000.0, 100_050.0),
        l(4, 100_000.0, 100_200.0),
        l(5, 100_050.0, 100_300.0),
    ]);
    let r = diff(&old, &new);
    assert_eq!(counts(&r), [1, 2, 1, 1, 0]);
    assert_eq!(r.clusters.len(), 2);

    let (big, small) = (&r.clusters[0], &r.clusters[1]);
    assert_eq!((big.id, big.item_count), (1, 3));
    assert_eq!((big.added, big.removed, big.modified), (2, 0, 1));
    assert!(big.min_x <= 100_000.0 && big.max_x >= 100_150.0);
    assert!(big.min_y <= 100_000.0 && big.max_y >= 100_300.0);
    assert_eq!((small.id, small.item_count, small.removed), (2, 1, 1));
    assert!(small.max_x < big.min_x);
}

// ── Masks and images ────────────────────────────────────────────────────────

#[test]
fn wipeouts_and_raster_images_are_never_a_change() {
    let mask = EntityKind::Wipeout {
        boundary: [pt(0.0, 0.0), pt(4.0, 0.0), pt(4.0, 4.0)].into(),
    };
    let image = EntityKind::RasterImage {
        origin: pt(0.0, 0.0),
        u_vec: pt(1.0, 0.0),
        v_vec: pt(0.0, 1.0),
        size_px: (8, 4),
        clip: None,
        image_id: 0,
    };
    let wall = || line(1, "A", pt(0.0, 0.0), pt(10.0, 0.0));
    let old = drawing(vec![wall()]);
    let new = drawing(vec![wall(), entity(2, "A", mask), entity(3, "IMG", image)]);
    assert_eq!(counts(&diff(&old, &new)), [1, 0, 0, 0, 0]);
    assert_eq!(counts(&diff(&new, &old)), [1, 0, 0, 0, 0]);
}

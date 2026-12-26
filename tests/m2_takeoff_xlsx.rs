//! M2 quantity takeoff ground truth and XLSX round-trip tests.

use std::path::{Path, PathBuf};

use bitefoundry_xlsx::{CellCoord, CellValue, SheetGridData, XlsxWorkbook};
use cad::diff::TextChange;
use cad::load::load_drawing;
use cad::model::{
    BlockDef, CadEntity, Drawing, EntityKind, HatchEdge, HatchLoop, HatchStyle, RawStyle, Unit,
};
use cad::report::ReportLang;
use cad::spatial::{Affine2d, Point, index_drawing};
use cad::takeoff::{
    LayerTakeoffRow, TakeoffOptions, TakeoffReport, compute_takeoff, diff_takeoff,
    diff_xlsx_bytes_with_lang, takeoff_xlsx_bytes_with_lang, write_diff_xlsx, write_takeoff_xlsx,
};
use smol_str::SmolStr;

const PIER: &str = "fixtures/local/sample-bridge-pier.dxf";
const GROUND: &str = "fixtures/open/contoso-cc0/Ground.dwg";
const LEVEL_2: &str = "fixtures/open/contoso-cc0/Level_2.dwg";
const OFFICE: &str = "fixtures/local/demo-office-rev2.dxf";

fn takeoff_in(path: &str, out_unit: Option<Unit>) -> TakeoffReport {
    let drawing = load_drawing(Path::new(path), None).unwrap();
    compute_takeoff(&drawing, TakeoffOptions { out_unit })
}

fn takeoff(path: &str) -> TakeoffReport {
    takeoff_in(path, None)
}

fn layer<'a>(report: &'a TakeoffReport, name: &str) -> &'a LayerTakeoffRow {
    report.layers.iter().find(|l| l.layer == name).unwrap()
}

#[track_caller]
fn assert_close(actual: f64, expected: f64, tol: f64) {
    assert!(
        (actual - expected).abs() < tol,
        "expected {expected}, got {actual}"
    );
}

/// A fresh, not yet existing directory for one test's output.
fn out_dir(test: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("cad-m2-takeoff-{}-{test}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    dir
}

fn number(sheet: &SheetGridData, row: u32, col: u32) -> f64 {
    match sheet.cells[&(row, col)].value {
        CellValue::Number(n) => n,
        ref other => panic!(
            "{}!R{row}C{col}: expected number, got {other:?}",
            sheet.name
        ),
    }
}

fn string(sheet: &SheetGridData, row: u32, col: u32) -> &str {
    match &sheet.cells[&(row, col)].value {
        CellValue::Text(s) => s,
        other => panic!("{}!R{row}C{col}: expected text, got {other:?}", sheet.name),
    }
}

fn row_of(sheet: &SheetGridData, col: u32, label: &str) -> u32 {
    (1..=sheet.max_row)
        .find(|&r| {
            sheet
                .cells
                .get(&(r, col))
                .is_some_and(|c| c.value == CellValue::Text(label.to_owned()))
        })
        .unwrap_or_else(|| panic!("{}: no row {label:?} in column {col}", sheet.name))
}

#[test]
fn bridge_pier_matches_ground_truth_and_converts_units() {
    let m = takeoff(PIER);
    assert_eq!(m.out_unit, Unit::Meters);
    assert_close(layer(&m, "OUTLINE").total_length, 172.252002, 1e-4);
    assert_close(layer(&m, "OUTLINE").total_area, 53.484, 1e-4);
    assert_close(layer(&m, "FOOTING").total_area, 12.300, 1e-4);

    let mm = takeoff_in(PIER, Some(Unit::Millimeters));
    assert_eq!(
        (mm.input_unit, mm.out_unit),
        (Unit::Meters, Unit::Millimeters)
    );
    assert_eq!(mm.layers.len(), m.layers.len());
    for (a, b) in m.layers.iter().zip(&mm.layers) {
        assert_eq!((&a.layer, a.entity_count), (&b.layer, b.entity_count));
        assert_close(b.total_length, a.total_length * 1e3, 1e-3);
        assert_close(b.total_area, a.total_area * 1e6, 1e-2);
    }

    // Different output units of the same drawing normalize to a zero delta.
    let d = diff_takeoff(&mm, &m);
    assert_eq!(d.out_unit, Unit::Meters);
    assert_close(d.delta_length, 0.0, 1e-6);
    assert_close(d.delta_area, 0.0, 1e-6);
    for l in &d.layers {
        assert_close(l.delta_length, 0.0, 1e-6);
        assert_close(l.delta_area, 0.0, 1e-6);
    }
}

#[test]
fn hatch_area_uses_outer_style() {
    let mut drawing =
        load_drawing(Path::new("fixtures/open/ezdxf-mit/hatches_1.dxf"), None).unwrap();
    let hatch = drawing.entities.iter().find(|e| e.handle == 0x277).unwrap();
    let hatch_layer = hatch.style.layer.clone();
    let with_hatch = compute_takeoff(&drawing, TakeoffOptions::default());
    drawing.entities.retain(|e| e.handle != 0x277);
    index_drawing(&mut drawing);
    let without = compute_takeoff(&drawing, TakeoffOptions::default());

    let hatch_area = |r: &TakeoffReport| {
        let row = r.layers.iter().find(|l| l.layer == hatch_layer);
        row.map_or(0.0, |l| l.hatch_area)
    };
    assert_close(
        hatch_area(&with_hatch) - hatch_area(&without),
        69.099274,
        1e-4,
    );
    let row = layer(&with_hatch, &hatch_layer);
    assert_eq!(row.total_area, row.closed_polyline_area + row.hatch_area);
}

#[test]
fn contoso_takeoff_and_deltas_are_exact() {
    let (old, new) = (takeoff(GROUND), takeoff(LEVEL_2));
    for r in [&old, &new] {
        assert!(r.total_block_instances > 0);
        assert!(r.total_length.is_finite() && r.total_length > 0.0);
        assert!(r.total_area.is_finite() && r.total_area > 0.0);
        assert!(r.layers.is_sorted_by(|a, b| a.layer < b.layer));
        assert!(
            r.blocks
                .is_sorted_by(|a, b| (&a.block_name, &a.layer) < (&b.block_name, &b.layer))
        );
    }

    let d = diff_takeoff(&old, &new);
    let count = |r: &TakeoffReport, name: &str, layer: &str| {
        let row = |b: &&cad::takeoff::BlockCountRow| b.block_name == name && b.layer == layer;
        r.blocks.iter().find(row).map_or(0, |b| b.count)
    };
    for b in &d.blocks {
        assert_eq!(b.old_count, count(&old, &b.block_name, &b.layer));
        assert_eq!(b.new_count, count(&new, &b.block_name, &b.layer));
        assert_eq!(b.delta, b.new_count as i64 - b.old_count as i64);
    }
    let quantities = |r: &TakeoffReport, name: &str| {
        let row = r.layers.iter().find(|l| l.layer == name);
        row.map_or((0.0, 0.0), |l| (l.total_length, l.total_area))
    };
    for l in &d.layers {
        assert_eq!((l.old_length, l.old_area), quantities(&old, &l.layer));
        assert_eq!((l.new_length, l.new_area), quantities(&new, &l.layer));
        assert_eq!(l.delta_length, l.new_length - l.old_length);
        assert_eq!(l.delta_area, l.new_area - l.old_area);
    }
    // Outer join: every row of either side appears exactly once.
    assert!(d.blocks.len() >= old.blocks.len().max(new.blocks.len()));
    assert!(d.layers.len() >= old.layers.len().max(new.layers.len()));
    assert_eq!(
        d.blocks.iter().map(|b| b.delta).sum::<i64>(),
        d.delta_block_instances
    );
    assert_eq!(d.delta_length, new.total_length - old.total_length);
    assert_eq!(d.delta_area, new.total_area - old.total_area);
}

fn entity(handle: u64, layer: &str, kind: EntityKind) -> CadEntity {
    CadEntity {
        handle,
        style: RawStyle {
            layer: SmolStr::new(layer),
            ..RawStyle::default()
        },
        visible: true,
        kind,
    }
}

fn insert(handle: u64, layer: &str, block_idx: u32, cols: u16, rows: u16) -> CadEntity {
    let kind = EntityKind::Insert {
        block_idx,
        origin: Point::ZERO,
        sx: 1.0,
        sy: 1.0,
        rotation: 0.0,
        ocs: Affine2d::IDENTITY,
        cols,
        rows,
        col_spacing: 10.0,
        row_spacing: 10.0,
    };
    entity(handle, layer, kind)
}

#[test]
fn nested_minsert_and_empty_block_count_on_inherited_layer() {
    let mut d = Drawing::empty(PathBuf::from("synthetic.dxf"), Unit::Millimeters, true);
    let circle = EntityKind::Circle {
        center: Point::ZERO,
        radius: 1.0,
    };
    d.blocks = vec![
        BlockDef {
            name: SmolStr::new("OUTER"),
            entities: vec![insert(10, "0", 1, 1, 1), entity(11, "0", circle)],
            ..BlockDef::default()
        },
        BlockDef {
            name: SmolStr::new("EMPTY"),
            ..BlockDef::default()
        },
    ];
    d.entities = vec![insert(1, "EQUIP", 0, 2, 3)];
    index_drawing(&mut d);

    let r = compute_takeoff(&d, TakeoffOptions::default());
    let rows: Vec<_> = r
        .blocks
        .iter()
        .map(|b| (b.block_name.as_str(), b.layer.as_str(), b.count))
        .collect();
    assert_eq!(rows, [("EMPTY", "EQUIP", 6), ("OUTER", "EQUIP", 6)]);
    assert_eq!(r.total_block_instances, 12);
    assert_eq!(r.layers.len(), 1);
    let equip = layer(&r, "EQUIP");
    assert_eq!(equip.entity_count, 6);
    assert_close(equip.total_length, 12.0 * std::f64::consts::PI, 1e-9);
    assert_close(equip.closed_polyline_area, 6.0 * std::f64::consts::PI, 1e-9);
    assert_eq!(equip.hatch_area, 0.0);
}

fn synthetic(blocks: Vec<(&str, Vec<CadEntity>)>, entities: Vec<CadEntity>) -> TakeoffReport {
    let mut d = Drawing::empty(PathBuf::from("synthetic.dxf"), Unit::Millimeters, true);
    d.blocks = blocks
        .into_iter()
        .map(|(name, entities)| BlockDef {
            name: SmolStr::new(name),
            entities,
            ..BlockDef::default()
        })
        .collect();
    d.entities = entities;
    index_drawing(&mut d);
    compute_takeoff(&d, TakeoffOptions::default())
}

fn insert_at(handle: u64, layer: &str, block_idx: u32, x: f64) -> CadEntity {
    let mut placed = insert(handle, layer, block_idx, 1, 1);
    if let EntityKind::Insert { origin, .. } = &mut placed.kind {
        origin.x = x;
    }
    placed
}

fn poly(verts: &[(f64, f64, f64)], closed: bool) -> EntityKind {
    EntityKind::Polyline {
        verts: verts
            .iter()
            .map(|&(x, y, b)| (Point::new(x, y), b))
            .collect(),
        closed,
        plinegen: false,
        constant_width: 0.0,
        widths: Box::default(),
    }
}

fn line(a: (f64, f64), b: (f64, f64)) -> EntityKind {
    EntityKind::Line {
        a: Point::new(a.0, a.1),
        b: Point::new(b.0, b.1),
    }
}

/// 100 x 100 with a half circle bulging out of its right side.
const D_SHAPE: [(f64, f64, f64); 4] = [
    (0.0, 0.0, 0.0),
    (100.0, 0.0, 1.0),
    (100.0, 100.0, 0.0),
    (0.0, 100.0, 0.0),
];

#[test]
fn stacked_duplicates_count_once() {
    use std::f64::consts::PI;
    // The same outline from another corner, and drawn clockwise.
    let mut rotated = D_SHAPE;
    rotated.rotate_left(2);
    let reversed = [
        (0.0, 100.0, 0.0),
        (100.0, 100.0, -1.0),
        (100.0, 0.0, 0.0),
        (0.0, 0.0, 0.0),
    ];
    let r = synthetic(
        vec![],
        vec![
            entity(1, "A", poly(&D_SHAPE, true)),
            entity(2, "A", poly(&D_SHAPE, true)),
            entity(3, "A", poly(&rotated, true)),
            entity(4, "A", poly(&reversed, true)),
            entity(5, "B", poly(&D_SHAPE, true)),
            entity(6, "LINES", line((0.0, 0.0), (30.0, 40.0))),
            entity(7, "LINES", line((30.0, 40.0), (0.0, 0.0))),
            entity(8, "LINES", line((0.0, 0.0), (30.0, 40.1))),
        ],
    );
    for name in ["A", "B"] {
        let row = layer(&r, name);
        assert_eq!(row.entity_count, 1, "{name}");
        assert_close(row.total_length, 300.0 + 50.0 * PI, 1e-9);
        assert_close(row.total_area, 10_000.0 + 1250.0 * PI, 1e-9);
    }
    assert_eq!(layer(&r, "LINES").entity_count, 2);
}

#[test]
fn stacked_curves_count_once() {
    let spline = || EntityKind::Spline {
        degree: 3,
        closed: false,
        control_points: Box::default(),
        weights: None,
        knots: Box::default(),
        fit_points: Box::default(),
        sampled: [(0.0, 0.0), (3.0, 2.0), (7.0, 1.0)]
            .map(|(x, y)| Point::new(x, y))
            .into(),
    };
    let ellipse = |end_param| EntityKind::Ellipse {
        center: Point::ZERO,
        major_axis: Point::new(10.0, 0.0),
        ratio: 0.5,
        start_param: 0.0,
        end_param,
    };
    let arc = |end_rad| EntityKind::Arc {
        center: Point::ZERO,
        radius: 5.0,
        start_rad: 0.5,
        end_rad,
    };
    let circle = |radius| EntityKind::Circle {
        center: Point::ZERO,
        radius,
    };
    let kinds = [
        spline(),
        ellipse(std::f64::consts::TAU),
        ellipse(1.0),
        arc(1.0),
        arc(2.0),
        circle(5.0),
        circle(6.0),
    ];
    let twice = kinds.iter().chain(&kinds).zip(1..);
    let r = synthetic(
        vec![],
        twice.map(|(k, h)| entity(h, "A", k.clone())).collect(),
    );
    assert_eq!(layer(&r, "A").entity_count, kinds.len());
}

#[test]
fn a_block_placed_twice_counts_twice_unless_stacked() {
    let block = || vec![("DOOR", vec![entity(10, "0", poly(&D_SHAPE, true))])];
    let area = |x: f64| {
        let r = synthetic(
            block(),
            vec![insert_at(1, "A", 0, 0.0), insert_at(2, "A", 0, x)],
        );
        assert_eq!(r.total_block_instances, 2);
        r.total_area
    };
    let once = synthetic(block(), vec![insert_at(1, "A", 0, 0.0)]).total_area;
    assert_close(area(500.0), 2.0 * once, 1e-9);
    assert_close(area(0.0), once, 1e-9);
}

#[test]
fn hatch_outlines_on_its_layer_add_length_but_no_area() {
    use std::f64::consts::PI;
    let hatch_loop = |edges: Vec<HatchEdge>| HatchLoop {
        is_external: true,
        is_outermost: false,
        polyline: None,
        edges: edges.into(),
        closed: true,
    };
    let edge = |a: (f64, f64), b: (f64, f64)| HatchEdge::Line {
        a: Point::new(a.0, a.1),
        b: Point::new(b.0, b.1),
    };
    let arc = |start_rad, end_rad| HatchEdge::Arc {
        center: Point::new(50.0, 50.0),
        radius: 10.0,
        start_rad,
        end_rad,
        ccw: true,
    };
    // Edges of mixed direction around a square, and a round island split off its axes.
    let outer = hatch_loop(vec![
        edge((100.0, 0.0), (100.0, 100.0)),
        edge((0.0, 100.0), (100.0, 100.0)),
        edge((0.0, 100.0), (0.0, 0.0)),
        edge((100.0, 0.0), (0.0, 0.0)),
    ]);
    let island = hatch_loop(vec![arc(0.3, 2.0), arc(2.0, 0.3)]);
    let hatch = EntityKind::Hatch {
        style: HatchStyle::Normal,
        loops: [outer, island].into(),
        solid: true,
        pattern: SmolStr::new("SOLID"),
        acadrust_area: None,
        pattern_lines: Box::default(),
        ocs: cad::spatial::Affine2d::IDENTITY,
    };
    let square = |s: f64| {
        poly(
            &[(0.0, 0.0, 0.0), (s, 0.0, 0.0), (s, s, 0.0), (0.0, s, 0.0)],
            true,
        )
    };
    let circle = EntityKind::Circle {
        center: Point::new(50.0, 50.0),
        radius: 10.0,
    };
    // In a block, so that the outlines are compared in world coordinates.
    let block = vec![
        entity(10, "0", square(100.0)),
        entity(11, "0", hatch),
        entity(12, "0", circle),
        entity(13, "OTHER", square(100.0)),
        entity(14, "0", square(50.0)),
    ];
    let r = synthetic(
        vec![("SLAB", block)],
        vec![insert_at(1, "A", 0, 0.0), insert_at(2, "A", 0, 1234.5)],
    );
    let filled = 10_000.0 - 100.0 * PI;
    let a = layer(&r, "A");
    assert_eq!(a.entity_count, 8);
    assert_close(a.total_length, 2.0 * (400.0 + 20.0 * PI + 200.0), 1e-9);
    assert_close(a.hatch_area, 2.0 * filled, 1e-6);
    // Only the square that outlines nothing.
    assert_close(a.closed_polyline_area, 2.0 * 2500.0, 1e-9);
    assert_close(layer(&r, "OTHER").total_area, 20_000.0, 1e-9);
}

#[test]
fn non_uniform_scaled_circular_island_and_different_hatch_styles_are_exact() {
    use std::f64::consts::PI;

    let hatch_loop = |edges: Vec<HatchEdge>| HatchLoop {
        is_external: false,
        is_outermost: false,
        polyline: None,
        edges: edges.into(),
        closed: true,
    };
    let edge = |(ax, ay), (bx, by)| HatchEdge::Line {
        a: Point::new(ax, ay),
        b: Point::new(bx, by),
    };
    let arc = |start_rad, end_rad| HatchEdge::Arc {
        center: Point::new(50.0, 50.0),
        radius: 10.0,
        start_rad,
        end_rad,
        ccw: true,
    };
    let outer = hatch_loop(vec![
        edge((0.0, 0.0), (100.0, 0.0)),
        edge((100.0, 0.0), (100.0, 100.0)),
        edge((100.0, 100.0), (0.0, 100.0)),
        edge((0.0, 100.0), (0.0, 0.0)),
    ]);
    let island = hatch_loop(vec![arc(0.3, 2.0), arc(2.0, 0.3)]);
    let hatch = EntityKind::Hatch {
        style: HatchStyle::Normal,
        loops: [outer.clone(), island.clone()].into(),
        solid: true,
        pattern: SmolStr::new("SOLID"),
        acadrust_area: None,
        pattern_lines: Box::default(),
        ocs: cad::spatial::Affine2d::IDENTITY,
    };
    let square = poly(
        &[
            (0.0, 0.0, 0.0),
            (100.0, 0.0, 0.0),
            (100.0, 100.0, 0.0),
            (0.0, 100.0, 0.0),
        ],
        true,
    );
    let circle = EntityKind::Circle {
        center: Point::new(50.0, 50.0),
        radius: 10.0,
    };
    // B1: non-uniform sx=2, sy=1 turns the circular island into a world ellipse.
    let stretched = entity(
        1,
        "A",
        EntityKind::Insert {
            block_idx: 0,
            origin: Point::ZERO,
            sx: 2.0,
            sy: 1.0,
            rotation: 0.0,
            ocs: Affine2d::IDENTITY,
            cols: 1,
            rows: 1,
            col_spacing: 0.0,
            row_spacing: 0.0,
        },
    );
    let r = synthetic(
        vec![(
            "SLAB",
            vec![
                entity(10, "0", square),
                entity(11, "0", hatch),
                entity(12, "0", circle),
            ],
        )],
        vec![stretched],
    );
    let a = layer(&r, "A");
    assert_close(a.closed_polyline_area, 0.0, 1e-6);
    assert_close(a.total_area, 2.0 * (10_000.0 - 100.0 * PI), 1e-3);

    // B2: identical loops with Normal (area 96) vs Ignore (area 100) must not collapse.
    let sq = |a: f64, b: f64| {
        hatch_loop(vec![
            edge((a, a), (b, a)),
            edge((b, a), (b, b)),
            edge((b, b), (a, b)),
            edge((a, b), (a, a)),
        ])
    };
    let loops: Box<[_]> = [sq(0.0, 10.0), sq(4.0, 6.0)].into();
    let h_normal = EntityKind::Hatch {
        style: HatchStyle::Normal,
        loops: loops.clone(),
        solid: true,
        pattern: SmolStr::new("SOLID"),
        acadrust_area: None,
        pattern_lines: Box::default(),
        ocs: cad::spatial::Affine2d::IDENTITY,
    };
    let h_ignore = EntityKind::Hatch {
        style: HatchStyle::Ignore,
        loops,
        solid: true,
        pattern: SmolStr::new("SOLID"),
        acadrust_area: None,
        pattern_lines: Box::default(),
        ocs: cad::spatial::Affine2d::IDENTITY,
    };
    let r2 = synthetic(
        vec![],
        vec![entity(20, "H", h_normal), entity(21, "H", h_ignore)],
    );
    assert_close(layer(&r2, "H").hatch_area, 196.0, 1e-6);

    // Delta B1-2: two half-ellipse arcs in a hatch loop match an identical ELLIPSE without double area.
    let e_arc = |start_param, end_param| HatchEdge::EllipseArc {
        center: Point::ZERO,
        major_axis: Point::new(20.0, 0.0),
        ratio: 0.5,
        start_param,
        end_param,
        ccw: true,
    };
    let split_ellipse_hatch = EntityKind::Hatch {
        style: HatchStyle::Normal,
        loops: [hatch_loop(vec![e_arc(0.0, PI), e_arc(PI, 2.0 * PI)])].into(),
        solid: true,
        pattern: SmolStr::new("SOLID"),
        acadrust_area: None,
        pattern_lines: Box::default(),
        ocs: cad::spatial::Affine2d::IDENTITY,
    };
    let full_ellipse = EntityKind::Ellipse {
        center: Point::ZERO,
        major_axis: Point::new(20.0, 0.0),
        ratio: 0.5,
        start_param: 0.0,
        end_param: 2.0 * PI,
    };
    let r3 = synthetic(
        vec![],
        vec![
            entity(30, "E", split_ellipse_hatch),
            entity(31, "E", full_ellipse),
        ],
    );
    assert_close(layer(&r3, "E").closed_polyline_area, 0.0, 1e-6);
    assert_close(layer(&r3, "E").total_area, 200.0 * PI, 1e-2);

    // Delta B1-3: reflection around θ=0 preserves identical dedupe behavior for +0.8e-6 vs -0.8e-6.
    let tilted = |angle: f64| EntityKind::Ellipse {
        center: Point::ZERO,
        major_axis: Point::new(20.0 * angle.cos(), 20.0 * angle.sin()),
        ratio: 0.5,
        start_param: 0.0,
        end_param: 2.0 * PI,
    };
    let r_pos = synthetic(
        vec![],
        vec![
            entity(40, "R", tilted(0.0)),
            entity(41, "R", tilted(0.8e-6)),
        ],
    );
    let r_neg = synthetic(
        vec![],
        vec![
            entity(40, "R", tilted(0.0)),
            entity(41, "R", tilted(-0.8e-6)),
        ],
    );
    assert_eq!(
        layer(&r_pos, "R").entity_count,
        layer(&r_neg, "R").entity_count
    );
    assert_close(
        layer(&r_pos, "R").total_area,
        layer(&r_neg, "R").total_area,
        1e-9,
    );

    // Delta B1-4: a 360° ARC before an identical CIRCLE must not drop the CIRCLE's closed area.
    let full_arc = EntityKind::Arc {
        center: Point::ZERO,
        radius: 10.0,
        start_rad: 0.0,
        end_rad: 2.0 * PI,
    };
    let same_circle = EntityKind::Circle {
        center: Point::ZERO,
        radius: 10.0,
    };
    let r4 = synthetic(
        vec![],
        vec![entity(50, "C", full_arc), entity(51, "C", same_circle)],
    );
    assert_close(layer(&r4, "C").total_area, 100.0 * PI, 1e-6);
}

fn square(handle: u64, layer: &str, at: f64, side: f64) -> CadEntity {
    let (lo, hi) = (at, at + side);
    let corners = [(lo, lo, 0.0), (hi, lo, 0.0), (hi, hi, 0.0), (lo, hi, 0.0)];
    entity(handle, layer, poly(&corners, true))
}

#[test]
fn nested_closed_shapes_count_as_their_outermost_shape_only() {
    let circle = |handle, layer, x: f64, radius| {
        let center = Point::new(x, 50.0);
        entity(handle, layer, EntityKind::Circle { center, radius })
    };
    let r = synthetic(
        vec![(
            "ROOM",
            vec![square(20, "0", 0.0, 10.0), square(21, "0", 2.0, 4.0)],
        )],
        vec![
            // Three rings, listed from the inside out: only the outermost one counts.
            square(1, "A", 40.0, 20.0),
            square(2, "A", 20.0, 60.0),
            square(3, "A", 0.0, 100.0),
            // Beside the rings, and overlapping no other shape.
            square(4, "A", 200.0, 10.0),
            // Another layer is measured on its own, also inside the rings of `A`.
            circle(5, "B", 50.0, 10.0),
            circle(6, "B", 50.0, 3.0),
            // An open outline around everything has no area and nests nothing.
            entity(
                7,
                "A",
                poly(
                    &[(-9.0, -9.0, 0.0), (900.0, -9.0, 0.0), (900.0, 900.0, 0.0)],
                    false,
                ),
            ),
            // Each placement of a block nests on its own.
            insert_at(8, "C", 0, 1000.0),
            insert_at(9, "C", 0, 2000.0),
        ],
    );
    let a = layer(&r, "A");
    assert_close(a.closed_polyline_area, 100.0 * 100.0 + 10.0 * 10.0, 1e-9);
    assert_eq!((a.entity_count, a.total_area), (5, a.closed_polyline_area));
    // Every outline still adds its length.
    assert_close(
        a.total_length,
        4.0 * (20.0 + 60.0 + 100.0 + 10.0) + 909.0 * 2.0,
        1e-9,
    );
    assert_close(
        layer(&r, "B").closed_polyline_area,
        100.0 * std::f64::consts::PI,
        1e-9,
    );
    assert_close(layer(&r, "C").closed_polyline_area, 2.0 * 10.0 * 10.0, 1e-9);
}

#[test]
fn real_drawings_count_nested_outlines_once() {
    // Walls drawn as an outer 12 m x 8 m outline with the room outlines inside it.
    let office = takeoff_in(OFFICE, Some(Unit::Meters));
    let walls = layer(&office, "A-WALL");
    assert_close(walls.closed_polyline_area, 96.0, 1e-9);
    assert_close(walls.total_area, 96.0, 1e-9);
    // Two concentric gross boundaries: the outer one, not both and not their difference.
    let ground = takeoff(GROUND);
    let gross = layer(&ground, "GROS$");
    assert_eq!(gross.entity_count, 2);
    assert_close(gross.closed_polyline_area, 4_297_978.4, 0.1);
}

#[test]
fn dimension_and_table_graphics_are_left_out() {
    let arrow = || entity(20, "DIM", poly(&D_SHAPE, true));
    let r = synthetic(
        vec![
            (
                "*D1",
                vec![
                    entity(21, "DIM", line((0.0, 0.0), (900.0, 0.0))),
                    insert(22, "DIM", 1, 1, 1),
                ],
            ),
            ("_ArchTick", vec![arrow()]),
            (
                "*T1",
                vec![entity(23, "TABLE", line((0.0, 0.0), (0.0, 700.0)))],
            ),
            (
                "ROOM",
                vec![
                    entity(24, "WALL", line((0.0, 0.0), (10.0, 0.0))),
                    insert(25, "DIM", 0, 1, 1),
                ],
            ),
        ],
        vec![
            insert(1, "DIM", 0, 1, 1),
            insert(2, "TABLE", 2, 1, 1),
            insert(3, "ROOM", 3, 1, 1),
        ],
    );
    let names: Vec<_> = r.layers.iter().map(|l| l.layer.as_str()).collect();
    assert_eq!(names, ["WALL"]);
    assert_eq!((r.total_length, r.total_area), (10.0, 0.0));
}

#[test]
fn single_takeoff_xlsx_round_trips() {
    let dir = out_dir("single");
    let path = dir.join("nested/takeoff.xlsx");
    let report = takeoff(PIER);
    write_takeoff_xlsx(&report, None, &path).unwrap();
    // Exporting again replaces the previous workbook.
    write_takeoff_xlsx(&report, None, &path).unwrap();

    let wb = XlsxWorkbook::open(&path).unwrap();
    assert_eq!(
        wb.sheet_names(),
        ["Summary", "Blocks", "Layers_Length_Area"]
    );

    let summary = wb.read_sheet("Summary").unwrap();
    let value_row = |label| row_of(&summary, 1, label);
    assert_eq!(string(&summary, value_row("File"), 2), report.file);
    assert_eq!(string(&summary, value_row("Output Unit"), 2), "m");
    let summary_numbers = [
        (
            "Total Block Instances",
            report.total_block_instances as f64,
            "#,##0",
        ),
        ("Total Length (m)", report.total_length, "#,##0.000"),
        ("Total Area (m^2)", report.total_area, "#,##0.000"),
        ("Active Layers", report.layers.len() as f64, "#,##0"),
    ];
    for (label, expected, num_fmt) in summary_numbers {
        let row = value_row(label);
        assert_eq!(number(&summary, row, 2), expected, "{label}");
        assert_eq!(summary.cells[&(row, 2)].num_fmt.as_deref(), Some(num_fmt));
    }

    let layers = wb.read_sheet("Layers_Length_Area").unwrap();
    let headers: Vec<_> = (1..=6).map(|c| string(&layers, 1, c)).collect();
    assert_eq!(
        headers,
        [
            "Layer",
            "Entities",
            "Length (m)",
            "Closed Shape Area — Outermost (m^2)",
            "Hatch Area (m^2)",
            "Total Area (m^2)"
        ]
    );
    let outline = row_of(&layers, 1, "OUTLINE");
    assert_close(number(&layers, outline, 3), 172.252002, 1e-4);
    assert_close(number(&layers, outline, 6), 53.484, 1e-4);
    assert_close(
        number(&layers, row_of(&layers, 1, "FOOTING"), 6),
        12.300,
        1e-4,
    );
    let total = row_of(&layers, 1, "TOTAL");
    assert_eq!(total, layers.max_row);
    assert_eq!(number(&layers, total, 3), report.total_length);
    assert_eq!(number(&layers, total, 6), report.total_area);
    // Every total is a formula over its data rows, saved with the sum computed here.
    let formula = |sheet: &SheetGridData, row, col| sheet.cells[&(row, col)].formula.clone();
    for (col, letter) in (2..=6).zip(["B", "C", "D", "E", "F"]) {
        let sum = format!("SUM({letter}2:{letter}{})", total - 1);
        assert_eq!(formula(&layers, total, col), Some(sum));
    }
    assert_eq!(formula(&layers, outline, 3), None);

    let style = |row, col| {
        let coord = CellCoord::new(row, col).unwrap();
        wb.cell_style("Layers_Length_Area", coord).unwrap()
    };
    assert!(style(1, 1).font.bold && style(total, 1).font.bold);
    assert!(!style(outline, 1).font.bold);
    assert_eq!(style(outline, 2).num_fmt.as_deref(), Some("#,##0"));
    assert_eq!(style(total, 3).num_fmt.as_deref(), Some("#,##0.000"));

    // The pier places no block: a total without data rows stays a plain 0, not `=SUM(C2:C1)`.
    let blocks = wb.read_sheet("Blocks").unwrap();
    let block_total = row_of(&blocks, 1, "TOTAL");
    assert_eq!((block_total, report.total_block_instances), (2, 0));
    assert_eq!(number(&blocks, block_total, 3), 0.0);
    assert_eq!(formula(&blocks, block_total, 3), None);
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn workbooks_are_labelled_in_the_language_asked_for() {
    let dir = out_dir("lang");
    std::fs::create_dir_all(&dir).unwrap();
    let (old, new) = (takeoff(GROUND), takeoff(LEVEL_2));
    let delta = diff_takeoff(&old, &new);
    let open = |name: &str, bytes: Vec<u8>| {
        let path = dir.join(name);
        std::fs::write(&path, bytes).unwrap();
        XlsxWorkbook::open(&path).unwrap()
    };
    let english = takeoff_xlsx_bytes_with_lang(&new, None, ReportLang::En).unwrap();
    let english = open("en.xlsx", english);
    let korean = diff_xlsx_bytes_with_lang(&new, &delta, &[], ReportLang::Ko).unwrap();
    let korean = open("ko.xlsx", korean);
    // Sheet names are the same in both languages.
    assert_eq!(
        korean.sheet_names(),
        [
            "Summary",
            "Blocks",
            "Layers_Length_Area",
            "Block_Delta",
            "Layer_Delta",
            "Changes"
        ]
    );
    let header = |wb: &XlsxWorkbook, sheet: &str, col| {
        let sheet = wb.read_sheet(sheet).unwrap();
        string(&sheet, 1, col).to_owned()
    };
    let layers = "Layers_Length_Area";
    assert_eq!(
        header(&english, layers, 4),
        "Closed Shape Area — Outermost (mm^2)"
    );
    assert_eq!(header(&korean, layers, 4), "닫힌 도형 면적(최외곽, mm^2)");
    assert_eq!(header(&korean, layers, 5), "해치 면적 (mm^2)");
    assert_eq!(header(&korean, "Block_Delta", 5), "증감");
    assert_eq!(header(&korean, "Layer_Delta", 7), "면적 증감 (mm^2)");
    assert_eq!(header(&korean, "Changes", 1), "변경 영역");

    let blocks = korean.read_sheet("Block_Delta").unwrap();
    let total = row_of(&blocks, 1, "합계");
    assert_eq!(total as usize, delta.blocks.len() + 2);
    assert_eq!(
        number(&blocks, total, 5),
        delta.delta_block_instances as f64
    );
    let sum = format!("SUM(E2:E{})", total - 1);
    assert_eq!(blocks.cells[&(total, 5)].formula, Some(sum));
    let summary = korean.read_sheet("Summary").unwrap();
    assert_eq!(string(&summary, row_of(&summary, 1, "단위 가정"), 2), "예");
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn delta_xlsx_round_trips() {
    let dir = out_dir("delta");
    let path = dir.join("delta.xlsx");
    let (old, new) = (takeoff(GROUND), takeoff(LEVEL_2));
    let delta = diff_takeoff(&old, &new);
    write_takeoff_xlsx(&new, Some(&delta), &path).unwrap();

    let wb = XlsxWorkbook::open(&path).unwrap();
    assert_eq!(
        wb.sheet_names(),
        [
            "Summary",
            "Blocks",
            "Layers_Length_Area",
            "Block_Delta",
            "Layer_Delta"
        ]
    );
    // Each delta is the only table of its sheet, from column A, so Excel can filter and sort it.
    let blocks = wb.read_sheet("Block_Delta").unwrap();
    let layers = wb.read_sheet("Layer_Delta").unwrap();
    assert_eq!((blocks.max_col, layers.max_col), (5, 7));
    assert!(!delta.blocks.is_empty() && !delta.layers.is_empty());
    for (row, b) in (2..).zip(&delta.blocks) {
        assert_eq!(string(&blocks, row, 1), b.block_name);
        assert_eq!(string(&blocks, row, 2), b.layer);
        assert_eq!(number(&blocks, row, 5), b.delta as f64);
    }
    for (row, l) in (2..).zip(&delta.layers) {
        assert_eq!(string(&layers, row, 1), l.layer);
        assert_eq!(number(&layers, row, 4), l.delta_length);
        assert_eq!(number(&layers, row, 7), l.delta_area);
    }
    let block_total = row_of(&blocks, 1, "TOTAL");
    assert_eq!(block_total as usize, delta.blocks.len() + 2);
    assert_eq!(
        number(&blocks, block_total, 5),
        delta.delta_block_instances as f64
    );
    let layer_total = row_of(&layers, 1, "TOTAL");
    assert_eq!(layer_total as usize, delta.layers.len() + 2);
    assert_eq!(number(&layers, layer_total, 4), delta.delta_length);
    assert_eq!(number(&layers, layer_total, 7), delta.delta_area);
    // Every sheet that was made has its header row frozen.
    let view = wb.view_meta();
    let frozen = |s: &bitefoundry_xlsx::SheetViewMeta| s.freeze.map(|pane| (pane.rows, pane.cols));
    let header = Some((1, 0));
    assert_eq!(
        view.sheets.iter().map(frozen).collect::<Vec<_>>(),
        [None, header, header, header, header]
    );
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn diff_xlsx_lists_text_changes() {
    let dir = out_dir("changes");
    let path = dir.join("diff.xlsx");
    let (old, new) = (takeoff(PIER), takeoff(PIER));
    let change = |kind, cluster_id, old: Option<&str>, new: Option<&str>| TextChange {
        kind: SmolStr::new(kind),
        cluster_id,
        layer: SmolStr::new("치수"),
        old_text: old.map(SmolStr::new),
        new_text: new.map(SmolStr::new),
        x: 1600.5,
        y: -20.0,
        bbox: None,
    };
    let changes = [
        change("DIM", Some(2), Some("3000"), Some("3200")),
        change("TXT", None, None, Some("=D13@150")),
    ];
    write_diff_xlsx(&new, &diff_takeoff(&old, &new), &changes, &path).unwrap();

    let wb = XlsxWorkbook::open(&path).unwrap();
    assert_eq!(
        wb.sheet_names(),
        [
            "Summary",
            "Blocks",
            "Layers_Length_Area",
            "Block_Delta",
            "Layer_Delta",
            "Changes"
        ]
    );
    let sheet = wb.read_sheet("Changes").unwrap();
    let headers: Vec<_> = (1..=7).map(|c| string(&sheet, 1, c)).collect();
    assert_eq!(
        headers,
        ["Cluster", "Kind", "Layer", "Old", "New", "X", "Y"]
    );
    assert_eq!(sheet.max_row, 3);
    let words = |row| [2, 3, 4, 5].map(|col| string(&sheet, row, col));
    assert_eq!(words(2), ["DIM", "치수", "3000", "3200"]);
    assert_eq!(
        [1, 6, 7].map(|c| number(&sheet, 2, c)),
        [2.0, 1600.5, -20.0]
    );
    assert_eq!(string(&sheet, 3, 2), "TXT");
    assert_eq!(string(&sheet, 3, 5), "=D13@150");
    let header = wb.cell_style("Changes", CellCoord::new(1, 1).unwrap());
    assert!(header.unwrap().font.bold);
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn existing_non_workbook_is_not_overwritten() {
    let dir = out_dir("refuse");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("plan.dxf");
    std::fs::write(&path, "drawing").unwrap();
    assert!(write_takeoff_xlsx(&takeoff(PIER), None, &path).is_err());
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "drawing");
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn outermost_closed_area_keeps_partial_overlaps_and_equal_squares() {
    let rect = |x0: f64, y0: f64, x1: f64, y1: f64| {
        poly(
            &[(x0, y0, 0.0), (x1, y0, 0.0), (x1, y1, 0.0), (x0, y1, 0.0)],
            true,
        )
    };
    let area_of = |shapes: Vec<EntityKind>| {
        let entities = shapes
            .into_iter()
            .enumerate()
            .map(|(i, k)| entity(100 + i as u64, "A", k))
            .collect();
        layer(&synthetic(vec![], entities), "A").closed_polyline_area
    };

    // 6x6 strictly inside 10x10 -> 100.
    assert_close(
        area_of(vec![rect(0.0, 0.0, 10.0, 10.0), rect(2.0, 2.0, 8.0, 8.0)]),
        100.0,
        1e-6,
    );
    // 6x6 partially overlapping 10x10 -> 136 (not dropped as nested).
    assert_close(
        area_of(vec![rect(0.0, 0.0, 10.0, 10.0), rect(6.0, 2.0, 12.0, 8.0)]),
        136.0,
        1e-6,
    );
    // Two equal 10x10 squares overlapping horizontally by 6 -> 200.
    assert_close(
        area_of(vec![rect(0.0, 0.0, 10.0, 10.0), rect(4.0, 0.0, 14.0, 10.0)]),
        200.0,
        1e-6,
    );
    // Concave L-shape (10x10 minus 5x5 top-right notch, area 75) + 4x4 straddling the notch -> 91.
    let l_shape = poly(
        &[
            (0.0, 0.0, 0.0),
            (10.0, 0.0, 0.0),
            (10.0, 5.0, 0.0),
            (5.0, 5.0, 0.0),
            (5.0, 10.0, 0.0),
            (0.0, 10.0, 0.0),
        ],
        true,
    );
    assert_close(area_of(vec![l_shape, rect(3.0, 3.0, 7.0, 7.0)]), 91.0, 1e-6);

    // U-notch (area 92) + rectangle (1,2)-(9,10) (area 64) bridging across the notch vertices -> 156.
    let u_shape = poly(
        &[
            (0.0, 0.0, 0.0),
            (10.0, 0.0, 0.0),
            (10.0, 10.0, 0.0),
            (8.0, 10.0, 0.0),
            (8.0, 6.0, 0.0),
            (6.0, 6.0, 0.0),
            (6.0, 10.0, 0.0),
            (0.0, 10.0, 0.0),
        ],
        true,
    );
    assert_close(
        area_of(vec![u_shape, rect(1.0, 2.0, 9.0, 10.0)]),
        156.0,
        1e-6,
    );

    // Near-tangent concentric circles: outer R=1000 @(0,0), inner R=950 @(0,49) -> 49 + 950 = 999 <= 1000 (nested).
    let outer_c = EntityKind::Circle {
        center: Point::new(0.0, 0.0),
        radius: 1000.0,
    };
    let inner_c = EntityKind::Circle {
        center: Point::new(0.0, 49.0),
        radius: 950.0,
    };
    let poking_c = EntityKind::Circle {
        center: Point::new(0.0, 51.0),
        radius: 950.0,
    };
    assert_close(
        area_of(vec![outer_c.clone(), inner_c]),
        std::f64::consts::PI * 1000.0 * 1000.0,
        1e-2,
    );
    // 51 + 950 = 1001 > 1000 -> pokes outside, so both circles count.
    assert_close(
        area_of(vec![outer_c, poking_c]),
        std::f64::consts::PI * (1000.0 * 1000.0 + 950.0 * 950.0),
        1e-2,
    );
}

#[test]
fn in_unit_converts_mm_takeoff_and_delta_to_meters_without_negative_zero() {
    let old = takeoff("fixtures/local/demo-office-rev1.dxf");
    let new = takeoff("fixtures/local/demo-office-rev2.dxf");
    assert_eq!(new.out_unit, Unit::Millimeters);
    for row in &new.layers {
        assert!(
            !row.closed_polyline_area.is_sign_negative(),
            "negative zero on {}",
            row.layer
        );
    }
    let meters = new.in_unit(Unit::Meters);
    assert_eq!(meters.input_unit, Unit::Millimeters);
    assert_eq!(meters.out_unit, Unit::Meters);
    let wall = meters.layers.iter().find(|r| r.layer == "A-WALL").unwrap();
    assert_close(wall.total_length, 103.2, 1e-6);
    assert_close(wall.total_area, 96.0, 1e-6);

    let delta_m = diff_takeoff(&old, &new).in_unit(Unit::Meters);
    assert_eq!(delta_m.out_unit, Unit::Meters);
    let wall_d = delta_m.layers.iter().find(|r| r.layer == "A-WALL").unwrap();
    assert_close(wall_d.new_area, 96.0, 1e-6);
}

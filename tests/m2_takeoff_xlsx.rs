//! M2 quantity takeoff ground truth and XLSX round-trip tests.

use std::path::{Path, PathBuf};

use bitefoundry_xlsx::{CellCoord, CellValue, SheetGridData, XlsxWorkbook};
use cad::load::load_drawing;
use cad::model::{BlockDef, CadEntity, Drawing, EntityKind, RawStyle, Unit};
use cad::spatial::{Affine2d, Point, index_drawing};
use cad::takeoff::{
    LayerTakeoffRow, TakeoffOptions, TakeoffReport, compute_takeoff, diff_takeoff,
    write_takeoff_xlsx,
};
use smol_str::SmolStr;

const PIER: &str = "fixtures/local/sample-bridge-pier.dxf";
const GROUND: &str = "fixtures/open/contoso-cc0/Ground.dwg";
const LEVEL_2: &str = "fixtures/open/contoso-cc0/Level_2.dwg";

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
            "Polyline/Shape Area (m^2)",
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

    let style = |row, col| {
        let coord = CellCoord::new(row, col).unwrap();
        wb.cell_style("Layers_Length_Area", coord).unwrap()
    };
    assert!(style(1, 1).font.bold && style(total, 1).font.bold);
    assert!(!style(outline, 1).font.bold);
    assert_eq!(style(outline, 2).num_fmt.as_deref(), Some("#,##0"));
    assert_eq!(style(total, 3).num_fmt.as_deref(), Some("#,##0.000"));

    let blocks = wb.read_sheet("Blocks").unwrap();
    assert_eq!(
        number(&blocks, row_of(&blocks, 1, "TOTAL"), 3),
        report.total_block_instances as f64
    );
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
        ["Summary", "Blocks", "Layers_Length_Area", "Summary_Delta"]
    );
    let sheet = wb.read_sheet("Summary_Delta").unwrap();
    assert!(!delta.blocks.is_empty() && !delta.layers.is_empty());
    for (row, b) in (2..).zip(&delta.blocks) {
        assert_eq!(string(&sheet, row, 1), b.block_name);
        assert_eq!(string(&sheet, row, 2), b.layer);
        assert_eq!(number(&sheet, row, 5), b.delta as f64);
    }
    for (row, l) in (2..).zip(&delta.layers) {
        assert_eq!(string(&sheet, row, 7), l.layer);
        assert_eq!(number(&sheet, row, 10), l.delta_length);
        assert_eq!(number(&sheet, row, 13), l.delta_area);
    }
    let block_total = row_of(&sheet, 1, "TOTAL");
    assert_eq!(block_total as usize, delta.blocks.len() + 2);
    assert_eq!(
        number(&sheet, block_total, 5),
        delta.delta_block_instances as f64
    );
    let layer_total = row_of(&sheet, 7, "TOTAL");
    assert_eq!(layer_total as usize, delta.layers.len() + 2);
    assert_eq!(number(&sheet, layer_total, 10), delta.delta_length);
    assert_eq!(number(&sheet, layer_total, 13), delta.delta_area);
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

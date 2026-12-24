//! Quantity takeoff / BOM aggregation (per-block counts, per-layer lengths & areas)
//! and 3-phase `bitefoundry-xlsx v0.20.3` workbook export.
//!
//! Implemented by M2 Worker 4 (`M2-Takeoff-Xlsx`).

use std::collections::BTreeMap;
use std::path::Path;

use anyhow::{Context, Result};
use bitefoundry_xlsx::{
    AxisEdit, BorderEdge, BorderLineStyle, CalcDiff, CellCoord, CellRange, EditOptions, EditValue,
    PaneEdit, PatchField, SheetEdit, StyleColor, StylePatch, XlsxEdit, XlsxWorkbook,
};
use serde::{Deserialize, Serialize};
use smol_str::SmolStr;

use crate::geom;
use crate::model::{Drawing, EntityKind, Unit};
use crate::spatial::{walk_all_inserts, walk_all_leaves};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TakeoffOptions {
    /// Target output unit for lengths (`out_unit`) and areas (`out_unit^2`).
    /// When `None`, uses `drawing.unit`.
    pub out_unit: Option<Unit>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BlockCountRow {
    pub block_name: SmolStr,
    pub layer: SmolStr,
    pub count: usize,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LayerTakeoffRow {
    pub layer: SmolStr,
    pub entity_count: usize,
    pub total_length: f64,
    pub closed_polyline_area: f64,
    pub hatch_area: f64,
    pub total_area: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TakeoffReport {
    pub file: String,
    pub input_unit: Unit,
    pub unit_assumed: bool,
    pub out_unit: Unit,
    pub blocks: Vec<BlockCountRow>,
    pub layers: Vec<LayerTakeoffRow>,
    pub total_block_instances: usize,
    pub total_length: f64,
    pub total_area: f64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BlockDeltaRow {
    pub block_name: SmolStr,
    pub layer: SmolStr,
    pub old_count: usize,
    pub new_count: usize,
    pub delta: i64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LayerDeltaRow {
    pub layer: SmolStr,
    pub old_length: f64,
    pub new_length: f64,
    pub delta_length: f64,
    pub old_area: f64,
    pub new_area: f64,
    pub delta_area: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TakeoffDiff {
    pub old_file: String,
    pub new_file: String,
    pub out_unit: Unit,
    pub blocks: Vec<BlockDeltaRow>,
    pub layers: Vec<LayerDeltaRow>,
    pub delta_block_instances: i64,
    pub delta_length: f64,
    pub delta_area: f64,
}

/// Compute quantity takeoff for an indexed [`Drawing`].
pub fn compute_takeoff(drawing: &Drawing, opts: TakeoffOptions) -> TakeoffReport {
    let out_unit = opts.out_unit.unwrap_or(drawing.unit);
    let lin_scale = drawing.unit.scale_to(out_unit);
    let area_scale = lin_scale * lin_scale;

    let mut counts: BTreeMap<(SmolStr, SmolStr), usize> = BTreeMap::new();
    walk_all_inserts(drawing, &mut |name, style, placements| {
        *counts
            .entry((SmolStr::new(name), style.layer.clone()))
            .or_default() += placements;
    });
    let blocks: Vec<BlockCountRow> = counts
        .into_iter()
        .map(|((block_name, layer), count)| BlockCountRow {
            block_name,
            layer,
            count,
        })
        .collect();

    let mut by_layer: BTreeMap<SmolStr, LayerTakeoffRow> = BTreeMap::new();
    walk_all_leaves(drawing, &mut |leaf| {
        let kind = &leaf.entity.kind;
        let area = geom::entity_closed_area(kind, leaf.xform) * area_scale;
        let row = by_layer
            .entry(leaf.style.layer)
            .or_insert_with_key(|layer| LayerTakeoffRow {
                layer: layer.clone(),
                entity_count: 0,
                total_length: 0.0,
                closed_polyline_area: 0.0,
                hatch_area: 0.0,
                total_area: 0.0,
            });
        row.entity_count += 1;
        row.total_length += geom::entity_length(kind, leaf.xform) * lin_scale;
        if matches!(kind, EntityKind::Hatch { .. }) {
            row.hatch_area += area;
        } else {
            row.closed_polyline_area += area;
        }
    });
    let mut layers: Vec<LayerTakeoffRow> = by_layer.into_values().collect();
    for row in &mut layers {
        row.total_area = row.closed_polyline_area + row.hatch_area;
    }

    TakeoffReport {
        file: drawing.source_path.display().to_string(),
        input_unit: drawing.unit,
        unit_assumed: drawing.unit_assumed,
        out_unit,
        total_block_instances: blocks.iter().map(|b| b.count).sum(),
        total_length: layers.iter().map(|l| l.total_length).sum(),
        total_area: layers.iter().map(|l| l.total_area).sum(),
        blocks,
        layers,
    }
}

/// Compute quantity delta between two takeoff reports (converting `old` to `new.out_unit` if needed).
pub fn diff_takeoff(old: &TakeoffReport, new: &TakeoffReport) -> TakeoffDiff {
    let lin_scale = old.out_unit.scale_to(new.out_unit);
    let area_scale = lin_scale * lin_scale;

    let mut counts: BTreeMap<(&SmolStr, &SmolStr), (usize, usize)> = BTreeMap::new();
    for b in &old.blocks {
        counts.entry((&b.block_name, &b.layer)).or_default().0 = b.count;
    }
    for b in &new.blocks {
        counts.entry((&b.block_name, &b.layer)).or_default().1 = b.count;
    }

    // `(length, area)` of the old and new side.
    type Quantities = (f64, f64);
    let mut quantities: BTreeMap<&SmolStr, (Quantities, Quantities)> = BTreeMap::new();
    for l in &old.layers {
        quantities.entry(&l.layer).or_default().0 =
            (l.total_length * lin_scale, l.total_area * area_scale);
    }
    for l in &new.layers {
        quantities.entry(&l.layer).or_default().1 = (l.total_length, l.total_area);
    }

    TakeoffDiff {
        old_file: old.file.clone(),
        new_file: new.file.clone(),
        out_unit: new.out_unit,
        blocks: counts
            .into_iter()
            .map(
                |((block_name, layer), (old_count, new_count))| BlockDeltaRow {
                    block_name: block_name.clone(),
                    layer: layer.clone(),
                    old_count,
                    new_count,
                    delta: new_count as i64 - old_count as i64,
                },
            )
            .collect(),
        layers: quantities
            .into_iter()
            .map(
                |(layer, ((old_length, old_area), (new_length, new_area)))| LayerDeltaRow {
                    layer: layer.clone(),
                    old_length,
                    new_length,
                    delta_length: new_length - old_length,
                    old_area,
                    new_area,
                    delta_area: new_area - old_area,
                },
            )
            .collect(),
        delta_block_instances: new.total_block_instances as i64 - old.total_block_instances as i64,
        delta_length: new.total_length - old.total_length * lin_scale,
        delta_area: new.total_area - old.total_area * area_scale,
    }
}

const SUMMARY_ID: u32 = 1;
const BLOCKS_ID: u32 = 2;
const LAYERS_ID: u32 = 3;
const DELTA_ID: u32 = 4;

const COUNT_FMT: &str = "#,##0";
const QUANTITY_FMT: &str = "#,##0.000";
const NAME_WIDTH: f64 = 32.0;
const NUMBER_WIDTH: f64 = 20.0;

/// One table with its header on row 1; the TOTAL row, when present, is the last of `rows`.
struct Table {
    sheet_id: u32,
    first_col: u32,
    cols: Vec<Column>,
    rows: Vec<Vec<EditValue>>,
    has_total: bool,
}

struct Column {
    header: String,
    width: f64,
    num_fmt: Option<&'static str>,
}

fn name_col(header: &str) -> Column {
    Column {
        header: header.to_owned(),
        width: NAME_WIDTH,
        num_fmt: None,
    }
}

fn number_col(header: impl Into<String>, num_fmt: &'static str) -> Column {
    Column {
        header: header.into(),
        width: NUMBER_WIDTH,
        num_fmt: Some(num_fmt),
    }
}

fn text(s: &str) -> EditValue {
    EditValue::Text(s.to_owned())
}

fn int(n: usize) -> EditValue {
    EditValue::Number(n as f64)
}

fn range(row0: u32, col0: u32, row1: u32, col1: u32) -> CellRange {
    CellRange {
        start: CellCoord {
            row: row0,
            col: col0,
        },
        end: CellCoord {
            row: row1,
            col: col1,
        },
    }
}

impl Table {
    fn last_row(&self) -> u32 {
        self.rows.len() as u32 + 1
    }

    fn last_col(&self) -> u32 {
        self.first_col + self.cols.len() as u32 - 1
    }

    fn push_values(self, edits: &mut Vec<XlsxEdit>) {
        let header = self
            .cols
            .into_iter()
            .map(|c| EditValue::Text(c.header))
            .collect();
        for (row, values) in (1..).zip(std::iter::once(header).chain(self.rows)) {
            for (col, value) in (self.first_col..).zip(values) {
                edits.push(XlsxEdit::Set {
                    sheet_id: self.sheet_id,
                    coord: CellCoord { row, col },
                    value,
                });
            }
        }
    }

    fn push_formats(&self, edits: &mut Vec<XlsxEdit>) {
        let sheet_id = self.sheet_id;
        let (first_col, last_col, last_row) = (self.first_col, self.last_col(), self.last_row());
        edits.push(XlsxEdit::Format {
            sheet_id,
            range: range(1, first_col, 1, last_col),
            patch: StylePatch {
                bold: PatchField::Set(true),
                fill_color: PatchField::Set(StyleColor::Rgb("FFDDEBF7".to_owned())),
                border_bottom: PatchField::Set(thin_edge()),
                ..StylePatch::default()
            },
        });
        for (col, column) in (first_col..).zip(&self.cols) {
            edits.push(XlsxEdit::Columns(AxisEdit::Resize {
                sheet_id,
                start: col,
                end: col,
                size: column.width,
            }));
            if let Some(num_fmt) = column.num_fmt {
                edits.push(num_format(sheet_id, range(2, col, last_row, col), num_fmt));
            }
        }
        if self.has_total {
            edits.push(XlsxEdit::Format {
                sheet_id,
                range: range(last_row, first_col, last_row, last_col),
                patch: StylePatch {
                    bold: PatchField::Set(true),
                    border_top: PatchField::Set(thin_edge()),
                    border_bottom: PatchField::Set(thin_edge()),
                    ..StylePatch::default()
                },
            });
        }
    }
}

fn thin_edge() -> BorderEdge {
    BorderEdge {
        style: BorderLineStyle::Thin,
        color: None,
    }
}

fn num_format(sheet_id: u32, range: CellRange, num_fmt: &str) -> XlsxEdit {
    XlsxEdit::Format {
        sheet_id,
        range,
        patch: StylePatch {
            num_fmt: PatchField::Set(num_fmt.to_owned()),
            ..StylePatch::default()
        },
    }
}

fn summary_table(report: &TakeoffReport) -> Table {
    let unit = report.out_unit.short_name();
    let unique_blocks = report
        .blocks
        .chunk_by(|a, b| a.block_name == b.block_name)
        .count();
    let row = |label: &str, value: EditValue| vec![text(label), value];
    Table {
        sheet_id: SUMMARY_ID,
        first_col: 1,
        cols: vec![
            name_col("Item"),
            Column {
                width: 48.0,
                ..name_col("Value")
            },
        ],
        rows: vec![
            row("File", text(&report.file)),
            row("Input Unit", text(report.input_unit.short_name())),
            row(
                "Unit Assumed",
                text(if report.unit_assumed { "Yes" } else { "No" }),
            ),
            row("Output Unit", text(unit)),
            row("Total Block Instances", int(report.total_block_instances)),
            row(
                &format!("Total Length ({unit})"),
                EditValue::Number(report.total_length),
            ),
            row(
                &format!("Total Area ({unit}^2)"),
                EditValue::Number(report.total_area),
            ),
            row("Unique Blocks", int(unique_blocks)),
            row("Active Layers", int(report.layers.len())),
        ],
        has_total: false,
    }
}

fn blocks_table(report: &TakeoffReport) -> Table {
    let mut rows: Vec<_> = report
        .blocks
        .iter()
        .map(|b| vec![text(&b.block_name), text(&b.layer), int(b.count)])
        .collect();
    rows.push(vec![
        text("TOTAL"),
        text(""),
        int(report.total_block_instances),
    ]);
    Table {
        sheet_id: BLOCKS_ID,
        first_col: 1,
        cols: vec![
            name_col("Block Name"),
            name_col("Layer"),
            number_col("Count", COUNT_FMT),
        ],
        rows,
        has_total: true,
    }
}

fn layers_table(report: &TakeoffReport) -> Table {
    let unit = report.out_unit.short_name();
    let row = |label: &str, entities: usize, quantities: [f64; 4]| {
        let mut row = vec![text(label), int(entities)];
        row.extend(quantities.map(EditValue::Number));
        row
    };
    let layers = &report.layers;
    let mut rows: Vec<_> = layers
        .iter()
        .map(|l| {
            let quantities = [
                l.total_length,
                l.closed_polyline_area,
                l.hatch_area,
                l.total_area,
            ];
            row(&l.layer, l.entity_count, quantities)
        })
        .collect();
    rows.push(row(
        "TOTAL",
        layers.iter().map(|l| l.entity_count).sum(),
        [
            report.total_length,
            layers.iter().map(|l| l.closed_polyline_area).sum(),
            layers.iter().map(|l| l.hatch_area).sum(),
            report.total_area,
        ],
    ));
    Table {
        sheet_id: LAYERS_ID,
        first_col: 1,
        cols: vec![
            name_col("Layer"),
            number_col("Entities", COUNT_FMT),
            number_col(format!("Length ({unit})"), QUANTITY_FMT),
            Column {
                width: 28.0,
                ..number_col(format!("Polyline/Shape Area ({unit}^2)"), QUANTITY_FMT)
            },
            number_col(format!("Hatch Area ({unit}^2)"), QUANTITY_FMT),
            number_col(format!("Total Area ({unit}^2)"), QUANTITY_FMT),
        ],
        rows,
        has_total: true,
    }
}

/// Block and layer deltas side by side, so one frozen header row serves both.
fn delta_tables(delta: &TakeoffDiff) -> [Table; 2] {
    let unit = delta.out_unit.short_name();
    let mut block_rows: Vec<_> = delta
        .blocks
        .iter()
        .map(|b| {
            vec![
                text(&b.block_name),
                text(&b.layer),
                int(b.old_count),
                int(b.new_count),
                EditValue::Number(b.delta as f64),
            ]
        })
        .collect();
    block_rows.push(vec![
        text("TOTAL"),
        text(""),
        int(delta.blocks.iter().map(|b| b.old_count).sum()),
        int(delta.blocks.iter().map(|b| b.new_count).sum()),
        EditValue::Number(delta.delta_block_instances as f64),
    ]);
    let blocks = Table {
        sheet_id: DELTA_ID,
        first_col: 1,
        cols: vec![
            name_col("Block"),
            name_col("Layer"),
            number_col("Old", COUNT_FMT),
            number_col("New", COUNT_FMT),
            number_col("Delta", COUNT_FMT),
        ],
        rows: block_rows,
        has_total: true,
    };

    let row = |label: &str, quantities: [f64; 6]| {
        let mut row = vec![text(label)];
        row.extend(quantities.map(EditValue::Number));
        row
    };
    let layers = &delta.layers;
    let mut layer_rows: Vec<_> = layers
        .iter()
        .map(|l| {
            let quantities = [
                l.old_length,
                l.new_length,
                l.delta_length,
                l.old_area,
                l.new_area,
                l.delta_area,
            ];
            row(&l.layer, quantities)
        })
        .collect();
    layer_rows.push(row(
        "TOTAL",
        [
            layers.iter().map(|l| l.old_length).sum(),
            layers.iter().map(|l| l.new_length).sum(),
            delta.delta_length,
            layers.iter().map(|l| l.old_area).sum(),
            layers.iter().map(|l| l.new_area).sum(),
            delta.delta_area,
        ],
    ));
    let quantity_col =
        |name: &str, unit: &str| number_col(format!("{name} ({unit})"), QUANTITY_FMT);
    let area_unit = format!("{unit}^2");
    let layers = Table {
        sheet_id: DELTA_ID,
        first_col: blocks.last_col() + 2,
        cols: vec![
            name_col("Layer"),
            quantity_col("Old Len", unit),
            quantity_col("New Len", unit),
            quantity_col("Delta Len", unit),
            quantity_col("Old Area", &area_unit),
            quantity_col("New Area", &area_unit),
            quantity_col("Delta Area", &area_unit),
        ],
        rows: layer_rows,
        has_total: true,
    };
    [blocks, layers]
}

/// Write a styled `.xlsx` workbook via `bitefoundry-xlsx v0.20.3` 3-phase batching.
/// Produces 3 sheets (`Summary`, `Blocks`, `Layers_Length_Area`) or 4 sheets (`Summary_Delta`)
/// when `delta` is `Some`. An existing `dst` is replaced only if it is a readable workbook.
pub fn write_takeoff_xlsx(
    report: &TakeoffReport,
    delta: Option<&TakeoffDiff>,
    dst: &Path,
) -> Result<()> {
    if dst.exists() {
        XlsxWorkbook::open(dst).with_context(|| {
            format!(
                "not overwriting {}: it is not a readable .xlsx workbook",
                dst.display()
            )
        })?;
    } else if let Some(parent) = dst.parent() {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("cannot create directory {}", parent.display()))?;
    }

    let mut tables = vec![
        summary_table(report),
        blocks_table(report),
        layers_table(report),
    ];
    let mut structure = vec![
        XlsxEdit::Sheet(SheetEdit::Rename {
            sheet_id: SUMMARY_ID,
            new_name: "Summary".to_owned(),
        }),
        add_sheet("Blocks", BLOCKS_ID),
        add_sheet("Layers_Length_Area", LAYERS_ID),
    ];
    if let Some(delta) = delta {
        tables.extend(delta_tables(delta));
        structure.push(add_sheet("Summary_Delta", DELTA_ID));
    }

    let mut styling = Vec::new();
    for table in &tables {
        table.push_formats(&mut styling);
    }
    // The Summary value column mixes text, counts, and quantities.
    styling.extend([
        num_format(SUMMARY_ID, range(6, 2, 6, 2), COUNT_FMT),
        num_format(SUMMARY_ID, range(7, 2, 8, 2), QUANTITY_FMT),
        num_format(SUMMARY_ID, range(9, 2, 10, 2), COUNT_FMT),
    ]);
    for sheet_id in BLOCKS_ID..=structure.len() as u32 {
        styling.push(XlsxEdit::Freeze(PaneEdit::Freeze {
            sheet_id,
            rows: 1,
            cols: 0,
        }));
    }
    let mut values = Vec::new();
    for table in tables {
        table.push_values(&mut values);
    }

    let opts = EditOptions::default();
    let mut workbook = XlsxWorkbook::create_blank()?;
    workbook.apply_in_memory(&structure, &CalcDiff::default(), opts)?;
    workbook.apply_in_memory(&values, &CalcDiff::default(), opts)?;
    workbook
        .apply_edits_save(dst, &styling, opts)
        .with_context(|| format!("cannot save {}", dst.display()))?;
    Ok(())
}

fn add_sheet(name: &str, sheet_id: u32) -> XlsxEdit {
    XlsxEdit::Sheet(SheetEdit::Add {
        name: name.to_owned(),
        after_sheet_id: None,
        sheet_id: Some(sheet_id),
    })
}

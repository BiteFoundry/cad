//! Block attributes of a drawing or a whole folder, one table and one `.xlsx` sheet per block name.

use std::collections::{BTreeMap, BTreeSet, HashSet};
#[cfg(not(target_arch = "wasm32"))]
use std::path::Path;

#[cfg(not(target_arch = "wasm32"))]
use anyhow::Context;
use anyhow::Result;
use bitefoundry_xlsx::{
    AxisEdit, BorderEdge, BorderLineStyle, CalcDiff, CellCoord, CellRange, EditOptions, EditValue,
    PaneEdit, PatchField, SheetEdit, StyleColor, StylePatch, XlsxEdit, XlsxWorkbook,
};
use serde::{Deserialize, Serialize};
use smol_str::SmolStr;

#[cfg(not(target_arch = "wasm32"))]
use crate::batch::{collect_cad_files, display_name, map_cad_files};
#[cfg(not(target_arch = "wasm32"))]
use crate::model::Unit;
use crate::model::{AttrInstance, Drawing, FileError};
use crate::report::ReportLang;

/// One `INSERT` with attributes.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AttrRow {
    pub file: String,
    pub layout: SmolStr,
    pub block_name: SmolStr,
    pub layer: SmolStr,
    /// Uppercase hex handle of the `INSERT`.
    pub handle: String,
    pub x: f64,
    pub y: f64,
    pub values: BTreeMap<SmolStr, SmolStr>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BlockAttrSheet {
    pub block_name: SmolStr,
    /// Every tag used by `rows`, sorted.
    pub tags: Vec<SmolStr>,
    pub rows: Vec<AttrRow>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AttrsReport {
    /// Drawings found, including those listed in `errors`.
    pub files_scanned: usize,
    pub sheets: Vec<BlockAttrSheet>,
    pub errors: Vec<FileError>,
}

/// Collect the block attributes of the drawing at `path`, or of every drawing below it. Files are
/// named relative to a folder `path`.
#[cfg(not(target_arch = "wasm32"))]
pub fn extract_attrs(path: &Path, input_unit: Option<Unit>) -> Result<AttrsReport> {
    let files = collect_cad_files(path)?;
    let base = path.is_dir().then_some(path);
    let (rows, mut errors) = map_cad_files(&files, input_unit, |file, drawing| {
        drawing_attr_rows(&display_name(file, base), drawing)
    });
    for error in &mut errors {
        error.file = display_name(Path::new(&error.file), base);
    }
    let rows = rows.into_iter().flatten().collect();
    Ok(group_attr_rows(files.len(), rows, errors))
}

/// The attributed `INSERT`s of a loaded drawing, in file order, under the name `file_label`.
pub fn drawing_attr_rows(file_label: &str, drawing: &Drawing) -> Vec<AttrRow> {
    let row = |a: &AttrInstance| AttrRow {
        file: file_label.to_owned(),
        layout: a.layout.clone(),
        block_name: a.block_name.clone(),
        layer: a.layer.clone(),
        handle: format!("{:X}", a.handle),
        x: a.pos.x,
        y: a.pos.y,
        values: a.values.iter().cloned().collect(),
    };
    drawing.attrs.iter().map(row).collect()
}

/// The block attributes of one loaded drawing, under the name `file_label`.
pub fn attrs_from_drawing(file_label: &str, drawing: &Drawing) -> AttrsReport {
    group_attr_rows(1, drawing_attr_rows(file_label, drawing), Vec::new())
}

/// One sheet per block name, its rows sorted by file, layout, and handle.
pub fn group_attr_rows(
    files_scanned: usize,
    rows: Vec<AttrRow>,
    errors: Vec<FileError>,
) -> AttrsReport {
    let mut by_block: BTreeMap<SmolStr, Vec<AttrRow>> = BTreeMap::new();
    for row in rows {
        by_block
            .entry(row.block_name.clone())
            .or_default()
            .push(row);
    }
    let sheets = by_block
        .into_iter()
        .map(|(block_name, mut rows)| {
            rows.sort_by(|a, b| {
                (&a.file, &a.layout, &a.handle).cmp(&(&b.file, &b.layout, &b.handle))
            });
            let tags: BTreeSet<&SmolStr> = rows.iter().flat_map(|r| r.values.keys()).collect();
            BlockAttrSheet {
                block_name,
                tags: tags.into_iter().cloned().collect(),
                rows,
            }
        })
        .collect();
    AttrsReport {
        files_scanned,
        sheets,
        errors,
    }
}

/// Fixed columns (EN, KO, width); one column per tag follows.
const COLUMNS: [(&str, &str, f64); 7] = [
    ("File", "파일", 40.0),
    ("Layout", "배치", 16.0),
    ("Block", "블록", 28.0),
    ("Layer", "레이어", 24.0),
    ("Handle", "핸들", 12.0),
    ("X", "X", 16.0),
    ("Y", "Y", 16.0),
];
const TAG_WIDTH: f64 = 24.0;

/// Write one sheet per block. An existing `dst` is replaced only if it is a readable workbook.
#[cfg(not(target_arch = "wasm32"))]
pub fn write_attrs_xlsx(report: &AttrsReport, dst: &Path) -> Result<()> {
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
    let (workbook, styling) = attrs_workbook(report, ReportLang::En)?;
    workbook
        .apply_edits_save(dst, &styling, EditOptions::default())
        .with_context(|| format!("cannot save {}", dst.display()))?;
    Ok(())
}

/// [`write_attrs_xlsx`] as the bytes of the workbook, labelled in English.
pub fn attrs_xlsx_bytes(report: &AttrsReport) -> Result<Vec<u8>> {
    attrs_xlsx_bytes_with_lang(report, ReportLang::En)
}

/// [`write_attrs_xlsx`] as the bytes of the workbook, with fixed headers labelled in `lang`.
pub fn attrs_xlsx_bytes_with_lang(report: &AttrsReport, lang: ReportLang) -> Result<Vec<u8>> {
    let (workbook, styling) = attrs_workbook(report, lang)?;
    let (bytes, _) = workbook.apply_edits_bytes(&styling, EditOptions::default())?;
    Ok(bytes)
}

/// The workbook with its sheets and values, and the styling edits that finish it.
fn attrs_workbook(report: &AttrsReport, lang: ReportLang) -> Result<(XlsxWorkbook, Vec<XlsxEdit>)> {
    let no_attributes = [BlockAttrSheet {
        block_name: SmolStr::new_static("Attributes"),
        tags: Vec::new(),
        rows: Vec::new(),
    }];
    let sheets = if report.sheets.is_empty() {
        &no_attributes[..]
    } else {
        &report.sheets[..]
    };
    let (mut structure, mut values, mut styling) = (Vec::new(), Vec::new(), Vec::new());
    let mut used_names = HashSet::new();
    for (sheet_id, sheet) in (1..).zip(sheets) {
        let name = sheet_name(&sheet.block_name, &mut used_names);
        structure.push(XlsxEdit::Sheet(if sheet_id == 1 {
            SheetEdit::Rename {
                sheet_id,
                new_name: name,
            }
        } else {
            SheetEdit::Add {
                name,
                after_sheet_id: None,
                sheet_id: Some(sheet_id),
            }
        }));
        push_values(sheet_id, sheet, lang, &mut values);
        push_styling(sheet_id, sheet, &mut styling);
    }

    let opts = EditOptions::default();
    let mut workbook = XlsxWorkbook::create_blank()?;
    workbook.apply_in_memory(&structure, &CalcDiff::default(), opts)?;
    workbook.apply_in_memory(&values, &cached_empty(), opts)?;
    Ok((workbook, styling))
}

fn cached_empty() -> CalcDiff {
    CalcDiff::default()
}

fn push_values(sheet_id: u32, sheet: &BlockAttrSheet, lang: ReportLang, edits: &mut Vec<XlsxEdit>) {
    let text = |s: &str| EditValue::Text(s.to_owned());
    let mut push_row = |row: u32, cells: Vec<Option<EditValue>>| {
        for (col, value) in (1..).zip(cells) {
            edits.extend(value.map(|value| XlsxEdit::Set {
                sheet_id,
                coord: CellCoord { row, col },
                value,
            }));
        }
    };
    let fixed = COLUMNS.iter().map(|(en, ko, _)| lang.pick(en, ko));
    let header = fixed.chain(sheet.tags.iter().map(SmolStr::as_str));
    push_row(1, header.map(|h| Some(text(h))).collect());
    for (row, attrs) in (2..).zip(&sheet.rows) {
        let mut cells = vec![
            Some(text(&attrs.file)),
            Some(text(&attrs.layout)),
            Some(text(&attrs.block_name)),
            Some(text(&attrs.layer)),
            Some(text(&attrs.handle)),
            Some(EditValue::Number(attrs.x)),
            Some(EditValue::Number(attrs.y)),
        ];
        let tags = sheet.tags.iter();
        cells.extend(tags.map(|tag| attrs.values.get(tag).map(|value| text(value))));
        push_row(row, cells);
    }
}

fn push_styling(sheet_id: u32, sheet: &BlockAttrSheet, edits: &mut Vec<XlsxEdit>) {
    let format = |(row0, col0), (row1, col1), patch| XlsxEdit::Format {
        sheet_id,
        range: CellRange {
            start: CellCoord {
                row: row0,
                col: col0,
            },
            end: CellCoord {
                row: row1,
                col: col1,
            },
        },
        patch,
    };
    let widths = COLUMNS.iter().map(|(_, _, width)| *width);
    let widths = widths.chain(sheet.tags.iter().map(|_| TAG_WIDTH));
    for (col, size) in (1..).zip(widths) {
        edits.push(XlsxEdit::Columns(AxisEdit::Resize {
            sheet_id,
            start: col,
            end: col,
            size,
        }));
    }
    let header = StylePatch {
        bold: PatchField::Set(true),
        fill_color: PatchField::Set(StyleColor::Rgb("FFDDEBF7".to_owned())),
        border_bottom: PatchField::Set(BorderEdge {
            style: BorderLineStyle::Thin,
            color: None,
        }),
        ..StylePatch::default()
    };
    let last_col = (COLUMNS.len() + sheet.tags.len()) as u32;
    edits.push(format((1, 1), (1, last_col), header));
    if !sheet.rows.is_empty() {
        let coordinate = StylePatch {
            num_fmt: PatchField::Set("#,##0.000".to_owned()),
            ..StylePatch::default()
        };
        let last_row = sheet.rows.len() as u32 + 1;
        edits.push(format((2, 6), (last_row, 7), coordinate));
    }
    edits.push(XlsxEdit::Freeze(PaneEdit::Freeze {
        sheet_id,
        rows: 1,
        cols: 0,
    }));
}

/// A sheet name Excel accepts for `block`: no `\ / ? * [ ] :`, control character or outer `'`, at
/// most 31 characters, and unique in `used` (lowercase names taken so far) through a `_2`, `_3`,
/// ... suffix.
pub(crate) fn sheet_name(block: &str, used: &mut HashSet<String>) -> String {
    const MAX_CHARS: usize = 31;
    let unsafe_char = |c: char| c < ' ' || matches!(c, '\\' | '/' | '?' | '*' | '[' | ']' | ':');
    let clean = block.replace(unsafe_char, "_");
    let clean: String = clean.trim_matches('\'').chars().take(MAX_CHARS).collect();
    let clean = match clean.trim_end_matches('\'') {
        "" => "Block",
        clean => clean,
    };
    let mut name = clean.to_owned();
    let mut n = 2;
    while !used.insert(name.to_lowercase()) {
        let suffix = format!("_{n}");
        name = clean.chars().take(MAX_CHARS - suffix.len()).collect();
        name.push_str(&suffix);
        n += 1;
    }
    name
}

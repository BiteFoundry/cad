//! The sheets of a drawing (`cad sheets`): its Paper Space layouts, or the frames drawn side by
//! side in Model Space, each with the fields of its title block. They print as one PDF page per
//! sheet and list in a sheet register workbook.

#[cfg(not(target_arch = "wasm32"))]
use std::path::{Path, PathBuf};

#[cfg(not(target_arch = "wasm32"))]
use anyhow::Context;
use anyhow::{Result, ensure};
use bitefoundry_xlsx::EditValue;
use foldhash::{HashSet, HashSetExt};
use serde::{Deserialize, Serialize};
use smol_str::SmolStr;

#[cfg(not(target_arch = "wasm32"))]
use crate::batch::{display_name, map_cad_files};
use crate::model::{AttrInstance, Drawing, EntityKind, FileError, Unit};
use crate::pdf::{self, PdfOptions, Sheet, TextEngine};
use crate::report::ReportLang;
use crate::spatial::{Aabb, Point};
use crate::takeoff::{self, COUNT_FMT, Column, QUANTITY_FMT, Table, name_col, number_col, text};
use crate::workspace::file_name;

/// Words of a block name that say it draws a sheet frame or a title block.
const FRAME_WORDS: [&str; 12] = [
    "title",
    "border",
    "frame",
    "sheet",
    "a0",
    "a1",
    "a2",
    "a3",
    "a4",
    "도곽",
    "표제란",
    "양식",
];
/// The same, where the name runs them together with other letters.
const FRAME_NAME_PARTS: [&str; 4] = ["titleblock", "도곽", "표제란", "양식"];

/// Attribute tags of the sheet number, title, scale, revision, and date, in the order they are
/// looked for; letter case does not matter.
const FIELD_TAGS: [&[&str]; 5] = [
    &[
        "DWG_NO",
        "DWGNO",
        "SHEET_NO",
        "SHEET",
        "NO",
        "도면번호",
        "도번",
    ],
    &["TITLE", "DWG_NAME", "SHEET_NAME", "도면명", "제목"],
    &["SCALE", "축척"],
    &["REV", "REVISION", "개정"],
    &["DATE", "일자", "작성일"],
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SheetSource {
    /// A Paper Space layout.
    Layout,
    /// A frame or title block `INSERT` in Model Space.
    BlockFrame,
    /// A rectangle drawn around each sheet in Model Space.
    RectFrame,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DetectedSheet {
    /// From 1, in the order the sheets are read.
    pub index: usize,
    pub sheet_no: String,
    pub title: String,
    pub scale: String,
    pub rev: String,
    pub date: String,
    /// The layout of a [`SheetSource::Layout`] sheet, else `"Model"`.
    pub layout: SmolStr,
    pub source: SheetSource,
    /// In the coordinates of `layout`.
    pub bbox: Aabb,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SheetReport {
    pub file: String,
    pub unit: Unit,
    pub sheets: Vec<DetectedSheet>,
}

/// One sheet of one drawing of a folder.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FolderSheetRow {
    pub file: String,
    #[serde(flatten)]
    pub sheet: DetectedSheet,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FolderSheetReport {
    /// Drawings found, including those listed in `errors`.
    pub files_scanned: usize,
    pub rows: Vec<FolderSheetRow>,
    pub errors: Vec<FileError>,
}

impl From<SheetReport> for FolderSheetReport {
    fn from(report: SheetReport) -> Self {
        Self {
            files_scanned: 1,
            rows: rows_of(&report),
            errors: Vec::new(),
        }
    }
}

fn rows_of(report: &SheetReport) -> Vec<FolderSheetRow> {
    let row = |sheet: &DetectedSheet| FolderSheetRow {
        file: report.file.clone(),
        sheet: sheet.clone(),
    };
    report.sheets.iter().map(row).collect()
}

/// A sheet frame in Model Space, with the handle of the `INSERT` that draws it.
#[derive(Debug, Clone, Copy)]
struct Frame {
    bbox: Aabb,
    insert: Option<u64>,
}

/// Find the sheets of an indexed [`Drawing`]: the Paper Space layouts that hold something, then
/// the frames of Model Space in reading order. Frames are blocks named or built like a sheet
/// frame, or else, in a drawing without any drawn layout, rectangles; either kind counts only
/// when the frames together hold at least 90% of Model Space, so the walls of a floor plan are
/// not taken for sheets. A layout that only shows Model Space through viewports is left out when
/// Model Space has frames of its own.
pub fn detect_sheets(drawing: &Drawing) -> SheetReport {
    let layouts = drawing.layouts.iter().filter(|l| l.has_content());
    let has_drawn_layout = layouts.clone().any(|l| !l.entities.is_empty());
    let mut source = SheetSource::BlockFrame;
    let mut frames = block_frames(drawing);
    if frames.is_empty() && !has_drawn_layout {
        source = SheetSource::RectFrame;
        frames = rect_frames(drawing);
    }
    reading_order(&mut frames);

    let model = SmolStr::new_static("Model");
    let mut sheets = Vec::new();
    for layout in layouts.filter(|l| !l.entities.is_empty() || frames.is_empty()) {
        let attrs = drawing.attrs.iter().filter(|a| a.layout == layout.name);
        let fields = title_fields(attrs.collect(), None);
        let bbox = layout.bbox.unwrap_or(Aabb::EMPTY);
        let fallback = layout.name.to_string();
        sheets.push(sheet(
            fields,
            fallback,
            &layout.name,
            SheetSource::Layout,
            bbox,
        ));
    }
    for (n, frame) in frames.iter().enumerate() {
        let near = frame.bbox.expand(0.01 * frame.bbox.max_side());
        let attrs = drawing
            .attrs
            .iter()
            .filter(|a| a.layout == model && near.intersects(Aabb::from_point(a.pos)));
        let fields = title_fields(attrs.collect(), frame.insert);
        let fallback = format!("S-{:02}", n + 1);
        sheets.push(sheet(fields, fallback, &model, source, frame.bbox));
    }
    for (index, sheet) in (1..).zip(&mut sheets) {
        sheet.index = index;
    }
    SheetReport {
        file: drawing.source_path.display().to_string(),
        unit: drawing.unit,
        sheets,
    }
}

fn sheet(
    [sheet_no, title, scale, rev, date]: [String; 5],
    fallback_no: String,
    layout: &SmolStr,
    source: SheetSource,
    bbox: Aabb,
) -> DetectedSheet {
    DetectedSheet {
        index: 0,
        sheet_no: if sheet_no.is_empty() {
            fallback_no
        } else {
            sheet_no
        },
        title,
        scale,
        rev,
        date,
        layout: layout.clone(),
        source,
        bbox,
    }
}

/// Sheet number, title, scale, revision, and date. Each comes from the first block that has a tag
/// for it, even a blank one: the frame `INSERT` itself, then title blocks, then any other block.
fn title_fields(mut attrs: Vec<&AttrInstance>, frame_insert: Option<u64>) -> [String; 5] {
    attrs.sort_by_key(|a| {
        if frame_insert == Some(a.handle) {
            0
        } else if is_frame_name(&a.block_name) {
            1
        } else {
            2
        }
    });
    FIELD_TAGS.map(|tags| {
        let value_of = |a: &&AttrInstance| {
            let tagged = |tag: &&str| a.values.iter().find(|(t, _)| t.eq_ignore_ascii_case(tag));
            let (_, value) = tags.iter().find_map(tagged)?;
            Some(value.trim().to_owned())
        };
        attrs.iter().find_map(value_of).unwrap_or_default()
    })
}

fn is_frame_name(block_name: &str) -> bool {
    let name = block_name.to_lowercase();
    let mut words = name.split(|c: char| !c.is_alphanumeric());
    words.any(|word| FRAME_WORDS.contains(&word))
        || FRAME_NAME_PARTS.iter().any(|p| name.contains(p))
}

/// `inner` lies inside `outer`, or is equal to it.
fn contains(outer: Aabb, inner: Aabb) -> bool {
    !inner.is_empty()
        && inner.min_x >= outer.min_x
        && inner.max_x <= outer.max_x
        && inner.min_y >= outer.min_y
        && inner.max_y <= outer.max_y
}

fn overlaps(a: Aabb, b: Aabb) -> bool {
    a.min_x < b.max_x && b.min_x < a.max_x && a.min_y < b.max_y && b.min_y < a.max_y
}

/// Visit the Model Space entities that lie inside `rect`.
fn for_each_enclosed(drawing: &Drawing, rect: Aabb, visit: &mut impl FnMut(u32)) {
    drawing.bvh.query(rect, 0.0, &mut |i| {
        if contains(rect, drawing.entity_bboxes[i as usize]) {
            visit(i);
        }
    });
}

/// How many Model Space entities lie inside `rect`, not counting the one that draws it.
fn others_inside(drawing: &Drawing, rect: Aabb) -> usize {
    let mut inside = 0usize;
    for_each_enclosed(drawing, rect, &mut |_| inside += 1);
    inside.saturating_sub(1)
}

/// How many Model Space entities lie inside at least one of `rects`.
fn covered_model_entities(drawing: &Drawing, rects: &[Aabb]) -> usize {
    let mut covered = HashSet::new();
    for &rect in rects {
        for_each_enclosed(drawing, rect, &mut |i| {
            covered.insert(i);
        });
    }
    covered.len()
}

/// The outermost of `frames` when together they hold at least 90% of Model Space, else none.
fn accepted(drawing: &Drawing, frames: Vec<Frame>) -> Vec<Frame> {
    let is_nested = |(i, frame): (usize, &Frame)| {
        let holds = |(j, other): (usize, &Frame)| {
            j != i && contains(other.bbox, frame.bbox) && (other.bbox != frame.bbox || j < i)
        };
        frames.iter().enumerate().any(holds)
    };
    let outermost = frames.iter().enumerate().filter(|&f| !is_nested(f));
    let outermost: Vec<Frame> = outermost.map(|(_, frame)| *frame).collect();
    let rects: Vec<Aabb> = outermost.iter().map(|frame| frame.bbox).collect();
    let total = drawing.entity_bboxes.iter().filter(|b| !b.is_empty());
    if covered_model_entities(drawing, &rects) * 10 >= total.count() * 9 {
        outermost
    } else {
        Vec::new()
    }
}

/// A frame is between 1.15 and 3 times as long as it is high, or the other way round.
fn is_sheet_shaped(bbox: Aabb) -> bool {
    let (w, h) = (bbox.width(), bbox.height());
    (1.15..=3.0).contains(&(w.max(h) / w.min(h)))
}

/// An `INSERT` placed in Model Space that may draw a sheet frame.
struct Placed {
    block: u32,
    bbox: Aabb,
    handle: u64,
    /// Its name or its attributes make it a frame.
    is_frame: bool,
    /// At least two other entities lie inside it.
    holds_content: bool,
}

/// Frames drawn by an `INSERT` placed in Model Space: a block named like a frame, or one shaped
/// like a sheet that either has attributes or is placed at least twice, side by side at one size
/// with drawing content inside each.
fn block_frames(drawing: &Drawing) -> Vec<Frame> {
    let with_attrs: HashSet<u64> = drawing.attrs.iter().map(|a| a.handle).collect();
    let mut placed: Vec<Placed> = Vec::new();
    for (entity, &bbox) in drawing.entities.iter().zip(&drawing.entity_bboxes) {
        let EntityKind::Insert { block_idx, .. } = entity.kind else {
            continue;
        };
        let name = &drawing.blocks[block_idx as usize].name;
        let (w, h) = (bbox.width(), bbox.height());
        let has_size = w > 0.0 && h > 0.0 && w.is_finite() && h.is_finite();
        if !entity.visible || !has_size || name.starts_with("*D") || name.starts_with("*T") {
            continue;
        }
        let is_named = is_frame_name(name);
        if is_named || is_sheet_shaped(bbox) {
            let is_frame = is_named || with_attrs.contains(&entity.handle);
            placed.push(Placed {
                block: block_idx,
                bbox,
                handle: entity.handle,
                is_frame,
                holds_content: !is_frame && others_inside(drawing, bbox) >= 2,
            });
        }
    }
    let same_size = |a: f64, b: f64| (a - b).abs() <= 0.02 * a.max(b);
    let is_repeated = |p: &Placed| {
        let is_twin = |other: &Placed| {
            other.holds_content
                && other.block == p.block
                && !overlaps(other.bbox, p.bbox)
                && same_size(other.bbox.width(), p.bbox.width())
                && same_size(other.bbox.height(), p.bbox.height())
        };
        p.holds_content && placed.iter().any(is_twin)
    };
    let frames = placed.iter().filter(|p| p.is_frame || is_repeated(p));
    let frames = frames.map(|p| Frame {
        bbox: p.bbox,
        insert: Some(p.handle),
    });
    accepted(drawing, frames.collect())
}

/// The bounds of a closed polyline of four straight sides along the axes, within 0.001 rad.
fn rectangle(kind: &EntityKind) -> Option<Aabb> {
    let EntityKind::Polyline {
        verts,
        closed: true,
        ..
    } = kind
    else {
        return None;
    };
    let [a, b, c, d] = verts[..] else {
        return None;
    };
    let corners = [a.0, b.0, c.0, d.0];
    let is_along = |from: Point, to: Point, is_horizontal: bool| {
        let (dx, dy) = ((to.x - from.x).abs(), (to.y - from.y).abs());
        let (along, across) = if is_horizontal { (dx, dy) } else { (dy, dx) };
        along > 0.0 && across <= 1e-3 * along
    };
    let starts_horizontal = is_along(a.0, b.0, true);
    let is_rectangle = verts.iter().all(|v| v.1 == 0.0)
        && (0..4).all(|i| {
            let (from, to) = (corners[i], corners[(i + 1) % 4]);
            is_along(from, to, starts_horizontal == (i % 2 == 0))
        });
    Aabb::from_points(corners).filter(|_| is_rectangle)
}

/// Frames drawn as rectangles in Model Space: shaped like a sheet, with drawing content inside,
/// outermost, and apart from each other.
fn rect_frames(drawing: &Drawing) -> Vec<Frame> {
    let visible = drawing.entities.iter().filter(|e| e.visible);
    let rects = visible.filter_map(|e| rectangle(&e.kind));
    let holding = rects.filter(|&r| is_sheet_shaped(r) && others_inside(drawing, r) >= 2);
    let holding: Vec<Aabb> = holding.collect();
    let is_outermost = |&(i, rect): &(usize, &Aabb)| {
        let holds = |(j, other): (usize, &Aabb)| j != i && contains(*other, *rect);
        !holding.iter().enumerate().any(holds)
    };
    let outermost = holding.iter().enumerate().filter(is_outermost);
    let outermost: Vec<Aabb> = outermost.map(|(_, rect)| *rect).collect();
    let is_apart = |&(i, rect): &(usize, &Aabb)| {
        let crosses = |(j, other): (usize, &Aabb)| j != i && overlaps(*other, *rect);
        !outermost.iter().enumerate().any(crosses)
    };
    let apart = outermost.iter().enumerate().filter(is_apart);
    let frames = apart.map(|(_, &bbox)| Frame { bbox, insert: None });
    accepted(drawing, frames.collect())
}

/// Rows from top to bottom, and left to right within a row. Two frames are in one row when they
/// share at least half the height of the lower one.
fn reading_order(frames: &mut Vec<Frame>) {
    frames.sort_by(|a, b| b.bbox.max_y.total_cmp(&a.bbox.max_y));
    let mut rows: Vec<Vec<Frame>> = Vec::new();
    for frame in frames.drain(..) {
        let in_row = |first: &Frame| {
            let (a, b) = (first.bbox, frame.bbox);
            let shared = a.max_y.min(b.max_y) - a.min_y.max(b.min_y);
            shared >= 0.5 * a.height().min(b.height())
        };
        match rows.last_mut() {
            Some(row) if in_row(&row[0]) => row.push(frame),
            _ => rows.push(vec![frame]),
        }
    }
    for row in &mut rows {
        row.sort_by(|a, b| a.bbox.min_x.total_cmp(&b.bbox.min_x));
    }
    frames.extend(rows.into_iter().flatten());
}

/// The sheets of `files`, named relative to `base_dir`, in the order of `files`.
#[cfg(not(target_arch = "wasm32"))]
pub fn detect_sheets_in_files(
    files: &[PathBuf],
    base_dir: Option<&Path>,
    input_unit: Option<Unit>,
) -> FolderSheetReport {
    let (rows, mut errors) = map_cad_files(files, input_unit, |file, drawing| {
        let mut report = detect_sheets(drawing);
        report.file = display_name(file, base_dir);
        rows_of(&report)
    });
    for error in &mut errors {
        error.file = display_name(Path::new(&error.file), base_dir);
    }
    FolderSheetReport {
        files_scanned: files.len(),
        rows: rows.into_iter().flatten().collect(),
        errors,
    }
}

/// The page of one sheet of `drawing`: its layout, or Model Space inside its frame.
fn page<'a>(drawing: &'a Drawing, sheet: &DetectedSheet, opts: &PdfOptions) -> Sheet<'a> {
    match (sheet.source, drawing.layout_by_name(&sheet.layout)) {
        (SheetSource::Layout, Some(layout)) => pdf::layout_sheet(drawing, layout, opts),
        _ => pdf::clipped_model_sheet(drawing, sheet.bbox, sheet, opts),
    }
}

/// The sheets `report` found in `drawing` as the bytes of one vector PDF, a page each. A drawing
/// without sheets has nothing to print.
pub fn sheets_pdf_bytes(
    drawing: &Drawing,
    report: &SheetReport,
    opts: &PdfOptions,
) -> Result<Vec<u8>> {
    ensure!(
        !report.sheets.is_empty(),
        "no sheets were detected in {}",
        report.file
    );
    let pages = report.sheets.iter().map(|sheet| page(drawing, sheet, opts));
    let pages = pages.collect();
    let title = opts.title.clone();
    let title = title.unwrap_or_else(|| file_name(&drawing.source_path));
    pdf::pages_pdf_bytes(pages, title, opts.fit, &mut TextEngine::new())
}

/// [`sheets_pdf_bytes`] written to `dst`.
#[cfg(not(target_arch = "wasm32"))]
pub fn write_sheets_pdf(
    drawing: &Drawing,
    report: &SheetReport,
    opts: &PdfOptions,
    dst: &Path,
) -> Result<()> {
    let bytes = sheets_pdf_bytes(drawing, report, opts)?;
    bitefoundry_runtime::write_atomic_config(dst, &bytes)
        .with_context(|| format!("writing {}", dst.display()))
}

/// [`sheets_pdf_bytes`] as one PDF per sheet in the directory `dir`, named `<nn>_<sheet_no>.pdf`.
/// Returns the files written, in sheet order.
#[cfg(not(target_arch = "wasm32"))]
pub fn write_split_sheet_pdfs(
    drawing: &Drawing,
    report: &SheetReport,
    opts: &PdfOptions,
    dir: &Path,
) -> Result<Vec<PathBuf>> {
    ensure!(
        !report.sheets.is_empty(),
        "no sheets were detected in {}",
        report.file
    );
    std::fs::create_dir_all(dir)
        .with_context(|| format!("cannot create directory {}", dir.display()))?;
    let mut text = TextEngine::new();
    let mut written = Vec::new();
    for sheet in &report.sheets {
        let sheet_no = bitefoundry_runtime::sanitize_filename(&sheet.sheet_no, "sheet");
        let dst = dir.join(format!("{:02}_{sheet_no}.pdf", sheet.index));
        let pages = vec![page(drawing, sheet, opts)];
        let bytes = pdf::pages_pdf_bytes(pages, sheet.sheet_no.clone(), opts.fit, &mut text)?;
        bitefoundry_runtime::write_atomic_config(&dst, &bytes)
            .with_context(|| format!("writing {}", dst.display()))?;
        written.push(dst);
    }
    Ok(written)
}

/// Write the `Sheet_Register` sheet, labelled in English. An existing `dst` is replaced only if
/// it is a readable workbook.
#[cfg(not(target_arch = "wasm32"))]
pub fn write_sheets_xlsx(report: &FolderSheetReport, dst: &Path) -> Result<()> {
    let table = register_table(&report.rows, ReportLang::En);
    takeoff::write_tables_xlsx(vec![("Sheet_Register", table)], dst)
}

/// The sheet register of one drawing as the bytes of a workbook, labelled in `lang`.
pub fn sheets_xlsx_bytes_with_lang(report: &SheetReport, lang: ReportLang) -> Result<Vec<u8>> {
    let table = register_table(&rows_of(report), lang);
    takeoff::tables_xlsx_bytes(vec![("Sheet_Register", table)])
}

/// The sheet register of a folder as the bytes of a workbook, labelled in `lang`.
pub fn folder_sheets_xlsx_bytes_with_lang(
    report: &FolderSheetReport,
    lang: ReportLang,
) -> Result<Vec<u8>> {
    let table = register_table(&report.rows, lang);
    takeoff::tables_xlsx_bytes(vec![("Sheet_Register", table)])
}

fn register_table(rows: &[FolderSheetRow], lang: ReportLang) -> Table {
    let t = |en: &'static str, ko: &'static str| lang.pick(en, ko);
    let row = |FolderSheetRow { file, sheet }: &FolderSheetRow| {
        let source = match sheet.source {
            SheetSource::Layout => t("Layout", "배치"),
            SheetSource::BlockFrame => t("Frame block", "도곽 블록"),
            SheetSource::RectFrame => t("Frame rectangle", "도곽 사각형"),
        };
        let b = sheet.bbox;
        let mut row = vec![text(file), EditValue::Number(sheet.index as f64)];
        let fields = [
            &sheet.sheet_no,
            &sheet.title,
            &sheet.scale,
            &sheet.rev,
            &sheet.date,
        ];
        row.extend(fields.map(|field| text(field)));
        row.extend([text(&sheet.layout), text(source)]);
        row.extend([b.min_x, b.min_y, b.max_x, b.max_y].map(EditValue::Number));
        row
    };
    let wide = |header: &str, width: f64| Column {
        width,
        ..name_col(header)
    };
    Table {
        sheet_id: 1,
        first_col: 1,
        cols: vec![
            wide(t("File", "파일"), 40.0),
            Column {
                width: 8.0,
                ..number_col(t("No.", "번호"), COUNT_FMT)
            },
            wide(t("Sheet No.", "도면번호"), 18.0),
            wide(t("Title", "도면명"), 36.0),
            wide(t("Scale", "축척"), 12.0),
            wide(t("Rev", "개정"), 12.0),
            wide(t("Date", "일자"), 14.0),
            wide(t("Layout", "배치"), 16.0),
            wide(t("Source", "검출 방식"), 18.0),
            number_col("Min X", QUANTITY_FMT),
            number_col("Min Y", QUANTITY_FMT),
            number_col("Max X", QUANTITY_FMT),
            number_col("Max Y", QUANTITY_FMT),
        ],
        rows: rows.iter().map(row).collect(),
        has_total: false,
    }
}

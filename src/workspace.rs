//! What an open drawing tab is and answers, shared by `cad serve` and the in-browser workspace of
//! `crates/cad-wasm`: loading a tab, `/api/info`, viewport packing, picking, exports, and the names
//! uploads are kept under.

use std::collections::{BTreeSet, HashSet};
use std::path::Path;

use anyhow::Result;
use serde::Deserialize;
use serde_json::{Value, json};
use smol_str::SmolStr;

use crate::attrs::{attrs_from_drawing, attrs_xlsx_bytes_with_lang};
use crate::diff::{DiffOptions, DiffReport, DiffStatus, diff_drawings};
use crate::geom;
use crate::lint::{LintOptions, LintReport, lint_drawing, lint_xlsx_bytes_with_lang};
use crate::markup::{MarkupFile, OwnershipError};
use crate::model::{Drawing, EffectiveStyle, EntityKind, LayerDef, LayoutSpace, Unit};
use crate::pdf::{PdfOptions, diff_pdf_bytes, drawing_pdf_bytes, layout_pdf_bytes};
use crate::render::{
    ViewportQuery, pack_diff_viewport_cadv, pack_drawing_viewport_cadv, pack_layout_viewport_cadv,
};
use crate::report::{ReportOptions, diff_docx_bytes, inspection_docx_bytes, inspection_pdf_bytes};
use crate::sheets::{SheetReport, detect_sheets, sheets_pdf_bytes, sheets_xlsx_bytes_with_lang};
use crate::spatial::{
    Aabb, Affine2d, Point, VisitedLeaf, intersect_aabb, view_in, walk_layout_leaves,
    walk_layout_viewport, walk_viewport,
};
use crate::tables::{TableReport, extract_tables, tables_xlsx_bytes};
use crate::takeoff::{
    TakeoffDiff, TakeoffOptions, TakeoffReport, compute_takeoff, diff_takeoff,
    diff_xlsx_bytes_with_lang, takeoff_xlsx_bytes_with_lang,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    #[default]
    Normal,
    Diff,
}

/// What is shown, shared by `/api/viewport` and `/api/pick`.
#[derive(Debug, Deserialize)]
pub struct Visibility {
    /// Comma-separated names (a comma is not allowed in CAD layer names).
    pub layers: Option<String>,
    #[serde(default)]
    pub mode: Mode,
    /// A Paper Space layout by name; Model Space when left out, empty, or `Model`.
    #[serde(default)]
    pub layout: Option<String>,
}

impl Visibility {
    pub fn layer_set(&self) -> Option<HashSet<String>> {
        let layers = self.layers.as_ref()?;
        Some(layers.split(',').map(str::to_string).collect())
    }
}

/// The Paper Space layout a request names, or `None` for Model Space.
pub fn resolve_layout<'a>(
    drawing: &'a Drawing,
    layout: Option<&str>,
) -> std::result::Result<Option<&'a LayoutSpace>, String> {
    match layout {
        None | Some("") | Some("Model") => Ok(None),
        Some(name) => {
            let layout = drawing.layout_by_name(name);
            layout
                .map(Some)
                .ok_or_else(|| format!("unknown layout: {name}"))
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Scope {
    #[default]
    Tab,
    Folder,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExportKind {
    DiffPdf,
    DiffXlsx,
    TakeoffXlsx,
    AttrsXlsx,
    DrawingPdf,
    ReportDocx,
    ReportPdf,
    LintXlsx,
    SheetsPdf,
    SheetsXlsx,
    TablesXlsx,
    DiffDocx,
}

impl ExportKind {
    /// File extension and `Content-Type`.
    pub fn file_type(self) -> (&'static str, &'static str) {
        match self {
            Self::DiffPdf | Self::DrawingPdf | Self::ReportPdf | Self::SheetsPdf => {
                ("pdf", "application/pdf")
            }
            Self::DiffXlsx
            | Self::TakeoffXlsx
            | Self::AttrsXlsx
            | Self::LintXlsx
            | Self::SheetsXlsx
            | Self::TablesXlsx => (
                "xlsx",
                "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
            ),
            Self::ReportDocx | Self::DiffDocx => (
                "docx",
                "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
            ),
        }
    }
}

/// Why an export failed, as the HTTP status it answers with: `400`, `409`, or `500`.
#[derive(Debug)]
pub enum ExportError {
    BadRequest(String),
    Conflict(String),
    Internal(String),
}

/// An open drawing, with the older revision it is compared with in a Diff tab.
pub struct TabCore {
    pub file_name: String,
    /// The older revision of a Diff tab.
    pub old_file_name: Option<String>,
    /// Sent by the browser, so it is known by its file name alone.
    pub uploaded: bool,
    pub drawing: Drawing,
    pub diff: Option<DiffReport>,
    pub takeoff: TakeoffReport,
    pub takeoff_delta: Option<TakeoffDiff>,
    pub lint: LintReport,
    pub sheets: SheetReport,
    pub tables: TableReport,
    /// The answer to `/api/info`.
    pub info: Value,
}

impl TabCore {
    /// The Diff report when `mode` asks for it and one is loaded.
    fn diff_for(&self, mode: Mode) -> Option<&DiffReport> {
        self.diff.as_ref().filter(|_| mode == Mode::Diff)
    }
}

/// A tab for `drawing`, compared with the older revision `old` when there is one. An upload is
/// known by its file name alone, so the place it is kept shows in no report or workbook.
pub fn build_tab_core(drawing: Drawing, old: Option<Drawing>, uploaded: bool) -> TabCore {
    let name = file_name(&drawing.source_path);
    let old_name = old.as_ref().map(|old| file_name(&old.source_path));
    let options = TakeoffOptions::default();
    let mut takeoff = compute_takeoff(&drawing, options);
    let mut diff = old
        .as_ref()
        .map(|old| diff_drawings(old, &drawing, DiffOptions::default()));
    let mut takeoff_delta = old
        .as_ref()
        .map(|old| diff_takeoff(&compute_takeoff(old, options), &takeoff));
    let mut lint = lint_drawing(&drawing, &LintOptions::default());
    let mut sheets = detect_sheets(&drawing);
    let mut tables = extract_tables(&drawing);
    if uploaded {
        takeoff.file.clone_from(&name);
        lint.file.clone_from(&name);
        sheets.file.clone_from(&name);
        tables.file.clone_from(&name);
        if let (Some(diff), Some(delta), Some(old_name)) =
            (&mut diff, &mut takeoff_delta, &old_name)
        {
            (diff.old_file, diff.new_file) = (old_name.clone(), name.clone());
            (delta.old_file, delta.new_file) = (old_name.clone(), name.clone());
        }
    }
    let mut info = info_json(&drawing, &takeoff, old.as_ref().zip(diff.as_ref()));
    info["uploaded"] = json!(uploaded);
    info["lint"] = lint.info_json();
    info["sheets"] = json!(sheets.sheets);
    let table_rows = tables.tables.iter().map(|t| {
        json!({
            "layout": t.layout, "source": t.source, "bbox": t.bbox,
            "rows": t.rows, "cols": t.cols, "title": t.title(),
        })
    });
    info["tables"] = table_rows.collect();
    TabCore {
        file_name: name,
        old_file_name: old_name,
        uploaded,
        drawing,
        diff,
        takeoff,
        takeoff_delta,
        lint,
        sheets,
        tables,
        info,
    }
}

/// `layers` and `diff_layers` are in the `layer_id` order of normal and Diff `CADV` payloads.
/// `layouts` are the Paper Space layouts that hold something, each with the layers it uses that
/// the drawing does not declare.
pub fn info_json(
    drawing: &Drawing,
    takeoff: &TakeoffReport,
    diff: Option<(&Drawing, &DiffReport)>,
) -> Value {
    let layer_row = |name: &SmolStr, def: Option<&LayerDef>| {
        let color = def.map_or(crate::model::Rgba::WHITE, |l| l.color);
        json!({
            "name": name,
            "color": format!("#{:02x}{:02x}{:02x}", color.r, color.g, color.b),
            "visible": def.is_none_or(LayerDef::is_visible),
        })
    };
    let layers = drawing
        .layers
        .iter()
        .map(|(name, def)| layer_row(name, Some(def)));
    let world_bbox = diff.map_or(drawing.world_bbox, |(_, report)| report.world_bbox);
    let layouts = drawing.layouts.iter().filter(|l| l.has_content());
    let layouts: Vec<Value> = layouts
        .map(|layout| {
            let mut used: BTreeSet<SmolStr> = BTreeSet::new();
            walk_layout_leaves(drawing, layout, &mut |leaf| {
                used.insert(leaf.style.layer);
            });
            used.extend(layout.viewports.iter().map(|vp| vp.style.layer.clone()));
            used.retain(|name| !drawing.layers.contains_key(name));
            json!({ "name": layout.name, "bbox": layout.bbox.map(bbox_json), "layers": used })
        })
        .collect();
    let mut info = json!({
        "file": file_name(&drawing.source_path),
        "diff_mode": diff.is_some(),
        "old_file": diff.map(|(old, _)| file_name(&old.source_path)),
        "unit": drawing.unit.short_name(),
        "unit_to_m": drawing.unit.to_meters(),
        "unit_assumed": drawing.unit_assumed,
        "has_attrs": !drawing.attrs.is_empty(),
        "paper_space_only": drawing.entities.is_empty() && !layouts.is_empty(),
        "layouts": layouts,
        "world_bbox": world_bbox.map(bbox_json),
        "layers": layers.collect::<Vec<_>>(),
        "takeoff": takeoff,
    });
    if let Some((old, report)) = diff {
        let layers = report.by_layer.keys().map(|name| {
            layer_row(
                name,
                drawing.layers.get(name).or_else(|| old.layers.get(name)),
            )
        });
        info["diff_layers"] = layers.collect();
        info["diff_summary"] = json!(report.summary);
        info["clusters"] = json!(report.clusters);
        info["text_changes"] = json!(report.text_changes);
    }
    info
}

pub(crate) fn file_name(path: &Path) -> String {
    let name = path.file_name().unwrap_or_default();
    name.to_string_lossy().into_owned()
}

fn bbox_json(b: Aabb) -> Value {
    json!({ "min_x": b.min_x, "min_y": b.min_y, "max_x": b.max_x, "max_y": b.max_y })
}

/// Rows of one page of a table when the request names no `limit`.
pub const TABLE_PAGE_ROWS: usize = 50;
/// Characters of `grid` in one page of a table, which leaves room below the 32k response cap of
/// `/mcp` for the rest of the answer.
const GRID_CHARS: usize = 24_000;

/// Up to `limit` rows from `offset` of the table `table_index` of `tables`, as `cad_tables`,
/// `GET /api/table`, and the in-browser engine all answer: a merged cell holds its text at its
/// top left and `""` elsewhere, and `merges` are `[top, left, bottom, right]` in rows and columns
/// of the whole table. A page of long rows ends early, and `has_more` says so.
pub fn table_page_json(
    tables: &TableReport,
    table_index: usize,
    offset: usize,
    limit: usize,
) -> std::result::Result<Value, String> {
    let total = tables.tables.len();
    let Some(table) = tables.tables.get(table_index) else {
        return Err(format!(
            "'table': {table_index} is not the index of one of the {total} tables of this drawing"
        ));
    };
    let mut cells = vec![vec![""; table.cols]; table.rows];
    for cell in &table.cells {
        cells[cell.row][cell.col] = &cell.text;
    }
    // Past the cap, rows would be cut without `has_more` saying so. A page holds a row at least.
    let mut grid = Vec::new();
    let mut chars = 0;
    for row in cells.iter().skip(offset).take(limit.max(1)) {
        chars += json!(row).to_string().chars().count();
        if chars > GRID_CHARS && !grid.is_empty() {
            break;
        }
        grid.push(row);
    }
    let end = offset + grid.len();
    let merges = table.merges.iter();
    let merges: Vec<_> = merges
        .filter(|m| m.top_row < end && m.bottom_row >= offset)
        .map(|m| [m.top_row, m.left_col, m.bottom_row, m.right_col])
        .collect();
    let b = table.bbox;
    let mut page = json!({
        "index": table_index, "layout": table.layout, "source": table.source,
        "bbox": [b.min_x, b.min_y, b.max_x, b.max_y], "rows": table.rows, "cols": table.cols,
        "offset": offset, "has_more": end < table.rows, "merges": merges, "grid": grid,
    });
    if let Some(handle) = &table.handle {
        page["handle"] = json!(handle);
    }
    Ok(page)
}

/// The `CADV` payload of what `shown` shows of `tab` inside `view`: of the Paper Space `layout`
/// when there is one, which is never drawn as a Diff.
pub fn viewport_cadv(
    tab: &TabCore,
    view: Aabb,
    px_w: u32,
    px_h: u32,
    shown: &Visibility,
    overscan: f64,
    layout: Option<&LayoutSpace>,
) -> Vec<u8> {
    let query = ViewportQuery {
        view,
        px_w,
        px_h,
        visible_layers: shown.layer_set(),
        overscan,
    };
    match (layout, tab.diff_for(shown.mode)) {
        (Some(layout), _) => pack_layout_viewport_cadv(&tab.drawing, layout, &query),
        (None, Some(report)) => pack_diff_viewport_cadv(report, &query),
        (None, None) => pack_drawing_viewport_cadv(&tab.drawing, &query),
    }
}

struct Hit<'a> {
    distance: f64,
    handle: u64,
    kind: &'a EntityKind,
    xform: Affine2d,
    layer: SmolStr,
    bbox: Aabb,
    status: Option<DiffStatus>,
}

impl<'a> Hit<'a> {
    /// A leaf `on_view` places in the picked space, where `bbox` holds what shows of it. The leaf
    /// keeps its own placement, which its length and area are measured in. When `clip` is given
    /// (a Paper Space viewport), distance is measured strictly to the portion visible inside it.
    fn of_leaf(
        leaf: VisitedLeaf<'a>,
        at: Point,
        on_view: Affine2d,
        bbox: Aabb,
        clip: Option<Aabb>,
    ) -> Self {
        let distance = match clip {
            Some(clip) => {
                geom::point_to_entity_distance_clipped(at, &leaf.entity.kind, on_view, clip)
            }
            None => geom::point_to_entity_distance(at, &leaf.entity.kind, on_view),
        };
        Self {
            distance,
            handle: leaf.entity.handle,
            kind: &leaf.entity.kind,
            xform: leaf.xform,
            layer: leaf.style.layer,
            bbox,
            status: None,
        }
    }
}

/// Nearest leaf within `tol` that `/api/viewport` shows for the same `shown`; equally near ones
/// resolve to the one drawn last. `spatial::pick_nearest` always skips layers that are off in the
/// file, but the viewport shows those once the user switches them on.
///
/// In a Paper Space `layout`, `at` and `tol` are on the paper: Model Space is picked through the
/// viewports `at` is inside, with its Model Space length and area, below the layout's own entities.
pub fn pick_entity(
    tab: &TabCore,
    at: Point,
    tol: f64,
    near: Aabb,
    shown: &Visibility,
    layout: Option<&LayoutSpace>,
) -> Option<Value> {
    let layers = shown.layer_set();
    let is_shown = |style: &EffectiveStyle| match &layers {
        Some(layers) => layers.contains(style.layer.as_str()),
        None => style.visible,
    };
    let mut hits: Vec<Hit> = Vec::new();
    if let Some(layout) = layout {
        for vp in layout.viewports.iter().filter(|vp| vp.active) {
            let (r, to_paper) = (vp.clip_rect, vp.model_to_paper);
            let is_inside = r.min_x < at.x && at.x < r.max_x && r.min_y < at.y && at.y < r.max_y;
            let Some(model_near) = view_in(to_paper, near).filter(|_| is_inside) else {
                continue;
            };
            walk_viewport(&tab.drawing, model_near, 0.0, &mut |leaf| {
                let on_paper = leaf.xform.then(to_paper);
                let bbox = geom::entity_bbox(&leaf.entity.kind, on_paper);
                let bbox = bbox.and_then(|bbox| intersect_aabb(bbox, r));
                let is_seen = is_shown(&leaf.style) && !vp.is_layer_frozen(&leaf.style.layer);
                if let Some(bbox) = bbox.filter(|_| is_seen) {
                    hits.push(Hit::of_leaf(leaf, at, on_paper, bbox, Some(r)));
                }
            });
        }
        walk_layout_viewport(&tab.drawing, layout, near, 0.0, &mut |leaf| {
            if is_shown(&leaf.style) {
                let (on_paper, bbox) = (leaf.xform, leaf.world_bbox);
                hits.push(Hit::of_leaf(leaf, at, on_paper, bbox, None));
            }
        });
    } else if let Some(report) = tab.diff_for(shown.mode) {
        for item in &report.items {
            let is_old_drawn = matches!(item.status, DiffStatus::Removed | DiffStatus::Modified);
            let old = item.old.as_ref().filter(|_| is_old_drawn);
            for leaf in old.into_iter().chain(&item.new) {
                if leaf.world_bbox.intersects(near) && is_shown(&leaf.style) {
                    hits.push(Hit {
                        distance: geom::point_to_entity_distance(at, &leaf.kind, leaf.xform),
                        handle: leaf.key.handle,
                        kind: &leaf.kind,
                        xform: leaf.xform,
                        layer: leaf.style.layer.clone(),
                        bbox: leaf.world_bbox,
                        status: Some(item.status),
                    });
                }
            }
        }
    } else {
        walk_viewport(&tab.drawing, near, 0.0, &mut |leaf| {
            if is_shown(&leaf.style) {
                let (on_model, bbox) = (leaf.xform, leaf.world_bbox);
                hits.push(Hit::of_leaf(leaf, at, on_model, bbox, None));
            }
        });
    }
    let hit = hits
        .into_iter()
        .rev()
        .filter(|hit| hit.distance <= tol)
        .min_by(|a, b| a.distance.total_cmp(&b.distance))?;
    let mut json = json!({
        "handle": format!("{:X}", hit.handle),
        "type": hit.kind.type_name(),
        "layer": hit.layer,
        "distance": hit.distance,
        "bbox": bbox_json(hit.bbox),
    });
    if let EntityKind::Text { content, .. } = hit.kind {
        json["text"] = json!(content);
    }
    if let Some(status) = hit.status {
        json["diff_status"] = json!(status);
    }
    // In drawing units; a hatch has no length and an open curve no area.
    let length = geom::entity_length(hit.kind, hit.xform);
    if length > 0.0 {
        json["length"] = json!(length);
    }
    let area = geom::entity_closed_area(hit.kind, hit.xform);
    if area > 0.0 {
        json["area"] = json!(area);
    }
    Some(json)
}

/// The bytes of the export `kind` of `tab`, labelled in `report_opts.lang`; the drawing PDF, and
/// no other kind, is of the Paper Space `layout` when there is one. `load_markup` gives the tab's
/// markup and is called for the two inspection reports only; a markup that belongs to another
/// drawing is a [`ExportError::Conflict`]. `read_photo` gives the bytes of a defect's
/// `photo_path`, and a photo it cannot give fails the report.
pub fn export_tab_bytes<LM, RP>(
    kind: ExportKind,
    tab: &TabCore,
    layout: Option<&LayoutSpace>,
    report_opts: &ReportOptions,
    load_markup: LM,
    read_photo: RP,
) -> std::result::Result<Vec<u8>, ExportError>
where
    LM: FnOnce() -> Result<MarkupFile>,
    RP: Fn(&str) -> Result<Vec<u8>>,
{
    fn internal(e: anyhow::Error) -> ExportError {
        ExportError::Internal(format!("{e:#}"))
    }
    let diff = || {
        let diff = tab.diff.as_ref().zip(tab.takeoff_delta.as_ref());
        let not_diff = "this tab does not compare two drawings";
        diff.ok_or_else(|| ExportError::BadRequest(not_diff.to_string()))
    };
    let markup = || {
        load_markup().map_err(|e| match e.downcast_ref::<OwnershipError>() {
            Some(not_owner) => ExportError::Conflict(not_owner.to_string()),
            None => internal(e),
        })
    };
    let lang = report_opts.lang;
    let pdf = PdfOptions {
        lang,
        ..PdfOptions::default()
    };
    let bytes = match kind {
        ExportKind::DiffPdf => diff_pdf_bytes(diff()?.0, &pdf),
        ExportKind::DiffXlsx => {
            let (diff, delta) = diff()?;
            let takeoff_m = tab.takeoff.in_unit(Unit::Meters);
            let delta_m = delta.in_unit(Unit::Meters);
            diff_xlsx_bytes_with_lang(&takeoff_m, &delta_m, &diff.text_changes, lang)
        }
        ExportKind::TakeoffXlsx => {
            let takeoff_m = tab.takeoff.in_unit(Unit::Meters);
            takeoff_xlsx_bytes_with_lang(&takeoff_m, None, lang)
        }
        ExportKind::AttrsXlsx => {
            attrs_xlsx_bytes_with_lang(&attrs_from_drawing(&tab.file_name, &tab.drawing), lang)
        }
        ExportKind::DrawingPdf => match layout {
            Some(layout) => layout_pdf_bytes(&tab.drawing, layout, &pdf),
            None => drawing_pdf_bytes(&tab.drawing, &pdf),
        },
        ExportKind::ReportDocx => {
            inspection_docx_bytes(&tab.drawing, &markup()?, report_opts, read_photo)
        }
        ExportKind::ReportPdf => {
            inspection_pdf_bytes(&tab.drawing, &markup()?, report_opts, read_photo)
        }
        ExportKind::LintXlsx => lint_xlsx_bytes_with_lang(&tab.lint, lang),
        ExportKind::SheetsPdf => {
            if tab.sheets.sheets.is_empty() {
                let no_sheets = "no sheets were detected in this drawing";
                return Err(ExportError::BadRequest(no_sheets.to_string()));
            }
            sheets_pdf_bytes(&tab.drawing, &tab.sheets, &pdf)
        }
        ExportKind::SheetsXlsx => sheets_xlsx_bytes_with_lang(&tab.sheets, lang),
        ExportKind::TablesXlsx => {
            if tab.tables.tables.is_empty() {
                let no_tables = "no tables were detected in this drawing";
                return Err(ExportError::BadRequest(no_tables.to_string()));
            }
            tables_xlsx_bytes(&tab.tables)
        }
        ExportKind::DiffDocx => {
            let (diff, delta) = diff()?;
            let delta_m = delta.in_unit(Unit::Meters);
            diff_docx_bytes(diff, &delta_m, report_opts)
        }
    };
    bytes.map_err(internal)
}

pub fn is_cad_name(name: &str) -> bool {
    let extension = Path::new(name).extension();
    extension.is_some_and(|e| e.eq_ignore_ascii_case("dwg") || e.eq_ignore_ascii_case("dxf"))
}

/// A file name safe to keep an upload under, or `fallback` when nothing of `raw` is left.
#[cfg(not(target_arch = "wasm32"))]
pub fn sanitize_name(raw: &str, fallback: &str) -> String {
    bitefoundry_runtime::sanitize_filename(raw, fallback)
}

/// A browser keeps no file: the name is a key and a label, so only its folders and the characters
/// no file name holds are dropped.
#[cfg(target_arch = "wasm32")]
pub fn sanitize_name(raw: &str, fallback: &str) -> String {
    let leaf = raw.rsplit(['/', '\\']).next().unwrap_or_default();
    let is_forbidden = |c: char| "<>:\"|?*".contains(c) || c.is_control();
    let name = leaf.replace(is_forbidden, "_");
    let name = name
        .trim_start()
        .trim_end_matches(|c: char| c == '.' || c.is_whitespace());
    if name.is_empty() { fallback } else { name }.to_owned()
}

/// The name, with `/` separators, of a drawing uploaded as the path `raw` below its folder, or
/// `None` for a file that is not a drawing. The path may come from Windows or from Unix; `.`,
/// `..`, and a drive prefix are dropped, so the name stays below the folder.
pub fn folder_upload_name(raw: &str) -> Option<String> {
    let parts = raw.split(['/', '\\']).enumerate();
    let kept = parts.filter(|(i, part)| {
        let is_drive = *i == 0 && part.contains(':');
        !(part.is_empty() || *part == "." || *part == ".." || is_drive)
    });
    let parts: Vec<String> = kept.map(|(_, part)| sanitize_name(part, "_")).collect();
    is_cad_name(parts.last()?).then(|| parts.join("/"))
}

/// `name`, or `plan_2.dwg`, `plan_3.dwg`, ... when `used` already holds it: a second file with the
/// same name is kept beside the first.
pub fn dedup_folder_name(name: &str, used: &mut HashSet<String>) -> String {
    let (stem, extension) = name.rsplit_once('.').unwrap_or((name, ""));
    let mut unique = name.to_owned();
    let mut n = 2;
    while !used.insert(unique.clone()) {
        unique = format!("{stem}_{n}.{extension}");
        n += 1;
    }
    unique
}

//! What an open drawing tab is and answers, shared by `cad serve` and the in-browser workspace of
//! `crates/cad-wasm`: loading a tab, `/api/info`, viewport packing, picking, exports, and the names
//! uploads are kept under.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use anyhow::Result;
use serde::Deserialize;
use serde_json::{Value, json};
use smol_str::SmolStr;

use crate::attrs::{attrs_from_drawing, attrs_xlsx_bytes_with_lang};
use crate::coord::{
    self, CoordOptions, CoordReport, LayerSuggestion, RevcloudError, SelectedCoordItem,
};
use crate::diff::{DiffOptions, DiffReport, DiffStatus, diff_drawings};
use crate::edit::{
    EditOp, EditSession, EditSummary, SnapMode, SnapModes, edit_pick_handle, entity_props,
    grips_for_entity, layer_style, linetype_names, select_box, snap_point,
};
use crate::extrude3d::{Extrude3dOptions, Extrude3dResult};
use crate::geom;
use crate::lint::{LintOptions, LintProfile, LintReport, lint_drawing, lint_xlsx_bytes_with_lang};
use crate::load::{ResolveFile, translate_document};
use crate::markup::{MarkupFile, OwnershipError};
use crate::model::LayoutViewport;
use crate::model::{
    Drawing, EffectiveStyle, EntityKind, LayerDef, LayoutSpace, ResolvedLineType, Unit,
};
use crate::pdf::{PdfOptions, diff_pdf_bytes, drawing_pdf_bytes, layout_pdf_bytes};
use crate::plot_style::{PlotStyleSpec, load_plot_style_bytes};
use crate::publish::{
    PlotScale, PublishOptions, PublishPlotStyle, expand_publish_targets, publish_pdf_bytes,
};
use crate::render::{
    ViewportQuery, pack_diff_viewport_cadv, pack_drawing_viewport_cadv, pack_layout_viewport_cadv,
};
use crate::report::{
    ReportLang, ReportOptions, diff_docx_bytes, inspection_docx_bytes, inspection_pdf_bytes,
};
use crate::sheets::{SheetReport, detect_sheets, sheets_pdf_bytes, sheets_xlsx_bytes_with_lang};
use crate::spatial::{
    Aabb, Affine2d, Point, VisitedLeaf, index_drawing, intersect_aabb, view_in, walk_all_leaves,
    walk_layout_leaves, walk_layout_viewport, walk_viewport,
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
    /// The plot style `/api/viewport` draws with, as [`resolve_plot_style`] reads it.
    #[serde(default)]
    pub plot_style: Option<String>,
}

/// The plot style a request names: none when left out, empty, or `none`; `monochrome`;
/// `grayscale`; or one of the `uploaded` `.ctb` or `.stb` tables by its file name.
pub fn resolve_plot_style(
    param: Option<&str>,
    uploaded: &HashMap<String, PlotStyleSpec>,
) -> std::result::Result<PlotStyleSpec, String> {
    match param {
        None | Some("") | Some("none") => Ok(PlotStyleSpec::None),
        Some("monochrome") => Ok(PlotStyleSpec::Monochrome),
        Some("grayscale") => Ok(PlotStyleSpec::Grayscale),
        Some(name) => {
            let table = uploaded.get(name).cloned();
            table.ok_or_else(|| format!("unknown plot style: {name}"))
        }
    }
}

fn viewport_info(vp: &LayoutViewport) -> Value {
    let r = vp.clip_rect;
    let c = geom::midpoint(r);
    json!({
        "handle": format!("{:X}",vp.handle), "center": [c.x,c.y],
        "width": r.width(), "height": r.height(),
        "view_center": [vp.view_center.x,vp.view_center.y], "view_height": vp.view_height,
        "scale": vp.scale, "twist_deg": vp.twist_deg, "active": vp.active, "locked": vp.locked,
        "non_rectangular": vp.clip_polygon.is_some(), "frozen_layers": vp.frozen_layers
    })
}

impl Visibility {
    pub fn layer_set(&self) -> Option<HashSet<String>> {
        layer_set(self.layers.as_deref())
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
    MeshStl,
    SheetsPdf,
    SheetsXlsx,
    TablesXlsx,
    CoordXlsx,
    DiffDocx,
    /// The drawing with its edits, as a DXF file.
    ModifiedDxf,
    /// The drawing with its edits, as a DWG file: see [`modified_dwg_bytes`].
    ModifiedDwg,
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
            | Self::CoordXlsx
            | Self::TablesXlsx => (
                "xlsx",
                "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
            ),
            Self::ReportDocx | Self::DiffDocx => (
                "docx",
                "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
            ),
            Self::MeshStl => ("stl", "model/stl"),
            Self::ModifiedDxf => ("dxf", "application/dxf"),
            Self::ModifiedDwg => ("dwg", "application/acad"),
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

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CoordRunRequest {
    #[serde(default)]
    pub overlay_tab: Option<String>,
    #[serde(default)]
    pub options: CoordOptions,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CoordRevcloudRequest {
    #[serde(default)]
    pub overlay_tab: Option<String>,
    #[serde(default)]
    pub options: CoordOptions,
    pub selected: Vec<SelectedCoordItem>,
    #[serde(default)]
    pub layer: Option<String>,
    #[serde(default)]
    pub color: Option<String>,
}

pub fn parse_coord_run_request(raw: &str) -> Result<CoordRunRequest> {
    Ok(serde_json::from_str(if raw.trim().is_empty() {
        "{}"
    } else {
        raw
    })?)
}

pub fn parse_coord_revcloud_request(raw: &str) -> Result<CoordRevcloudRequest> {
    Ok(serde_json::from_str(raw)?)
}

/// The shared pagers keep the first row even if it alone exceeds the budget.
/// Check the final UTF-8 payload before a transport can truncate the JSON.
pub fn coord_page_json(page: &impl serde::Serialize, max_bytes: usize) -> Result<String> {
    let text = serde_json::to_string(page)?;
    anyhow::ensure!(
        text.len() <= max_bytes,
        "coordination page exceeds {max_bytes} bytes. Shorten labels or use the full report"
    );
    Ok(text)
}

#[derive(serde::Serialize)]
pub struct CoordLayersResponse {
    pub base: Vec<LayerSuggestion>,
    pub overlay: Vec<LayerSuggestion>,
}

fn check_coord_tabs(base: &TabCore, overlay: Option<&TabCore>) -> Result<()> {
    anyhow::ensure!(
        base.diff.is_none() && overlay.is_none_or(|t| t.diff.is_none()),
        "coordination requires individual drawing tabs"
    );
    Ok(())
}

pub fn coord_layers_for_tabs(
    base: &TabCore,
    overlay: Option<&TabCore>,
) -> Result<CoordLayersResponse> {
    check_coord_tabs(base, overlay)?;
    Ok(CoordLayersResponse {
        base: coord::suggest_layer_map(&base.drawing),
        overlay: overlay
            .map(|t| coord::suggest_layer_map(&t.drawing))
            .unwrap_or_default(),
    })
}

pub fn coord_tabs(
    base: &TabCore,
    overlay: Option<&TabCore>,
    opts: &CoordOptions,
    lang: ReportLang,
) -> Result<CoordReport> {
    check_coord_tabs(base, overlay)?;
    coord::run_coord(
        &base.drawing,
        &base.file_name,
        overlay.map(|t| (&t.drawing, t.file_name.as_str())),
        opts,
        lang,
    )
}

pub fn coord_revcloud_ops_for_tabs(
    base: &TabCore,
    overlay: Option<&TabCore>,
    req: &CoordRevcloudRequest,
    lang: ReportLang,
) -> Result<(CoordReport, Vec<EditOp>), RevcloudError> {
    let report = coord_tabs(base, overlay, &req.options, lang)
        .map_err(|e| RevcloudError::BadRequest(e.to_string()))?;
    let ops = coord::coord_revcloud_ops(
        &report,
        base.drawing.unit,
        &req.selected,
        req.layer.as_deref(),
        req.color.as_deref(),
    )?;
    Ok((report, ops))
}

/// An open drawing, with the older revision it is compared with in a Diff tab.
#[derive(Clone)]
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
    /// The document behind `drawing` with its undo history, once the tab has been edited.
    pub edit: Option<EditSession>,
}

#[derive(Deserialize)]
pub struct ScriptRequest {
    pub script: String,
}

pub fn mesh_bundle(drawing: &Drawing) -> Result<&crate::mesh3d::Mesh3dBundle> {
    drawing
        .mesh3d
        .as_deref()
        .ok_or_else(|| anyhow::anyhow!("this drawing has no 3D mesh"))
}

pub fn parse_extrude_options(raw: &str) -> Result<Extrude3dOptions> {
    Ok(serde_json::from_str(if raw.trim().is_empty() {
        "{}"
    } else {
        raw
    })?)
}

pub fn extrude_tab_to_mesh3d(tab: &TabCore, opts: &Extrude3dOptions) -> Result<Extrude3dResult> {
    anyhow::ensure!(tab.diff.is_none(), "extrusion requires a single drawing");
    crate::extrude3d::extrude_plan_to_mesh3d(&tab.drawing, opts)
}

pub fn apply_revclouds(
    edit: &mut EditSession,
    diff: &DiffReport,
    unit: Unit,
    opts: &crate::revcloud::DiffRevcloudOptions,
) -> Result<EditSummary> {
    let ops: Vec<_> = crate::revcloud::diff_revcloud_specs(diff, unit, opts)
        .into_iter()
        .map(|spec| EditOp::AddRevcloud {
            layer: opts.layer.clone(),
            points: spec.polygon,
            arc_length: spec.arc_length,
            bulge: None,
            color: opts.color.clone(),
            text_height: spec.label.as_ref().map(|l| l.2),
            tag: spec.label.map(|l| l.0),
        })
        .collect();
    edit.apply_batch(&ops)
}

/// A standalone uploaded drawing. Its bytes identify the new file and its session keeps undo.
pub struct GeneratedTab {
    pub core: TabCore,
    pub bytes: Vec<u8>,
    pub response: Value,
}

impl GeneratedTab {
    fn new(
        name: &str,
        suffix: &str,
        edit: EditSession,
        unit: Unit,
        response: Value,
    ) -> Result<Self> {
        let name = sanitize_name(name, "drawing");
        let stem = Path::new(&name)
            .file_stem()
            .unwrap_or_default()
            .to_string_lossy();
        let source = format!("{stem}{suffix}.dxf");
        let bytes = edit.export_dxf_bytes()?;
        let core = edited_tab_core(edit, source.into(), Some(unit), true, &mut |_| None);
        Ok(Self {
            core,
            bytes,
            response,
        })
    }

    pub fn pdf(
        name: &str,
        bytes: &[u8],
        opts: &crate::pdf_import::PdfImportOptions,
    ) -> Result<Self> {
        let unit = Unit::Millimeters;
        let mut session = EditSession::new_blank(unit);
        let (summary, edit) =
            crate::pdf_import::import_pdf_into_session(&mut session, unit, bytes, opts)?;
        Self::new(
            name,
            "",
            session,
            unit,
            json!({"summary":summary,"edit":edit}),
        )
    }

    pub fn revclouds(
        tab: &TabCore,
        mut session: EditSession,
        opts: &crate::revcloud::DiffRevcloudOptions,
    ) -> Result<Self> {
        let diff = tab
            .diff
            .as_ref()
            .ok_or_else(|| anyhow::anyhow!("expected a Diff tab"))?;
        let unit = tab.drawing.unit;
        let edit = apply_revclouds(&mut session, diff, unit, opts)?;
        Self::new(
            &tab.file_name,
            "-revcloud",
            session,
            unit,
            json!({"count":diff.clusters.len(),"edit":edit}),
        )
    }
}

impl TabCore {
    pub fn lint_profile(&self, profile: LintProfile) -> LintReport {
        let mut report = lint_drawing(&self.drawing, &LintOptions::from_profile(profile));
        report.file.clone_from(&self.lint.file);
        report
    }

    pub fn mesh_envelope(&self) -> Result<Vec<u8>> {
        mesh_bundle(&self.drawing)?.to_http_envelope()
    }

    pub fn mark_saved_rev(&mut self, rev_id: u64) -> Result<Value> {
        let edit = self
            .edit
            .as_mut()
            .ok_or_else(|| anyhow::anyhow!(NO_EDITS))?;
        edit.mark_saved_rev(rev_id);
        self.info["dirty"] = json!(edit.dirty());
        Ok(
            json!({"dirty":edit.dirty(),"saved_rev_id":rev_id,"current_rev_id":edit.current_rev_id()}),
        )
    }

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
    if let Some(diff) = &diff {
        let mut by_layer: Vec<_> = diff.by_layer.iter().collect();
        by_layer.sort_by_key(|(_, d)| {
            std::cmp::Reverse(d.added + d.removed + d.modified + d.layer_changed)
        });
        let rows: Vec<Value> = by_layer
            .into_iter()
            .map(|(layer, d)| {
                let mut row = json!(d);
                row["layer"] = json!(layer);
                row
            })
            .collect();
        info["diff_by_layer"] = json!(rows);
    }
    if let Some(delta) = &takeoff_delta {
        info["takeoff_delta"] = json!(delta);
    }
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
        edit: None,
    }
}

/// The tab of a drawing after an edit, an undo, a redo, or a change of unit: the document of
/// `edit` read again as the drawing at `source_path`, with the XREFs and raster images that
/// `resolve` finds, and every report of the tab made anew. `/api/info` is the caller's to give
/// back what it added, as `tab_id` is.
pub fn edited_tab_core(
    edit: EditSession,
    source_path: PathBuf,
    unit: Option<Unit>,
    uploaded: bool,
    resolve: &mut ResolveFile<'_>,
) -> TabCore {
    let mut drawing = translate_document(edit.doc(), source_path, unit, resolve);
    index_drawing(&mut drawing);
    let mut core = build_tab_core(drawing, None, uploaded);
    // The document names what the drawing only draws: its linetypes, and those of its layers.
    core.info["linetypes"] = json!(linetype_names(Some(edit.doc())));
    for row in core.info["layers"].as_array_mut().into_iter().flatten() {
        let style = row["name"]
            .as_str()
            .and_then(|name| layer_style(edit.doc(), name));
        if let Some((lineweight, linetype)) = style {
            row["lineweight"] = json!(lineweight);
            row["linetype"] = json!(linetype);
        }
    }
    core.info["dirty"] = json!(edit.dirty());
    core.edit = Some(edit);
    core
}

/// The session an edit of `tab` goes on from, and whose document has the grips of its entities:
/// the one its edits left, or one over the file `bytes` gives, which is parsed once into
/// `parsed` for a tab that has no edit yet.
pub fn edit_session<B: AsRef<[u8]>>(
    tab: &TabCore,
    parsed: &OnceLock<EditSession>,
    bytes: impl FnOnce() -> Result<B>,
) -> Result<EditSession> {
    if let Some(edit) = tab.edit.as_ref().or_else(|| parsed.get()) {
        return Ok(edit.clone());
    }
    let edit = EditSession::from_bytes(&tab.file_name, bytes()?.as_ref())?;
    Ok(parsed.get_or_init(|| edit).clone())
}

/// Editing and selecting are for the Model Space of one drawing: a Diff tab and a Paper Space
/// `layout` are refused.
pub fn check_editable(tab: &TabCore, layout: Option<&str>) -> std::result::Result<(), String> {
    if tab.diff.is_some() {
        return Err("a tab that compares two drawings cannot be edited".to_owned());
    }
    match layout {
        None | Some("") | Some("Model") => Ok(()),
        Some(layout) => Err(format!(
            "only Model Space can be edited, not the layout {layout}"
        )),
    }
}

/// `layers` and `diff_layers` are in the `layer_id` order of normal and Diff `CADV` payloads.
/// Each layer has what the file sets on it, as `EditOp::UpsertLayer` takes it: `doc_on` and
/// `frozen`, which the layers a page hides for a while leave as they are, and its `lineweight`
/// and `linetype`. Those two, and `linetypes`, are the width and the kind that draw and the
/// presets until the tab is edited, and from then on the names of the document: see
/// [`edited_tab_core`]. `layouts` includes every Paper Space layout, each with the
/// layers it uses that the drawing does not declare.
pub fn info_json(
    drawing: &Drawing,
    takeoff: &TakeoffReport,
    diff: Option<(&Drawing, &DiffReport)>,
) -> Value {
    let layer_row = |name: &SmolStr, def: Option<&LayerDef>| {
        let color = def.map_or(crate::model::Rgba::WHITE, |l| l.color);
        let linetype = match def.map_or(ResolvedLineType::Solid, |l| l.linetype) {
            ResolvedLineType::Solid => "CONTINUOUS",
            ResolvedLineType::Dashed => "DASHED",
            ResolvedLineType::DashDot => "DASHDOT",
            ResolvedLineType::Center => "CENTER",
            ResolvedLineType::Hidden => "HIDDEN",
            ResolvedLineType::Dot => "DOT",
        };
        let lineweight = def.map(|l| format!("{:.2}", l.lineweight_mm));
        json!({
            "name": name,
            "color": format!("#{:02x}{:02x}{:02x}", color.r, color.g, color.b),
            "visible": def.is_none_or(LayerDef::is_visible),
            "doc_on": def.is_none_or(|l| l.on),
            "frozen": def.is_some_and(|l| l.frozen),
            "lineweight": lineweight.unwrap_or_else(|| "default".to_owned()),
            "linetype": def.and_then(|l|l.linetype_name.as_deref()).unwrap_or(linetype),
        })
    };
    let layers = drawing
        .layers
        .iter()
        .map(|(name, def)| layer_row(name, Some(def)));
    let world_bbox = diff.map_or(drawing.world_bbox, |(_, report)| report.world_bbox);
    let mut blocks: Vec<_> = drawing
        .blocks
        .iter()
        .filter(|b| !b.name.starts_with('*') && !b.is_xref)
        .collect();
    blocks.sort_by_key(|b| &b.name);
    let layouts: Vec<Value> = drawing.layouts.iter()
        .map(|layout| {
            let mut used: BTreeSet<SmolStr> = BTreeSet::new();
            walk_layout_leaves(drawing, layout, &mut |leaf| {
                used.insert(leaf.style.layer);
            });
            used.extend(layout.viewports.iter().map(|vp| vp.style.layer.clone()));
            used.retain(|name| !drawing.layers.contains_key(name));
            json!({ "name": layout.name, "bbox": layout.bbox.or(layout.paper_bbox).map(bbox_json), "layers": used,
                "has_content":layout.has_content(),"viewports":layout.viewports.iter().map(viewport_info).collect::<Vec<_>>() })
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
        "paper_space_only": drawing.entities.is_empty() && drawing.layouts.iter().any(LayoutSpace::has_content),
        "savable":false,"dirty":false,
        "blocks":blocks.iter().map(|b|json!({"name":b.name,"attdefs":b.attdefs})).collect::<Vec<_>>(),
        "layouts": layouts,
        "world_bbox": world_bbox.map(bbox_json),
        "layers": layers.collect::<Vec<_>>(),
        "linetypes": linetype_names(None),
        "takeoff": takeoff,
        // Both name the table, a `.ctb` or a `.stb`: `default_ctb` is the key before v0.18.
        "default_ctb": default_plot_style(drawing),
        "default_plot_style": default_plot_style(drawing),
        "unresolved_xrefs": drawing.unresolved_xrefs.iter().map(|xref| {
            json!({ "block": xref.block, "path": xref.path })
        }).collect::<Vec<_>>(),
        "unresolved_images": drawing.unresolved_images,
        "images": image_placements(drawing),
    });
    if let Some(mesh) = &drawing.mesh3d {
        info["mesh3d"] = json!(mesh.summary);
    }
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

/// The `.ctb` or `.stb` table that the first layout to name one plots with.
fn default_plot_style(drawing: &Drawing) -> Option<&SmolStr> {
    let sheets = drawing
        .layouts
        .iter()
        .filter_map(|l| l.plot_style_sheet.as_ref());
    sheets.into_iter().find(|sheet| is_plot_style_name(sheet))
}

/// True for the name of a color-based (`.ctb`) or a named (`.stb`) plot style table.
pub(crate) fn is_plot_style_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower.ends_with(".ctb") || lower.ends_with(".stb")
}

/// Where Model Space shows each raster image, through the INSERTs around it: `id` is what
/// `GET /api/image/{tab}/{id}` serves, a pixel is `u_vec` wide and `v_vec` high from the
/// lower-left corner `origin`, and `clip` is the shown polygon when not the whole image.
fn image_placements(drawing: &Drawing) -> Vec<Value> {
    let mut placements = Vec::new();
    walk_all_leaves(drawing, &mut |leaf| {
        let EntityKind::RasterImage {
            origin,
            u_vec,
            v_vec,
            size_px,
            clip,
            image_id,
        } = &leaf.entity.kind
        else {
            return;
        };
        let Some(image) = drawing.images.get(*image_id as usize) else {
            return;
        };
        let m = leaf.xform;
        let at = |p: Point| {
            let p = m.apply(p);
            [p.x, p.y]
        };
        let along = |v: Point| [m.a * v.x + m.b * v.y, m.c * v.x + m.d * v.y];
        let clip = clip.as_ref();
        placements.push(json!({
            "id": image_id, "mime": image.mime, "origin": at(*origin),
            "u_vec": along(*u_vec), "v_vec": along(*v_vec), "size_px": size_px,
            "clip": clip.map(|clip| clip.iter().map(|&p| at(p)).collect::<Vec<_>>()),
            "layer": leaf.style.layer,
        }));
    });
    placements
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
/// when there is one, which is never drawn as a Diff. `plot_style` is what
/// [`resolve_plot_style`] made of `shown.plot_style`.
#[allow(clippy::too_many_arguments)]
pub fn viewport_cadv(
    tab: &TabCore,
    view: Aabb,
    px_w: u32,
    px_h: u32,
    shown: &Visibility,
    overscan: f64,
    layout: Option<&LayoutSpace>,
    plot_style: &PlotStyleSpec,
) -> Vec<u8> {
    let query = ViewportQuery {
        view,
        px_w,
        px_h,
        visible_layers: shown.layer_set(),
        overscan,
        plot_style: plot_style.clone(),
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
    /// What [`edit_pick_handle`] makes of a leaf of the drawing itself.
    edit_handle: Option<u64>,
    /// The INSERTs a leaf of the drawing itself is under, outermost first.
    instance_path: Vec<(u64, u16, u16)>,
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
            edit_handle: Some(edit_pick_handle(&leaf)),
            kind: &leaf.entity.kind,
            xform: leaf.xform,
            layer: leaf.style.layer,
            bbox,
            status: None,
            instance_path: leaf.key.instance_path,
        }
    }
}

/// Nearest leaf within `tol` that `/api/viewport` shows for the same `shown`; equally near ones
/// resolve to the one drawn last. `spatial::pick_nearest` always skips layers that are off in the
/// file, but the viewport shows those once the user switches them on.
///
/// In a Paper Space `layout`, `at` and `tol` are on the paper: Model Space is picked through the
/// viewports `at` is inside, with its Model Space length and area, below the layout's own entities.
/// A hit in Model Space has `edit_handle` too, the top-level entity an edit of it goes to.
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
    let mut frame = None;
    let mut closest = tol;
    if let Some(layout) = layout {
        for vp in &layout.viewports {
            let style = crate::spatial::resolve_effective_style(&tab.drawing, &vp.style, None);
            if vp.visible && is_shown(&style) && near.intersects(vp.clip_rect) {
                let distance = geom::boundary_distance(at, &vp.boundary());
                if distance <= closest {
                    closest = distance;
                    frame = Some(
                        json!({"kind":"VIEWPORT","type":"VIEWPORT","handle":format!("{:X}",vp.handle),"viewport":viewport_info(vp),"bbox":bbox_json(vp.clip_rect),"distance":distance,"layer":style.layer}),
                    );
                }
            }
            if !vp.active
                || vp
                    .clip_polygon
                    .as_ref()
                    .is_some_and(|p| !crate::clip_poly::point_in_polygon(at, p))
            {
                continue;
            }
            let (r, to_paper) = (vp.clip_rect, vp.model_to_paper);
            let is_inside = r.min_x < at.x && at.x < r.max_x && r.min_y < at.y && at.y < r.max_y;
            let Some(model_near) = view_in(to_paper, near).filter(|_| is_inside) else {
                continue;
            };
            walk_viewport(&tab.drawing, model_near, 0.0, &mut |leaf| {
                let on_paper = leaf.xform.then(to_paper);
                let bbox = geom::entity_bbox(&leaf.entity.kind, on_paper);
                if matches!(leaf.entity.kind, EntityKind::Text { .. })
                    && let (Some(b), Some(p)) = (bbox, &vp.clip_polygon)
                    && !crate::clip_poly::point_in_polygon(geom::midpoint(b), p)
                {
                    return;
                }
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
                        edit_handle: None,
                        instance_path: Vec::new(),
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
        .min_by(|a, b| a.distance.total_cmp(&b.distance));
    if frame.is_some() && hit.as_ref().is_none_or(|h| closest <= h.distance) {
        return frame;
    }
    let hit = hit?;
    let mut json = json!({
        "handle": format!("{:X}", hit.handle),
        "type": hit.kind.type_name(),
        "layer": hit.layer,
        "distance": hit.distance,
        "bbox": bbox_json(hit.bbox),
    });
    if let Some(EntityKind::Text { content, .. }) = hit.kind.logical() {
        json["text"] = json!(content);
    }
    if let Some(status) = hit.status {
        json["diff_status"] = json!(status);
    }
    // In Model Space, where the hit can be edited: a hit inside a block names its INSERT.
    if let Some(handle) = hit.edit_handle.filter(|_| layout.is_none()) {
        if hit.instance_path.is_empty()
            && let Some(owner) = tab.drawing.attribute_owners.get(&handle)
        {
            json["handle"] = json!(format!("{owner:X}"));
            json["edit_handle"] = json["handle"].clone();
        } else {
            json["edit_handle"] = json!(format!("{handle:X}"));
        }
    }
    // What the dynamic block shows for the INSERT the hit is under: the outermost one, whose
    // handle is the drawing's own even where the hit is inside an XREF.
    let owner = hit.instance_path.first().map(|(insert, ..)| insert);
    if let Some(props) = owner.and_then(|insert| tab.drawing.dynamic_props.get(insert)) {
        let props = props
            .iter()
            .map(|(name, value)| json!({ "name": name, "value": value }));
        json["dynamic_props"] = props.collect();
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

/// The sides of a query box, which the spatial index needs finite.
fn finite(view: Aabb) -> std::result::Result<Aabb, String> {
    let sides = [view.min_x, view.min_y, view.max_x, view.max_y];
    match sides.iter().all(|v| v.is_finite()) {
        true => Ok(view),
        false => Err("coordinates must be finite".to_owned()),
    }
}

fn layer_set(layers: Option<&str>) -> Option<HashSet<String>> {
    Some(layers?.split(',').map(str::to_string).collect())
}

/// `GET /api/snap`: a cursor at `(x, y)` with `tol` of reach, in Model Space.
#[derive(Debug, Deserialize)]
pub struct SnapParams {
    pub x: f64,
    pub y: f64,
    pub tol: f64,
    /// Comma-separated [`SnapMode::name`]s; every mode when left out.
    pub modes: Option<String>,
    /// The point a `perp` snap is dropped from, when both are given.
    pub last_x: Option<f64>,
    pub last_y: Option<f64>,
    /// As [`Visibility::layers`].
    pub layers: Option<String>,
}

/// The object snap of `params` on `drawing` as `{ x, y, kind }`, or `null` when nothing is in
/// reach.
pub fn snap_json(drawing: &Drawing, params: &SnapParams) -> std::result::Result<Value, String> {
    let at = Point::new(params.x, params.y);
    finite(Aabb::from_point(at).expand(params.tol))?;
    let modes = match &params.modes {
        None => SnapModes::ALL,
        Some(names) => {
            let names = names.split(',').filter(|name| !name.is_empty());
            let modes = names.map(|name| {
                SnapMode::from_name(name).ok_or_else(|| format!("unknown snap mode: {name}"))
            });
            modes.collect::<std::result::Result<_, _>>()?
        }
    };
    let last = params.last_x.zip(params.last_y);
    let last = last.map(|(x, y)| Point::new(x, y));
    let layers = layer_set(params.layers.as_deref());
    let hit = snap_point(drawing, at, params.tol, last, modes, layers.as_ref());
    Ok(json!(hit))
}

/// `GET /api/select-box`: a selection box in Model Space, a crossing one when `crossing` is 1.
#[derive(Debug, Deserialize)]
pub struct BoxParams {
    pub min_x: f64,
    pub min_y: f64,
    pub max_x: f64,
    pub max_y: f64,
    #[serde(default)]
    pub crossing: u8,
    /// As [`Visibility::layers`].
    pub layers: Option<String>,
}

/// What the box `params` selects of `drawing` as `{ handles, grips, props }`: the top-level
/// entities by handle, and under each handle the grips and the properties it has in the document
/// of `edit`.
pub fn select_box_json(
    drawing: &Drawing,
    edit: &EditSession,
    params: &BoxParams,
) -> std::result::Result<Value, String> {
    let area = Aabb::new(params.min_x, params.min_y, params.max_x, params.max_y);
    let layers = layer_set(params.layers.as_deref());
    let selected = select_box(
        drawing,
        finite(area)?,
        params.crossing != 0,
        layers.as_ref(),
    );
    let handles: Vec<String> = selected.iter().map(|h| format!("{h:X}")).collect();
    let grips: serde_json::Map<String, Value> = handles
        .iter()
        .map(|handle| {
            let grips = grips_for_entity(edit.doc(), handle).unwrap_or_default();
            (handle.clone(), json!(grips))
        })
        .collect();
    let props: serde_json::Map<String, Value> = handles
        .iter()
        .filter_map(|handle| {
            Some((
                handle.clone(),
                json!(entity_props(edit.doc(), handle).ok()?),
            ))
        })
        .collect();
    Ok(json!({ "handles": handles, "grips": grips, "props": props }))
}

/// `GET /api/grips`: `{ handle, grips, props }` of the Model Space entity `handle` names in hex.
pub fn grips_json(edit: &EditSession, handle: &str) -> std::result::Result<Value, String> {
    let grips = grips_for_entity(edit.doc(), handle).map_err(|e| format!("{e:#}"))?;
    let props = entity_props(edit.doc(), handle).map_err(|e| format!("{e:#}"))?;
    let h = crate::edit::resolve_all(edit.doc(), &[handle]).map_err(|e| e.to_string())?[0];
    let attributes: Vec<_> = crate::edit::edit_block::insert_attributes(edit.doc(), h)
        .into_iter()
        .map(|(tag, value, invisible)| json!({ "tag":tag,"value":value,"invisible":invisible }))
        .collect();
    let mut result = json!({ "handle":handle,"grips":grips,"props":props });
    if !attributes.is_empty() {
        result["attributes"] = json!(attributes);
    }
    Ok(result)
}

#[derive(Deserialize)]
pub struct SavedRevision {
    pub rev_id: u64,
}

#[derive(Deserialize)]
pub struct AuditRequest {
    #[serde(default)]
    pub fix: bool,
}

#[derive(Default, Deserialize)]
pub struct PublishRequest {
    #[serde(default)]
    pub scope: Scope,
    pub tab: Option<String>,
    pub layouts: Option<Vec<String>>,
    pub fit: Option<String>,
    pub scale: Option<String>,
    pub plot_style: Option<String>,
    #[serde(default)]
    pub lang: crate::report::ReportLang,
}

impl PublishRequest {
    pub fn pdf<'a>(
        &self,
        drawings: impl IntoIterator<Item = &'a Drawing>,
        sidecars: &HashMap<String, PlotStyleSpec>,
    ) -> Result<Vec<u8>> {
        let style = match self.plot_style.as_deref() {
            None | Some("auto") => PublishPlotStyle::Auto,
            Some("none") => PublishPlotStyle::None,
            name => PublishPlotStyle::Explicit(
                resolve_plot_style(name, sidecars).map_err(anyhow::Error::msg)?,
            ),
        };
        let mut items = vec![];
        for drawing in drawings {
            items.extend(expand_publish_targets(
                drawing,
                self.layouts.as_deref(),
                sidecars,
                &style,
            )?);
        }
        publish_pdf_bytes(
            &items,
            &PublishOptions {
                fit: crate::pdf::PageFit::parse(self.fit.as_deref().unwrap_or("a3"))?,
                scale: PlotScale::parse(self.scale.as_deref().unwrap_or("fit"))?,
                lang: self.lang,
                title: None,
            },
        )
    }
}

#[derive(Deserialize)]
pub struct WblockRequest {
    #[serde(default)]
    pub handles: Vec<String>,
    pub block: Option<String>,
    #[serde(default)]
    pub base_point: [f64; 2],
    pub format: Option<String>,
}
impl WblockRequest {
    pub fn bytes(&self, edit: &EditSession) -> Result<(Vec<u8>, usize)> {
        let dwg = match self.format.as_deref() {
            None | Some("dxf") => false,
            Some("dwg") => true,
            _ => anyhow::bail!("expected dxf or dwg"),
        };
        let handles = crate::edit::resolve_all(edit.doc(), &self.handles)?;
        crate::edit::wblock_bytes(
            edit.doc(),
            &handles,
            self.block.as_deref(),
            self.base_point,
            dwg,
        )
    }
}

/// The JSON body of `POST /api/edit`.
#[derive(Debug, Deserialize)]
pub struct EditBody {
    pub ops: Vec<EditOp>,
    /// The layers the page shows, which a trim or an extend that names no edges cuts against;
    /// left out, the layers the file shows.
    #[serde(default)]
    pub visible_layers: Option<HashSet<String>>,
}

impl EditBody {
    pub fn allows_paper(&self) -> bool {
        self.ops.iter().all(|op| {
            matches!(
                op,
                EditOp::Purge {}
                    | EditOp::Audit { .. }
                    | EditOp::AddLayout { .. }
                    | EditOp::CopyLayout { .. }
                    | EditOp::RenameLayout { .. }
                    | EditOp::DeleteLayout { .. }
                    | EditOp::AddViewport { .. }
                    | EditOp::EditViewport { .. }
                    | EditOp::SetViewportLayers { .. }
            )
        })
    }
    /// Apply the operations to `edit` as one undo step, or none of them.
    pub fn apply(&self, edit: &mut EditSession) -> Result<EditSummary> {
        edit.apply_batch_with_visibility(&self.ops, self.visible_layers.as_ref())
    }
}

/// Which leaves of Model Space [`query_entities`] lists, as `GET /api/query` and `cad_query`
/// name them.
#[derive(Debug, Default, Deserialize)]
pub struct EntityQuery {
    pub block_name: Option<String>,
    pub color_aci: Option<u8>,
    pub linetype: Option<String>,
    pub attr_tag: Option<String>,
    pub attr_value: Option<String>,
    /// A layer name, in any letter case.
    pub layer: Option<String>,
    /// An [`EntityKind::type_name`], in any letter case.
    pub kind: Option<String>,
    /// Text that a TEXT or MTEXT contains, in any letter case.
    pub text: Option<String>,
    /// In a query string, `min_x,min_y,max_x,max_y`.
    #[serde(default, deserialize_with = "bbox_param")]
    pub bbox: Option<Aabb>,
    /// 100 when left out.
    pub limit: Option<usize>,
    pub offset: Option<usize>,
}

/// The box that `min_x,min_y,max_x,max_y` names.
pub fn parse_bbox(sides: &str) -> std::result::Result<Aabb, String> {
    let sides = sides.split(',').map(|side| side.trim().parse().ok());
    match sides.collect::<Option<Vec<f64>>>().as_deref() {
        Some(&[min_x, min_y, max_x, max_y]) => finite(Aabb::new(min_x, min_y, max_x, max_y)),
        _ => Err("bbox must be min_x,min_y,max_x,max_y".to_owned()),
    }
}

fn bbox_param<'de, D: serde::Deserializer<'de>>(
    value: D,
) -> std::result::Result<Option<Aabb>, D::Error> {
    let sides = Option::<String>::deserialize(value)?;
    let bbox = sides.map(|sides| parse_bbox(&sides));
    bbox.transpose().map_err(serde::de::Error::custom)
}

/// The leaves of Model Space that `filter` keeps, blocks included, a page of them at a time:
/// `{ unit, total_matched, returned, offset, has_more, entities }`. Each entity has its own
/// `handle` and the `edit_handle` an edit of it takes, which for a leaf inside a block is the
/// top-level INSERT.
pub fn query_entities(drawing: &Drawing, filter: &EntityQuery) -> Value {
    // A filter sent empty, as a form sends a field left blank, is no filter.
    let given = |value: &Option<String>| value.clone().filter(|value| !value.is_empty());
    let (layer, type_name) = (given(&filter.layer), given(&filter.kind));
    let needle = given(&filter.text).map(|text| text.to_lowercase());
    let (limit, offset) = (filter.limit.unwrap_or(100), filter.offset.unwrap_or(0));
    let mut total = 0;
    let mut entities = Vec::new();
    let (name, tag, value, line) = (
        given(&filter.block_name),
        given(&filter.attr_tag),
        given(&filter.attr_value),
        given(&filter.linetype),
    );
    let mut visit = |leaf: VisitedLeaf| {
        let kind = &leaf.entity.kind;
        let text = match kind.logical() {
            Some(EntityKind::Text { content, .. }) => Some(content),
            _ => None,
        };
        let on_layer = |layer: &String| leaf.style.layer.eq_ignore_ascii_case(layer);
        let is_kind = |name: &String| kind.type_name().eq_ignore_ascii_case(name);
        let has_text = |needle: &String| text.is_some_and(|t| t.to_lowercase().contains(needle));
        let is_match = layer.as_ref().is_none_or(on_layer)
            && type_name.as_ref().is_none_or(is_kind)
            && filter
                .color_aci
                .is_none_or(|c| c > 0 && leaf.style.aci == Some(c))
            && line.as_ref().is_none_or(|s| {
                leaf.style
                    .linetype_name
                    .as_deref()
                    .unwrap_or("CONTINUOUS")
                    .eq_ignore_ascii_case(s)
            })
            && needle.as_ref().is_none_or(has_text);
        if !is_match {
            return;
        }
        if total >= offset && entities.len() < limit {
            let b = leaf.world_bbox;
            let mut row = json!({
                "handle": format!("{:X}", leaf.entity.handle),
                "edit_handle": format!("{:X}", edit_pick_handle(&leaf)),
                "type": kind.type_name(),
                "layer": leaf.style.layer,
                "bbox": [b.min_x, b.min_y, b.max_x, b.max_y],
            });
            if let Some(text) = text {
                row["text"] = json!(text);
            }
            entities.push(row);
        }
        total += 1;
    };
    if name.is_some()
        || tag.is_some()
        || value.is_some()
        || type_name
            .as_ref()
            .is_some_and(|s| s.eq_ignore_ascii_case("insert"))
    {
        // Walk each placement once, including empty blocks and multi-row INSERTs.
        let matched: HashSet<_> = drawing
            .attrs
            .iter()
            .filter(|a| {
                a.layout == "Model"
                    && a.values.iter().any(|(k, v)| {
                        tag.as_ref().is_none_or(|t| k.eq_ignore_ascii_case(t))
                            && value.as_ref().is_none_or(|s| v.eq_ignore_ascii_case(s))
                    })
            })
            .map(|a| a.handle)
            .collect();
        let mut seen = HashSet::new();
        for (entity, &world_bbox) in drawing.entities.iter().zip(&drawing.entity_bboxes) {
            let EntityKind::Insert { block_idx, .. } = entity.kind else {
                continue;
            };
            let handle = entity.handle;
            if name.as_ref().is_some_and(|n| {
                !drawing.blocks[block_idx as usize]
                    .name
                    .eq_ignore_ascii_case(n)
            }) || ((tag.is_some() || value.is_some()) && !matched.contains(&handle))
                || filter.bbox.is_some_and(|b| !b.intersects(world_bbox))
                || !seen.insert(handle)
            {
                continue;
            }
            visit(VisitedLeaf {
                entity,
                world_bbox,
                style: crate::spatial::resolve_effective_style(drawing, &entity.style, None),
                xform: Affine2d::IDENTITY,
                key: crate::model::LeafKey {
                    instance_path: vec![],
                    handle,
                },
            });
        }
    } else {
        match filter.bbox {
            Some(view) => walk_viewport(drawing, view, 0.0, &mut visit),
            None => walk_all_leaves(drawing, &mut visit),
        }
    }
    json!({
        "unit": drawing.unit.short_name(),
        "total_matched": total,
        "returned": entities.len(),
        "offset": offset,
        "has_more": offset.saturating_add(limit) < total,
        "entities": entities,
    })
}

/// The bytes of the export `kind` of `tab`, labelled in `report_opts.lang`; the drawing PDF, and
/// no other kind, is of the Paper Space `layout` when there is one. `load_markup` gives the tab's
/// markup and is called for the two inspection reports only; a markup that belongs to another
/// drawing is a [`ExportError::Conflict`]. `read_photo` gives the bytes of a defect's
/// `photo_path`, and a photo it cannot give fails the report. The PDFs of the drawing and of its
/// sheets are plotted with `plot_style`.
#[allow(clippy::too_many_arguments)]
pub fn export_tab_bytes<LM, RP>(
    kind: ExportKind,
    profile: Option<LintProfile>,
    tab: &TabCore,
    layout: Option<&LayoutSpace>,
    report_opts: &ReportOptions,
    plot_style: &PlotStyleSpec,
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
        plot_style: plot_style.clone(),
        ..PdfOptions::default()
    };
    let bytes = match kind {
        ExportKind::CoordXlsx => {
            return Err(ExportError::BadRequest(
                "coord_xlsx requires a coordination request".into(),
            ));
        }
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
        ExportKind::MeshStl => {
            let mesh =
                mesh_bundle(&tab.drawing).map_err(|e| ExportError::BadRequest(e.to_string()))?;
            Ok(mesh.stl_bytes.to_vec())
        }
        ExportKind::LintXlsx => {
            let lint = profile.map(|p| tab.lint_profile(p));
            lint_xlsx_bytes_with_lang(lint.as_ref().unwrap_or(&tab.lint), lang)
        }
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
        ExportKind::ModifiedDxf => match &tab.edit {
            Some(edit) => edit.export_dxf_bytes(),
            None => return Err(ExportError::BadRequest(NO_EDITS.to_string())),
        },
        ExportKind::ModifiedDwg => return modified_dwg_bytes(tab).map(|(bytes, _)| bytes),
    };
    bytes.map_err(internal)
}

const NO_EDITS: &str = "this drawing has no edits to export";

/// The export `modified_dwg` of `tab`: its drawing with its edits as a DWG file, and the number
/// of table records the writer warns of, which the header `X-Cad-Dwg-Diagnostics` carries. What
/// the writer cannot store fails the export; nothing is left out of the file.
pub fn modified_dwg_bytes(tab: &TabCore) -> std::result::Result<(Vec<u8>, usize), ExportError> {
    let Some(edit) = &tab.edit else {
        return Err(ExportError::BadRequest(NO_EDITS.to_string()));
    };
    let written = edit.export_dwg_bytes();
    written.map_err(|e| ExportError::Internal(format!("{e:#}")))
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

/// A plot style table, an SHX font, or an image that a folder holds beside its drawings.
pub fn is_sidecar_name(name: &str) -> bool {
    let extension = Path::new(name).extension().and_then(|e| e.to_str());
    let sidecars = ["ctb", "stb", "shx", "png", "jpg", "jpeg"];
    extension.is_some_and(|e| {
        sidecars
            .iter()
            .any(|sidecar| e.eq_ignore_ascii_case(sidecar))
    })
}

/// The name, with `/` separators, of a drawing uploaded as the path `raw` below its folder, or
/// `None` for a file that is not a drawing. The path may come from Windows or from Unix; `.`,
/// `..`, and a drive prefix are dropped, so the name stays below the folder.
pub fn folder_upload_name(raw: &str) -> Option<String> {
    folder_name(raw).filter(|name| is_cad_name(name))
}

/// [`folder_upload_name`] for a file that [`is_sidecar_name`]. A sidecar opens no tab.
pub fn folder_sidecar_name(raw: &str) -> Option<String> {
    folder_name(raw).filter(|name| is_sidecar_name(name))
}

/// Which file of an open folder a drawing in its folder `base_dir` names as `req`, an XREF or an
/// image path as the drawing stores it. `drawings` and `sidecars` are the names of the folder's
/// files. `req` is tried below `base_dir`, then below the folder, then by its file name alone
/// whatever the letter case, which is how a path from another machine is found.
pub fn resolve_folder_asset<'a>(
    drawings: impl Iterator<Item = &'a str>,
    sidecars: impl Iterator<Item = &'a str>,
    base_dir: &str,
    req: &str,
) -> Option<&'a str> {
    let names: Vec<&str> = drawings.chain(sidecars).collect();
    let is_part = |part: &&str| !(part.is_empty() || *part == ".");
    let parts: Vec<&str> = req.split(['/', '\\']).filter(is_part).collect();
    let leaf = *parts.last()?;
    let mut below: Vec<&str> = base_dir.split('/').filter(is_part).collect();
    // A path that climbs out of the folder names nothing in it.
    let mut is_inside = true;
    for part in &parts {
        match *part {
            ".." => is_inside &= below.pop().is_some(),
            part => below.push(part),
        }
    }
    let named = |path: String| names.iter().copied().find(|name| **name == path);
    let is_leaf = |name: &&str| {
        name.rsplit('/')
            .next()
            .is_some_and(|l| l.eq_ignore_ascii_case(leaf))
    };
    (named(below.join("/")).filter(|_| is_inside))
        .or_else(|| named(parts.join("/")))
        .or_else(|| names.iter().copied().find(is_leaf))
}

/// Finds the XREFs and raster images that the drawing at `path` names: each is looked for by its
/// path from the drawing's directory, then by its file name in that directory, and read only
/// from inside `scope`. One that is elsewhere is not found.
#[cfg(not(target_arch = "wasm32"))]
pub fn scope_resolver<'a>(
    path: &'a Path,
    scope: &'a bitefoundry_runtime::PathScope,
) -> impl FnMut(&str) -> Option<(String, std::sync::Arc<[u8]>)> + 'a {
    let host = std::fs::canonicalize(path).ok();
    move |req: &str| {
        let dir = host.as_deref().and_then(Path::parent);
        let req = req.replace('\\', "/");
        let leaf = req.rsplit('/').next().unwrap_or_default();
        // A path with a drive is from another machine: only its file name is looked for.
        let relative = [req.as_str(), leaf]
            .into_iter()
            .filter(|path| !path.contains(':'));
        relative.into_iter().find_map(|relative| {
            // Built part by part: a canonical Windows path takes neither `/` nor `..`.
            let mut candidate = dir?.to_path_buf();
            for part in relative.split('/') {
                match part {
                    "" | "." => {}
                    ".." => drop(candidate.pop()),
                    part => candidate.push(part),
                }
            }
            let found = scope.resolve(&candidate, false).ok()?;
            let bytes = std::fs::read(&found).ok()?;
            // The drawing itself keeps the name it was opened by, which is how a cycle is told.
            let name = if host.as_ref() == Some(&found) {
                path
            } else {
                found.as_path()
            };
            Some((name.display().to_string(), bytes.into()))
        })
    }
}

/// Read the drawing at `path` with the XREFs and raster images that [`scope_resolver`] finds
/// for it inside `scope`. One that is elsewhere is reported as unresolved.
#[cfg(not(target_arch = "wasm32"))]
pub fn load_drawing_in_scope(
    path: &Path,
    input_unit: Option<Unit>,
    scope: &bitefoundry_runtime::PathScope,
) -> Result<Drawing> {
    let name = path.display().to_string();
    let bytes = std::fs::read(path).map_err(|e| anyhow::anyhow!("cannot read {name}: {e}"))?;
    let mut resolve = scope_resolver(path, scope);
    crate::load::load_drawing_bytes_with_resolver(&name, &bytes, input_unit, &mut resolve)
}

/// Take up the sidecar `name` of a folder: an `.shx` font is registered, and a `.ctb` or `.stb`
/// table is returned with its file name. `None` for any other file, and for one that is not what its
/// extension says.
pub fn register_sidecar(name: &str, bytes: &[u8]) -> Option<(String, PlotStyleSpec)> {
    let leaf = name.rsplit(['/', '\\']).next().unwrap_or(name);
    let lower = leaf.to_ascii_lowercase();
    if lower.ends_with(".shx") {
        // A file that is no font is passed over, as a text without its font is drawn anyway.
        let _ = crate::shx::register_shx_bytes(leaf, bytes);
    }
    let table = is_plot_style_name(leaf).then(|| load_plot_style_bytes(leaf, bytes).ok());
    Some((leaf.to_owned(), table??))
}

/// [`register_sidecar`] for the `.shx`, `.ctb`, and `.stb` files in `dir`.
#[cfg(not(target_arch = "wasm32"))]
pub fn read_dir_sidecars(dir: &Path) -> Vec<(String, PlotStyleSpec)> {
    let files = std::fs::read_dir(dir).into_iter().flatten().flatten();
    let tables = files.filter_map(|file| {
        let name = file.file_name().to_string_lossy().into_owned();
        let is_sidecar = name.to_ascii_lowercase().ends_with(".shx") || is_plot_style_name(&name);
        let bytes = is_sidecar.then(|| std::fs::read(file.path()).ok())??;
        register_sidecar(&name, &bytes)
    });
    tables.collect()
}

/// Name the plot style tables of a workspace as `plot_styles` and the registered SHX fonts as
/// `shx_fonts` in its `/api/workspace` answer. Each is left out while there is none, so that a
/// workspace without them answers as it did before v0.15.
pub fn add_sidecar_lists(workspace: &mut Value, plot_styles: &HashMap<String, PlotStyleSpec>) {
    let mut tables: Vec<&String> = plot_styles.keys().collect();
    tables.sort_unstable();
    if !tables.is_empty() {
        workspace["plot_styles"] = json!(tables);
    }
    let fonts = crate::shx::registered_shx_names();
    if !fonts.is_empty() {
        workspace["shx_fonts"] = json!(fonts);
    }
}

/// The path `raw` of a file uploaded below a folder, with `/` separators and safe names.
fn folder_name(raw: &str) -> Option<String> {
    let parts = raw.split(['/', '\\']).enumerate();
    let kept = parts.filter(|(i, part)| {
        let is_drive = *i == 0 && part.contains(':');
        !(part.is_empty() || *part == "." || *part == ".." || is_drive)
    });
    let parts: Vec<String> = kept.map(|(_, part)| sanitize_name(part, "_")).collect();
    (!parts.is_empty()).then(|| parts.join("/"))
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

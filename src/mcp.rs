//! JSON-RPC 2.0 MCP server (`cad mcp` stdio + `cad serve` `/mcp`, read-only unless
//! `--mcp-allow-write`) built on `bitefoundry-mcp v0.15.6` with `PathScope` boundary checks,
//! pagination, and `ToolCallResponse::with_image("image/png", png_base64)`. `cad serve` also
//! hears of every call that succeeds, as an [`AgentAction`], through its [`LiveViewerBridge`].
//!
//! Implemented by Wave 3B Worker 9 (`M5-Mcp`); the observer and `cad_focus` are v0.9, the
//! bridge, `cad_viewer_state`, and the 3D camera of `cad_focus` v0.11, and `cad_create_2d` and
//! `cad_create_3d` v0.19.

use std::cell::RefCell;
use std::cmp::Reverse;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Result, anyhow};
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use bitefoundry_mcp::{
    Args, BoxFuture, McpError, McpHandler, McpResult, McpServerConfig, McpToolDef, ToolCallOutput,
    ToolCallResponse,
};
use bitefoundry_runtime::{PathScope, write_atomic_no_follow};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::batch::collect_cad_files_in_scope;
use crate::cad_gen::{self, CreatedFiles, CreatedModelUpdate, PathLock};
use crate::coord::{self, CoordOptions};
use crate::diff::{DiffOptions, LayerDelta, diff_drawings};
use crate::edit::{EditOp, EditSession};
use crate::geom;
use crate::grep::grep_files;
use crate::lint::{LintOptions, lint_drawing, load_lint_rules, write_lint_xlsx};
use crate::load::load_drawing;
use crate::markup::{
    Defect, DefectGeometry, append_defect, load_markup, lock_path_for, sidecar_path_for,
};
use crate::model::{Drawing, Unit};
use crate::pdf::{PageFit, PdfOptions, write_diff_pdf, write_drawing_pdf};
use crate::render::{
    PngOptions, RenderTheme, render_diff_png, render_drawing_png, write_drawing_svg,
};
use crate::report::{
    ReportLang, ReportOptions, write_diff_docx, write_inspection_docx, write_inspection_pdf,
};
use crate::sanitize::{SanitizeOptions, write_sanitized};
use crate::sheets::{detect_sheets, detect_sheets_in_files, write_sheets_pdf, write_sheets_xlsx};
use crate::spatial::{Aabb, Point, VisitedLeaf, walk_all_leaves, walk_viewport};
use crate::tables::{ExtractedTable, extract_tables, write_tables_xlsx};
use crate::takeoff::{
    TakeoffOptions, compute_takeoff, diff_takeoff, write_diff_xlsx, write_takeoff_xlsx,
};
use crate::workspace::{EntityQuery, query_entities, table_page_json};

const DEFAULT_LIMIT: usize = 50;
/// Rows per detail list of `cad_diff`, largest changes first, so the lists fit one response together.
const DIFF_ROWS: usize = 20;
const LEAF_TYPES: [&str; 10] = [
    "INSERT", "LINE", "POLYLINE", "CIRCLE", "ARC", "ELLIPSE", "SPLINE", "HATCH", "TEXT", "MTEXT",
];
/// The `op` of each [`EditOp`].
const EDIT_OPS: &[&str] = &[
    "add_line",
    "add_revcloud",
    "add_polyline",
    "add_rect",
    "add_circle",
    "add_arc",
    "add_text",
    "move",
    "copy",
    "rotate",
    "scale",
    "mirror",
    "erase",
    "set_layer",
    "edit_text",
    "move_grip",
    "offset",
    "trim",
    "extend",
    "fillet",
    "chamfer",
    "stretch",
    "join",
    "break",
    "explode",
    "array_rect",
    "array_polar",
    "add_dim_linear",
    "add_dim_aligned",
    "add_dim_radius",
    "add_dim_diameter",
    "add_hatch",
    "set_properties",
    "upsert_layer",
    "delete_layer",
    "create_block",
    "insert_block",
    "edit_attributes",
    "add_dim_angular",
    "align",
    "purge",
    "audit",
    "add_layout",
    "copy_layout",
    "rename_layout",
    "delete_layout",
    "add_viewport",
    "edit_viewport",
    "set_viewport_layers",
];

/// The `type` of each entity of `cad_create_2d`.
const DRAW_TYPES: [&str; 7] = ["line", "polyline", "rect", "circle", "arc", "text", "dim"];
/// The `type` of each part of `cad_create_3d`.
const PART_TYPES: [&str; 8] = [
    "box", "cylinder", "tube", "cone", "sphere", "extrude", "revolve", "mesh",
];

/// What a tool call that succeeded looked at, for the people watching the `cad serve` viewer.
#[derive(Debug, Clone, Default)]
pub struct AgentAction {
    pub tool: String,
    /// The drawing, as its canonical path inside the root.
    pub file: Option<PathBuf>,
    /// `"Model"` or a Paper Space layout name, when the tool knows which one `bbox` is in.
    pub layout: Option<String>,
    pub bbox: Option<Aabb>,
    /// The markup sidecar of `file` changed.
    pub reload_markup: bool,
    pub summary: String,
    /// How far `cad_focus` turns the 2D view clockwise, in degrees from 0 up to 360.
    pub rotation: Option<f64>,
    /// Where `cad_focus` puts the camera of a 3D model.
    pub camera_3d: Option<Camera3d>,
    /// The file name of the 3D tab `camera_3d` is for. Such a tab is open in the browser alone.
    pub model_file: Option<String>,
    /// `cad_focus` asks the viewer for the frame `camera_3d` sees.
    pub capture: bool,
    /// `cad_create_2d` wrote `file`: a tab that shows it is to read it again.
    pub reload_file: bool,
    /// The model a create or extrusion tool wrote for the viewer to fetch.
    pub created_model: Option<CreatedModelUpdate>,
}

/// The camera `cad_focus` gives a 3D model. A field left out keeps what `preset` gives it, or
/// else what the viewer has.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Camera3d {
    /// One of `CAMERA_PRESETS`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preset: Option<String>,
    /// Degrees, kept from 0 up to 360.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub azimuth: Option<f64>,
    /// Degrees from -90 to 90.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub elevation: Option<f64>,
    /// Times the distance that fits the model, from 0.05 to 20.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub distance_factor: Option<f64>,
    /// `[x, y, z]` in file coordinates.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<[f64; 3]>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub edges: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub part_id: Option<String>,
}

const CAMERA_PRESETS: [&str; 7] = ["iso", "top", "bottom", "front", "back", "left", "right"];

impl Camera3d {
    /// This camera with its azimuth from 0 up to 360, or what is wrong with it.
    fn checked(mut self) -> McpResult<Self> {
        let refuse = |what: &str| Err(McpError::invalid_params(format!("'camera_3d': {what}")));
        if let Some(preset) = &self.preset
            && !CAMERA_PRESETS.contains(&preset.as_str())
        {
            return refuse(&format!(
                "preset must be one of {}",
                CAMERA_PRESETS.join(", ")
            ));
        }
        let angles = [self.azimuth, self.elevation, self.distance_factor];
        let mut numbers = angles
            .into_iter()
            .flatten()
            .chain(self.target.into_iter().flatten());
        if !numbers.all(f64::is_finite) {
            return refuse("numbers must be finite");
        }
        if self.elevation.is_some_and(|e| !(-90.0..=90.0).contains(&e)) {
            return refuse("elevation must be from -90 to 90");
        }
        if self
            .distance_factor
            .is_some_and(|d| !(0.05..=20.0).contains(&d))
        {
            return refuse("distance_factor must be from 0.05 to 20");
        }
        self.azimuth = self.azimuth.map(turn);
        Ok(self)
    }
}

/// `degrees` from 0 up to 360.
fn turn(degrees: f64) -> f64 {
    // A tiny negative angle rounds up to 360 itself.
    degrees.rem_euclid(360.0) % 360.0
}

/// The viewer of `cad serve`, as its `/mcp` tools reach it. No method reads a drawing.
pub trait LiveViewerBridge: Send + Sync {
    /// Tell the watching pages of a tool call that succeeded, before its answer is sent.
    fn on_action(&self, action: AgentAction);

    /// `{ connected, active_tab, tabs }`: whether a page is watching, and the tabs it last told of.
    fn viewer_state(&self) -> Value;

    /// The PNG of the frame `action.camera_3d` sees, drawn by a watching page that is told of
    /// `action` with this. Fails at once when no page watches.
    fn capture_3d(&self, action: AgentAction) -> BoxFuture<'_, McpResult<Vec<u8>>>;
}

pub struct CadMcpHandler {
    scope: PathScope,
    tools: Vec<McpToolDef>,
    bridge: Option<Arc<dyn LiveViewerBridge>>,
    /// What `cad_create_2d` and `cad_create_3d` wrote in this session.
    created: Arc<CreatedFiles>,
}

impl CadMcpHandler {
    pub fn new(root: PathBuf) -> Result<Self> {
        Ok(Self {
            scope: PathScope::new(&root, true)?,
            tools: tool_defs(false),
            bridge: None,
            created: Arc::default(),
        })
    }

    /// The server of a viewer: `bridge` hears of every call, and `cad_focus` and
    /// `cad_viewer_state` are offered.
    pub fn with_live_bridge(root: PathBuf, bridge: Arc<dyn LiveViewerBridge>) -> Result<Self> {
        Ok(Self {
            scope: PathScope::new(&root, true)?,
            tools: tool_defs(true),
            bridge: Some(bridge),
            created: Arc::default(),
        })
    }

    pub fn server_config(read_only: bool) -> McpServerConfig {
        McpServerConfig::new("cad", env!("CARGO_PKG_VERSION")).with_read_only(read_only)
    }
}

impl McpHandler for CadMcpHandler {
    fn tools(&self) -> &[McpToolDef] {
        &self.tools
    }

    fn call_tool<'a>(
        &'a self,
        name: &'a str,
        args: Value,
    ) -> BoxFuture<'a, McpResult<ToolCallOutput>> {
        Box::pin(async move {
            let response = self.call_tool_response(name, args).await?;
            Ok(response.into_output())
        })
    }

    fn call_tool_response<'a>(
        &'a self,
        name: &'a str,
        args: Value,
    ) -> BoxFuture<'a, McpResult<ToolCallResponse>> {
        Box::pin(async move {
            let tool = self.tools.iter().find(|t| t.name == name);
            let tool = tool.ok_or_else(|| McpError::unknown_tool(name))?;
            if let Some(known) = tool.input_schema["properties"].as_object() {
                let known: Vec<&str> = known.keys().map(String::as_str).collect();
                Args::new(&args)?.reject_unknown(&known)?;
            }
            let bridge = self.bridge.as_deref();
            if let (Some(bridge), "cad_viewer_state") = (bridge, name) {
                let state = bridge.viewer_state();
                let tabs = state["tabs"].as_array().map_or(0, Vec::len);
                bridge.on_action(AgentAction {
                    tool: name.to_owned(),
                    summary: format!("{tabs} open tabs"),
                    ..AgentAction::default()
                });
                return ToolCallOutput::json_structured(&state).map(Into::into);
            }
            // Parsing and rendering are CPU-bound; `cad serve` answers other requests meanwhile.
            let (scope, tool_name) = (self.scope.clone(), tool.name.clone());
            let created = self.created.clone();
            let ran =
                tokio::task::spawn_blocking(move || run_tool(&scope, &created, &tool_name, &args));
            let ran = ran.await;
            // `_lock` is on the file a create tool wrote, until the viewer has been told of it:
            // the calls on one file reach the feed in the order they wrote.
            let (response, action, _lock) =
                ran.map_err(|e| McpError::internal(format!("{name}: {e}")))??;
            let Some(bridge) = bridge else {
                return Ok(response);
            };
            // The page draws the frame, so the wait for it is not on a blocking thread.
            if action.capture {
                let png = bridge.capture_3d(action).await?;
                return Ok(response.with_image("image/png", STANDARD.encode(png)));
            }
            bridge.on_action(action);
            Ok(response)
        })
    }
}

/// Run the MCP server over stdio.
pub fn run_stdio(root: PathBuf, read_only: bool) -> Result<()> {
    let handler = CadMcpHandler::new(root)?;
    let config = CadMcpHandler::server_config(read_only);
    tokio::runtime::Runtime::new()?.block_on(bitefoundry_mcp::run_stdio(config, handler))?;
    Ok(())
}

/// The tools of `cad mcp`, and with `live` also `cad_focus` and `cad_viewer_state`, which need a
/// viewer.
fn tool_defs(live: bool) -> Vec<McpToolDef> {
    let unit = || json!({ "type": "string", "enum": ["mm", "cm", "m", "in", "ft"] });
    let text = |about: &str| json!({ "type": "string", "description": about });
    let number = |about: &str| json!({ "type": "number", "description": about });
    let count = |min: u32| json!({ "type": "integer", "minimum": min });
    let numbers = |len: usize, about: &str| {
        json!({
            "type": "array", "items": { "type": "number" },
            "minItems": len, "maxItems": len, "description": about,
        })
    };
    let file = || text("DWG or DXF path inside the server root");
    let bbox = || numbers(4, "[min_x, min_y, max_x, max_y] in drawing coordinates");
    let point = || numbers(2, "[x, y] in drawing coordinates");
    let theme = || json!({ "type": "string", "enum": ["light", "dark", "plotter"] });
    let tol = || number("Matching tolerance in units of the new drawing (default 1 mm)");
    let schema = |required: &[&str], properties: Value| {
        json!({
            "type": "object", "properties": properties,
            "required": required, "additionalProperties": false,
        })
    };
    let lang = || json!({"type":"string","enum":["en","ko"],"default":"en"});
    let coord_options = || {
        let overrides = json!({"type":"array", "items":schema(&["layer","role"], json!({
            "layer": text("Layer name"), "role": text("Coordination role in snake_case")
        }))});
        schema(
            &[],
            json!({
                "base_layers": overrides, "overlay_layers": overrides,
                "use_suggested_defaults":{"type":"boolean"}, "roles_confirmed":{"type":"boolean"},
                "align_tol_mm":{"type":"number"}, "size_tol_mm":{"type":"number"},
                "match_radius_mm":{"type":"number"}, "cluster_radius_mm":{"type":"number"},
                "rules":{"type":"array","items":{"type":"string"}},
                "premises":{"type":"object","description":"Project premises, including floor, revisions, alignment and statutory inputs"}
            }),
        )
    };

    // One `json!` of all the fields of an entity or a part would pass the macro recursion limit.
    let fields = |fields: Vec<(&str, Value)>| -> Value {
        let named = fields
            .into_iter()
            .map(|(name, field)| (name.to_owned(), field));
        Value::Object(named.collect())
    };
    let plain = |kind: &str| json!({ "type": kind });
    let draw_fields = fields(vec![
        ("type", json!({ "type": "string", "enum": DRAW_TYPES })),
        ("layer", plain("string")),
        ("x1", plain("number")),
        ("y1", plain("number")),
        ("x2", plain("number")),
        ("y2", plain("number")),
        (
            "points",
            json!({ "type": "array", "minItems": 2, "items": point() }),
        ),
        ("closed", plain("boolean")),
        ("x", plain("number")),
        ("y", plain("number")),
        ("w", plain("number")),
        ("h", plain("number")),
        ("cx", plain("number")),
        ("cy", plain("number")),
        ("r", plain("number")),
        (
            "start_deg",
            number("Counter-clockwise start angle in degrees"),
        ),
        ("end_deg", number("Counter-clockwise end angle in degrees")),
        ("text", plain("string")),
        ("height", plain("number")),
        ("rotation", plain("number")),
        (
            "offset",
            number("From the span to the dimension line, on its left when positive"),
        ),
    ]);
    let part_fields = fields(vec![
        ("name", plain("string")),
        ("color", text("Hex RGB color like #c84b31")),
        ("type", json!({ "type": "string", "enum": PART_TYPES })),
        ("size", numbers(3, "[sx, sy, sz] of a box")),
        ("center", numbers(3, "[x, y, z]")),
        ("translate", numbers(3, "[x, y, z]")),
        (
            "rotate_deg",
            numbers(3, "[rx, ry, rz] about X, then Y, then Z"),
        ),
        ("radius", plain("number")),
        ("outer_radius", plain("number")),
        ("inner_radius", plain("number")),
        ("bottom_radius", plain("number")),
        ("top_radius", plain("number")),
        ("height", plain("number")),
        (
            "segments",
            json!({ "type": "integer", "minimum": 8, "maximum": 64 }),
        ),
        ("axis", json!({ "type": "string", "enum": ["x", "y", "z"] })),
        ("from", numbers(3, "Start [x, y, z] of a cylinder strut")),
        ("to", numbers(3, "End [x, y, z] of a cylinder strut")),
        (
            "profile",
            json!({
                "type": "array", "items": point(),
                "description": "[[x, y], ...] of an extrude, or [[r, z], ...] of a revolve",
            }),
        ),
        ("depth", number("Of an extrude")),
        ("z0", number("Where an extrude starts (default 0)")),
        (
            "vertices",
            json!({
                "type": "array", "items": numbers(3, "[x, y, z]"), "description": "Of a mesh",
            }),
        ),
        (
            "faces",
            json!({
                "type": "array",
                "items": {
                    "type": "array", "minItems": 3, "maxItems": 3,
                    "items": { "type": "integer", "minimum": 0 },
                },
                "description": "Of a mesh: [i, j, k] vertex indices, counter-clockwise seen \
                                from outside",
            }),
        ),
    ]);

    let strings = || json!({"type":"array","items":{"type":"string"}});
    let mut tools = vec![
        McpToolDef::read_only(
            "cad_info",
            "Summarize a drawing: version, unit, entity counts, blocks, layers, and extents.",
            schema(&["file"], json!({ "file": file(), "input_unit": unit() })),
        ),
        McpToolDef::read_only(
            "cad_query",
            "List drawing entities, including those inside blocks, filtered by layer, type, text, \
             or bounding box. Each has its own handle and the edit_handle that cad_edit takes. \
             Page with limit and offset.",
            schema(
                &["file"],
                json!({
                    "file": file(), "input_unit": unit(), "layer": text("Layer name"),
                    "block_name":text("Top-level block"),"color_aci":{"type":"integer","minimum":1,"maximum":255},
                    "linetype":text("Effective linetype"),"attr_tag":text("Attribute tag"),"attr_value":text("Attribute value"),
                    "entity_type": { "type": "string", "enum": LEAF_TYPES },
                    "text_contains": text("Case-insensitive text to find in TEXT and MTEXT"),
                    "bbox": bbox(), "limit": count(1), "offset": count(0),
                }),
            ),
        ),
        McpToolDef::read_only(
            "cad_measure",
            "Measure the distance between two points, and/or the total length, closed area, and \
             count of entities on a layer or touching a bounding box (whole drawing by default).",
            schema(
                &["file"],
                json!({
                    "file": file(), "input_unit": unit(), "out_unit": unit(),
                    "point_a": point(), "point_b": point(),
                    "layer": text("Layer name"), "bbox": bbox(),
                }),
            ),
        ),
        McpToolDef::read_only(
            "cad_diff",
            "Compare two revisions: change counts, changed regions, and quantity deltas, largest \
             changes first.",
            schema(
                &["old_file", "new_file"],
                json!({
                    "old_file": file(), "new_file": file(), "tol": tol(),
                    "input_unit": unit(), "out_unit": unit(),
                }),
            ),
        ),
        McpToolDef::read_only(
            "cad_takeoff",
            "Quantity takeoff: block counts, lengths and areas per layer, and totals. limit and \
             offset page the block and layer rows together.",
            schema(
                &["file"],
                json!({
                    "file": file(), "input_unit": unit(), "out_unit": unit(),
                    "limit": count(1), "offset": count(0),
                }),
            ),
        ),
        McpToolDef::read_only(
            "cad_render_png",
            "Render a drawing, or its changes since diff_old, to a PNG image.",
            schema(
                &["file"],
                json!({
                    "file": file(), "input_unit": unit(),
                    "diff_old": text("Older revision to compare against"),
                    "width": count(1), "height": count(1), "theme": theme(), "bbox": bbox(),
                }),
            ),
        ),
        McpToolDef::read_only(
            "cad_markup_list",
            "List the field defects recorded for a drawing. Page with limit and offset.",
            schema(
                &["file"],
                json!({
                    "file": file(), "input_unit": unit(), "limit": count(1), "offset": count(0),
                }),
            ),
        ),
        McpToolDef::read_only(
            "cad_grep",
            "Find text in a drawing or in every drawing below a folder: model space, layouts, \
             blocks, attributes, dimensions, leaders, and tables. File names in the result are \
             relative to the server root. Page with limit and offset.",
            schema(
                &["path", "query"],
                json!({
                    "path": text("DWG/DXF file or directory inside the server root"),
                    "query": text("Case-insensitive substring to search"),
                    "input_unit": unit(), "limit": count(1), "offset": count(0),
                }),
            ),
        ),
        McpToolDef::read_only(
            "cad_lint",
            "Check a drawing before it is issued: an assumed unit, entities on layer 0, duplicate              geometry, unclosed polylines, empty or broken text, and layer names when rules is              given. Findings come most severe first. Page with limit and offset.",
            schema(
                &["file"],
                json!({
                    "file": file(), "input_unit": unit(),
                    "profile": {"type":"string","enum":["default","aia","iso13567","ks","compliance"]},
                    "rules": {"oneOf":[text("Path to lint rules JSON inside the server root"),{"type":"object","description":"Inline lint rule overrides"}]},
                    "limit": count(1), "offset": count(0),
                }),
            ),
        ),
        McpToolDef::read_only(
            "cad_sheets",
            "List the sheets of a drawing or of every drawing below a folder: Paper Space layouts,              or frames side by side in Model Space, each with its sheet number, title, scale,              revision, date, and bounds. File names in the result are relative to the server              root. Page with limit and offset.",
            schema(
                &["path"],
                json!({
                    "path": text("DWG/DXF file or directory inside the server root"),
                    "input_unit": unit(), "limit": count(1), "offset": count(0),
                }),
            ),
        ),
        McpToolDef::read_only(
            "cad_tables",
            "List the tables of a drawing: native ACAD_TABLEs and schedules drawn from lines and \
             text, each with its layout, bounds, size, and title. With table (an index from that \
             list), page the rows of one table as grid, where a merged cell holds its text at its \
             top left and \"\" elsewhere, and merges lists [top, left, bottom, right] in 0-based \
             rows and columns of the whole table. Page with limit and offset; a page of long rows \
             ends early, and the next one starts at offset plus the rows returned.",
            schema(
                &["file"],
                json!({
                    "file": file(), "input_unit": unit(),
                    "table": {
                        "type": "integer", "minimum": 0,
                        "description": "Index of the table whose rows to page",
                    },
                    "limit": count(1), "offset": count(0),
                }),
            ),
        ),
        McpToolDef::read_only(
            "cad_coord",
            "Suggest drawing layer roles (layers) or run coordination checks (run). Continue with next_offset. Set roles_confirmed only after reviewing assignments.",
            schema(
                &["file"],
                json!({
                    "file":file(), "overlay_file":file(), "input_unit":unit(),
                    "mode":{"type":"string","enum":["layers","run"],"default":"run"},
                    "lang":lang(), "options":coord_options(), "limit":count(1), "offset":count(0)
                }),
            ),
        ),
        McpToolDef::write(
            "cad_markup_add",
            "Record a field defect or design-review comment in the drawing's .cad-markup.json sidecar.",
            schema(
                &["file", "code", "kind", "geometry", "points"],
                json!({
                    "file": file(), "input_unit": unit(),
                    "code": text("Markup label shown on the drawing, e.g. C-01 or RFI-01"),
                    "kind": {
                        "type": "string",
                        "enum": ["C", "MC", "SC", "SP", "DL", "L", "EF", "RE", "RFI", "RV", "LN"],
                        "description": "Facility defects: C crack, MC map cracking, SC scaling, SP spalling, \
                                        DL delamination, L leakage, EF efflorescence, RE exposed rebar. \
                                        Design review: RFI query, RV design review, LN drawing lint",
                    },
                    "geometry": { "type": "string", "enum": ["line", "polygon", "point"] },
                    "points": { "type": "array", "items": point(), "minItems": 1 },
                    "width_mm": number("Crack width"), "length_m": number("Length"),
                    "area_m2": number("Area"), "count_ea": count(0),
                    "member": text("Structural member"), "memo": text("Note"),
                    "inspector": text("Inspector name"),
                }),
            ),
        ),
        McpToolDef::write(
            "cad_export",
            "Write a standalone block to a new DXF or DWG, or produce PDF, XLSX, DOCX, PNG, STL, or SVG, replacing an earlier \
             export at the same path. The drawing itself is never changed.",
            schema(
                &["file", "kind", "output"],
                json!({
                    "kind": {
                        "type": "string",
                        "enum": [
                            "publish_pdf","wblock_dxf","wblock_dwg",
                            "diff_pdf", "drawing_pdf", "takeoff_xlsx", "diff_xlsx",
                            "report_docx", "report_pdf", "png", "svg", "stl",
                            "lint_xlsx", "sheets_pdf", "sheets_xlsx", "tables_xlsx", "diff_docx", "coord_xlsx",
                        ],
                    },
                    "file": file(),
                    "overlay_file":file(), "lang":lang(), "options":coord_options(),
                    "old_file": text("Older revision; required for diff_pdf, diff_xlsx, and \
                                      diff_docx, and makes png show the changes"),
                    "output": text("Output path inside the server root, with the extension of kind"),
                    "input_unit": unit(), "out_unit": unit(), "tol": tol(),
                    "layouts":{"type":"array","items":{"type":"string"}},"scale":text("fit or 1:N"),
                    "plot_style":text("auto, none, monochrome, grayscale or a plot table beside the drawing"),
                    "handles":{"type":"array","items":{"type":"string"}},"block":text("Block name"),
                    "base_point":{"type":"array","items":{"type":"number"},"minItems":2,"maxItems":2},
                    "fit": text("PDF page: a4, a3, letter (:landscape or :portrait), or WxHmm"),
                    "width": count(1), "height": count(1), "theme": theme(),
                    "title": text("PDF or report title"),
                    "inspector": text("Inspector name on the report"),
                }),
            ),
        ),
        McpToolDef::write(
            "cad_sanitize",
            "Write a copy of a drawing without its author, path, printer, and third-party \
             metadata, for sending it outside the office. The drawing itself is never changed, \
             and output must be a new file with the extension of file.",
            schema(
                &["file", "output"],
                json!({
                    "file": file(),
                    "output": text("New DWG or DXF path inside the server root; a file that \
                                    exists is refused"),
                    "drop_layers": {
                        "type": "array", "items": { "type": "string" },
                        "description": "Layers to delete with everything on them",
                    },
                    "keep_third_party_xdata": {
                        "type": "boolean",
                        "description": "Keep the XDATA of third-party applications (default false)",
                    },
                }),
            ),
        ),
        McpToolDef::write(
            "cad_edit",
            "Edit Model Space, layouts, and viewports, and write the result as a new DXF \
             or DWG file, as the extension of output says. The drawing itself is never changed. \
             The operations are applied in order, all or none. A modify operation names entities \
             by the edit_handle of cad_query.",
            schema(
                &["file", "output", "operations"],
                json!({
                    "file": file(),
                    "output": text("New .dxf or .dwg path inside the server root; a file that \
                                    exists is refused"),
                    "operations": {
                        "type": "array", "minItems": 1,
                        "description": "Coordinates in drawing units, angles in degrees, layer \
                            optional (default 0, created when new): \
                            add_line{layer,x1,y1,x2,y2} add_polyline{layer,points:[[x,y]],closed} \
                            add_revcloud{layer,points:[[x,y]],arc_length,bulge,color,tag,text_height} \
                            add_rect{layer,x,y,w,h} add_circle{layer,cx,cy,r} \
                            add_arc{layer,cx,cy,r,start_deg,end_deg} \
                            add_text{layer,x,y,height,rotation_deg,text} move{handles,dx,dy} \
                            copy{handles,dx,dy} rotate{handles,cx,cy,angle_deg} \
                            scale{handles,cx,cy,factor} mirror{handles,x1,y1,x2,y2,keep_source} \
                            erase{handles} set_layer{handles,layer} edit_text{handle,text,height} \
                            move_grip{handle,grip_index,x,y} \
                            offset{handle,distance,side_point:[x,y]} \
                            trim{target,cutting_edges,pick_point:[x,y]} \
                            extend{target,boundary_edges,pick_point:[x,y]} (without edges: \
                            every other curve the drawing shows) \
                            fillet{first,second,radius,pick1:[x,y],pick2:[x,y]} \
                            chamfer{first,second,dist1,dist2,pick1,pick2} \
                            stretch{handles,crossing_box:[min_x,min_y,max_x,max_y],dx,dy} \
                            join{handles,tol} break{handle,p1:[x,y],p2:[x,y]} explode{handles} \
                            array_rect{handles,cols,rows,col_spacing,row_spacing} \
                            array_polar{handles,cx,cy,count,total_angle_deg,rotate_items} \
                            add_dim_linear{layer,p1,p2,line_pos,angle_deg,text_override,text_height} \
                            add_dim_aligned{layer,p1,p2,line_pos,text_override,text_height} \
                            add_dim_radius{layer,center,chord_point,text_override,text_height} \
                            add_dim_diameter{layer,p1,p2,text_override,text_height} \
                            add_hatch{layer,boundary:[[x,y]],solid,pattern,scale,angle_deg,color} \
                            (pattern: ANSI31, ANSI32, ANSI37, CROSS, NET, or DOTS) \
                            set_properties{handles,layer,color,lineweight,linetype} \
                            upsert_layer{name,color,lineweight,linetype,on,frozen} \
                            create_block{name,base_point,handles,attdefs,keep_source} \
                            insert_block{name,layer,pos,scale_x,scale_y,rotation_deg,attr_values} \
                            edit_attributes{handle,attr_values} \
                            add_dim_angular{layer,vertex,p1,p2,arc_point,text_override,text_height} \
                            align{handles,src1,dst1,src2,dst2,scale_to_fit} \
                            purge{} \
                            audit{fix} \
                            add_layout{name,paper_mm,plot_style_sheet} \
                            copy_layout{source,new_name} \
                            rename_layout{old_name,new_name} \
                            delete_layout{name} \
                            add_viewport{layout,layer,center,width,height,view_center,scale,view_height,twist_deg,locked,frozen_layers,clip_polygon,clip_circle} \
                            edit_viewport{layout,handle,center,width,height,view_center,scale,view_height,twist_deg,locked,active,clip_polygon,clip_circle,clear_clip} \
                            set_viewport_layers{layout,handle,freeze,thaw} \
                            delete_layer{name}. color is by_layer, by_block, aci:<1..255>, or \
                            #RRGGBB; lineweight is by_layer, by_block, default, or a standard \
                            width in mm such as 0.25",
                        "items": {
                            "type": "object", "required": ["op"],
                            "properties": { "op": { "type": "string", "enum": EDIT_OPS } },
                        },
                    },
                    "input_unit": unit(),
                }),
            ),
        ),
        McpToolDef::write(
            "cad_create_2d",
            "Create a new 2D drawing from scratch as a .dxf or .dwg file, or with append: true \
             add layers and entities to a drawing this tool made earlier in this session. A file \
             that exists is never replaced, and any other drawing is edited with cad_edit. \
             Entity fields by type: line (x1,y1,x2,y2), polyline (points [[x,y],...], closed?), \
             rect (x,y,w,h), circle (cx,cy,r), arc (cx,cy,r,start_deg,end_deg counter-clockwise), \
             text (x,y,text,height?,rotation?), dim (x1,y1,x2,y2,offset?,text?,height?), which is \
             an aligned dimension. An entity without a layer is on A-GEOM; default sizes scale \
             with unit.",
            schema(
                &["file", "entities"],
                json!({
                    "file": text("New .dxf or .dwg path inside the server root"),
                    "unit": unit(),
                    "append": {
                        "type": "boolean",
                        "description": "Add to the drawing this tool made at file, in the unit \
                                        it has",
                    },
                    "layers": {
                        "type": "array",
                        "items": {
                            "type": "object", "required": ["name"],
                            "properties": {
                                "name": { "type": "string" },
                                "color": {
                                    "type": "integer", "minimum": 1, "maximum": 255,
                                    "description": "AutoCAD ACI color (default 7): 1 red, \
                                        2 yellow, 3 green, 4 cyan, 5 blue, 6 magenta, 7 white, \
                                        8 gray, 30 orange",
                                },
                            },
                        },
                    },
                    "entities": {
                        "type": "array", "minItems": 1,
                        "items": {
                            "type": "object", "required": ["type"],
                            "properties": draw_fields,
                        },
                    },
                }),
            ),
        ),
        McpToolDef::write(
            "cad_create_3d",
            "Create a new multi-part colored 3D model from scratch as a binary .stl file, or \
             with append: true add parts after the ones a binary STL already has. A file that \
             exists is never replaced. Give each part only the fields of its type: box (size \
             [sx,sy,sz], center?), cylinder (radius,height,axis?,center?; or as a strut from \
             [x,y,z] to [x,y,z] with radius, which ignores rotate_deg and center), tube \
             (outer_radius,inner_radius,height,axis?,center?), cone (bottom_radius,top_radius?,\
             height,axis?,center?), sphere (radius,center?), extrude (profile [[x,y],...] simple \
             polygon, depth, z0?), revolve (profile [[r,z],...] around Z; repeat the first point \
             at the end for a hollow ring, else open ends close on the axis), mesh (vertices, \
             faces). A shape is turned by rotate_deg [rx,ry,rz] and then moved by center and \
             translate. The answer measures each part: volume is null for one that is not \
             closed.",
            schema(
                &["file", "parts"],
                json!({
                    "file": text("New .stl path inside the server root"),
                    "unit": unit(),
                    "append": {
                        "type": "boolean",
                        "description": "Add to the binary STL at file, in the unit it has",
                    },
                    "parts": {
                        "type": "array", "minItems": 1,
                        "items": {
                            "type": "object", "required": ["type"],
                            "properties": part_fields,
                        },
                    },
                }),
            ),
        ),
        McpToolDef::write(
            "cad_extrude_3d",
            "Extrude a plan to a new colored STL. Add meta.origin_offset to local model coordinates to recover drawing coordinates.",
            schema(
                &["file", "out"],
                json!({
                    "file":file(), "out":text("New .stl path inside the server root"), "input_unit":unit(),
                    "wall_height_mm":plain("number"), "wall_thickness_mm":plain("number"),
                    "door_height_mm":plain("number"), "window_sill_mm":plain("number"),
                    "window_head_mm":plain("number"), "include_slab":plain("boolean"),
                    "slab_thickness_mm":plain("number"), "wall_layers":strings(),
                    "column_layers":strings(), "door_layers":strings(), "window_layers":strings(),
                    "visible_layers":strings(),
                }),
            ),
        ),
        McpToolDef::write(
            "cad_script",
            "Run AutoCAD commands from script or script_file on a blank drawing or a copy of in_file. Write a new DXF or DWG.",
            schema(
                &["out_file"],
                json!({
                    "script":text("Command text"),"script_file":text("Path to .scr commands"),
                    "in_file":file(),"out_file":text("New DXF or DWG path"),"unit":unit(),
                }),
            ),
        ),
        McpToolDef::write(
            "cad_import_pdf",
            "Import vector PDF paths, fills and text into a new DXF or DWG.",
            schema(
                &["in_file", "out_file"],
                json!({
                    "in_file":text("Vector PDF path"),"out_file":text("New DXF or DWG path"),"unit":unit(),
                    "options":{"type":"object","description":"One-based pages, scale, layer_prefix, import_text and import_fills"},
                }),
            ),
        ),
    ];
    if live {
        tools.push(McpToolDef::read_only(
            "cad_focus",
            "Point the people watching the cad serve viewer at a drawing, and optionally at a \
             layout, a region, and a clockwise rotation of it. Or, with camera_3d, turn the \
             camera of a 3D model that is open in the viewer, and with capture also get the \
             frame it sees as a PNG image.",
            schema(
                &[],
                json!({
                    "file": text("DWG or DXF path inside the server root, which a 2D focus \
                                  needs; with camera_3d, the file name of an open 3D tab \
                                  (default: the 3D tab in view, else the newest one)"),
                    "layout": text("Model, or a Paper Space layout name"),
                    "bbox": bbox(),
                    "rotation": number("Clockwise rotation of the 2D view in degrees"),
                    "camera_3d": {
                        "type": "object", "additionalProperties": false,
                        "description": "Camera of a 3D model; not with layout, bbox, or rotation",
                        "properties": {
                            "preset": { "type": "string", "enum": CAMERA_PRESETS },
                            "azimuth": number("Degrees around the vertical axis"),
                            "elevation": { "type": "number", "minimum": -90, "maximum": 90 },
                            "distance_factor": {
                                "type": "number", "minimum": 0.05, "maximum": 20,
                                "description": "Times the distance that fits the model",
                            },
                            "target": numbers(3, "[x, y, z] in file coordinates"),
                            "edges": { "type": "boolean", "description": "Draw the edges" },
                            "part_id": text("A part id from cad_viewer_state to look at"),
                        },
                    },
                    "capture": {
                        "type": "boolean",
                        "description": "With camera_3d, return the 3D frame as a PNG image",
                    },
                    "note": text("Shown in the viewer's activity list"),
                }),
            ),
        ));
        tools.push(McpToolDef::read_only(
            "cad_viewer_state",
            "Whether a browser is watching the cad serve viewer, and the 2D and 3D tabs open in \
             it with the one in view.",
            schema(&[], json!({})),
        ));
    }
    tools
}

fn run_tool(
    scope: &PathScope,
    created: &CreatedFiles,
    name: &str,
    args: &Value,
) -> McpResult<(ToolCallResponse, AgentAction, Option<PathLock>)> {
    let call = Call {
        scope,
        created,
        args: Args::new(args)?,
        seen: RefCell::default(),
        lock: RefCell::default(),
    };
    let response = respond(&call, name)?;
    let mut action = call.seen.into_inner();
    action.tool = name.to_owned();
    Ok((response, action, call.lock.into_inner()))
}

fn respond(call: &Call, name: &str) -> McpResult<ToolCallResponse> {
    let output = match name {
        "cad_info" => info(call)?,
        "cad_query" => query(call)?,
        "cad_measure" => measure(call)?,
        "cad_diff" => diff(call)?,
        "cad_takeoff" => takeoff(call)?,
        "cad_render_png" => {
            let (output, png) = render(call)?;
            let output = ToolCallOutput::json_structured(&output)?;
            return Ok(ToolCallResponse::from(output).with_image("image/png", STANDARD.encode(png)));
        }
        "cad_markup_list" => markup_list(call)?,
        "cad_grep" => grep(call)?,
        "cad_lint" => lint(call)?,
        "cad_sheets" => sheets(call)?,
        "cad_tables" => tables(call)?,
        "cad_coord" => return cad_coord(call).map(Into::into),
        "cad_extrude_3d" => extrude_3d(call)?,
        "cad_markup_add" => markup_add(call)?,
        "cad_export" => export(call)?,
        "cad_sanitize" => sanitize(call)?,
        "cad_edit" => edit(call)?,
        "cad_script" => script(call)?,
        "cad_import_pdf" => import_pdf(call)?,
        "cad_create_2d" => create_2d(call)?,
        "cad_create_3d" => create_3d(call)?,
        "cad_focus" => focus(call)?,
        _ => return Err(McpError::unknown_tool(name)),
    };
    ToolCallOutput::json_structured(&output).map(Into::into)
}

fn failed(e: anyhow::Error) -> McpError {
    McpError::coded("cad_failed", format!("{e:#}"))
}

// ── Arguments ───────────────────────────────────────────────────────────────

struct Call<'a> {
    scope: &'a PathScope,
    created: &'a CreatedFiles,
    args: Args<'a>,
    /// Noted by the tool once it has succeeded.
    seen: RefCell<AgentAction>,
    /// On the file a create tool wrote, for the caller to keep.
    lock: RefCell<Option<PathLock>>,
}

impl Call<'_> {
    /// Note what this call looked at: the drawing, and the `bbox` to show of it in `layout`
    /// (`""` when the tool does not know the layout).
    fn saw(&self, file: Option<&Path>, layout: &str, bbox: Option<Aabb>, summary: String) {
        *self.seen.borrow_mut() = AgentAction {
            file: file.map(Path::to_path_buf),
            layout: (!layout.is_empty()).then(|| layout.to_owned()),
            bbox: bbox.filter(|b| !b.is_empty()),
            summary,
            ..AgentAction::default()
        };
    }

    fn optional<T: DeserializeOwned>(&self, key: &str) -> McpResult<Option<T>> {
        match self.args.get(key) {
            None | Some(Value::Null) => Ok(None),
            Some(value) => T::deserialize(value)
                .map(Some)
                .map_err(|e| McpError::invalid_params(format!("'{key}': {e}"))),
        }
    }

    fn required<T: DeserializeOwned>(&self, key: &str) -> McpResult<T> {
        self.optional(key)?.ok_or_else(|| missing(key))
    }

    /// A string argument read by one of the CLI parsers.
    fn parsed<T>(&self, key: &str, parse: impl Fn(&str) -> Option<T>) -> McpResult<Option<T>> {
        let Some(raw) = self.args.optional_str(key)? else {
            return Ok(None);
        };
        let value = parse(&raw)
            .ok_or_else(|| McpError::invalid_params(format!("'{key}': unsupported '{raw}'")))?;
        Ok(Some(value))
    }

    fn unit(&self, key: &str) -> McpResult<Option<Unit>> {
        self.parsed(key, Unit::from_cli_str)
    }

    fn bbox(&self) -> McpResult<Option<Aabb>> {
        let corners: Option<[f64; 4]> = self.optional("bbox")?;
        Ok(corners.map(|[x0, y0, x1, y1]| Aabb::new(x0, y0, x1, y1)))
    }

    fn page(&self) -> McpResult<(usize, usize)> {
        let limit = self
            .args
            .bounded_usize("limit", DEFAULT_LIMIT, 1, usize::MAX)?;
        Ok((limit, self.args.optional_usize("offset")?.unwrap_or(0)))
    }

    fn confine(&self, raw: &Path) -> McpResult<PathBuf> {
        self.scope
            .resolve(raw, true)
            .map_err(|e| McpError::invalid_params(format!("'{}': {e}", raw.display())))
    }

    fn optional_path(&self, key: &str) -> McpResult<Option<PathBuf>> {
        let raw = self.args.optional_str(key)?;
        raw.map(|raw| self.confine(Path::new(&raw))).transpose()
    }

    fn path(&self, key: &str) -> McpResult<PathBuf> {
        self.optional_path(key)?.ok_or_else(|| missing(key))
    }

    fn options<T: DeserializeOwned>(&self, skip: &[&str]) -> McpResult<T> {
        let mut fields = self.args.as_map().clone();
        for key in skip {
            fields.remove(*key);
        }
        serde_json::from_value(Value::Object(fields))
            .map_err(|e| McpError::invalid_params(e.to_string()))
    }

    fn load_scoped(&self, path: &Path) -> McpResult<Drawing> {
        crate::workspace::load_drawing_in_scope(path, self.unit("input_unit")?, self.scope)
            .map_err(failed)
    }

    fn load(&self, path: &Path) -> McpResult<Drawing> {
        load_drawing(path, self.unit("input_unit")?).map_err(failed)
    }

    /// Links at the sidecar paths must not lead out of the root either.
    fn confine_sidecar(&self, drawing: &Path) -> McpResult<()> {
        let sidecar = sidecar_path_for(drawing);
        self.confine(&lock_path_for(&sidecar))?;
        self.confine(&sidecar).map(drop)
    }

    fn png_options(&self, width: u32, height: u32) -> McpResult<PngOptions> {
        Ok(PngOptions {
            width: self.optional("width")?.unwrap_or(width),
            height: self.optional("height")?.unwrap_or(height),
            theme: self
                .parsed("theme", RenderTheme::from_cli_str)?
                .unwrap_or(RenderTheme::Light),
            ..PngOptions::default()
        })
    }
}

fn missing(key: &str) -> McpError {
    McpError::invalid_params(format!("missing required argument: '{key}'"))
}

// ── Read tools ──────────────────────────────────────────────────────────────

fn info(call: &Call) -> McpResult<Value> {
    let file = call.path("file")?;
    let d = call.load(&file)?;
    let mut entity_counts: BTreeMap<&str, usize> = BTreeMap::new();
    for entity in &d.entities {
        *entity_counts.entry(entity.kind.type_name()).or_default() += 1;
    }
    let seen = format!("{} entities on {} layers", d.entities.len(), d.layers.len());
    call.saw(Some(&file), "", d.world_bbox, seen);
    let mut result = json!({
        "file": d.source_path,
        "version": d.version,
        "code_page": d.code_page,
        "unit": d.unit.short_name(),
        "unit_assumed": d.unit_assumed,
        "entity_counts": entity_counts,
        "block_count": d.blocks.len(),
        "layer_count": d.layers.len(),
        "world_bbox": d.world_bbox.map(corners),
        "skipped_types": d.skipped_types,
        "skipped_cycles": d.skipped_cycles,
    });
    if let Some(mesh) = d.mesh3d {
        result["mesh3d"] = json!(mesh.summary);
    }
    Ok(result)
}

fn query(call: &Call) -> McpResult<Value> {
    let entity_type = call.parsed("entity_type", |raw| {
        LEAF_TYPES.into_iter().find(|t| t.eq_ignore_ascii_case(raw))
    })?;
    let (limit, offset) = call.page()?;
    let filter = EntityQuery {
        block_name: call.optional("block_name")?,
        color_aci: call.optional("color_aci")?,
        linetype: call.optional("linetype")?,
        attr_tag: call.optional("attr_tag")?,
        attr_value: call.optional("attr_value")?,
        layer: call.args.optional_str("layer")?,
        kind: entity_type.map(str::to_owned),
        text: call.args.optional_str("text_contains")?,
        bbox: call.bbox()?,
        limit: Some(limit),
        offset: Some(offset),
    };
    let file = call.path("file")?;
    let output = query_entities(&call.load(&file)?, &filter);
    let first: Option<[f64; 4]> = Deserialize::deserialize(&output["entities"][0]["bbox"]).ok();
    let first = first.map(|[x0, y0, x1, y1]| Aabb::new(x0, y0, x1, y1));
    let seen = format!("{} entities matched", output["total_matched"]);
    call.saw(Some(&file), "", first, seen);
    Ok(output)
}

fn measure(call: &Call) -> McpResult<Value> {
    let points: (Option<[f64; 2]>, Option<[f64; 2]>) =
        (call.optional("point_a")?, call.optional("point_b")?);
    let layer = call.args.optional_str("layer")?;
    let bbox = call.bbox()?;
    let file = call.path("file")?;
    let d = call.load(&file)?;
    let out_unit = call.unit("out_unit")?.unwrap_or(d.unit);
    let scale = d.unit.scale_to(out_unit);

    let mut output = json!({ "unit": out_unit.short_name(), "unit_assumed": d.unit_assumed });
    let has_points = match points {
        (Some([ax, ay]), Some([bx, by])) => {
            output["distance"] = json!(Point::new(ax, ay).dist(Point::new(bx, by)) * scale);
            true
        }
        (None, None) => false,
        (None, _) => return Err(missing("point_a")),
        (_, None) => return Err(missing("point_b")),
    };
    if !has_points || layer.is_some() || bbox.is_some() {
        let (mut count, mut length, mut area) = (0, 0.0, 0.0);
        walk_filtered(&d, layer.as_deref(), bbox, &mut |leaf| {
            count += 1;
            length += geom::entity_length(&leaf.entity.kind, leaf.xform);
            area += geom::entity_closed_area(&leaf.entity.kind, leaf.xform);
        });
        output["entity_count"] = json!(count);
        output["total_length"] = json!(length * scale);
        output["closed_area"] = json!(area * scale * scale);
        output["area_unit"] = json!(format!("{}^2", out_unit.short_name()));
    }
    let seen = match output["distance"].as_f64() {
        Some(distance) => format!("distance {distance:.3} {}", out_unit.short_name()),
        None => format!("{} entities measured", output["entity_count"]),
    };
    let ends = points.0.zip(points.1);
    let span = ends.and_then(|(a, b)| Aabb::from_points([a, b].map(|[x, y]| Point::new(x, y))));
    call.saw(Some(&file), "", bbox.or(span).or(d.world_bbox), seen);
    Ok(output)
}

fn diff(call: &Call) -> McpResult<Value> {
    let tol = call.optional("tol")?;
    let out_unit = call.unit("out_unit")?;
    let old = call.load(&call.path("old_file")?)?;
    let new_file = call.path("new_file")?;
    let new = call.load(&new_file)?;
    let mut report = diff_drawings(&old, &new, DiffOptions { tol });
    let top = report.clusters.first();
    let top = top.map(|c| Aabb::new(c.min_x, c.min_y, c.max_x, c.max_y));
    let changed = &report.summary;
    let seen = format!(
        "{} added, {} removed, {} modified",
        changed.added, changed.removed, changed.modified
    );
    call.saw(Some(&new_file), "", top.or(new.world_bbox), seen);
    let opts = TakeoffOptions { out_unit };
    let mut delta = diff_takeoff(&compute_takeoff(&old, opts), &compute_takeoff(&new, opts));

    let changes = |d: &LayerDelta| d.added + d.removed + d.modified + d.layer_changed;
    let mut by_layer: Vec<_> = report.by_layer.iter().collect();
    by_layer.sort_by_key(|(_, d)| Reverse(changes(d)));
    let by_layer: Vec<Value> = by_layer
        .into_iter()
        .map(|(layer, d)| {
            let mut row = json!(d);
            row["layer"] = json!(layer);
            row
        })
        .collect();

    let cluster_count = report.clusters.len();
    report.clusters.truncate(DIFF_ROWS);
    let text_change_count = report.text_changes.len();
    report.text_changes.truncate(DIFF_ROWS);
    delta.blocks.retain(|b| b.delta != 0);
    delta
        .blocks
        .sort_by_key(|b| Reverse(b.delta.unsigned_abs()));
    let changed_blocks = delta.blocks.len();
    delta.blocks.truncate(DIFF_ROWS);
    delta
        .layers
        .retain(|l| l.delta_length != 0.0 || l.delta_area != 0.0);
    delta
        .layers
        .sort_by(|a, b| b.delta_length.abs().total_cmp(&a.delta_length.abs()));
    let changed_layers = delta.layers.len();
    delta.layers.truncate(DIFF_ROWS);

    // The response cap can only shorten lists at the root, so none are nested.
    Ok(json!({
        "old_file": report.old_file,
        "new_file": report.new_file,
        "unit": report.unit.short_name(),
        "unit_assumed": old.unit_assumed || new.unit_assumed,
        "tol": report.tol,
        "summary": report.summary,
        "by_layer": by_layer,
        "cluster_count": cluster_count,
        "clusters": report.clusters,
        "total_text_changes": text_change_count,
        "text_changes": report.text_changes,
        "takeoff": {
            "out_unit": delta.out_unit.short_name(),
            "delta_block_instances": delta.delta_block_instances,
            "delta_length": delta.delta_length,
            "delta_area": delta.delta_area,
            "changed_block_rows": changed_blocks,
            "changed_layer_rows": changed_layers,
        },
        "takeoff_blocks": delta.blocks,
        "takeoff_layers": delta.layers,
    }))
}

fn takeoff(call: &Call) -> McpResult<Value> {
    let (limit, offset) = call.page()?;
    let out_unit = call.unit("out_unit")?;
    let file = call.path("file")?;
    let d = call.load(&file)?;
    let report = compute_takeoff(&d, TakeoffOptions { out_unit });
    let rows = report.blocks.len().max(report.layers.len());
    let seen = format!(
        "{} block instances, {} layers measured",
        report.total_block_instances,
        report.layers.len()
    );
    call.saw(Some(&file), "", d.world_bbox, seen);
    Ok(json!({
        "file": report.file,
        "input_unit": report.input_unit.short_name(),
        "unit_assumed": report.unit_assumed,
        "out_unit": report.out_unit.short_name(),
        "total_block_instances": report.total_block_instances,
        "total_length": report.total_length,
        "total_area": report.total_area,
        "block_rows": report.blocks.len(),
        "layer_rows": report.layers.len(),
        "offset": offset,
        "has_more": has_more(offset, limit, rows),
        "blocks": page_of(&report.blocks, offset, limit),
        "layers": page_of(&report.layers, offset, limit),
    }))
}

fn render(call: &Call) -> McpResult<(Value, Vec<u8>)> {
    let mut opts = call.png_options(1024, 768)?;
    opts.bbox = call.bbox()?;
    let old = call.optional_path("diff_old")?;
    let file = call.path("file")?;
    let d = call.load(&file)?;
    let old = old.map(|path| call.load(&path)).transpose()?;
    let png = draw_png(&d, old.as_ref(), None, &opts).map_err(failed)?;
    let seen = format!("rendered {} x {} px", opts.width, opts.height);
    call.saw(Some(&file), "", opts.bbox.or(d.world_bbox), seen);
    let output = json!({
        "file": d.source_path,
        "diff_old": old.map(|o| o.source_path),
        "width": opts.width,
        "height": opts.height,
        "unit": d.unit.short_name(),
        "bbox": opts.bbox.or(d.world_bbox).map(corners),
    });
    Ok((output, png))
}

fn markup_list(call: &Call) -> McpResult<Value> {
    let (limit, offset) = call.page()?;
    let file = call.path("file")?;
    call.confine_sidecar(&file)?;
    let d = call.load(&file)?;
    let markup = load_markup(&file, d.unit).map_err(failed)?;
    let defects = page_of(&markup.file.defects, offset, limit);
    let total = markup.file.defects.len();
    call.saw(Some(&file), "", d.world_bbox, format!("{total} defects"));
    Ok(json!({
        "etag": markup.etag,
        "unit": markup.file.unit.short_name(),
        "total": total,
        "returned": defects.len(),
        "offset": offset,
        "has_more": has_more(offset, limit, total),
        "defects": defects,
    }))
}

fn grep(call: &Call) -> McpResult<Value> {
    let (limit, offset) = call.page()?;
    let query = call.args.required_str("query")?;
    let input_unit = call.unit("input_unit")?;
    let files = collect_cad_files_in_scope(&call.path("path")?, call.scope).map_err(failed)?;
    let report = grep_files(&files, call.scope.root(), &query, input_unit);
    let matches = page_of(&report.matches, offset, limit);
    let seen = format!("{} matches for \"{query}\"", report.matches.len());
    match matches.first() {
        Some(first) => {
            // The match is named below the root, which is where its drawing is.
            let file = call.scope.root().unwrap_or(Path::new("")).join(&first.file);
            let at = Aabb::from_point(Point::new(first.x, first.y));
            call.saw(Some(&file), &first.layout, Some(at), seen);
        }
        None => call.saw(None, "", None, seen),
    }
    Ok(json!({
        "query": report.query,
        "files_scanned": report.files_scanned,
        "total_matches": report.matches.len(),
        "offset": offset,
        "limit": limit,
        "matches": matches,
        "errors": report.errors,
    }))
}

fn lint(call: &Call) -> McpResult<Value> {
    let (limit, offset) = call.page()?;
    let rules = match call.args.get("rules") {
        Some(Value::String(_)) => Some(load_lint_rules(&call.path("rules")?).map_err(failed)?),
        _ => call.optional("rules")?,
    };
    let rules = crate::lint::LintRules::with_profile_override(call.optional("profile")?, rules);
    let file = call.path("file")?;
    let d = call.load(&file)?;
    let report = lint_drawing(&d, &LintOptions { rules });
    let findings = page_of(&report.findings, offset, limit);
    let count = report.summary;
    let seen = format!(
        "{} findings ({} errors, {} warnings, {} info)",
        count.total, count.errors, count.warnings, count.infos
    );
    // A finding about the whole drawing has no place to show.
    match findings.iter().find(|finding| finding.bbox.is_some()) {
        Some(placed) => call.saw(Some(&file), &placed.layout, placed.bbox, seen),
        None => call.saw(Some(&file), "", d.world_bbox, seen),
    }
    Ok(json!({
        "file": report.file,
        "unit": report.unit.short_name(),
        "summary": report.summary,
        "by_rule": report.by_rule,
        "offset": offset,
        "has_more": has_more(offset, limit, report.findings.len()),
        "findings": findings,
    }))
}

fn sheets(call: &Call) -> McpResult<Value> {
    let (limit, offset) = call.page()?;
    let input_unit = call.unit("input_unit")?;
    let files = collect_cad_files_in_scope(&call.path("path")?, call.scope).map_err(failed)?;
    let report = detect_sheets_in_files(&files, call.scope.root(), input_unit);
    let seen = format!(
        "{} sheets in {} drawings",
        report.rows.len(),
        report.files_scanned
    );
    match (files.as_slice(), report.rows.first()) {
        // One drawing: its sheets on the layout of the first one. A folder is only listed.
        ([file], Some(first)) => {
            let layout = &first.sheet.layout;
            let on_layout = report.rows.iter().filter(|row| row.sheet.layout == *layout);
            let around = on_layout.fold(Aabb::EMPTY, |all, row| all.union(row.sheet.bbox));
            call.saw(Some(file), layout, Some(around), seen);
        }
        ([file], None) => call.saw(Some(file), "", None, seen),
        _ => call.saw(None, "", None, seen),
    }
    Ok(json!({
        "files_scanned": report.files_scanned,
        "total_sheets": report.rows.len(),
        "offset": offset,
        "has_more": has_more(offset, limit, report.rows.len()),
        "sheets": page_of(&report.rows, offset, limit),
        "errors": report.errors,
    }))
}

fn coord_report(
    call: &Call,
    file: &Path,
    base: &Drawing,
    overlay: Option<&Path>,
) -> McpResult<coord::CoordReport> {
    let opts: CoordOptions = call.optional("options")?.unwrap_or_default();
    let lang = call.optional("lang")?.unwrap_or(ReportLang::En);
    let other = overlay.map(|path| call.load_scoped(path)).transpose()?;
    let name = overlay.map(crate::workspace::file_name);
    coord::run_coord(
        base,
        &crate::workspace::file_name(file),
        other.as_ref().zip(name.as_deref()),
        &opts,
        lang,
    )
    .map_err(|e| McpError::invalid_params(e.to_string()))
}

fn cad_coord(call: &Call) -> McpResult<ToolCallOutput> {
    const BUDGET: usize = 24_000;
    let file = call.path("file")?;
    let overlay = call.optional_path("overlay_file")?;
    let offset = call.args.optional_usize("offset")?.unwrap_or_default();
    let limit = call.args.optional_usize("limit")?;
    if limit == Some(0) {
        return Err(McpError::invalid_params("limit must be positive"));
    }
    let base = call.load_scoped(&file)?;
    let page = match call.args.optional_str("mode")?.as_deref().unwrap_or("run") {
        "layers" => {
            let layers = coord::suggest_layer_map(&base);
            let other = match overlay {
                Some(path) => coord::suggest_layer_map(&call.load_scoped(&path)?),
                None => Vec::new(),
            };
            call.saw(
                Some(&file),
                "",
                None,
                format!("{} layers", layers.len() + other.len()),
            );
            json!(coord::page_coord_layers(
                &layers, &other, offset, limit, BUDGET
            ))
        }
        "run" => {
            let report = coord_report(call, &file, &base, overlay.as_deref())?;
            call.saw(
                Some(&file),
                "",
                None,
                format!("{} coordination items", report.items.len()),
            );
            json!(coord::page_coord_run(&report, offset, limit, BUDGET))
        }
        _ => return Err(McpError::invalid_params("mode must be layers or run")),
    };
    let text = crate::workspace::coord_page_json(&page, BUDGET)
        .map_err(|e| McpError::invalid_params(e.to_string()))?;
    Ok(ToolCallOutput::text(text).with_structured_content(page))
}

fn tables(call: &Call) -> McpResult<Value> {
    let (limit, offset) = call.page()?;
    let index = call.args.optional_usize("table")?;
    let file = call.path("file")?;
    let report = extract_tables(&call.load(&file)?);
    let total = report.tables.len();
    let describe = |index: usize, t: &ExtractedTable| {
        let mut row = json!({
            "index": index, "layout": t.layout, "source": t.source, "bbox": corners(t.bbox),
            "rows": t.rows, "cols": t.cols,
        });
        if let Some(handle) = &t.handle {
            row["handle"] = json!(handle);
        }
        row
    };
    let Some(index) = index else {
        let page = page_of(&report.tables, offset, limit);
        let seen = format!("{total} tables");
        match page.first() {
            Some(first) => call.saw(Some(&file), &first.layout, Some(first.bbox), seen),
            None => call.saw(Some(&file), "", None, seen),
        }
        let rows = page.iter().enumerate().map(|(i, t)| {
            let mut row = describe(offset + i, t);
            row["title"] = json!(t.title());
            row
        });
        return Ok(json!({
            "unit": report.unit.short_name(),
            "total_tables": total,
            "offset": offset,
            "has_more": has_more(offset, limit, total),
            "tables": rows.collect::<Vec<_>>(),
        }));
    };
    let page = table_page_json(&report, index, offset, limit).map_err(McpError::invalid_params)?;
    let table = &report.tables[index];
    let seen = format!("table {index}: {} x {} cells", table.rows, table.cols);
    call.saw(Some(&file), &table.layout, Some(table.bbox), seen);
    Ok(page)
}

// ── Write tools ─────────────────────────────────────────────────────────────

fn markup_add(call: &Call) -> McpResult<Value> {
    let text = |key: &str| Ok::<_, McpError>(call.args.optional_str(key)?.unwrap_or_default());
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    let defect = Defect {
        id: format!("def_{:x}", now.as_nanos()),
        code: call.args.required_str("code")?,
        kind: call.required("kind")?,
        geometry: call.required("geometry")?,
        points: call.required("points")?,
        width_mm: call.optional("width_mm")?,
        length_m: call.optional("length_m")?,
        area_m2: call.optional("area_m2")?,
        count_ea: call.optional("count_ea")?,
        member: text("member")?,
        memo: text("memo")?,
        photo_path: None,
        inspector: text("inspector")?,
        updated_at: rfc3339(now.as_secs()),
    };
    let fits = match defect.geometry {
        DefectGeometry::Point => defect.points.len() == 1,
        DefectGeometry::Line => defect.points.len() >= 2,
        DefectGeometry::Polygon => defect.points.len() >= 3,
    };
    if !fits {
        return Err(McpError::invalid_params(
            "'points': a point takes 1, a line at least 2, and a polygon at least 3",
        ));
    }
    let file = call.path("file")?;
    call.confine_sidecar(&file)?;
    let d = call.load(&file)?;
    let id = defect.id.clone();
    let around = Aabb::from_points(defect.points.iter().map(|&[x, y]| Point::new(x, y)));
    let seen = format!("defect {} added", defect.code);
    let etag = append_defect(&file, d.unit, defect).map_err(failed)?;
    call.saw(Some(&file), "", around, seen);
    call.seen.borrow_mut().reload_markup = true;
    Ok(json!({ "id": id, "etag": etag }))
}

#[derive(Clone, Copy, PartialEq, Deserialize)]
#[serde(rename_all = "snake_case")]
enum ExportKind {
    PublishPdf,
    WblockDxf,
    WblockDwg,
    DiffPdf,
    DrawingPdf,
    TakeoffXlsx,
    DiffXlsx,
    ReportDocx,
    ReportPdf,
    Png,
    Svg,
    Stl,
    LintXlsx,
    SheetsPdf,
    SheetsXlsx,
    TablesXlsx,
    CoordXlsx,
    DiffDocx,
}

impl ExportKind {
    const fn extension(self) -> &'static str {
        match self {
            Self::WblockDxf => "dxf",
            Self::WblockDwg => "dwg",
            Self::PublishPdf
            | Self::DiffPdf
            | Self::DrawingPdf
            | Self::ReportPdf
            | Self::SheetsPdf => "pdf",
            Self::TakeoffXlsx
            | Self::DiffXlsx
            | Self::LintXlsx
            | Self::SheetsXlsx
            | Self::CoordXlsx
            | Self::TablesXlsx => "xlsx",
            Self::ReportDocx | Self::DiffDocx => "docx",
            Self::Png => "png",
            Self::Svg => "svg",
            Self::Stl => "stl",
        }
    }
}

fn export(call: &Call) -> McpResult<Value> {
    let kind: ExportKind = call.required("kind")?;
    let file = call.path("file")?;
    let old_file = call.optional_path("old_file")?;
    let output = call.path("output")?;
    if kind != ExportKind::CoordXlsx && call.args.get("options").is_some() {
        return Err(McpError::invalid_params("options requires kind coord_xlsx"));
    }
    let overlay = call.optional_path("overlay_file")?;
    if output == file || old_file.as_ref() == Some(&output) || overlay.as_ref() == Some(&output) {
        return Err(McpError::invalid_params(format!(
            "output '{}' would overwrite an input drawing",
            output.display()
        )));
    }
    // Also keeps every other drawing, markup sidecar, and field photo from being replaced.
    let extension = kind.extension();
    if !output
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case(extension))
    {
        return Err(McpError::invalid_params(format!(
            "output '{}' must end with .{extension}",
            output.display()
        )));
    }
    if matches!(kind, ExportKind::WblockDxf | ExportKind::WblockDwg) {
        let req = crate::workspace::WblockRequest {
            handles: call.optional("handles")?.unwrap_or_default(),
            block: call.optional("block")?,
            base_point: call.optional("base_point")?.unwrap_or_default(),
            format: Some(extension.to_owned()),
        };
        let session = EditSession::from_bytes(
            &file.to_string_lossy(),
            &std::fs::read(&file).map_err(|e| failed(e.into()))?,
        )
        .map_err(failed)?;
        let (bytes, n) = req.bytes(&session).map_err(failed)?;
        use std::io::Write;
        std::fs::File::create_new(&output)
            .and_then(|mut f| f.write_all(&bytes))
            .map_err(|e| failed(e.into()))?;
        let mut result = json!({"output":output,"bytes":bytes.len()});
        if kind == ExportKind::WblockDwg {
            result["dwg_diagnostics"] = json!(n);
        }
        call.saw(
            Some(&file),
            "",
            None,
            format!("exported {}", output.display()),
        );
        return Ok(result);
    }
    let title = call.args.optional_str("title")?;
    let page = PdfOptions {
        fit: match call.args.optional_str("fit")? {
            Some(spec) => PageFit::parse(&spec)
                .map_err(|e| McpError::invalid_params(format!("'fit': {e:#}")))?,
            None => PageFit::default(),
        },
        title: title.clone(),
        ..PdfOptions::default()
    };
    let cover = ReportOptions {
        title,
        inspector: call.args.optional_str("inspector")?,
        ..ReportOptions::default()
    };
    let default_size = PngOptions::default();
    let image = call.png_options(default_size.width, default_size.height)?;
    let tol = call.optional("tol")?;
    let quantities = TakeoffOptions {
        out_unit: call.unit("out_unit")?,
    };
    if matches!(kind, ExportKind::ReportDocx | ExportKind::ReportPdf) {
        call.confine_sidecar(&file)?;
    }

    let d = if matches!(kind, ExportKind::PublishPdf | ExportKind::CoordXlsx) {
        call.load_scoped(&file)?
    } else {
        call.load(&file)?
    };
    let old = old_file.map(|path| call.load(&path)).transpose()?;
    let markup = || load_markup(&file, d.unit).map(|m| m.file);
    let written = match (kind, &old) {
        (ExportKind::WblockDxf | ExportKind::WblockDwg, _) => unreachable!(),
        (ExportKind::PublishPdf, _) => {
            let req = crate::workspace::PublishRequest {
                layouts: call.optional("layouts")?,
                fit: call.optional("fit")?,
                scale: call.optional("scale")?,
                plot_style: call.optional("plot_style")?,
                ..Default::default()
            };
            let mut styles = std::collections::HashMap::new();
            for name in d
                .layouts
                .iter()
                .filter_map(|l| l.plot_style_sheet.as_deref())
                .chain(req.plot_style.as_deref())
            {
                if let Some(dir) = file.parent()
                    && let Ok(p) = call.confine(&dir.join(name))
                    && crate::workspace::is_plot_style_name(name)
                    && let Ok(bytes) = std::fs::read(p)
                    && let Ok(style) = crate::plot_style::load_plot_style_bytes(name, &bytes)
                {
                    styles.insert(name.to_owned(), style);
                }
            }
            req.pdf([&d], &styles)
                .and_then(|pdf| Ok(write_atomic_no_follow(&output, &pdf)?))
        }
        (ExportKind::DiffPdf | ExportKind::DiffXlsx | ExportKind::DiffDocx, None) => {
            return Err(missing("old_file"));
        }
        (ExportKind::DiffPdf, Some(old)) => {
            write_diff_pdf(&diff_drawings(old, &d, DiffOptions { tol }), &page, &output)
        }
        (ExportKind::DiffXlsx, Some(old)) => {
            let report = diff_drawings(old, &d, DiffOptions { tol });
            let new = compute_takeoff(&d, quantities);
            let delta = diff_takeoff(&compute_takeoff(old, quantities), &new);
            write_diff_xlsx(&new, &delta, &report.text_changes, &output)
        }
        (ExportKind::DiffDocx, Some(old)) => {
            let report = diff_drawings(old, &d, DiffOptions { tol });
            let new = compute_takeoff(&d, quantities);
            let delta = diff_takeoff(&compute_takeoff(old, quantities), &new);
            // In meters, as the viewer exports it, unless the call names a unit.
            let delta = delta.in_unit(quantities.out_unit.unwrap_or(Unit::Meters));
            write_diff_docx(&report, &delta, &cover, &output)
        }
        (ExportKind::DrawingPdf, _) => write_drawing_pdf(&d, &page, &output),
        (ExportKind::TakeoffXlsx, _) => {
            write_takeoff_xlsx(&compute_takeoff(&d, quantities), None, &output)
        }
        (ExportKind::ReportDocx, _) => {
            markup().and_then(|m| write_inspection_docx(&d, &m, &cover, &output))
        }
        (ExportKind::ReportPdf, _) => {
            markup().and_then(|m| write_inspection_pdf(&d, &m, &cover, &output))
        }
        (ExportKind::Png, old) => draw_png(&d, old.as_ref(), tol, &image)
            .and_then(|png| Ok(write_atomic_no_follow(&output, &png)?)),
        (ExportKind::Stl, _) => crate::workspace::mesh_bundle(&d)
            .and_then(|mesh| Ok(write_atomic_no_follow(&output, &mesh.stl_bytes)?)),
        (ExportKind::Svg, _) => {
            let mut svg = Vec::new();
            write_drawing_svg(&d, image.theme, &mut svg)
                .and_then(|()| Ok(write_atomic_no_follow(&output, &svg)?))
        }
        (ExportKind::LintXlsx, _) => {
            write_lint_xlsx(&lint_drawing(&d, &LintOptions::default()), &output)
        }
        (ExportKind::SheetsPdf, _) => write_sheets_pdf(&d, &detect_sheets(&d), &page, &output),
        (ExportKind::SheetsXlsx, _) => write_sheets_xlsx(&detect_sheets(&d).into(), &output),
        (ExportKind::CoordXlsx, _) => {
            let report = coord_report(call, &file, &d, overlay.as_deref())?;
            coord::coord_xlsx_bytes_with_lang(&report)
                .and_then(|bytes| Ok(write_atomic_no_follow(&output, &bytes)?))
        }
        (ExportKind::TablesXlsx, _) => write_tables_xlsx(&extract_tables(&d), &output),
    };
    let bytes = written.and_then(|()| Ok(std::fs::metadata(&output)?.len()));
    let bytes = bytes.map_err(failed)?;
    let name = output.file_name().unwrap_or_default().to_string_lossy();
    call.saw(Some(&file), "", None, format!("exported {name}"));
    Ok(json!({ "output": output, "bytes": bytes }))
}

fn sanitize(call: &Call) -> McpResult<Value> {
    let opts = SanitizeOptions {
        drop_layers: call.optional("drop_layers")?.unwrap_or_default(),
        keep_third_party_xdata: call.optional("keep_third_party_xdata")?.unwrap_or(false),
    };
    let file = call.path("file")?;
    let output = call.path("output")?;
    // Refuses an output that exists or has another extension, so no file is ever replaced.
    let report = write_sanitized(&file, &output, &opts).map_err(failed)?;
    let name = output.file_name().unwrap_or_default().to_string_lossy();
    call.saw(Some(&file), "", None, format!("sanitized copy {name}"));
    Ok(json!(report))
}

fn save_generated(call: &Call, session: EditSession, mut report: Value) -> McpResult<Value> {
    let output = call.path("out_file")?;
    if let Some(count) = session.write_new(&output).map_err(failed)? {
        report["dwg_diagnostics"] = json!(count);
    }
    report["output"] = json!(output);
    call.saw(
        Some(&output),
        "Model",
        None,
        format!("created {}", output.display()),
    );
    Ok(report)
}

fn script(call: &Call) -> McpResult<Value> {
    let text = match (
        call.args.optional_str("script")?,
        call.optional_path("script_file")?,
    ) {
        (Some(text), None) => text,
        (None, Some(path)) => std::fs::read_to_string(path).map_err(|e| failed(e.into()))?,
        _ => {
            return Err(McpError::invalid_params(
                "supply exactly one of script or script_file",
            ));
        }
    };
    let mut session = match call.optional_path("in_file")? {
        Some(path) => EditSession::open(&path).map_err(failed)?,
        None => EditSession::new_blank(call.unit("unit")?.unwrap_or(Unit::Millimeters)),
    };
    let (report, _) = crate::script::run_script(&mut session, &text).map_err(failed)?;
    save_generated(call, session, json!(report))
}

fn import_pdf(call: &Call) -> McpResult<Value> {
    let bytes = std::fs::read(call.path("in_file")?).map_err(|e| failed(e.into()))?;
    let opts = call.optional("options")?.unwrap_or_default();
    let unit = call.unit("unit")?.unwrap_or(Unit::Millimeters);
    let mut session = EditSession::new_blank(unit);
    let (summary, _) =
        crate::pdf_import::import_pdf_into_session(&mut session, unit, &bytes, &opts)
            .map_err(failed)?;
    save_generated(call, session, json!(summary))
}

fn edit(call: &Call) -> McpResult<Value> {
    let ops: Vec<EditOp> = call.required("operations")?;
    call.unit("input_unit")?;
    let file = call.path("file")?;
    let output = call.path("output")?;
    // No file is ever replaced: not the drawing, and not another one.
    let is = |extension: &str| {
        let named = output.extension();
        named.is_some_and(|e| e.eq_ignore_ascii_case(extension))
    };
    let as_dwg = is("dwg");
    if !(as_dwg || is("dxf")) || output.exists() {
        let shown = output.display();
        return Err(McpError::invalid_params(format!(
            "'output': {shown} must be a new .dxf file or a new .dwg file"
        )));
    }
    let bytes = std::fs::read(&file);
    let bytes = bytes.map_err(|e| failed(anyhow!("cannot read {}: {e}", file.display())))?;
    let mut session = EditSession::from_bytes(&file.to_string_lossy(), &bytes).map_err(failed)?;
    let summary = session.apply_batch(&ops).map_err(failed)?;
    let (written, dwg_diagnostics) = if as_dwg {
        let (dwg, warned) = session.export_dwg_bytes().map_err(failed)?;
        (dwg, Some(warned))
    } else {
        (session.export_dxf_bytes().map_err(failed)?, None)
    };
    write_atomic_no_follow(&output, &written).map_err(|e| failed(e.into()))?;
    let name = output.file_name().unwrap_or_default().to_string_lossy();
    call.saw(
        Some(&file),
        "Model",
        summary.bbox,
        format!("edited copy {name}"),
    );
    let mut edited = json!({
        "output": output,
        "created_handles": summary.created_handles,
        "modified_handles": summary.modified_handles,
        "removed_handles": summary.removed_handles,
        "bbox": summary.bbox,
    });
    // The table records the DWG writer warns of, which another program may refuse.
    if let Some(warned) = dwg_diagnostics {
        edited["dwg_diagnostics"] = json!(warned);
    }
    if let Some(report) = summary.audit {
        edited["audit"] = json!(report);
    }
    if let Some(report) = summary.purge {
        edited["purge"] = json!(report);
    }
    Ok(edited)
}

/// `cad_create_2d`: see [`cad_gen::create_2d`]. A tab of `cad serve` that shows the drawing
/// reads it again.
fn create_2d(call: &Call) -> McpResult<Value> {
    let made = cad_gen::create_2d(call.scope, call.created, call.args.as_map())?;
    call.saw(Some(&made.path), "Model", made.bbox, made.summary);
    call.seen.borrow_mut().reload_file = true;
    *call.lock.borrow_mut() = Some(made.lock);
    Ok(made.output)
}

/// `cad_create_3d`: see [`cad_gen::create_3d`]. The viewer of `cad serve` fetches the model, and
/// looks at a new one from the front corner; one that grew keeps the camera it has.
fn create_3d(call: &Call) -> McpResult<Value> {
    let made = cad_gen::create_3d(call.scope, call.created, call.args.as_map())?;
    publish_model(call, made.update, made.summary, made.lock);
    Ok(made.output)
}

fn extrude_3d(call: &Call) -> McpResult<Value> {
    let file = call.path("file")?;
    let out = call.args.required_str("out")?;
    let drawing = call.load_scoped(&file)?;
    let opts = call.options(&["file", "out", "input_unit"])?;
    let result = crate::extrude3d::extrude_plan_to_mesh3d(&drawing, &opts).map_err(failed)?;
    let (model, lock) = cad_gen::write_stl_bundle(
        call.scope,
        &out,
        &result.bundle,
        Some(result.meta.origin_offset),
    )?;
    let output = json!({
        "file": model.rel_file, "meta": result.meta,
        "parts": model.parts.len(), "triangles": model.total_triangles,
    });
    let summary = format!(
        "{} ({} parts, {} tris)",
        model.rel_file,
        model.parts.len(),
        model.total_triangles
    );
    publish_model(call, model, summary, lock);
    Ok(output)
}

fn publish_model(call: &Call, model: CreatedModelUpdate, summary: String, lock: PathLock) {
    let iso = || Camera3d {
        preset: Some("iso".to_owned()),
        azimuth: None,
        elevation: None,
        distance_factor: None,
        target: None,
        edges: None,
        part_id: None,
    };
    *call.seen.borrow_mut() = AgentAction {
        camera_3d: (!model.appended).then(iso),
        model_file: Some(model.rel_file.clone()),
        summary,
        created_model: Some(model),
        ..AgentAction::default()
    };
    *call.lock.borrow_mut() = Some(lock);
}

// ── Viewer tool ─────────────────────────────────────────────────────────────

fn focus(call: &Call) -> McpResult<Value> {
    let layout = call.args.optional_str("layout")?;
    let note = call.args.optional_str("note")?.unwrap_or_default();
    let bbox = call.bbox()?;
    let rotation: Option<f64> = call.optional("rotation")?;
    let capture = call.optional("capture")?.unwrap_or(false);
    if let Some(camera) = call.optional::<Camera3d>("camera_3d")? {
        if layout.is_some() || bbox.is_some() || rotation.is_some() {
            return Err(McpError::invalid_params(
                "'camera_3d': layout, bbox, and rotation are for a 2D drawing, not a 3D camera",
            ));
        }
        let camera = camera.checked()?;
        // A 3D model is open in the browser alone, so its name is no path below the root.
        let model_file = call.args.optional_str("file")?;
        let mut output = json!({ "focused": true, "camera_3d": camera, "note": note });
        if let Some(name) = &model_file {
            output["file"] = json!(name);
        }
        *call.seen.borrow_mut() = AgentAction {
            camera_3d: Some(camera),
            model_file,
            capture,
            summary: note,
            ..AgentAction::default()
        };
        return Ok(output);
    }
    if capture {
        return Err(McpError::invalid_params(
            "capture is supported with camera_3d only; use cad_render_png for 2D",
        ));
    }
    let name = call.args.required_str("file")?;
    let file = call.confine(Path::new(&name))?;
    // `Aabb::new` takes the corners as given, and the viewer cannot fly to an inverted box.
    if bbox.is_some_and(Aabb::is_empty) {
        return Err(McpError::invalid_params(
            "'bbox': expected [min_x, min_y, max_x, max_y] with min_x <= max_x and min_y <= max_y",
        ));
    }
    if rotation.is_some_and(|degrees| !degrees.is_finite()) {
        return Err(McpError::invalid_params("'rotation': must be finite"));
    }
    let rotation = rotation.map(turn);
    call.saw(Some(&file), &layout.unwrap_or_default(), bbox, note.clone());
    call.seen.borrow_mut().rotation = rotation;
    let mut output = json!({ "focused": true, "file": name, "note": note });
    if let Some(rotation) = rotation {
        output["rotation"] = json!(rotation);
    }
    Ok(output)
}

// ── Shared helpers ──────────────────────────────────────────────────────────

/// Visit leaves on `layer` (names are case-insensitive in CAD) whose bounds touch `bbox`.
fn walk_filtered(
    drawing: &Drawing,
    layer: Option<&str>,
    bbox: Option<Aabb>,
    on_leaf: &mut impl FnMut(VisitedLeaf),
) {
    let mut visit = |leaf: VisitedLeaf| {
        if layer.is_none_or(|l| leaf.style.layer.eq_ignore_ascii_case(l)) {
            on_leaf(leaf);
        }
    };
    match bbox {
        Some(view) => walk_viewport(drawing, view, 0.0, &mut visit),
        None => walk_all_leaves(drawing, &mut visit),
    }
}

fn draw_png(
    drawing: &Drawing,
    old: Option<&Drawing>,
    tol: Option<f64>,
    opts: &PngOptions,
) -> Result<Vec<u8>> {
    match old {
        Some(old) => render_diff_png(&diff_drawings(old, drawing, DiffOptions { tol }), opts),
        None => render_drawing_png(drawing, opts),
    }
}

fn corners(b: Aabb) -> [f64; 4] {
    [b.min_x, b.min_y, b.max_x, b.max_y]
}

fn page_of<T>(rows: &[T], offset: usize, limit: usize) -> &[T] {
    let rest = &rows[offset.min(rows.len())..];
    &rest[..limit.min(rest.len())]
}

fn has_more(offset: usize, limit: usize, total: usize) -> bool {
    offset.saturating_add(limit) < total
}

/// UTC time as `YYYY-MM-DDTHH:MM:SSZ`, by Howard Hinnant's `civil_from_days`.
fn rfc3339(unix_secs: u64) -> String {
    let (z, secs) = (unix_secs / 86_400 + 719_468, unix_secs % 86_400);
    let (era, doe) = (z / 146_097, z % 146_097);
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + u64::from(month <= 2);
    let (hour, minute, second) = (secs / 3_600, secs / 60 % 60, secs % 60);
    format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}Z")
}

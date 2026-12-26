//! Core `f64` model-space CAD IR shared across loader, geometry, spatial index,
//! diff, takeoff, rendering, export, and MCP.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use smol_str::SmolStr;

use crate::hatch_pat::HatchPatternLineDef;
use crate::linetype::{LinetypeDef, has_polyline_width};
use crate::spatial::{Aabb, Affine2d, FlatBvh, Point};

/// Linear drawing unit (`$INSUNITS`). Defaults to `Millimeters` when `$INSUNITS == 0`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Unit {
    Millimeters,
    Centimeters,
    Meters,
    Inches,
    Feet,
}

impl Unit {
    /// Map AutoCAD `$INSUNITS` integer to a supported [`Unit`].
    pub fn from_insunits(code: i16) -> Option<Self> {
        match code {
            1 => Some(Self::Inches),
            2 => Some(Self::Feet),
            4 => Some(Self::Millimeters),
            5 => Some(Self::Centimeters),
            6 => Some(Self::Meters),
            _ => None,
        }
    }

    pub fn from_cli_str(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "mm" | "millimeters" => Some(Self::Millimeters),
            "cm" | "centimeters" => Some(Self::Centimeters),
            "m" | "meters" => Some(Self::Meters),
            "in" | "inch" | "inches" => Some(Self::Inches),
            "ft" | "foot" | "feet" => Some(Self::Feet),
            _ => None,
        }
    }

    pub const fn short_name(self) -> &'static str {
        match self {
            Self::Millimeters => "mm",
            Self::Centimeters => "cm",
            Self::Meters => "m",
            Self::Inches => "in",
            Self::Feet => "ft",
        }
    }

    /// Meters per 1 drawing unit.
    pub const fn to_meters(self) -> f64 {
        match self {
            Self::Millimeters => 0.001,
            Self::Centimeters => 0.01,
            Self::Meters => 1.0,
            Self::Inches => 0.0254,
            Self::Feet => 0.3048,
        }
    }

    /// Linear scale factor converting a value from `self` into `target`.
    pub fn scale_to(self, target: Self) -> f64 {
        self.to_meters() / target.to_meters()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Rgba {
    pub r: u8,
    pub g: u8,
    pub b: u8,
    pub a: u8,
}

impl Rgba {
    pub const WHITE: Self = Self::rgb(255, 255, 255);
    pub const BLACK: Self = Self::rgb(0, 0, 0);

    pub const fn rgb(r: u8, g: u8, b: u8) -> Self {
        Self { r, g, b, a: 255 }
    }

    pub const fn to_u32(self) -> u32 {
        ((self.r as u32) << 24) | ((self.g as u32) << 16) | ((self.b as u32) << 8) | (self.a as u32)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum ColorSpec {
    #[default]
    ByLayer,
    ByBlock,
    Fixed(Rgba),
}

#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub enum LineWeightSpec {
    #[default]
    ByLayer,
    ByBlock,
    Default,
    Mm(f32),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum ResolvedLineType {
    #[default]
    Solid = 0,
    Dashed = 1,
    DashDot = 2,
    Center = 3,
    Hidden = 4,
    Dot = 5,
}

/// Index into `Drawing::linetypes` of the dash pattern a linetype has; `None` for one without.
pub type LinetypeId = Option<u32>;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum LineTypeSpec {
    #[default]
    ByLayer,
    ByBlock,
    Resolved(ResolvedLineType),
}

/// Raw style attributes on an entity before `Layer 0` / `ByBlock` inheritance.
#[derive(Debug, Clone, PartialEq)]
pub struct RawStyle {
    pub layer: SmolStr,
    pub color: ColorSpec,
    /// AutoCAD Color Index `1..=255` behind a `Fixed` color; `None` for TrueColor.
    pub aci: Option<u8>,
    pub lineweight: LineWeightSpec,
    pub linetype: LineTypeSpec,
    /// The dash pattern of a `Resolved` linetype.
    pub linetype_id: LinetypeId,
    /// `$LTSCALE` times the linetype scale of the entity.
    pub linetype_scale: f64,
}

impl Default for RawStyle {
    fn default() -> Self {
        Self {
            layer: SmolStr::new_static("0"),
            color: ColorSpec::ByLayer,
            aci: None,
            lineweight: LineWeightSpec::ByLayer,
            linetype: LineTypeSpec::ByLayer,
            linetype_id: None,
            linetype_scale: 1.0,
        }
    }
}

/// Final resolved style shared by Diff, Takeoff, Render, and Pick.
#[derive(Debug, Clone, PartialEq)]
pub struct EffectiveStyle {
    pub layer: SmolStr,
    pub rgba: Rgba,
    /// The AutoCAD Color Index `rgba` came from, which a plot style table is looked up by.
    /// `None` for TrueColor, which no plot style overrides.
    pub aci: Option<u8>,
    pub lineweight_mm: f32,
    pub linetype: ResolvedLineType,
    /// The dash pattern that is drawn in place of `linetype`, at `linetype_scale`.
    pub linetype_id: LinetypeId,
    pub linetype_scale: f64,
    pub visible: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct LayerDef {
    pub name: SmolStr,
    pub color: Rgba,
    /// AutoCAD Color Index `1..=255` of `color`; `None` for TrueColor.
    pub aci: Option<u8>,
    pub lineweight_mm: f32,
    pub linetype: ResolvedLineType,
    pub linetype_id: LinetypeId,
    pub on: bool,
    pub frozen: bool,
}

impl LayerDef {
    pub fn is_visible(&self) -> bool {
        self.on && !self.frozen
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct TextAlign {
    /// 0=Left, 1=Center, 2=Right
    pub h_align: u8,
    /// 0=Baseline, 1=Bottom, 2=Middle, 3=Top
    pub v_align: u8,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum HatchStyle {
    #[default]
    Normal,
    Outer,
    Ignore,
}

#[derive(Debug, Clone, PartialEq)]
pub enum HatchEdge {
    Line {
        a: Point,
        b: Point,
    },
    Arc {
        center: Point,
        radius: f64,
        start_rad: f64,
        end_rad: f64,
        ccw: bool,
    },
    EllipseArc {
        center: Point,
        major_axis: Point,
        ratio: f64,
        start_param: f64,
        end_param: f64,
        ccw: bool,
    },
    Spline {
        points: Box<[Point]>,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub struct HatchLoop {
    pub is_external: bool,
    pub is_outermost: bool,
    /// Polyline boundary (`(vertex, bulge)`), when the DXF/DWG loop is polyline-type.
    pub polyline: Option<Box<[(Point, f64)]>>,
    /// Edge boundary list when the loop is edge-type.
    pub edges: Box<[HatchEdge]>,
    pub closed: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub enum EntityKind {
    Line {
        a: Point,
        b: Point,
    },
    Polyline {
        verts: Box<[(Point, f64)]>,
        closed: bool,
        /// True when a dash pattern runs on across the vertices instead of restarting at each.
        plinegen: bool,
        /// Width of every segment whose own widths are both 0. A polyline with a width is drawn
        /// as a filled ribbon; its length, area, and Diff stay those of `verts`.
        constant_width: f64,
        /// Start and end width of the segment leaving each vertex; empty when none has a width.
        widths: Box<[(f64, f64)]>,
    },
    Circle {
        center: Point,
        radius: f64,
    },
    /// CCW circular arc with normalized `[0, 2pi)` start and sweep end (`end_rad >= start_rad`).
    Arc {
        center: Point,
        radius: f64,
        start_rad: f64,
        end_rad: f64,
    },
    Ellipse {
        center: Point,
        major_axis: Point,
        ratio: f64,
        start_param: f64,
        end_param: f64,
    },
    Spline {
        degree: u16,
        closed: bool,
        control_points: Box<[Point]>,
        weights: Option<Box<[f64]>>,
        knots: Box<[f64]>,
        fit_points: Box<[Point]>,
        sampled: Box<[Point]>,
    },
    Hatch {
        style: HatchStyle,
        loops: Box<[HatchLoop]>,
        solid: bool,
        pattern: SmolStr,
        acadrust_area: Option<f64>,
        /// The lines of the pattern, in the coordinates `ocs` maps to those of `loops`. They
        /// are drawn in place of the tint; a hatch without them keeps it.
        pattern_lines: Box<[HatchPatternLineDef]>,
        ocs: Affine2d,
    },
    Text {
        pos: Point,
        height: f64,
        rotation: f64,
        align: TextAlign,
        content: SmolStr,
        is_mtext: bool,
        /// Key of the text style in `Drawing::text_styles`.
        text_style: Option<SmolStr>,
    },
    /// An opaque mask over what is drawn before it. Never measured or diffed.
    Wipeout {
        boundary: Box<[Point]>,
    },
    /// An image of `Drawing::images` over the parallelogram `origin`, `u_vec * size_px.0`,
    /// `v_vec * size_px.1`. Never measured or diffed.
    RasterImage {
        /// Lower-left corner.
        origin: Point,
        /// One pixel along the width.
        u_vec: Point,
        /// One pixel up the height.
        v_vec: Point,
        size_px: (u32, u32),
        /// The shown part as a polygon in the coordinates of `origin`; `None` shows it all.
        clip: Option<Box<[Point]>>,
        /// Index into `Drawing::images`.
        image_id: u32,
    },
    Insert {
        block_idx: u32,
        origin: Point,
        sx: f64,
        sy: f64,
        rotation: f64,
        ocs: Affine2d,
        cols: u16,
        rows: u16,
        col_spacing: f64,
        row_spacing: f64,
    },
}

impl EntityKind {
    /// A polyline of plain `verts`: no width, and a dash pattern that restarts at each vertex.
    pub fn polyline(verts: impl Into<Box<[(Point, f64)]>>, closed: bool) -> Self {
        Self::Polyline {
            verts: verts.into(),
            closed,
            plinegen: false,
            constant_width: 0.0,
            widths: Box::default(),
        }
    }

    /// True for a polyline with a width, which is drawn as a filled ribbon.
    pub fn is_wide_polyline(&self) -> bool {
        matches!(self, Self::Polyline { constant_width, widths, .. }
            if has_polyline_width(*constant_width, widths))
    }

    pub const fn type_name(&self) -> &'static str {
        match self {
            Self::Line { .. } => "LINE",
            Self::Polyline { .. } => "POLYLINE",
            Self::Circle { .. } => "CIRCLE",
            Self::Arc { .. } => "ARC",
            Self::Ellipse { .. } => "ELLIPSE",
            Self::Spline { .. } => "SPLINE",
            Self::Hatch { .. } => "HATCH",
            Self::Text { is_mtext: true, .. } => "MTEXT",
            Self::Text {
                is_mtext: false, ..
            } => "TEXT",
            Self::Wipeout { .. } => "WIPEOUT",
            Self::RasterImage { .. } => "IMAGE",
            Self::Insert { .. } => "INSERT",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct CadEntity {
    pub handle: u64,
    pub style: RawStyle,
    pub visible: bool,
    pub kind: EntityKind,
}

#[derive(Debug, Clone, Default)]
pub struct BlockDef {
    pub name: SmolStr,
    pub base_point: Point,
    pub entities: Vec<CadEntity>,
    pub entity_bboxes: Vec<Aabb>,
    pub local_bbox: Option<Aabb>,
    pub bvh: FlatBvh,
    /// True when `entities` are in the order of a `SORTENTSTABLE`, here or in a block it inserts.
    pub has_draworder: bool,
}

/// Attribute values of one `INSERT` placed directly in Model Space or a Paper Space layout.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AttrInstance {
    /// `"Model"` or the Paper Space layout name.
    pub layout: SmolStr,
    pub block_name: SmolStr,
    pub layer: SmolStr,
    /// Handle of the owning `INSERT`.
    pub handle: u64,
    pub pos: Point,
    /// `(tag, value)` in file order.
    pub values: Vec<(SmolStr, SmolStr)>,
}

/// A merged block of table cells, as 0-based inclusive rows and columns.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct TableMerge {
    pub top_row: usize,
    pub left_col: usize,
    pub bottom_row: usize,
    pub right_col: usize,
}

/// The text of one table cell. A merged block keeps its text in its top-left cell.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TableCell {
    pub row: usize,
    pub col: usize,
    pub text: String,
}

/// A native `ACAD_TABLE` placed directly in Model Space or a Paper Space layout.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NativeTable {
    /// `"Model"` or the Paper Space layout name.
    pub layout: SmolStr,
    pub handle: u64,
    /// Fallback bounds computed at load time from insertion_point + horizontal_direction + total_width/height.
    pub bbox: Aabb,
    pub rows: usize,
    pub cols: usize,
    /// Row-major non-empty cells; the cells a merge covers are left out.
    pub cells: Vec<TableCell>,
    /// Merges that do not overlap.
    pub merges: Vec<TableMerge>,
}

/// Fonts of a text style (`STYLE` table entry).
#[derive(Debug, Clone, PartialEq)]
pub struct TextStyleDef {
    pub font_file: SmolStr,
    pub big_font_file: SmolStr,
    pub width_factor: f64,
}

/// An external reference whose file was not found or could not be read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnresolvedXref {
    pub block: SmolStr,
    pub path: SmolStr,
}

/// The encoded PNG or JPEG file behind the `RasterImage` entities that share it.
#[derive(Debug, Clone)]
pub struct EmbeddedImage {
    pub name: SmolStr,
    pub mime: &'static str,
    pub bytes: Arc<[u8]>,
    pub width_px: u32,
    pub height_px: u32,
}

/// A rectangular window of a Paper Space layout onto Model Space.
#[derive(Debug, Clone, PartialEq)]
pub struct LayoutViewport {
    pub handle: u64,
    pub style: RawStyle,
    pub visible: bool,
    pub clip_rect: Aabb,
    pub model_to_paper: Affine2d,
    pub frozen_layers: Vec<SmolStr>,
    /// True when Model Space geometry is projected through this viewport.
    pub active: bool,
}

impl LayoutViewport {
    pub fn is_layer_frozen(&self, layer: &str) -> bool {
        self.frozen_layers.iter().any(|frozen| frozen == layer)
    }
}

/// Entities of one Paper Space layout, kept apart from Model Space. `spatial::index_drawing`
/// fills `entity_bboxes`, `bbox`, and `bvh`.
#[derive(Debug, Clone, Default)]
pub struct LayoutSpace {
    pub name: SmolStr,
    pub tab_order: i16,
    pub entities: Vec<CadEntity>,
    pub viewports: Vec<LayoutViewport>,
    pub entity_bboxes: Vec<Aabb>,
    /// Bounds of the entities and of every viewport frame.
    pub bbox: Option<Aabb>,
    pub bvh: FlatBvh,
    /// The `.ctb` or `.stb` the layout names for plotting.
    pub plot_style_sheet: Option<SmolStr>,
    /// As [`BlockDef::has_draworder`].
    pub has_draworder: bool,
}

impl LayoutSpace {
    /// False for the empty layouts most Model Space drawings carry.
    pub fn has_content(&self) -> bool {
        self.bbox.is_some()
    }
}

#[derive(Debug, Clone)]
pub struct Drawing {
    pub source_path: PathBuf,
    pub version: SmolStr,
    pub code_page: SmolStr,
    pub unit: Unit,
    pub unit_assumed: bool,
    pub layers: BTreeMap<SmolStr, LayerDef>,
    pub blocks: Vec<BlockDef>,
    pub block_index: BTreeMap<SmolStr, u32>,
    pub entities: Vec<CadEntity>,
    pub entity_bboxes: Vec<Aabb>,
    pub world_bbox: Option<Aabb>,
    pub bvh: FlatBvh,
    pub skipped_types: BTreeMap<SmolStr, usize>,
    pub skipped_cycles: Vec<SmolStr>,
    pub attrs: Vec<AttrInstance>,
    pub layouts: Vec<LayoutSpace>,
    pub tables: Vec<NativeTable>,
    /// `WIPEOUTFRAME`: 0 hides wipeout frames, 1 shows and plots them, 2 shows them on screen only.
    pub wipeout_frame: i16,
    pub text_styles: BTreeMap<SmolStr, TextStyleDef>,
    pub images: Vec<EmbeddedImage>,
    pub unresolved_xrefs: Vec<UnresolvedXref>,
    /// Paths of the raster images that were not found or are not PNG or JPEG.
    pub unresolved_images: Vec<SmolStr>,
    /// The dash patterns of the linetypes that have one, of the drawing and of its XREFs.
    pub linetypes: Vec<LinetypeDef>,
    /// As [`BlockDef::has_draworder`], for Model Space.
    pub has_draworder: bool,
}

impl Drawing {
    pub fn empty(source_path: PathBuf, unit: Unit, unit_assumed: bool) -> Self {
        Self {
            source_path,
            version: SmolStr::new_static("UNKNOWN"),
            code_page: SmolStr::new_static("UTF-8"),
            unit,
            unit_assumed,
            layers: BTreeMap::new(),
            blocks: Vec::new(),
            block_index: BTreeMap::new(),
            entities: Vec::new(),
            entity_bboxes: Vec::new(),
            world_bbox: None,
            bvh: FlatBvh::default(),
            skipped_types: BTreeMap::new(),
            skipped_cycles: Vec::new(),
            attrs: Vec::new(),
            layouts: Vec::new(),
            tables: Vec::new(),
            wipeout_frame: 1,
            text_styles: BTreeMap::new(),
            images: Vec::new(),
            unresolved_xrefs: Vec::new(),
            unresolved_images: Vec::new(),
            linetypes: Vec::new(),
            has_draworder: false,
        }
    }

    pub fn layout_by_name(&self, name: &str) -> Option<&LayoutSpace> {
        self.layouts.iter().find(|layout| layout.name == name)
    }
}

/// A drawing that could not be read.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileError {
    pub file: String,
    pub error: String,
}

/// Unique hierarchical path key for a visited leaf placement (disambiguates block handles).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct LeafKey {
    /// Stack of `(insert_handle, col, row)` from root Model Space to the leaf's parent block.
    pub instance_path: Vec<(u64, u16, u16)>,
    pub handle: u64,
}

//! Pure-Rust vector PDF exporter built directly on `krilla 0.8` (`krilla::surface::Surface`)
//! and `cosmic-text 0.19` Korean/Unicode glyph shaping.
//!
//! Implemented by M2 Worker 5 (`M2-Pdf-Krilla`).

use std::collections::{BTreeMap, HashMap};
use std::path::Path;

use anyhow::{Context, Result, anyhow, bail};
#[cfg(not(target_arch = "wasm32"))]
use bitefoundry_runtime::write_atomic_config;
use cosmic_text::{Attrs, Buffer, Family, FontSystem, Metrics, Shaping, Wrap, fontdb};
use krilla::Document;
use krilla::color::rgb;
use krilla::geom::{Path as PdfPath, PathBuilder, Point as PdfPoint, Size, Transform};
use krilla::image::Image;
use krilla::metadata::Metadata;
use krilla::num::NormalizedF32;
use krilla::page::PageSettings;
use krilla::paint::{Fill, FillRule, LineCap, LineJoin, Stroke, StrokeDash};
use krilla::surface::Surface;
use krilla::text::{Font, GlyphId, KrillaGlyph, Tag};

use crate::diff::{DiffCluster, DiffLeaf, DiffReport, DiffStatus};
use crate::geom;
use crate::linetype::LinetypeDef;
use crate::model::{
    CadEntity, Drawing, EffectiveStyle, EmbeddedImage, EntityKind, InfiniteLine, LayoutSpace,
    ResolvedLineType, Rgba, Unit,
};
use crate::plot_style::{PlotStyleSpec, apply_plot_style};
pub use crate::publish::PlotScale;
use crate::render::{
    Detail, PointStyle, flatten_curve, image_to_world, infinite_lines, is_linework,
    is_truecolor_solid_hatch, leaf_detail, paper_ink, shx_strokes,
};
use crate::report::ReportLang;
use crate::sheets::DetectedSheet;
use crate::spatial::{self, Aabb, Affine2d, Point, VisitedLeaf};

const PT_PER_MM: f64 = 72.0 / 25.4;
const MIN_STROKE_PT: f64 = 0.25;
/// Largest distance between a curve and its flattened chords: a fifth of the thinnest stroke.
const FLATNESS_PT: f64 = MIN_STROKE_PT / 5.0;

/// Near-black ink used for frames, labels, and white-on-black CAD colors.
const INK: Rgba = Rgba::rgb(0x11, 0x18, 0x27);
const CAPTION: Rgba = Rgba::rgb(0x6B, 0x72, 0x80);
const RULE: Rgba = Rgba::rgb(0xD1, 0xD5, 0xDB);
const CALLOUT: Rgba = Rgba::rgb(0x47, 0x55, 0x69);

const UNCHANGED: Rgba = with_alpha(Rgba::rgb(0x9C, 0xA3, 0xAF), 140);
const LAYER_CHANGED: Rgba = Rgba::rgb(0x7C, 0x3A, 0xED);
const MODIFIED: Rgba = Rgba::rgb(0xD9, 0x77, 0x06);
const REMOVED: Rgba = Rgba::rgb(0xDC, 0x26, 0x26);
const OLD_GHOST: Rgba = with_alpha(REMOVED, 90);
const ADDED: Rgba = Rgba::rgb(0x25, 0x63, 0xEB);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PaperSize {
    A4,
    A3,
    A2,
    A1,
    A0,
    Letter,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Orientation {
    Auto,
    Landscape,
    Portrait,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum PageFit {
    Paper {
        size: PaperSize,
        orientation: Orientation,
    },
    CustomMm {
        width_mm: f64,
        height_mm: f64,
    },
}

impl Default for PageFit {
    fn default() -> Self {
        Self::Paper {
            size: PaperSize::A3,
            orientation: Orientation::Auto,
        }
    }
}

impl PageFit {
    /// Parse A0 through A4 or Letter with optional `":landscape"` / `":portrait"`, or `"WxHmm"`.
    pub fn parse(spec: &str) -> Result<Self> {
        let normalized = spec.trim().to_ascii_lowercase();
        if let Some((width, height)) = normalized
            .strip_suffix("mm")
            .and_then(|dims| dims.split_once('x'))
        {
            let side = |s: &str| {
                s.trim()
                    .parse::<f64>()
                    .ok()
                    .filter(|mm| mm.is_finite() && *mm > 0.0)
                    .with_context(|| format!("invalid page size `{spec}`: sides must be positive"))
            };
            return Ok(Self::CustomMm {
                width_mm: side(width)?,
                height_mm: side(height)?,
            });
        }
        let (size, orientation) = match normalized.split_once(':') {
            None => (normalized.as_str(), Orientation::Auto),
            Some((size, "landscape")) => (size, Orientation::Landscape),
            Some((size, "portrait")) => (size, Orientation::Portrait),
            Some(_) => bail!("invalid page size `{spec}`: expected :landscape or :portrait"),
        };
        let size = match size {
            "a4" => PaperSize::A4,
            "a3" => PaperSize::A3,
            "a2" => PaperSize::A2,
            "a1" => PaperSize::A1,
            "a0" => PaperSize::A0,
            "letter" => PaperSize::Letter,
            _ => bail!("invalid page size `{spec}`: expected a0 through a4, letter, or WxHmm"),
        };
        Ok(Self::Paper { size, orientation })
    }

    /// Page size in PDF points (`1 mm = 72 / 25.4 pt`).
    pub fn size_pt(self, content_aspect: f64) -> (f32, f32) {
        let (width_mm, height_mm) = match self {
            Self::CustomMm {
                width_mm,
                height_mm,
            } => (width_mm, height_mm),
            Self::Paper { size, orientation } => {
                let (short, long) = match size {
                    PaperSize::A4 => (210.0, 297.0),
                    PaperSize::A3 => (297.0, 420.0),
                    PaperSize::A2 => (420.0, 594.0),
                    PaperSize::A1 => (594.0, 841.0),
                    PaperSize::A0 => (841.0, 1189.0),
                    PaperSize::Letter => (215.9, 279.4),
                };
                let is_landscape = match orientation {
                    Orientation::Auto => content_aspect >= 1.0,
                    Orientation::Landscape => true,
                    Orientation::Portrait => false,
                };
                if is_landscape {
                    (long, short)
                } else {
                    (short, long)
                }
            }
        };
        (
            (width_mm * PT_PER_MM) as f32,
            (height_mm * PT_PER_MM) as f32,
        )
    }
}

#[derive(Debug, Clone)]
pub struct PdfOptions {
    pub fit: PageFit,
    /// Plot factor for Model Space drawings and Paper Space layouts.
    pub scale: PlotScale,
    pub title: Option<String>,
    /// Language of the title block and the Diff legend.
    pub lang: ReportLang,
    /// How the indexed colors of a drawing are plotted. A Diff is never plotted.
    pub plot_style: PlotStyleSpec,
}

/// English labels, as the CLI and MCP print them; [`ReportLang`] itself defaults to Korean.
impl Default for PdfOptions {
    fn default() -> Self {
        Self {
            fit: PageFit::default(),
            scale: PlotScale::Fit,
            title: None,
            lang: ReportLang::En,
            plot_style: PlotStyleSpec::None,
        }
    }
}

/// Export a single indexed [`Drawing`] to a pure-Rust vector PDF.
#[cfg(not(target_arch = "wasm32"))]
pub fn write_drawing_pdf(drawing: &Drawing, opts: &PdfOptions, dst: &Path) -> Result<()> {
    drawing_sheet(drawing, opts).write(opts.fit, dst)
}

/// [`write_drawing_pdf`] as the bytes of the PDF.
pub fn drawing_pdf_bytes(drawing: &Drawing, opts: &PdfOptions) -> Result<Vec<u8>> {
    drawing_sheet(drawing, opts).into_bytes(opts.fit)
}

pub(crate) fn drawing_sheet<'a>(drawing: &'a Drawing, opts: &PdfOptions) -> Sheet<'a> {
    let mut bbox = Aabb::EMPTY;
    let mut shapes = Vec::new();
    let points = PointStyle::new(drawing, drawing.world_bbox.map_or(0.0, Aabb::height));
    spatial::walk_all_leaves(drawing, &mut |leaf| {
        if !leaf.style.visible {
            return;
        }
        bbox = bbox.union(leaf.world_bbox);
        let view = (leaf.xform, points);
        shapes.extend(leaf_shapes(drawing, &leaf, view, &opts.plot_style));
    });
    let space = (&drawing.entities[..], &drawing.infinite_entities[..]);
    let file = file_name(&drawing.source_path);
    let t = |en: &'static str, ko: &'static str| opts.lang.pick(en, ko);
    Sheet {
        title: opts.title.clone().unwrap_or_else(|| file.clone()),
        fields: vec![
            Field::new(t("FILE", "파일"), file, 3.0),
            Field::new(t("VERSION", "버전"), drawing.version.to_string(), 1.0),
            unit_field(drawing, opts.lang),
            Field::new(
                t("ENTITIES", "객체 수"),
                drawing.entities.len().to_string(),
                1.0,
            ),
        ],
        scale_caption: t("SCALE", "축척"),
        scale: None,
        fixed_pt_per_unit: None,
        clip_to_frame: false,
        legend: Vec::new(),
        unit: drawing.unit,
        bbox,
        passes: vec![Pass {
            clip: None,
            clip_pad_pt: 0.0,
            rays: rays(
                drawing,
                space,
                bbox,
                Affine2d::IDENTITY,
                &opts.plot_style,
                None,
            ),
            shapes,
            frame: None,
        }],
        callouts: Vec::new(),
        ordered: drawing.has_draworder,
    }
    .with_plot_scale(opts.scale, drawing.unit.to_meters() * 1000.0)
}

/// The Model Space of `drawing` inside the frame `clip` of the detected `sheet`, as one page.
/// The title block prints the scale the sheet states, when it states one, instead of the ratio
/// the frame happens to be fitted to the paper at.
pub(crate) fn clipped_model_sheet<'a>(
    drawing: &'a Drawing,
    clip: Aabb,
    sheet: &DetectedSheet,
    opts: &PdfOptions,
) -> Sheet<'a> {
    let mut shapes = Vec::new();
    let points = PointStyle::new(drawing, clip.height());
    spatial::walk_viewport(drawing, clip, 0.0, &mut |leaf| {
        if leaf.style.visible {
            let view = (leaf.xform, points);
            shapes.extend(leaf_shapes(drawing, &leaf, view, &opts.plot_style));
        }
    });
    let space = (&drawing.entities[..], &drawing.infinite_entities[..]);
    let t = |en: &'static str, ko: &'static str| opts.lang.pick(en, ko);
    let heading = format!("{} {}", sheet.sheet_no, sheet.title);
    Sheet {
        title: opts.title.clone().unwrap_or(heading.trim().to_owned()),
        fields: vec![
            Field::new(t("FILE", "파일"), file_name(&drawing.source_path), 3.0),
            Field::new(t("SHEET", "도면번호"), sheet.sheet_no.clone(), 2.0),
            unit_field(drawing, opts.lang),
        ],
        scale_caption: t("SCALE", "축척"),
        scale: Some(sheet.scale.clone()).filter(|scale| !scale.is_empty()),
        fixed_pt_per_unit: None,
        clip_to_frame: false,
        legend: Vec::new(),
        unit: drawing.unit,
        bbox: clip,
        passes: vec![Pass {
            clip: Some(ClipRegion::Rect(clip)),
            // The border stroke is centered on the frame: its outer half stays.
            clip_pad_pt: 0.5,
            rays: rays(
                drawing,
                space,
                clip,
                Affine2d::IDENTITY,
                &opts.plot_style,
                None,
            ),
            shapes,
            frame: None,
        }],
        callouts: Vec::new(),
        ordered: drawing.has_draworder,
    }
}

/// The pen `style` prints with: as `plot_style` plots it, which is final, else as ink on white
/// paper.
fn plot_pen(style: &EffectiveStyle, plot_style: &PlotStyleSpec) -> Pen {
    let (style, is_plot_styled) = apply_plot_style(style, plot_style, Rgba::WHITE);
    let rgba = if is_plot_styled {
        style.rgba
    } else {
        paper_ink(style.rgba)
    };
    Pen::new(&style, rgba, 1.0)
}

/// The XLINEs and RAYs of the `space` of `drawing`, its entities and its own lines, up to the
/// edges of the rectangle `bounds` of that space, as `to_sheet` places them on the sheet.
fn rays(
    drawing: &Drawing,
    (entities, lines): (&[CadEntity], &[InfiniteLine]),
    bounds: Aabb,
    to_sheet: Affine2d,
    plot_style: &PlotStyleSpec,
    vp: Option<&crate::model::LayoutViewport>,
) -> Vec<((Point, Point), Pen)> {
    let lines = infinite_lines(drawing, entities, lines, bounds);
    let seen = lines
        .iter()
        .filter(|(_, style)| style.visible && vp.is_none_or(|v| !v.is_layer_frozen(&style.layer)));
    seen.filter_map(|(kind, style)| match kind {
        EntityKind::Line { a, b } => Some((
            (to_sheet.apply(*a), to_sheet.apply(*b)),
            plot_pen(style, plot_style),
        )),
        _ => None,
    })
    .collect()
}

/// What a leaf of `drawing` draws, placed by the transform of `view`, where points are drawn as
/// its [`PointStyle`] has them, each part in the ink it prints with.
fn leaf_shapes<'a, 'v>(
    drawing: &'a Drawing,
    leaf: &'v VisitedLeaf<'a>,
    view: (Affine2d, PointStyle),
    plot_style: &'v PlotStyleSpec,
) -> impl Iterator<Item = Shape<'a>> + 'v {
    let parts = leaf.entity.kind.drawn().iter();
    parts.map(move |kind| leaf_shape(drawing, kind, &leaf.style, view, plot_style))
}

fn leaf_shape<'a>(
    drawing: &'a Drawing,
    kind: &'a EntityKind,
    style: &EffectiveStyle,
    (xform, points): (Affine2d, PointStyle),
    plot_style: &PlotStyleSpec,
) -> Shape<'a> {
    // Pattern hatches print as a tint so the linework and text under them stay legible.
    let is_pattern = matches!(kind, EntityKind::Hatch { solid: false, .. });
    let image = match kind {
        EntityKind::RasterImage { image_id, .. } => drawing.images.get(*image_id as usize),
        _ => None,
    };
    // A TrueColor fill prints as it is, unless a named plot style gives it another color.
    let (_, is_plot_styled) = apply_plot_style(style, plot_style, Rgba::WHITE);
    let mut pen = if is_truecolor_solid_hatch(kind, style) && !is_plot_styled {
        Pen::new(style, style.rgba, 1.0)
    } else {
        plot_pen(style, plot_style)
    };
    // The dashes of a custom linetype are strokes of a solid pen. A wipeout frame has none.
    let (id, scale) = (style.linetype_id, style.linetype_scale);
    let linetype = id
        .and_then(|id| drawing.linetypes.get(id as usize))
        .filter(|_| !matches!(kind, EntityKind::Wipeout { .. }));
    if linetype.is_some() {
        pen.linetype = ResolvedLineType::Solid;
    }
    Shape {
        kind,
        xform,
        pen,
        fill_opacity: if is_pattern { 0.25 } else { 1.0 },
        strokes: shx_strokes(drawing, kind, xform),
        image,
        mask_frame: drawing.wipeout_frame == 1,
        linetype: linetype.map(|def| (def, scale)),
        points,
    }
}

fn unit_field(drawing: &Drawing, lang: ReportLang) -> Field {
    let assumed = if drawing.unit_assumed {
        lang.pick(" (assumed)", " (가정)")
    } else {
        ""
    };
    let unit = format!("{}{assumed}", drawing.unit.short_name());
    Field::new(lang.pick("UNIT", "단위"), unit, 1.0)
}

/// Export a Paper Space `layout` of an indexed [`Drawing`] as the bytes of a vector PDF: Model
/// Space through each active viewport, clipped to its frame, under the layout's own entities.
pub fn layout_pdf_bytes(
    drawing: &Drawing,
    layout: &LayoutSpace,
    opts: &PdfOptions,
) -> Result<Vec<u8>> {
    layout_sheet(drawing, layout, opts).into_bytes(opts.fit)
}

pub(crate) fn layout_sheet<'a>(
    drawing: &'a Drawing,
    layout: &'a LayoutSpace,
    opts: &PdfOptions,
) -> Sheet<'a> {
    let mut passes = Vec::new();
    for vp in &layout.viewports {
        let model_view = spatial::view_in(vp.model_to_paper, vp.clip_rect);
        let (mut shapes, mut model_rays) = (Vec::new(), Vec::new());
        if let Some(model_view) = model_view.filter(|_| vp.active) {
            let points = PointStyle::new(drawing, vp.clip_rect.height());
            spatial::walk_viewport(drawing, model_view, 0.0, &mut |leaf| {
                if leaf.style.visible && !vp.is_layer_frozen(&leaf.style.layer) {
                    let view = (leaf.xform.then(vp.model_to_paper), points);
                    shapes.extend(leaf_shapes(drawing, &leaf, view, &opts.plot_style));
                }
            });
            // Its XLINEs and RAYs reach the frame of the viewport, which the pass is cut at.
            let space = (&drawing.entities[..], &drawing.infinite_entities[..]);
            model_rays = rays(
                drawing,
                space,
                model_view,
                vp.model_to_paper,
                &opts.plot_style,
                Some(vp),
            );
        }
        let style = spatial::resolve_effective_style(drawing, &vp.style, None);
        let frame = (vp.clip_polygon.is_none() && vp.visible && style.visible)
            .then(|| (vp.clip_rect, plot_pen(&style, &opts.plot_style)));
        if !shapes.is_empty() || !model_rays.is_empty() || frame.is_some() {
            passes.push(Pass {
                clip: vp.active.then(|| {
                    vp.clip_polygon
                        .clone()
                        .map_or(ClipRegion::Rect(vp.clip_rect), ClipRegion::Polygon)
                }),
                clip_pad_pt: 0.0,
                rays: model_rays,
                shapes,
                frame,
            });
        }
    }
    let mut shapes = Vec::new();
    let bounds = layout.bbox.unwrap_or(Aabb::EMPTY);
    let points = PointStyle::new(drawing, bounds.height());
    spatial::walk_layout_leaves(drawing, layout, &mut |leaf| {
        if leaf.style.visible {
            let view = (leaf.xform, points);
            shapes.extend(leaf_shapes(drawing, &leaf, view, &opts.plot_style));
        }
    });
    let space = (&layout.entities[..], &layout.infinite_entities[..]);
    passes.push(Pass {
        clip: None,
        clip_pad_pt: 0.0,
        rays: rays(
            drawing,
            space,
            bounds,
            Affine2d::IDENTITY,
            &opts.plot_style,
            None,
        ),
        shapes,
        frame: None,
    });
    let file = file_name(&drawing.source_path);
    let t = |en: &'static str, ko: &'static str| opts.lang.pick(en, ko);
    Sheet {
        title: opts.title.clone().unwrap_or_else(|| file.clone()),
        fields: vec![
            Field::new(t("FILE", "파일"), file, 3.0),
            Field::new(t("LAYOUT", "배치"), layout.name.to_string(), 2.0),
            unit_field(drawing, opts.lang),
        ],
        scale_caption: t("SCALE", "축척"),
        scale: None,
        fixed_pt_per_unit: None,
        clip_to_frame: false,
        legend: Vec::new(),
        unit: drawing.unit,
        // The sheet is the layout; what Model Space holds outside a viewport does not widen it.
        bbox: layout.bbox.unwrap_or(Aabb::EMPTY),
        passes,
        callouts: Vec::new(),
        ordered: drawing.has_draworder || layout.has_draworder,
    }
    // Viewport projections already map Model Space to this layout's paper coordinates.
    .with_plot_scale(opts.scale, layout.paper_unit_mm())
}

/// Export a geometric [`DiffReport`] to a color-overlay vector PDF with title block and legend.
#[cfg(not(target_arch = "wasm32"))]
pub fn write_diff_pdf(report: &DiffReport, opts: &PdfOptions, dst: &Path) -> Result<()> {
    diff_sheet(report, opts).write(opts.fit, dst)
}

/// [`write_diff_pdf`] as the bytes of the PDF.
pub fn diff_pdf_bytes(report: &DiffReport, opts: &PdfOptions) -> Result<Vec<u8>> {
    diff_sheet(report, opts).into_bytes(opts.fit)
}

fn diff_sheet<'a>(report: &'a DiffReport, opts: &PdfOptions) -> Sheet<'a> {
    const MAX_CALLOUTS: usize = 20;
    let mut bbox = Aabb::EMPTY;
    let mut pass = |status: DiffStatus, use_old: bool, rgba: Rgba, width_factor: f64| {
        let leaves = report.items.iter().filter(|i| i.status == status);
        let shapes = leaves
            .filter_map(|i| {
                if use_old {
                    i.old.as_ref()
                } else {
                    i.new.as_ref()
                }
            })
            .filter(|leaf| leaf.style.visible)
            .flat_map(|leaf: &DiffLeaf| {
                bbox = bbox.union(leaf.world_bbox);
                (leaf.kind.drawn().iter()).map(move |kind| Shape {
                    kind,
                    xform: leaf.xform,
                    pen: Pen::new(&leaf.style, rgba, width_factor),
                    fill_opacity: 0.25,
                    strokes: None,
                    image: None,
                    mask_frame: false,
                    linetype: None,
                    points: PointStyle::default(),
                })
            })
            .collect::<Vec<_>>();
        Pass {
            clip: None,
            clip_pad_pt: 0.0,
            rays: Vec::new(),
            shapes,
            frame: None,
        }
    };
    // Bottom to top: changes always sit on the unchanged background.
    let passes = vec![
        pass(DiffStatus::Unchanged, false, UNCHANGED, 1.0),
        pass(DiffStatus::LayerChanged, false, LAYER_CHANGED, 1.4),
        pass(DiffStatus::Modified, true, OLD_GHOST, 1.0),
        pass(DiffStatus::Modified, false, MODIFIED, 1.5),
        pass(DiffStatus::Removed, true, REMOVED, 1.6),
        pass(DiffStatus::Added, false, ADDED, 1.6),
    ];
    let mut callouts: Vec<&DiffCluster> = report.clusters.iter().collect();
    callouts.sort_by_key(|c| std::cmp::Reverse(c.item_count));
    callouts.truncate(MAX_CALLOUTS);
    for cluster in &callouts {
        bbox = bbox.union(Aabb::new(
            cluster.min_x,
            cluster.min_y,
            cluster.max_x,
            cluster.max_y,
        ));
    }

    let (old, new) = (
        file_name(Path::new(&report.old_file)),
        file_name(Path::new(&report.new_file)),
    );
    let unit = report.unit.short_name();
    let n = &report.summary;
    let t = |en: &'static str, ko: &'static str| opts.lang.pick(en, ko);
    Sheet {
        title: opts
            .title
            .clone()
            .unwrap_or_else(|| format!("{old} → {new}")),
        fields: vec![
            Field::new(t("OLD", "이전"), old, 2.0),
            Field::new(t("NEW", "변경"), new, 2.0),
            Field::new(t("UNIT", "단위"), unit.to_string(), 1.0),
            Field::new(
                t("TOLERANCE", "허용오차"),
                format!("{} {unit}", report.tol),
                1.0,
            ),
            Field::new(
                t("CHANGE AREAS", "변경 영역"),
                report.clusters.len().to_string(),
                1.0,
            ),
        ],
        scale_caption: t("SCALE", "축척"),
        scale: None,
        fixed_pt_per_unit: None,
        clip_to_frame: false,
        legend: vec![
            (
                UNCHANGED,
                format!("{} {}", t("Unchanged", "변경 없음"), n.unchanged),
            ),
            (ADDED, format!("{} {}", t("Added", "추가"), n.added)),
            (REMOVED, format!("{} {}", t("Removed", "삭제"), n.removed)),
            (
                MODIFIED,
                format!("{} {}", t("Modified", "수정"), n.modified),
            ),
            (
                LAYER_CHANGED,
                format!("{} {}", t("LayerChanged", "레이어 변경"), n.layer_changed),
            ),
        ],
        unit: report.unit,
        bbox,
        passes,
        callouts,
        ordered: false,
    }
}

const fn with_alpha(c: Rgba, a: u8) -> Rgba {
    Rgba { a, ..c }
}

pub(crate) fn file_name(path: &Path) -> String {
    path.file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned()
}

/// Drawing scale as printed in a title block, from the PDF points covering one drawing unit.
fn scale_label(unit: Unit, pt_per_unit: f64) -> String {
    let ratio = unit.to_meters() * 1000.0 * PT_PER_MM / pt_per_unit;
    if ratio >= 10.0 {
        format!("1:{ratio:.0}")
    } else if ratio >= 1.0 {
        format!("1:{ratio:.1}")
    } else {
        format!("{:.1}:1", 1.0 / ratio)
    }
}

#[derive(Clone, Copy)]
struct Pen {
    rgba: Rgba,
    width_pt: f64,
    linetype: ResolvedLineType,
}

impl Pen {
    fn new(style: &EffectiveStyle, rgba: Rgba, width_factor: f64) -> Self {
        let width_pt = (f64::from(style.lineweight_mm) * PT_PER_MM).max(MIN_STROKE_PT);
        Self {
            rgba,
            width_pt: width_pt * width_factor,
            linetype: style.linetype,
        }
    }

    /// Strokes with equal keys share one path; widths are told apart to 0.05 pt.
    fn batch_key(self) -> (u32, u32, u8) {
        (
            self.rgba.to_u32(),
            (self.width_pt * 20.0).round() as u32,
            self.linetype as u8,
        )
    }

    fn stroke(self) -> Stroke {
        let unit = self.width_pt.max(1.0) as f32;
        let dash: &[f32] = match self.linetype {
            ResolvedLineType::Solid => &[],
            ResolvedLineType::Dashed => &[6.0, 3.0],
            ResolvedLineType::DashDot => &[8.0, 2.5, 1.0, 2.5],
            ResolvedLineType::Center => &[14.0, 2.5, 3.0, 2.5],
            ResolvedLineType::Hidden => &[3.0, 1.5],
            ResolvedLineType::Dot => &[0.5, 2.0],
        };
        Stroke {
            paint: color(self.rgba).into(),
            width: self.width_pt as f32,
            opacity: opacity(self.rgba, 1.0),
            line_cap: if dash.is_empty() {
                LineCap::Round
            } else {
                LineCap::Butt
            },
            line_join: LineJoin::Round,
            dash: (!dash.is_empty()).then(|| StrokeDash {
                array: dash.iter().map(|len| len * unit).collect(),
                offset: 0.0,
            }),
            ..Stroke::default()
        }
    }
}

fn color(c: Rgba) -> rgb::Color {
    rgb::Color::new(c.r, c.g, c.b)
}

fn opacity(c: Rgba, factor: f32) -> NormalizedF32 {
    NormalizedF32::new(f32::from(c.a) / 255.0 * factor).unwrap_or(NormalizedF32::ONE)
}

fn fill(c: Rgba, factor: f32, rule: FillRule) -> Fill {
    Fill {
        paint: color(c).into(),
        opacity: opacity(c, factor),
        rule,
    }
}

/// One world-space leaf ready to draw.
struct Shape<'a> {
    kind: &'a EntityKind,
    xform: Affine2d,
    pen: Pen,
    fill_opacity: f32,
    /// The strokes of a text whose SHX fonts are registered, placed by `xform`.
    strokes: Option<Vec<(Point, Point)>>,
    /// The file a `RasterImage` shows.
    image: Option<&'a EmbeddedImage>,
    /// Whether the boundary of a wipeout is printed.
    mask_frame: bool,
    /// The dash pattern of its custom linetype and the scale of it, drawn with a solid `pen`.
    linetype: Option<(&'a LinetypeDef, f64)>,
    points: PointStyle,
}

struct Field {
    caption: &'static str,
    value: String,
    /// Share of the title block width.
    weight: f64,
}

impl Field {
    fn new(caption: &'static str, value: String, weight: f64) -> Self {
        Self {
            caption,
            value,
            weight,
        }
    }
}

enum ClipRegion {
    Rect(Aabb),
    Polygon(Vec<Point>),
}
impl ClipRegion {
    fn bounds(&self) -> Aabb {
        match self {
            Self::Rect(r) => *r,
            Self::Polygon(p) => Aabb::from_points(p.iter().copied()).unwrap_or(Aabb::EMPTY),
        }
    }
}

/// Shapes drawn together, inside the `clip` when there is one, with an optional
/// viewport border stroked right after the clipped pass (under direct Paper Space entities).
struct Pass<'a> {
    clip: Option<ClipRegion>,
    /// Widens `clip` on the page, in points.
    clip_pad_pt: f64,
    /// The XLINEs and RAYs of the pass, cut where they are printed up to, under its `shapes`.
    rays: Vec<((Point, Point), Pen)>,
    shapes: Vec<Shape<'a>>,
    frame: Option<(Aabb, Pen)>,
}

/// Everything on one page, in drawing units except for the title block.
pub(crate) struct Sheet<'a> {
    title: String,
    fields: Vec<Field>,
    /// Caption of the scale field, which is known once the drawing is fitted to the page.
    scale_caption: &'static str,
    /// The scale to print instead of the fitted one.
    scale: Option<String>,
    fixed_pt_per_unit: Option<f64>,
    clip_to_frame: bool,
    legend: Vec<(Rgba, String)>,
    unit: Unit,
    bbox: Aabb,
    /// Bottom to top.
    passes: Vec<Pass<'a>>,
    callouts: Vec<&'a DiffCluster>,
    /// Under `DRAWORDER`: shapes are drawn in order, only neighbors of one pen together.
    ordered: bool,
}

impl Sheet<'_> {
    pub(crate) fn with_plot_scale(mut self, scale: PlotScale, mm_per_unit: f64) -> Self {
        if let PlotScale::Ratio {
            paper_mm,
            model_units,
        } = scale
        {
            self.fixed_pt_per_unit = Some(mm_per_unit * PT_PER_MM * (paper_mm / model_units));
            self.clip_to_frame = true;
            self.scale = Some(format!("{paper_mm}:{model_units}"));
        }
        self
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn write(self, fit: PageFit, dst: &Path) -> Result<()> {
        let bytes = self.into_bytes(fit)?;
        write_atomic_config(dst, &bytes).with_context(|| format!("writing {}", dst.display()))
    }

    fn into_bytes(self, fit: PageFit) -> Result<Vec<u8>> {
        let title = self.title.clone();
        pages_pdf_bytes(vec![self], title, fit, &mut TextEngine::new())
    }

    /// Draw this sheet as the next page of `document`.
    fn render_page(
        &mut self,
        document: &mut Document,
        text: &mut TextEngine,
        fit: PageFit,
    ) -> Result<()> {
        let content = (!self.bbox.is_empty()).then_some(self.bbox);
        let aspect = content.map_or(1.0, |b| b.width() / b.height());
        let (page_w, page_h) = fit.size_pt(aspect);
        let settings = PageSettings::from_wh(page_w, page_h)
            .with_context(|| format!("page size {page_w} x {page_h} pt cannot be written"))?;
        let (page_w, page_h) = (f64::from(page_w), f64::from(page_h));

        // Furniture is sized for A4 and only shrinks, on smaller custom pages.
        let k = (page_w.min(page_h) / (210.0 * PT_PER_MM)).min(1.0);
        let margin = 10.0 * PT_PER_MM * k;
        let border = Aabb::new(margin, margin, page_w - margin, page_h - margin);
        let block_h = if self.legend.is_empty() { 50.0 } else { 68.0 } * k;
        let block = Aabb::new(
            border.min_x,
            border.max_y - block_h,
            border.max_x,
            border.max_y,
        );
        let draw_area = Aabb::new(border.min_x, border.min_y, border.max_x, block.min_y);
        let frame = draw_area.expand(-3.0 * PT_PER_MM * k);
        let callout_bounds = draw_area.expand(-2.0 * k);

        let to_page = content.map(|b| match self.fixed_pt_per_unit {
            None => fit_to_frame(b, frame),
            Some(scale) => {
                let center = Point::new((b.min_x + b.max_x) * 0.5, (b.min_y + b.max_y) * 0.5);
                Affine2d {
                    a: scale,
                    d: -scale,
                    tx: (frame.min_x + frame.max_x) * 0.5 - center.x * scale,
                    ty: (frame.min_y + frame.max_y) * 0.5 + center.y * scale,
                    ..Affine2d::IDENTITY
                }
            }
        });
        let fitted = || to_page.map_or_else(|| "-".to_string(), |m| scale_label(self.unit, m.a));
        let scale = self.scale.take().unwrap_or_else(fitted);
        self.fields.push(Field::new(self.scale_caption, scale, 1.0));

        let mut page = document.start_page_with(settings);
        let mut surface = page.surface();
        if let Some(to_page) = to_page {
            if self.clip_to_frame {
                let clip = rect_path(frame).context("invalid drawing frame")?;
                surface.push_clip_path(&clip, &FillRule::NonZero);
            }
            for pass in &self.passes {
                // Fills, strokes, and text alike stop at the clip rectangle.
                if !pass.shapes.is_empty() || !pass.rays.is_empty() {
                    let on_page = |clip| to_page.apply_aabb(clip).expand(pass.clip_pad_pt);
                    let view = View {
                        to_page,
                        clip: pass.clip.as_ref().map(ClipRegion::bounds),
                        ordered: self.ordered,
                    };
                    let mut draw = |surface: &mut Surface| {
                        for &((a, b), pen) in &pass.rays {
                            let ends = [to_page.apply(a), to_page.apply(b)];
                            stroke_points(surface, &ends, false, pen.stroke());
                        }
                        draw_shapes(surface, text, &pass.shapes, view);
                    };
                    match pass.clip.as_ref().map(|region| match region {
                        ClipRegion::Rect(r) => rect_path(on_page(*r)),
                        ClipRegion::Polygon(p) => {
                            let mut path = PathBuilder::new();
                            let pts: Vec<_> = p.iter().map(|&p| to_page.apply(p)).collect();
                            add_contour(&mut path, &pts, true);
                            path.finish()
                        }
                    }) {
                        None => draw(&mut surface),
                        Some(Some(clip)) => {
                            let rule = if matches!(pass.clip, Some(ClipRegion::Polygon(_))) {
                                FillRule::EvenOdd
                            } else {
                                FillRule::NonZero
                            };
                            surface.push_clip_path(&clip, &rule);
                            draw(&mut surface);
                            surface.pop();
                        }
                        Some(None) => {}
                    }
                }
                if let Some((frame, pen)) = pass.frame {
                    stroke_rect(&mut surface, to_page.apply_aabb(frame), pen.stroke());
                }
            }
            if self.clip_to_frame {
                surface.pop();
            }
            for cluster in &self.callouts {
                draw_callout(&mut surface, text, cluster, to_page, callout_bounds, k);
            }
        }
        stroke_rect(&mut surface, border, hairline(INK, 1.0));
        self.draw_title_block(&mut surface, text, block, k);
        surface.finish();
        page.finish();
        Ok(())
    }

    fn draw_title_block(&self, s: &mut Surface, text: &mut TextEngine, block: Aabb, k: f64) {
        let pad = 6.0 * k;
        stroke_rect(s, block, hairline(INK, 0.75));
        let title_at = Point::new(block.min_x + pad, block.min_y + 16.0 * k);
        text.label(
            s,
            &self.title,
            title_at,
            11.0 * k,
            block.width() - 2.0 * pad,
            INK,
        );

        let row = Aabb::new(
            block.min_x,
            block.min_y + 23.0 * k,
            block.max_x,
            block.min_y + 50.0 * k,
        );
        stroke_line(s, row.min_x, row.min_y, row.max_x, row.min_y);
        let total: f64 = self.fields.iter().map(|f| f.weight).sum();
        let mut x = row.min_x;
        for field in &self.fields {
            let width = row.width() * field.weight / total;
            if x > row.min_x {
                stroke_line(s, x, row.min_y, x, row.max_y);
            }
            let max_w = width - 2.0 * pad;
            let caption_at = Point::new(x + pad, row.min_y + 9.0 * k);
            text.label(s, field.caption, caption_at, 5.5 * k, max_w, CAPTION);
            let value_at = Point::new(x + pad, row.min_y + 20.0 * k);
            text.label(s, &field.value, value_at, 8.5 * k, max_w, INK);
            x += width;
        }

        if self.legend.is_empty() {
            return;
        }
        stroke_line(s, row.min_x, row.max_y, row.max_x, row.max_y);
        let width = block.width() / self.legend.len() as f64;
        for (i, (rgba, label)) in self.legend.iter().enumerate() {
            let x = block.min_x + width * i as f64 + pad;
            let mid = (row.max_y + block.max_y) / 2.0;
            let swatch = [Point::new(x, mid), Point::new(x + 16.0 * k, mid)];
            stroke_points(s, &swatch, false, hairline(*rgba, 3.0 * k));
            let label_at = Point::new(x + 21.0 * k, mid + 2.8 * k);
            text.label(
                s,
                label,
                label_at,
                8.0 * k,
                width - 21.0 * k - 2.0 * pad,
                INK,
            );
        }
    }
}

/// One document titled `title` with a page for each of `pages`, all shaped by `text`: its fonts
/// are loaded once and embedded once.
pub(crate) fn pages_pdf_bytes(
    pages: Vec<Sheet>,
    title: String,
    fit: PageFit,
    text: &mut TextEngine,
) -> Result<Vec<u8>> {
    let mut document = Document::new();
    document.set_metadata(Metadata::new().title(title).creator("cad".to_string()));
    for mut page in pages {
        page.render_page(&mut document, text, fit)?;
    }
    document
        .finish()
        .map_err(|e| anyhow!("generating PDF: {e}"))
}

/// Uniform scale centering `content` in the page rectangle `frame`, flipping +Y up to +Y down.
fn fit_to_frame(content: Aabb, frame: Aabb) -> Affine2d {
    let scale = (frame.width() / content.width()).min(frame.height() / content.height());
    // A single point has no size to fit.
    let scale = if scale.is_finite() { scale } else { 1.0 };
    let left = frame.min_x + (frame.width() - content.width() * scale) / 2.0;
    let bottom = frame.max_y - (frame.height() - content.height() * scale) / 2.0;
    Affine2d {
        a: scale,
        b: 0.0,
        c: 0.0,
        d: -scale,
        tx: left - content.min_x * scale,
        ty: bottom + content.min_y * scale,
    }
}

fn hairline(rgba: Rgba, width_pt: f64) -> Stroke {
    Pen {
        rgba,
        width_pt,
        linetype: ResolvedLineType::Solid,
    }
    .stroke()
}

fn add_contour(path: &mut PathBuilder, pts: &[Point], closed: bool) {
    let [first, rest @ ..] = pts else { return };
    if rest.is_empty() {
        return;
    }
    path.move_to(first.x as f32, first.y as f32);
    for p in rest {
        path.line_to(p.x as f32, p.y as f32);
    }
    if closed {
        path.close();
    }
}

fn stroke_path(s: &mut Surface, path: &PdfPath, stroke: Stroke) {
    s.set_fill(None);
    s.set_stroke(Some(stroke));
    s.draw_path(path);
}

fn stroke_points(s: &mut Surface, pts: &[Point], closed: bool, stroke: Stroke) {
    let mut path = PathBuilder::new();
    add_contour(&mut path, pts, closed);
    if let Some(path) = path.finish() {
        stroke_path(s, &path, stroke);
    }
}

fn stroke_line(s: &mut Surface, x0: f64, y0: f64, x1: f64, y1: f64) {
    let pts = [Point::new(x0, y0), Point::new(x1, y1)];
    stroke_points(s, &pts, false, hairline(RULE, 0.5));
}

fn rect_path(r: Aabb) -> Option<PdfPath> {
    let pts = [
        Point::new(r.min_x, r.min_y),
        Point::new(r.max_x, r.min_y),
        Point::new(r.max_x, r.max_y),
        Point::new(r.min_x, r.max_y),
    ];
    let mut path = PathBuilder::new();
    add_contour(&mut path, &pts, true);
    path.finish()
}

fn stroke_rect(s: &mut Surface, r: Aabb, stroke: Stroke) {
    if let Some(path) = rect_path(r) {
        stroke_path(s, &path, stroke);
    }
}

/// How one pass is drawn.
#[derive(Clone, Copy)]
struct View {
    to_page: Affine2d,
    /// The world rectangle the pass is cut at.
    clip: Option<Aabb>,
    ordered: bool,
}

/// True for neighbors that are drawn together under `DRAWORDER`: linework of one pen.
fn shares_batch(a: &Shape, b: &Shape) -> bool {
    let is_linework = |shape: &Shape| is_linework(shape.kind, shape.strokes.is_some());
    is_linework(a) && is_linework(b) && a.pen.batch_key() == b.pen.batch_key()
}

/// Draw one pass in drawing order, as runs that each end with a wipeout: the run is drawn, then
/// the wipeout masks it in the white of the paper.
fn draw_shapes(s: &mut Surface, text: &mut TextEngine, shapes: &[Shape], view: View) {
    let to_page = view.to_page;
    for run in shapes.split_inclusive(|shape| matches!(shape.kind, EntityKind::Wipeout { .. })) {
        if view.ordered {
            for group in run.chunk_by(shares_batch) {
                draw_run(s, text, group, view);
            }
        } else {
            draw_run(s, text, run, view);
        }
        let Some(mask) = run.last() else { continue };
        let EntityKind::Wipeout { boundary } = mask.kind else {
            continue;
        };
        let xform = mask.xform.then(to_page);
        let pts: Vec<Point> = boundary.iter().map(|&p| xform.apply(p)).collect();
        let mut path = PathBuilder::new();
        add_contour(&mut path, &pts, true);
        let Some(path) = path.finish() else { continue };
        s.set_stroke(None);
        s.set_fill(Some(fill(Rgba::WHITE, 1.0, FillRule::NonZero)));
        s.draw_path(&path);
        if mask.mask_frame {
            stroke_path(s, &path, mask.pen.stroke());
        }
    }
}

/// The picture of a `RasterImage`, inside its clip polygon when it has one. A file that is not
/// the PNG or JPEG it is named as is left out.
fn draw_image(s: &mut Surface, shape: &Shape, to_page: Affine2d) {
    let EntityKind::RasterImage {
        origin,
        u_vec,
        v_vec,
        size_px,
        clip,
        ..
    } = shape.kind
    else {
        return;
    };
    let Some(file) = shape.image else { return };
    let data = file.bytes.to_vec().into();
    let image = match file.mime {
        "image/png" => Image::from_png(data, true),
        _ => Image::from_jpeg(data, true),
    };
    let size = Size::from_wh(size_px.0 as f32, size_px.1 as f32);
    let (Ok(image), Some(size)) = (image, size) else {
        return;
    };
    let xform = shape.xform.then(to_page);
    let clip = clip.as_ref().and_then(|clip| {
        let pts: Vec<Point> = clip.iter().map(|&p| xform.apply(p)).collect();
        let mut path = PathBuilder::new();
        add_contour(&mut path, &pts, true);
        path.finish()
    });
    if let Some(clip) = &clip {
        s.push_clip_path(clip, &FillRule::NonZero);
    }
    let m = image_to_world(*origin, *u_vec, *v_vec, f64::from(size_px.1)).then(xform);
    let [a, b, c, d, tx, ty] = [m.a, m.b, m.c, m.d, m.tx, m.ty].map(|v| v as f32);
    s.push_transform(&Transform::from_row(a, c, b, d, tx, ty));
    s.draw_image(image, size);
    s.pop();
    if clip.is_some() {
        s.pop();
    }
}

/// Draw one run: images, then hatch and ribbon fills in drawing order, then batched linework,
/// then text on top.
fn draw_run(s: &mut Surface, text: &mut TextEngine, shapes: &[Shape], view: View) {
    let to_page = view.to_page;
    for shape in shapes {
        draw_image(s, shape, to_page);
    }
    let mut strokes: BTreeMap<(u32, u32, u8), (Pen, PathBuilder)> = BTreeMap::new();
    let mut batch = |pen: Pen, pts: &[Point], closed: bool| {
        let (_, path) = strokes
            .entry(pen.batch_key())
            .or_insert_with(|| (pen, PathBuilder::new()));
        add_contour(path, pts, closed);
    };
    for shape in shapes {
        if let Some(text_strokes) = &shape.strokes {
            let pen = Pen {
                linetype: ResolvedLineType::Solid,
                ..shape.pen
            };
            for &(a, b) in text_strokes {
                batch(pen, &[to_page.apply(a), to_page.apply(b)], false);
            }
            continue;
        }
        let xform = shape.xform.then(to_page);
        let (kind, linetype) = (shape.kind, shape.linetype);
        let detail = leaf_detail(
            kind,
            shape.xform,
            (linetype, shape.points),
            to_page,
            view.clip,
            FLATNESS_PT,
            MIN_STROKE_PT,
        );
        let boundary_pen = Pen {
            linetype: ResolvedLineType::Solid,
            ..shape.pen
        };
        let lines = match detail {
            Some(Detail::Ribbon(outlines)) => {
                let mut ribbon = PathBuilder::new();
                for pts in &outlines {
                    add_contour(&mut ribbon, pts, true);
                }
                if let Some(ribbon) = ribbon.finish() {
                    s.set_stroke(None);
                    s.set_fill(Some(fill(shape.pen.rgba, 1.0, FillRule::NonZero)));
                    s.draw_path(&ribbon);
                }
                continue;
            }
            Some(Detail::Strokes(lines)) => Some(lines),
            None => None,
        };
        for &(a, b) in lines.iter().flatten() {
            batch(boundary_pen, &[a, b], false);
        }
        let EntityKind::Hatch { style, loops, .. } = shape.kind else {
            if lines.is_none()
                && let Some((pts, closed)) =
                    flatten_curve(kind, xform, FLATNESS_PT, &mut Vec::new())
            {
                batch(shape.pen, &pts, closed);
            }
            continue;
        };
        let mut area = PathBuilder::new();
        for i in geom::select_hatch_loops(*style, loops) {
            let pts = geom::flatten_hatch_loop(&loops[i], xform, FLATNESS_PT);
            add_contour(&mut area, &pts, true);
            batch(boundary_pen, &pts, true);
        }
        // Pattern lines are printed in place of the tint.
        if let Some(area) = area.finish().filter(|_| lines.is_none()) {
            s.set_stroke(None);
            s.set_fill(Some(fill(
                shape.pen.rgba,
                shape.fill_opacity,
                FillRule::EvenOdd,
            )));
            s.draw_path(&area);
        }
    }
    for (pen, path) in strokes.into_values() {
        if let Some(path) = path.finish() {
            stroke_path(s, &path, pen.stroke());
        }
    }
    for shape in shapes.iter().filter(|shape| shape.strokes.is_none()) {
        text.draw_entity(s, shape, to_page);
    }
}

/// CAD revision cloud with a small tag around one change cluster. The scallops bulge outward
/// of the cluster and stay inside `bounds`.
fn draw_callout(
    s: &mut Surface,
    text: &mut TextEngine,
    cluster: &DiffCluster,
    to_page: Affine2d,
    bounds: Aabb,
    k: f64,
) {
    // The longest chord of a scallop, which bulges a quarter of its chord.
    let chord = 8.0 * k;
    let bulge = chord / 4.0;
    let raw = Aabb::new(cluster.min_x, cluster.min_y, cluster.max_x, cluster.max_y);
    let raw = to_page.apply_aabb(raw).expand(4.0 * k);
    let inner = bounds.expand(-bulge);
    let area = Aabb::new(
        raw.min_x.max(inner.min_x),
        raw.min_y.max(inner.min_y),
        raw.max_x.min(inner.max_x),
        raw.max_y.min(inner.max_y),
    );
    // Clockwise on the y-down page, so that `(dy, -dx)` points out of every edge.
    let corners = [
        (area.min_x, area.min_y),
        (area.max_x, area.min_y),
        (area.max_x, area.max_y),
        (area.min_x, area.max_y),
    ];
    let mut path = PathBuilder::new();
    path.move_to(corners[0].0 as f32, corners[0].1 as f32);
    for (i, &(ax, ay)) in corners.iter().enumerate() {
        let (bx, by) = corners[(i + 1) % corners.len()];
        let (dx, dy) = (bx - ax, by - ay);
        let len = dx.hypot(dy);
        if len <= 1e-3 {
            continue;
        }
        let scallops = (len / chord).ceil().max(1.0);
        let d = len / scallops;
        // Handles of a cubic that rises `d / 4` above its chord.
        let handle = 5.0 * d / 12.0;
        let (along, out) = (0.6 * handle, 0.8 * handle);
        let (ux, uy) = (dx / len, dy / len);
        let at = |t: f64, out: f64| {
            let x = ax + ux * t + uy * out;
            let y = ay + uy * t - ux * out;
            (x as f32, y as f32)
        };
        for j in 0..scallops as usize {
            let (start, end) = (j as f64 * d, (j + 1) as f64 * d);
            let ((x1, y1), (x2, y2)) = (at(start + along, out), at(end - along, out));
            let (x, y) = at(end, 0.0);
            path.cubic_to(x1, y1, x2, y2, x, y);
        }
    }
    path.close();
    if let Some(path) = path.finish() {
        stroke_path(s, &path, hairline(with_alpha(CALLOUT, 200), 0.8 * k));
    }
    let tag = format!("#{} ({})", cluster.id, cluster.item_count);
    let tag_size = 6.0 * k;
    let above_y = area.min_y - (bulge + 2.0 * k);
    let tag_y = if above_y - tag_size >= bounds.min_y {
        above_y
    } else {
        (area.min_y + tag_size + 1.5 * k).min(bounds.max_y - 1.5 * k)
    };
    let tag_x = area.min_x.min((bounds.max_x - 16.0 * k).max(bounds.min_x));
    let max_w = (bounds.max_x - tag_x).max(8.0 * k);
    text.label(s, &tag, Point::new(tag_x, tag_y), tag_size, max_w, CALLOUT);
}

/// Capital letter height of common sans-serif fonts, as a fraction of the font size. CAD text
/// height is the capital height.
const CAP_HEIGHT_EM: f64 = 0.72;
/// Baseline distance and descender depth in text heights, matching `geom`'s text boxes.
const LINE_PITCH: f64 = 5.0 / 3.0;
const DESCENDER: f64 = 0.35;

/// System fonts, shaping, and the faces already loaded for embedding.
pub(crate) struct TextEngine {
    system: FontSystem,
    buffer: Buffer,
    family: Option<String>,
    faces: HashMap<(fontdb::ID, fontdb::Weight), Option<Font>>,
}

/// One shaped line, in em units from its left baseline end.
#[derive(Default)]
struct ShapedLine {
    text: String,
    width: f64,
    runs: Vec<GlyphRun>,
}

struct GlyphRun {
    font: Font,
    x: f64,
    glyphs: Vec<KrillaGlyph>,
}

impl TextEngine {
    pub(crate) fn new() -> Self {
        let (system, family) = crate::fonts::new_font_system();
        let mut buffer = Buffer::new_empty(Metrics::new(Self::SHAPE_SIZE, Self::SHAPE_SIZE));
        buffer.set_wrap(Wrap::None);
        Self {
            system,
            buffer,
            family,
            faces: HashMap::new(),
        }
    }

    /// Font size used for shaping; results are divided by it.
    const SHAPE_SIZE: f32 = 100.0;

    fn shape(&mut self, line: &str) -> ShapedLine {
        // cosmic-text panics when no font is installed.
        if self.system.db().is_empty() {
            return ShapedLine::default();
        }
        // Control characters and paragraph separators would split the line again.
        let text = line.replace(|c: char| c.is_control() || c == '\u{2029}', " ");
        let family = self.family.as_deref();
        let attrs = Attrs::new().family(family.map_or(Family::SansSerif, Family::Name));
        self.buffer.set_text(&text, &attrs, Shaping::Advanced, None);
        self.buffer.shape_until_scroll(&mut self.system, false);

        let mut width = 0.0;
        let mut runs: Vec<GlyphRun> = Vec::new();
        for glyph in self.buffer.layout_runs().flat_map(|run| run.glyphs) {
            let x = f64::from(glyph.x / Self::SHAPE_SIZE);
            let x_advance = glyph.w / Self::SHAPE_SIZE;
            width = f64::max(width, x + f64::from(x_advance));
            let (id, weight) = (glyph.font_id, glyph.font_weight);
            let face = self
                .faces
                .entry((id, weight))
                .or_insert_with(|| load_face(self.system.db(), id, weight));
            // A face that cannot be embedded leaves a gap instead of failing the export.
            let Some(font) = face else { continue };
            if runs.last().is_none_or(|run| run.font != *font) {
                runs.push(GlyphRun {
                    font: font.clone(),
                    x,
                    glyphs: Vec::new(),
                });
            }
            if let Some(run) = runs.last_mut() {
                run.glyphs.push(KrillaGlyph {
                    glyph_id: GlyphId::new(u32::from(glyph.glyph_id)),
                    text_range: glyph.start..glyph.end,
                    x_advance,
                    x_offset: glyph.x_offset,
                    y_offset: glyph.y_offset,
                    y_advance: 0.0,
                    location: None,
                });
            }
        }
        ShapedLine { text, width, runs }
    }

    /// Draw a single page-space label, shrunk when it is wider than `max_width`.
    fn label(
        &mut self,
        s: &mut Surface,
        content: &str,
        baseline: Point,
        size: f64,
        max_width: f64,
        rgba: Rgba,
    ) {
        let line = self.shape(content);
        s.set_stroke(None);
        s.set_fill(Some(fill(rgba, 1.0, FillRule::NonZero)));
        line.draw(s, baseline, size.min(max_width / line.width));
    }

    /// Draw a `Text` entity; other kinds are ignored.
    fn draw_entity(&mut self, s: &mut Surface, shape: &Shape, to_page: Affine2d) {
        let EntityKind::Text {
            pos,
            height,
            rotation,
            align,
            content,
            ..
        } = shape.kind
        else {
            return;
        };
        // Text coordinates: x along the baseline, y up, in units of the text height.
        let place = Affine2d::from_insert(*pos, Point::ZERO, *height, *height, *rotation)
            .then(shape.xform)
            .then(to_page);
        let height_pt = place.det().abs().sqrt();
        if height_pt == 0.0 {
            return;
        }
        s.set_stroke(None);
        s.set_fill(Some(fill(shape.pen.rgba, 1.0, FillRule::NonZero)));
        let below_first = (content.lines().count().max(1) - 1) as f64 * LINE_PITCH;
        let first_baseline = match align.v_align {
            1 => below_first + DESCENDER,
            2 => (below_first - 1.0) / 2.0,
            3 => -1.0,
            _ => 0.0,
        };
        for (i, content) in content.lines().enumerate() {
            let line = self.shape(content);
            let width = line.width / CAP_HEIGHT_EM;
            let left = match align.h_align {
                1 => -width / 2.0,
                2 => -width,
                _ => 0.0,
            };
            let start = place.apply(Point::new(left, first_baseline - i as f64 * LINE_PITCH));
            s.push_transform(&Transform::from_row(
                (place.a / height_pt) as f32,
                (place.c / height_pt) as f32,
                (-place.b / height_pt) as f32,
                (-place.d / height_pt) as f32,
                start.x as f32,
                start.y as f32,
            ));
            line.draw(s, Point::ZERO, height_pt / CAP_HEIGHT_EM);
            s.pop();
        }
    }
}

impl ShapedLine {
    fn draw(&self, s: &mut Surface, baseline: Point, size: f64) {
        for run in &self.runs {
            let start = PdfPoint::from_xy((baseline.x + run.x * size) as f32, baseline.y as f32);
            s.draw_glyphs(
                start,
                &run.glyphs,
                run.font.clone(),
                &self.text,
                size as f32,
                false,
            );
        }
    }
}

/// Load a face for embedding, at the shaped weight when it is a variable font.
fn load_face(db: &fontdb::Database, id: fontdb::ID, weight: fontdb::Weight) -> Option<Font> {
    let variation = [(Tag::new(b"wght"), f32::from(weight.0))];
    db.with_face_data(id, |data, index| {
        Font::new_variable(data.to_vec().into(), index, &variation)
    })?
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Captions of the title block, the value of its unit field, and the legend.
    fn labels(sheet: Sheet) -> (Vec<&'static str>, String, Vec<String>) {
        let captions = sheet.fields.iter().map(|f| f.caption);
        (
            captions.chain([sheet.scale_caption]).collect(),
            sheet.fields[2].value.clone(),
            sheet.legend.into_iter().map(|(_, label)| label).collect(),
        )
    }

    #[test]
    fn a_layout_sheet_is_the_layout_whatever_model_space_holds() {
        use crate::model::{CadEntity, LayoutViewport, RawStyle};

        let mut drawing = Drawing::empty("plan.dxf".into(), Unit::Millimeters, false);
        // Model Space runs far past what the viewport shows of it.
        drawing.entities = vec![CadEntity {
            handle: 1,
            style: RawStyle::default(),
            visible: true,
            kind: EntityKind::Line {
                a: Point::new(-9e6, -9e6),
                b: Point::new(9e6, 9e6),
            },
        }];
        let frame = Aabb::new(10.0, 10.0, 60.0, 40.0);
        let viewport = LayoutViewport {
            clip_polygon: None,
            view_center: Point::ZERO,
            view_height: 1.,
            scale: 1.,
            twist_deg: 0.,
            locked: false,
            handle: 2,
            style: RawStyle::default(),
            visible: true,
            clip_rect: frame,
            model_to_paper: Affine2d::IDENTITY,
            frozen_layers: Vec::new(),
            active: true,
        };
        drawing.layouts = vec![LayoutSpace {
            name: "A1".into(),
            viewports: vec![viewport],
            ..LayoutSpace::default()
        }];
        spatial::index_drawing(&mut drawing);
        let layout = &drawing.layouts[0];
        let korean = PdfOptions {
            lang: ReportLang::Ko,
            ..PdfOptions::default()
        };
        let sheet = layout_sheet(&drawing, layout, &korean);
        assert_eq!((Some(sheet.bbox), layout.bbox), (layout.bbox, Some(frame)));
        // The line through the viewport, clipped to it with its frame, below the sheet's own pass.
        let passes: Vec<_> = sheet
            .passes
            .iter()
            .map(|p| {
                (
                    p.clip.as_ref().map(ClipRegion::bounds),
                    p.shapes.len(),
                    p.frame.is_some(),
                )
            })
            .collect();
        assert_eq!(passes, [(Some(frame), 1, true), (None, 0, false)]);
        assert_eq!(sheet.fields[1].value, "A1");
        let (captions, ..) = labels(sheet);
        assert_eq!(captions, ["파일", "배치", "단위", "축척"]);
        let sheet = layout_sheet(&drawing, layout, &PdfOptions::default());
        assert_eq!(labels(sheet).0, ["FILE", "LAYOUT", "UNIT", "SCALE"]);
    }

    #[test]
    fn a_model_sheet_is_clipped_to_its_frame_and_prints_the_scale_it_states() {
        let path = Path::new("fixtures/local/demo-multi-sheet.dxf");
        let drawing = crate::load::load_drawing(path, None).unwrap();
        let pier = crate::sheets::detect_sheets(&drawing).sheets.remove(2);
        let sheet = clipped_model_sheet(&drawing, pier.bbox, &pier, &PdfOptions::default());
        assert_eq!(sheet.bbox, pier.bbox);
        assert_eq!(sheet.title, "S-201 PIER ELEVATION");
        assert_eq!(sheet.scale.as_deref(), Some("1:50"));
        // Frame and title block with its five values, the pier, and two notes: nothing of the
        // sheets beside it. The clip is half a point wider than the frame, for its border.
        let passes: Vec<_> = sheet
            .passes
            .iter()
            .map(|p| {
                (
                    p.clip.as_ref().map(ClipRegion::bounds),
                    p.clip_pad_pt,
                    p.shapes.len(),
                    p.frame.is_some(),
                )
            })
            .collect();
        assert_eq!(passes, [(Some(pier.bbox), 0.5, 18, false)]);
        assert_eq!(labels(sheet).0, ["FILE", "SHEET", "UNIT", "SCALE"]);

        // A sheet that states no scale prints the one it is fitted at.
        let unscaled = DetectedSheet {
            scale: String::new(),
            ..pier
        };
        let sheet = clipped_model_sheet(&drawing, unscaled.bbox, &unscaled, &PdfOptions::default());
        assert_eq!(sheet.scale, None);
    }

    #[test]
    fn labels_are_english_unless_korean_is_asked_for() {
        // What `cad pdf` and `cad diff --pdf` print: they never set a language.
        let english = PdfOptions::default();
        let korean = PdfOptions {
            lang: ReportLang::Ko,
            ..PdfOptions::default()
        };
        let drawing = Drawing::empty("plan.dxf".into(), Unit::Millimeters, true);
        let (captions, unit, legend) = labels(drawing_sheet(&drawing, &english));
        assert_eq!(captions, ["FILE", "VERSION", "UNIT", "ENTITIES", "SCALE"]);
        assert_eq!((unit.as_str(), legend.len()), ("mm (assumed)", 0));
        let (captions, unit, _) = labels(drawing_sheet(&drawing, &korean));
        assert_eq!(captions, ["파일", "버전", "단위", "객체 수", "축척"]);
        assert_eq!(unit, "mm (가정)");

        let report = DiffReport {
            old_file: "old.dxf".into(),
            new_file: "new.dxf".into(),
            unit: Unit::Meters,
            tol: 0.001,
            world_bbox: None,
            summary: crate::diff::DiffSummary {
                added: 3,
                ..Default::default()
            },
            by_layer: BTreeMap::new(),
            clusters: Vec::new(),
            items: Vec::new(),
            text_changes: Vec::new(),
        };
        let (captions, _, legend) = labels(diff_sheet(&report, &english));
        let fields = ["OLD", "NEW", "UNIT", "TOLERANCE", "CHANGE AREAS", "SCALE"];
        assert_eq!(captions, fields);
        let statuses = [
            "Unchanged 0",
            "Added 3",
            "Removed 0",
            "Modified 0",
            "LayerChanged 0",
        ];
        assert_eq!(legend, statuses);
        let (captions, _, legend) = labels(diff_sheet(&report, &korean));
        assert_eq!(
            captions,
            ["이전", "변경", "단위", "허용오차", "변경 영역", "축척"]
        );
        assert_eq!(
            legend,
            ["변경 없음 0", "추가 3", "삭제 0", "수정 0", "레이어 변경 0"]
        );
    }
}

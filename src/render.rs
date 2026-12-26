//! Pure-Rust raster PNG (`tiny-skia 0.12`), streaming SVG (`dark`/`light`/`plotter`),
//! and `CADV` v1 binary viewport packer for Canvas 2D streaming.
//!
//! Implemented by Wave 3A Worker 6 (`M3-Render-CADV`).

use std::borrow::Cow;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::io::{BufWriter, Write};
use std::sync::{LazyLock, Mutex, PoisonError};

use anyhow::{Result, anyhow, ensure};
use cosmic_text::{
    Attrs, Buffer, CacheKey, CacheKeyFlags, Command, Family, FontSystem, Metrics, Shaping,
    SwashCache, Wrap,
};
use smol_str::SmolStr;
use tiny_skia::{
    ColorU8, FillRule, FilterQuality, IntSize, LineCap, LineJoin, Paint, Path, PathBuilder,
    Pattern, Pixmap, SpreadMode, Stroke, StrokeDash, Transform,
};

use crate::clip_poly::{clip_even_odd_loops, clip_segment_polygon, point_in_polygon};
use crate::diff::{DiffLeaf, DiffReport, DiffStatus};
use crate::fonts;
use crate::geom;
use crate::hatch_pat::clip_hatch_pattern;
use crate::linetype::{
    LinetypeDef, polyline_ribbon_polygons, stroke_dashed_polyline, transform_ribbon_polygons,
};
use crate::model::LayoutViewport;
use crate::model::{
    CadEntity, Drawing, EffectiveStyle, EmbeddedImage, EntityKind, InfiniteLine, LayoutSpace,
    ResolvedLineType, Rgba,
};
use crate::plot_style::{PlotStyleSpec, apply_plot_style};
use crate::shx;
use crate::spatial::{self, Aabb, Affine2d, Point};

/// Dark ink for white-on-black CAD colors on white paper.
const INK: Rgba = Rgba::rgb(0x11, 0x18, 0x27);
/// Replaces black linework on the dark background.
const LIFTED_BLACK: Rgba = Rgba::rgb(0xD1, 0xD5, 0xDB);
const PLOTTER_FILL: Rgba = Rgba::rgb(0xE5, 0xE7, 0xEB);
/// Pattern and Diff hatches are tinted so the linework and text under them stay legible.
const TINT: f32 = 0.25;

const REMOVED: Rgba = Rgba::rgb(0xDC, 0x26, 0x26);
/// Bottom-to-top Diff passes, as in the Diff PDF: status, whether the old leaf is drawn, color,
/// and stroke width factor. The faint red pass shows where modified entities used to be.
const DIFF_PASSES: [(DiffStatus, bool, Rgba, f32); 6] = [
    (
        DiffStatus::Unchanged,
        false,
        with_alpha(Rgba::rgb(0x9C, 0xA3, 0xAF), 140),
        1.0,
    ),
    (
        DiffStatus::LayerChanged,
        false,
        Rgba::rgb(0x7C, 0x3A, 0xED),
        1.4,
    ),
    (DiffStatus::Modified, true, with_alpha(REMOVED, 90), 1.0),
    (
        DiffStatus::Modified,
        false,
        Rgba::rgb(0xD9, 0x77, 0x06),
        1.5,
    ),
    (DiffStatus::Removed, true, REMOVED, 1.6),
    (DiffStatus::Added, false, Rgba::rgb(0x25, 0x63, 0xEB), 1.6),
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum RenderTheme {
    #[default]
    Dark,
    Light,
    Plotter,
}

impl RenderTheme {
    pub fn from_cli_str(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "dark" => Some(Self::Dark),
            "light" => Some(Self::Light),
            "plotter" => Some(Self::Plotter),
            _ => None,
        }
    }

    const fn background(self) -> Rgba {
        match self {
            Self::Dark => Rgba::rgb(0x0F, 0x14, 0x1C),
            Self::Light | Self::Plotter => Rgba::WHITE,
        }
    }

    /// Stroke and text color of a CAD color on this background.
    fn ink(self, c: Rgba) -> Rgba {
        match self {
            Self::Dark if c.r.max(c.g).max(c.b) < 64 => with_alpha(LIFTED_BLACK, c.a),
            Self::Dark => c,
            Self::Light => paper_ink(c),
            Self::Plotter => with_alpha(INK, c.a),
        }
    }

    fn fill(self, c: Rgba) -> Rgba {
        match self {
            Self::Plotter => PLOTTER_FILL,
            _ => self.ink(c),
        }
    }
}

/// A CAD color as ink on white paper, for the light theme and the vector PDF alike. Whites and
/// light greys become dark ink. A bright hue (yellow, green, cyan) is darkened to a luminance of
/// about 125, which keeps it legible and still tells it apart from the others.
pub(crate) fn paper_ink(c: Rgba) -> Rgba {
    let [r, g, b] = [c.r, c.g, c.b].map(f32::from);
    let luminance = 0.2126 * r + 0.7152 * g + 0.0722 * b;
    let is_grey = c.r.max(c.g).max(c.b) - c.r.min(c.g).min(c.b) < 32;
    if is_grey && luminance >= 180.0 {
        with_alpha(INK, c.a)
    } else if !is_grey && luminance > 145.0 {
        let [r, g, b] = [r, g, b].map(|v| (v * 125.0 / luminance).round() as u8);
        Rgba { r, g, b, a: c.a }
    } else {
        c
    }
}

/// Optional pin/defect overlay marker rendered onto overview or crop PNGs.
#[derive(Debug, Clone)]
pub struct OverlayMarker {
    pub code: String,
    pub points: Vec<Point>,
    pub closed: bool,
    pub color: (u8, u8, u8),
}

#[derive(Debug, Clone)]
pub struct PngOptions {
    pub width: u32,
    pub height: u32,
    pub theme: RenderTheme,
    /// When `None`, fits `drawing.world_bbox`.
    pub bbox: Option<Aabb>,
    pub overlays: Vec<OverlayMarker>,
    /// Anything but `None` plots on white paper, whatever the theme.
    pub plot_style: PlotStyleSpec,
}

impl Default for PngOptions {
    fn default() -> Self {
        Self {
            width: 1920,
            height: 1080,
            theme: RenderTheme::Light,
            bbox: None,
            overlays: Vec::new(),
            plot_style: PlotStyleSpec::None,
        }
    }
}

/// Render an indexed drawing (or cropped `bbox` with optional defect overlays) to PNG bytes.
pub fn render_drawing_png(drawing: &Drawing, opts: &PngOptions) -> Result<Vec<u8>> {
    render_png(drawing, None, opts)
}

pub fn render_layout_png(
    drawing: &Drawing,
    layout: &LayoutSpace,
    opts: &PngOptions,
) -> Result<Vec<u8>> {
    render_png(drawing, Some(layout), opts)
}

fn render_png(
    drawing: &Drawing,
    layout: Option<&LayoutSpace>,
    opts: &PngOptions,
) -> Result<Vec<u8>> {
    let bbox = layout.map_or(drawing.world_bbox, |l| l.bbox.or(l.paper_bbox));
    let mut canvas = Canvas::new(opts, bbox)?;
    render_passes(drawing, layout, canvas.world_view(), opts, |vp, shapes| {
        if let Some(vp) = vp {
            let mut path = PathBuilder::new();
            let pts: Vec<_> = vp
                .boundary()
                .iter()
                .map(|&p| canvas.to_px.apply(p))
                .collect();
            add_contour(&mut path, &pts, true);
            let Some(path) = path.finish() else {
                return Ok(());
            };
            let mut mask = tiny_skia::Mask::new(opts.width, opts.height)
                .ok_or_else(|| anyhow!("invalid viewport mask size"))?;
            mask.fill_path(&path, FillRule::EvenOdd, true, Transform::identity());
            let mut background = canvas.pixmap.clone();
            canvas.draw_shapes(shapes, Some(drawing));
            background.draw_pixmap(
                0,
                0,
                canvas.pixmap.as_ref(),
                &Default::default(),
                Transform::identity(),
                Some(&mask),
            );
            canvas.pixmap = background;
        } else {
            canvas.draw_shapes(shapes, Some(drawing));
        }
        Ok(())
    })?;
    canvas.finish(&opts.overlays)
}

fn frame_kind(vp: &LayoutViewport) -> EntityKind {
    EntityKind::polyline(
        vp.boundary().iter().map(|&p| (p, 0.)).collect::<Vec<_>>(),
        true,
    )
}

// Keep the projected rays, raster images, wipeouts and labels inside the same clipping pass.
fn render_passes(
    d: &Drawing,
    layout: Option<&LayoutSpace>,
    view: Aabb,
    opts: &PngOptions,
    mut draw: impl FnMut(Option<&LayoutViewport>, &mut [Shape]) -> Result<()>,
) -> Result<()> {
    let vps = layout.map_or(&[][..], |l| l.viewports.as_slice());
    let frames: Vec<_> = vps
        .iter()
        .filter(|v| v.clip_polygon.is_none() && v.visible)
        .map(|vp| {
            (
                frame_kind(vp),
                spatial::resolve_effective_style(d, &vp.style, None),
            )
        })
        .collect();
    for vp in vps.iter().filter(|v| v.active).map(Some).chain([None]) {
        let (m, bounds) = if let Some(v) = vp {
            let Some(b) = spatial::intersect_aabb(v.clip_rect, view)
                .and_then(|r| spatial::view_in(v.model_to_paper, r))
            else {
                continue;
            };
            (v.model_to_paper, b)
        } else {
            (Affine2d::IDENTITY, view)
        };
        let paper = layout.filter(|_| vp.is_none());
        let (entities, lines) = paper.map_or((&d.entities, &d.infinite_entities), |l| {
            (&l.entities, &l.infinite_entities)
        });
        let rays = infinite_lines(d, entities, lines, bounds);
        let points = PointStyle::new(d, bounds.height());
        let mut shapes = Vec::new();
        let mut add = |kind, xform: Affine2d, style: &EffectiveStyle| {
            if !style.visible || vp.is_some_and(|v| v.is_layer_frozen(&style.layer)) {
                return;
            }
            let (style, plotted) = apply_plot_style(style, &opts.plot_style, Rgba::WHITE);
            let matrix = xform.then(m);
            let s = if plotted {
                Shape::plain(kind, matrix, &style)
            } else {
                Shape::themed(kind, matrix, &style, opts.theme)
            };
            shapes.push(s.with_shx(d).with_linetype(d, &style).with_points(points));
        };
        for (kind, style) in rays.iter().chain(frames.iter().filter(|_| paper.is_some())) {
            add(kind, Affine2d::IDENTITY, style);
        }
        fn visit<'a>(
            leaf: spatial::VisitedLeaf<'a>,
            add: &mut impl FnMut(&'a EntityKind, Affine2d, &EffectiveStyle),
        ) {
            for kind in leaf.entity.kind.drawn() {
                add(kind, leaf.xform, &leaf.style);
            }
        }
        if let Some(l) = paper {
            spatial::walk_layout_viewport(d, l, bounds, 0., &mut |leaf| visit(leaf, &mut add));
        } else {
            spatial::walk_viewport(d, bounds, 0., &mut |leaf| visit(leaf, &mut add));
        }
        draw(vp, &mut shapes)?;
    }
    Ok(())
}

/// Render a [`DiffReport`] to PNG bytes (for MCP visual check or CLI export).
pub fn render_diff_png(report: &DiffReport, opts: &PngOptions) -> Result<Vec<u8>> {
    let mut canvas = Canvas::new(opts, report.world_bbox)?;
    let view = canvas.world_view();
    for pass in DIFF_PASSES {
        let is_shown = |leaf: &DiffLeaf| leaf.style.visible && leaf.world_bbox.intersects(view);
        canvas.draw_shapes(&diff_shapes(report, pass, is_shown), None);
    }
    canvas.finish(&opts.overlays)
}

/// Stream a standalone layered SVG document (`dark` | `light` | `plotter`) into `w`.
pub fn write_drawing_svg(drawing: &Drawing, theme: RenderTheme, w: impl Write) -> Result<()> {
    write_svg(drawing, None, theme, w)
}

pub fn write_layout_svg(
    drawing: &Drawing,
    layout: &LayoutSpace,
    theme: RenderTheme,
    w: impl Write,
) -> Result<()> {
    write_svg(drawing, Some(layout), theme, w)
}

fn write_svg(
    drawing: &Drawing,
    layout: Option<&LayoutSpace>,
    theme: RenderTheme,
    w: impl Write,
) -> Result<()> {
    /// Longest side of the drawing in SVG units; coordinates are local, so they stay exact in
    /// viewers that compute in `f32`.
    const LONG_SIDE: f64 = 1600.0;
    const MARGIN: f64 = 48.0;

    let mut bbox = Aabb::EMPTY;
    let lines;
    let mut layers: BTreeMap<SmolStr, Vec<Shape>> = BTreeMap::new();
    if let Some(l) = layout {
        bbox = l.bbox.or(l.paper_bbox).unwrap_or(Aabb::EMPTY);
    } else {
        let points = PointStyle::new(drawing, drawing.world_bbox.map_or(0.0, Aabb::height));
        spatial::walk_all_leaves(drawing, &mut |leaf| {
            if leaf.style.visible {
                bbox = bbox.union(leaf.world_bbox);
                for kind in leaf.entity.kind.drawn() {
                    let shape = Shape::themed(kind, leaf.xform, &leaf.style, theme);
                    let shape = shape.with_shx(drawing).with_linetype(drawing, &leaf.style);
                    let layer = layers.entry(shape.layer.clone()).or_default();
                    layer.push(shape.with_points(points));
                }
            }
        });
        // XLINEs and RAYs are drawn as far as the rest of the drawing reaches.
        lines = infinite_lines(drawing, &drawing.entities, &drawing.infinite_entities, bbox);
        for (kind, style) in lines.iter().filter(|(_, style)| style.visible) {
            let shape = Shape::themed(kind, Affine2d::IDENTITY, style, theme);
            layers.entry(shape.layer.clone()).or_default().push(shape);
        }
    }
    let scale = match bbox.max_side() {
        0.0 => 1.0,
        side => LONG_SIDE / side,
    };
    let width = bbox.width() * scale + 2.0 * MARGIN;
    let height = bbox.height() * scale + 2.0 * MARGIN;
    let to_svg = fit(Some(bbox), width, height, MARGIN);

    let mut w = BufWriter::new(w);
    writeln!(
        w,
        r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {0} {1}" width="{0}" height="{1}">"#,
        milli(width),
        milli(height)
    )?;
    writeln!(
        w,
        "<style>path{{vector-effect:non-scaling-stroke}}text{{white-space:pre;font-family:{}}}</style>",
        fonts::PREFERRED_FAMILIES
            .map(|f| format!("'{f}',"))
            .concat()
            + "sans-serif"
    )?;
    writeln!(
        w,
        r#"<rect width="100%" height="100%" fill="{}"/>"#,
        hex(theme.background())
    )?;
    if layout.is_some() {
        use base64::Engine;
        let opts = PngOptions {
            theme,
            ..Default::default()
        };
        let mut n = 0;
        render_passes(drawing, layout, bbox, &opts, |vp, shapes| {
            if let Some(v) = vp {
                let points = v
                    .boundary()
                    .iter()
                    .map(|&p| {
                        let p = to_svg.apply(p);
                        format!("{},{}", milli(p.x), milli(p.y))
                    })
                    .collect::<Vec<_>>()
                    .join(" ");
                writeln!(
                    w,
                    r#"<clipPath id="vp{n}"><polygon points="{points}"/></clipPath><g clip-path="url(#vp{n})">"#
                )?;
                n += 1;
            }
            writeln!(w, r#"<g fill="none" stroke-linejoin="round">"#)?;
            for s in shapes {
                if let Some(p) = s.mask(to_svg) {
                    write!(w, r#"<path fill="{}" d=""#, hex(theme.background()))?;
                    write_path_data(&mut w, &[(p, true)])?;
                    writeln!(w, r#""/>"#)?;
                } else if let EntityKind::RasterImage {
                    image_id,
                    origin,
                    u_vec,
                    v_vec,
                    size_px,
                    ..
                } = s.kind
                {
                    if let Some(img) = drawing.images.get(*image_id as usize) {
                        let m = image_to_world(*origin, *u_vec, *v_vec, size_px.1 as f64)
                            .then(s.xform)
                            .then(to_svg);
                        writeln!(
                            w,
                            r#"<image width="{}" height="{}" transform="matrix({} {} {} {} {} {})" href="data:{};base64,{}"/>"#,
                            size_px.0,
                            size_px.1,
                            m.a,
                            m.c,
                            m.b,
                            m.d,
                            m.tx,
                            m.ty,
                            img.mime,
                            base64::engine::general_purpose::STANDARD.encode(&img.bytes)
                        )?;
                    }
                } else {
                    svg_shapes(&mut w, std::slice::from_mut(s), to_svg)?;
                }
            }
            writeln!(w, "</g>")?;
            if vp.is_some() {
                writeln!(w, "</g>")?;
            }
            Ok(())
        })?;
    }
    // Layers with hatches go below the others so that fills do not cover their linework.
    let mut layers: Vec<_> = layers.into_iter().collect();
    layers.sort_by_key(|(_, shapes)| !shapes.iter().any(Shape::is_hatch));
    for (layer, shapes) in &mut layers {
        write!(w, r#"<g id="layer-"#)?;
        write_escaped(&mut w, layer)?;
        writeln!(w, r#"" fill="none" stroke-linejoin="round">"#)?;
        svg_shapes(&mut w, shapes, to_svg)?;
        writeln!(w, "</g>")?;
    }
    writeln!(w, "</svg>")?;
    w.flush()?;
    Ok(())
}

fn svg_shapes(mut w: impl Write, shapes: &mut [Shape], to_svg: Affine2d) -> Result<()> {
    const FLATNESS: f64 = 0.02;
    for shape in shapes.iter().filter(|s| s.is_hatch() && !s.has_pattern()) {
        write!(
            w,
            r#"<path fill="{}"{} fill-rule="evenodd" d=""#,
            hex(shape.fill),
            opacity_attr("fill-opacity", shape.fill)
        )?;
        write_path_data(&mut w, &shape.contours(to_svg, FLATNESS))?;
        writeln!(w, r#""/>"#)?;
    }
    for shape in shapes.iter().filter(|s| s.kind.is_wide_polyline()) {
        let Some(Detail::Ribbon(outlines)) = shape.detail(to_svg, None, FLATNESS, 1.0) else {
            continue;
        };
        write!(
            w,
            r#"<path fill="{}"{} fill-rule="nonzero" d=""#,
            hex(shape.pen.rgba),
            opacity_attr("fill-opacity", shape.pen.rgba)
        )?;
        let outlines: Vec<_> = outlines.into_iter().map(|pts| (pts, true)).collect();
        write_path_data(&mut w, &outlines)?;
        writeln!(w, r#""/>"#)?;
    }
    shapes.sort_by_key(|s| s.pen.batch_key());
    for batch in shapes.chunk_by(|a, b| a.pen.batch_key() == b.pen.batch_key()) {
        if batch.iter().all(Shape::is_text) {
            continue;
        }
        let pen = batch[0].pen;
        write!(
            w,
            r#"<path stroke="{}"{} stroke-width="{}""#,
            hex(pen.rgba),
            opacity_attr("stroke-opacity", pen.rgba),
            milli(f64::from(pen.width_px))
        )?;
        let dash = pen.dash_px();
        if dash.is_empty() {
            write!(w, r#" stroke-linecap="round""#)?;
        } else {
            let dash: Vec<String> = dash.iter().map(f32::to_string).collect();
            write!(w, r#" stroke-dasharray="{}""#, dash.join(" "))?;
        }
        write!(w, r#" d=""#)?;
        for shape in batch.iter().filter(|s| !s.kind.is_wide_polyline()) {
            let lines = match shape.detail(to_svg, None, FLATNESS, 1.0) {
                Some(Detail::Strokes(lines)) => Some(lines),
                _ => None,
            };
            if shape.is_hatch() || lines.is_none() {
                write_path_data(&mut w, &shape.contours(to_svg, FLATNESS))?;
            }
            for (a, b) in lines.into_iter().flatten() {
                let (x0, y0, x1, y1) = (milli(a.x), milli(a.y), milli(b.x), milli(b.y));
                write!(w, "M{x0} {y0}L{x1} {y1}")?;
            }
        }
        writeln!(w, r#""/>"#)?;
    }
    for shape in shapes.iter() {
        write_svg_text(&mut w, shape, to_svg)?;
    }
    Ok(())
}

#[derive(Debug, Clone)]
pub struct ViewportQuery {
    pub view: Aabb,
    pub px_w: u32,
    pub px_h: u32,
    /// When `Some`, only entities whose effective layer is in this set are included.
    pub visible_layers: Option<HashSet<String>>,
    /// Overscan multiplier around `view` (default `1.3`).
    pub overscan: f64,
    /// Anything but `None` sets [`CADV_FLAG_PLOT_STYLE`]. A Diff is never plotted.
    pub plot_style: PlotStyleSpec,
}

/// `flags` bit 1 of a `CADV` header (bit 0 is `diff_mode`): the colors are plotted ones, to be
/// drawn as they are on white paper.
pub const CADV_FLAG_PLOT_STYLE: u16 = 0x0002;
/// Bit 7 of the `diffState` byte of a style, whose low 4 bits are the Diff status: its fills are
/// wipeout masks, drawn in the color of the ground.
pub const STYLE_MASK: u8 = 0x80;
/// Bit 6 of the `diffState` byte of a style: keep the style's TrueColor literal in Light mode
/// instead of darkening pastel solid fills to paper ink.
pub const STYLE_LITERAL_COLOR: u8 = 0x40;

/// TrueColor solid hatches (and `SOLID` faces, which load as solid hatches) represent intentional
/// pastel/tinted fills rather than screen-white ACI 7 ink, so white-paper ink darkening skips them.
pub(crate) const fn is_truecolor_solid_hatch(kind: &EntityKind, style: &EffectiveStyle) -> bool {
    matches!(kind, EntityKind::Hatch { solid: true, .. }) && style.aci.is_none()
}

/// Pack visible geometry for a drawing into a `CADV` v1 little-endian binary payload.
/// `layer_id` indexes the sorted `drawing.layers`; `u16::MAX` marks a layer missing there.
pub fn pack_drawing_viewport_cadv(drawing: &Drawing, query: &ViewportQuery) -> Vec<u8> {
    let mut packer = CadvPacker::new(query, drawing.layers.keys());
    packer.wipeout_frame = drawing.wipeout_frame != 0;
    packer.ordered = drawing.has_draworder;
    let (view, min_extent) = (packer.view, packer.min_extent());
    // XLINEs and RAYs reach the edges of what is sent, the overscan included.
    let lines = infinite_lines(drawing, &drawing.entities, &drawing.infinite_entities, view);
    for (kind, style) in lines.iter().filter(|(_, style)| query.shows(style)) {
        packer.add(&query.plotted(drawing, kind, Affine2d::IDENTITY, style), 0);
    }
    spatial::walk_viewport(drawing, view, min_extent, &mut |leaf| {
        if query.shows(&leaf.style) {
            for kind in leaf.entity.kind.drawn() {
                let shape = query.plotted(drawing, kind, leaf.xform, &leaf.style);
                packer.add(&shape, literal_flag(kind, &leaf.style));
            }
        }
    });
    packer.finish(query.plot_flag())
}

/// [`STYLE_LITERAL_COLOR`] for a leaf that keeps its color on paper.
fn literal_flag(kind: &EntityKind, style: &EffectiveStyle) -> u8 {
    if is_truecolor_solid_hatch(kind, style) {
        STYLE_LITERAL_COLOR
    } else {
        0
    }
}

/// Pack a Paper Space `layout` into a `CADV` v1 payload as [`pack_drawing_viewport_cadv`] packs
/// Model Space: what each active viewport shows of Model Space, cut at its frame, then the frame,
/// and the layout's own entities on top.
pub fn pack_layout_viewport_cadv(
    drawing: &Drawing,
    layout: &LayoutSpace,
    query: &ViewportQuery,
) -> Vec<u8> {
    let mut packer = CadvPacker::new(query, drawing.layers.keys());
    packer.wipeout_frame = drawing.wipeout_frame != 0;
    packer.ordered = drawing.has_draworder || layout.has_draworder;
    let (view, min_extent) = (packer.view, packer.min_extent());
    for vp in &layout.viewports {
        let to_paper = vp.model_to_paper;
        let seen = spatial::intersect_aabb(vp.clip_rect, view).filter(|_| vp.active);
        if let Some(model_view) = seen.and_then(|seen| spatial::view_in(to_paper, seen)) {
            let poly = vp.clip_polygon.as_ref().map(|poly| {
                poly.iter()
                    .map(|p| Point::new(p.x - packer.origin.x, p.y - packer.origin.y))
                    .collect::<Vec<_>>()
            });
            let clip = poly
                .as_deref()
                .map_or(ClipRef::Rect(vp.clip_rect), ClipRef::Polygon);
            let model_extent = min_extent / to_paper.max_abs_row_sum();
            let is_seen =
                |style: &EffectiveStyle| query.shows(style) && !vp.is_layer_frozen(&style.layer);
            // XLINEs and RAYs reach the frame of the viewport.
            let (model, lines) = (&drawing.entities, &drawing.infinite_entities);
            for (kind, style) in &infinite_lines(drawing, model, lines, model_view) {
                if is_seen(style) {
                    let shape = query.plotted(drawing, kind, to_paper, style);
                    packer.add_clipped(&shape, 0, Some(clip));
                }
            }
            spatial::walk_viewport(drawing, model_view, model_extent, &mut |leaf| {
                for kind in leaf
                    .entity
                    .kind
                    .drawn()
                    .iter()
                    .filter(|_| is_seen(&leaf.style))
                {
                    let on_paper = leaf.xform.then(to_paper);
                    let shape = query.plotted(drawing, kind, on_paper, &leaf.style);
                    packer.add_clipped(&shape, literal_flag(kind, &leaf.style), Some(clip));
                }
            });
            packer.next_layer();
        }
        // The frame is on the viewport's own layer, which hides it and not what it shows.
        let style = spatial::resolve_effective_style(drawing, &vp.style, None);
        if vp.clip_polygon.is_none() && vp.visible && query.shows(&style) {
            let frame = frame_kind(vp);
            let frame = query.plotted(drawing, &frame, Affine2d::IDENTITY, &style);
            packer.add(&frame, 0);
            packer.next_layer();
        }
    }
    packer.begin_paper_space();
    let lines = infinite_lines(drawing, &layout.entities, &layout.infinite_entities, view);
    for (kind, style) in lines.iter().filter(|(_, style)| query.shows(style)) {
        packer.add(&query.plotted(drawing, kind, Affine2d::IDENTITY, style), 0);
    }
    spatial::walk_layout_viewport(drawing, layout, view, min_extent, &mut |leaf| {
        if query.shows(&leaf.style) {
            for kind in leaf.entity.kind.drawn() {
                let shape = query.plotted(drawing, kind, leaf.xform, &leaf.style);
                packer.add(&shape, literal_flag(kind, &leaf.style));
            }
        }
    });
    packer.finish(query.plot_flag())
}

/// Pack visible geometry for a [`DiffReport`] into a `CADV` v1 little-endian binary payload (`diff_mode = true`).
/// `layer_id` indexes the sorted `report.by_layer`; `u16::MAX` marks a layer missing there.
pub fn pack_diff_viewport_cadv(report: &DiffReport, query: &ViewportQuery) -> Vec<u8> {
    let mut packer = CadvPacker::new(query, report.by_layer.keys());
    let (view, min_extent) = (packer.view, packer.min_extent());
    for pass in DIFF_PASSES {
        let state = match pass.0 {
            DiffStatus::Unchanged => 0,
            DiffStatus::Added => 1,
            DiffStatus::Removed => 2,
            DiffStatus::Modified => 3,
            DiffStatus::LayerChanged => 4,
        };
        let is_shown = |leaf: &DiffLeaf| {
            query.shows(&leaf.style)
                && leaf.world_bbox.intersects(view)
                && !spatial::is_too_small(leaf.world_bbox, min_extent)
        };
        for shape in diff_shapes(report, pass, is_shown) {
            packer.add(&shape, state);
        }
    }
    packer.finish(1)
}

impl ViewportQuery {
    fn shows(&self, style: &EffectiveStyle) -> bool {
        match &self.visible_layers {
            Some(layers) => layers.contains(style.layer.as_str()),
            None => style.visible,
        }
    }

    /// A leaf of `drawing` as its `CADV` sends it: in the color it is plotted with.
    fn plotted<'a>(
        &self,
        drawing: &'a Drawing,
        kind: &'a EntityKind,
        xform: Affine2d,
        style: &EffectiveStyle,
    ) -> Shape<'a> {
        let (style, _) = apply_plot_style(style, &self.plot_style, Rgba::WHITE);
        let shape = Shape::plain(kind, xform, &style).with_shx(drawing);
        let points = PointStyle::new(drawing, self.view.height());
        shape.with_linetype(drawing, &style).with_points(points)
    }

    fn plot_flag(&self) -> u16 {
        match self.plot_style {
            PlotStyleSpec::None => 0,
            _ => CADV_FLAG_PLOT_STYLE,
        }
    }
}

// ── Shapes shared by every output ───────────────────────────────────────────

const fn with_alpha(c: Rgba, a: u8) -> Rgba {
    Rgba { a, ..c }
}

#[derive(Clone, Copy)]
struct Pen {
    rgba: Rgba,
    width_px: f32,
    linetype: ResolvedLineType,
}

impl Pen {
    /// Strokes with equal keys share one path.
    fn batch_key(self) -> (u32, u32, u8) {
        (
            self.rgba.to_u32(),
            self.width_px.to_bits(),
            self.linetype as u8,
        )
    }

    /// Dash and gap lengths; empty for solid lines.
    fn dash_px(self) -> Vec<f32> {
        let dash: &[f32] = match self.linetype {
            ResolvedLineType::Solid => &[],
            ResolvedLineType::Dashed => &[6.0, 3.0],
            ResolvedLineType::DashDot => &[8.0, 2.5, 1.0, 2.5],
            ResolvedLineType::Center => &[14.0, 2.5, 3.0, 2.5],
            ResolvedLineType::Hidden => &[3.0, 1.5],
            ResolvedLineType::Dot => &[0.5, 2.0],
        };
        dash.iter().map(|len| len * self.width_px).collect()
    }
}

/// One world-space leaf ready to draw.
struct Shape<'a> {
    kind: &'a EntityKind,
    xform: Affine2d,
    layer: SmolStr,
    pen: Pen,
    fill: Rgba,
    /// The strokes of a text whose SHX fonts are registered, in world coordinates. Such a text
    /// is linework: no output draws it with a TrueType font.
    strokes: Option<Vec<(Point, Point)>>,
    /// The dash pattern of its custom linetype and the scale of it. They are drawn as strokes of
    /// a solid pen.
    linetype: Option<(&'a LinetypeDef, f64)>,
    /// How a point is drawn; a dot unless [`Shape::with_points`] says otherwise.
    points: PointStyle,
}

/// The XLINEs and RAYs of a space of `drawing`, its `lines` and those of the blocks its
/// `entities` insert, as the lines they are inside the world rectangle `view`, each with its
/// effective style.
pub(crate) fn infinite_lines(
    drawing: &Drawing,
    entities: &[CadEntity],
    lines: &[InfiniteLine],
    view: Aabb,
) -> Vec<(EntityKind, EffectiveStyle)> {
    let mut out = Vec::new();
    spatial::walk_infinite_lines(drawing, entities, lines, &mut |line| {
        let seen = geom::clip_infinite(line.origin, line.dir, line.infinite_both, view);
        out.extend(seen.map(|(a, b)| (EntityKind::Line { a, b }, line.style)));
    });
    out
}

/// How the points of a drawing are drawn in one view.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct PointStyle {
    /// `$PDMODE`.
    mode: i16,
    /// A positive `$PDSIZE`, in the units of whatever the point is in; 0 without one.
    size: f64,
    /// The size a `$PDSIZE` of 0 or less stands for, a share of the height of the view.
    view_size: f64,
}

impl PointStyle {
    /// As `drawing` sets it, in a view `view_height` high.
    pub(crate) fn new(drawing: &Drawing, view_height: f64) -> Self {
        let size = drawing.point_display_size;
        Self {
            mode: drawing.point_display_mode,
            size: size.max(0.0),
            view_size: view_height * if size < 0.0 { -size / 100.0 } else { 0.05 },
        }
    }

    /// The strokes of the figure of a point at `pos`, turned by `rotation` and placed by
    /// `xform`, in the space `to_out` maps world points to: a dot, a cross, an X, or a tick,
    /// inside a circle, a square, or both. A dot is one pixel long.
    fn figure(
        self,
        (pos, rotation): (Point, f64),
        xform: Affine2d,
        to_out: Affine2d,
        flatness: f64,
        px: f64,
    ) -> Vec<(Point, Point)> {
        let at = xform.apply(pos);
        let size = if self.size > 0.0 {
            self.size * xform.det().abs().sqrt()
        } else {
            self.view_size
        };
        let turn = rotation + xform.c.atan2(xform.a);
        let place = Affine2d::from_insert(at, Point::ZERO, size, size, turn).then(to_out);
        // In units of the size, as AutoCAD draws them: the cross and the X reach twice as far
        // as the circle and the square.
        let figure: &[[(f64, f64); 2]] = match self.mode & 7 {
            2 => &[[(-1.0, 0.0), (1.0, 0.0)], [(0.0, -1.0), (0.0, 1.0)]],
            3 => &[[(-1.0, -1.0), (1.0, 1.0)], [(-1.0, 1.0), (1.0, -1.0)]],
            4 => &[[(0.0, 0.0), (0.0, 0.5)]],
            _ => &[],
        };
        let corners = [
            (-0.5, -0.5),
            (0.5, -0.5),
            (0.5, 0.5),
            (-0.5, 0.5),
            (-0.5, -0.5),
        ];
        let square = corners.windows(2).map(|side| [side[0], side[1]]);
        let square = square.filter(|_| self.mode & 64 != 0);
        let mapped = figure.iter().copied().chain(square);
        let on_place = |(x, y): (f64, f64)| place.apply(Point::new(x, y));
        let mut lines: Vec<(Point, Point)> =
            mapped.map(|[a, b]| (on_place(a), on_place(b))).collect();
        if self.mode & 7 == 0 {
            let dot = to_out.apply(at);
            lines.push((
                Point::new(dot.x - px / 2.0, dot.y),
                Point::new(dot.x + px / 2.0, dot.y),
            ));
        }
        if self.mode & 32 != 0 {
            let full = std::f64::consts::TAU;
            let circle = geom::flatten_arc(Point::ZERO, 0.5, 0.0, full, place, flatness);
            lines.extend(circle.windows(2).map(|side| (side[0], side[1])));
        }
        lines
    }
}

impl<'a> Shape<'a> {
    /// Pattern hatches get a tint of `fill`; every hatch has a solid outline.
    fn new(
        kind: &'a EntityKind,
        xform: Affine2d,
        style: &EffectiveStyle,
        ink: Rgba,
        fill: Rgba,
        width_factor: f32,
    ) -> Self {
        let (linetype, opacity) = match kind {
            EntityKind::Hatch { solid, .. } => {
                (ResolvedLineType::Solid, if *solid { 1.0 } else { TINT })
            }
            _ => (style.linetype, 1.0),
        };
        Self {
            kind,
            xform,
            layer: style.layer.clone(),
            pen: Pen {
                rgba: ink,
                width_px: (style.lineweight_mm * 3.0).clamp(1.0, 4.0) * width_factor,
                linetype,
            },
            fill: with_alpha(fill, (f32::from(fill.a) * opacity).round() as u8),
            strokes: None,
            linetype: None,
            points: PointStyle::default(),
        }
    }

    fn with_points(mut self, points: PointStyle) -> Self {
        self.points = points;
        self
    }

    /// In the dash pattern `style` has in `drawing`, which replaces the built-in dashes. The
    /// outline of a hatch and the frame of a wipeout stay as they are.
    fn with_linetype(mut self, drawing: &'a Drawing, style: &EffectiveStyle) -> Self {
        let def = style
            .linetype_id
            .and_then(|id| drawing.linetypes.get(id as usize));
        let is_outline = matches!(
            self.kind,
            EntityKind::Hatch { .. } | EntityKind::Wipeout { .. }
        );
        if let Some(def) = def.filter(|_| !is_outline && self.strokes.is_none()) {
            self.linetype = Some((def, style.linetype_scale));
            self.pen.linetype = ResolvedLineType::Solid;
        }
        self
    }

    fn detail(
        &self,
        to_out: Affine2d,
        clip_world: Option<Aabb>,
        flatness: f64,
        px: f64,
    ) -> Option<Detail> {
        let (kind, style) = (self.kind, (self.linetype, self.points));
        leaf_detail(kind, self.xform, style, to_out, clip_world, flatness, px)
    }

    /// A hatch whose pattern lines are drawn in place of its tint.
    fn has_pattern(&self) -> bool {
        matches!(self.kind, EntityKind::Hatch { pattern_lines, .. } if !pattern_lines.is_empty())
    }

    fn is_linework(&self) -> bool {
        is_linework(self.kind, self.strokes.is_some())
    }

    fn shares_batch(&self, next: &Self) -> bool {
        self.is_linework() && next.is_linework() && self.pen.batch_key() == next.pen.batch_key()
    }

    /// With the text of `drawing` in the SHX fonts of its style, when they are registered.
    fn with_shx(mut self, drawing: &Drawing) -> Self {
        self.strokes = shx_strokes(drawing, self.kind, self.xform);
        if self.strokes.is_some() {
            self.pen.linetype = ResolvedLineType::Solid;
        }
        self
    }

    /// In the color of its style, as the `CADV` of a drawing sends it.
    fn plain(kind: &'a EntityKind, xform: Affine2d, style: &EffectiveStyle) -> Self {
        Self::new(kind, xform, style, style.rgba, style.rgba, 1.0)
    }

    fn themed(
        kind: &'a EntityKind,
        xform: Affine2d,
        style: &EffectiveStyle,
        theme: RenderTheme,
    ) -> Self {
        let (ink, fill) = if theme == RenderTheme::Light && is_truecolor_solid_hatch(kind, style) {
            (style.rgba, style.rgba)
        } else {
            (theme.ink(style.rgba), theme.fill(style.rgba))
        };
        let mut shape = Self::new(kind, xform, style, ink, fill, 1.0);
        if theme == RenderTheme::Plotter {
            shape.fill = fill;
        }
        shape
    }

    fn is_hatch(&self) -> bool {
        matches!(self.kind, EntityKind::Hatch { .. })
    }

    /// A text drawn with a TrueType font.
    fn is_text(&self) -> bool {
        matches!(self.kind, EntityKind::Text { .. }) && self.strokes.is_none()
    }

    /// The masked polygon of a wipeout, in the space `to_out` maps world points to.
    fn mask(&self, to_out: Affine2d) -> Option<Vec<Point>> {
        let EntityKind::Wipeout { boundary } = self.kind else {
            return None;
        };
        let xform = self.xform.then(to_out);
        Some(boundary.iter().map(|&p| xform.apply(p)).collect())
    }

    /// Flattened curves, or the filled loops of a hatch, in the space `to_out` maps world points
    /// to, and whether each one closes (without repeating its first point). The strokes of an
    /// SHX text; empty for any other text.
    fn contours(&self, to_out: Affine2d, flatness: f64) -> Vec<(Vec<Point>, bool)> {
        if let Some(strokes) = &self.strokes {
            // Strokes that follow one another are one polyline.
            let mut lines: Vec<(Vec<Point>, bool)> = Vec::new();
            for &(a, b) in strokes {
                let (a, b) = (to_out.apply(a), to_out.apply(b));
                match lines.last_mut() {
                    Some((pts, _)) if pts.last() == Some(&a) => pts.push(b),
                    _ => lines.push((vec![a, b], false)),
                }
            }
            return lines;
        }
        let xform = self.xform.then(to_out);
        if let EntityKind::Hatch { style, loops, .. } = self.kind {
            return geom::select_hatch_loops(*style, loops)
                .into_iter()
                .map(|i| (geom::flatten_hatch_loop(&loops[i], xform, flatness), true))
                .filter(|(pts, _)| pts.len() > 1)
                .collect();
        }
        let curve = flatten_curve(self.kind, xform, flatness, &mut Vec::new());
        let Some((mut pts, closed)) = curve else {
            return Vec::new();
        };
        if closed && pts.len() > 2 && pts[0].dist(pts[pts.len() - 1]) <= flatness * 1e-3 {
            pts.pop();
        }
        if pts.len() > 1 {
            vec![(pts, closed)]
        } else {
            Vec::new()
        }
    }

    /// Lines of a `Text` entity, placed in the space `to_out` maps world points to.
    fn text_block(&self, to_out: Affine2d) -> Option<TextBlock<'a>> {
        let EntityKind::Text {
            pos,
            height,
            rotation,
            align,
            content,
            ..
        } = self.kind
        else {
            return None;
        };
        if self.strokes.is_some() {
            return None;
        }
        let first_baseline = first_baseline(content, align.v_align);
        Some(TextBlock {
            place: Affine2d::from_insert(*pos, Point::ZERO, *height, *height, *rotation)
                .then(self.xform)
                .then(to_out),
            h_align: align.h_align,
            lines: content
                .lines()
                .enumerate()
                .map(|(i, line)| (line, first_baseline - i as f64 * LINE_PITCH))
                .collect(),
        })
    }
}

/// Height of the first baseline of a text in text heights; the others follow `LINE_PITCH` apart.
fn first_baseline(content: &str, v_align: u8) -> f64 {
    let below_first = (content.lines().count().max(1) - 1) as f64 * LINE_PITCH;
    match v_align {
        1 => below_first + DESCENDER,
        2 => (below_first - 1.0) / 2.0,
        3 => -1.0,
        _ => 0.0,
    }
}

/// The strokes of a `Text` placed by `xform`, in the SHX fonts of its text style. `None` for any
/// other entity, and for a text with a line that the registered fonts cannot draw whole, which is
/// left to a TrueType font.
pub(crate) fn shx_strokes(
    drawing: &Drawing,
    kind: &EntityKind,
    xform: Affine2d,
) -> Option<Vec<(Point, Point)>> {
    let EntityKind::Text {
        pos,
        height,
        rotation,
        align,
        content,
        text_style,
        ..
    } = kind
    else {
        return None;
    };
    let style = text_style.as_deref().unwrap_or("Standard");
    let style = drawing.text_styles.get(style)?;
    let (font, big_font) = (style.font_file.as_str(), style.big_font_file.as_str());
    // Text coordinates: x along the baseline, y up, in units of the text height.
    let place = Affine2d::from_insert(*pos, Point::ZERO, *height, *height, *rotation).then(xform);
    let first = first_baseline(content, align.v_align);
    let mut strokes = Vec::new();
    for (i, line) in content.lines().enumerate() {
        if line.trim().is_empty() {
            continue;
        }
        let width_factor = style.width_factor;
        let shaped =
            shx::shape_text_strokes(line, 1.0, width_factor, font, big_font, &drawing.code_page)?;
        let left = match align.h_align {
            1 => -shaped.width / 2.0,
            2 => -shaped.width,
            _ => 0.0,
        };
        let baseline = first - i as f64 * LINE_PITCH;
        let at = |(x, y): (f64, f64)| place.apply(Point::new(left + x, baseline + y));
        strokes.extend(shaped.segments.iter().map(|&(a, b)| (at(a), at(b))));
    }
    Some(strokes)
}

/// True for a leaf that is strokes alone, `is_shx_text` or a curve without a width: no fill,
/// mask, image, or TrueType text. Under `DRAWORDER`, neighbors of one pen are drawn together
/// only when both are.
pub(crate) fn is_linework(kind: &EntityKind, is_shx_text: bool) -> bool {
    let is_curve = matches!(
        kind,
        EntityKind::Line { .. }
            | EntityKind::Polyline { .. }
            | EntityKind::Circle { .. }
            | EntityKind::Arc { .. }
            | EntityKind::Ellipse { .. }
            | EntityKind::Spline { .. }
            | EntityKind::Point { .. }
    );
    is_shx_text || (is_curve && !kind.is_wide_polyline())
}

/// Points of a curve entity mapped by `xform`, within `flatness` of it, and whether they close:
/// a closed polyline and a circle end on their first point again. `None` for any other entity.
/// `breaks` takes the index of the point each polyline segment starts at.
pub(crate) fn flatten_curve(
    kind: &EntityKind,
    xform: Affine2d,
    flatness: f64,
    breaks: &mut Vec<usize>,
) -> Option<(Vec<Point>, bool)> {
    Some(match kind {
        EntityKind::Line { a, b } => (vec![xform.apply(*a), xform.apply(*b)], false),
        EntityKind::Polyline { verts, closed, .. } => {
            let mut pts: Vec<Point> = Vec::with_capacity(verts.len() + 1);
            pts.extend(verts.first().map(|v| xform.apply(v.0)));
            let next = verts
                .iter()
                .skip(1)
                .chain(verts.first().filter(|_| *closed));
            for (&(a, bulge), &(b, _)) in verts.iter().zip(next) {
                breaks.push(pts.len() - 1);
                if bulge == 0.0 {
                    pts.push(xform.apply(b));
                } else {
                    let arc = geom::flatten_bulge_arc(a, b, bulge, xform, flatness);
                    pts.extend_from_slice(&arc[1..]);
                }
            }
            (pts, *closed)
        }
        EntityKind::Circle { center, radius } => {
            let full = std::f64::consts::TAU;
            let pts = geom::flatten_arc(*center, *radius, 0.0, full, xform, flatness);
            (pts, true)
        }
        EntityKind::Arc {
            center,
            radius,
            start_rad,
            end_rad,
        } => (
            geom::flatten_arc(*center, *radius, *start_rad, *end_rad, xform, flatness),
            false,
        ),
        EntityKind::Ellipse {
            center,
            major_axis,
            ratio,
            start_param,
            end_param,
        } => {
            let range = (*start_param, *end_param);
            let pts = geom::flatten_ellipse(*center, *major_axis, *ratio, range, xform, flatness);
            (pts, false)
        }
        EntityKind::Spline {
            sampled, closed, ..
        } => (sampled.iter().map(|&p| xform.apply(p)).collect(), *closed),
        // A point is drawn as its figure, and the others as their parts: see `leaf_detail`
        // and `EntityKind::drawn`.
        EntityKind::Hatch { .. }
        | EntityKind::Text { .. }
        | EntityKind::Wipeout { .. }
        | EntityKind::RasterImage { .. }
        | EntityKind::Insert { .. }
        | EntityKind::MultiLeader { .. }
        | EntityKind::MLine { .. }
        | EntityKind::SolidWire { .. }
        | EntityKind::Tolerance { .. }
        | EntityKind::Point { .. } => return None,
    })
}

/// What a leaf draws in place of its outline or its tint, in output coordinates.
pub(crate) enum Detail {
    /// The outline of a wide polyline, to fill by the nonzero rule. Its centerline is not drawn.
    Ribbon(Vec<Vec<Point>>),
    /// Strokes of a solid pen: the lines of a hatch pattern, drawn in place of its tint, the
    /// dashes of a custom linetype, drawn in place of the outline, or the figure of a point. A
    /// dot is one pixel long.
    Strokes(Vec<(Point, Point)>),
}

/// The [`Detail`] of the leaf `kind` placed by `xform` and drawn in the dash pattern and scale
/// `linetype`, a point as `points` has it, in the space `to_out` maps world points to. `None`
/// for a leaf that is drawn as its plain outline: any without a width, a pattern, or a dash
/// pattern, and one whose dash pattern repeats within a pixel, which shows as a continuous line.
///
/// Pattern lines and dashes are generated inside `clip_world` only, where there is one, at the
/// phase they have in the whole. `flatness` and `px`, the size of a pixel, are in output units.
pub(crate) fn leaf_detail(
    kind: &EntityKind,
    xform: Affine2d,
    (linetype, points): (Option<(&LinetypeDef, f64)>, PointStyle),
    to_out: Affine2d,
    clip_world: Option<Aabb>,
    flatness: f64,
    px: f64,
) -> Option<Detail> {
    let place = xform.then(to_out);
    if let EntityKind::Point { pos, rotation } = kind {
        let figure = points.figure((*pos, *rotation), xform, to_out, flatness, px);
        return Some(Detail::Strokes(figure));
    }
    if let Some((verts, closed)) = geom::wide_vertices(kind) {
        let mut outlines = Vec::new();
        let chord_err = flatness / place.max_abs_row_sum();
        polyline_ribbon_polygons(&verts, closed, chord_err, &mut outlines);
        return Some(Detail::Ribbon(transform_ribbon_polygons(&outlines, place)));
    }
    if let EntityKind::Hatch {
        style,
        loops,
        pattern_lines,
        ocs,
        ..
    } = kind
    {
        if pattern_lines.is_empty() {
            return None;
        }
        // The pattern is cut where its lines are defined: in the coordinates of the hatch.
        let place = ocs.then(place);
        let everywhere = Aabb::new(-f64::INFINITY, -f64::INFINITY, f64::INFINITY, f64::INFINITY);
        let clip = clip_world.map_or(Some(everywhere), |world| {
            spatial::view_in(ocs.then(xform), world)
        });
        let mut lines = Vec::new();
        if let (Some(to_ocs), Some(clip)) = (ocs.inverse(), clip) {
            let tol = flatness / place.max_abs_row_sum();
            let outlines: Vec<Vec<Point>> = geom::select_hatch_loops(*style, loops)
                .into_iter()
                .map(|i| geom::flatten_hatch_loop(&loops[i], to_ocs, tol))
                .collect();
            clip_hatch_pattern(&outlines, pattern_lines, clip, &mut lines);
        }
        let strokes = lines.into_iter().map(|(a, b)| {
            let (a, b) = (place.apply(a), place.apply(b));
            if a == b {
                (
                    Point::new(a.x - px / 2.0, a.y),
                    Point::new(a.x + px / 2.0, a.y),
                )
            } else {
                (a, b)
            }
        });
        return Some(Detail::Strokes(strokes.collect()));
    }
    let (def, scale) = linetype?;
    let mut breaks = Vec::new();
    let (pts, closed) = flatten_curve(kind, place, flatness, &mut breaks)?;
    let scale = scale * place.det().abs().sqrt();
    if def.dashes.iter().map(|d| d.abs()).sum::<f64>() * scale < px {
        return None;
    }
    // Only a polyline can have its pattern restart at its vertices.
    let plinegen = !matches!(
        kind,
        EntityKind::Polyline {
            plinegen: false,
            ..
        }
    );
    let clip = clip_world.map(|world| to_out.apply_aabb(world));
    let mut strokes = Vec::new();
    stroke_dashed_polyline(
        &pts,
        &breaks,
        closed,
        plinegen,
        def,
        scale,
        px,
        clip,
        &mut strokes,
    );
    Some(Detail::Strokes(strokes))
}

/// Maps the pixels of an image, counted from its top-left corner with rows running down, to where
/// a `RasterImage` of `height_px` rows shows them.
pub(crate) fn image_to_world(
    origin: Point,
    u_vec: Point,
    v_vec: Point,
    height_px: f64,
) -> Affine2d {
    Affine2d {
        a: u_vec.x,
        b: -v_vec.x,
        c: u_vec.y,
        d: -v_vec.y,
        tx: origin.x + v_vec.x * height_px,
        ty: origin.y + v_vec.y * height_px,
    }
}

/// The pixels of a PNG or JPEG file. `None` for a file that cannot be decoded.
fn decode_image(image: &EmbeddedImage) -> Option<Pixmap> {
    let rgba = image::load_from_memory(&image.bytes).ok()?.into_rgba8();
    let size = IntSize::from_wh(rgba.width(), rgba.height())?;
    let mut data = rgba.into_raw();
    // tiny-skia keeps every color multiplied by its alpha.
    for px in data.as_chunks_mut::<4>().0 {
        let [r, g, b, a] = *px;
        let color = ColorU8::from_rgba(r, g, b, a).premultiply();
        *px = [color.red(), color.green(), color.blue(), color.alpha()];
    }
    Pixmap::from_vec(data, size)
}

struct TextBlock<'a> {
    /// Maps text coordinates (x along the baseline, y up, in text heights) to the output.
    place: Affine2d,
    h_align: u8,
    /// Each line with the height of its baseline.
    lines: Vec<(&'a str, f64)>,
}

/// Leaves of one [`DIFF_PASSES`] entry in report order.
fn diff_shapes(
    report: &DiffReport,
    (status, use_old, rgba, width_factor): (DiffStatus, bool, Rgba, f32),
    is_shown: impl Fn(&DiffLeaf) -> bool,
) -> Vec<Shape<'_>> {
    let fill = with_alpha(rgba, (f32::from(rgba.a) * TINT) as u8);
    let items = report.items.iter().filter(|item| item.status == status);
    items
        .filter_map(|item| if use_old { &item.old } else { &item.new }.as_ref())
        .filter(|leaf| is_shown(leaf))
        .flat_map(|leaf| {
            let shape = |kind| Shape::new(kind, leaf.xform, &leaf.style, rgba, fill, width_factor);
            (leaf.kind.drawn().iter()).map(move |kind| Shape {
                fill,
                ..shape(kind)
            })
        })
        .collect()
}

/// Uniform scale centering `content` in a `width` x `height` image, flipping +Y up to +Y down.
fn fit(content: Option<Aabb>, width: f64, height: f64, margin: f64) -> Affine2d {
    let content = content
        .filter(|b| !b.is_empty())
        .unwrap_or(Aabb::new(0.0, 0.0, 1.0, 1.0));
    let scale =
        ((width - 2.0 * margin) / content.width()).min((height - 2.0 * margin) / content.height());
    // A single point has no size to fit.
    let scale = if scale.is_finite() { scale } else { 1.0 };
    Affine2d {
        a: scale,
        b: 0.0,
        c: 0.0,
        d: -scale,
        tx: width / 2.0 - (content.min_x + content.max_x) / 2.0 * scale,
        ty: height / 2.0 + (content.min_y + content.max_y) / 2.0 * scale,
    }
}

// ── PNG ─────────────────────────────────────────────────────────────────────

struct Canvas {
    pixmap: Pixmap,
    to_px: Affine2d,
    /// What a wipeout masks with.
    background: Rgba,
    /// The decoded image of each `image_id` drawn so far; `None` for one that cannot be decoded.
    images: HashMap<u32, Option<Pixmap>>,
}

impl Canvas {
    fn new(opts: &PngOptions, world_bbox: Option<Aabb>) -> Result<Self> {
        let (width, height) = (opts.width, opts.height);
        ensure!(
            width > 0 && height > 0,
            "image size {width}x{height} must be positive"
        );
        let too_large = || anyhow!("image {width}x{height} too large to allocate");
        let byte_len = (width as usize)
            .checked_mul(height as usize)
            .and_then(|px| px.checked_mul(4))
            .ok_or_else(too_large)?;
        let mut buf = Vec::new();
        buf.try_reserve_exact(byte_len).map_err(|_| too_large())?;
        buf.resize(byte_len, 0);
        let mut pixmap = IntSize::from_wh(width, height)
            .and_then(|size| Pixmap::from_vec(buf, size))
            .ok_or_else(too_large)?;
        let bg = match opts.plot_style {
            PlotStyleSpec::None => opts.theme.background(),
            _ => Rgba::WHITE,
        };
        pixmap.fill(tiny_skia::Color::from_rgba8(bg.r, bg.g, bg.b, bg.a));
        let (width, height) = (f64::from(width), f64::from(height));
        let margin = 0.04 * width.min(height);
        Ok(Self {
            pixmap,
            to_px: fit(opts.bbox.or(world_bbox), width, height, margin),
            background: bg,
            images: HashMap::new(),
        })
    }

    fn size(&self) -> (f64, f64) {
        (
            f64::from(self.pixmap.width()),
            f64::from(self.pixmap.height()),
        )
    }

    /// World rectangle covered by the whole image, margins included.
    fn world_view(&self) -> Aabb {
        let (m, (width, height)) = (self.to_px, self.size());
        Aabb::new(
            -m.tx / m.a,
            (m.ty - height) / m.a,
            (width - m.tx) / m.a,
            m.ty / m.a,
        )
    }

    /// The shapes in drawing order, as runs that each end with a wipeout: the run is drawn, then
    /// the wipeout masks it, with its frame when `drawing` plots wipeout frames.
    ///
    /// A drawing under `DRAWORDER` keeps the order of its entities within a run too: only
    /// neighbors that are linework of one pen are drawn together.
    fn draw_shapes(&mut self, shapes: &[Shape], drawing: Option<&Drawing>) {
        let ordered = drawing.is_some_and(|drawing| drawing.has_draworder);
        for run in shapes.split_inclusive(|shape| matches!(shape.kind, EntityKind::Wipeout { .. }))
        {
            if ordered {
                for group in run.chunk_by(Shape::shares_batch) {
                    self.draw_run(group, drawing);
                }
            } else {
                self.draw_run(run, drawing);
            }
            let Some((mask, pts)) = run.last().and_then(|s| Some((s, s.mask(self.to_px)?))) else {
                continue;
            };
            let contours = [(pts, true)];
            self.fill_contours(&contours, self.background);
            if drawing.is_some_and(|drawing| drawing.wipeout_frame == 1) {
                let mut frame = PathBuilder::new();
                self.add_visible(&mut frame, &contours);
                self.stroke(frame, mask.pen);
            }
        }
    }

    /// Images, then hatch and ribbon fills in drawing order, then batched linework, then text on
    /// top.
    fn draw_run(&mut self, shapes: &[Shape], drawing: Option<&Drawing>) {
        const FLATNESS_PX: f64 = 0.1;
        for shape in shapes {
            self.draw_image(shape, drawing.map_or(&[], |drawing| &drawing.images));
        }
        let view = self.world_view();
        let mut strokes: BTreeMap<(u32, u32, u8), (Pen, PathBuilder)> = BTreeMap::new();
        for shape in shapes {
            let lines = match shape.detail(self.to_px, Some(view), FLATNESS_PX, 1.0) {
                Some(Detail::Ribbon(outlines)) => {
                    let mut path = PathBuilder::new();
                    for pts in &outlines {
                        add_contour(&mut path, pts, true);
                    }
                    if let Some(path) = path.finish() {
                        self.fill(&path, shape.pen.rgba, FillRule::Winding);
                    }
                    continue;
                }
                Some(Detail::Strokes(lines)) => Some(lines),
                None => None,
            };
            // A hatch keeps its outline; pattern lines are drawn in place of its fill.
            let contours = if shape.is_hatch() || lines.is_none() {
                shape.contours(self.to_px, FLATNESS_PX)
            } else {
                Vec::new()
            };
            if shape.is_hatch() && lines.is_none() {
                self.fill_contours(&contours, shape.fill);
            }
            let (_, path) = strokes
                .entry(shape.pen.batch_key())
                .or_insert_with(|| (shape.pen, PathBuilder::new()));
            self.add_visible(path, &contours);
            for (a, b) in lines.into_iter().flatten() {
                path.move_to(a.x as f32, a.y as f32);
                path.line_to(b.x as f32, b.y as f32);
            }
        }
        for (pen, path) in strokes.into_values() {
            self.stroke(path, pen);
        }
        if !shapes.iter().any(Shape::is_text) {
            return;
        }
        let mut text = TextEngine::shared();
        for shape in shapes {
            let Some(block) = shape.text_block(self.to_px) else {
                continue;
            };
            for (content, baseline) in block.lines {
                let line = text.shape(content);
                let width = line.width / CAP_HEIGHT_EM;
                let left = match block.h_align {
                    1 => -width / 2.0,
                    2 => -width,
                    _ => 0.0,
                };
                let em = 1.0 / CAP_HEIGHT_EM;
                let start = Point::new(left, baseline);
                let place = Affine2d::from_insert(start, Point::ZERO, em, em, 0.0);
                if let Some(path) = text.outline(&line, place.then(block.place)) {
                    self.fill(&path, shape.pen.rgba, FillRule::Winding);
                }
            }
        }
    }

    /// The picture of a `RasterImage`, inside its clip polygon when it has one. An image that
    /// cannot be decoded is left out.
    fn draw_image(&mut self, shape: &Shape, images: &[EmbeddedImage]) {
        let EntityKind::RasterImage {
            origin,
            u_vec,
            v_vec,
            size_px,
            clip,
            image_id,
        } = shape.kind
        else {
            return;
        };
        let decoded = self.images.entry(*image_id).or_insert_with(|| {
            let image = images.get(*image_id as usize);
            image.and_then(decode_image)
        });
        let Some(image) = decoded else { return };
        let to_px = shape.xform.then(self.to_px);
        let (width, height) = (f64::from(size_px.0), f64::from(size_px.1));
        let m = image_to_world(*origin, *u_vec, *v_vec, height).then(to_px);
        let outline: Vec<Point> = match clip {
            Some(clip) => clip.iter().map(|&p| to_px.apply(p)).collect(),
            None => [(0.0, 0.0), (width, 0.0), (width, height), (0.0, height)]
                .map(|(x, y)| m.apply(Point::new(x, y)))
                .into(),
        };
        let mut path = PathBuilder::new();
        add_contour(&mut path, &outline, true);
        let Some(path) = path.finish() else { return };
        // The file may hold other pixels than the entity counts: it is stretched over them.
        let (sx, sy) = (
            width / f64::from(image.width()),
            height / f64::from(image.height()),
        );
        let [a, b, c, d, tx, ty] =
            [m.a * sx, m.b * sy, m.c * sx, m.d * sy, m.tx, m.ty].map(|v| v as f32);
        let transform = Transform::from_row(a, c, b, d, tx, ty);
        let quality = FilterQuality::Bilinear;
        let paint = Paint {
            shader: Pattern::new(image.as_ref(), SpreadMode::Pad, quality, 1.0, transform),
            ..Paint::default()
        };
        let no_transform = Transform::identity();
        self.pixmap
            .fill_path(&path, &paint, FillRule::Winding, no_transform, None);
    }

    fn finish(mut self, overlays: &[OverlayMarker]) -> Result<Vec<u8>> {
        for marker in overlays {
            self.draw_marker(marker);
        }
        Ok(self.pixmap.encode_png()?)
    }

    /// Pin, line, or tinted polygon with its code on a badge above the first visible point.
    fn draw_marker(&mut self, marker: &OverlayMarker) {
        let (width, height) = self.size();
        let k = (width.min(height) / 900.0).max(0.6);
        let (r, g, b) = marker.color;
        let color = Rgba::rgb(r, g, b);
        let pts: Vec<Point> = marker.points.iter().map(|&p| self.to_px.apply(p)).collect();
        if let [p] = pts[..] {
            for (rgba, radius) in [(Rgba::WHITE, 10.0 * k), (color, 7.5 * k)] {
                let dot = PathBuilder::from_circle(p.x as f32, p.y as f32, radius as f32);
                if let Some(dot) = dot {
                    self.fill(&dot, rgba, FillRule::Winding);
                }
            }
        } else {
            let contours = [(pts.clone(), marker.closed)];
            if marker.closed {
                self.fill_contours(&contours, with_alpha(color, 50));
            }
            for (rgba, width_px) in [(Rgba::WHITE, 6.0 * k), (color, 3.0 * k)] {
                let mut path = PathBuilder::new();
                self.add_visible(&mut path, &contours);
                let pen = Pen {
                    rgba,
                    width_px: width_px as f32,
                    linetype: ResolvedLineType::Solid,
                };
                self.stroke(path, pen);
            }
        }

        let is_inside = |p: &&Point| (0.0..=width).contains(&p.x) && (0.0..=height).contains(&p.y);
        let Some(anchor) = pts.iter().find(is_inside) else {
            return;
        };
        let mut text = TextEngine::shared();
        let line = text.shape(&marker.code);
        if line.width == 0.0 {
            return;
        }
        let (size, pad) = (18.0 * k, 5.0 * k);
        let badge_w = line.width * size + 2.0 * pad;
        let badge_h = CAP_HEIGHT_EM * size + 2.0 * pad;
        let left = (anchor.x - badge_w / 2.0).min(width - badge_w).max(0.0);
        let top = (anchor.y - 14.0 * k - badge_h).max(0.0);
        let corners = [
            Point::new(left, top),
            Point::new(left + badge_w, top),
            Point::new(left + badge_w, top + badge_h),
            Point::new(left, top + badge_h),
        ];
        self.fill_contours(&[(corners.to_vec(), true)], color);
        let baseline = Point::new(left + pad, top + badge_h - pad);
        let place = Affine2d::from_insert(baseline, Point::ZERO, size, -size, 0.0);
        if let Some(path) = text.outline(&line, place) {
            self.fill(&path, Rgba::WHITE, FillRule::Winding);
        }
    }

    /// Add the parts of `contours` near the image to a stroke path. tiny-skia drops a dashed path
    /// longer than a million dashes, which lines leaving a zoomed-in crop would reach.
    fn add_visible(&self, path: &mut PathBuilder, contours: &[(Vec<Point>, bool)]) {
        const BLEED_PX: f64 = 32.0;
        let (width, height) = self.size();
        let frame = Aabb::new(0.0, 0.0, width, height).expand(BLEED_PX);
        for (pts, closed) in contours {
            let bbox = Aabb::from_points(pts.iter().copied()).unwrap_or(Aabb::EMPTY);
            if frame.union(bbox) == frame {
                add_contour(path, pts, *closed);
                continue;
            }
            let next = pts.iter().skip(1).chain(pts.first().filter(|_| *closed));
            let mut tail = None;
            for (&a, &b) in pts.iter().zip(next) {
                let Some((a, b)) = clip_segment(a, b, frame) else {
                    continue;
                };
                if tail != Some(a) {
                    path.move_to(a.x as f32, a.y as f32);
                }
                path.line_to(b.x as f32, b.y as f32);
                tail = Some(b);
            }
        }
    }

    fn fill_contours(&mut self, contours: &[(Vec<Point>, bool)], rgba: Rgba) {
        let mut path = PathBuilder::new();
        for (pts, _) in contours {
            add_contour(&mut path, pts, true);
        }
        if let Some(path) = path.finish() {
            self.fill(&path, rgba, FillRule::EvenOdd);
        }
    }

    fn fill(&mut self, path: &Path, rgba: Rgba, rule: FillRule) {
        self.pixmap
            .fill_path(path, &paint(rgba), rule, Transform::identity(), None);
    }

    fn stroke(&mut self, path: PathBuilder, pen: Pen) {
        let Some(path) = path.finish() else { return };
        let dash = pen.dash_px();
        let stroke = Stroke {
            width: pen.width_px,
            line_cap: if dash.is_empty() {
                LineCap::Round
            } else {
                LineCap::Butt
            },
            line_join: LineJoin::Round,
            dash: StrokeDash::new(dash, 0.0),
            ..Stroke::default()
        };
        self.pixmap.stroke_path(
            &path,
            &paint(pen.rgba),
            &stroke,
            Transform::identity(),
            None,
        );
    }
}

fn paint(c: Rgba) -> Paint<'static> {
    let mut paint = Paint::default();
    paint.set_color_rgba8(c.r, c.g, c.b, c.a);
    paint
}

fn add_contour(path: &mut PathBuilder, pts: &[Point], closed: bool) {
    let [first, rest @ ..] = pts else { return };
    path.move_to(first.x as f32, first.y as f32);
    for p in rest {
        path.line_to(p.x as f32, p.y as f32);
    }
    if closed {
        path.close();
    }
}

use crate::geom::clip_segment;

/// Part of the closed polygon `pts` inside `r` (Sutherland-Hodgman). Loops cut one by one fill
/// the same area under the even-odd rule as the uncut loops do inside `r`.
fn clip_polygon(pts: &[Point], r: Aabb) -> Vec<Point> {
    let mut out = pts.to_vec();
    // Each side of `r`: whether it bounds y, where it is, and whether it is the upper bound.
    for (is_y, bound, is_max) in [
        (false, r.min_x, false),
        (false, r.max_x, true),
        (true, r.min_y, false),
        (true, r.max_y, true),
    ] {
        let input = std::mem::take(&mut out);
        let along = |p: Point| if is_y { p.y } else { p.x };
        let is_inside = |p: Point| {
            if is_max {
                along(p) <= bound
            } else {
                along(p) >= bound
            }
        };
        for (&a, &b) in input
            .iter()
            .cycle()
            .skip(input.len().max(1) - 1)
            .zip(&input)
        {
            if is_inside(a) != is_inside(b) {
                let t = (bound - along(a)) / (along(b) - along(a));
                let (x, y) = (a.x + t * (b.x - a.x), a.y + t * (b.y - a.y));
                out.push(if is_y {
                    Point::new(x, bound)
                } else {
                    Point::new(bound, y)
                });
            }
            if is_inside(b) {
                out.push(b);
            }
        }
    }
    out
}

// ── Text ────────────────────────────────────────────────────────────────────

/// Capital letter height of common sans-serif fonts, as a fraction of the font size. CAD text
/// height is the capital height.
const CAP_HEIGHT_EM: f64 = 0.72;
/// Baseline distance and descender depth in text heights, matching `geom`'s text boxes.
const LINE_PITCH: f64 = 5.0 / 3.0;
const DESCENDER: f64 = 0.35;

struct TextEngine {
    system: FontSystem,
    buffer: Buffer,
    family: Option<String>,
    outlines: SwashCache,
    /// [`fonts::generation`] when the fonts were read.
    generation: u64,
}

/// One shaped line, in em units from its left baseline end, y up.
#[derive(Default)]
struct ShapedLine {
    width: f64,
    glyphs: Vec<(CacheKey, Point)>,
}

impl TextEngine {
    /// Font size used for shaping and outlines; results are divided by it.
    const SHAPE_SIZE: f32 = 100.0;

    /// The process-wide engine: scanning the installed fonts is too slow for every report crop.
    /// It is made again once a font is registered.
    fn shared() -> impl std::ops::DerefMut<Target = Self> {
        static ENGINE: LazyLock<Mutex<TextEngine>> =
            LazyLock::new(|| Mutex::new(TextEngine::new()));
        let mut engine = ENGINE.lock().unwrap_or_else(PoisonError::into_inner);
        if engine.generation != fonts::generation() {
            *engine = TextEngine::new();
        }
        engine
    }

    fn new() -> Self {
        let generation = fonts::generation();
        let (system, family) = fonts::new_font_system();
        let mut buffer = Buffer::new_empty(Metrics::new(Self::SHAPE_SIZE, Self::SHAPE_SIZE));
        buffer.set_wrap(Wrap::None);
        Self {
            system,
            buffer,
            family,
            outlines: SwashCache::new(),
            generation,
        }
    }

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

        let mut shaped = ShapedLine::default();
        for glyph in self.buffer.layout_runs().flat_map(|run| run.glyphs) {
            let (key, ..) = CacheKey::new(
                glyph.font_id,
                glyph.glyph_id,
                Self::SHAPE_SIZE,
                (0.0, 0.0),
                glyph.font_weight,
                glyph.cache_key_flags | CacheKeyFlags::DISABLE_HINTING,
            );
            let at = Point::new(
                f64::from(glyph.x / Self::SHAPE_SIZE + glyph.x_offset),
                f64::from(glyph.y_offset - glyph.y / Self::SHAPE_SIZE),
            );
            shaped.width = (shaped.width).max(f64::from((glyph.x + glyph.w) / Self::SHAPE_SIZE));
            shaped.glyphs.push((key, at));
        }
        shaped
    }

    /// Glyph outlines of a line mapped from em units by `place`.
    fn outline(&mut self, line: &ShapedLine, place: Affine2d) -> Option<Path> {
        let mut path = PathBuilder::new();
        for &(key, at) in &line.glyphs {
            let commands = self.outlines.get_outline_commands(&mut self.system, key);
            let map = |x: f32, y: f32| {
                let p = place.apply(Point::new(
                    at.x + f64::from(x / Self::SHAPE_SIZE),
                    at.y + f64::from(y / Self::SHAPE_SIZE),
                ));
                (p.x as f32, p.y as f32)
            };
            for command in commands.unwrap_or_default() {
                match command {
                    Command::MoveTo(p) => {
                        let (x, y) = map(p.x, p.y);
                        path.move_to(x, y);
                    }
                    Command::LineTo(p) => {
                        let (x, y) = map(p.x, p.y);
                        path.line_to(x, y);
                    }
                    Command::QuadTo(c, p) => {
                        let ((cx, cy), (x, y)) = (map(c.x, c.y), map(p.x, p.y));
                        path.quad_to(cx, cy, x, y);
                    }
                    Command::CurveTo(c, d, p) => {
                        let ((cx, cy), (dx, dy)) = (map(c.x, c.y), map(d.x, d.y));
                        let (x, y) = map(p.x, p.y);
                        path.cubic_to(cx, cy, dx, dy, x, y);
                    }
                    Command::Close => path.close(),
                }
            }
        }
        path.finish()
    }
}

// ── SVG ─────────────────────────────────────────────────────────────────────

/// Rounded to 1/1000, which prints without trailing zeros.
fn milli(v: f64) -> f64 {
    (v * 1000.0).round() / 1000.0
}

fn hex(c: Rgba) -> String {
    format!("#{:02X}{:02X}{:02X}", c.r, c.g, c.b)
}

/// ` name="0.25"`, or nothing for an opaque color.
fn opacity_attr(name: &str, c: Rgba) -> String {
    if c.a == 255 {
        return String::new();
    }
    format!(r#" {name}="{}""#, milli(f64::from(c.a) / 255.0))
}

/// Escaped for XML text and attributes; characters XML cannot carry become spaces.
fn write_escaped(w: &mut impl Write, s: &str) -> std::io::Result<()> {
    for c in s.chars() {
        match c {
            '&' => write!(w, "&amp;")?,
            '<' => write!(w, "&lt;")?,
            '>' => write!(w, "&gt;")?,
            '"' => write!(w, "&quot;")?,
            '\'' => write!(w, "&apos;")?,
            '\u{FFFE}' | '\u{FFFF}' => write!(w, " ")?,
            c if c.is_control() => write!(w, " ")?,
            c => write!(w, "{c}")?,
        }
    }
    Ok(())
}

fn write_path_data(w: &mut impl Write, contours: &[(Vec<Point>, bool)]) -> std::io::Result<()> {
    for (pts, closed) in contours {
        for (i, p) in pts.iter().enumerate() {
            let command = match i {
                0 => "M",
                1 => "L",
                _ => " ",
            };
            write!(w, "{command}{} {}", milli(p.x), milli(p.y))?;
        }
        if *closed {
            write!(w, "Z")?;
        }
    }
    Ok(())
}

fn write_svg_text(w: &mut impl Write, shape: &Shape, to_svg: Affine2d) -> std::io::Result<()> {
    let Some(block) = shape.text_block(to_svg) else {
        return Ok(());
    };
    let m = block.place;
    let height = m.det().abs().sqrt();
    if height == 0.0 {
        return Ok(());
    }
    let anchor = match block.h_align {
        1 => r#" text-anchor="middle""#,
        2 => r#" text-anchor="end""#,
        _ => "",
    };
    for (line, baseline) in block.lines {
        let start = m.apply(Point::new(0.0, baseline));
        let [a, b, c, d] = [m.a, m.c, -m.b, -m.d].map(|v| (v / height * 1e6).round() / 1e6);
        write!(
            w,
            r#"<text transform="matrix({a} {b} {c} {d} {} {})" font-size="{}" fill="{}"{anchor}>"#,
            milli(start.x),
            milli(start.y),
            milli(height / CAP_HEIGHT_EM),
            hex(shape.pen.rgba)
        )?;
        write_escaped(w, line)?;
        writeln!(w, "</text>")?;
    }
    Ok(())
}

// ── CADV v1 ─────────────────────────────────────────────────────────────────

#[derive(Clone, Copy)]
enum ClipRef<'a> {
    Rect(Aabb),
    // Already translated to the CADV origin once per pass.
    Polygon(&'a [Point]),
}

/// Collects the sections of one `CADV` payload (docs/PLAN.md 2.6).
struct CadvPacker<'a> {
    /// Overscanned viewport.
    view: Aabb,
    origin: Point,
    world_per_px: f64,
    layer_ids: HashMap<&'a str, u16>,
    /// Encoded style records and their ids, in order of first use.
    style_ids: HashMap<[u8; 12], u32>,
    styles: Vec<u8>,
    /// Encoded segments per style id, which leaves them sorted.
    segs: Vec<Vec<u8>>,
    fills: Vec<u8>,
    fill_cnt: u32,
    texts: Vec<u8>,
    text_cnt: u32,
    /// First style id belonging to direct Paper Space entities (`0` when single-pass).
    paper_style_start: u32,
    /// The first style id after each wipeout: what follows is drawn in a pass above its mask.
    passes: Vec<u32>,
    /// Whether the boundary of a wipeout is drawn.
    wipeout_frame: bool,
    /// Under `DRAWORDER`: every shape starts a pass, except linework in the style of the shape
    /// before it, `last_stroke`. The viewer draws pass after pass, so the order is kept.
    ordered: bool,
    last_stroke: Option<[u8; 12]>,
}

/// Text lower than this on screen is not sent.
const MIN_TEXT_PX: f64 = 5.0;

impl<'a> CadvPacker<'a> {
    fn new(query: &ViewportQuery, sorted_layers: impl Iterator<Item = &'a SmolStr>) -> Self {
        let overscan = if query.overscan.is_finite() && query.overscan >= 1.0 {
            query.overscan
        } else {
            1.3
        };
        let v = query.view;
        let (dx, dy) = (
            v.width() * (overscan - 1.0) / 2.0,
            v.height() * (overscan - 1.0) / 2.0,
        );
        let view = Aabb::new(v.min_x - dx, v.min_y - dy, v.max_x + dx, v.max_y + dy);
        Self {
            view,
            origin: Point::new(v.min_x, v.min_y),
            world_per_px: (view.width() / f64::from(query.px_w.max(1)))
                .max(view.height() / f64::from(query.px_h.max(1))),
            layer_ids: (0..u16::MAX)
                .zip(sorted_layers)
                .map(|(id, name)| (name.as_str(), id))
                .collect(),
            style_ids: HashMap::new(),
            styles: Vec::new(),
            segs: Vec::new(),
            fills: Vec::new(),
            fill_cnt: 0,
            texts: Vec::new(),
            text_cnt: 0,
            paper_style_start: 0,
            passes: Vec::new(),
            wipeout_frame: false,
            ordered: false,
            last_stroke: None,
        }
    }

    /// Smallest world size worth sending.
    fn min_extent(&self) -> f64 {
        self.world_per_px * 0.75
    }

    fn style_record(&self, shape: &Shape, rgba: Rgba, diff_state: u8) -> [u8; 12] {
        let layer_id = self.layer_ids.get(shape.layer.as_str());
        let mut record = [0; 12];
        record[..4].copy_from_slice(&rgba.to_u32().to_le_bytes());
        record[4..8].copy_from_slice(&shape.pen.width_px.to_le_bytes());
        record[8] = shape.pen.linetype as u8;
        record[9] = diff_state;
        record[10..].copy_from_slice(&layer_id.unwrap_or(&u16::MAX).to_le_bytes());
        record
    }

    fn style_id(&mut self, shape: &Shape, rgba: Rgba, diff_state: u8) -> u32 {
        let record = self.style_record(shape, rgba, diff_state);
        *self.style_ids.entry(record).or_insert_with(|| {
            self.styles.extend(record);
            self.segs.push(Vec::new());
            self.segs.len() as u32 - 1
        })
    }

    /// Start a new draw layer so subsequent segments never merge into earlier style buckets.
    fn next_layer(&mut self) {
        self.style_ids.clear();
    }

    /// Mark the boundary between Model Space viewports/frames and direct Paper Space entities so
    /// the canvas draws Paper Space (fills, segments, and texts) strictly on top.
    fn begin_paper_space(&mut self) {
        self.style_ids.clear();
        self.paper_style_start = self.segs.len() as u32;
    }

    fn add(&mut self, shape: &Shape, diff_state: u8) {
        self.add_clipped(shape, diff_state, None);
    }

    /// [`Self::add`] for what is inside the viewport boundary `clip`, when there is one: lines and
    /// fills are cut at it, and a text is sent whole when the middle of its box is inside.
    fn add_clipped(&mut self, shape: &Shape, diff_state: u8, clip: Option<ClipRef<'_>>) {
        // Moving the origin inside f64 transforms keeps survey coordinates exact in f32.
        let to_local = Affine2d {
            tx: -self.origin.x,
            ty: -self.origin.y,
            ..Affine2d::IDENTITY
        };
        if self.ordered {
            // A fill, a text, a mask, and a change of pen each start a pass.
            let pen = shape.pen.rgba;
            let stroke = (shape.is_linework()).then(|| self.style_record(shape, pen, diff_state));
            if stroke.is_none() || stroke != self.last_stroke {
                self.next_layer();
                self.passes.push(self.segs.len() as u32);
            }
            self.last_stroke = stroke;
        }
        if shape.is_text() {
            let is_inside = clip.is_none_or(|clip| {
                geom::entity_bbox(shape.kind, shape.xform).is_some_and(|b| match clip {
                    ClipRef::Rect(r) => geom::bbox_center_in(b, r),
                    ClipRef::Polygon(p) => point_in_polygon(to_local.apply(geom::midpoint(b)), p),
                })
            });
            if is_inside {
                self.add_text(shape, to_local, diff_state);
            }
            return;
        }
        // The strokes of a text as low as the texts `add_text` leaves out.
        if let EntityKind::Text { height, .. } = shape.kind
            && height * shape.xform.det().abs().sqrt() / self.world_per_px < MIN_TEXT_PX
        {
            return;
        }
        let mask = shape.mask(to_local);
        let is_mask = mask.is_some();
        if is_mask {
            // What a wipeout masks is in the passes before its own.
            self.next_layer();
            self.passes.push(self.segs.len() as u32);
        }
        let flatness = (self.world_per_px * 0.5).max(1e-6);
        let (local_clip, seen) = match clip {
            Some(ClipRef::Rect(r)) => (
                Some(ClipRef::Rect(to_local.apply_aabb(r))),
                spatial::intersect_aabb(r, self.view),
            ),
            _ => (clip, Some(self.view)),
        };
        let detail = match (seen, is_mask) {
            (Some(_), false) => shape.detail(to_local, seen, flatness, self.world_per_px),
            _ => None,
        };
        let lines = match detail {
            Some(Detail::Ribbon(mut outlines)) => {
                // The viewer fills by the even-odd rule, which leaves a hole where an outline
                // overlaps itself: each segment is sent once more alone, and the fills add up.
                // Not in a translucent color, which would show where they add up.
                let is_opaque = shape.pen.rgba.a == 255;
                let wide = geom::wide_vertices(shape.kind)
                    .filter(|(verts, _)| verts.len() > 2 && is_opaque);
                if let Some((verts, closed)) = wide {
                    let place = shape.xform.then(to_local);
                    let chord_err = flatness / place.max_abs_row_sum();
                    let ends = verts.iter().skip(1).chain(verts.first().filter(|_| closed));
                    let mut pieces = Vec::new();
                    for (&a, &b) in verts.iter().zip(ends) {
                        polyline_ribbon_polygons(&[a, b], false, chord_err, &mut pieces);
                    }
                    outlines.extend(transform_ribbon_polygons(&pieces, place));
                }
                for pts in &outlines {
                    self.add_fill(shape, shape.pen.rgba, diff_state, [&pts[..]], local_clip);
                }
                return;
            }
            Some(Detail::Strokes(lines)) => Some(lines),
            None => None,
        };
        // A hatch keeps its outline; pattern lines are sent in place of its fill.
        let contours = match mask {
            Some(pts) => vec![(pts, true)],
            None if shape.is_hatch() || lines.is_none() => shape.contours(to_local, flatness),
            None => Vec::new(),
        };
        if contours.is_empty() && lines.is_none() {
            return;
        }
        if (shape.is_hatch() && lines.is_none()) || is_mask {
            let state = diff_state | if is_mask { STYLE_MASK } else { 0 };
            let loops = contours.iter().map(|(pts, _)| &pts[..]);
            self.add_fill(shape, shape.fill, state, loops, local_clip);
        }
        if is_mask && !self.wipeout_frame {
            return;
        }
        let style_id = self.style_id(shape, shape.pen.rgba, diff_state);
        let segs = &mut self.segs[style_id as usize];
        let mut emit = |(a, b)| {
            put_point(segs, a);
            put_point(segs, b);
            put_u32(segs, style_id);
        };
        let strokes = contours.iter().flat_map(|(pts, closed)| {
            let next = pts.iter().skip(1).chain(pts.first().filter(|_| *closed));
            pts.iter().copied().zip(next.copied())
        });
        for (a, b) in strokes.chain(lines.into_iter().flatten()) {
            match local_clip {
                Some(ClipRef::Polygon(p)) => clip_segment_polygon(a, b, p)
                    .into_iter()
                    .for_each(&mut emit),
                Some(ClipRef::Rect(r)) => {
                    if let Some(line) = clip_segment(a, b, r) {
                        emit(line)
                    }
                }
                None => emit((a, b)),
            }
        }
    }

    /// One fill of `loops` in the color `rgba`, each cut at `clip` when there is one.
    fn add_fill<'p>(
        &mut self,
        shape: &Shape,
        rgba: Rgba,
        state: u8,
        loops: impl IntoIterator<Item = &'p [Point]>,
        clip: Option<ClipRef<'_>>,
    ) {
        let loops: Vec<Cow<[Point]>> = match clip {
            Some(ClipRef::Polygon(p)) => {
                clip_even_odd_loops(&loops.into_iter().collect::<Vec<_>>(), p)
                    .into_iter()
                    .map(Cow::Owned)
                    .collect()
            }
            Some(ClipRef::Rect(r)) => loops
                .into_iter()
                .map(|pts| clip_polygon(pts, r))
                .filter(|pts| pts.len() >= 3)
                .map(Cow::Owned)
                .collect(),
            None => loops.into_iter().map(Cow::Borrowed).collect(),
        };
        if loops.is_empty() {
            return;
        }
        let style_id = self.style_id(shape, rgba, state);
        put_u32(&mut self.fills, style_id);
        put_u32(&mut self.fills, loops.len() as u32);
        for pts in &loops {
            put_u32(&mut self.fills, pts.len() as u32);
            pts.iter().for_each(|&p| put_point(&mut self.fills, p));
        }
        self.fill_cnt += 1;
    }

    /// Text is sent as position, height, and rotation, so mirrored text is turned readable within
    /// the same box: its up vector stays and its horizontal alignment flips.
    fn add_text(&mut self, shape: &Shape, to_local: Affine2d, diff_state: u8) {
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
        let m = Affine2d::from_insert(*pos, Point::ZERO, *height, *height, *rotation)
            .then(shape.xform)
            .then(to_local);
        let height = m.b.hypot(m.d);
        if height / self.world_per_px < MIN_TEXT_PX {
            return;
        }
        let (rotation, h_align) = if m.det() < 0.0 {
            let flipped = match align.h_align {
                0 => 2,
                2 => 0,
                other => other,
            };
            ((-m.b).atan2(m.d), flipped)
        } else {
            (m.c.atan2(m.a), align.h_align)
        };
        let style_id = self.style_id(shape, shape.pen.rgba, diff_state);
        let out = &mut self.texts;
        put_point(out, Point::new(m.tx, m.ty));
        put_point(out, Point::new(height, rotation));
        put_u32(out, style_id);
        out.extend([(h_align & 0x0F) | ((align.v_align & 0x0F) << 4), 0, 0, 0]);
        put_u32(out, content.len() as u32);
        out.extend(content.as_bytes());
        self.text_cnt += 1;
    }

    fn finish(self, flags: u16) -> Vec<u8> {
        const HEADER_LEN: usize = 48;
        const SEG_LEN: usize = 20;
        let seg_bytes: usize = self.segs.iter().map(Vec::len).sum();
        let mut out = Vec::with_capacity(
            HEADER_LEN + self.styles.len() + seg_bytes + self.fills.len() + self.texts.len(),
        );
        out.extend(b"CADV");
        out.extend(1_u16.to_le_bytes());
        out.extend(flags.to_le_bytes());
        out.extend(self.origin.x.to_le_bytes());
        out.extend(self.origin.y.to_le_bytes());
        put_u32(&mut out, self.segs.len() as u32);
        put_u32(&mut out, (seg_bytes / SEG_LEN) as u32);
        put_u32(&mut out, self.fill_cnt);
        put_u32(&mut out, self.text_cnt);
        let style_cnt = self.segs.len() as u32;
        let split = if self.paper_style_start > 0 && self.paper_style_start < style_cnt {
            self.paper_style_start
        } else {
            0
        };
        // `passCount` and the boundaries after the texts: none without a wipeout, which leaves
        // the payload as it was before there were passes.
        let mut passes = self.passes;
        if !passes.is_empty() {
            passes.push(split);
        }
        passes.retain(|&first| 0 < first && first < style_cnt);
        passes.sort_unstable();
        passes.dedup();
        put_u32(&mut out, split);
        put_u32(&mut out, passes.len() as u32);
        out.extend(self.styles);
        self.segs.iter().for_each(|segs| out.extend(segs));
        out.extend(self.fills);
        out.extend(self.texts);
        passes.iter().for_each(|&first| put_u32(&mut out, first));
        out
    }
}

fn put_u32(out: &mut Vec<u8>, v: u32) {
    out.extend(v.to_le_bytes());
}

fn put_point(out: &mut Vec<u8>, p: Point) {
    out.extend((p.x as f32).to_le_bytes());
    out.extend((p.y as f32).to_le_bytes());
}

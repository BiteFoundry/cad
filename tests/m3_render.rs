//! M3 render regressions: themed PNG, Diff PNG, streaming SVG, and the `CADV` v1 byte layout.

use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};

use cad::diff::{DiffItem, DiffLeaf, DiffReport, DiffStatus, DiffSummary, LayerDelta};
use cad::load::load_drawing;
use cad::model::{
    CadEntity, ColorSpec, Drawing, EffectiveStyle, EntityKind, HatchLoop, HatchStyle, LayerDef,
    LayoutSpace, LayoutViewport, LeafKey, LineTypeSpec, LineWeightSpec, RawStyle, ResolvedLineType,
    Rgba, TextAlign, Unit,
};
use cad::render::{
    OverlayMarker, PngOptions, RenderTheme, ViewportQuery, pack_diff_viewport_cadv,
    pack_drawing_viewport_cadv, pack_layout_viewport_cadv, render_diff_png, render_drawing_png,
    write_drawing_svg,
};
use cad::spatial::{Aabb, Affine2d, Point, index_drawing};
use smol_str::SmolStr;
use tiny_skia::Pixmap;

const PIER: &str = "fixtures/local/sample-bridge-pier.dxf";
const GROUND: &str = "fixtures/open/contoso-cc0/Ground.dwg";
const HATCHES: &str = "fixtures/open/ezdxf-mit/hatches_1.dxf";
const KOREAN: &str = "교각 균열\n검토도";
const THEMES: [(RenderTheme, [u8; 3]); 3] = [
    (RenderTheme::Dark, [0x0F, 0x14, 0x1C]),
    (RenderTheme::Light, [0xFF, 0xFF, 0xFF]),
    (RenderTheme::Plotter, [0xFF, 0xFF, 0xFF]),
];

fn load(path: &str) -> Drawing {
    load_drawing(Path::new(path), None).unwrap()
}

fn line(x0: f64, y0: f64, x1: f64, y1: f64) -> EntityKind {
    EntityKind::Line {
        a: Point::new(x0, y0),
        b: Point::new(x1, y1),
    }
}

fn text(content: &str, x: f64, y: f64, height: f64) -> EntityKind {
    EntityKind::Text {
        pos: Point::new(x, y),
        height,
        rotation: 0.5,
        align: TextAlign {
            h_align: 1,
            v_align: 2,
        },
        content: SmolStr::new(content),
        is_mtext: true,
        text_style: None,
    }
}

/// Concentric squares around `(50, 50)`.
fn square_hatch(style: HatchStyle, half_sizes: &[f64]) -> EntityKind {
    let loops = half_sizes
        .iter()
        .map(|&r| HatchLoop {
            is_external: true,
            is_outermost: false,
            polyline: Some(
                [(-r, -r), (r, -r), (r, r), (-r, r)]
                    .map(|(x, y)| (Point::new(50.0 + x, 50.0 + y), 0.0))
                    .into(),
            ),
            edges: Box::new([]),
            closed: true,
        })
        .collect();
    EntityKind::Hatch {
        style,
        loops,
        solid: true,
        pattern: SmolStr::new("SOLID"),
        acadrust_area: None,
        pattern_lines: Box::default(),
        ocs: cad::spatial::Affine2d::IDENTITY,
    }
}

/// Entities on `(layer, on)` layers, 1 mm wide.
fn drawing_of(layers: &[(&str, bool)], entities: Vec<(&str, Rgba, EntityKind)>) -> Drawing {
    let mut d = Drawing::empty(PathBuf::from("synthetic.dxf"), Unit::Millimeters, false);
    for &(name, on) in layers {
        let name = SmolStr::new(name);
        let def = LayerDef {
            name: name.clone(),
            color: Rgba::WHITE,
            aci: None,
            lineweight_mm: 0.25,
            linetype: ResolvedLineType::Solid,
            on,
            frozen: false,
            linetype_name: None,
            linetype_id: None,
            plot_style: None,
        };
        d.layers.insert(name, def);
    }
    d.entities = entities
        .into_iter()
        .zip(1..)
        .map(|((layer, rgba, kind), handle)| CadEntity {
            handle,
            style: RawStyle {
                layer: SmolStr::new(layer),
                color: ColorSpec::Fixed(rgba),
                aci: None,
                lineweight: LineWeightSpec::Mm(1.0),
                linetype: LineTypeSpec::Resolved(ResolvedLineType::Solid),
                linetype_name: None,
                linetype_id: None,
                linetype_scale: 1.0,
                ..RawStyle::default()
            },
            visible: true,
            kind,
        })
        .collect();
    index_drawing(&mut d);
    d
}

fn diff_leaf(layer: &str, kind: EntityKind) -> DiffLeaf {
    DiffLeaf {
        key: LeafKey {
            instance_path: Vec::new(),
            handle: 1,
        },
        world_bbox: cad::geom::entity_bbox(&kind, Affine2d::IDENTITY).unwrap(),
        kind,
        xform: Affine2d::IDENTITY,
        style: EffectiveStyle {
            layer: SmolStr::new(layer),
            rgba: Rgba::WHITE,
            aci: None,
            lineweight_mm: 1.0,
            linetype: ResolvedLineType::Solid,
            visible: true,
            linetype_name: None,
            linetype_id: None,
            linetype_scale: 1.0,
            plot_style: None,
        },
    }
}

fn diff_item(status: DiffStatus, old: Option<EntityKind>, new: Option<EntityKind>) -> DiffItem {
    DiffItem {
        status,
        old: old.map(|k| diff_leaf("WALL", k)),
        new: new.map(|k| diff_leaf("WALL", k)),
    }
}

/// One horizontal line per status at y = 10..50, plus the old place of the modified one at y = 60.
/// A removed and an added line overlap at y = 70.
fn diff_report() -> DiffReport {
    use DiffStatus::*;
    let at = |y: f64| Some(line(0.0, y, 100.0, y));
    let items = vec![
        diff_item(Added, None, at(20.0)),
        diff_item(Removed, at(30.0), None),
        diff_item(Modified, at(60.0), at(40.0)),
        diff_item(LayerChanged, at(50.0), at(50.0)),
        diff_item(Unchanged, at(10.0), at(10.0)),
        diff_item(Added, None, at(70.0)),
        diff_item(Removed, at(70.0), None),
    ];
    DiffReport {
        old_file: "old.dxf".into(),
        new_file: "new.dxf".into(),
        unit: Unit::Millimeters,
        tol: 1.0,
        world_bbox: Some(Aabb::new(0.0, 10.0, 100.0, 70.0)),
        summary: DiffSummary::default(),
        by_layer: BTreeMap::from([(SmolStr::new("WALL"), LayerDelta::default())]),
        clusters: Vec::new(),
        items,
        text_changes: Vec::new(),
    }
}

fn decode(png: &[u8], width: u32, height: u32) -> Pixmap {
    assert!(png.starts_with(b"\x89PNG\r\n\x1a\n"));
    let pixmap = Pixmap::decode_png(png).unwrap();
    assert_eq!((pixmap.width(), pixmap.height()), (width, height));
    pixmap
}

fn rgb_at(pixmap: &Pixmap, x: u32, y: u32) -> [u8; 3] {
    let c = pixmap.pixel(x, y).unwrap();
    [c.red(), c.green(), c.blue()]
}

fn count_other_than(pixmap: &Pixmap, rgb: [u8; 3]) -> usize {
    let is_other = |c: &&tiny_skia::PremultipliedColorU8| [c.red(), c.green(), c.blue()] != rgb;
    pixmap.pixels().iter().filter(is_other).count()
}

// ── PNG ─────────────────────────────────────────────────────────────────────

#[test]
fn drawing_png_renders_real_drawings_in_every_theme() {
    for path in [PIER, GROUND] {
        let drawing = load(path);
        let b = drawing.world_bbox.unwrap();
        let at = |fx: f64, fy: f64| Point::new(b.min_x + b.width() * fx, b.min_y + b.height() * fy);
        let marker = |code: &str, points: Vec<Point>, closed| OverlayMarker {
            code: code.into(),
            points,
            closed,
            color: (0xE1, 0x1D, 0x48),
        };
        let overlays = vec![
            marker("D-001", vec![at(0.5, 0.5)], false),
            marker("D-002", vec![at(0.1, 0.1), at(0.3, 0.2)], false),
            marker(
                "D-003",
                vec![at(0.6, 0.6), at(0.8, 0.6), at(0.7, 0.8)],
                true,
            ),
        ];
        for (theme, background) in THEMES {
            let mut opts = PngOptions {
                width: 640,
                height: 480,
                theme,
                ..PngOptions::default()
            };
            let plain = decode(&render_drawing_png(&drawing, &opts).unwrap(), 640, 480);
            assert_eq!(rgb_at(&plain, 0, 0), background, "{path} {theme:?}");
            let inked = count_other_than(&plain, background);
            assert!(inked > 1000, "{path} {theme:?}: only {inked} pixels drawn");

            opts.overlays = overlays.clone();
            let marked = decode(&render_drawing_png(&drawing, &opts).unwrap(), 640, 480);
            assert_eq!(rgb_at(&marked, 320, 240), [0xE1, 0x1D, 0x48]);
            let changed = (plain.pixels().iter().zip(marked.pixels()))
                .filter(|(a, b)| a != b)
                .count();
            assert!(
                changed > 1000,
                "{path} {theme:?}: overlays changed {changed} pixels"
            );
        }
    }
}

#[test]
fn drawing_png_maps_theme_colors_and_leaves_hatch_holes_open() {
    let drawing = drawing_of(
        &[("0", true), ("HIDDEN", false)],
        vec![
            ("0", Rgba::WHITE, line(0.0, 100.0, 100.0, 100.0)),
            ("0", Rgba::BLACK, line(0.0, 0.0, 100.0, 0.0)),
            (
                "0",
                Rgba::rgb(200, 0, 0),
                square_hatch(HatchStyle::Outer, &[30.0, 20.0, 10.0]),
            ),
            ("HIDDEN", Rgba::rgb(0, 200, 0), line(0.0, 90.0, 100.0, 90.0)),
        ],
    );
    let ink = [0x11, 0x18, 0x27];
    let red = [200, 0, 0];
    // The 100-unit square spans pixels 20..=480 of 500, +Y up.
    for ((theme, background), [white, black, fill]) in THEMES.into_iter().zip([
        [[255, 255, 255], [0xD1, 0xD5, 0xDB], red],
        [ink, [0, 0, 0], red],
        [ink, ink, [0xE5, 0xE7, 0xEB]],
    ]) {
        let opts = PngOptions {
            width: 500,
            height: 500,
            theme,
            ..PngOptions::default()
        };
        let png = decode(&render_drawing_png(&drawing, &opts).unwrap(), 500, 500);
        assert_eq!(rgb_at(&png, 250, 20), white, "{theme:?} white line on top");
        assert_eq!(rgb_at(&png, 250, 480), black, "{theme:?} black line below");
        assert_eq!(
            rgb_at(&png, 250, 250 - 25 * 46 / 10),
            fill,
            "{theme:?} ring"
        );
        assert_eq!(rgb_at(&png, 250, 250), background, "{theme:?} hole");
        assert_eq!(rgb_at(&png, 250, 66), background, "{theme:?} hidden layer");
    }
}

#[test]
fn light_theme_darkens_bright_hues_and_keeps_them_apart() {
    // Colors that are hard to see on white, as drawn and as printed: yellow, green, cyan, and a
    // light grey, which has no hue to keep. Blue and a mid grey are dark enough already.
    let colors = [
        ([255, 255, 0], [135, 135, 0]),
        ([0, 255, 0], [0, 175, 0]),
        ([0, 255, 255], [0, 159, 159]),
        ([200, 200, 200], [0x11, 0x18, 0x27]),
        ([0, 0, 255], [0, 0, 255]),
        ([128, 128, 128], [128, 128, 128]),
    ];
    let rows = (0..).step_by(20).map(f64::from).zip(colors);
    let entities =
        rows.map(|(y, ([r, g, b], _))| ("0", Rgba::rgb(r, g, b), line(0.0, y, 100.0, y)));
    let drawing = drawing_of(&[("0", true)], entities.collect());
    let render = |theme| {
        let opts = PngOptions {
            width: 500,
            height: 500,
            theme,
            ..PngOptions::default()
        };
        decode(&render_drawing_png(&drawing, &opts).unwrap(), 500, 500)
    };
    // The 100-unit square spans pixels 20..=480 of 500, +Y up.
    let (light, dark) = (render(RenderTheme::Light), render(RenderTheme::Dark));
    for (row, (drawn, printed)) in (0..).zip(colors) {
        let y = 480 - row * 92;
        assert_eq!(rgb_at(&light, 250, y), printed, "light {drawn:?}");
        assert_eq!(rgb_at(&dark, 250, y), drawn, "dark {drawn:?}");
    }
}

#[test]
fn drawing_png_crop_keeps_dashed_lines_that_run_far_outside() {
    let mut drawing = drawing_of(
        &[("0", true)],
        vec![("0", Rgba::BLACK, line(-1e7, 5.0, 1e7, 5.0))],
    );
    drawing.entities[0].style.linetype = LineTypeSpec::Resolved(ResolvedLineType::Dashed);
    let opts = PngOptions {
        width: 200,
        height: 200,
        bbox: Some(Aabb::new(0.0, 0.0, 10.0, 10.0)),
        ..PngOptions::default()
    };
    let png = decode(&render_drawing_png(&drawing, &opts).unwrap(), 200, 200);
    let row: Vec<bool> = (0..200)
        .map(|x| rgb_at(&png, x, 100) == [0, 0, 0])
        .collect();
    let dashes = row.windows(2).filter(|w| !w[0] && w[1]).count();
    assert!((5..=15).contains(&dashes), "{dashes} dashes");
}

#[test]
fn drawing_png_rejects_impossible_sizes() {
    let drawing = drawing_of(
        &[("0", true)],
        vec![("0", Rgba::WHITE, line(0.0, 0.0, 1.0, 1.0))],
    );
    let render = |width, height| {
        let opts = PngOptions {
            width,
            height,
            ..PngOptions::default()
        };
        render_drawing_png(&drawing, &opts).map_err(|e| e.to_string())
    };
    assert_eq!(
        render(u32::MAX, u32::MAX).unwrap_err(),
        "image 4294967295x4294967295 too large to allocate"
    );
    assert!(render(0, 100).is_err());
    assert!(render(100, 0).is_err());
}

#[test]
fn empty_drawing_renders_a_blank_image() {
    let drawing = drawing_of(&[], Vec::new());
    let png = render_drawing_png(&drawing, &PngOptions::default()).unwrap();
    assert_eq!(count_other_than(&decode(&png, 1920, 1080), [255; 3]), 0);
}

#[test]
fn diff_png_colors_every_status_with_changes_on_top() {
    let opts = PngOptions {
        width: 1000,
        height: 1000,
        bbox: Some(Aabb::new(0.0, 0.0, 100.0, 100.0)),
        ..PngOptions::default()
    };
    let png = decode(&render_diff_png(&diff_report(), &opts).unwrap(), 1000, 1000);
    // The 100-unit square spans pixels 40..=960.
    let at = |y: f64| rgb_at(&png, 500, (960.0 - 9.2 * y) as u32);
    assert_eq!(at(20.0), [0x25, 0x63, 0xEB], "added");
    assert_eq!(at(30.0), [0xDC, 0x26, 0x26], "removed");
    assert_eq!(at(40.0), [0xD9, 0x77, 0x06], "modified");
    assert_eq!(at(50.0), [0x7C, 0x3A, 0xED], "layer changed");
    assert_eq!(at(70.0), [0x25, 0x63, 0xEB], "added covers removed");
    // #9CA3AF at 0.55 and #DC2626 at 0.35 over white.
    for (y, expected) in [(10.0, [200, 204, 211]), (60.0, [243, 178, 178])] {
        let actual = at(y);
        let is_near = |(a, b): (u8, u8)| a.abs_diff(b) <= 2;
        assert!(
            actual.into_iter().zip(expected).all(is_near),
            "y {y}: {actual:?}"
        );
    }
}

// ── SVG ─────────────────────────────────────────────────────────────────────

fn svg_of(drawing: &Drawing, theme: RenderTheme) -> String {
    let mut out = Vec::new();
    write_drawing_svg(drawing, theme, &mut out).unwrap();
    let svg = String::from_utf8(out).unwrap();
    assert!(svg.starts_with("<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 "));
    assert!(svg.ends_with("</svg>\n"));
    assert!(!svg.contains("NaN") && !svg.contains("inf"));
    assert_eq!(svg.matches("<g ").count(), svg.matches("</g>").count());
    svg
}

#[test]
fn svg_groups_real_drawings_by_layer() {
    for path in [PIER, HATCHES] {
        let drawing = load(path);
        for (theme, background) in [
            (RenderTheme::Dark, "#0F141C"),
            (RenderTheme::Light, "#FFFFFF"),
            (RenderTheme::Plotter, "#FFFFFF"),
        ] {
            let svg = svg_of(&drawing, theme);
            assert!(svg.contains("<g id=\"layer-"), "{path}");
            assert!(svg.contains(&format!("height=\"100%\" fill=\"{background}\"")));
        }
    }
    assert!(svg_of(&load(HATCHES), RenderTheme::Light).contains("fill-rule=\"evenodd\""));
}

#[test]
fn svg_escapes_names_and_writes_holes_dashes_and_themes() {
    let layer = "A<&\"B'>";
    let mut drawing = drawing_of(
        &[(layer, true), ("HIDDEN", false)],
        vec![
            (
                layer,
                Rgba::WHITE,
                square_hatch(HatchStyle::Outer, &[30.0, 20.0, 10.0]),
            ),
            (
                layer,
                Rgba::WHITE,
                text("<b>&\u{1} 균열\nline 2", 1e6, 1e6, 5e4),
            ),
            (layer, Rgba::rgb(200, 0, 0), line(0.0, 0.0, 1e6, 0.0)),
            ("HIDDEN", Rgba::WHITE, line(0.0, 0.0, 9.0, 9.0)),
        ],
    );
    drawing.entities[0].style.aci = Some(7);
    drawing.entities[2].style.linetype = LineTypeSpec::Resolved(ResolvedLineType::DashDot);
    let svg = svg_of(&drawing, RenderTheme::Light);
    assert!(svg.contains("<g id=\"layer-A&lt;&amp;&quot;B&apos;&gt;\""));
    assert!(!svg.contains("HIDDEN"));
    assert!(svg.contains(">&lt;b&gt;&amp;  균열</text>"));
    assert!(svg.contains(">line 2</text>"));
    assert!(
        svg.contains("stroke=\"#C80000\" stroke-width=\"3\" stroke-dasharray=\"24 7.5 3 7.5\"")
    );
    let fill = svg.lines().find(|l| l.contains("evenodd")).unwrap();
    assert!(fill.contains("fill=\"#111827\""));
    assert_eq!(
        fill.matches('M').count(),
        2,
        "Outer fills the first ring only"
    );

    let plotter = svg_of(&drawing, RenderTheme::Plotter);
    assert!(!plotter.contains("#C80000"));
    assert!(plotter.contains("fill=\"#E5E7EB\" fill-rule"));
}

// ── CADV ────────────────────────────────────────────────────────────────────

#[derive(Debug, PartialEq)]
struct Style {
    rgba: u32,
    width_px: f32,
    dash_kind: u8,
    diff_state: u8,
    layer_id: u16,
}

#[derive(Debug)]
struct Label {
    x: f32,
    y: f32,
    height: f32,
    rot_rad: f32,
    style_id: u32,
    align_flags: u8,
    content: String,
}

#[derive(Debug)]
struct Cadv {
    flags: u16,
    origin: (f64, f64),
    paper_style_start: u32,
    styles: Vec<Style>,
    segs: Vec<([f32; 4], u32)>,
    fills: Vec<(u32, Vec<Vec<[f32; 2]>>)>,
    texts: Vec<Label>,
    /// The first style of each pass after the first: a drawing under `DRAWORDER` has them.
    passes: Vec<u32>,
}

struct Reader<'a>(&'a [u8]);

impl Reader<'_> {
    fn take<const N: usize>(&mut self) -> [u8; N] {
        let (head, rest) = self.0.split_first_chunk::<N>().expect("payload ends early");
        self.0 = rest;
        *head
    }

    fn u16(&mut self) -> u16 {
        u16::from_le_bytes(self.take())
    }

    fn u32(&mut self) -> u32 {
        u32::from_le_bytes(self.take())
    }

    fn f32(&mut self) -> f32 {
        f32::from_le_bytes(self.take())
    }

    fn f64(&mut self) -> f64 {
        f64::from_le_bytes(self.take())
    }
}

/// Read every section and require that the payload ends exactly after the last pass.
fn parse(payload: &[u8]) -> Cadv {
    let mut r = Reader(payload);
    assert_eq!(&r.take::<4>(), b"CADV");
    assert_eq!(r.u16(), 1);
    let flags = r.u16();
    let origin = (r.f64(), r.f64());
    let [style_cnt, seg_cnt, fill_cnt, text_cnt] = [r.u32(), r.u32(), r.u32(), r.u32()];
    let paper_style_start = r.u32();
    let pass_cnt = r.u32();
    assert_eq!(payload.len() - r.0.len(), 48);

    let styles: Vec<Style> = (0..style_cnt)
        .map(|_| Style {
            rgba: r.u32(),
            width_px: r.f32(),
            dash_kind: r.take::<1>()[0],
            diff_state: r.take::<1>()[0],
            layer_id: r.u16(),
        })
        .collect();
    assert_eq!(payload.len() - r.0.len(), 48 + 12 * style_cnt as usize);
    let segs: Vec<([f32; 4], u32)> = (0..seg_cnt)
        .map(|_| ([r.f32(), r.f32(), r.f32(), r.f32()], r.u32()))
        .collect();
    let fills: Vec<(u32, Vec<Vec<[f32; 2]>>)> = (0..fill_cnt)
        .map(|_| {
            let (style_id, loop_cnt) = (r.u32(), r.u32());
            let loops = (0..loop_cnt)
                .map(|_| (0..r.u32()).map(|_| [r.f32(), r.f32()]).collect())
                .collect();
            (style_id, loops)
        })
        .collect();
    let texts: Vec<Label> = (0..text_cnt)
        .map(|_| {
            let [x, y, height, rot_rad] = [r.f32(), r.f32(), r.f32(), r.f32()];
            let style_id = r.u32();
            let [align_flags, pad @ ..] = r.take::<4>();
            assert_eq!(pad, [0; 3]);
            let content = (0..r.u32()).map(|_| r.take::<1>()[0]).collect();
            Label {
                x,
                y,
                height,
                rot_rad,
                style_id,
                align_flags,
                content: String::from_utf8(content).unwrap(),
            }
        })
        .collect();
    let passes: Vec<u32> = (0..pass_cnt).map(|_| r.u32()).collect();
    assert!(r.0.is_empty(), "{} trailing bytes", r.0.len());
    assert!(passes.is_sorted_by(|a, b| a < b) && passes.iter().all(|&p| 0 < p && p < style_cnt));

    assert!(segs.is_sorted_by_key(|s| s.1), "segments sorted by style");
    let used = (segs.iter().map(|s| s.1))
        .chain(fills.iter().map(|f| f.0))
        .chain(texts.iter().map(|t| t.style_id));
    assert!(used.max().is_none_or(|id| id < style_cnt));
    Cadv {
        flags,
        origin,
        paper_style_start,
        styles,
        segs,
        fills,
        texts,
        passes,
    }
}

fn query(view: Aabb) -> ViewportQuery {
    ViewportQuery {
        view,
        px_w: 1000,
        px_h: 1000,
        visible_layers: None,
        overscan: 1.3,
        plot_style: Default::default(),
    }
}

#[test]
fn cadv_round_trips_a_real_dwg() {
    let drawing = load(GROUND);
    let view = drawing.world_bbox.unwrap();
    let cadv = parse(&pack_drawing_viewport_cadv(&drawing, &query(view)));
    assert_eq!(cadv.flags, 0);
    assert_eq!(cadv.origin, (view.min_x, view.min_y));
    assert!(cadv.segs.len() > 1000, "{} segments", cadv.segs.len());
    assert!(
        cadv.segs
            .iter()
            .all(|(xy, _)| xy.iter().all(|v| v.is_finite()))
    );
    let layer_cnt = drawing.layers.len();
    assert!(
        cadv.styles
            .iter()
            .all(|s| usize::from(s.layer_id) < layer_cnt)
    );
    assert!(
        cadv.styles
            .iter()
            .all(|s| s.diff_state == 0 && s.dash_kind <= 5)
    );
    // The drawing has a `DRAWORDER`: its styles are shared within each pass, not across them.
    assert!(drawing.has_draworder && !cadv.passes.is_empty());
    let ends = cadv.passes.iter().map(|&first| first as usize);
    let bounds: Vec<usize> = [0]
        .into_iter()
        .chain(ends)
        .chain([cadv.styles.len()])
        .collect();
    let distinct = bounds.windows(2).all(|pass| {
        let styles = &cadv.styles[pass[0]..pass[1]];
        (0..styles.len()).all(|i| !styles[..i].contains(&styles[i]))
    });
    assert!(distinct, "styles are shared");
}

#[test]
fn cadv_sends_hatch_277_as_one_fill_with_its_hole() {
    let mut drawing = load(HATCHES);
    let all = parse(&pack_drawing_viewport_cadv(
        &drawing,
        &query(drawing.world_bbox.unwrap()),
    ));
    assert!(all.fills.len() > 1);

    drawing.entities.retain(|e| e.handle == 0x277);
    index_drawing(&mut drawing);
    let cadv = parse(&pack_drawing_viewport_cadv(
        &drawing,
        &query(drawing.world_bbox.unwrap()),
    ));
    let [(_, loops)] = &cadv.fills[..] else {
        panic!("{} fills", cadv.fills.len());
    };
    assert_eq!(loops.len(), 2, "Outer drops the innermost of three loops");
    assert!(loops.iter().all(|l| l.len() == 4));
    assert_eq!(cadv.segs.len(), 8, "both loops are outlined");
}

#[test]
fn cadv_keeps_survey_coordinates_text_and_layer_toggles() {
    const E: f64 = 1e8;
    let red = Rgba::rgb(255, 0, 0);
    let drawing = drawing_of(
        &[("B", true), ("A", true), ("HIDDEN", false)],
        vec![
            ("B", red, line(E + 0.125, E + 0.25, E + 10.5, E + 20.75)),
            ("A", Rgba::WHITE, line(E, E, E + 50.0, E)),
            ("B", red, line(E, E + 5.0, E + 50.0, E + 5.0)),
            ("A", Rgba::WHITE, text(KOREAN, E + 40.0, E + 60.0, 4.0)),
            // 0.4 units are 3 px on the 130-unit wide, 1000 px viewport.
            (
                "A",
                Rgba::WHITE,
                text("too small to read", E + 40.0, E + 40.0, 0.4),
            ),
            ("HIDDEN", red, line(E, E, E + 50.0, E + 50.0)),
            ("A", red, line(E + 500.0, E, E + 600.0, E)),
        ],
    );
    let mut query = query(Aabb::new(E, E, E + 100.0, E + 100.0));
    let payload = pack_drawing_viewport_cadv(&drawing, &query);
    let cadv = parse(&payload);
    assert_eq!(cadv.origin, (E, E));
    assert_eq!(
        cadv.styles,
        [(red, 1), (Rgba::WHITE, 0)].map(|(rgba, layer_id)| Style {
            rgba: rgba.to_u32(),
            width_px: 3.0,
            dash_kind: 0,
            diff_state: 0,
            layer_id,
        })
    );
    assert_eq!(
        cadv.segs,
        [
            ([0.125, 0.25, 10.5, 20.75], 0),
            ([0.0, 5.0, 50.0, 5.0], 0),
            ([0.0, 0.0, 50.0, 0.0], 1),
        ]
    );
    let [label] = &cadv.texts[..] else {
        panic!("{:?}", cadv.texts);
    };
    assert_eq!(label.content, KOREAN);
    assert_eq!((label.x, label.y, label.height), (40.0, 60.0, 4.0));
    assert!((label.rot_rad - 0.5).abs() < 1e-6);
    assert_eq!((label.style_id, label.align_flags), (1, 0x21));
    assert_eq!(payload.len(), 48 + 2 * 12 + 3 * 20 + 28 + KOREAN.len());

    query.visible_layers = Some(HashSet::from(["HIDDEN".to_string()]));
    let hidden = parse(&pack_drawing_viewport_cadv(&drawing, &query));
    assert_eq!(hidden.segs, [([0.0, 0.0, 50.0, 50.0], 0)]);
    assert!(hidden.texts.is_empty());
    query.visible_layers = Some(HashSet::new());
    assert_eq!(pack_drawing_viewport_cadv(&drawing, &query).len(), 48);
}

#[test]
fn cadv_applies_overscan_and_falls_back_to_the_default() {
    // 10 units right of a 100-unit view: inside 1.3x (15 units per side), outside 1.0x.
    let drawing = drawing_of(
        &[("0", true)],
        vec![("0", Rgba::WHITE, line(110.0, 0.0, 110.0, 50.0))],
    );
    for (overscan, segs) in [(1.3, 1), (1.0, 0), (0.0, 1), (f64::NAN, 1)] {
        let query = ViewportQuery {
            overscan,
            ..query(Aabb::new(0.0, 0.0, 100.0, 100.0))
        };
        let cadv = parse(&pack_drawing_viewport_cadv(&drawing, &query));
        assert_eq!(cadv.segs.len(), segs, "overscan {overscan}");
    }
}

/// Segments on the layer `layer_id`, in the order they were sent.
fn segs_on(cadv: &Cadv, layer_id: u16) -> Vec<[f32; 4]> {
    let on_layer = |seg: &&([f32; 4], u32)| cadv.styles[seg.1 as usize].layer_id == layer_id;
    cadv.segs.iter().filter(on_layer).map(|seg| seg.0).collect()
}

/// `[min_x, min_y, max_x, max_y]` of a fill loop.
fn loop_bounds(pts: &[[f32; 2]]) -> [f32; 4] {
    let fold = |axis: usize, pick: fn(f32, f32) -> f32| pts.iter().map(|p| p[axis]).reduce(pick);
    [
        fold(0, f32::min),
        fold(1, f32::min),
        fold(0, f32::max),
        fold(1, f32::max),
    ]
    .map(Option::unwrap)
}

#[test]
fn cadv_layout_cuts_model_space_at_its_viewport_below_the_sheet() {
    // Layer ids: 0, FROZEN = 1, VP = 2, WALL = 3.
    let layers = [("0", true), ("FROZEN", true), ("VP", true), ("WALL", true)];
    let white = Rgba::WHITE;
    let mut drawing = drawing_of(
        &layers,
        vec![
            ("WALL", white, line(0.0, 0.0, 200.0, 0.0)),
            // A square from 10 to 90 with a hole from 30 to 70.
            (
                "WALL",
                white,
                square_hatch(HatchStyle::Normal, &[40.0, 20.0]),
            ),
            ("FROZEN", white, line(0.0, 50.0, 200.0, 50.0)),
            ("WALL", white, text("IN", 50.0, 50.0, 8.0)),
            ("WALL", white, text("OUT", 150.0, 50.0, 8.0)),
        ],
    );
    let on_sheet = vec![
        ("0", white, square_hatch(HatchStyle::Normal, &[45.0])),
        ("0", white, text("SHEET", 150.0, 150.0, 4.0)),
    ];
    // Model Space at 1:2 from the paper point (100, 100), seen through x 110..140, y 95..130.
    let frame = Aabb::new(110.0, 95.0, 140.0, 130.0);
    let viewport = LayoutViewport {
        clip_polygon: None,
        view_center: Point::ZERO,
        view_height: 1.,
        scale: 1.,
        twist_deg: 0.,
        locked: false,
        handle: 0x90,
        style: RawStyle {
            layer: SmolStr::new("VP"),
            ..RawStyle::default()
        },
        visible: true,
        clip_rect: frame,
        model_to_paper: Affine2d::from_insert(Point::new(100.0, 100.0), Point::ZERO, 0.5, 0.5, 0.0),
        frozen_layers: vec![SmolStr::new("FROZEN")],
        active: true,
    };
    drawing.layouts = vec![LayoutSpace {
        name: SmolStr::new("Sheet"),
        entities: drawing_of(&layers, on_sheet).entities,
        viewports: vec![viewport],
        ..LayoutSpace::default()
    }];
    index_drawing(&mut drawing);
    // Coordinates are sent from the view's corner (100, 90): the frame is x 10..40, y 5..40.
    let query = query(Aabb::new(100.0, 90.0, 200.0, 190.0));
    let pack = |drawing: &Drawing, query: &ViewportQuery| {
        parse(&pack_layout_viewport_cadv(
            drawing,
            &drawing.layouts[0],
            query,
        ))
    };

    let cadv = pack(&drawing, &query);
    assert_eq!((cadv.flags, cadv.origin), (0, (100.0, 90.0)));
    // The line, then what is left of the outlines of the square and of its hole.
    let wall = [
        [10.0, 10.0, 40.0, 10.0],
        [10.0, 15.0, 40.0, 15.0],
        [15.0, 25.0, 35.0, 25.0],
        [35.0, 25.0, 35.0, 40.0],
        [15.0, 40.0, 15.0, 25.0],
    ];
    assert_eq!(segs_on(&cadv, 3), wall);
    assert!(segs_on(&cadv, 1).is_empty(), "frozen in the viewport");
    let border = [
        [10.0, 5.0, 40.0, 5.0],
        [40.0, 5.0, 40.0, 40.0],
        [40.0, 40.0, 10.0, 40.0],
        [10.0, 40.0, 10.0, 5.0],
    ];
    assert_eq!(segs_on(&cadv, 2), border);
    // Both loops are cut at the frame, so the hole stays a hole; the sheet's own fill is whole
    // and comes after.
    let fills: Vec<Vec<[f32; 4]>> = cadv
        .fills
        .iter()
        .map(|(_, loops)| loops.iter().map(|pts| loop_bounds(pts)).collect())
        .collect();
    let through_viewport = vec![[10.0, 15.0, 40.0, 40.0], [15.0, 25.0, 35.0, 40.0]];
    assert_eq!(fills, [through_viewport, vec![[-95.0, -85.0, -5.0, 5.0]]]);
    let labels: Vec<_> = cadv.texts.iter().map(|t| t.content.as_str()).collect();
    assert_eq!(labels, ["IN", "SHEET"]);
    let inside = &cadv.texts[0];
    assert_eq!((inside.x, inside.y, inside.height), (25.0, 35.0, 4.0));

    // Thawed, the layer shows; switching the viewport's own layer off hides its frame only.
    drawing.layouts[0].viewports[0].frozen_layers.clear();
    let without_frame = ViewportQuery {
        visible_layers: Some(HashSet::from(["0", "FROZEN", "WALL"].map(String::from))),
        ..query.clone()
    };
    let cadv = pack(&drawing, &without_frame);
    assert_eq!(segs_on(&cadv, 1), [[10.0, 35.0, 40.0, 35.0]]);
    assert_eq!(segs_on(&cadv, 3), wall);
    assert!(segs_on(&cadv, 2).is_empty());

    // A viewport that is off keeps its frame and shows nothing of Model Space.
    drawing.layouts[0].viewports[0].active = false;
    let cadv = pack(&drawing, &query);
    assert_eq!(segs_on(&cadv, 2), border);
    assert!(segs_on(&cadv, 3).is_empty() && segs_on(&cadv, 1).is_empty());
    assert_eq!((cadv.fills.len(), cadv.texts.len()), (1, 1));
}

#[test]
fn cadv_layout_keeps_paper_entities_drawn_after_model_even_with_matching_style() {
    let red = Rgba::rgb(0xFF, 0x00, 0x00);
    let green = Rgba::rgb(0x00, 0xFF, 0x00);
    let rect = |x0, y0, x1, y1| HatchLoop {
        is_external: true,
        is_outermost: true,
        polyline: Some(
            vec![
                (Point::new(x0, y0), 0.0),
                (Point::new(x1, y0), 0.0),
                (Point::new(x1, y1), 0.0),
                (Point::new(x0, y1), 0.0),
            ]
            .into(),
        ),
        edges: Vec::new().into(),
        closed: true,
    };
    let on = |layer: &str, color: Rgba| RawStyle {
        layer: SmolStr::new(layer),
        color: ColorSpec::Fixed(color),
        ..Default::default()
    };
    let mut drawing = drawing_of(&[("A", true), ("B", true), ("VP", true)], Vec::new());
    // Model Space: red A line + fill + text first, then green B line + fill + text.
    drawing.entities = vec![
        CadEntity {
            handle: 1,
            style: on("A", red),
            visible: true,
            kind: EntityKind::Line {
                a: Point::new(32.0, 35.0),
                b: Point::new(42.0, 35.0),
            },
        },
        CadEntity {
            handle: 2,
            style: on("B", green),
            visible: true,
            kind: EntityKind::Line {
                a: Point::new(35.0, 50.0),
                b: Point::new(65.0, 50.0),
            },
        },
        CadEntity {
            handle: 3,
            style: on("B", green),
            visible: true,
            kind: EntityKind::Hatch {
                style: HatchStyle::Normal,
                loops: vec![rect(40.0, 45.0, 60.0, 55.0)].into(),
                solid: true,
                pattern: SmolStr::new("SOLID"),
                acadrust_area: None,
                pattern_lines: Box::default(),
                ocs: cad::spatial::Affine2d::IDENTITY,
            },
        },
        CadEntity {
            handle: 4,
            style: on("B", green),
            visible: true,
            kind: EntityKind::Text {
                pos: Point::new(45.0, 50.0),
                height: 4.0,
                rotation: 0.0,
                align: TextAlign::default(),
                content: SmolStr::new("MODEL"),
                is_mtext: false,
                text_style: None,
            },
        },
    ];
    // Paper Space: red A line + fill + text overlapping the green Model Space geometry.
    drawing.layouts = vec![LayoutSpace {
        name: SmolStr::new("Sheet"),
        tab_order: 1,
        viewports: vec![LayoutViewport {
            clip_polygon: None,
            view_center: Point::ZERO,
            view_height: 1.,
            scale: 1.,
            twist_deg: 0.,
            locked: false,
            handle: 10,
            style: RawStyle {
                layer: SmolStr::new("VP"),
                ..Default::default()
            },
            visible: true,
            clip_rect: Aabb::new(30.0, 30.0, 70.0, 70.0),
            model_to_paper: Affine2d::IDENTITY,
            frozen_layers: Vec::new(),
            active: true,
        }],
        entities: vec![
            CadEntity {
                handle: 52,
                style: on("A", red),
                visible: true,
                kind: EntityKind::Line {
                    a: Point::new(40.0, 50.0),
                    b: Point::new(60.0, 50.0),
                },
            },
            CadEntity {
                handle: 53,
                style: on("A", red),
                visible: true,
                kind: EntityKind::Hatch {
                    style: HatchStyle::Normal,
                    loops: vec![rect(42.0, 46.0, 58.0, 54.0)].into(),
                    solid: true,
                    pattern: SmolStr::new("SOLID"),
                    acadrust_area: None,
                    pattern_lines: Box::default(),
                    ocs: cad::spatial::Affine2d::IDENTITY,
                },
            },
            CadEntity {
                handle: 54,
                style: on("A", red),
                visible: true,
                kind: EntityKind::Text {
                    pos: Point::new(45.0, 50.0),
                    height: 4.0,
                    rotation: 0.0,
                    align: TextAlign::default(),
                    content: SmolStr::new("PAPER"),
                    is_mtext: false,
                    text_style: None,
                },
            },
        ],
        ..Default::default()
    }];
    index_drawing(&mut drawing);
    let q = ViewportQuery {
        view: Aabb::new(0.0, 0.0, 100.0, 100.0),
        px_w: 1000,
        px_h: 1000,
        visible_layers: None,
        overscan: 1.0,
        plot_style: Default::default(),
    };
    let cadv = parse(&pack_layout_viewport_cadv(
        &drawing,
        &drawing.layouts[0],
        &q,
    ));
    // Every segment from Paper Space (layer 0, red) must come strictly after Model Space (layer 1,
    // green) and the viewport frame (layer 2, VP), never merged back into Model's red style bucket.
    // paper_style_start must separate all Model+Frame styles (< split) from all Paper styles (>= split)
    // so the canvas draws Paper Space hatches on top of Model Space lines and texts.
    let split = cadv.paper_style_start;
    assert!(
        split > 0 && (split as usize) < cadv.styles.len(),
        "expected paper_style_start inside 1..{}; got {split}",
        cadv.styles.len()
    );
    let seg_layers: Vec<u16> = cadv
        .segs
        .iter()
        .map(|&(_, id)| cadv.styles[id as usize].layer_id)
        .collect();
    let last_model_green = seg_layers.iter().rposition(|&l| l == 1).unwrap();
    let last_frame = seg_layers.iter().rposition(|&l| l == 2).unwrap();
    let first_paper_red = seg_layers
        .iter()
        .enumerate()
        .find(|&(i, &l)| i > last_model_green && l == 0)
        .map(|(i, _)| i)
        .unwrap();
    assert!(
        first_paper_red > last_frame && last_frame > last_model_green,
        "expected model ({last_model_green}) < frame ({last_frame}) < paper ({first_paper_red}); seg_layers={seg_layers:?}"
    );
    assert!(
        cadv.segs[..first_paper_red]
            .iter()
            .all(|&(_, id)| id < split)
    );
    assert!(
        cadv.segs[first_paper_red..]
            .iter()
            .all(|&(_, id)| id >= split)
    );
    // Paper fill and text have style_id >= split while Model fill and text have style_id < split.
    assert!(cadv.fills[0].0 < split && cadv.fills[1].0 >= split);
    assert!(cadv.texts[0].style_id < split && cadv.texts[1].style_id >= split);
    let fill_layers: Vec<u16> = cadv
        .fills
        .iter()
        .map(|&(id, _)| cadv.styles[id as usize].layer_id)
        .collect();
    assert_eq!(fill_layers, [1, 0]);
    let text_labels: Vec<&str> = cadv.texts.iter().map(|t| t.content.as_str()).collect();
    assert_eq!(text_labels, ["MODEL", "PAPER"]);
}

#[test]
fn cadv_turns_mirrored_text_readable_in_place() {
    let mut drawing = drawing_of(&[("0", true)], Vec::new());
    drawing.blocks.push(cad::model::BlockDef {
        name: SmolStr::new("MIRRORED"),
        entities: vec![CadEntity {
            handle: 1,
            style: RawStyle::default(),
            visible: true,
            kind: EntityKind::Text {
                pos: Point::new(-50.0, 50.0),
                height: 5.0,
                rotation: 0.0,
                align: TextAlign::default(),
                content: SmolStr::new("P1"),
                is_mtext: false,
                text_style: None,
            },
        }],
        ..Default::default()
    });
    drawing.entities.push(CadEntity {
        handle: 2,
        style: RawStyle::default(),
        visible: true,
        kind: EntityKind::Insert {
            block_idx: 0,
            origin: Point::ZERO,
            sx: -1.0,
            sy: 1.0,
            rotation: 0.0,
            ocs: Affine2d::IDENTITY,
            cols: 1,
            rows: 1,
            col_spacing: 0.0,
            row_spacing: 0.0,
        },
    });
    index_drawing(&mut drawing);
    let query = query(Aabb::new(0.0, 0.0, 100.0, 100.0));
    let cadv = parse(&pack_drawing_viewport_cadv(&drawing, &query));
    let label = &cadv.texts[0];
    assert_eq!((label.x, label.y, label.height), (50.0, 50.0, 5.0));
    assert_eq!(label.rot_rad, 0.0);
    assert_eq!(
        label.align_flags, 2,
        "left-aligned text now ends at its anchor"
    );
}

#[test]
fn cadv_diff_marks_the_mode_and_every_status() {
    let query = query(Aabb::new(0.0, 0.0, 100.0, 100.0));
    let cadv = parse(&pack_diff_viewport_cadv(&diff_report(), &query));
    assert_eq!(cadv.flags & 1, 1);
    let states_at = |y: f32| -> Vec<(u8, u32)> {
        let on_line = cadv.segs.iter().filter(|(xy, _)| xy[1] == y);
        on_line
            .map(|&(_, id)| &cadv.styles[id as usize])
            .map(|s| (s.diff_state, s.rgba))
            .collect()
    };
    assert_eq!(states_at(10.0), [(0, 0x9CA3AF8C)]);
    assert_eq!(states_at(20.0), [(1, 0x2563EBFF)]);
    assert_eq!(states_at(30.0), [(2, 0xDC2626FF)]);
    assert_eq!(states_at(40.0), [(3, 0xD97706FF)]);
    assert_eq!(states_at(50.0), [(4, 0x7C3AEDFF)]);
    assert_eq!(
        states_at(60.0),
        [(3, 0xDC26265A)],
        "old place of the modified line"
    );
    assert_eq!(
        states_at(70.0),
        [(2, 0xDC2626FF), (1, 0x2563EBFF)],
        "added on top"
    );
    assert!(cadv.styles.iter().all(|s| s.layer_id == 0));

    let no_layers = ViewportQuery {
        visible_layers: Some(HashSet::new()),
        ..query
    };
    assert_eq!(
        pack_diff_viewport_cadv(&diff_report(), &no_layers).len(),
        48
    );
}

//! M2 vector PDF regressions: page specs, real drawings, even-odd hatches, and Diff overlays.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use cad::diff::{DiffCluster, DiffItem, DiffLeaf, DiffReport, DiffStatus, DiffSummary};
use cad::load::load_drawing;
use cad::model::{
    CadEntity, ColorSpec, Drawing, EffectiveStyle, EntityKind, HatchLoop, HatchStyle, InfiniteLine,
    LeafKey, RawStyle, ResolvedLineType, Rgba, TextAlign, Unit,
};
use cad::pdf::{
    Orientation, PageFit, PaperSize, PdfOptions, diff_pdf_bytes, drawing_pdf_bytes,
    layout_pdf_bytes, write_diff_pdf, write_drawing_pdf,
};
use cad::report::ReportLang;
use cad::spatial::{Aabb, Affine2d, Point, index_drawing};
use smol_str::SmolStr;

const KOREAN: &str = "교각 균열 변경 검토도";

/// Export to a per-test file, check the PDF envelope, and return the bytes.
fn export(name: &str, write: impl FnOnce(&Path) -> anyhow::Result<()>) -> Vec<u8> {
    let dst = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("m2_{name}.pdf"));
    write(&dst).unwrap();
    let bytes = std::fs::read(&dst).unwrap();
    assert!(bytes.starts_with(b"%PDF-"), "{name}: missing PDF header");
    assert!(
        bytes.trim_ascii_end().ends_with(b"%%EOF"),
        "{name}: missing EOF marker"
    );
    bytes
}

fn export_drawing(name: &str, drawing: &Drawing) -> Vec<u8> {
    export(name, |dst| {
        write_drawing_pdf(drawing, &PdfOptions::default(), dst)
    })
}

/// Whitespace-separated operands and operators of the decompressed page content stream.
fn page_tokens(pdf: &[u8]) -> Vec<String> {
    let marker = b"stream\n";
    let mut rest = pdf;
    while let Some(at) = rest.windows(marker.len()).position(|w| w == marker) {
        rest = &rest[at + marker.len()..];
        // 0x78 opens a zlib stream; page content starts by saving the graphics state, to flip to
        // a top-left origin or to clip.
        if rest.first() == Some(&0x78) {
            let data = inflate(&rest[2..]);
            if data.starts_with(b"q ") {
                let content = String::from_utf8_lossy(&data).into_owned();
                return content.split_whitespace().map(str::to_owned).collect();
            }
        }
    }
    panic!("no page content stream found");
}

fn count_op(tokens: &[String], op: &str) -> usize {
    tokens.iter().filter(|t| *t == op).count()
}

/// Stroke colors in drawing order.
fn stroke_colors(tokens: &[String]) -> Vec<[u8; 3]> {
    let channel = |t: &String| (t.parse::<f64>().unwrap() * 255.0).round() as u8;
    tokens
        .windows(4)
        .filter(|w| w[3] == "RG")
        .map(|w| [channel(&w[0]), channel(&w[1]), channel(&w[2])])
        .collect()
}

fn drawing_of(entities: Vec<EntityKind>) -> Drawing {
    let mut drawing = Drawing::empty(PathBuf::from("synthetic.dxf"), Unit::Millimeters, false);
    drawing.entities = entities
        .into_iter()
        .zip(1..)
        .map(|(kind, handle)| CadEntity {
            handle,
            style: RawStyle {
                color: ColorSpec::Fixed(Rgba::WHITE),
                ..RawStyle::default()
            },
            visible: true,
            kind,
        })
        .collect();
    index_drawing(&mut drawing);
    drawing
}

fn line(x0: f64, y0: f64, x1: f64, y1: f64) -> EntityKind {
    EntityKind::Line {
        a: Point::new(x0, y0),
        b: Point::new(x1, y1),
    }
}

fn text(content: &str, x: f64, y: f64, rotation: f64) -> EntityKind {
    EntityKind::Text {
        pos: Point::new(x, y),
        height: 5.0,
        rotation,
        align: TextAlign {
            h_align: 1,
            v_align: 2,
        },
        content: SmolStr::new(content),
        is_mtext: true,
        text_style: None,
    }
}

fn square_hatch(style: HatchStyle, half_sizes: &[f64]) -> EntityKind {
    let loops = half_sizes
        .iter()
        .map(|&r| HatchLoop {
            is_external: true,
            is_outermost: false,
            polyline: Some(
                [(-r, -r), (r, -r), (r, r), (-r, r)]
                    .map(|(x, y)| (Point::new(x, y), 0.0))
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

#[test]
fn page_fit_parses_paper_and_custom_sizes() {
    let paper = |size, orientation| PageFit::Paper { size, orientation };
    let parse = |spec: &str| PageFit::parse(spec).unwrap();
    assert_eq!(parse("a4"), paper(PaperSize::A4, Orientation::Auto));
    assert_eq!(
        parse("A3:portrait"),
        paper(PaperSize::A3, Orientation::Portrait)
    );
    assert_eq!(
        parse("letter:landscape"),
        paper(PaperSize::Letter, Orientation::Landscape)
    );
    assert_eq!(
        parse("500x300mm"),
        PageFit::CustomMm {
            width_mm: 500.0,
            height_mm: 300.0
        }
    );
    for bad in [
        "",
        "a5",
        "a4:",
        "a4:sideways",
        "500x300",
        "0x300mm",
        "-5x300mm",
        "500xmm",
        "nanx300mm",
        "infx300mm",
        "500x300x2mm",
    ] {
        assert!(PageFit::parse(bad).is_err(), "{bad:?} must be rejected");
    }
}

#[test]
fn page_fit_sizes_follow_content_aspect() {
    let close = |(w, h): (f32, f32), (ew, eh): (f32, f32)| {
        assert!(
            (w - ew).abs() < 0.01 && (h - eh).abs() < 0.01,
            "{w}x{h} != {ew}x{eh}"
        );
    };
    let size = |spec: &str, aspect| PageFit::parse(spec).unwrap().size_pt(aspect);
    close(size("a4", 1.0), (841.89, 595.276));
    close(size("a4", 0.99), (595.276, 841.89));
    close(size("a3:portrait", 3.0), (841.89, 1190.551));
    close(size("letter:landscape", 0.2), (792.0, 612.0));
    close(size("254x127mm", 0.2), (720.0, 360.0));
}

#[test]
fn bridge_pier_exports_vector_pdf() {
    let drawing = load_drawing(Path::new("fixtures/local/sample-bridge-pier.dxf"), None).unwrap();
    let pdf = export_drawing("bridge_pier", &drawing);
    assert!(pdf.len() > 2_000, "only {} bytes", pdf.len());
    assert!(count_op(&page_tokens(&pdf), "S") > 1);
}

#[test]
fn ground_dwg_exports_within_three_seconds() {
    let drawing = load_drawing(Path::new("fixtures/open/contoso-cc0/Ground.dwg"), None).unwrap();
    let start = Instant::now();
    let pdf = export_drawing("ground", &drawing);
    let elapsed = start.elapsed();
    assert!(pdf.len() > 50_000, "only {} bytes", pdf.len());
    assert!(elapsed < Duration::from_secs(3), "took {elapsed:?}");
}

#[test]
fn hatches_fill_with_even_odd_rule() {
    let drawing = load_drawing(Path::new("fixtures/open/ezdxf-mit/hatches_1.dxf"), None).unwrap();
    let tokens = page_tokens(&export_drawing("hatches_1", &drawing));
    let hatches = drawing
        .entities
        .iter()
        .filter(|e| matches!(e.kind, EntityKind::Hatch { .. }))
        .count();
    assert!(hatches > 0);
    assert_eq!(count_op(&tokens, "f*"), hatches);
    assert_eq!(count_op(&tokens, "f"), 0, "no hatch may use non-zero fill");
}

#[test]
fn hatch_style_selects_the_filled_loops() {
    let contours = |style| {
        let drawing = drawing_of(vec![square_hatch(style, &[30.0, 20.0, 10.0])]);
        let tokens = page_tokens(&export_drawing(&format!("hatch_{style:?}"), &drawing));
        let fill = tokens.iter().position(|t| t == "f*").unwrap();
        count_op(&tokens[..fill], "m")
    };
    assert_eq!(contours(HatchStyle::Normal), 3);
    assert_eq!(contours(HatchStyle::Outer), 2);
    assert_eq!(contours(HatchStyle::Ignore), 1);
}

#[test]
fn equal_styles_share_one_stroked_path() {
    let few = drawing_of(
        (0..2)
            .map(|i| line(0.0, i.into(), 90.0, i.into()))
            .collect(),
    );
    let many = drawing_of(
        (0..500)
            .map(|i| line(0.0, i.into(), 90.0, i.into()))
            .collect(),
    );
    let strokes = |name, d| count_op(&page_tokens(&export_drawing(name, d)), "S");
    assert_eq!(strokes("few", &few), strokes("many", &many));
}

#[test]
fn drawing_is_scaled_uniformly_with_y_up() {
    // An L: 200 along +X from the origin, then 100 along +Y.
    let drawing = drawing_of(vec![EntityKind::Polyline {
        verts: [(0.0, 0.0), (200.0, 0.0), (200.0, 100.0)]
            .map(|(x, y)| (Point::new(x, y), 0.0))
            .into(),
        closed: false,
        plinegen: false,
        constant_width: 0.0,
        widths: Box::default(),
    }]);
    let tokens = page_tokens(&export_drawing("orientation", &drawing));
    let pts: Vec<(f64, f64)> = tokens
        .windows(3)
        .filter(|w| w[2] == "m" || w[2] == "l")
        .map(|w| (w[0].parse().unwrap(), w[1].parse().unwrap()))
        .collect();
    let [(x0, y0), (x1, y1), (x2, y2), ..] = pts[..] else {
        panic!("expected three path points, got {pts:?}");
    };
    // Path coordinates are in krilla's top-left page space, where up is smaller y.
    assert!(x1 > x0 && (y1 - y0).abs() < 0.01 && (x2 - x1).abs() < 0.01);
    assert!(y2 < y1, "+Y must point up on the page");
    assert!(((x1 - x0) / (y1 - y2) - 2.0).abs() < 1e-3, "aspect ratio");
}

#[test]
fn xlines_and_rays_end_at_the_bounds_of_what_is_printed() {
    // A corner from (0, 0) to (100, 100), an XLINE along y = 25, and a RAY up from (50, 50).
    let mut drawing = drawing_of(vec![
        line(0.0, 0.0, 100.0, 0.0),
        line(100.0, 0.0, 100.0, 100.0),
    ]);
    let infinite = |handle, origin: (f64, f64), dir: (f64, f64), infinite_both| InfiniteLine {
        handle,
        style: RawStyle::default(),
        visible: true,
        origin: Point::new(origin.0, origin.1),
        dir: Point::new(dir.0, dir.1),
        infinite_both,
    };
    drawing.infinite_entities = vec![
        infinite(8, (30.0, 25.0), (1.0, 0.0), true),
        infinite(9, (50.0, 50.0), (0.0, 1.0), false),
    ];
    index_drawing(&mut drawing);
    assert_eq!(drawing.world_bbox, Some(Aabb::new(0.0, 0.0, 100.0, 100.0)));
    let tokens = page_tokens(&export_drawing("infinite", &drawing));
    let pts: Vec<(f64, f64)> = tokens
        .windows(3)
        .filter(|w| w[2] == "m" || w[2] == "l")
        .map(|w| (w[0].parse().unwrap(), w[1].parse().unwrap()))
        .collect();
    // They are drawn first, below everything else, and the corner after them.
    let [left, right, from, to, origin, _, _, top, ..] = pts[..] else {
        panic!("expected 4 lines, got {pts:?}");
    };
    let is_near =
        |a: (f64, f64), b: (f64, f64)| (a.0 - b.0).abs() < 0.01 && (a.1 - b.1).abs() < 0.01;
    let (width, height) = (top.0 - origin.0, origin.1 - top.1);
    let y25 = origin.1 - 0.25 * height;
    assert!(
        is_near(left, (origin.0, y25)) && is_near(right, (top.0, y25)),
        "{pts:?}"
    );
    let middle = (origin.0 + 0.5 * width, origin.1 - 0.5 * height);
    assert!(
        is_near(from, middle) && is_near(to, (middle.0, top.1)),
        "{pts:?}"
    );
}

#[test]
fn white_prints_as_dark_ink_on_paper() {
    let mut drawing = drawing_of(vec![line(0.0, 0.0, 100.0, 50.0), line(0.0, 9.0, 9.0, 9.0)]);
    drawing.entities[1].style.color = ColorSpec::Fixed(Rgba::rgb(255, 0, 0));
    let colors = stroke_colors(&page_tokens(&export_drawing("white_ink", &drawing)));
    assert_eq!(colors[..2], [[0x11, 0x18, 0x27], [255, 0, 0]]);
    assert!(!colors.contains(&[255; 3]), "white is invisible on paper");
}

#[test]
fn bright_hues_print_darker_and_stay_apart() {
    let colors = [
        Rgba::rgb(0, 255, 255),
        Rgba::rgb(200, 200, 200),
        Rgba::rgb(255, 255, 0),
        Rgba::rgb(0, 0, 255),
    ];
    let lines = (0..4).map(|i| line(0.0, f64::from(i), 100.0, f64::from(i) + 50.0));
    let mut drawing = drawing_of(lines.collect());
    for (entity, color) in drawing.entities.iter_mut().zip(colors) {
        entity.style.color = ColorSpec::Fixed(color);
    }
    let printed = stroke_colors(&page_tokens(&export_drawing("paper_ink", &drawing)));
    // Strokes are written in the order of their color: blue as it is, cyan, grey as ink, yellow.
    assert_eq!(
        printed[..4],
        [
            [0, 0, 255],
            [0, 159, 159],
            [0x11, 0x18, 0x27],
            [135, 135, 0]
        ]
    );
}

#[test]
fn pdf_labels_are_english_unless_korean_is_asked_for() {
    assert_eq!(PdfOptions::default().lang, ReportLang::En);
    let with = |lang| PdfOptions {
        lang,
        ..PdfOptions::default()
    };
    let drawing = drawing_of(vec![line(0.0, 0.0, 100.0, 50.0)]);
    let page = |opts: &PdfOptions| page_tokens(&drawing_pdf_bytes(&drawing, opts).unwrap());
    assert_eq!(page(&PdfOptions::default()), page(&with(ReportLang::En)));
    assert_ne!(page(&with(ReportLang::Ko)), page(&with(ReportLang::En)));
    let diff = |opts: &PdfOptions| page_tokens(&diff_pdf_bytes(&diff_report(), opts).unwrap());
    assert_eq!(diff(&PdfOptions::default()), diff(&with(ReportLang::En)));
    assert_ne!(diff(&with(ReportLang::Ko)), diff(&with(ReportLang::En)));
}

#[test]
fn layouts_export_with_model_space_clipped_to_their_viewports() {
    let page = |path: &str, layout: &str| {
        let drawing = load_drawing(Path::new(path), None).unwrap();
        let layout = drawing.layout_by_name(layout).unwrap();
        let pdf = layout_pdf_bytes(&drawing, layout, &PdfOptions::default()).unwrap();
        assert!(pdf.starts_with(b"%PDF-") && pdf.trim_ascii_end().ends_with(b"%%EOF"));
        let model = drawing_pdf_bytes(&drawing, &PdfOptions::default()).unwrap();
        assert_ne!(page_tokens(&pdf), page_tokens(&model), "{path}");
        page_tokens(&pdf)
    };
    // A title block drawn on the sheet itself: nothing is clipped.
    let title_block = page("fixtures/local/demo-sheets/A-101_1F.dxf", "A1-101");
    assert!(count_op(&title_block, "S") > 1);
    assert_eq!(count_op(&title_block, "W"), 0);
    // One window onto Model Space: its content is drawn inside one clip path.
    let window = page(
        "fixtures/open/acadsharp-mit/sample_AC1032_ascii.dxf",
        "Layout1",
    );
    assert!(count_op(&window, "S") > 1);
    assert_eq!(count_op(&window, "W"), 1);
}

#[test]
fn empty_and_degenerate_drawings_export() {
    export_drawing("empty", &drawing_of(Vec::new()));
    export_drawing("horizontal", &drawing_of(vec![line(5.0, 5.0, 90.0, 5.0)]));
    export_drawing("point", &drawing_of(vec![line(5.0, 5.0, 5.0, 5.0)]));
    let tiny = PdfOptions {
        fit: PageFit::parse("20x10mm").unwrap(),
        title: Some(KOREAN.into()),
        ..PdfOptions::default()
    };
    export("tiny_page", |dst| {
        write_drawing_pdf(&drawing_of(vec![line(0.0, 0.0, 9.0, 9.0)]), &tiny, dst)
    });
}

fn leaf(kind: EntityKind, linetype: ResolvedLineType) -> DiffLeaf {
    let world_bbox = cad::geom::entity_bbox(&kind, Affine2d::IDENTITY).unwrap();
    DiffLeaf {
        key: LeafKey {
            instance_path: Vec::new(),
            handle: 1,
        },
        kind,
        xform: Affine2d::IDENTITY,
        style: EffectiveStyle {
            layer: SmolStr::new("교각"),
            rgba: Rgba::WHITE,
            aci: None,
            lineweight_mm: 0.25,
            linetype,
            visible: true,
            linetype_name: None,
            linetype_id: None,
            linetype_scale: 1.0,
            plot_style: None,
        },
        world_bbox,
    }
}

fn diff_report() -> DiffReport {
    use DiffStatus::{Added, LayerChanged, Modified, Removed, Unchanged};
    let solid = |kind| Some(leaf(kind, ResolvedLineType::Solid));
    let item = |status, old, new| DiffItem { status, old, new };
    let arc = EntityKind::Polyline {
        verts: Box::new([(Point::new(20.0, 20.0), 1.0), (Point::new(60.0, 20.0), 1.0)]),
        closed: true,
        plinegen: false,
        constant_width: 0.0,
        widths: Box::default(),
    };
    let items = vec![
        // Listed top to bottom: the exporter must reorder them.
        item(Added, None, solid(line(0.0, 50.0, 100.0, 50.0))),
        item(Added, None, solid(text(KOREAN, 50.0, 80.0, 0.0))),
        item(
            Added,
            None,
            solid(square_hatch(HatchStyle::Normal, &[9.0, 4.0])),
        ),
        item(Removed, solid(arc), None),
        item(
            Modified,
            solid(line(0.0, 60.0, 100.0, 60.0)),
            Some(leaf(line(0.0, 61.0, 100.0, 64.0), ResolvedLineType::Center)),
        ),
        item(
            LayerChanged,
            solid(line(0.0, 0.0, 0.0, 100.0)),
            solid(line(0.0, 0.0, 0.0, 100.0)),
        ),
        item(
            Unchanged,
            solid(line(0.0, 0.0, 100.0, 0.0)),
            solid(line(0.0, 0.0, 100.0, 0.0)),
        ),
    ];
    DiffReport {
        old_file: "도면/교각_v1.dwg".into(),
        new_file: "도면/교각_v2.dwg".into(),
        unit: Unit::Millimeters,
        tol: 1.0,
        world_bbox: Some(Aabb::new(-9.0, -9.0, 100.0, 100.0)),
        summary: DiffSummary {
            unchanged: 1,
            added: 3,
            removed: 1,
            modified: 1,
            layer_changed: 1,
        },
        by_layer: BTreeMap::new(),
        clusters: vec![DiffCluster {
            id: 1,
            min_x: 0.0,
            min_y: 45.0,
            max_x: 100.0,
            max_y: 90.0,
            item_count: 4,
            added: 3,
            removed: 0,
            modified: 1,
            layer_changed: 0,
        }],
        items,
        text_changes: Vec::new(),
    }
}

#[test]
fn diff_draws_every_status_in_z_order_with_korean_text() {
    let opts = PdfOptions {
        fit: PageFit::parse("a4:landscape").unwrap(),
        title: Some(KOREAN.into()),
        ..PdfOptions::default()
    };
    let pdf = export("diff", |dst| write_diff_pdf(&diff_report(), &opts, dst));
    let tokens = page_tokens(&pdf);
    let [unchanged, layer_changed, old, modified, removed, added] = [
        [0x9C, 0xA3, 0xAF],
        [0x7C, 0x3A, 0xED],
        [0xDC, 0x26, 0x26],
        [0xD9, 0x77, 0x06],
        [0xDC, 0x26, 0x26],
        [0x25, 0x63, 0xEB],
    ];
    assert_eq!(
        stroke_colors(&tokens)[..6],
        [unchanged, layer_changed, old, modified, removed, added]
    );
    assert_eq!(count_op(&tokens, "f*"), 1);
    // The center-line entity alone: a revision cloud is a solid line.
    assert_eq!(count_op(&tokens, "d"), 1);
}

#[test]
fn diff_callouts_stay_inside_outer_sheet_border() {
    let old = load_drawing(Path::new("fixtures/local/demo-office-rev1.dxf"), None).unwrap();
    let new = load_drawing(Path::new("fixtures/local/demo-office-rev2.dxf"), None).unwrap();
    let report = cad::diff::diff_drawings(&old, &new, cad::diff::DiffOptions::default());
    let pdf = cad::pdf::diff_pdf_bytes(&report, &PdfOptions::default()).unwrap();
    let tokens = page_tokens(&pdf);
    let (page_w, page_h) = PageFit::default().size_pt(2.0);
    let margin = 10.0 * (72.0 / 25.4);
    let (max_x, max_y) = (f64::from(page_w) - margin, f64::from(page_h) - margin);
    let number = |i: usize| tokens[i].parse::<f64>().unwrap();

    // Every other curve is flattened, so a path of Bezier curves is a revision cloud: its start,
    // and the two control points and the end of each scallop.
    let mut clouds: Vec<(Point, Vec<[Point; 3]>)> = Vec::new();
    for (i, token) in tokens.iter().enumerate() {
        let point = |back: usize| Point::new(number(i - back), number(i - back + 1));
        match token.as_str() {
            "m" => clouds.push((point(2), Vec::new())),
            "c" => {
                let scallops = &mut clouds.last_mut().unwrap().1;
                scallops.push([point(6), point(4), point(2)]);
            }
            _ => {}
        }
    }
    clouds.retain(|(_, scallops)| !scallops.is_empty());
    assert!(!report.clusters.is_empty());
    assert_eq!(clouds.len(), report.clusters.len().min(20));

    for (start, scallops) in &clouds {
        // One scallop or more on each of the four edges.
        assert!(scallops.len() >= 4, "{scallops:?}");
        let ends = Aabb::from_points(scallops.iter().map(|s| s[2])).unwrap();
        let mut from = *start;
        for &[c1, c2, end] in scallops {
            for p in [c1, c2, end] {
                assert!(
                    p.x > margin && p.x < max_x && p.y > margin && p.y < max_y,
                    "cloud point {p:?} escaped outer border [{margin}, {max_x}] x [{margin}, {max_y}]"
                );
            }
            // A scallop spans 8 pt at most, and bulges out of the box its ends lie on.
            assert!(from.dist(end) <= 8.0 + 1e-3, "{from:?} {end:?}");
            for c in [c1, c2] {
                let is_outside =
                    c.x < ends.min_x || c.x > ends.max_x || c.y < ends.min_y || c.y > ends.max_y;
                assert!(is_outside, "control point {c:?} inside {ends:?}");
            }
            from = end;
        }
        // The cloud closes on its start.
        assert!(from.dist(*start) < 1e-2, "{from:?} {start:?}");
    }
}

#[test]
fn empty_diff_exports_title_block_only() {
    let mut report = diff_report();
    report.items.clear();
    report.clusters.clear();
    report.world_bbox = None;
    export("diff_empty", |dst| {
        write_diff_pdf(&report, &PdfOptions::default(), dst)
    });
}

/// Fonts are found per process, so this test runs itself again with an empty font directory.
#[cfg(target_os = "linux")]
#[test]
fn exports_without_any_installed_font() {
    const CHILD: &str = "CAD_TEST_NO_FONTS";
    if std::env::var_os(CHILD).is_some() {
        let pdf = export("no_fonts", |dst| {
            write_diff_pdf(&diff_report(), &PdfOptions::default(), dst)
        });
        let tokens = page_tokens(&pdf);
        assert_eq!(count_op(&tokens, "Tf"), 0, "a font was still found");
        assert_eq!(count_op(&tokens, "f*"), 1);
        return;
    }
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("m2_no_fonts");
    std::fs::create_dir_all(&dir).unwrap();
    let config = dir.join("fonts.conf");
    let xml = format!(
        "<?xml version=\"1.0\"?><fontconfig><dir>{}</dir></fontconfig>",
        dir.display()
    );
    std::fs::write(&config, xml).unwrap();
    let child = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "exports_without_any_installed_font"])
        .env(CHILD, "1")
        .env("FONTCONFIG_FILE", &config)
        .output()
        .unwrap();
    assert!(
        child.status.success(),
        "{}",
        String::from_utf8_lossy(&child.stdout)
    );
}

/// Minimal RFC 1951 decoder, enough to read back the exporter's own streams.
fn inflate(data: &[u8]) -> Vec<u8> {
    const LEN_BASE: [usize; 29] = [
        3, 4, 5, 6, 7, 8, 9, 10, 11, 13, 15, 17, 19, 23, 27, 31, 35, 43, 51, 59, 67, 83, 99, 115,
        131, 163, 195, 227, 258,
    ];
    const LEN_EXTRA: [u32; 29] = [
        0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 3, 4, 4, 4, 4, 5, 5, 5, 5, 0,
    ];
    const ORDER: [usize; 19] = [
        16, 17, 18, 0, 8, 7, 9, 6, 10, 5, 11, 4, 12, 3, 13, 2, 14, 1, 15,
    ];
    struct Bits<'a>(&'a [u8], usize);
    impl Bits<'_> {
        fn take(&mut self, n: u32) -> usize {
            (0..n).fold(0, |acc, i| {
                let bit = (self.0[self.1 / 8] >> (self.1 % 8)) & 1;
                self.1 += 1;
                acc | (usize::from(bit) << i)
            })
        }
        fn symbol(&mut self, (counts, symbols): &(Vec<usize>, Vec<usize>)) -> usize {
            let (mut code, mut first, mut index) = (0, 0, 0);
            for &count in &counts[1..] {
                code |= self.take(1);
                if code < first + count {
                    return symbols[index + code - first];
                }
                index += count;
                first = (first + count) << 1;
                code <<= 1;
            }
            panic!("invalid Huffman code");
        }
    }
    fn table(lengths: &[usize]) -> (Vec<usize>, Vec<usize>) {
        let mut counts = vec![0; 16];
        lengths.iter().for_each(|&l| counts[l] += 1);
        counts[0] = 0;
        let mut symbols: Vec<usize> = (0..lengths.len()).filter(|&s| lengths[s] > 0).collect();
        symbols.sort_by_key(|&s| lengths[s]);
        (counts, symbols)
    }

    let mut bits = Bits(data, 0);
    let mut out = Vec::new();
    loop {
        let is_last = bits.take(1) == 1;
        let (literals, distances) = match bits.take(2) {
            0 => {
                let at = bits.1.div_ceil(8);
                let len = usize::from(u16::from_le_bytes([data[at], data[at + 1]]));
                out.extend_from_slice(&data[at + 4..][..len]);
                bits.1 = (at + 4 + len) * 8;
                if is_last {
                    return out;
                }
                continue;
            }
            1 => {
                let mut lengths = vec![8; 144];
                lengths.extend([9; 112]);
                lengths.extend([7; 24]);
                lengths.extend([8; 8]);
                (table(&lengths), table(&[5; 30]))
            }
            _ => {
                let (literals, distances) = (bits.take(5) + 257, bits.take(5) + 1);
                let mut code_lengths = [0; 19];
                for &slot in &ORDER[..bits.take(4) + 4] {
                    code_lengths[slot] = bits.take(3);
                }
                let codes = table(&code_lengths);
                let mut lengths: Vec<usize> = Vec::new();
                while lengths.len() < literals + distances {
                    let (value, times) = match bits.symbol(&codes) {
                        16 => (*lengths.last().unwrap(), 3 + bits.take(2)),
                        17 => (0, 3 + bits.take(3)),
                        18 => (0, 11 + bits.take(7)),
                        length => (length, 1),
                    };
                    lengths.extend(std::iter::repeat_n(value, times));
                }
                (table(&lengths[..literals]), table(&lengths[literals..]))
            }
        };
        loop {
            match bits.symbol(&literals) {
                byte @ 0..256 => out.push(byte as u8),
                256 => break,
                symbol => {
                    let len = LEN_BASE[symbol - 257] + bits.take(LEN_EXTRA[symbol - 257]);
                    let code = bits.symbol(&distances);
                    let extra = (code as u32 / 2).saturating_sub(1);
                    let base = if code < 4 {
                        code + 1
                    } else {
                        ((2 + code % 2) << extra) + 1
                    };
                    let distance = base + bits.take(extra);
                    for _ in 0..len {
                        out.push(out[out.len() - distance]);
                    }
                }
            }
        }
        if is_last {
            return out;
        }
    }
}

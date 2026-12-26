//! v0.18 Stage 3A fidelity across PNG, PDF, SVG, and `CADV`: hatch patterns drawn as their lines,
//! custom linetypes drawn as their dashes, polyline widths drawn as ribbons that takeoff and Diff
//! never measure, and `DRAWORDER`.

use std::f64::consts::FRAC_PI_4;
use std::path::PathBuf;

use acadrust::CadDocument;
use acadrust::EntityType;
use acadrust::entities::{
    BoundaryEdge, BoundaryPath, Hatch, HatchPattern, HatchPatternLine, PolylineEdge,
};
use acadrust::objects::{ObjectType, SortEntitiesTable};
use acadrust::types::{Handle, Vector2, Vector3};
use cad::diff::{DiffOptions, diff_drawings};
use cad::geom::{entity_bbox, entity_length};
use cad::hatch_pat::{HatchPatternLineDef, clip_hatch_pattern};
use cad::load::{load_drawing_bytes, read_document_bytes, translate_document};
use cad::model::{
    CadEntity, ColorSpec, Drawing, EntityKind, HatchLoop, HatchStyle, LineTypeSpec, LineWeightSpec,
    RawStyle, Rgba, Unit,
};
use cad::pdf::{PdfOptions, drawing_pdf_bytes};
use cad::render::{
    PngOptions, RenderTheme, ViewportQuery, pack_drawing_viewport_cadv, render_drawing_png,
    write_drawing_svg,
};
use cad::spatial::{Aabb, Affine2d, Point, index_drawing, walk_viewport};
use cad::takeoff::{TakeoffOptions, compute_takeoff};
use tiny_skia::Pixmap;

const WHITE: [u8; 3] = [255, 255, 255];
const RED: [u8; 3] = [255, 0, 0];
const BLUE: [u8; 3] = [0, 0, 255];
/// The world every picture here shows, unless it says otherwise.
const WORLD: Aabb = Aabb::new(0.0, 0.0, 100.0, 100.0);

// ── Drawings ────────────────────────────────────────────────────────────────

/// The bytes of a DXF written as `code value` lines.
fn dxf(body: &str) -> Vec<u8> {
    let lines = body.lines().map(str::trim).filter(|l| !l.is_empty());
    let pairs = lines.map(|l| l.split_once(' ').unwrap());
    let text: String = pairs
        .map(|(code, value)| format!("{code}\r\n{value}\r\n"))
        .collect();
    text.into_bytes()
}

fn load(body: &str) -> Drawing {
    load_drawing_bytes("plan.dxf", &dxf(body), None).unwrap()
}

/// Entities in black, 1 mm wide.
fn drawing_of(entities: Vec<EntityKind>) -> Drawing {
    let mut drawing = Drawing::empty(PathBuf::from("plan.dxf"), Unit::Millimeters, false);
    drawing.entities = (entities.into_iter().zip(1..))
        .map(|(kind, handle)| CadEntity {
            handle,
            style: RawStyle {
                color: ColorSpec::Fixed(Rgba::BLACK),
                lineweight: LineWeightSpec::Mm(1.0),
                ..RawStyle::default()
            },
            visible: true,
            kind,
        })
        .collect();
    index_drawing(&mut drawing);
    drawing
}

fn pattern_line(
    angle_deg: f64,
    base: (f64, f64),
    offset: (f64, f64),
    dashes: &[f64],
) -> HatchPatternLineDef {
    HatchPatternLineDef {
        angle_rad: angle_deg.to_radians(),
        base: Point::new(base.0, base.1),
        offset: Point::new(offset.0, offset.1),
        dashes: dashes.into(),
    }
}

fn square(lo: f64, hi: f64) -> Vec<Point> {
    [(lo, lo), (hi, lo), (hi, hi), (lo, hi)]
        .map(|(x, y)| Point::new(x, y))
        .into()
}

/// A pattern hatch over the even-odd area of `loops`.
fn hatch(loops: &[Vec<Point>], lines: &[HatchPatternLineDef]) -> EntityKind {
    let loops = loops.iter().map(|pts| HatchLoop {
        is_external: true,
        is_outermost: false,
        polyline: Some(pts.iter().map(|&p| (p, 0.0)).collect()),
        edges: Box::new([]),
        closed: true,
    });
    EntityKind::Hatch {
        style: HatchStyle::Normal,
        loops: loops.collect(),
        solid: false,
        pattern: "USER".into(),
        acadrust_area: None,
        pattern_lines: lines.into(),
        ocs: Affine2d::IDENTITY,
    }
}

/// The segments the engine cuts `lines` into over the whole of `loops`.
fn pattern_segments(loops: &[Vec<Point>], lines: &[HatchPatternLineDef]) -> usize {
    let everywhere = Aabb::new(-1e9, -1e9, 1e9, 1e9);
    let mut out = Vec::new();
    clip_hatch_pattern(loops, lines, everywhere, &mut out);
    out.len()
}

// ── PNG ─────────────────────────────────────────────────────────────────────

/// A 500 px square of `bbox` in the light theme: `WORLD` is 4.6 px a unit inside a 20 px margin.
fn png(drawing: &Drawing, bbox: Aabb) -> Pixmap {
    let opts = PngOptions {
        width: 500,
        height: 500,
        theme: RenderTheme::Light,
        bbox: Some(bbox),
        ..PngOptions::default()
    };
    Pixmap::decode_png(&render_drawing_png(drawing, &opts).unwrap()).unwrap()
}

/// The color of the pixel of a picture of `WORLD` that holds the world point `(x, y)`.
fn at(pixmap: &Pixmap, x: f64, y: f64) -> [u8; 3] {
    let (px, py) = (20.0 + 4.6 * x, 480.0 - 4.6 * y);
    let c = pixmap.pixel(px as u32, py as u32).unwrap().demultiply();
    [c.red(), c.green(), c.blue()]
}

fn is_ink(c: [u8; 3]) -> bool {
    c.iter().all(|v| *v < 100)
}

// ── CADV ────────────────────────────────────────────────────────────────────

struct Cadv {
    /// `[r, g, b, a]` and the dash kind of each style.
    styles: Vec<([u8; 4], u8)>,
    /// `[x0, y0, x1, y1]` from the origin of the view, and the style of each segment.
    segs: Vec<([f32; 4], u32)>,
    /// The style of each fill.
    fills: Vec<u32>,
    /// The first style of each pass after the first.
    passes: Vec<u32>,
}

impl Cadv {
    fn rgb(&self, style: u32) -> [u8; 3] {
        let [r, g, b, _] = self.styles[style as usize].0;
        [r, g, b]
    }

    /// The style of the segment that lies on `y`.
    fn spans_style(&self, y: f32) -> u32 {
        let on = |s: &&([f32; 4], u32)| s.0[1] == y && s.0[3] == y;
        self.segs.iter().find(on).unwrap().1
    }

    /// The `(from, to)` along the other axis of the segments that lie on `x` (or on `y`).
    fn spans(&self, on_x: bool, at: f32) -> Vec<(f32, f32)> {
        let (fixed, along) = if on_x { (0, 1) } else { (1, 0) };
        let on = |s: &&([f32; 4], u32)| s.0[fixed] == at && s.0[fixed + 2] == at;
        let mut spans: Vec<_> = (self.segs.iter().filter(on))
            .map(|(s, _)| (s[along].min(s[along + 2]), s[along].max(s[along + 2])))
            .collect();
        spans.sort_by(|a, b| a.0.total_cmp(&b.0));
        spans
    }
}

/// What a drawing sends for `view` at 1000 px, with nothing around it.
fn cadv(drawing: &Drawing, view: Aabb) -> Cadv {
    let query = ViewportQuery {
        view,
        px_w: 1000,
        px_h: 1000,
        visible_layers: None,
        overscan: 1.0,
        plot_style: Default::default(),
    };
    let payload = pack_drawing_viewport_cadv(drawing, &query);
    let u32_at = |at: usize| u32::from_le_bytes(payload[at..at + 4].try_into().unwrap());
    let f32_at = |at: usize| f32::from_le_bytes(payload[at..at + 4].try_into().unwrap());
    assert_eq!(&payload[..6], b"CADV\x01\x00");
    let counts = [24, 28, 32, 44].map(u32_at);
    let [style_cnt, seg_cnt, fill_cnt, pass_cnt] = counts.map(|n| n as usize);
    let style = |i: usize| {
        let at = 48 + 12 * i;
        (u32_at(at).to_be_bytes(), payload[at + 8])
    };
    let mut at = 48 + 12 * style_cnt;
    let seg = |i: usize| {
        let seg = at + 20 * i;
        (
            [0, 4, 8, 12].map(|field| f32_at(seg + field)),
            u32_at(seg + 16),
        )
    };
    let segs = (0..seg_cnt).map(seg).collect();
    at += 20 * seg_cnt;
    let mut fills = Vec::new();
    for _ in 0..fill_cnt {
        fills.push(u32_at(at));
        let loop_cnt = u32_at(at + 4);
        at += 8;
        for _ in 0..loop_cnt {
            at += 4 + 8 * u32_at(at) as usize;
        }
    }
    let passes_at = payload.len() - 4 * pass_cnt;
    Cadv {
        styles: (0..style_cnt).map(style).collect(),
        segs,
        fills,
        passes: (0..pass_cnt).map(|i| u32_at(passes_at + 4 * i)).collect(),
    }
}

fn near(spans: &[(f32, f32)], expected: &[(f32, f32)]) -> bool {
    spans.len() == expected.len()
        && (spans.iter().zip(expected))
            .all(|(a, b)| (a.0 - b.0).abs() < 1e-3 && (a.1 - b.1).abs() < 1e-3)
}

// ── SVG ─────────────────────────────────────────────────────────────────────

fn svg(drawing: &Drawing) -> String {
    let mut out = Vec::new();
    write_drawing_svg(drawing, RenderTheme::Light, &mut out).unwrap();
    String::from_utf8(out).unwrap()
}

/// The subpaths of every path of an SVG.
fn svg_moves(svg: &str) -> usize {
    let paths = svg.split(" d=\"").skip(1);
    paths
        .map(|path| path.split('"').next().unwrap().matches('M').count())
        .sum()
}

// ── PDF ─────────────────────────────────────────────────────────────────────

/// Whitespace-separated operands and operators of the decompressed page content stream.
fn pdf_tokens(drawing: &Drawing) -> Vec<String> {
    let pdf = drawing_pdf_bytes(drawing, &PdfOptions::default()).unwrap();
    let marker = b"stream\n";
    let mut rest = &pdf[..];
    while let Some(at) = rest.windows(marker.len()).position(|w| w == marker) {
        rest = &rest[at + marker.len()..];
        // 0x78 opens a zlib stream; page content starts by saving the graphics state.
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

/// The pure reds and blues set by `op`, which is `RG` for strokes and `rg` for fills, each with
/// where it is set.
fn reds_and_blues(tokens: &[String], op: &str) -> Vec<(usize, [u8; 3])> {
    let channel = |t: &String| (t.parse::<f64>().unwrap() * 255.0).round() as u8;
    let sets = tokens.windows(4).enumerate().filter(|(_, w)| w[3] == op);
    sets.map(|(i, w)| (i, [channel(&w[0]), channel(&w[1]), channel(&w[2])]))
        .filter(|(_, c)| [RED, BLUE].contains(c))
        .collect()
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

// ── Pattern hatches ─────────────────────────────────────────────────────────

#[test]
fn pattern_hatches_draw_their_lines_inside_the_boundary_in_place_of_the_tint() {
    let empty = pdf_tokens(&drawing_of(Vec::new()));
    let (outer, hole) = (square(0.0, 100.0), square(40.0, 60.0));

    // A hatch without pattern lines keeps its tint.
    let tinted = drawing_of(vec![hatch(std::slice::from_ref(&outer), &[])]);
    let pixel = at(&png(&tinted, WORLD), 50.0, 55.0);
    assert!(pixel != WHITE && !is_ink(pixel), "{pixel:?}");
    let sent = cadv(&tinted, WORLD);
    assert_eq!((sent.fills.len(), sent.segs.len()), (1, 4));
    assert_eq!(sent.styles[sent.fills[0] as usize].0[3], 64);
    assert!(svg(&tinted).contains(r#"fill-opacity="0.251" fill-rule="evenodd""#));
    let tint_tokens = pdf_tokens(&tinted);
    assert_eq!(count_op(&tint_tokens, "f*"), 1);

    // ANSI31 at 45 degrees: the lines y = x + 10 k, and nothing between them.
    let ansi31 = [pattern_line(45.0, (0.0, 0.0), (0.0, 10.0), &[])];
    let count = pattern_segments(std::slice::from_ref(&outer), &ansi31);
    assert_eq!(count, 19);
    let drawing = drawing_of(vec![hatch(std::slice::from_ref(&outer), &ansi31)]);
    let pixmap = png(&drawing, WORLD);
    assert!(is_ink(at(&pixmap, 50.0, 50.0)) && is_ink(at(&pixmap, 30.0, 60.0)));
    assert_eq!(at(&pixmap, 50.0, 55.0), WHITE, "no tint between the lines");
    assert!(is_ink(at(&pixmap, 0.0, 55.0)), "the boundary stays");
    let sent = cadv(&drawing, WORLD);
    assert_eq!((sent.fills.len(), sent.segs.len()), (0, 4 + count));
    assert!(sent.styles.iter().all(|&(_, dash)| dash == 0));
    let text = svg(&drawing);
    assert!(!text.contains("evenodd") && !text.contains("stroke-dasharray"));
    assert_eq!(svg_moves(&text), 1 + count);
    let tokens = pdf_tokens(&drawing);
    assert_eq!(count_op(&tokens, "f*"), 0);
    assert_eq!(count_op(&tokens, "m"), count_op(&empty, "m") + 1 + count);
    assert_eq!(count_op(&tokens, "d"), 0);

    // CROSS: dashes along y = 10 k, and along the verticals that the offset (-5, 0) steps
    // through. Dots along y = 5 + 50 k, each drawn a pixel long.
    let cross = [
        pattern_line(0.0, (0.0, 0.0), (0.0, 10.0), &[4.0, -6.0]),
        pattern_line(90.0, (5.0, 0.0), (-5.0, 0.0), &[4.0, -6.0]),
        pattern_line(0.0, (2.5, 5.0), (0.0, 50.0), &[0.0, -25.0]),
    ];
    let count = pattern_segments(std::slice::from_ref(&outer), &cross);
    let drawing = drawing_of(vec![hatch(std::slice::from_ref(&outer), &cross)]);
    let pixmap = png(&drawing, WORLD);
    assert!(is_ink(at(&pixmap, 2.0, 50.0)) && is_ink(at(&pixmap, 35.0, 22.0)));
    assert!(is_ink(at(&pixmap, 27.5, 55.0)), "a dot");
    for (x, y) in [(7.0, 50.0), (35.0, 27.0), (37.5, 22.0), (40.0, 55.0)] {
        assert_eq!(at(&pixmap, x, y), WHITE, "({x}, {y})");
    }
    let sent = cadv(&drawing, WORLD);
    assert_eq!((sent.fills.len(), sent.segs.len()), (0, 4 + count));
    let on_x35 = [(0.0, 4.0), (10.0, 14.0), (20.0, 24.0), (30.0, 34.0)];
    assert!(near(&sent.spans(true, 35.0)[..4], &on_x35));
    let dots = sent.spans(false, 55.0);
    assert_eq!(dots.len(), 4);
    assert!(
        dots.iter().all(|(from, to)| (to - from - 0.1).abs() < 1e-3),
        "{dots:?}"
    );
    assert_eq!(svg_moves(&svg(&drawing)), 1 + count);
    let tokens = pdf_tokens(&drawing);
    assert_eq!(count_op(&tokens, "m"), count_op(&empty, "m") + 1 + count);

    // AR-CONC around a hole: the lines stop at it and go on behind it at their own phase.
    let ar_conc = [
        pattern_line(0.0, (0.0, 50.0), (0.0, 7.0), &[6.0, -4.0]),
        pattern_line(50.0, (0.0, 0.0), (-8.0, 6.0), &[3.0, -7.0]),
        pattern_line(355.0, (2.0, 3.0), (5.0, 9.0), &[2.0, -5.0, 1.0, -4.0]),
    ];
    let loops = [outer, hole];
    let count = pattern_segments(&loops, &ar_conc);
    let drawing = drawing_of(vec![hatch(&loops, &ar_conc)]);
    let pixmap = png(&drawing, WORLD);
    let steps = (0..=32).map(|i| 42.0 + 0.5 * f64::from(i));
    let in_hole = steps
        .clone()
        .flat_map(|x| steps.clone().map(move |y| (x, y)));
    assert!(in_hole.clone().all(|(x, y)| at(&pixmap, x, y) == WHITE));
    assert!(is_ink(at(&pixmap, 33.0, 50.0)) && is_ink(at(&pixmap, 63.0, 50.0)));
    let sent = cadv(&drawing, WORLD);
    assert_eq!((sent.fills.len(), sent.segs.len()), (0, 8 + count));
    let through_the_hole: Vec<(f32, f32)> = [0.0, 10.0, 20.0, 30.0, 60.0, 70.0, 80.0, 90.0]
        .map(|from| (from, from + 6.0))
        .into();
    assert!(near(&sent.spans(false, 50.0), &through_the_hole));
    let inside = |v: f32| 40.0 < v && v < 60.0;
    let middles = sent
        .segs
        .iter()
        .map(|(s, _)| ((s[0] + s[2]) / 2.0, (s[1] + s[3]) / 2.0));
    assert!(middles.clone().all(|(x, y)| !(inside(x) && inside(y))));
    assert_eq!(svg_moves(&svg(&drawing)), 2 + count);
    let tokens = pdf_tokens(&drawing);
    assert_eq!(count_op(&tokens, "f*"), 0);
    assert_eq!(count_op(&tokens, "m"), count_op(&empty, "m") + 2 + count);
}

#[test]
fn a_loaded_hatch_keeps_its_pattern_lines_as_stored_in_its_own_plane() {
    let stored = HatchPatternLine {
        angle: FRAC_PI_4,
        base_point: Vector2::new(1.0, 2.0),
        offset: Vector2::new(0.0, 10.0),
        dash_lengths: vec![3.0, -1.0],
    };
    let mut hatch = Hatch::with_pattern(HatchPattern {
        name: "ANSI31".into(),
        description: String::new(),
        lines: vec![stored],
    });
    // The lines hold the angle and the scale already: neither is applied to them again.
    hatch.pattern_angle = 0.5;
    hatch.pattern_scale = 7.0;
    hatch.normal = Vector3::new(0.0, 0.0, -1.0);
    let corners = [(0.0, 0.0), (100.0, 0.0), (100.0, 100.0), (0.0, 100.0)];
    let corners = corners.map(|(x, y)| Vector2::new(x, y)).to_vec();
    let mut path = BoundaryPath::new();
    path.edges
        .push(BoundaryEdge::Polyline(PolylineEdge::new(corners, true)));
    hatch.add_path(path);
    let mut doc = CadDocument::new();
    doc.add_entity(EntityType::Hatch(Box::new(hatch))).unwrap();
    let mut drawing = translate_document(&doc, "hatch.dxf".into(), None, &mut |_| None);
    index_drawing(&mut drawing);

    let EntityKind::Hatch {
        pattern_lines, ocs, ..
    } = &drawing.entities[0].kind
    else {
        panic!("a hatch");
    };
    let line = pattern_line(45.0, (1.0, 2.0), (0.0, 10.0), &[3.0, -1.0]);
    assert_eq!(pattern_lines[..], [line]);
    // Seen from below, the plane of the hatch is mirrored: so are its loops and its lines.
    assert_eq!((ocs.a, ocs.d), (-1.0, 1.0));
    let view = Aabb::new(-100.0, 0.0, 0.0, 100.0);
    assert_eq!(drawing.world_bbox, Some(view));
    let sent = cadv(&drawing, view);
    let lines = &sent.segs[4..];
    assert!(lines.len() > 100, "{} dashes", lines.len());
    let falls = |s: &[f32; 4]| ((s[3] - s[1]) + (s[2] - s[0])).abs() < 1e-3;
    assert!(
        lines.iter().all(|(s, _)| falls(s)),
        "the lines fall to the right"
    );
}

// ── Custom linetypes ────────────────────────────────────────────────────────

/// Lines and polylines in the dash-dot `RAIL` and the dotted `DOTS`, under `$LTSCALE` 2.
const LINETYPES: &str = "0 SECTION\n2 HEADER\n9 $LTSCALE\n40 2.0\n0 ENDSEC
    0 SECTION\n2 TABLES\n0 TABLE\n2 LTYPE\n70 2
    0 LTYPE\n2 RAIL\n70 0\n3 rail\n72 65\n73 4\n40 18.0\n49 10.0\n74 0\n49 -3.0\n74 0\n49 2.0\n74 0\n49 -3.0\n74 0
    0 LTYPE\n2 DOTS\n70 0\n3 dots\n72 65\n73 2\n40 5.0\n49 0.0\n74 0\n49 -5.0\n74 0
    0 ENDTAB
    0 TABLE\n2 LAYER\n70 1
    0 LAYER\n2 TRACK\n70 0\n62 7\n6 RAIL
    0 ENDTAB\n0 ENDSEC
    0 SECTION\n2 ENTITIES
    0 LINE\n5 C1\n8 TRACK\n370 100\n10 0\n20 50\n11 100\n21 50
    0 LINE\n5 C2\n8 0\n6 RAIL\n48 0.5\n370 100\n10 0\n20 70\n11 100\n21 70
    0 LINE\n5 C3\n8 0\n6 DOTS\n48 0.5\n10 0\n20 90\n11 20\n21 90
    0 LWPOLYLINE\n5 C4\n8 0\n6 RAIL\n48 0.5\n90 3\n70 0\n10 0\n20 10\n10 15\n20 10\n10 15\n20 30
    0 LWPOLYLINE\n5 C5\n8 0\n6 RAIL\n48 0.5\n90 3\n70 128\n10 40\n20 10\n10 55\n20 10\n10 55\n20 30
    0 ENDSEC\n0 EOF";

#[test]
fn custom_linetypes_draw_their_dashes_at_ltscale_with_and_without_plinegen() {
    let drawing = load(LINETYPES);
    let dashes = |id: Option<u32>| &drawing.linetypes[id.unwrap() as usize].dashes[..];
    assert_eq!(drawing.linetypes.len(), 2);
    assert_eq!(
        dashes(drawing.layers["TRACK"].linetype_id),
        [10.0, -3.0, 2.0, -3.0]
    );
    let styles: Vec<_> = drawing.entities.iter().map(|e| &e.style).collect();
    // The scale of each entity is multiplied into $LTSCALE once.
    assert_eq!(
        (styles[0].linetype, styles[0].linetype_id),
        (LineTypeSpec::ByLayer, None)
    );
    assert_eq!(
        styles.iter().map(|s| s.linetype_scale).collect::<Vec<_>>(),
        [2.0, 1.0, 1.0, 1.0, 1.0]
    );
    assert_eq!(dashes(styles[1].linetype_id), [10.0, -3.0, 2.0, -3.0]);
    assert_eq!(dashes(styles[2].linetype_id), [0.0, -5.0]);
    let plinegen = |i: usize| {
        matches!(
            drawing.entities[i].kind,
            EntityKind::Polyline { plinegen: true, .. }
        )
    };
    assert_eq!((plinegen(3), plinegen(4)), (false, true));

    let sent = cadv(&drawing, WORLD);
    assert!(sent.fills.is_empty() && sent.styles.iter().all(|&(_, dash)| dash == 0));
    // By its layer, at twice the size; then at the size of the linetype.
    let twice = [
        (0.0, 20.0),
        (26.0, 30.0),
        (36.0, 56.0),
        (62.0, 66.0),
        (72.0, 92.0),
        (98.0, 100.0),
    ];
    assert!(
        near(&sent.spans(false, 50.0), &twice),
        "{:?}",
        sent.spans(false, 50.0)
    );
    let once = sent.spans(false, 70.0);
    assert_eq!(once.len(), 11);
    assert!(near(&once[..3], &[(0.0, 10.0), (13.0, 15.0), (18.0, 28.0)]));
    // A dot is a pixel long.
    let dots = sent.spans(false, 90.0);
    assert_eq!(dots.len(), 4, "{dots:?}");
    assert!((dots.iter().zip([0.0, 5.0, 10.0, 15.0])).all(|(dot, at)| {
        ((dot.0 + dot.1) / 2.0 - at).abs() < 1e-3 && (dot.1 - dot.0 - 0.1).abs() < 1e-3
    }));
    // Without plinegen the pattern starts again at the corner; with it, it runs on around it.
    assert!(near(
        &sent.spans(false, 10.0),
        &[(0.0, 10.0), (13.0, 15.0), (40.0, 50.0), (53.0, 55.0)]
    ));
    assert!(near(
        &sent.spans(true, 15.0),
        &[(10.0, 20.0), (23.0, 25.0), (28.0, 30.0)]
    ));
    assert!(near(&sent.spans(true, 55.0), &[(13.0, 23.0), (26.0, 28.0)]));

    let pixmap = png(&drawing, WORLD);
    for (x, y, inked) in [
        (10.0, 50.0, true),
        (23.0, 50.0, false),
        (28.0, 50.0, true),
        (33.0, 50.0, false),
    ] {
        assert_eq!(is_ink(at(&pixmap, x, y)), inked, "({x}, {y})");
    }
    assert!(is_ink(at(&pixmap, 5.0, 70.0)) && at(&pixmap, 11.5, 70.0) == WHITE);

    // Every output draws the same dashes with a solid pen.
    let text = svg(&drawing);
    assert!(!text.contains("stroke-dasharray"));
    assert_eq!(svg_moves(&text), sent.segs.len());
    let (tokens, empty) = (pdf_tokens(&drawing), pdf_tokens(&drawing_of(Vec::new())));
    assert_eq!(count_op(&tokens, "d"), 0);
    assert_eq!(
        count_op(&tokens, "m"),
        count_op(&empty, "m") + sent.segs.len()
    );

    // Far out, where the pattern repeats within a pixel, the line is drawn whole.
    let far = cadv(
        &drawing,
        Aabb::new(-50_000.0, -50_000.0, 50_000.0, 50_000.0),
    );
    assert!(far.segs.len() <= 7 && far.styles.iter().all(|&(_, dash)| dash == 0));
}

// ── Wide polylines ──────────────────────────────────────────────────────────

/// A polyline 10 wide, an arrow that widens from 0 to 10 and narrows again, half a ring 4 wide,
/// and a block of a polyline 10 wide placed turned by 30 degrees; or the same without widths.
fn polylines(wide: bool) -> Drawing {
    let width = |codes: &'static str| if wide { codes } else { "" };
    load(&format!(
        "0 SECTION\n2 BLOCKS
        0 BLOCK\n8 0\n2 W\n70 0\n10 0\n20 0
        0 LWPOLYLINE\n5 D1\n8 0\n90 2\n70 0\n{}10 0\n20 0\n10 40\n20 0
        0 ENDBLK\n8 0
        0 ENDSEC
        0 SECTION\n2 ENTITIES
        0 LWPOLYLINE\n5 E1\n8 0\n90 2\n70 0\n{}10 10\n20 80\n10 90\n20 80
        0 LWPOLYLINE\n5 E2\n8 0\n90 3\n70 0\n10 10\n20 50\n{}10 30\n20 50\n{}10 50\n20 50
        0 LWPOLYLINE\n5 E3\n8 0\n90 2\n70 0\n10 60\n20 40\n{}42 1\n10 80\n20 40
        0 INSERT\n5 E4\n8 0\n2 W\n10 0\n20 0\n50 30
        0 ENDSEC\n0 EOF",
        width("43 10\n"),
        width("43 10\n"),
        width("40 0\n41 10\n"),
        width("40 10\n41 0\n"),
        width("40 4\n41 4\n"),
    ))
}

#[test]
fn wide_polylines_fill_their_ribbons_and_measure_their_centerlines() {
    let (drawing, thin) = (polylines(true), polylines(false));
    let widths: Vec<_> = (drawing.entities.iter().take(3))
        .map(|e| match &e.kind {
            EntityKind::Polyline {
                constant_width,
                widths,
                ..
            } => (*constant_width, widths.to_vec()),
            other => panic!("{other:?}"),
        })
        .collect();
    let tapers = vec![(0.0, 10.0), (10.0, 0.0), (0.0, 0.0)];
    assert_eq!(
        widths,
        [
            (10.0, vec![]),
            (0.0, tapers),
            (0.0, vec![(4.0, 4.0), (0.0, 0.0)])
        ]
    );

    // The ribbon is what is seen; the centerline is what is measured and compared.
    let id = Affine2d::IDENTITY;
    let straight = &drawing.entities[0].kind;
    assert_eq!(drawing.entity_bboxes[0], Aabb::new(10.0, 75.0, 90.0, 85.0));
    assert_eq!(drawing.entity_bboxes[1], Aabb::new(10.0, 45.0, 50.0, 55.0));
    assert_eq!(
        entity_bbox(straight, id),
        Some(Aabb::new(10.0, 80.0, 90.0, 80.0))
    );
    assert_eq!(entity_length(straight, id), 80.0);
    let (wide_takeoff, thin_takeoff) = (
        compute_takeoff(&drawing, TakeoffOptions::default()),
        compute_takeoff(&thin, TakeoffOptions::default()),
    );
    assert!(wide_takeoff.total_length > 190.0);
    assert_eq!(wide_takeoff.total_length, thin_takeoff.total_length);
    assert_eq!(wide_takeoff.total_area, thin_takeoff.total_area);
    assert_eq!(wide_takeoff.layers, thin_takeoff.layers);
    let report = diff_drawings(&thin, &drawing, DiffOptions { tol: None });
    assert_eq!((report.summary.unchanged, report.items.len()), (4, 4));
    assert_eq!(report.world_bbox, thin.world_bbox);
    let boxes = |use_old: bool| -> Vec<Aabb> {
        let leaves = report
            .items
            .iter()
            .map(|i| if use_old { &i.old } else { &i.new });
        leaves
            .map(|leaf| leaf.as_ref().unwrap().world_bbox)
            .collect()
    };
    assert_eq!(boxes(false), boxes(true));
    assert_eq!(boxes(false)[0], Aabb::new(10.0, 80.0, 90.0, 80.0));

    let pixmap = png(&drawing, WORLD);
    let inked = [
        (50.0, 80.0),
        (50.0, 84.0),
        (50.0, 76.0),
        (25.0, 53.0),
        (35.0, 47.0),
        (30.0, 54.0),
        (70.0, 29.0),
        (70.0, 31.0),
    ];
    let blank = [
        (50.0, 86.5),
        (50.0, 73.5),
        (13.0, 53.0),
        (45.0, 53.0),
        (70.0, 33.0),
        (70.0, 27.0),
    ];
    assert!(inked.iter().all(|&(x, y)| is_ink(at(&pixmap, x, y))));
    assert!(blank.iter().all(|&(x, y)| at(&pixmap, x, y) == WHITE));
    // Without widths the same points are bare.
    let hairlines = png(&thin, WORLD);
    assert!(
        [(50.0, 84.0), (25.0, 53.0)]
            .iter()
            .all(|&(x, y)| at(&hairlines, x, y) == WHITE)
    );

    // Fills only, by the nonzero rule: no centerline is stroked. The viewer fills by the even-odd
    // rule, so the arrow is sent whole and once more leg by leg.
    let sent = cadv(&drawing, Aabb::new(-10.0, -10.0, 100.0, 100.0));
    assert_eq!((sent.segs.len(), sent.fills.len()), (0, 1 + 3 + 1 + 1));
    assert!(
        sent.fills
            .iter()
            .all(|&style| sent.styles[style as usize].0[3] == 255)
    );
    let text = svg(&drawing);
    assert_eq!(text.matches(r#"fill-rule="nonzero""#).count(), 4);
    assert_eq!(svg_moves(&text), 4);
    let (tokens, empty) = (pdf_tokens(&drawing), pdf_tokens(&drawing_of(Vec::new())));
    assert_eq!(count_op(&tokens, "f"), count_op(&empty, "f") + 4);
    assert_eq!(count_op(&tokens, "f*"), 0);
    assert_eq!(count_op(&tokens, "S"), count_op(&empty, "S"));

    // A view beside the turned block: on its ribbon, and clear of the box of its centerline.
    let view = Aabb::new(2.5, -3.0, 3.5, -2.0);
    let mut seen = Vec::new();
    walk_viewport(&drawing, view, 0.0, &mut |leaf| {
        let centerline = entity_bbox(&leaf.entity.kind, leaf.xform).unwrap();
        seen.push((leaf.entity.handle, centerline.intersects(view)));
    });
    assert_eq!(seen, [(0xD1, false)]);
    let sent = cadv(&drawing, view);
    assert_eq!((sent.fills.len(), sent.segs.len()), (1, 0));
    let close_up = png(&drawing, view);
    let middle = close_up.pixel(250, 250).unwrap();
    assert!(middle.red() < 100 && middle.alpha() == 255);
}

// ── DRAWORDER ───────────────────────────────────────────────────────────────

/// A red face, a blue line across it, a tag with its attribute, a red, a blue, and a red line
/// that cross, and a block inside a block.
const ORDERED: &str = "0 SECTION\n2 TABLES\n0 TABLE\n2 BLOCK_RECORD\n5 1\n70 5
    0 BLOCK_RECORD\n5 1F\n2 *Model_Space\n340 0
    0 BLOCK_RECORD\n5 1B\n2 *Paper_Space\n340 0
    0 BLOCK_RECORD\n5 30\n2 TAG\n340 0
    0 BLOCK_RECORD\n5 31\n2 PART\n340 0
    0 BLOCK_RECORD\n5 32\n2 OUTER\n340 0
    0 ENDTAB\n0 ENDSEC
    0 SECTION\n2 BLOCKS
    0 BLOCK\n8 0\n2 *Model_Space\n70 0\n10 0\n20 0\n0 ENDBLK\n8 0
    0 BLOCK\n8 0\n2 *Paper_Space\n70 0\n10 0\n20 0\n0 ENDBLK\n8 0
    0 BLOCK\n8 0\n2 TAG\n70 2\n10 0\n20 0\n0 ENDBLK\n8 0
    0 BLOCK\n8 0\n2 PART\n70 0\n10 0\n20 0
    0 LINE\n5 A1\n8 0\n62 1\n10 90\n20 1\n11 95\n21 1
    0 LINE\n5 A2\n8 0\n62 5\n10 90\n20 3\n11 95\n21 3
    0 ENDBLK\n8 0
    0 BLOCK\n8 0\n2 OUTER\n70 0\n10 0\n20 0
    0 INSERT\n5 A5\n8 0\n2 PART\n10 0\n20 0
    0 ENDBLK\n8 0
    0 ENDSEC
    0 SECTION\n2 ENTITIES
    0 SOLID\n5 B1\n8 0\n62 1\n10 20\n20 20\n11 80\n21 20\n12 20\n22 80\n13 80\n23 80
    0 LINE\n5 B2\n8 0\n62 5\n370 100\n10 0\n20 50\n11 100\n21 50
    0 INSERT\n5 B3\n8 0\n66 1\n2 TAG\n10 5\n20 95
    0 ATTRIB\n5 B4\n8 0\n10 5\n20 95\n40 3\n1 T-1\n2 NO\n70 0
    0 SEQEND\n5 B5\n8 0
    0 LINE\n5 B6\n8 0\n62 1\n370 100\n10 0\n20 10\n11 100\n21 10
    0 LINE\n5 B7\n8 0\n62 5\n370 100\n10 30\n20 0\n11 30\n21 18
    0 LINE\n5 B8\n8 0\n62 1\n370 100\n10 0\n20 15\n11 100\n21 15
    0 INSERT\n5 B9\n8 0\n2 OUTER\n10 0\n20 0
    0 ENDSEC\n0 EOF";

/// `ORDERED` with a `SORTENTSTABLE` for each of `tables`: a block and the sort handle it gives
/// to some of its entities.
fn ordered(tables: &[(&str, &[(u64, u64)])], sortents: i16) -> Drawing {
    let mut doc = read_document_bytes("order.dxf", &dxf(ORDERED)).unwrap();
    doc.header.sort_entities = sortents;
    for (i, (block, entries)) in tables.iter().enumerate() {
        let mut table = SortEntitiesTable::for_block(doc.block_records.get(block).unwrap().handle);
        for &(entity, sort_handle) in *entries {
            table.add_entry(Handle::new(entity), Handle::new(sort_handle));
        }
        table.handle = Handle::new(0xF00 + i as u64);
        // The owner is the extension dictionary, which no block is found by.
        table.owner_handle = Handle::new(0xE00);
        doc.objects
            .insert(table.handle, ObjectType::SortEntitiesTable(table));
    }
    let mut drawing = translate_document(&doc, "order.dxf".into(), None, &mut |_| None);
    index_drawing(&mut drawing);
    drawing
}

#[test]
fn draworder_sorts_entities_and_every_output_keeps_the_order() {
    let handles =
        |entities: &[CadEntity]| -> Vec<u64> { entities.iter().map(|e| e.handle).collect() };
    let flags = |d: &Drawing| -> Vec<(String, bool)> {
        let blocks = d
            .blocks
            .iter()
            .map(|b| (b.name.to_string(), b.has_draworder));
        blocks
            .chain([("Model".to_owned(), d.has_draworder)])
            .collect()
    };
    let named = |flags: [bool; 4]| -> Vec<(String, bool)> {
        let names = ["TAG", "PART", "OUTER", "Model"].map(str::to_owned);
        names.into_iter().zip(flags).collect()
    };
    let file_order = [0xB1, 0xB2, 0xB3, 0xB4, 0xB6, 0xB7, 0xB8, 0xB9];

    // Without a table, and with $SORTENTS telling to leave the tables alone: as in the file.
    let model_table: &[(u64, u64)] = &[(0xB1, 0xBF), (0xB7, 0xB7)];
    let plain = ordered(&[], 127);
    let ignored = ordered(
        &[("*Model_Space", model_table), ("PART", &[(0xA1, 0xAF)])],
        0,
    );
    for drawing in [&plain, &ignored] {
        assert_eq!(handles(&drawing.entities), file_order);
        assert_eq!(flags(drawing), named([false; 4]));
    }

    // A table of a block alone: what inserts the block, up to Model Space, is drawn in order.
    let nested = ordered(&[("PART", &[(0xA1, 0xAF)])], 127);
    assert_eq!(handles(&nested.entities), file_order);
    assert_eq!(handles(&nested.blocks[1].entities), [0xA2, 0xA1]);
    assert_eq!(flags(&nested), named([false, true, true, true]));

    // The face is listed above everything; what is not listed sorts by its own handle. The tag
    // keeps the attribute that follows it.
    let drawing = ordered(&[("*Model_Space", model_table)], 127);
    assert_eq!(
        handles(&drawing.entities),
        [0xB2, 0xB3, 0xB4, 0xB6, 0xB7, 0xB8, 0xB9, 0xB1]
    );
    assert_eq!(flags(&drawing), named([false, false, false, true]));
    for d in [&plain, &drawing] {
        let [attr] = &d.attrs[..] else {
            panic!("{} attributes", d.attrs.len());
        };
        assert_eq!((attr.handle, attr.block_name.as_str()), (0xB3, "TAG"));
        assert_eq!(attr.values, [("NO".into(), "T-1".into())]);
        let tag = d.entities.iter().position(|e| e.handle == 0xB3).unwrap();
        let EntityKind::Text { content, .. } = &d.entities[tag + 1].kind else {
            panic!("an attribute after its tag");
        };
        assert_eq!(
            (d.entities[tag + 1].handle, content.as_str()),
            (0xB4, "T-1")
        );
    }

    // PNG: the face covers the line that the file has after it; red, blue, and red lines cross
    // in that order. Without the table, fills are below lines and every red is drawn at once.
    let (sorted, unsorted) = (png(&drawing, WORLD), png(&plain, WORLD));
    assert_eq!(
        (at(&sorted, 50.0, 50.0), at(&unsorted, 50.0, 50.0)),
        (RED, BLUE)
    );
    assert_eq!(
        (at(&sorted, 30.0, 10.0), at(&sorted, 30.0, 15.0)),
        (BLUE, RED)
    );
    assert_eq!(
        (at(&unsorted, 30.0, 10.0), at(&unsorted, 30.0, 15.0)),
        (RED, RED)
    );

    // PDF: the same order of strokes and fills.
    let tokens = pdf_tokens(&drawing);
    let strokes = reds_and_blues(&tokens, "RG");
    let colors: Vec<[u8; 3]> = strokes.iter().map(|&(_, c)| c).collect();
    assert_eq!(colors[..4], [BLUE, RED, BLUE, RED]);
    let fill = reds_and_blues(&tokens, "rg").last().unwrap().0;
    assert!(strokes[3].0 < fill, "the face is filled after the lines");
    let tokens = pdf_tokens(&plain);
    let fill = reds_and_blues(&tokens, "rg")[0].0;
    assert!(fill < reds_and_blues(&tokens, "RG")[0].0);

    // CADV: a pass for each change of style, in the same 48-byte header as ever.
    let sent = cadv(&drawing, WORLD);
    let mut line_styles: Vec<u32> = sent.segs.iter().map(|&(_, style)| style).collect();
    line_styles.dedup();
    let colors: Vec<[u8; 3]> = line_styles.iter().map(|&style| sent.rgb(style)).collect();
    assert_eq!(colors[..4], [BLUE, RED, BLUE, RED]);
    let [fill] = sent.fills[..] else {
        panic!("{} fills", sent.fills.len());
    };
    assert_eq!(sent.rgb(fill), RED);
    assert!(line_styles[..4].iter().all(|&style| style < fill));
    assert!(sent.passes.windows(2).all(|w| w[0] < w[1]) && sent.passes.contains(&fill));
    for style in &line_styles[1..4] {
        assert!(sent.passes.contains(style), "style {style} starts a pass");
    }
    // Without the table there are no passes, and the two red lines share one style.
    let style_on = |sent: &Cadv, y: f32| sent.spans_style(y);
    assert_ne!(style_on(&sent, 10.0), style_on(&sent, 15.0));
    let sent = cadv(&plain, WORLD);
    assert!(sent.passes.is_empty());
    assert_eq!(style_on(&sent, 10.0), style_on(&sent, 15.0));
}

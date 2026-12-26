//! v0.15 fidelity regressions across PNG, PDF, `CADV`, and `cad serve`: a `.ctb` plot style, wipeouts
//! that mask what is drawn before them, raster images found beside a drawing, XREFs read inside
//! `--root` only, and text in a registered SHX font.

use std::collections::BTreeMap;
use std::fs;
use std::io::{Cursor, Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::{Path, PathBuf};

use acadrust::entities::RasterImage;
use acadrust::objects::{ImageDefinition, ObjectType};
use acadrust::plot_style::{PlotStyleEntry, PlotStyleTable};
use acadrust::types::{Handle, Vector3};
use acadrust::{CadDocument, DxfWriter, EntityType};
use bitefoundry_runtime::PathScope;
use cad::model::{
    CadEntity, ColorSpec, Drawing, EntityKind, HatchLoop, HatchStyle, LineWeightSpec, RawStyle,
    Rgba, TextAlign, TextStyleDef, Unit,
};
use cad::pdf::{PdfOptions, drawing_pdf_bytes};
use cad::plot_style::{PlotStyleSpec, load_ctb_bytes};
use cad::render::{
    CADV_FLAG_PLOT_STYLE, PngOptions, RenderTheme, STYLE_LITERAL_COLOR, STYLE_MASK, ViewportQuery,
    pack_drawing_viewport_cadv, render_drawing_png, write_drawing_svg,
};
use cad::serve::{ServeArgs, start_test_server};
use cad::shx::{clear_shx_registry, register_shx_bytes};
use cad::spatial::{Aabb, Point, index_drawing};
use cad::workspace::load_drawing_in_scope;
use image::{ImageFormat, Rgba as Pixel, RgbaImage};
use serde_json::{Value, json};
use tiny_skia::Pixmap;
use tokio::runtime::Runtime;

const WHITE: [u8; 3] = [255, 255, 255];
const RED: Rgba = Rgba::rgb(255, 0, 0);
/// The ink of a monochrome plot, and of the frame and labels of every PDF page.
const INK: [u8; 3] = [0x11, 0x18, 0x27];
/// 20 % of the pen `(10, 20, 30)` over 80 % of white paper.
const SCREENED: [u8; 3] = [206, 208, 210];

// ── Drawings ────────────────────────────────────────────────────────────────

fn line(x0: f64, y0: f64, x1: f64, y1: f64) -> EntityKind {
    EntityKind::Line {
        a: Point::new(x0, y0),
        b: Point::new(x1, y1),
    }
}

/// Entities in black, 1 mm wide, unless they say otherwise.
fn drawing_of(entities: Vec<(EntityKind, RawStyle)>) -> Drawing {
    let mut drawing = Drawing::empty(PathBuf::from("plan.dxf"), Unit::Millimeters, false);
    drawing.entities = (entities.into_iter().zip(1..))
        .map(|((kind, style), handle)| CadEntity {
            handle,
            style,
            visible: true,
            kind,
        })
        .collect();
    index_drawing(&mut drawing);
    drawing
}

fn pen(rgba: Rgba, aci: Option<u8>, lineweight_mm: f32) -> RawStyle {
    RawStyle {
        color: ColorSpec::Fixed(rgba),
        aci,
        lineweight: LineWeightSpec::Mm(lineweight_mm),
        ..RawStyle::default()
    }
}

fn thick() -> RawStyle {
    pen(Rgba::BLACK, None, 1.0)
}

/// The bytes of a `.stb` file whose plot style `Heavy` plots as ACI 1 does in [`ctb_bytes`].
fn stb_bytes() -> Vec<u8> {
    let mut table = PlotStyleTable::identity("named.stb");
    table.is_stb = true;
    let half_mm = table.lineweights.iter().position(|w| *w == 0.5).unwrap();
    let heavy = PlotStyleEntry {
        name: "Heavy".into(),
        color: Some([10, 20, 30]),
        screening: 20,
        lineweight: half_mm as u8 + 1,
        ..PlotStyleEntry::default()
    };
    table.named_entries.insert("Heavy".into(), heavy);
    table.to_bytes().unwrap()
}

/// The bytes of a `.ctb` file whose ACI 1 plots `(10, 20, 30)` screened to 20 % with a 0.50 mm pen.
fn ctb_bytes() -> Vec<u8> {
    let mut table = PlotStyleTable::identity("test.ctb");
    let half_mm = table.lineweights.iter().position(|w| *w == 0.5).unwrap();
    let red = &mut table.aci_entries[1];
    red.color = Some([10, 20, 30]);
    red.screening = 20;
    red.lineweight = half_mm as u8 + 1;
    table.to_bytes().unwrap()
}

// ── PNG ─────────────────────────────────────────────────────────────────────

/// A 500 px square of the world from (0, 0) to (100, 100): 4.6 px a unit inside a 20 px margin.
fn png(drawing: &Drawing, theme: RenderTheme, plot_style: &PlotStyleSpec) -> Pixmap {
    let opts = PngOptions {
        width: 500,
        height: 500,
        theme,
        bbox: Some(Aabb::new(0.0, 0.0, 100.0, 100.0)),
        plot_style: plot_style.clone(),
        ..PngOptions::default()
    };
    Pixmap::decode_png(&render_drawing_png(drawing, &opts).unwrap()).unwrap()
}

/// The color of the pixel that holds the world point `(x, y)`.
fn at(pixmap: &Pixmap, x: f64, y: f64) -> [u8; 3] {
    let (px, py) = (20.0 + 4.6 * x, 480.0 - 4.6 * y);
    let c = pixmap.pixel(px as u32, py as u32).unwrap().demultiply();
    [c.red(), c.green(), c.blue()]
}

/// The world `y` in the middle of a pixel row, where a line covers its row whole.
fn mid_row(y: f64) -> f64 {
    let row = (480.0 - 4.6 * y).floor();
    (480.0 - (row + 0.5)) / 4.6
}

fn is_near(a: [u8; 3], b: [u8; 3]) -> bool {
    a.iter().zip(b).all(|(a, b)| a.abs_diff(b) <= 3)
}

fn is_ink(c: [u8; 3]) -> bool {
    c.iter().any(|v| *v < 200)
}

// ── CADV ────────────────────────────────────────────────────────────────────

struct Cadv {
    flags: u16,
    /// `[r, g, b, a]`, the width in pixels, and the `diffState` byte of each style.
    styles: Vec<([u8; 4], f32, u8)>,
    /// `[x0, y0, x1, y1]` of each segment.
    segs: Vec<[f32; 4]>,
    /// The style of each fill.
    fills: Vec<u32>,
    text_cnt: u32,
    /// The first style of each pass after the first, read from the end of the payload.
    passes: Vec<u32>,
    /// The bytes between the fills and the passes.
    text_bytes: usize,
}

/// What a drawing sends for the world from (0, 0) to (100, 100).
fn cadv(drawing: &Drawing, plot_style: &PlotStyleSpec) -> Cadv {
    let query = ViewportQuery {
        view: Aabb::new(0.0, 0.0, 100.0, 100.0),
        px_w: 1000,
        px_h: 1000,
        visible_layers: None,
        overscan: 1.3,
        plot_style: plot_style.clone(),
    };
    parse_cadv(&pack_drawing_viewport_cadv(drawing, &query))
}

fn parse_cadv(payload: &[u8]) -> Cadv {
    let u32_at = |at: usize| u32::from_le_bytes(payload[at..at + 4].try_into().unwrap());
    let f32_at = |at: usize| f32::from_le_bytes(payload[at..at + 4].try_into().unwrap());
    assert_eq!(&payload[..6], b"CADV\x01\x00");
    let counts = [24, 28, 32, 36, 44].map(u32_at);
    let [style_cnt, seg_cnt, fill_cnt, text_cnt, pass_cnt] = counts.map(|n| n as usize);
    let style = |i: usize| {
        let at = 48 + 12 * i;
        (u32_at(at).to_be_bytes(), f32_at(at + 4), payload[at + 9])
    };
    let mut at = 48 + 12 * style_cnt;
    let seg = |i: usize| [0, 4, 8, 12].map(|field| f32_at(at + 20 * i + field));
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
        flags: u16::from_le_bytes([payload[6], payload[7]]),
        styles: (0..style_cnt).map(style).collect(),
        segs,
        fills,
        text_cnt: text_cnt as u32,
        passes: (0..pass_cnt).map(|i| u32_at(passes_at + 4 * i)).collect(),
        text_bytes: passes_at - at,
    }
}

// ── PDF ─────────────────────────────────────────────────────────────────────

fn pdf(drawing: &Drawing, plot_style: &PlotStyleSpec) -> Vec<u8> {
    let opts = PdfOptions {
        plot_style: plot_style.clone(),
        ..PdfOptions::default()
    };
    drawing_pdf_bytes(drawing, &opts).unwrap()
}

/// Whitespace-separated operands and operators of the decompressed page content stream.
fn page_tokens(pdf: &[u8]) -> Vec<String> {
    let marker = b"stream\n";
    let mut rest = pdf;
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

/// The colors set by `op`, which is `RG` for strokes and `rg` for fills, each with where it is set.
fn colors(tokens: &[String], op: &str) -> Vec<(usize, [u8; 3])> {
    let channel = |t: &String| (t.parse::<f64>().unwrap() * 255.0).round() as u8;
    let sets = tokens.windows(4).enumerate().filter(|(_, w)| w[3] == op);
    sets.map(|(i, w)| (i, [channel(&w[0]), channel(&w[1]), channel(&w[2])]))
        .collect()
}

fn count_op(tokens: &[String], op: &str) -> usize {
    tokens.iter().filter(|t| *t == op).count()
}

/// Stroke widths in points.
fn widths(tokens: &[String]) -> Vec<f64> {
    let sets = tokens.windows(2).filter(|w| w[1] == "w");
    sets.map(|w| w[0].parse().unwrap()).collect()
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
// ── Plot styles ─────────────────────────────────────────────────────────────

#[test]
fn a_ctb_plots_screening_lineweight_and_monochrome_but_never_true_color() {
    // One red of the color index and one TrueColor red, each in the middle of a pixel row.
    let (indexed, true_color) = (mid_row(30.0), mid_row(70.0));
    let drawing = drawing_of(vec![
        (line(10.0, indexed, 90.0, indexed), pen(RED, Some(1), 0.25)),
        (
            line(10.0, true_color, 90.0, true_color),
            pen(RED, None, 0.25),
        ),
    ]);
    let table = load_ctb_bytes("test.ctb", &ctb_bytes()).unwrap();
    let (none, mono) = (PlotStyleSpec::None, PlotStyleSpec::Monochrome);
    let red = [255, 0, 0];

    // PNG: a plot is on white paper whatever the theme, and its colors are not themed again.
    let dark = png(&drawing, RenderTheme::Dark, &none);
    assert_eq!(at(&dark, 1.0, 1.0), [0x0F, 0x14, 0x1C]);
    assert_eq!(at(&dark, 50.0, indexed), red);
    for theme in [RenderTheme::Dark, RenderTheme::Light] {
        let plotted = png(&drawing, theme, &table);
        assert_eq!(at(&plotted, 1.0, 1.0), WHITE, "{theme:?}");
        // The light gray of a screened pen stays light: paper ink would make it dark.
        let screened = at(&plotted, 50.0, indexed);
        assert!(is_near(screened, SCREENED), "{theme:?} {screened:?}");
        assert_eq!(at(&plotted, 50.0, true_color), red, "{theme:?}");
        let plotted = png(&drawing, theme, &mono);
        assert!(is_near(at(&plotted, 50.0, indexed), INK), "{theme:?}");
        assert_eq!(at(&plotted, 50.0, true_color), red, "{theme:?}");
    }

    // CADV: bit 1 of the flags, and the plotted color and width in the style.
    let sent = cadv(&drawing, &none);
    assert_eq!(sent.flags, 0);
    assert_eq!(sent.styles, [([255, 0, 0, 255], 1.0, 0)]);
    let sent = cadv(&drawing, &table);
    assert_eq!(sent.flags & CADV_FLAG_PLOT_STYLE, CADV_FLAG_PLOT_STYLE);
    let [r, g, b] = SCREENED;
    let styles = [([r, g, b, 255], 1.5, 0), ([255, 0, 0, 255], 1.0, 0)];
    assert_eq!(sent.styles, styles);
    let sent = cadv(&drawing, &mono);
    assert_eq!(sent.flags, CADV_FLAG_PLOT_STYLE);
    let [r, g, b] = INK;
    assert_eq!(sent.styles[0], ([r, g, b, 255], 1.0, 0));
    assert_eq!(sent.styles[1].0, [255, 0, 0, 255]);

    // PDF: the screened pen at 0.50 mm, and the TrueColor line as it is.
    let strokes = |spec: &PlotStyleSpec| {
        let tokens = page_tokens(&pdf(&drawing, spec));
        let colors = colors(&tokens, "RG").into_iter().map(|(_, c)| c);
        (colors.collect::<Vec<_>>(), widths(&tokens))
    };
    let half_mm = 0.5 * 72.0 / 25.4;
    let is_half_mm = |w: &f64| (w - half_mm).abs() < 0.01;
    let (as_drawn, as_drawn_widths) = strokes(&none);
    assert!(as_drawn.contains(&red) && !as_drawn.contains(&SCREENED));
    assert!(!as_drawn_widths.iter().any(is_half_mm));
    let (plotted, plotted_widths) = strokes(&table);
    assert!(plotted.contains(&SCREENED) && plotted.contains(&red));
    assert!(plotted_widths.iter().any(is_half_mm), "{plotted_widths:?}");
    let (plotted, _) = strokes(&mono);
    let inked = |colors: &[[u8; 3]]| colors.iter().filter(|c| **c == INK).count();
    assert_eq!(inked(&plotted), inked(&as_drawn) + 1);
    assert!(plotted.contains(&red));
}

// ── Wipeouts ────────────────────────────────────────────────────────────────

#[test]
fn a_wipeout_masks_what_is_drawn_before_it_and_nothing_after() {
    let square = [(40.0, 40.0), (60.0, 40.0), (60.0, 60.0), (40.0, 60.0)];
    let mask = EntityKind::Wipeout {
        boundary: square.map(|(x, y)| Point::new(x, y)).into(),
    };
    let (before, after) = (line(10.0, 50.0, 90.0, 50.0), line(10.0, 55.0, 90.0, 55.0));
    let lines = drawing_of(vec![(before.clone(), thick()), (after.clone(), thick())]);
    let mut drawing = drawing_of(vec![(before, thick()), (mask, thick()), (after, thick())]);
    let none = PlotStyleSpec::None;

    // PNG: the first line is cut where the mask is; the second runs over it.
    let shown = png(&drawing, RenderTheme::Light, &none);
    assert!(is_ink(at(&shown, 20.0, 50.0)));
    assert_eq!(at(&shown, 50.0, 50.0), WHITE);
    assert!(is_ink(at(&shown, 50.0, 55.0)));
    assert!(is_ink(at(
        &png(&lines, RenderTheme::Light, &none),
        50.0,
        50.0
    )));
    // The mask is the ground of the theme, and its frame is drawn while WIPEOUTFRAME is 1.
    let dark = png(&drawing, RenderTheme::Dark, &none);
    assert_eq!(at(&dark, 50.0, 45.0), [0x0F, 0x14, 0x1C]);
    assert!(is_ink(at(&shown, 40.0, 45.0)));

    // CADV: the mask opens a pass of its own, as a fill of a style with bit 7 set.
    let sent = cadv(&drawing, &none);
    assert_eq!(sent.passes, [1]);
    assert_eq!((sent.fills.as_slice(), sent.text_cnt), (&[1][..], 0));
    assert_eq!(sent.text_bytes, 0, "the passes follow the texts");
    let states: Vec<u8> = sent.styles.iter().map(|style| style.2).collect();
    assert_eq!(states, [0, STYLE_MASK, 0]);
    // The line before, the four sides of the frame, the line after.
    assert_eq!(sent.segs.len(), 6);
    // Without a wipeout there is no pass and no byte after the segments.
    let plain = cadv(&lines, &none);
    assert_eq!((plain.passes.len(), plain.styles.len()), (0, 1));
    assert_eq!((plain.segs.len(), plain.text_bytes), (2, 0));

    // PDF: one stroke, the white mask with its frame, then the second line.
    let tokens = page_tokens(&pdf(&drawing, &none));
    let white: Vec<usize> = colors(&tokens, "rg")
        .into_iter()
        .filter(|(_, c)| *c == WHITE)
        .map(|(i, _)| i)
        .collect();
    let [masked_at] = white[..] else {
        panic!("one white fill, not {}", white.len());
    };
    assert_eq!(count_op(&tokens[..masked_at], "S"), 1);
    let plain_tokens = page_tokens(&pdf(&lines, &none));
    assert!(colors(&plain_tokens, "rg").iter().all(|(_, c)| *c != WHITE));
    assert_eq!(count_op(&tokens, "S"), count_op(&plain_tokens, "S") + 2);

    // WIPEOUTFRAME 0 hides the frame everywhere; 2 shows it on screen only.
    drawing.wipeout_frame = 0;
    assert_eq!(
        at(&png(&drawing, RenderTheme::Light, &none), 40.0, 45.0),
        WHITE
    );
    assert_eq!(cadv(&drawing, &none).segs.len(), 2);
    let unframed = page_tokens(&pdf(&drawing, &none));
    assert_eq!(count_op(&unframed, "S"), count_op(&plain_tokens, "S") + 1);
    drawing.wipeout_frame = 2;
    assert_eq!(
        at(&png(&drawing, RenderTheme::Light, &none), 40.0, 45.0),
        WHITE
    );
    assert_eq!(cadv(&drawing, &none).segs.len(), 6);
}

// ── cad serve ───────────────────────────────────────────────────────────────

struct Server {
    addr: SocketAddr,
    token: String,
    _runtime: Runtime,
}

struct Reply {
    status: u16,
    headers: BTreeMap<String, String>,
    body: Vec<u8>,
}

impl Reply {
    fn json(&self) -> Value {
        serde_json::from_slice(&self.body)
            .unwrap_or_else(|e| panic!("{e}: {}", String::from_utf8_lossy(&self.body)))
    }
}

/// One multipart field: its name, the file name of a file field, and its content.
type Part<'a> = (&'a str, Option<&'a str>, &'a [u8]);

impl Server {
    /// Serve `file` with its directory as `--root`.
    fn start(file: &Path) -> Self {
        Self::start_in(file, file.parent().unwrap())
    }

    /// Serve `file`, a drawing or a folder of them, with `root` as `--root`.
    fn start_in(file: &Path, root: &Path) -> Self {
        let runtime = Runtime::new().unwrap();
        let args = ServeArgs {
            file: Some(file.to_path_buf()),
            diff_old: None,
            input_unit: None,
            port: 0,
            open: false,
            root: root.to_path_buf(),
            mcp_allow_write: false,
        };
        let (addr, token, _task) = runtime.block_on(start_test_server(args)).unwrap();
        Self {
            addr,
            token,
            _runtime: runtime,
        }
    }

    fn send(&self, method: &str, path: &str, headers: &[(&str, &str)], body: &[u8]) -> Reply {
        let mut head = format!(
            "{method} {path} HTTP/1.1\r\nHost: {}\r\nAuthorization: Bearer {}\r\n",
            self.addr, self.token
        );
        for (name, value) in headers {
            head += &format!("{name}: {value}\r\n");
        }
        head += &format!(
            "Content-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        );
        let mut stream = TcpStream::connect(self.addr).unwrap();
        stream.write_all(head.as_bytes()).unwrap();
        stream.write_all(body).unwrap();
        let mut reply = Vec::new();
        stream.read_to_end(&mut reply).unwrap();

        let split = reply.windows(4).position(|w| w == b"\r\n\r\n").unwrap();
        let head = String::from_utf8(reply[..split].to_vec()).unwrap();
        let mut lines = head.lines();
        let status = lines.next().unwrap().split(' ').nth(1).unwrap();
        Reply {
            status: status.parse().unwrap(),
            headers: lines
                .filter_map(|line| line.split_once(": "))
                .map(|(name, value)| (name.to_ascii_lowercase(), value.to_string()))
                .collect(),
            body: reply[split + 4..].to_vec(),
        }
    }

    fn get(&self, path: &str) -> Reply {
        self.send("GET", path, &[], b"")
    }

    fn multipart(&self, path: &str, parts: &[Part]) -> Reply {
        let mut body = Vec::new();
        for (name, file_name, content) in parts {
            write!(
                body,
                "--XX\r\nContent-Disposition: form-data; name=\"{name}\""
            )
            .unwrap();
            if let Some(file_name) = file_name {
                write!(body, "; filename=\"{file_name}\"").unwrap();
            }
            body.extend(b"\r\n\r\n");
            body.extend(*content);
            body.extend(b"\r\n");
        }
        body.extend(b"--XX--\r\n");
        let content_type = ("Content-Type", "multipart/form-data; boundary=XX");
        self.send("POST", path, &[content_type], &body)
    }

    /// The `CADV` of the world from (0, 0) to (100, 100) of a tab.
    fn viewport(&self, tab: &str, more: &str) -> Reply {
        let view = "min_x=0&min_y=0&max_x=100&max_y=100&px_w=1000&px_h=1000";
        self.get(&format!("/api/viewport?tab={tab}&{view}{more}"))
    }
}

/// An empty directory of this test below the target directory.
fn scratch(name: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("v15_{name}"));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

/// A DXF file from `<code> <value>` lines.
fn dxf(body: &str) -> Vec<u8> {
    let lines = body.lines().map(str::trim).filter(|l| !l.is_empty());
    let pairs = lines.map(|l| l.split_once(' ').unwrap());
    let text: String = pairs
        .map(|(code, value)| format!("{code}\r\n{value}\r\n"))
        .collect();
    text.into_bytes()
}

// ── Raster images ───────────────────────────────────────────────────────────

/// Red and green over blue and yellow.
const QUARTERS: [[u8; 3]; 4] = [[255, 0, 0], [0, 255, 0], [0, 0, 255], [255, 255, 0]];

fn quarters_png() -> Vec<u8> {
    let pixels = RgbaImage::from_fn(2, 2, |x, y| {
        let [r, g, b] = QUARTERS[(2 * y + x) as usize];
        Pixel([r, g, b, 255])
    });
    let mut bytes = Cursor::new(Vec::new());
    pixels.write_to(&mut bytes, ImageFormat::Png).unwrap();
    bytes.into_inner()
}

#[test]
fn an_image_beside_its_drawing_is_drawn_printed_and_served() {
    // Two pixels by two, each 20 units wide, from (10, 10), and an image whose file is missing.
    let mut doc = CadDocument::new();
    let mut placed = |handle: u64, path: &str, x: f64| {
        let handle = Handle::new(handle);
        let mut file = ImageDefinition::new(path);
        file.handle = handle;
        doc.objects
            .insert(handle, ObjectType::ImageDefinition(file));
        let mut image = RasterImage::new("", Vector3::new(x, x, 0.0), 2.0, 2.0);
        image.u_vector = Vector3::new(20.0, 0.0, 0.0);
        image.v_vector = Vector3::new(0.0, 20.0, 0.0);
        image.definition_handle = Some(handle);
        doc.add_entity(EntityType::RasterImage(image)).unwrap();
    };
    placed(0x500, "photos\\photo.png", 10.0);
    placed(0x501, "gone.jpg", 60.0);
    let dir = scratch("image");
    let (file, png_bytes) = (dir.join("plan.dxf"), quarters_png());
    fs::write(&file, DxfWriter::new(&doc).write_to_vec().unwrap()).unwrap();
    // Found by its file name, in the drawing's own directory.
    fs::write(dir.join("photo.png"), &png_bytes).unwrap();

    let scope = PathScope::new(&dir, true).unwrap();
    let drawing = load_drawing_in_scope(&file, None, &scope).unwrap();
    assert_eq!(drawing.images.len(), 1);
    assert_eq!(drawing.unresolved_images, ["gone.jpg"]);

    // PNG: the first row of the file is the top of the image.
    let shown = png(&drawing, RenderTheme::Light, &PlotStyleSpec::None);
    let centers = [(20.0, 40.0), (40.0, 40.0), (20.0, 20.0), (40.0, 20.0)];
    for ((x, y), color) in centers.into_iter().zip(QUARTERS) {
        let seen = at(&shown, x, y);
        assert!(is_near(seen, color), "({x}, {y}) is {seen:?}");
    }
    assert_eq!(at(&shown, 70.0, 30.0), WHITE);

    // PDF: one image object, drawn once.
    let printed = pdf(&drawing, &PlotStyleSpec::None);
    assert_eq!(count_op(&page_tokens(&printed), "Do"), 1);
    let has = |needle: &[u8]| printed.windows(needle.len()).any(|w| w == needle);
    assert!(has(b"/Subtype/Image"));

    // cad serve: where the image is, and its file.
    let server = Server::start(&file);
    let info = server.get("/api/info").json();
    let placement = json!({
        "id": 0, "mime": "image/png", "origin": [10.0, 10.0], "u_vec": [20.0, 0.0],
        "v_vec": [0.0, 20.0], "size_px": [2, 2], "clip": null, "layer": "0",
    });
    assert_eq!(info["images"], json!([placement]));
    assert_eq!(info["unresolved_images"], json!(["gone.jpg"]));
    let served = server.get("/api/image/t1/0");
    assert_eq!(served.status, 200);
    assert_eq!(served.headers["content-type"], "image/png");
    assert!(served.body == png_bytes);
    assert_eq!(server.get("/api/image/t1/1").status, 404);
    assert_eq!(server.get("/api/image/t9/0").status, 404);
}

// ── XREFs and sidecars ──────────────────────────────────────────────────────

/// A drawing that names `refsA.dxf` below its directory and `..outside.dxf` above it.
fn host_dxf() -> Vec<u8> {
    host_naming("refs\\A.dxf", "..\\outside.dxf")
}

/// A drawing that shows the drawings at the paths `a` and `out` as the XREFs A and OUT.
fn host_naming(a: &str, out: &str) -> Vec<u8> {
    dxf(&format!(
        "0 SECTION\n2 BLOCKS
        0 BLOCK\n8 0\n2 A\n70 4\n10 0\n20 0\n1 {a}
        0 ENDBLK\n8 0
        0 BLOCK\n8 0\n2 OUT\n70 4\n10 0\n20 0\n1 {out}
        0 ENDBLK\n8 0
        0 ENDSEC
        0 SECTION\n2 ENTITIES
        0 INSERT\n5 10\n8 0\n2 A\n10 50\n20 0
        0 INSERT\n5 12\n8 0\n2 OUT\n10 0\n20 0
        0 ENDSEC\n0 EOF"
    ))
}

/// A drawing of the one text `note`.
fn note_dxf(note: &str) -> Vec<u8> {
    dxf(&format!(
        "0 SECTION\n2 ENTITIES
        0 TEXT\n5 25\n8 0\n10 5\n20 5\n40 2.5\n1 {note}
        0 ENDSEC\n0 EOF"
    ))
}

/// A line of the color index 1 on `layer`, from (0, 10) to (0, 90).
fn wall_dxf(layer: &str) -> Vec<u8> {
    dxf(&format!(
        "0 SECTION\n2 TABLES\n0 TABLE\n2 LAYER\n70 1
        0 LAYER\n2 {layer}\n70 0\n62 1\n6 CONTINUOUS
        0 ENDTAB\n0 ENDSEC
        0 SECTION\n2 ENTITIES
        0 LINE\n5 24\n8 {layer}\n10 0\n20 10\n11 0\n21 90
        0 ENDSEC\n0 EOF"
    ))
}

fn layer_names(info: &Value) -> Vec<&str> {
    let layers = info["layers"].as_array().unwrap().iter();
    layers
        .map(|layer| layer["name"].as_str().unwrap())
        .collect()
}

#[test]
fn serve_reads_xrefs_inside_its_root_and_takes_plot_styles_and_fonts() {
    let outer = scratch("xref");
    let root = outer.join("root");
    fs::create_dir_all(root.join("refs")).unwrap();
    let (host, wall) = (host_dxf(), wall_dxf("WALL"));
    fs::write(root.join("host.dxf"), &host).unwrap();
    fs::write(root.join("refs").join("A.dxf"), &wall).unwrap();
    // A drawing above the root is there, and is not read.
    fs::write(outer.join("outside.dxf"), wall_dxf("SECRET")).unwrap();
    fs::write(root.join("site.ctb"), ctb_bytes()).unwrap();

    let server = Server::start(&root.join("host.dxf"));
    let info = server.get("/api/info").json();
    assert_eq!(layer_names(&info), ["0", "A|WALL"]);
    let escaped = json!([{ "block": "OUT", "path": "..\\outside.dxf" }]);
    assert_eq!(info["unresolved_xrefs"], escaped);
    assert_eq!(info["world_bbox"]["min_x"], 50.0);
    assert_eq!(info["default_ctb"], Value::Null);

    // The table beside the drawing is there to plot with, and one more is sent.
    let workspace = server.get("/api/workspace").json();
    assert_eq!(workspace["plot_styles"], json!(["site.ctb"]));
    assert_eq!(workspace.get("shx_fonts"), None);
    let sent = server.send("POST", "/api/plot-style?name=sent.ctb", &[], &ctb_bytes());
    assert_eq!(sent.status, 200, "{:?}", sent.json());
    let names = json!(["sent.ctb", "site.ctb"]);
    assert_eq!(
        sent.json(),
        json!({ "name": "sent.ctb", "plot_styles": names })
    );
    assert_eq!(server.get("/api/plot-style").json()["plot_styles"], names);
    // A named table is taken as well; a file that is no table is refused, empty or not.
    let named = server.send("POST", "/api/plot-style?name=named.stb", &[], &stb_bytes());
    assert_eq!(named.status, 200, "{:?}", named.json());
    let with_named = json!(["named.stb", "sent.ctb", "site.ctb"]);
    assert_eq!(named.json()["plot_styles"], with_named);
    for bytes in [&b"not a plot style table"[..], &[]] {
        let broken = server.send("POST", "/api/plot-style?name=broken.stb", &[], bytes);
        assert_eq!(broken.status, 400);
        let message = broken.json()["error"]["message"].to_string();
        assert!(message.contains("broken.stb"), "{message}");
        assert_eq!(
            server.get("/api/plot-style").json()["plot_styles"],
            with_named
        );
    }
    // The line has no plot style of its own for the named table to go by.
    let unnamed = parse_cadv(&server.viewport("t1", "&plot_style=named.stb").body);
    assert_eq!(unnamed.flags, CADV_FLAG_PLOT_STYLE);
    assert_eq!(unnamed.styles[0].0, [255, 0, 0, 255]);

    // The XREF's line is of the color index 1, which the table screens.
    let as_drawn = parse_cadv(&server.viewport("t1", "").body);
    assert_eq!((as_drawn.flags, as_drawn.segs.len()), (0, 1));
    assert_eq!(as_drawn.styles[0].0, [255, 0, 0, 255]);
    for table in ["site.ctb", "sent.ctb"] {
        let plotted = parse_cadv(&server.viewport("t1", &format!("&plot_style={table}")).body);
        let [r, g, b] = SCREENED;
        assert_eq!(plotted.flags, CADV_FLAG_PLOT_STYLE, "{table}");
        assert_eq!(plotted.styles, [([r, g, b, 255], 1.5, 0)], "{table}");
    }
    assert_eq!(server.viewport("t1", "&plot_style=none.ctb").status, 400);
    let stroked = |reply: Reply| {
        assert_eq!(reply.status, 200);
        let colors = colors(&page_tokens(&reply.body), "RG");
        colors.iter().any(|(_, c)| *c == SCREENED)
    };
    let export = "/api/export?kind=drawing_pdf&tab=t1";
    assert!(!stroked(server.send("POST", export, &[], b"")));
    let query = format!("{export}&plot_style=site.ctb");
    assert!(stroked(server.send("POST", &query, &[], b"")));
    let json_type = [("Content-Type", "application/json")];
    let body = br#"{"plot_style": "sent.ctb"}"#;
    assert!(stroked(server.send("POST", export, &json_type, body)));

    // A folder sent by the browser: the XREF is found among its files, with its table and font.
    let font = shapes_font();
    let opened = server.multipart(
        "/api/open",
        &[
            ("mode", None, b"folder"),
            ("paths", None, b"site/host.dxf"),
            ("files", Some("host.dxf"), &host),
            ("paths", None, b"site/refs/A.dxf"),
            ("files", Some("A.dxf"), &wall),
            ("paths", None, b"site/fonts/TXT.SHX"),
            ("files", Some("TXT.SHX"), &font),
            ("paths", None, b"site/up.ctb"),
            ("files", Some("up.ctb"), &ctb_bytes()),
        ],
    );
    assert_eq!(opened.status, 200, "{:?}", opened.json());
    let workspace = &opened.json()["workspace"];
    let files = json!(["site/host.dxf", "site/refs/A.dxf"]);
    assert_eq!(workspace["folder"]["files"], files);
    assert_eq!(
        workspace["plot_styles"],
        json!(["named.stb", "sent.ctb", "site.ctb", "up.ctb"])
    );
    assert_eq!(workspace["shx_fonts"], json!(["txt"]));
    let body = br#"{"file": "site/host.dxf"}"#;
    let tab = server
        .send("POST", "/api/folder/open", &json_type, body)
        .json();
    let tab = tab["tab_id"].as_str().unwrap();
    let info = server.get(&format!("/api/info?tab={tab}")).json();
    assert_eq!(layer_names(&info), ["0", "A|WALL"]);
    assert_eq!(info["unresolved_xrefs"], escaped);
    assert_eq!(parse_cadv(&server.viewport(tab, "").body).segs.len(), 1);

    // A font is sent as a form too, and bytes that are no font are refused.
    let sent = server.multipart("/api/fonts/shx", &[("file", Some("Big.shx"), &font)]);
    assert_eq!(sent.status, 200, "{:?}", sent.json());
    assert_eq!(
        sent.json(),
        json!({ "name": "big", "shx_fonts": ["big", "txt"] })
    );
    let junk = server.send("POST", "/api/fonts/shx?name=junk.shx", &[], b"junk");
    assert_eq!(junk.status, 400);
}

#[test]
fn a_served_folder_is_searched_through_the_xrefs_of_its_drawings() {
    // On disk: the folder that is served is below the root, the drawing its host shows is beside
    // it inside the root, and one more is above the root.
    let outer = scratch("folder_xref");
    let (root, site) = (outer.join("root"), outer.join("root").join("site"));
    fs::create_dir_all(&site).unwrap();
    fs::create_dir_all(root.join("shared")).unwrap();
    let host = host_naming("..\\shared\\A.dxf", "..\\..\\outside.dxf");
    fs::write(site.join("host.dxf"), host).unwrap();
    fs::write(root.join("shared").join("A.dxf"), note_dxf("WALL TYPE 3")).unwrap();
    fs::write(outer.join("outside.dxf"), note_dxf("SECRET NOTE")).unwrap();
    let server = Server::start_in(&site, &root);
    let found = |query: &str| {
        let found = server.get(&format!("/api/grep?scope=folder&q={query}"));
        assert_eq!(found.status, 200, "{:?}", found.json());
        let found = found.json();
        assert_eq!(found["errors"], json!([]));
        let matches = found["matches"].as_array().unwrap().iter();
        let files: Vec<Value> = matches.map(|m| m["file"].clone()).collect();
        files
    };
    // The text of the XREF is found in the drawing that shows it.
    assert_eq!(found("wall%20type"), ["host.dxf"]);
    assert_eq!(found("secret"), [] as [&str; 0]);

    // Sent by the browser: the XREF is among the files of the folder, and has the text too.
    let (host, wall) = (host_dxf(), note_dxf("WALL TYPE 3"));
    let opened = server.multipart(
        "/api/open",
        &[
            ("mode", None, b"folder"),
            ("paths", None, b"site/host.dxf"),
            ("files", Some("host.dxf"), &host),
            ("paths", None, b"site/refs/A.dxf"),
            ("files", Some("A.dxf"), &wall),
        ],
    );
    assert_eq!(opened.status, 200, "{:?}", opened.json());
    assert_eq!(found("wall%20type"), ["site/host.dxf", "site/refs/A.dxf"]);
    assert_eq!(found("secret"), [] as [&str; 0]);
}

// ── SHX text ────────────────────────────────────────────────────────────────

/// An `AutoCAD-86 shapes 1.0` font of 10 units above the baseline whose `L` is one stroke of 8
/// units up, 6 units wide.
fn shapes_font() -> Vec<u8> {
    let records: [(u16, &[u8]); 2] = [
        (0, b"TEST\0\x0A\x02\0\0"),
        (u16::from(b'L'), &[0, 0x84, 2, 8, 6, -8i8 as u8, 0]),
    ];
    let mut file = b"AutoCAD-86 shapes 1.0\r\n\x1A".to_vec();
    let u16s =
        |values: &[u16]| -> Vec<u8> { values.iter().flat_map(|v| v.to_le_bytes()).collect() };
    file.extend(u16s(&[0, u16::from(b'L'), records.len() as u16]));
    for (number, record) in records {
        file.extend(u16s(&[number, record.len() as u16]));
    }
    for (_, record) in records {
        file.extend(record);
    }
    file
}

fn text(content: &str, h_align: u8, rotation: f64) -> EntityKind {
    EntityKind::Text {
        pos: Point::new(30.0, 50.0),
        height: 10.0,
        rotation,
        align: TextAlign {
            h_align,
            v_align: 0,
        },
        content: content.into(),
        is_mtext: false,
        text_style: None,
    }
}

#[test]
fn text_is_stroked_in_its_shx_font_once_registered_and_falls_back_without_it() {
    // The TrueType fallback needs a font wherever this runs.
    cad::fonts::register_font_bytes(fs::read("web/fonts/cad-kr.ttf").unwrap()).unwrap();
    let styled = |kind: EntityKind| {
        let mut drawing = drawing_of(vec![(kind, thick())]);
        let style = TextStyleDef {
            font_file: "txt.shx".into(),
            big_font_file: "".into(),
            width_factor: 1.0,
        };
        // A text that names no style is of the style Standard.
        drawing.text_styles.insert("Standard".into(), style);
        drawing
    };
    let drawing = styled(text("LL", 0, 0.0));
    let none = PlotStyleSpec::None;

    // Not registered: one text, for the page to draw, and glyphs in the PDF.
    clear_shx_registry();
    let sent = cadv(&drawing, &none);
    assert_eq!((sent.text_cnt, sent.segs.len()), (1, 0));
    let glyphs = png(&drawing, RenderTheme::Light, &none);
    let typeset = page_tokens(&pdf(&drawing, &none));

    assert_eq!(
        register_shx_bytes("fonts/TXT.shx", &shapes_font()).unwrap(),
        "txt"
    );
    // CADV: the two strokes, 8 high and 6 apart, and no text.
    let sent = cadv(&drawing, &none);
    assert_eq!(sent.text_cnt, 0);
    assert_eq!(
        sent.segs,
        [[30.0, 50.0, 30.0, 58.0], [36.0, 50.0, 36.0, 58.0]]
    );
    // Centered and turned a quarter: the strokes run left from 6 below and 0 above the point.
    let turned = cadv(&styled(text("LL", 1, std::f64::consts::FRAC_PI_2)), &none);
    let rounded: Vec<[f32; 4]> = (turned.segs.iter())
        .map(|seg| seg.map(|v| (v * 1e3).round() / 1e3))
        .collect();
    assert_eq!(
        rounded,
        [[30.0, 44.0, 22.0, 44.0], [30.0, 50.0, 22.0, 50.0]]
    );
    // Right-aligned text ends at its point, and a second line is a line pitch below.
    let lines = cadv(&styled(text("LL\nL", 2, 0.0)), &none);
    let third = lines.segs[2].map(|v| (v * 1e3).round() / 1e3);
    assert_eq!(lines.segs[0], [18.0, 50.0, 18.0, 58.0]);
    assert_eq!(third, [24.0, 33.333, 24.0, 41.333]);

    // PNG: ink on the strokes and none between them, which is not what the glyphs were.
    let stroked = png(&drawing, RenderTheme::Light, &none);
    assert!(is_ink(at(&stroked, 30.0, 54.0)) && is_ink(at(&stroked, 36.0, 54.0)));
    assert_eq!(at(&stroked, 33.0, 54.0), WHITE);
    assert!(stroked.data() != glyphs.data());
    // PDF: the strokes in one more path, and the glyphs gone.
    let tokens = page_tokens(&pdf(&drawing, &none));
    assert_eq!(count_op(&tokens, "S"), count_op(&typeset, "S") + 1);
    assert!(count_op(&tokens, "BT") < count_op(&typeset, "BT"));

    // A character the font lacks leaves the whole text to the fallback.
    let sent = cadv(&styled(text("LX", 0, 0.0)), &none);
    assert_eq!((sent.text_cnt, sent.segs.len()), (1, 0));
    clear_shx_registry();
    assert_eq!(cadv(&drawing, &none).text_cnt, 1);
}

#[test]
fn truecolor_pastel_solid_hatch_keeps_its_color_while_aci7_and_bylayer_darken() {
    let rect_hatch = |x0: f64, y0: f64, x1: f64, y1: f64| EntityKind::Hatch {
        style: HatchStyle::Normal,
        loops: vec![HatchLoop {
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
        }]
        .into(),
        solid: true,
        pattern: "SOLID".into(),
        acadrust_area: None,
        pattern_lines: Box::default(),
        ocs: cad::spatial::Affine2d::IDENTITY,
    };
    let pastel = Rgba::rgb(0xF8, 0xFA, 0xFC);
    let undeclared = RawStyle {
        layer: "UNDECLARED".into(),
        ..RawStyle::default()
    };
    let drawing = drawing_of(vec![
        (rect_hatch(5.0, 20.0, 30.0, 80.0), pen(pastel, None, 0.25)),
        (
            rect_hatch(35.0, 20.0, 60.0, 80.0),
            pen(Rgba::WHITE, Some(7), 0.25),
        ),
        (rect_hatch(65.0, 20.0, 90.0, 80.0), undeclared),
    ]);
    let none = PlotStyleSpec::None;

    // Light PNG: TrueColor pastel stays #F8FAFC; ACI 7 and undeclared ByLayer darken to paper ink.
    let light = png(&drawing, RenderTheme::Light, &none);
    assert!(
        is_near(at(&light, 17.5, 50.0), [0xF8, 0xFA, 0xFC]),
        "got {:?}",
        at(&light, 17.5, 50.0)
    );
    assert!(is_ink(at(&light, 47.5, 50.0)));
    assert!(is_ink(at(&light, 77.5, 50.0)));

    // Plotter PNG: Plotter fill #E5E7EB still applies to every hatch.
    let plotter = png(&drawing, RenderTheme::Plotter, &none);
    assert!(is_near(at(&plotter, 17.5, 50.0), [0xE5, 0xE7, 0xEB]));

    // Light SVG: pastel stays #F8FAFC while ACI 7 darkens to #111827.
    let mut svg = Vec::new();
    write_drawing_svg(&drawing, RenderTheme::Light, &mut svg).unwrap();
    let svg = String::from_utf8(svg).unwrap();
    assert!(svg.contains("fill=\"#F8FAFC\""), "{svg}");
    assert!(svg.contains("fill=\"#111827\""), "{svg}");

    // PDF: #F8FAFC RGB (0.9725 0.9804 0.9882) is emitted literally alongside dark ink for ACI 7.
    let tokens = page_tokens(&pdf(&drawing, &none));
    assert!(
        tokens.windows(4).any(|w| {
            w[3] == "rg"
                && w[0].parse::<f64>().is_ok_and(|r| r > 0.96)
                && w[1].parse::<f64>().is_ok_and(|g| g > 0.97)
                && w[2].parse::<f64>().is_ok_and(|b| b > 0.98)
        }),
        "expected literal pastel fill in PDF tokens"
    );

    // CADV: TrueColor solid hatch carries STYLE_LITERAL_COLOR (0x40); ACI 7 and fallback do not.
    let sent = cadv(&drawing, &none);
    let pastel_rgba = [pastel.r, pastel.g, pastel.b, pastel.a];
    assert!(
        sent.styles
            .iter()
            .any(|&(rgba, _, state)| rgba == pastel_rgba && (state & STYLE_LITERAL_COLOR) != 0)
    );
    assert!(
        sent.styles
            .iter()
            .filter(|&&(rgba, _, _)| rgba != pastel_rgba)
            .all(|&(_, _, state)| (state & STYLE_LITERAL_COLOR) == 0)
    );
}

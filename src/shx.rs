//! AutoCAD SHX stroke fonts: compiled `shapes`, `unifont`, and `bigfont` files, and the strokes of a
//! text drawn with the ones a user has supplied. Text whose fonts were not supplied is left to the
//! TrueType path, so nothing here reads a disk or reports a missing font.

use std::collections::HashMap;
use std::f64::consts::FRAC_PI_4;
use std::sync::{Arc, LazyLock, PoisonError, RwLock};

use acadrust::io::dxf::code_page::{LegacyEncoding, encoding_from_code_page};

/// One stroke, from point to point.
type Segment = ((f64, f64), (f64, f64));
/// A shape number and the bytes of its record.
type Records<'a> = Vec<(u16, &'a [u8])>;

/// How deep a subshape may call a subshape: a font whose shapes call each other in a circle stops
/// here instead of overflowing the stack.
const MAX_SUBSHAPE_DEPTH: u32 = 16;
/// The bytecode one glyph may run, subshapes included: the size of the longest record, which only
/// shapes calling each other in a circle exceed.
const MAX_GLYPH_BYTES: usize = 1 << 16;
/// The file type ends within this many bytes.
const HEADER_MAX: usize = 64;
/// Arcs are drawn as chords of at most this angle.
const ARC_STEP: f64 = FRAC_PI_4 / 4.0;
/// The 16 directions of a vector byte. They are not unit vectors: a diagonal is as wide as it is
/// tall.
const DIRECTIONS: [(f64, f64); 16] = [
    (1.0, 0.0),
    (1.0, 0.5),
    (1.0, 1.0),
    (0.5, 1.0),
    (0.0, 1.0),
    (-0.5, 1.0),
    (-1.0, 1.0),
    (-1.0, 0.5),
    (-1.0, 0.0),
    (-1.0, -0.5),
    (-1.0, -1.0),
    (-0.5, -1.0),
    (0.0, -1.0),
    (0.5, -1.0),
    (1.0, -1.0),
    (1.0, -0.5),
];

static SHX: LazyLock<RwLock<HashMap<String, Arc<ShxFont>>>> = LazyLock::new(Default::default);

/// The strokes of one line of text, with the baseline on `Y = 0` and the text running from `X = 0`
/// to `width`.
#[derive(Debug, Clone, PartialEq)]
pub struct ShxStrokes {
    pub segments: Vec<((f64, f64), (f64, f64))>,
    pub width: f64,
    pub ascent: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Shapes,
    Unifont,
    Bigfont,
}

/// A compiled SHX font: the bytecode of every shape by its number.
#[derive(Debug, Clone)]
pub struct ShxFont {
    kind: Kind,
    above: f64,
    /// The width of the cell that the primitives of an extended Big Font are drawn in.
    cell_width: f64,
    /// An extended Big Font places a primitive with a width and a height, any other with a height.
    extended: bool,
    glyphs: HashMap<u16, Box<[u8]>>,
}

impl ShxFont {
    /// Reads a compiled SHX file. `None` for anything else, a `.shp` source or a TrueType font
    /// too, and for a file that holds no shape.
    pub fn parse(bytes: &[u8]) -> Option<Self> {
        let end = bytes.iter().take(HEADER_MAX).position(|b| *b == 0x1A)?;
        let header = std::str::from_utf8(&bytes[..end])
            .ok()?
            .to_ascii_lowercase();
        let body = end + 1;
        let (kind, records) = if !header.starts_with("autocad-86 ") {
            return None;
        } else if header.contains("unifont") {
            (Kind::Unifont, unifont_records(bytes, body))
        } else if header.contains("bigfont") {
            // A compiled file holds the size of a directory entry first; one without it reads too.
            let records = bigfont_records(bytes, body + 2).or_else(|| bigfont_records(bytes, body));
            (Kind::Bigfont, records?)
        } else if header.contains("shapes") {
            (Kind::Shapes, shape_records(bytes, body)?)
        } else {
            return None;
        };
        let mut info: &[u8] = &[];
        let mut glyphs = HashMap::with_capacity(records.len());
        for (number, record) in records {
            // A record opens with the name of its shape, which a font leaves empty or, in a Big
            // Font, spells as the character itself.
            let name_end = record.iter().position(|b| *b == 0);
            let code = name_end.map_or(record, |nul| &record[nul + 1..]);
            if number == 0 {
                info = code;
            } else {
                glyphs.insert(number, Box::from(code));
            }
        }
        if glyphs.is_empty() {
            return None;
        }
        // Shape 0 describes the font: `above, below, modes`, or `height, 0, modes, width` in an
        // extended Big Font. A shape file has none and is drawn in its own units.
        let above = info.first().map_or(1.0, |above| f64::from((*above).max(1)));
        let extended = kind == Kind::Bigfont && matches!(info, [_, 0, _, width, ..] if *width != 0);
        let cell_width = if extended { f64::from(info[3]) } else { above };
        Some(Self {
            kind,
            above,
            cell_width,
            extended,
            glyphs,
        })
    }

    /// The height of a capital letter in font units, which text is scaled by.
    pub fn above(&self) -> f64 {
        self.above
    }

    /// The number of the shape that draws `ch`, when the font has one.
    fn shape_of(&self, ch: char, big_font_encoding: Option<LegacyEncoding>) -> Option<u16> {
        let number = match self.kind {
            _ if ch.is_ascii() => ch as u16,
            Kind::Shapes => shapes_symbol(ch)?,
            Kind::Unifont => u16::try_from(u32::from(ch)).ok()?,
            Kind::Bigfont => {
                let mut utf8 = [0; 4];
                let (bytes, _, unmappable) = big_font_encoding?.encode(ch.encode_utf8(&mut utf8));
                match (unmappable, &bytes[..]) {
                    (false, &[lead, trail]) => u16::from_be_bytes([lead, trail]),
                    (false, &[byte]) => u16::from(byte),
                    _ => return None,
                }
            }
        };
        self.glyphs.contains_key(&number).then_some(number)
    }

    /// Draws shape `number` from `x` on the baseline, with `unit` the size of a font unit along X
    /// and Y, and returns how far the pen advanced.
    fn draw(&self, number: u16, x: f64, unit: (f64, f64), out: &mut Vec<Segment>) -> f64 {
        let pen = Pen {
            x: 0.0,
            y: 0.0,
            scale: 1.0,
            // A shape starts with the pen down, a Big Font glyph with it up.
            down: self.kind != Kind::Bigfont,
            origin: (x, 0.0),
            unit,
        };
        let mut plot = Plotter {
            pen,
            stack: Vec::new(),
            budget: MAX_GLYPH_BYTES,
            out,
        };
        self.run(number, 0, &mut plot);
        plot.pen.x * unit.0
    }

    /// Runs the bytecode of shape `number` with the pen where the caller left it.
    fn run(&self, number: u16, depth: u32, plot: &mut Plotter) {
        let Some(bytes) = self.glyphs.get(&number) else {
            return;
        };
        if depth > MAX_SUBSHAPE_DEPTH {
            return;
        }
        let mut codes = Codes { bytes, at: 0 };
        let mut skip = false;
        while codes.at < bytes.len() && plot.budget > 0 {
            let start = codes.at;
            let op = codes.u8();
            // A skipped command still reads its arguments.
            let draw = !std::mem::take(&mut skip);
            match op {
                0x00 => break,
                0x01 | 0x02 if draw => plot.pen.down = op == 0x01,
                0x03 | 0x04 => {
                    let factor = f64::from(codes.u8());
                    if draw && factor != 0.0 {
                        plot.pen.scale *= if op == 0x03 { 1.0 / factor } else { factor };
                    }
                }
                0x05 if draw => plot.stack.push((plot.pen.x, plot.pen.y)),
                0x06 if draw => {
                    if let Some((x, y)) = plot.stack.pop() {
                        (plot.pen.x, plot.pen.y) = (x, y);
                    }
                }
                0x07 => {
                    let (subshape, cell) = self.subshape(&mut codes);
                    if draw {
                        self.call(subshape, cell, depth, plot);
                    }
                }
                0x08 => {
                    let (dx, dy) = (codes.i8(), codes.i8());
                    if draw {
                        plot.move_by(dx, dy);
                    }
                }
                0x09 => loop {
                    let (dx, dy) = (codes.i8(), codes.i8());
                    if (dx, dy) == (0.0, 0.0) {
                        break;
                    }
                    if draw {
                        plot.move_by(dx, dy);
                    }
                },
                0x0A => {
                    let (radius, spec) = (codes.u8(), codes.u8() as i8);
                    if draw {
                        plot.octant_arc(f64::from(radius), (0, 0), spec);
                    }
                }
                0x0B => {
                    let offsets = (codes.u8(), codes.u8());
                    let radius = u16::from_be_bytes([codes.u8(), codes.u8()]);
                    let spec = codes.u8() as i8;
                    if draw {
                        plot.octant_arc(f64::from(radius), offsets, spec);
                    }
                }
                0x0C => {
                    let (dx, dy, bulge) = (codes.i8(), codes.i8(), codes.i8());
                    if draw {
                        plot.bulge_to(dx, dy, bulge);
                    }
                }
                0x0D => loop {
                    let (dx, dy) = (codes.i8(), codes.i8());
                    if (dx, dy) == (0.0, 0.0) {
                        break;
                    }
                    let bulge = codes.i8();
                    if draw {
                        plot.bulge_to(dx, dy, bulge);
                    }
                },
                // The next command is for vertical text only, and this text runs horizontally.
                0x0E => skip = true,
                0x10.. if draw => {
                    let (dx, dy) = DIRECTIONS[usize::from(op & 0x0F)];
                    let length = f64::from(op >> 4);
                    plot.move_by(length * dx, length * dy);
                }
                _ => {}
            }
            plot.budget = plot.budget.saturating_sub(codes.at - start);
        }
    }

    /// The arguments of command 7: the subshape, and for a Big Font primitive the
    /// `[x, y, width, height]` of the cell it is fitted into.
    fn subshape(&self, codes: &mut Codes) -> (u16, Option<[f64; 4]>) {
        match self.kind {
            Kind::Shapes => (u16::from(codes.u8()), None),
            Kind::Unifont => (u16::from_be_bytes([codes.u8(), codes.u8()]), None),
            Kind::Bigfont => match codes.u8() {
                0 => {
                    let number = u16::from_be_bytes([codes.u8(), codes.u8()]);
                    let (x, y) = (codes.i8(), codes.i8());
                    let width = self.extended.then(|| f64::from(codes.u8()));
                    let height = f64::from(codes.u8());
                    (number, Some([x, y, width.unwrap_or(height), height]))
                }
                number => (u16::from(number), None),
            },
        }
    }

    /// A subshape continues with the caller's pen and leaves it where it ends. A Big Font
    /// primitive is drawn in its own cell instead, and the caller's pen stays where it was.
    fn call(&self, number: u16, cell: Option<[f64; 4]>, depth: u32, plot: &mut Plotter) {
        let Some([x, y, width, height]) = cell else {
            return self.run(number, depth + 1, plot);
        };
        let caller = plot.pen;
        let Pen {
            scale,
            origin,
            unit,
            ..
        } = caller;
        plot.pen = Pen {
            x: 0.0,
            y: 0.0,
            scale: 1.0,
            down: false,
            origin: (
                origin.0 + (caller.x + x * scale) * unit.0,
                origin.1 + (caller.y + y * scale) * unit.1,
            ),
            unit: (
                unit.0 * scale * width / self.cell_width,
                unit.1 * scale * height / self.above,
            ),
        };
        self.run(number, depth + 1, plot);
        plot.pen = caller;
    }
}

/// `first, last, count`, an index of `(number, length)`, then the records in the order of the index.
fn shape_records(bytes: &[u8], at: usize) -> Option<Records<'_>> {
    let count = usize::from(u16_at(bytes, at + 4)?);
    let mut data = at + 6 + count * 4;
    (0..count)
        .map(|i| {
            let entry = at + 6 + i * 4;
            let length = usize::from(u16_at(bytes, entry + 2)?);
            let record = bytes.get(data..data + length)?;
            data += length;
            Some((u16_at(bytes, entry)?, record))
        })
        .collect()
}

/// A count, then `(number, length, record)` one after another to the end of the file. Files write the
/// count as 4 bytes, so its upper half and the 2 bytes after it read as the header of shape 0.
fn unifont_records(bytes: &[u8], at: usize) -> Records<'_> {
    let mut records = Vec::new();
    let mut next = at + 2;
    while let (Some(number), Some(length)) = (u16_at(bytes, next), u16_at(bytes, next + 2)) {
        let data = next + 4;
        let Some(record) = bytes.get(data..data + usize::from(length)) else {
            break;
        };
        records.push((number, record));
        next = data + record.len();
    }
    records
}

/// `count, ranges`, the lead-byte ranges, then a directory of `(number, length, offset)` whose
/// offsets are from the start of the file. `None` unless every used entry points at a record after
/// the directory, which is what tells the two header layouts apart.
fn bigfont_records(bytes: &[u8], at: usize) -> Option<Records<'_>> {
    let count = usize::from(u16_at(bytes, at)?);
    let ranges = usize::from(u16_at(bytes, at + 2)?);
    let directory = at + 4 + ranges * 4;
    let mut records = Vec::new();
    for entry in (0..count).map(|i| directory + i * 8) {
        let (number, length) = (u16_at(bytes, entry)?, u16_at(bytes, entry + 2)?);
        let offset = bytes.get(entry + 4..entry + 8)?;
        let offset = u32::from_le_bytes([offset[0], offset[1], offset[2], offset[3]]) as usize;
        // The directory is a hash table, and its unused slots are zero.
        if (number, length, offset) == (0, 0, 0) {
            continue;
        }
        if offset < directory + count * 8 {
            return None;
        }
        let record = bytes.get(offset..offset.checked_add(usize::from(length))?)?;
        records.push((number, record));
    }
    (!records.is_empty()).then_some(records)
}

fn u16_at(bytes: &[u8], at: usize) -> Option<u16> {
    let pair = bytes.get(at..at + 2)?;
    Some(u16::from_le_bytes([pair[0], pair[1]]))
}

/// The bytecode of one shape. Past its end it reads zeros, which end every list and the shape.
struct Codes<'a> {
    bytes: &'a [u8],
    at: usize,
}

impl Codes<'_> {
    fn u8(&mut self) -> u8 {
        let byte = self.bytes.get(self.at).copied().unwrap_or(0);
        self.at += 1;
        byte
    }

    fn i8(&mut self) -> f64 {
        f64::from(self.u8() as i8)
    }
}

/// Where the pen is in font units, and what a font unit is in the text: `origin + (x, y) * unit`.
#[derive(Clone, Copy)]
struct Pen {
    x: f64,
    y: f64,
    scale: f64,
    down: bool,
    origin: (f64, f64),
    unit: (f64, f64),
}

/// One glyph being drawn.
struct Plotter<'a> {
    pen: Pen,
    stack: Vec<(f64, f64)>,
    budget: usize,
    out: &'a mut Vec<Segment>,
}

impl Plotter<'_> {
    fn line_to(&mut self, x: f64, y: f64) {
        let Pen { origin, unit, .. } = self.pen;
        let place = |x: f64, y: f64| (origin.0 + x * unit.0, origin.1 + y * unit.1);
        let (from, to) = (place(self.pen.x, self.pen.y), place(x, y));
        if self.pen.down && from != to {
            self.out.push((from, to));
        }
        (self.pen.x, self.pen.y) = (x, y);
    }

    fn move_by(&mut self, dx: f64, dy: f64) {
        let Pen { x, y, scale, .. } = self.pen;
        self.line_to(x + dx * scale, y + dy * scale);
    }

    /// An arc around `center` from the pen, which is at the angle `start`, to `end`.
    fn arc_to(&mut self, center: (f64, f64), start: f64, sweep: f64, end: (f64, f64)) {
        let radius = (self.pen.x - center.0).hypot(self.pen.y - center.1);
        let chords = (sweep.abs() / ARC_STEP).ceil().max(1.0) as usize;
        for i in 1..chords {
            let angle = start + sweep * i as f64 / chords as f64;
            self.line_to(
                center.0 + radius * angle.cos(),
                center.1 + radius * angle.sin(),
            );
        }
        self.line_to(end.0, end.1);
    }

    /// Commands 10 and 11. `spec` is `(-)0SC`: from octant `S` over `C` octants, clockwise when
    /// negative. `offsets` move the start and the end into their octants, in 256ths of one.
    fn octant_arc(&mut self, radius: f64, offsets: (u8, u8), spec: i8) {
        let turn = if spec < 0 { -1.0 } else { 1.0 };
        let spec = spec.unsigned_abs();
        let first = f64::from((spec >> 4) & 7);
        let mut octants = f64::from(spec & 7);
        if octants == 0.0 {
            octants = 8.0;
        }
        // An end offset is measured from the start of the last octant, not from its end.
        if offsets.1 != 0 {
            octants -= 1.0;
        }
        let start = (first + turn * f64::from(offsets.0) / 256.0) * FRAC_PI_4;
        let end = (first + turn * (octants + f64::from(offsets.1) / 256.0)) * FRAC_PI_4;
        let radius = radius * self.pen.scale;
        let center = (
            self.pen.x - radius * start.cos(),
            self.pen.y - radius * start.sin(),
        );
        let end_point = (center.0 + radius * end.cos(), center.1 + radius * end.sin());
        self.arc_to(center, start, end - start, end_point);
    }

    /// Commands 12 and 13: a displacement whose arc rises `bulge / 127` of half the chord, to the
    /// right of the way when positive, so 127 is a counterclockwise semicircle.
    fn bulge_to(&mut self, dx: f64, dy: f64, bulge: f64) {
        let Pen { x, y, scale, .. } = self.pen;
        let (dx, dy) = (dx * scale, dy * scale);
        let end = (x + dx, y + dy);
        let bulge = (bulge / 127.0).max(-1.0);
        if bulge == 0.0 || (dx, dy) == (0.0, 0.0) {
            return self.line_to(end.0, end.1);
        }
        // The center lies left of the chord's middle by this much of the chord.
        let left = (1.0 - bulge * bulge) / (4.0 * bulge);
        let center = (x + dx / 2.0 - dy * left, y + dy / 2.0 + dx * left);
        let start = (y - center.1).atan2(x - center.0);
        self.arc_to(center, start, 4.0 * bulge.atan(), end);
    }
}

/// Where a `shapes` font keeps the symbols of `%%d`, `%%p`, and `%%c`.
fn shapes_symbol(ch: char) -> Option<u16> {
    match ch {
        '°' => Some(127),
        '±' => Some(128),
        'Ø' | '⌀' => Some(129),
        _ => None,
    }
}

/// The strokes of `text`, and whether every character of it had a glyph.
fn layout(
    text: &str,
    height: f64,
    width_factor: f64,
    primary: Option<&ShxFont>,
    big_font: Option<&ShxFont>,
    code_page: &str,
) -> (ShxStrokes, bool) {
    // A Big Font numbers its glyphs in the drawing's code page, Korean when the drawing names
    // none: `encoding_from_code_page` reads an empty name as Windows-1252.
    let encoding = Some(code_page.trim())
        .filter(|page| !page.is_empty())
        .and_then(encoding_from_code_page)
        .or_else(|| encoding_from_code_page("ANSI_949"));
    let mut segments = Vec::new();
    let mut width = 0.0;
    let mut complete = true;
    for ch in text.chars() {
        // The Big Font draws what is not ASCII, except the three symbols a text font has itself.
        let fonts = if ch.is_ascii() || shapes_symbol(ch).is_some() {
            [primary, big_font]
        } else {
            [big_font, primary]
        };
        let glyph = fonts
            .into_iter()
            .flatten()
            .find_map(|font| Some((font, font.shape_of(ch, encoding)?)));
        match glyph {
            Some((font, number)) => {
                let unit = height / font.above();
                width += font.draw(number, width, (unit * width_factor, unit), &mut segments);
            }
            None => complete &= ch.is_control(),
        }
    }
    let strokes = ShxStrokes {
        segments,
        width,
        ascent: height,
    };
    (strokes, complete)
}

/// The strokes of `text` at `height` in the given fonts: ASCII from `primary`, the rest from
/// `big_font` through `code_page`, each falling back to the other. A character that neither font
/// draws is left out.
pub fn layout_text_with_fonts(
    text: &str,
    height: f64,
    width_factor: f64,
    primary: Option<&ShxFont>,
    big_font: Option<&ShxFont>,
    code_page: &str,
) -> ShxStrokes {
    layout(text, height, width_factor, primary, big_font, code_page).0
}

/// The name a font is registered and looked up by: its file name in lowercase, without the
/// directory and without `.shx`.
fn registry_key(name: &str) -> String {
    let file = name.rsplit(['/', '\\']).next().unwrap_or(name);
    let file = file.trim().to_lowercase();
    match file.strip_suffix(".shx") {
        Some(stem) => stem.to_string(),
        None => file,
    }
}

/// Registers the SHX file `bytes` under the name of its file and returns the name it is looked up
/// by. Bytes that are not a compiled SHX font are refused.
pub fn register_shx_bytes(name: &str, bytes: &[u8]) -> Result<String, String> {
    let key = registry_key(name);
    if key.is_empty() {
        return Err("an SHX font needs a file name".to_string());
    }
    let font = ShxFont::parse(bytes).ok_or_else(|| format!("{name} is not an SHX font file"))?;
    SHX.write()
        .unwrap_or_else(PoisonError::into_inner)
        .insert(key.clone(), Arc::new(font));
    Ok(key)
}

/// Forgets every registered font.
pub fn clear_shx_registry() {
    SHX.write().unwrap_or_else(PoisonError::into_inner).clear();
}

/// The names of the registered fonts, sorted.
pub fn registered_shx_names() -> Vec<String> {
    let fonts = SHX.read().unwrap_or_else(PoisonError::into_inner);
    let mut names: Vec<String> = fonts.keys().cloned().collect();
    names.sort_unstable();
    names
}

/// The strokes of `text` in the registered fonts of a text style. `None` when neither `font_file`
/// nor `big_font_file` is registered, or when they lack a character of the text, so that the
/// caller draws the whole text with a TrueType font instead of part of it.
pub fn shape_text_strokes(
    text: &str,
    height: f64,
    width_factor: f64,
    font_file: &str,
    big_font_file: &str,
    code_page: &str,
) -> Option<ShxStrokes> {
    let (primary, big_font) = {
        let fonts = SHX.read().unwrap_or_else(PoisonError::into_inner);
        let font = |file: &str| fonts.get(&registry_key(file)).cloned();
        (font(font_file), font(big_font_file))
    };
    if primary.is_none() && big_font.is_none() {
        return None;
    }
    let (strokes, complete) = layout(
        text,
        height,
        width_factor,
        primary.as_deref(),
        big_font.as_deref(),
        code_page,
    );
    complete.then_some(strokes)
}

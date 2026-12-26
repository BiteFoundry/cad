//! Vector PDF (PDFIMPORT) importer built on hayro-syntax.
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use acadrust::entities::{
    BoundaryEdge, BoundaryPath, Hatch, Line, LwPolyline, PolylineEdge, Text, hatch::HatchStyleType,
};
use acadrust::tables::{Layer, LineType, LineTypeElement};
use acadrust::types::{Color, Handle, LineWeight, Vector2, Vector3};
use acadrust::{CadDocument, EntityType};
use anyhow::{Result, anyhow, ensure};
use hayro_syntax::content::{Operator, UntypedIter};
use hayro_syntax::object::{
    Array, Dict, Name, Number, Object, ObjectIdentifier, Stream, String as PdfString,
};
use hayro_syntax::page::Resources;
use hayro_syntax::reader::{Reader, ReaderExt};
use serde::{Deserialize, Serialize};

use crate::clip_poly::{clip_segment_polygon, point_in_polygon};
use crate::edit::{EditSession, EditSummary};
use crate::model::Unit;
use crate::spatial::{Affine2d, Point};

#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct PdfImportOptions {
    /// One-based page numbers in sheet order. Empty selects page 1.
    pub pages: Vec<usize>,
    /// 100 restores a sheet printed at 1:100 to model size.
    pub scale: f64,
    pub layer_prefix: Option<String>,
    pub import_text: bool,
    pub import_fills: bool,
    /// Chord tolerance in model millimeters.
    pub bezier_tol_mm: f64,
    /// Horizontal gap in paper millimeters.
    pub page_gap_mm: f64,
}

impl Default for PdfImportOptions {
    fn default() -> Self {
        Self {
            pages: vec![],
            scale: 1.0,
            layer_prefix: None,
            import_text: true,
            import_fills: true,
            bezier_tol_mm: 0.25,
            page_gap_mm: 50.0,
        }
    }
}

#[derive(Debug, Clone, Serialize, Default)]
pub struct PdfImportSummary {
    pub page_count_total: usize,
    pub pages_imported: Vec<usize>,
    pub scale: f64,
    pub lines: usize,
    pub polylines: usize,
    pub hatches: usize,
    pub texts: usize,
    pub layers: Vec<String>,
    pub entity_count: usize,
}

pub fn import_pdf_to_dxf(
    pdf_bytes: &[u8],
    target_unit: Unit,
    opts: &PdfImportOptions,
) -> Result<(Vec<u8>, PdfImportSummary)> {
    let mut session = EditSession::new_blank(target_unit);
    let (summary, _) = import_pdf_into_session(&mut session, target_unit, pdf_bytes, opts)?;
    Ok((session.export_dxf_bytes()?, summary))
}

// Pdf::new can open an encrypted document with an empty password. Check the
// actual trailer (or xref stream dictionary), since hayro exposes no flag.
fn trailer(bytes: &[u8]) -> Option<Dict<'_>> {
    let start = bytes.windows(9).rposition(|w| w == b"startxref")?;
    let mut reader = Reader::new(&bytes[start + 9..]);
    reader.skip_white_spaces();
    let offset = usize::try_from(reader.read_without_context::<Number>()?.as_i64()).ok()?;
    let tail = bytes.get(offset..start)?;
    let index = if tail.starts_with(b"xref") {
        tail.windows(7).rposition(|w| w == b"trailer")? + 7
    } else {
        tail.windows(2).position(|w| w == b"<<")?
    };
    let mut reader = Reader::new(&tail[index..]);
    reader.skip_white_spaces_and_comments();
    reader.read_without_context()
}

pub fn import_pdf_into_session(
    session: &mut EditSession,
    target_unit: Unit,
    pdf_bytes: &[u8],
    opts: &PdfImportOptions,
) -> Result<(PdfImportSummary, Option<EditSummary>)> {
    ensure!(
        opts.scale.is_finite()
            && opts.scale > 0.
            && opts.bezier_tol_mm.is_finite()
            && opts.bezier_tol_mm > 0.
            && opts.page_gap_mm.is_finite(),
        "PDF scale and curve tolerance must be positive and finite, and sheet gap finite"
    );
    ensure!(
        pdf_bytes.windows(5).any(|w| w == b"%PDF-"),
        "invalid PDF header"
    );
    ensure!(
        !trailer(pdf_bytes).is_some_and(|d| d.contains_key(b"Encrypt")),
        "encrypted PDF: export an unencrypted copy first"
    );
    let pdf = hayro_syntax::Pdf::new(pdf_bytes.to_vec()).map_err(|err| match err {
        hayro_syntax::LoadPdfError::Decryption(_) => {
            anyhow!("encrypted PDF: export an unencrypted copy first")
        }
        _ => anyhow!("invalid PDF"),
    })?;
    let count = pdf.pages().len();
    let pages = if opts.pages.is_empty() {
        &[1][..]
    } else {
        &opts.pages
    };
    for page in pages {
        ensure!(
            (1..=count).contains(page),
            "PDF page {page} out of range (1..={count})"
        );
    }
    let mm = Unit::Millimeters.scale_to(target_unit);
    let pt = (25.4 / 72.) * opts.scale * mm;
    let mut import = Import {
        opts,
        mm,
        doc: session.doc().clone(),
        created: vec![],
        summary: PdfImportSummary {
            pages_imported: pages.to_vec(),
            page_count_total: count,
            scale: opts.scale,
            ..Default::default()
        },
        active: HashSet::new(),
        fonts: HashMap::new(),
    };
    let mut x = 0.;
    for &page in pages {
        let page = &pdf.pages()[page - 1];
        let sheet = Affine2d {
            a: pt,
            d: pt,
            tx: x,
            ..Default::default()
        };
        let ctm = matrix(page.initial_transform(false).as_coeffs()).then(sheet);
        let (w, h) = page.render_dimensions();
        let clip = vec![rectangle(sheet, 0., 0., w.into(), h.into())];
        let state = State {
            ctm,
            clip: Rc::new(clip),
            width: 1.,
            layer: "0".into(),
            text: TextState {
                horizontal: 1.,
                ..Default::default()
            },
            ..Default::default()
        };
        if let Some(data) = page.page_stream() {
            import.walk(data, page.resources(), state)?;
        } else if page.raw().get::<Stream>(b"Contents").is_some() {
            return Err(anyhow!("cannot decode PDF page contents"));
        }
        x += f64::from(w) * pt + opts.page_gap_mm * opts.scale * mm;
    }
    import.summary.entity_count = import.created.len();
    let edit = (!import.created.is_empty())
        .then(|| session.commit_document(import.doc, import.created, vec![], vec![]));
    Ok((import.summary, edit))
}

struct Import<'a> {
    opts: &'a PdfImportOptions,
    mm: f64,
    doc: CadDocument,
    created: Vec<Handle>,
    summary: PdfImportSummary,
    active: HashSet<ObjectIdentifier>,
    fonts: HashMap<ObjectIdentifier, Rc<Font>>,
}

type Ring = Vec<Point>;
type Region = Vec<Ring>;

// Affine2d stores rows, PDF stores columns.
fn matrix([a, c, b, d, tx, ty]: [f64; 6]) -> Affine2d {
    Affine2d { a, b, c, d, tx, ty }
}

fn rectangle(m: Affine2d, x: f64, y: f64, r: f64, t: f64) -> Ring {
    [(x, y), (r, y), (r, t), (x, t), (x, y)]
        .map(|(x, y)| m.apply(Point::new(x, y)))
        .to_vec()
}

fn midpoint(a: Point, b: Point) -> Point {
    Point::new(a.x.midpoint(b.x), a.y.midpoint(b.y))
}

fn side(a: Point, b: Point, p: Point) -> f64 {
    (b.x - a.x) * (p.y - a.y) - (b.y - a.y) * (p.x - a.x)
}

fn deviation(a: Point, b: Point, p: Point) -> f64 {
    let len = a.dist(b);
    if len < 1e-9 {
        return p.dist(a);
    }
    let t = ((p.x - a.x) * (b.x - a.x) + (p.y - a.y) * (b.y - a.y)) / (len * len);
    if t <= 0. {
        p.dist(a)
    } else if t >= 1. {
        p.dist(b)
    } else {
        side(a, b, p).abs() / len
    }
}

fn cubic(path: &mut Ring, b: Point, c: Point, d: Point, tol: f64) {
    let mut stack = vec![(*path.last().unwrap(), b, c, d)];
    while let Some((a, b, c, d)) = stack.pop() {
        if deviation(a, d, b).max(deviation(a, d, c)) <= tol {
            path.push(d);
            continue;
        }
        let (ab, bc, cd) = (midpoint(a, b), midpoint(b, c), midpoint(c, d));
        let (left, right) = (midpoint(ab, bc), midpoint(bc, cd));
        let mid = midpoint(left, right);
        stack.push((mid, right, cd, d));
        stack.push((a, ab, left, mid));
    }
}

fn edges(paths: &[Ring]) -> impl Iterator<Item = (Point, Point)> + '_ {
    paths.iter().filter(|p| p.len() >= 3).flat_map(|p| {
        p.iter()
            .copied()
            .zip(p.iter().copied().cycle().skip(1))
            .filter(|(a, b)| a != b)
    })
}

fn inside(p: Point, clip: &[Ring]) -> bool {
    let depth = clip.iter().filter(|ring| point_in_polygon(p, ring)).count();
    // The rim of a hole is visible just like the exterior border.
    depth % 2 == 1
        || (depth > 0
            && clip
                .iter()
                .any(|ring| crate::geom::boundary_distance(p, ring) == 0.))
}

fn filled(p: Point, paths: &[Ring], odd: bool) -> bool {
    let mut winding = 0i64;
    for (a, b) in edges(paths) {
        if a.y <= p.y && p.y < b.y && side(a, b, p) > 0. {
            winding += 1;
        }
        if b.y <= p.y && p.y < a.y && side(a, b, p) < 0. {
            winding -= 1;
        }
    }
    if odd { winding % 2 != 0 } else { winding != 0 }
}

fn between(p: Point, a: Point, b: Point) -> bool {
    (p.x - a.x) * (p.x - b.x) <= 0. && (p.y - a.y) * (p.y - b.y) <= 0.
}

fn intersections(segments: &[(Point, Point)]) -> Vec<Ring> {
    let mut cuts: Vec<_> = segments.iter().map(|&(a, b)| vec![a, b]).collect();
    for (i, &(a, b)) in segments.iter().enumerate() {
        for (j, &(c, d)) in segments[..i].iter().enumerate() {
            let (u, v) = (side(a, b, c), side(a, b, d));
            let (s, t) = (side(c, d, a), side(c, d, b));
            if u * v < 0. && s * t < 0. {
                // Both edges must share the same vertex, especially when a
                // very long model edge crosses a small viewport.
                let (p, q, f) = if a.dist(b) < c.dist(d) {
                    (a, b, s / (s - t))
                } else {
                    (c, d, u / (u - v))
                };
                let hit = Point::new(p.x + f * (q.x - p.x), p.y + f * (q.y - p.y));
                cuts[i].push(hit);
                cuts[j].push(hit);
            } else {
                // Each endpoint is also the start of its loop's next edge.
                if u == 0. && between(c, a, b) {
                    cuts[i].push(c);
                }
                if s == 0. && between(a, c, d) {
                    cuts[j].push(a);
                }
            }
        }
    }
    cuts
}

// Resolve fill and intersection in one arrangement. Orient every surviving
// edge with material on its left, including the clockwise boundaries of holes.
fn region(paths: &[Ring], odd: bool, clip: &[Ring]) -> Region {
    let segments: Vec<_> = edges(paths).chain(edges(clip)).collect();
    let contains = |p| inside(p, clip) && filled(p, paths, odd);
    let mut boundary = Vec::new();
    let near =
        |a: Point, b: Point| a.dist(b) <= 64. * f64::EPSILON * (a.x.abs() + a.y.abs()).max(1.);
    for mut cuts in intersections(&segments) {
        let a = cuts[0];
        cuts.sort_by(|p, q| a.dist(*p).total_cmp(&a.dist(*q)));
        cuts.dedup_by(|p, q| near(*p, *q));
        for &[p, q] in cuts.array_windows() {
            let m = midpoint(p, q);
            let len = p.dist(q);
            // Keep the probes on their respective faces even in narrow slivers.
            let mut gap = len * 1e-5;
            for &(c, d) in &segments {
                let dist = deviation(c, d, m);
                if dist > 64. * f64::EPSILON * (m.x.abs() + m.y.abs()).max(1.) {
                    gap = gap.min(dist * 0.25);
                }
            }
            let probe = |k: f64| contains(Point::new(m.x + (p.y - q.y) * k, m.y + (q.x - p.x) * k));
            let left = probe(gap / len);
            if left != probe(-gap / len) {
                let (p, q) = if left { (p, q) } else { (q, p) };
                if !boundary.iter().any(|&(u, v)| near(p, u) && near(q, v)) {
                    boundary.push((p, q));
                }
            }
        }
    }
    let mut rings = vec![];
    while let Some((first, mut p)) = boundary.pop() {
        let mut ring = vec![first];
        while !near(p, first) {
            // At a crossing follow the first outgoing ray clockwise from
            // the reverse incoming ray to keep touching faces separate.
            let prev = *ring.last().unwrap();
            let rev = (prev.y - p.y).atan2(prev.x - p.x);
            let turn =
                |q: Point| (rev - (q.y - p.y).atan2(q.x - p.x)).rem_euclid(std::f64::consts::TAU);
            let next = boundary
                .iter()
                .enumerate()
                .filter(|(_, (u, _))| near(*u, p))
                .min_by(|(_, (_, a)), (_, (_, b))| turn(*a).total_cmp(&turn(*b)));
            let Some((i, _)) = next else { break };
            ring.push(p);
            p = boundary.swap_remove(i).1;
        }
        if near(p, first) && ring.len() >= 3 {
            rings.push(ring);
        }
    }
    rings
}

fn visible(a: Point, b: Point, clip: &[Ring]) -> Vec<(Point, Point)> {
    if let [ring] = clip {
        return clip_segment_polygon(a, b, ring);
    }
    let mut cuts: Vec<_> = clip
        .iter()
        .flat_map(|ring| clip_segment_polygon(a, b, ring))
        .flat_map(|(u, v)| [u, v])
        .collect();
    cuts.sort_by(|p, q| a.dist(*p).total_cmp(&a.dist(*q)));
    cuts.dedup();
    cuts.array_windows()
        .filter_map(|&[u, v]| inside(midpoint(u, v), clip).then_some((u, v)))
        .collect()
}

fn strokes(path: &[Point], clip: &[Ring]) -> Region {
    let mut runs: Region = vec![];
    for &[a, b] in path.array_windows() {
        for (u, v) in visible(a, b, clip) {
            if let Some(last) = runs.last_mut()
                && last.last() == Some(&u)
            {
                last.push(v);
            } else {
                runs.push(vec![u, v]);
            }
        }
    }
    if runs.len() > 1 && runs.last().unwrap().last() == runs[0].first() {
        let mut tail = runs.pop().unwrap();
        tail.extend_from_slice(&runs[0][1..]);
        runs[0] = tail;
    }
    runs
}

#[derive(Default, Clone)]
struct Paint {
    components: i32,
    rgb: [u8; 3],
}

impl Paint {
    fn space(&mut self, name: &Name<'_>, res: &Resources<'_>) {
        let space = res.get_color_space(name);
        self.components = match space.as_ref() {
            Some(Object::Array(arr)) => arr
                .filter_iter::<Stream>()
                .next()
                .and_then(|s| s.dict().get(b"N"))
                .unwrap_or(3),
            _ => match space
                .and_then(Object::into_name)
                .as_ref()
                .unwrap_or(name)
                .as_ref()
            {
                b"DeviceRGB" => 3,
                b"DeviceCMYK" => 4,
                _ => 1,
            },
        };
        self.rgb = [0; 3];
    }
    fn set(&mut self, op: &[u8], [r, g, b, k, ..]: [f64; 6]) {
        self.components = match op {
            b"RG" | b"rg" => 3,
            b"K" | b"k" => 4,
            b"G" | b"g" => 1,
            _ => self.components,
        };
        self.rgb = match self.components {
            3 => [r, g, b],
            4 => [r, g, b].map(|c| (1. - c) * (1. - k)),
            _ => [r; 3],
        }
        .map(|v| (v.clamp(0., 1.) * 255.).round() as u8);
    }
}

#[derive(Default, Clone)]
struct State {
    ctm: Affine2d,
    clip: Rc<Region>,
    layer: String,
    stroke: Paint,
    fill: Paint,
    width: f64,
    dash: Vec<f64>,
    text: TextState,
}

fn dash_pattern(array: &Array<'_>, phase: f64) -> Vec<f64> {
    let mut pattern: Vec<_> = array
        .filter_iter::<Number>()
        .map(|n| n.as_f64().abs())
        .collect();
    if pattern.len() % 2 == 1 {
        pattern.extend_from_within(..);
    }
    let sum = pattern.iter().sum::<f64>();
    if sum == 0. {
        return vec![];
    }
    let mut offset = phase.rem_euclid(sum);
    for value in pattern.iter_mut().skip(1).step_by(2) {
        *value = -*value;
    }
    if offset > 0. {
        for i in 0..pattern.len() {
            let value = pattern[i];
            if offset < value.abs() {
                pattern.rotate_left(i);
                if offset > 0. {
                    let head = offset.copysign(value);
                    pattern[0] -= head;
                    pattern.push(head);
                }
                break;
            }
            offset -= value.abs();
        }
    }
    pattern
}

fn vertex(p: Point) -> Vector3 {
    Vector3::new(p.x, p.y, 0.)
}
fn vertices(path: Ring) -> Vec<Vector2> {
    path.into_iter().map(|p| Vector2::new(p.x, p.y)).collect()
}

impl Import<'_> {
    fn add(&mut self, mut entity: EntityType, state: &State, stroke: bool) -> Result<()> {
        let common = entity.common_mut();
        let name = format!(
            "{}{}",
            self.opts.layer_prefix.as_deref().unwrap_or_default(),
            state.layer
        );
        if self.doc.layers.get(&name).is_none() {
            let mut layer = Layer::new(&name);
            layer.handle = self.doc.allocate_handle();
            self.doc
                .layers
                .add(layer)
                .map_err(|e| anyhow!("cannot add PDF layer {name}: {e}"))?;
        }
        let layer = self.doc.layers.get(&name).unwrap();
        common.layer.clone_from(&layer.name);
        common.layer_handle = Some(layer.handle);
        if !self.summary.layers.contains(&common.layer) {
            self.summary.layers.push(common.layer.clone());
        }
        let [r, g, b] = if stroke {
            state.stroke.rgb
        } else {
            state.fill.rgb
        };
        common.color = Color::Rgb { r, g, b };
        if stroke {
            let factor = state.ctm.det().abs().sqrt();
            let paper_width = state.width * factor / (self.mm * self.opts.scale);
            common.line_weight = (0..24)
                .map(LineWeight::from_dwg_index)
                .min_by_key(|w| (i32::from(w.value()) - (paper_width * 100.).round() as i32).abs())
                .unwrap();
            if !state.dash.is_empty() {
                let lengths = state.dash.iter().map(|v| v * factor);
                let existing = self
                    .doc
                    .line_types
                    .iter()
                    .find(|lt| lt.elements.iter().map(|e| e.length).eq(lengths.clone()))
                    .map(|lt| (lt.name.clone(), lt.handle));
                let (name, handle) = if let Some(existing) = existing {
                    existing
                } else {
                    let mut i = self.doc.line_types.len();
                    while self.doc.line_types.get(&format!("PDF_DASH_{i}")).is_some() {
                        i += 1;
                    }
                    let name = format!("PDF_DASH_{i}");
                    let handle = self.doc.allocate_handle();
                    let mut lt = LineType::new(&name);
                    lt.handle = handle;
                    lt.pattern_length = lengths.clone().map(f64::abs).sum();
                    lt.elements = lengths
                        .map(|length| LineTypeElement {
                            length,
                            complex: None,
                        })
                        .collect();
                    self.doc
                        .line_types
                        .add(lt)
                        .map_err(|e| anyhow!("cannot add PDF linetype: {e}"))?;
                    (name, handle)
                };
                common.linetype = name;
                common.linetype_handle = Some(handle);
            }
        }
        let handle = self
            .doc
            .add_entity(entity)
            .map_err(|e| anyhow!("cannot add PDF entity: {e}"))?;
        self.created.push(handle);
        Ok(())
    }

    fn paint(&mut self, state: &State, paths: &[Ring], op: &[u8]) -> Result<()> {
        if self.opts.import_fills && matches!(op[0], b'f' | b'F' | b'B' | b'b') {
            let rings = region(paths, op.ends_with(b"*"), &state.clip);
            if !rings.is_empty() {
                let mut hatch = Hatch::solid();
                hatch.style = HatchStyleType::Normal;
                for ring in rings {
                    let area = edges(std::slice::from_ref(&ring))
                        .map(|(a, b)| side(ring[0], a, b))
                        .sum::<f64>();
                    let mut boundary = BoundaryPath::new();
                    boundary.flags.set_external(area > 0.);
                    boundary.add_edge(BoundaryEdge::Polyline(PolylineEdge::new(
                        vertices(ring),
                        true,
                    )));
                    hatch.add_path(boundary);
                }
                self.add(EntityType::Hatch(Box::new(hatch)), state, false)?;
                self.summary.hatches += 1;
            }
        }
        if matches!(op[0], b'S' | b's' | b'B' | b'b') {
            for mut run in paths.iter().flat_map(|path| strokes(path, &state.clip)) {
                let entity = if let [a, b] = run[..] {
                    self.summary.lines += 1;
                    EntityType::Line(Line::from_points(vertex(a), vertex(b)))
                } else {
                    let closed = run.first() == run.last();
                    if closed {
                        run.pop();
                    }
                    let mut poly = LwPolyline::from_points(vertices(run));
                    poly.is_closed = closed;
                    self.summary.polylines += 1;
                    EntityType::LwPolyline(poly)
                };
                self.add(entity, state, true)?;
            }
        }
        Ok(())
    }

    fn form(&mut self, form: Stream<'_>, parent: &Resources<'_>, mut state: State) -> Result<()> {
        let d = form.dict();
        if !d
            .get::<Name>(b"Subtype")
            .is_some_and(|n| n.as_str() == "Form")
            || !self.active.insert(form.obj_id())
        {
            return Ok(());
        }
        if let Some(arr) = d.get::<Array>(b"Matrix") {
            let coeffs: Vec<_> = arr.iter::<Number>().map(|n| n.as_f64()).collect();
            if let Ok(m) = coeffs.try_into() {
                state.ctm = matrix(m).then(state.ctm);
            }
        }
        if let Some(b) = d.get::<hayro_syntax::object::Rect>(b"BBox") {
            let bbox = rectangle(state.ctm, b.x0, b.y0, b.x1, b.y1);
            state.clip = Rc::new(region(&[bbox], false, &state.clip));
        }
        if let Some(name) = d.get::<Dict>(b"OC").and_then(layer_name) {
            state.layer = name;
        }
        let resources = d.get::<Dict>(b"Resources").map(Resources::new);
        let data = form
            .decoded_data()
            .map_err(|_| anyhow!("cannot decode PDF Form"))?;
        self.walk(&data, resources.as_ref().unwrap_or(parent), state)?;
        self.active.remove(&form.obj_id());
        Ok(())
    }

    fn walk(&mut self, data: &[u8], res: &Resources<'_>, mut state: State) -> Result<()> {
        let mut ops = UntypedIter::new(data);
        let mut stack = Vec::new();
        let mut marks = Vec::new();
        let mut paths: Region = vec![];
        let mut pending = None;
        let mut cursor = Cursor::default();
        while let Some(ins) = ops.next() {
            let op = &**ins.operator;
            let mut args = [0.; 6];
            for (slot, arg) in args.iter_mut().zip(ins.operands()) {
                if let Object::Number(n) = arg {
                    *slot = n.as_f64();
                }
            }
            let [x, y, u, v, r, t] = args;
            let m = state.ctm;
            let at = |x, y| m.apply(Point::new(x, y));
            let first = ins.operands().next();
            let name = match first {
                Some(Object::Name(n)) => Some(n),
                _ => None,
            };
            if matches!(op, b"h" | b"s" | b"b" | b"b*")
                && let Some(p) = paths.last_mut()
                && p.last() != p.first()
            {
                p.push(p[0]);
            }
            match op {
                b"q" => stack.push(state.clone()),
                b"Q" => {
                    if let Some(prev) = stack.pop() {
                        state = prev;
                    }
                }
                b"cm" => state.ctm = matrix(args).then(m),
                b"w" => state.width = x.abs(),
                b"d" => {
                    if let Some(Object::Array(arr)) = first {
                        state.dash = dash_pattern(arr, y);
                    }
                }
                b"CS" | b"cs" => {
                    if let Some(name) = name {
                        let paint = if op == b"CS" {
                            &mut state.stroke
                        } else {
                            &mut state.fill
                        };
                        paint.space(name, res);
                    }
                }
                b"RG" | b"G" | b"K" | b"SC" | b"SCN" => state.stroke.set(op, args),
                b"rg" | b"g" | b"k" | b"sc" | b"scn" => state.fill.set(op, args),
                b"BDC" | b"BMC" => {
                    marks.push(state.layer.clone());
                    if name.is_some_and(|n| n.as_str() == "OC") {
                        let dict = match ins.operands().nth(1) {
                            Some(Object::Name(n)) => res.properties.get(n),
                            Some(Object::Dict(d)) => Some(d.clone()),
                            _ => None,
                        };
                        if let Some(name) = dict.and_then(layer_name) {
                            state.layer = name;
                        }
                    }
                }
                b"EMC" => {
                    if let Some(layer) = marks.pop() {
                        state.layer = layer;
                    }
                }
                b"Do" => {
                    if let Some(form) = name.and_then(|n| res.get_x_object(n)) {
                        self.form(form, res, state.clone())?;
                    }
                }
                b"m" => paths.push(vec![at(x, y)]),
                b"re" => paths.push(rectangle(m, x, y, x + u, y + v)),
                b"l" => {
                    if let Some(p) = paths.last_mut() {
                        p.push(at(x, y));
                    }
                }
                b"c" | b"v" | b"y" => {
                    if let Some(p) = paths.last_mut() {
                        let (a, b, c) = match op {
                            b"v" => (*p.last().unwrap(), at(x, y), at(u, v)),
                            b"y" => (at(x, y), at(u, v), at(u, v)),
                            _ => (at(x, y), at(u, v), at(r, t)),
                        };
                        cubic(p, a, b, c, self.opts.bezier_tol_mm * self.mm);
                    }
                }
                b"W" | b"W*" => pending = Some(op == b"W*"),
                b"S" | b"s" | b"f" | b"F" | b"f*" | b"B" | b"B*" | b"b" | b"b*" | b"n" => {
                    self.paint(&state, &paths, op)?;
                    // W modifies the clip after this path has been painted.
                    if let Some(odd) = pending.take() {
                        state.clip = Rc::new(region(&paths, odd, &state.clip));
                    }
                    paths.clear();
                }
                _ if self.opts.import_text => {
                    let text = &mut state.text;
                    match op {
                        b"BT" | b"ET" => cursor = Cursor::default(),
                        b"Tf" => {
                            text.size = y;
                            text.font = self.font(res, name);
                        }
                        b"TL" => text.leading = x,
                        b"Tc" => text.spacing = x,
                        b"Tw" => text.word = x,
                        b"Tz" => text.horizontal = x / 100.,
                        b"Tm" => cursor.set(matrix(args)),
                        b"Td" | b"TD" => {
                            if op == b"TD" {
                                text.leading = -y;
                            }
                            cursor.shift(x, y);
                        }
                        b"T*" => cursor.shift(0., -text.leading),
                        b"Tj" | b"TJ" | b"'" | b"\"" => {
                            if op == b"\"" {
                                text.word = x;
                                text.spacing = y;
                            }
                            if matches!(op, b"'" | b"\"") {
                                cursor.shift(0., -text.leading);
                            }
                            if let Some(arg) = ins.operands().last() {
                                self.show(&state, &mut cursor, arg)?;
                            }
                        }
                        _ => {}
                    }
                }
                _ => {}
            }
        }
        Ok(())
    }

    fn font(&mut self, res: &Resources<'_>, name: Option<&Name<'_>>) -> Rc<Font> {
        let Some(name) = name else {
            return Rc::default();
        };
        let Some(d) = res.get_font(name) else {
            return Rc::default();
        };
        // Inline dictionaries share the containing object's id.
        if let Some(id) = res.fonts.get_ref(name) {
            self.fonts
                .entry(id.into())
                .or_insert_with(|| Rc::new(Font::read(d)))
                .clone()
        } else {
            Rc::new(Font::read(d))
        }
    }

    fn show(&mut self, s: &State, cursor: &mut Cursor, arg: &Object<'_>) -> Result<()> {
        let t = &s.text;
        let mut run = String::new();
        let mut anchor = cursor.tm;
        let mut part = |item: &Object<'_>| -> Result<()> {
            let dx = match item {
                Object::String(bytes) => t.decode(bytes, &mut run),
                Object::Number(adj) => {
                    // Small TJ shifts kern a run. A jump of a full em separates columns.
                    if adj.as_f64().abs() >= 1000. && !run.is_empty() {
                        self.emit_text(s, anchor, std::mem::take(&mut run))?;
                    }
                    -adj.as_f64() * t.size / 1000.
                }
                _ => 0.,
            };
            cursor.tm = translate(dx * t.horizontal, 0., cursor.tm);
            if run.is_empty() {
                anchor = cursor.tm;
            }
            Ok(())
        };
        if let Object::Array(arr) = arg {
            for item in arr.iter::<Object>() {
                part(&item)?;
            }
        } else {
            part(arg)?;
        }
        self.emit_text(s, anchor, run)
    }

    fn emit_text(&mut self, s: &State, tm: Affine2d, run: String) -> Result<()> {
        const CAP_HEIGHT_EM: f64 = 0.72;
        let m = tm.then(s.ctm);
        let pos = Point::new(m.tx, m.ty);
        let height = m.b.hypot(m.d) * s.text.size.abs() * CAP_HEIGHT_EM;
        if run.trim().is_empty() || height == 0. || !inside(pos, &s.clip) {
            return Ok(());
        }
        let mut text = Text::with_value(run, vertex(pos))
            .with_height(height)
            .with_rotation(m.c.atan2(m.a));
        text.width_factor = m.a.hypot(m.c) / m.b.hypot(m.d) * s.text.horizontal.abs();
        self.add(EntityType::Text(text), s, false)?;
        self.summary.texts += 1;
        Ok(())
    }
}

fn translate(tx: f64, ty: f64, m: Affine2d) -> Affine2d {
    Affine2d {
        tx,
        ty,
        ..Default::default()
    }
    .then(m)
}

#[derive(Default)]
struct Cursor {
    tm: Affine2d,
    line: Affine2d,
}

impl Cursor {
    fn set(&mut self, m: Affine2d) {
        self.tm = m;
        self.line = m;
    }
    fn shift(&mut self, x: f64, y: f64) {
        self.set(translate(x, y, self.line));
    }
}

#[derive(Default, Clone)]
struct TextState {
    size: f64,
    horizontal: f64,
    spacing: f64,
    word: f64,
    leading: f64,
    font: Rc<Font>,
}

fn utf16(bytes: &[u8]) -> String {
    let units = bytes
        .as_chunks::<2>()
        .0
        .iter()
        .copied()
        .map(u16::from_be_bytes);
    char::decode_utf16(units)
        .map(|c| c.unwrap_or(char::REPLACEMENT_CHARACTER))
        .collect()
}

fn fallback(b: u8, win: bool) -> char {
    let table = match (b, win) {
        (0x18..=0x1f, false) => return "˘ˇˆ˙˝˛˚˜".chars().nth((b - 24) as usize).unwrap(),
        (0x80..=0x9f, false) => "•†‡…—–ƒ⁄‹›−‰„“”‘’‚™ﬁﬂŁŒŠŸŽıłœšž�",
        (0x80..=0x9f, true) => "€�‚ƒ„…†‡ˆ‰Š‹Œ�Ž��‘’“”•–—˜™š›œ�žŸ",
        (0xa0, false) => return '€',
        _ => return char::from(b),
    };
    table
        .chars()
        .nth((b - 128) as usize)
        .unwrap_or(char::REPLACEMENT_CHARACTER)
}

fn layer_name(d: Dict<'_>) -> Option<String> {
    let raw = d.get::<PdfString>(b"Name")?;
    let name = if let Some(bytes) = raw.strip_prefix(&[0xfe, 0xff]) {
        utf16(bytes)
    } else {
        raw.iter().map(|&b| fallback(b, false)).collect()
    };
    Some(name).filter(|s| !s.is_empty())
}

fn code(bytes: &[u8]) -> u32 {
    bytes.iter().fold(0, |acc, &v| acc << 8 | u32::from(v))
}

struct CodeRange {
    len: usize,
    start: u32,
    end: u32,
}

#[derive(Default)]
struct Font {
    spaces: Vec<CodeRange>,
    chars: HashMap<(usize, u32), String>,
    ranges: Vec<(CodeRange, Vec<u8>)>,
    widths: HashMap<u32, f64>,
    uniform: Vec<(u32, u32, f64)>,
    default_width: Option<f64>,
    cid: bool,
    win: bool,
}

impl Font {
    fn read(d: Dict<'_>) -> Self {
        let descendant = d
            .get::<Array>(b"DescendantFonts")
            .and_then(|a| a.iter::<Dict>().next());
        let mut font = Font {
            cid: descendant.is_some(),
            win: d
                .get::<Name>(b"Encoding")
                .is_some_and(|n| n.as_str() == "WinAnsiEncoding"),
            ..Default::default()
        };
        if let Some(stream) = d.get::<Stream>(b"ToUnicode")
            && let Ok(data) = stream.decoded_data()
        {
            font.cmap(&data);
        }
        if let Some(widths) = d.get::<Array>(b"Widths") {
            font.widths_from(d.get::<i32>(b"FirstChar").unwrap_or(0) as u32, &widths);
        }
        let metrics = descendant.as_ref().unwrap_or(&d);
        font.default_width = metrics.get::<Number>(b"DW").map(|n| n.as_f64());
        if let Some(widths) = metrics.get::<Array>(b"W") {
            let mut iter = widths.flex_iter();
            while let Some(start) = iter.next::<i32>() {
                let start = start as u32;
                match iter.next::<Object>() {
                    Some(Object::Array(a)) => font.widths_from(start, &a),
                    Some(Object::Number(end)) => {
                        if let Some(w) = iter.next::<Number>() {
                            font.uniform.push((start, end.as_i64() as u32, w.as_f64()));
                        }
                    }
                    _ => break,
                }
            }
        }
        font
    }

    fn widths_from(&mut self, start: u32, widths: &Array<'_>) {
        self.widths
            .extend((start..=u32::MAX).zip(widths.iter::<Number>().map(|w| w.as_f64())));
    }

    fn cmap(&mut self, data: &[u8]) {
        let mut reader = Reader::new(data);
        let mut section = "";
        while !reader.at_end() {
            reader.skip_white_spaces_and_comments();
            if let Some(op) = reader.read_without_context::<Operator>() {
                section = match &*op {
                    b"begincodespacerange" => "space",
                    b"beginbfchar" => "char",
                    b"beginbfrange" => "range",
                    _ => "",
                };
                continue;
            }
            let Some(obj) = reader.read_without_context::<Object>() else {
                if reader.read_byte().is_none() {
                    break;
                }
                continue;
            };
            let Object::String(start) = obj else { continue };
            if section.is_empty() || !(1..=4).contains(&start.len()) {
                continue;
            }
            let len = start.len();
            let start = code(&start);
            reader.skip_white_spaces_and_comments();
            let Some(end) = reader.read_without_context::<PdfString>() else {
                continue;
            };
            if section == "char" {
                self.chars.insert((len, start), utf16(&end));
                continue;
            }
            let end = code(&end);
            let range = CodeRange { len, start, end };
            if section == "space" {
                self.spaces.push(range);
                continue;
            }
            reader.skip_white_spaces_and_comments();
            match reader.read_without_context::<Object>() {
                Some(Object::String(bytes)) => self.ranges.push((range, bytes.to_vec())),
                Some(Object::Array(a)) => {
                    for (i, v) in (start..=end).zip(a.iter::<PdfString>()) {
                        self.chars.insert((len, i), utf16(&v));
                    }
                }
                _ => {}
            }
        }
        self.spaces.sort_by_key(|s| s.len);
    }

    fn glyph(&self, bytes: &[u8], run: &mut String) -> (usize, u32) {
        let len = self
            .spaces
            .iter()
            .find(|s| {
                bytes
                    .get(..s.len)
                    .is_some_and(|b| (s.start..=s.end).contains(&code(b)))
            })
            .map(|s| s.len)
            .unwrap_or(if self.cid { 2 } else { 1 })
            .min(bytes.len());
        let id = code(&bytes[..len]);
        if let Some(text) = self.chars.get(&(len, id)) {
            run.push_str(text);
        } else if let Some((s, base)) = self
            .ranges
            .iter()
            .find(|(s, _)| s.len == len && (s.start..=s.end).contains(&id))
        {
            // Keep sequential ranges compact, including four-byte source codes.
            let mut raw = base.clone();
            let mut carry = u64::from(id - s.start);
            for b in raw.iter_mut().rev() {
                carry += u64::from(*b);
                *b = carry as u8;
                carry >>= 8;
            }
            run.push_str(&utf16(&raw));
        } else if len == 1 {
            run.push(fallback(bytes[0], self.win));
        } else {
            run.push(char::from_u32(id).unwrap_or(char::REPLACEMENT_CHARACTER));
        }
        (len, id)
    }
}

impl TextState {
    fn decode(&self, mut bytes: &[u8], run: &mut String) -> f64 {
        let mut dx = 0.;
        let f = &self.font;
        while !bytes.is_empty() {
            let (len, id) = f.glyph(bytes, run);
            bytes = &bytes[len..];
            let width = f
                .widths
                .get(&id)
                .copied()
                .or_else(|| {
                    f.uniform
                        .iter()
                        .find(|&&(a, b, _)| (a..=b).contains(&id))
                        .map(|v| v.2)
                })
                .or(f.default_width)
                .unwrap_or(600.);
            dx += width * self.size / 1000. + self.spacing;
            if len == 1 && id == 32 {
                dx += self.word;
            }
        }
        dx
    }
}

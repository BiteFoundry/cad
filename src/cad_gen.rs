//! Drawings and 3D models made from plain specs, behind the MCP tools `cad_create_2d` and
//! `cad_create_3d`: a DXF or DWG composed on [`EditSession`], and a multi-part mesh written as
//! a VisCAM colored binary STL. The fields, the shapes, and the metrics are those of
//! `web/cad-gen.js` and `computeMeshMetrics` of `web/stl.js`, so an agent draws the same way
//! over MCP as in the page.
//!
//! No file that exists is replaced by a new one, and a file is appended to under a lock on its
//! path that the caller keeps until the viewer has been told.

use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};
use std::f64::consts::PI;
use std::fmt::Display;
use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{MAIN_SEPARATOR, Path, PathBuf};
use std::sync::{Mutex, MutexGuard, PoisonError};

use bitefoundry_mcp::{McpError, McpResult};
use bitefoundry_runtime::{PathScope, check_unlinked, hex_encode, write_atomic_no_follow};
use serde::Serialize;
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

use crate::edit::{EditOp, EditSession};
use crate::load::load_drawing_bytes;
use crate::model::Unit;
use crate::spatial::Aabb;

/// The layer of an entity that names none.
const DEFAULT_LAYER: &str = "A-GEOM";
const STL_HEADER: usize = 80;
/// The header and the triangle count.
const STL_PREFIX: usize = STL_HEADER + 4;
const STL_RECORD: usize = 50;
/// The 80 bytes begin with this and the unit, and never with the `COLOR=` of Magics.
const STL_TITLE: &str = "BiteFoundry CAD Binary STL; unit=";
/// A VisCAM attribute word holds a 15-bit color when this bit is set.
const VISCAM_COLORED: u16 = 0x8000;
/// Hex digits of the SHA-256 that tells one content of a model from another.
const SHA_PREFIX: usize = 16;

type Args = Map<String, Value>;
type Vec3 = [f64; 3];
/// The corners of a triangle in file coordinates.
type Tri = [Vec3; 3];

// ── Session ─────────────────────────────────────────────────────────────────

/// One part of a model: a run of its triangles in file order.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PartSlice {
    pub name: String,
    /// `#rrggbb`, or none for a part without a color.
    pub color: Option<String>,
    pub triangles: u32,
}

/// What `cad_create_3d` or `cad_extrude_3d` wrote for the viewer of `cad serve`.
#[derive(Debug, Clone)]
pub struct CreatedModelUpdate {
    /// The model, as its canonical path inside the root.
    pub path: PathBuf,
    /// Below the root, with `/` separators.
    pub rel_file: String,
    pub unit: String,
    pub appended: bool,
    pub origin_offset: Option<[f64; 3]>,
    /// Of the bytes the file holds now.
    pub sha256_prefix: String,
    pub total_triangles: u32,
    /// Every part of the file, not only the ones this call added.
    pub parts: Vec<PartSlice>,
}

/// A model this session wrote, as it was when last written.
#[derive(Debug, Clone)]
pub struct CreatedModelState {
    pub sha256_prefix: String,
    pub unit: Unit,
    pub parts: Vec<PartSlice>,
}

/// The files the create tools of one MCP server wrote, by canonical path.
#[derive(Debug, Default)]
pub struct CreatedFiles {
    /// The SHA-256 of each drawing as `cad_create_2d` last wrote it. An append is for these
    /// alone, so a drawing from elsewhere is never rewritten.
    pub created_2d: Mutex<HashMap<PathBuf, String>>,
    pub created_3d: Mutex<HashMap<PathBuf, CreatedModelState>>,
}

fn held<T>(map: &Mutex<T>) -> MutexGuard<'_, T> {
    map.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The exclusive lock on one path, across processes, until this is dropped. Its file is in the
/// temporary directory of the system, so that nothing is left beside the drawings.
#[derive(Debug)]
pub struct PathLock {
    _file: File,
}

impl PathLock {
    pub(crate) fn on(path: &Path) -> McpResult<Self> {
        let key = sha256_hex(path.as_os_str().as_encoded_bytes());
        let lock = std::env::temp_dir().join(format!("bitefoundry-cad-{key}.lock"));
        let file = File::options()
            .create(true)
            .truncate(false)
            .write(true)
            .open(&lock)
            .and_then(|file| file.lock().map(|()| file));
        match file {
            Ok(file) => Ok(Self { _file: file }),
            Err(e) => Err(failed(format!("cannot lock {}: {e}", lock.display()))),
        }
    }
}

// ── Shared ──────────────────────────────────────────────────────────────────

fn invalid(message: impl Into<String>) -> McpError {
    McpError::invalid_params(message)
}

fn failed(error: impl Display) -> McpError {
    McpError::coded("cad_failed", format!("{error:#}"))
}

fn sha256_hex(bytes: &[u8]) -> String {
    hex_encode(Sha256::digest(bytes))
}

fn sha256_prefix(bytes: &[u8]) -> String {
    let mut hash = sha256_hex(bytes);
    hash.truncate(SHA_PREFIX);
    hash
}

/// `Math.round`, which rounds a half up.
fn js_round(value: f64) -> f64 {
    (value + 0.5).floor()
}

/// `a > b`, which a NaN never is.
fn exceeds(a: f64, b: f64) -> bool {
    a.partial_cmp(&b) == Some(Ordering::Greater)
}

fn near<const N: usize>(a: &[f64; N], b: &[f64; N]) -> bool {
    a.iter().zip(b).all(|(a, b)| (a - b).abs() <= 1e-9)
}

/// `text` on one line, without the space around it.
fn one_line(text: &str) -> String {
    let flat = text.replace("\r\n", " ").replace(['\r', '\n'], " ");
    flat.trim().to_owned()
}

fn unit_of(name: &str) -> Option<Unit> {
    match name {
        "mm" => Some(Unit::Millimeters),
        "cm" => Some(Unit::Centimeters),
        "m" => Some(Unit::Meters),
        "in" => Some(Unit::Inches),
        "ft" => Some(Unit::Feet),
        _ => None,
    }
}

/// Millimeters in one `unit`, which the default sizes of a text and a dimension scale with.
const fn mm_per(unit: Unit) -> f64 {
    match unit {
        Unit::Millimeters => 1.0,
        Unit::Centimeters => 10.0,
        Unit::Meters => 1000.0,
        Unit::Inches => 25.4,
        Unit::Feet => 304.8,
    }
}

/// The arguments both tools read alike.
struct Common {
    file: String,
    unit: Option<Unit>,
    append: bool,
}

fn common(args: &Args) -> McpResult<Common> {
    let file = match args.get("file") {
        Some(Value::String(file)) if !file.trim().is_empty() => file.trim().to_owned(),
        _ => return Err(invalid("missing required argument: 'file'")),
    };
    let unit = match args.get("unit") {
        None | Some(Value::Null) => None,
        Some(named) => {
            let unit = named.as_str().and_then(unit_of);
            Some(unit.ok_or_else(|| invalid("'unit': must be one of mm, cm, m, in, ft"))?)
        }
    };
    let append = match args.get("append") {
        None | Some(Value::Null) => false,
        Some(Value::Bool(append)) => *append,
        Some(_) => return Err(invalid("'append': must be true or false")),
    };
    Ok(Common { file, unit, append })
}

/// Where a tool writes: a path inside the root that no link leads to, locked.
struct Target {
    path: PathBuf,
    /// Below the root, with `/` separators.
    rel_file: String,
    /// In lowercase.
    extension: String,
    lock: PathLock,
}

impl Target {
    /// `raw` inside `scope`, with one of `extensions`. Links are refused before they are
    /// followed, and the lock on the path is taken for a new file as for one that exists, so
    /// that the calls on one path end in the order they wrote.
    fn claim(scope: &PathScope, raw: &str, extensions: &[&str]) -> McpResult<Self> {
        let refuse = |why: &dyn Display| invalid(format!("'file': {raw}: {why}"));
        let named = Path::new(raw);
        let unresolved = scope
            .root()
            .map_or_else(|| named.to_path_buf(), |r| r.join(named));
        let roots = [scope.root(), scope.raw_root()];
        let stop_at = roots
            .into_iter()
            .flatten()
            .find(|r| unresolved.starts_with(r));
        check_unlinked(&unresolved, stop_at).map_err(|e| refuse(&e))?;
        let path = scope.resolve(named, true).map_err(|e| refuse(&e))?;
        let extension = path
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or_default();
        let extension = extension.to_ascii_lowercase();
        if !extensions.contains(&extension.as_str()) {
            let expected: Vec<String> = extensions.iter().map(|e| format!(".{e}")).collect();
            return Err(refuse(&format!("must end with {}", expected.join(" or "))));
        }
        let below_root = scope.root().and_then(|root| path.strip_prefix(root).ok());
        let rel_file = below_root.unwrap_or(&path).display().to_string();
        Ok(Self {
            rel_file: rel_file.replace(MAIN_SEPARATOR, "/"),
            extension,
            lock: PathLock::on(&path)?,
            path,
        })
    }

    fn exists(&self) -> bool {
        fs::symlink_metadata(&self.path).is_ok()
    }

    fn taken(&self, tool: &str) -> McpError {
        if tool == "cad_extrude_3d" {
            return invalid(format!(
                "'out': {} already exists: choose a new name",
                self.rel_file
            ));
        }
        invalid(format!(
            "'file': {} already exists and is not replaced: choose a new name, or pass append: \
             true to add to a file {tool} made",
            self.rel_file
        ))
    }

    /// Write `bytes`: over the file an append read, or else to a file that must be new, which
    /// two calls that race cannot both make. The path as the file system names it is returned.
    fn write(&self, bytes: &[u8], append: bool, tool: &str) -> McpResult<PathBuf> {
        let written = if append {
            write_atomic_no_follow(&self.path, bytes)
        } else {
            write_new(&self.path, bytes)
        };
        match written {
            Ok(()) => Ok(fs::canonicalize(&self.path).unwrap_or_else(|_| self.path.clone())),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => Err(self.taken(tool)),
            Err(e) => Err(failed(format!("cannot write {}: {e}", self.rel_file))),
        }
    }
}

/// Make the file `path` with `bytes`. A file that is there stays as it is, and one that could
/// not be written whole is removed.
pub(crate) fn write_new(path: &Path, bytes: &[u8]) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let mut file = File::options().write(true).create_new(true).open(path)?;
    let written = file.write_all(bytes).and_then(|()| file.sync_all());
    drop(file);
    if written.is_err() {
        let _ = fs::remove_file(path);
    }
    written
}

/// The fields of one item of a spec. A bad field is refused naming the item, as in
/// `entities[3]: r must be greater than 0`.
struct Reader<'a> {
    item: &'a Args,
    at: String,
}

impl<'a> Reader<'a> {
    fn new(item: &'a Value, at: String) -> McpResult<Self> {
        match item.as_object() {
            Some(item) => Ok(Self { item, at }),
            None => Err(invalid(format!("{at} must be an object"))),
        }
    }

    fn fail(&self, message: impl Display) -> McpError {
        invalid(format!("{}: {message}", self.at))
    }

    /// The field `key`, which a `null` leaves out.
    fn get(&self, key: &str) -> Option<&'a Value> {
        self.item.get(key).filter(|value| !value.is_null())
    }

    fn num(&self, key: &str, fallback: Option<f64>) -> McpResult<f64> {
        let value = match self.get(key) {
            Some(value) => value.as_f64(),
            None => fallback,
        };
        let finite = value.filter(|value| value.is_finite());
        finite.ok_or_else(|| self.fail(format!("{key} must be a finite number")))
    }

    fn pos(&self, key: &str, fallback: Option<f64>) -> McpResult<f64> {
        let value = self.num(key, fallback)?;
        if value > 0.0 {
            Ok(value)
        } else {
            Err(self.fail(format!("{key} must be greater than 0")))
        }
    }

    fn vec3(&self, key: &str, fallback: Option<Vec3>) -> McpResult<Vec3> {
        let value = match self.get(key) {
            Some(value) => row(value),
            None => fallback,
        };
        value.ok_or_else(|| self.fail(format!("{key} must be three finite numbers")))
    }

    fn rows<const N: usize>(&self, key: &str, min: usize) -> McpResult<Vec<[f64; N]>> {
        let rows = self.get(key).and_then(Value::as_array);
        let rows = rows.and_then(|rows| rows.iter().map(row).collect::<Option<Vec<_>>>());
        let enough = rows.filter(|rows| rows.len() >= min);
        enough.ok_or_else(|| {
            self.fail(format!(
                "{key} must be at least {min} rows of {N} finite numbers"
            ))
        })
    }

    /// The string `key` on one line, or `""`.
    fn text(&self, key: &str) -> String {
        self.get(key)
            .and_then(Value::as_str)
            .map(one_line)
            .unwrap_or_default()
    }
}

/// `value` as `N` finite numbers.
fn row<const N: usize>(value: &Value) -> Option<[f64; N]> {
    let numbers = value.as_array().filter(|numbers| numbers.len() == N)?;
    let mut row = [0.0; N];
    for (slot, number) in row.iter_mut().zip(numbers) {
        *slot = number.as_f64().filter(|number| number.is_finite())?;
    }
    Some(row)
}

// ── cad_create_2d ───────────────────────────────────────────────────────────

/// A drawing `cad_create_2d` wrote.
#[derive(Debug)]
pub struct Created2d {
    pub output: Value,
    /// The drawing, as its canonical path inside the root.
    pub path: PathBuf,
    /// Everything the drawing shows in Model Space.
    pub bbox: Option<Aabb>,
    pub summary: String,
    /// Keep it until the viewer has been told.
    pub lock: PathLock,
}

/// Draw the `entities` of `args` on the `layers` it declares, into the new `.dxf` or `.dwg`
/// `file`, or with `append` into the drawing this session made there.
pub fn create_2d(scope: &PathScope, created: &CreatedFiles, args: &Args) -> McpResult<Created2d> {
    const TOOL: &str = "cad_create_2d";
    let Common { file, unit, append } = common(args)?;
    let target = Target::claim(scope, &file, &["dxf", "dwg"])?;
    let shown = target.path.display().to_string();
    let rel_file = &target.rel_file;
    let (mut session, unit) = if append {
        if !target.exists() {
            return Err(invalid(format!(
                "'file': there is no {rel_file} to append to: leave append out to create it"
            )));
        }
        // Only the bytes this session wrote are read back and written over.
        let known = held(&created.created_2d).get(&target.path).cloned();
        let on_disk = fs::read(&target.path).ok();
        let own = known
            .zip(on_disk)
            .filter(|(hash, bytes)| *hash == sha256_hex(bytes));
        let Some((_, bytes)) = own else {
            return Err(invalid(format!(
                "'file': {rel_file} was not made by {TOOL} in this session, or has changed \
                 since: append adds only to a drawing this session created. Edit any other \
                 drawing with cad_edit, which writes the result to a new output file"
            )));
        };
        let session = EditSession::from_bytes(&shown, &bytes).map_err(failed)?;
        let drawn_in = Unit::from_insunits(session.doc().header.insertion_units);
        let drawn_in = drawn_in.unwrap_or(Unit::Millimeters);
        if unit.is_some_and(|unit| unit != drawn_in) {
            return Err(invalid(format!(
                "'unit': {rel_file} is drawn in {}, which an append keeps",
                drawn_in.short_name()
            )));
        }
        (session, drawn_in)
    } else {
        if target.exists() {
            return Err(target.taken(TOOL));
        }
        let unit = unit.unwrap_or(Unit::Millimeters);
        (EditSession::new_blank(unit), unit)
    };

    let ops = drawing_ops(args, mm_per(unit))?;
    let edited = session.apply_batch(&ops).map_err(failed)?;
    let (bytes, dwg_diagnostics) = if target.extension == "dwg" {
        let (dwg, warned) = session.export_dwg_bytes().map_err(failed)?;
        (dwg, Some(warned))
    } else {
        (session.export_dxf_bytes().map_err(failed)?, None)
    };
    // The bounds of what was written, with the extents of arcs and of texts.
    let drawing = load_drawing_bytes(&shown, &bytes, None).map_err(failed)?;
    let path = target.write(&bytes, append, TOOL)?;
    held(&created.created_2d).insert(path.clone(), sha256_hex(&bytes));

    let bbox = drawing.world_bbox.filter(|bbox| !bbox.is_empty());
    let mut output = json!({
        "created": !append,
        "appended": append,
        "file": rel_file,
        "unit": unit.short_name(),
        "bytes": bytes.len(),
        "entity_count": drawing.entities.len(),
        "layer_count": drawing.layers.len(),
        "created_handles": edited.created_handles,
        "bbox": bbox.map(|b| [b.min_x, b.min_y, b.max_x, b.max_y]),
    });
    // The table records the DWG writer warns of, which another program may refuse.
    if let Some(warned) = dwg_diagnostics {
        output["dwg_diagnostics"] = json!(warned);
    }
    Ok(Created2d {
        output,
        path,
        bbox,
        summary: format!("{rel_file} ({} entities)", drawing.entities.len()),
        lock: target.lock,
    })
}

/// The edits that draw `layers` and `entities` of `args`. Only a declared layer is styled:
/// any other is made by the entity that names it.
fn drawing_ops(args: &Args, to_mm: f64) -> McpResult<Vec<EditOp>> {
    let mut ops = Vec::new();
    let layers = match args.get("layers") {
        None | Some(Value::Null) => &[][..],
        Some(Value::Array(layers)) => layers,
        Some(_) => return Err(invalid("layers must be an array")),
    };
    for (i, layer) in layers.iter().enumerate() {
        let read = Reader::new(layer, format!("layers[{i}]"))?;
        let name = read.text("name");
        if name.is_empty() {
            return Err(read.fail("name must be a non-empty string"));
        }
        let color = read.get("color").map_or(Some(7.0), Value::as_f64);
        let color = color.filter(|c| c.fract() == 0.0 && (1.0..=255.0).contains(c));
        let color = color.ok_or_else(|| read.fail("color must be an ACI integer from 1 to 255"))?;
        ops.push(EditOp::UpsertLayer {
            name,
            color: Some(format!("aci:{color}")),
            lineweight: None,
            linetype: None,
            on: None,
            frozen: None,
        });
    }

    let entities = args.get("entities").and_then(Value::as_array);
    let entities = entities.filter(|entities| !entities.is_empty());
    let entities = entities.ok_or_else(|| invalid("entities must be a non-empty array"))?;
    // A line that is already on its layer is not drawn twice, whichever way it runs.
    let mut drawn = HashSet::new();
    let end = |x: f64, y: f64| (js_round(x * 1e6) as i64, js_round(y * 1e6) as i64);
    for (i, entity) in entities.iter().enumerate() {
        let read = Reader::new(entity, format!("entities[{i}]"))?;
        let layer = match read.text("layer") {
            named if named.is_empty() => DEFAULT_LAYER.to_owned(),
            named => named,
        };
        let num = |key: &str| read.num(key, None);
        let pos = |key: &str| read.pos(key, None);
        match read.get("type").and_then(Value::as_str).unwrap_or_default() {
            "line" => {
                let (x1, y1, x2, y2) = (num("x1")?, num("y1")?, num("x2")?, num("y2")?);
                let (from, to) = (end(x1, y1), end(x2, y2));
                if drawn.insert((layer.clone(), from.min(to), from.max(to))) {
                    ops.push(EditOp::AddLine {
                        layer,
                        x1,
                        y1,
                        x2,
                        y2,
                    });
                }
            }
            "polyline" => {
                let mut points = read.rows::<2>("points", 2)?;
                // A loop drawn back to its first point is a closed polyline, not one more vertex.
                let is_loop = points.len() >= 4 && near(&points[0], &points[points.len() - 1]);
                if is_loop {
                    points.pop();
                }
                let closed = is_loop || read.get("closed") == Some(&Value::Bool(true));
                ops.push(EditOp::AddPolyline {
                    layer,
                    points,
                    closed,
                });
            }
            "rect" => {
                let (x, y, w, h) = (num("x")?, num("y")?, pos("w")?, pos("h")?);
                ops.push(EditOp::AddRect { layer, x, y, w, h });
            }
            "circle" => {
                let (cx, cy, r) = (num("cx")?, num("cy")?, pos("r")?);
                ops.push(EditOp::AddCircle { layer, cx, cy, r });
            }
            "arc" => {
                let (cx, cy, r) = (num("cx")?, num("cy")?, pos("r")?);
                let (start_deg, end_deg) = (num("start_deg")?, num("end_deg")?);
                ops.push(EditOp::AddArc {
                    layer,
                    cx,
                    cy,
                    r,
                    start_deg,
                    end_deg,
                });
            }
            "text" => {
                let text = read.text("text");
                if text.is_empty() {
                    return Err(read.fail("text must be a non-empty string"));
                }
                let (x, y) = (num("x")?, num("y")?);
                let height = read.pos("height", Some(200.0 / to_mm))?;
                let rotation_deg = read.num("rotation", Some(0.0))?;
                ops.push(EditOp::AddText {
                    layer,
                    x,
                    y,
                    height,
                    rotation_deg,
                    text,
                });
            }
            "dim" => {
                let (x1, y1, x2, y2) = (num("x1")?, num("y1")?, num("x2")?, num("y2")?);
                let dist = (x2 - x1).hypot(y2 - y1);
                if !exceeds(dist, 0.0) {
                    return Err(read.fail("the two points of a dim must differ"));
                }
                let offset = read.num("offset", Some(400.0 / to_mm))?;
                if offset == 0.0 {
                    return Err(read.fail("offset must not be 0"));
                }
                let height = read.pos("height", Some((dist * 0.035).max(12.0 / to_mm)))?;
                // Along the span, (-uy, ux) is its left, where a positive offset puts the line.
                let (ux, uy) = ((x2 - x1) / dist, (y2 - y1) / dist);
                let mid = [(x1 + x2) / 2.0, (y1 + y2) / 2.0];
                let text = read.text("text");
                ops.push(EditOp::AddDimAligned {
                    layer,
                    p1: [x1, y1],
                    p2: [x2, y2],
                    line_pos: [mid[0] - uy * offset, mid[1] + ux * offset],
                    text_override: (!text.is_empty()).then_some(text),
                    text_height: Some(height),
                });
            }
            _ => {
                let types = "line, polyline, rect, circle, arc, text, dim";
                return Err(read.fail(format!("type must be one of {types}")));
            }
        }
    }
    Ok(ops)
}

// ── cad_create_3d ───────────────────────────────────────────────────────────

/// A model `cad_create_3d` wrote.
#[derive(Debug)]
pub struct Created3d {
    pub output: Value,
    pub update: CreatedModelUpdate,
    pub summary: String,
    /// Keep it until the viewer has been told.
    pub lock: PathLock,
}

/// Build the `parts` of `args` and write them as the new binary `.stl` `file`, or with `append`
/// after the triangles of the binary STL that is there.
pub fn create_3d(scope: &PathScope, created: &CreatedFiles, args: &Args) -> McpResult<Created3d> {
    const TOOL: &str = "cad_create_3d";
    let Common { file, unit, append } = common(args)?;
    let parts = args.get("parts").and_then(Value::as_array);
    let parts = parts.filter(|parts| !parts.is_empty());
    let parts = parts.ok_or_else(|| invalid("parts must be a non-empty array"))?;
    // Before the file is looked at, so that a bad part touches nothing.
    let added = build_parts(parts)?;
    let target = Target::claim(scope, &file, &["stl"])?;
    let rel_file = &target.rel_file;

    let (unit, mut slices, old) = if append {
        if !target.exists() {
            return Err(invalid(format!(
                "'file': there is no {rel_file} to append to: leave append out to create it"
            )));
        }
        let bytes = fs::read(&target.path);
        let bytes = bytes.map_err(|e| failed(format!("cannot read {rel_file}: {e}")))?;
        let old = read_stl(&bytes).map_err(|why| invalid(format!("'file': {rel_file} {why}")))?;
        // The names and the colors of the parts, when the file is as this session left it.
        let prefix = sha256_prefix(&bytes);
        let known = held(&created.created_3d).get(&target.path).cloned();
        let known = known.filter(|state| state.sha256_prefix == prefix);
        let (drawn_in, slices) = match known {
            Some(state) => (state.unit, state.parts),
            None => (old.unit, old.color_runs()),
        };
        if unit.is_some_and(|unit| unit != drawn_in) {
            return Err(invalid(format!(
                "'unit': {rel_file} is in {}, which an append keeps",
                drawn_in.short_name()
            )));
        }
        (drawn_in, slices, Some((bytes, old.triangles)))
    } else {
        if target.exists() {
            return Err(target.taken(TOOL));
        }
        (unit.unwrap_or(Unit::Millimeters), Vec::new(), None)
    };

    let (old_bytes, mut triangles) = old.unwrap_or_default();
    let old_records = old_bytes.get(STL_PREFIX..).unwrap_or_default();
    let added_triangles: usize = added.iter().map(|part| part.triangles.len()).sum();
    let total = u32::try_from(triangles.len() + added_triangles);
    let total = total.map_err(|_| invalid("a binary STL holds at most 4294967295 triangles"))?;

    let mut bytes = Vec::with_capacity(STL_PREFIX + total as usize * STL_RECORD);
    bytes.extend(format!("{STL_TITLE}{}", unit.short_name()).bytes());
    bytes.resize(STL_HEADER, 0);
    bytes.extend(total.to_le_bytes());
    bytes.extend(old_records);
    let first_added = slices.len();
    for (i, part) in added.iter().enumerate() {
        let attr = part.color.map_or(0, viscam_attr);
        for triangle in &part.triangles {
            push_record(&mut bytes, triangle, attr);
        }
        slices.push(PartSlice {
            name: match &part.name {
                named if named.is_empty() => format!("Part {}", first_added + i + 1),
                named => named.clone(),
            },
            color: part
                .color
                .map(|[r, g, b]| format!("#{r:02x}{g:02x}{b:02x}")),
            // Fewer than `total`, which fits.
            triangles: part.triangles.len() as u32,
        });
        // Measured as the file holds them, which is how a reader of the file measures them.
        triangles.extend(part.triangles.iter().map(as_stored));
    }

    // Every part again, the old ones too: the origin and the weld grid are those of the whole.
    let mut rest = &triangles[..];
    let runs = slices.iter().map(|slice| {
        let (run, after) = rest.split_at(slice.triangles as usize);
        rest = after;
        run
    });
    let measured = measure(&runs.collect::<Vec<_>>());

    let path = target.write(&bytes, append, TOOL)?;
    let sha256_prefix = sha256_prefix(&bytes);
    let state = CreatedModelState {
        sha256_prefix: sha256_prefix.clone(),
        unit,
        parts: slices.clone(),
    };
    held(&created.created_3d).insert(path.clone(), state);

    let all = slices.iter().zip(&measured.parts);
    let added_parts: Vec<Value> = all
        .skip(first_added)
        .map(|(slice, part)| {
            json!({
                "name": slice.name, "color": slice.color, "triangles": slice.triangles,
                "area": part.area, "volume": part.volume, "bbox": bbox_json(part.lo, part.hi),
            })
        })
        .collect();
    let closed: Option<Vec<f64>> = measured.parts.iter().map(|part| part.volume).collect();
    let output = json!({
        "created": !append,
        "appended": append,
        "file": rel_file,
        "unit": unit.short_name(),
        "bytes": bytes.len(),
        "bbox": bbox_json(measured.lo, measured.hi),
        "stats": {
            "parts": slices.len(),
            "triangles": total,
            "area": measured.parts.iter().map(|part| part.area).sum::<f64>(),
            // Of a model whose parts are all closed.
            "volume": closed.map(|volumes| volumes.iter().sum::<f64>()),
        },
        "added_parts": added_parts,
    });
    Ok(Created3d {
        output,
        summary: format!("{rel_file} ({} parts, {total} tris)", slices.len()),
        update: CreatedModelUpdate {
            path,
            rel_file: rel_file.clone(),
            unit: unit.short_name().to_owned(),
            appended: append,
            origin_offset: None,
            sha256_prefix,
            total_triangles: total,
            parts: slices,
        },
        lock: target.lock,
    })
}

pub(crate) fn write_stl_bundle(
    scope: &PathScope,
    raw_file: &str,
    bundle: &crate::mesh3d::Mesh3dBundle,
    origin_offset: Option<[f64; 3]>,
) -> McpResult<(CreatedModelUpdate, PathLock)> {
    let target = Target::claim(scope, raw_file, &["stl"])?;
    let path = target.write(&bundle.stl_bytes, false, "cad_extrude_3d")?;
    let summary = &bundle.summary;
    let parts = summary
        .parts
        .iter()
        .map(|p| PartSlice {
            name: p.name.clone(),
            color: p.color.clone(),
            triangles: p.triangles,
        })
        .collect();
    let model = CreatedModelUpdate {
        path,
        rel_file: target.rel_file,
        unit: summary.unit.short_name().to_owned(),
        appended: false,
        origin_offset,
        sha256_prefix: sha256_prefix(&bundle.stl_bytes),
        total_triangles: summary.triangle_count,
        parts,
    };
    Ok((model, target.lock))
}

fn bbox_json(lo: Vec3, hi: Vec3) -> Value {
    json!({
        "min_x": lo[0], "min_y": lo[1], "min_z": lo[2],
        "max_x": hi[0], "max_y": hi[1], "max_z": hi[2],
    })
}

// ── Binary STL ──────────────────────────────────────────────────────────────

/// The VisCAM attribute word of a color: bit 15, then five bits each of red, green, and blue.
fn viscam_attr([r, g, b]: [u8; 3]) -> u16 {
    VISCAM_COLORED | (u16::from(r >> 3) << 10) | (u16::from(g >> 3) << 5) | u16::from(b >> 3)
}

/// The color of a VisCAM attribute word as `#rrggbb`, or none when it holds no color.
fn viscam_color(attr: u16) -> Option<String> {
    let channel = |shift: u16| (u32::from((attr >> shift) & 31) * 255 + 15) / 31;
    let (r, g, b) = (channel(10), channel(5), channel(0));
    (attr & VISCAM_COLORED != 0).then(|| format!("#{r:02x}{g:02x}{b:02x}"))
}

/// The triangle as an STL keeps it: in 32-bit floats.
fn as_stored(triangle: &Tri) -> Tri {
    triangle.map(|corner| corner.map(|v| f64::from(v as f32)))
}

/// One 50-byte record: the unit normal of the face, its corners, and the attribute word.
fn push_record(bytes: &mut Vec<u8>, triangle: &Tri, attr: u16) {
    let [a, b, c] = *triangle;
    let normal = cross(sub(b, a), sub(c, a));
    let length = dot(normal, normal).sqrt();
    let length = if length > 0.0 { length } else { 1.0 };
    for v in [normal.map(|v| v / length), a, b, c].as_flattened() {
        bytes.extend((*v as f32).to_le_bytes());
    }
    bytes.extend(attr.to_le_bytes());
}

/// A binary STL as an append finds it.
struct StlFile {
    /// What its header says, or millimeters.
    unit: Unit,
    triangles: Vec<Tri>,
    attrs: Vec<u16>,
}

impl StlFile {
    /// The parts of a file this session did not write: each run of one VisCAM attribute word, or
    /// when no triangle is colored the whole file.
    fn color_runs(&self) -> Vec<PartSlice> {
        if !self.attrs.iter().any(|attr| attr & VISCAM_COLORED != 0) {
            let whole = PartSlice {
                name: "Existing".to_owned(),
                color: None,
                // Counted by the `u32` of the file.
                triangles: self.attrs.len() as u32,
            };
            return Vec::from_iter((whole.triangles > 0).then_some(whole));
        }
        let mut runs: Vec<(u16, u32)> = Vec::new();
        for &attr in &self.attrs {
            match runs.last_mut() {
                Some((last, triangles)) if *last == attr => *triangles += 1,
                _ => runs.push((attr, 1)),
            }
        }
        let part = |(i, (attr, triangles)): (usize, (u16, u32))| PartSlice {
            name: format!("Part {}", i + 1),
            color: viscam_color(attr),
            triangles,
        };
        runs.into_iter().enumerate().map(part).collect()
    }
}

/// Read the binary STL `bytes`, or say what is wrong with it after the name of the file.
fn read_stl(bytes: &[u8]) -> Result<StlFile, String> {
    let count = bytes
        .get(STL_HEADER..STL_PREFIX)
        .and_then(|count| count.try_into().ok());
    let count = count.map(u32::from_le_bytes);
    let sized = |count: &u32| STL_PREFIX as u64 + u64::from(*count) * STL_RECORD as u64;
    if count.as_ref().map(sized) != Some(bytes.len() as u64) {
        return Err("is not a binary STL, which is the only kind an append adds to".to_owned());
    }
    let header = String::from_utf8_lossy(&bytes[..STL_HEADER]).to_ascii_lowercase();
    if header.contains("; origin=local-extrude") {
        return Err(
            "cannot append unshifted cad_create_3d primitives onto a local-origin extruded STL"
                .to_owned(),
        );
    }
    if header.contains("color=") {
        let why = "has the COLOR= header of Materialise Magics, whose colors do not mix with \
                   the VisCAM colors written here";
        return Err(why.to_owned());
    }
    // `; unit=mm`, as this module writes it.
    let named = header.split(';').skip(1).find_map(|field| {
        let unit = field.trim_start().strip_prefix("unit=")?;
        let word = unit.find(|c: char| !c.is_ascii_alphanumeric() && c != '_');
        unit_of(&unit[..word.unwrap_or(unit.len())])
    });

    let (records, _) = bytes[STL_PREFIX..].as_chunks::<STL_RECORD>();
    let mut file = StlFile {
        unit: named.unwrap_or(Unit::Millimeters),
        triangles: Vec::with_capacity(records.len()),
        attrs: Vec::with_capacity(records.len()),
    };
    for record in records {
        let mut floats = [0.0; 12];
        for (float, raw) in floats.iter_mut().zip(record.as_chunks::<4>().0) {
            *float = f32::from_le_bytes(*raw);
        }
        if !floats.iter().all(|float| float.is_finite()) {
            return Err("holds a normal or a coordinate that is not finite".to_owned());
        }
        let corner = |at: usize| [floats[at], floats[at + 1], floats[at + 2]].map(f64::from);
        file.triangles.push([corner(3), corner(6), corner(9)]);
        file.attrs
            .push(u16::from_le_bytes([record[48], record[49]]));
    }
    Ok(file)
}

// ── Shapes ──────────────────────────────────────────────────────────────────

fn sub(a: Vec3, b: Vec3) -> Vec3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

fn cross(a: Vec3, b: Vec3) -> Vec3 {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

fn dot(a: Vec3, b: Vec3) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

/// One part of a spec, where it goes.
struct BuiltPart {
    /// `""` for a part that is named by its place in the model.
    name: String,
    color: Option<[u8; 3]>,
    triangles: Vec<Tri>,
}

/// The points of a solid, and the corners of its triangles among them.
type Lathed = (Vec<Vec3>, Vec<[usize; 3]>);

/// A part in its own coordinates.
struct Shape {
    points: Vec<Vec3>,
    /// The corners of each triangle, wound to face outwards.
    indices: Vec<[usize; 3]>,
    /// Of a type that takes a center.
    center: Option<Vec3>,
    /// Already where it goes: only `translate` moves it.
    placed: bool,
}

impl Shape {
    fn at_origin((points, indices): Lathed) -> Self {
        Self {
            points,
            indices,
            center: None,
            placed: false,
        }
    }
}

/// Where a shape built along Z goes.
#[derive(Clone, Copy)]
enum Axis {
    X,
    Y,
    Z,
}

impl Axis {
    fn place(self, [x, y, z]: Vec3) -> Vec3 {
        match self {
            Self::X => [z, x, y],
            Self::Y => [y, z, x],
            Self::Z => [x, y, z],
        }
    }
}

/// Each part of `parts` as triangles: its shape, turned by `rotate_deg` about X, then Y, then
/// Z, and then moved by `center` and `translate`.
fn build_parts(parts: &[Value]) -> McpResult<Vec<BuiltPart>> {
    let build = |(i, part): (usize, &Value)| {
        let read = Reader::new(part, format!("parts[{i}]"))?;
        let color = match read.get("color") {
            None => None,
            Some(color) => {
                let rgb = color.as_str().and_then(hex_color);
                let like = "color must be a hex string like \"#c84b31\"";
                Some(rgb.ok_or_else(|| read.fail(like))?)
            }
        };
        let shape = shape_of(&read)?;
        let turn = match shape.placed {
            true => [0.0; 3],
            false => read.vec3("rotate_deg", Some([0.0; 3]))?,
        };
        let [(sa, ca), (sb, cb), (sc, cc)] = turn.map(|deg| (deg * PI / 180.0).sin_cos());
        let slide = read.vec3("translate", Some([0.0; 3]))?;
        let center = shape.center.unwrap_or_default();
        let points: Vec<Vec3> = shape
            .points
            .iter()
            .map(|&[x, y, z]| {
                let (y, z) = (y * ca - z * sa, y * sa + z * ca);
                let (x, z) = (x * cb + z * sb, z * cb - x * sb);
                let (x, y) = (x * cc - y * sc, x * sc + y * cc);
                [
                    x + slide[0] + center[0],
                    y + slide[1] + center[1],
                    z + slide[2] + center[2],
                ]
            })
            .collect();
        // An STL keeps 32-bit floats, and one that is not finite is no STL.
        if !points
            .as_flattened()
            .iter()
            .all(|v| (*v as f32).is_finite())
        {
            return Err(read.fail("coordinates must fit a 32-bit float"));
        }
        let corners = shape.indices.iter();
        Ok(BuiltPart {
            name: read.text("name"),
            color,
            triangles: corners.map(|t| t.map(|corner| points[corner])).collect(),
        })
    };
    parts.iter().enumerate().map(build).collect()
}

/// `#rrggbb` as its three bytes.
fn hex_color(text: &str) -> Option<[u8; 3]> {
    let hex = text.strip_prefix('#')?;
    if hex.len() != 6 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let byte = |at: usize| u8::from_str_radix(&hex[at..at + 2], 16).ok();
    Some([byte(0)?, byte(2)?, byte(4)?])
}

fn shape_of(read: &Reader) -> McpResult<Shape> {
    // Rounded and kept within what the shape takes, never refused.
    let segments = |max: f64, fallback: f64| -> McpResult<usize> {
        let asked = read.num("segments", Some(fallback))?;
        Ok(js_round(asked).clamp(8.0, max) as usize)
    };
    let axis = || match read.get("axis").map(Value::as_str) {
        None | Some(Some("z")) => Ok(Axis::Z),
        Some(Some("x")) => Ok(Axis::X),
        Some(Some("y")) => Ok(Axis::Y),
        Some(_) => Err(read.fail("axis must be \"x\", \"y\" or \"z\"")),
    };
    let solid =
        |lathed: Option<Lathed>| lathed.ok_or_else(|| read.fail("profile must enclose a volume"));
    let centered = |(points, indices): Lathed| -> McpResult<Shape> {
        Ok(Shape {
            points,
            indices,
            center: Some(read.vec3("center", Some([0.0; 3]))?),
            placed: false,
        })
    };
    match read.get("type").and_then(Value::as_str).unwrap_or_default() {
        "box" => {
            let size = read.vec3("size", None)?;
            if !size.iter().all(|v| *v > 0.0) {
                return Err(read.fail("size must be three numbers greater than 0"));
            }
            let corner = |i: usize| {
                [0, 1, 2].map(|k| if (i >> k) & 1 == 1 { size[k] } else { -size[k] } / 2.0)
            };
            let quads = [
                [0, 4, 6, 2],
                [1, 3, 7, 5],
                [0, 1, 5, 4],
                [2, 6, 7, 3],
                [0, 2, 3, 1],
                [4, 5, 7, 6],
            ];
            let indices = quads
                .iter()
                .flat_map(|&[a, b, c, d]| [[a, b, c], [a, c, d]]);
            centered(((0..8).map(corner).collect(), indices.collect()))
        }
        "cylinder" => {
            let radius = read.pos("radius", None)?;
            if read.get("from").is_none() && read.get("to").is_none() {
                let half = read.pos("height", None)? / 2.0;
                let profile = [[radius, -half], [radius, half]];
                return centered(solid(lathe(&profile, segments(64.0, 32.0)?, axis()?))?);
            }
            // A strut from one point to another: built along Z, then laid on the right-handed
            // basis (u, v, w) with w along it.
            let (from, to) = (read.vec3("from", None)?, read.vec3("to", None)?);
            let along = sub(to, from);
            let length = dot(along, along).sqrt();
            if !exceeds(length, 0.0) {
                return Err(read.fail("from and to must differ"));
            }
            let w = along.map(|v| v / length);
            let least = (0..3).fold(0, |least, k| {
                if w[k].abs() < w[least].abs() {
                    k
                } else {
                    least
                }
            });
            let side = cross(w, [0, 1, 2].map(|k| if k == least { 1.0 } else { 0.0 }));
            let side_length = dot(side, side).sqrt();
            let u = side.map(|v| v / side_length);
            let v = cross(w, u);
            let profile = [[radius, 0.0], [radius, length]];
            let (points, indices) = solid(lathe(&profile, segments(64.0, 24.0)?, Axis::Z))?;
            let lay = |[x, y, z]: Vec3| [0, 1, 2].map(|k| from[k] + u[k] * x + v[k] * y + w[k] * z);
            Ok(Shape {
                points: points.into_iter().map(lay).collect(),
                indices,
                center: None,
                placed: true,
            })
        }
        "tube" => {
            let outer = read.pos("outer_radius", None)?;
            let inner = read.pos("inner_radius", None)?;
            let half = read.pos("height", None)? / 2.0;
            if !exceeds(outer, inner) {
                return Err(read.fail("outer_radius must be greater than inner_radius"));
            }
            let ring = [
                [inner, -half],
                [outer, -half],
                [outer, half],
                [inner, half],
                [inner, -half],
            ];
            centered(solid(lathe(&ring, segments(64.0, 32.0)?, axis()?))?)
        }
        "cone" => {
            let bottom = read.num("bottom_radius", None)?;
            let top = read.num("top_radius", Some(0.0))?;
            let half = read.pos("height", None)? / 2.0;
            if bottom < 0.0 || top < 0.0 || !exceeds(bottom + top, 0.0) {
                let radii = "bottom_radius and top_radius must be 0 or more, and one of them greater than 0";
                return Err(read.fail(radii));
            }
            let profile = [[bottom, -half], [top, half]];
            centered(solid(lathe(&profile, segments(64.0, 32.0)?, axis()?))?)
        }
        "sphere" => {
            let radius = read.pos("radius", None)?;
            let n = segments(48.0, 24.0)?;
            // Pole to pole, with the two poles exactly on the axis.
            let arc: Vec<[f64; 2]> = (0..=n)
                .map(|i| match i % n {
                    0 => [0.0, if i == 0 { -radius } else { radius }],
                    _ => {
                        let (sin, cos) = (PI * i as f64 / n as f64).sin_cos();
                        [radius * sin, -radius * cos]
                    }
                })
                .collect();
            centered(solid(lathe(&arc, n, Axis::Z))?)
        }
        "extrude" => {
            let mut ring = read.rows::<2>("profile", 3)?;
            if ring.len() > 3 && near(&ring[0], &ring[ring.len() - 1]) {
                ring.pop();
            }
            let depth = read.pos("depth", None)?;
            let z0 = read.num("z0", Some(0.0))?;
            let n = ring.len();
            let (mut area, mut scale) = (0.0, 0.0);
            for (i, [x, y]) in ring.iter().enumerate() {
                let next = ring[(i + 1) % n];
                let (ax, ay) = (x - ring[0][0], y - ring[0][1]);
                let (bx, by) = (next[0] - ring[0][0], next[1] - ring[0][1]);
                area += ax * by - bx * ay;
                scale += (ax * by).abs() + (bx * ay).abs();
            }
            if !exceeds(area.abs(), 1e-12 * scale) {
                return Err(read.fail("profile must enclose an area"));
            }
            if area < 0.0 {
                ring.reverse();
            }
            // Asked of the edges themselves: the ears of a bow tie can still be cut off.
            let caps = Some(&ring)
                .filter(|ring| is_simple(ring))
                .and_then(|ring| triangulate(ring));
            let crossing = "profile must be a simple polygon whose edges do not cross";
            let caps = caps.ok_or_else(|| read.fail(crossing))?;
            let mut indices = Vec::with_capacity(caps.len() * 2 + n * 6);
            for [a, b, c] in caps {
                indices.extend([[c, b, a], [a + n, b + n, c + n]]);
            }
            for i in 0..n {
                let k = (i + 1) % n;
                indices.extend([[i, k, k + n], [i, k + n, i + n]]);
            }
            let floor = ring.iter().map(|&[x, y]| [x, y, z0]);
            let roof = ring.iter().map(|&[x, y]| [x, y, z0 + depth]);
            Ok(Shape::at_origin((floor.chain(roof).collect(), indices)))
        }
        "revolve" => {
            let profile = read.rows::<2>("profile", 2)?;
            if profile.iter().any(|[r, _]| *r < 0.0) || !profile.iter().any(|[r, _]| *r > 0.0) {
                let radii = "profile radii must be 0 or more, and one of them greater than 0";
                return Err(read.fail(radii));
            }
            Ok(Shape::at_origin(solid(lathe(
                &profile,
                segments(64.0, 32.0)?,
                Axis::Z,
            ))?))
        }
        "mesh" => {
            let points = read.rows::<3>("vertices", 4)?;
            let faces = read.rows::<3>("faces", 4)?;
            let indexed = |v: &f64| v.fract() == 0.0 && *v >= 0.0 && *v < points.len() as f64;
            if !faces.as_flattened().iter().all(indexed) {
                let last = points.len() - 1;
                return Err(read.fail(format!("faces must hold vertex indices from 0 to {last}")));
            }
            let indices = faces.iter().map(|face| face.map(|v| v as usize)).collect();
            Ok(Shape::at_origin((points, indices)))
        }
        _ => {
            let types = "box, cylinder, tube, cone, sphere, extrude, revolve, mesh";
            Err(read.fail(format!("type must be one of {types}")))
        }
    }
}

/// The solid that a profile of `[r, z]` points sweeps around the axis, wound to face outwards. A
/// profile that ends where it starts is a ring around the axis and gets no caps. Any other
/// profile is closed at each end: by its one vertex on the axis, or by a flat cap from its last
/// ring to the axis. None when the profile encloses no volume.
fn lathe(profile: &[[f64; 2]], segments: usize, axis: Axis) -> Option<Lathed> {
    let (start, end) = (*profile.first()?, *profile.last()?);
    let is_loop = profile.len() > 3 && near(&start, &end);
    let cap = |[r, z]: [f64; 2]| (r > 0.0).then_some([0.0, z]);
    let ring: Vec<[f64; 2]> = if is_loop {
        profile[..profile.len() - 1].to_vec()
    } else {
        let open = cap(start).into_iter().chain(profile.iter().copied());
        open.chain(cap(end)).collect()
    };
    let mut points = Vec::new();
    let mut first = Vec::with_capacity(ring.len());
    for &[r, z] in &ring {
        first.push(points.len());
        if r > 0.0 {
            for j in 0..segments {
                let (sin, cos) = (2.0 * PI * j as f64 / segments as f64).sin_cos();
                points.push([r * cos, r * sin, z]);
            }
        } else {
            points.push([0.0, 0.0, z]);
        }
    }
    let mut indices = Vec::new();
    for i in 0..ring.len() - usize::from(!is_loop) {
        let k = (i + 1) % ring.len();
        let (a, b) = (ring[i][0] > 0.0, ring[k][0] > 0.0);
        for j in 0..segments {
            let j2 = (j + 1) % segments;
            // The quad between two rings, or the one triangle of it that is left where a ring
            // is a point on the axis.
            if a {
                indices.push([
                    first[i] + j,
                    first[i] + j2,
                    first[k] + if b { j2 } else { 0 },
                ]);
            }
            if b {
                indices.push([
                    first[i] + if a { j } else { 0 },
                    first[k] + j2,
                    first[k] + j,
                ]);
            }
        }
    }
    let (mut six, mut scale) = (0.0, 0.0);
    for t in &indices {
        let [a, b, c] = t.map(|v| sub(points[v], [0.0, 0.0, ring[0][1]]));
        let det = dot(a, cross(b, c));
        six += det;
        scale += det.abs();
    }
    if !exceeds(six.abs(), 1e-9 * scale) {
        return None;
    }
    if six < 0.0 {
        for t in &mut indices {
            t.swap(0, 1);
        }
    }
    Some((points.into_iter().map(|p| axis.place(p)).collect(), indices))
}

/// Which side of `a -> b` the point `c` is on: positive on its left.
fn turn(a: [f64; 2], b: [f64; 2], c: [f64; 2]) -> f64 {
    (b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0])
}

/// The triangles of a counter-clockwise simple polygon, cut off ear by ear, or none when no ear
/// is left to cut.
fn triangulate(ring: &[[f64; 2]]) -> Option<Vec<[usize; 3]>> {
    let turn = |a: usize, b: usize, c: usize| turn(ring[a], ring[b], ring[c]);
    let mut left: Vec<usize> = (0..ring.len()).collect();
    let mut triangles = Vec::new();
    while left.len() > 3 {
        let n = left.len();
        let ear = (0..n).find(|&i| {
            let (a, b, c) = (left[(i + n - 1) % n], left[i], left[(i + 1) % n]);
            let inside = |&p: &usize| {
                let other = p != a && p != b && p != c;
                other && turn(a, b, p) >= 0.0 && turn(b, c, p) >= 0.0 && turn(c, a, p) >= 0.0
            };
            turn(a, b, c) > 0.0 && !left.iter().any(inside)
        })?;
        triangles.push([left[(ear + n - 1) % n], left[ear], left[(ear + 1) % n]]);
        left.remove(ear);
    }
    triangles.push([left[0], left[1], left[2]]);
    Some(triangles)
}

/// Whether no two edges of the polygon that are not neighbors cross, touch, or overlap.
fn is_simple(ring: &[[f64; 2]]) -> bool {
    let n = ring.len();
    let edge = |i: usize| (ring[i], ring[(i + 1) % n]);
    let apart = |i: usize, j: usize| {
        let ((a, b), (c, d)) = (edge(i), edge(j));
        !edges_meet(a, b, c, d)
    };
    // The last edge is a neighbor of the first.
    (0..n).all(|i| {
        (i + 2..n)
            .filter(|&j| (i, j) != (0, n - 1))
            .all(|j| apart(i, j))
    })
}

fn edges_meet(a: [f64; 2], b: [f64; 2], c: [f64; 2], d: [f64; 2]) -> bool {
    let opposite = |s: f64, t: f64| (s > 0.0 && t < 0.0) || (s < 0.0 && t > 0.0);
    // `p` on the line of an edge is on the edge when it is inside its box.
    let on = |from: [f64; 2], to: [f64; 2], p: [f64; 2]| {
        let within = |k: usize| from[k].min(to[k]) <= p[k] && p[k] <= from[k].max(to[k]);
        within(0) && within(1)
    };
    let (d1, d2) = (turn(c, d, a), turn(c, d, b));
    let (d3, d4) = (turn(a, b, c), turn(a, b, d));
    (opposite(d1, d2) && opposite(d3, d4))
        || (d1 == 0.0 && on(c, d, a))
        || (d2 == 0.0 && on(c, d, b))
        || (d3 == 0.0 && on(a, b, c))
        || (d4 == 0.0 && on(a, b, d))
}

// ── Metrics ─────────────────────────────────────────────────────────────────

/// One part as `computeMeshMetrics` measures it.
struct PartMetrics {
    lo: Vec3,
    hi: Vec3,
    area: f64,
    /// Of a part whose shells are all closed.
    volume: Option<f64>,
}

struct ModelMetrics {
    lo: Vec3,
    hi: Vec3,
    parts: Vec<PartMetrics>,
}

/// The shell each triangle is in: a forest whose roots name the shells.
struct ShellOf(Vec<usize>);

impl ShellOf {
    fn find(&mut self, mut t: usize) -> usize {
        while self.0[t] != t {
            self.0[t] = self.0[self.0[t]];
            t = self.0[t];
        }
        t
    }
}

/// A closed surface of a part.
struct Shell {
    triangles: Vec<usize>,
    /// Six times its signed volume.
    six: f64,
    lo: Vec3,
    hi: Vec3,
}

const NOWHERE: (Vec3, Vec3) = ([f64::INFINITY; 3], [f64::NEG_INFINITY; 3]);

fn grow((lo, hi): &mut (Vec3, Vec3), point: Vec3) {
    for k in 0..3 {
        lo[k] = lo[k].min(point[k]);
        hi[k] = hi[k].max(point[k]);
    }
}

/// The bounds, the area, and the volume of each of `parts`, as `computeMeshMetrics` of
/// `web/stl.js` measures them: relative to the centre of the whole model, with the vertices
/// within a millionth of its diagonal of each other welded into one.
fn measure(parts: &[&[Tri]]) -> ModelMetrics {
    let mut bounds = NOWHERE;
    for corner in parts.iter().flat_map(|part| part.as_flattened()) {
        grow(&mut bounds, *corner);
    }
    let (lo, hi) = bounds;
    let origin = [0, 1, 2].map(|k| (lo[k] + hi[k]) / 2.0);
    let diagonal = sub(hi, lo);
    let grid = dot(diagonal, diagonal).sqrt() * 1e-6;
    let grid = if exceeds(grid, 0.0) { grid } else { 1.0 };
    ModelMetrics {
        lo,
        hi,
        parts: parts
            .iter()
            .map(|part| measure_part(part, origin, grid))
            .collect(),
    }
}

fn measure_part(triangles: &[Tri], origin: Vec3, grid: f64) -> PartMetrics {
    let mut bounds = NOWHERE;
    let mut seen: HashMap<[i64; 3], usize> = HashMap::new();
    // Each welded vertex, relative to the origin.
    let mut at: Vec<Vec3> = Vec::new();
    // The welded vertices of each triangle.
    let mut weld: Vec<[usize; 3]> = Vec::with_capacity(triangles.len());
    // Each directed edge between welded vertices, and its triangle.
    let mut half: HashMap<(usize, usize), usize> = HashMap::new();
    // The triangles whose three welded vertices differ.
    let mut solid = Vec::new();
    let (mut area, mut closed) = (0.0, true);
    for (t, triangle) in triangles.iter().enumerate() {
        let local = triangle.map(|corner| {
            grow(&mut bounds, corner);
            sub(corner, origin)
        });
        let w = local.map(|corner| {
            let key = corner.map(|v| js_round(v / grid) as i64);
            *seen.entry(key).or_insert_with(|| {
                at.push(corner);
                at.len() - 1
            })
        });
        weld.push(w);
        let normal = cross(sub(local[1], local[0]), sub(local[2], local[0]));
        let triangle_area = dot(normal, normal).sqrt() / 2.0;
        area += triangle_area;
        if w[0] == w[1] || w[1] == w[2] || w[2] == w[0] {
            closed &= !exceeds(triangle_area, 0.0);
            continue;
        }
        solid.push(t);
        for e in 0..3 {
            closed &= half.insert((w[e], w[(e + 1) % 3]), t).is_none();
        }
    }

    // A volume needs every shell closed: each directed edge once, and its reverse once.
    let mut shell_of = ShellOf((0..triangles.len()).collect());
    let mut joined = Vec::with_capacity(half.len());
    closed &= !half.is_empty();
    for (&(from, to), &t) in &half {
        if !closed {
            break;
        }
        match half.get(&(to, from)) {
            Some(&twin) => joined.push((t, twin)),
            None => closed = false,
        }
    }
    let (lo, hi) = bounds;
    let open = PartMetrics {
        lo,
        hi,
        area,
        volume: None,
    };
    if !closed {
        return open;
    }
    for (t, twin) in joined {
        let (a, b) = (shell_of.find(t), shell_of.find(twin));
        shell_of.0[a] = b;
    }

    let corner = |t: usize, e: usize| at[weld[t][e]];
    // In the order their first triangles come, which is the order their volumes are added in.
    let mut shells: Vec<Shell> = Vec::new();
    let mut shell_at: HashMap<usize, usize> = HashMap::new();
    for &t in &solid {
        let index = *shell_at.entry(shell_of.find(t)).or_insert_with(|| {
            shells.push(Shell {
                triangles: Vec::new(),
                six: 0.0,
                lo: NOWHERE.0,
                hi: NOWHERE.1,
            });
            shells.len() - 1
        });
        let shell = &mut shells[index];
        let [a, b, c] = [0, 1, 2].map(|e| corner(t, e));
        shell.triangles.push(t);
        shell.six += dot(a, cross(b, c));
        let mut bounds = (shell.lo, shell.hi);
        for point in [a, b, c] {
            grow(&mut bounds, point);
        }
        (shell.lo, shell.hi) = bounds;
    }

    // Whether the +X ray from p crosses the shell an odd number of times: p is inside it.
    let encloses = |shell: &Shell, p: Vec3| {
        let mut crossings = 0;
        for &t in &shell.triangles {
            let [a, b, c] = [0, 1, 2].map(|e| corner(t, e));
            let s0 = ray_side(a, b, p);
            let s1 = ray_side(b, c, p);
            let s2 = ray_side(c, a, p);
            let all_left = s0 > 0.0 && s1 > 0.0 && s2 > 0.0;
            let all_right = s0 < 0.0 && s1 < 0.0 && s2 < 0.0;
            if !all_left && !all_right {
                continue;
            }
            let n = cross(sub(b, a), sub(c, a));
            let hit = a[0] - (n[1] * (p[1] - a[1]) + n[2] * (p[2] - a[2])) / n[0];
            if n[0] != 0.0 && hit > p[0] {
                crossings += 1;
            }
        }
        crossings % 2 == 1
    };
    // A shell inside an odd number of others is a cavity, whichever way it is wound.
    let mut volume = 0.0;
    for (i, shell) in shells.iter().enumerate() {
        let p = corner(shell.triangles[0], 0);
        let holds = |(j, other): &(usize, &Shell)| {
            let within = (0..3).all(|k| p[k] >= other.lo[k] && p[k] <= other.hi[k]);
            *j != i && within && encloses(other, p)
        };
        let depth = shells.iter().enumerate().filter(holds).count();
        let sign = if depth % 2 == 1 { -1.0 } else { 1.0 };
        volume += sign * shell.six.abs() / 6.0;
    }
    PartMetrics {
        volume: Some(volume),
        ..open
    }
}

/// Which side of `a -> b` the point `p` is on, seen along X. A point on the edge is placed as
/// `p + (e, e * e)` would be, and both triangles of the edge agree, so a ray crosses the edge once.
fn ray_side(a: Vec3, b: Vec3, p: Vec3) -> f64 {
    let (ay, az, by, bz) = (a[1], a[2], b[1], b[2]);
    if ay > by || (ay == by && az > bz) {
        return -ray_side(b, a, p);
    }
    let side = (by - ay) * (p[2] - az) - (bz - az) * (p[1] - ay);
    [side, az - bz, by - ay]
        .into_iter()
        .find(|v| *v != 0.0)
        .unwrap_or(0.0)
}

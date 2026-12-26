//! DWG/DXF loader translating `acadrust =0.6.9` documents into [`Drawing`].

use std::collections::{BTreeMap, HashMap, HashSet};
use std::f64::consts::TAU;
use std::io::Cursor;
#[cfg(not(target_arch = "wasm32"))]
use std::path::Path;
use std::path::PathBuf;
use std::sync::Arc;

use acadrust::entities::mtext_format::parse_mtext;
use acadrust::entities::{
    AttachmentPoint, AttributeEntity, BoundaryEdge, BoundaryPath, ClipType, DimensionBase,
    EntityCommon, Hatch, HatchStyleType, HooklineDirection, HorizontalAlignment, Insert, Leader,
    MText, RasterImage, Spline, Table, Text, TextHorizontalAlignment, TextVerticalAlignment,
    VerticalAlignment, Viewport, Wipeout, WipeoutClipType,
};
use acadrust::objects::{ObjectType, SortEntitiesTable};
use acadrust::tables::DimStyle;
use acadrust::types::{Color, Handle, LineWeight, Matrix3, Vector2, Vector3};
use acadrust::{CadDocument, DwgReadOptions, DwgReader, DxfReader, Entity, EntityType};
use anyhow::{Result, anyhow, bail};
use image::{ImageFormat, ImageReader};
use smol_str::{SmolStr, format_smolstr};

use crate::hatch_pat::HatchPatternLineDef;
use crate::linetype::{LinetypeDef, effective_ltscale};
use crate::model::{
    AttrInstance, BlockDef, CadEntity, ColorSpec, Drawing, EffectiveStyle, EmbeddedImage,
    EntityKind, HatchEdge, HatchLoop, HatchStyle, LayerDef, LayoutSpace, LayoutViewport,
    LineTypeSpec, LineWeightSpec, LinetypeId, NativeTable, RawStyle, ResolvedLineType, Rgba,
    TableCell, TableMerge, TextAlign, TextStyleDef, Unit, UnresolvedXref,
};
use crate::spatial::{Aabb, Affine2d, InsertGrid, Point, resolve_effective_style};

/// AutoCAD's `LWDEFAULT`, used by layers whose lineweight is "Default".
const DEFAULT_LINEWEIGHT_MM: f32 = 0.25;

/// Finds a file a drawing names outside itself, an XREF or a raster image, by the path the
/// drawing stores: the name it was found under and its bytes, or `None` when there is no such
/// file. Where it may look is the caller's to confine.
pub type ResolveFile<'r> = dyn FnMut(&str) -> Option<(String, Arc<[u8]>)> + 'r;

/// Load a DWG or DXF file into an unindexed [`Drawing`] (`spatial::index_drawing` builds bottom-up
/// block bounding boxes, `FlatBvh` indices, and circular-block cycle diagnostics).
#[cfg(not(target_arch = "wasm32"))]
pub fn load_raw(path: &Path, input_unit_override: Option<Unit>) -> Result<Drawing> {
    let doc = read_document(path)?;
    Ok(translate_document(
        &doc,
        path.to_path_buf(),
        input_unit_override,
        &mut |_| None,
    ))
}

/// [`load_raw`] for the `bytes` of a drawing named `file_name`, whose extension tells DWG from DXF.
/// Its XREFs and raster images are reported as unresolved.
pub fn load_raw_bytes(
    file_name: &str,
    bytes: &[u8],
    input_unit_override: Option<Unit>,
) -> Result<Drawing> {
    load_raw_bytes_with_resolver(file_name, bytes, input_unit_override, &mut |_| None)
}

/// [`load_raw_bytes`] with the XREFs and raster images that `resolve` finds read into the drawing.
pub fn load_raw_bytes_with_resolver(
    file_name: &str,
    bytes: &[u8],
    input_unit_override: Option<Unit>,
    resolve: &mut ResolveFile<'_>,
) -> Result<Drawing> {
    let doc = read_document_bytes(file_name, bytes)?;
    Ok(translate_document(
        &doc,
        PathBuf::from(file_name),
        input_unit_override,
        resolve,
    ))
}

/// Translate a parsed document into an unindexed [`Drawing`] named `source_path`, with the XREFs
/// and raster images that `resolve` finds read into it. The document stays the caller's, so an
/// edited one is translated again without being parsed again.
pub fn translate_document(
    doc: &CadDocument,
    source_path: PathBuf,
    input_unit_override: Option<Unit>,
    resolve: &mut ResolveFile<'_>,
) -> Drawing {
    let (unit, unit_assumed) = match input_unit_override {
        Some(unit) => (unit, false),
        None => match Unit::from_insunits(doc.header.insertion_units) {
            Some(unit) => (unit, false),
            None => (Unit::Millimeters, true),
        },
    };
    let mut drawing = Drawing::empty(source_path, unit, unit_assumed);
    drawing.version = SmolStr::new(format!("{:?}", doc.version));
    drawing.code_page = SmolStr::new(&doc.header.code_page);
    drawing.wipeout_frame = doc.wipeout_frame();

    let mut host = Host {
        resolve,
        open: HashSet::from([file_key(&drawing.source_path.to_string_lossy())]),
        ltscale: doc.header.linetype_scale,
        layers: BTreeMap::new(),
        linetypes: Vec::new(),
        linetype_ids: HashMap::new(),
        text_styles: BTreeMap::new(),
        blocks: Vec::new(),
        block_attrs: Vec::new(),
        images: Vec::new(),
        unresolved_xrefs: Vec::new(),
        unresolved_images: Vec::new(),
        skipped: BTreeMap::new(),
    };
    let block_index = host.add_document(doc, "");
    let sort_tables = sort_tables(doc);
    let mut translator = Translator {
        doc,
        block_index: &block_index,
        sort_tables: &sort_tables,
        prefix: "",
        host: &mut host,
    };
    let (entities, model_attrs, has_draworder) = translator.block_entities(MODEL_SPACE);
    drawing.entities = entities;
    drawing.has_draworder = has_draworder;
    native_tables("Model", doc.model_space_entities(), &mut drawing.tables);
    // Reported for Model Space and blocks only, so layout viewports do not count as skipped.
    drawing.skipped_types = std::mem::take(&mut translator.host.skipped);
    let layout_tabs: BTreeMap<_, _> = doc
        .objects
        .values()
        .filter_map(|o| match o {
            ObjectType::Layout(l) => Some((l.handle, l)),
            _ => None,
        })
        .collect();
    let layer_names: BTreeMap<Handle, SmolStr> = doc
        .layers
        .iter()
        .map(|l| (l.handle, SmolStr::new(&l.name)))
        .collect();
    // Each layout stays with its attributes while the tabs are put in order.
    let mut layouts: Vec<(LayoutSpace, Vec<RawAttr>)> = doc
        .block_records
        .iter()
        .filter(|b| b.is_paper_space())
        .map(|b| {
            let tab = layout_tabs.get(&b.layout);
            let name = SmolStr::new(tab.map_or(&b.name, |l| &l.name));
            let tab_order = tab.map_or(i16::MAX, |l| l.tab_order);
            let sheet = tab.map(|l| l.plot_style_sheet.as_str());
            let (entities, attrs, has_draworder) = translator.block_entities(&b.name);
            native_tables(&name, doc.entities_in_block(&b.name), &mut drawing.tables);
            let viewports = doc
                .entities_in_block(&b.name)
                .filter_map(|e| match e {
                    EntityType::Viewport(vp) => translator.viewport(vp, &layer_names),
                    _ => None,
                })
                .collect();
            let layout = LayoutSpace {
                name,
                tab_order,
                entities,
                viewports,
                plot_style_sheet: sheet.filter(|s| !s.is_empty()).map(SmolStr::new),
                has_draworder,
                ..LayoutSpace::default()
            };
            (layout, attrs)
        })
        .collect();
    layouts.sort_by_key(|(layout, _)| layout.tab_order);
    let layout_attrs: Vec<Vec<RawAttr>>;
    (drawing.layouts, layout_attrs) = layouts.into_iter().unzip();

    drawing.layers = host.layers;
    drawing.linetypes = host.linetypes;
    drawing.text_styles = host.text_styles;
    drawing.blocks = host.blocks;
    // What inserts a sorted block is drawn in order too, down to Model Space and the layouts.
    let inserts_sorted = |entities: &[CadEntity], blocks: &[BlockDef]| {
        entities.iter().any(|e| match e.kind {
            EntityKind::Insert { block_idx, .. } => blocks[block_idx as usize].has_draworder,
            _ => false,
        })
    };
    loop {
        let blocks = &drawing.blocks;
        let found: Vec<usize> = (0..blocks.len())
            .filter(|&i| !blocks[i].has_draworder && inserts_sorted(&blocks[i].entities, blocks))
            .collect();
        if found.is_empty() {
            break;
        }
        for i in found {
            drawing.blocks[i].has_draworder = true;
        }
    }
    drawing.has_draworder |= inserts_sorted(&drawing.entities, &drawing.blocks);
    for layout in &mut drawing.layouts {
        layout.has_draworder |= inserts_sorted(&layout.entities, &drawing.blocks);
    }
    // A host that keeps a block under an XREF's name is indexed at the XREF's own, added later.
    drawing.block_index = (drawing.blocks.iter().zip(0u32..))
        .map(|(b, i)| (b.name.clone(), i))
        .collect();
    drawing.images = host.images;
    drawing.unresolved_xrefs = host.unresolved_xrefs;
    drawing.unresolved_images = host.unresolved_images;
    let block_attrs = host.block_attrs;

    let mut attrs = Vec::new();
    let mut ancestors = Vec::new();
    collect_attrs(
        &drawing,
        &block_attrs,
        "Model",
        &drawing.entities,
        &model_attrs,
        Affine2d::IDENTITY,
        None,
        &mut ancestors,
        &mut attrs,
    );
    for (layout, direct) in drawing.layouts.iter().zip(&layout_attrs) {
        collect_attrs(
            &drawing,
            &block_attrs,
            &layout.name,
            &layout.entities,
            direct,
            Affine2d::IDENTITY,
            None,
            &mut ancestors,
            &mut attrs,
        );
    }
    drawing.attrs = attrs;
    drawing
}

/// Load a DWG or DXF file and build all spatial indices (`load_raw` + `spatial::index_drawing`).
#[cfg(not(target_arch = "wasm32"))]
pub fn load_drawing(path: &Path, input_unit_override: Option<Unit>) -> Result<Drawing> {
    let mut drawing = load_raw(path, input_unit_override)?;
    crate::spatial::index_drawing(&mut drawing);
    Ok(drawing)
}

/// [`load_drawing`] for the `bytes` of a drawing named `file_name`.
pub fn load_drawing_bytes(
    file_name: &str,
    bytes: &[u8],
    input_unit_override: Option<Unit>,
) -> Result<Drawing> {
    load_drawing_bytes_with_resolver(file_name, bytes, input_unit_override, &mut |_| None)
}

/// [`load_raw_bytes_with_resolver`] + `spatial::index_drawing`.
pub fn load_drawing_bytes_with_resolver(
    file_name: &str,
    bytes: &[u8],
    input_unit_override: Option<Unit>,
    resolve: &mut ResolveFile<'_>,
) -> Result<Drawing> {
    let mut drawing = load_raw_bytes_with_resolver(file_name, bytes, input_unit_override, resolve)?;
    crate::spatial::index_drawing(&mut drawing);
    Ok(drawing)
}

// ── External files ──────────────────────────────────────────────────────────

/// What a drawing gathers from its own document and from the document of every XREF under it.
struct Host<'r> {
    resolve: &'r mut ResolveFile<'r>,
    /// The files being read, from the drawing down to the XREF at hand. One that names a file
    /// already here is a cycle.
    open: HashSet<String>,
    /// `$LTSCALE` of the drawing, which scales the linetypes of its XREFs too.
    ltscale: f64,
    layers: BTreeMap<SmolStr, LayerDef>,
    linetypes: Vec<LinetypeDef>,
    /// Index in `linetypes` of each linetype with a dash pattern, by its scoped uppercase name.
    linetype_ids: HashMap<SmolStr, u32>,
    text_styles: BTreeMap<SmolStr, TextStyleDef>,
    blocks: Vec<BlockDef>,
    /// Attribute values of the INSERTs in each of `blocks`.
    block_attrs: Vec<Vec<RawAttr>>,
    images: Vec<EmbeddedImage>,
    unresolved_xrefs: Vec<UnresolvedXref>,
    unresolved_images: Vec<SmolStr>,
    skipped: BTreeMap<SmolStr, usize>,
}

/// A file name as cycles are told by: lowercase, with `/` between folders.
fn file_key(name: &str) -> String {
    name.replace('\\', "/").to_lowercase()
}

/// `name` as the host drawing lists it: behind `"{xref}|"` when it comes from an XREF.
fn scoped(prefix: &str, name: &str) -> SmolStr {
    if prefix.is_empty() {
        SmolStr::new(name)
    } else {
        format_smolstr!("{prefix}{name}")
    }
}

impl Host<'_> {
    /// The dash pattern of the linetype `name` of the document named behind `prefix`.
    fn linetype_id(&self, prefix: &str, name: &str) -> LinetypeId {
        let key = scoped(prefix, &name.to_ascii_uppercase());
        self.linetype_ids.get(&key).copied()
    }

    /// Add the linetypes, layers, text styles, and blocks of `doc`, named behind `prefix`.
    /// Returns where each block went in `blocks`, by the name `doc` itself has for it, so that
    /// the INSERTs of an XREF reach its own blocks and never a namesake in the host.
    fn add_document(&mut self, doc: &CadDocument, prefix: &str) -> HashMap<SmolStr, u32> {
        // The first definition stays: a host keeps its own settings for the linetypes and the
        // layers of an XREF.
        for t in doc.line_types.iter().filter(|t| !t.elements.is_empty()) {
            let key = scoped(prefix, &t.name.to_ascii_uppercase());
            self.linetype_ids.entry(key).or_insert_with(|| {
                self.linetypes.push(LinetypeDef {
                    dashes: t.elements.iter().map(|e| e.length).collect(),
                    pattern_len: t.pattern_length,
                });
                self.linetypes.len() as u32 - 1
            });
        }
        for l in doc.layers.iter() {
            let name = scoped_layer(prefix, &l.name);
            let linetype_id = self.linetype_id(prefix, &l.line_type);
            self.layers.entry(name.clone()).or_insert_with(|| LayerDef {
                name,
                color: rgba(l.color).unwrap_or(Rgba::WHITE),
                aci: aci(l.color),
                lineweight_mm: match l.line_weight {
                    LineWeight::Value(v) => f32::from(v) / 100.0,
                    _ => DEFAULT_LINEWEIGHT_MM,
                },
                linetype: resolve_linetype(&l.line_type),
                linetype_id,
                on: !l.flags.off,
                frozen: l.flags.frozen,
            });
        }
        for s in doc.text_styles.iter() {
            let style = || TextStyleDef {
                font_file: SmolStr::new(&s.font_file),
                big_font_file: SmolStr::new(&s.big_font_file),
                width_factor: s.width_factor,
            };
            let name = scoped(prefix, &s.name);
            self.text_styles.entry(name).or_insert_with(style);
        }

        // Register every block first so nested INSERTs resolve regardless of definition order.
        let records: Vec<_> = doc
            .block_records
            .iter()
            .filter(|b| !(b.is_layout() || b.is_model_space() || b.is_paper_space()))
            .collect();
        let first = self.blocks.len();
        let block_index: HashMap<SmolStr, u32> = (records.iter().zip(first as u32..))
            .map(|(b, i)| (SmolStr::new(&b.name), i))
            .collect();
        for b in &records {
            self.blocks.push(BlockDef {
                name: scoped(prefix, &b.name),
                base_point: xy(b.base_point),
                ..BlockDef::default()
            });
            self.block_attrs.push(Vec::new());
        }
        let sort_tables = sort_tables(doc);
        for (b, idx) in records.iter().zip(first..) {
            if !b.xref_path.is_empty() && self.fill_from_xref(idx, &b.xref_path) {
                continue;
            }
            let mut translator = Translator {
                doc,
                block_index: &block_index,
                sort_tables: &sort_tables,
                prefix,
                host: self,
            };
            let (entities, attrs, has_draworder) = translator.block_entities(&b.name);
            self.blocks[idx].entities = entities;
            self.blocks[idx].has_draworder = has_draworder;
            self.block_attrs[idx] = attrs;
        }
        block_index
    }

    /// Fill block `idx` with the Model Space of the file its XREF `path` names. False leaves the
    /// block as its document has it: for a file that is missing or unreadable, which is
    /// reported, and for one that is being read already, which would never end.
    fn fill_from_xref(&mut self, idx: usize, path: &str) -> bool {
        let block = self.blocks[idx].name.clone();
        let found = (self.resolve)(path);
        let key = found.as_ref().map(|(name, _)| file_key(name));
        if key.as_ref().is_some_and(|key| self.open.contains(key)) {
            return false;
        }
        let read = found.and_then(|(name, bytes)| read_document_bytes(&name, &bytes).ok());
        let (Some(doc), Some(key)) = (read, key) else {
            let path = SmolStr::new(path);
            self.unresolved_xrefs.push(UnresolvedXref { block, path });
            return false;
        };
        self.open.insert(key.clone());
        let prefix = format!("{block}|");
        let block_index = self.add_document(&doc, &prefix);
        let sort_tables = sort_tables(&doc);
        let mut translator = Translator {
            doc: &doc,
            block_index: &block_index,
            sort_tables: &sort_tables,
            prefix: &prefix,
            host: self,
        };
        let (entities, attrs, has_draworder) = translator.block_entities(MODEL_SPACE);
        self.open.remove(&key);
        // An XREF is placed by the base point of its drawing (`$INSBASE`).
        self.blocks[idx].base_point = xy(doc.header.model_space_insertion_base);
        self.blocks[idx].entities = entities;
        self.blocks[idx].has_draworder = has_draworder;
        self.block_attrs[idx] = attrs;
        true
    }

    /// Index in `images` of the PNG or JPEG file a raster image names by `path`, kept once
    /// however many entities show it. A file that is missing, or is neither, is reported.
    fn image(&mut self, path: &str) -> Option<u32> {
        let id = (self.resolve)(path).and_then(|(name, bytes)| {
            if let Some(id) = self.images.iter().position(|i| i.name == name) {
                return Some(id);
            }
            let format = image::guess_format(&bytes).ok()?;
            let mime = match format {
                ImageFormat::Png => "image/png",
                ImageFormat::Jpeg => "image/jpeg",
                _ => return None,
            };
            // Reads the header, not the pixels.
            let reader = ImageReader::with_format(Cursor::new(&bytes[..]), format);
            let (width_px, height_px) = reader.into_dimensions().ok()?;
            self.images.push(EmbeddedImage {
                name: SmolStr::new(name),
                mime,
                bytes,
                width_px,
                height_px,
            });
            Some(self.images.len() - 1)
        });
        if id.is_none() && !self.unresolved_images.iter().any(|p| p == path) {
            self.unresolved_images.push(SmolStr::new(path));
        }
        id.map(|id| id as u32)
    }
}

/// Parse the `bytes` of a drawing named `file_name`, whose extension tells DWG from DXF.
pub fn read_document_bytes(file_name: &str, bytes: &[u8]) -> Result<CadDocument> {
    let (_, ext) = file_name.rsplit_once('.').unwrap_or_default();
    let doc = match ext.to_ascii_lowercase().as_str() {
        "dwg" => DwgReader::from_stream_with_options(
            Cursor::new(bytes),
            DwgReadOptions::default().without_roundtrip_data(),
        )
        .read(),
        "dxf" => DxfReader::from_reader(Cursor::new(bytes.to_vec())).and_then(|r| r.read()),
        _ => bail!("cannot read {file_name}: expected a .dwg or .dxf file"),
    };
    doc.map_err(|cause| anyhow!("cannot read {file_name}: {cause}"))
}

#[cfg(not(target_arch = "wasm32"))]
fn read_document(path: &Path) -> Result<CadDocument> {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    let doc = match ext.as_str() {
        "dwg" => DwgReader::from_file_with_options(
            path,
            DwgReadOptions::default().without_roundtrip_data(),
        )
        .and_then(|mut reader| reader.read()),
        "dxf" => DxfReader::from_file(path).and_then(|reader| reader.read()),
        _ => bail!(
            "cannot read {}: expected a .dwg or .dxf file",
            path.display()
        ),
    };
    doc.map_err(|cause| anyhow!("cannot read {}: {cause}", path.display()))
}

// ── Styles ──────────────────────────────────────────────────────────────────

fn rgba(color: Color) -> Option<Rgba> {
    color.rgb().map(|(r, g, b)| Rgba::rgb(r, g, b))
}

/// The AutoCAD Color Index of an indexed color; `None` for TrueColor, ByLayer, and ByBlock.
fn aci(color: Color) -> Option<u8> {
    match color {
        Color::Index(index @ 1..=255) => Some(index),
        _ => None,
    }
}

/// Layer `0` of an XREF is the host's: what is drawn on it takes the layer of the INSERT.
fn scoped_layer(prefix: &str, name: &str) -> SmolStr {
    scoped(if name == "0" { "" } else { prefix }, name)
}

fn resolve_linetype(name: &str) -> ResolvedLineType {
    let name = name.to_ascii_uppercase();
    [
        ("DASHDOT", ResolvedLineType::DashDot),
        ("CENTER", ResolvedLineType::Center),
        ("HIDDEN", ResolvedLineType::Hidden),
        ("DASH", ResolvedLineType::Dashed),
        ("DOT", ResolvedLineType::Dot),
    ]
    .into_iter()
    .find_map(|(key, kind)| name.contains(key).then_some(kind))
    .unwrap_or_default()
}

// ── Entities ────────────────────────────────────────────────────────────────

struct RawAttr {
    /// Index of the owning `INSERT` in its space's `entities`, or `None` when the block is absent.
    entity_idx: Option<usize>,
    block_name: SmolStr,
    style: RawStyle,
    handle: u64,
    pos: Point,
    values: Vec<(SmolStr, SmolStr)>,
}

#[allow(clippy::too_many_arguments)]
fn collect_attrs(
    drawing: &Drawing,
    block_attrs: &[Vec<RawAttr>],
    layout: &str,
    entities: &[CadEntity],
    direct: &[RawAttr],
    xform: Affine2d,
    parent: Option<&EffectiveStyle>,
    ancestors: &mut Vec<u32>,
    out: &mut Vec<AttrInstance>,
) {
    for raw in direct.iter().filter(|r| r.entity_idx.is_none()) {
        out.push(AttrInstance {
            layout: SmolStr::new(layout),
            block_name: raw.block_name.clone(),
            layer: resolve_effective_style(drawing, &raw.style, parent).layer,
            handle: raw.handle,
            pos: xform.apply(raw.pos),
            values: raw.values.clone(),
        });
    }
    for (idx, entity) in entities.iter().enumerate() {
        let own = direct.iter().find(|r| r.entity_idx == Some(idx));
        let Some(grid) = InsertGrid::new(&entity.kind, &drawing.blocks, xform) else {
            continue;
        };
        let style = resolve_effective_style(drawing, &entity.style, parent);
        let block = &drawing.blocks[grid.block_idx as usize];
        let descend = entity.visible && !ancestors.contains(&grid.block_idx);
        if descend {
            ancestors.push(grid.block_idx);
        }
        let nested = &block_attrs[grid.block_idx as usize];
        for row in 0..grid.rows {
            for col in 0..grid.cols {
                let cell_xform = grid.cell_xform(col, row);
                if let Some(raw) = own {
                    out.push(AttrInstance {
                        layout: SmolStr::new(layout),
                        block_name: raw.block_name.clone(),
                        layer: style.layer.clone(),
                        handle: raw.handle,
                        pos: cell_xform.apply(block.base_point),
                        values: raw.values.clone(),
                    });
                }
                if descend {
                    collect_attrs(
                        drawing,
                        block_attrs,
                        layout,
                        &block.entities,
                        nested,
                        cell_xform,
                        Some(&style),
                        ancestors,
                        out,
                    );
                }
            }
        }
        if descend {
            ancestors.pop();
        }
    }
}

/// Most cells a table may have and still be read.
const MAX_TABLE_CELLS: usize = 20_000;

/// The native `ACAD_TABLE`s among the entities of the space `layout`: their cell text and merges.
fn native_tables<'e>(
    layout: &str,
    source: impl Iterator<Item = &'e EntityType>,
    out: &mut Vec<NativeTable>,
) {
    for e in source {
        let EntityType::Table(t) = e else { continue };
        let (rows, cols) = (t.rows.len(), t.columns.len());
        if rows == 0 || cols == 0 || rows * cols > MAX_TABLE_CELLS {
            continue;
        }
        // A merge that overlaps one already kept is dropped; `covered` marks all but its anchor.
        let mut merged = vec![false; rows * cols];
        let mut covered = vec![false; rows * cols];
        let mut merges = Vec::new();
        for r in t.canonical_merged_ranges() {
            let cells = || {
                (r.top_row..=r.bottom_row)
                    .flat_map(move |row| (r.left_col..=r.right_col).map(move |col| (row, col)))
            };
            let valid = r.top_row <= r.bottom_row
                && r.left_col <= r.right_col
                && r.bottom_row < rows
                && r.right_col < cols
                && (r.top_row, r.left_col) != (r.bottom_row, r.right_col);
            if !valid || cells().any(|(row, col)| merged[row * cols + col]) {
                continue;
            }
            for (row, col) in cells() {
                merged[row * cols + col] = true;
                covered[row * cols + col] = (row, col) != (r.top_row, r.left_col);
            }
            merges.push(TableMerge {
                top_row: r.top_row,
                left_col: r.left_col,
                bottom_row: r.bottom_row,
                right_col: r.right_col,
            });
        }
        let mut cells = Vec::new();
        for (row, table_row) in t.rows.iter().enumerate() {
            for (col, cell) in table_row.cells.iter().take(cols).enumerate() {
                let lines = cell.contents.iter().map(|c| {
                    let plain = parse_mtext(c.value.display(), true).to_plain_text();
                    plain.trim().to_owned()
                });
                let lines: Vec<String> = lines.filter(|line| !line.is_empty()).collect();
                if !lines.is_empty() && !covered[row * cols + col] {
                    let text = lines.join("\n");
                    cells.push(TableCell { row, col, text });
                }
            }
        }
        out.push(NativeTable {
            layout: SmolStr::new(layout),
            handle: t.common.handle.value(),
            bbox: table_bounds(t),
            rows,
            cols,
            cells,
            merges,
        });
    }
}

/// The extent of a table from its top-left insertion point: its columns along the horizontal
/// direction, its rows below. Always finite.
fn table_bounds(t: &Table) -> Aabb {
    let dir = xy(t.horizontal_direction);
    let len = dir.x.hypot(dir.y);
    let (ux, uy) = if len > 0.0 && len.is_finite() {
        (dir.x / len, dir.y / len)
    } else {
        (1.0, 0.0)
    };
    let (w, h) = (t.total_width(), t.total_height());
    let origin = xy(t.insertion_point);
    let m = ocs(t.normal, t.insertion_point.z);
    let corner = |along: f64, down: f64| {
        m.apply(Point::new(
            origin.x + ux * along + uy * down,
            origin.y + uy * along - ux * down,
        ))
    };
    let corners = [
        corner(0.0, 0.0),
        corner(w, 0.0),
        corner(w, h),
        corner(0.0, h),
    ];
    let finite = corners.iter().all(|p| p.x.is_finite() && p.y.is_finite());
    Aabb::from_points(corners)
        .filter(|_| finite)
        .unwrap_or(Aabb::new(0.0, 0.0, 0.0, 0.0))
}

const MODEL_SPACE: &str = "*Model_Space";

/// The `SORTENTSTABLE` of each block record of `doc` that has one; none unless `$SORTENTS`
/// (bits 4 and 16) has the drawing regenerated or plotted in their order.
fn sort_tables(doc: &CadDocument) -> HashMap<Handle, &SortEntitiesTable> {
    let is_sorted = doc.header.sort_entities & (4 | 16) != 0;
    let tables = doc.objects.values().filter_map(|o| match o {
        ObjectType::SortEntitiesTable(t) if is_sorted => Some((t.block_owner_handle, t)),
        _ => None,
    });
    tables.collect()
}

struct Translator<'a, 'r> {
    doc: &'a CadDocument,
    /// Index in `Host::blocks` of each block of `doc`.
    block_index: &'a HashMap<SmolStr, u32>,
    /// [`sort_tables`] of `doc`.
    sort_tables: &'a HashMap<Handle, &'a SortEntitiesTable>,
    /// `"{xref}|"` for the document of an XREF; empty for the drawing's own.
    prefix: &'a str,
    host: &'a mut Host<'r>,
}

impl Translator<'_, '_> {
    /// The entities of the block `name` in the order they are drawn, and whether a
    /// `SORTENTSTABLE` set it: each by its sort handle, which is its own handle unless the table
    /// gives it another, and those of one sort handle as the file has them. The order is set
    /// before the entities are translated, so every INSERT keeps its attributes.
    fn block_entities(&mut self, name: &str) -> (Vec<CadEntity>, Vec<RawAttr>, bool) {
        let doc = self.doc;
        let mut source: Vec<&EntityType> = doc.entities_in_block(name).collect();
        let record = doc.block_records.get(name);
        let table = record.and_then(|record| self.sort_tables.get(&record.handle).copied());
        if let Some(table) = table {
            source.sort_by_key(|e| table.effective_sort_handle(e.common().handle).value());
        }
        let (entities, attrs) = self.entities(source.into_iter());
        (entities, attrs, table.is_some())
    }

    fn entities<'e>(
        &mut self,
        source: impl Iterator<Item = &'e EntityType>,
    ) -> (Vec<CadEntity>, Vec<RawAttr>) {
        let mut out = Vec::new();
        let mut attrs = Vec::new();
        for e in source {
            let entity_idx = match self.kind(e) {
                Some(kind) => {
                    let idx = out.len();
                    out.push(CadEntity {
                        handle: e.common().handle.value(),
                        style: self.style(e.common()),
                        visible: !e.common().invisible,
                        kind,
                    });
                    Some(idx)
                }
                None => {
                    let skipped = self.host.skipped.entry(e.entity_type().into());
                    *skipped.or_insert(0) += 1;
                    None
                }
            };
            // Attribute values hang off their INSERT, outside the entity stream.
            let EntityType::Insert(i) = e else { continue };
            out.extend(i.attributes.iter().map(|a| CadEntity {
                handle: a.common.handle.value(),
                style: self.style(&a.common),
                visible: !a.common.invisible && !a.flags.invisible,
                kind: self.styled(attribute_kind(a), &a.text_style),
            }));
            if !i.attributes.is_empty() {
                attrs.push(RawAttr {
                    entity_idx,
                    block_name: SmolStr::new(&i.block_name),
                    style: self.style(&i.common),
                    handle: i.common.handle.value(),
                    pos: ocs(i.normal, i.insert_point.z).apply(xy(i.insert_point)),
                    values: i
                        .attributes
                        .iter()
                        .map(|a| {
                            (
                                SmolStr::new(&a.tag),
                                SmolStr::new(decode_cad_text(&a.value)),
                            )
                        })
                        .collect(),
                });
            }
        }
        (out, attrs)
    }

    /// A Model Space window of a layout. `None` for the layout's own camera (`id == 1`) and for
    /// a window without a size. One that is off, or does not look straight down, keeps its frame
    /// and shows no Model Space.
    fn viewport(
        &self,
        vp: &Viewport,
        layer_names: &BTreeMap<Handle, SmolStr>,
    ) -> Option<LayoutViewport> {
        let is_positive = |v: f64| v.is_finite() && v > 0.0;
        let is_finite = |p: Point| p.x.is_finite() && p.y.is_finite();
        let center = xy(vp.center);
        if vp.id < 2 || !is_positive(vp.width) || !is_positive(vp.height) || !is_finite(center) {
            return None;
        }
        let (half_w, half_h) = (vp.width / 2.0, vp.height / 2.0);
        let (view_center, target, dir) =
            (xy(vp.view_center), xy(vp.view_target), vp.view_direction);
        let is_plan = dir.z > 0.0
            && dir.x.hypot(dir.y) <= 1e-3 * dir.z
            && is_positive(vp.view_height)
            && is_finite(view_center)
            && is_finite(target)
            && vp.twist_angle.is_finite();
        let scale = vp.height / vp.view_height;
        Some(LayoutViewport {
            handle: vp.common.handle.value(),
            style: self.style(&vp.common),
            visible: !vp.common.invisible,
            clip_rect: Aabb::new(
                center.x - half_w,
                center.y - half_h,
                center.x + half_w,
                center.y + half_h,
            ),
            // WCS to DCS (about the target, twisted), then DCS to the paper.
            model_to_paper: Affine2d::from_insert(Point::ZERO, target, 1.0, 1.0, vp.twist_angle)
                .then(Affine2d::from_insert(
                    center,
                    view_center,
                    scale,
                    scale,
                    0.0,
                )),
            frozen_layers: vp
                .frozen_layers
                .iter()
                .filter_map(|handle| layer_names.get(handle).cloned())
                .collect(),
            // Group 68 is 0 for a viewport that is off; -1 is one that is on and off screen.
            active: !vp.status.is_off && vp.dxf_status != Some(0) && is_plan,
        })
    }

    /// `ByLayer` / `ByBlock` stay symbolic; `spatial::resolve_effective_style` inherits them.
    fn style(&self, common: &EntityCommon) -> RawStyle {
        // Layer references are case-insensitive in CAD; `Drawing::layers` keys are not.
        let layer = self
            .doc
            .layers
            .get(&common.layer)
            .map_or(common.layer.as_str(), |l| l.name.as_str());
        let (linetype, linetype_id) = match common.linetype.as_str() {
            "" => (LineTypeSpec::ByLayer, None),
            name if name.eq_ignore_ascii_case("ByLayer") => (LineTypeSpec::ByLayer, None),
            name if name.eq_ignore_ascii_case("ByBlock") => (LineTypeSpec::ByBlock, None),
            name => (
                LineTypeSpec::Resolved(resolve_linetype(name)),
                self.host.linetype_id(self.prefix, name),
            ),
        };
        RawStyle {
            layer: scoped_layer(self.prefix, layer),
            color: match common.color {
                Color::ByBlock => ColorSpec::ByBlock,
                color => rgba(color).map_or(ColorSpec::ByLayer, ColorSpec::Fixed),
            },
            aci: aci(common.color),
            lineweight: match common.line_weight {
                LineWeight::ByLayer => LineWeightSpec::ByLayer,
                LineWeight::ByBlock => LineWeightSpec::ByBlock,
                LineWeight::Default => LineWeightSpec::Default,
                LineWeight::Value(v) => LineWeightSpec::Mm(f32::from(v) / 100.0),
            },
            linetype,
            linetype_id,
            linetype_scale: effective_ltscale(self.host.ltscale, common.linetype_scale),
        }
    }

    /// `text` under the text style `name`, when the document has it.
    fn styled(&self, mut text: EntityKind, name: &str) -> EntityKind {
        let style = self.doc.text_styles.get(name);
        if let (EntityKind::Text { text_style, .. }, Some(style)) = (&mut text, style) {
            *text_style = Some(scoped(self.prefix, &style.name));
        }
        text
    }

    /// A raster image whose PNG or JPEG file is found. Any other is reported by its path.
    fn image_kind(&mut self, img: &RasterImage) -> Option<EntityKind> {
        let def = img.definition_handle.and_then(|h| self.doc.objects.get(&h));
        let path = match def {
            Some(ObjectType::ImageDefinition(def)) if !def.file_name.is_empty() => &def.file_name,
            _ => &img.file_path,
        };
        let image_id = self.host.image(path)?;
        let (origin, u, v) = (xy(img.insertion_point), xy(img.u_vector), xy(img.v_vector));
        // The clip boundary is in pixels from the center of the top-left one, rows running down.
        let to_model = |p: Vector2| {
            let (along, up) = (p.x + 0.5, img.size.y - 0.5 - p.y);
            Point::new(
                origin.x + u.x * along + v.x * up,
                origin.y + u.y * along + v.y * up,
            )
        };
        let boundary = &img.clip_boundary;
        let clip = match boundary.vertices[..] {
            _ if !img.clipping_enabled => None,
            [a, b] if boundary.clip_type == ClipType::Rectangular => Some(rect_corners(a, b)),
            [_, _, _, ..] => Some(open_ring(boundary.vertices.clone())),
            _ => None,
        };
        Some(EntityKind::RasterImage {
            origin,
            u_vec: u,
            v_vec: v,
            size_px: (img.size.x.round() as u32, img.size.y.round() as u32),
            clip: clip.map(|corners| corners.into_iter().map(to_model).collect()),
            image_id,
        })
    }

    /// `None` for unsupported types, INSERTs whose block definition is absent, and raster images
    /// whose file is.
    fn kind(&mut self, e: &EntityType) -> Option<EntityKind> {
        Some(match e {
            EntityType::Line(l) => EntityKind::Line {
                a: xy(l.start),
                b: xy(l.end),
            },
            EntityType::LwPolyline(p) => {
                let m = ocs(p.normal, p.elevation);
                // A tilted polyline is flattened, which leaves its vertices without their widths.
                let has_widths = is_conformal(m)
                    && (p.vertices.iter()).any(|v| v.start_width > 0.0 || v.end_width > 0.0);
                let widths = p.vertices.iter().map(|v| (v.start_width, v.end_width));
                EntityKind::Polyline {
                    verts: map_vertices(
                        m,
                        p.vertices.iter().map(|v| (xy2(v.location), v.bulge)),
                        p.is_closed,
                    ),
                    closed: p.is_closed,
                    plinegen: p.plinegen,
                    constant_width: p.constant_width,
                    widths: if has_widths {
                        widths.collect()
                    } else {
                        Box::default()
                    },
                }
            }
            // Spline-fit polylines also carry their undrawn control frame.
            EntityType::Polyline2D(p) => EntityKind::polyline(
                map_vertices(
                    ocs(p.normal, p.elevation),
                    p.vertices
                        .iter()
                        .filter(|v| !is_spline_frame(i32::from(v.flags.bits())))
                        .map(|v| (xy(v.location), v.bulge)),
                    p.is_closed(),
                ),
                p.is_closed(),
            ),
            EntityType::Polyline(p) => EntityKind::polyline(
                p.vertices
                    .iter()
                    .filter(|v| !is_spline_frame(i32::from(v.flags.bits())))
                    .map(|v| (xy(v.location), 0.0))
                    .collect::<Vec<_>>(),
                p.is_closed(),
            ),
            EntityType::Polyline3D(p) => EntityKind::polyline(
                p.vertices
                    .iter()
                    .filter(|v| !is_spline_frame(v.flags))
                    .map(|v| (xy(v.position), 0.0))
                    .collect::<Vec<_>>(),
                p.is_closed(),
            ),
            EntityType::Circle(c) => {
                let m = ocs(c.normal, c.center.z);
                let center = m.apply(xy(c.center));
                if is_conformal(m) {
                    EntityKind::Circle {
                        center,
                        radius: c.radius,
                    }
                } else {
                    tilted_circle(m, center, c.radius, 0.0, TAU)
                }
            }
            EntityType::Arc(a) => {
                let m = ocs(a.normal, a.center.z);
                let center = m.apply(xy(a.center));
                let (start, end) = ccw_range(a.start_angle, a.end_angle);
                if is_conformal(m) {
                    let (start, end) = map_angles(m, start, end);
                    let (start_rad, end_rad) = ascending(start, end);
                    EntityKind::Arc {
                        center,
                        radius: a.radius,
                        start_rad,
                        end_rad,
                    }
                } else {
                    tilted_circle(m, center, a.radius, start, end)
                }
            }
            EntityType::Ellipse(e) => {
                let minor = e.normal.normalize().cross(&e.major_axis) * e.minor_axis_ratio;
                let (start, end) = ccw_range(e.start_parameter, e.end_parameter);
                let conic = Conic::new(xy(e.major_axis), xy(minor), start, end);
                conic.into_ellipse(xy(e.center))
            }
            EntityType::Spline(s) => spline_kind(s),
            EntityType::Hatch(h) => hatch_kind(h),
            EntityType::Text(t) => self.styled(text_kind(t), &t.style),
            EntityType::MText(t) => self.styled(mtext_kind(t), &t.style),
            EntityType::Wipeout(w) => wipeout_kind(w),
            EntityType::RasterImage(img) => self.image_kind(img)?,
            EntityType::Insert(i) => self.insert_kind(i)?,
            // The anonymous `*D` block holds the drawn dimension in its owner's coordinates.
            EntityType::Dimension(d) => self
                .non_empty_block_at(&d.base().block_name, Point::ZERO, 0.0, Affine2d::IDENTITY)
                .or_else(|| self.dimension_text(d.base()))?,
            EntityType::Table(t) => {
                let dir = t.horizontal_direction;
                let m = ocs(t.normal, t.insertion_point.z);
                // DWG references the anonymous `*T` block by handle only.
                let name = self
                    .doc
                    .block_records
                    .iter()
                    .find(|b| Some(b.handle) == t.block_record_handle)
                    .map_or(&t.block_name, |b| &b.name);
                self.block_at(name, xy(t.insertion_point), dir.y.atan2(dir.x), m)?
            }
            EntityType::Leader(l) if l.vertices.len() >= 2 => self.leader_kind(l),
            EntityType::MultiLeader(m) if m.context.has_text_contents => EntityKind::Text {
                pos: xy(m.context.text_location),
                height: m.context.text_height,
                rotation: m.context.text_rotation,
                align: TextAlign {
                    h_align: 0,
                    v_align: 3,
                },
                content: SmolStr::new(parse_mtext(&m.context.text_string, true).to_plain_text()),
                is_mtext: true,
                text_style: None,
            },
            // A filled face. Corners are stored in bow-tie order.
            EntityType::Solid(s) => EntityKind::Hatch {
                style: HatchStyle::Ignore,
                loops: vec![HatchLoop {
                    is_external: true,
                    is_outermost: true,
                    polyline: Some(face_outline(
                        ocs(s.normal, s.first_corner.z),
                        vec![
                            s.first_corner,
                            s.second_corner,
                            s.fourth_corner,
                            s.third_corner,
                        ],
                    )),
                    edges: Vec::new().into(),
                    closed: true,
                }]
                .into(),
                solid: true,
                pattern: SmolStr::new_static("SOLID"),
                acadrust_area: None,
                pattern_lines: Box::default(),
                ocs: Affine2d::IDENTITY,
            },
            // One outline per face keeps one entity per handle; hidden edges are drawn too.
            EntityType::Face3D(f) => EntityKind::polyline(
                face_outline(
                    Affine2d::IDENTITY,
                    vec![
                        f.first_corner,
                        f.second_corner,
                        f.third_corner,
                        f.fourth_corner,
                    ],
                ),
                true,
            ),
            _ => return None,
        })
    }

    fn block_idx(&self, name: &str) -> Option<u32> {
        let block = self.doc.block_records.get(name)?;
        self.block_index.get(block.name.as_str()).copied()
    }

    fn non_empty_block_at(
        &self,
        name: &str,
        origin: Point,
        rotation: f64,
        ocs: Affine2d,
    ) -> Option<EntityKind> {
        let block = self.doc.block_records.get(name)?;
        self.doc.entities_in_block(&block.name).next()?;
        self.block_at(&block.name, origin, rotation, ocs)
    }

    /// A single unscaled placement of the block `name`.
    fn block_at(
        &self,
        name: &str,
        origin: Point,
        rotation: f64,
        ocs: Affine2d,
    ) -> Option<EntityKind> {
        Some(EntityKind::Insert {
            block_idx: self.block_idx(name)?,
            origin,
            sx: 1.0,
            sy: 1.0,
            rotation,
            ocs,
            cols: 1,
            rows: 1,
            col_spacing: 0.0,
            row_spacing: 0.0,
        })
    }

    /// Text of a dimension saved without a populated `*D` block.
    fn dimension_text(&self, d: &DimensionBase) -> Option<EntityKind> {
        let measured = if d.is_angular() {
            format!("{:.2}°", d.actual_measurement.to_degrees())
        } else {
            format!("{:.2}", d.actual_measurement)
        };
        let content = match d.text.as_str() {
            "" => measured,
            // `<>` stands for the measured value.
            text => parse_mtext(&text.replace("<>", &measured), true).to_plain_text(),
        };
        Some(EntityKind::Text {
            pos: xy(d.text_middle_point),
            height: self.dim_size(&d.style_name, |s| s.dimtxt),
            rotation: d.text_rotation,
            align: TextAlign {
                h_align: 1,
                v_align: 2,
            },
            content: SmolStr::new(content),
            is_mtext: true,
            text_style: None,
        })
    }

    /// DXF lists the horizontal hook in front of the text as a vertex; DWG leaves it to be derived.
    fn leader_kind(&self, l: &Leader) -> EntityKind {
        let mut verts: Vec<_> = l.vertices.iter().map(|v| (xy(*v), 0.0)).collect();
        let last = verts.len() - 1;
        let (from, end, x) = (verts[last - 1].0, verts[last].0, xy(l.horizontal_direction));
        let (dx, dy) = (end.x - from.x, end.y - from.y);
        let is_hook_stored = (dx * x.y - dy * x.x).abs() <= 1e-6 * dx.hypot(dy);
        if l.hookline_enabled && !is_hook_stored {
            let size = self.dim_size(&l.dimension_style, |s| s.dimasz);
            let len = match l.hookline_direction {
                HooklineDirection::Same => size,
                HooklineDirection::Opposite => -size,
            };
            let hook = Point::new(end.x + x.x * len, end.y + x.y * len);
            verts.insert(last, (hook, 0.0));
        }
        EntityKind::polyline(verts, false)
    }

    /// A dimension style length at drawing scale; a scale of 0 marks annotative styles.
    fn dim_size(&self, style: &str, size: fn(&DimStyle) -> f64) -> f64 {
        self.doc.dim_styles.get(style).map_or(2.5, |s| {
            size(s) * if s.dimscale > 0.0 { s.dimscale } else { 1.0 }
        })
    }

    fn insert_kind(&self, i: &Insert) -> Option<EntityKind> {
        Some(EntityKind::Insert {
            block_idx: self.block_idx(&i.block_name)?,
            origin: xy(i.insert_point),
            sx: i.x_scale(),
            sy: i.y_scale(),
            rotation: i.rotation,
            ocs: ocs(i.normal, i.insert_point.z),
            cols: i.column_count.max(1),
            rows: i.row_count.max(1),
            col_spacing: i.column_spacing,
            row_spacing: i.row_spacing,
        })
    }
}

fn is_spline_frame(vertex_flags: i32) -> bool {
    vertex_flags & 16 != 0
}

/// Plan outline of a face of three or four corners; a triangle repeats its last corner.
fn face_outline(m: Affine2d, mut corners: Vec<Vector3>) -> Box<[(Point, f64)]> {
    corners.dedup();
    map_vertices(m, corners.into_iter().map(|c| (xy(c), 0.0)), true)
}

/// The text of a `TEXT` or `ATTRIB` with AutoCAD's control codes decoded: `%%c` Ø, `%%d` °,
/// `%%p` ±, `%%%` %, `%%nnn` the printable ASCII character `nnn`, and `\U+XXXX` the Unicode
/// one. The under- and overline toggles `%%u` and `%%o` are dropped. Anything else stays as it
/// is, a backslash too: `D:\proj\plan.dwg` is a path here, not MTEXT formatting. MTEXT,
/// dimensions, and multileaders are decoded by `parse_mtext` instead, never by both.
pub fn decode_cad_text(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut rest = raw;
    while let Some(first) = rest.chars().next() {
        // The decoded character, or none for a toggle, and the bytes of its code.
        let percent = rest.strip_prefix("%%").and_then(|code| {
            Some(match code.bytes().next()? {
                b'c' | b'C' => (Some('Ø'), 3),
                b'd' | b'D' => (Some('°'), 3),
                b'p' | b'P' => (Some('±'), 3),
                b'%' => (Some('%'), 3),
                b'u' | b'U' | b'o' | b'O' => (None, 3),
                _ => {
                    let digits = code.get(..3)?;
                    let is_number = digits.bytes().all(|b| b.is_ascii_digit());
                    let ascii = digits.parse::<u8>().ok().filter(|_| is_number)?;
                    let printable = (32..=126).contains(&ascii).then_some(ascii)?;
                    (Some(char::from(printable)), 5)
                }
            })
        });
        let code = percent.or_else(|| {
            let hex = rest.strip_prefix("\\U+")?.get(..4)?;
            let is_hex = hex.bytes().all(|b| b.is_ascii_hexdigit());
            let scalar = u32::from_str_radix(hex, 16).ok().filter(|_| is_hex)?;
            Some((Some(char::from_u32(scalar)?), 7))
        });
        let (decoded, len) = code.unwrap_or((Some(first), first.len_utf8()));
        out.extend(decoded);
        rest = &rest[len..];
    }
    out
}

fn text_kind(t: &Text) -> EntityKind {
    use TextHorizontalAlignment as H;
    use TextVerticalAlignment as V;
    let h_align = match t.horizontal_alignment {
        H::Left | H::Aligned | H::Fit => 0,
        H::Center | H::Middle => 1,
        H::Right => 2,
    };
    let v_align = match t.vertical_alignment {
        V::Baseline if t.horizontal_alignment == H::Middle => 2,
        V::Baseline => 0,
        V::Bottom => 1,
        V::Middle => 2,
        V::Top => 3,
    };
    // Aligned/Fit keep the first point as their baseline start; every other
    // non-default justification is anchored at the second alignment point.
    let anchor = if (h_align, v_align) == (0, 0) {
        t.insertion_point
    } else {
        t.alignment_point.unwrap_or(t.insertion_point)
    };
    let m = ocs(t.normal, anchor.z);
    let (sin, cos) = t.rotation.sin_cos();
    text_entity(
        m.apply(xy(anchor)),
        t.height,
        linear(m, Point::new(cos, sin)),
        det(m) < 0.0,
        TextAlign { h_align, v_align },
        SmolStr::new(decode_cad_text(&t.value)),
        false,
    )
}

/// ATTRIB is justified exactly like TEXT.
fn attribute_kind(a: &AttributeEntity) -> EntityKind {
    use HorizontalAlignment as H;
    use VerticalAlignment as V;
    text_kind(&Text {
        value: a.value.clone(),
        insertion_point: a.insertion_point,
        alignment_point: Some(a.alignment_point),
        height: a.height,
        rotation: a.rotation,
        normal: a.normal,
        horizontal_alignment: match a.horizontal_alignment {
            H::Left => TextHorizontalAlignment::Left,
            H::Center => TextHorizontalAlignment::Center,
            H::Right => TextHorizontalAlignment::Right,
            H::Aligned => TextHorizontalAlignment::Aligned,
            H::Middle => TextHorizontalAlignment::Middle,
            H::Fit => TextHorizontalAlignment::Fit,
        },
        vertical_alignment: match a.vertical_alignment {
            V::Baseline => TextVerticalAlignment::Baseline,
            V::Bottom => TextVerticalAlignment::Bottom,
            V::Middle => TextVerticalAlignment::Middle,
            V::Top => TextVerticalAlignment::Top,
        },
        ..Text::new()
    })
}

fn mtext_kind(t: &MText) -> EntityKind {
    use AttachmentPoint as A;
    let (h_align, v_align) = match t.attachment_point {
        A::TopLeft => (0, 3),
        A::TopCenter => (1, 3),
        A::TopRight => (2, 3),
        A::MiddleLeft => (0, 2),
        A::MiddleCenter => (1, 2),
        A::MiddleRight => (2, 2),
        A::BottomLeft => (0, 1),
        A::BottomCenter => (1, 1),
        A::BottomRight => (2, 1),
    };
    // MTEXT position and rotation are already in WCS.
    let (sin, cos) = t.rotation.sin_cos();
    text_entity(
        xy(t.insertion_point),
        t.height,
        Point::new(cos, sin),
        t.normal.z < 0.0,
        TextAlign { h_align, v_align },
        SmolStr::new(parse_mtext(&t.value, true).to_plain_text()),
        true,
    )
}

/// Text seen from behind (`mirrored`) runs backwards from its anchor. Turning the baseline around and
/// swapping left/right keeps the exact text box while the content stays readable.
fn text_entity(
    pos: Point,
    height: f64,
    dir: Point,
    mirrored: bool,
    mut align: TextAlign,
    content: SmolStr,
    is_mtext: bool,
) -> EntityKind {
    let rotation = if mirrored {
        align.h_align = 2 - align.h_align;
        (-dir.y).atan2(-dir.x)
    } else {
        dir.y.atan2(dir.x)
    };
    EntityKind::Text {
        pos,
        height,
        rotation,
        align,
        content,
        is_mtext,
        text_style: None,
    }
}

/// The four corners of the rectangle a clip boundary stores as two opposite ones.
fn rect_corners(a: Vector2, b: Vector2) -> Vec<Vector2> {
    vec![a, Vector2::new(b.x, a.y), b, Vector2::new(a.x, b.y)]
}

/// A polygon without the first corner that DXF, unlike DWG, repeats at its end.
fn open_ring(mut corners: Vec<Vector2>) -> Vec<Vector2> {
    if corners.len() > 1 && corners.first() == corners.last() {
        corners.pop();
    }
    corners
}

/// The masked polygon of a wipeout.
fn wipeout_kind(w: &Wipeout) -> EntityKind {
    let corners = match w.clip_boundary_vertices[..] {
        [a, b] if w.clip_type == WipeoutClipType::Rectangular => rect_corners(a, b),
        _ => open_ring(w.clip_boundary_vertices.clone()),
    };
    let mask = Wipeout {
        clip_boundary_vertices: corners,
        ..w.clone()
    };
    EntityKind::Wipeout {
        boundary: (mask.world_boundary_vertices().into_iter())
            .map(xy)
            .collect(),
    }
}

fn hatch_kind(h: &Hatch) -> EntityKind {
    let m = ocs(h.normal, h.elevation);
    EntityKind::Hatch {
        style: match h.style {
            HatchStyleType::Normal => HatchStyle::Normal,
            HatchStyleType::Outer => HatchStyle::Outer,
            HatchStyleType::Ignore => HatchStyle::Ignore,
        },
        loops: h.paths.iter().map(|p| hatch_loop(p, m)).collect(),
        solid: h.is_solid,
        pattern: SmolStr::new(&h.pattern.name),
        acadrust_area: h.area(),
        // DXF and DWG store the lines with the angle and the scale of the hatch applied.
        pattern_lines: (h.pattern.lines.iter().filter(|_| !h.is_solid))
            .map(|l| HatchPatternLineDef {
                angle_rad: l.angle,
                base: xy2(l.base_point),
                offset: xy2(l.offset),
                dashes: l.dash_lengths.as_slice().into(),
            })
            .collect(),
        ocs: m,
    }
}

/// Edges keep their traversal direction: `end - start` is the signed sweep (negative when `!ccw`).
fn hatch_loop(path: &BoundaryPath, m: Affine2d) -> HatchLoop {
    let mut closed = !path.flags.is_not_closed();
    let mut polyline = None;
    let mut edges = Vec::new();
    for edge in &path.edges {
        match edge {
            BoundaryEdge::Polyline(p) => {
                closed = p.is_closed;
                let verts = p.vertices.iter().map(|v| (xy(*v), v.z));
                polyline = Some(map_vertices(m, verts, p.is_closed));
            }
            BoundaryEdge::Line(l) => edges.push(HatchEdge::Line {
                a: m.apply(xy2(l.start)),
                b: m.apply(xy2(l.end)),
            }),
            BoundaryEdge::CircularArc(a) => {
                let center = m.apply(xy2(a.center));
                let (start, end) = edge_range(a.start_angle, a.end_angle, a.counter_clockwise);
                edges.push(if is_conformal(m) {
                    let (start_rad, end_rad) = map_angles(m, start, end);
                    HatchEdge::Arc {
                        center,
                        radius: a.radius,
                        start_rad,
                        end_rad,
                        ccw: end_rad > start_rad,
                    }
                } else {
                    let u = linear(m, Point::new(a.radius, 0.0));
                    let v = linear(m, Point::new(0.0, a.radius));
                    Conic::new(u, v, start, end).into_edge(center)
                });
            }
            BoundaryEdge::EllipticArc(e) => {
                let major = xy2(e.major_axis_endpoint);
                let k = e.minor_axis_ratio;
                let (start, end) = edge_range(e.start_angle, e.end_angle, e.counter_clockwise);
                let u = linear(m, major);
                let v = linear(m, Point::new(-major.y * k, major.x * k));
                let conic = Conic::new(u, v, start, end);
                edges.push(conic.into_edge(m.apply(xy2(e.center))));
            }
            BoundaryEdge::Spline(s) => {
                let points = if s.control_points.len() >= 2 {
                    // Hatch spline control points carry their weight in `z`.
                    let poles: Vec<_> = s
                        .control_points
                        .iter()
                        .map(|p| homogeneous(*p, if s.rational { p.z } else { 1.0 }))
                        .collect();
                    sample_nurbs(s.degree, &poles, &s.knots)
                } else {
                    let lift = |v: Vector2| Vector3::new(v.x, v.y, 0.0);
                    let fit: Vec<_> = s.fit_points.iter().map(|p| lift(*p)).collect();
                    sample_fit_points(&fit, lift(s.start_tangent), lift(s.end_tangent), 0)
                };
                edges.push(HatchEdge::Spline {
                    points: points.into_iter().map(|p| m.apply(p)).collect(),
                });
            }
        }
    }
    HatchLoop {
        is_external: path.flags.is_external(),
        is_outermost: path.flags.is_outermost(),
        polyline,
        edges: edges.into(),
        closed,
    }
}

// ── OCS projection ──────────────────────────────────────────────────────────

pub(crate) fn xy(v: Vector3) -> Point {
    Point::new(v.x, v.y)
}

fn xy2(v: Vector2) -> Point {
    Point::new(v.x, v.y)
}

/// OCS → WCS plan projection by the DXF Arbitrary Axis Algorithm for geometry at `elevation`.
/// The determinant of the linear part equals the unit normal's `z`.
pub(crate) fn ocs(normal: Vector3, elevation: f64) -> Affine2d {
    // An all-zero extrusion means "not set", i.e. the default +Z.
    if normal.x.abs() < 1e-9 && normal.y.abs() < 1e-9 && normal.z >= 0.0 {
        return Affine2d::IDENTITY;
    }
    let axes = Matrix3::arbitrary_axis(normal);
    let (ax, ay) = (axes * Vector3::UNIT_X, axes * Vector3::UNIT_Y);
    let shift = normal.normalize() * elevation;
    Affine2d {
        a: ax.x,
        b: ay.x,
        c: ax.y,
        d: ay.y,
        tx: shift.x,
        ty: shift.y,
    }
}

fn det(m: Affine2d) -> f64 {
    m.a * m.d - m.b * m.c
}

/// The normal is ±Z, so circles stay circles (possibly mirrored).
fn is_conformal(m: Affine2d) -> bool {
    det(m).abs() > 1.0 - 1e-9
}

fn linear(m: Affine2d, p: Point) -> Point {
    Point::new(m.a * p.x + m.b * p.y, m.c * p.x + m.d * p.y)
}

/// Bulges flip sign under reflection; under a tilted normal arcs stop being circular and are
/// flattened before projection.
fn map_vertices(
    m: Affine2d,
    verts: impl Iterator<Item = (Point, f64)>,
    closed: bool,
) -> Box<[(Point, f64)]> {
    if is_conformal(m) {
        let sign = det(m).signum();
        return verts.map(|(p, b)| (m.apply(p), b * sign)).collect();
    }
    let verts: Vec<_> = verts.collect();
    let mut out = Vec::with_capacity(verts.len());
    for (i, &(p0, bulge)) in verts.iter().enumerate() {
        out.push((m.apply(p0), 0.0));
        let is_last = i + 1 == verts.len();
        if bulge == 0.0 || (is_last && !closed) {
            continue;
        }
        let p1 = verts[(i + 1) % verts.len()].0;
        let k = (1.0 - bulge * bulge) / (4.0 * bulge);
        let cx = (p0.x + p1.x) * 0.5 - k * (p1.y - p0.y);
        let cy = (p0.y + p1.y) * 0.5 + k * (p1.x - p0.x);
        let sweep = 4.0 * bulge.atan();
        let steps = (sweep.abs() / TAU * 128.0).ceil().max(2.0) as usize;
        for j in 1..steps {
            let (sin, cos) = (sweep * j as f64 / steps as f64).sin_cos();
            let (dx, dy) = (p0.x - cx, p0.y - cy);
            let p = Point::new(cx + dx * cos - dy * sin, cy + dx * sin + dy * cos);
            out.push((m.apply(p), 0.0));
        }
    }
    out.into()
}

/// CCW range with `start` in `[0, 2pi)`; coincident ends mean a full turn.
fn ccw_range(start: f64, end: f64) -> (f64, f64) {
    let sweep = (end - start).rem_euclid(TAU);
    let sweep = if sweep < 1e-12 { TAU } else { sweep };
    let start = start.rem_euclid(TAU);
    (start, start + sweep)
}

/// Hatch edges store clockwise arcs with negated angles.
fn edge_range(start: f64, end: f64, ccw: bool) -> (f64, f64) {
    let (start, end) = ccw_range(start, end);
    if ccw { (start, end) } else { (-start, -end) }
}

/// Angles seen after a conformal map, preserving traversal direction.
fn map_angles(m: Affine2d, start: f64, end: f64) -> (f64, f64) {
    let (turn, sign) = (m.c.atan2(m.a), det(m).signum());
    (turn + sign * start, turn + sign * end)
}

/// The same angular range traversed CCW, with `start` in `[0, 2pi)`.
fn ascending(start: f64, end: f64) -> (f64, f64) {
    let from = start.min(end).rem_euclid(TAU);
    (from, from + (end - start).abs())
}

fn tilted_circle(m: Affine2d, center: Point, radius: f64, start: f64, end: f64) -> EntityKind {
    let u = linear(m, Point::new(radius, 0.0));
    let v = linear(m, Point::new(0.0, radius));
    Conic::new(u, v, start, end).into_ellipse(center)
}

/// `center + u cos t + v sin t` reduced to principal axes: `minor = ratio * perp(major)`, `ratio <= 1`.
struct Conic {
    major: Point,
    ratio: f64,
    start: f64,
    end: f64,
}

impl Conic {
    fn new(u: Point, v: Point, start: f64, end: f64) -> Self {
        let (uu, vv) = (u.x * u.x + u.y * u.y, v.x * v.x + v.y * v.y);
        let (skew, stretch) = (2.0 * (u.x * v.x + u.y * v.y), uu - vv);
        // Conjugate axes that are already principal (or a circle's) need no turn.
        let turn = if skew.abs().max(stretch.abs()) < 1e-12 * (uu + vv) {
            0.0
        } else {
            0.5 * skew.atan2(stretch)
        };
        let (sin, cos) = turn.sin_cos();
        let major = Point::new(u.x * cos + v.x * sin, u.y * cos + v.y * sin);
        let minor = Point::new(v.x * cos - u.x * sin, v.y * cos - u.y * sin);
        let sign = if major.x * minor.y - major.y * minor.x < 0.0 {
            -1.0
        } else {
            1.0
        };
        Self {
            major,
            ratio: minor.x.hypot(minor.y) / major.x.hypot(major.y),
            start: sign * (start - turn),
            end: sign * (end - turn),
        }
    }

    fn into_ellipse(self, center: Point) -> EntityKind {
        let (start_param, end_param) = ascending(self.start, self.end);
        EntityKind::Ellipse {
            center,
            major_axis: self.major,
            ratio: self.ratio,
            start_param,
            end_param,
        }
    }

    fn into_edge(self, center: Point) -> HatchEdge {
        HatchEdge::EllipseArc {
            center,
            major_axis: self.major,
            ratio: self.ratio,
            start_param: self.start,
            end_param: self.end,
            ccw: self.end > self.start,
        }
    }
}

// ── Splines ─────────────────────────────────────────────────────────────────

fn spline_kind(s: &Spline) -> EntityKind {
    let rational =
        s.weights.len() == s.control_points.len() && s.weights.iter().any(|w| *w != s.weights[0]);
    let sampled = if s.control_points.len() >= 2 {
        let poles: Vec<_> = s
            .control_points
            .iter()
            .enumerate()
            .map(|(i, p)| homogeneous(*p, if rational { s.weights[i] } else { 1.0 }))
            .collect();
        // DWG stores periodic cubics with one knot per span; acadrust expands them linearly,
        // which is exact on homogeneous poles.
        let mut periodic = Spline {
            degree: s.degree,
            knots: s.knots.clone(),
            control_points: poles.clone(),
            ..Spline::new()
        };
        periodic.flags.periodic = s.flags.periodic;
        match periodic.periodic_to_clamped_cubic() {
            Some((poles, knots)) => sample_nurbs(3, &poles, &knots),
            None => sample_nurbs(s.degree, &poles, &s.knots),
        }
    } else {
        let ends = (s.begin_tangent, s.end_tangent);
        sample_fit_points(&s.fit_points, ends.0, ends.1, s.knot_parameterization)
    };
    EntityKind::Spline {
        degree: s.degree as u16,
        closed: s.flags.closed,
        control_points: s.control_points.iter().map(|p| xy(*p)).collect(),
        weights: rational.then(|| s.weights.as_slice().into()),
        knots: s.knots.as_slice().into(),
        fit_points: s.fit_points.iter().map(|p| xy(*p)).collect(),
        sampled: sampled.into(),
    }
}

/// Plan-projected homogeneous pole `(w x, w y, w)`.
fn homogeneous(p: Vector3, w: f64) -> Vector3 {
    Vector3::new(p.x * w, p.y * w, w)
}

/// Samples per polynomial span: 32 on simple curves, fewer on curves already split into many spans.
fn steps_per_span(spans: usize) -> usize {
    (256 / spans.max(1)).clamp(8, 32)
}

/// Evaluate a NURBS curve over its whole domain with de Boor's algorithm.
fn sample_nurbs(degree: i32, poles: &[Vector3], knots: &[f64]) -> Vec<Point> {
    let n = poles.len();
    let p = (degree.max(1) as usize).min(n - 1);
    let clamped;
    let knots = if knots.len() == n + p + 1 && knots.is_sorted() && knots[p] < knots[n] {
        knots
    } else {
        clamped = Spline::generate_clamped_knots(p, n);
        &clamped
    };
    let eval = |span: usize, t: f64| {
        let mut d = poles[span - p..=span].to_vec();
        for r in 1..=p {
            for j in (r..=p).rev() {
                let i = j + span - p;
                let a = (t - knots[i]) / (knots[i + p + 1 - r] - knots[i]);
                d[j] = d[j - 1] * (1.0 - a) + d[j] * a;
            }
        }
        Point::new(d[p].x / d[p].z, d[p].y / d[p].z)
    };
    let spans: Vec<_> = (p..n).filter(|&i| knots[i] < knots[i + 1]).collect();
    let steps = if p == 1 {
        1
    } else {
        steps_per_span(spans.len())
    };
    let mut out = vec![eval(spans[0], knots[p])];
    for span in spans {
        let (t0, t1) = (knots[span], knots[span + 1]);
        out.extend((1..=steps).map(|j| eval(span, t0 + (t1 - t0) * j as f64 / steps as f64)));
    }
    out
}

/// C2 cubic through the fit points: end tangents where given (stored as the curve's derivative),
/// natural ends otherwise.
/// `parameterization` is DWG's knot rule (0 chord, 1 square-root chord, 2 uniform).
fn sample_fit_points(
    fit: &[Vector3],
    begin: Vector3,
    end: Vector3,
    parameterization: i32,
) -> Vec<Point> {
    let mut q = fit.to_vec();
    q.dedup_by(|a, b| (*a - *b).length() < 1e-12);
    if q.len() < 2 {
        return q.into_iter().map(xy).collect();
    }
    let last = q.len() - 1;
    let h: Vec<f64> = q
        .windows(2)
        .map(|w| (w[1] - w[0]).length())
        .map(|chord| match parameterization {
            1 => chord.sqrt(),
            2 => 1.0,
            _ => chord,
        })
        .collect();
    let slope: Vec<Vector3> = (0..last)
        .map(|i| (q[i + 1] - q[i]) * (1.0 / h[i]))
        .collect();

    // Tridiagonal system (lower, diagonal, upper, rhs) for the derivative at every fit point.
    let end_row = |tangent: Vector3, slope: Vector3| {
        if tangent == Vector3::ZERO {
            (2.0, 1.0, slope * 3.0)
        } else {
            (1.0, 0.0, tangent)
        }
    };
    let (d0, u0, r0) = end_row(begin, slope[0]);
    let mut rows = vec![(0.0, d0, u0, r0)];
    rows.extend((1..last).map(|i| {
        let rhs = (slope[i - 1] * h[i] + slope[i] * h[i - 1]) * 3.0;
        (h[i], 2.0 * (h[i - 1] + h[i]), h[i - 1], rhs)
    }));
    let (dn, ln, rn) = end_row(end, slope[last - 1]);
    rows.push((ln, dn, 0.0, rn));
    for i in 1..rows.len() {
        let (_, d, u, r) = rows[i - 1];
        let f = rows[i].0 / d;
        rows[i].1 -= f * u;
        rows[i].3 = rows[i].3 - r * f;
    }
    let mut m = vec![Vector3::ZERO; rows.len()];
    for i in (0..rows.len()).rev() {
        let (_, d, u, r) = rows[i];
        let next = if i < last {
            m[i + 1] * u
        } else {
            Vector3::ZERO
        };
        m[i] = (r - next) * (1.0 / d);
    }

    let steps = steps_per_span(last);
    let mut out = vec![xy(q[0])];
    for i in 0..last {
        out.extend((1..=steps).map(|j| {
            let t = j as f64 / steps as f64;
            let (t2, t3) = (t * t, t * t * t);
            xy(q[i] * (2.0 * t3 - 3.0 * t2 + 1.0)
                + m[i] * ((t3 - 2.0 * t2 + t) * h[i])
                + q[i + 1] * (3.0 * t2 - 2.0 * t3)
                + m[i + 1] * ((t3 - t2) * h[i]))
        }));
    }
    out
}

#[cfg(test)]
mod tests {
    use acadrust::entities::{CellContent, CellRange};

    use super::*;
    use crate::geom::{entity_bbox, entity_closed_area, entity_length};
    use crate::spatial::walk_all_leaves;

    /// The bytes of a DXF written as `code value` lines.
    fn dxf(body: &str) -> Vec<u8> {
        let lines = body.lines().map(str::trim).filter(|l| !l.is_empty());
        let pairs = lines.map(|l| l.split_once(' ').unwrap());
        let text: String = pairs
            .map(|(code, value)| format!("{code}\r\n{value}\r\n"))
            .collect();
        text.into_bytes()
    }

    /// Layer, color index, color, and world bounds of every leaf, by handle.
    fn leaves(d: &Drawing) -> BTreeMap<u64, (SmolStr, Option<u8>, Rgba, Aabb)> {
        let mut out = BTreeMap::new();
        walk_all_leaves(d, &mut |leaf| {
            let style = leaf.style;
            let seen = (style.layer, style.aci, style.rgba, leaf.world_bbox);
            out.insert(leaf.entity.handle, seen);
        });
        out
    }

    fn points(pts: &[Point]) -> Vec<(f64, f64)> {
        pts.iter().map(|p| (p.x, p.y)).collect()
    }

    #[test]
    fn load_keeps_color_indices_through_layers_and_blocks() {
        let d = load_drawing_bytes(
            "colors.dxf",
            &dxf("0 SECTION\n2 TABLES\n0 TABLE\n2 LAYER\n70 2
                0 LAYER\n2 WALL\n70 0\n62 1\n6 CONTINUOUS
                0 LAYER\n2 TRUE\n70 0\n62 5\n420 660510\n6 CONTINUOUS
                0 ENDTAB
                0 TABLE\n2 STYLE\n70 1
                0 STYLE\n2 KOR\n70 0\n40 0\n41 0.8\n3 romans.shx\n4 whgtxt.shx
                0 ENDTAB\n0 ENDSEC
                0 SECTION\n2 BLOCKS
                0 BLOCK\n8 0\n2 PART\n70 0\n10 0\n20 0
                0 LINE\n5 A1\n8 0\n62 0\n10 0\n20 0\n11 1\n21 0
                0 LINE\n5 A2\n8 0\n10 0\n20 1\n11 1\n21 1
                0 ENDBLK\n8 0
                0 ENDSEC
                0 SECTION\n2 ENTITIES
                0 LINE\n5 B1\n8 WALL\n10 0\n20 0\n11 1\n21 0
                0 LINE\n5 B2\n8 WALL\n62 3\n10 0\n20 0\n11 1\n21 0
                0 LINE\n5 B3\n8 WALL\n62 3\n420 660510\n10 0\n20 0\n11 1\n21 0
                0 LINE\n5 B4\n8 TRUE\n10 0\n20 0\n11 1\n21 0
                0 INSERT\n5 B5\n8 WALL\n62 4\n2 PART\n10 10\n20 0
                0 TEXT\n5 B6\n8 WALL\n7 kor\n10 0\n20 0\n40 2.5\n1 note
                0 ENDSEC\n0 EOF"),
            None,
        )
        .unwrap();
        let (red, green, cyan) = (
            Rgba::rgb(255, 0, 0),
            Rgba::rgb(0, 255, 0),
            Rgba::rgb(0, 255, 255),
        );
        let true_color = Rgba::rgb(10, 20, 30);
        assert_eq!(
            (d.layers["WALL"].color, d.layers["WALL"].aci),
            (red, Some(1))
        );
        assert_eq!(
            (d.layers["TRUE"].color, d.layers["TRUE"].aci),
            (true_color, None)
        );
        let raw: Vec<_> = d.entities.iter().map(|e| e.style.aci).collect();
        assert_eq!(raw, [None, Some(3), None, None, Some(4), None]);

        let seen = leaves(&d);
        let style = |handle: u64| {
            let (layer, aci, rgba, _) = &seen[&handle];
            (layer.as_str(), *aci, *rgba)
        };
        assert_eq!(style(0xB1), ("WALL", Some(1), red));
        assert_eq!(style(0xB2), ("WALL", Some(3), green));
        // TrueColor has no index, on an entity or on its layer.
        assert_eq!(style(0xB3), ("WALL", None, true_color));
        assert_eq!(style(0xB4), ("TRUE", None, true_color));
        // ByBlock takes the color of the INSERT; layer 0 takes its layer.
        assert_eq!(style(0xA1), ("WALL", Some(4), cyan));
        assert_eq!(style(0xA2), ("WALL", Some(1), red));

        let kor = TextStyleDef {
            font_file: "romans.shx".into(),
            big_font_file: "whgtxt.shx".into(),
            width_factor: 0.8,
        };
        assert_eq!(d.text_styles.get("KOR"), Some(&kor));
        let EntityKind::Text { text_style, .. } = &d.entities[5].kind else {
            panic!("a text");
        };
        assert_eq!(text_style.as_deref(), Some("KOR"));
    }

    #[test]
    fn load_gives_rectangular_wipeouts_four_corners() {
        let mut doc = CadDocument::new();
        let rect = Wipeout::rectangular(Vector3::new(10.0, 20.0, 0.0), 40.0, 30.0);
        assert_eq!(rect.clip_boundary_vertices.len(), 2);
        let corners = [(0.0, 0.0), (8.0, 0.0), (8.0, 4.0), (4.0, 8.0), (0.0, 4.0)];
        let polygon = Wipeout::polygonal(&corners.map(|(x, y)| Vector2::new(x, y)), 0.0);
        // DXF ends a polygon on its first corner again.
        let mut closed = polygon.clone();
        closed
            .clip_boundary_vertices
            .push(closed.clip_boundary_vertices[0]);
        for wipeout in [rect, polygon, closed] {
            doc.add_entity(EntityType::Wipeout(wipeout)).unwrap();
        }
        doc.set_wipeout_frame(2);
        let d = translate_document(&doc, "mask.dxf".into(), None, &mut |_| None);

        assert_eq!(d.wipeout_frame, 2);
        assert!(d.skipped_types.is_empty(), "{:?}", d.skipped_types);
        let masks: Vec<_> = (d.entities.iter())
            .map(|e| match &e.kind {
                EntityKind::Wipeout { boundary } => points(boundary),
                other => panic!("{other:?}"),
            })
            .collect();
        let rect = [(10.0, 50.0), (50.0, 50.0), (50.0, 20.0), (10.0, 20.0)];
        assert_eq!(masks, [rect.to_vec(), corners.to_vec(), corners.to_vec()]);

        let mask = &d.entities[0].kind;
        let id = Affine2d::IDENTITY;
        assert_eq!(
            entity_bbox(mask, id),
            Some(Aabb::new(10.0, 20.0, 50.0, 50.0))
        );
        assert_eq!(
            (entity_length(mask, id), entity_closed_area(mask, id)),
            (0.0, 0.0)
        );
    }

    fn png(width: u32, height: u32) -> Arc<[u8]> {
        let mut bytes = Cursor::new(Vec::new());
        let pixels = image::RgbaImage::new(width, height);
        pixels.write_to(&mut bytes, ImageFormat::Png).unwrap();
        bytes.into_inner().into()
    }

    #[test]
    fn load_resolves_raster_images_once_and_reports_the_rest() {
        let mut doc = CadDocument::new();
        let def = Handle::new(0x500);
        let mut named = acadrust::objects::ImageDefinition::new(r"C:\site\Photo.PNG");
        named.handle = def;
        doc.objects.insert(def, ObjectType::ImageDefinition(named));
        let mut whole = RasterImage::new("", Vector3::new(10.0, 20.0, 0.0), 4.0, 2.0);
        whole.u_vector = Vector3::new(2.0, 0.0, 0.0);
        whole.v_vector = Vector3::new(0.0, 3.0, 0.0);
        whole.definition_handle = Some(def);
        let mut clipped = whole.clone();
        clipped.set_clip_rect(Vector2::new(-0.5, -0.5), Vector2::new(1.5, 0.5));
        let at_origin = |path: &str| RasterImage::new(path, Vector3::ZERO, 4.0, 2.0);
        let images = [
            whole,
            clipped,
            at_origin("photo.png"),
            at_origin("gone.jpg"),
            at_origin("gone.jpg"),
            at_origin("notes.png"),
        ];
        for image in images {
            doc.add_entity(EntityType::RasterImage(image)).unwrap();
        }
        let photo = png(4, 2);
        let mut resolve = |path: &str| {
            let name = path.rsplit(['/', '\\']).next()?.to_lowercase();
            match name.as_str() {
                "photo.png" => Some((name, photo.clone())),
                "notes.png" => Some((name, Arc::from(&b"not an image"[..]))),
                _ => None,
            }
        };
        let d = translate_document(&doc, "host.dxf".into(), None, &mut resolve);

        let [image] = &d.images[..] else {
            panic!("one image, not {}", d.images.len());
        };
        assert_eq!(
            (image.name.as_str(), image.mime),
            ("photo.png", "image/png")
        );
        assert_eq!((image.width_px, image.height_px), (4, 2));
        assert!(Arc::ptr_eq(&image.bytes, &photo));
        assert_eq!(d.unresolved_images, ["gone.jpg", "notes.png"]);
        assert_eq!(d.skipped_types, BTreeMap::from([("IMAGE".into(), 3)]));

        let whole = EntityKind::RasterImage {
            origin: Point::new(10.0, 20.0),
            u_vec: Point::new(2.0, 0.0),
            v_vec: Point::new(0.0, 3.0),
            size_px: (4, 2),
            clip: None,
            image_id: 0,
        };
        assert_eq!(d.entities[0].kind, whole);
        // Two pixels of the top row: the boundary runs from the top-left corner down.
        let EntityKind::RasterImage { clip, image_id, .. } = &d.entities[1].kind else {
            panic!("an image");
        };
        let shown = [(10.0, 26.0), (14.0, 26.0), (14.0, 23.0), (10.0, 23.0)];
        assert_eq!(
            (points(clip.as_ref().unwrap()), *image_id),
            (shown.to_vec(), 0)
        );
        assert!(matches!(
            d.entities[2].kind,
            EntityKind::RasterImage { image_id: 0, .. }
        ));
        assert_eq!(d.entities.len(), 3);

        let id = Affine2d::IDENTITY;
        let bounds: Vec<_> = (d.entities.iter().take(2))
            .map(|e| entity_bbox(&e.kind, id).unwrap())
            .collect();
        let expected = [
            Aabb::new(10.0, 20.0, 18.0, 26.0),
            Aabb::new(10.0, 23.0, 14.0, 26.0),
        ];
        assert_eq!(bounds, expected);
        assert_eq!(
            (entity_length(&whole, id), entity_closed_area(&whole, id)),
            (0.0, 0.0)
        );
    }

    #[test]
    fn load_reads_xrefs_into_their_blocks_and_stops_at_a_cycle() {
        let host = dxf("0 SECTION\n2 TABLES\n0 TABLE\n2 LAYER\n70 1
            0 LAYER\n2 A|WALL\n70 0\n62 5\n6 CONTINUOUS
            0 ENDTAB\n0 ENDSEC
            0 SECTION\n2 BLOCKS
            0 BLOCK\n8 0\n2 A\n70 4\n10 0\n20 0\n1 refs\\A.dxf
            0 ENDBLK\n8 0
            0 BLOCK\n8 0\n2 DOOR\n70 0\n10 0\n20 0
            0 LINE\n5 13\n8 0\n10 0\n20 0\n11 9\n21 9
            0 ENDBLK\n8 0
            0 BLOCK\n8 0\n2 GONE\n70 4\n10 0\n20 0\n1 gone.dxf
            0 ENDBLK\n8 0
            0 ENDSEC
            0 SECTION\n2 ENTITIES
            0 INSERT\n5 10\n8 0\n2 A\n10 100\n20 0
            0 INSERT\n5 11\n8 0\n2 DOOR\n10 0\n20 0
            0 INSERT\n5 12\n8 0\n2 GONE\n10 0\n20 0
            0 ENDSEC\n0 EOF");
        // A has a DOOR of its own, is placed by its base point, and names B, which names A.
        let a = dxf("0 SECTION\n2 HEADER\n9 $INSBASE\n10 1\n20 0\n30 0\n0 ENDSEC
            0 SECTION\n2 TABLES\n0 TABLE\n2 LAYER\n70 2
            0 LAYER\n2 WALL\n70 0\n62 1\n6 CONTINUOUS
            0 LAYER\n2 GLASS\n70 0\n62 3\n6 CONTINUOUS
            0 ENDTAB\n0 ENDSEC
            0 SECTION\n2 BLOCKS
            0 BLOCK\n8 0\n2 DOOR\n70 0\n10 0\n20 0
            0 LINE\n5 21\n8 GLASS\n10 0\n20 0\n11 5\n21 0
            0 ENDBLK\n8 0
            0 BLOCK\n8 0\n2 B\n70 4\n10 0\n20 0\n1 B.dxf
            0 ENDBLK\n8 0
            0 ENDSEC
            0 SECTION\n2 ENTITIES
            0 INSERT\n5 22\n8 WALL\n2 DOOR\n10 1\n20 2
            0 INSERT\n5 23\n8 0\n2 B\n10 0\n20 0
            0 LINE\n5 24\n8 0\n10 0\n20 0\n11 0\n21 7
            0 ENDSEC\n0 EOF");
        let b = dxf("0 SECTION\n2 TABLES\n0 TABLE\n2 LAYER\n70 1
            0 LAYER\n2 GRID\n70 0\n62 2\n6 CONTINUOUS
            0 ENDTAB\n0 ENDSEC
            0 SECTION\n2 BLOCKS
            0 BLOCK\n8 0\n2 A\n70 4\n10 0\n20 0\n1 A.dxf
            0 ENDBLK\n8 0
            0 ENDSEC
            0 SECTION\n2 ENTITIES
            0 INSERT\n5 31\n8 0\n2 A\n10 0\n20 0
            0 CIRCLE\n5 32\n8 GRID\n10 0\n20 0\n40 2
            0 ENDSEC\n0 EOF");
        let files: [(&str, Arc<[u8]>); 2] = [("refs/A.dxf", a.into()), ("refs/B.dxf", b.into())];
        let mut asked = Vec::new();
        let mut resolve = |path: &str| {
            asked.push(path.to_owned());
            let name = path.rsplit(['/', '\\']).next()?;
            let (found, bytes) = files.iter().find(|(file, _)| file.ends_with(name))?;
            Some((found.to_string(), bytes.clone()))
        };
        let d = load_drawing_bytes_with_resolver("host.dxf", &host, None, &mut resolve).unwrap();

        asked.sort();
        assert_eq!(asked, ["A.dxf", "B.dxf", "gone.dxf", "refs\\A.dxf"]);
        let gone = UnresolvedXref {
            block: "GONE".into(),
            path: "gone.dxf".into(),
        };
        assert_eq!(d.unresolved_xrefs, [gone]);
        assert!(d.skipped_cycles.is_empty(), "{:?}", d.skipped_cycles);
        let names: Vec<_> = d.block_index.keys().map(SmolStr::as_str).collect();
        assert_eq!(names, ["A", "A|B", "A|B|A", "A|DOOR", "DOOR", "GONE"]);
        let block = |name: &str| &d.blocks[d.block_index[name] as usize];
        let placed = |name: &str| -> Vec<_> {
            let entities = block(name).entities.iter();
            entities
                .map(|e| match e.kind {
                    EntityKind::Insert { block_idx, .. } => {
                        d.blocks[block_idx as usize].name.as_str()
                    }
                    _ => e.kind.type_name(),
                })
                .collect()
        };
        // The INSERTs of an XREF reach its own blocks: A's DOOR, not the host's.
        assert_eq!(placed("A"), ["A|DOOR", "A|B", "LINE"]);
        assert_eq!(placed("A|B"), ["A|B|A", "CIRCLE"]);
        // B names A again, which is open: the block stays empty.
        assert_eq!(placed("A|B|A"), [""; 0]);
        assert_eq!(placed("DOOR"), ["LINE"]);
        assert_eq!(block("A").base_point, Point::new(1.0, 0.0));
        assert_eq!(block("A").entities[0].style.layer, "A|WALL");

        // The host's own setting of an XREF layer stays; the others come from the XREF.
        let aci = |layer: &str| d.layers[layer].aci;
        assert_eq!(
            (aci("A|WALL"), aci("A|GLASS"), aci("A|B|GRID")),
            (Some(5), Some(3), Some(2))
        );
        assert!(!d.layers.contains_key("A|0"));
        let seen = leaves(&d);
        let at = |handle: u64| {
            let (layer, aci, _, bbox) = &seen[&handle];
            (layer.as_str(), *aci, *bbox)
        };
        assert_eq!(
            at(0x21),
            ("A|GLASS", Some(3), Aabb::new(100.0, 2.0, 105.0, 2.0))
        );
        assert_eq!(at(0x24).0, "0");
        assert_eq!(
            at(0x32),
            ("A|B|GRID", Some(2), Aabb::new(97.0, -2.0, 101.0, 2.0))
        );
        assert_eq!(at(0x13).2, Aabb::new(0.0, 0.0, 9.0, 9.0));
    }

    #[test]
    fn load_reads_one_file_under_every_xref_that_names_it() {
        let host = dxf("0 SECTION\n2 BLOCKS
            0 BLOCK\n8 0\n2 LEFT\n70 4\n10 0\n20 0\n1 leaf.dxf
            0 ENDBLK\n8 0
            0 BLOCK\n8 0\n2 RIGHT\n70 4\n10 0\n20 0\n1 LEAF.DXF
            0 ENDBLK\n8 0
            0 ENDSEC\n0 SECTION\n2 ENTITIES\n0 ENDSEC\n0 EOF");
        let leaf: Arc<[u8]> = dxf("0 SECTION\n2 ENTITIES
            0 LINE\n8 0\n10 0\n20 0\n11 1\n21 0
            0 ENDSEC\n0 EOF")
        .into();
        let mut resolve = |_: &str| Some(("leaf.dxf".to_owned(), leaf.clone()));
        let d = load_raw_bytes_with_resolver("host.dxf", &host, None, &mut resolve).unwrap();
        assert!(d.unresolved_xrefs.is_empty());
        let lines: Vec<_> = d.blocks.iter().map(|b| b.entities.len()).collect();
        assert_eq!(lines, [1, 1]);

        // A file that is not a drawing is an XREF that could not be read.
        let mut resolve = |_: &str| Some(("leaf.dxf".to_owned(), Arc::from(&b"junk"[..])));
        let d = load_raw_bytes_with_resolver("host.dxf", &host, None, &mut resolve).unwrap();
        let blocks: Vec<_> = d
            .unresolved_xrefs
            .iter()
            .map(|x| x.block.as_str())
            .collect();
        assert_eq!(blocks, ["LEFT", "RIGHT"]);
    }

    fn loaded(tables: Vec<Table>) -> Vec<NativeTable> {
        let entities: Vec<EntityType> = tables
            .into_iter()
            .map(|t| EntityType::Table(Box::new(t)))
            .collect();
        let mut out = Vec::new();
        native_tables("Sheet", entities.iter(), &mut out);
        out
    }

    #[test]
    fn native_tables_keep_disjoint_merges_and_the_cells_they_show() {
        let mut t = Table::new(Vector3::new(10.0, 20.0, 0.0), 3, 3);
        t.common.handle = Handle::new(0x2A);
        t.set_uniform_row_height(4.0);
        t.set_uniform_column_width(15.0);
        let texts = [
            (0, 0, "{\\fArial|b1;Rebar} schedule"),
            (0, 1, "covered"),
            (1, 0, "  F1  "),
            (1, 1, "D22"),
            (2, 2, "@200"),
        ];
        for (row, col, text) in texts {
            t.set_cell_text(row, col, text);
        }
        t.rows[1].cells[1]
            .contents
            .push(CellContent::text("second"));
        // The second overlaps the first; the last reaches past the table and ends at its edge.
        t.merged_ranges = vec![
            CellRange::new(0, 0, 0, 2),
            CellRange::new(0, 1, 1, 2),
            CellRange::new(1, 0, 2, 0),
            CellRange::new(2, 1, 9, 9),
        ];
        let mut turned = t.clone();
        turned.horizontal_direction = Vector3::new(0.0, 2.0, 0.0);
        let mut nowhere = t.clone();
        nowhere.insertion_point.x = f64::NAN;
        let [table, turned, nowhere] = &loaded(vec![t, turned, nowhere])[..] else {
            panic!("three tables");
        };

        assert_eq!((table.layout.as_str(), table.handle), ("Sheet", 0x2A));
        assert_eq!((table.rows, table.cols), (3, 3));
        let merges = table.merges.iter();
        let merges: Vec<_> = merges
            .map(|m| (m.top_row, m.left_col, m.bottom_row, m.right_col))
            .collect();
        assert_eq!(merges, [(0, 0, 0, 2), (1, 0, 2, 0), (2, 1, 2, 2)]);
        let cells = table.cells.iter();
        let cells: Vec<_> = cells.map(|c| (c.row, c.col, c.text.as_str())).collect();
        assert_eq!(
            cells,
            [
                (0, 0, "Rebar schedule"),
                (1, 0, "F1"),
                (1, 1, "D22\nsecond")
            ]
        );
        // Columns run along the horizontal direction, rows to its right.
        assert_eq!(table.bbox, Aabb::new(10.0, 8.0, 55.0, 20.0));
        assert_eq!(turned.bbox, Aabb::new(10.0, 20.0, 22.0, 65.0));
        assert_eq!(nowhere.bbox, Aabb::new(0.0, 0.0, 0.0, 0.0));

        // No cells, or more than 20,000 of them, is no table.
        let sized = |rows, cols| Table::new(Vector3::new(0.0, 0.0, 0.0), rows, cols);
        let kept = loaded(vec![
            sized(0, 3),
            sized(3, 0),
            sized(201, 100),
            sized(200, 100),
        ]);
        assert_eq!(
            kept.iter().map(|t| (t.rows, t.cols)).collect::<Vec<_>>(),
            [(200, 100)]
        );
    }
}

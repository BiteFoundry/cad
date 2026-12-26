//! Transactional 2D editing of a parsed drawing: draw and modify operations applied to an
//! `acadrust::CadDocument` in atomic batches with snapshot undo and DXF export, plus the grips,
//! box selection, and object snap an editor asks of it. All coordinates are Model Space `f64`.

use std::collections::{HashMap, HashSet};
use std::f64::consts::{FRAC_PI_2, PI, TAU};
use std::sync::Arc;

use acadrust::entities::{Arc as ArcEntity, Circle, Line, LwPolyline, Text};
use acadrust::tables::Layer;
use acadrust::types::{Handle, Transform, Vector2, Vector3};
use acadrust::{CadDocument, DxfWriter, EntityType};
use anyhow::{Result, anyhow, bail};
use serde::{Deserialize, Serialize};

use crate::geom;
use crate::load::{ocs, read_document_bytes, xy};
use crate::model::{Drawing, EffectiveStyle, EntityKind};
use crate::spatial::{Aabb, Point, VisitedLeaf, resolve_effective_style, walk_viewport};

#[path = "edit_annot.rs"]
#[allow(dead_code)] // Removed in v0.17 Wave 2 when EditOp variants wire into apply_op.
mod edit_annot;
#[path = "edit_geom.rs"]
#[allow(dead_code)] // Removed in v0.17 Wave 2 when EditOp variants wire into apply_op.
mod edit_geom;

/// Undo steps kept per session; the oldest is dropped first.
pub const MAX_UNDO: usize = 64;

const DIMENSION_REFUSAL: &str = "dimension entities cannot be transformed in v0.16 because their *D display block would become stale";

fn default_layer() -> String {
    "0".to_owned()
}

/// One edit. Draw operations add to Model Space, on a layer that is created when it is new.
/// Modify operations name top-level Model Space entities by handle, as hex such as `"1A3"`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum EditOp {
    AddLine {
        #[serde(default = "default_layer")]
        layer: String,
        x1: f64,
        y1: f64,
        x2: f64,
        y2: f64,
    },
    AddPolyline {
        #[serde(default = "default_layer")]
        layer: String,
        points: Vec<[f64; 2]>,
        #[serde(default)]
        closed: bool,
    },
    AddRect {
        #[serde(default = "default_layer")]
        layer: String,
        x: f64,
        y: f64,
        w: f64,
        h: f64,
    },
    AddCircle {
        #[serde(default = "default_layer")]
        layer: String,
        cx: f64,
        cy: f64,
        r: f64,
    },
    AddArc {
        #[serde(default = "default_layer")]
        layer: String,
        cx: f64,
        cy: f64,
        r: f64,
        start_deg: f64,
        end_deg: f64,
    },
    AddText {
        #[serde(default = "default_layer")]
        layer: String,
        x: f64,
        y: f64,
        height: f64,
        #[serde(default)]
        rotation_deg: f64,
        text: String,
    },
    Move {
        handles: Vec<String>,
        dx: f64,
        dy: f64,
    },
    Copy {
        handles: Vec<String>,
        dx: f64,
        dy: f64,
    },
    Rotate {
        handles: Vec<String>,
        cx: f64,
        cy: f64,
        angle_deg: f64,
    },
    Scale {
        handles: Vec<String>,
        cx: f64,
        cy: f64,
        factor: f64,
    },
    Mirror {
        handles: Vec<String>,
        x1: f64,
        y1: f64,
        x2: f64,
        y2: f64,
        #[serde(default)]
        keep_source: bool,
    },
    Erase {
        handles: Vec<String>,
    },
    SetLayer {
        handles: Vec<String>,
        layer: String,
    },
    EditText {
        handle: String,
        text: String,
        height: Option<f64>,
    },
    MoveGrip {
        handle: String,
        grip_index: usize,
        x: f64,
        y: f64,
    },
}

/// What a batch, an undo, or a redo left behind. Handles are uppercase hex.
#[derive(Debug, Clone, Serialize)]
pub struct EditSummary {
    pub dirty: bool,
    pub can_undo: bool,
    pub can_redo: bool,
    pub created_handles: Vec<String>,
    pub modified_handles: Vec<String>,
    pub removed_handles: Vec<String>,
    /// Bounds of the grips of what was created or modified, to bring the edit into view.
    /// Entities without grips add nothing; exact bounds are those of the re-indexed drawing.
    pub bbox: Option<Aabb>,
}

/// Handles a batch touched, in the order its operations did.
#[derive(Default)]
struct Touched {
    created: Vec<Handle>,
    modified: Vec<Handle>,
    removed: Vec<Handle>,
}

/// A document under edit with its undo and redo history. Every state is a shared snapshot, so
/// a clone of the session copies no document.
#[derive(Debug, Clone)]
pub struct EditSession {
    doc: Arc<CadDocument>,
    undo: Vec<Arc<CadDocument>>,
    redo: Vec<Arc<CadDocument>>,
    dirty: bool,
}

impl EditSession {
    /// A session over the `bytes` of a drawing named `file_name`.
    pub fn from_bytes(file_name: &str, bytes: &[u8]) -> Result<Self> {
        Ok(Self::from_document(read_document_bytes(file_name, bytes)?))
    }

    pub fn from_document(doc: CadDocument) -> Self {
        Self {
            doc: Arc::new(doc),
            undo: Vec::new(),
            redo: Vec::new(),
            dirty: false,
        }
    }

    pub fn doc(&self) -> &CadDocument {
        &self.doc
    }

    /// True once a batch has been applied.
    pub fn dirty(&self) -> bool {
        self.dirty
    }

    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }

    /// Apply every operation as one undo step, or none of them: an operation that fails leaves
    /// the session as it was.
    pub fn apply_batch(&mut self, ops: &[EditOp]) -> Result<EditSummary> {
        let mut next = CadDocument::clone(&self.doc);
        let mut touched = Touched::default();
        for op in ops {
            apply_op(&mut next, op, &mut touched)?;
        }
        if self.undo.len() == MAX_UNDO {
            self.undo.remove(0);
        }
        self.undo
            .push(std::mem::replace(&mut self.doc, Arc::new(next)));
        self.redo.clear();
        self.dirty = true;
        Ok(self.summary(touched))
    }

    pub fn undo(&mut self) -> Result<EditSummary> {
        let previous = self.undo.pop().ok_or_else(|| anyhow!("nothing to undo"))?;
        self.redo.push(std::mem::replace(&mut self.doc, previous));
        Ok(self.summary(Touched::default()))
    }

    pub fn redo(&mut self) -> Result<EditSummary> {
        let next = self.redo.pop().ok_or_else(|| anyhow!("nothing to redo"))?;
        self.undo.push(std::mem::replace(&mut self.doc, next));
        Ok(self.summary(Touched::default()))
    }

    /// The document as a DXF file.
    pub fn export_dxf_bytes(&self) -> Result<Vec<u8>> {
        DxfWriter::new(&self.doc)
            .write_to_vec()
            .map_err(|cause| anyhow!("cannot write DXF: {cause}"))
    }

    fn summary(&self, touched: Touched) -> EditSummary {
        // Each handle is reported once: removed wins over created, created over modified.
        let mut seen = HashSet::new();
        let mut hex = |handles: &[Handle]| -> Vec<String> {
            let fresh = handles.iter().filter(|h| seen.insert(**h));
            fresh.map(|h| format!("{h:X}")).collect()
        };
        let removed_handles = hex(&touched.removed);
        let created_handles = hex(&touched.created);
        let modified_handles = hex(&touched.modified);
        let changed = touched.created.iter().chain(&touched.modified);
        let grips = changed
            .filter_map(|h| self.doc.get_entity(*h))
            .flat_map(grips);
        EditSummary {
            dirty: self.dirty,
            can_undo: self.can_undo(),
            can_redo: self.can_redo(),
            created_handles,
            modified_handles,
            removed_handles,
            bbox: Aabb::from_points(grips.map(|g| Point::new(g.x, g.y))),
        }
    }
}

fn apply_op(doc: &mut CadDocument, op: &EditOp, touched: &mut Touched) -> Result<()> {
    let at = |x: f64, y: f64| Vector3::new(x, y, 0.0);
    match op {
        EditOp::AddLine {
            layer,
            x1,
            y1,
            x2,
            y2,
        } => {
            let line = Line::from_points(at(*x1, *y1), at(*x2, *y2));
            add(doc, touched, layer, EntityType::Line(line))?;
        }
        EditOp::AddPolyline {
            layer,
            points,
            closed,
        } => add(doc, touched, layer, polyline(points, *closed))?,
        EditOp::AddRect { layer, x, y, w, h } => {
            let corners = [[*x, *y], [x + w, *y], [x + w, y + h], [*x, y + h]];
            add(doc, touched, layer, polyline(&corners, true))?;
        }
        EditOp::AddCircle { layer, cx, cy, r } => {
            let circle = Circle::from_center_radius(at(*cx, *cy), *r);
            add(doc, touched, layer, EntityType::Circle(circle))?;
        }
        EditOp::AddArc {
            layer,
            cx,
            cy,
            r,
            start_deg,
            end_deg,
        } => {
            let (start, end) = (start_deg.to_radians(), end_deg.to_radians());
            let arc = ArcEntity::from_center_radius_angles(at(*cx, *cy), *r, start, end);
            add(doc, touched, layer, EntityType::Arc(arc))?;
        }
        EditOp::AddText {
            layer,
            x,
            y,
            height,
            rotation_deg,
            text,
        } => {
            let text = Text::with_value(text.as_str(), at(*x, *y))
                .with_height(*height)
                .with_rotation(rotation_deg.to_radians());
            add(doc, touched, layer, EntityType::Text(text))?;
        }
        EditOp::Move { handles, dx, dy } => {
            let by = Transform::from_translation(at(*dx, *dy));
            transform_all(doc, touched, handles, &by, false)?;
        }
        EditOp::Copy { handles, dx, dy } => {
            let by = Transform::from_translation(at(*dx, *dy));
            transform_all(doc, touched, handles, &by, true)?;
        }
        EditOp::Rotate {
            handles,
            cx,
            cy,
            angle_deg,
        } => {
            let angle = angle_deg.to_radians();
            let about = Transform::from_rotation_with_origin(Vector3::UNIT_Z, angle, at(*cx, *cy));
            transform_all(doc, touched, handles, &about, false)?;
        }
        EditOp::Scale {
            handles,
            cx,
            cy,
            factor,
        } => {
            let scale = Vector3::new(*factor, *factor, *factor);
            let about = Transform::from_scaling_with_origin(scale, at(*cx, *cy));
            transform_all(doc, touched, handles, &about, false)?;
        }
        EditOp::Mirror {
            handles,
            x1,
            y1,
            x2,
            y2,
            keep_source,
        } => {
            for handle in resolve_all(doc, handles)? {
                let target = transform_target(doc, touched, handle, *keep_source)?;
                if !doc.mirror_entity(target, at(*x1, *y1), at(*x2, *y2)) {
                    bail!("entity {handle:X} cannot be mirrored");
                }
            }
        }
        EditOp::Erase { handles } => {
            for handle in resolve_all(doc, handles)? {
                doc.remove_entity(handle);
                touched.removed.push(handle);
            }
        }
        EditOp::SetLayer { handles, layer } => {
            let layer = ensure_layer(doc, layer)?;
            for handle in resolve_all(doc, handles)? {
                let common = entity_mut(doc, handle)?.common_mut();
                common.layer.clone_from(&layer);
                // The handle of the old layer would outlive the name.
                common.layer_handle = None;
                touched.modified.push(handle);
            }
        }
        EditOp::EditText {
            handle,
            text,
            height,
        } => {
            let handle = resolve_all(doc, &[handle])?[0];
            let (value, size) = match entity_mut(doc, handle)? {
                EntityType::Text(t) => (&mut t.value, &mut t.height),
                EntityType::MText(t) => (&mut t.value, &mut t.height),
                other => bail!(
                    "entity {handle:X} is {}, not TEXT or MTEXT",
                    other.as_entity().entity_type()
                ),
            };
            value.clone_from(text);
            *size = height.unwrap_or(*size);
            touched.modified.push(handle);
        }
        EditOp::MoveGrip {
            handle,
            grip_index,
            x,
            y,
        } => {
            let handle = resolve_all(doc, &[handle])?[0];
            let target = transform_target(doc, touched, handle, false)?;
            if !move_grip(entity_mut(doc, target)?, *grip_index, Point::new(*x, *y)) {
                bail!("entity {handle:X} has no grip {grip_index}");
            }
        }
    }
    Ok(())
}

/// The Model Space entities an operation may change, in the order named and each once. An
/// ATTRIB stands for its INSERT; anything inside a block definition or a layout is refused, so
/// no operation reaches geometry that other INSERTs share.
fn resolve_all(doc: &CadDocument, hexes: &[impl AsRef<str>]) -> Result<Vec<Handle>> {
    let model_space = doc.block_records.get("*Model_Space").map(|b| b.handle);
    // Attributes are kept inside their INSERT, outside the entity index: mapped on first need.
    let mut inline_owners: Option<HashMap<Handle, Handle>> = None;
    let mut seen = HashSet::new();
    let mut out = Vec::with_capacity(hexes.len());
    for hex in hexes {
        let hex = hex.as_ref().trim();
        let named = u64::from_str_radix(hex, 16)
            .map(Handle::new)
            .map_err(|_| anyhow!("invalid handle {hex:?}: expected hex digits such as \"1A3\""))?;
        let handle = match doc.get_entity(named) {
            Some(EntityType::AttributeEntity(a)) => Some(a.common.owner_handle),
            Some(_) => Some(named),
            None => inline_owners
                .get_or_insert_with(|| {
                    let inserts = doc.model_space_entities().filter_map(|e| match e {
                        EntityType::Insert(i) => Some(i),
                        _ => None,
                    });
                    inserts
                        .flat_map(|i| {
                            i.attributes
                                .iter()
                                .map(|a| (a.common.handle, i.common.handle))
                        })
                        .collect()
                })
                .get(&named)
                .copied(),
        };
        let entity = handle
            .and_then(|h| doc.get_entity(h))
            .ok_or_else(|| anyhow!("no entity has handle {hex}"))?;
        if Some(entity.common().owner_handle) != model_space {
            bail!(
                "entity {hex} is not in Model Space: entities inside blocks and layouts cannot be edited"
            );
        }
        if seen.insert(entity.common().handle) {
            out.push(entity.common().handle);
        }
    }
    Ok(out)
}

fn entity_mut(doc: &mut CadDocument, handle: Handle) -> Result<&mut EntityType> {
    doc.get_entity_mut(handle)
        .ok_or_else(|| anyhow!("no entity has handle {handle:X}"))
}

/// The layer name to store on an entity: the one the layer table spells, which a name matches in
/// any case, or `layer` itself, registered as a default layer (color 7) when it is new.
fn ensure_layer(doc: &mut CadDocument, layer: &str) -> Result<String> {
    if layer.is_empty() {
        return Ok(default_layer());
    }
    if let Some(existing) = doc.layers.get(layer) {
        return Ok(existing.name.clone());
    }
    let mut entry = Layer::new(layer);
    entry.handle = doc.allocate_handle();
    doc.layers
        .add(entry)
        .map_err(|cause| anyhow!("cannot add layer {layer}: {cause}"))?;
    Ok(layer.to_owned())
}

fn add(
    doc: &mut CadDocument,
    touched: &mut Touched,
    layer: &str,
    mut entity: EntityType,
) -> Result<()> {
    entity.common_mut().layer = ensure_layer(doc, layer)?;
    let handle = doc
        .add_entity(entity)
        .map_err(|cause| anyhow!("cannot add entity: {cause}"))?;
    touched.created.push(handle);
    Ok(())
}

fn polyline(points: &[[f64; 2]], closed: bool) -> EntityType {
    let points = points.iter().map(|&[x, y]| Vector2::new(x, y)).collect();
    let mut polyline = LwPolyline::from_points(points);
    polyline.is_closed = closed;
    EntityType::LwPolyline(polyline)
}

/// The entity a transform lands on: `handle` itself, or a fresh copy of it when `copy`. A
/// dimension is refused, since nothing here redraws the `*D` block that shows it.
fn transform_target(
    doc: &mut CadDocument,
    touched: &mut Touched,
    handle: Handle,
    copy: bool,
) -> Result<Handle> {
    let source = doc
        .get_entity_arc(handle)
        .ok_or_else(|| anyhow!("no entity has handle {handle:X}"))?;
    if matches!(*source, EntityType::Dimension(_)) {
        bail!(DIMENSION_REFUSAL);
    }
    if !copy {
        touched.modified.push(handle);
        return Ok(handle);
    }
    let fresh = clone_entity_fresh(doc, &source)?;
    touched.created.push(fresh);
    Ok(fresh)
}

fn transform_all(
    doc: &mut CadDocument,
    touched: &mut Touched,
    handles: &[String],
    transform: &Transform,
    copy: bool,
) -> Result<()> {
    for handle in resolve_all(doc, handles)? {
        let target = transform_target(doc, touched, handle, copy)?;
        entity_mut(doc, target)?.apply_transform(transform);
    }
    Ok(())
}

/// Add a copy of `entity` beside it under handles of its own: one for the copy, and for an
/// INSERT one for each attribute and for the SEQEND that closes them. The copy leaves behind
/// the extension dictionary and reactors, which belong to the original.
fn clone_entity_fresh(doc: &mut CadDocument, entity: &EntityType) -> Result<Handle> {
    let mut copy = entity.clone();
    let handle = doc.allocate_handle();
    let detach = |common: &mut acadrust::entities::EntityCommon, handle: Handle| {
        common.handle = handle;
        common.xdictionary_handle = None;
        common.reactors.clear();
    };
    detach(copy.common_mut(), handle);
    if let EntityType::Insert(insert) = &mut copy {
        for attribute in &mut insert.attributes {
            detach(&mut attribute.common, doc.allocate_handle());
            attribute.common.owner_handle = handle;
        }
        insert.seqend_handle = insert.seqend_handle.map(|_| doc.allocate_handle());
    }
    doc.add_entity(copy)
        .map_err(|cause| anyhow!("cannot copy entity {:X}: {cause}", entity.common().handle))
}

/// A point an entity can be dragged by. `index` is what `EditOp::MoveGrip` takes.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Grip {
    pub index: usize,
    pub kind: &'static str,
    pub x: f64,
    pub y: f64,
}

/// Grips of the Model Space entity `handle_hex` names, which is the INSERT of an ATTRIB. Empty
/// for the entity types that have none.
pub fn grips_for_entity(doc: &CadDocument, handle_hex: &str) -> Result<Vec<Grip>> {
    let handle = resolve_all(doc, &[handle_hex])?[0];
    Ok(doc.get_entity(handle).map(grips).unwrap_or_default())
}

/// Grips in world coordinates, in the index order `move_grip` reads them by:
/// a line has its start, end, and midpoint; a circle its center and the quadrants at +x, +y,
/// -x, -y; an arc its center, start, and end; a polyline its vertices; a text or an INSERT its
/// insertion point.
fn grips(entity: &EntityType) -> Vec<Grip> {
    let mut out = Vec::new();
    let mut grip = |kind: &'static str, p: Point| {
        let index = out.len();
        out.push(Grip {
            index,
            kind,
            x: p.x,
            y: p.y,
        });
    };
    match entity {
        EntityType::Line(l) => {
            grip("endpoint", xy(l.start));
            grip("endpoint", xy(l.end));
            grip("midpoint", xy(l.midpoint()));
        }
        EntityType::Circle(c) => {
            let center = ocs(c.normal, c.center.z).apply(xy(c.center));
            grip("center", center);
            for (dx, dy) in [(1.0, 0.0), (0.0, 1.0), (-1.0, 0.0), (0.0, -1.0)] {
                let quadrant = Point::new(center.x + dx * c.radius, center.y + dy * c.radius);
                grip("quadrant", quadrant);
            }
        }
        EntityType::Arc(a) => {
            let m = ocs(a.normal, a.center.z);
            grip("center", m.apply(xy(a.center)));
            for angle in [a.start_angle, a.end_angle] {
                let (sin, cos) = angle.sin_cos();
                let end = Point::new(a.center.x + a.radius * cos, a.center.y + a.radius * sin);
                grip("endpoint", m.apply(end));
            }
        }
        EntityType::LwPolyline(p) => {
            let m = ocs(p.normal, p.elevation);
            for vertex in &p.vertices {
                grip(
                    "vertex",
                    m.apply(Point::new(vertex.location.x, vertex.location.y)),
                );
            }
        }
        EntityType::Text(t) => {
            let m = ocs(t.normal, t.insertion_point.z);
            grip("insert", m.apply(xy(t.insertion_point)));
        }
        // MTEXT is placed in world coordinates.
        EntityType::MText(t) => grip("insert", xy(t.insertion_point)),
        EntityType::Insert(i) => {
            let m = ocs(i.normal, i.insert_point.z);
            grip("insert", m.apply(xy(i.insert_point)));
        }
        _ => {}
    }
    out
}

/// Drag grip `index` of `entity` to the world point `to`. False when it has no such grip.
fn move_grip(entity: &mut EntityType, index: usize, to: Point) -> bool {
    let all = grips(entity);
    let Some(from) = all.get(index) else {
        return false;
    };
    let center = Point::new(all[0].x, all[0].y);
    // `to` in the coordinates of the plane the entity is stored in.
    let local = |normal: Vector3, z: f64| ocs(normal, z).inverse().map_or(to, |m| m.apply(to));
    match entity {
        EntityType::Line(l) if index == 0 => (l.start.x, l.start.y) = (to.x, to.y),
        EntityType::Line(l) if index == 1 => (l.end.x, l.end.y) = (to.x, to.y),
        EntityType::Circle(c) if index > 0 => c.radius = to.dist(center),
        EntityType::Arc(a) if index > 0 => {
            let p = local(a.normal, a.center.z);
            let angle = (p.y - a.center.y).atan2(p.x - a.center.x).rem_euclid(TAU);
            a.radius = to.dist(center);
            if index == 1 {
                a.start_angle = angle;
            } else {
                a.end_angle = angle;
            }
        }
        EntityType::LwPolyline(p) => {
            let q = local(p.normal, p.elevation);
            p.vertices[index].location = Vector2::new(q.x, q.y);
        }
        // Every other grip carries the whole entity along.
        _ => {
            let by = Vector3::new(to.x - from.x, to.y - from.y, 0.0);
            entity.apply_transform(&Transform::from_translation(by));
        }
    }
    true
}

fn shown(style: &EffectiveStyle, visible_layers: Option<&HashSet<String>>) -> bool {
    style.visible && visible_layers.is_none_or(|layers| layers.contains(style.layer.as_str()))
}

/// The handle an edit of a picked leaf goes to: the leaf itself in Model Space, and for a leaf
/// inside a block the top-level INSERT that places it, never the shared block definition.
pub fn edit_pick_handle(leaf: &VisitedLeaf<'_>) -> u64 {
    let root = leaf.key.instance_path.first();
    root.map_or(leaf.key.handle, |&(handle, _, _)| handle)
}

/// Handles of the shown top-level entities a selection box takes, in drawing order. A window
/// (`crossing == false`) takes what lies wholly inside `box_world`; a crossing box takes
/// whatever geometry it touches. A leaf inside a block selects its top-level INSERT.
pub fn select_box(
    drawing: &Drawing,
    box_world: Aabb,
    crossing: bool,
    visible_layers: Option<&HashSet<String>>,
) -> Vec<u64> {
    // The top-level entities that fit in a window, whose leaves it then finds shown or hidden.
    let mut inside = HashSet::new();
    if !crossing {
        drawing.bvh.query(box_world, 0.0, &mut |i| {
            let b = drawing.entity_bboxes[i as usize];
            if box_world.min_x <= b.min_x
                && box_world.min_y <= b.min_y
                && b.max_x <= box_world.max_x
                && b.max_y <= box_world.max_y
            {
                inside.insert(drawing.entities[i as usize].handle);
            }
        });
    }
    let middle = Point::new(
        (box_world.min_x + box_world.max_x) / 2.0,
        (box_world.min_y + box_world.max_y) / 2.0,
    );
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    walk_viewport(drawing, box_world, 0.0, &mut |leaf| {
        let handle = edit_pick_handle(&leaf);
        if seen.contains(&handle) || !shown(&leaf.style, visible_layers) {
            return;
        }
        let kind = &leaf.entity.kind;
        let hit = if !crossing {
            inside.contains(&handle)
        } else {
            // A text is taken by its box, which the walk has already found to meet this one.
            matches!(kind, EntityKind::Text { .. })
                || geom::point_to_entity_distance_clipped(middle, kind, leaf.xform, box_world)
                    .is_finite()
        };
        if hit {
            seen.insert(handle);
            out.push(handle);
        }
    });
    out
}

/// An object snap mode, in the order that settles a tie between two equally near snaps.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SnapMode {
    End,
    Mid,
    Center,
    Int,
    Perp,
    Quad,
    Node,
    Nearest,
}

impl SnapMode {
    pub const ALL: [Self; 8] = [
        Self::End,
        Self::Mid,
        Self::Center,
        Self::Int,
        Self::Perp,
        Self::Quad,
        Self::Node,
        Self::Nearest,
    ];

    pub const fn name(self) -> &'static str {
        match self {
            Self::End => "end",
            Self::Mid => "mid",
            Self::Center => "center",
            Self::Int => "int",
            Self::Perp => "perp",
            Self::Quad => "quad",
            Self::Node => "node",
            Self::Nearest => "nearest",
        }
    }

    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|mode| mode.name() == name)
    }
}

/// A set of [`SnapMode`]s, collected from an iterator of them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct SnapModes(u8);

impl SnapModes {
    pub const ALL: Self = Self(u8::MAX);

    pub const fn has(self, mode: SnapMode) -> bool {
        self.0 & (1 << mode as u8) != 0
    }
}

impl FromIterator<SnapMode> for SnapModes {
    fn from_iter<I: IntoIterator<Item = SnapMode>>(modes: I) -> Self {
        Self(
            modes
                .into_iter()
                .fold(0, |bits, mode| bits | 1 << mode as u8),
        )
    }
}

/// A snapped point and the [`SnapMode::name`] that found it.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SnapHit {
    pub x: f64,
    pub y: f64,
    pub kind: &'static str,
}

/// Geometry a cursor snaps to, in world coordinates.
enum Prim {
    Seg(Point, Point),
    /// Counterclockwise from the angle `start` over `sweep` radians; a circle sweeps `TAU`.
    Arc {
        c: Point,
        r: f64,
        start: f64,
        sweep: f64,
    },
    Node(Point),
}

impl Prim {
    /// A polyline segment: a line, or the arc of `bulge = tan(sweep / 4)`, positive when it
    /// runs counterclockwise from `a` to `b`.
    fn bulged(a: Point, b: Point, bulge: f64) -> Self {
        if bulge.abs() < 1e-9 {
            return Self::Seg(a, b);
        }
        let k = (1.0 / bulge - bulge) / 4.0;
        let c = Point::new(
            (a.x + b.x) / 2.0 - k * (b.y - a.y),
            (a.y + b.y) / 2.0 + k * (b.x - a.x),
        );
        let from = if bulge > 0.0 { a } else { b };
        Self::Arc {
            c,
            r: c.dist(a),
            start: (from.y - c.y).atan2(from.x - c.x),
            sweep: 4.0 * bulge.abs().atan(),
        }
    }

    fn bbox(&self) -> Aabb {
        match *self {
            Self::Seg(a, b) => Aabb::from_point(a).union(Aabb::from_point(b)),
            Self::Arc { c, r, .. } => Aabb::from_point(c).expand(r),
            Self::Node(p) => Aabb::from_point(p),
        }
    }
}

/// What a leaf offers to snap to. A curve under a transform that is not a similarity is
/// flattened to within `chord_err` (polyline) or left out (circle, arc).
fn leaf_prims(leaf: &VisitedLeaf<'_>, chord_err: f64, out: &mut Vec<Prim>) {
    let m = leaf.xform;
    match &leaf.entity.kind {
        EntityKind::Line { a, b } => out.push(Prim::Seg(m.apply(*a), m.apply(*b))),
        EntityKind::Polyline { verts, closed } => {
            let verts = geom::transform_polyline_segments(verts, *closed, m, chord_err);
            let ends = verts
                .iter()
                .skip(1)
                .chain(verts.first().filter(|_| *closed));
            for (&(a, bulge), &(b, _)) in verts.iter().zip(ends) {
                out.push(Prim::bulged(a, b, bulge));
            }
        }
        EntityKind::Circle { center, radius } => {
            if let Some((c, r, start, _)) = geom::transform_arc(*center, *radius, 0.0, TAU, m) {
                let sweep = TAU;
                out.push(Prim::Arc { c, r, start, sweep });
            }
        }
        EntityKind::Arc {
            center,
            radius,
            start_rad,
            end_rad,
        } => {
            let arc = geom::transform_arc(*center, *radius, *start_rad, *end_rad, m);
            if let Some((c, r, start, end)) = arc {
                let sweep = end - start;
                out.push(Prim::Arc { c, r, start, sweep });
            }
        }
        EntityKind::Text { pos, .. } => out.push(Prim::Node(m.apply(*pos))),
        _ => {}
    }
}

fn lerp(a: Point, b: Point, t: f64) -> Point {
    Point::new(a.x + t * (b.x - a.x), a.y + t * (b.y - a.y))
}

/// Where `p` projects onto the line through `a` and `b`: 0 at `a`, 1 at `b`.
fn project(p: Point, a: Point, b: Point) -> f64 {
    let (dx, dy) = (b.x - a.x, b.y - a.y);
    let len2 = dx * dx + dy * dy;
    if len2 == 0.0 {
        return 0.0;
    }
    ((p.x - a.x) * dx + (p.y - a.y) * dy) / len2
}

/// Where the segments `a`-`b` and `c`-`d` cross. `None` when they are apart or parallel.
fn seg_intersection(a: Point, b: Point, c: Point, d: Point) -> Option<Point> {
    let (rx, ry, sx, sy) = (b.x - a.x, b.y - a.y, d.x - c.x, d.y - c.y);
    let den = rx * sy - ry * sx;
    if den == 0.0 {
        return None;
    }
    let t = ((c.x - a.x) * sy - (c.y - a.y) * sx) / den;
    let u = ((c.x - a.x) * ry - (c.y - a.y) * rx) / den;
    ((0.0..=1.0).contains(&t) && (0.0..=1.0).contains(&u)).then(|| lerp(a, b, t))
}

/// The object snap for a cursor at `world_pt`: the nearest point within `tol` that one of
/// `modes` finds on shown geometry, blocks included. `nearest` yields to every other mode, and
/// `perp` is the foot of the perpendicular from `last_pt`. `int` is where two straight segments
/// cross, and `node` the insertion point of a text or of a top-level INSERT.
pub fn snap_point(
    drawing: &Drawing,
    world_pt: Point,
    tol: f64,
    last_pt: Option<Point>,
    modes: SnapModes,
    visible_layers: Option<&HashSet<String>>,
) -> Option<SnapHit> {
    // No tolerance leaves nothing in reach, and nothing to flatten curves to.
    if tol.partial_cmp(&0.0) != Some(std::cmp::Ordering::Greater) {
        return None;
    }
    let view = Aabb::from_point(world_pt).expand(tol);
    let mut prims = Vec::new();
    walk_viewport(drawing, view, 0.0, &mut |leaf| {
        if shown(&leaf.style, visible_layers) {
            leaf_prims(&leaf, tol / 16.0, &mut prims);
        }
    });
    drawing.bvh.query(view, 0.0, &mut |i| {
        let entity = &drawing.entities[i as usize];
        if let EntityKind::Insert { origin, ocs, .. } = entity.kind {
            let style = resolve_effective_style(drawing, &entity.style, None);
            if entity.visible && shown(&style, visible_layers) {
                prims.push(Prim::Node(ocs.apply(origin)));
            }
        }
    });
    prims.retain(|prim| prim.bbox().intersects(view));

    let mut best: Option<(SnapMode, f64, Point)> = None;
    let mut offer = |mode: SnapMode, p: Point| {
        let rank = |mode: SnapMode, dist: f64| (mode == SnapMode::Nearest, dist, mode as u8);
        let dist = p.dist(world_pt);
        let better = best.is_none_or(|(held, d, _)| rank(mode, dist) < rank(held, d));
        if modes.has(mode) && dist <= tol && better {
            best = Some((mode, dist, p));
        }
    };
    for (i, prim) in prims.iter().enumerate() {
        match *prim {
            Prim::Seg(a, b) => {
                offer(SnapMode::End, a);
                offer(SnapMode::End, b);
                offer(SnapMode::Mid, lerp(a, b, 0.5));
                let foot = last_pt.map(|from| project(from, a, b));
                if let Some(t) = foot.filter(|t| (0.0..=1.0).contains(t)) {
                    offer(SnapMode::Perp, lerp(a, b, t));
                }
                let t = project(world_pt, a, b).clamp(0.0, 1.0);
                offer(SnapMode::Nearest, lerp(a, b, t));
                for other in &prims[i + 1..] {
                    if let Prim::Seg(c, d) = *other
                        && let Some(crossing) = seg_intersection(a, b, c, d)
                    {
                        offer(SnapMode::Int, crossing);
                    }
                }
            }
            Prim::Arc { c, r, start, sweep } => {
                let at = |angle: f64| Point::new(c.x + r * angle.cos(), c.y + r * angle.sin());
                let toward = |p: Point| (p.y - c.y).atan2(p.x - c.x);
                // Whether the arc passes the angle, give or take the rounding of its ends.
                let on = |angle: f64| (angle - start + 1e-9).rem_euclid(TAU) <= sweep + 2e-9;
                offer(SnapMode::Center, c);
                if sweep < TAU {
                    offer(SnapMode::End, at(start));
                    offer(SnapMode::End, at(start + sweep));
                    offer(SnapMode::Mid, at(start + sweep / 2.0));
                }
                for quadrant in [0.0, FRAC_PI_2, PI, PI + FRAC_PI_2] {
                    if on(quadrant) {
                        offer(SnapMode::Quad, at(quadrant));
                    }
                }
                let feet = last_pt.map(|from| [toward(from), toward(from) + PI]);
                for angle in feet.into_iter().flatten() {
                    if on(angle) {
                        offer(SnapMode::Perp, at(angle));
                    }
                }
                // Beside an open arc, its nearest point is the end the cursor is past.
                for angle in [toward(world_pt), start, start + sweep] {
                    if on(angle) {
                        offer(SnapMode::Nearest, at(angle));
                    }
                }
            }
            Prim::Node(p) => offer(SnapMode::Node, p),
        }
    }
    best.map(|(mode, _, p)| SnapHit {
        x: p.x,
        y: p.y,
        kind: mode.name(),
    })
}

#[cfg(test)]
mod tests {
    use acadrust::entities::{Dimension, DimensionLinear, UnknownEntity};
    use acadrust::types::Color;
    use serde_json::{Value, json};

    use super::*;
    use crate::load::translate_document;
    use crate::spatial::index_drawing;

    const fn assert_shareable<T: Clone + Send + Sync>() {}
    const _: () = assert_shareable::<EditSession>();

    /// A block TAG of one line, placed once with two attributes, beside a long line, a diagonal
    /// one, and a half circle drawn as a bulged polyline.
    const TAGGED: &str = "0 SECTION\n2 BLOCKS
        0 BLOCK\n8 0\n2 TAG\n70 2\n10 0\n20 0
        0 LINE\n5 A1\n8 0\n10 0\n20 0\n11 4\n21 0
        0 ENDBLK\n8 0
        0 ENDSEC
        0 SECTION\n2 ENTITIES
        0 INSERT\n5 B1\n8 0\n66 1\n2 TAG\n10 10\n20 10
        0 ATTRIB\n5 B2\n8 0\n10 11\n20 11\n40 1\n1 D-01\n2 NO\n70 0
        0 ATTRIB\n5 B3\n8 0\n10 11\n20 12\n40 1\n1 oak\n2 MAT\n70 0
        0 SEQEND\n5 B4\n8 0
        0 LINE\n5 B5\n8 0\n10 0\n20 0\n11 100\n21 0
        0 LINE\n5 B6\n8 0\n10 0\n20 20\n11 10\n21 30
        0 LWPOLYLINE\n5 B7\n8 0\n90 2\n70 0\n10 0\n20 50\n42 1\n10 10\n20 50
        0 ENDSEC\n0 EOF";

    fn tagged() -> EditSession {
        let lines = TAGGED.lines().map(str::trim).filter(|l| !l.is_empty());
        let pairs = lines.map(|l| l.split_once(' ').unwrap());
        let text: String = pairs
            .map(|(code, value)| format!("{code}\r\n{value}\r\n"))
            .collect();
        EditSession::from_bytes("tagged.dxf", text.as_bytes()).unwrap()
    }

    fn blank() -> EditSession {
        EditSession::from_document(CadDocument::new())
    }

    fn apply(session: &mut EditSession, ops: Value) -> Result<EditSummary> {
        let ops: Vec<EditOp> = serde_json::from_value(ops).unwrap();
        session.apply_batch(&ops)
    }

    fn drawing(doc: &CadDocument) -> Drawing {
        let mut drawing = translate_document(doc, "edit.dxf".into(), None, &mut |_| None);
        index_drawing(&mut drawing);
        drawing
    }

    fn round(v: f64) -> f64 {
        (v * 1e6).round() / 1e6 + 0.0
    }

    /// The grips of an entity, which are the points that define it.
    fn points(doc: &CadDocument, handle: &str) -> Vec<(f64, f64)> {
        let grips = grips_for_entity(doc, handle).unwrap();
        grips.iter().map(|g| (round(g.x), round(g.y))).collect()
    }

    fn handle(hex: &str) -> Handle {
        Handle::new(u64::from_str_radix(hex, 16).unwrap())
    }

    /// Every handle Model Space holds: its entities, their attributes, and their SEQENDs.
    fn handles(doc: &CadDocument) -> Vec<u64> {
        let mut out = Vec::new();
        for entity in doc.model_space_entities() {
            out.push(entity.common().handle.value());
            if let EntityType::Insert(insert) = entity {
                out.extend(insert.attributes.iter().map(|a| a.common.handle.value()));
                out.extend(insert.seqend_handle.map(|h| h.value()));
            }
        }
        out.sort_unstable();
        out
    }

    /// The exported DXF read back, which must parse without an error.
    fn reload(session: &EditSession) -> CadDocument {
        let bytes = session.export_dxf_bytes().unwrap();
        let doc = read_document_bytes("out.dxf", &bytes).unwrap();
        let errors = doc.notifications.error_count();
        assert_eq!(errors, 0, "{:?}", doc.notifications);
        doc
    }

    #[test]
    fn every_op_edits_the_document_and_survives_a_dxf_round_trip() {
        let mut s = blank();
        let drawn = apply(
            &mut s,
            json!([
                {"op": "add_line", "x1": 0, "y1": 0, "x2": 10, "y2": 0},
                {"op": "add_polyline", "layer": "WALL", "points": [[0, 0], [4, 0], [4, 3]], "closed": true},
                {"op": "add_rect", "layer": "WALL", "x": 20, "y": 0, "w": 5, "h": 2},
                {"op": "add_circle", "cx": 50, "cy": 50, "r": 5},
                {"op": "add_arc", "cx": 0, "cy": 20, "r": 2, "start_deg": 0, "end_deg": 90},
                {"op": "add_text", "layer": "NOTE", "x": 1, "y": 30, "height": 2.5, "text": "hello"},
            ]),
        )
        .unwrap();
        let [line, pline, rect, circle, arc, text] = &drawn.created_handles[..] else {
            panic!("six entities, not {drawn:?}");
        };
        assert!(drawn.dirty && drawn.can_undo && !drawn.can_redo);
        assert!(drawn.modified_handles.is_empty() && drawn.removed_handles.is_empty());
        assert_eq!(drawn.bbox, Some(Aabb::new(0.0, 0.0, 55.0, 55.0)));
        // A layer that is new is registered as a default one; a missing layer is "0".
        for layer in ["WALL", "NOTE"] {
            let entry = s.doc().layers.get(layer).unwrap();
            assert_eq!(entry.color, Color::Index(7), "{layer}");
            assert!(entry.handle.is_valid(), "{layer}");
        }
        let layer_of = |doc: &CadDocument, hex: &str| {
            let entity = doc.get_entity(handle(hex)).unwrap();
            entity.common().layer.clone()
        };
        assert_eq!(layer_of(s.doc(), line), "0");
        assert_eq!(layer_of(s.doc(), rect), "WALL");

        let edited = apply(
            &mut s,
            json!([
                {"op": "move", "handles": [line], "dx": 1, "dy": 2},
                {"op": "copy", "handles": [circle], "dx": 10, "dy": 0},
                {"op": "rotate", "handles": [rect], "cx": 20, "cy": 0, "angle_deg": 90},
                {"op": "scale", "handles": [pline], "cx": 0, "cy": 0, "factor": 2},
                {"op": "mirror", "handles": [arc], "x1": 0, "y1": 0, "x2": 1, "y2": 0},
                {"op": "set_layer", "handles": [text, line], "layer": "MOVED"},
                {"op": "set_layer", "handles": [text], "layer": "moved"},
                {"op": "edit_text", "handle": text, "text": "bye", "height": 5},
                {"op": "move_grip", "handle": circle, "grip_index": 1, "x": 58, "y": 50},
            ]),
        )
        .unwrap();
        let [copy] = &edited.created_handles[..] else {
            panic!("one copy, not {edited:?}");
        };
        // An entity two operations changed is reported once.
        let modified = [line, rect, pline, arc, text, circle].map(String::as_str);
        assert_eq!(edited.modified_handles, modified);

        let text_of = |doc: &CadDocument| match doc.get_entity(handle(text)) {
            Some(EntityType::Text(t)) => (t.value.clone(), t.height, t.common.layer.clone()),
            other => panic!("a text, not {other:?}"),
        };
        let arc_of = |doc: &CadDocument| {
            let mut all = points(doc, arc);
            let center = all.remove(0);
            all.sort_by(|a, b| a.partial_cmp(b).unwrap());
            (center, all)
        };
        let doc = s.doc();
        assert_eq!(points(doc, line), [(1.0, 2.0), (11.0, 2.0), (6.0, 2.0)]);
        assert_eq!(layer_of(doc, line), "MOVED");
        assert_eq!(points(doc, copy)[..2], [(60.0, 50.0), (65.0, 50.0)]);
        let turned = [(20.0, 0.0), (20.0, 5.0), (18.0, 5.0), (18.0, 0.0)];
        assert_eq!(points(doc, rect), turned);
        assert_eq!(points(doc, pline), [(0.0, 0.0), (8.0, 0.0), (8.0, 6.0)]);
        let mirrored = ((0.0, -20.0), vec![(0.0, -22.0), (2.0, -20.0)]);
        assert_eq!(arc_of(doc), mirrored);
        assert_eq!(text_of(doc), ("bye".to_owned(), 5.0, "MOVED".to_owned()));
        let grown = [
            (50.0, 50.0),
            (58.0, 50.0),
            (50.0, 58.0),
            (42.0, 50.0),
            (50.0, 42.0),
        ];
        assert_eq!(points(doc, circle), grown);

        let erased = apply(&mut s, json!([{"op": "erase", "handles": [line, copy]}])).unwrap();
        assert_eq!(erased.removed_handles, [line.as_str(), copy.as_str()]);
        assert_eq!((erased.bbox, s.doc().entity_count()), (None, 5));

        let back = reload(&s);
        assert_eq!(handles(&back), handles(s.doc()));
        assert_eq!(points(&back, rect), turned);
        assert_eq!(points(&back, pline), [(0.0, 0.0), (8.0, 0.0), (8.0, 6.0)]);
        assert_eq!(arc_of(&back), mirrored);
        assert_eq!(points(&back, circle), grown);
        assert_eq!(text_of(&back), ("bye".to_owned(), 5.0, "MOVED".to_owned()));
        let d = drawing(&back);
        assert!(d.skipped_types.is_empty(), "{:?}", d.skipped_types);
        assert_eq!(d.entities.len(), 5);
        for layer in ["0", "WALL", "NOTE", "MOVED"] {
            assert!(d.layers.contains_key(layer), "{layer}");
        }
    }

    #[test]
    fn a_failing_op_rolls_the_whole_batch_back() {
        let mut s = tagged();
        let before = handles(s.doc());
        let err = apply(
            &mut s,
            json!([
                {"op": "add_line", "layer": "NEW", "x1": 0, "y1": 0, "x2": 1, "y2": 1},
                {"op": "move", "handles": ["B5"], "dx": 5, "dy": 5},
                {"op": "erase", "handles": ["FFFF"]},
            ]),
        )
        .unwrap_err();
        assert_eq!(err.to_string(), "no entity has handle FFFF");
        assert_eq!(handles(s.doc()), before);
        assert_eq!(points(s.doc(), "B5")[0], (0.0, 0.0));
        assert!(!s.doc().layers.contains("NEW"));
        assert!(!s.dirty() && !s.can_undo() && !s.can_redo());

        let unreadable = EditSession::from_bytes("notes.txt", b"").unwrap_err();
        assert!(
            unreadable.to_string().contains(".dwg or .dxf"),
            "{unreadable}"
        );
    }

    #[test]
    fn copies_of_an_insert_get_handles_of_their_own() {
        let mut s = tagged();
        let done = apply(
            &mut s,
            json!([
                {"op": "copy", "handles": ["B1"], "dx": 20, "dy": 0},
                {"op": "mirror", "handles": ["B1"], "x1": 0, "y1": 0, "x2": 0, "y2": 1, "keep_source": true},
            ]),
        )
        .unwrap();
        let [copy, mirrored] = &done.created_handles[..] else {
            panic!("two copies, not {done:?}");
        };
        assert!(done.modified_handles.is_empty());
        assert_eq!(points(s.doc(), "B1"), [(10.0, 10.0)]);
        assert_eq!(points(s.doc(), copy), [(30.0, 10.0)]);
        assert_eq!(points(s.doc(), mirrored), [(-10.0, 10.0)]);

        let back = reload(&s);
        assert_eq!(handles(&back), handles(s.doc()));
        for doc in [s.doc(), &back] {
            // Three INSERTs, each with two attributes and a SEQEND, and the three other entities.
            let all = handles(doc);
            let distinct: HashSet<_> = all.iter().filter(|h| **h != 0).collect();
            assert_eq!((all.len(), distinct.len()), (15, 15), "{all:X?}");
            for hex in ["B1", copy, mirrored] {
                let Some(EntityType::Insert(insert)) = doc.get_entity(handle(hex)) else {
                    panic!("an INSERT at {hex}");
                };
                let values: Vec<_> = insert.attributes.iter().map(|a| a.value.as_str()).collect();
                assert_eq!(values, ["D-01", "oak"], "{hex}");
            }
        }
        let Some(EntityType::Insert(insert)) = s.doc().get_entity(handle(copy)) else {
            panic!("an INSERT at {copy}");
        };
        let owners = insert.attributes.iter().map(|a| a.common.owner_handle);
        assert!(owners.eq([handle(copy); 2]));
    }

    #[test]
    fn undo_and_redo_swap_whole_documents() {
        let mut s = tagged();
        let original = handles(s.doc());
        apply(
            &mut s,
            json!([{"op": "add_circle", "cx": 0, "cy": 0, "r": 1}]),
        )
        .unwrap();
        let one = handles(s.doc());
        apply(
            &mut s,
            json!([
                {"op": "erase", "handles": ["B5"]},
                {"op": "move", "handles": ["B6"], "dx": 1, "dy": 1},
            ]),
        )
        .unwrap();
        let two = handles(s.doc());
        assert_eq!((original.len(), one.len(), two.len()), (7, 8, 7));

        let undone = s.undo().unwrap();
        assert!(undone.dirty && undone.can_undo && undone.can_redo);
        assert_eq!(handles(s.doc()), one);
        assert_eq!(points(s.doc(), "B6")[0], (0.0, 20.0));
        s.undo().unwrap();
        assert_eq!(handles(s.doc()), original);
        assert_eq!(s.undo().unwrap_err().to_string(), "nothing to undo");

        s.redo().unwrap();
        let redone = s.redo().unwrap();
        assert!(redone.can_undo && !redone.can_redo);
        assert_eq!(handles(s.doc()), two);
        assert_eq!(points(s.doc(), "B6")[0], (1.0, 21.0));
        assert_eq!(s.redo().unwrap_err().to_string(), "nothing to redo");

        // A new edit ends the redo history, and the undo history keeps its last MAX_UNDO steps.
        s.undo().unwrap();
        for _ in 0..MAX_UNDO + 5 {
            apply(
                &mut s,
                json!([{"op": "move", "handles": ["B6"], "dx": 1, "dy": 0}]),
            )
            .unwrap();
        }
        assert!(!s.can_redo());
        let shared = s.clone();
        assert!(Arc::ptr_eq(&shared.doc, &s.doc) && Arc::ptr_eq(&shared.undo[0], &s.undo[0]));
        let mut steps = 0;
        while s.undo().is_ok() {
            steps += 1;
        }
        assert_eq!(steps, MAX_UNDO);
        assert_eq!(points(s.doc(), "B6")[0], (5.0, 20.0));
        assert_eq!(points(shared.doc(), "B6")[0], (69.0, 20.0));
    }

    #[test]
    fn dimensions_and_unsupported_mirrors_are_refused() {
        let mut doc = CadDocument::new();
        let dimension = DimensionLinear::new(Vector3::ZERO, Vector3::new(10.0, 0.0, 0.0));
        let dimension = EntityType::Dimension(Box::new(Dimension::Linear(dimension)));
        let dim = format!("{:X}", doc.add_entity(dimension).unwrap());
        let odd = EntityType::Unknown(UnknownEntity::new("ODD"));
        let odd = format!("{:X}", doc.add_entity(odd).unwrap());
        let mut s = EditSession::from_document(doc);
        for op in [
            json!({"op": "move", "handles": [dim], "dx": 1, "dy": 1}),
            json!({"op": "copy", "handles": [dim], "dx": 1, "dy": 1}),
            json!({"op": "rotate", "handles": [dim], "cx": 0, "cy": 0, "angle_deg": 90}),
            json!({"op": "scale", "handles": [dim], "cx": 0, "cy": 0, "factor": 2}),
            json!({"op": "mirror", "handles": [dim], "x1": 0, "y1": 0, "x2": 1, "y2": 0}),
            json!({"op": "move_grip", "handle": dim, "grip_index": 0, "x": 1, "y": 1}),
        ] {
            let err = apply(&mut s, json!([op])).unwrap_err();
            assert_eq!(
                err.to_string(),
                "dimension entities cannot be transformed in v0.16 because their *D display block would become stale",
                "{op}"
            );
        }
        for keep_source in [false, true] {
            let mirror = json!([{"op": "mirror", "handles": [odd], "x1": 0, "y1": 0, "x2": 1, "y2": 0, "keep_source": keep_source}]);
            let err = apply(&mut s, mirror).unwrap_err();
            assert_eq!(err.to_string(), format!("entity {odd} cannot be mirrored"));
        }
        assert!(!s.can_undo() && s.doc().entity_count() == 2);

        // What does not move a dimension still applies to it.
        let kept = apply(
            &mut s,
            json!([
                {"op": "set_layer", "handles": [dim], "layer": "DIMS"},
                {"op": "erase", "handles": [dim]},
            ]),
        )
        .unwrap();
        assert_eq!(kept.removed_handles, [dim.as_str()]);
        assert!(kept.modified_handles.is_empty());
    }

    #[test]
    fn handles_resolve_to_model_space_entities() {
        let mut s = tagged();
        // Attributes stand for their INSERT, which then moves once.
        let moved = apply(
            &mut s,
            json!([{"op": "move", "handles": ["B2", " b1 ", "B3", "B1"], "dx": 1, "dy": 0}]),
        )
        .unwrap();
        assert_eq!(moved.modified_handles, ["B1"]);
        assert_eq!(points(s.doc(), "B3"), [(11.0, 10.0)]);

        // The line inside the block definition is out of reach of every operation.
        for op in [
            json!({"op": "move", "handles": ["B5", "A1"], "dx": 1, "dy": 1}),
            json!({"op": "erase", "handles": ["A1"]}),
            json!({"op": "set_layer", "handles": ["A1"], "layer": "X"}),
            json!({"op": "move_grip", "handle": "A1", "grip_index": 0, "x": 9, "y": 9}),
        ] {
            let err = apply(&mut s, json!([op])).unwrap_err().to_string();
            assert!(err.starts_with("entity A1 is not in Model Space"), "{err}");
        }
        assert!(grips_for_entity(s.doc(), "A1").is_err());
        let Some(EntityType::Line(inner)) = s.doc().get_entity(handle("A1")) else {
            panic!("the line of the block");
        };
        assert_eq!(
            (xy(inner.start), xy(inner.end)),
            (Point::ZERO, Point::new(4.0, 0.0))
        );
        assert_eq!(points(s.doc(), "B5")[0], (0.0, 0.0));

        let err = apply(&mut s, json!([{"op": "erase", "handles": ["wall"]}])).unwrap_err();
        assert!(
            err.to_string().starts_with("invalid handle \"wall\""),
            "{err}"
        );
        let err = apply(
            &mut s,
            json!([{"op": "edit_text", "handle": "B5", "text": "x"}]),
        );
        assert_eq!(
            err.unwrap_err().to_string(),
            "entity B5 is LINE, not TEXT or MTEXT"
        );
    }

    #[test]
    fn box_selection_promotes_block_leaves_to_their_insert() {
        let s = tagged();
        let d = drawing(s.doc());
        let select = |b: [f64; 4], crossing: bool, layers: Option<&HashSet<String>>| {
            select_box(&d, Aabb::new(b[0], b[1], b[2], b[3]), crossing, layers)
        };
        // The block draws (10, 10)-(14, 10), which a window takes whole or not at all.
        assert_eq!(select([9.0, 9.0, 15.0, 10.5], false, None), [0xB1]);
        assert!(select([9.0, 9.0, 12.0, 10.5], false, None).is_empty());
        assert_eq!(select([11.0, 9.0, 12.0, 10.5], true, None), [0xB1]);
        assert!(select([11.0, 5.0, 12.0, 6.0], true, None).is_empty());
        // Its attributes are entities of their own, which an edit resolves to the INSERT.
        assert_eq!(
            select([9.0, 9.0, 40.0, 19.0], false, None),
            [0xB1, 0xB2, 0xB3]
        );

        // A crossing box takes what it touches, not what merely has bounds around it.
        assert!(select([8.0, 21.0, 9.0, 22.0], true, None).is_empty());
        assert_eq!(select([4.0, 24.0, 6.0, 26.0], true, None), [0xB6]);
        assert!(select([4.0, 24.0, 6.0, 26.0], false, None).is_empty());
        assert_eq!(select([-1.0, 19.0, 11.0, 31.0], false, None), [0xB6]);
        assert_eq!(select([4.0, 44.0, 6.0, 46.0], true, None), [0xB7]);

        let everything = [-1e3, -1e3, 1e3, 1e3];
        let all = [0xB1, 0xB2, 0xB3, 0xB5, 0xB6, 0xB7];
        assert_eq!(select(everything, false, None), all);
        assert_eq!(select(everything, true, None), all);
        let layer_0 = HashSet::from(["0".to_owned()]);
        assert_eq!(select(everything, true, Some(&layer_0)), all);
        assert!(select(everything, true, Some(&HashSet::new())).is_empty());
        assert!(select(everything, false, Some(&HashSet::new())).is_empty());
    }

    #[test]
    fn grips_are_moved_by_the_index_they_are_listed_under() {
        let mut s = tagged();
        let drawn = apply(
            &mut s,
            json!([
                {"op": "add_line", "x1": 0, "y1": 0, "x2": 10, "y2": 0},
                {"op": "add_circle", "cx": 50, "cy": 50, "r": 5},
                {"op": "add_arc", "cx": 0, "cy": 0, "r": 2, "start_deg": 0, "end_deg": 90},
                {"op": "add_polyline", "points": [[0, 0], [4, 0], [4, 3]]},
                {"op": "add_text", "x": 1, "y": 30, "height": 2.5, "text": "hello"},
            ]),
        )
        .unwrap();
        let [line, circle, arc, pline, text] = &drawn.created_handles[..] else {
            panic!("five entities, not {drawn:?}");
        };
        let kinds = |handle: &str| -> Vec<(usize, &str)> {
            let grips = grips_for_entity(s.doc(), handle).unwrap();
            grips.iter().map(|g| (g.index, g.kind)).collect()
        };
        assert_eq!(
            kinds(line),
            [(0, "endpoint"), (1, "endpoint"), (2, "midpoint")]
        );
        let quadrants = [1, 2, 3, 4].map(|i| (i, "quadrant"));
        assert_eq!(
            kinds(circle),
            [&[(0, "center")][..], &quadrants[..]].concat()
        );
        assert_eq!(
            kinds(arc),
            [(0, "center"), (1, "endpoint"), (2, "endpoint")]
        );
        assert_eq!(kinds(pline), [(0, "vertex"), (1, "vertex"), (2, "vertex")]);
        for handle in [text.as_str(), "B1", "B2"] {
            assert_eq!(kinds(handle), [(0, "insert")], "{handle}");
        }

        let mut drag = |handle: &str, grip: usize, x: f64, y: f64| {
            let op =
                json!({"op": "move_grip", "handle": handle, "grip_index": grip, "x": x, "y": y});
            apply(&mut s, json!([op])).map(|_| points(s.doc(), handle))
        };
        let dragged = |points: Result<Vec<(f64, f64)>>| points.unwrap();
        // An end moves alone; the midpoint carries the line.
        assert_eq!(
            dragged(drag(line, 0, 0.0, 4.0)),
            [(0.0, 4.0), (10.0, 0.0), (5.0, 2.0)]
        );
        assert_eq!(
            dragged(drag(line, 1, 10.0, 4.0)),
            [(0.0, 4.0), (10.0, 4.0), (5.0, 4.0)]
        );
        assert_eq!(
            dragged(drag(line, 2, 6.0, 0.0)),
            [(1.0, 0.0), (11.0, 0.0), (6.0, 0.0)]
        );
        // The center moves a circle; a quadrant sets its radius.
        assert_eq!(
            dragged(drag(circle, 0, 40.0, 40.0))[..2],
            [(40.0, 40.0), (45.0, 40.0)]
        );
        let wider = [
            (40.0, 40.0),
            (50.0, 40.0),
            (40.0, 50.0),
            (30.0, 40.0),
            (40.0, 30.0),
        ];
        assert_eq!(dragged(drag(circle, 3, 34.0, 48.0)), wider);
        // An end of an arc sets its own angle and the radius.
        assert_eq!(
            dragged(drag(arc, 1, 0.0, -3.0)),
            [(0.0, 0.0), (0.0, -3.0), (0.0, 3.0)]
        );
        assert_eq!(
            dragged(drag(arc, 2, -4.0, 0.0)),
            [(0.0, 0.0), (0.0, -4.0), (-4.0, 0.0)]
        );
        assert_eq!(
            dragged(drag(arc, 0, 1.0, 1.0)),
            [(1.0, 1.0), (1.0, -3.0), (-3.0, 1.0)]
        );
        assert_eq!(
            dragged(drag(pline, 1, 5.0, -1.0)),
            [(0.0, 0.0), (5.0, -1.0), (4.0, 3.0)]
        );
        assert_eq!(dragged(drag(text, 0, 2.0, 31.0)), [(2.0, 31.0)]);
        assert_eq!(dragged(drag("B1", 0, 20.0, 20.0)), [(20.0, 20.0)]);

        let err = drag(line, 3, 0.0, 0.0).unwrap_err();
        assert_eq!(err.to_string(), format!("entity {line} has no grip 3"));
        let err = drag(pline, 3, 0.0, 0.0).unwrap_err();
        assert_eq!(err.to_string(), format!("entity {pline} has no grip 3"));
        // The attributes of an INSERT go where it goes.
        let Some(EntityType::Insert(insert)) = s.doc().get_entity(handle("B1")) else {
            panic!("an INSERT at B1");
        };
        assert_eq!(
            xy(insert.attributes[0].insertion_point),
            Point::new(21.0, 21.0)
        );
    }

    #[test]
    fn object_snap_finds_each_mode() {
        let mut s = blank();
        apply(
            &mut s,
            json!([
                {"op": "add_line", "x1": 0, "y1": 0, "x2": 10, "y2": 0},
                {"op": "add_line", "x1": 7, "y1": -5, "x2": 7, "y2": 3},
                {"op": "add_circle", "cx": 20, "cy": 0, "r": 2},
                {"op": "add_arc", "cx": 30, "cy": 0, "r": 2, "start_deg": 0, "end_deg": 90},
                {"op": "add_text", "layer": "NOTE", "x": 40, "y": 0, "height": 1, "text": "T"},
            ]),
        )
        .unwrap();
        let drawn = drawing(s.doc());
        let tagged = drawing(tagged().doc());
        let snap_in = |d: &Drawing, at: (f64, f64), last: Option<(f64, f64)>, modes: SnapModes| {
            let last = last.map(|(x, y)| Point::new(x, y));
            let hit = snap_point(d, Point::new(at.0, at.1), 0.5, last, modes, None);
            hit.map(|hit| (hit.kind, round(hit.x), round(hit.y)))
        };
        let snap = |x: f64, y: f64| snap_in(&drawn, (x, y), None, SnapModes::ALL);
        let only = |mode: SnapMode| SnapModes::from_iter([mode]);

        // Lines.
        assert_eq!(snap(0.1, 0.1), Some(("end", 0.0, 0.0)));
        assert_eq!(snap(5.1, 0.1), Some(("mid", 5.0, 0.0)));
        assert_eq!(snap(7.1, 0.1), Some(("int", 7.0, 0.0)));
        assert_eq!(snap(2.0, 0.2), Some(("nearest", 2.0, 0.0)));
        let from = Some((3.0, 4.0));
        let perp = snap_in(&drawn, (3.2, 0.1), from, SnapModes::ALL);
        assert_eq!(perp, Some(("perp", 3.0, 0.0)));
        // A snap that is switched off leaves the next one, and "nearest" is the last resort.
        let nearest = snap_in(&drawn, (0.1, 0.1), None, only(SnapMode::Nearest));
        assert_eq!(nearest, Some(("nearest", 0.1, 0.0)));
        assert_eq!(
            snap_in(&drawn, (5.1, 0.1), None, SnapModes::default()),
            None
        );
        assert_eq!(snap(3.0, 3.0), None);

        // The circle at (20, 0).
        assert_eq!(snap(20.1, 0.1), Some(("center", 20.0, 0.0)));
        assert_eq!(snap(22.1, 0.1), Some(("quad", 22.0, 0.0)));
        assert_eq!(snap(20.1, 2.1), Some(("quad", 20.0, 2.0)));
        assert_eq!(snap(17.9, 0.1), Some(("quad", 18.0, 0.0)));
        assert_eq!(snap(20.1, -2.1), Some(("quad", 20.0, -2.0)));
        let on_circle = (round(20.0 + 2f64.sqrt()), round(2f64.sqrt()));
        assert_eq!(snap(21.5, 1.5), Some(("nearest", on_circle.0, on_circle.1)));
        let perp = snap_in(&drawn, (21.5, 1.5), Some((23.0, 3.0)), SnapModes::ALL);
        assert_eq!(perp, Some(("perp", on_circle.0, on_circle.1)));

        // The quarter arc at (30, 0), which has ends and a midpoint but no quadrant at 180°.
        let on_arc = (round(30.0 + 2f64.sqrt()), round(2f64.sqrt()));
        assert_eq!(snap(30.1, 0.1), Some(("center", 30.0, 0.0)));
        assert_eq!(snap(32.1, 0.1), Some(("end", 32.0, 0.0)));
        assert_eq!(snap(30.1, 2.1), Some(("end", 30.0, 2.0)));
        assert_eq!(snap(31.5, 1.5), Some(("mid", on_arc.0, on_arc.1)));
        let quad = snap_in(&drawn, (32.1, 0.1), None, only(SnapMode::Quad));
        assert_eq!(quad, Some(("quad", 32.0, 0.0)));
        assert_eq!(snap(28.1, 0.0), None);
        // Past the end of the arc, its nearest point is that end.
        let nearest = snap_in(&drawn, (32.1, -0.2), None, only(SnapMode::Nearest));
        assert_eq!(nearest, Some(("nearest", 32.0, 0.0)));

        // A text, and layers that are not shown.
        assert_eq!(snap(40.1, 0.1), Some(("node", 40.0, 0.0)));
        let at = Point::new(40.1, 0.1);
        let layers = HashSet::from(["0".to_owned()]);
        let hidden = snap_point(&drawn, at, 0.5, None, SnapModes::ALL, Some(&layers));
        assert_eq!(hidden, None);
        let layers = HashSet::from(["NOTE".to_owned()]);
        let hit = snap_point(&drawn, at, 0.5, None, SnapModes::ALL, Some(&layers));
        let node = SnapHit {
            x: 40.0,
            y: 0.0,
            kind: "node",
        };
        assert_eq!(hit, Some(node));
        assert_eq!(
            snap_point(&drawn, at, 0.0, None, SnapModes::ALL, None),
            None
        );

        // Geometry inside a block snaps where the INSERT draws it, and the INSERT is a node.
        let snap = |x: f64, y: f64| snap_in(&tagged, (x, y), None, SnapModes::ALL);
        assert_eq!(snap(14.1, 10.1), Some(("end", 14.0, 10.0)));
        assert_eq!(snap(12.1, 10.1), Some(("mid", 12.0, 10.0)));
        assert_eq!(snap(10.1, 10.1), Some(("end", 10.0, 10.0)));
        let node = snap_in(&tagged, (10.1, 10.1), None, only(SnapMode::Node));
        assert_eq!(node, Some(("node", 10.0, 10.0)));
        // The bulged polyline is the lower half of a circle around (5, 50).
        assert_eq!(snap(5.1, 50.1), Some(("center", 5.0, 50.0)));
        assert_eq!(snap(0.1, 50.1), Some(("end", 0.0, 50.0)));
        assert_eq!(snap(5.1, 45.1), Some(("mid", 5.0, 45.0)));
        let quad = snap_in(&tagged, (5.1, 45.1), None, only(SnapMode::Quad));
        assert_eq!(quad, Some(("quad", 5.0, 45.0)));
        assert_eq!(snap(5.1, 55.1), None);

        for mode in SnapMode::ALL {
            assert_eq!(SnapMode::from_name(mode.name()), Some(mode));
            assert!(SnapModes::ALL.has(mode) && only(mode).has(mode));
            assert!(!SnapModes::default().has(mode));
        }
        assert_eq!(SnapMode::from_name("tangent"), None);
    }
}

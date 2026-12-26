//! Compact 2D spatial primitives (`Point`, `Aabb`, `Affine2d`) and 28-byte `FlatBvh`
//! adapted from `BiteFoundry/sililand` (`sililand-phys`) for CAD geometry,
//! plus bottom-up block indexing, effective styles, and lazy `INSERT`/`MINSERT` traversal.

use std::ops::Range;

use smol_str::SmolStr;

use crate::geom;
use crate::model::{
    BlockDef, CadEntity, ColorSpec, Drawing, EffectiveStyle, EntityKind, InfiniteLine, LayerDef,
    LayoutSpace, LeafKey, LineTypeSpec, LineWeightSpec, PlotStyleBinding, RawStyle, Rgba,
};

/// 2D point in model-space `f64` coordinates (`+Y` up).
#[derive(Debug, Clone, Copy, PartialEq, Default, serde::Serialize, serde::Deserialize)]
pub struct Point {
    pub x: f64,
    pub y: f64,
}

impl Point {
    pub const ZERO: Self = Self { x: 0.0, y: 0.0 };

    pub const fn new(x: f64, y: f64) -> Self {
        Self { x, y }
    }

    pub fn dist(self, other: Self) -> f64 {
        (self.x - other.x).hypot(self.y - other.y)
    }
}

/// Axis-aligned bounding box in model-space `f64` coordinates.
#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Aabb {
    pub min_x: f64,
    pub min_y: f64,
    pub max_x: f64,
    pub max_y: f64,
}

impl Aabb {
    /// Contains nothing, intersects nothing, and is the identity of [`Aabb::union`].
    pub const EMPTY: Self = Self::new(
        f64::INFINITY,
        f64::INFINITY,
        f64::NEG_INFINITY,
        f64::NEG_INFINITY,
    );

    pub const fn new(min_x: f64, min_y: f64, max_x: f64, max_y: f64) -> Self {
        Self {
            min_x,
            min_y,
            max_x,
            max_y,
        }
    }

    pub const fn from_point(p: Point) -> Self {
        Self::new(p.x, p.y, p.x, p.y)
    }

    pub fn from_points(pts: impl IntoIterator<Item = Point>) -> Option<Self> {
        let mut iter = pts.into_iter();
        let first = iter.next()?;
        Some(iter.fold(Self::from_point(first), |acc, p| {
            acc.union(Self::from_point(p))
        }))
    }

    pub fn is_empty(self) -> bool {
        self.min_x > self.max_x || self.min_y > self.max_y
    }

    pub fn expand(self, by: f64) -> Self {
        Self::new(
            self.min_x - by,
            self.min_y - by,
            self.max_x + by,
            self.max_y + by,
        )
    }

    pub fn width(self) -> f64 {
        (self.max_x - self.min_x).max(0.0)
    }

    pub fn height(self) -> f64 {
        (self.max_y - self.min_y).max(0.0)
    }

    pub fn max_side(self) -> f64 {
        self.width().max(self.height())
    }

    pub fn union(self, other: Self) -> Self {
        Self::new(
            self.min_x.min(other.min_x),
            self.min_y.min(other.min_y),
            self.max_x.max(other.max_x),
            self.max_y.max(other.max_y),
        )
    }

    pub fn intersects(self, other: Self) -> bool {
        self.min_x <= other.max_x
            && self.max_x >= other.min_x
            && self.min_y <= other.max_y
            && self.max_y >= other.min_y
    }
}

/// 2D affine transform: `x' = a*x + b*y + tx`, `y' = c*x + d*y + ty`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Affine2d {
    pub a: f64,
    pub b: f64,
    pub c: f64,
    pub d: f64,
    pub tx: f64,
    pub ty: f64,
}

impl Default for Affine2d {
    fn default() -> Self {
        Self::IDENTITY
    }
}

impl Affine2d {
    pub const IDENTITY: Self = Self {
        a: 1.0,
        b: 0.0,
        c: 0.0,
        d: 1.0,
        tx: 0.0,
        ty: 0.0,
    };

    /// CAD `INSERT` transform order:
    /// translate by `-base` -> scale `(sx, sy)` -> rotate CCW `angle_rad` -> translate by `origin`.
    pub fn from_insert(origin: Point, base: Point, sx: f64, sy: f64, angle_rad: f64) -> Self {
        let (sin, cos) = angle_rad.sin_cos();
        let a = cos * sx;
        let b = -sin * sy;
        let c = sin * sx;
        let d = cos * sy;
        let tx = origin.x - (a * base.x + b * base.y);
        let ty = origin.y - (c * base.x + d * base.y);
        Self { a, b, c, d, tx, ty }
    }

    /// Compose `self` first, then `parent`: `parent(self(p))`.
    pub fn then(self, parent: Self) -> Self {
        Self {
            a: parent.a * self.a + parent.b * self.c,
            b: parent.a * self.b + parent.b * self.d,
            c: parent.c * self.a + parent.d * self.c,
            d: parent.c * self.b + parent.d * self.d,
            tx: parent.a * self.tx + parent.b * self.ty + parent.tx,
            ty: parent.c * self.tx + parent.d * self.ty + parent.ty,
        }
    }

    pub fn det(self) -> f64 {
        self.a * self.d - self.b * self.c
    }

    /// Largest factor by which the linear part can grow a box side, at any rotation.
    pub fn max_abs_row_sum(self) -> f64 {
        (self.a.abs() + self.b.abs()).max(self.c.abs() + self.d.abs())
    }

    /// Inverse transform, or `None` for degenerate (zero-area) scales.
    pub fn inverse(self) -> Option<Self> {
        let det = self.det();
        if !det.is_finite() || det.abs() < 1e-18 {
            return None;
        }
        let inv = 1.0 / det;
        let a = self.d * inv;
        let b = -self.b * inv;
        let c = -self.c * inv;
        let d = self.a * inv;
        let tx = -(a * self.tx + b * self.ty);
        let ty = -(c * self.tx + d * self.ty);
        Some(Self { a, b, c, d, tx, ty })
    }

    pub fn apply(self, p: Point) -> Point {
        Point::new(
            self.a * p.x + self.b * p.y + self.tx,
            self.c * p.x + self.d * p.y + self.ty,
        )
    }

    pub fn apply_aabb(self, b: Aabb) -> Aabb {
        let corners = [
            self.apply(Point::new(b.min_x, b.min_y)),
            self.apply(Point::new(b.max_x, b.min_y)),
            self.apply(Point::new(b.max_x, b.max_y)),
            self.apply(Point::new(b.min_x, b.max_y)),
        ];
        corners
            .into_iter()
            .fold(Aabb::from_point(corners[0]), |acc, p| {
                acc.union(Aabb::from_point(p))
            })
    }
}

const LEAF_MAX: usize = 16;

/// Flat depth-first bounding volume hierarchy with outward-rounded `f32` boxes and `max_extent` LOD.
#[derive(Debug, Clone, Default)]
pub struct FlatBvh {
    nodes: Vec<BvhNode>,
    indices: Vec<u32>,
}

#[derive(Debug, Clone, Copy, Default)]
struct BvhNode {
    bbox: Aabb32,
    max_extent: f32,
    start: u32,
    count: u32,
}

#[derive(Debug, Clone, Copy, Default)]
struct Aabb32 {
    min_x: f32,
    min_y: f32,
    max_x: f32,
    max_y: f32,
}

impl Aabb32 {
    fn enclosing(b: Aabb) -> Self {
        Self {
            min_x: floor_f32(b.min_x),
            min_y: floor_f32(b.min_y),
            max_x: ceil_f32(b.max_x),
            max_y: ceil_f32(b.max_y),
        }
    }

    fn intersects(self, other: Self) -> bool {
        self.min_x <= other.max_x
            && self.max_x >= other.min_x
            && self.min_y <= other.max_y
            && self.max_y >= other.min_y
    }
}

fn floor_f32(x: f64) -> f32 {
    let f = x as f32;
    if f64::from(f) > x { f.next_down() } else { f }
}

fn ceil_f32(x: f64) -> f32 {
    let f = x as f32;
    if f64::from(f) < x { f.next_up() } else { f }
}

fn nodes_for(n: usize) -> usize {
    if n <= LEAF_MAX {
        1
    } else {
        1 + nodes_for(n / 2) + nodes_for(n - n / 2)
    }
}

struct Sub<'a> {
    nodes: &'a mut [BvhNode],
    items: &'a mut [u32],
    at: u32,
    lo: usize,
}

impl<'a> Sub<'a> {
    fn split(self, boxes: &[Aabb]) -> Option<(Sub<'a>, Sub<'a>)> {
        let (nodes, items, at, lo) = (self.nodes, self.items, self.at, self.lo);
        let mut bbox = boxes[items[0] as usize];
        let mut max_extent = 0.0_f64;
        for &i in items.iter() {
            let b = boxes[i as usize];
            bbox = bbox.union(b);
            // A point is never too small to see.
            let is_point = b.max_side() == 0.0 && !b.is_empty();
            max_extent = max_extent.max(if is_point {
                f64::INFINITY
            } else {
                b.max_side()
            });
        }
        let (node, nodes) = nodes.split_first_mut().expect("a node per subtree");
        *node = BvhNode {
            bbox: Aabb32::enclosing(bbox),
            max_extent: ceil_f32(max_extent),
            start: lo as u32,
            count: items.len() as u32,
        };
        if items.len() <= LEAF_MAX {
            items.sort_unstable();
            return None;
        }
        let along_x = bbox.width() >= bbox.height();
        let centre = |i: &u32| {
            let b = boxes[*i as usize];
            if along_x {
                b.min_x + b.max_x
            } else {
                b.min_y + b.max_y
            }
        };
        let mid = items.len() / 2;
        items.select_nth_unstable_by(mid, |a, b| centre(a).total_cmp(&centre(b)).then(a.cmp(b)));
        let (left, right) = nodes.split_at_mut(nodes_for(mid));
        let (low, high) = items.split_at_mut(mid);
        let second = at + 1 + left.len() as u32;
        (node.start, node.count) = (second, 0);
        Some((
            Sub {
                nodes: left,
                items: low,
                at: at + 1,
                lo,
            },
            Sub {
                nodes: right,
                items: high,
                at: second,
                lo: lo + mid,
            },
        ))
    }

    fn fill(self, boxes: &[Aabb]) {
        if let Some((low, high)) = self.split(boxes) {
            low.fill(boxes);
            high.fill(boxes);
        }
    }
}

impl FlatBvh {
    pub fn build(boxes: &[Aabb]) -> Self {
        if boxes.is_empty() {
            return Self::default();
        }
        let n = boxes.len();
        let mut nodes = vec![BvhNode::default(); nodes_for(n)];
        let mut indices: Vec<u32> = (0..n as u32).collect();
        Sub {
            nodes: &mut nodes,
            items: &mut indices,
            at: 0,
            lo: 0,
        }
        .fill(boxes);
        Self { nodes, indices }
    }

    pub fn is_empty(&self) -> bool {
        self.nodes.is_empty()
    }

    pub fn node_count(&self) -> usize {
        self.nodes.len()
    }

    /// Visit candidate item indices whose enclosing BVH leaf intersects `view`
    /// and whose subtree `max_extent >= min_extent`.
    pub fn query(&self, view: Aabb, min_extent: f64, on_hit: &mut impl FnMut(u32)) {
        if self.nodes.is_empty() {
            return;
        }
        self.query_node(0, Aabb32::enclosing(view), min_extent, on_hit);
    }

    fn query_node(&self, root: u32, view: Aabb32, min_extent: f64, on_hit: &mut impl FnMut(u32)) {
        let n = self.nodes[root as usize];
        if !n.bbox.intersects(view) || f64::from(n.max_extent) < min_extent {
            return;
        }
        if n.count == 0 {
            self.query_node(root + 1, view, min_extent, on_hit);
            self.query_node(n.start, view, min_extent, on_hit);
        } else {
            for &i in &self.indices[n.start as usize..][..n.count as usize] {
                on_hit(i);
            }
        }
    }
}

/// `INSERT`/`MINSERT` placement: `world(p) = frame([col*dc, row*dr] + S * (p - base))` with
/// `frame = parent * ocs * translate(origin) * R(rotation)`.
pub(crate) struct InsertGrid {
    pub(crate) block_idx: u32,
    /// `S * (p - base)`: block coordinates to the array cell at `(0, 0)`.
    scale: Affine2d,
    /// Pre-rotation array coordinates to the parent's (or world) coordinates.
    frame: Affine2d,
    pub(crate) cols: u16,
    pub(crate) rows: u16,
    col_spacing: f64,
    row_spacing: f64,
}

impl InsertGrid {
    /// `None` for leaf entities.
    pub(crate) fn new(kind: &EntityKind, blocks: &[BlockDef], parent: Affine2d) -> Option<Self> {
        let EntityKind::Insert {
            block_idx,
            origin,
            sx,
            sy,
            rotation,
            ocs,
            cols,
            rows,
            col_spacing,
            row_spacing,
        } = *kind
        else {
            return None;
        };
        let base = blocks[block_idx as usize].base_point;
        Some(Self {
            block_idx,
            scale: Affine2d::from_insert(Point::ZERO, base, sx, sy, 0.0),
            frame: Affine2d::from_insert(origin, Point::ZERO, 1.0, 1.0, rotation)
                .then(ocs)
                .then(parent),
            cols,
            rows,
            col_spacing,
            row_spacing,
        })
    }

    pub(crate) fn cell_xform(&self, col: u16, row: u16) -> Affine2d {
        let mut cell = self.scale;
        cell.tx += f64::from(col) * self.col_spacing;
        cell.ty += f64::from(row) * self.row_spacing;
        cell.then(self.frame)
    }

    /// Bounds of the whole array: cell offsets are linear, so the corner cells span it.
    fn bbox(&self, block_bbox: Aabb) -> Aabb {
        let (c, r) = (self.cols.max(1) - 1, self.rows.max(1) - 1);
        [(c, 0), (0, r), (c, r)].into_iter().fold(
            self.cell_xform(0, 0).apply_aabb(block_bbox),
            |acc, (c, r)| acc.union(self.cell_xform(c, r).apply_aabb(block_bbox)),
        )
    }

    /// Column and row ranges whose cells can intersect the world `view` (all without one).
    fn visible_cells(&self, block_bbox: Aabb, view: Option<Aabb>) -> (Range<u16>, Range<u16>) {
        let Some(v) = view.and_then(|v| view_in(self.frame, v)) else {
            return (0..self.cols, 0..self.rows);
        };
        let b = self.scale.apply_aabb(block_bbox);
        (
            visible_steps(
                b.min_x,
                b.max_x,
                self.col_spacing,
                self.cols,
                v.min_x,
                v.max_x,
            ),
            visible_steps(
                b.min_y,
                b.max_y,
                self.row_spacing,
                self.rows,
                v.min_y,
                v.max_y,
            ),
        )
    }
}

/// Steps `k < count` for which `[lo, hi] + k * step` meets `[view_lo, view_hi]`.
fn visible_steps(
    lo: f64,
    hi: f64,
    step: f64,
    count: u16,
    view_lo: f64,
    view_hi: f64,
) -> Range<u16> {
    if step == 0.0 {
        let visible = lo <= view_hi && hi >= view_lo;
        return 0..if visible { count } else { 0 };
    }
    let (t0, t1) = ((view_lo - hi) / step, (view_hi - lo) / step);
    // Float-to-integer casts saturate, which clamps to the array.
    let first = t0.min(t1).ceil().max(0.0) as u16;
    let end = (t0.max(t1).floor() + 1.0).max(0.0) as u16;
    first..end.min(count)
}

/// World `view` in the source coordinates of `xform`, padded by its rounding error.
/// `None` when `xform` is degenerate and cannot be used for culling.
pub(crate) fn view_in(xform: Affine2d, view: Aabb) -> Option<Aabb> {
    let inv = xform.inverse()?;
    let magnitude = [
        view.min_x, view.min_y, view.max_x, view.max_y, xform.tx, xform.ty,
    ]
    .into_iter()
    .fold(0.0_f64, |acc, v| acc.max(v.abs()));
    let pad = 1e-14 * magnitude * inv.max_abs_row_sum();
    Some(inv.apply_aabb(view).expand(pad))
}

/// True for a box too small to draw at the level of detail `min_extent`. A box without a size is
/// a point, which is drawn however far the view is zoomed out.
pub(crate) fn is_too_small(bbox: Aabb, min_extent: f64) -> bool {
    0.0 < bbox.max_side() && bbox.max_side() < min_extent
}

/// What `a` and `b` share, or `None` when they are apart.
pub(crate) fn intersect_aabb(a: Aabb, b: Aabb) -> Option<Aabb> {
    let shared = Aabb::new(
        a.min_x.max(b.min_x),
        a.min_y.max(b.min_y),
        a.max_x.min(b.max_x),
        a.max_y.min(b.max_y),
    );
    (!shared.is_empty()).then_some(shared)
}

/// Build bottom-up block bounding boxes, per-block `FlatBvh`, the `FlatBvh` of Model Space and of
/// each layout, and circular-block cycle diagnostics (`drawing.skipped_cycles`).
///
/// Entities without geometry (empty polylines, cyclic or empty `INSERT`s) get [`Aabb::EMPTY`].
pub fn index_drawing(drawing: &mut Drawing) {
    let mut indexer = BlockIndexer {
        indexed: vec![false; drawing.blocks.len()],
        blocks: std::mem::take(&mut drawing.blocks),
        ancestors: Vec::new(),
        cycles: Vec::new(),
    };
    for idx in 0..indexer.blocks.len() {
        if !indexer.indexed[idx] {
            indexer.index_block(idx as u32);
        }
    }
    drawing.blocks = indexer.blocks;
    drawing.skipped_cycles = indexer.cycles;
    // A block shows the XLINEs and RAYs of the blocks it inserts.
    let blocks = &mut drawing.blocks;
    (blocks.iter_mut()).for_each(|b| b.has_infinite = !b.infinite_entities.is_empty());
    while let Some(i) = (0..blocks.len()).find(|&i| {
        !blocks[i].has_infinite && (blocks[i].entities.iter()).any(|e| inserts_infinite(e, blocks))
    }) {
        blocks[i].has_infinite = true;
    }
    drawing.entity_bboxes = root_bboxes(&drawing.entities, &drawing.blocks);
    if !drawing.nested_solid_wires.is_empty() {
        let mut owners: std::collections::HashMap<_, _> = drawing
            .entities
            .iter()
            .zip(&mut drawing.entity_bboxes)
            .map(|(e, b)| (e.handle, b))
            .collect();
        for wire in &drawing.nested_solid_wires {
            if let Some(bounds) = owners.get_mut(&wire.instance_path[0].0) {
                **bounds = bounds.union(wire.bbox);
            }
        }
    }
    drawing.world_bbox = union_all(&drawing.entity_bboxes);
    drawing.bvh = FlatBvh::build(&drawing.entity_bboxes);
    for layout in &mut drawing.layouts {
        layout.entity_bboxes = root_bboxes(&layout.entities, &drawing.blocks);
        layout.bvh = FlatBvh::build(&layout.entity_bboxes);
        let frames = layout.viewports.iter().map(|vp| vp.clip_rect);
        layout.bbox = frames.fold(union_all(&layout.entity_bboxes), |bbox, frame| {
            Some(bbox.map_or(frame, |b| b.union(frame)))
        });
    }
}

/// True for an INSERT of a block with XLINEs or RAYs somewhere under it.
fn inserts_infinite(entity: &CadEntity, blocks: &[BlockDef]) -> bool {
    matches!(entity.kind, EntityKind::Insert { block_idx, .. } if blocks[block_idx as usize].has_infinite)
}

/// Bounds of Model Space or layout entities over already indexed `blocks`.
fn root_bboxes(entities: &[CadEntity], blocks: &[BlockDef]) -> Vec<Aabb> {
    entities
        .iter()
        .map(|e| {
            match InsertGrid::new(&e.kind, blocks, Affine2d::IDENTITY) {
                Some(grid) => blocks[grid.block_idx as usize]
                    .local_bbox
                    .map(|b| grid.bbox(b)),
                None => geom::entity_display_bbox(&e.kind, Affine2d::IDENTITY),
            }
            .unwrap_or(Aabb::EMPTY)
        })
        .collect()
}

fn union_all(boxes: &[Aabb]) -> Option<Aabb> {
    boxes
        .iter()
        .copied()
        .filter(|b| !b.is_empty())
        .reduce(Aabb::union)
}

struct BlockIndexer {
    blocks: Vec<BlockDef>,
    /// Blocks outside any cycle whose bounds are final and reusable everywhere.
    indexed: Vec<bool>,
    /// Blocks being expanded, outermost first.
    ancestors: Vec<u32>,
    cycles: Vec<SmolStr>,
}

impl BlockIndexer {
    /// Index a block after its children. Returns its bounds and the shallowest ancestor depth at
    /// which a cycle was cut (`usize::MAX` if none).
    ///
    /// What a cyclic block contains depends on the ancestors it is reached through, so its
    /// bounds are recomputed per reference and stored only for the outermost expansion, which
    /// covers all others.
    fn index_block(&mut self, idx: u32) -> (Option<Aabb>, usize) {
        let depth = self.ancestors.len();
        self.ancestors.push(idx);
        let mut cut_at = usize::MAX;
        let mut bboxes = Vec::with_capacity(self.blocks[idx as usize].entities.len());
        for i in 0..self.blocks[idx as usize].entities.len() {
            let entity = &self.blocks[idx as usize].entities[i];
            let bbox = match InsertGrid::new(&entity.kind, &self.blocks, Affine2d::IDENTITY) {
                Some(grid) => {
                    let (child_bbox, child_cut_at) = self.child_bbox(grid.block_idx);
                    cut_at = cut_at.min(child_cut_at);
                    child_bbox.map(|b| grid.bbox(b))
                }
                None => geom::entity_display_bbox(&entity.kind, Affine2d::IDENTITY),
            };
            bboxes.push(bbox.unwrap_or(Aabb::EMPTY));
        }
        self.ancestors.pop();
        let local_bbox = union_all(&bboxes);
        let is_cyclic = cut_at <= depth;
        if !is_cyclic || depth == 0 {
            let block = &mut self.blocks[idx as usize];
            block.local_bbox = local_bbox;
            block.bvh = FlatBvh::build(&bboxes);
            block.entity_bboxes = bboxes;
            self.indexed[idx as usize] = !is_cyclic;
        }
        (local_bbox, cut_at)
    }

    fn child_bbox(&mut self, idx: u32) -> (Option<Aabb>, usize) {
        let block = &self.blocks[idx as usize];
        if let Some(depth) = self.ancestors.iter().position(|&a| a == idx) {
            if !self.cycles.contains(&block.name) {
                self.cycles.push(block.name.clone());
            }
            (None, depth)
        } else if self.indexed[idx as usize] {
            (block.local_bbox, usize::MAX)
        } else {
            self.index_block(idx)
        }
    }
}

/// Resolve `RawStyle` against `drawing.layers` and an optional parent `INSERT` [`EffectiveStyle`].
pub fn resolve_effective_style(
    drawing: &Drawing,
    raw: &RawStyle,
    parent: Option<&EffectiveStyle>,
) -> EffectiveStyle {
    const DEFAULT_LINEWEIGHT_MM: f32 = 0.25;
    let layer = match parent {
        Some(p) if raw.layer == "0" => &p.layer,
        _ => &raw.layer,
    };
    let def = drawing.layers.get(layer);
    // A dash pattern travels with the linetype it belongs to, as the color index with its color.
    let (linetype, linetype_id) = match raw.linetype {
        LineTypeSpec::Resolved(linetype) => (linetype, raw.linetype_id),
        LineTypeSpec::ByLayer => def.map_or_else(Default::default, |l| (l.linetype, l.linetype_id)),
        LineTypeSpec::ByBlock => {
            parent.map_or_else(Default::default, |p| (p.linetype, p.linetype_id))
        }
    };
    // The color index travels with the color it names.
    let (rgba, aci) = match raw.color {
        ColorSpec::Fixed(rgba) => (rgba, raw.aci),
        ColorSpec::ByLayer => def.map_or((Rgba::WHITE, Some(7)), |l| (l.color, l.aci)),
        ColorSpec::ByBlock => parent.map_or((Rgba::WHITE, Some(7)), |p| (p.rgba, p.aci)),
    };
    EffectiveStyle {
        layer: layer.clone(),
        rgba,
        aci,
        lineweight_mm: match raw.lineweight {
            LineWeightSpec::Mm(mm) => mm,
            LineWeightSpec::Default => DEFAULT_LINEWEIGHT_MM,
            LineWeightSpec::ByLayer => def.map_or(DEFAULT_LINEWEIGHT_MM, |l| l.lineweight_mm),
            LineWeightSpec::ByBlock => parent.map_or(DEFAULT_LINEWEIGHT_MM, |p| p.lineweight_mm),
        },
        linetype,
        linetype_name: match raw.linetype {
            LineTypeSpec::Resolved(_) => raw.linetype_name.clone(),
            LineTypeSpec::ByLayer => def.and_then(|l| l.linetype_name.clone()),
            LineTypeSpec::ByBlock => parent.and_then(|p| p.linetype_name.clone()),
        },
        linetype_id,
        linetype_scale: raw.linetype_scale,
        plot_style: match &raw.plot_style {
            PlotStyleBinding::Named(name) => Some(name.clone()),
            PlotStyleBinding::ByLayer => def.and_then(|l| l.plot_style.clone()),
            PlotStyleBinding::ByBlock => parent.and_then(|p| p.plot_style.clone()),
        },
        visible: def.is_none_or(LayerDef::is_visible) && parent.is_none_or(|p| p.visible),
    }
}

/// One visited leaf entity during hierarchical viewport or full-drawing traversal.
#[derive(Debug, Clone)]
pub struct VisitedLeaf<'a> {
    pub entity: &'a CadEntity,
    pub key: LeafKey,
    pub xform: Affine2d,
    pub style: EffectiveStyle,
    /// Bounds of what is drawn: the ribbon of a wide polyline, not only its centerline.
    pub world_bbox: Aabb,
}

struct Walker<'a, 'f, F> {
    drawing: &'a Drawing,
    /// World viewport; `None` visits everything.
    view: Option<Aabb>,
    min_extent: f64,
    ancestors: Vec<u32>,
    path: Vec<(u64, u16, u16)>,
    on_leaf: &'f mut F,
}

impl<'a, F: FnMut(VisitedLeaf<'a>)> Walker<'a, '_, F> {
    fn walk_model_space(&mut self) {
        let d = self.drawing;
        self.walk(
            &d.entities,
            &d.entity_bboxes,
            &d.bvh,
            Affine2d::IDENTITY,
            None,
        );
        // These edges have already undergone the full 3D INSERT transform.
        for wire in &d.nested_solid_wires {
            if wire.entity.visible && !self.is_culled(wire.bbox) {
                (self.on_leaf)(VisitedLeaf {
                    entity: &wire.entity,
                    key: LeafKey {
                        instance_path: wire.instance_path.clone(),
                        handle: wire.entity.handle,
                    },
                    xform: Affine2d::IDENTITY,
                    style: resolve_effective_style(d, &wire.entity.style, None),
                    world_bbox: wire.bbox,
                });
            }
        }
    }

    fn is_culled(&self, world_bbox: Aabb) -> bool {
        self.view
            .is_some_and(|v| !world_bbox.intersects(v) || is_too_small(world_bbox, self.min_extent))
    }

    /// Visit one entity list placed by `xform`, in drawing order.
    fn walk(
        &mut self,
        entities: &'a [CadEntity],
        bboxes: &[Aabb],
        bvh: &FlatBvh,
        xform: Affine2d,
        parent: Option<&EffectiveStyle>,
    ) {
        let mut hits: Vec<u32> = Vec::new();
        match self.view.and_then(|v| view_in(xform, v)) {
            Some(local_view) => {
                let local_extent = self.min_extent / xform.max_abs_row_sum();
                bvh.query(local_view, local_extent, &mut |i| hits.push(i));
                hits.sort_unstable();
            }
            None => hits.extend(0..entities.len() as u32),
        }
        for i in hits {
            let (entity, bbox) = (&entities[i as usize], bboxes[i as usize]);
            if !entity.visible || bbox.is_empty() || self.is_culled(xform.apply_aabb(bbox)) {
                continue;
            }
            if let Some(grid) = InsertGrid::new(&entity.kind, &self.drawing.blocks, xform) {
                self.walk_insert(entity, &grid, parent);
                continue;
            }
            // A mapped box is exact only while its sides stay axis-aligned.
            let axis_aligned =
                (xform.b == 0.0 && xform.c == 0.0) || (xform.a == 0.0 && xform.d == 0.0);
            let world_bbox = if axis_aligned {
                xform.apply_aabb(bbox)
            } else {
                geom::entity_display_bbox(&entity.kind, xform).unwrap_or(Aabb::EMPTY)
            };
            if self.is_culled(world_bbox) {
                continue;
            }
            (self.on_leaf)(VisitedLeaf {
                entity,
                key: LeafKey {
                    instance_path: self.path.clone(),
                    handle: entity.handle,
                },
                xform,
                style: resolve_effective_style(self.drawing, &entity.style, parent),
                world_bbox,
            });
        }
    }

    fn walk_insert(
        &mut self,
        insert: &CadEntity,
        grid: &InsertGrid,
        parent: Option<&EffectiveStyle>,
    ) {
        let block = &self.drawing.blocks[grid.block_idx as usize];
        let Some(block_bbox) = block.local_bbox else {
            return;
        };
        // Every cell has the same size, so one too small for the viewport rules out the array.
        let cell = grid.cell_xform(0, 0).apply_aabb(block_bbox);
        if self.ancestors.contains(&grid.block_idx) || is_too_small(cell, self.min_extent) {
            return;
        }
        let style = resolve_effective_style(self.drawing, &insert.style, parent);
        let (cols, rows) = grid.visible_cells(block_bbox, self.view);
        self.ancestors.push(grid.block_idx);
        for row in rows {
            for col in cols.clone() {
                self.path.push((insert.handle, col, row));
                self.walk(
                    &block.entities,
                    &block.entity_bboxes,
                    &block.bvh,
                    grid.cell_xform(col, row),
                    Some(&style),
                );
                self.path.pop();
            }
        }
        self.ancestors.pop();
    }
}

/// Traverse all Model Space and nested `INSERT`/`MINSERT` leaf entities intersecting the finite `view`
/// (with `min_extent` LOD for screen rendering; pass `0.0` for lossless traversal), in drawing order.
/// Requires [`index_drawing`]. Leaves on hidden layers are visited with `style.visible == false`.
pub fn walk_viewport<'a>(
    drawing: &'a Drawing,
    view: Aabb,
    min_extent: f64,
    on_leaf: &mut impl FnMut(VisitedLeaf<'a>),
) {
    Walker {
        drawing,
        view: Some(view),
        min_extent,
        ancestors: Vec::new(),
        path: Vec::new(),
        on_leaf,
    }
    .walk_model_space();
}

/// Traverse every leaf entity in the drawing losslessly (`min_extent = 0.0`, no viewport culling),
/// in drawing order. Requires [`index_drawing`].
pub fn walk_all_leaves<'a>(drawing: &'a Drawing, on_leaf: &mut impl FnMut(VisitedLeaf<'a>)) {
    Walker {
        drawing,
        view: None,
        min_extent: 0.0,
        ancestors: Vec::new(),
        path: Vec::new(),
        on_leaf,
    }
    .walk_model_space();
}

/// Traverse every leaf entity of a Paper Space `layout` losslessly, in drawing order and in the
/// layout's own coordinates. Requires [`index_drawing`].
pub fn walk_layout_leaves<'a>(
    drawing: &'a Drawing,
    layout: &'a LayoutSpace,
    on_leaf: &mut impl FnMut(VisitedLeaf<'a>),
) {
    Walker {
        drawing,
        view: None,
        min_extent: 0.0,
        ancestors: Vec::new(),
        path: Vec::new(),
        on_leaf,
    }
    .walk(
        &layout.entities,
        &root_bboxes(&layout.entities, &drawing.blocks),
        &FlatBvh::default(),
        Affine2d::IDENTITY,
        None,
    );
}

/// [`walk_viewport`] for the entities of a Paper Space `layout`, in the layout's own coordinates.
pub fn walk_layout_viewport<'a>(
    drawing: &'a Drawing,
    layout: &'a LayoutSpace,
    view: Aabb,
    min_extent: f64,
    on_leaf: &mut impl FnMut(VisitedLeaf<'a>),
) {
    Walker {
        drawing,
        view: Some(view),
        min_extent,
        ancestors: Vec::new(),
        path: Vec::new(),
        on_leaf,
    }
    .walk(
        &layout.entities,
        &layout.entity_bboxes,
        &layout.bvh,
        Affine2d::IDENTITY,
        None,
    );
}

/// An XLINE or a RAY as a space shows it: placed by the INSERTs above it, in its effective style.
#[derive(Debug, Clone)]
pub struct VisitedInfinite {
    pub handle: u64,
    pub origin: Point,
    pub dir: Point,
    pub infinite_both: bool,
    pub style: EffectiveStyle,
}

/// Visit the visible XLINEs and RAYs of a space, `lines`, and those of the blocks its `entities`
/// insert, in drawing order. No view rules one out: each reaches every view, wherever the
/// INSERT that places it is. Requires [`index_drawing`].
pub fn walk_infinite_lines(
    drawing: &Drawing,
    entities: &[CadEntity],
    lines: &[InfiniteLine],
    on_line: &mut impl FnMut(VisitedInfinite),
) {
    fn visit(
        drawing: &Drawing,
        (entities, lines): (&[CadEntity], &[InfiniteLine]),
        xform: Affine2d,
        parent: Option<&EffectiveStyle>,
        ancestors: &mut Vec<u32>,
        on_line: &mut impl FnMut(VisitedInfinite),
    ) {
        let end = xform.apply(Point::ZERO);
        for line in lines.iter().filter(|line| line.visible) {
            let dir = xform.apply(line.dir);
            on_line(VisitedInfinite {
                handle: line.handle,
                origin: xform.apply(line.origin),
                dir: Point::new(dir.x - end.x, dir.y - end.y),
                infinite_both: line.infinite_both,
                style: resolve_effective_style(drawing, &line.style, parent),
            });
        }
        let inserts = entities
            .iter()
            .filter(|e| e.visible && inserts_infinite(e, &drawing.blocks));
        for insert in inserts {
            let Some(grid) = InsertGrid::new(&insert.kind, &drawing.blocks, xform) else {
                continue;
            };
            if ancestors.contains(&grid.block_idx) {
                continue;
            }
            let block = &drawing.blocks[grid.block_idx as usize];
            let style = resolve_effective_style(drawing, &insert.style, parent);
            ancestors.push(grid.block_idx);
            for (col, row) in
                (0..grid.rows).flat_map(|row| (0..grid.cols).map(move |col| (col, row)))
            {
                let space = (&block.entities[..], &block.infinite_entities[..]);
                let cell = grid.cell_xform(col, row);
                visit(drawing, space, cell, Some(&style), ancestors, on_line);
            }
            ancestors.pop();
        }
    }

    let (id, mut ancestors) = (Affine2d::IDENTITY, Vec::new());
    visit(
        drawing,
        (entities, lines),
        id,
        None,
        &mut ancestors,
        on_line,
    );
}

/// Traverse every visible `INSERT` / `MINSERT` placement (including nested and empty blocks,
/// skipping cyclic block references and the anonymous blocks drawn for dimensions and tables),
/// calling `on_insert(block_name, &effective_style, placements)` where `placements = cols * rows * parent_multiplier`.
pub fn walk_all_inserts(
    drawing: &Drawing,
    on_insert: &mut impl FnMut(&str, &EffectiveStyle, usize),
) {
    fn visit_list(
        drawing: &Drawing,
        entities: &[CadEntity],
        parent: Option<&EffectiveStyle>,
        multiplier: usize,
        ancestors: &mut Vec<u32>,
        on_insert: &mut impl FnMut(&str, &EffectiveStyle, usize),
    ) {
        for entity in entities {
            if !entity.visible {
                continue;
            }
            if let EntityKind::Insert {
                block_idx,
                cols,
                rows,
                ..
            } = entity.kind
            {
                let Some(block) = drawing.blocks.get(block_idx as usize) else {
                    continue;
                };
                if ancestors.contains(&block_idx)
                    || block.name.starts_with("*D")
                    || block.name.starts_with("*T")
                {
                    continue;
                }
                let style = resolve_effective_style(drawing, &entity.style, parent);
                let count = usize::from(cols.max(1))
                    .saturating_mul(usize::from(rows.max(1)))
                    .saturating_mul(multiplier);
                on_insert(block.name.as_str(), &style, count);
                ancestors.push(block_idx);
                visit_list(
                    drawing,
                    &block.entities,
                    Some(&style),
                    count,
                    ancestors,
                    on_insert,
                );
                ancestors.pop();
            }
        }
    }

    let mut ancestors = Vec::new();
    visit_list(
        drawing,
        &drawing.entities,
        None,
        1,
        &mut ancestors,
        on_insert,
    );
}

/// Find the nearest visible leaf entity within `tol` world units of `query` matching `layer_filter`.
/// Equally near leaves resolve to the one drawn last (on top).
pub fn pick_nearest<'a>(
    drawing: &'a Drawing,
    query: Point,
    tol: f64,
    layer_filter: Option<&dyn Fn(&str) -> bool>,
) -> Option<(VisitedLeaf<'a>, f64)> {
    let mut best: Option<(VisitedLeaf<'a>, f64)> = None;
    let view = Aabb::from_point(query).expand(tol);
    walk_viewport(drawing, view, 0.0, &mut |leaf| {
        if !leaf.style.visible || layer_filter.is_some_and(|accept| !accept(&leaf.style.layer)) {
            return;
        }
        let dist = geom::point_to_entity_distance(query, &leaf.entity.kind, leaf.xform);
        if dist <= best.as_ref().map_or(tol, |(_, d)| *d) {
            best = Some((leaf, dist));
        }
    });
    best
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bvh_node_is_28_bytes() {
        assert_eq!(std::mem::size_of::<BvhNode>(), 28);
    }

    #[test]
    fn affine_insert_non_uniform_and_inverse() {
        let xform = Affine2d::from_insert(
            Point::new(100.0, 50.0),
            Point::new(1.0, 2.0),
            -2.0,
            3.0,
            std::f64::consts::FRAC_PI_2,
        );
        let p = Point::new(4.0, 6.0);
        // (p - base) = (3, 4) -> scale (-6, 12) -> rot +90° (-12, -6) -> +origin (88, 44)
        let q = xform.apply(p);
        assert!((q.x - 88.0).abs() < 1e-12);
        assert!((q.y - 44.0).abs() < 1e-12);
        let back = xform.inverse().unwrap().apply(q);
        assert!((back.x - p.x).abs() < 1e-12);
        assert!((back.y - p.y).abs() < 1e-12);
    }
}

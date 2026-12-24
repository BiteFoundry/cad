//! Compact 2D spatial primitives (`Point`, `Aabb`, `Affine2d`) and 28-byte `FlatBvh`
//! adapted from `BiteFoundry/sililand` (`sililand-phys`) for CAD geometry.

/// 2D point in model-space `f64` coordinates (`+Y` up).
#[derive(Debug, Clone, Copy, PartialEq, Default)]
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
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Aabb {
    pub min_x: f64,
    pub min_y: f64,
    pub max_x: f64,
    pub max_y: f64,
}

impl Aabb {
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

    /// Inverse transform, or `None` for degenerate (zero-area) scales.
    pub fn inverse(self) -> Option<Self> {
        let det = self.a * self.d - self.b * self.c;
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
            max_extent = max_extent.max(b.max_side());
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

/// Build bottom-up block bounding boxes, per-block `FlatBvh`, Model Space `FlatBvh`,
/// and circular-block cycle diagnostics (`drawing.skipped_cycles`).
///
/// Implemented by M1 Worker 1 (`M1-Geom-Spatial`).
pub fn index_drawing(drawing: &mut crate::model::Drawing) {
    let _ = drawing;
}

/// Resolve `RawStyle` against `drawing.layers` and an optional parent `INSERT` [`EffectiveStyle`].
///
/// Implemented by M1 Worker 1 (`M1-Geom-Spatial`).
pub fn resolve_effective_style(
    drawing: &crate::model::Drawing,
    raw: &crate::model::RawStyle,
    parent: Option<&crate::model::EffectiveStyle>,
) -> crate::model::EffectiveStyle {
    let _ = (drawing, parent);
    crate::model::EffectiveStyle {
        layer: raw.layer.clone(),
        rgba: crate::model::Rgba::WHITE,
        lineweight_mm: 0.18,
        linetype: crate::model::ResolvedLineType::Solid,
        visible: true,
    }
}

/// One visited leaf entity during hierarchical viewport or full-drawing traversal.
#[derive(Debug, Clone)]
pub struct VisitedLeaf<'a> {
    pub entity: &'a crate::model::CadEntity,
    pub key: crate::model::LeafKey,
    pub xform: Affine2d,
    pub style: crate::model::EffectiveStyle,
    pub world_bbox: Aabb,
}

/// Traverse all Model Space and nested `INSERT`/`MINSERT` leaf entities intersecting `view`
/// (with `min_extent` LOD for screen rendering; pass `0.0` for lossless traversal).
///
/// Implemented by M1 Worker 1 (`M1-Geom-Spatial`).
pub fn walk_viewport<'a>(
    drawing: &'a crate::model::Drawing,
    view: Aabb,
    min_extent: f64,
    on_leaf: &mut impl FnMut(VisitedLeaf<'a>),
) {
    let _ = (drawing, view, min_extent, on_leaf);
}

/// Traverse every leaf entity in the drawing losslessly (`min_extent = 0.0`, no viewport culling).
///
/// Implemented by M1 Worker 1 (`M1-Geom-Spatial`).
pub fn walk_all_leaves<'a>(
    drawing: &'a crate::model::Drawing,
    on_leaf: &mut impl FnMut(VisitedLeaf<'a>),
) {
    let _ = (drawing, on_leaf);
}

/// Find the nearest leaf entity within `tol` world units of `query` matching `layer_filter`.
///
/// Implemented by M1 Worker 1 (`M1-Geom-Spatial`).
pub fn pick_nearest<'a>(
    drawing: &'a crate::model::Drawing,
    query: Point,
    tol: f64,
    layer_filter: Option<&dyn Fn(&str) -> bool>,
) -> Option<(VisitedLeaf<'a>, f64)> {
    let _ = (drawing, query, tol, layer_filter);
    None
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

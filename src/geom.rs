//! CAD 2D geometry math: bulge arcs, reversal/reflection/non-uniform scaling,
//! local-coordinate closed-loop & `HatchStyle` areas, exact bounding boxes,
//! curve flattening, and point-to-entity pick distance.
//!
//! Implemented by M1 Worker 1 (`M1-Geom-Spatial`).

use crate::model::{CadEntity, EntityKind, HatchLoop, HatchStyle};
use crate::spatial::{Aabb, Affine2d, Point};

/// Exact local bounding box for a non-`Insert` entity (including bulge/arc extrema).
/// Returns `None` for `Insert` (handled bottom-up by `spatial::index_drawing`) or degenerate empty geometry.
pub fn entity_local_bbox(entity: &CadEntity) -> Option<Aabb> {
    let _ = entity;
    None
}

/// Exact length and closed area (computed in local `p - p0` coordinates) of a polyline with bulge.
pub fn polyline_length_and_area(verts: &[(Point, f64)], closed: bool) -> (f64, f64) {
    let _ = (verts, closed);
    (0.0, 0.0)
}

/// Reverse a polyline while properly shifting and negating each segment's bulge.
pub fn reverse_polyline(verts: &[(Point, f64)], closed: bool) -> Vec<(Point, f64)> {
    let _ = closed;
    verts.to_vec()
}

/// Compute `Hatch` area respecting `HatchStyle` (`Normal`, `Outer`, `Ignore`) in local coordinates,
/// optionally multiplied by `|det(xform)|`.
pub fn hatch_area(style: HatchStyle, loops: &[HatchLoop], xform: Affine2d) -> f64 {
    let _ = (style, loops, xform);
    0.0
}

/// Select the boundary loops to fill with `EvenOdd` rule according to `HatchStyle`.
pub fn select_hatch_loops(style: HatchStyle, loops: &[HatchLoop]) -> Vec<usize> {
    let _ = (style, loops);
    Vec::new()
}

/// Shortest Euclidean distance from world `query` point to a transformed leaf `EntityKind`.
pub fn point_to_entity_distance(query: Point, kind: &EntityKind, xform: Affine2d) -> f64 {
    let _ = (query, kind, xform);
    f64::INFINITY
}

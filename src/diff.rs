//! Geometric CAD Diff engine: unit normalization, canonicalization of all supported
//! entities, Pass 1 quantized-hash candidates with true physical tolerance & effective layer,
//! Pass 2 BVH proximity matching (`Unchanged` before `LayerChanged`), and Pass 3 composite
//! handle tracking (`Modified`).
//!
//! Implemented by M2 Worker 3 (`M2-Diff`).

use std::collections::BTreeMap;
use std::f64::consts::{PI, TAU};

use foldhash::{HashMap, HashMapExt, HashSet};
use serde::{Deserialize, Serialize};
use smol_str::SmolStr;

use crate::geom;
use crate::model::{
    Drawing, EffectiveStyle, EntityKind, HatchEdge, HatchLoop, HatchStyle, LeafKey, TextAlign, Unit,
};
use crate::spatial::{Aabb, Affine2d, FlatBvh, Point, walk_all_leaves};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DiffStatus {
    Unchanged,
    Added,
    Removed,
    Modified,
    LayerChanged,
}

#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct DiffOptions {
    /// Physical tolerance in `comparison_unit` (defaults to 1.0 mm converted to `new.unit`).
    pub tol: Option<f64>,
}

/// One resolved leaf geometry snapshot in the comparison coordinate system (units = `report.unit`).
#[derive(Debug, Clone)]
pub struct DiffLeaf {
    pub key: LeafKey,
    pub kind: EntityKind,
    pub xform: Affine2d,
    pub style: EffectiveStyle,
    pub world_bbox: Aabb,
}

/// `Unchanged`, `Modified`, and `LayerChanged` carry both leaves; `Removed` only `old`, `Added` only `new`.
#[derive(Debug, Clone)]
pub struct DiffItem {
    pub status: DiffStatus,
    pub old: Option<DiffLeaf>,
    pub new: Option<DiffLeaf>,
}

/// Region of nearby changes. Its box includes the cluster margin; boxes of different clusters are
/// disjoint. `id` counts from 1 in report order (most items first).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DiffCluster {
    pub id: usize,
    pub min_x: f64,
    pub min_y: f64,
    pub max_x: f64,
    pub max_y: f64,
    pub item_count: usize,
    pub added: usize,
    pub removed: usize,
    pub modified: usize,
    pub layer_changed: usize,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct LayerDelta {
    pub unchanged: usize,
    pub added: usize,
    pub removed: usize,
    pub modified: usize,
    pub layer_changed: usize,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct DiffSummary {
    pub unchanged: usize,
    pub added: usize,
    pub removed: usize,
    pub modified: usize,
    pub layer_changed: usize,
}

/// A text or dimension value that was edited, added, or removed. Moving or restyling a text without
/// changing its words is only a geometric change. Whitespace in the texts is collapsed.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TextChange {
    /// `"DIM"`, `"MTEXT"`, or `"TXT"`.
    pub kind: SmolStr,
    /// Cluster whose box contains `(x, y)`.
    pub cluster_id: Option<usize>,
    pub layer: SmolStr,
    /// `None` when the text was added.
    pub old_text: Option<SmolStr>,
    /// `None` when the text was removed.
    pub new_text: Option<SmolStr>,
    pub x: f64,
    pub y: f64,
    /// Box around the old and the new text, to show the whole change at once.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bbox: Option<Aabb>,
}

#[derive(Debug, Clone)]
pub struct DiffReport {
    pub old_file: String,
    pub new_file: String,
    pub unit: Unit,
    pub tol: f64,
    pub world_bbox: Option<Aabb>,
    pub summary: DiffSummary,
    /// Counts per effective layer. An item with both leaves counts once, on its new layer.
    pub by_layer: BTreeMap<SmolStr, LayerDelta>,
    pub clusters: Vec<DiffCluster>,
    pub items: Vec<DiffItem>,
    /// Sorted by cluster (texts outside every cluster last), layer, y, and x.
    pub text_changes: Vec<TextChange>,
}

impl LayerDelta {
    fn count(&mut self, status: DiffStatus) {
        *match status {
            DiffStatus::Unchanged => &mut self.unchanged,
            DiffStatus::Added => &mut self.added,
            DiffStatus::Removed => &mut self.removed,
            DiffStatus::Modified => &mut self.modified,
            DiffStatus::LayerChanged => &mut self.layer_changed,
        } += 1;
    }

    fn merge(&mut self, other: &Self) {
        self.unchanged += other.unchanged;
        self.added += other.added;
        self.removed += other.removed;
        self.modified += other.modified;
        self.layer_changed += other.layer_changed;
    }

    fn changed(&self) -> usize {
        self.added + self.removed + self.modified + self.layer_changed
    }
}

/// Compare two indexed [`Drawing`]s in `new.unit` coordinates.
///
/// Items are the old leaves in drawing order, followed by the added new leaves.
pub fn diff_drawings(old: &Drawing, new: &Drawing, opts: DiffOptions) -> DiffReport {
    let default_tol = Unit::Millimeters.scale_to(new.unit);
    let tol = opts.tol.unwrap_or(default_tol);
    // Grid size of hash buckets and joints, which has to stay positive for an exact (0) tolerance.
    let cell = if tol > 0.0 { tol } else { default_tol };

    let mut layers: HashMap<SmolStr, u32> = HashMap::new();
    let old_leaves = collect_leaves(old, old.unit.scale_to(new.unit), cell, &mut layers);
    let new_leaves = collect_leaves(new, 1.0, cell, &mut layers);
    let world_bbox = old_leaves
        .iter()
        .chain(&new_leaves)
        .map(|l| l.leaf.world_bbox)
        .reduce(Aabb::union);

    let matches = match_leaves(&old_leaves, &new_leaves, tol, cell);
    let mut unmatched_new: Vec<Option<DiffLeaf>> =
        new_leaves.into_iter().map(|l| Some(l.leaf)).collect();
    let mut items = Vec::with_capacity(old_leaves.len());
    for (old, matched) in old_leaves.into_iter().zip(matches) {
        let (status, new) = match matched {
            Some((j, status)) => (status, unmatched_new[j].take()),
            None => (DiffStatus::Removed, None),
        };
        items.push(DiffItem {
            status,
            old: Some(old.leaf),
            new,
        });
    }
    items.extend(unmatched_new.into_iter().flatten().map(|leaf| DiffItem {
        status: DiffStatus::Added,
        old: None,
        new: Some(leaf),
    }));

    let mut by_layer: BTreeMap<SmolStr, LayerDelta> = BTreeMap::new();
    for item in &items {
        if let Some(leaf) = item.new.as_ref().or(item.old.as_ref()) {
            by_layer
                .entry(leaf.style.layer.clone())
                .or_default()
                .count(item.status);
        }
    }
    let mut total = LayerDelta::default();
    by_layer.values().for_each(|d| total.merge(d));

    let margin = (tol * 20.0).max(world_bbox.map_or(0.0, Aabb::max_side) * 0.01);
    let clusters = cluster_changes(&items, margin);
    DiffReport {
        old_file: old.source_path.display().to_string(),
        new_file: new.source_path.display().to_string(),
        unit: new.unit,
        tol,
        world_bbox,
        summary: DiffSummary {
            unchanged: total.unchanged,
            added: total.added,
            removed: total.removed,
            modified: total.modified,
            layer_changed: total.layer_changed,
        },
        by_layer,
        text_changes: extract_text_changes(old, new, &items, &clusters, tol),
        clusters,
        items,
    }
}

// ── Matching ────────────────────────────────────────────────────────────────

struct Leaf {
    leaf: DiffLeaf,
    shape: Shape,
    layer: u32,
}

/// Every leaf of `drawing` scaled by `scale` into comparison units, in drawing order.
fn collect_leaves(
    drawing: &Drawing,
    scale: f64,
    joint: f64,
    layers: &mut HashMap<SmolStr, u32>,
) -> Vec<Leaf> {
    let to_unit = Affine2d::from_insert(Point::ZERO, Point::ZERO, scale, scale, 0.0);
    let mut out = Vec::new();
    walk_all_leaves(drawing, &mut |v| {
        // Masks and images are not drawn geometry: they never count as a change. Neither does a
        // multileader without text, which has nothing to be compared by.
        // Closed 3DFACE outlines participated in 2D Diff before solid wireframes.
        let kind = &v.entity.kind;
        let logical = match (kind, kind.drawn()) {
            (
                EntityKind::SolidWire {
                    kind_name: "3DFACE",
                    ..
                },
                [outline @ EntityKind::Polyline { .. }],
            ) => Some(outline),
            _ => kind.logical(),
        };
        let Some(logical) = logical else { return };
        if matches!(
            logical,
            EntityKind::Wipeout { .. } | EntityKind::RasterImage { .. }
        ) {
            return;
        }
        let xform = v.xform.then(to_unit);
        // A wide polyline is compared by its centerline, whatever its ribbon covers.
        let world_bbox = if v.entity.kind.is_wide_polyline() {
            geom::entity_bbox(&v.entity.kind, xform).unwrap_or(Aabb::EMPTY)
        } else {
            to_unit.apply_aabb(v.world_bbox)
        };
        let next_layer = layers.len() as u32;
        out.push(Leaf {
            shape: Shape::new(logical, xform, joint),
            layer: *layers.entry(v.style.layer.clone()).or_insert(next_layer),
            leaf: DiffLeaf {
                key: v.key,
                kind: v.entity.kind.clone(),
                xform,
                style: v.style,
                world_bbox,
            },
        });
    });
    out
}

/// For each old leaf, the new leaf it became (each used once) and how; `None` when removed.
fn match_leaves(
    old: &[Leaf],
    new: &[Leaf],
    tol: f64,
    cell: f64,
) -> Vec<Option<(usize, DiffStatus)>> {
    // Differences of exactly `tol` stay within it after rounding.
    let tol = tol * (1.0 + 1e-9);
    let mut matches: Vec<Option<(usize, DiffStatus)>> = vec![None; old.len()];
    let mut used = vec![false; new.len()];

    // Pass 1: the nearest leaf in the same hash bucket (kind, layer, quantized box).
    let bucket_key = |l: &Leaf| {
        let b = match &l.shape {
            Shape::Text(t) => Aabb::from_point(t.pos),
            _ => l.leaf.world_bbox,
        };
        let corners = [b.min_x, b.min_y, b.max_x, b.max_y].map(|v| (v / cell).round() as i64);
        (l.shape.tag(), l.layer, corners)
    };
    let mut buckets: HashMap<_, Vec<usize>> = HashMap::with_capacity(new.len());
    for (j, n) in new.iter().enumerate() {
        buckets.entry(bucket_key(n)).or_default().push(j);
    }
    for (o, matched) in old.iter().zip(&mut matches) {
        let Some(bucket) = buckets.get_mut(&bucket_key(o)) else {
            continue;
        };
        let nearest = nearest(bucket.len(), |k| {
            o.shape.distance(&new[bucket[k]].shape, tol)
        });
        if let Some((k, _)) = nearest {
            let j = bucket.remove(k);
            used[j] = true;
            *matched = Some((j, DiffStatus::Unchanged));
        }
    }

    // Pass 2: leaves within `tol` in any bucket or layer. Same-layer pairs of the whole drawing
    // go first so that a layer change never takes the counterpart of an unchanged leaf.
    let rest: Vec<usize> = (0..new.len()).filter(|&j| !used[j]).collect();
    let boxes: Vec<Aabb> = rest.iter().map(|&j| new[j].leaf.world_bbox).collect();
    let bvh = FlatBvh::build(&boxes);
    let mut pairs: Vec<(bool, f64, usize, usize)> = Vec::new();
    for (i, o) in old
        .iter()
        .enumerate()
        .filter(|&(i, _)| matches[i].is_none())
    {
        let view = o.leaf.world_bbox.expand(tol);
        bvh.query(view, 0.0, &mut |k| {
            let j = rest[k as usize];
            if boxes[k as usize].intersects(view)
                && let Some(dist) = o.shape.distance(&new[j].shape, tol)
            {
                pairs.push((o.layer != new[j].layer, dist, i, j));
            }
        });
    }
    pairs.sort_unstable_by(|a, b| {
        (a.0.cmp(&b.0))
            .then(a.1.total_cmp(&b.1))
            .then((a.2, a.3).cmp(&(b.2, b.3)))
    });
    for (layer_differs, _, i, j) in pairs {
        if matches[i].is_none() && !used[j] {
            used[j] = true;
            let status = if layer_differs {
                DiffStatus::LayerChanged
            } else {
                DiffStatus::Unchanged
            };
            matches[i] = Some((j, status));
        }
    }

    // Pass 3: the same entity placed by the same insert, moved or edited. An entity never changes
    // its type, so a handle seen on another type was reassigned.
    let tracked = |l: &Leaf| {
        let key = &l.leaf.key;
        key.handle != 0 && key.instance_path.iter().all(|&(insert, ..)| insert != 0)
    };
    let mut by_key: HashMap<&LeafKey, usize> = HashMap::new();
    for (j, n) in new.iter().enumerate() {
        if !used[j] && tracked(n) {
            by_key.entry(&n.leaf.key).or_insert(j);
        }
    }
    for (o, matched) in old.iter().zip(&mut matches) {
        if matched.is_none()
            && tracked(o)
            && let Some(&j) = by_key.get(&o.leaf.key)
            && std::mem::discriminant(&o.leaf.kind) == std::mem::discriminant(&new[j].leaf.kind)
        {
            by_key.remove(&o.leaf.key);
            *matched = Some((j, DiffStatus::Modified));
        }
    }
    matches
}

/// Index and distance of the nearest of `count` candidates, the lowest index among equals.
fn nearest(count: usize, distance: impl Fn(usize) -> Option<f64>) -> Option<(usize, f64)> {
    let mut best: Option<(usize, f64)> = None;
    for k in 0..count {
        if let Some(d) = distance(k)
            && best.is_none_or(|(_, b)| d < b)
        {
            best = Some((k, d));
            if d == 0.0 {
                break;
            }
        }
    }
    best
}

/// Merge the boxes of all changed items, grown by `margin`, until they are disjoint.
fn cluster_changes(items: &[DiffItem], margin: f64) -> Vec<DiffCluster> {
    let mut regions: Vec<(Aabb, LayerDelta)> = items
        .iter()
        .filter(|item| item.status != DiffStatus::Unchanged)
        .map(|item| {
            let bbox = (item.old.iter().chain(&item.new))
                .fold(Aabb::EMPTY, |acc, leaf| acc.union(leaf.world_bbox));
            let mut delta = LayerDelta::default();
            delta.count(item.status);
            (bbox.expand(margin), delta)
        })
        .collect();
    loop {
        let boxes: Vec<Aabb> = regions.iter().map(|r| r.0).collect();
        let bvh = FlatBvh::build(&boxes);
        let mut absorbed = vec![false; regions.len()];
        for i in 0..regions.len() {
            if absorbed[i] {
                continue;
            }
            let (mut bbox, mut delta) = regions[i].clone();
            bvh.query(boxes[i], 0.0, &mut |j| {
                let j = j as usize;
                if j != i && !absorbed[j] && boxes[j].intersects(boxes[i]) {
                    absorbed[j] = true;
                    bbox = bbox.union(regions[j].0);
                    delta.merge(&regions[j].1);
                }
            });
            regions[i] = (bbox, delta);
        }
        if !absorbed.contains(&true) {
            break;
        }
        let mut gone = absorbed.iter();
        regions.retain(|_| gone.next() == Some(&false));
    }
    regions.sort_by(|(a, da), (b, db)| {
        (db.changed().cmp(&da.changed()))
            .then(a.min_x.total_cmp(&b.min_x))
            .then(a.min_y.total_cmp(&b.min_y))
    });
    regions
        .into_iter()
        .enumerate()
        .map(|(i, (b, delta))| DiffCluster {
            id: i + 1,
            min_x: b.min_x,
            min_y: b.min_y,
            max_x: b.max_x,
            max_y: b.max_y,
            item_count: delta.changed(),
            added: delta.added,
            removed: delta.removed,
            modified: delta.modified,
            layer_changed: delta.layer_changed,
        })
        .collect()
}

// ── Text and dimension changes ──────────────────────────────────────────────

/// Handles of the `INSERT`s, at any depth, of blocks whose name starts with one of `prefixes`.
pub(crate) fn insert_handles(drawing: &Drawing, prefixes: &[&str]) -> HashSet<u64> {
    let nested = drawing.blocks.iter().flat_map(|b| &b.entities);
    nested
        .chain(&drawing.entities)
        .filter(|e| match e.kind {
            EntityKind::Insert { block_idx, .. } => {
                let block = drawing.blocks.get(block_idx as usize);
                block.is_some_and(|b| prefixes.iter().any(|p| b.name.starts_with(p)))
            }
            _ => false,
        })
        .map(|e| e.handle)
        .collect()
}

struct TextLeaf<'a> {
    leaf: &'a DiffLeaf,
    kind: &'static str,
    content: SmolStr,
    pos: Point,
    height: f64,
}

impl<'a> TextLeaf<'a> {
    /// `None` for other entities. `dimensions` are the `*D` inserts of the leaf's drawing.
    fn new(leaf: &'a DiffLeaf, dimensions: &HashSet<u64>) -> Option<Self> {
        let Some(EntityKind::Text {
            pos,
            height,
            content,
            is_mtext,
            ..
        }) = leaf.kind.logical()
        else {
            return None;
        };
        let mut path = leaf.key.instance_path.iter();
        Some(Self {
            leaf,
            kind: if path.any(|(insert, ..)| dimensions.contains(insert)) {
                "DIM"
            } else if *is_mtext {
                "MTEXT"
            } else {
                "TXT"
            },
            content: content
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ")
                .into(),
            pos: leaf.xform.apply(*pos),
            height: height * leaf.xform.det().abs().sqrt(),
        })
    }
}

fn extract_text_changes(
    old: &Drawing,
    new: &Drawing,
    items: &[DiffItem],
    clusters: &[DiffCluster],
    tol: f64,
) -> Vec<TextChange> {
    let [old_dims, new_dims] = [old, new].map(|d| insert_handles(d, &["*D"]));
    let change = |at: &TextLeaf, old: Option<&TextLeaf>, new: Option<&TextLeaf>| {
        let Point { x, y } = at.pos;
        let holds =
            |c: &&DiffCluster| (c.min_x..=c.max_x).contains(&x) && (c.min_y..=c.max_y).contains(&y);
        TextChange {
            kind: SmolStr::new_static(at.kind),
            cluster_id: clusters.iter().find(holds).map(|c| c.id),
            layer: at.leaf.style.layer.clone(),
            old_text: old.map(|t| t.content.clone()),
            new_text: new.map(|t| t.content.clone()),
            x,
            y,
            bbox: (old.into_iter().chain(new))
                .map(|t| t.leaf.world_bbox)
                .reduce(Aabb::union),
        }
    };

    let mut changes = Vec::new();
    let (mut removed, mut added) = (Vec::new(), Vec::new());
    for item in items {
        let old = || TextLeaf::new(item.old.as_ref()?, &old_dims);
        let new = || TextLeaf::new(item.new.as_ref()?, &new_dims);
        match item.status {
            DiffStatus::Modified => {
                if let (Some(o), Some(n)) = (old(), new())
                    && o.content != n.content
                {
                    changes.push(change(&n, Some(&o), Some(&n)));
                }
            }
            DiffStatus::Removed => removed.extend(old()),
            DiffStatus::Added => added.extend(new()),
            DiffStatus::Unchanged | DiffStatus::LayerChanged => {}
        }
    }

    // An edited dimension gets a new `*D` block, so its text has a new handle and place, but the
    // path through the `DIMENSION` stays. Texts without such a path pair up by proximity.
    let mut by_path: HashMap<&[(u64, u16, u16)], Vec<usize>> = HashMap::new();
    for (j, n) in added.iter().enumerate() {
        by_path
            .entry(&n.leaf.key.instance_path)
            .or_default()
            .push(j);
    }
    let boxes: Vec<Aabb> = added.iter().map(|n| Aabb::from_point(n.pos)).collect();
    let bvh = FlatBvh::build(&boxes);
    let mut old_done = vec![false; removed.len()];
    let mut new_done = vec![false; added.len()];
    for same_path in [true, false] {
        // Equal contents go first: that text only moved, and must not pass for an edit of another.
        let mut pairs: Vec<(bool, f64, usize, usize)> = Vec::new();
        for (i, o) in removed.iter().enumerate().filter(|&(i, _)| !old_done[i]) {
            let path = o.leaf.key.instance_path.as_slice();
            let mut candidates: Vec<usize> = Vec::new();
            if !same_path {
                let reach = (tol * 20.0).max(o.height.max(1.0) * 2.5);
                let view = Aabb::from_point(o.pos).expand(reach);
                bvh.query(view, 0.0, &mut |j| candidates.push(j as usize));
                candidates.retain(|&j| {
                    let n = &added[j];
                    n.leaf.style.layer == o.leaf.style.layer && o.pos.dist(n.pos) <= reach
                });
            } else if !path.is_empty() {
                candidates.extend(by_path.get(path).into_iter().flatten());
            }
            pairs.extend(candidates.into_iter().filter(|&j| !new_done[j]).map(|j| {
                let n = &added[j];
                (o.content != n.content, o.pos.dist(n.pos), i, j)
            }));
        }
        pairs.sort_unstable_by(|a, b| {
            (a.0.cmp(&b.0))
                .then(a.1.total_cmp(&b.1))
                .then((a.2, a.3).cmp(&(b.2, b.3)))
        });
        for (is_edit, _, i, j) in pairs {
            if old_done[i] || new_done[j] {
                continue;
            }
            (old_done[i], new_done[j]) = (true, true);
            if is_edit {
                changes.push(change(&added[j], Some(&removed[i]), Some(&added[j])));
            }
        }
    }
    let gone = removed.iter().zip(old_done).filter(|(_, done)| !done);
    changes.extend(gone.map(|(o, _)| change(o, Some(o), None)));
    let fresh = added.iter().zip(new_done).filter(|(_, done)| !done);
    changes.extend(fresh.map(|(n, _)| change(n, None, Some(n))));

    changes.sort_by(|a, b| {
        let cluster = |c: &TextChange| c.cluster_id.unwrap_or(usize::MAX);
        (cluster(a).cmp(&cluster(b)))
            .then_with(|| a.layer.cmp(&b.layer))
            .then(a.y.total_cmp(&b.y))
            .then(a.x.total_cmp(&b.x))
    });
    changes
}

// ── Canonical world-space shapes ────────────────────────────────────────────

/// Chords per bulge segment or elliptical hatch edge without an exact bulge form. The count is
/// fixed so that slightly different curves still compare point by point.
const ARC_CHORDS: usize = 16;

/// World geometry of a leaf. Representations that depend on drawing direction or start vertex are
/// resolved by [`Shape::distance`] rather than by sorting, which would flip on near-ties.
#[derive(Debug, PartialEq)]
enum Shape {
    Line(Point, Point),
    Conic(Conic),
    Polyline(Path),
    Spline(Path),
    Hatch(HatchStyle, Vec<Path>),
    Text(TextShape),
}

impl Shape {
    fn new(kind: &EntityKind, xform: Affine2d, joint: f64) -> Self {
        match kind {
            EntityKind::Line { a, b } => Self::Line(xform.apply(*a), xform.apply(*b)),
            EntityKind::Circle { center, radius } => {
                let major = Point::new(*radius, 0.0);
                Self::Conic(Conic::new(*center, major, 1.0, 0.0, TAU, xform))
            }
            EntityKind::Arc {
                center,
                radius,
                start_rad,
                end_rad,
            } => {
                let (major, sweep) = (Point::new(*radius, 0.0), ccw_sweep(*start_rad, *end_rad));
                Self::Conic(Conic::new(*center, major, 1.0, *start_rad, sweep, xform))
            }
            EntityKind::Ellipse {
                center,
                major_axis,
                ratio,
                start_param,
                end_param,
            } => {
                let sweep = ccw_sweep(*start_param, *end_param);
                Self::Conic(Conic::new(
                    *center,
                    *major_axis,
                    *ratio,
                    *start_param,
                    sweep,
                    xform,
                ))
            }
            EntityKind::Polyline { verts, closed, .. } => {
                Self::Polyline(Path::new(verts, *closed, xform))
            }
            EntityKind::Spline {
                sampled, closed, ..
            } => {
                let mut verts: Vec<(Point, f64)> = sampled.iter().map(|&p| (p, 0.0)).collect();
                // A closed curve is sampled up to its start point again.
                if *closed && verts.len() > 1 && is_joint(&verts, verts[0].0, joint, xform) {
                    verts.pop();
                }
                Self::Spline(Path::new(&verts, *closed, xform))
            }
            EntityKind::Hatch { style, loops, .. } => Self::Hatch(
                *style,
                loops
                    .iter()
                    .map(|l| Path::new(&hatch_boundary(l, joint, xform), true, xform))
                    .filter(|path| !path.verts.is_empty())
                    .collect(),
            ),
            EntityKind::Text {
                pos,
                height,
                rotation,
                align,
                content,
                ..
            } => {
                let (sin, cos) = rotation.sin_cos();
                let content = content.trim();
                let columns = content.lines().map(|l| l.chars().count()).max();
                Self::Text(TextShape {
                    pos: xform.apply(*pos),
                    base: linear(xform, Point::new(cos * height, sin * height)),
                    up: linear(xform, Point::new(-sin * height, cos * height)),
                    align: *align,
                    columns: columns.unwrap_or(0).max(1) as f64,
                    content: content.into(),
                })
            }
            EntityKind::Point { pos, .. } => Self::Line(xform.apply(*pos), xform.apply(*pos)),
            EntityKind::Insert { .. } => unreachable!("walk_all_leaves expands inserts"),
            EntityKind::MultiLeader { .. }
            | EntityKind::MLine { .. }
            | EntityKind::SolidWire { .. }
            | EntityKind::Tolerance { .. } => {
                unreachable!("compared as the text or the path they stand for")
            }
            EntityKind::Wipeout { .. } | EntityKind::RasterImage { .. } => {
                unreachable!("masks and images are left out of the leaves")
            }
        }
    }

    fn tag(&self) -> u8 {
        match self {
            Self::Line(..) => 0,
            Self::Conic(_) => 1,
            Self::Polyline(_) => 2,
            Self::Spline(_) => 3,
            Self::Hatch(..) => 4,
            Self::Text(_) => 5,
        }
    }

    /// Largest physical deviation between two shapes, or `None` when it exceeds `tol`.
    fn distance(&self, other: &Self, tol: f64) -> Option<f64> {
        if self == other {
            return Some(0.0);
        }
        let dist = match (self, other) {
            (Self::Line(a, b), Self::Line(c, d)) => {
                (a.dist(*c).max(b.dist(*d))).min(a.dist(*d).max(b.dist(*c)))
            }
            (Self::Conic(a), Self::Conic(b)) => a.distance(b),
            (Self::Polyline(a), Self::Polyline(b)) | (Self::Spline(a), Self::Spline(b)) => {
                a.distance(b, tol)?
            }
            (Self::Hatch(style, a), Self::Hatch(other_style, b)) if style == other_style => {
                loops_distance(a, b, tol)?
            }
            (Self::Text(a), Self::Text(b)) if a.content == b.content && a.align == b.align => {
                a.distance(b)
            }
            _ => return None,
        };
        (dist <= tol).then_some(dist)
    }
}

/// Circle, ellipse, or counterclockwise arc of one: `center + u cos(s) + v sin(s)`, `s` in
/// `[0, sweep]`. An affine map of a circle fits this form, so scaled blocks need no special case.
#[derive(Debug, PartialEq)]
struct Conic {
    center: Point,
    u: Point,
    v: Point,
    sweep: f64,
}

impl Conic {
    fn new(
        center: Point,
        major: Point,
        ratio: f64,
        start: f64,
        sweep: f64,
        xform: Affine2d,
    ) -> Self {
        let minor = Point::new(-major.y * ratio, major.x * ratio);
        let (sin, cos) = start.sin_cos();
        let mut u = linear(xform, combine(cos, major, sin, minor));
        let mut v = linear(xform, combine(-sin, major, cos, minor));
        if cross(u, v) < 0.0 {
            // Mirrored: run from the other end to stay counterclockwise.
            let (sin, cos) = sweep.sin_cos();
            (u, v) = (combine(cos, u, sin, v), combine(sin, u, -cos, v));
        }
        Self {
            center: xform.apply(center),
            u,
            v,
            sweep,
        }
    }

    fn is_full(&self) -> bool {
        TAU - self.sweep < 1e-6
    }

    fn at(&self, s: f64) -> Point {
        let d = combine(s.cos(), self.u, s.sin(), self.v);
        Point::new(self.center.x + d.x, self.center.y + d.y)
    }

    fn distance(&self, other: &Self) -> f64 {
        const DIRECTIONS: usize = 32;
        const ARC_SAMPLES: usize = 8;
        if self.is_full() != other.is_full() {
            return f64::INFINITY;
        }
        // Half-width of the full curve in a direction: the radius of a circle.
        let half_width = |c: &Self, n: Point| dot(c.u, n).hypot(dot(c.v, n));
        let size = (0..DIRECTIONS)
            .map(|k| {
                let (y, x) = (PI * k as f64 / DIRECTIONS as f64).sin_cos();
                (half_width(self, Point::new(x, y)) - half_width(other, Point::new(x, y))).abs()
            })
            .fold(self.center.dist(other.center), f64::max);
        if self.is_full() {
            return size;
        }
        let radius = norm(self.u).min(norm(self.v));
        (0..=ARC_SAMPLES)
            .map(|k| k as f64 / ARC_SAMPLES as f64)
            .map(|t| self.at(self.sweep * t).dist(other.at(other.sweep * t)))
            .fold(size, f64::max)
            .max((self.sweep - other.sweep).abs() * radius)
    }
}

/// Vertices with the bulge of the segment that follows each.
#[derive(Debug, PartialEq)]
pub(crate) struct Path {
    pub(crate) verts: Vec<(Point, f64)>,
    pub(crate) closed: bool,
    /// Bulges were replaced by chords because the transform made them elliptical.
    chorded: bool,
}

impl Path {
    pub(crate) fn new(verts: &[(Point, f64)], closed: bool, xform: Affine2d) -> Self {
        let keeps_circles = || geom::transform_arc(Point::ZERO, 1.0, 0.0, 1.0, xform).is_some();
        let chorded = verts.iter().any(|v| v.1 != 0.0) && !keeps_circles();
        Self {
            verts: if chorded {
                chord_bulges(verts, closed, xform)
            } else {
                // No arc is left to flatten, so the chord error is unused.
                geom::transform_polyline_segments(verts, closed, xform, 1.0)
            },
            closed,
            chorded,
        }
    }

    fn distance(&self, other: &Self, tol: f64) -> Option<f64> {
        if self.closed != other.closed {
            return None;
        }
        if self.chorded != other.chorded {
            let chords = |p: &Self| Self {
                verts: if p.chorded {
                    p.verts.clone()
                } else {
                    chord_bulges(&p.verts, p.closed, Affine2d::IDENTITY)
                },
                closed: p.closed,
                chorded: true,
            };
            return chords(self).distance(&chords(other), tol);
        }
        let (a, b) = (&self.verts, &other.verts);
        if a.len() != b.len() {
            return None;
        }
        // A closed path may start at any vertex.
        let starts = if self.closed { a.len() } else { 1 };
        let aligned = |b: &[(Point, f64)]| {
            nearest(starts, |k| self.aligned_distance(b, k, tol)).map(|(_, d)| d)
        };
        let forward = aligned(b);
        if forward == Some(0.0) {
            return forward;
        }
        let backward = aligned(&geom::reverse_polyline(b, self.closed));
        forward.into_iter().chain(backward).reduce(f64::min)
    }

    /// Deviation when vertex `i` corresponds to vertex `i + start` of `other`.
    fn aligned_distance(&self, other: &[(Point, f64)], start: usize, tol: f64) -> Option<f64> {
        let n = self.verts.len();
        let mut worst = 0.0_f64;
        for i in 0..n {
            let ((p, bulge), (q, other_bulge)) = (self.verts[i], other[(i + start) % n]);
            worst = worst.max(p.dist(q));
            if self.closed || i + 1 < n {
                let chord = p.dist(self.verts[(i + 1) % n].0);
                let other_chord = q.dist(other[(i + 1 + start) % n].0);
                let sagitta = chord.max(other_chord) * (bulge - other_bulge).abs() / 2.0;
                worst = worst.max(sagitta);
            }
            if worst > tol {
                return None;
            }
        }
        Some(worst)
    }
}

/// Pair up hatch loops regardless of their order.
fn loops_distance(a: &[Path], b: &[Path], tol: f64) -> Option<f64> {
    if a.len() != b.len() {
        return None;
    }
    let mut unused: Vec<&Path> = b.iter().collect();
    let mut worst = 0.0_f64;
    for path in a {
        let (k, dist) = nearest(unused.len(), |k| path.distance(unused[k], tol))?;
        unused.remove(k);
        worst = worst.max(dist);
    }
    Some(worst)
}

/// Transform a polyline with every bulge segment replaced by [`ARC_CHORDS`] chords.
fn chord_bulges(verts: &[(Point, f64)], closed: bool, xform: Affine2d) -> Vec<(Point, f64)> {
    let mut out = Vec::new();
    for (i, &(a, bulge)) in verts.iter().enumerate() {
        out.push((xform.apply(a), 0.0));
        if bulge == 0.0 || (!closed && i + 1 == verts.len()) {
            continue;
        }
        let b = verts[(i + 1) % verts.len()].0;
        // Centre = chord midpoint + left normal * (1 - bulge^2) / (4 * bulge); `u` leads to `a`.
        let (d, k) = (
            Point::new(b.x - a.x, b.y - a.y),
            (1.0 - bulge * bulge) / (4.0 * bulge),
        );
        let u = Point::new(-d.x / 2.0 + d.y * k, -d.y / 2.0 - d.x * k);
        let v = Point::new(-u.y, u.x);
        out.extend((1..ARC_CHORDS).map(|step| {
            let s = 4.0 * bulge.atan() * step as f64 / ARC_CHORDS as f64;
            let half = (s / 2.0).sin();
            let offset = combine(-2.0 * half * half, u, s.sin(), v);
            let p = Point::new(a.x + offset.x, a.y + offset.y);
            (xform.apply(p), 0.0)
        }));
    }
    out
}

/// Local boundary of a hatch loop as an implicitly closed path. Edges stored against the running
/// direction are reversed, as in `geom`.
pub(crate) fn hatch_boundary(loop_: &HatchLoop, joint: f64, xform: Affine2d) -> Vec<(Point, f64)> {
    if let Some(verts) = &loop_.polyline {
        return verts.to_vec();
    }
    let mut edges: Vec<Vec<(Point, f64)>> = loop_.edges.iter().map(edge_path).collect();
    edges.retain(|e| !e.is_empty());
    let ends = |e: &[(Point, f64)]| (e[0].0, e[e.len() - 1].0);

    let mut out: Vec<(Point, f64)> = Vec::new();
    for (i, edge) in edges.iter().enumerate() {
        let (start, end) = ends(edge);
        let backwards = match (out.last(), edges.get(i + 1)) {
            (Some(&(tail, _)), _) => tail.dist(end) < tail.dist(start),
            (None, Some(next)) => {
                let (a, b) = ends(next);
                start.dist(a).min(start.dist(b)) < end.dist(a).min(end.dist(b))
            }
            (None, None) => false,
        };
        let edge = if backwards {
            geom::reverse_polyline(edge, false)
        } else {
            edge.clone()
        };
        if is_joint(&out, edge[0].0, joint, xform) {
            out.pop();
        }
        out.extend(edge);
    }
    if out.len() > 1 && is_joint(&out, out[0].0, joint, xform) {
        out.pop();
    }
    out
}

/// Whether the path ends at `p`, up to `joint` world units.
fn is_joint(verts: &[(Point, f64)], p: Point, joint: f64, xform: Affine2d) -> bool {
    verts
        .last()
        .is_some_and(|v| xform.apply(v.0).dist(xform.apply(p)) <= joint)
}

/// A hatch edge as an open path from its start to its end point.
pub(crate) fn edge_path(edge: &HatchEdge) -> Vec<(Point, f64)> {
    match edge {
        HatchEdge::Line { a, b } => vec![(*a, 0.0), (*b, 0.0)],
        HatchEdge::Arc {
            center,
            radius,
            start_rad,
            end_rad,
            ccw,
        } => {
            let sweep = signed_sweep(*start_rad, *end_rad, *ccw);
            // A full turn has no finite bulge.
            let parts = if sweep.abs() > 1.9 * PI { 2 } else { 1 };
            let step = sweep / f64::from(parts);
            (0..=parts)
                .map(|k| {
                    let (sin, cos) = (start_rad + step * f64::from(k)).sin_cos();
                    let p = Point::new(center.x + radius * cos, center.y + radius * sin);
                    (p, if k < parts { (step / 4.0).tan() } else { 0.0 })
                })
                .collect()
        }
        HatchEdge::EllipseArc {
            center,
            major_axis,
            ratio,
            start_param,
            end_param,
            ccw,
        } => {
            let minor = Point::new(-major_axis.y * ratio, major_axis.x * ratio);
            let sweep = signed_sweep(*start_param, *end_param, *ccw);
            (0..=ARC_CHORDS)
                .map(|k| {
                    let s = start_param + sweep * k as f64 / ARC_CHORDS as f64;
                    let d = combine(s.cos(), *major_axis, s.sin(), minor);
                    (Point::new(center.x + d.x, center.y + d.y), 0.0)
                })
                .collect()
        }
        HatchEdge::Spline { points } => points.iter().map(|&p| (p, 0.0)).collect(),
    }
}

/// Text anchor with its world-space baseline and up vectors, each one text height long.
#[derive(Debug, PartialEq)]
struct TextShape {
    pos: Point,
    base: Point,
    up: Point,
    align: TextAlign,
    /// Characters in the longest line.
    columns: f64,
    content: SmolStr,
}

impl TextShape {
    fn distance(&self, other: &Self) -> f64 {
        let angle = |a: Point, b: Point| cross(a, b).atan2(dot(a, b)).abs();
        let turn = angle(self.base, other.base).max(angle(self.up, other.up));
        // Turning the text moves the far end of its longest line the most.
        let length = norm(self.base).max(norm(self.up)) * self.columns;
        (self.pos.dist(other.pos))
            .max((norm(self.up) - norm(other.up)).abs())
            .max((norm(self.base) - norm(other.base)).abs())
            .max(turn * length)
    }
}

// ── Vector helpers ──────────────────────────────────────────────────────────

fn dot(a: Point, b: Point) -> f64 {
    a.x * b.x + a.y * b.y
}

fn cross(a: Point, b: Point) -> f64 {
    a.x * b.y - a.y * b.x
}

fn norm(a: Point) -> f64 {
    a.x.hypot(a.y)
}

/// `k * a + l * b`
fn combine(k: f64, a: Point, l: f64, b: Point) -> Point {
    Point::new(k * a.x + l * b.x, k * a.y + l * b.y)
}

fn linear(m: Affine2d, p: Point) -> Point {
    Point::new(m.a * p.x + m.b * p.y, m.c * p.x + m.d * p.y)
}

/// CCW sweep in `(0, 2pi]` from `start` to `end`; equal angles are a full turn.
fn ccw_sweep(start: f64, end: f64) -> f64 {
    if end > start {
        (end - start).min(TAU)
    } else {
        TAU - (start - end) % TAU
    }
}

fn signed_sweep(start: f64, end: f64, ccw: bool) -> f64 {
    if ccw {
        ccw_sweep(start, end)
    } else {
        -ccw_sweep(end, start)
    }
}

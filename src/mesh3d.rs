//! 3D DWG/DXF (`3DSOLID`, `BODY`, `REGION`, `SURFACE`, `MESH`, `POLYFACE`, `POLYMESH`, `3DFACE`)
//! tessellation, VisCAM binary STL export, and 2D plan wireframe projection.

use std::collections::{BTreeMap, HashSet};
use std::f64::consts::{FRAC_PI_2, PI, TAU};
use std::sync::Arc;

use acadrust::entities::acis::*;
use acadrust::entities::{AcisData, Wire};
use acadrust::types::{Color, Matrix3, Matrix4, Vector3 as V};
use acadrust::{CadDocument, EntityType as Entity};
use anyhow::Result;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use smol_str::SmolStr;

use crate::clip_poly::{clip_polygon_convex, decompose_polygon_to_convex, point_in_polygon};
use crate::model::Unit;
use crate::spatial::{Aabb, FlatBvh, Point as P};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Mesh3dPartMeta {
    pub name: String,
    pub layer: String,
    pub entity_type: String,
    pub handle: String,
    pub color: Option<String>,
    pub triangles: u32,
    pub bbox_min: [f64; 3],
    pub bbox_max: [f64; 3],
    pub area: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Mesh3dSummary {
    pub unit: Unit,
    pub part_count: usize,
    pub triangle_count: u32,
    pub entity_counts: BTreeMap<String, usize>,
    pub bbox_min: [f64; 3],
    pub bbox_max: [f64; 3],
    pub total_area: f64,
    pub parts: Vec<Mesh3dPartMeta>,
}

#[derive(Debug, Clone)]
pub struct Mesh3dBundle {
    pub summary: Mesh3dSummary,
    pub stl_bytes: Arc<[u8]>,
}

#[derive(Debug, Clone)]
pub struct PlanWire3d {
    pub handle: u64,
    pub instance_path: Vec<(u64, u16, u16)>,
    pub kind_name: &'static str,
    pub layer: SmolStr,
    pub color: Color,
    pub edges: Vec<([f64; 2], [f64; 2])>,
}

impl Mesh3dBundle {
    /// Part runs in STL record order, using the viewer's short unit names.
    pub fn stl_meta_json(&self) -> Value {
        let parts: Vec<_> = self
            .summary
            .parts
            .iter()
            .map(|p| (&p.name, &p.color, p.triangles))
            .collect();
        json!({"unit":self.summary.unit.short_name(), "parts": parts})
    }

    /// Little-endian metadata byte length, UTF-8 JSON, then the binary STL.
    pub fn to_http_envelope(&self) -> Result<Vec<u8>> {
        let meta = serde_json::to_vec(&self.stl_meta_json())?;
        let mut bytes = Vec::with_capacity(4 + meta.len() + self.stl_bytes.len());
        bytes.extend(u32::try_from(meta.len())?.to_le_bytes());
        bytes.extend(meta);
        bytes.extend_from_slice(&self.stl_bytes);
        Ok(bytes)
    }
}

type Tri = [V; 3];
type Edge = [V; 2];

fn xyz(v: V) -> [f64; 3] {
    [v.x, v.y, v.z]
}
fn vector((x, y, z): (f64, f64, f64)) -> V {
    V::new(x, y, z)
}
fn xy(v: V) -> P {
    P::new(v.x, v.y)
}
fn normal([a, b, c]: Tri) -> V {
    (b - a).cross(&(c - a))
}

/// One part per drawable model-space instance, or None if there are no facets.
pub fn extract_mesh3d(doc: &CadDocument, unit: Unit) -> Option<Mesh3dBundle> {
    let mut parts = Vec::new();
    let mut entity_counts = BTreeMap::new();
    let mut bbox_min = [f64::INFINITY; 3];
    let mut bbox_max = [f64::NEG_INFINITY; 3];
    let mut bytes = Vec::new();
    walk(doc, |wire, geom| {
        if geom.tris.is_empty() {
            return;
        }
        if bytes.is_empty() {
            bytes.extend(format!("CAD Binary STL; unit={}", unit.short_name()).bytes());
            bytes.resize(84, 0);
        }
        let rgb = wire.color.rgb();
        let attr = rgb.map_or(0, |(r, g, b)| {
            0x8000 | (u16::from(r >> 3) << 10) | (u16::from(g >> 3) << 5) | u16::from(b >> 3)
        });
        let mut lo = [f64::INFINITY; 3];
        let mut hi = [f64::NEG_INFINITY; 3];
        let mut area = 0.;
        for &tri in &geom.tris {
            let n = normal(tri);
            area += n.length() * 0.5;
            for p in tri {
                for (k, x) in xyz(p).into_iter().enumerate() {
                    lo[k] = lo[k].min(x);
                    hi[k] = hi[k].max(x);
                }
            }
            for x in xyz(n.normalize())
                .into_iter()
                .chain(tri.into_iter().flat_map(xyz))
            {
                bytes.extend((x as f32).to_le_bytes());
            }
            bytes.extend(attr.to_le_bytes());
        }
        for k in 0..3 {
            bbox_min[k] = bbox_min[k].min(lo[k]);
            bbox_max[k] = bbox_max[k].max(hi[k]);
        }
        let kind = wire.kind_name;
        *entity_counts.entry(kind.to_owned()).or_default() += 1;
        let handle = format!("{:X}", wire.handle);
        let layer = wire.layer.to_string();
        let mut name = format!("{layer} {kind} {handle}");
        for (h, c, r) in wire.instance_path {
            name.push_str(&format!(" / {h:X}[{c},{r}]"));
        }
        parts.push(Mesh3dPartMeta {
            name,
            layer,
            entity_type: kind.into(),
            handle,
            color: rgb.map(|(r, g, b)| format!("#{r:02X}{g:02X}{b:02X}")),
            triangles: geom.tris.len() as u32,
            bbox_min: lo,
            bbox_max: hi,
            area,
        });
    });
    if parts.is_empty() {
        return None;
    }
    let triangle_count = u32::try_from((bytes.len() - 84) / 50).ok()?;
    bytes[80..84].copy_from_slice(&triangle_count.to_le_bytes());
    let summary = Mesh3dSummary {
        unit,
        part_count: parts.len(),
        triangle_count,
        entity_counts,
        bbox_min,
        bbox_max,
        total_area: parts.iter().map(|p| p.area).sum(),
        parts,
    };
    Some(Mesh3dBundle {
        summary,
        stl_bytes: bytes.into(),
    })
}

#[derive(Default)]
struct Geometry {
    tris: Vec<Tri>,
    edges: Vec<Edge>,
    curved: bool,
}

fn kind(e: &Entity) -> Option<&'static str> {
    Some(match e {
        Entity::Solid3D(_) => "3DSOLID",
        Entity::Body(_) => "BODY",
        Entity::Region(_) => "REGION",
        Entity::Surface(_) => "SURFACE",
        Entity::Mesh(_) => "MESH",
        Entity::PolyfaceMesh(_) => "POLYFACE",
        Entity::PolygonMesh(_) => "POLYMESH",
        Entity::Face3D(_) => "3DFACE",
        _ => return None,
    })
}

fn translate(v: V) -> Matrix4 {
    Matrix4::translation(v.x, v.y, v.z)
}

struct Walk<'a> {
    doc: &'a CadDocument,
    path: Vec<(u64, u16, u16)>,
    active: HashSet<String>,
    visit: &'a mut dyn FnMut(PlanWire3d, Geometry),
}

fn walk(doc: &CadDocument, mut visit: impl FnMut(PlanWire3d, Geometry)) {
    if !doc.entities().any(|e| kind(e).is_some()) {
        return;
    }
    let mut walk = Walk {
        doc,
        path: vec![],
        active: HashSet::new(),
        visit: &mut visit,
    };
    for e in doc.model_space_entities() {
        walk.entity(e, Matrix4::identity(), "0", Color::Index(7));
    }
}

impl Walk<'_> {
    fn entity(&mut self, e: &Entity, parent: Matrix4, inherited: &str, by_block: Color) {
        let common = e.common();
        let handle = common.handle.value();
        let layer = if common.layer == "0" {
            inherited
        } else {
            &common.layer
        };
        let color = match common.color {
            Color::ByBlock => by_block,
            Color::ByLayer => self
                .doc
                .layers
                .get(layer)
                .map_or(Color::ByLayer, |l| l.color),
            color => color,
        };
        if let Entity::Insert(i) = e {
            let Some(block) = self.doc.block_records.get(&i.block_name) else {
                return;
            };
            if !self.active.insert(block.name.clone()) {
                return;
            }
            let axes = if i.normal == V::ZERO {
                Matrix3::identity()
            } else {
                Matrix3::arbitrary_axis(i.normal)
            };
            let frame = parent
                * Matrix4::from_matrix3(axes)
                * translate(i.insert_point)
                * Matrix4::rotation_z(i.rotation);
            let base = Matrix4::scaling(i.x_scale(), i.y_scale(), i.z_scale())
                * translate(-block.base_point);
            for row in 0..i.row_count.max(1) {
                for col in 0..i.column_count.max(1) {
                    let offset = V::new(
                        f64::from(col) * i.column_spacing,
                        f64::from(row) * i.row_spacing,
                        0.,
                    );
                    let world = frame * translate(offset) * base;
                    self.path.push((handle, col, row));
                    for child in self.doc.entities_in_block(&block.name) {
                        self.entity(child, world, layer, color);
                    }
                    self.path.pop();
                }
            }
            self.active.remove(&block.name);
        } else if let Some(kind_name) = kind(e) {
            let wire = PlanWire3d {
                handle,
                instance_path: self.path.clone(),
                kind_name,
                layer: layer.into(),
                color,
                edges: vec![],
            };
            (self.visit)(wire, geometry(e, parent));
        }
    }
}

fn geometry(e: &Entity, mut world: Matrix4) -> Geometry {
    let mut g = Geometry::default();
    match e {
        Entity::Mesh(m) => {
            for face in &m.faces {
                if let Some(points) = face
                    .vertices
                    .iter()
                    .map(|&i| m.vertex(i))
                    .collect::<Option<Vec<_>>>()
                {
                    g.polygon(&points, 0);
                }
            }
            for edge in &m.edges {
                if let (Some(a), Some(b)) = (m.vertex(edge.start), m.vertex(edge.end)) {
                    g.edges.push([a, b]);
                }
            }
        }
        Entity::Face3D(f) => g.polygon(&f.corners(), f.invisible_edges.bits()),
        Entity::PolyfaceMesh(m) => {
            for f in &m.faces {
                let indices = [f.index1, f.index2, f.index3, f.index4];
                // is_triangle uses signed abs on the last two indices.
                if indices[2..].contains(&i16::MIN) {
                    continue;
                }
                let n = if f.is_triangle() { 3 } else { 4 };
                let mut hidden = 0;
                let points = indices[..n]
                    .iter()
                    .enumerate()
                    .map(|(i, &idx)| {
                        if idx < 0 {
                            hidden |= 1 << i;
                        }
                        let j = usize::from(idx.unsigned_abs()).checked_sub(1)?;
                        Some(m.vertices.get(j)?.location)
                    })
                    .collect::<Option<Vec<_>>>();
                if let Some(points) = points {
                    g.polygon(&points, hidden);
                }
            }
        }
        Entity::PolygonMesh(mesh) => {
            let m = mesh.m_vertex_count.max(0) as usize;
            let n = mesh.n_vertex_count.max(0) as usize;
            if m >= 2 && n >= 2 && m * n <= mesh.vertices.len() {
                let at = |i: usize, j: usize| mesh.vertices[(i % m) * n + j % n].location;
                for i in 0..m - usize::from(!mesh.is_closed_m()) {
                    for j in 0..n - usize::from(!mesh.is_closed_n()) {
                        g.polygon(&[at(i, j), at(i + 1, j), at(i + 1, j + 1), at(i, j + 1)], 0);
                    }
                }
            }
        }
        Entity::Solid3D(s) => g.acis(&s.acis_data, &s.wires, &mut world),
        Entity::Body(s) => g.acis(&s.acis_data, &s.wires, &mut world),
        Entity::Region(s) => g.acis(&s.acis_data, &s.wires, &mut world),
        Entity::Surface(s) => g.acis(&s.acis_data, &s.wires, &mut world),
        _ => {}
    }
    let reverse = world.to_matrix3().determinant() < 0.;
    let apply = |p| world.transform_point(p);
    g.tris.retain_mut(|t| {
        *t = t.map(apply);
        if reverse {
            t.swap(1, 2);
        }
        let area = normal(*t).length();
        area > 0. && area.is_finite()
    });
    g.edges.retain_mut(|edge| {
        *edge = edge.map(apply);
        edge.iter().all(|&v| xyz(v).into_iter().all(f64::is_finite))
    });
    g
}

fn pairs<T: Copy>(ring: &[T]) -> impl Iterator<Item = [T; 2]> {
    ring.iter()
        .zip(ring.iter().cycle().skip(1))
        .map(|(&a, &b)| [a, b])
}

fn side(a: P, b: P, c: P) -> f64 {
    (b.x - a.x) * (c.y - a.y) - (b.y - a.y) * (c.x - a.x)
}

fn intersects([a, b]: [P; 2], [c, d]: [P; 2]) -> bool {
    let straddles = |a, b, c, d| side(a, b, c) * side(a, b, d) <= 0.;
    straddles(a, b, c, d)
        && straddles(c, d, a, b)
        && Aabb::from_point(a)
            .union(Aabb::from_point(b))
            .intersects(Aabb::from_point(c).union(Aabb::from_point(d)))
}

fn convex_tris(poly: &[P]) -> impl Iterator<Item = [P; 3]> {
    poly.array_windows::<2>()
        .skip(1)
        .map(|&[b, c]| [poly[0], b, c])
}

impl Geometry {
    fn polygon(&mut self, points: &[V], hidden: u8) {
        for (i, edge) in pairs(points).enumerate() {
            if i >= 8 || hidden & (1 << i) == 0 {
                self.edges.push(edge);
            }
        }
        if let &[a, b, c] = points {
            self.tris.push([a, b, c]);
            return;
        }
        if points.len() < 4 {
            return;
        }
        // Newell normal in local coordinates. Keep original Zs on nonplanar faces.
        let origin = points[0];
        let n = pairs(points)
            .fold(V::ZERO, |n, [a, b]| n + (a - origin).cross(&(b - origin)))
            .normalize();
        let basis = Matrix3::arbitrary_axis(n).transpose();
        let ring: Vec<_> = points.iter().map(|&p| xy(basis * (p - origin))).collect();
        if ring.iter().any(|p| !p.x.is_finite() || !p.y.is_finite()) {
            return;
        }
        let len = ring.len();
        for (i, edge) in pairs(&ring).enumerate() {
            if pairs(&ring)
                .enumerate()
                .skip(i + 2)
                .any(|(j, other)| (i != 0 || j != len - 1) && intersects(edge, other))
            {
                return;
            }
        }
        for piece in decompose_polygon_to_convex(&ring) {
            self.tris.extend(
                convex_tris(&piece)
                    .map(|t| t.map(|p| points[ring.iter().position(|&q| q == p).unwrap()])),
            );
        }
    }
}

// Cut a visible bridge to each hole. Duplicating its endpoints lets the
// shared ear clipper peel both banks without ever filling the hole.
fn bridge(mut outer: Vec<P>, holes: &[Vec<P>]) -> Option<Vec<P>> {
    for (k, hole) in holes.iter().enumerate() {
        let mut best = None;
        let mut distance = f64::INFINITY;
        for (i, &a) in outer.iter().enumerate() {
            for (j, &b) in hole.iter().enumerate() {
                if a.dist(b) >= distance {
                    continue;
                }
                let mid = P::new(a.x.midpoint(b.x), a.y.midpoint(b.y));
                let blocked = pairs(&outer)
                    .chain(holes[k..].iter().flat_map(|h| pairs(h)))
                    .any(|e| !e.contains(&a) && !e.contains(&b) && intersects([a, b], e));
                if !blocked && point_in_polygon(mid, &outer) && !point_in_polygon(mid, hole) {
                    best = Some((i, j));
                    distance = a.dist(b);
                }
            }
        }
        let (i, j) = best?;
        let a = outer[i];
        let path = hole.iter().copied().cycle().skip(j).take(hole.len() + 1);
        outer.splice(i + 1..i + 1, path.chain([a]));
    }
    Some(outer)
}

pub(crate) fn pieces(mut rings: Vec<Vec<P>>) -> Vec<Vec<P>> {
    for ring in &mut rings {
        ring.dedup();
        if ring.len() > 1 && ring[0].dist(*ring.last().unwrap()) < 1e-10 {
            ring.pop();
        }
    }
    rings.retain(|r| r.len() >= 3);
    let depth: Vec<_> = rings
        .iter()
        .enumerate()
        .map(|(i, r)| {
            rings
                .iter()
                .enumerate()
                .filter(|(j, s)| i != *j && point_in_polygon(r[0], s))
                .count()
        })
        .collect();
    for (r, &d) in rings.iter_mut().zip(&depth) {
        let area: f64 = pairs(r).map(|[a, b]| side(r[0], a, b)).sum();
        if (area < 0.) != (d % 2 == 1) {
            r.reverse();
        }
    }
    let mut out = vec![];
    for (r, &d) in rings.iter().zip(&depth) {
        if d % 2 == 1 {
            continue;
        }
        let holes: Vec<_> = rings
            .iter()
            .zip(&depth)
            .filter(|(s, l)| **l == d + 1 && point_in_polygon(s[0], r))
            .map(|(s, _)| s.clone())
            .collect();
        if let Some(poly) = bridge(r.clone(), &holes) {
            out.extend(decompose_polygon_to_convex(&poly));
        }
    }
    out
}

// Keep the same seam coordinates on opposite ends of a closed grid and
// on a circular cap sampled in the opposite direction.
fn circle(t: f64) -> (f64, f64) {
    let snap = |x: f64| if x.abs() < 1e-14 { 0. } else { x };
    let (sin, cos) = t.sin_cos();
    (snap(cos), snap(sin))
}

fn sample_edge(sat: &SatDocument, edge: SatEdge<'_>) -> Option<Vec<V>> {
    let vertex = |ptr| {
        let v = SatVertex::from_record(sat.resolve(ptr)?)?;
        Some(vector(
            SatPoint::from_record(sat.resolve(v.point())?)?.position(),
        ))
    };
    let a = vertex(edge.start_vertex())?;
    if edge.curve().is_null() {
        return Some(vec![a]);
    }
    let b = vertex(edge.end_vertex())?;
    let curve = sat.resolve(edge.curve())?;
    let (start, end) = (edge.start_param(), edge.end_param());
    let sign = if edge.sense() == Sense::Reversed {
        -1.
    } else {
        1.
    };
    if SatStraightCurve::from_record(curve).is_some() {
        return Some(vec![a, b]);
    }
    let mut points: Vec<_> = if let Some(c) = SatEllipseCurve::from_record(curve) {
        let x = vector(c.major_axis());
        let y = vector(c.normal()).normalize().cross(&x) * c.ratio();
        let mut span = end - start;
        if edge.start_vertex() == edge.end_vertex() || span.abs() >= TAU - 1e-6 {
            span = TAU.copysign(span);
        }
        let n = (span.abs() * 24. / TAU).ceil().max(2.) as usize;
        (0..=n)
            .map(|i| {
                let t = sign * (start + span * i as f64 / n as f64);
                let (u, v) = circle(t);
                vector(c.center()) + x * u + y * v
            })
            .collect()
    } else {
        let curve = SatIntCurve::from_record(curve)?;
        let s = if curve.sense() == Sense::Reversed {
            -sign
        } else {
            sign
        };
        let mut samples = curve.sample_range(s * start, s * end, 16);
        if s * start > s * end {
            samples.reverse();
        }
        samples.into_iter().map(vector).collect()
    };
    *points.first_mut()? = a;
    *points.last_mut()? = b;
    Some(points)
}

fn face_loops(
    sat: &SatDocument,
    face: &SatFace<'_>,
    samples: &BTreeMap<i32, Vec<V>>,
) -> Option<Vec<Vec<V>>> {
    let mut loops = vec![];
    let mut ptr = face.first_loop();
    let mut seen = HashSet::new();
    while !ptr.is_null() && seen.insert(ptr) {
        let ring = SatLoop::from_record(sat.resolve(ptr)?)?;
        let mut cursor = ring.first_coedge();
        let mut points = vec![];
        while seen.insert(cursor) {
            let co = SatCoedge::from_record(sat.resolve(cursor)?)?;
            let edge = samples.get(&co.edge().0)?;
            if co.sense() == Sense::Reversed {
                points.extend(edge.iter().rev().copied());
            } else {
                points.extend(edge);
            }
            cursor = co.next();
        }
        if cursor != ring.first_coedge() || points.is_empty() {
            return None;
        }
        points.dedup();
        loops.push(points);
        ptr = ring.next_loop();
    }
    Some(loops)
}

impl Geometry {
    fn acis(&mut self, data: &AcisData, wires: &[Wire], world: &mut Matrix4) {
        let Some(mut sat) = data.parse().filter(|s| !s.records.is_empty()) else {
            for w in wires {
                self.edges.extend(w.points.array_windows().copied());
            }
            return;
        };
        if sat.header.version.major < 7 {
            upgrade_records_from_v400(&mut sat);
        }
        let ([a, b, c], [x, y, z], s) = sat.placement();
        *world = *world
            * Matrix4::translation(x, y, z)
            * Matrix4::from_matrix3(Matrix3::from_rows(a, b, c).transpose())
            * Matrix4::scaling(s, s, s);
        let mut samples = BTreeMap::new();
        for r in &sat.records {
            if let Some(edge) = SatEdge::from_record(r)
                && let Some(points) = sample_edge(&sat, edge)
            {
                self.edges.extend(points.array_windows().copied());
                samples.insert(r.index, points);
            }
        }
        for face in sat.faces() {
            let Some(surface) = sat.resolve(face.surface()) else {
                continue;
            };
            let Some(loops) = face_loops(&sat, &face, &samples) else {
                continue;
            };
            let start = self.tris.len();
            let mut reverse = face.sense() == Sense::Reversed;
            if let Some(plane) = SatPlaneSurface::from_record(surface) {
                let origin = vector(plane.root_point());
                let basis = Matrix3::arbitrary_axis(vector(plane.normal()));
                let rings = map_loops(&loops, |p| xy(basis.transpose() * (p - origin)));
                for piece in pieces(rings) {
                    self.tris.extend(
                        convex_tris(&piece)
                            .map(|t| t.map(|p| origin + basis * V::new(p.x, p.y, 0.))),
                    );
                }
            } else if let Some(spline) = SatSplineSurface::from_record(surface) {
                if let Some(net) = spline.bspline(&sat) {
                    reverse ^= spline.sense() == Sense::Reversed;
                    self.spline(&net, &loops);
                }
            } else if let Some(turn) = Revolution::surface(surface) {
                self.revolve(turn, &loops, reverse);
            }
            if reverse {
                for t in &mut self.tris[start..] {
                    t.swap(1, 2);
                }
            }
        }
    }
}

fn map_loops(loops: &[Vec<V>], project: impl Fn(V) -> P) -> Vec<Vec<P>> {
    loops
        .iter()
        .map(|ring| ring.iter().copied().map(&project).collect())
        .collect()
}

fn rectangle(a: P, b: P) -> [P; 4] {
    [a, P::new(b.x, a.y), b, P::new(a.x, b.y)]
}

impl Geometry {
    // Intersect each convex piece with each cell before lifting to 3D.
    fn grid(
        &mut self,
        domain: [P; 2],
        steps: [usize; 2],
        rings: Vec<Vec<P>>,
        lift: impl Fn(P) -> V,
    ) {
        self.curved = true;
        let [a, b] = domain;
        let [m, n] = steps;
        let uv = |i, j| {
            P::new(
                a.x + (b.x - a.x) * i as f64 / m as f64,
                a.y + (b.y - a.y) * j as f64 / n as f64,
            )
        };
        let untrimmed = rings.is_empty();
        let pieces = pieces(rings);
        for j in 0..n {
            for i in 0..m {
                let cell = rectangle(uv(i, j), uv(i + 1, j + 1));
                let mut emit = |poly: &[P]| {
                    self.tris.extend(convex_tris(poly).map(|t| t.map(&lift)));
                };
                if untrimmed {
                    emit(&cell);
                } else {
                    for piece in &pieces {
                        emit(&clip_polygon_convex(piece, &cell));
                    }
                }
            }
        }
    }
}

// In the local frame u is azimuth. v is height on a cone, latitude on a
// sphere, and the angle around the tube on a torus.
struct Revolution {
    origin: V,
    x: V,
    y: V,
    z: V,
    radius: f64,
    profile: Profile,
}

enum Profile {
    Cone(f64),
    Sphere,
    Torus(f64),
}

impl Revolution {
    fn surface(r: &SatRecord) -> Option<Self> {
        let (origin, axis, major, ratio, radius, profile) =
            if let Some(c) = SatConeSurface::from_record(r) {
                (
                    c.center(),
                    c.axis(),
                    c.major_axis(),
                    c.ratio(),
                    vector(c.major_axis()).length(),
                    Profile::Cone(c.sin_half_angle() / c.cos_half_angle()),
                )
            } else if let Some(s) = SatSphereSurface::from_record(r) {
                (
                    s.center(),
                    s.pole(),
                    s.u_direction(),
                    1.,
                    s.radius(),
                    Profile::Sphere,
                )
            } else {
                let t = SatTorusSurface::from_record(r)?;
                (
                    t.center(),
                    t.normal(),
                    t.u_direction(),
                    1.,
                    t.major_radius(),
                    Profile::Torus(t.minor_radius()),
                )
            };
        let x = vector(major).normalize();
        let z = vector(axis).normalize();
        Some(Self {
            origin: vector(origin),
            x,
            y: z.cross(&x) * ratio,
            z,
            radius,
            profile,
        })
    }

    fn uv(&self, p: V) -> P {
        let q = p - self.origin;
        let x = q.dot(&self.x);
        let y = q.dot(&self.y) / self.y.length_squared();
        let z = q.dot(&self.z);
        let v = match self.profile {
            Profile::Cone(_) => z,
            Profile::Sphere => z.atan2(x.hypot(y)),
            Profile::Torus(_) => z.atan2(x.hypot(y) - self.radius),
        };
        P::new(y.atan2(x), v)
    }

    fn section(&self, v: f64) -> (f64, f64) {
        match self.profile {
            Profile::Cone(slope) => (self.radius + v * slope, v),
            Profile::Sphere => (self.radius * v.cos(), self.radius * v.sin()),
            Profile::Torus(t) => {
                let (c, s) = circle(v);
                (self.radius + t * c, t * s)
            }
        }
    }

    // At a pole or apex longitude is undefined. The two edges arriving
    // there need their own longitudes on the boundary of the UV patch.
    fn ring(&self, points: &[V]) -> Vec<P> {
        let mut ring: Vec<_> = points.iter().map(|&p| self.uv(p)).collect();
        if ring.len() < 3 {
            return ring;
        }
        let at_pole = |p: P| self.section(p.y).0.abs() < 1e-12 * self.radius.abs();
        if ring.iter().any(|&p| at_pole(p)) {
            ring.pop();
            let n = ring.len();
            let mut split = vec![];
            for (i, &p) in ring.iter().enumerate() {
                if at_pole(p) {
                    split.push(P::new(ring[(i + n - 1) % n].x, p.y));
                    split.push(P::new(ring[(i + 1) % n].x, p.y));
                } else {
                    split.push(p);
                }
            }
            split.push(split[0]);
            ring = split;
        };
        ring
    }

    fn point(&self, p: P) -> V {
        let (r, h) = self.section(p.y);
        let center = self.origin + self.z * h;
        if r.abs() < 1e-12 * self.radius.abs() {
            return center;
        }
        let (u, v) = circle(p.x);
        center + (self.x * u + self.y * v) * r
    }
}

fn nearest_angle(a: f64, reference: f64) -> f64 {
    a + TAU * ((reference - a) / TAU).round()
}

impl Geometry {
    fn revolve(&mut self, s: Revolution, loops: &[Vec<V>], reverse: bool) {
        let (low, high) = match s.profile {
            Profile::Cone(_) => {
                let Some(bounds) = Aabb::from_points(loops.iter().flatten().map(|&p| s.uv(p)))
                else {
                    return;
                };
                (bounds.min_y, bounds.max_y)
            }
            Profile::Sphere => (-FRAC_PI_2, FRAC_PI_2),
            Profile::Torus(_) => (-PI, PI),
        };
        let lift = |p| s.point(p);
        if loops.is_empty() {
            self.grid([P::new(0., low), P::new(TAU, high)], [24, 16], vec![], lift);
            return;
        }
        let mut rings: Vec<_> = loops.iter().map(|r| s.ring(r)).collect();
        let torus = matches!(s.profile, Profile::Torus(_));
        for ring in &mut rings {
            for i in 1..ring.len() {
                ring[i].x = nearest_angle(ring[i].x, ring[i - 1].x);
                if torus {
                    ring[i].y = nearest_angle(ring[i].y, ring[i - 1].y);
                }
            }
        }
        // A pair of loops winding around the parameter seam bounds a band.
        // On a sphere a single winding loop closes at the appropriate pole.
        let swap = torus
            && rings
                .iter()
                .any(|r| (r.last().unwrap().y - r[0].y).abs() > PI);
        let flip = |p: P| if swap { P::new(p.y, p.x) } else { p };
        if swap {
            for p in rings.iter_mut().flatten() {
                *p = flip(*p);
            }
        }
        let (mut bands, mut trims): (Vec<_>, Vec<_>) = rings
            .into_iter()
            .partition(|r| r.len() == 1 || (r.last().unwrap().x - r[0].x).abs() > PI);
        let mut steps = [24, 16];
        if bands.len() == 1 && matches!(s.profile, Profile::Sphere) {
            let north = (bands[0][0].x < bands[0].last().unwrap().x) ^ reverse;
            bands.push(vec![P::new(0., if north { high } else { low })]);
        }
        let seam = trims.first().map_or(0., |r| r[0].x - PI);
        for ring in &mut trims {
            let dx = nearest_angle(ring[0].x, seam + PI) - ring[0].x;
            for p in ring {
                p.x += dx;
            }
        }
        bands.sort_by(|a, b| a[0].y.total_cmp(&b[0].y));
        for pair in bands.as_chunks::<2>().0 {
            let mut sides = vec![];
            for ring in pair {
                let h = ring[0].y;
                if ring.iter().all(|p| (p.y - h).abs() < 1e-10) {
                    sides.push(vec![P::new(seam, h), P::new(seam + TAU, h)]);
                } else {
                    // Split the winding polyline at the same meridian on both sides.
                    let mut row: Vec<_> = ring[..ring.len() - 1]
                        .iter()
                        .map(|p| P::new(seam + (p.x - seam).rem_euclid(TAU), p.y))
                        .collect();
                    row.sort_by(|a, b| a.x.total_cmp(&b.x));
                    let (a, b) = (*row.last().unwrap(), row[0]);
                    let y = a.y + (b.y - a.y) * (seam + TAU - a.x) / (b.x + TAU - a.x);
                    row.insert(0, P::new(seam, y));
                    row.push(P::new(seam + TAU, y));
                    sides.push(row);
                }
            }
            if matches!(s.profile, Profile::Cone(_))
                && sides.iter().all(|r| r.len() == 2)
                && trims.is_empty()
            {
                steps[1] = 1;
            }
            let mut ring = sides.remove(0);
            ring.extend(sides.pop().unwrap().into_iter().rev());
            trims.push(ring);
        }
        if swap {
            for p in trims.iter_mut().flatten() {
                *p = flip(*p);
            }
        }
        if let Some(b) = Aabb::from_points(trims.iter().flatten().copied()) {
            self.grid(
                [P::new(b.min_x, b.min_y), P::new(b.max_x, b.max_y)],
                steps,
                trims,
                lift,
            );
        }
    }
}

// Evaluate in homogeneous coordinates until both directions are complete.
fn de_boor(t: f64, d: usize, k: &[f64], ctrl: &[[f64; 4]]) -> [f64; 4] {
    let span = k
        .partition_point(|&x| x <= t)
        .saturating_sub(1)
        .clamp(d, ctrl.len() - 1);
    let mut row = ctrl[span - d..=span].to_vec();
    for r in 1..=d {
        for j in (r..=d).rev() {
            let i = span + j - d;
            let width = k[i + d + 1 - r] - k[i];
            let a = if width > 0. { (t - k[i]) / width } else { 0. };
            row[j] = std::array::from_fn(|c| row[j - 1][c] * (1. - a) + row[j][c] * a);
        }
    }
    row[d]
}

impl Geometry {
    fn spline(&mut self, s: &SatBSplineSurface, loops: &[Vec<V>]) {
        let (u, v) = (&s.u_knots, &s.v_knots);
        let lo = P::new(u[s.degree_u], v[s.degree_v]);
        let hi = P::new(u[s.control_count_u], v[s.control_count_v]);
        let lift = |p: P| {
            let rows: Vec<_> = s
                .control_points
                .chunks_exact(s.control_count_u)
                .map(|row| de_boor(p.x, s.degree_u, u, row))
                .collect();
            let [x, y, z, w] = de_boor(p.y, s.degree_v, v, &rows);
            V::new(x, y, z) / w
        };
        // Recover UV from each sampled 3D boundary point, refining the closest
        // grid node in both parameters as far as the sampling precision.
        let rings = map_loops(loops, |target| {
            let mut best = lo;
            let mut distance = f64::INFINITY;
            let mut dx = (hi.x - lo.x) / 12.;
            let mut dy = (hi.y - lo.y) / 12.;
            for step in 0..32 {
                let center = best;
                let range = if step == 0 { 0..=12 } else { -1..=1 };
                for i in range.clone() {
                    for j in range.clone() {
                        let p = P::new(
                            (center.x + dx * f64::from(i)).clamp(lo.x, hi.x),
                            (center.y + dy * f64::from(j)).clamp(lo.y, hi.y),
                        );
                        let d = lift(p).distance(&target);
                        if d < distance {
                            (best, distance) = (p, d);
                        }
                    }
                }
                dx *= 0.5;
                dy *= 0.5;
            }
            best
        });
        self.grid([lo, hi], [12, 12], rings, lift);
    }
}

// Weld coincident seams for adjacency only. Keep the original coordinates
// when drawing, including the Z needed for depth tests.
fn point_key(v: V) -> [u64; 3] {
    // Adding zero canonicalizes signed zero before hashing.
    xyz(v).map(|x| ((x * 1e8).round() + 0.).to_bits())
}

fn silhouettes(tris: &[Tri]) -> impl Iterator<Item = Edge> {
    let mut incidence = BTreeMap::new();
    for &t in tris {
        let front = normal(t).z > 0.;
        for edge in pairs(&t) {
            let mut key = edge.map(point_key);
            key.sort_unstable();
            let (_, count, both) = incidence.entry(key).or_insert((edge, 0, 0));
            *count += 1;
            *both |= if front { 1 } else { 2 };
        }
    }
    incidence
        .into_values()
        .filter_map(|(e, n, sides)| (n == 1 || sides == 3).then_some(e))
}

// Clip t in [0,1] against three XY half-planes and the triangle's depth
// plane. All four inequalities are linear along a straight edge.
fn occluded([p, q]: Edge, t: Tri) -> Option<(f64, f64)> {
    let n = normal(t);
    if n.z == 0. {
        return None;
    }
    let (mut lo, mut hi) = (0.0_f64, 1.0_f64);
    let mut clip = |a: f64, b: f64| {
        if a < 0. && b < 0. {
            return None;
        }
        if a < 0. {
            lo = lo.max(a / (a - b));
        }
        if b < 0. {
            hi = hi.min(a / (a - b));
        }
        (lo < hi).then_some(())
    };
    for [a, b] in pairs(&t) {
        let inside = |v| side(xy(a), xy(b), xy(v)) * n.z.signum();
        clip(inside(p), inside(q))?;
    }
    let depth = |v: V| n.dot(&(t[0] - v)) / n.z - 1e-5;
    let (a, b) = (depth(p), depth(q));
    if a.max(b) <= 0. {
        return None;
    }
    clip(a, b)?;
    Some((lo, hi))
}

/// Project world-space edges onto XY, including visible curved silhouettes.
pub fn extract_plan_wireframe_2d(doc: &CadDocument) -> Vec<PlanWire3d> {
    let mut wires = vec![];
    let mut triangles = vec![];
    walk(doc, |wire, mut g| {
        if g.curved {
            g.edges.extend(silhouettes(&g.tris));
        }
        triangles.extend(g.tris);
        wires.push((wire, g.edges, g.curved));
    });
    let bounds = |pts: &[V]| Aabb::from_points(pts.iter().copied().map(xy)).unwrap();
    let index = if wires.iter().any(|w| w.2) {
        Some(FlatBvh::build(
            &triangles.iter().map(|t| bounds(t)).collect::<Vec<_>>(),
        ))
    } else {
        None
    };
    wires
        .into_iter()
        .map(|(mut wire, edges, curved)| {
            let mut seen = HashSet::new();
            let mut hidden = vec![];
            for edge @ [a, b] in edges {
                hidden.clear();
                if let Some(index) = index.as_ref().filter(|_| curved) {
                    index.query(bounds(&edge), 0., &mut |i| {
                        if let Some(span) = occluded(edge, triangles[i as usize]) {
                            hidden.push(span);
                        }
                    });
                    hidden.sort_unstable_by(|a, b| a.0.total_cmp(&b.0));
                }
                let mut start = 0.0_f64;
                let at = |t: f64| a + (b - a) * t;
                for (lo, hi) in hidden.iter().copied().chain([(1., 1.)]) {
                    if lo > start {
                        let segment = [at(start), at(lo)];
                        let mut key = segment.map(|v| {
                            let [x, y, _] = point_key(v);
                            [x, y]
                        });
                        key.sort_unstable();
                        if key[0] != key[1] && seen.insert(key) {
                            let [p, q] = segment.map(|v| [v.x, v.y]);
                            wire.edges.push((p, q));
                        }
                    }
                    start = start.max(hi);
                }
            }
            wire
        })
        .collect()
}

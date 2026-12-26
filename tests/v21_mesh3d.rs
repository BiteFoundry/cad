use acadrust::entities::acis::{primitives::*, *};
use acadrust::entities::*;
use acadrust::tables::BlockRecord;
use acadrust::types::{Color, Vector3 as V};
use acadrust::{CadDocument, EntityType as E};
use cad::mesh3d::*;
use cad::model::Unit;
use serde_json::Value;
use std::f64::consts::{FRAC_PI_2, PI};

const ZERO: [f64; 3] = [0.; 3];
const X: [f64; 3] = [1., 0., 0.];
const Z: [f64; 3] = [0., 0., 1.];
const NIL: SatPointer = SatPointer::NULL;

fn drawing(e: E) -> CadDocument {
    let mut doc = CadDocument::new();
    doc.add_entity(e).unwrap();
    doc
}

fn solid(sat: &SatDocument) -> E {
    E::Solid3D(Solid3D::from_sat(&sat.to_sat_string()))
}

fn bundle(d: &CadDocument) -> Mesh3dBundle {
    extract_mesh3d(d, Unit::Millimeters).unwrap()
}

fn records(b: &Mesh3dBundle) -> impl Iterator<Item = [V; 4]> {
    b.stl_bytes[84..].as_chunks::<50>().0.iter().map(|r| {
        let read = |i: usize| f64::from(f32::from_le_bytes(r[i..i + 4].try_into().unwrap()));
        std::array::from_fn(|i| V::new(read(i * 12), read(i * 12 + 4), read(i * 12 + 8)))
    })
}

fn close(a: f64, b: f64) {
    assert!((a - b).abs() < 1e-6, "{a} != {b}");
}

#[test]
fn primitives_from_sat_and_sab() {
    for (name, sat, lo, hi, area) in [
        (
            "box",
            build_box(ZERO, 2., 4., 6.),
            [-1., -2., -3.],
            [1., 2., 3.],
            88.,
        ),
        (
            "wedge",
            build_wedge(ZERO, 3., 4., 2.),
            ZERO,
            [3., 4., 2.],
            36.,
        ),
        (
            "cylinder",
            build_cylinder(ZERO, 2., 3.),
            [-2., -2., 0.],
            [2., 2., 3.],
            20. * PI,
        ),
        (
            "cone",
            build_cone(ZERO, 3., 4.),
            [-3., -3., 0.],
            [3., 3., 4.],
            24. * PI,
        ),
        (
            "sphere",
            build_sphere(ZERO, 2.),
            [-2.; 3],
            [2.; 3],
            16. * PI,
        ),
        (
            "torus",
            build_torus(ZERO, 3., 1.),
            [-4., -4., -1.],
            [4., 4., 1.],
            12. * PI * PI,
        ),
    ] {
        for e in [
            solid(&sat),
            E::Solid3D(Solid3D::from_sab(SabWriter::write(&sat))),
        ] {
            let d = drawing(e);
            let b = bundle(&d);
            let summary = &b.summary;
            let area3d = summary.total_area;
            assert!(
                (area3d / area - 1.).abs() < 0.03,
                "{name} area {area3d} expected {area}"
            );
            if matches!(name, "box" | "wedge") {
                close(area3d, area);
            }
            for i in 0..3 {
                close(summary.bbox_min[i], lo[i]);
                close(summary.bbox_max[i], hi[i]);
            }
            let triangles = summary.triangle_count;
            assert_eq!(b.stl_bytes.len(), 84 + 50 * triangles as usize);
            assert_eq!(b.stl_bytes[80..84], triangles.to_le_bytes());
            assert_eq!(b.stl_meta_json()["parts"][0][2], triangles);
            assert!(!extract_plan_wireframe_2d(&d)[0].edges.is_empty());
        }
    }
}

#[test]
fn upgrade_legacy_and_apply_reflected_placement() {
    let mut sat = build_cylinder(ZERO, 2., 5.);
    sat.header.version = SatVersion::V4_0;
    // SatWriter itself drops slots 2 and 4. Compare its output with the
    // explicit downgrade, so the fixture never loses those slots twice.
    let text = sat.to_sat_string();
    downgrade_records_to_v400(&mut sat.records);
    for edge in sat.records_of_type("edge") {
        let fields = edge.tokens[1..]
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join(" ");
        assert!(text.contains(&format!("edge $-1 {fields} #")));
    }
    let b = bundle(&drawing(E::Solid3D(Solid3D::from_sat(&text))));
    close(b.summary.bbox_max[2], 5.);
    assert!((b.summary.total_area / (28. * PI) - 1.).abs() < 0.03);
    let mut sat = build_box(X, 2., 4., 6.);
    sat.set_placement([[0., 1., 0.], [1., 0., 0.], Z], [3., 5., 7.], 2.);
    let b = bundle(&drawing(solid(&sat)));
    assert_eq!(b.summary.bbox_min, [-1., 5., 1.]);
    assert_eq!(b.summary.bbox_max, [7., 9., 13.]);
    outward(&b, V::new(3., 7., 7.));
}

fn outward(b: &Mesh3dBundle, center: V) {
    for [n, a, p, q] in records(b) {
        let cross = (p - a).cross(&(q - a));
        assert!(
            cross.dot(&n) > 0. && n.dot(&(a - center)) > 0.,
            "{n} at {a}"
        );
    }
}

#[test]
fn korean_envelope_and_viscam_words_keep_every_part() {
    let mut d = CadDocument::new();
    for _ in 0..201 {
        let mut f = Face3D::new(V::ZERO, V::UNIT_X, V::UNIT_Y, V::UNIT_Y);
        f.common.layer = "구조-3D".into();
        f.common.color = Color::Rgb {
            r: 255,
            g: 128,
            b: 8,
        };
        d.add_entity(E::Face3D(f)).unwrap();
    }
    let b = bundle(&d);
    assert_eq!(b.summary.part_count, 201);
    assert!(b.stl_bytes.starts_with(b"CAD Binary STL; unit=mm\0"));
    assert_eq!(b.stl_bytes[132..134], 0xfe01_u16.to_le_bytes());
    let bytes = b.to_http_envelope().unwrap();
    let end = 4 + u32::from_le_bytes(bytes[..4].try_into().unwrap()) as usize;
    let meta: Value = serde_json::from_slice(&bytes[4..end]).unwrap();
    assert_eq!(&bytes[end..], b.stl_bytes.as_ref());
    assert_eq!(meta["unit"], "mm");
    let parts = meta["parts"].as_array().unwrap();
    assert_eq!(parts.len(), 201);
    assert!(parts[0][0].as_str().unwrap().contains("구조-3D"));
    assert_eq!(parts[0][1], "#FF8008");
    assert_eq!(
        parts.iter().map(|p| p[2].as_u64().unwrap()).sum::<u64>(),
        u64::from(b.summary.triangle_count)
    );
}

fn block(doc: &mut CadDocument, name: &str, base: V, parts: Vec<E>) {
    let mut b = BlockRecord::new(name);
    b.handle = doc.allocate_handle();
    let owner = b.handle;
    b.base_point = base;
    doc.block_records.add(b).unwrap();
    for mut part in parts {
        part.common_mut().owner_handle = owner;
        doc.add_entity(part).unwrap();
    }
}

#[test]
fn nested_mirrored_array_applies_base_scale_spacing_rotation_ocs_then_parent() {
    let mut d = CadDocument::new();
    let mut part = solid(&build_box([2., 1., 3.], 2., 4., 6.));
    part.common_mut().color = Color::ByBlock;
    block(
        &mut d,
        "box",
        V::new(1., 1., 3.),
        vec![part, E::Insert(Insert::new("box", V::ZERO))],
    );
    let mut i = Insert::new("box", V::new(5., 6., 7.));
    i.set_x_scale(-1.);
    i.set_y_scale(2.);
    i.rotation = FRAC_PI_2;
    i.normal = V::UNIT_Y;
    i.column_count = 2;
    i.column_spacing = 10.;
    i.common.color = Color::ByBlock;
    block(&mut d, "array", V::ZERO, vec![E::Insert(i)]);
    let mut root = Insert::new("array", V::new(100., 0., 0.));
    root.common.layer = "steel".into();
    root.common.color = Color::Index(1);
    let h = d.add_entity(E::Insert(root)).unwrap();
    let b = bundle(&d);
    assert_eq!(b.summary.part_count, 2);
    let wires = extract_plan_wireframe_2d(&d);
    assert_eq!(wires.len(), 2);
    for (i, w) in wires.iter().enumerate() {
        let p = &b.summary.parts[i];
        let z = 5. + 10. * i as f64;
        assert_eq!(w.instance_path[0], (h.value(), 0, 0));
        assert_eq!(w.instance_path[1].1, i as u16);
        assert_eq!(w.layer, "steel");
        assert_eq!(w.color, Color::Index(1));
        assert_eq!(p.color.as_deref(), Some("#FF0000"));
        close(p.bbox_min[2], z - 1.);
        close(p.bbox_max[2], z + 1.);
        let pts: Vec<_> = w.edges.iter().flat_map(|&(a, b)| [a, b]).collect();
        for x in [91., 99.] {
            for y in [4., 10.] {
                assert!(
                    pts.iter()
                        .any(|q| (q[0] - x).abs() < 1e-7 && (q[1] - y).abs() < 1e-7)
                );
            }
        }
        for [n, a, b, c] in records(&b).skip(12 * i).take(12) {
            assert!(n.dot(&(a - V::new(95., 7., z))) > 0.);
            assert!(n.dot(&(b - a).cross(&(c - a))) > 0.);
        }
    }
}

#[test]
fn sideways_torus_loses_its_hidden_inner_contour() {
    let mut d = CadDocument::new();
    block(
        &mut d,
        "ring",
        V::ZERO,
        vec![solid(&build_torus(ZERO, 3., 1.))],
    );
    let mut i = Insert::new("ring", V::ZERO);
    i.normal = V::UNIT_Y;
    i.set_x_scale(2.);
    d.add_entity(E::Insert(i)).unwrap();
    let wires = extract_plan_wireframe_2d(&d);
    let edges = &wires[0].edges;
    assert!(!edges.is_empty());
    for &(a, b) in edges {
        let x = a[0].midpoint(b[0]);
        let y = a[1].midpoint(b[1]);
        assert!(
            x.abs() > 5.9 || y.abs() > 0.97,
            "inside silhouette at {x},{y}"
        );
    }
}

#[test]
fn pure_2d_and_empty_acis_with_wire_data() {
    let mut d = drawing(E::Line(Line::new()));
    assert!(extract_mesh3d(&d, Unit::Meters).is_none());
    assert!(extract_plan_wireframe_2d(&d).is_empty());
    let mut s = Solid3D::new();
    s.add_wire_from_points(vec![V::UNIT_X, V::UNIT_Y, V::UNIT_Z]);
    d.add_entity(E::Solid3D(s)).unwrap();
    assert_eq!(extract_plan_wireframe_2d(&d)[0].edges.len(), 2);
}

fn polygon_loop(sat: &mut SatDocument, points: &[V], next: SatPointer) -> SatPointer {
    let vertices: Vec<_> = points
        .iter()
        .map(|p| {
            let pos = SatPointer(sat.add_point(p.x, p.y, p.z));
            SatPointer(sat.add_vertex(NIL, pos))
        })
        .collect();
    let count = points.len();
    let edges: Vec<_> = (0..count)
        .map(|i| {
            let j = (i + 1) % count;
            let p = points[i];
            let dir = (points[j] - p).normalize();
            let line = SatPointer(sat.add_straight_curve([p.x, p.y, p.z], [dir.x, dir.y, dir.z]));
            SatPointer(sat.add_edge(
                vertices[i],
                0.,
                vertices[j],
                p.distance(&points[j]),
                NIL,
                line,
                Sense::Forward,
            ))
        })
        .collect();
    let first = sat.records.len() as i32;
    let co = |i: usize| SatPointer(first + (i % count) as i32);
    for (i, e) in edges.into_iter().enumerate() {
        sat.add_coedge(co(i + 1), co(i + count - 1), NIL, e, Sense::Forward, NIL);
    }
    SatPointer(sat.add_loop(next, co(0), NIL))
}

fn square(low: f64, high: f64) -> [V; 4] {
    [
        V::new(low, low, 0.),
        V::new(high, low, 0.),
        V::new(high, high, 0.),
        V::new(low, high, 0.),
    ]
}

#[test]
fn inner_loop_before_outer_with_same_winding_is_a_hole() {
    let mut sat = SatDocument::new_body();
    let plane = SatPointer(sat.add_plane_surface(ZERO, Z, X));
    let outer = polygon_loop(&mut sat, &square(-3., 3.), NIL);
    let inner = polygon_loop(&mut sat, &square(-1., 1.), outer);
    sat.add_face(NIL, inner, NIL, plane, Sense::Reversed, Sidedness::Single);
    let d = drawing(E::Region(Region::from_sat(&sat.to_sat_string())));
    let b = bundle(&d);
    close(b.summary.total_area, 32.);
    assert_eq!(b.summary.entity_counts["REGION"], 1);
    for [n, a, b, c] in records(&b) {
        close(n.z, -1.);
        let turn = |p: V, q: V| p.x * q.y - p.y * q.x;
        assert!(
            turn(a, b) > 0. || turn(b, c) > 0. || turn(c, a) > 0.,
            "hole covered"
        );
    }
    assert_eq!(extract_plan_wireframe_2d(&d)[0].edges.len(), 8);
}

#[test]
fn trimmed_spline_and_seam_crossing_cylinder() {
    let mut sat = SatDocument::new_body();
    let knots = [(0., 2), (1., 2)];
    let surf = SatPointer(sat.add_spline_surface(
        false,
        false,
        1,
        1,
        false,
        false,
        &knots,
        &knots,
        &[ZERO, X, [0., 1., 0.], [1., 1., 0.]],
        None,
        1e-7,
    ));
    let trim = polygon_loop(&mut sat, &square(0.25, 0.75), NIL);
    sat.add_face(NIL, trim, NIL, surf, Sense::Forward, Sidedness::Single);
    let mut s = Surface::new(SurfaceKind::Nurb);
    s.acis_data = AcisData::from_sat_document(&sat);
    let b = bundle(&drawing(E::Surface(Box::new(s))));
    close(b.summary.total_area, 0.25);
    close(b.summary.bbox_min[0], 0.25);
    close(b.summary.bbox_max[1], 0.75);
    let mut sat = SatDocument::new_body();
    let surf = SatPointer(sat.add_cone_surface(ZERO, Z, X, 1., 1., 0.));
    let point = |a: f64, z| V::new(a.cos(), a.sin(), z);
    let trim = polygon_loop(
        &mut sat,
        &[point(3., 0.), point(-3., 0.), point(-3., 2.), point(3., 2.)],
        NIL,
    );
    sat.add_face(NIL, trim, NIL, surf, Sense::Forward, Sidedness::Single);
    let b = bundle(&drawing(E::Body(Body::from_sat(&sat.to_sat_string()))));
    assert!(b.summary.bbox_max[0] < -0.98);
    assert!((b.summary.total_area - 4. * (PI - 3.)).abs() < 1e-4);
}

#[test]
fn meshes_keep_concavities_hidden_edges_and_wrapped_cells() {
    let mut m = Mesh::new();
    m.add_vertices(&[
        V::ZERO,
        V::new(3., 0., 0.),
        V::new(3., 3., 0.),
        V::new(1., 1., 0.),
        V::new(0., 3., 0.),
    ]);
    m.add_face(MeshFace::new(vec![0, 1, 2, 3, 4]));
    let mut d = drawing(E::Mesh(m));
    let mut pf = PolyfaceMesh::new();
    for p in square(0., 1.) {
        pf.add_vertex(PolyfaceVertex::new(p));
    }
    pf.add_quad(-1, 2, 3, 3);
    pf.add_triangle(1, 3, 4);
    d.add_entity(E::PolyfaceMesh(pf)).unwrap();
    let mut grid = PolygonMeshEntity::new();
    grid.flags.insert(PolygonMeshFlags::CLOSED_M);
    grid.m_vertex_count = 3;
    grid.n_vertex_count = 2;
    for v in [V::ZERO, V::UNIT_X, V::UNIT_Y] {
        grid.vertices.push(PolygonMeshVertex::at(v));
        grid.vertices.push(PolygonMeshVertex::at(v + V::UNIT_Z));
    }
    d.add_entity(E::PolygonMesh(grid)).unwrap();
    let [a, b, c, e] = square(0., 1.);
    d.add_entity(E::Face3D(Face3D::new(a, b, c, a))).unwrap();
    d.add_entity(E::Face3D(Face3D::new(a, b, c, e))).unwrap();
    let s = bundle(&d).summary;
    assert_eq!(
        s.parts.iter().map(|p| p.triangles).collect::<Vec<_>>(),
        [3, 2, 6, 1, 2]
    );
    close(s.parts[0].area, 6.);
    let wires = extract_plan_wireframe_2d(&d);
    assert_eq!(wires[0].edges.len(), 5);
    assert_eq!(wires[1].edges.len(), 4);
    assert!(!wires[1].edges.iter().any(|(p, q)| p[1] == 0. && q[1] == 0.));
    assert_eq!(wires[2].edges.len(), 3);
    assert_eq!(wires[4].edges.len(), 4);
    let crossing = Mesh::from_quads(square(0., 1.).to_vec(), &[(0, 2, 1, 3)]);
    assert!(extract_mesh3d(&drawing(E::Mesh(crossing)), Unit::Feet).is_none());
}

#[test]
fn other_faces_clip_only_the_closer_part_of_a_silhouette() {
    let mut d = drawing(solid(&build_sphere(ZERO, 1.)));
    // A plane z=x-0.125 crosses the frontmost rim between longitude samples.
    let corners = square(-2., 2.).map(|v| V::new(v.x, v.y, v.x - 0.125));
    d.add_entity(E::Mesh(Mesh::from_quads(corners.to_vec(), &[(0, 1, 2, 3)])))
        .unwrap();
    let wires = extract_plan_wireframe_2d(&d);
    let mut tips: Vec<_> = wires[0].edges.iter().flat_map(|&(a, b)| [a, b]).collect();
    assert!(tips.iter().all(|p| p[0] <= 0.125011));
    tips.retain(|p| (p[0] - 0.12501).abs() < 1e-7);
    assert_eq!(tips.len(), 2);
    assert!(tips[0][1] * tips[1][1] < 0.);
}

#[test]
fn unsupported_surface_keeps_curves_and_layer_color() {
    let mut sat = build_box(ZERO, 2., 4., 6.);
    for r in &mut sat.records {
        if r.entity_type == "plane-surface" {
            r.entity_type = "unknown-surface".into();
        }
    }
    let mut d = CadDocument::new();
    let mut layer = acadrust::tables::Layer::new("blue");
    layer.color = Color::Index(5);
    d.layers.add(layer).unwrap();
    let mut part = solid(&sat);
    part.common_mut().layer = "blue".into();
    d.add_entity(part).unwrap();
    assert!(extract_mesh3d(&d, Unit::Millimeters).is_none());
    let wires = extract_plan_wireframe_2d(&d);
    assert_eq!(wires[0].color, Color::Index(5));
    assert_eq!(wires[0].edges.len(), 4);
}

#[test]
fn sphere_cap_and_torus_band_are_trimmed_before_lifting() {
    for (mut sat, torus) in [
        (build_sphere(ZERO, 2.), false),
        (build_torus(ZERO, 3., 1.), true),
    ] {
        let mut next = NIL;
        for radius in if torus { vec![2., 4.] } else { vec![2.] } {
            let p = SatPointer(sat.add_point(radius, 0., 0.));
            let v = SatPointer(sat.add_vertex(NIL, p));
            let curve = SatPointer(sat.add_ellipse_curve(ZERO, Z, [radius, 0., 0.], 1.));
            let edge = SatPointer(sat.add_edge(v, 0., v, 2. * PI, NIL, curve, Sense::Forward));
            let co = SatPointer(sat.records.len() as i32);
            sat.add_coedge(co, co, NIL, edge, Sense::Forward, NIL);
            next = SatPointer(sat.add_loop(next, co, NIL));
        }
        let face = sat
            .records
            .iter_mut()
            .find(|r| r.entity_type == "face")
            .unwrap();
        face.tokens[2] = SatToken::Pointer(next);
        let b = bundle(&drawing(solid(&sat)));
        let area = if torus { 6. * PI * PI } else { 8. * PI };
        assert!((b.summary.total_area / area - 1.).abs() < 0.03);
        close(b.summary.bbox_min[2], 0.);
        close(b.summary.bbox_max[2], if torus { 1. } else { 2. });
    }
}

#[test]
fn cone_sector_uses_both_longitudes_at_the_apex() {
    let mut sat = SatDocument::new_body();
    let surface = SatPointer(sat.add_cone_surface(ZERO, Z, X, 1., 0.8, -0.6));
    let ring = polygon_loop(
        &mut sat,
        &[V::UNIT_X, V::UNIT_Y, V::new(0., 0., 4. / 3.)],
        NIL,
    );
    sat.add_face(NIL, ring, NIL, surface, Sense::Forward, Sidedness::Single);
    let b = bundle(&drawing(solid(&sat)));
    let expected = PI * (5. / 3.) / 4.;
    assert!((b.summary.total_area / expected - 1.).abs() < 0.001);
    close(b.summary.bbox_max[2], 4. / 3.);
}

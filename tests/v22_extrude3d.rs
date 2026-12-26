use std::collections::BTreeMap;
use std::path::Path;

use acadrust::types::Vector3 as V;
use cad::extrude3d::{
    Extrude3dOptions as Options, Extrude3dResult as Model, extrude_plan_to_mesh3d as extrude,
};
use cad::load::load_drawing;
use cad::mesh3d::Mesh3dPartMeta as Part;
use cad::model::{CadEntity, Drawing, EntityKind as Kind, RawStyle, Unit};
use cad::spatial::{Point as P, index_drawing};

fn drawing(entities: Vec<(&str, Kind)>) -> Drawing {
    let mut d = Drawing::empty("plan.dxf".into(), Unit::Millimeters, false);
    for ((layer, kind), handle) in entities.into_iter().zip(1..) {
        d.entities.push(CadEntity {
            handle,
            style: RawStyle {
                layer: layer.into(),
                ..Default::default()
            },
            kind,
            visible: true,
        });
    }
    index_drawing(&mut d);
    d
}

fn line(x: f64, y: f64, r: f64, u: f64) -> Kind {
    Kind::Line {
        a: P::new(x, y),
        b: P::new(r, u),
    }
}

fn rect(x: f64, y: f64, r: f64, u: f64) -> Kind {
    Kind::polyline(
        [P::new(x, y), P::new(r, y), P::new(r, u), P::new(x, u)].map(|p| (p, 0.)),
        true,
    )
}

fn office() -> Drawing {
    load_drawing(Path::new("fixtures/local/demo-office-rev2.dxf"), None).unwrap()
}

fn parts<'a>(m: &'a Model, kind: &'a str) -> impl Iterator<Item = &'a Part> {
    m.bundle
        .summary
        .parts
        .iter()
        .filter(move |p| p.entity_type == kind)
}

fn bounds(m: &Model, kind: &str, lo: [f64; 3], hi: [f64; 3]) {
    assert!(
        parts(m, kind).any(|p| p.bbox_min == lo && p.bbox_max == hi),
        "{kind} {lo:?}..{hi:?}: {:?}",
        parts(m, kind).collect::<Vec<_>>()
    );
}

fn word(s: &[u8]) -> u32 {
    u32::from_le_bytes(s[..4].try_into().unwrap())
}

// Decode the actual runs. Every directed edge of a sealed part has a reverse
// and the volume integral is positive for outward winding.
fn verify(m: &Model, mut check: impl FnMut(&Part, V, [V; 3])) {
    let stl = &m.bundle.stl_bytes;
    let n = m.meta.triangle_count;
    assert!(
        stl.starts_with(
            format!(
                "CAD Binary STL; unit={}; origin=local-extrude",
                m.meta.unit.short_name()
            )
            .as_bytes()
        )
    );
    assert_eq!(n, word(&stl[80..]));
    assert_eq!(n, m.bundle.summary.triangle_count);
    assert_eq!(stl.len(), 84 + 50 * n as usize);
    let mut records = stl[84..].as_chunks::<50>().0.iter();
    for p in &m.bundle.summary.parts {
        let rgb = u32::from_str_radix(&p.color.as_ref().unwrap()[1..], 16).unwrap();
        let color = 0x8000 | ((rgb & 0xf80000) >> 9) | ((rgb & 0xf800) >> 6) | ((rgb & 0xf8) >> 3);
        let mut edges = BTreeMap::new();
        let mut volume = 0.;
        for _ in 0..p.triangles {
            let r = records.next().unwrap();
            assert_eq!(u16::from_le_bytes([r[48], r[49]]), color as u16);
            let f = |i: usize| f32::from_bits(word(&r[i * 4..])) as f64;
            let [normal, a, b, c] = [0, 3, 6, 9].map(|i| V::new(f(i), f(i + 1), f(i + 2)));
            let cross = (b - a).cross(&(c - a));
            assert!(
                (normal - cross.normalize()).length() < 1e-6 && (normal.length() - 1.).abs() < 1e-6
            );
            volume += a.dot(&b.cross(&c));
            let key = |v: V| [v.x, v.y, v.z].map(f64::to_bits);
            for (a, b) in [(a, b), (b, c), (c, a)] {
                *edges.entry((key(a), key(b))).or_insert(0) += 1;
            }
            let [x, y, z] = m.meta.origin_offset;
            check(p, normal, [a, b, c].map(|p| p + V::new(x, y, z)));
        }
        assert!(volume > 0., "{p:?}");
        assert!(
            edges
                .iter()
                .all(|(&(a, b), &n)| n == 1 && edges.get(&(b, a)) == Some(&1)),
            "open edges on {p:?}"
        );
    }
    assert!(records.next().is_none());
}

#[test]
fn office_courtyard_columns_wall_pair_and_both_door_hosts() {
    let d = office();
    let m = extrude(&d, &Options::default()).unwrap();
    assert_eq!(
        (m.meta.wall_polygons, m.meta.columns, m.meta.doors),
        (2, 6, 3)
    );
    assert_eq!(m.meta.origin_offset, [-200., -200., 0.]);
    assert_eq!(
        m.bundle.stl_bytes,
        extrude(&d, &Options::default()).unwrap().bundle.stl_bytes
    );
    bounds(&m, "Slab", [-200., -200., -200.], [12200., 8200., 0.]);
    bounds(&m, "Wall", [3200., 2800., 0.], [3350., 7800., 2800.]);
    bounds(&m, "Column", [5800., 0., 0.], [6200., 400., 2800.]);
    assert!(parts(&m, "Column").all(|p| p.triangles == 12 && p.layer == "S-COL"));
    assert!(parts(&m, "Door").any(|p| p.handle == "301"
        && p.bbox_min == [1200., 2782.5, 0.]
        && p.bbox_max == [2100., 2817.5, 2100.]));
    bounds(&m, "Lintel", [1200., 2700., 2100.], [2100., 2900., 2800.]);
    bounds(&m, "Lintel", [5200., 0., 2100.], [6100., 200., 2800.]);
    let mut area = 0.;
    verify(&m, |p, n, [a, b, c]| {
        if p.handle == "100" && n.z > 0. {
            area += (b - a).cross(&(c - a)).z / 2.;
            for q in [V::new(6000., 4000., 0.), V::new(5650., 100., 0.)] {
                assert!(
                    [(a, b), (b, c), (c, a)]
                        .iter()
                        .any(|&(u, v)| (v - u).cross(&(q - u)).z < 0.)
                );
            }
        }
    });
    assert_eq!(area, 12000. * 8000. - 11600. * 7600. - 900. * 200.);
    let data = m.to_http_envelope().unwrap();
    let end = 4 + word(&data) as usize;
    let json: serde_json::Value = serde_json::from_slice(&data[4..end]).unwrap();
    assert_eq!(json["unit"], "mm");
    assert_eq!(json["parts"], m.bundle.stl_meta_json()["parts"]);
    assert_eq!(json["extrude"], serde_json::to_value(&m.meta).unwrap());
    assert_eq!(json["origin_offset"], json["extrude"]["origin_offset"]);
    assert_eq!(&data[end..], &*m.bundle.stl_bytes);
}

#[test]
fn continuous_wall_cuts_are_sealed_and_respect_zero_height_intervals() {
    for (walls, width) in [
        (vec![line(0., 0., 5000., 0.)], 200.),
        (
            vec![line(0., -75., 5000., -75.), line(5000., 75., 0., 75.)],
            150.,
        ),
        (vec![rect(0., -75., 5000., 75.)], 150.),
        (vec![rect(0., -300., 5000., 300.)], 600.),
    ] {
        let mut entities: Vec<_> = walls.into_iter().map(|w| ("Wall", w)).collect();
        entities.extend([
            ("DOOR", line(500., 0., 1400., 0.)),
            ("A-GLAZ", line(2200., 0., 3700., 0.)),
        ]);
        let d = drawing(entities);
        let m = extrude(&d, &Options::default()).unwrap();
        let y = width / 2.;
        bounds(&m, "Door", [500., -17.5, 0.], [1400., 17.5, 2100.]);
        bounds(&m, "Lintel", [500., -y, 2100.], [1400., y, 2800.]);
        bounds(&m, "Sill", [2200., -y, 0.], [3700., y, 900.]);
        bounds(&m, "Window", [2200., -15., 900.], [3700., 15., 2100.]);
        bounds(&m, "Lintel", [2200., -y, 2100.], [3700., y, 2800.]);
        let mut jambs = [0; 4];
        verify(&m, |p, n, tri| {
            if p.entity_type == "Wall" {
                for (i, x) in [500., 1400., 2200., 3700.].into_iter().enumerate() {
                    if tri.iter().all(|p| p.x == x) {
                        assert_eq!(n.x, if i % 2 == 0 { 1. } else { -1. });
                        jambs[i] += 1;
                    }
                }
            }
        });
        assert_eq!(jambs, [2; 4]);
        let m = extrude(
            &d,
            &Options {
                door_height_mm: 2800.,
                window_sill_mm: 0.,
                window_head_mm: 2800.,
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(parts(&m, "Lintel").chain(parts(&m, "Sill")).count(), 0);
        verify(&m, |_, _, _| {});
    }
}

#[test]
fn gap_in_double_lines_and_closed_strips_uses_measured_width() {
    for walls in [
        vec![
            line(0., 0., 0., 1000.),
            line(160., 1000., 160., 0.),
            line(160., 1900., 160., 5000.),
            line(0., 1900., 0., 5000.),
        ],
        vec![rect(0., 0., 160., 1000.), rect(0., 1900., 160., 5000.)],
    ] {
        let mut entities: Vec<_> = walls.into_iter().map(|w| ("Wall", w)).collect();
        entities.push(("WIND", line(80., 1000., 80., 1900.)));
        let m = extrude(&drawing(entities), &Options::default()).unwrap();
        bounds(&m, "Sill", [0., 1000., 0.], [160., 1900., 900.]);
        bounds(&m, "Window", [65., 1000., 900.], [95., 1900., 2100.]);
        bounds(&m, "Lintel", [0., 1000., 2100.], [160., 1900., 2800.]);
        verify(&m, |_, _, _| {});
    }
}

#[test]
fn survey_coordinates_preserve_local_panes() {
    let x = 1e9;
    let d = drawing(vec![
        ("WALL", line(x, x, x + 5000., x)),
        ("Window", line(x + 1000., x, x + 2000., x)),
        ("Door", line(x + 3000., x, x + 3900., x)),
    ]);
    let m = extrude(
        &d,
        &Options {
            include_slab: false,
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(m.meta.origin_offset, [x, x - 100., 0.]);
    let mut ys = [vec![], vec![]];
    verify(&m, |p, _, tri| {
        let i = match p.entity_type.as_str() {
            "Window" => 0,
            "Door" => 1,
            _ => return,
        };
        ys[i].extend(tri.map(|q| q.y - x));
    });
    for (mut coords, half) in ys.into_iter().zip([15., 17.5]) {
        coords.sort_by(f64::total_cmp);
        coords.dedup();
        assert_eq!(coords, [-half, half]);
    }
}

#[test]
fn reflected_insert_and_nonuniform_scale() {
    let mut d = office();
    let e = d.entities.iter_mut().find(|e| e.handle == 0x200).unwrap();
    let Kind::Insert { sx, .. } = &mut e.kind else {
        panic!()
    };
    *sx = -2.;
    index_drawing(&mut d);
    let m = extrude(
        &d,
        &Options {
            visible_layers: Some(vec!["S-COL".into()]),
            ..Options::default()
        },
    )
    .unwrap();
    bounds(&m, "Column", [-200., 0., 0.], [600., 400., 2800.]);
    verify(&m, |p, n, tri| {
        if p.handle == "200" {
            assert!(n.dot(&(tri[0] - V::new(200., 200., 1400.))) > 0.);
        }
    });
}

#[test]
fn layer_fallback_and_explicit_prefix() {
    for layer in [
        "M-HVAC",
        "MEP",
        "E-TRAY",
        "F-SPRINKLER",
        "INSUL",
        "A-GRID",
        "설비",
    ] {
        let d = drawing(vec![(layer, line(0., 0., 1000., 0.))]);
        let err = extrude(&d, &Options::default()).unwrap_err().to_string();
        assert!(err.contains(layer) && err.contains("wall_layers"));
        let m = extrude(
            &d,
            &Options {
                wall_layers: vec![layer.to_lowercase()],
                ..Options::default()
            },
        )
        .unwrap();
        assert!(!m.meta.fallback_generic_layers);
    }
    let d = drawing(vec![
        ("A-GEOM", line(0., 0., 1000., 0.)),
        ("E-POWER", line(0., 500., 1000., 500.)),
    ]);
    assert!(extrude(&d, &Options::default()).is_err());
    let m = extrude(
        &d,
        &Options {
            wall_layers: vec!["e-".into()],
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(parts(&m, "Wall").next().unwrap().layer, "E-POWER");
    let m = extrude(
        &d,
        &Options {
            visible_layers: Some(vec!["A-GEOM".into()]),
            ..Default::default()
        },
    )
    .unwrap();
    assert!(m.meta.fallback_generic_layers);
}

#[test]
fn invalid_options_do_not_clamp() {
    let d = drawing(vec![("0", line(0., 0., 1000., 0.))]);
    assert!(serde_json::from_str::<Options>(r#"{"wall_h":1200}"#).is_err());
    for o in [
        Options {
            wall_height_mm: f64::INFINITY,
            ..Default::default()
        },
        Options {
            wall_height_mm: 0.,
            ..Default::default()
        },
        Options {
            wall_thickness_mm: -1.,
            ..Default::default()
        },
        Options {
            window_sill_mm: -1.,
            ..Default::default()
        },
        Options {
            window_sill_mm: 2200.,
            ..Default::default()
        },
        Options {
            window_head_mm: 2900.,
            ..Default::default()
        },
        Options {
            window_head_mm: f64::NAN,
            ..Default::default()
        },
        Options {
            door_height_mm: 2900.,
            ..Default::default()
        },
        Options {
            door_height_mm: 0.,
            ..Default::default()
        },
        Options {
            slab_thickness_mm: 0.,
            ..Default::default()
        },
        Options {
            slab_thickness_mm: f64::NAN,
            include_slab: false,
            ..Default::default()
        },
    ] {
        assert!(extrude(&d, &o).is_err());
    }
}

#[test]
fn greedy_pairing_preserves_unclaimed_overhangs_and_uses_drawing_units() {
    let mut d = drawing(vec![
        ("WALL", line(0., 0., 6., 0.)),
        ("WALL", line(5., 0.15, 1., 0.15)),
        ("WALL", line(0., -0.3, 6., -0.3)),
    ]);
    d.unit = Unit::Meters;
    let m = extrude(&d, &Options::default()).unwrap();
    let mut widths: Vec<_> = parts(&m, "Wall")
        .map(|p| ((p.bbox_max[1] - p.bbox_min[1]) * 1000.).round() as i32)
        .collect();
    widths.sort();
    assert_eq!(widths, [150, 200, 300, 300]);
    assert!(parts(&m, "Wall").all(|p| (p.bbox_max[2] - 2.8).abs() < 1e-9));
    verify(&m, |_, _, _| {});
}

#[test]
fn nested_wall_caps_and_interior_column_are_independent() {
    let d = drawing(vec![
        ("A-WALL", rect(0., 0., 6000., 4000.)),
        ("A-WALL", rect(200., 200., 5800., 3800.)),
        (
            "S-COL",
            Kind::Circle {
                center: P::new(3000., 2000.),
                radius: 200.,
            },
        ),
    ]);
    let m = extrude(&d, &Options::default()).unwrap();
    let mut area = 0.;
    verify(&m, |p, n, [a, b, c]| {
        if p.entity_type == "Wall" && n.z > 0. {
            area += (b - a).cross(&(c - a)).z / 2.;
        }
    });
    assert_eq!(area, 6000. * 4000. - 5600. * 3600.);
    assert_eq!(m.meta.columns, 1);
    assert!(parts(&m, "Column").next().unwrap().triangles > 12);
}

#[test]
fn original_straight_junctions_only() {
    let d = drawing(vec![(
        "PART",
        Kind::polyline(
            [
                (P::ZERO, 0.),
                (P::new(1000., 0.), 0.),
                (P::new(1000., 1000.), 0.5),
                (P::new(3000., 1000.), 0.),
            ],
            false,
        ),
    )]);
    let m = extrude(&d, &Options::default()).unwrap();
    assert_eq!(parts(&m, "Wall").filter(|p| p.triangles == 28).count(), 1);
    bounds(&m, "Wall", [900., -100., 0.], [1100., 100., 2800.]);
    verify(&m, |_, _, _| {});
}

#[test]
fn diagonal_gap_projects_onto_wall_tangent() {
    let d = drawing(vec![
        ("A-WALL", line(0., 0., 1000., 1000.)),
        ("A-WALL", line(3000., 3000., 1600., 1600.)),
        ("A-DOOR", line(1000., 1000., 1600., 1600.)),
    ]);
    let m = extrude(&d, &Options::default()).unwrap();
    assert_eq!(m.meta.doors, 1);
    verify(&m, |p, _, tri| {
        if p.entity_type == "Door" {
            for v in tri {
                assert!(((v.y - v.x).abs() - 17.5 * 2f64.sqrt()).abs() < 0.001);
                assert!(((v.x + v.y) - 2000.).abs() < 0.001 || ((v.x + v.y) - 3200.).abs() < 0.001);
            }
        }
    });
}

#[test]
fn repeated_column_vertices_do_not_create_zero_area_solids() {
    let d = drawing(vec![
        ("Column", rect(5., 5., 5., 5.)),
        (
            "Column",
            Kind::polyline(
                [
                    P::ZERO,
                    P::ZERO,
                    P::new(400., 0.),
                    P::new(400., 400.),
                    P::new(0., 400.),
                    P::ZERO,
                ]
                .map(|p| (p, 0.)),
                true,
            ),
        ),
    ]);
    let m = extrude(&d, &Options::default()).unwrap();
    assert_eq!(m.meta.columns, 1);
    verify(&m, |_, _, _| {});
}

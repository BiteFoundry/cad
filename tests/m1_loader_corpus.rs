//! M1 loader regressions: open-licensed corpus, DWG/DXF parity, encodings, and OCS projection.

use std::collections::BTreeMap;
use std::f64::consts::{FRAC_PI_2, PI, TAU};
use std::path::{Path, PathBuf};
use std::process::Command;

use cad::load::load_raw;
use cad::model::{
    CadEntity, ColorSpec, Drawing, EntityKind, HatchEdge, HatchStyle, LineTypeSpec, LineWeightSpec,
    ResolvedLineType, Rgba, Unit,
};
use cad::spatial::{Affine2d, Point};

/// `(fixture, model-space entities loaded, block definitions)`.
const CORPUS: [(&str, usize, usize); 19] = [
    ("local/sample-bridge-pier.dxf", 135, 0),
    ("open/acadsharp-mit/sample_AC1015.dwg", 108, 23),
    ("open/acadsharp-mit/sample_AC1015_ascii.dxf", 108, 23),
    ("open/acadsharp-mit/sample_AC1018.dwg", 108, 23),
    ("open/acadsharp-mit/sample_AC1021.dwg", 108, 23),
    ("open/acadsharp-mit/sample_AC1024.dwg", 108, 23),
    ("open/acadsharp-mit/sample_AC1027.dwg", 108, 23),
    ("open/acadsharp-mit/sample_AC1032.dwg", 108, 23),
    ("open/acadsharp-mit/sample_AC1032_ascii.dxf", 108, 23),
    ("open/acadsharp-mit/sample_AC1032_binary.dxf", 108, 23),
    ("open/contoso-cc0/Ground.dwg", 25_569, 74),
    ("open/contoso-cc0/Level_2.dwg", 17_090, 30),
    ("open/ezdxf-mit/3_us_main.dxf", 10_053, 0),
    ("open/ezdxf-mit/6_closed_loop_with_arcs.dxf", 11, 0),
    ("open/ezdxf-mit/clockwise_arcs_hatch.dxf", 1, 0),
    ("open/ezdxf-mit/dimension_in_nested_blocks.dxf", 4, 6),
    ("open/ezdxf-mit/dxf_unicode.dxf", 0, 0),
    ("open/ezdxf-mit/hatch_issues.dxf", 12, 0),
    ("open/ezdxf-mit/hatches_1.dxf", 32, 0),
];

fn fixture(rel: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("fixtures")
        .join(rel)
}

fn load(rel: &str) -> Drawing {
    load_raw(&fixture(rel), None).unwrap()
}

/// Build a DXF from `code value` lines and load it.
fn load_dxf(name: &str, body: &str) -> Drawing {
    let text: String = body
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .map(|l| l.split_once(' ').unwrap())
        .map(|(code, value)| format!("{code}\r\n{value}\r\n"))
        .collect();
    load_bytes(name, text.as_bytes())
}

fn load_bytes(name: &str, bytes: &[u8]) -> Drawing {
    let path = std::env::temp_dir().join(format!("cad-m1-{}-{name}.dxf", std::process::id()));
    std::fs::write(&path, bytes).unwrap();
    let drawing = load_raw(&path, None).unwrap();
    std::fs::remove_file(&path).unwrap();
    drawing
}

fn load_entities(name: &str, entities: &str) -> Drawing {
    let body = format!("0 SECTION\n2 ENTITIES\n{entities}\n0 ENDSEC\n0 EOF");
    load_dxf(name, &body)
}

fn kind_counts(d: &Drawing) -> BTreeMap<&'static str, usize> {
    let mut counts = BTreeMap::new();
    for e in &d.entities {
        *counts.entry(e.kind.type_name()).or_insert(0) += 1;
    }
    counts
}

fn by_handle(d: &Drawing, handle: u64) -> &CadEntity {
    d.entities.iter().find(|e| e.handle == handle).unwrap()
}

/// Every coordinate that positions an entity.
fn numbers(kind: &EntityKind) -> Vec<f64> {
    let flat = |pts: &[Point]| pts.iter().flat_map(|p| [p.x, p.y]).collect::<Vec<_>>();
    match kind {
        EntityKind::Line { a, b } => vec![a.x, a.y, b.x, b.y],
        EntityKind::Polyline { verts, .. } => {
            verts.iter().flat_map(|(p, b)| [p.x, p.y, *b]).collect()
        }
        EntityKind::Circle { center, radius } => vec![center.x, center.y, *radius],
        EntityKind::Arc {
            center,
            radius,
            start_rad,
            end_rad,
        } => vec![center.x, center.y, *radius, *start_rad, *end_rad],
        EntityKind::Ellipse {
            center: c,
            major_axis: m,
            ratio,
            start_param,
            end_param,
        } => vec![c.x, c.y, m.x, m.y, *ratio, *start_param, *end_param],
        EntityKind::Spline { sampled, .. } => flat(sampled),
        EntityKind::Hatch {
            loops,
            acadrust_area,
            ..
        } => loops
            .iter()
            .flat_map(|l| l.polyline.iter().flatten())
            .flat_map(|(p, b)| [p.x, p.y, *b])
            .chain(*acadrust_area)
            .collect(),
        EntityKind::Text {
            pos,
            height,
            rotation,
            ..
        } => vec![pos.x, pos.y, *height, *rotation],
        EntityKind::Insert {
            origin,
            sx,
            sy,
            rotation,
            ..
        } => vec![origin.x, origin.y, *sx, *sy, *rotation],
    }
}

#[track_caller]
fn assert_close(actual: &[f64], expected: &[f64], tol: f64) {
    let close = actual.len() == expected.len()
        && actual
            .iter()
            .zip(expected)
            .all(|(a, b)| (a - b).abs() <= tol);
    assert!(close, "{actual:?} != {expected:?}");
}

#[test]
fn corpus_loads_with_exact_counts_and_finite_geometry() {
    for (rel, entities, blocks) in CORPUS {
        let d = load(rel);
        assert_eq!(
            (d.entities.len(), d.blocks.len()),
            (entities, blocks),
            "{rel}"
        );
        assert_eq!(d.block_index.len(), blocks, "{rel}");
        assert!(!d.layers.is_empty(), "{rel}");
        let all = d
            .entities
            .iter()
            .chain(d.blocks.iter().flat_map(|b| &b.entities));
        for e in all {
            let n = numbers(&e.kind);
            assert!(!n.is_empty(), "{rel} {e:?}");
            assert!(n.iter().all(|v| v.is_finite()), "{rel} {e:?}");
            if let EntityKind::Insert { block_idx, .. } = e.kind {
                assert!((block_idx as usize) < blocks, "{rel} {e:?}");
            }
        }
    }
}

#[test]
fn contoso_ground_units_blocks_and_count() {
    let d = load("open/contoso-cc0/Ground.dwg");
    assert_eq!((d.unit, d.unit_assumed), (Unit::Millimeters, true));
    assert_eq!(d.version, "AC1032");
    assert!(d.blocks.len() >= 70);
    assert_eq!(d.entities.len(), 25_569);
    // The only unsupported entity sits inside a block definition.
    assert_eq!(d.skipped_types, BTreeMap::from([("ATTDEF".into(), 1)]));

    let d = load_raw(&fixture("open/contoso-cc0/Ground.dwg"), Some(Unit::Meters)).unwrap();
    assert_eq!((d.unit, d.unit_assumed), (Unit::Meters, false));
}

#[test]
fn dwg_and_dxf_exports_load_identically() {
    for (dwg, dxf) in [
        ("sample_AC1032.dwg", "sample_AC1032_ascii.dxf"),
        ("sample_AC1032.dwg", "sample_AC1032_binary.dxf"),
        ("sample_AC1015.dwg", "sample_AC1015_ascii.dxf"),
    ] {
        let a = load(&format!("open/acadsharp-mit/{dwg}"));
        let b = load(&format!("open/acadsharp-mit/{dxf}"));
        assert_eq!(kind_counts(&a), kind_counts(&b), "{dxf}");
        assert_eq!(a.skipped_types, b.skipped_types, "{dxf}");
        assert_eq!(a.skipped_types["ATTRIB"], 4, "{dxf}");
        assert_eq!(a.layers, b.layers, "{dxf}");
        assert_eq!(a.blocks.len(), b.blocks.len(), "{dxf}");
        // Includes spline 0x434, stored as fit points in the DWG and as poles in the DXF.
        for e in &a.entities {
            let other = by_handle(&b, e.handle);
            assert_eq!(e.style, other.style, "{dxf} {:x}", e.handle);
            assert_close(&numbers(&e.kind), &numbers(&other.kind), 1e-6);
        }
    }
}

#[test]
fn bridge_pier_ground_truth() {
    let d = load("local/sample-bridge-pier.dxf");
    assert_eq!((d.unit, d.unit_assumed), (Unit::Meters, false));
    let expected = BTreeMap::from([("LINE", 106), ("POLYLINE", 19), ("TEXT", 10)]);
    assert_eq!(kind_counts(&d), expected);
    assert_eq!(d.entities.len(), 135);
    assert!(d.skipped_types.is_empty());
}

#[test]
fn hatch_styles_and_loops_are_preserved() {
    let d = load("open/ezdxf-mit/hatches_1.dxf");
    assert_eq!(kind_counts(&d)["HATCH"], 10);
    let EntityKind::Hatch {
        style,
        loops,
        solid,
        pattern,
        acadrust_area,
    } = &by_handle(&d, 0x277).kind
    else {
        panic!("0x277 is not a hatch");
    };
    assert_eq!(*style, HatchStyle::Outer);
    assert_eq!((*solid, pattern.as_str()), (true, "SOLID"));
    let flags: Vec<_> = loops
        .iter()
        .map(|l| (l.is_external, l.is_outermost, l.closed))
        .collect();
    assert_eq!(
        flags,
        [
            (true, false, true),
            (false, true, true),
            (false, false, true)
        ]
    );
    assert!(
        loops
            .iter()
            .all(|l| l.polyline.as_ref().unwrap().len() == 4)
    );
    assert_close(&[acadrust_area.unwrap()], &[69.099274], 1e-6);
}

/// Clockwise edges are stored with negated angles; decoded correctly, every edge starts where the
/// previous one ends.
#[test]
fn clockwise_hatch_edges_form_continuous_loops() {
    let d = load("open/ezdxf-mit/clockwise_arcs_hatch.dxf");
    let EntityKind::Hatch { loops, .. } = &d.entities[0].kind else {
        panic!("not a hatch");
    };
    let mut clockwise = 0;
    for l in loops {
        let ends: Vec<_> = l
            .edges
            .iter()
            .map(|e| match e {
                HatchEdge::Line { a, b } => (*a, *b),
                HatchEdge::Arc {
                    center,
                    radius,
                    start_rad,
                    end_rad,
                    ccw,
                } => {
                    clockwise += usize::from(!ccw);
                    assert_eq!(*ccw, end_rad > start_rad);
                    let at = |t: f64| {
                        Point::new(center.x + radius * t.cos(), center.y + radius * t.sin())
                    };
                    (at(*start_rad), at(*end_rad))
                }
                other => panic!("unexpected {other:?}"),
            })
            .collect();
        for (i, (_, end)) in ends.iter().enumerate() {
            let next = ends[(i + 1) % ends.len()].0;
            assert!(end.dist(next) < 1e-3, "gap after edge {i}");
        }
    }
    assert_eq!(clockwise, 4);
}

#[test]
fn korean_cp949_and_utf8_text() {
    // CP949: 교각 = B1B3 B0A2, 균열 = B1D5 BFAD, 철근노출 = C3B6 B1D9 B3EB C3E2.
    let mut cp949 =
        b"0\nSECTION\n2\nHEADER\n9\n$ACADVER\n1\nAC1015\n9\n$DWGCODEPAGE\n3\nANSI_949\n\
        0\nENDSEC\n0\nSECTION\n2\nENTITIES\n0\nTEXT\n8\n"
            .to_vec();
    cp949.extend(b"\xB1\xB3\xB0\xA2\n10\n0.0\n20\n0.0\n40\n2.5\n1\n\xB1\xD5\xBF\xAD 0.3mm\n");
    cp949.extend(b"0\nTEXT\n8\n0\n10\n9.0\n20\n0.0\n40\n2.5\n1\n\\M+3B1B3\\M+3B0A2 \\U+AC00\n");
    cp949.extend(b"0\nMTEXT\n8\n0\n10\n0.0\n20\n9.0\n40\n2.5\n1\n");
    cp949.extend(b"\xC3\xB6\xB1\xD9\xB3\xEB\xC3\xE2\n0\nENDSEC\n0\nEOF\n");
    let d = load_bytes("cp949", &cp949);
    assert_eq!(d.code_page, "ANSI_949");
    assert_eq!(d.entities[0].style.layer, "교각");
    assert_eq!(texts(&d), ["균열 0.3mm", "교각 가", "철근노출"]);

    let d = load_dxf(
        "utf8",
        r"0 SECTION
        2 HEADER
        9 $ACADVER
        1 AC1032
        0 ENDSEC
        0 SECTION
        2 ENTITIES
        0 MTEXT
        8 결함
        10 1.0
        20 2.0
        40 2.5
        71 5
        1 {\fMalgun Gothic|b1;균열폭} \C1;0.3mm\P보수 필요
        0 ENDSEC
        0 EOF",
    );
    assert_eq!(d.entities[0].style.layer, "결함");
    assert_eq!(texts(&d), ["균열폭 0.3mm\n보수 필요"]);
    let EntityKind::Text {
        align, is_mtext, ..
    } = d.entities[0].kind
    else {
        unreachable!()
    };
    assert_eq!((align.h_align, align.v_align, is_mtext), (1, 2, true));
}

fn texts(d: &Drawing) -> Vec<&str> {
    d.entities
        .iter()
        .map(|e| match &e.kind {
            EntityKind::Text { content, .. } => content.as_str(),
            other => panic!("not text: {other:?}"),
        })
        .collect()
}

#[test]
fn paper_space_is_excluded() {
    let d = load_entities(
        "paper",
        "0 LINE\n8 MODEL\n10 0\n20 0\n11 1\n21 1
        0 LINE\n67 1\n8 PAPER\n10 0\n20 0\n11 999\n21 999",
    );
    assert_eq!(d.entities.len(), 1);
    assert_eq!(d.entities[0].style.layer, "MODEL");
}

#[test]
fn rational_and_fit_point_splines_are_sampled_on_the_curve() {
    // Quadratic rational quarter circle of radius 10, then a fit-point-only curve.
    let d = load_entities(
        "splines",
        "0 SPLINE\n8 0\n70 4\n71 2\n72 6\n73 3\n74 0
        40 0\n40 0\n40 0\n40 1\n40 1\n40 1
        41 1\n41 0.7071067811865476\n41 1
        10 10\n20 0\n10 10\n20 10\n10 0\n20 10
        0 SPLINE\n8 0\n70 0\n71 3\n72 0\n73 0\n74 4
        11 0\n21 0\n11 10\n21 5\n11 20\n21 0\n11 30\n21 5",
    );
    let EntityKind::Spline {
        weights, sampled, ..
    } = &d.entities[0].kind
    else {
        panic!("not a spline");
    };
    assert_eq!(weights.as_ref().unwrap().len(), 3);
    assert!(sampled.len() >= 32);
    for p in sampled {
        assert!((p.dist(Point::ZERO) - 10.0).abs() < 1e-9, "{p:?}");
    }

    let EntityKind::Spline {
        fit_points,
        sampled,
        ..
    } = &d.entities[1].kind
    else {
        panic!("not a spline");
    };
    assert_eq!(fit_points.len(), 4);
    assert!(sampled.len() > 32);
    assert!(sampled.iter().all(|p| p.x.is_finite() && p.y.is_finite()));
    for f in fit_points {
        assert!(sampled.iter().any(|p| p.dist(*f) < 1e-9), "{f:?}");
    }
}

#[test]
fn inverted_normal_mirrors_arc_polyline_and_text() {
    // Under normal (0, 0, -1) the OCS x axis is WCS -x.
    let d = load_entities(
        "mirror",
        "0 ARC\n8 0\n10 5\n20 2\n40 3\n50 0\n51 90\n210 0\n220 0\n230 -1
        0 LWPOLYLINE\n8 0\n90 2\n70 0\n10 1\n20 0\n42 1\n10 3\n20 0\n210 0\n220 0\n230 -1
        0 TEXT\n8 0\n10 4\n20 1\n40 2\n1 A\n210 0\n220 0\n230 -1",
    );
    let arc = numbers(&d.entities[0].kind);
    assert_close(&arc, &[-5.0, 2.0, 3.0, FRAC_PI_2, PI], 1e-12);
    let polyline = numbers(&d.entities[1].kind);
    assert_close(&polyline, &[-1.0, 0.0, -1.0, -3.0, 0.0, 0.0], 1e-12);
    // Text spans x in [-4 - width, -4]: right-aligned at the anchor and readable.
    let text = numbers(&d.entities[2].kind);
    assert_close(&text, &[-4.0, 1.0, 2.0, 0.0], 1e-12);
    let EntityKind::Text { align, .. } = d.entities[2].kind else {
        unreachable!()
    };
    assert_eq!((align.h_align, align.v_align), (2, 0));
}

#[test]
fn tilted_normal_projects_circle_to_ellipse_and_flattens_bulge() {
    // Normal (0, -sin 60°, cos 60°): OCS x stays WCS x, OCS y is foreshortened by cos 60° = 0.5.
    let d = load_entities(
        "tilted",
        "0 CIRCLE\n8 0\n10 0\n20 0\n40 4\n210 0\n220 -0.8660254037844386\n230 0.5
        0 LWPOLYLINE\n8 0\n90 2\n70 1\n10 -4\n20 0\n42 1\n10 4\n20 0\n42 1
        210 0\n220 -0.8660254037844386\n230 0.5",
    );
    let circle = numbers(&d.entities[0].kind);
    assert_close(&circle, &[0.0, 0.0, 4.0, 0.0, 0.5, 0.0, TAU], 1e-9);
    let EntityKind::Polyline { verts, closed } = &d.entities[1].kind else {
        panic!("not a polyline");
    };
    assert!(*closed && verts.len() == 128);
    for (p, bulge) in verts {
        assert_eq!(*bulge, 0.0);
        assert!((p.x.hypot(p.y * 2.0) - 4.0).abs() < 1e-9, "{p:?}");
    }
}

#[test]
fn blocks_inserts_and_symbolic_styles() {
    let d = load_dxf(
        "blocks",
        "0 SECTION\n2 TABLES\n0 TABLE\n2 LAYER\n70 1
        0 LAYER\n2 WALL\n70 1\n62 -1\n6 CENTER2\n370 50
        0 ENDTAB\n0 ENDSEC
        0 SECTION\n2 BLOCKS
        0 BLOCK\n8 0\n2 OUTER\n70 0\n10 0\n20 0
        0 INSERT\n8 0\n2 INNER\n10 1\n20 2
        0 ENDBLK\n8 0
        0 BLOCK\n8 0\n2 INNER\n70 0\n10 7\n20 8
        0 LINE\n8 0\n6 BYBLOCK\n62 0\n370 -2\n10 0\n20 0\n11 1\n21 1
        0 ENDBLK\n8 0
        0 ENDSEC
        0 SECTION\n2 ENTITIES
        0 INSERT\n8 wall\n2 outer\n6 DASHDOT\n62 1\n370 25\n10 5\n20 6\n41 2\n42 -3\n50 90
        70 3\n71 2\n44 10\n45 20\n210 0\n220 0\n230 -1
        0 INSERT\n8 0\n2 MISSING\n10 0\n20 0
        0 POINT\n8 0\n10 0\n20 0
        0 ENDSEC\n0 EOF",
    );
    let wall = &d.layers["WALL"];
    assert_eq!(wall.color, Rgba::rgb(255, 0, 0));
    assert_eq!((wall.on, wall.frozen), (false, true));
    assert_eq!(wall.lineweight_mm, 0.5);
    assert_eq!(wall.linetype, ResolvedLineType::Center);

    // OUTER references INNER before INNER is defined.
    let (outer, inner) = (d.block_index["OUTER"], d.block_index["INNER"]);
    assert_eq!(d.blocks[inner as usize].base_point, Point::new(7.0, 8.0));
    let nested = &d.blocks[outer as usize].entities[0].kind;
    assert!(matches!(nested, EntityKind::Insert { block_idx, .. } if *block_idx == inner));
    let line = &d.blocks[inner as usize].entities[0].style;
    assert_eq!(line.layer, "0");
    assert_eq!(line.color, ColorSpec::ByBlock);
    assert_eq!(line.lineweight, LineWeightSpec::ByBlock);
    assert_eq!(line.linetype, LineTypeSpec::ByBlock);

    assert_eq!(d.entities.len(), 1);
    let style = &d.entities[0].style;
    assert_eq!(style.layer, "WALL");
    assert_eq!(style.color, ColorSpec::Fixed(Rgba::rgb(255, 0, 0)));
    assert_eq!(style.lineweight, LineWeightSpec::Mm(0.25));
    let dash_dot = LineTypeSpec::Resolved(ResolvedLineType::DashDot);
    assert_eq!(style.linetype, dash_dot);
    let mirror = Affine2d {
        a: -1.0,
        ..Affine2d::IDENTITY
    };
    let expected = EntityKind::Insert {
        block_idx: outer,
        origin: Point::new(5.0, 6.0),
        sx: 2.0,
        sy: -3.0,
        rotation: 90f64.to_radians(),
        ocs: mirror,
        cols: 3,
        rows: 2,
        col_spacing: 10.0,
        row_spacing: 20.0,
    };
    assert_eq!(d.entities[0].kind, expected);
    let skipped = BTreeMap::from([("INSERT".into(), 1), ("POINT".into(), 1)]);
    assert_eq!(d.skipped_types, skipped);
}

#[test]
fn unreadable_files_report_path_and_cause() {
    let err = load_raw(Path::new("no-such.dwg"), None).unwrap_err();
    assert!(err.to_string().starts_with("cannot read no-such.dwg: "));
}

fn cad_info(args: &[&str]) -> (String, String) {
    let out = Command::new(env!("CARGO_BIN_EXE_cad"))
        .arg("info")
        .args(args)
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    (
        String::from_utf8(out.stdout).unwrap(),
        String::from_utf8(out.stderr).unwrap(),
    )
}

#[test]
fn cad_info_cli() {
    let bridge = fixture("local/sample-bridge-pier.dxf");
    let (stdout, _) = cad_info(&["--json", bridge.to_str().unwrap()]);
    let info: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(info["file"], bridge.to_str().unwrap());
    assert_eq!(info["version"], "AC1021");
    assert_eq!(info["unit"], "m");
    assert_eq!(info["unit_assumed"], false);
    assert_eq!(info["entity_count"], 135);
    let counts = serde_json::json!({"LINE": 106, "POLYLINE": 19, "TEXT": 10});
    assert_eq!(info["entity_counts"], counts);
    assert_eq!(info["block_count"], 0);
    assert_eq!(info["layer_count"], 7);
    for key in ["code_page", "world_bbox", "skipped_types", "skipped_cycles"] {
        assert!(info.get(key).is_some(), "{key}");
    }

    let ground = fixture("open/contoso-cc0/Ground.dwg");
    let ground = ground.to_str().unwrap();
    let (stdout, stderr) = cad_info(&[ground]);
    assert!(stdout.contains("Entities:   25569"), "{stdout}");
    assert!(stderr.contains("assumed: true"), "{stderr}");
    let (stdout, stderr) = cad_info(&[ground, "--input-unit", "m"]);
    assert!(stdout.contains("Unit:       m\n"), "{stdout}");
    assert_eq!(stderr, "");
}

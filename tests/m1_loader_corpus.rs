//! M1 loader regressions: open-licensed corpus, DWG/DXF parity, encodings, and OCS projection.

use std::collections::BTreeMap;
use std::f64::consts::{FRAC_PI_2, PI, TAU};
use std::path::{Path, PathBuf};
use std::process::Command;

use cad::load::{decode_cad_text, load_raw};
use cad::model::{
    CadEntity, ColorSpec, Drawing, EntityKind, HatchEdge, HatchStyle, LineTypeSpec, LineWeightSpec,
    ResolvedLineType, Rgba, Unit,
};
use cad::spatial::{Aabb, Affine2d, Point, index_drawing, walk_layout_leaves};
use serde_json::json;

/// `(fixture, model-space entities loaded, block definitions)`.
const CORPUS: [(&str, usize, usize); 19] = [
    ("local/sample-bridge-pier.dxf", 135, 0),
    ("open/acadsharp-mit/sample_AC1015.dwg", 162, 23),
    ("open/acadsharp-mit/sample_AC1015_ascii.dxf", 162, 23),
    ("open/acadsharp-mit/sample_AC1018.dwg", 162, 23),
    ("open/acadsharp-mit/sample_AC1021.dwg", 162, 23),
    ("open/acadsharp-mit/sample_AC1024.dwg", 162, 23),
    ("open/acadsharp-mit/sample_AC1027.dwg", 162, 23),
    ("open/acadsharp-mit/sample_AC1032.dwg", 162, 23),
    ("open/acadsharp-mit/sample_AC1032_ascii.dxf", 162, 23),
    ("open/acadsharp-mit/sample_AC1032_binary.dxf", 162, 23),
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
        EntityKind::Wipeout { boundary } => flat(boundary),
        EntityKind::RasterImage {
            origin,
            u_vec,
            v_vec,
            ..
        } => flat(&[*origin, *u_vec, *v_vec]),
        EntityKind::Insert {
            origin,
            sx,
            sy,
            rotation,
            ..
        } => vec![origin.x, origin.y, *sx, *sy, *rotation],
        EntityKind::Point { pos, rotation } => vec![pos.x, pos.y, *rotation],
        EntityKind::MultiLeader { parts, .. }
        | EntityKind::MLine { parts, .. }
        | EntityKind::SolidWire { parts, .. }
        | EntityKind::Tolerance { parts, .. } => parts.iter().flat_map(numbers).collect(),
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
        let attrs = |d: &Drawing| -> Vec<_> {
            let records = d.attrs.iter();
            records
                .map(|r| (r.block_name.clone(), r.handle, r.values.clone()))
                .collect()
        };
        assert_eq!(attrs(&a), attrs(&b), "{dxf}");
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
fn annotations_tables_and_attributes_are_loaded() {
    let d = load("open/acadsharp-mit/sample_AC1032.dwg");
    for kind in d.skipped_types.keys() {
        let loaded = [
            "LEADER",
            "MULTILEADER",
            "ATTRIB",
            "SOLID",
            "ACAD_TABLE",
            "VIEWPORT",
        ];
        assert!(
            !kind.starts_with("DIMENSION") && !loaded.contains(&kind.as_str()),
            "{kind}"
        );
    }
    let placed = |prefix: &str| {
        let is_placed = |e: &&CadEntity| {
            matches!(e.kind, EntityKind::Insert { block_idx, .. }
            if d.blocks[block_idx as usize].name.starts_with(prefix))
        };
        d.entities.iter().filter(is_placed).count()
    };
    assert_eq!((placed("*D"), placed("*T")), (11, 2));

    let attrs: Vec<_> = d
        .attrs
        .iter()
        .map(|a| (a.layout.as_str(), a.block_name.as_str(), a.values.len()))
        .collect();
    assert_eq!(
        attrs,
        [("Model", "MyBlock", 1), ("Model", "my_block_v2", 3)]
    );
    assert_eq!(d.attrs[0].values, [("ATTINFO".into(), "17".into())]);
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
        ..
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
fn paper_space_layouts_keep_their_texts_and_attributes() {
    let mut d = load_dxf(
        "layout",
        "0 SECTION\n2 TABLES\n0 TABLE\n2 BLOCK_RECORD\n5 1\n70 3
        0 BLOCK_RECORD\n5 1F\n2 *Model_Space\n340 22
        0 BLOCK_RECORD\n5 1B\n2 *Paper_Space\n340 1E
        0 BLOCK_RECORD\n5 30\n2 TITLE\n340 0
        0 ENDTAB\n0 ENDSEC
        0 SECTION\n2 BLOCKS
        0 BLOCK\n8 0\n2 *Model_Space\n70 0\n10 0\n20 0\n0 ENDBLK\n8 0
        0 BLOCK\n8 0\n2 *Paper_Space\n70 0\n10 0\n20 0\n0 ENDBLK\n8 0
        0 BLOCK\n8 0\n2 TITLE\n70 2\n10 0\n20 0
        0 TEXT\n5 31\n8 0\n10 1\n20 2\n40 3\n1 DRAWN BY
        0 ENDBLK\n8 0
        0 ENDSEC
        0 SECTION\n2 ENTITIES
        0 LINE\n5 40\n8 MODEL\n10 0\n20 0\n11 1\n21 1
        0 TEXT\n5 41\n67 1\n8 NOTES\n10 5\n20 6\n40 3\n1 SCALE 1:100
        0 INSERT\n5 42\n67 1\n8 FRAME\n66 1\n2 TITLE\n10 100\n20 200
        0 ATTRIB\n5 43\n67 1\n8 FRAME\n10 110\n20 210\n40 3\n1 A-101\n2 SHEET_NO\n70 0
        0 SEQEND\n5 44\n67 1\n8 FRAME
        0 ENDSEC
        0 SECTION\n2 OBJECTS
        0 LAYOUT\n5 1E\n330 0\n100 AcDbPlotSettings\n1 page\n100 AcDbLayout\n1 A1 Sheet\n330 1B
        0 LAYOUT\n5 22\n330 0\n100 AcDbPlotSettings\n1 page\n100 AcDbLayout\n1 Model\n330 1F
        0 ENDSEC\n0 EOF",
    );
    index_drawing(&mut d);
    assert_eq!(d.entities.len(), 1);
    assert_eq!(d.world_bbox.unwrap().max_side(), 1.0);
    // `/api/info` tells the page of attributes, and of a drawing that is all in its layouts.
    let info = |d: &Drawing| {
        let info = cad::workspace::build_tab_core(d.clone(), None, true).info;
        (info["has_attrs"].clone(), info["paper_space_only"].clone())
    };
    assert_eq!(info(&d), (true.into(), false.into()));
    let mut sheets_only = d.clone();
    sheets_only.entities.clear();
    index_drawing(&mut sheets_only);
    assert_eq!(info(&sheets_only), (true.into(), true.into()));
    let empty = Drawing::empty(PathBuf::from("empty.dxf"), Unit::Millimeters, true);
    assert_eq!(info(&empty), (false.into(), false.into()));

    let attr = &d.attrs[..];
    assert_eq!(attr.len(), 1);
    assert_eq!(attr[0].layout, "A1 Sheet");
    assert_eq!((&*attr[0].block_name, &*attr[0].layer), ("TITLE", "FRAME"));
    assert_eq!(
        (attr[0].handle, attr[0].pos),
        (0x42, Point::new(100.0, 200.0))
    );
    assert_eq!(attr[0].values, [("SHEET_NO".into(), "A-101".into())]);

    let sheet = d.layouts.iter().find(|l| l.name == "A1 Sheet").unwrap();
    let mut seen = Vec::new();
    walk_layout_leaves(&d, sheet, &mut |leaf| {
        let EntityKind::Text { pos, content, .. } = &leaf.entity.kind else {
            panic!("not text: {leaf:?}");
        };
        let at = leaf.xform.apply(*pos);
        seen.push((
            content.to_string(),
            at.x,
            at.y,
            leaf.style.layer.to_string(),
        ));
    });
    let row = |text: &str, x, y, layer: &str| (text.to_string(), x, y, layer.to_string());
    assert_eq!(
        seen,
        [
            row("SCALE 1:100", 5.0, 6.0, "NOTES"),
            row("DRAWN BY", 101.0, 202.0, "FRAME"),
            row("A-101", 110.0, 210.0, "FRAME"),
        ]
    );
}

/// A DXF with the `LAYER` table rows `layers` and one Paper Space layout, `Sheet`, holding `paper`.
fn load_sheet(name: &str, layers: &str, paper: &str) -> Drawing {
    let body = format!(
        "0 SECTION\n2 TABLES
        0 TABLE\n2 LAYER\n5 2\n70 2\n{layers}\n0 ENDTAB
        0 TABLE\n2 BLOCK_RECORD\n5 1\n70 2
        0 BLOCK_RECORD\n5 1F\n2 *Model_Space\n340 22
        0 BLOCK_RECORD\n5 1B\n2 *Paper_Space\n340 1E
        0 ENDTAB\n0 ENDSEC
        0 SECTION\n2 BLOCKS
        0 BLOCK\n8 0\n2 *Model_Space\n70 0\n10 0\n20 0\n0 ENDBLK\n8 0
        0 BLOCK\n8 0\n2 *Paper_Space\n70 0\n10 0\n20 0\n0 ENDBLK\n8 0
        0 ENDSEC
        0 SECTION\n2 ENTITIES\n{paper}\n0 ENDSEC
        0 SECTION\n2 OBJECTS
        0 LAYOUT\n5 1E\n330 0\n100 AcDbPlotSettings\n1 page\n100 AcDbLayout\n1 Sheet\n71 1\n330 1B
        0 LAYOUT\n5 22\n330 0\n100 AcDbPlotSettings\n1 page\n100 AcDbLayout\n1 Model\n330 1F
        0 ENDSEC\n0 EOF"
    );
    load_dxf(name, &body)
}

/// A 40 x 20 viewport at the paper point `(50, 40)` that shows Model Space around `(5, 6)` at 2:1.
fn viewport_dxf(handle: u32, id: i16, more: &str) -> String {
    format!(
        "0 VIEWPORT\n5 {handle:X}\n67 1\n8 VP\n10 50\n20 40\n40 40\n41 20\n69 {id}
        12 5\n22 6\n45 10\n{more}\n"
    )
}

#[test]
fn layout_viewports_are_the_windows_that_show_model_space() {
    let layers = "0 LAYER\n5 50\n2 WALL\n70 0\n62 7\n6 CONTINUOUS
        0 LAYER\n5 51\n2 HIDDEN\n70 0\n62 7\n6 CONTINUOUS";
    let paper = [
        // The layout's own camera is no window.
        viewport_dxf(0x60, 1, "68 1"),
        viewport_dxf(0x61, 2, "68 2"),
        // Group 68 is -1 for a viewport that is on and off screen, and 0 for one that is off.
        viewport_dxf(0x62, 3, "68 -1"),
        viewport_dxf(0x63, 4, "68 0"),
        viewport_dxf(0x64, 5, "68 5\n90 131072"),
        // An isometric view keeps its frame and shows nothing.
        viewport_dxf(0x65, 6, "68 6\n16 1\n26 1\n36 1"),
        viewport_dxf(0x66, 7, "68 7\n17 10\n27 0\n37 0\n51 90\n331 51\n331 FFFF"),
        viewport_dxf(0x67, 8, "68 8\n41 0"),
    ];
    let mut d = load_sheet("viewports", layers, &paper.concat());
    index_drawing(&mut d);
    let [sheet] = &d.layouts[..] else {
        panic!("{} layouts", d.layouts.len());
    };
    assert_eq!((sheet.name.as_str(), sheet.tab_order), ("Sheet", 1));
    let seen: Vec<(u64, bool)> = sheet
        .viewports
        .iter()
        .map(|vp| (vp.handle, vp.active))
        .collect();
    let expected = [
        (0x61, true),
        (0x62, true),
        (0x63, false),
        (0x64, false),
        (0x65, false),
        (0x66, true),
    ];
    assert_eq!(seen, expected);
    let frame = Aabb::new(30.0, 30.0, 70.0, 50.0);
    assert!(sheet.viewports.iter().all(|vp| vp.clip_rect == frame));
    assert_eq!((sheet.bbox, sheet.has_content()), (Some(frame), true));

    let plain = &sheet.viewports[0];
    assert_eq!((plain.style.layer.as_str(), plain.visible), ("VP", true));
    assert!(plain.frozen_layers.is_empty());
    let on_paper = |x, y| plain.model_to_paper.apply(Point::new(x, y));
    assert_eq!(on_paper(5.0, 6.0), Point::new(50.0, 40.0));
    assert_eq!(on_paper(6.0, 8.0), Point::new(52.0, 44.0));

    // Twisted 90 degrees about the target (10, 0): (11, 0) is at (0, 1) on the display, which is
    // 5 left of and 5 below the view center, drawn at twice the size.
    let twisted = &sheet.viewports[5];
    let at = twisted.model_to_paper.apply(Point::new(11.0, 0.0));
    assert_close(&[at.x, at.y], &[40.0, 30.0], 1e-9);
    assert_eq!(twisted.frozen_layers, ["HIDDEN"]);
    assert!(twisted.is_layer_frozen("HIDDEN") && !twisted.is_layer_frozen("WALL"));

    // A layout with its camera alone holds nothing.
    let mut camera = load_sheet("camera", "", &viewport_dxf(0x60, 1, "68 1"));
    index_drawing(&mut camera);
    assert!(camera.layouts[0].viewports.is_empty() && !camera.layouts[0].has_content());
    let info = cad::workspace::build_tab_core(camera, None, true).info;
    assert_eq!(
        (&info["layouts"], &info["paper_space_only"]),
        (
            &json!([{"name":"Sheet","bbox":null,"layers":[],"has_content":false,"viewports":[]}]),
            &json!(false)
        )
    );
}

#[test]
fn layouts_follow_their_tab_order_with_their_own_attributes() {
    let title = |handle: u32, sheet_no: &str| {
        format!(
            "0 INSERT\n5 {handle:X}\n67 1\n8 FRAME\n66 1\n2 TITLE\n10 100\n20 200
            0 ATTRIB\n5 {:X}\n67 1\n8 FRAME\n10 110\n20 210\n40 3\n1 {sheet_no}\n2 SHEET_NO\n70 0
            0 SEQEND\n5 {:X}\n67 1\n8 FRAME",
            handle + 1,
            handle + 2
        )
    };
    // The block record of the second tab comes first, as in `sample_AC1032`.
    let body = format!(
        "0 SECTION\n2 TABLES\n0 TABLE\n2 BLOCK_RECORD\n5 1\n70 4
        0 BLOCK_RECORD\n5 1F\n2 *Model_Space\n340 22
        0 BLOCK_RECORD\n5 1B\n2 *Paper_Space\n340 1E
        0 BLOCK_RECORD\n5 1C\n2 *Paper_Space0\n340 1D
        0 BLOCK_RECORD\n5 30\n2 TITLE\n340 0
        0 ENDTAB\n0 ENDSEC
        0 SECTION\n2 BLOCKS
        0 BLOCK\n8 0\n2 *Model_Space\n70 0\n10 0\n20 0\n0 ENDBLK\n8 0
        0 BLOCK\n8 0\n2 *Paper_Space\n70 0\n10 0\n20 0\n0 ENDBLK\n8 0
        0 BLOCK\n8 0\n2 *Paper_Space0\n70 0\n10 0\n20 0\n{first}\n0 ENDBLK\n8 0
        0 BLOCK\n8 0\n2 TITLE\n70 2\n10 0\n20 0
        0 TEXT\n5 31\n8 0\n10 1\n20 2\n40 3\n1 DRAWN BY
        0 ENDBLK\n8 0
        0 ENDSEC
        0 SECTION\n2 ENTITIES\n{second}\n0 ENDSEC
        0 SECTION\n2 OBJECTS
        0 LAYOUT\n5 1E\n330 0\n100 AcDbPlotSettings\n1 page\n100 AcDbLayout\n1 Second\n71 2\n330 1B
        0 LAYOUT\n5 1D\n330 0\n100 AcDbPlotSettings\n1 page\n100 AcDbLayout\n1 First\n71 1\n330 1C
        0 LAYOUT\n5 22\n330 0\n100 AcDbPlotSettings\n1 page\n100 AcDbLayout\n1 Model\n330 1F
        0 ENDSEC\n0 EOF",
        first = title(0x50, "A-101"),
        second = title(0x40, "A-102"),
    );
    let d = load_dxf("tabs", &body);
    let tabs: Vec<_> = d
        .layouts
        .iter()
        .map(|l| (l.name.as_str(), l.tab_order, l.entities[0].handle))
        .collect();
    assert_eq!(tabs, [("First", 1, 0x50), ("Second", 2, 0x40)]);
    let attrs: Vec<_> = d
        .attrs
        .iter()
        .map(|a| (a.layout.as_str(), a.handle, a.values[0].1.as_str()))
        .collect();
    assert_eq!(attrs, [("First", 0x50, "A-101"), ("Second", 0x40, "A-102")]);

    for rel in ["sample_AC1032_ascii.dxf", "sample_AC1032.dwg"] {
        let d = load(&format!("open/acadsharp-mit/{rel}"));
        let tabs: Vec<_> = d
            .layouts
            .iter()
            .map(|l| (l.name.as_str(), l.tab_order))
            .collect();
        assert_eq!(
            tabs,
            [("Layout1", 1), ("Layout2", 2), ("MyLayout", 3)],
            "{rel}"
        );
        // Each has its camera, which is left out, and one window onto Model Space.
        let windows = d.layouts.iter().map(|l| &l.viewports[..]);
        assert!(
            windows.clone().all(|vps| vps.len() == 1 && vps[0].active),
            "{rel}"
        );
    }
}

#[test]
fn info_lists_layouts_and_distinguishes_empty_tabs() {
    let info = |rel: &str| {
        let mut d = load(rel);
        index_drawing(&mut d);
        cad::workspace::build_tab_core(d, None, false).info
    };
    // The title block is on a layer the drawing does not declare.
    let sheet = info("local/demo-sheets/A-101_1F.dxf");
    let bbox = json!({ "min_x": 710.0, "min_y": 18.25, "max_x": 810.0, "max_y": 45.0 });
    let layouts = json!([{ "name": "A1-101", "bbox": bbox, "layers": ["A-TITLE"],"has_content":true,"viewports":[] }]);
    assert_eq!(sheet["layouts"], layouts);
    assert_eq!(sheet["paper_space_only"], false);

    let windows = info("open/acadsharp-mit/sample_AC1032_ascii.dxf");
    let names: Vec<_> = windows["layouts"]
        .as_array()
        .unwrap()
        .iter()
        .map(|l| (l["name"].as_str().unwrap(), l["layers"].clone()))
        .collect();
    let none = json!([]);
    let expected = ["Layout1", "Layout2", "MyLayout"].map(|name| (name, none.clone()));
    assert_eq!(names, expected);

    // Empty layouts stay editable without counting as sheets.
    for rel in ["local/demo-office-rev2.dxf", "local/sample-bridge-pier.dxf"] {
        let tabs = info(rel);
        assert!(
            tabs["layouts"]
                .as_array()
                .unwrap()
                .iter()
                .all(|l| l["has_content"] == false),
            "{rel}"
        );
        assert_eq!(
            tabs["layouts"].as_array().unwrap().len(),
            load(rel).layouts.len()
        );
    }
}

#[test]
fn attributes_follow_their_own_justification_and_visibility() {
    let d = load_dxf(
        "attrib",
        "0 SECTION\n2 BLOCKS
        0 BLOCK\n8 0\n2 TAG\n70 2\n10 0\n20 0\n0 ENDBLK\n8 0
        0 ENDSEC
        0 SECTION\n2 ENTITIES
        0 INSERT\n8 0\n66 1\n2 TAG\n10 0\n20 0
        0 ATTRIB\n8 0\n10 1\n20 2\n40 3\n1 right\n2 A\n70 0\n72 2\n74 2\n11 50\n21 60
        0 ATTRIB\n8 0\n10 1\n20 2\n40 3\n1 left\n2 B\n70 1
        0 SEQEND\n8 0
        0 ENDSEC\n0 EOF",
    );
    let anchors: Vec<_> = d.entities[1..]
        .iter()
        .map(|e| match &e.kind {
            EntityKind::Text { pos, align, .. } => {
                (pos.x, pos.y, align.h_align, align.v_align, e.visible)
            }
            other => panic!("not text: {other:?}"),
        })
        .collect();
    assert_eq!(anchors, [(50.0, 60.0, 2, 2, true), (1.0, 2.0, 0, 0, false)]);
}

#[test]
fn control_codes_of_text_and_attributes_are_decoded_once() {
    for (raw, shown) in [
        ("%%c20 %%C20", "Ø20 Ø20"),
        ("45%%d %%p0.5 %%D%%P", "45° ±0.5 °±"),
        ("100%%% off", "100% off"),
        ("%%uTITLE%%U %%oA%%O", "TITLE A"),
        ("%%065%%126%%032.", "A~ ."),
        (r"m\U+00B2 \U+ac00\U+AC01", "m² 가각"),
        ("가%%c나", "가Ø나"),
        // Not a code: kept as it is.
        (
            "%%x %%031 %%127 %%12 %%1가2 5% %",
            "%%x %%031 %%127 %%12 %%1가2 5% %",
        ),
        (
            r"\U+D800 \U+12 \U+00G1 \u+0041 \U+",
            r"\U+D800 \U+12 \U+00G1 \u+0041 \U+",
        ),
        (r"D:\proj\Plan.dwg \P \Upper", r"D:\proj\Plan.dwg \P \Upper"),
        ("", ""),
    ] {
        assert_eq!(decode_cad_text(raw), shown, "{raw}");
    }

    let d = load_dxf(
        "codes",
        r"0 SECTION
        2 BLOCKS
        0 BLOCK
        8 0
        2 TAG
        70 2
        10 0
        20 0
        0 ENDBLK
        8 0
        0 ENDSEC
        0 SECTION
        2 ENTITIES
        0 TEXT
        8 0
        10 0
        20 0
        40 2
        1 %%c20 D:\proj\plan.dwg
        0 MTEXT
        8 0
        10 0
        20 9
        40 2
        1 %%c20 %%uA%%u \\P
        0 INSERT
        8 0
        66 1
        2 TAG
        10 0
        20 0
        0 ATTRIB
        8 0
        10 1
        20 2
        40 3
        1 45%%d %%uR1%%u
        2 ANGLE
        70 0
        0 SEQEND
        8 0
        0 ENDSEC
        0 EOF",
    );
    let shown = d.entities.iter().filter_map(|e| match &e.kind {
        EntityKind::Text { content, .. } => Some(content.as_str()),
        _ => None,
    });
    // MTEXT is decoded by its own parser alone, which has no underline code and reads `\\P` as
    // an escaped backslash: a second pass here would drop the `%%u` it left in place.
    assert_eq!(
        shown.collect::<Vec<_>>(),
        [r"Ø20 D:\proj\plan.dwg", r"Ø20 %%uA%%u \P", "45° R1"]
    );
    assert_eq!(d.attrs[0].values, [("ANGLE".into(), "45° R1".into())]);
}

#[test]
fn solids_load_as_fills_and_3d_faces_as_outlines() {
    let d = load_entities(
        "faces",
        "0 SOLID\n5 A1\n8 0\n10 0\n20 0\n11 4\n21 0\n12 0\n22 3\n13 4\n23 3
        0 SOLID\n5 A2\n8 0\n10 0\n20 0\n11 4\n21 0\n12 0\n22 3\n13 0\n23 3
        0 3DFACE\n5 A3\n8 0\n10 0\n20 0\n30 1\n11 4\n21 0\n31 1\n12 4\n22 3\n32 9\n13 0\n23 3\n33 9
        0 3DFACE\n5 A4\n8 0\n10 0\n20 0\n11 4\n21 0\n12 4\n22 3\n13 4\n23 3",
    );
    assert!(d.skipped_types.is_empty(), "{:?}", d.skipped_types);
    let handles: Vec<_> = d.entities.iter().map(|e| e.handle).collect();
    assert_eq!(handles, [0xA1, 0xA2, 0xA3, 0xA4]);
    // A SOLID stores its corners in bow-tie order; the fill runs around them.
    let quad = [0.0, 0.0, 0.0, 4.0, 0.0, 0.0, 4.0, 3.0, 0.0, 0.0, 3.0, 0.0];
    let triangle = [0.0, 0.0, 0.0, 4.0, 0.0, 0.0, 0.0, 3.0, 0.0];
    for (solid, corners, area) in [(0, &quad[..], 12.0), (1, &triangle[..], 6.0)] {
        let kind = &d.entities[solid].kind;
        let EntityKind::Hatch {
            style,
            loops,
            solid,
            pattern,
            ..
        } = kind
        else {
            panic!("not a fill: {kind:?}");
        };
        assert_eq!(
            (*style, *solid, pattern.as_str()),
            (HatchStyle::Ignore, true, "SOLID")
        );
        assert_eq!((loops.len(), loops[0].closed), (1, true));
        assert_eq!(numbers(kind), corners);
        assert_eq!(
            cad::geom::entity_closed_area(kind, Affine2d::IDENTITY),
            area
        );
    }
    // A 3DFACE is seen in plan, as one closed outline; a triangle repeats its last corner.
    let face = |corners: &[(f64, f64)]| EntityKind::SolidWire {
        kind_name: "3DFACE",
        parts: Box::new([EntityKind::polyline(
            corners
                .iter()
                .map(|&(x, y)| (Point::new(x, y), 0.))
                .collect::<Vec<_>>(),
            true,
        )]),
    };
    assert_eq!(
        d.entities[2].kind,
        face(&[(0.0, 0.0), (4.0, 0.0), (4.0, 3.0), (0.0, 3.0)])
    );
    assert_eq!(
        d.entities[3].kind,
        face(&[(0.0, 0.0), (4.0, 0.0), (4.0, 3.0)])
    );
}

#[test]
fn dimensions_without_a_block_fall_back_to_their_text() {
    let d = load_dxf(
        "dimension",
        "0 SECTION\n2 BLOCKS
        0 BLOCK\n8 0\n2 *D1\n70 1\n10 0\n20 0\n0 ENDBLK\n8 0
        0 ENDSEC
        0 SECTION\n2 ENTITIES
        0 DIMENSION\n8 0\n10 0\n20 5\n11 50\n21 5\n70 32\n42 100\n100 AcDbAlignedDimension
        13 0\n23 0\n14 100\n24 0\n100 AcDbRotatedDimension
        0 DIMENSION\n8 0\n10 0\n20 5\n11 50\n21 9\n70 32\n1 <> TYP\n42 100\n100 AcDbAlignedDimension
        13 0\n23 0\n14 100\n24 0\n100 AcDbRotatedDimension
        0 DIMENSION\n8 0\n2 *D1\n10 0\n20 5\n11 50\n21 13\n70 32\n42 0\n100 AcDbAlignedDimension
        13 0\n23 0\n14 0\n24 0\n100 AcDbRotatedDimension
        0 ENDSEC\n0 EOF",
    );
    assert_eq!(texts(&d), ["100.00", "100.00 TYP", "0.00"]);
    assert_eq!(numbers(&d.entities[0].kind)[..2], [50.0, 5.0]);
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
    let EntityKind::Polyline { verts, closed, .. } = &d.entities[1].kind else {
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

    // The INSERT of a block that is missing is skipped; the point is an entity of its own.
    assert_eq!(d.entities.len(), 2);
    let point = EntityKind::Point {
        pos: Point::ZERO,
        rotation: 0.0,
    };
    assert_eq!(
        (d.entities[1].kind.clone(), d.entities[1].kind.type_name()),
        (point, "POINT")
    );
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
    assert_eq!(d.skipped_types, BTreeMap::from([("INSERT".into(), 1)]));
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

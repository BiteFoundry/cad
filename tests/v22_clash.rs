use bitefoundry_xlsx::{CellValue, XlsxWorkbook};
use cad::clash::*;
use cad::edit::EditOp;
use cad::lint::Severity;
use cad::model::{BlockDef, CadEntity, Drawing, EntityKind, RawStyle, Unit};
use cad::report::ReportLang;
use cad::spatial::{Affine2d, Point, index_drawing};

use ClashSource::*;
use Discipline::*;

fn entity(layer: &str, kind: EntityKind) -> CadEntity {
    CadEntity {
        handle: 0,
        visible: true,
        style: RawStyle {
            layer: layer.into(),
            ..Default::default()
        },
        kind,
    }
}

fn line(layer: &str, x: f64, y: f64, u: f64, v: f64) -> CadEntity {
    entity(
        layer,
        EntityKind::Line {
            a: Point::new(x, y),
            b: Point::new(u, v),
        },
    )
}

fn square(layer: &str) -> CadEntity {
    let pts = [(0., 0.), (1000., 0.), (1000., 1000.), (0., 1000.)];
    entity(
        layer,
        EntityKind::polyline(pts.map(|(x, y)| (Point::new(x, y), 0.)), true),
    )
}

fn label(s: &str, x: f64, y: f64) -> CadEntity {
    entity(
        "NOTE",
        EntityKind::Text {
            pos: Point::new(x, y),
            height: 10.,
            rotation: 0.,
            align: Default::default(),
            content: s.into(),
            is_mtext: false,
            text_style: None,
        },
    )
}

fn insert(layer: &str, block_idx: u32, x: f64, y: f64, cols: u16) -> CadEntity {
    entity(
        layer,
        EntityKind::Insert {
            block_idx,
            origin: Point::new(x, y),
            sx: 1.,
            sy: 1.,
            rotation: 0.,
            ocs: Affine2d::IDENTITY,
            cols,
            rows: 1,
            col_spacing: 2000.,
            row_spacing: 0.,
        },
    )
}

fn drawing(entities: impl IntoIterator<Item = CadEntity>) -> Drawing {
    let mut d = Drawing::empty("plan.dxf".into(), Unit::Millimeters, false);
    d.entities = entities
        .into_iter()
        .enumerate()
        .map(|(i, mut e)| {
            e.handle = 10 + i as u64;
            e
        })
        .collect();
    if !d
        .entities
        .iter()
        .any(|e| matches!(e.kind, EntityKind::Insert { .. }))
    {
        index_drawing(&mut d);
    }
    d
}

fn only(id: &str) -> ClashOptions {
    ClashOptions {
        rules: vec![id.into()],
        ..Default::default()
    }
}

fn single(d: &Drawing) -> ClashReport {
    clash_single_drawing(d, "base.dxf", &ClashOptions::default()).unwrap()
}

fn pair(d: &Drawing, o: &Drawing, opts: &ClashOptions) -> ClashReport {
    clash_two_drawings(d, "base.dxf", o, "other.dxf", opts).unwrap()
}

#[test]
fn defaults_classification_and_invalid_options() {
    let opts: ClashOptions = serde_json::from_str("{}").unwrap();
    assert_eq!(
        [
            opts.cluster_radius_mm,
            opts.damper_search_mm,
            opts.elec_wet_clearance_mm,
            opts.fire_closure_tol_mm,
            opts.insul_gap_tol_mm
        ],
        [500., 600., 300., 10., 50.]
    );
    assert!(serde_json::from_str::<ClashOptions>(r#"{"unknown":1}"#).is_err());
    for (name, trade) in [
        ("e-fire", Fire),
        ("m-panel", Elec),
        ("s-배관", Mech),
        ("기둥", Struct),
        ("a-단열", Insul),
        ("window", Arch),
        ("zzz", Other),
    ] {
        assert_eq!(Discipline::from_layer(name), trade);
    }
    let d = drawing([]);
    for opt in [
        only("typo"),
        ClashOptions {
            cluster_radius_mm: -1.,
            ..Default::default()
        },
        ClashOptions {
            damper_search_mm: f64::NAN,
            ..Default::default()
        },
        ClashOptions {
            elec_wet_clearance_mm: f64::INFINITY,
            ..Default::default()
        },
        ClashOptions {
            fire_closure_tol_mm: -1.,
            ..Default::default()
        },
        ClashOptions {
            insul_gap_tol_mm: -1.,
            ..Default::default()
        },
    ] {
        assert!(clash_single_drawing(&d, "", &opt).is_err());
        assert!(clash_two_drawings(&d, "", &d, "", &opt).is_err());
    }
}

#[test]
fn crossing_contact_overlap_and_column_interior() {
    let run = line("m-duct", 100., 500., 900., 500.);
    for (b, x) in [
        (line("S-BEAM", 300., 0., 300., 1000.), 300.),
        (line("구조", 900., 500., 1000., 600.), 900.),
        (line("S-", 1200., 500., 600., 500.), 750.),
        (square("s-col"), 500.),
    ] {
        let report = single(&drawing([run.clone(), b]));
        assert_eq!(report.summary.total, 1);
        let f = &report.findings[0];
        assert_eq!(
            (f.rule, f.source, f.severity, f.target_trade),
            ("mep-struct-clash", Base, Severity::Error, Mech)
        );
        assert_eq!(f.point, [x, 500.]);
        assert_eq!(f.handles, ["A", "B"]);
    }
    assert!(
        single(&drawing([run, line("S-", 1100., 500., 2000., 500.)]))
            .findings
            .is_empty()
    );
}

#[test]
fn fire_compartment_graph_snaps_across_entities() {
    let zone = |gap| {
        drawing([
            line("F-ZONE", 0., 0., 1000., 0.),
            line("방화벽", 1000., 0., 1000., 1000.),
            line("FIRE-WALL", 1000., 1000., 0., 1000.),
            line("방화구획", 0., 1000., 0., gap),
        ])
    };
    for gap in [0., 10.] {
        assert!(single(&zone(gap)).findings.is_empty());
    }
    let report = single(&zone(11.));
    let f = &report.findings[0];
    assert_eq!(
        (f.rule, f.hit_count, f.point),
        ("fire-zone-unclosed", 2, [0., 5.5])
    );
    assert_eq!(f.handles, ["A", "D"]);
    assert!(single(&drawing([square("F-ZONE")])).findings.is_empty());
}

fn penetration() -> [CadEntity; 2] {
    [
        line("F-ZONE", 0., -1000., 0., 1000.),
        line("설비", -500., 0., 500., 0.),
    ]
}

#[test]
fn penetration_needs_a_visible_marker_in_range() {
    let check = |d: &Drawing| {
        clash_single_drawing(d, "", &only("mep-fire-penetration"))
            .unwrap()
            .findings
    };
    let hits = check(&drawing(penetration()));
    assert_eq!(hits.len(), 1);
    assert_eq!(
        (hits[0].severity, hits[0].target_trade),
        (Severity::Warning, Fire)
    );
    for s in ["FD", "방화댐퍼", "firestop", "FSD"] {
        let with = |marker| drawing(penetration().into_iter().chain([marker]));
        assert!(check(&with(label(s, 300., 0.))).is_empty());
        assert_eq!(check(&with(label(s, 650., 0.))).len(), 1);
        let mut hidden = label(s, 0., 0.);
        hidden.visible = false;
        assert_eq!(check(&with(hidden)).len(), 1);
    }
}

#[test]
fn nonzero_block_origins_nested_inserts_and_array_cells() {
    for (x, cols, nested) in [(0., 1, false), (-2000., 2, false), (-2000., 2, true)] {
        let mut d = drawing(penetration().into_iter().chain([insert(
            "A-",
            u32::from(nested),
            x,
            0.,
            if nested { 1 } else { cols },
        )]));
        d.blocks.push(BlockDef {
            name: "FD-01".into(),
            base_point: Point::new(4000., 5000.),
            ..Default::default()
        });
        if nested {
            d.blocks.push(BlockDef {
                name: "assembly".into(),
                base_point: Point::new(7000., 0.),
                entities: vec![insert("0", 0, 7000., 0., cols)],
                ..Default::default()
            });
        }
        index_drawing(&mut d);
        assert!(
            !single(&d)
                .summary
                .by_rule
                .contains_key("mep-fire-penetration")
        );
        d.entities[2].visible = false;
        assert_eq!(single(&d).summary.by_rule["mep-fire-penetration"], 1);
    }
}

#[test]
fn electrical_clearance_uses_expanded_query_and_true_distance() {
    let check = |y| {
        let electrical = drawing([line("E-LIGHT", 0., 0., 1000., 0.)]);
        let mut items = Vec::new();
        for i in 0..40 {
            let y = y + 1000. * i as f64;
            items.push(line("P-W", 500., y, 1200., y));
        }
        pair(&electrical, &drawing(items), &Default::default())
    };
    assert_eq!(check(300.).summary.by_rule["elec-wet-clash"], 1);
    assert_eq!(check(301.).summary.total, 0);
    for (x, u) in [(500., 1200.), (1200., 500.)] {
        let r = single(&drawing([
            line("E-", 1000., 0., 0., 0.),
            line("P-", x, 300., u, 300.),
        ]));
        assert_eq!(r.findings[0].point, [500., 150.]);
    }
    assert_eq!(
        single(&drawing([
            line("E-", 0., 0., 10., 0.),
            line("위생", 260., 250., 270., 250.)
        ]))
        .summary
        .total,
        0
    );
}

#[test]
fn wet_room_requires_enclosed_label_and_catches_insert_or_wire() {
    for e in [
        line("전등", 100., 100., 200., 200.),
        line("E-", 500., -100., 500., 1100.),
        insert("E-", 0, 500., 500., 1),
    ] {
        for (x, count) in [(100., 1), (1300., 0)] {
            let mut d = drawing([square("A-ROOM"), label("화장실", x, 500.), e.clone()]);
            d.blocks.push(BlockDef::default());
            index_drawing(&mut d);
            let r = single(&d);
            assert_eq!(r.summary.total, count);
            if count == 1 {
                assert_eq!(r.findings[0].disciplines, [Elec, Arch]);
            }
        }
    }
}

#[test]
fn insulation_gap_limits_and_intervening_openings() {
    let runs = |gap| {
        [
            line("단열", -1000., 0., 0., 0.),
            line("A-INSUL", gap, 0., 3000., 0.),
        ]
    };
    for (gap, count) in [(50., 0), (51., 1), (1200., 1), (1201., 0)] {
        assert_eq!(single(&drawing(runs(gap))).summary.infos, count);
    }
    for layer in ["A-DOOR", "Window", "창"] {
        let d = drawing(
            runs(500.)
                .into_iter()
                .chain([line(layer, 200., -50., 200., 50.)]),
        );
        assert!(single(&d).findings.is_empty());
    }
}

#[test]
fn overlay_unit_override_and_same_hex_handle_are_independent() {
    let d = drawing([line("M-", 0., 500., 1000., 500.)]);
    let mut o = drawing([line("A-", 0.25, 0., 0.25, 1.)]);
    o.unit = Unit::Meters;
    assert_eq!(pair(&d, &o, &Default::default()).summary.total, 0);
    let opts = ClashOptions {
        overlay_discipline: Some(Struct),
        ..Default::default()
    };
    let r = pair(&d, &o, &opts);
    assert!(!r.summary.overlay_disjoint);
    let f = &r.findings[0];
    assert_eq!((f.source, f.point), (Cross, [250., 500.]));
    assert_eq!(f.handles, ["base:A", "overlay:A"]);
    assert_eq!(
        f.entities
            .iter()
            .map(|e| (e.source, e.handle.as_str()))
            .collect::<Vec<_>>(),
        [(Base, "A"), (Overlay, "A")]
    );
    assert_eq!(serde_json::to_value(f).unwrap()["source"], "cross");
}

#[test]
fn aligned_drawings_only_join_cross_pairs_and_keep_separate_boundaries() {
    let d = drawing([
        line("M-", 0., 0., 2000., 0.),
        line("S-", 100., -100., 100., 100.),
        line("F-ZONE", 200., -1000., 200., 1000.),
        line("E-", 1000., 0., 1500., 0.),
    ]);
    let o = drawing([
        line("M-", 0., 0., 2000., 0.),
        line("S-", 400., -100., 400., 100.),
        line("F-ZONE", 200., -1000., 200., 1000.),
        line("P-", 1100., 250., 1500., 250.),
        label("FD", 200., 0.),
        line("INSUL", 0., 100., 500., 100.),
        line("INSUL", 650., 100., 1200., 100.),
    ]);
    let r = pair(&d, &o, &ClashOptions::default());
    assert_eq!(r.summary.by_rule["mep-struct-clash"], 1);
    assert_eq!(r.summary.by_rule["elec-wet-clash"], 1);
    assert!(!r.summary.by_rule.contains_key("mep-fire-penetration"));
    assert_eq!(r.summary.by_rule["insul-gap"], 1);
    let sources: Vec<_> = r.findings.iter().map(|f| f.source).collect();
    assert_eq!(
        sources,
        [Base, Base, Overlay, Overlay, Cross, Cross, Overlay]
    );
    assert_eq!(r.findings[4].hit_count, 2);
    assert_eq!(r.findings[4].point, [250., 0.]);
    assert_eq!(r.findings[5].point, [1100., 125.]);
}

#[test]
fn mixed_fire_crossings_sort_by_discipline_and_use_markers_from_either_sheet() {
    let wall = drawing([line("F-ZONE", 0., -1., 0., 1.)]);
    let runs = [
        line("E-", -100., 0., 100., 0.),
        line("M-", -100., 0., 100., 0.),
    ];
    let opts = only("mep-fire-penetration");
    let r = pair(&wall, &drawing(runs.clone()), &opts);
    assert_eq!(r.findings.len(), 2);
    assert_eq!(r.findings[0].disciplines, [Mech, Fire]);
    assert_eq!(r.findings[1].disciplines, [Elec, Fire]);
    let marked = drawing(runs.into_iter().chain([label("FD", 20., 0.)]));
    assert_eq!(pair(&wall, &marked, &opts).summary.total, 0);
    assert_eq!(pair(&marked, &wall, &opts).summary.total, 0);
}

fn all_rules() -> Drawing {
    drawing([
        line("M-", 0., 0., 1000., 0.),
        line("S-", 100., -500., 100., 500.),
        line("F-ZONE", 300., -1000., 300., 1000.),
        line("E-", 2000., 0., 3000., 0.),
        line("P-", 2200., 100., 3200., 100.),
        line("INSUL", 0., 100., 500., 100.),
        line("INSUL", 650., 100., 1200., 100.),
    ])
}

#[test]
fn disjoint_origins_ignore_annotation_extents_and_keep_all_base_checks() {
    let base = all_rules();
    let o = drawing([
        line("F-ZONE", 100000., 0., 100000., 5000.),
        label("FD", 300., 0.),
        line("misc", 0., 0., 10., 10.),
    ]);
    let r = pair(&base, &o, &Default::default());
    assert!(r.summary.overlay_disjoint);
    assert_eq!(r.summary.by_rule.len(), 5);
    assert_eq!(r.summary.by_rule, single(&base).summary.by_rule);
    assert!(
        r.findings
            .iter()
            .all(|f| f.source == Base && f.handles.iter().all(|h| h.starts_with("base:")))
    );
    assert_eq!(
        clash_revcloud_ops(&r, r.unit, None, None).len(),
        r.findings.len()
    );
}

#[test]
fn transitive_cluster_centroid_keeps_all_handles_and_order() {
    let mut items = vec![
        line("M-", 0., 500., 10000., 500.),
        line("S-", 8000., 0., 8000., 1000.),
    ];
    for i in 0..10 {
        let x = if i == 9 { 3500. } else { 400. * i as f64 };
        items.push(line("S-", x, 0., x, 1000.));
    }
    let d = drawing(items);
    let r = single(&d);
    assert_eq!(r.summary.total, 2);
    let f = &r.findings[0];
    assert_eq!((f.id, f.point, f.hit_count), (1, [1790., 500.], 10));
    assert_eq!(f.handles.len(), 11);
    assert_eq!((f.bbox.min_x, f.bbox.max_x), (0., 3500.));
    assert_eq!(r.findings[1].id, 2);
    assert_eq!(
        serde_json::to_string(&r).unwrap(),
        serde_json::to_string(&single(&d)).unwrap()
    );
}

#[test]
fn workbook_has_both_localized_sheets_and_precheck_notice() {
    let report = pair(
        &all_rules(),
        &drawing([line("S-", 99999., 0., 99999., 10.)]),
        &Default::default(),
    );
    for (lang, notice, summary, headers) in [
        (
            ReportLang::En,
            PRECHECK_NOTICE_EN,
            ["Key", "Value", "Overlay File", "Overlay Disjoint", "Notice"],
            [
                "ID",
                "Severity",
                "Target Trade",
                "Rule",
                "Source",
                "Disciplines",
                "Layers",
                "Handles",
                "X",
                "Y",
                "Detail",
            ],
        ),
        (
            ReportLang::Ko,
            PRECHECK_NOTICE_KO,
            ["항목", "값", "중첩 파일", "중첩 영역 불일치", "안내"],
            [
                "번호",
                "심각도",
                "담당 공종",
                "규칙",
                "출처",
                "관련 공종",
                "레이어",
                "핸들",
                "X",
                "Y",
                "상세",
            ],
        ),
    ] {
        let bytes = clash_xlsx_bytes_with_lang(&report, lang).unwrap();
        let book = XlsxWorkbook::from_bytes(bytes, Default::default()).unwrap();
        assert_eq!(book.sheet_names(), ["Summary", "Coordination RFI"]);
        let texts = |name| {
            book.read_sheet(name)
                .unwrap()
                .cells
                .into_values()
                .filter_map(|cell| match cell.value {
                    CellValue::Text(s) => Some(s),
                    _ => None,
                })
                .collect::<Vec<_>>()
        };
        let keys = texts("Summary");
        let data = texts("Coordination RFI");
        for s in summary
            .into_iter()
            .chain([notice, "mech", "other.dxf", "base.dxf", "mm"])
        {
            assert!(keys.iter().any(|k| k == s), "{s}: {keys:?}");
        }
        for s in headers
            .into_iter()
            .chain(["mep-struct-clash", "base:A, base:B"])
        {
            assert!(data.iter().any(|k| k == s), "{s}: {data:?}");
        }
    }
}

#[test]
fn revclouds_have_numbered_tags_physical_padding_and_no_empty_op() {
    let empty = single(&drawing([]));
    assert!(clash_revcloud_ops(&empty, empty.unit, None, None).is_empty());
    let mut d = all_rules();
    d.unit = Unit::Meters;
    let r = single(&d);
    let ops = clash_revcloud_ops(&r, d.unit, None, None);
    assert_eq!(ops.len(), r.findings.len());
    for (i, op) in ops.iter().enumerate() {
        let EditOp::AddRevcloud {
            points,
            layer,
            arc_length,
            bulge,
            color,
            tag,
            text_height,
        } = op
        else {
            panic!()
        };
        assert_eq!(layer, "A-CLASH-RFI");
        assert_eq!(color.as_deref(), Some("aci:1"));
        assert_eq!(tag.as_ref().unwrap(), &format!("RFI-{}", i + 1));
        assert_eq!(*text_height, Some(0.0025));
        assert!(arc_length.is_none() && bulge.is_none());
        assert_eq!(points[2][0] - points[0][0], 0.5);
        assert_eq!(points[2][1] - points[0][1], 0.5);
    }
}

#[test]
fn block_leaf_inherits_layer_zero_and_keeps_outer_handle() {
    let mut d = drawing([
        insert("M-", 0, 200., 0., 1),
        line("S-", 350., -100., 350., 100.),
    ]);
    let mut run = line("0", 0., 0., 300., 0.);
    run.handle = 0xdead;
    d.blocks.push(BlockDef {
        entities: vec![run],
        ..Default::default()
    });
    index_drawing(&mut d);
    let report = single(&d);
    let f = &report.findings[0];
    assert_eq!(f.handles, ["A", "B"]);
    assert_eq!(f.layers, ["M-", "S-"]);
    assert_eq!(f.point, [350., 0.]);
}

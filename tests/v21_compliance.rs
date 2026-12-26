//! Revision cloud geometry and opt-in drafting compliance profiles.

use std::f64::consts::{FRAC_PI_2, FRAC_PI_4};
use std::path::Path;

use acadrust::types::Color;
use bitefoundry_xlsx::{CellValue, XlsxWorkbook};
use cad::diff::{DiffCluster, diff_drawings};
use cad::geom::flatten_bulge_arc;
use cad::lint::{
    LintOptions, LintProfile, LintReport, LintRules, Severity, lint_drawing,
    lint_xlsx_bytes_with_lang,
};
use cad::load::load_drawing;
use cad::model::{
    AttrInstance, BlockDef, CadEntity, DimRecord, Drawing, EntityKind, LayoutSpace, RawStyle, Unit,
};
use cad::report::ReportLang;
use cad::revcloud::{
    DEFAULT_REVCLOUD_BULGE, DiffRevcloudOptions, build_revcloud_lwpolyline, diff_revcloud_specs,
    revcloud_box_polygon, revcloud_vertices,
};
use cad::spatial::{Aabb, Affine2d, Point, index_drawing};

#[test]
fn convex_and_concave_clouds_bow_outward_on_every_edge_in_both_orders() {
    let square = revcloud_box_polygon(Aabb::new(0., 0., 10., 10.), 0.);
    let ell = [[0., 0.], [10., 0.], [10., 3.], [4., 3.], [4., 8.], [0., 8.]];
    for mut polygon in [square.to_vec(), ell.to_vec()] {
        for sign in [1., -1.] {
            let vertices = revcloud_vertices(&polygon, None, -DEFAULT_REVCLOUD_BULGE).unwrap();
            for (i, &([x, y], bulge)) in vertices.iter().enumerate() {
                let [u, v] = vertices[(i + 1) % vertices.len()].0;
                let (a, b) = (Point::new(x, y), Point::new(u, v));
                let arc = flatten_bulge_arc(a, b, bulge, Affine2d::IDENTITY, a.dist(b) / 10.);
                assert_eq!(arc.len(), 3);
                let dx = arc[1].x - (x + u) / 2.;
                let dy = arc[1].y - (y + v) / 2.;
                assert!(sign * (dx * (v - y) - dy * (u - x)) > 0., "{a:?} -> {b:?}");
            }
            polygon.reverse();
        }
    }
}

#[test]
fn cloud_is_a_closed_bulged_polyline_and_respects_explicit_chord_length() {
    let polygon = revcloud_box_polygon(Aabb::new(1., 1., 249., 249.), 1.);
    let cloud =
        build_revcloud_lwpolyline("REVS", &polygon, None, None, Some(Color::Index(1))).unwrap();
    assert!(cloud.is_closed);
    assert_eq!(cloud.common.layer, "REVS");
    assert_eq!(cloud.common.color, Color::Index(1));
    assert_eq!(cloud.vertices.len(), 20);
    assert!(
        cloud
            .vertices
            .iter()
            .all(|v| v.bulge == DEFAULT_REVCLOUD_BULGE)
    );
    let fine = revcloud_vertices(&polygon, Some(1.), 0.4).unwrap();
    assert_eq!(fine.len(), 1000);
    assert_eq!(fine[250], ([250., 0.], 0.4));
    let large = revcloud_box_polygon(Aabb::new(1e12, 1e12, 1e12 + 10., 1e12 + 10.), 0.);
    assert_eq!(revcloud_vertices(&large, None, 0.4).unwrap()[0].1, 0.4);
    for length in [0., -1., f64::NAN, f64::INFINITY] {
        assert!(revcloud_vertices(&polygon, Some(length), 0.4).is_err());
    }
    assert!(revcloud_vertices(&polygon[..2], None, 0.4).is_err());
    assert!(revcloud_vertices(&[[0., 0.]; 3], None, 0.4).is_err());
    assert!(revcloud_vertices(&[[0., f64::NAN]; 3], None, 0.4).is_err());
}

fn blank() -> Drawing {
    Drawing::empty("sample.dxf".into(), Unit::Millimeters, false)
}

#[test]
fn diff_clouds_scale_cluster_bounds_separately_from_mm_options() {
    let mut diff = diff_drawings(&blank(), &blank(), Default::default());
    diff.unit = Unit::Centimeters;
    diff.clusters.push(DiffCluster {
        id: 7,
        min_x: 100.,
        min_y: 200.,
        max_x: 300.,
        max_y: 400.,
        item_count: 1,
        added: 1,
        removed: 0,
        modified: 0,
        layer_changed: 0,
    });
    let mut options = DiffRevcloudOptions {
        padding_mm: 100.,
        arc_length_mm: Some(25.),
        tag_prefix: Some("R-".into()),
        text_height_mm: Some(5.),
        ..Default::default()
    };
    let specs = diff_revcloud_specs(&diff, Unit::Meters, &options);
    assert_eq!(specs.len(), 1);
    assert_eq!(
        specs[0].polygon,
        [[0.9, 1.9], [3.1, 1.9], [3.1, 4.1], [0.9, 4.1]]
    );
    assert_eq!(specs[0].arc_length, Some(0.025));
    let (tag, point, height) = specs[0].label.as_ref().unwrap();
    assert_eq!(tag, "R-7");
    assert!(point[1] > 4.1);
    assert_eq!(*height, 0.005);
    options.tag_prefix = None;
    assert!(
        diff_revcloud_specs(&diff, Unit::Meters, &options)[0]
            .label
            .is_none()
    );
}

fn entity(handle: u64, layer: &str, kind: EntityKind) -> CadEntity {
    CadEntity {
        handle,
        style: RawStyle {
            layer: layer.into(),
            ..Default::default()
        },
        visible: true,
        kind,
    }
}

fn text(handle: u64, x: f64, height: f64) -> CadEntity {
    entity(
        handle,
        "A-TEXT",
        EntityKind::Text {
            pos: Point::new(x, 0.),
            height,
            rotation: 0.,
            align: Default::default(),
            content: "LABEL".into(),
            is_mtext: false,
            text_style: None,
        },
    )
}

fn insert(handle: u64, block_idx: u32, x: f64, sx: f64, rotation: f64) -> CadEntity {
    entity(
        handle,
        "A-INSERT",
        EntityKind::Insert {
            block_idx,
            origin: Point::new(x, 0.),
            sx,
            sy: 1.,
            rotation,
            ocs: Affine2d::IDENTITY,
            cols: 1,
            rows: 1,
            col_spacing: 0.,
            row_spacing: 0.,
        },
    )
}

fn profile(d: &mut Drawing, p: LintProfile) -> LintReport {
    index_drawing(d);
    lint_drawing(d, &LintOptions::from_profile(p))
}

fn handles(report: &LintReport, rule: &str) -> Vec<String> {
    report
        .findings
        .iter()
        .filter(|f| f.rule == rule)
        .map(|f| f.handle.clone().unwrap())
        .collect()
}

#[test]
fn layer_profiles_and_explicit_overrides() {
    for name in ["default", "aia", "iso13567", "ks", "compliance"] {
        let p = name.parse::<LintProfile>().unwrap();
        assert_eq!(p.as_str(), name);
        assert_eq!(serde_json::to_value(p).unwrap(), name);
    }
    assert!("other".parse::<LintProfile>().is_err());
    let mut d = blank();
    for (i, layer) in [
        "A-WALL",
        "Z-ANNO",
        "건축-벽",
        "A1DOORFUM-",
        "TEMP",
        "Defpoints",
        "0",
    ]
    .iter()
    .enumerate()
    {
        let mut e = text(i as u64 + 1, i as f64 * 100., 1.);
        e.style.layer = (*layer).into();
        d.entities.push(e);
    }
    let default = profile(&mut d, LintProfile::Default);
    assert_eq!(default, lint_drawing(&d, &LintOptions::default()));
    assert_eq!(default.summary.total, 1);
    let rejected = |p| {
        lint_drawing(&d, &LintOptions::from_profile(p))
            .findings
            .into_iter()
            .filter(|f| f.rule == "layer-name")
            .map(|f| f.layer.to_string())
            .collect::<Vec<_>>()
    };
    assert_eq!(
        rejected(LintProfile::Aia),
        ["A1DOORFUM-", "TEMP", "건축-벽"]
    );
    assert_eq!(rejected(LintProfile::Ks), ["A1DOORFUM-", "TEMP", "Z-ANNO"]);
    assert_eq!(
        rejected(LintProfile::Iso13567),
        ["A-WALL", "TEMP", "Z-ANNO", "건축-벽"]
    );
    let file = serde_json::from_str::<LintRules>(
        r#"{"profile":"compliance","min_text_height_mm":0.8,"check_text_overlap":false}"#,
    )
    .unwrap();
    let merged = LintRules::with_profile_override(None, Some(file.clone())).unwrap();
    assert_eq!(merged.check_text_overlap, Some(false));
    assert_eq!(merged.check_dim_override, Some(true));
    let rules = LintRules::with_profile_override(Some(LintProfile::Ks), Some(file));
    assert_eq!(rules.as_ref().unwrap().check_dim_override, None);
    let report = lint_drawing(&d, &LintOptions { rules });
    assert_eq!(report.by_rule["layer-name"], 3);
    assert!(!report.by_rule.contains_key("text-height"));
    let rules =
        serde_json::from_str(r#"{"profile":"aia","allowed_layer_prefixes":["Z-"]}"#).unwrap();
    let report = lint_drawing(&d, &LintOptions { rules });
    assert_eq!(report.by_rule["layer-name"], 4);
    d.entities[0].style.layer = "__WALL__M-".into();
    d.entities[1].style.layer = "A1W_LL__M-".into();
    let report = profile(&mut d, LintProfile::Iso13567);
    assert_eq!(report.by_rule["layer-name"], 3);
    assert!(report.findings.iter().any(|f| f.layer == "A1W_LL__M-"));
}

#[test]
fn overlap_distinguishes_placements_and_counts_block_internal_pairs_once() {
    let mut d = blank();
    d.blocks.push(BlockDef {
        name: "SIGN".into(),
        entities: vec![text(10, 0., 2.)],
        ..Default::default()
    });
    d.entities = vec![insert(1, 0, 0., 1., 0.), insert(2, 0, 100., 1., 0.)];
    let count =
        |d: &mut Drawing| handles(&profile(d, LintProfile::Compliance), "text-overlap").len();
    assert_eq!(count(&mut d), 0);
    d.entities.push(text(3, 108., 2.));
    assert_eq!(count(&mut d), 0); // Exactly 20%.
    d.entities[2] = text(3, 107.9, 2.);
    assert_eq!(count(&mut d), 1);
    d.entities[2] = insert(3, 0, 100., 1., 0.);
    assert_eq!(count(&mut d), 1);
    d.entities.pop();
    d.blocks[0].entities.push(text(11, 2., 2.));
    assert_eq!(count(&mut d), 1);
}

#[test]
fn text_height_uses_model_scale_and_paper_inches_independently() {
    let mut d = blank();
    d.unit = Unit::Meters;
    d.entities = vec![text(1, 0., 0.17), text(2, 50., 0.20)];
    d.layouts.push(LayoutSpace {
        name: "Sheet".into(),
        paper_units_inches: true,
        entities: vec![text(3, 0., 0.07), text(4, 50., 0.08)],
        ..Default::default()
    });
    index_drawing(&mut d);
    let rules = serde_json::from_str(r#"{"profile":"compliance","model_scale":100}"#).unwrap();
    let report = lint_drawing(&d, &LintOptions { rules });
    assert_eq!(handles(&report, "text-height"), ["1", "3"]);
    assert_eq!(report.summary.warnings, 2);
    assert_eq!(report.summary.total, 2);
}

#[test]
fn title_checks_cover_unattributed_inserts_blank_fields_and_detected_sheets() {
    let mut d = blank();
    d.blocks.push(BlockDef {
        name: "myTitle".into(),
        ..Default::default()
    });
    d.layouts.push(LayoutSpace {
        name: "Sheet".into(),
        entities: vec![insert(1, 0, 0., 1., 0.)],
        ..Default::default()
    });
    d.attrs.push(AttrInstance {
        handle: 2,
        layout: "Model".into(),
        layer: "B".into(),
        block_name: "표제란".into(),
        pos: Point::ZERO,
        values: vec![
            ("dwg_no".into(), "A".into()),
            ("REV".into(), "  ".into()),
            ("date".into(), "today".into()),
        ],
    });
    let report = profile(&mut d, LintProfile::Compliance);
    assert_eq!(
        handles(&report, "title-block-missing"),
        ["2", "1", "1", "1"]
    );
    assert!(report.findings[0].detail.contains("REV"));
    let mut demo = load_drawing(Path::new("fixtures/local/demo-multi-sheet.dxf"), None).unwrap();
    for block in &mut demo.blocks {
        if block.name == "FRAME_A1" {
            block.name = "BORDER".into();
        }
    }
    let report = profile(&mut demo, LintProfile::Compliance);
    let missing = handles(&report, "title-block-missing");
    assert_eq!(missing.len(), 10); // Three empty frame INSERTs and one blank title revision.
}

fn dimension(handle: u64, layout: &str, measured: f64, label: &str) -> DimRecord {
    DimRecord {
        handle,
        layout: layout.into(),
        layer: "A-DIM".into(),
        stored_measurement: measured,
        override_text: Some(label.into()),
        is_angular: false,
        bbox: None,
    }
}

#[test]
fn overrides_parse_formatted_numbers_units_angles_and_tolerance() {
    let mut d = blank();
    for (i, label) in [
        "3.0 m",
        "300 cm",
        "3030",
        "3.5 m",
        "",
        "<>",
        "<> mm",
        "EQ.",
        "TYP.",
        r"{\A1;\H0.7x;3000mm}",
        r"{\A1;\H0.7x;3200mm}",
    ]
    .iter()
    .enumerate()
    {
        d.dimensions
            .push(dimension(i as u64 + 1, "Model", 3000., label));
    }
    d.dimensions.push(DimRecord {
        override_text: None,
        ..dimension(12, "Model", 3000., "")
    });
    for (handle, label) in [(13, "90°"), (14, "95°"), (15, "90")] {
        d.dimensions.push(DimRecord {
            is_angular: true,
            ..dimension(handle, "Model", FRAC_PI_2, label)
        });
    }
    d.dimensions.push(dimension(16, "Model", 304.8, "12in"));
    d.dimensions.push(dimension(17, "Model", 304.8, "1 ft"));
    let report = profile(&mut d, LintProfile::Compliance);
    assert_eq!(handles(&report, "dim-override"), ["4", "B", "E"]);
    let rules =
        serde_json::from_str(r#"{"check_dim_override":true,"dim_override_tolerance_pct":10}"#)
            .unwrap();
    assert_eq!(
        handles(&lint_drawing(&d, &LintOptions { rules }), "dim-override"),
        ["4"]
    );
}

#[test]
fn overrides_use_the_dimension_space_on_a_metre_drawing() {
    let mut d = blank();
    d.unit = Unit::Meters;
    for (name, inches) in [("Metric", false), ("Imperial", true)] {
        d.layouts.push(LayoutSpace {
            name: name.into(),
            paper_units_inches: inches,
            ..Default::default()
        });
    }
    d.dimensions = vec![
        dimension(1, "Model", 3., "3000 mm"),
        dimension(2, "Metric", 3000., "3000 mm"),
        dimension(3, "Metric", 3000., "3 m"),
        dimension(4, "Metric", 3000., "3.5 m"),
        dimension(5, "Imperial", 1., "25.4mm"),
        dimension(6, "Imperial", 1., "2.5 in"),
    ];
    assert_eq!(
        handles(&profile(&mut d, LintProfile::Compliance), "dim-override"),
        ["6", "4"]
    );
}

fn rectangle(handle: u64, layer: &str, width: f64, height: f64, rotation: f64) -> CadEntity {
    let transform = Affine2d::from_insert(Point::ZERO, Point::ZERO, 1., 1., rotation);
    let verts = revcloud_box_polygon(Aabb::new(0., 0., width, height), 0.)
        .map(|[x, y]| (transform.apply(Point::new(x, y)), 0.));
    entity(
        handle,
        layer,
        EntityKind::Polyline {
            verts: verts.into(),
            closed: true,
            plinegen: false,
            constant_width: 0.,
            widths: Box::default(),
        },
    )
}

fn swing(handle: u64, radius: f64, degrees: f64) -> CadEntity {
    entity(
        handle,
        "A-DOOR",
        EntityKind::Arc {
            center: Point::ZERO,
            radius,
            start_rad: 0.,
            end_rad: degrees.to_radians(),
        },
    )
}

#[test]
fn door_width_is_local_even_at_45_degrees_with_reflection_and_scaling() {
    let mut d = blank();
    for (i, width) in [1000., 800., 0.].into_iter().enumerate() {
        d.blocks.push(BlockDef {
            name: format!("Entry-Door{i}").into(),
            entities: vec![rectangle(10 + i as u64, "0", width, 50., 0.)],
            ..Default::default()
        });
        d.entities.push(insert(
            i as u64 + 1,
            i as u32,
            i as f64 * 2000.,
            1.,
            FRAC_PI_4,
        ));
    }
    d.entities.push(insert(4, 1, 6000., -1.25, FRAC_PI_4));
    d.entities.push(insert(5, 0, 8000., -0.8, FRAC_PI_4));
    let report = profile(&mut d, LintProfile::Compliance);
    assert!(d.entity_bboxes[0].max_side() < 900.);
    assert_eq!(handles(&report, "clearance-min"), ["2", "5"]);
    let mut rules: LintRules = serde_json::from_str(
        r#"{"profile":"compliance","clearances":[{"pattern":"ENTRY","min_width_mm":800}]}"#,
    )
    .unwrap();
    let check = |rules| {
        handles(
            &lint_drawing(&d, &LintOptions { rules: Some(rules) }),
            "clearance-min",
        )
    };
    assert!(check(rules.clone()).is_empty());
    rules.clearances[0].min_width_mm = 850.;
    assert_eq!(check(rules), ["2", "5"]);
}

#[test]
fn door_arcs_and_rotated_corridors_skip_ambiguous_shapes() {
    let mut d = blank();
    let mut trapezoid = rectangle(9, "STAIR", 3000., 800., 0.);
    if let EntityKind::Polyline { verts, .. } = &mut trapezoid.kind {
        verts[2].0.x -= 500.;
    }
    d.entities = vec![
        swing(1, 800., 90.),
        swing(2, 1000., 90.),
        swing(3, 800., 45.),
        swing(4, 100., 90.),
        swing(5, 800., 60.),
        rectangle(6, "A-CORRIDOR", 5000., 1000., FRAC_PI_4),
        rectangle(7, "A-STAIR", 1200., 3000., FRAC_PI_4),
        rectangle(8, "A-STAIR", 1100., 4000., FRAC_PI_4),
        trapezoid,
    ];
    let report = profile(&mut d, LintProfile::Compliance);
    assert_eq!(handles(&report, "clearance-min"), ["6", "1", "5", "8"]);
}

#[test]
fn minimum_width_passes_at_every_rotation() {
    let mut d = blank();
    d.entities = (0..180)
        .map(|degrees| {
            rectangle(
                degrees + 1,
                "CORRIDOR",
                5000.,
                1200.,
                (degrees as f64).to_radians(),
            )
        })
        .collect();
    let report = profile(&mut d, LintProfile::Compliance);
    assert_eq!(handles(&report, "clearance-min"), Vec::<String>::new());
}

#[test]
fn new_rules_have_english_and_korean_workbook_labels() {
    let mut d = blank();
    d.blocks.push(BlockDef {
        name: "TITLE".into(),
        ..Default::default()
    });
    d.entities = vec![
        text(1, 0., 1.),
        text(2, 1., 2.),
        insert(3, 0, 0., 1., 0.),
        swing(4, 800., 90.),
    ];
    d.dimensions.push(dimension(5, "Model", 3000., "3.5 m"));
    let report = profile(&mut d, LintProfile::Compliance);
    assert_eq!(report.by_rule.len(), 5);
    for f in &report.findings {
        assert_eq!(
            f.severity,
            if f.rule.starts_with("text-") {
                Severity::Warning
            } else {
                Severity::Error
            }
        );
    }
    for (lang, labels) in [
        (
            ReportLang::En,
            [
                "Overlapping text",
                "Text too small",
                "Missing title block field",
                "Dimension override mismatch",
                "Insufficient clearance",
            ],
        ),
        (
            ReportLang::Ko,
            [
                "문자 겹침",
                "문자 높이 부족",
                "표제란 항목 누락",
                "치수 재정의 불일치",
                "유효 폭 부족",
            ],
        ),
    ] {
        let bytes = lint_xlsx_bytes_with_lang(&report, lang).unwrap();
        let book = XlsxWorkbook::from_bytes(bytes, Default::default()).unwrap();
        for sheet in ["Summary", "Findings"] {
            let cells = book.read_sheet(sheet).unwrap().cells;
            for label in labels {
                assert!(
                    cells
                        .values()
                        .any(|c| matches!(&c.value, CellValue::Text(t) if t == label)),
                    "{sheet}: {label}"
                );
            }
        }
    }
}

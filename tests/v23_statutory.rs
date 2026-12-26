//! Group C regressions using the public collector contract, without a drawing parser.
use CoordSource::*;
use FindingKind::*;
use LayerRole::*;
use bitefoundry_xlsx::{CellValue, SheetGridData, XlsxWorkbook};
use cad::coord::{export::*, statutory::run_statutory, types::*};
use cad::edit::EditOp;
use cad::model::Unit;
use cad::report::ReportLang::{self, En, Ko};
use cad::spatial::{Aabb, Point};

const EV: &str = "ev-charger-clearance";
const FIRE: &str = "fire-zone-area-limit";
const DOOR: &str = "legacy-fire-door-term";
const WATER: &str = "hydrant-coverage-25m";
const TABLE: &str = "insul-table3-check";

fn sheet(source: CoordSource) -> CollectedSheet {
    CollectedSheet::new(source, format!("{source:?}.dwg"), Unit::Meters)
}

fn rect(x: f64, y: f64, w: f64, h: f64) -> Vec<Point> {
    vec![
        Point::new(x, y),
        Point::new(x + w, y),
        Point::new(x + w, y + h),
        Point::new(x, y + h),
    ]
}

fn shape(sheet: &mut CollectedSheet, role: LayerRole, points: Vec<Point>) -> &mut CollectedShape {
    let id = format!("{:X}", sheet.shapes.len() + 1);
    sheet.shapes.push(CollectedShape {
        entity: CoordEntityRef {
            source: sheet.source,
            handle: id.clone(),
            leaf_handle: id,
            instance_path: vec![],
            layer: format!("A-{role:?}"),
            role,
        },
        bbox: Aabb::from_points(points.iter().copied()).unwrap(),
        closed: points.len() >= 3,
        points,
        holes: vec![],
        from_hatch: false,
        is_circle: false,
        is_block_anchor: false,
    });
    sheet.shapes.last_mut().unwrap()
}

fn block(s: &mut CollectedSheet, role: LayerRole, x: f64) {
    let anchor = Point::new(x, 0.);
    s.blocks.push(CollectedBlock {
        source: s.source,
        handle: format!("B{}", s.blocks.len()),
        instance_path: vec![],
        layer: "BLOCK".into(),
        role,
        block_name: format!("{role:?}"),
        anchor,
        bbox: Aabb::new(x, -1., x + 4., 1.),
    });
}

fn spec() -> InsulationSpecCheck {
    InsulationSpecCheck {
        label: "W1".into(),
        assembly: InsulAssembly::ExteriorWall,
        exposure: InsulExposure::Direct,
        residential_apt: true,
        underfloor_heating: None,
        grade: InsulGrade::Ga,
        thickness_mm: 50.,
        source_ref: None,
    }
}

fn opts(rule: &str) -> CoordOptions {
    CoordOptions {
        roles_confirmed: true,
        rules: vec![rule.into()],
        premises: ProjectPremises {
            floor: Some("B1".into()),
            self_propelled_underground_parking: Some(true),
            ev_kec_2026_applies: Some(true),
            ev_same_floor_confirmed: Some(true),
            ev_measurement_origin_confirmed: Some(true),
            article46_1_applies: Some(true),
            centerline_boundary_confirmed: Some(true),
            floor_band: Some(FloorBand::UpTo10F),
            has_auto_extinguishing: Some(false),
            no_article46_2_exemption: Some(true),
            permit_application_date: Some("2021-08-07".into()),
            hydrant_set_complete: Some(true),
            energy_region: Some(EnergyRegion::Jungbu1),
            insulation_checks: vec![spec()],
            ..Default::default()
        },
        ..Default::default()
    }
}

fn run(s: &CollectedSheet, o: &CoordOptions) -> StatutoryOutput {
    let out = run_statutory(s, None, o, Ko, true);
    for i in &out.items {
        assert_eq!(
            i.fingerprint,
            compute_fingerprint(i.rule, i.source, &i.entities, i.point, i.bbox)
        );
        assert_eq!(i.floor, o.premises.floor);
        assert!(!i.consult_trades.is_empty());
    }
    out
}

fn skipped(s: &CollectedSheet, o: &CoordOptions) {
    let out = run(s, o);
    assert!(out.items.is_empty() && out.rules_run.is_empty() && out.skipped_no_geometry.is_empty());
    assert_eq!(out.skipped_missing_premises.len(), 1);
    assert_eq!(out.skipped_missing_premises[0].rule, o.rules[0]);
    assert!(!out.skipped_missing_premises[0].reason.is_empty());
}

#[test]
fn rules_filter_and_coverage_distinguish_missing_inputs_and_geometry() {
    let s = sheet(Base);
    let mut o = CoordOptions::default();
    let ko = run(&s, &o);
    let en = run_statutory(&s, None, &o, En, true);
    assert_eq!(ko.skipped_missing_premises.len(), 5);
    for (a, b) in ko
        .skipped_missing_premises
        .iter()
        .zip(en.skipped_missing_premises)
    {
        assert_eq!(a.rule, b.rule);
        assert_ne!(a.reason, b.reason);
    }
    o = opts(EV);
    o.rules.clear();
    let out = run(&s, &o);
    assert_eq!(out.rules_run, [TABLE]);
    assert_eq!(
        out.skipped_no_geometry
            .iter()
            .map(|s| s.rule)
            .collect::<Vec<_>>(),
        [EV, FIRE, DOOR, WATER]
    );
    assert!(out.skipped_missing_premises.is_empty());
    o.rules = vec!["shaft-alignment-diff".into()];
    let out = run(&s, &o);
    assert!(
        out.rules_run.is_empty()
            && out.items.is_empty()
            && out.skipped_no_geometry.is_empty()
            && out.skipped_missing_premises.is_empty()
    );
}

#[test]
fn ev_strict_distances_anchors_and_kec_premises() {
    let mut s = sheet(Base);
    block(&mut s, EvCharger, 0.);
    let duplicate = shape(&mut s, EvCharger, vec![Point::ZERO]);
    duplicate.entity.handle = "B0".into();
    duplicate.is_block_anchor = true;
    for (role, x) in [
        (EscapeStair, 2.999),
        (EmergencyElevator, 2.5),
        (CombustibleStorage, 9.999),
        (EscapeStair, 3.),
        (EmergencyElevator, 3.),
        (CombustibleStorage, 10.),
        (ArchDoor, 1.),
    ] {
        shape(&mut s, role, vec![Point::new(x, 0.)]);
    }
    let mut o = opts(EV);
    let out = run(&s, &o);
    assert_eq!(out.rules_run, [EV]);
    assert_eq!(out.items.len(), 3);
    for (i, clause) in out.items.iter().zip(["마목", "마목", "라목"]) {
        assert_eq!(i.kind, PremiseThreshold);
        assert!(i.fact.contains(clause));
        assert_eq!(i.citations[0].strength, RuleStrength::Notice);
        assert_eq!(i.citations[0].effective_date, "2026-01-05");
        assert!(i.citations[0].clause.contains("241.17.5"));
    }
    for v in [None, Some(false)] {
        o.premises.ev_kec_2026_applies = v;
        skipped(&s, &o);
        o = opts(EV);
        o.premises.self_propelled_underground_parking = v;
        skipped(&s, &o);
        o = opts(EV);
        o.premises.ev_same_floor_confirmed = v;
        skipped(&s, &o);
        o = opts(EV);
        o.premises.ev_measurement_origin_confirmed = v;
        assert!(
            run(&s, &o)
                .items
                .iter()
                .all(|i| i.kind == CoordinationQuery && i.missing_info == ["측정 기점 미확인"])
        );
    }
    o = opts(EV);
    o.roles_confirmed = false;
    assert_eq!(run(&s, &o).items[0].kind, CoordinationQuery);
}

#[test]
fn cross_pairs_held_back_without_losing_same_sheet_results() {
    let (mut base, mut overlay) = (sheet(Base), sheet(Overlay));
    block(&mut base, EvCharger, 0.);
    block(&mut overlay, EscapeStair, 1.);
    let mut o = opts(EV);
    let check = |o: &CoordOptions, allow| run_statutory(&base, Some(&overlay), o, En, allow);
    assert!(check(&o, false).items.is_empty());
    let i = &check(&o, true).items[0];
    assert_eq!((i.source, i.kind), (Cross, CoordinationQuery));
    assert!(i.missing_info[0].contains("alignment"));
    o.premises.overlay_same_floor_scale_aligned = Some(true);
    assert_eq!(check(&o, true).items[0].kind, PremiseThreshold);
    block(&mut overlay, EvCharger, 2.);
    let same = run_statutory(&base, Some(&overlay), &o, En, false);
    assert_eq!(same.items.len(), 1);
    assert_eq!(same.items[0].source, Overlay);
}

#[test]
fn fire_all_six_limits_and_strict_exceedance() {
    for (band, finish, basic) in [
        (FloorBand::UpTo10F, None, 1000),
        (FloorBand::Floor11Plus, Some(false), 200),
        (FloorBand::Floor11Plus, Some(true), 500),
    ] {
        for auto in [false, true] {
            let limit = basic * if auto { 3 } else { 1 };
            let mut s = sheet(Base);
            let mut o = opts(FIRE);
            o.premises.floor_band = Some(band);
            o.premises.has_auto_extinguishing = Some(auto);
            o.premises.non_combustible_interior_finish = finish;
            shape(&mut s, FireZone, rect(0., 0., 10., f64::from(limit) / 10.));
            let exact = run(&s, &o);
            assert!(exact.items.is_empty());
            assert_eq!(exact.rules_run, [FIRE]);
            shape(
                &mut s,
                FireZone,
                rect(0., 0., 10., f64::from(limit) / 10. + 0.1),
            );
            let out = run(&s, &o);
            assert_eq!(out.items.len(), 1);
            let i = &out.items[0];
            assert_eq!(i.kind, PremiseThreshold);
            assert!(i.fact.contains("중심선") && i.fact.contains(&format!("> {limit}")));
            assert_eq!(i.citations[0].effective_date, "2026-10-06");
            assert_eq!(i.citations[1].clause, "제119조①3");
            o.roles_confirmed = false;
            assert_eq!(run(&s, &o).items[0].kind, CoordinationQuery);
        }
    }
}

#[test]
fn fire_centerline_mm_large_coordinates_even_odd_holes_and_premises() {
    let mut s = sheet(Base);
    s.unit = Unit::Millimeters;
    let x = 1e12;
    shape(&mut s, FireWall, rect(x, x, 100000., 100000.));
    let zone = shape(&mut s, FireZone, rect(x, x, 40000., 30000.));
    zone.closed = false;
    let mut o = opts(FIRE);
    assert_eq!(run(&s, &o).skipped_no_geometry[0].rule, FIRE);
    s.shapes[1].closed = true;
    s.shapes[1]
        .holes
        .push(rect(x + 1000., x + 1000., 20000., 10000.));
    assert!(run(&s, &o).items.is_empty());
    s.shapes[1]
        .holes
        .push(rect(x + 2000., x + 2000., 1000., 1000.));
    assert!(run(&s, &o).items[0].fact.contains("1001"));
    o.premises.floor_band = Some(FloorBand::Floor11Plus);
    skipped(&s, &o);
    o.premises.floor_band = None;
    skipped(&s, &o);
    o = opts(FIRE);
    o.premises.has_auto_extinguishing = None;
    skipped(&s, &o);
    for v in [None, Some(false)] {
        o = opts(FIRE);
        o.premises.article46_1_applies = v;
        skipped(&s, &o);
        o = opts(FIRE);
        o.premises.centerline_boundary_confirmed = v;
        skipped(&s, &o);
        o = opts(FIRE);
        o.premises.no_article46_2_exemption = v;
        skipped(&s, &o);
    }
}

#[test]
fn door_terms_and_calendar_cutoff() {
    let mut s = sheet(Base);
    for (i, t) in [
        "갑종방화문",
        "갑종 방화문",
        "을종 방화문",
        "을종방화문",
        "갑종",
        "방화문",
        "60분+ 방화문",
    ]
    .into_iter()
    .enumerate()
    {
        s.texts.push(CollectedText {
            source: Base,
            handle: "AB".into(),
            leaf_handle: i.to_string(),
            instance_path: vec![(2, 0, 0)],
            layer: "A-TEXT".into(),
            content: t.into(),
            pos: Point::ZERO,
            bbox: Aabb::from_point(Point::ZERO),
        });
    }
    let mut o = opts(DOOR);
    for date in [
        "2021-08-06",
        "2021-8-07",
        "2026-13-01",
        "2026-02-29",
        "2100-02-29",
        "2026-04-31",
        "2026-00-00",
        "2026-08-01T00",
        "허가일",
    ] {
        o.premises.permit_application_date = Some(date.into());
        skipped(&s, &o);
    }
    for date in ["2021-08-07", "2024-02-29"] {
        o.premises.permit_application_date = Some(date.into());
        let out = run(&s, &o);
        assert_eq!(out.items.len(), 4);
        assert_ne!(out.items[0].fingerprint, out.items[1].fingerprint);
        for i in out.items {
            assert_eq!(i.kind, DraftingNotice);
            assert!(i.fact.contains("2021-08-07"));
            assert!(i.question.contains("60분+ 또는 60분") && i.question.contains("30분"));
            assert_eq!(i.citations[0].clause, "제64조");
            assert_eq!(i.citations[1].clause, "제46조①2");
        }
    }
}

#[test]
fn hydrant_exact_limit_vertices_and_cross_alignment() {
    let mut s = sheet(Base);
    let mut overlay = sheet(Overlay);
    let mut o = opts(WATER);
    shape(&mut s, FloorBoundary, rect(0., 0., 24., 7.));
    block(&mut overlay, Hydrant, 0.);
    let check = |s: &CollectedSheet, o: &CoordOptions, allow| {
        run_statutory(s, Some(&overlay), o, Ko, allow)
    };
    let exact = check(&s, &o, true);
    assert!(exact.items.is_empty());
    assert_eq!(exact.rules_run, [WATER]);
    s.shapes.clear();
    shape(&mut s, FloorBoundary, rect(0., 0., 24.01, 7.));
    let out = check(&s, &o, true);
    let i = &out.items[0];
    assert_eq!(i.point, Some([24.01, 7.]));
    assert_eq!((i.source, i.kind), (Cross, CoordinationQuery));
    assert!(i.fact.contains("1,000 mm") && i.fact.contains("25 m"));
    assert_eq!(i.citations[0].strength, RuleStrength::FireTechCode);
    assert_eq!(i.citations[0].effective_date, "2026-07-01");
    assert_eq!(check(&s, &o, false).skipped_no_geometry[0].rule, WATER);
    o.premises.overlay_same_floor_scale_aligned = Some(true);
    assert_eq!(check(&s, &o, true).items[0].kind, PremiseThreshold);
    o.roles_confirmed = false;
    assert_eq!(check(&s, &o, true).items[0].kind, CoordinationQuery);
    o.premises.hydrant_set_complete = Some(false);
    skipped(&s, &o);
}

#[test]
fn hydrant_grid_finds_interior_gap_between_outlets_and_excludes_holes() {
    let mut s = sheet(Base);
    let o = opts(WATER);
    shape(&mut s, FloorBoundary, rect(0., 0., 60., 2.));
    shape(&mut s, Hydrant, vec![Point::ZERO]);
    shape(&mut s, Hydrant, vec![Point::new(60., 0.)]);
    let out = run(&s, &o);
    assert_eq!(out.items.len(), 1);
    assert_eq!(out.items[0].point, Some([30., 1.]));
    let exclusion = rect(24., 0.1, 12., 1.8);
    s.shapes[0].holes.push(exclusion.clone());
    assert!(run(&s, &o).items.is_empty());
    s.shapes[0].holes.clear();
    shape(&mut s, HydrantExcluded, exclusion);
    assert!(run(&s, &o).items.is_empty());
    s.shapes[3].holes.push(rect(29.5, 0.5, 1., 1.));
    assert_eq!(run(&s, &o).items[0].point, Some([30., 1.]));
    s.shapes[0].closed = false;
    assert_eq!(run(&s, &o).skipped_no_geometry[0].rule, WATER);
}

#[test]
fn narrow_floor_still_samples_interior_in_mm() {
    let mut s = sheet(Base);
    s.unit = Unit::Millimeters;
    shape(&mut s, FloorBoundary, rect(0., 0., 60000., 800.));
    block(&mut s, Hydrant, 0.);
    block(&mut s, Hydrant, 60000.);
    let out = run(&s, &opts(WATER));
    assert_eq!(out.items[0].point, Some([30000., 400.]));
}

#[test]
fn table3_all_176_cells_at_and_below_documented_thickness() {
    use EnergyRegion::*;
    use InsulAssembly::*;
    use InsulExposure::*;
    use InsulGrade::*;
    let s = sheet(Base);
    let mut o = opts(TABLE);
    // Independent oracle: read the four grade groups of each row of the reviewed table.
    let table = include_str!("../docs/legal-research/03-energy-insulation-details.md")
        .split_once("### 1.3 ")
        .unwrap()
        .1
        .split_once("### 1.4 ")
        .unwrap()
        .0;
    let rows: Vec<_> = table
        .lines()
        .filter(|s| s.starts_with('|'))
        .skip(2)
        .collect();
    assert_eq!(rows.len(), 11);
    let mut total = 0;
    for (line, (assembly, exposure, residential_apt, underfloor_heating)) in rows.into_iter().zip([
        (ExteriorWall, Direct, true, None),
        (ExteriorWall, Direct, false, None),
        (ExteriorWall, Indirect, true, None),
        (ExteriorWall, Indirect, false, None),
        (TopRoof, Direct, false, None),
        (TopRoof, Indirect, true, None),
        (LowestFloor, Direct, false, Some(true)),
        (LowestFloor, Direct, true, Some(false)),
        (LowestFloor, Indirect, false, Some(true)),
        (LowestFloor, Indirect, true, Some(false)),
        (HeatedInterfloor, Indirect, false, None),
    ]) {
        for (cell, region) in line.split('|').skip(3).zip([Jungbu1, Jungbu2, Nambu, Jeju]) {
            o.premises.energy_region = Some(region);
            for (value, grade) in cell.trim().split('/').zip([Ga, Na, Da, Ra]) {
                let thickness_mm = value.parse::<f64>().unwrap();
                o.premises.insulation_checks[0] = InsulationSpecCheck {
                    assembly,
                    exposure,
                    residential_apt,
                    underfloor_heating,
                    grade,
                    thickness_mm,
                    ..spec()
                };
                let at = run(&s, &o);
                assert!(at.items.is_empty(), "{region:?} {grade:?} {line}");
                assert_eq!(at.rules_run, [TABLE]);
                o.premises.insulation_checks[0].thickness_mm -= 0.1;
                let out = run(&s, &o);
                assert_eq!(out.items.len(), 1, "{region:?} {grade:?} {line}");
                let i = &out.items[0];
                assert_eq!(i.kind, CoordinationQuery);
                assert!(
                    i.fact.contains("사용자 입력 두께")
                        && i.fact.contains(&format!("기준 {value} mm"))
                );
                assert_eq!(
                    i.question,
                    "별표3 경로 미충족 — 별표1 열관류율 계산서 또는 KS F 2277 시험성적서로 적합 여부를 확인하세요."
                );
                assert!(!i.fact.contains("적합") && !i.fact.contains("위반"));
                assert_eq!(i.citations[0].effective_date, "2026-07-08");
                assert!(i.bbox.is_none() && i.point.is_none() && i.entities.is_empty());
                total += 1;
            }
        }
    }
    assert_eq!(total, 176);
}

#[test]
fn separate_condensation_reminder_and_partial_lowest_floor_premises() {
    let s = sheet(Base);
    let mut o = opts(TABLE);
    o.premises.energy_region = None;
    skipped(&s, &o);
    o.premises.energy_region = Some(EnergyRegion::Jeju);
    o.premises.insulation_checks.clear();
    skipped(&s, &o);
    o.premises.insulation_checks.push(InsulationSpecCheck {
        assembly: InsulAssembly::LowestFloor,
        label: "F1".into(),
        ..spec()
    });
    skipped(&s, &o);
    o.premises.insulation_checks.push(spec());
    let partial = run(&s, &o);
    assert_eq!(partial.rules_run, [TABLE]);
    assert_eq!(partial.items.len(), 1);
    assert!(partial.skipped_missing_premises[0].reason.contains("F1"));
    o.premises.insulation_checks.remove(0);
    for (units, date, expected) in [
        (499, "2026-06-26", false),
        (500, "2026-06-25", false),
        (500, "2026-06-26", true),
    ] {
        o.premises.housing_units = Some(units);
        o.premises.housing_approval_application_date = Some(date.into());
        let out = run(&s, &o);
        assert_eq!(out.skipped_missing_premises.len(), usize::from(expected));
        assert!(out.items[0].fact.contains("110 mm"));
        if expected {
            let reason = &out.skipped_missing_premises[0].reason;
            for word in ["중부1/중부2/남부", "제주", "대구 군위", "결로", "에너지"]
            {
                assert!(reason.contains(word));
            }
        }
    }
    o.premises.condensation_region = Some(CondensationRegion::Nambu);
    assert!(run(&s, &o).skipped_missing_premises.is_empty());
}

#[test]
fn source_ref_uses_source_leaf_and_instance_path_and_rejects_ambiguity() {
    let mut base = sheet(Base);
    let mut overlay = sheet(Overlay);
    let mut o = opts(TABLE);
    for (s, leaf, cell, x) in [(&mut base, "CA", 1, 0.), (&mut overlay, "CA", 1, 20.)] {
        let e = &mut shape(s, Insul, rect(x, 1., 4., 6.)).entity;
        e.handle = "AB".into();
        e.leaf_handle = leaf.into();
        e.instance_path = vec![(0xab, cell, 0)];
    }
    let target = overlay.shapes[0].clone();
    let mut other = target.clone();
    other.entity.leaf_handle = "CB".into();
    overlay.shapes.push(other);
    let mut other = target.clone();
    other.entity.instance_path[0].1 = 2;
    overlay.shapes.push(other);
    let mut reference = target.entity.clone();
    reference.layer = "previous".into();
    reference.role = Unclassified;
    o.premises.insulation_checks[0].source_ref = Some(reference);
    let check = |overlay: &CollectedSheet| {
        run_statutory(&base, Some(overlay), &o, En, true)
            .items
            .remove(0)
    };
    let matched = check(&overlay);
    assert_eq!(matched.source, Overlay);
    assert_eq!(matched.point, Some([22., 4.]));
    assert_eq!(matched.bbox, Some(target.bbox));
    assert_eq!(matched.entities, std::slice::from_ref(&target.entity));
    assert!(matched.fact.contains("User-supplied"));
    overlay.shapes.push(target);
    let ambiguous = check(&overlay);
    assert!(ambiguous.bbox.is_none() && ambiguous.point.is_none() && ambiguous.entities.is_empty());
    overlay.shapes.clear();
    assert!(check(&overlay).bbox.is_none());
}

fn report(lang: ReportLang) -> CoordReport {
    let mut s = sheet(Base);
    shape(&mut s, FloorBoundary, rect(0., 0., 30., 2.));
    block(&mut s, Hydrant, 0.);
    let mut o = opts(WATER);
    o.rules.push(TABLE.into());
    let out = run_statutory(&s, None, &o, lang, true);
    CoordReport {
        file: s.file,
        overlay_file: Some("M&E.dwg".into()),
        floor: o.premises.floor,
        base_revision: Some("A1".into()),
        overlay_revision: Some("M2".into()),
        unit: s.unit,
        lang,
        scope_notice: if lang == En {
            SCOPE_NOTICE_EN
        } else {
            SCOPE_NOTICE_KO
        },
        coverage: CoverageReport {
            roles_confirmed_by_user: true,
            rules_run: out.rules_run,
            rules_skipped_missing_premises: vec![SkippedRule {
                rule: DOOR,
                reason: "date?".into(),
            }],
            rules_skipped_no_geometry: vec![SkippedRule {
                rule: EV,
                reason: "EV?".into(),
            }],
            checked_roles: vec![Hydrant, FloorBoundary],
            checked_entities: 2,
            base_mapped_layers: 2,
            base_unclassified_layers: vec!["XX".into()],
            base_unclassified_entities: 8,
            overlay_mapped_layers: 1,
            overlay_unclassified_layers: vec!["YY".into()],
            overlay_unclassified_entities: 3,
            hatches_inspected: 5,
            hatches_skipped: 2,
            overlay_disjoint: false,
            origin_shift_suspected: None,
        },
        items: out.items,
    }
}

fn string(s: &SheetGridData, row: u32, col: u32) -> &str {
    match &s.cells[&(row, col)].value {
        CellValue::Text(t) => t,
        v => panic!("{} {row}/{col} {v:?}", s.name),
    }
}

#[test]
fn bilingual_zip_xml_scope_frozen_headers_rows_and_sorted_references() {
    use RuleStrength::*;
    let names = [
        "Summary & Coverage",
        "Coordination Checklist",
        "Statutory References",
    ];
    for lang in [En, Ko] {
        let mut r = report(lang);
        let tr = |en: &'static str, ko: &'static str| if lang == En { en } else { ko };
        let hydrant = r.items[0].citations[0].clone();
        r.items[1].citations.push(hydrant);
        for (strength, authority) in [
            (UserSpec, "Z"),
            (StandardSpec, "Y"),
            (DesignStandard, "X"),
            (Geometric, "W"),
            (Statute, "V"),
        ] {
            r.items[1].citations.push(Citation {
                authority,
                clause: "1",
                effective_date: "2026-01-01",
                strength,
            });
        }
        let bytes = coord_xlsx_bytes_with_lang(&r).unwrap();
        assert!(bytes.starts_with(b"PK\x03\x04"));
        // Parse worksheet XML from the ZIP with the shared OOXML reader, including shared strings.
        let wb = XlsxWorkbook::from_bytes(bytes, Default::default()).unwrap();
        assert_eq!(wb.sheet_names(), names);
        for s in &wb.view_meta().sheets {
            assert_eq!(s.freeze.map(|f| (f.rows, f.cols)), Some((1, 0)));
        }
        let [summary, items, refs] = names.map(|name| wb.read_sheet(name).unwrap());
        assert_eq!(string(&summary, 2, 2), r.scope_notice);
        for needle in [
            "Base.dwg", "M&E.dwg", "B1", "A1", "M2", "XX", "YY", "date?", "EV?", WATER, TABLE,
        ] {
            assert!(
                summary
                    .cells
                    .values()
                    .any(|c| matches!(&c.value,CellValue::Text(t) if t.contains(needle))),
                "{needle}"
            );
        }
        let summary_value = |label: &str| {
            let row = (2..=summary.max_row)
                .find(|&row| string(&summary, row, 1) == label)
                .unwrap();
            &summary.cells[&(row, 2)].value
        };
        for (label, n) in [
            (tr("Base Unclassified Entities", "기준 미분류 객체 수"), 8.),
            (tr("Hatches Inspected", "검토 해치"), 5.),
            (tr("Coordination Query", "협의 질의"), 1.),
        ] {
            assert_eq!(summary_value(label), &CellValue::Number(n));
        }
        for (s, col) in [(&items, 9), (&refs, 2)] {
            assert_eq!(string(s, 2, 1), tr("SCOPE", "범위 안내"));
            assert_eq!(string(s, 2, col), r.scope_notice);
            assert!(string(s, 2, col + 1).contains(tr("Rules run", "실행 규칙")));
        }
        assert_eq!((items.max_row, items.max_col), (4, 17));
        assert_eq!(string(&items, 1, 9), tr("Observed Fact", "관찰 사실"));
        assert_eq!(
            string(&items, 1, 12),
            tr("Consult Trades (Draft)", "협의 공종 (초안)")
        );
        assert_eq!(string(&items, 3, 9), r.items[0].fact);
        assert_eq!(string(&items, 4, 17), tr("Open", "미확인"));
        assert_eq!(items.cells[&(3, 5)].value, CellValue::Number(30.));
        for col in [5, 6, 14, 15, 16] {
            assert!(
                items
                    .cells
                    .get(&(4, col))
                    .is_none_or(|c| c.value == CellValue::Empty)
            );
        }
        assert_eq!((refs.max_row, refs.max_col), (9, 4));
        assert_eq!(string(&refs, 1, 4), tr("Strength", "근거 유형"));
        assert_eq!(string(&refs, 3, 1), "NFTC 102");
        assert_eq!(string(&refs, 3, 2), "2.4.2.1");
        assert_eq!(string(&refs, 3, 3), "2026-07-01");
        for (row, label) in (3..).zip([
            tr("Fire Safety Technical Code", "화재안전기술기준"),
            tr("Statute", "법령"),
            tr("Geometric", "기하 기준"),
            tr("Design Standard", "설계기준"),
            tr("Standard Specification", "표준시방서"),
            tr("User Specification", "사용자 시방"),
            tr("Notice", "고시"),
        ]) {
            assert_eq!(string(&refs, row, 4), label);
        }
    }
}

#[test]
fn no_findings_still_exports_scope_and_skips() {
    let mut r = report(En);
    r.items.clear();
    let wb = XlsxWorkbook::from_bytes(coord_xlsx_bytes_with_lang(&r).unwrap(), Default::default())
        .unwrap();
    assert_eq!(wb.read_sheet("Coordination Checklist").unwrap().max_row, 2);
    assert_eq!(wb.read_sheet("Statutory References").unwrap().max_row, 2);
    assert!(
        wb.read_sheet("Summary & Coverage")
            .unwrap()
            .cells
            .values()
            .any(|c| c.display.contains("date?"))
    );
}

fn selection(i: &CoordItem) -> SelectedCoordItem {
    SelectedCoordItem {
        id: i.id,
        fingerprint: i.fingerprint.clone(),
    }
}

#[test]
fn revcloud_opt_in_duplicates_missing_unknown_table_and_stale() {
    use RevcloudError::*;
    let r = report(Ko);
    let ops = |selected: &[SelectedCoordItem]| coord_revcloud_ops(&r, r.unit, selected, None, None);
    assert!(ops(&[]).unwrap().is_empty());
    assert!(serde_json::from_str::<SelectedCoordItem>(r#"{"id":1}"#).is_err());
    let first = &r.items[0];
    let s = selection(first);
    let stale = SelectedCoordItem {
        fingerprint: "old".into(),
        ..s.clone()
    };
    assert!(matches!(
        ops(std::slice::from_ref(&stale)),
        Err(Conflict(_))
    ));
    for bad in [
        selection(&r.items[1]),
        SelectedCoordItem {
            id: 900,
            ..s.clone()
        },
        SelectedCoordItem {
            fingerprint: String::new(),
            ..s.clone()
        },
        stale.clone(),
    ] {
        assert!(matches!(ops(&[s.clone(), bad]), Err(BadRequest(_))));
    }
    assert!(matches!(ops(&[stale, s.clone()]), Err(BadRequest(_))));
    let ops = ops(&[s.clone(), s]).unwrap();
    let [
        EditOp::AddRevcloud {
            points,
            layer,
            color,
            tag,
            text_height,
            arc_length: None,
            bulge: None,
        },
    ] = ops.as_slice()
    else {
        panic!()
    };
    assert_eq!(
        points,
        &[[29.75, 1.75], [30.25, 1.75], [30.25, 2.25], [29.75, 2.25]]
    );
    assert_eq!(layer, "A-COORD-MARK");
    assert_eq!(color.as_deref(), Some("aci:1"));
    assert_eq!(tag.as_deref(), Some("COORD-1"));
    assert_eq!(*text_height, Some(0.0025));
}

#[test]
fn revcloud_center_preserving_scale_conflicts_and_custom_style() {
    let mut r = report(En);
    let stale = selection(&r.items[0]);
    let item = &mut r.items[0];
    item.bbox = Some(item.bbox.unwrap().expand(1000.));
    item.fingerprint = compute_fingerprint(
        item.rule,
        item.source,
        &item.entities,
        item.point,
        item.bbox,
    );
    let current = selection(item);
    let ops = |s| coord_revcloud_ops(&r, Unit::Millimeters, &[s], Some("MARK"), Some("aci:4"));
    assert!(matches!(ops(stale), Err(RevcloudError::Conflict(_))));
    let result = ops(current).unwrap();
    let EditOp::AddRevcloud {
        points,
        layer,
        color,
        text_height,
        ..
    } = &result[0]
    else {
        panic!()
    };
    assert_eq!(points[0], [-1270., -1298.]);
    assert_eq!(layer, "MARK");
    assert_eq!(color.as_deref(), Some("aci:4"));
    assert_eq!(*text_height, Some(2.5));
}

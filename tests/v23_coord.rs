//! In-memory DXF reproductions of the v0.23 research reports, through the public modules.
use cad::{
    coord::{
        align::run_align,
        classify::{collect_sheet, suggest_layer_map},
        queries::run_queries,
        types::{CoordSource::*, FindingKind::*, LayerRole::*, *},
    },
    load::load_drawing_bytes,
    model::Drawing,
    report::ReportLang::{En, Ko},
    spatial::Point,
};
type Rect = [i32; 4];

fn line(layer: &str, [x, y, u, v]: Rect) -> String {
    format!("LINE\n8 {layer}\n10 {x}\n20 {y}\n11 {u}\n21 {v}")
}
fn vertices([x, y, u, v]: Rect) -> String {
    format!("10 {x}\n20 {y}\n10 {u}\n20 {y}\n10 {u}\n20 {v}\n10 {x}\n20 {v}")
}
fn rect(layer: &str, r: Rect) -> String {
    format!("LWPOLYLINE\n8 {layer}\n90 4\n70 1\n{}", vertices(r))
}
fn symbol(layer: &str, x: i32, y: i32) -> String {
    format!("CIRCLE\n8 {layer}\n10 {x}\n20 {y}\n40 10")
}
fn text(layer: &str, x: i32, y: i32, value: &str) -> String {
    format!("TEXT\n8 {layer}\n10 {x}\n20 {y}\n40 10\n1 {value}")
}
fn hatch(layer: &str, boxes: &[Rect]) -> String {
    let mut h = format!(
        "HATCH\n100 AcDbEntity\n8 {layer}\n100 AcDbHatch\n10 0\n20 0\n30 0\n210 0\n220 0\n230 1\n2 SOLID\n70 1\n71 0\n91 {}",
        boxes.len()
    );
    for r in boxes {
        h += &format!("\n92 3\n72 0\n73 1\n93 4\n{}\n97 0", vertices(*r))
    }
    h + "\n75 0\n76 1\n98 0"
}
fn drawing(entities: impl IntoIterator<Item = String>) -> Drawing {
    let mut body = String::from(
        "0 SECTION\n2 HEADER\n9 $ACADVER\n1 AC1027\n9 $INSUNITS\n70 4\n0 ENDSEC\n0 SECTION\n2 ENTITIES\n",
    );
    for (i, entity) in entities.into_iter().enumerate() {
        let (kind, data) = entity.split_once('\n').unwrap();
        body += &format!("0 {kind}\n5 {:X}\n{data}\n", 0x100 + i);
    }
    body += "0 ENDSEC\n0 EOF\n";
    load(&body)
}
fn load(body: &str) -> Drawing {
    let dxf: String = body
        .lines()
        .map(|line| {
            let (k, v) = line.trim().split_once(' ').unwrap();
            format!("{k}\r\n{v}\r\n")
        })
        .collect();
    load_drawing_bytes("plan.dxf", dxf.as_bytes(), None).unwrap()
}
fn sheet(entities: impl IntoIterator<Item = String>) -> CollectedSheet {
    collect_sheet(&drawing(entities), "plan.dxf", Base, 1., &[], true)
}
fn options() -> CoordOptions {
    CoordOptions {
        roles_confirmed: true,
        premises: ProjectPremises {
            overlay_same_floor_scale_aligned: Some(true),
            ..Default::default()
        },
        ..Default::default()
    }
}
fn query(n: usize, entities: impl IntoIterator<Item = String>) -> Vec<CoordItem> {
    let opts = CoordOptions {
        rules: vec![ALL_RULE_IDS[n - 1].into()],
        ..options()
    };
    let out = run_queries(&sheet(entities), None, &opts, Ko, true);
    for it in &out.items {
        assert_eq!(it.rule, ALL_RULE_IDS[n - 1]);
        assert!(
            !it.question.is_empty()
                && !it.fact.is_empty()
                && !it.consult_trades.is_empty()
                && !it.citations.is_empty()
        );
        assert_eq!(
            it.fingerprint,
            compute_fingerprint(it.rule, it.source, &it.entities, it.point, it.bbox)
        );
    }
    out.items
}

#[test]
fn layer_tokens_overrides_and_independent_text() {
    let cases = [
        ("S-GRID", Grid),
        ("S-FOOTING", Foundation),
        ("보일러", Unclassified),
        ("A-COLOR", Unclassified),
        ("M-TEXT", Ignore),
        ("S-COL", Column),
        ("S_BEAM", Beam),
        ("S.INSUL", Insul),
        ("A-WALL-INSU", Insul),
        ("보온단열", Insul),
        ("결로방지재", Insul),
        ("F-SPRK", FirePipe),
        ("F-SPKL", FirePipe),
        ("F-DUCT", FireDuct),
        ("A-FIRE-ZONE", FireZone),
        ("A-WALL-FIRE", FireWall),
        ("E-FIRE", ElecConduit),
        ("E-TRAY", ElecTray),
        ("A-WALL-RC", StructWall),
        ("S-SLAB", Slab),
        ("M-RISER", Riser),
        ("가스배관", GasPipe),
        ("G-GAS", GasPipe),
        ("GAS-METER", GasMeter),
        ("GAS-JOINT", GasJoint),
        ("WH-METER", ElecMeterSwitchgear),
        ("배전반", ElecPanel),
        ("EPS", ElecShaft),
        ("AD", Shaft),
        ("STAIR", Unclassified),
        ("ESCAPE-STAIR", EscapeStair),
        ("피난계단", EscapeStair),
        ("EV-CHARGER", EvCharger),
        ("EMERGENCY-ELEVATOR", EmergencyElevator),
        ("COMBUSTIBLE-STORAGE", CombustibleStorage),
        ("F-HYDRANT", Hydrant),
        ("HYDRANT-EXCLUDED", HydrantExcluded),
        ("A-FLOOR", FloorBoundary),
        ("A-ROOM", RoomBoundary),
        ("방화셔터", FireShutter),
        ("창고", Unclassified),
        ("문자", Ignore),
        ("FD", Unclassified),
        ("E/SW", ElecSwitch),
    ];
    let d = drawing(cases.map(|(name, _)| line(name, [0, 0, 1, 1])));
    let map = suggest_layer_map(&d);
    for (name, expected) in cases {
        let layer = map
            .iter()
            .find(|s| s.layer == name)
            .unwrap_or_else(|| panic!("{name}: {map:?}"));
        assert_eq!(layer.suggested_role, expected, "{name}");
        assert_eq!(layer.entity_count, 1)
    }
    let d = drawing([
        text("M-TEXT", 20, 10, "FD"),
        text("0", 5, 10, "욕실"),
        line("M-TEXT", [0, 0, 1, 1]),
        line("S-COL", [1, 0, 1, 3]),
    ]);
    let s = collect_sheet(
        &d,
        "overlay.dxf",
        Overlay,
        2.,
        &[LayerOverride {
            layer: "M-TEXT".into(),
            role: Ignore,
        }],
        false,
    );
    assert_eq!(s.texts.len(), 2);
    assert_eq!(s.texts[0].pos, Point::new(40., 20.));
    assert_eq!(s.texts[0].handle, "100");
    assert_eq!(s.texts[0].leaf_handle, "100");
    assert_eq!(s.shapes.len(), 1);
    assert_eq!(s.shapes[0].entity.role, Unclassified);
    assert_eq!(s.shapes[0].bbox.max_y, 6.);
    assert!(s.unclassified_layers.iter().any(|l| l == "S-COL"));
}

#[test]
fn s0_to_s4_fire_lines_include_t_junctions_walls_and_openings() {
    let outer = rect("F-ZONE", [0, 0, 5000, 5000]);
    assert!(query(7, [outer.clone()]).is_empty());
    assert!(query(7, [outer, line("F-ZONE", [2500, 0, 2500, 5000])]).is_empty());
    for stop in ["A-WALL", "S-WALL", "A-DOOR", "F-SHUTTER"] {
        let q = query(
            7,
            [
                line("F-ZONE", [0, 0, 1000, 0]),
                line(stop, [0, -10, 0, 10]),
                line(stop, [1000, -10, 1000, 10]),
            ],
        );
        assert!(q.is_empty(), "{stop}");
    }
    let open = line("F-ZONE", [0, 0, 1000, 0]);
    assert!(
        query(
            7,
            [
                open.clone(),
                line("F-ZONE", [1000, 0, 1000, 1000]),
                line("F-ZONE", [1000, 1000, 0, 1000]),
                line("A-DOOR", [0, 1000, 0, 0])
            ]
        )
        .is_empty()
    );
    let q = query(
        7,
        [
            open.clone(),
            open,
            line("F-ZONE", [1000, 0, 0, 0]),
            line("A-WALL-FIRE", [0, 0, 1000, 0]),
        ],
    );
    assert_eq!(q.len(), 2);
    assert_ne!(q[0].fingerprint, q[1].fingerprint);
    assert!(
        q.iter()
            .all(|it| it.kind == CoordinationQuery && it.citations[0].clause == "제46조①")
    );
}

fn zone() -> String {
    line("F-ZONE", [0, -1000, 0, 1000])
}
fn route(name: &str) -> String {
    line(name, [-500, 0, 500, 0])
}

#[test]
fn p0_p1_p2_p6_to_p11_crossing_scope_and_wording() {
    for svc in [
        "M-DUCT", "F-SPKL", "F-DUCT", "E-FIRE", "M-PIPE", "P-WATER", "G-GAS", "E-TRAY",
    ] {
        let q = query(6, [zone(), route(svc)]);
        assert_eq!(q.len(), 1, "{svc}");
        let it = &q[0];
        assert_eq!(it.kind, CoordinationQuery);
        assert_eq!(it.point, Some([0., 0.]));
        assert!(it.question.contains("품질인정서"));
        assert_eq!(it.question.contains("2년"), svc.ends_with("DUCT"));
        assert_eq!(it.citations[1].effective_date, "2025-09-19");
    }
    assert!(query(6, [zone(), route("M-TEXT")]).is_empty());
    let q = query(6, [symbol("M-RISER", 30, 40)]);
    assert_eq!(q.len(), 1);
    assert!(q[0].fact.contains("층간") && !q[0].question.contains("2년"));
    let q = query(
        6,
        [
            line("A-WALL-FIRE", [0, -10, 0, 10]),
            line("A-FIRE-ZONE", [100, -10, 100, 10]),
            route("M-PIPE"),
        ],
    );
    assert_eq!(q.len(), 2);
    assert_eq!(
        q.iter()
            .filter(|it| it.citations.iter().any(|c| c.clause == "제57조"))
            .count(),
        1
    );
    let q = query(6, [zone(), line("P-DRAIN", [-100, 0, 0, 0])]);
    assert!(q[0].fact.contains("관통 여부 확인 필요"));
}

#[test]
fn p3_to_p5_drain_and_door_tags_never_suppress_adjacent_services() {
    for tag in ["FD 100A", "FD   150A", "FSD-1", "FD-12", "FDOOR"] {
        let q = query(6, [zone(), route("M-DUCT"), text("M-TEXT", 0, 300, tag)]);
        assert_eq!(q.len(), 1);
        assert!(
            !q[0].fact.contains("표기") && !q[0].fact.contains("범례"),
            "{tag}"
        );
    }
    let q = query(6, [zone(), route("P-DRAIN"), text("0", 0, 300, "FD")]);
    assert!(q[0].fact.contains("범례"));
    let q = query(
        6,
        [
            zone(),
            route("M-DUCT"),
            line("P-DRAIN", [-500, 500, 500, 500]),
            text("A-TEXT", 0, 0, "DAMPER"),
            text("0", 0, 480, "방화충진"),
        ],
    );
    assert_eq!(q.len(), 2);
    assert!(q[0].fact.contains("댐퍼 표기") && !q[0].fact.contains("채움 표기"));
    assert!(q[1].fact.contains("채움 표기") && !q[1].fact.contains("댐퍼 표기"));
    let q = query(
        6,
        [
            rect("F-ZONE", [-300, -300, 300, 300]),
            route("F-DUCT"),
            text("0", 1000, 0, "FIRESTOP"),
        ],
    );
    assert_eq!(q.len(), 2);
    assert_eq!(q.iter().filter(|i| i.fact.contains("채움 표기")).count(), 1);
}

#[test]
fn elec_1_2_3_9_10_11_only_switches_and_grouped_outlets_in_smallest_room() {
    let bath = rect("A-ROOM", [0, 0, 2000, 2000]);
    let name = text("0", 500, 500, "욕실");
    assert!(query(8, [bath.clone(), name.clone()]).is_empty());
    for light in ["E-LIGHT", "E-FAN", "E-CONDUIT"] {
        assert!(query(8, [bath.clone(), name.clone(), symbol(light, 600, 600)]).is_empty());
    }
    for outline in ["0", "A-FLOOR", "A-WALL"] {
        let outer = rect(outline, [0, 0, 20000, 20000]);
        let far = symbol("E-OUTLET", 18000, 18000);
        assert!(
            query(
                8,
                [
                    outer.clone(),
                    bath.clone(),
                    name.clone(),
                    far.clone(),
                    line("E-WIRE", [18000, 100, 18000, 1000])
                ]
            )
            .is_empty()
        );
        if outline != "A-WALL" {
            let s = sheet([outer, name.clone(), far]);
            let out = run_queries(&s, None, &options(), En, true);
            assert!(out.items.is_empty());
            assert!(
                out.skipped_no_geometry
                    .iter()
                    .any(|r| r.rule == ALL_RULE_IDS[7] && r.reason.contains("room boundary"))
            );
        }
    }
    for label in [
        "욕실",
        "샤워실",
        "BATH",
        "SHOWER",
        "TOILET",
        "WC",
        "RESTROOM",
        "화장실",
    ] {
        let room = sheet([
            rect("A-ROOM", [0, 0, 10000, 10000]),
            text("A-TEXT", 50, 50, label),
            text("0", 55, 55, label),
            symbol("E-LIGHT", 200, 400),
            symbol("E-SWITCH", 5500, 6000),
            symbol("E-OUTLET", 600, 600),
            symbol("E-OUTLET", 800, 800),
        ]);
        let q = run_queries(&room, None, &options(), Ko, true);
        let bath = matches!(label, "욕실" | "샤워실" | "BATH" | "SHOWER");
        assert_eq!(q.items.len(), 1 + usize::from(bath), "{label}");
        let outlet = q.items.last().unwrap();
        assert_eq!(outlet.kind, CoordinationQuery);
        assert_eq!(outlet.hit_count, 2);
        for s in ["15mA", "0.03s", "3kVA", "접지극", "방적형", "부착 콘센트"] {
            assert!(outlet.question.contains(s))
        }
        if bath {
            assert_eq!(q.items[0].kind, PremiseThreshold);
            assert!(q.items[0].question.contains("소세력"));
            assert_eq!(q.items[0].citations[0].clause, "234.6의 4");
            let out = run_queries(&room, None, &CoordOptions::default(), En, true);
            assert_eq!(out.items[0].kind, CoordinationQuery);
            assert!(out.items[0].missing_info[0].contains("Layer roles"));
            assert!(out.items[0].question.contains("low-power"));
        }
    }
}

#[test]
fn elec_4_5_6_12_direct_intersections_and_electrical_room() {
    for distance in [250, 310] {
        assert!(
            query(
                8,
                [
                    route("E-CONDUIT"),
                    line("P-WATER", [-500, distance, 500, distance])
                ]
            )
            .is_empty()
        );
    }
    for pipe in ["P-DRAIN", "가스배관"] {
        let q = query(8, [route("E-TRAY"), line(pipe, [0, -10, 0, 10])]);
        assert_eq!(q.len(), 1);
        assert!(q[0].question.contains("비접촉"));
        assert_eq!(q[0].citations[0].effective_date, "2026-01-05");
    }
    let q = query(
        8,
        [rect("전기실", [-100, -100, 100, 100]), route("P-DRAIN")],
    );
    assert_eq!(q.len(), 1);
    assert_eq!(q[0].citations[0].authority, "KDS 32 10 11");
    assert!(q[0].question.contains("성능"));
}

#[test]
fn elec_7_8_only_the_three_specified_gas_pairs() {
    for (gas, target, limit) in [
        ("GAS-METER", "SWITCHGEAR", 600),
        ("GAS-JOINT", "WH-METER", 600),
        ("가스계량기", "콘센트", 300),
        ("GAS-METER", "E-SW", 300),
        ("GAS-JOINT", "E-SWITCH", 150),
        ("GAS-JOINT", "E-OUTLET", 150),
    ] {
        for distance in [limit - 100, limit - 1, limit, limit + 1] {
            let q = query(8, [symbol(gas, 0, 0), symbol(target, distance, 0)]);
            assert_eq!(
                q.len(),
                usize::from(distance < limit),
                "{gas} {target} {distance}"
            );
            if let Some(it) = q.first() {
                assert!(it.question.contains("용접"));
                assert_eq!(it.kind, CoordinationQuery);
                assert!(it.fact.contains(&format!("< {limit} mm")));
            }
        }
    }
    for (g, e) in [
        ("GAS-METER", "E-PANEL"),
        ("GAS-JOINT", "분전반"),
        ("가스배관", "배전반"),
        ("G-GAS", "WH-METER"),
    ] {
        assert!(query(8, [symbol(g, 0, 0), symbol(e, 500, 0)]).is_empty())
    }
}

#[test]
fn insulation_open_closed_hatch_small_large_and_intervening_geometry() {
    for gap in [1, 40, 500, 2000] {
        let a = [0, 0, 500, 100];
        let b = [500 + gap, 0, 1000 + gap, 100];
        for runs in [
            [rect("A-INSUL", a), rect("A-INSUL", b)],
            [hatch("S-INSUL", &[a]), hatch("S-INSUL", &[b])],
            [
                line("보온단열", [0, 0, 500, 0]),
                line("보온단열", [1000 + gap, 0, 500 + gap, 0]),
            ],
        ] {
            let q = query(9, runs);
            assert_eq!(q.len(), 1);
            assert!(q[0].fact.contains(&format!("{gap} mm")));
            assert_eq!(q[0].citations[1].strength, RuleStrength::StandardSpec);
        }
    }
    let a = line("A-WALL-INSU", [0, 0, 500, 0]);
    let b = line("A-WALL-INSU", [700, 0, 1000, 0]);
    for (layer, term) in [
        ("S-SLAB", "슬래브"),
        ("A-DOOR", "문"),
        ("S-COL", "기둥"),
        ("S-WALL", "구조벽"),
        ("0", "미확인 개입 형상(0)"),
    ] {
        let q = query(
            9,
            [a.clone(), b.clone(), rect(layer, [500, -100, 700, 100])],
        );
        assert!(q[0].fact.contains(term), "{layer}: {:?}", q[0]);
    }
    for other in [
        line("A-WALL-INSU", [700, 300, 1000, 300]),
        line("S-INSUL", [700, 0, 1000, 0]),
        line("A-WALL-INSU", [500, 0, 1000, 0]),
    ] {
        assert!(query(9, [a.clone(), other]).is_empty())
    }
    assert_eq!(
        query(9, [a, b, line("A-WALL-INSU", [1400, 0, 1600, 0])]).len(),
        2
    );
    let out = run_queries(&sheet([route("A-WALL")]), None, &options(), Ko, true);
    assert!(
        out.skipped_no_geometry
            .iter()
            .any(|s| s.rule == ALL_RULE_IDS[8])
    );
    assert!(!out.rules_run.contains(&ALL_RULE_IDS[8]));
}

#[test]
fn nested_minsert_anchors_text_and_layer_zero_window() {
    let d = load(
        "0 SECTION
2 HEADER
9 $ACADVER
1 AC1027
0 ENDSEC
0 SECTION
2 TABLES
0 TABLE
2 BLOCK_RECORD
5 1
70 2
0 BLOCK_RECORD
5 30
2 WINDOW
340 0
0 BLOCK_RECORD
5 31
2 GROUP
340 0
0 ENDTAB
0 ENDSEC
0 SECTION
2 BLOCKS
0 BLOCK
8 0
2 WINDOW
70 0
10 10
20 0
0 LINE
5 B1
8 0
10 10
20 -10
11 10
21 10
0 TEXT
5 B2
8 M-TEXT
10 10
20 0
40 10
1 WC
0 ENDBLK
8 0
0 BLOCK
8 0
2 GROUP
70 0
10 0
20 0
0 INSERT
5 B3
8 0
2 WINDOW
10 50
20 0
0 ENDBLK
8 0
0 ENDSEC
0 SECTION
2 ENTITIES
0 LINE
5 101
8 A-INSUL
10 0
20 0
11 500
21 0
0 LINE
5 102
8 A-INSUL
10 1600
20 0
11 2100
21 0
0 INSERT
5 103
8 0
2 GROUP
10 1000
20 0
0 INSERT
5 104
8 E-OUTLET
2 GROUP
10 50
20 200
70 2
71 1
44 500
0 ENDSEC
0 EOF",
    );
    let s = collect_sheet(&d, "blocks.dxf", Base, 1., &[], true);
    assert_eq!(s.blocks.len(), 6);
    assert_eq!(s.blocks[1].block_name, "WINDOW");
    assert_eq!(s.blocks[1].anchor, Point::new(1050., 0.));
    assert_eq!(s.texts[0].handle, "103");
    assert_eq!(s.texts[0].leaf_handle, "B2");
    assert_eq!(s.texts[0].instance_path, vec![(0x103, 0, 0), (0xB3, 0, 0)]);
    let anchors: Vec<_> = s
        .shapes
        .iter()
        .filter(|s| s.entity.role == ElecOutlet)
        .collect();
    assert_eq!(anchors.len(), 2);
    assert!(anchors.iter().all(|s| s.is_block_anchor));
    assert_eq!(anchors[1].points[0], Point::new(550., 200.));
    let q = run_queries(&s, None, &options(), Ko, true);
    assert!(q.items[0].fact.contains("창호"), "{:?}", q.items);
    assert!(!q.items[0].fact.contains("미확인"));
}

#[test]
fn column_beam_and_structural_wall_have_distinct_questions() {
    let mut opts = options();
    let s = sheet([
        rect("S-COL", [-200, -100, 0, 100]),
        rect("S-BEAM", [100, -100, 200, 100]),
        route("M-DUCT"),
        line("A-WALL-RC", [300, 100, 300, -100]),
    ]);
    let a = run_align(&s, None, &opts, Ko);
    assert_eq!(a.items.len(), 1);
    assert_eq!(a.items[0].kind, ConfirmedOverlap);
    assert_eq!(a.items[0].citations[0].effective_date, "2026-08-24");
    assert_eq!(
        a.items[0].fingerprint,
        compute_fingerprint(
            a.items[0].rule,
            Base,
            &a.items[0].entities,
            a.items[0].point,
            a.items[0].bbox
        )
    );
    let q = run_queries(&s, None, &opts, Ko, true);
    assert_eq!(q.items.len(), 2);
    assert!(q.items.iter().all(|i| i.kind == CoordinationQuery));
    assert_eq!(
        q.items[0].missing_info,
        ["보춤", "층고", "유효 천장고", "설비 레벨", "단열 두께"]
    );
    assert_eq!(q.items[1].citations[1].clause, "제43조①");
    opts.premises.plenum = PlenumPremises {
        floor_height_mm: Some(3000.),
        beam_depth_mm: Some(500.),
        duct_height_mm: Some(300.),
        ceiling_height_mm: None,
    };
    assert!(
        !run_queries(&s, None, &opts, En, true).items[0]
            .fact
            .contains("estimated_plenum")
    );
    opts.premises.plenum.ceiling_height_mm = Some(2100.);
    let en = run_queries(&s, None, &opts, En, true);
    assert!(
        en.items[0]
            .fact
            .contains("estimated_plenum_margin_mm = 100")
    );
    assert!(en.items[0].question.contains("ceiling"));
    assert_eq!(q.items[0].fingerprint, en.items[0].fingerprint);
    opts.roles_confirmed = false;
    let a = run_align(&s, None, &opts, Ko);
    assert_eq!(a.items[0].kind, CoordinationQuery);
    assert!(a.items[0].missing_info[0].contains("레이어 역할 미확인"));
    assert_eq!(
        query(5, [rect("S-WALL", [-1000, -20, 1000, 20]), route("M-PIPE")]).len(),
        1
    );
    for l in ["S-GRID", "S-FOOTING", "보일러", "A-COLOR"] {
        let s = sheet([rect(l, [-50, -50, 50, 50]), route("M-DUCT")]);
        assert!(run_align(&s, None, &options(), En).items.is_empty());
        assert!(run_queries(&s, None, &options(), En, true).items.is_empty());
    }
}

#[test]
fn hatch_holes_and_real_electrical_routes() {
    let d = drawing([
        hatch("S-COL", &[[-200, -200, 200, 200], [-50, -50, 50, 50]]),
        hatch("UNKNOWN", &[[0, 0, 100, 100]]),
        line("M-PIPE", [-25, 0, 25, 0]),
        route("E-TRAY"),
        route("F-SPRK"),
        route("소화배관"),
        route("E-CONDUIT"),
    ]);
    assert_eq!(
        suggest_layer_map(&d)
            .iter()
            .find(|s| s.layer == "S-COL")
            .unwrap()
            .hatch_count,
        1
    );
    let s = collect_sheet(&d, "plan.dxf", Base, 1., &[], true);
    assert_eq!((s.hatches_inspected, s.hatches_skipped), (1, 1));
    assert_eq!(s.shapes[0].holes.len(), 1);
    assert!(s.shapes[0].closed && s.shapes[0].from_hatch);
    let mut opts = options();
    let a = run_align(&s, None, &opts, En);
    assert_eq!(a.items.len(), 4);
    assert_eq!(
        a.items
            .iter()
            .filter(|it| it.kind == ConfirmedOverlap)
            .count(),
        3
    );
    assert_eq!(a.items[0].citations[1].strength, RuleStrength::Geometric);
    assert!(a.items[3].missing_info[0].contains("wiring route"));
    opts.premises.services_real_route_confirmed = Some(true);
    assert!(
        run_align(&s, None, &opts, En)
            .items
            .iter()
            .all(|it| it.kind == ConfirmedOverlap)
    );
}

#[test]
fn riser_needs_through_floor_confirmation_and_member_outline() {
    let mut opts = options();
    let s = sheet([
        symbol("입상관", 0, 0),
        rect("S-BEAM", [-200, -100, 200, 100]),
        route("S-BEAM"),
    ]);
    let a = run_align(&s, None, &opts, En);
    assert_eq!(a.items.len(), 2);
    assert!(a.items.iter().all(|it| it.kind == CoordinationQuery));
    opts.premises.risers_through_floor_confirmed = Some(true);
    let a = run_align(&s, None, &opts, En);
    assert_eq!(a.items[0].kind, ConfirmedOverlap);
    assert_eq!(a.items[1].kind, CoordinationQuery);
    assert!(a.items[1].missing_info[0].contains("Beam width"));
    assert_eq!(a.items[1].citations[0].effective_date, "2026-07-08");
}

fn overlay(entities: impl IntoIterator<Item = String>) -> CollectedSheet {
    collect_sheet(&drawing(entities), "overlay.dxf", Overlay, 1., &[], true)
}
fn columns(dx: &[i32]) -> Vec<String> {
    dx.iter()
        .enumerate()
        .map(|(i, offset)| {
            let x = i as i32 * 2000 + offset;
            rect("S-COL", [x, -100, x + 200, 100])
        })
        .collect()
}

#[test]
fn arch_structure_offset_size_and_greedy_unmatched_members() {
    let base = sheet(columns(&[0, 0, 0, 0]));
    let other = overlay([
        rect("A-COL", [300, -100, 500, 100]),
        rect("A-COL", [1950, -100, 2250, 100]),
        rect("A-COL", [4000, -100, 4200, 100]),
        rect("A-COL", [4300, -100, 4500, 100]),
    ]);
    let a = run_align(&base, Some(&other), &options(), En);
    assert_eq!(a.items.len(), 4);
    assert!(a.items.iter().all(|it| it.kind == AlignmentMismatch
        && it.source == Cross
        && it.citations[0].effective_date == "2026-11-30"));
    for msg in ["300.00", "100.00", "in base", "in overlay"] {
        assert!(a.items.iter().any(|it| it.fact.contains(msg)), "{msg}");
    }
}

#[test]
fn shift_at_sixty_percent_holds_cross_only_even_with_column_rule_disabled() {
    let mut base = columns(&[0; 10]);
    base.push(route("E-TRAY"));
    base.push(rect("EPS", [0, 0, 200, 200]));
    let base = sheet(base);
    for shifted in [3, 5, 6, 10] {
        let mut offsets = [0; 10];
        offsets[..shifted].fill(300);
        let mut other = columns(&offsets);
        other.push(rect("EPS", [300, 0, 500, 200]));
        let other = overlay(other);
        let a = run_align(&base, Some(&other), &options(), En);
        assert_eq!(a.items.iter().filter(|it| it.source == Base).count(), 1);
        if shifted < 6 {
            assert!(a.origin_shift_suspected.is_none());
            assert_eq!(
                a.items
                    .iter()
                    .filter(|it| it.rule == ALL_RULE_IDS[0])
                    .count(),
                shifted
            );
            assert!(
                a.items
                    .iter()
                    .any(|it| it.rule == ALL_RULE_IDS[1] && it.source == Cross)
            );
        } else {
            let suspect = a.origin_shift_suspected.unwrap();
            assert_eq!((suspect.matched_pairs, suspect.total_pairs), (shifted, 10));
            assert_eq!(suspect.dx, 300.);
            assert_eq!(suspect.residual_max, 0.);
            assert!(a.items.iter().all(|it| it.source != Cross));
            let opts = CoordOptions {
                rules: vec![ALL_RULE_IDS[2].into()],
                ..options()
            };
            let a = run_align(&base, Some(&other), &opts, En);
            assert!(a.origin_shift_suspected.is_some());
            assert_eq!(a.rules_run, vec![ALL_RULE_IDS[2]]);
            assert_eq!(a.items.len(), 1);
        }
    }
    let base = sheet(columns(&[0; 3]));
    let a = run_align(
        &base,
        Some(&overlay(columns(&[275, 300, 325]))),
        &options(),
        En,
    );
    assert_eq!(a.origin_shift_suspected.unwrap().residual_max, 25.);
    let a = run_align(&base, Some(&overlay(columns(&[300, 300]))), &options(), En);
    assert!(a.origin_shift_suspected.is_none());
}

#[test]
fn only_shaft_floor_to_floor_can_bypass_alignment_confirmation() {
    let base = sheet([
        rect("EPS", [0, 0, 100, 100]),
        rect("S-COL", [0, 0, 100, 100]),
        rect("A-ROOM", [0, 0, 2000, 2000]),
        text("0", 100, 100, "BATH"),
    ]);
    let other = overlay([
        rect("EPS", [300, 0, 400, 100]),
        rect("S-COL", [300, 0, 400, 100]),
        route("M-DUCT"),
        symbol("E-SWITCH", 500, 800),
    ]);
    let mut opts = options();
    opts.premises.overlay_same_floor_scale_aligned = None;
    let a = run_align(&base, Some(&other), &opts, En);
    assert_eq!(a.items.iter().filter(|it| it.source == Cross).count(), 3);
    assert!(
        a.items
            .iter()
            .filter(|it| it.source == Cross)
            .all(|it| it.kind == CoordinationQuery && it.missing_info[0].contains("alignment"))
    );
    opts.premises.shaft_floor_to_floor = Some(true);
    let a = run_align(&base, Some(&other), &opts, En);
    let shaft = a
        .items
        .iter()
        .find(|it| it.rule == ALL_RULE_IDS[1])
        .unwrap();
    assert_eq!(shaft.kind, AlignmentMismatch);
    assert_eq!(shaft.citations[1].strength, RuleStrength::DesignStandard);
    assert_eq!(
        a.items
            .iter()
            .filter(|it| it.kind == AlignmentMismatch)
            .count(),
        1
    );
    let q = run_queries(&base, Some(&other), &opts, En, true);
    assert_eq!(q.items[0].kind, CoordinationQuery);
    assert_eq!(q.items[0].source, Cross);
    assert!(
        run_queries(&base, Some(&other), &opts, En, false)
            .items
            .is_empty()
    );
    opts.premises.overlay_same_floor_scale_aligned = Some(true);
    assert_eq!(
        run_queries(&base, Some(&other), &opts, En, true).items[0].kind,
        PremiseThreshold
    );
}

#[test]
fn geometry_absence_is_explicit_and_rule_filters_apply() {
    let s = sheet([text("0", 50, 50, "NOTE")]);
    let a = run_align(&s, None, &options(), En);
    let b = run_queries(&s, None, &options(), En, true);
    assert!(a.rules_run.is_empty() && b.rules_run.is_empty());
    assert_eq!(a.skipped_no_geometry.len(), 4);
    assert_eq!(b.skipped_no_geometry.len(), 5);
    assert!(
        b.skipped_no_geometry
            .iter()
            .all(|r| r.reason.contains("geometry"))
    );
}

#[test]
fn shifts_ignore_unmoved_columns_and_allow_a_shared_center_between_observations() {
    let s = sheet(columns(&[0; 5]));
    let a = run_align(
        &s,
        Some(&overlay(columns(&[21, 0, 0, 0, 0]))),
        &options(),
        En,
    );
    assert!(a.origin_shift_suspected.is_none());
    assert_eq!(a.items.len(), 1);
    let a = run_align(
        &s,
        Some(&overlay(columns(&[275, 325, 325, 0, 0]))),
        &options(),
        En,
    );
    let suspect = a.origin_shift_suspected.unwrap();
    assert_eq!(suspect.dx, 300.);
    assert_eq!(suspect.matched_pairs, 3);
    assert_eq!(suspect.residual_max, 25.);
}

#[test]
fn overlapping_collinear_fire_segments_keep_outer_ends_only() {
    let q = query(
        7,
        [
            zone(),
            line("F-ZONE", [0, -1000, 0, 500]),
            line("F-ZONE", [0, 0, 0, 1500]),
        ],
    );
    let points: Vec<_> = q.iter().map(|it| it.point.unwrap()).collect();
    assert_eq!(points, [[0., -1000.], [0., 1500.]]);
}

#[test]
fn wet_label_from_another_sheet_requires_alignment_even_with_local_switch() {
    let base = sheet([
        rect("A-ROOM", [0, 0, 1000, 1000]),
        symbol("E-SWITCH", 100, 100),
    ]);
    let other = overlay([text("A-TEXT", 200, 200, "SHOWER")]);
    let mut opts = options();
    opts.premises.overlay_same_floor_scale_aligned = Some(false);
    let q = run_queries(&base, Some(&other), &opts, En, true);
    assert_eq!(q.items.len(), 1);
    assert_eq!(q.items[0].source, Cross);
    assert_eq!(q.items[0].kind, CoordinationQuery);
    assert!(q.items[0].missing_info[0].contains("alignment"));
    assert!(
        run_queries(&base, Some(&other), &opts, En, false)
            .items
            .is_empty()
    );
}

#[test]
fn explicit_role_and_scaled_coordinates_control_overlay_overlap() {
    let base = sheet([rect("S-COL", [1000, 1000, 1200, 1200])]);
    let d = drawing([line("NOTES", [90, 110, 130, 110])]);
    let s = collect_sheet(
        &d,
        "services.dxf",
        Overlay,
        10.,
        &[LayerOverride {
            layer: "NOTES".into(),
            role: MechPipe,
        }],
        false,
    );
    let a = run_align(&base, Some(&s), &options(), En);
    assert_eq!(a.items.len(), 1);
    assert_eq!(a.items[0].kind, ConfirmedOverlap);
    assert_eq!(a.items[0].source, Cross);
    assert_eq!(a.items[0].entities[0].role, MechPipe);
}

#[test]
fn insulation_snaps_only_floating_point_noise() {
    for (start, count) in [("500.0005", 0), ("500.01", 1), ("500.5", 1)] {
        let second = format!("LINE\n8 A-INSUL\n10 {start}\n20 0\n11 800\n21 0");
        assert_eq!(
            query(9, [line("A-INSUL", [0, 0, 500, 0]), second]).len(),
            count
        );
    }
}

#[test]
fn run_coord_enforces_global_downgrades_origin_holdback_and_bounded_paging() {
    use cad::coord::{
        CoordOptions, CoordSource, FindingKind, SelectedCoordItem, coord_revcloud_ops,
        coord_xlsx_bytes_with_lang, page_coord_layers, page_coord_run, run_coord,
        suggest_layer_map,
    };

    // 1. Single drawing: unconfirmed roles downgrade Tier A to CoordinationQuery; confirmed roles keep Tier A.
    let plan = drawing([
        rect("S-COL", [0, 0, 400, 400]),
        line("M-DUCT", [-200, 200, 600, 200]),
    ]);
    let unconfirmed = CoordOptions {
        rules: vec!["service-column-overlap".into()],
        ..Default::default()
    };
    let r_unconf = run_coord(&plan, "plan.dxf", None, &unconfirmed, Ko).unwrap();
    assert_eq!(r_unconf.items.len(), 1);
    assert_eq!(r_unconf.items[0].id, 1);
    assert_eq!(r_unconf.items[0].kind, FindingKind::CoordinationQuery);
    assert!(
        r_unconf.items[0]
            .missing_info
            .iter()
            .any(|m| m.contains("미확인"))
    );

    let mut confirmed = unconfirmed.clone();
    confirmed.roles_confirmed = true;
    let r_conf = run_coord(&plan, "plan.dxf", None, &confirmed, Ko).unwrap();
    assert_eq!(r_conf.items.len(), 1);
    assert_eq!(r_conf.items[0].kind, FindingKind::ConfirmedOverlap);
    assert_eq!(r_conf.items[0].fingerprint.len(), 64);

    // End-to-end XLSX & selected Revcloud round-trip
    let xlsx = coord_xlsx_bytes_with_lang(&r_conf).unwrap();
    assert!(xlsx.starts_with(b"PK\x03\x04"));
    let ops = coord_revcloud_ops(
        &r_conf,
        r_conf.unit,
        &[SelectedCoordItem {
            id: 1,
            fingerprint: r_conf.items[0].fingerprint.clone(),
        }],
        None,
        None,
    )
    .unwrap();
    assert_eq!(ops.len(), 1);

    // 2. Two drawings: unconfirmed overlay alignment downgrades Cross Tier A, EXCEPT Rule 2 with shaft_floor_to_floor.
    let base_ov = drawing([
        rect("S-COL", [0, 0, 400, 400]),
        rect("A-SHAFT", [5000, 0, 6000, 1000]),
    ]);
    let ov_diff = drawing([
        rect("S-COL", [200, 0, 600, 400]),
        rect("A-SHAFT", [5200, 0, 6200, 1000]),
    ]);
    let mut f2f = CoordOptions {
        roles_confirmed: true,
        rules: vec![
            "arch-struct-column-diff".into(),
            "shaft-alignment-diff".into(),
        ],
        ..Default::default()
    };
    f2f.premises.shaft_floor_to_floor = Some(true);
    let r_f2f = run_coord(
        &base_ov,
        "arch.dxf",
        Some((&ov_diff, "struct.dxf")),
        &f2f,
        En,
    )
    .unwrap();
    let col_item = r_f2f
        .items
        .iter()
        .find(|i| i.rule == "arch-struct-column-diff")
        .unwrap();
    let shaft_item = r_f2f
        .items
        .iter()
        .find(|i| i.rule == "shaft-alignment-diff")
        .unwrap();
    assert_eq!(col_item.source, CoordSource::Cross);
    assert_eq!(col_item.kind, FindingKind::CoordinationQuery);
    assert_eq!(shaft_item.source, CoordSource::Cross);
    assert_eq!(shaft_item.kind, FindingKind::AlignmentMismatch);

    // 3. 1,200 unclassified layers stay well below 18k BYOK / 24k MCP byte caps when paged!
    let mut big_entities = Vec::with_capacity(1200);
    for i in 0..1200 {
        let layer = format!("CUSTOM_UNCLASSIFIED_LAYER_{i:04}_DATA");
        big_entities.push(line(&layer, [i * 10, 0, i * 10 + 5, 0]));
    }
    let big = drawing(big_entities);
    let r_big = run_coord(&big, "big.dxf", None, &CoordOptions::default(), En).unwrap();
    assert!(r_big.coverage.base_unclassified_layers.len() >= 1200);
    let paged_run = page_coord_run(&r_big, 0, None, 18_000);
    let run_json = serde_json::to_vec(&paged_run).unwrap();
    assert!(
        run_json.len() < 18_000,
        "paged run JSON was {} bytes",
        run_json.len()
    );
    assert_eq!(
        paged_run.coverage.base_unclassified_layer_count,
        r_big.coverage.base_unclassified_layers.len()
    );

    let suggestions = suggest_layer_map(&big);
    let paged_layers = page_coord_layers(&suggestions, &[], 0, None, 18_000);
    let layers_json = serde_json::to_vec(&paged_layers).unwrap();
    assert!(
        layers_json.len() <= 18_000,
        "paged layers JSON was {} bytes",
        layers_json.len()
    );
    assert!(paged_layers.next_offset.is_some());
}

use cad_wasm::WasmEngine;
use serde_json::{Value, json};

fn drawing(extra: usize) -> Vec<u8> {
    let mut dxf = String::from(
        "0 SECTION\n2 HEADER\n9 $ACADVER\n1 AC1027\n9 $INSUNITS\n70 4\n0 ENDSEC\n0 SECTION\n2 ENTITIES\n\
        0 LWPOLYLINE\n5 100\n100 AcDbEntity\n8 S-COL\n100 AcDbPolyline\n90 4\n70 1\n10 -100\n20 -100\n10 100\n20 -100\n10 100\n20 100\n10 -100\n20 100\n\
        0 LINE\n5 101\n100 AcDbEntity\n8 M-DUCT\n100 AcDbLine\n10 0\n20 0\n11 50\n21 0\n",
    );
    for i in 0..extra {
        dxf += &format!(
            "0 LINE\n5 {:X}\n8 ZZ-{i:04}\n10 0\n20 20\n11 50\n21 20\n",
            i + 0x200
        );
    }
    dxf += "0 ENDSEC\n0 EOF\n";
    dxf.lines()
        .flat_map(|line| {
            let (k, v) = line.split_once(' ').unwrap();
            format!("{k}\r\n{v}\r\n").into_bytes()
        })
        .collect()
}

fn selection(item: &Value) -> Value {
    json!({"id":item["id"], "fingerprint":item["fingerprint"]})
}

fn table_options() -> Value {
    json!({"rules":["insul-table3-check"],"premises":{"energy_region":"jungbu1","insulation_checks":[{
        "label":"Wall", "assembly":"exterior_wall", "exposure":"direct", "residential_apt":true,
        "grade":"ga", "thickness_mm":10
    }]}})
}

fn parse(raw: String) -> Value {
    serde_json::from_str(&raw).unwrap()
}

#[test]
fn coord_layers_run_and_workbook() {
    let mut engine = WasmEngine::new();
    engine.open_file("plan.dxf", &drawing(1200)).unwrap();
    engine.open_file("other.dxf", &drawing(0)).unwrap();
    let tab = Some("t1");
    let mut oversized = table_options();
    oversized["premises"]["insulation_checks"][0]["label"] = json!("W".repeat(18_000));
    let rejected = engine
        .coord_paged_json(
            tab,
            &json!({"options":oversized}).to_string(),
            None,
            0,
            None,
            18_000,
        )
        .unwrap_err();
    assert_eq!(rejected.status, 400);
    assert!(rejected.message.contains("18000"));
    let layers = parse(engine.coord_layers_json(tab, Some("t2")).unwrap());
    assert!(layers["base"].as_array().unwrap().len() >= 1200);
    assert!(!layers["overlay"].as_array().unwrap().is_empty());
    let page = engine
        .coord_layers_paged_json(tab, Some("t2"), 0, None, 18_000)
        .unwrap();
    assert!(page.len() < 18_000);
    assert!(parse(page)["next_offset"].as_u64().unwrap() > 0);
    let body = r#"{"overlay_tab":"t2","options":{"roles_confirmed":true}}"#;
    let report = parse(engine.coord_json(tab, body, Some("en")).unwrap());
    assert_eq!(report["overlay_file"], "other.dxf");
    assert_eq!(report["lang"], "en");
    let page = engine
        .coord_paged_json(tab, body, Some("en"), 0, Some(1), 18_000)
        .unwrap();
    assert!(page.len() < 18_000);
    let page = parse(page);
    assert_eq!(page["items"][0], report["items"][0]);
    assert_eq!(page["next_offset"], 1);
    assert!(
        page["coverage"]["base_unclassified_layer_count"]
            .as_u64()
            .unwrap()
            >= 1200
    );
    for input in [" ", body] {
        assert!(
            engine
                .export_coord_xlsx(tab, input, Some("ko"))
                .unwrap()
                .starts_with(b"PK")
        );
    }
    assert_eq!(
        engine
            .coord_layers_json(tab, Some("gone"))
            .unwrap_err()
            .status,
        404
    );
    for (raw, status) in [
        (r#"{"overlay_tab":"gone"}"#, 404),
        (r#"{"wrong":true}"#, 400),
    ] {
        assert_eq!(
            engine.coord_json(tab, raw, None).unwrap_err().status,
            status
        );
        assert_eq!(
            engine.export_coord_xlsx(tab, raw, None).unwrap_err().status,
            status
        );
    }
    engine
        .open_diff("a.dxf", &drawing(0), "b.dxf", &drawing(0))
        .unwrap();
    assert_eq!(
        engine
            .coord_layers_json(tab, Some("t3"))
            .unwrap_err()
            .status,
        400
    );
    assert_eq!(
        engine
            .coord_json(Some("t3"), "{}", None)
            .unwrap_err()
            .status,
        400
    );
}

#[test]
fn clouds_verify_geometry_and_preserve_history() {
    let mut e = WasmEngine::new();
    e.open_file("plan.dxf", &drawing(0)).unwrap();
    let report = |e: &WasmEngine| parse(e.coord_json(None, "{}", None).unwrap());
    let old = report(&e)["items"][0].clone();
    assert_eq!(old["point"], json!([0.0, 0.0]));
    let request = json!({"selected":[selection(&old)]}).to_string();
    assert_eq!(
        e.coord_revclouds(None, Some("Paper"), &request, None)
            .unwrap_err()
            .status,
        400
    );
    let options = table_options();
    let table = parse(
        e.coord_json(None, &json!({"options":options}).to_string(), None)
            .unwrap(),
    );
    let item = &table["items"][0];
    assert!(item["id"].is_number() && item["bbox"].is_null());
    for bad in [
        json!({}),
        json!({"selected":[{"id":1}]}),
        json!({"selected":[{"id":42,"fingerprint":"no"}]}),
        json!({"options":options,"selected":[selection(item)]}),
    ] {
        assert_eq!(
            e.coord_revclouds(None, None, &bad.to_string(), None)
                .unwrap_err()
                .status,
            400
        );
    }
    let scale = json!({"ops":[{"op":"scale","handles":["100"],"cx":0,"cy":0,"factor":2}]});
    e.edit_json(None, None, &scale.to_string()).unwrap();
    let changed = report(&e)["items"][0].clone();
    assert_eq!(old["handles"], changed["handles"]);
    assert_eq!(old["point"], changed["point"]);
    assert_ne!(old["bbox"], changed["bbox"]);
    assert_ne!(old["fingerprint"], changed["fingerprint"]);
    assert_eq!(
        e.coord_revclouds(None, None, &request, None)
            .unwrap_err()
            .status,
        409
    );
    let undo = parse(e.edit_undo(None, None).unwrap());
    assert_eq!(undo["can_undo"], false);
    assert_eq!(undo["can_redo"], true);
    let noop = parse(
        e.coord_revclouds(None, None, r#"{"selected":[]}"#, None)
            .unwrap(),
    );
    assert_eq!(noop["applied"], 0);
    assert_eq!(noop["edit"], Value::Null);
    assert!(noop["info"].is_object());
    e.edit_redo(None, None).unwrap();
    assert_eq!(report(&e)["items"][0], changed);
    e.edit_undo(None, None).unwrap();
    let ok = parse(
        e.coord_revclouds(None, Some("Model"), &request, None)
            .unwrap(),
    );
    assert_eq!(ok["applied"], 1);
    assert_eq!(ok["edit"]["can_undo"], true);
    assert_eq!(parse(e.edit_undo(None, None).unwrap())["can_undo"], false);
}

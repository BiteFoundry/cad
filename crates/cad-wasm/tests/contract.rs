//! The in-memory workspace answers as the HTTP API of `cad serve` does: tabs, same-named
//! revisions, a folder sent file by file, viewport and pick, attributes and search, markup ETags,
//! field photos, a registered font, the twelve exports, the rows of a table, and the edits of a
//! drawing with its snaps, selections, and grips.

use std::fmt::Debug;
use std::fs;
use std::io::Cursor;

use cad::spatial::Aabb;
use cad::workspace::{BoxParams, EntityQuery, SnapParams};
use cad_wasm::{MemError, MemWorkspace, WasmEngine, export_file_type};
use image::{DynamicImage, GenericImageView, ImageFormat, Rgb, RgbImage};
use serde_json::json;

const GROUND: &str = "fixtures/open/contoso-cc0/Ground.dwg";
const LEVEL_2: &str = "fixtures/open/contoso-cc0/Level_2.dwg";
const REV1: &str = "fixtures/local/demo-office-rev1.dxf";
const REV2: &str = "fixtures/local/demo-office-rev2.dxf";
const BRIDGE: &str = "fixtures/local/sample-bridge-pier.dxf";
const MULTI_SHEET: &str = "fixtures/local/demo-multi-sheet.dxf";
const SCHEDULES: &str = "fixtures/local/demo-schedule-table.dxf";
const FONT: &str = "web/fonts/cad-kr.ttf";
const NOW: &str = "2026-12-25T00:00:00Z";

fn fixture(path: &str) -> Vec<u8> {
    fs::read(format!("{}/../../{path}", env!("CARGO_MANIFEST_DIR"))).unwrap()
}

/// A drawing in millimeters with the text `SLAB D13`, a circle of radius 10 at (50, 200), and one
/// horizontal line from x = 0 to 100 for each `(layer, y)`, with a handle that follows from y.
/// `GRID` is off.
fn lines_dxf(lines: &[(&str, f64)]) -> Vec<u8> {
    let mut dxf = String::from(
        "0\nSECTION\n2\nHEADER\n9\n$ACADVER\n1\nAC1015\n9\n$INSUNITS\n70\n4\n0\nENDSEC\n\
         0\nSECTION\n2\nTABLES\n0\nTABLE\n2\nLAYER\n70\n3\n",
    );
    for (name, color) in [("WALL", 7), ("GRID", -3), ("DIMS", 5)] {
        dxf += &format!("0\nLAYER\n2\n{name}\n70\n0\n62\n{color}\n6\nCONTINUOUS\n");
    }
    dxf += "0\nENDTAB\n0\nENDSEC\n0\nSECTION\n2\nENTITIES\n";
    dxf += "0\nTEXT\n5\nFFF0\n8\nDIMS\n10\n5.0\n20\n300.0\n40\n2.5\n1\nSLAB D13\n";
    dxf += "0\nCIRCLE\n5\nFFF1\n8\nWALL\n10\n50.0\n20\n200.0\n40\n10.0\n";
    for (layer, y) in lines {
        let handle = 0xA0 + *y as u32;
        dxf += &format!(
            "0\nLINE\n5\n{handle:X}\n8\n{layer}\n10\n0.0\n20\n{y:.1}\n11\n100.0\n21\n{y:.1}\n"
        );
    }
    dxf += "0\nENDSEC\n0\nEOF\n";
    dxf.into_bytes()
}

/// The Model Space entities `model`, as `<code> <value>` lines, with the Paper Space layout
/// `Sheet`: a viewport on `VP` over the paper from (30, 30) to (70, 70) that shows the model point
/// `(x, y)` at `(25 + x / 2, 50 + y / 2)`, and the sheet's own line 52 from (40, 50) to (60, 50).
fn sheet_dxf(model: &str) -> Vec<u8> {
    let body = format!(
        "0 SECTION\n2 HEADER\n9 $ACADVER\n1 AC1015\n9 $INSUNITS\n70 4\n0 ENDSEC
        0 SECTION\n2 TABLES\n0 TABLE\n2 BLOCK_RECORD\n5 1\n70 2
        0 BLOCK_RECORD\n5 1F\n2 *Model_Space\n340 22
        0 BLOCK_RECORD\n5 1B\n2 *Paper_Space\n340 1E
        0 ENDTAB\n0 ENDSEC
        0 SECTION\n2 BLOCKS
        0 BLOCK\n8 0\n2 *Model_Space\n70 0\n10 0\n20 0\n0 ENDBLK\n8 0
        0 BLOCK\n8 0\n2 *Paper_Space\n70 0\n10 0\n20 0\n0 ENDBLK\n8 0
        0 ENDSEC
        0 SECTION\n2 ENTITIES\n{model}
        0 VIEWPORT\n5 51\n67 1\n8 VP\n10 50\n20 50\n40 40\n41 40\n68 2\n69 2\n12 50\n22 0\n45 80
        0 LINE\n5 52\n67 1\n8 SHEET\n10 40\n20 50\n11 60\n21 50
        0 ENDSEC
        0 SECTION\n2 OBJECTS
        0 LAYOUT\n5 1E\n330 0\n100 AcDbPlotSettings\n1 page\n100 AcDbLayout\n1 Sheet\n71 1\n330 1B
        0 LAYOUT\n5 22\n330 0\n100 AcDbPlotSettings\n1 page\n100 AcDbLayout\n1 Model\n330 1F
        0 ENDSEC\n0 EOF"
    );
    let lines = body.lines().map(str::trim).filter(|l| !l.is_empty());
    let pairs = lines.map(|l| l.split_once(' ').unwrap());
    let dxf: String = pairs
        .map(|(code, value)| format!("{code}\n{value}\n"))
        .collect();
    dxf.into_bytes()
}

fn plan() -> Vec<u8> {
    lines_dxf(&[("WALL", 0.0), ("GRID", 50.0), ("DIMS", 80.0)])
}

fn status<T: Debug>(answer: Result<T, MemError>) -> u16 {
    answer.unwrap_err().status
}

/// Open `bytes` under `name` and return the id of its tab.
fn open(ws: &mut MemWorkspace, name: &str, bytes: &[u8]) -> String {
    let opened = ws.open_file(name, bytes).unwrap();
    opened["opened_tab"].as_str().unwrap().to_owned()
}

fn tab_ids(ws: &MemWorkspace) -> Vec<String> {
    let tabs = ws.workspace_json()["tabs"].clone();
    let ids = tabs.as_array().unwrap().iter();
    ids.map(|tab| tab["id"].as_str().unwrap().to_owned())
        .collect()
}

/// A markup of one crack for `drawing_file`, as the page sends it.
fn markup(drawing_file: &str, memo: &str, photo_path: Option<&str>) -> String {
    let defect = json!({
        "id": "def_1",
        "code": "C-01",
        "kind": "C",
        "geometry": "line",
        "points": [[10.0, 0.0], [90.0, 0.0]],
        "width_mm": 0.3,
        "length_m": 0.08,
        "area_m2": null,
        "count_ea": null,
        "member": "교각 P1",
        "memo": memo,
        "photo_path": photo_path,
        "inspector": "홍길동",
        "updated_at": NOW,
    });
    let file = json!({
        "schema_version": 1,
        "drawing_file": drawing_file,
        "unit": "millimeters",
        "defects": [defect],
    });
    file.to_string()
}

/// Save `body` as the first markup of `tab` and return its ETag.
fn create_markup(ws: &mut MemWorkspace, tab: &str, body: &str) -> String {
    let saved = ws.put_markup(Some(tab), None, Some("*"), body).unwrap();
    saved["etag"].as_str().unwrap().to_owned()
}

fn photo(width: u32, height: u32, format: ImageFormat) -> Vec<u8> {
    let pixels = RgbImage::from_fn(width, height, |x, y| {
        Rgb([(x * 255 / width) as u8, (y * 255 / height) as u8, 90])
    });
    let mut bytes = Cursor::new(Vec::new());
    DynamicImage::from(pixels)
        .write_to(&mut bytes, format)
        .unwrap();
    bytes.into_inner()
}

fn seg_cnt(cadv: &[u8]) -> u32 {
    assert_eq!(&cadv[..4], b"CADV");
    u32::from_le_bytes(cadv[28..32].try_into().unwrap())
}

// The SHX registry is process-wide. Keep registration separate from assertions
// on the exact workspace JSON of a session with no sidecars under cargo test.
static SHX_WORKSPACE: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[test]
fn a_drawing_opens_as_a_tab_known_by_its_file_name() {
    let _registry = SHX_WORKSPACE.lock().unwrap();
    let mut ws = MemWorkspace::default();
    assert_eq!(ws.workspace_json(), json!({ "tabs": [], "folder": null }));
    assert_eq!(status(ws.info_json(None)), 404);

    let opened = ws.open_file(r"C:\site\lines.dxf", &plan()).unwrap();
    assert_eq!(opened["opened_tab"], "t1");
    let tab = json!({
        "id": "t1",
        "file": "lines.dxf",
        "old_file": null,
        "diff_mode": false,
        "uploaded": true,
    });
    assert_eq!(
        opened["workspace"],
        json!({ "tabs": [tab], "folder": null })
    );

    let info = ws.info_json(Some("t1")).unwrap();
    assert_eq!(info["tab_id"], "t1");
    assert_eq!(info["uploaded"], true);
    assert_eq!(info["file"], "lines.dxf");
    assert_eq!(info["unit"], "mm");
    assert_eq!(info["diff_mode"], false);
    assert_eq!(info["takeoff"]["file"], "lines.dxf");
    // Without an id the first tab answers.
    assert_eq!(ws.info_json(None).unwrap(), info);
    assert_eq!(status(ws.info_json(Some("t9"))), 404);

    let not_cad = ws.open_file("notes.txt", b"memo").unwrap_err();
    assert_eq!(not_cad.status, 400);
    assert!(not_cad.message.contains("notes.txt"), "{not_cad:?}");
    assert_eq!(status(ws.open_file("broken.dwg", b"not a drawing")), 400);

    let dwg = open(&mut ws, "Ground.dwg", &fixture(GROUND));
    assert_eq!(tab_ids(&ws), ["t1", dwg.as_str()]);
    let info = ws.info_json(Some(&dwg)).unwrap();
    assert!(info["takeoff"]["total_length"].as_f64().unwrap() > 0.0);
    let all = info["world_bbox"].clone();
    let view = Aabb::new(
        all["min_x"].as_f64().unwrap(),
        all["min_y"].as_f64().unwrap(),
        all["max_x"].as_f64().unwrap(),
        all["max_y"].as_f64().unwrap(),
    );
    let cadv = ws.viewport_cadv(Some(&dwg), view, 1440, 900, None, None, None, None);
    assert!(seg_cnt(&cadv.unwrap()) > 1000);

    let closed = ws.close_tab("t1").unwrap();
    assert_eq!(closed["workspace"]["tabs"][0]["id"], dwg.as_str());
    assert_eq!(status(ws.close_tab("t1")), 404);
}

#[test]
fn revisions_with_one_name_compare_and_swap_in_place() {
    let mut ws = MemWorkspace::default();
    let old = lines_dxf(&[("WALL", 0.0), ("DIMS", 40.0)]);
    let new = lines_dxf(&[("WALL", 0.0), ("WALL", 9000.0)]);
    let first = open(&mut ws, "first.dxf", &plan());
    let opened = ws.open_diff("plan.dxf", &old, "plan.dxf", &new).unwrap();
    let diff = opened["opened_tab"].as_str().unwrap().to_owned();
    let last = open(&mut ws, "last.dxf", &plan());

    let info = ws.info_json(Some(&diff)).unwrap();
    assert_eq!(info["diff_mode"], true);
    assert_eq!(
        (&info["file"], &info["old_file"]),
        (&json!("plan.dxf"), &json!("plan.dxf"))
    );
    assert_eq!(info["diff_summary"]["added"], 1);
    assert_eq!(info["diff_summary"]["removed"], 1);
    assert_eq!(info["takeoff"]["file"], "plan.dxf");
    let status_at_40 = |ws: &MemWorkspace, tab: &str, mode: &str| {
        let hit = ws.pick_json(Some(tab), 50.0, 40.0, 0.5, Some(mode), None, None);
        hit.unwrap()["hit"]["diff_status"].clone()
    };
    assert_eq!(status_at_40(&ws, &diff, "diff"), "removed");
    // The removed line is not in the newer drawing itself.
    assert!(status_at_40(&ws, &diff, "normal").is_null());
    let view = Aabb::new(0.0, 30.0, 100.0, 50.0);
    let cadv = |mode| ws.viewport_cadv(Some(&diff), view, 1000, 200, Some(mode), None, None, None);
    assert_eq!(seg_cnt(&cadv("diff").unwrap()), 1);
    assert_eq!(seg_cnt(&cadv("normal").unwrap()), 0);

    // The markup of a Diff tab is that of its newer revision.
    create_markup(&mut ws, &diff, &markup("plan.dxf", "신규", None));

    let swapped = ws.swap_tab(&diff).unwrap();
    let swapped_tab = swapped["tab_id"].as_str().unwrap().to_owned();
    assert_ne!(swapped_tab, diff);
    assert_eq!(
        tab_ids(&ws),
        [first.as_str(), swapped_tab.as_str(), last.as_str()]
    );
    assert_eq!(status_at_40(&ws, &swapped_tab, "diff"), "added");
    // The two revisions have one name and a markup each.
    assert!(ws.get_markup(Some(&swapped_tab)).unwrap()["etag"].is_null());
    let alone = open(&mut ws, "plan.dxf", &new);
    let found = ws.get_markup(Some(&alone)).unwrap();
    assert_eq!(found["file"]["defects"][0]["memo"], "신규");

    assert_eq!(status(ws.swap_tab(&first)), 400);
    assert_eq!(status(ws.swap_tab(&diff)), 404);
    assert_eq!(status(ws.open_diff("old.txt", &old, "plan.dxf", &new)), 400);
}

#[test]
fn a_tab_is_read_again_in_another_unit_and_keeps_its_place_and_markup() {
    let mut ws = MemWorkspace::default();
    let old = lines_dxf(&[("WALL", 0.0), ("DIMS", 40.0)]);
    let new = lines_dxf(&[("WALL", 0.0), ("WALL", 9000.0)]);
    let plain = open(&mut ws, "lines.dxf", &plan());
    let opened = ws.open_diff("old.dxf", &old, "plan.dxf", &new).unwrap();
    let diff = opened["opened_tab"].as_str().unwrap().to_owned();
    create_markup(&mut ws, &plain, &markup("lines.dxf", "균열", None));
    let before = ws.info_json(Some(&plain)).unwrap();
    assert_eq!(
        (&before["unit"], &before["unit_to_m"]),
        (&json!("mm"), &json!(0.001))
    );

    let info = ws.set_tab_unit(&plain, "m").unwrap();
    assert_eq!(
        (&info["unit"], &info["unit_to_m"]),
        (&json!("m"), &json!(1.0))
    );
    assert_eq!(info["unit_assumed"], false);
    assert_eq!(info["takeoff"]["out_unit"], "meters");
    assert_eq!(
        info["takeoff"]["total_length"],
        before["takeoff"]["total_length"]
    );
    assert_eq!(info["tab_id"], plain.as_str());
    assert_eq!(info["content_key"], before["content_key"]);
    assert_eq!(ws.info_json(Some(&plain)).unwrap(), info);
    assert_eq!(tab_ids(&ws), [plain.as_str(), diff.as_str()]);
    // The markup is kept under the same key.
    let found = ws.get_markup(Some(&plain)).unwrap();
    assert_eq!(found["file"]["defects"][0]["memo"], "균열");

    // Both revisions of a Diff tab are read in the unit, and a swap keeps it.
    let info = ws.set_tab_unit(&diff, "ft").unwrap();
    assert_eq!(
        (&info["unit"], &info["diff_mode"]),
        (&json!("ft"), &json!(true))
    );
    assert_eq!(info["diff_summary"]["added"], 1);
    let swapped = ws.swap_tab(&diff).unwrap();
    let swapped = ws.info_json(swapped["tab_id"].as_str()).unwrap();
    assert_eq!(
        (&swapped["unit"], &swapped["file"]),
        (&json!("ft"), &json!("old.dxf"))
    );

    for unknown in ["furlong", ""] {
        assert_eq!(status(ws.set_tab_unit(&plain, unknown)), 400, "{unknown}");
    }
    assert_eq!(status(ws.set_tab_unit("t9", "m")), 404);
}

#[test]
fn the_content_key_is_the_same_for_an_upload_and_for_a_folder_entry() {
    let mut ws = MemWorkspace::default();
    let (plan, other) = (plan(), lines_dxf(&[("WALL", 5.0)]));
    let key = |ws: &MemWorkspace, tab: &str| {
        let info = ws.info_json(Some(tab)).unwrap();
        info["content_key"].as_str().unwrap().to_owned()
    };
    let upload = open(&mut ws, r"C:\site\plan.dxf", &plan);
    let upload_key = key(&ws, &upload);
    let (hash, name) = upload_key.split_once('/').unwrap();
    assert_eq!(name, "plan.dxf");
    assert!(
        hash.len() == 16 && hash.bytes().all(|b| b.is_ascii_hexdigit()),
        "{hash}"
    );
    // Other bytes under the same name have another key.
    let revised = open(&mut ws, "plan.dxf", &other);
    assert_ne!(key(&ws, &revised), upload_key);

    // The same file of a folder, in any later visit, has the key of the upload.
    for _visit in 0..2 {
        ws.begin_folder(None);
        ws.push_folder_file("site/other.dxf", other.clone());
        ws.push_folder_file("site/A/plan.dxf", plan.clone());
        ws.finish_folder().unwrap();
        let opened = ws.open_folder_file("site/A/plan.dxf").unwrap();
        assert_eq!(key(&ws, opened["tab_id"].as_str().unwrap()), upload_key);
    }
    let diff = ws.open_diff("old.dxf", &other, "plan.dxf", &plan).unwrap();
    assert_eq!(key(&ws, diff["opened_tab"].as_str().unwrap()), upload_key);
}

#[test]
fn a_folder_is_sent_file_by_file_and_keeps_each_drawing_apart() {
    let _registry = SHX_WORKSPACE.lock().unwrap();
    let mut ws = MemWorkspace::default();
    let (plan, dwg) = (plan(), fixture(LEVEL_2));
    ws.begin_folder(Some("현장".to_owned()));
    for (path, bytes) in [
        ("site/A/plan.dwg", &dwg[..]),
        (r"site\A\plan.dxf", &plan[..]),
        ("site/notes.txt", b"memo"),
        ("../../etc/./up.dxf", &plan[..]),
        (r"C:\Users\me\drive.dxf", &plan[..]),
        ("/site/A/plan.dxf", &plan[..]),
        ("site/broken.dwg", b"not a drawing"),
    ] {
        ws.push_folder_file(path, bytes.to_vec());
    }
    let opened = ws.finish_folder().unwrap();
    assert!(opened["opened_tab"].is_null());
    let folder = json!({
        "label": "현장",
        "uploaded": true,
        "has_attrs": false,
        "files": [
            "site/A/plan.dwg",
            "site/A/plan.dxf",
            "etc/up.dxf",
            "Users/me/drive.dxf",
            "site/A/plan_2.dxf",
            "site/broken.dwg",
        ],
    });
    assert_eq!(opened["workspace"], json!({ "tabs": [], "folder": folder }));

    // The folder answers without any tab.
    let attrs = ws.attrs_json(Some("folder"), None).unwrap();
    assert_eq!(attrs["files_scanned"], 6);
    let errors = attrs["errors"].as_array().unwrap();
    assert_eq!(errors.len(), 1);
    assert_eq!(errors[0]["file"], "site/broken.dwg");
    assert!(
        errors[0]["error"]
            .as_str()
            .unwrap()
            .contains("site/broken.dwg")
    );
    let found = ws.grep_json("slab", Some("folder"), None).unwrap();
    assert_eq!(found["files_scanned"], 6);
    assert_eq!(found["errors"].as_array().unwrap().len(), 1);
    let matches = found["matches"].as_array().unwrap();
    let files: Vec<_> = matches.iter().map(|m| &m["file"]).collect();
    let with_text = [
        "site/A/plan.dxf",
        "etc/up.dxf",
        "Users/me/drive.dxf",
        "site/A/plan_2.dxf",
    ];
    assert_eq!(files, with_text);
    assert_eq!(status(ws.grep_json("", Some("folder"), None)), 400);
    assert_eq!(status(ws.grep_json("slab", Some("tab"), None)), 404);
    assert_eq!(status(ws.attrs_json(None, None)), 404);
    assert_eq!(status(ws.attrs_json(Some("everything"), None)), 400);

    // A drawing of the folder opens once.
    let opened = ws.open_folder_file("site/A/plan.dxf").unwrap();
    let dxf_tab = opened["tab_id"].as_str().unwrap().to_owned();
    assert_eq!(opened["workspace"]["tabs"][0]["file"], "plan.dxf");
    assert_eq!(
        ws.open_folder_file("site/A/plan.dxf").unwrap()["tab_id"],
        dxf_tab.as_str()
    );
    let opened = ws.open_folder_file("site/A/plan.dwg").unwrap();
    let dwg_tab = opened["tab_id"].as_str().unwrap().to_owned();
    assert_eq!(tab_ids(&ws), [dxf_tab.as_str(), dwg_tab.as_str()]);
    let in_tab = ws.grep_json("SLAB", None, Some(&dxf_tab)).unwrap();
    assert_eq!(in_tab["matches"][0]["file"], "plan.dxf");
    let tab_attrs = ws.attrs_json(Some("tab"), Some(&dwg_tab)).unwrap();
    assert_eq!(tab_attrs["files_scanned"], 1);

    // plan.dwg and plan.dxf of one folder have the same stem, and a markup each.
    create_markup(&mut ws, &dxf_tab, &markup("plan.dxf", "dxf", None));
    let other = ws.get_markup(Some(&dwg_tab)).unwrap();
    assert!(other["etag"].is_null());
    assert_eq!(other["file"]["drawing_file"], "plan.dwg");
    let not_owner = ws.put_markup(
        Some(&dwg_tab),
        None,
        Some("*"),
        &markup("plan.dxf", "", None),
    );
    assert_eq!(status(not_owner), 409);
    // The copy with the same name is another drawing again.
    let copy = ws.open_folder_file("site/A/plan_2.dxf").unwrap();
    let copy_tab = copy["tab_id"].as_str().unwrap().to_owned();
    assert!(ws.get_markup(Some(&copy_tab)).unwrap()["etag"].is_null());

    assert_eq!(status(ws.open_folder_file("site/broken.dwg")), 400);
    assert_eq!(status(ws.open_folder_file("site/none.dxf")), 404);

    // Nothing in a second folder is a drawing, so the first folder stays.
    ws.begin_folder(None);
    ws.push_folder_file("site/notes.txt", b"memo".to_vec());
    assert_eq!(status(ws.finish_folder()), 400);
    assert_eq!(status(ws.finish_folder()), 400);
    assert_eq!(ws.workspace_json()["folder"], folder);

    // A folder without a name is labelled by its drawing count.
    ws.push_folder_file("only.dxf", plan.clone());
    let unnamed = ws.finish_folder().unwrap();
    assert_eq!(unnamed["workspace"]["folder"]["label"], "열린 도면 (1개)");
    assert_eq!(status(ws.open_folder_file("site/A/plan.dxf")), 404);
}

#[test]
fn the_demo_sheets_folder_lists_title_blocks_and_finds_text() {
    let mut ws = MemWorkspace::default();
    ws.begin_folder(Some("demo-sheets".to_owned()));
    for name in ["A-101_1F.dxf", "A-102_2F.dxf", "S-201_PIER.dxf"] {
        let bytes = fixture(&format!("fixtures/local/demo-sheets/{name}"));
        ws.push_folder_file(&format!("demo-sheets/{name}"), bytes);
    }
    ws.finish_folder().unwrap();
    let attrs = ws.attrs_json(Some("folder"), None).unwrap();
    assert_eq!(attrs["files_scanned"], 3);
    let rows: usize = attrs["sheets"]
        .as_array()
        .unwrap()
        .iter()
        .map(|sheet| sheet["rows"].as_array().unwrap().len())
        .sum();
    assert_eq!(rows, 3);
    let found = ws.grep_json("SLAB", Some("folder"), None).unwrap();
    assert!(!found["matches"].as_array().unwrap().is_empty());
    let xlsx = ws.export_bytes(
        "attrs_xlsx",
        Some("folder"),
        None,
        NOW,
        None,
        None,
        None,
        None,
    );
    assert!(xlsx.unwrap().starts_with(b"PK\x03\x04"));
}

#[test]
fn pick_finds_exactly_what_the_viewport_shows() {
    let mut ws = MemWorkspace::default();
    let tab = open(&mut ws, "lines.dxf", &plan());
    let shown = |y: f64, layers: Option<&str>| {
        let view = Aabb::new(0.0, y - 1.0, 100.0, y + 1.0);
        let cadv = ws.viewport_cadv(Some(&tab), view, 1000, 20, None, layers, None, None);
        seg_cnt(&cadv.unwrap())
    };
    let pick = |x: f64, y: f64, layers: Option<&str>| {
        let hit = ws.pick_json(Some(&tab), x, y, 0.5, None, layers, None);
        hit.unwrap()["hit"].clone()
    };

    let hit = pick(50.0, 0.25, Some("WALL"));
    assert_eq!(hit["layer"], "WALL");
    assert_eq!(hit["type"], "LINE");
    assert_eq!(hit["handle"], "A0");
    assert_eq!(hit["distance"], 0.25);
    assert_eq!(hit["bbox"]["max_x"], 100.0);
    // A line has a length and no area; a circle has both.
    assert_eq!(hit["length"], 100.0);
    assert!(hit["area"].is_null());
    let circle = pick(60.0, 200.0, None);
    assert_eq!(circle["handle"], "FFF1");
    let (length, area) = (
        circle["length"].as_f64().unwrap(),
        circle["area"].as_f64().unwrap(),
    );
    assert!(
        (length - 20.0 * std::f64::consts::PI).abs() < 1e-6,
        "{length}"
    );
    assert!((area - 100.0 * std::f64::consts::PI).abs() < 1e-6, "{area}");
    assert_eq!(pick(5.0, 300.0, None)["text"], "SLAB D13");

    // GRID is off in the file: hidden by default, but shown and picked once switched on.
    for (y, layers, is_shown) in [
        (0.0, None, true),
        (0.0, Some("WALL,DIMS"), true),
        (0.0, Some("DIMS"), false),
        (0.0, Some(""), false),
        (50.0, None, false),
        (50.0, Some("WALL,DIMS"), false),
        (50.0, Some("WALL,GRID"), true),
    ] {
        assert_eq!(shown(y, layers) > 0, is_shown, "viewport y={y} {layers:?}");
        assert_eq!(
            !pick(50.0, y, layers).is_null(),
            is_shown,
            "pick y={y} {layers:?}"
        );
    }
    assert!(pick(50.0, 20.0, None).is_null());

    let view = Aabb::new(0.0, 0.0, 100.0, 100.0);
    let infinite = Aabb::new(0.0, 0.0, f64::INFINITY, 100.0);
    assert_eq!(
        status(ws.viewport_cadv(Some(&tab), infinite, 100, 100, None, None, None, None)),
        400
    );
    assert_eq!(
        status(ws.viewport_cadv(Some(&tab), view, 100, 100, Some("x-ray"), None, None, None)),
        400
    );
    assert_eq!(
        status(ws.viewport_cadv(Some("t9"), view, 100, 100, None, None, None, None)),
        404
    );
    assert_eq!(
        status(ws.pick_json(Some(&tab), f64::NAN, 0.0, 1.0, None, None, None)),
        400
    );
    assert_eq!(
        status(ws.pick_json(Some("t9"), 0.0, 0.0, 1.0, None, None, None)),
        404
    );
}

#[test]
fn a_paper_space_layout_is_shown_picked_and_printed_by_name() {
    // A line of 100 along y = 0, and a 20 x 20 square around (50, 0).
    let line = "0 LINE\n5 A1\n8 WALL\n10 0\n20 0\n11 100\n21 0";
    let square = "0 LWPOLYLINE\n5 A2\n8 ROOM\n90 4\n70 1
        10 40\n20 -10\n10 60\n20 -10\n10 60\n20 10\n10 40\n20 10";
    let view = Aabb::new(0.0, -20.0, 100.0, 100.0);
    let cadv = |ws: &MemWorkspace, tab: &str, mode: Option<&str>, layout: Option<&str>| {
        ws.viewport_cadv(Some(tab), view, 1000, 1000, mode, None, layout, None)
    };
    let pick = |ws: &MemWorkspace, tab: &str, x: f64, y: f64, layout: Option<&str>| {
        let hit = ws.pick_json(Some(tab), x, y, 0.5, None, None, layout);
        hit.map(|hit| hit["hit"].clone())
    };
    let pdf = |ws: &MemWorkspace, tab: &str, layout: Option<&str>| {
        ws.export_bytes(
            "drawing_pdf",
            None,
            Some(tab),
            NOW,
            None,
            layout,
            None,
            None,
        )
    };

    let mut ws = MemWorkspace::default();
    let tab = open(
        &mut ws,
        "sheet.dxf",
        &sheet_dxf(&format!("{line}\n{square}")),
    );
    let info = ws.info_json(Some(&tab)).unwrap();
    let bbox = json!({ "min_x": 30.0, "min_y": 30.0, "max_x": 70.0, "max_y": 70.0 });
    assert_eq!(info["layouts"][0]["name"], "Sheet");
    assert_eq!(info["layouts"][0]["bbox"], bbox);
    assert_eq!(info["paper_space_only"], false);

    // Model Space is the line and the square; the sheet is both through the viewport, the
    // viewport's frame, and its own line.
    let segs = |layout| seg_cnt(&cadv(&ws, &tab, None, layout).unwrap());
    assert_eq!([segs(None), segs(Some("")), segs(Some("Model"))], [5; 3]);
    assert_eq!(segs(Some("Sheet")), 10);
    assert_eq!(status(cadv(&ws, &tab, None, Some("Nope"))), 400);

    // Through the viewport the line is half as long on the paper, and still measures 100.
    let through = pick(&ws, &tab, 35.0, 50.25, Some("Sheet")).unwrap();
    assert_eq!(
        (&through["handle"], &through["length"]),
        (&json!("A1"), &json!(100.0))
    );
    assert_eq!(
        (
            through["bbox"]["min_x"].clone(),
            through["bbox"]["max_x"].clone()
        ),
        (json!(30.0), json!(70.0))
    );
    let room = pick(&ws, &tab, 50.0, 45.0, Some("Sheet")).unwrap();
    assert_eq!(room["handle"], "A2");
    assert!(
        (room["area"].as_f64().unwrap() - 400.0).abs() < 1e-6,
        "{room}"
    );
    // The sheet's own line lies on the model line and is on top of it.
    let on_top = pick(&ws, &tab, 50.0, 50.0, Some("Sheet")).unwrap();
    assert_eq!(
        (&on_top["handle"], &on_top["length"]),
        (&json!("52"), &json!(20.0))
    );
    assert!(
        pick(&ws, &tab, 27.0, 50.0, Some("Sheet"))
            .unwrap()
            .is_null()
    );
    assert!(pick(&ws, &tab, 35.0, 50.25, None).unwrap().is_null());
    assert_eq!(status(pick(&ws, &tab, 0.0, 0.0, Some("Nope"))), 400);

    let sheet = pdf(&ws, &tab, Some("Sheet")).unwrap();
    assert!(sheet.starts_with(b"%PDF-"));
    let model = pdf(&ws, &tab, None).unwrap();
    assert_eq!(pdf(&ws, &tab, Some("Model")).unwrap().len(), model.len());
    assert_ne!(sheet.len(), model.len());
    assert_eq!(status(pdf(&ws, &tab, Some("Nope"))), 400);
    // Only the drawing PDF is of a layout.
    let takeoff = ws.export_bytes(
        "takeoff_xlsx",
        None,
        Some(&tab),
        NOW,
        None,
        Some("Nope"),
        None,
        None,
    );
    assert!(takeoff.unwrap().starts_with(b"PK\x03\x04"));

    // A layout of a Diff tab is drawn plain, as the newer drawing has it.
    let (old, new) = (sheet_dxf(line), sheet_dxf(&format!("{line}\n{square}")));
    let opened = ws.open_diff("rev1.dxf", &old, "rev2.dxf", &new).unwrap();
    let diff = opened["opened_tab"].as_str().unwrap().to_owned();
    let flags = |cadv: Vec<u8>| u16::from_le_bytes(cadv[6..8].try_into().unwrap());
    assert_eq!(flags(cadv(&ws, &diff, Some("diff"), None).unwrap()), 1);
    let plain = cadv(&ws, &diff, Some("diff"), Some("Sheet")).unwrap();
    assert_eq!((flags(plain.clone()), seg_cnt(&plain)), (0, 10));

    // A drawing that is all on its sheet: the frame of the empty viewport and the sheet's line.
    let only = open(&mut ws, "sheet-only.dxf", &sheet_dxf(""));
    let info = ws.info_json(Some(&only)).unwrap();
    assert_eq!(
        (&info["world_bbox"], &info["paper_space_only"]),
        (&json!(null), &json!(true))
    );
    assert_eq!(info["layouts"][0]["name"], "Sheet");
    let segs = |layout| seg_cnt(&cadv(&ws, &only, None, layout).unwrap());
    assert_eq!((segs(None), segs(Some("Sheet"))), (0, 5));
    assert_eq!(
        pick(&ws, &only, 50.0, 50.0, Some("Sheet")).unwrap()["handle"],
        "52"
    );
    assert!(
        pdf(&ws, &only, Some("Sheet"))
            .unwrap()
            .starts_with(b"%PDF-")
    );

    // Entities clipped away by the viewport must not be picked from inside it:
    // - text whose midpoint lies outside the viewport (hidden in CADV)
    // - diagonal line whose bbox overlaps the viewport corner while the segment stays outside
    // - arc whose bbox overlaps the corner while the curve stays outside
    let clipped_model = "\
        0 LINE\n5 A1\n8 WALL\n10 80\n20 10\n11 100\n21 10\n\
        0 TEXT\n5 A2\n8 NOTE\n10 88\n20 10\n40 4\n1 HIDDEN\n\
        0 LINE\n5 A3\n8 DIAG\n10 80.4\n20 50\n11 100.4\n21 30\n\
        0 ARC\n5 A4\n8 CURVE\n10 94\n20 44\n40 5\n50 180\n51 270\n\
        0 CIRCLE\n5 A5\n8 RING\n10 50\n20 0\n40 50";
    let clipped_tab = open(&mut ws, "clipped.dxf", &sheet_dxf(clipped_model));
    let pick_tol = |x: f64, y: f64, tol: f64| {
        ws.pick_json(Some(&clipped_tab), x, y, tol, None, None, Some("Sheet"))
            .unwrap()["hit"]
            .clone()
    };
    // Viewport maps Model x=[10,90], y=[-40,40] onto Paper [30,70] x [30,70].
    // A1 maps to Paper (65,55)-(70,55); A2 text starts at (69,55) with center > 70 (not drawn).
    let near_edge = pick_tol(69.5, 55.2, 0.6);
    assert_eq!(
        near_edge["handle"], "A1",
        "clipped-out text A2 must not shadow visible line A1: {near_edge}"
    );
    // A3 diagonal maps to Paper (65.2,75)-(75.2,65) (x+y=140.2 > 140) and A4 arc has closest
    // point (70.23,70.23): both stay outside [30,70]^2 despite AABB overlap and dist < 0.6.
    let corner = pick_tol(69.9, 69.9, 0.6);
    assert!(
        corner["kind"] == "VIEWPORT" && corner["handle"] == "51",
        "off-viewport diagonal A3 / arc A4 must not be picked: {corner}"
    );
    // A5 circle centered at Model (50,0) R=50 maps to Paper (50,50) R=25 (partially clipped).
    // Picking zoomed-in with tight tol=0.0012 at a point ~0.000015 from the arc must still hit A5.
    let zoomed_circle = pick_tol(67.366459, 67.983495, 0.0012);
    assert_eq!(
        zoomed_circle["handle"], "A5",
        "partially clipped circle must pick accurately at zoomed-in tolerance: {zoomed_circle}"
    );
    assert!(zoomed_circle["distance"].as_f64().unwrap() < 1e-4);
}

#[test]
fn markup_saves_need_a_condition_the_current_etag_and_the_right_drawing() {
    let mut ws = MemWorkspace::default();
    let tab = open(&mut ws, "lines.dxf", &plan());
    let tab = Some(tab.as_str());
    let empty = json!({
        "schema_version": 1,
        "drawing_file": "lines.dxf",
        "unit": "millimeters",
        "defects": [],
    });
    assert_eq!(
        ws.get_markup(tab).unwrap(),
        json!({ "etag": null, "file": empty })
    );
    assert_eq!(status(ws.get_markup(Some("t9"))), 404);

    let first = markup("lines.dxf", "첫 저장", None);
    assert_eq!(status(ws.put_markup(tab, None, None, &first)), 400);
    assert_eq!(status(ws.put_markup(tab, None, Some("abc"), &first)), 400);
    assert_eq!(
        status(ws.put_markup(tab, None, Some("*"), "{ not json")),
        400
    );
    assert_eq!(
        status(ws.put_markup(Some("t9"), None, Some("*"), &first)),
        404
    );
    // Nothing is saved yet, so there is no ETag to match.
    assert_eq!(status(ws.put_markup(tab, Some("abc"), None, &first)), 412);

    let etag = ws.put_markup(tab, None, Some(" * "), &first).unwrap()["etag"].clone();
    let etag = etag.as_str().unwrap();
    let loaded = ws.get_markup(tab).unwrap();
    assert_eq!(loaded["etag"], etag);
    assert_eq!(loaded["file"]["defects"][0]["memo"], "첫 저장");
    assert_eq!(status(ws.put_markup(tab, None, Some("*"), &first)), 412);
    assert_eq!(status(ws.put_markup(tab, Some("stale"), None, &first)), 412);

    // The quotes of an `If-Match` header are not part of the ETag.
    let second = markup("LINES.DXF", "둘째", None);
    let quoted = format!("\"{etag}\"");
    let etag = ws.put_markup(tab, Some(&quoted), None, &second).unwrap()["etag"].clone();
    let etag = etag.as_str().unwrap();
    assert_eq!(
        ws.get_markup(tab).unwrap()["file"]["defects"][0]["memo"],
        "둘째"
    );

    for outside in [
        "lines.cad-photos/../secret.jpg",
        "lines.cad-photos/a/b.jpg",
        "lines.cad-photos/",
        "other.cad-photos/a.jpg",
        "/etc/passwd",
    ] {
        let escaping = markup("lines.dxf", "", Some(outside));
        assert_eq!(
            status(ws.put_markup(tab, Some(etag), None, &escaping)),
            400,
            "{outside}"
        );
    }
    let not_owner = ws.put_markup(tab, Some(etag), None, &markup("other.dxf", "", None));
    let not_owner = not_owner.unwrap_err();
    assert_eq!(not_owner.status, 409);
    assert!(not_owner.message.contains("other.dxf"), "{not_owner:?}");
    // Every refusal left the saved markup as it was.
    assert_eq!(ws.get_markup(tab).unwrap()["etag"], etag);
}

#[test]
fn field_photos_are_stored_upright_as_jpeg_for_their_drawing_only() {
    let mut ws = MemWorkspace::default();
    let tab = open(&mut ws, "lines.dxf", &plan());
    let other = open(&mut ws, "other.dxf", &lines_dxf(&[("WALL", 5.0)]));
    let (tab, other) = (Some(tab.as_str()), Some(other.as_str()));
    let size = |ws: &MemWorkspace, name: &str| {
        let jpeg = ws.get_photo(tab, name).unwrap();
        let photo = image::load_from_memory_with_format(&jpeg, ImageFormat::Jpeg);
        photo.unwrap().dimensions()
    };

    // The page sends the decoded name of `/api/photos/{name}`: spaces and Korean are kept.
    let large = photo(3200, 1600, ImageFormat::Png);
    let uploaded = ws.upload_photo(tab, "결함 1", &large).unwrap();
    let photo_path = uploaded["photo_path"].as_str().unwrap().to_owned();
    let name = photo_path.strip_prefix("lines.cad-photos/").unwrap();
    assert!(
        name.starts_with("결함 1_") && name.ends_with(".jpg"),
        "{name}"
    );
    assert_eq!(size(&ws, name), (1600, 800));
    // The same photo again has the same name; another one does not replace it.
    assert_eq!(ws.upload_photo(tab, "결함 1", &large).unwrap(), uploaded);
    let small = ws.upload_photo(tab, "결함 1", &photo(640, 480, ImageFormat::Jpeg));
    let small = small.unwrap()["photo_path"].as_str().unwrap().to_owned();
    assert_ne!(small, photo_path);
    assert_eq!(
        size(&ws, small.strip_prefix("lines.cad-photos/").unwrap()),
        (640, 480)
    );

    // APP1 Exif segment with Orientation = 6 (rotate 90 degrees clockwise).
    let jpeg = photo(400, 200, ImageFormat::Jpeg);
    let mut exif = b"\xFF\xE1\x00\x22Exif\0\0MM\0\x2A\0\0\0\x08\0\x01".to_vec();
    exif.extend(b"\x01\x12\0\x03\0\0\0\x01\0\x06\0\0\0\0\0\0");
    let sideways = [&jpeg[..2], &exif, &jpeg[2..]].concat();
    let stored = ws.upload_photo(tab, r"..\phone", &sideways).unwrap();
    let stored = stored["photo_path"].as_str().unwrap().to_owned();
    let stored = stored.strip_prefix("lines.cad-photos/phone_").unwrap();
    assert_eq!(size(&ws, &format!("phone_{stored}")), (200, 400));

    assert_eq!(status(ws.upload_photo(tab, "x", b"not a photo")), 400);
    assert_eq!(status(ws.upload_photo(Some("t9"), "x", &jpeg)), 404);
    assert_eq!(status(ws.get_photo(tab, "none.jpg")), 404);
    assert_eq!(status(ws.get_photo(other, name)), 404);
    assert_eq!(status(ws.get_photo(Some("t9"), name)), 404);
    for unsafe_name in ["../lines.dxf", "a/b.jpg", r"a\b.jpg", "..", ""] {
        assert_eq!(status(ws.get_photo(tab, unsafe_name)), 400, "{unsafe_name}");
    }

    // In a later visit the page puts the stored JPEG back, byte for byte and under its name.
    let stored = ws.get_photo(tab, name).unwrap();
    let mut later = MemWorkspace::default();
    let reopened = open(&mut later, "lines.dxf", &plan());
    let reopened = Some(reopened.as_str());
    assert_eq!(status(later.get_photo(reopened, name)), 404);
    let restored = later.restore_photo(reopened, name, stored.clone()).unwrap();
    assert_eq!(restored["photo_path"], photo_path.as_str());
    assert_eq!(later.get_photo(reopened, name).unwrap(), stored);
    for unsafe_name in ["../lines.dxf", "a/b.jpg", r"a\b.jpg", "..", ""] {
        let refused = later.restore_photo(reopened, unsafe_name, stored.clone());
        assert_eq!(status(refused), 400, "{unsafe_name}");
    }
    assert_eq!(status(later.restore_photo(Some("t9"), name, stored)), 404);
}

#[test]
fn a_registered_font_and_the_time_go_into_the_twelve_exports() {
    let mut ws = MemWorkspace::default();
    let no_font = ws.register_font(b"<html>404 Not Found</html>".to_vec());
    assert_eq!(status(no_font), 400);
    assert!(ws.register_font(fixture(FONT)).unwrap() > 0);
    // Text is shaped with the registered font from now on.
    let (fonts, family) = cad::fonts::new_font_system();
    let mut families = fonts.db().faces().flat_map(|face| &face.families);
    assert!(families.any(|(name, _)| name == "NanumGothic"));
    assert!(family.is_some());

    let opened = ws.open_diff("rev1.dxf", &fixture(REV1), "rev2.dxf", &fixture(REV2));
    let diff = opened.unwrap()["opened_tab"].as_str().unwrap().to_owned();
    let bridge = open(&mut ws, "sample-bridge-pier.dxf", &fixture(BRIDGE));
    let uploaded = ws.upload_photo(Some(&bridge), "def_1", &photo(800, 400, ImageFormat::Jpeg));
    let photo_path = uploaded.unwrap()["photo_path"].as_str().unwrap().to_owned();
    let jpeg = ws.get_photo(Some(&bridge), photo_path.rsplit('/').next().unwrap());
    let jpeg = jpeg.unwrap();
    let unit = ws.get_markup(Some(&bridge)).unwrap()["file"]["unit"].clone();
    assert_eq!(unit, "meters");
    let with_photo = markup(
        "sample-bridge-pier.dxf",
        "균열 보수 필요",
        Some(&photo_path),
    );
    let with_photo = with_photo.replace("millimeters", "meters");
    let etag = create_markup(&mut ws, &bridge, &with_photo);

    let export = |ws: &MemWorkspace, kind: &str, tab: &str, now: &str, lang: Option<&str>| {
        let bytes = ws
            .export_bytes(kind, None, Some(tab), now, lang, None, None, None)
            .unwrap();
        let file_type = export_file_type(kind).unwrap();
        let magic: &[u8] = match file_type["extension"].as_str().unwrap() {
            "pdf" => b"%PDF-",
            _ => b"PK\x03\x04",
        };
        assert!(bytes.starts_with(magic), "{kind}");
        bytes
    };
    for kind in ["diff_pdf", "diff_xlsx", "diff_docx"] {
        export(&ws, kind, &diff, NOW, None);
        assert_eq!(
            status(ws.export_bytes(kind, None, Some(&bridge), NOW, None, None, None, None)),
            400
        );
    }
    for kind in [
        "takeoff_xlsx",
        "attrs_xlsx",
        "drawing_pdf",
        "lint_xlsx",
        "sheets_xlsx",
    ] {
        export(&ws, kind, &bridge, NOW, None);
    }
    // The sheets of a drawing print a page each; a drawing without sheets has nothing to print.
    let sheets = open(&mut ws, "demo-multi-sheet.dxf", &fixture(MULTI_SHEET));
    let pdf = export(&ws, "sheets_pdf", &sheets, NOW, Some("ko"));
    let pages = b"/Type/Pages/Count 3";
    assert!(pdf.windows(pages.len()).any(|w| w == pages));
    let no_sheets = ws.export_bytes(
        "sheets_pdf",
        None,
        Some(&bridge),
        NOW,
        None,
        None,
        None,
        None,
    );
    let no_sheets = no_sheets.unwrap_err();
    assert_eq!(no_sheets.status, 400);
    assert!(no_sheets.message.contains("no sheets"), "{no_sheets:?}");
    for kind in ["lint_xlsx", "sheets_xlsx"] {
        export(&ws, kind, &sheets, NOW, Some("en"));
    }
    let info = ws.info_json(Some(&sheets)).unwrap();
    let numbers: Vec<_> = info["sheets"].as_array().unwrap().iter().collect();
    let numbers: Vec<_> = numbers.iter().map(|s| &s["sheet_no"]).collect();
    assert_eq!(numbers, ["A-101", "A-102", "S-201"]);
    assert_eq!(info["sheets"][0]["source"], "block_frame");
    let by_rule = json!({ "duplicate-geometry": 1, "layer-zero": 1, "unclosed-polyline": 1 });
    assert_eq!(info["lint"]["by_rule"], by_rule);
    assert_eq!(info["lint"]["summary"]["total"], 3);
    let info = ws.info_json(Some(&bridge)).unwrap();
    assert_eq!(info["sheets"], json!([]));
    // The schedules of a drawing are a sheet each; a drawing without tables has no workbook.
    let schedules = open(&mut ws, "demo-schedule-table.dxf", &fixture(SCHEDULES));
    export(&ws, "tables_xlsx", &schedules, NOW, None);
    let no_tables = ws.export_bytes(
        "tables_xlsx",
        None,
        Some(&bridge),
        NOW,
        None,
        None,
        None,
        None,
    );
    let no_tables = no_tables.unwrap_err();
    assert_eq!(no_tables.status, 400);
    assert!(no_tables.message.contains("no tables"), "{no_tables:?}");
    assert_eq!(info["tables"], json!([]));
    let info = ws.info_json(Some(&schedules)).unwrap();
    let titles: Vec<_> = info["tables"].as_array().unwrap().iter().collect();
    let titles: Vec<_> = titles.iter().map(|t| &t["title"]).collect();
    assert_eq!(titles, ["기초 배근표", "창호일람표"]);
    assert_eq!(info["tables"][0]["source"], "grid");
    // The revision summary holds the time it is given, in the language it is asked for.
    let summary = export(&ws, "diff_docx", &diff, NOW, None);
    assert!(summary == export(&ws, "diff_docx", &diff, NOW, None));
    assert_ne!(summary, export(&ws, "diff_docx", &diff, NOW, Some("en")));
    // The report embeds the photo as stored.
    let pdf = export(&ws, "report_pdf", &bridge, NOW, None);
    assert!(
        pdf.windows(jpeg.len()).any(|w| w == jpeg),
        "the photo is not in the PDF"
    );
    // A `.docx` is written with the time it is given, so the same input gives the same file.
    let docx = export(&ws, "report_docx", &bridge, NOW, None);
    assert!(docx == export(&ws, "report_docx", &bridge, NOW, None));
    // English report language produces a distinct valid report and unknown lang returns 400.
    let docx_en = export(&ws, "report_docx", &bridge, NOW, Some("en"));
    assert_ne!(docx, docx_en);
    export(&ws, "report_pdf", &bridge, NOW, Some("en"));
    assert_eq!(
        status(ws.export_bytes(
            "report_pdf",
            None,
            Some(&bridge),
            NOW,
            Some("fr"),
            None,
            None,
            None
        )),
        400
    );

    let pdf_type = json!({ "extension": "pdf", "content_type": "application/pdf" });
    assert_eq!(export_file_type("report_pdf").unwrap(), pdf_type);
    assert_eq!(status(export_file_type("report_txt")), 400);
    assert_eq!(
        status(ws.export_bytes(
            "report_txt",
            None,
            Some(&bridge),
            NOW,
            None,
            None,
            None,
            None
        )),
        400
    );
    assert_eq!(
        status(ws.export_bytes("drawing_pdf", None, Some("t9"), NOW, None, None, None, None)),
        404
    );
    // Only the attributes of the open folder export without a tab.
    assert_eq!(
        status(ws.export_bytes(
            "takeoff_xlsx",
            Some("folder"),
            Some("t9"),
            NOW,
            None,
            None,
            None,
            None
        )),
        404
    );
    let folder_attrs = ws.export_bytes(
        "attrs_xlsx",
        Some("folder"),
        Some("t9"),
        NOW,
        None,
        None,
        None,
        None,
    );
    assert!(folder_attrs.unwrap().starts_with(b"PK\x03\x04"));

    // A photo the markup refers to but the session does not hold fails the report plainly.
    let missing = markup(
        "sample-bridge-pier.dxf",
        "",
        Some("sample-bridge-pier.cad-photos/x.jpg"),
    );
    let missing = missing.replace("millimeters", "meters");
    ws.put_markup(Some(&bridge), Some(&etag), None, &missing)
        .unwrap();
    for kind in ["report_pdf", "report_docx"] {
        let failed = ws
            .export_bytes(kind, None, Some(&bridge), NOW, None, None, None, None)
            .unwrap_err();
        assert_eq!(failed.status, 500);
        assert!(failed.message.contains("C-01"), "{failed:?}");
    }
}

/// A DXF file from `<code> <value>` lines.
fn dxf(body: &str) -> Vec<u8> {
    let lines = body.lines().map(str::trim).filter(|l| !l.is_empty());
    let pairs = lines.map(|l| l.split_once(' ').unwrap());
    let text: String = pairs
        .map(|(code, value)| format!("{code}\r\n{value}\r\n"))
        .collect();
    text.into_bytes()
}

/// An `AutoCAD-86 shapes 1.0` font whose `L` is one stroke.
fn shapes_font() -> Vec<u8> {
    let records: [(u16, &[u8]); 2] = [
        (0, b"TEST\0\x0A\x02\0\0"),
        (u16::from(b'L'), &[0, 0x84, 2, 8, 6, -8i8 as u8, 0]),
    ];
    let mut file = b"AutoCAD-86 shapes 1.0\r\n\x1A".to_vec();
    let u16s =
        |values: &[u16]| -> Vec<u8> { values.iter().flat_map(|v| v.to_le_bytes()).collect() };
    file.extend(u16s(&[0, u16::from(b'L'), records.len() as u16]));
    for (number, record) in records {
        file.extend(u16s(&[number, record.len() as u16]));
    }
    for (_, record) in records {
        file.extend(record);
    }
    file
}

#[test]
fn a_folder_brings_the_xrefs_fonts_and_plot_styles_its_drawings_name() {
    let _registry = SHX_WORKSPACE.lock().unwrap();
    // The host names a drawing below its own folder, and one above the folder that was sent.
    let host = dxf("0 SECTION\n2 BLOCKS
        0 BLOCK\n8 0\n2 A\n70 4\n10 0\n20 0\n1 refs\\A.dxf
        0 ENDBLK\n8 0
        0 BLOCK\n8 0\n2 OUT\n70 4\n10 0\n20 0\n1 ..\\..\\outside.dxf
        0 ENDBLK\n8 0
        0 ENDSEC
        0 SECTION\n2 ENTITIES
        0 INSERT\n5 10\n8 0\n2 A\n10 50\n20 0
        0 INSERT\n5 12\n8 0\n2 OUT\n10 0\n20 0
        0 ENDSEC\n0 EOF");
    let wall = dxf("0 SECTION\n2 TABLES\n0 TABLE\n2 LAYER\n70 1
        0 LAYER\n2 WALL\n70 0\n62 1\n6 CONTINUOUS
        0 ENDTAB\n0 ENDSEC
        0 SECTION\n2 ENTITIES
        0 LINE\n5 24\n8 WALL\n10 0\n20 10\n11 0\n21 90
        0 TEXT\n5 25\n8 WALL\n10 5\n20 5\n40 2.5\n1 WALL TYPE 3
        0 ENDSEC\n0 EOF");
    let mut ws = MemWorkspace::default();
    ws.begin_folder(None);
    for (path, bytes) in [
        ("site/plans/host.dxf", &host[..]),
        ("site/plans/refs/A.dxf", &wall[..]),
        (r"site\fonts\TXT.SHX", &shapes_font()[..]),
        ("site/broken.ctb", b"not a plot style table"),
    ] {
        ws.push_folder_file(path, bytes.to_vec());
    }
    let workspace = ws.finish_folder().unwrap()["workspace"].clone();
    // A sidecar opens no tab and is no drawing of the folder.
    let files = json!(["site/plans/host.dxf", "site/plans/refs/A.dxf"]);
    assert_eq!(workspace["folder"]["files"], files);
    assert_eq!(workspace["shx_fonts"], json!(["txt"]));
    assert_eq!(workspace.get("plot_styles"), None);
    // The text of the XREF is found in the drawing that shows it, and in its own.
    let found = ws.grep_json("wall type", Some("folder"), None).unwrap();
    let files: Vec<_> = found["matches"].as_array().unwrap().iter().collect();
    let files: Vec<_> = files.iter().map(|m| &m["file"]).collect();
    assert_eq!(files, ["site/plans/host.dxf", "site/plans/refs/A.dxf"]);

    let opened = ws.open_folder_file("site/plans/host.dxf").unwrap();
    let tab = opened["tab_id"].as_str().unwrap().to_owned();
    let layers = |ws: &MemWorkspace| -> Vec<String> {
        let info = ws.info_json(Some(&tab)).unwrap();
        let layers = info["layers"].as_array().unwrap().iter();
        layers
            .map(|l| l["name"].as_str().unwrap().to_owned())
            .collect()
    };
    assert_eq!(layers(&ws), ["0", "A|WALL"]);
    let info = ws.info_json(Some(&tab)).unwrap();
    let escaped = json!([{ "block": "OUT", "path": "..\\..\\outside.dxf" }]);
    assert_eq!(info["unresolved_xrefs"], escaped);
    assert_eq!(info["images"], json!([]));
    assert_eq!(status(ws.image(Some(&tab), 0)), 404);
    // Read again in another unit, the drawing still finds what it names in the folder.
    ws.set_tab_unit(&tab, "m").unwrap();
    assert_eq!(layers(&ws), ["0", "A|WALL"]);

    // A plot style is named for a viewport and for an export.
    let view = Aabb::new(0.0, 0.0, 100.0, 100.0);
    let flags = |plot_style| {
        let cadv = ws.viewport_cadv(Some(&tab), view, 1000, 1000, None, None, None, plot_style);
        cadv.map(|cadv| u16::from_le_bytes([cadv[6], cadv[7]]))
    };
    assert_eq!(flags(None).unwrap(), 0);
    assert_eq!(flags(Some("monochrome")).unwrap(), 2);
    assert_eq!(status(flags(Some("office.ctb"))), 400);
    let plotted = ws.export_bytes(
        "drawing_pdf",
        None,
        Some(&tab),
        NOW,
        None,
        None,
        Some("grayscale"),
        None,
    );
    assert!(plotted.unwrap().starts_with(b"%PDF-"));
    let unknown = ws.export_bytes(
        "drawing_pdf",
        None,
        Some(&tab),
        NOW,
        None,
        None,
        Some("x.ctb"),
        None,
    );
    assert_eq!(status(unknown), 400);

    assert_eq!(status(ws.register_plot_style("named.stb", b"")), 400);
    assert_eq!(status(ws.register_plot_style("broken.ctb", b"junk")), 400);
    assert_eq!(status(ws.register_shx("junk.shx", b"junk")), 400);
    let registered = ws.register_shx("Big.shx", &shapes_font()).unwrap();
    assert_eq!(
        registered,
        json!({ "name": "big", "shx_fonts": ["big", "txt"] })
    );
    cad::shx::clear_shx_registry();
}

#[test]
fn the_rows_of_a_table_are_paged_as_cad_tables_pages_them() {
    let schedules = fixture(SCHEDULES);
    let mut ws = MemWorkspace::default();
    let tab = open(&mut ws, "demo-schedule-table.dxf", &schedules);
    // Rows 1 and 2 of the five, with the merges that reach them in the rows of the whole table.
    let page = ws.table_json(Some(&tab), 0, Some(1), Some(2)).unwrap();
    let rebar = json!({
        "index": 0, "layout": "Model", "source": "grid", "bbox": [0.0, 54.0, 180.0, 110.0],
        "rows": 5, "cols": 5, "offset": 1, "has_more": true,
        "merges": [[2, 0, 4, 0], [2, 4, 4, 4]], "grid": page["grid"],
    });
    assert_eq!(page, rebar);
    let grid = page["grid"].as_array().unwrap();
    assert_eq!(grid.len(), 2);
    assert_eq!(grid[0], json!(["구분", "부호", "규격", "간격", "비고"]));
    assert_eq!(grid[1][0], "기초");

    // Without a tab it is the first one, and without offset and limit its first 50 rows.
    let whole = ws.table_json(None, 0, None, None).unwrap();
    assert_eq!(whole["grid"].as_array().unwrap().len(), 5);
    assert_eq!(whole["grid"][3], json!(["", "F2", "D19", "@250", ""]));
    assert_eq!(whole["merges"].as_array().unwrap().len(), 3);
    assert_eq!(
        (&whole["offset"], &whole["has_more"]),
        (&json!(0), &json!(false))
    );
    let last = ws.table_json(Some(&tab), 0, Some(4), Some(0)).unwrap();
    assert_eq!(last["grid"].as_array().unwrap().len(), 1);
    assert_eq!(last["has_more"], false);
    let past = ws.table_json(Some(&tab), 0, Some(9), None).unwrap();
    assert_eq!(
        (&past["grid"], &past["has_more"]),
        (&json!([]), &json!(false))
    );
    assert_eq!(
        ws.table_json(Some(&tab), 1, None, None).unwrap()["index"],
        1
    );

    let no_table = ws.table_json(Some(&tab), 2, None, None).unwrap_err();
    assert_eq!(no_table.status, 400);
    assert!(no_table.message.contains("of the 2 tables"), "{no_table:?}");
    assert_eq!(status(ws.table_json(Some("t9"), 0, None, None)), 404);

    // The engine of the page gives the same answer as text.
    let mut engine = WasmEngine::new();
    engine
        .open_file("demo-schedule-table.dxf", &schedules)
        .unwrap();
    let text = engine.table_json(Some(tab), 0, Some(1), Some(2)).unwrap();
    assert_eq!(text, page.to_string());
}

#[test]
fn diff_info_exposes_per_layer_counts_and_takeoff_deltas() {
    let rev1 = fixture("fixtures/local/demo-office-rev1.dxf");
    let rev2 = fixture("fixtures/local/demo-office-rev2.dxf");
    let mut ws = MemWorkspace::default();
    let opened = ws.open_diff("rev1.dxf", &rev1, "rev2.dxf", &rev2).unwrap();
    let tab = opened["opened_tab"].as_str().unwrap().to_owned();
    let info = ws.info_json(Some(&tab)).unwrap();
    let by_layer = info["diff_by_layer"].as_array().unwrap();
    assert!(!by_layer.is_empty());
    assert!(by_layer[0].get("layer").is_some());
    assert!(by_layer[0].get("added").is_some());
    let delta = &info["takeoff_delta"];
    assert!(
        delta
            .get("delta_length")
            .and_then(serde_json::Value::as_f64)
            .is_some()
    );
    assert!(delta["layers"].is_array());
    assert!(
        delta["layers"]
            .as_array()
            .unwrap()
            .iter()
            .any(|row| row.get("delta_length").is_some() && row.get("delta_area").is_some())
    );
}

// ── Editing ─────────────────────────────────────────────────────────────────

/// In millimeters: the block TAG of one line placed at (10, 10), a long line B5 that B6 crosses
/// at (30, 0), a circle, a quarter arc, and a text on NOTES.
const EDIT_PLAN: &str = "0 SECTION\n2 HEADER\n9 $ACADVER\n1 AC1015\n9 $INSUNITS\n70 4\n0 ENDSEC
    0 SECTION\n2 TABLES\n0 TABLE\n2 LAYER\n70 1
    0 LAYER\n2 NOTES\n70 0\n62 3\n6 CONTINUOUS
    0 ENDTAB\n0 ENDSEC
    0 SECTION\n2 BLOCKS
    0 BLOCK\n8 0\n2 TAG\n70 0\n10 0\n20 0
    0 LINE\n5 A1\n8 0\n10 0\n20 0\n11 4\n21 0
    0 ENDBLK\n8 0
    0 ENDSEC
    0 SECTION\n2 ENTITIES
    0 INSERT\n5 B1\n8 0\n2 TAG\n10 10\n20 10
    0 LINE\n5 B5\n8 0\n10 0\n20 0\n11 100\n21 0
    0 LINE\n5 B6\n8 0\n10 30\n20 -10\n11 30\n21 30
    0 CIRCLE\n5 C1\n8 0\n10 200\n20 0\n40 10
    0 ARC\n5 C2\n8 0\n10 300\n20 0\n40 10\n50 0\n51 90
    0 TEXT\n5 D1\n8 NOTES\n10 0\n20 100\n40 2.5\n1 NOTE-1
    0 ENDSEC\n0 EOF";

fn layer_names(ws: &MemWorkspace, tab: &str) -> Vec<String> {
    let info = ws.info_json(Some(tab)).unwrap();
    let layers = info["layers"].as_array().unwrap().iter();
    layers
        .map(|layer| layer["name"].as_str().unwrap().to_owned())
        .collect()
}

fn draw_on_new(ws: &mut MemWorkspace, tab: &str) -> serde_json::Value {
    let ops = json!({ "ops": [
        { "op": "add_line", "layer": "NEW", "x1": 0, "y1": 50, "x2": 10, "y2": 50 },
    ]});
    ws.edit(Some(tab), None, &ops.to_string()).unwrap()
}

#[test]
fn a_tab_is_snapped_selected_and_edited_as_cad_serve_does() {
    let plan = dxf(EDIT_PLAN);
    let mut ws = MemWorkspace::default();
    let id = open(&mut ws, "plan.dxf", &plan);
    let tab = Some(id.as_str());
    let content_key = ws.info_json(tab).unwrap()["content_key"].clone();
    let etag = create_markup(&mut ws, &id, &markup("plan.dxf", "before the edit", None));

    // Object snap, one mode at a time, and every mode when none is named.
    let snap = |x: f64, y: f64, modes: Option<&str>, last: Option<(f64, f64)>| SnapParams {
        x,
        y,
        tol: 1.0,
        modes: modes.map(str::to_owned),
        last_x: last.map(|last| last.0),
        last_y: last.map(|last| last.1),
        layers: None,
    };
    let hit = |x: f64, y: f64, kind: &str| json!({ "x": x, "y": y, "kind": kind });
    for (params, expected) in [
        (snap(99.6, 0.3, Some("end"), None), hit(100.0, 0.0, "end")),
        (snap(50.3, 0.2, Some("mid"), None), hit(50.0, 0.0, "mid")),
        (
            snap(200.3, 0.2, Some("center"), None),
            hit(200.0, 0.0, "center"),
        ),
        (snap(30.2, 0.3, Some("int"), None), hit(30.0, 0.0, "int")),
        (
            snap(80.3, 0.2, Some("perp"), Some((80.0, 50.0))),
            hit(80.0, 0.0, "perp"),
        ),
        (
            snap(200.2, 10.3, Some("quad"), None),
            hit(200.0, 10.0, "quad"),
        ),
        (
            snap(0.3, 100.2, Some("node"), None),
            hit(0.0, 100.0, "node"),
        ),
        (
            snap(70.0, 0.4, Some("nearest"), None),
            hit(70.0, 0.0, "nearest"),
        ),
        (snap(99.6, 0.3, None, None), hit(100.0, 0.0, "end")),
        (snap(70.0, 40.0, None, None), json!(null)),
    ] {
        assert_eq!(ws.snap_json(tab, &params).unwrap(), expected, "{params:?}");
    }
    assert_eq!(
        status(ws.snap_json(tab, &snap(0.0, 0.0, Some("tangent"), None))),
        400
    );
    assert_eq!(
        status(ws.snap_json(tab, &snap(f64::NAN, 0.0, None, None))),
        400
    );

    // Before any edit: a window, a crossing box, a block by its INSERT, and the grips of a line.
    let area = |[min_x, min_y, max_x, max_y]: [f64; 4], crossing: u8| BoxParams {
        min_x,
        min_y,
        max_x,
        max_y,
        crossing,
        layers: None,
    };
    let along = [-1.0, -1.0, 101.0, 1.0];
    let line = json!([
        { "index": 0, "kind": "endpoint", "x": 0.0, "y": 0.0 },
        { "index": 1, "kind": "endpoint", "x": 100.0, "y": 0.0 },
        { "index": 2, "kind": "midpoint", "x": 50.0, "y": 0.0 },
    ]);
    let window = ws.select_box_json(tab, None, &area(along, 0)).unwrap();
    let by_layer = json!({
        "layer": "0", "color": "by_layer", "lineweight": "by_layer", "linetype": "ByLayer",
    });
    let mut line_props = by_layer.clone();
    line_props["geom"] = json!({ "kind": "line", "x1": 0.0, "y1": 0.0, "x2": 100.0, "y2": 0.0 });
    assert_eq!(
        window,
        json!({ "handles": ["B5"], "grips": { "B5": line }, "props": { "B5": line_props } })
    );
    let crossing = ws.select_box_json(tab, None, &area(along, 1)).unwrap();
    assert_eq!(crossing["handles"], json!(["B5", "B6"]));
    let block = area([9.0, 9.0, 15.0, 11.0], 0);
    let block = ws.select_box_json(tab, Some("Model"), &block).unwrap();
    let placed = json!({ "B1": [{ "index": 0, "kind": "insert", "x": 10.0, "y": 10.0 }] });
    let selected = json!({ "handles": ["B1"], "grips": placed, "props": { "B1": by_layer } });
    assert_eq!(block, selected);
    let grips = ws.grips_json(tab, None, "B5").unwrap();
    assert_eq!(
        grips,
        json!({ "handle": "B5", "grips": line, "props": line_props })
    );
    assert_eq!(status(ws.grips_json(tab, None, "A1")), 400);
    let picked = ws
        .pick_json(tab, 12.0, 10.2, 1.0, None, None, None)
        .unwrap();
    let picked = (&picked["hit"]["handle"], &picked["hit"]["edit_handle"]);
    assert_eq!(picked, (&json!("A1"), &json!("B1")));
    let lines = EntityQuery {
        kind: Some("line".to_owned()),
        limit: Some(1),
        ..EntityQuery::default()
    };
    let lines = ws.query_json(tab, None, lines).unwrap();
    let row = json!({
        "handle": "A1", "edit_handle": "B1", "type": "LINE", "layer": "0",
        "bbox": [10.0, 10.0, 14.0, 10.0],
    });
    let page = json!({
        "unit": "mm", "total_matched": 3, "returned": 1, "offset": 0, "has_more": true,
        "entities": [row],
    });
    assert_eq!(lines, page);
    let boxed = ws.query_json(tab, Some("190,-10,210,10"), EntityQuery::default());
    assert_eq!(boxed.unwrap()["entities"][0]["handle"], "C1");
    assert_eq!(
        status(ws.query_json(tab, Some("1,2,x,4"), EntityQuery::default())),
        400
    );
    let export =
        |ws: &MemWorkspace| ws.export_bytes("modified_dxf", None, tab, NOW, None, None, None, None);
    assert_eq!(status(export(&ws)), 400);
    assert_eq!(status(ws.edit_undo(tab, None)), 400);

    // An edit shows at once, in a tab that keeps its id, its content key, and its markup.
    let summary = draw_on_new(&mut ws, &id);
    let drawn = summary["created_handles"][0].as_str().unwrap().to_owned();
    let state = |summary: &serde_json::Value| {
        ["dirty", "can_undo", "can_redo"].map(|key| summary[key].as_bool().unwrap())
    };
    assert_eq!(state(&summary), [true, true, false]);
    let bounds = json!({ "min_x": 0.0, "min_y": 50.0, "max_x": 10.0, "max_y": 50.0 });
    assert_eq!(summary["bbox"], bounds);
    assert_eq!(layer_names(&ws, &id), ["0", "NEW", "NOTES"]);
    let kept = |ws: &MemWorkspace| {
        let info = ws.info_json(tab).unwrap();
        (info["tab_id"].clone(), info["content_key"].clone())
    };
    assert_eq!(kept(&ws), (json!(id), content_key.clone()));
    assert_eq!(ws.get_markup(tab).unwrap()["etag"], etag);
    assert_eq!(
        ws.grips_json(tab, None, &drawn).unwrap()["grips"][1]["x"],
        10.0
    );
    assert_eq!(
        state(&ws.edit_undo(tab, None).unwrap()),
        [false, false, true]
    );
    assert_eq!(layer_names(&ws, &id), ["0", "NOTES"]);
    assert_eq!(status(ws.grips_json(tab, None, &drawn)), 400);
    assert_eq!(
        state(&ws.edit_redo(tab, None).unwrap()),
        [true, true, false]
    );
    assert_eq!(status(ws.edit_redo(tab, None)), 400);
    assert_eq!(layer_names(&ws, &id), ["0", "NEW", "NOTES"]);
    // A batch with an operation that fails, and a body that is no batch, change nothing.
    let failing = json!({ "ops": [
        { "op": "add_circle", "cx": 0, "cy": 0, "r": 1 },
        { "op": "erase", "handles": ["FFFF"] },
    ]});
    let failed = ws.edit(tab, None, &failing.to_string()).unwrap_err();
    assert_eq!(failed.status, 400);
    assert!(failed.message.contains("FFFF"), "{failed:?}");
    assert_eq!(status(ws.edit(tab, None, "{}")), 400);
    assert_eq!(layer_names(&ws, &id), ["0", "NEW", "NOTES"]);

    // Another unit reads the edited drawing again, and the edits stay.
    assert_eq!(ws.set_tab_unit(&id, "m").unwrap()["unit"], "m");
    assert_eq!(layer_names(&ws, &id), ["0", "NEW", "NOTES"]);
    assert_eq!(kept(&ws), (json!(id), content_key));
    assert_eq!(ws.info_json(tab).unwrap()["unit"], "m");

    // The edited drawing is exported as a DXF file that reads back with the edit in it.
    let file_type = json!({ "extension": "dxf", "content_type": "application/dxf" });
    assert_eq!(export_file_type("modified_dxf").unwrap(), file_type);
    let exported = export(&ws).unwrap();
    let reread = cad::load::load_drawing_bytes("out.dxf", &exported, None).unwrap();
    assert!(reread.layers.contains_key("NEW"));
    assert_eq!(reread.entities.len(), 7);

    // Only one drawing, in Model Space, is edited or selected.
    let diff = ws
        .open_diff("plan.dxf", &plan, "plan.dxf", &exported)
        .unwrap();
    let diff = diff["opened_tab"].as_str().unwrap().to_owned();
    for (tab, layout) in [(diff.as_str(), None), (id.as_str(), Some("Sheet"))] {
        let tab = Some(tab);
        assert_eq!(status(ws.edit(tab, layout, &failing.to_string())), 400);
        assert_eq!(status(ws.edit_undo(tab, layout)), 400);
        assert_eq!(status(ws.edit_redo(tab, layout)), 400);
        assert_eq!(
            status(ws.select_box_json(tab, layout, &area(along, 0))),
            400
        );
        assert_eq!(status(ws.grips_json(tab, layout, "B5")), 400);
    }
    assert_eq!(status(ws.edit_undo(Some("t9"), None)), 404);

    // The engine of the page gives the same answers as text.
    let mut engine = WasmEngine::new();
    engine.open_file("plan.dxf", &plan).unwrap();
    let t1 = || Some("t1".to_owned());
    let text = engine.grips_json(t1(), "B5", None).unwrap();
    assert_eq!(text, grips.to_string());
    let text = engine.select_box_json(t1(), &along, false, None, None);
    assert_eq!(text.unwrap(), window.to_string());
    let text = engine.snap_json(t1(), 80.3, 0.2, 1.0, None, Some(80.0), Some(50.0), None);
    assert_eq!(text.unwrap(), hit(80.0, 0.0, "perp").to_string());
    let line = Some("line".to_owned());
    let text = engine.query_json(
        t1(),
        None,
        line,
        None,
        None,
        None,
        None,
        None,
        None,
        None,
        Some(1),
        None,
    );
    assert_eq!(text.unwrap(), page.to_string());
    let ops = json!({ "ops": [{ "op": "erase", "handles": ["B5"] }] }).to_string();
    let text = engine.edit_json(t1(), None, &ops).unwrap();
    assert!(text.contains(r#""removed_handles":["B5"]"#), "{text}");
    assert!(
        engine
            .edit_undo(t1(), None)
            .unwrap()
            .contains(r#""can_redo":true"#)
    );
    assert!(
        engine
            .edit_redo(t1(), None)
            .unwrap()
            .contains(r#""can_redo":false"#)
    );
}

/// In millimeters. B1 is cut by B2 on WALL and by B3 on HIDE; B4 stops short of B5; C1 with C2
/// and C3 with C4 would meet at a corner; D1 is an open polyline; E1 and E2 share an end.
const DRAFT_PLAN: &str = "0 SECTION\n2 HEADER\n9 $ACADVER\n1 AC1015\n9 $INSUNITS\n70 4\n0 ENDSEC
    0 SECTION\n2 TABLES\n0 TABLE\n2 LAYER\n70 2
    0 LAYER\n2 WALL\n70 0\n62 1\n6 CONTINUOUS
    0 LAYER\n2 HIDE\n70 0\n62 3\n6 CONTINUOUS
    0 ENDTAB\n0 ENDSEC
    0 SECTION\n2 ENTITIES
    0 LINE\n5 B1\n8 0\n10 0\n20 0\n11 100\n21 0
    0 LINE\n5 B2\n8 WALL\n10 30\n20 -10\n11 30\n21 10
    0 LINE\n5 B3\n8 HIDE\n10 60\n20 -10\n11 60\n21 10
    0 LINE\n5 B4\n8 0\n10 0\n20 20\n11 40\n21 20
    0 LINE\n5 B5\n8 0\n10 50\n20 12\n11 50\n21 30
    0 LINE\n5 C1\n8 0\n10 0\n20 40\n11 20\n21 40
    0 LINE\n5 C2\n8 0\n10 30\n20 50\n11 30\n21 70
    0 LINE\n5 C3\n8 0\n10 0\n20 100\n11 20\n21 100
    0 LINE\n5 C4\n8 0\n10 30\n20 110\n11 30\n21 130
    0 LWPOLYLINE\n5 D1\n8 0\n90 3\n70 0\n10 200\n20 0\n10 210\n20 0\n10 210\n20 10
    0 LINE\n5 E1\n8 0\n10 300\n20 0\n11 310\n21 0
    0 LINE\n5 E2\n8 0\n10 310\n20 0\n11 310\n21 10
    0 CIRCLE\n5 F1\n8 0\n10 400\n20 0\n40 10
    0 LINE\n5 A7\n8 0\n10 500\n20 0\n11 510\n21 0
    0 ENDSEC\n0 EOF";

#[test]
fn a_tab_is_drafted_and_exported_as_a_dwg_file_as_cad_serve_does() {
    let plan = dxf(DRAFT_PLAN);
    let mut ws = MemWorkspace::default();
    let id = open(&mut ws, "plan.dxf", &plan);
    let tab = Some(id.as_str());
    let listed = |summary: &serde_json::Value, key: &str| -> Vec<String> {
        let handles = summary[key].as_array().unwrap().iter();
        handles.map(|h| h.as_str().unwrap().to_owned()).collect()
    };
    let points = |ws: &MemWorkspace, tab: Option<&str>, handle: &str| -> Vec<[f64; 2]> {
        let grips = ws.grips_json(tab, None, handle).unwrap();
        let grips = grips["grips"].as_array().unwrap().iter();
        let round = |v: &serde_json::Value| (v.as_f64().unwrap() * 1e6).round() / 1e6 + 0.0;
        grips.map(|g| [round(&g["x"]), round(&g["y"])]).collect()
    };
    let layer = |ws: &MemWorkspace, name: &str| {
        let info = ws.info_json(tab).unwrap();
        let mut layers = info["layers"].as_array().unwrap().iter();
        layers.find(|layer| layer["name"] == name).cloned()
    };

    // Before an edit there is no DWG to export, and a layer has what the drawing shows of it.
    assert_eq!(status(ws.export_dwg(tab)), 400);
    let export = |ws: &MemWorkspace, kind: &str| {
        ws.export_bytes(kind, None, tab, NOW, None, None, None, None)
    };
    assert_eq!(status(export(&ws, "modified_dwg")), 400);
    let file_type = json!({ "extension": "dwg", "content_type": "application/acad" });
    assert_eq!(export_file_type("modified_dwg").unwrap(), file_type);
    let presets = json!(["CONTINUOUS", "DASHED", "CENTER", "HIDDEN", "DOT"]);
    assert_eq!(ws.info_json(tab).unwrap()["linetypes"], presets);
    let wall = json!({
        "name": "WALL", "color": "#ff0000", "visible": true, "doc_on": true, "frozen": false,
        "lineweight": "0.25", "linetype": "CONTINUOUS",
    });
    assert_eq!(layer(&ws, "WALL"), Some(wall));

    // A quick trim cuts at the nearest edge on the layers the page shows.
    let quick = |shown: serde_json::Value| {
        let ops = json!([{ "op": "trim", "target": "B1", "pick_point": [10, 0] }]);
        json!({ "ops": ops, "visible_layers": shown }).to_string()
    };
    let alone = ws.edit(tab, None, &quick(json!(["0"]))).unwrap_err();
    assert_eq!(alone.status, 400);
    assert!(alone.message.contains("B1"), "{alone:?}");
    let cut = ws.edit(tab, None, &quick(json!(["0", "HIDE"]))).unwrap();
    assert_eq!(listed(&cut, "removed_handles"), ["B1"]);
    let rest = listed(&cut, "created_handles");
    assert_eq!(points(&ws, tab, &rest[0])[..2], [[60.0, 0.0], [100.0, 0.0]]);

    // Every other operation of v0.17, as one batch.
    let draft = json!({ "ops": [
        { "op": "offset", "handle": "B4", "distance": 5, "side_point": [20, 30] },
        { "op": "extend", "target": "B4", "boundary_edges": ["B5"], "pick_point": [39, 20] },
        { "op": "fillet", "first": "C1", "second": "C2", "radius": 5, "pick1": [10, 40], "pick2": [30, 60] },
        { "op": "chamfer", "first": "C3", "second": "C4", "dist1": 4, "dist2": 6, "pick1": [10, 100], "pick2": [30, 120] },
        { "op": "stretch", "handles": ["D1"], "crossing_box": [205, -5, 215, 15], "dx": 5, "dy": 0 },
        { "op": "join", "handles": ["E1", "E2"] },
        { "op": "break", "handle": "F1", "p1": [410, 0], "p2": [400, 10] },
        { "op": "explode", "handles": ["D1"] },
        { "op": "array_rect", "handles": ["A7"], "cols": 3, "rows": 2, "col_spacing": 20, "row_spacing": 10 },
        { "op": "array_polar", "handles": ["A7"], "cx": 500, "cy": -50, "count": 4, "total_angle_deg": 360 },
        { "op": "add_dim_linear", "layer": "DIM", "p1": [0, 20], "p2": [50, 20], "line_pos": [25, 35] },
        { "op": "add_dim_aligned", "layer": "DIM", "p1": [0, 40], "p2": [30, 80], "line_pos": [0, 80] },
        { "op": "add_dim_radius", "layer": "DIM", "center": [400, 0], "chord_point": [410, 0] },
        { "op": "add_dim_diameter", "layer": "DIM", "p1": [390, 0], "p2": [410, 0] },
        { "op": "add_hatch", "layer": "FILL", "boundary": [[600, 0], [640, 0], [640, 30]], "color": "aci:2" },
        { "op": "add_hatch", "layer": "FILL", "boundary": [[700, 0], [740, 0], [740, 30]], "solid": false, "pattern": "cross" },
        { "op": "set_properties", "handles": ["B4"], "layer": "PROP", "color": "#102030", "lineweight": "0.35", "linetype": "hidden" },
        { "op": "upsert_layer", "name": "NEW", "color": "aci:5", "lineweight": "0.50", "linetype": "CENTER", "on": false, "frozen": true },
        { "op": "upsert_layer", "name": "GONE" },
        { "op": "delete_layer", "name": "gone" },
    ]});
    let drafted = ws.edit(tab, None, &draft.to_string()).unwrap();
    let created = listed(&drafted, "created_handles");
    assert_eq!(created.len(), 21, "{drafted}");
    assert_eq!(
        listed(&drafted, "removed_handles"),
        ["E1", "E2", "F1", "D1"]
    );
    assert_eq!(
        listed(&drafted, "modified_handles"),
        ["B4", "C1", "C2", "C3", "C4"]
    );
    assert_eq!(points(&ws, tab, "B4")[..2], [[0.0, 20.0], [50.0, 20.0]]);
    assert_eq!(points(&ws, tab, "C1")[1], [25.0, 40.0]);
    assert_eq!(points(&ws, tab, "C3")[1], [26.0, 100.0]);
    let [linear, aligned, radius, diameter] = &created[15..19] else {
        panic!("four dimensions in {created:?}");
    };

    // Dimensions are dragged and moved by their grips, and say what they are drawn with.
    let moves = json!({ "ops": [
        { "op": "move_grip", "handle": linear, "grip_index": 1, "x": 80, "y": 20 },
        { "op": "move", "handles": [linear], "dx": 0, "dy": 10 },
        { "op": "rotate", "handles": [radius], "cx": 400, "cy": 0, "angle_deg": 90 },
        { "op": "scale", "handles": [diameter], "cx": 400, "cy": 0, "factor": 2 },
        { "op": "mirror", "handles": [aligned], "x1": 0, "y1": 0, "x2": 0, "y2": 1 },
        { "op": "copy", "handles": [linear], "dx": 0, "dy": 30 },
    ]});
    let moved = ws.edit(tab, None, &moves.to_string()).unwrap();
    let copy = &listed(&moved, "created_handles")[0];
    assert_eq!(points(&ws, tab, linear)[..2], [[0.0, 30.0], [80.0, 30.0]]);
    assert_eq!(points(&ws, tab, copy)[..2], [[0.0, 60.0], [80.0, 60.0]]);
    assert_eq!(points(&ws, tab, radius), [[400.0, 0.0], [400.0, 10.0]]);
    assert_eq!(points(&ws, tab, diameter), [[380.0, 0.0], [420.0, 0.0]]);
    assert_eq!(points(&ws, tab, aligned)[..2], [[0.0, 40.0], [-30.0, 80.0]]);
    let one = ws.grips_json(tab, None, linear).unwrap();
    let kinds: Vec<&str> = one["grips"]
        .as_array()
        .unwrap()
        .iter()
        .map(|g| g["kind"].as_str().unwrap())
        .collect();
    assert_eq!(kinds, ["endpoint", "endpoint", "dimline", "text"]);
    let dim_props = json!({
        "layer": "DIM", "color": "by_layer", "lineweight": "by_layer", "linetype": "ByLayer",
    });
    assert_eq!(one["props"], dim_props);
    let around = BoxParams {
        min_x: 370.0,
        min_y: -30.0,
        max_x: 430.0,
        max_y: 30.0,
        crossing: 1,
        layers: None,
    };
    let boxed = ws.select_box_json(tab, None, &around).unwrap();
    for dim in [radius, diameter] {
        assert_eq!(boxed["props"][dim], dim_props, "{boxed}");
        assert_eq!(boxed["grips"][dim].as_array().unwrap().len(), 2, "{boxed}");
    }
    let line = ws.grips_json(tab, None, "B4").unwrap();
    let line_props = json!({
        "layer": "PROP", "color": "#102030", "lineweight": "0.35", "linetype": "HIDDEN",
        "geom": { "kind": "line", "x1": 0.0, "y1": 20.0, "x2": 50.0, "y2": 20.0 },
    });
    assert_eq!(line["props"], line_props);

    // The info of the tab says what the file now sets on a layer, and names its linetypes.
    let new = json!({
        "name": "NEW", "color": "#0000ff", "visible": false, "doc_on": false, "frozen": true,
        "lineweight": "0.50", "linetype": "CENTER",
    });
    assert_eq!(layer(&ws, "NEW"), Some(new));
    assert_eq!(layer(&ws, "GONE"), None);
    assert_eq!(layer(&ws, "WALL").unwrap()["lineweight"], "default");
    let info = ws.info_json(tab).unwrap();
    let linetypes = info["linetypes"].as_array().unwrap();
    for name in ["CENTER", "HIDDEN", "DASHED", "DOT"] {
        assert!(linetypes.contains(&json!(name)), "{name}: {linetypes:?}");
    }
    assert!(linetypes.len() > 5, "{linetypes:?}");

    // The DWG file comes with the count of its header, and reads back whole: the reader of
    // `cad` fails on a record it would have to skip, and what it recovers is an error it notes.
    let (dwg, warned) = ws.export_dwg(tab).unwrap();
    assert_eq!(warned, 0);
    assert_eq!(export(&ws, "modified_dwg").unwrap(), dwg);
    let read = |name: &str, bytes: &[u8]| {
        let doc = cad::load::read_document_bytes(name, bytes).unwrap();
        let errors = doc.notifications.error_count();
        assert_eq!(errors, 0, "{name}: {:?}", doc.notifications);
        let entities = doc.model_space_entities();
        let mut handles: Vec<u64> = entities.map(|e| e.common().handle.value()).collect();
        handles.sort_unstable();
        handles
    };
    let handles = read("out.dwg", &dwg);
    assert_eq!(
        handles,
        read("out.dxf", &export(&ws, "modified_dxf").unwrap())
    );
    assert_eq!(handles.len(), 14 + 1 + 21 + 1 - 5);
    let again = open(&mut ws, "out.dwg", &dwg);
    let reopened = Some(again.as_str());
    for handle in &handles {
        let hex = format!("{handle:X}");
        assert_eq!(points(&ws, reopened, &hex), points(&ws, tab, &hex), "{hex}");
    }
    let names = layer_names(&ws, &again);
    for name in ["DIM", "FILL", "NEW", "PROP"] {
        assert!(names.iter().any(|layer| layer == name), "{name}: {names:?}");
    }

    // The engine of the page gives the file and the count together.
    let mut engine = WasmEngine::new();
    engine.open_file("plan.dxf", &plan).unwrap();
    let t1 = || Some("t1".to_owned());
    let text = engine.edit_json(t1(), None, &quick(json!(["0", "HIDE"])));
    assert!(text.unwrap().contains(r#""removed_handles":["B1"]"#));
    engine.edit_json(t1(), None, &draft.to_string()).unwrap();
    engine.edit_json(t1(), None, &moves.to_string()).unwrap();
    let exported = engine.export_modified_dwg(t1()).unwrap();
    assert_eq!((exported.diagnostics, exported.bytes == dwg), (0, true));
}

#[test]
fn an_edited_folder_drawing_keeps_what_it_names_in_the_folder() {
    // The host shows a drawing of the folder and one above it; the plan shows an image.
    let host = dxf("0 SECTION\n2 BLOCKS
        0 BLOCK\n8 0\n2 A\n70 4\n10 0\n20 0\n1 refs\\A.dxf
        0 ENDBLK\n8 0
        0 BLOCK\n8 0\n2 OUT\n70 4\n10 0\n20 0\n1 ..\\..\\outside.dxf
        0 ENDBLK\n8 0
        0 ENDSEC
        0 SECTION\n2 ENTITIES
        0 INSERT\n5 10\n8 0\n2 A\n10 50\n20 0
        0 INSERT\n5 12\n8 0\n2 OUT\n10 0\n20 0
        0 ENDSEC\n0 EOF");
    let wall = dxf("0 SECTION\n2 TABLES\n0 TABLE\n2 LAYER\n70 1
        0 LAYER\n2 WALL\n70 0\n62 1\n6 CONTINUOUS
        0 ENDTAB\n0 ENDSEC
        0 SECTION\n2 ENTITIES
        0 LINE\n5 24\n8 WALL\n10 0\n20 10\n11 0\n21 90
        0 ENDSEC\n0 EOF");
    let pictured = dxf("0 SECTION\n2 ENTITIES
        0 IMAGE\n5 32\n100 AcDbEntity\n8 0\n100 AcDbRasterImage\n90 0
        10 10\n20 10\n30 0\n11 20\n21 0\n31 0\n12 0\n22 20\n32 0\n13 2\n23 2
        340 500\n70 5\n280 0\n281 50\n282 50\n283 0
        0 ENDSEC
        0 SECTION\n2 OBJECTS
        0 IMAGEDEF\n5 500\n100 AcDbRasterImageDef\n90 0\n1 photo.png\n10 2\n20 2\n11 1\n21 1
        280 1\n281 0
        0 ENDSEC\n0 EOF");
    let png = photo(2, 2, ImageFormat::Png);
    let mut ws = MemWorkspace::default();
    ws.begin_folder(None);
    for (path, bytes) in [
        ("site/host.dxf", &host),
        ("site/refs/A.dxf", &wall),
        ("site/plan.dxf", &pictured),
        ("site/photo.png", &png),
    ] {
        ws.push_folder_file(path, bytes.clone());
    }
    ws.finish_folder().unwrap();

    for file in ["site/host.dxf", "site/plan.dxf"] {
        let opened = ws.open_folder_file(file).unwrap();
        let id = opened["tab_id"].as_str().unwrap().to_owned();
        let tab = Some(id.as_str());
        let before = ws.info_json(tab).unwrap();
        let layers = layer_names(&ws, &id);
        let mut with_new = layers.clone();
        with_new.push("NEW".to_owned());
        let check = |ws: &MemWorkspace, step: &str, expected: &[String], unit: &str| {
            let info = ws.info_json(tab).unwrap();
            for key in [
                "tab_id",
                "content_key",
                "file",
                "images",
                "unresolved_xrefs",
                "unresolved_images",
            ] {
                assert_eq!(info[key], before[key], "{key} of {file} after {step}");
            }
            assert_eq!(layer_names(ws, &id), expected, "{file} after {step}");
            assert_eq!(info["unit"], unit, "{file} after {step}");
        };
        draw_on_new(&mut ws, &id);
        check(&ws, "edit", &with_new, "mm");
        ws.edit_undo(tab, None).unwrap();
        check(&ws, "undo", &layers, "mm");
        ws.edit_redo(tab, None).unwrap();
        check(&ws, "redo", &with_new, "mm");
        ws.set_tab_unit(&id, "m").unwrap();
        check(&ws, "unit", &with_new, "m");
        ws.edit_undo(tab, None).unwrap();
        check(&ws, "undo in meters", &layers, "m");
    }
    assert_eq!(layer_names(&ws, "t1"), ["0", "A|WALL"]);
    let escaped = json!([{ "block": "OUT", "path": "..\\..\\outside.dxf" }]);
    assert_eq!(
        ws.info_json(Some("t1")).unwrap()["unresolved_xrefs"],
        escaped
    );
    let info = ws.info_json(Some("t2")).unwrap();
    assert_eq!(info["images"].as_array().unwrap().len(), 1, "{info}");
    assert_eq!(info["unresolved_images"], json!([]));
    assert_eq!(ws.image(Some("t2"), 0).unwrap().0, "image/png");
}

#[test]
fn v20_publish_restored_dwg_folder_tab_and_mark_exact_export() {
    let mut ws = MemWorkspace::default();
    ws.begin_folder(Some("site".to_owned()));
    ws.push_folder_file("site/core.dwg", fixture(LEVEL_2));
    ws.finish_folder().unwrap();
    assert!(
        ws.publish(r#"{"scope":"folder"}"#)
            .unwrap()
            .starts_with(b"%PDF")
    );
    ws.open_folder_file("site/core.dwg").unwrap();
    let tab = Some("t1");
    ws.set_tab_unit("t1", "cm").unwrap();
    let original = ws.info_json(tab).unwrap();
    assert_eq!(original["savable"], false);
    let restored = ws.restore_draft(tab, &lines_dxf(&[("WALL", 5.)])).unwrap();
    assert_eq!(restored["info"]["unit"], "cm");
    assert_eq!(restored["info"]["content_key"], original["content_key"]);
    assert_eq!(restored["dirty"], true);
    let rev = ws.rev_id(tab).unwrap();
    let body = json!({"ops":[{"op":"add_layout","name":"Draft"},{"op":"add_viewport","layout":"Draft","center":[50,50],"view_center":[50,5],"width":100,"height":100,"scale":1,"clip_circle":[50,50,50]}]});
    ws.edit(tab, Some("Layout1"), &body.to_string()).unwrap();
    let marked = ws
        .mark_saved(tab, &json!({"rev_id":rev}).to_string())
        .unwrap();
    assert_eq!(marked["dirty"], true);
    let current = ws.rev_id(tab).unwrap();
    let marked = ws
        .mark_saved(tab, &json!({"rev_id":current}).to_string())
        .unwrap();
    assert_eq!(marked["dirty"], false);
    for scope in ["tab", "folder"] {
        let body = json!({"scope":scope,"layouts":["Draft"]});
        assert!(ws.publish(&body.to_string()).unwrap().starts_with(b"%PDF"));
    }
    let report = ws.audit(tab, "{}").unwrap();
    assert!(report["report"]["checked_entities"].is_number());
    assert_eq!(ws.rev_id(tab).unwrap(), current);
    let fixed = ws.audit(tab, r#"{"fix":true}"#).unwrap();
    assert_eq!(fixed["edit"]["dirty"], true);
    let (bytes, _) = ws
        .wblock(tab, r#"{"handles":["A5"],"format":"dwg"}"#)
        .unwrap();
    assert!(bytes.starts_with(b"AC"));
}

#[test]
fn mesh_envelope_stl_and_profile_exports_match_the_tab() {
    let mut ws = MemWorkspace::default();
    let bytes = sheet_dxf(
        "0 3DFACE\n5 61\n8 0\n10 0\n20 0\n30 0\n11 3\n21 0\n31 0\n12 0\n22 4\n32 2\n13 0\n23 4\n33 2",
    );
    let id = open(&mut ws, "mesh.dxf", &bytes);
    let tab = Some(id.as_str());
    assert_eq!(ws.info_json(tab).unwrap()["mesh3d"]["triangle_count"], 1);
    let envelope = ws.mesh3d_bundle(tab).unwrap();
    let n = u32::from_le_bytes(envelope[..4].try_into().unwrap()) as usize;
    let stl = ws
        .export_bytes("mesh_stl", None, tab, NOW, None, None, None, None)
        .unwrap();
    assert_eq!(stl, envelope[4 + n..]);
    assert_eq!(
        export_file_type("mesh_stl").unwrap()["content_type"],
        "model/stl"
    );
    let dim = |h, space| {
        format!(
            "0 DIMENSION\n5 {h}\n67 {space}\n8 DIM\n10 0\n20 5\n11 50\n21 5\n70 32\n1 200\n42 100\n100 AcDbAlignedDimension\n13 0\n23 0\n14 100\n24 0\n100 AcDbRotatedDimension"
        )
    };
    let bytes = sheet_dxf(&format!("{}\n{}", dim(81, 0), dim(82, 1)));
    let id = open(&mut ws, "dimensions.dxf", &bytes);
    let tab = Some(id.as_str());
    assert_eq!(status(ws.mesh3d_bundle(tab)), 400);
    assert_eq!(
        status(ws.export_bytes("mesh_stl", None, tab, NOW, None, None, None, None)),
        400
    );
    let findings = ws.lint_json(tab, "compliance").unwrap();
    assert_eq!(findings["by_rule"]["dim-override"], 2, "{findings}");
    for layout in ["Model", "Sheet"] {
        assert!(
            findings["findings"]
                .as_array()
                .unwrap()
                .iter()
                .any(|f| f["layout"] == layout
                    && f["rule"] == "dim-override"
                    && f["bbox"].is_object())
        );
    }
    for profile in ["default", "iso13567", "aia", "ks"] {
        assert!(ws.lint_json(tab, profile).unwrap()["by_rule"]["dim-override"].is_null());
    }
    let book = ws
        .export_bytes(
            "lint_xlsx",
            None,
            tab,
            NOW,
            None,
            None,
            None,
            Some("compliance"),
        )
        .unwrap();
    assert!(book.starts_with(b"PK"));
    assert_eq!(status(ws.lint_json(tab, "bogus")), 400);
}

#[test]
fn generated_tabs_keep_separate_content_and_undo() {
    let mut ws = MemWorkspace::default();
    ws.open_diff("old.dxf", &lines_dxf(&[]), "plan.dxf", &plan())
        .unwrap();
    let original = ws.info_json(Some("t1")).unwrap();
    assert_eq!(
        status(ws.run_script(Some("t1"), r#"{"script":"ZOOM E"}"#)),
        400
    );
    let result = ws
        .diff_revclouds(Some("t1"), r#"{"tag_prefix":"R"}"#)
        .unwrap();
    let tab = Some("t2");
    assert_eq!(result["tab_id"], "t2");
    assert_eq!(result["info"]["file"], "plan-revcloud.dxf");
    assert_ne!(result["info"]["content_key"], original["content_key"]);
    assert_eq!(
        result["count"],
        original["clusters"].as_array().unwrap().len()
    );
    assert_eq!(result["edit"]["can_undo"], true);
    assert_eq!(result["edit"]["dirty"], true);
    assert_eq!(status(ws.diff_revclouds(tab, "{}")), 400);
    let bytes = ws
        .export_bytes("modified_dxf", None, tab, NOW, None, None, None, None)
        .unwrap();
    let reopened = open(&mut ws, "plan-revcloud.dxf", &bytes);
    assert_eq!(
        ws.info_json(Some(&reopened)).unwrap()["content_key"],
        result["info"]["content_key"]
    );
    assert_eq!(ws.edit_undo(tab, None).unwrap()["dirty"], false);
    assert!(ws.run_script(tab, r#"{"script":"ZOOM E"}"#).unwrap()["edit"].is_null());
    assert_eq!(ws.edit_redo(tab, None).unwrap()["dirty"], true);
    let scripted = ws
        .run_script(tab, r#"{"script":"REVCLOUD 0,0 10,0 5,5 C"}"#)
        .unwrap();
    assert_eq!(scripted["report"]["commands_run"], 1);
    assert_eq!(
        scripted["edit"]["created_handles"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    assert_eq!(ws.info_json(Some("t1")).unwrap(), original);
}

#[test]
fn pdf_into_new_and_overridden_tabs() {
    let mut ws = MemWorkspace::default();
    let id = open(&mut ws, "base.dxf", &plan());
    ws.set_tab_unit(&id, "in").unwrap();
    let pdf = br#"%PDF-1.7
1 0 obj
<< /Type /Catalog /Pages 2 0 R >>
endobj
2 0 obj
<< /Type /Pages /Kids [3 0 R] /Count 1 >>
endobj
3 0 obj
<< /Type /Page /Parent 2 0 R /MediaBox [0 0 100 100] /Resources << >> /Contents 4 0 R >>
endobj
4 0 obj
<< /Length 17 >>
stream
10 10 m 82 10 l S
endstream
endobj
xref
0 5
0000000000 65535 f
0000000009 00000 n
0000000058 00000 n
0000000115 00000 n
0000000219 00000 n
trailer
<< /Size 5 /Root 1 0 R >>
startxref
286
%%EOF"#;
    let fresh = ws.import_pdf(None, "sheet.pdf", pdf, "{}").unwrap();
    assert_eq!(fresh["info"]["file"], "sheet.dxf");
    assert_eq!(fresh["info"]["unit"], "mm");
    assert_eq!(fresh["summary"]["lines"], 1);
    assert_eq!(fresh["edit"]["can_undo"], true);
    let prior = ws.info_json(Some(&id)).unwrap();
    assert_ne!(prior["content_key"], fresh["info"]["content_key"]);
    let imported = ws
        .import_pdf(Some(&id), "sheet.pdf", pdf, r#"{"scale":2}"#)
        .unwrap();
    assert_eq!(imported["tab_id"], id);
    assert_eq!(imported["info"]["unit"], "in");
    assert_eq!(imported["info"]["content_key"], prior["content_key"]);
    let b = &imported["edit"]["bbox"];
    assert!((b["max_x"].as_f64().unwrap() - b["min_x"].as_f64().unwrap() - 2.).abs() < 1e-6);
    assert_eq!(ws.edit_undo(Some(&id), None).unwrap()["dirty"], false);
    assert_eq!(status(ws.import_pdf(None, "bad.pdf", b"bad", "{}")), 400);
    assert_eq!(ws.workspace_json()["tabs"].as_array().unwrap().len(), 2);
}

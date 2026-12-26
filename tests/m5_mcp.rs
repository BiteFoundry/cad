//! M5 regressions: MCP tool catalog, read-only policy, the fifteen tools before v0.19 (the two
//! create tools are in `v19_mcp_create.rs`), and path confinement.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use bitefoundry_docx::DocxDocument;
use bitefoundry_mcp::{SUPPORTED_PROTOCOL_VERSIONS, dispatch_request};
use bitefoundry_xlsx::XlsxWorkbook;
use cad::markup::sidecar_path_for;
use cad::mcp::CadMcpHandler;
use serde_json::{Value, json};

const PIER: &str = "local/sample-bridge-pier.dxf";
const GROUND: &str = "open/contoso-cc0/Ground.dwg";
const LEVEL_2: &str = "open/contoso-cc0/Level_2.dwg";
const MULTI_SHEET: &str = "local/demo-multi-sheet.dxf";
const SCHEDULES: &str = "local/demo-schedule-table.dxf";
const SAMPLE: &str = "open/acadsharp-mit/sample_AC1032.dwg";
const READ_TOOLS: [&str; 12] = [
    "cad_info",
    "cad_query",
    "cad_measure",
    "cad_diff",
    "cad_takeoff",
    "cad_render_png",
    "cad_markup_list",
    "cad_grep",
    "cad_lint",
    "cad_sheets",
    "cad_tables",
    "cad_coord",
];
const WRITE_TOOLS: [&str; 9] = [
    "cad_markup_add",
    "cad_export",
    "cad_sanitize",
    "cad_edit",
    "cad_create_2d",
    "cad_create_3d",
    "cad_extrude_3d",
    "cad_script",
    "cad_import_pdf",
];

struct Server {
    handler: CadMcpHandler,
    read_only: bool,
}

impl Server {
    fn new(root: impl Into<PathBuf>, read_only: bool) -> Self {
        let handler = CadMcpHandler::new(root.into()).unwrap();
        Self { handler, read_only }
    }

    fn fixtures() -> Self {
        Self::new("fixtures", true)
    }

    async fn request(&self, method: &str, params: Value) -> Value {
        let config = CadMcpHandler::server_config(self.read_only);
        let versions = SUPPORTED_PROTOCOL_VERSIONS;
        let response =
            dispatch_request(json!(1), method, params, &config, &self.handler, versions).await;
        serde_json::from_str(&response.to_json_string()).unwrap()
    }

    async fn tool_names(&self) -> Vec<String> {
        let response = self.request("tools/list", json!({})).await;
        let tools = response["result"]["tools"].as_array().unwrap();
        let names = tools.iter().map(|t| t["name"].as_str().unwrap().to_owned());
        names.collect()
    }

    async fn call(&self, name: &str, args: Value) -> Value {
        let params = json!({ "name": name, "arguments": args });
        self.request("tools/call", params).await["result"].take()
    }

    /// The structured output of a call that succeeds within the response cap.
    async fn ok(&self, name: &str, args: Value) -> Value {
        let result = self.call(name, args).await;
        assert_eq!(result["isError"], false, "{name}: {result}");
        let output = &result["structuredContent"];
        assert!(output.get("truncated").is_none(), "{name}: {output}");
        output.clone()
    }

    async fn err(&self, name: &str, args: Value) -> String {
        let result = self.call(name, args).await;
        assert_eq!(result["isError"], true, "{name}: {result}");
        result["content"][0]["text"].as_str().unwrap().to_owned()
    }
}

/// A fresh root directory holding a copy of the sample drawing.
fn root_with_pier(test: &str) -> PathBuf {
    let parent = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("m5_{test}"));
    let _ = fs::remove_dir_all(&parent);
    let root = parent.join("root");
    fs::create_dir_all(&root).unwrap();
    fs::copy(Path::new("fixtures").join(PIER), root.join("pier.dxf")).unwrap();
    root
}

fn crack() -> Value {
    json!({
        "file": "pier.dxf", "code": "C-01", "kind": "C", "geometry": "line",
        "points": [[1.25, 2.000000001], [3.5, 4.75]],
        "width_mm": 0.3, "length_m": 1.25, "count_ea": 2,
        "member": "교각 P1", "memo": "수직 균열", "inspector": "점검자",
    })
}

fn assert_near(value: &Value, expected: f64) {
    let actual = value.as_f64().unwrap();
    assert!((actual - expected).abs() < 1e-4, "{actual} != {expected}");
}

fn png_of(result: &Value) -> Vec<u8> {
    let content = result["content"].as_array().unwrap();
    let image = content.iter().find(|c| c["type"] == "image").unwrap();
    assert_eq!(image["mimeType"], "image/png");
    let png = STANDARD.decode(image["data"].as_str().unwrap()).unwrap();
    assert!(png.starts_with(b"\x89PNG"));
    png
}

// ── Catalog and policy ──────────────────────────────────────────────────────

#[tokio::test]
async fn read_only_mode_hides_and_refuses_the_write_tools() {
    let root = root_with_pier("read_only");
    let stdio = Server::new(&root, false);
    let all = stdio.tool_names().await;
    assert_eq!(all, [&READ_TOOLS[..], &WRITE_TOOLS[..]].concat());
    assert_eq!(all.len(), 21);
    // The tools that need the viewer of `cad serve` are neither listed nor answered.
    for live in ["cad_focus", "cad_viewer_state"] {
        let call = json!({ "name": live, "arguments": {} });
        let refused = stdio.request("tools/call", call).await;
        let message = refused["error"]["message"].as_str().unwrap();
        assert!(message.contains("unknown tool"), "{live}: {refused}");
    }

    let server = Server::new(&root, true);
    assert_eq!(server.tool_names().await, READ_TOOLS);
    let export = json!({ "kind": "svg", "file": "pier.dxf", "output": "out.svg" });
    let sanitize = json!({ "file": "pier.dxf", "output": "clean.dxf" });
    let draw = json!([{ "op": "add_circle", "cx": 0, "cy": 0, "r": 1 }]);
    let edit = json!({ "file": "pier.dxf", "output": "edited.dxf", "operations": draw });
    let line = json!([{ "type": "line", "x1": 0, "y1": 0, "x2": 1, "y2": 1 }]);
    let create_2d = json!({ "file": "new.dxf", "entities": line });
    let create_3d = json!({ "file": "new.stl", "parts": [{ "type": "box", "size": [1, 1, 1] }] });
    for (tool, args) in [
        ("cad_markup_add", crack()),
        ("cad_export", export),
        ("cad_sanitize", sanitize),
        ("cad_edit", edit),
        ("cad_create_2d", create_2d),
        ("cad_create_3d", create_3d),
        ("cad_extrude_3d", json!({"file":"pier.dxf","out":"new.stl"})),
        (
            "cad_script",
            json!({"script":"ZOOM E","out_file":"new.dxf"}),
        ),
        (
            "cad_import_pdf",
            json!({"in_file":"test.pdf","out_file":"new.dxf"}),
        ),
    ] {
        let error = server.err(tool, args).await;
        assert!(error.contains("read-only"), "{error}");
    }
    assert_eq!(fs::read_dir(&root).unwrap().count(), 1);
}

#[test]
fn stdio_server_answers_on_the_cad_binary() {
    let mut child = Command::new(env!("CARGO_BIN_EXE_cad"))
        .args(["mcp", "--read-only", "--root", "fixtures"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let call = json!({ "name": "cad_info", "arguments": { "file": PIER } });
    let requests = [
        json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list" }),
        json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/call", "params": call }),
    ];
    let mut stdin = child.stdin.take().unwrap();
    for request in requests {
        writeln!(stdin, "{request}").unwrap();
    }
    drop(stdin);
    let output = child.wait_with_output().unwrap();
    assert!(output.status.success());
    let stdout = String::from_utf8(output.stdout).unwrap();
    let replies: Vec<Value> = stdout
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(replies.len(), 2);
    assert_eq!(replies[0]["result"]["tools"].as_array().unwrap().len(), 12);
    assert_eq!(replies[1]["result"]["isError"], false);
}

// ── Read tools ──────────────────────────────────────────────────────────────

#[tokio::test]
async fn info_and_query_describe_real_drawings() {
    let server = Server::fixtures();
    let info = server.ok("cad_info", json!({ "file": GROUND })).await;
    let counts = info["entity_counts"].as_object().unwrap();
    let entities: u64 = counts.values().map(|n| n.as_u64().unwrap()).sum();
    assert!(entities > 20_000, "{info}");
    assert_eq!(info["world_bbox"].as_array().unwrap().len(), 4);

    let page = |offset: usize| json!({ "file": PIER, "limit": 5, "offset": offset });
    let first = server.ok("cad_query", page(0)).await;
    assert_eq!(first["entities"].as_array().unwrap().len(), 5);
    assert_eq!(first["total_matched"], 135);
    assert_eq!(first["has_more"], true);
    let last = server.ok("cad_query", page(130)).await;
    assert_eq!(last["entities"].as_array().unwrap().len(), 5);
    assert_eq!(last["has_more"], false);
    assert_ne!(first["entities"], last["entities"]);

    let texts = json!({ "file": PIER, "entity_type": "text", "limit": 200 });
    let texts = server.ok("cad_query", texts).await;
    let row = &texts["entities"][0];
    let content = row["text"].as_str().unwrap();
    let filter = json!({
        "file": PIER, "text_contains": content, "layer": row["layer"], "bbox": row["bbox"],
    });
    let found = server.ok("cad_query", filter).await;
    let found = found["entities"].as_array().unwrap();
    assert!(found.contains(row), "{found:?}");
    assert!(found.iter().all(|e| e["layer"] == row["layer"]));

    let error = server
        .err("cad_query", json!({ "file": PIER, "colour": "red" }))
        .await;
    assert!(error.contains("colour"), "{error}");
}

#[tokio::test]
async fn default_query_page_fits_the_response_cap_on_a_large_drawing() {
    let query = Server::fixtures()
        .ok("cad_query", json!({ "file": GROUND }))
        .await;
    assert_eq!(query["entities"].as_array().unwrap().len(), 50);
    assert!(query["total_matched"].as_u64().unwrap() > 25_000);
}

#[tokio::test]
async fn measure_reports_distances_and_layer_quantities() {
    let server = Server::fixtures();
    let points = json!({
        "file": PIER, "input_unit": "m", "out_unit": "mm", "point_a": [0, 0], "point_b": [3, 4],
    });
    let distance = server.ok("cad_measure", points).await;
    assert_near(&distance["distance"], 5000.0);
    assert!(distance.get("total_length").is_none());

    let layer = json!({ "file": PIER, "layer": "outline" });
    let layer = server.ok("cad_measure", layer).await;
    assert_near(&layer["total_length"], 172.252002);
    assert_near(&layer["closed_area"], 53.484);

    let half = json!({ "file": PIER, "point_a": [0, 0] });
    assert!(server.err("cad_measure", half).await.contains("point_b"));
}

#[tokio::test]
async fn diff_and_takeoff_fit_the_response_cap() {
    let server = Server::fixtures();
    let files = json!({ "old_file": GROUND, "new_file": LEVEL_2 });
    let diff = server.ok("cad_diff", files).await;
    assert!(diff["summary"]["added"].as_u64().unwrap() > 0, "{diff}");
    let clusters = diff["clusters"].as_array().unwrap();
    assert!(!clusters.is_empty() && clusters.len() <= 20);
    assert!(diff["cluster_count"].as_u64().unwrap() >= clusters.len() as u64);
    assert!(diff["total_text_changes"].is_u64());
    assert!(diff["text_changes"].is_array());
    assert!(!diff["by_layer"].as_array().unwrap().is_empty());
    assert!(diff["takeoff"]["delta_length"].is_f64());

    let same = json!({ "old_file": PIER, "new_file": PIER });
    let same = server.ok("cad_diff", same).await;
    assert_eq!(same["summary"]["unchanged"], 135);
    assert_eq!(same["clusters"], json!([]));

    let takeoff = server.ok("cad_takeoff", json!({ "file": PIER })).await;
    let layers = takeoff["layers"].as_array().unwrap();
    let outline = layers.iter().find(|l| l["layer"] == "OUTLINE").unwrap();
    assert_near(&outline["total_length"], 172.252002);
    let page = json!({ "file": GROUND, "limit": 5 });
    let page = server.ok("cad_takeoff", page).await;
    assert_eq!(page["blocks"].as_array().unwrap().len(), 5);
    assert_eq!(page["has_more"], true);
    server.ok("cad_takeoff", json!({ "file": GROUND })).await;
}

#[tokio::test]
async fn grep_pages_matches_across_a_folder() {
    let server = Server::fixtures();
    let page = |limit: usize, offset: usize| {
        json!({
            "path": "open/acadsharp-mit", "query": "multileader", "limit": limit, "offset": offset,
        })
    };
    let first = server.ok("cad_grep", page(2, 0)).await;
    assert_eq!(first["query"], "multileader");
    assert_eq!(first["files_scanned"], 9);
    assert_eq!(first["total_matches"], 135);
    assert_eq!((&first["limit"], &first["offset"]), (&json!(2), &json!(0)));
    assert_eq!(first["errors"], json!([]));
    let row = &first["matches"][0];
    assert_eq!(row["layout"], "Model");
    assert_eq!(row["handle"], "B1A");
    assert_eq!(row["text"], "MULTILEADER TEST");
    assert_near(&row["x"], 178.999342);
    let last = server.ok("cad_grep", page(2, 134)).await;
    assert_eq!(last["matches"].as_array().unwrap().len(), 1);

    // The reported name works as the `file` of the other tools.
    server.ok("cad_info", json!({ "file": row["file"] })).await;

    let default = json!({ "path": ".", "query": "multileader" });
    let default = server.ok("cad_grep", default).await;
    assert_eq!(default["matches"].as_array().unwrap().len(), 50);
    let one = json!({ "path": "open/acadsharp-mit/sample_AC1032.dwg", "query": "17" });
    let one = server.ok("cad_grep", one).await;
    assert_eq!(one["total_matches"], 1);
    let empty = json!({ "path": ".", "query": "" });
    assert!(server.err("cad_grep", empty).await.contains("query"));
}

#[tokio::test]
async fn lint_pages_findings_and_reads_a_layer_standard() {
    let server = Server::fixtures();
    let first = server.ok("cad_lint", json!({ "file": GROUND })).await;
    assert_eq!(first["unit"], "mm");
    assert_eq!(first["by_rule"]["duplicate-geometry"], 641);
    assert_eq!(first["by_rule"]["unit-assumed"], 1);
    assert_eq!(first["summary"]["total"], 642);
    assert_eq!(first["findings"].as_array().unwrap().len(), 50);
    assert_eq!(
        (&first["offset"], &first["has_more"]),
        (&json!(0), &json!(true))
    );
    let last = json!({ "file": GROUND, "limit": 100, "offset": 600 });
    let last = server.ok("cad_lint", last).await;
    assert_eq!(last["findings"].as_array().unwrap().len(), 42);
    assert_eq!(last["has_more"], false);
    // The findings are sorted, so the one about the whole drawing closes the list.
    assert_eq!(last["findings"][41]["rule"], "unit-assumed");

    let demo = server.ok("cad_lint", json!({ "file": MULTI_SHEET })).await;
    let rules: Vec<_> = demo["findings"].as_array().unwrap().iter().collect();
    let rules: Vec<_> = rules.iter().map(|f| f["rule"].as_str().unwrap()).collect();
    assert_eq!(
        rules,
        ["duplicate-geometry", "layer-zero", "unclosed-polyline"]
    );
    assert_eq!(demo["findings"][2]["detail"], "2.00 mm");

    let root = root_with_pier("lint");
    fs::write(
        root.join("rules.json"),
        r#"{ "allowed_layer_prefixes": ["A-"] }"#,
    )
    .unwrap();
    fs::write(root.join("typo.json"), r#"{ "allowed_prefixes": ["A-"] }"#).unwrap();
    let server = Server::new(&root, true);
    let plain = server.ok("cad_lint", json!({ "file": "pier.dxf" })).await;
    assert_eq!(plain["summary"]["errors"], 0);
    let checked = json!({ "file": "pier.dxf", "rules": "rules.json" });
    let checked = server.ok("cad_lint", checked).await;
    assert!(
        checked["summary"]["errors"].as_u64().unwrap() > 0,
        "{checked}"
    );
    assert_eq!(checked["findings"][0]["rule"], "layer-name");
    assert_eq!(checked["findings"][0]["severity"], "error");
    for (rules, problem) in [
        ("typo.json", "allowed_prefixes"),
        ("../rules.json", "outside --root"),
    ] {
        let error = json!({ "file": "pier.dxf", "rules": rules });
        let error = server.err("cad_lint", error).await;
        assert!(error.contains(problem), "{error}");
    }
}

#[tokio::test]
async fn sheets_lists_a_drawing_or_a_folder() {
    let server = Server::fixtures();
    let one = server
        .ok("cad_sheets", json!({ "path": MULTI_SHEET }))
        .await;
    assert_eq!(
        (&one["files_scanned"], &one["total_sheets"]),
        (&json!(1), &json!(3))
    );
    let sheet = &one["sheets"][1];
    assert_eq!(
        Path::new(sheet["file"].as_str().unwrap()),
        Path::new(MULTI_SHEET)
    );
    assert_eq!(sheet["index"], 2);
    assert_eq!(sheet["sheet_no"], "A-102");
    assert_eq!(
        (&sheet["title"], &sheet["rev"]),
        (&json!("2F OFFICE PLAN"), &json!(""))
    );
    assert_eq!(sheet["source"], "block_frame");
    assert_eq!(sheet["bbox"]["min_x"], 90_000.0);
    // The reported name works as the `file` of the other tools.
    server
        .ok("cad_info", json!({ "file": sheet["file"] }))
        .await;

    let page = json!({ "path": "local/demo-sheets", "limit": 2 });
    let folder = server.ok("cad_sheets", page).await;
    assert_eq!(
        (&folder["files_scanned"], &folder["total_sheets"]),
        (&json!(3), &json!(3))
    );
    assert_eq!(
        (&folder["has_more"], &folder["errors"]),
        (&json!(true), &json!([]))
    );
    let numbers: Vec<_> = folder["sheets"].as_array().unwrap().iter().collect();
    let numbers: Vec<_> = numbers
        .iter()
        .map(|s| s["sheet_no"].as_str().unwrap())
        .collect();
    assert_eq!(numbers, ["A-101", "A-102"]);
    assert_eq!(folder["sheets"][0]["source"], "layout");
    let rest = json!({ "path": "local/demo-sheets", "offset": 2 });
    let rest = server.ok("cad_sheets", rest).await;
    assert_eq!(rest["sheets"][0]["sheet_no"], "S-201");
    assert_eq!(rest["has_more"], false);

    let none = server.ok("cad_sheets", json!({ "path": PIER })).await;
    assert_eq!(
        (&none["total_sheets"], &none["sheets"]),
        (&json!(0), &json!([]))
    );
    let outside = server.err("cad_sheets", json!({ "path": ".." })).await;
    assert!(outside.contains("outside --root"), "{outside}");
}

#[tokio::test]
async fn tables_are_listed_and_the_rows_of_one_are_paged() {
    let server = Server::fixtures();
    let list = server.ok("cad_tables", json!({ "file": SCHEDULES })).await;
    assert_eq!(
        (&list["total_tables"], &list["offset"], &list["has_more"]),
        (&json!(2), &json!(0), &json!(false))
    );
    let rebar = json!({
        "index": 0, "layout": "Model", "source": "grid", "bbox": [0.0, 54.0, 180.0, 110.0],
        "rows": 5, "cols": 5, "title": "기초 배근표",
    });
    assert_eq!(list["tables"][0], rebar);
    let second = json!({ "file": SCHEDULES, "limit": 1, "offset": 1 });
    let second = server.ok("cad_tables", second).await;
    assert_eq!(second["tables"][0]["index"], 1);
    assert_eq!(second["tables"][0]["title"], "창호일람표");
    assert_eq!(second["has_more"], false);

    // Rows 1 and 2 of the five, with the merges that reach them in the rows of the whole table.
    let page = json!({ "file": SCHEDULES, "table": 0, "limit": 2, "offset": 1 });
    let page = server.ok("cad_tables", page).await;
    assert_eq!((&page["rows"], &page["cols"]), (&json!(5), &json!(5)));
    assert_eq!(
        (&page["offset"], &page["has_more"]),
        (&json!(1), &json!(true))
    );
    assert_eq!(page["merges"], json!([[2, 0, 4, 0], [2, 4, 4, 4]]));
    let grid = page["grid"].as_array().unwrap();
    assert_eq!(grid[0], json!(["구분", "부호", "규격", "간격", "비고"]));
    assert_eq!(
        (&grid[1][0], &grid[1][3]),
        (&json!("기초"), &json!("@200 (상부)"))
    );
    assert!(
        grid[1][4]
            .as_str()
            .unwrap()
            .ends_with("10. 시공 전 감리 승인")
    );
    assert_eq!(grid.len(), 2);
    let whole = json!({ "file": SCHEDULES, "table": 0 });
    let whole = server.ok("cad_tables", whole).await;
    assert_eq!(whole["grid"].as_array().unwrap().len(), 5);
    assert_eq!(whole["grid"][3], json!(["", "F2", "D19", "@250", ""]));
    assert_eq!(whole["merges"].as_array().unwrap().len(), 3);
    assert_eq!(whole["has_more"], false);
    assert!(whole.get("handle").is_none() && whole.get("title").is_none());

    // A native table is named by its handle.
    let native = server.ok("cad_tables", json!({ "file": SAMPLE })).await;
    assert_eq!(native["total_tables"], 2);
    assert_eq!(native["tables"][0]["source"], "native");
    assert!(native["tables"][0]["handle"].is_string());
    let native = json!({ "file": SAMPLE, "table": 1 });
    let native = server.ok("cad_tables", native).await;
    assert!(native["handle"].is_string());
    assert_eq!(native["grid"].as_array().unwrap().len(), native["rows"]);

    let none = server.ok("cad_tables", json!({ "file": PIER })).await;
    assert_eq!(
        (&none["total_tables"], &none["tables"]),
        (&json!(0), &json!([]))
    );
    let error = server.err("cad_tables", json!({ "file": SCHEDULES, "table": 2 }));
    assert!(error.await.contains("'table': 2"));
}

#[tokio::test]
async fn a_table_of_long_rows_is_paged_inside_the_response_cap() {
    // 40 rows of 4 cells, 30 x 10 each, every cell with some 260 characters: 40,000 in all.
    let mut dxf = String::from(
        "0\nSECTION\n2\nHEADER\n9\n$ACADVER\n1\nAC1015\n9\n$INSUNITS\n70\n4\n0\nENDSEC\n\
         0\nSECTION\n2\nENTITIES\n",
    );
    let mut handle = 0x100;
    let mut entity = |kind: &str, body: String| {
        handle += 1;
        dxf += &format!("0\n{kind}\n5\n{handle:X}\n8\n0\n{body}");
    };
    for y in (0..=400).step_by(10) {
        entity("LINE", format!("10\n0\n20\n{y}\n11\n120\n21\n{y}\n"));
    }
    for x in (0..=120).step_by(30) {
        entity("LINE", format!("10\n{x}\n20\n0\n11\n{x}\n21\n400\n"));
    }
    for (row, col) in (0..40).flat_map(|row| (0..4).map(move |col| (row, col))) {
        let (x, y) = (col * 30 + 3, (39 - row) * 10 + 3);
        let text = format!("R{row}C{col} {}", "x".repeat(250));
        entity("TEXT", format!("10\n{x}\n20\n{y}\n40\n3\n1\n{text}\n"));
    }
    dxf += "0\nENDSEC\n0\nEOF\n";
    let root = root_with_pier("tables_cap");
    fs::write(root.join("long.dxf"), dxf).unwrap();
    let server = Server::new(&root, true);

    // The default page would hold all 40 rows; each page ends before the cap, and the next one
    // starts where it ended. `ok` refuses an answer that the cap cut.
    let mut rows: Vec<Value> = Vec::new();
    let mut pages = 0;
    loop {
        let page = json!({ "file": "long.dxf", "table": 0, "offset": rows.len() });
        let page = server.ok("cad_tables", page).await;
        assert!(page.to_string().chars().count() < 32_000);
        let grid = page["grid"].as_array().unwrap();
        assert!(!grid.is_empty() && grid.len() < 40, "{} rows", grid.len());
        rows.extend(grid.iter().cloned());
        pages += 1;
        if page["has_more"] == false {
            break;
        }
    }
    assert_eq!((rows.len(), pages), (40, 2));
    for (i, row) in rows.iter().enumerate() {
        let first = row[0].as_str().unwrap();
        assert!(first.starts_with(&format!("R{i}C0 ")), "{first}");
    }
}

#[tokio::test]
async fn render_png_returns_an_image_block() {
    let server = Server::fixtures();
    let plain = server
        .call("cad_render_png", json!({ "file": PIER, "theme": "dark" }))
        .await;
    let plain_png = png_of(&plain);
    let size = image::load_from_memory(&plain_png).unwrap();
    assert_eq!((size.width(), size.height()), (1024, 768));

    let args = json!({ "file": LEVEL_2, "diff_old": GROUND, "width": 320, "height": 240 });
    let diff = png_of(&server.call("cad_render_png", args).await);
    let size = image::load_from_memory(&diff).unwrap();
    assert_eq!((size.width(), size.height()), (320, 240));

    let bbox = &plain["structuredContent"]["bbox"];
    let (x, y) = (bbox[0].as_f64().unwrap(), bbox[1].as_f64().unwrap());
    let zoom = json!({ "file": PIER, "theme": "dark", "bbox": [x, y, x + 1.0, y + 1.0] });
    assert_ne!(
        png_of(&server.call("cad_render_png", zoom).await),
        plain_png
    );
}

// ── Write tools ─────────────────────────────────────────────────────────────

#[tokio::test]
async fn markup_add_round_trips_model_coordinates() {
    let root = root_with_pier("markup");
    let server = Server::new(&root, false);
    let file = json!({ "file": "pier.dxf" });
    let empty = server.ok("cad_markup_list", file.clone()).await;
    assert_eq!((&empty["etag"], &empty["total"]), (&Value::Null, &json!(0)));

    let added = server.ok("cad_markup_add", crack()).await;
    let second = server.ok("cad_markup_add", crack()).await;
    assert_ne!(added["id"], second["id"]);
    assert_ne!(added["etag"], second["etag"]);

    let list = server.ok("cad_markup_list", file).await;
    assert_eq!(list["etag"], second["etag"]);
    assert_eq!(list["total"], 2);
    let defect = &list["defects"][0];
    assert_eq!(defect["id"], added["id"]);
    for (key, value) in crack().as_object().unwrap() {
        if key != "file" {
            assert_eq!(&defect[key], value, "{key}");
        }
    }
    let updated_at = defect["updated_at"].as_str().unwrap();
    assert!(updated_at.starts_with("20") && updated_at.ends_with('Z'));

    let sidecar = fs::read(sidecar_path_for(&root.join("pier.dxf"))).unwrap();
    let sidecar: Value = serde_json::from_slice(&sidecar).unwrap();
    assert_eq!(sidecar["defects"][0]["points"], crack()["points"]);

    let mut short = crack();
    short["points"] = json!([[0, 0]]);
    let error = server.err("cad_markup_add", short).await;
    assert!(error.contains("points"), "{error}");
}

#[tokio::test]
async fn export_writes_every_kind() {
    let root = root_with_pier("export");
    let server = Server::new(&root, false);
    server.ok("cad_markup_add", crack()).await;
    let original = fs::read(root.join("pier.dxf")).unwrap();
    fs::copy(root.join("pier.dxf"), root.join("old.dxf")).unwrap();
    let sheets = Path::new("fixtures").join(MULTI_SHEET);
    fs::copy(sheets, root.join("sheets.dxf")).unwrap();
    let schedules = Path::new("fixtures").join(SCHEDULES);
    fs::copy(schedules, root.join("schedules.dxf")).unwrap();

    for (kind, output) in [
        ("drawing_pdf", "drawing.pdf"),
        ("diff_pdf", "diff.pdf"),
        ("report_pdf", "report.pdf"),
        ("takeoff_xlsx", "takeoff.xlsx"),
        ("diff_xlsx", "diff.xlsx"),
        ("report_docx", "report.docx"),
        ("png", "view.png"),
        ("svg", "view.svg"),
        ("lint_xlsx", "lint.xlsx"),
        ("sheets_xlsx", "sheets.xlsx"),
        ("sheets_pdf", "sheets.pdf"),
        ("tables_xlsx", "tables.xlsx"),
        ("diff_docx", "diff.docx"),
    ] {
        let mut args = json!({ "kind": kind, "file": "pier.dxf", "output": output });
        if kind == "sheets_pdf" {
            // The pier has no sheets to print.
            let error = server.err("cad_export", args.clone()).await;
            assert!(error.contains("no sheets"), "{error}");
            assert!(!root.join(output).exists());
            args["file"] = json!("sheets.dxf");
        }
        if kind == "tables_xlsx" {
            // Nor has it a table.
            let error = server.err("cad_export", args.clone()).await;
            assert!(error.contains("no tables were detected"), "{error}");
            assert!(!root.join(output).exists());
            args["file"] = json!("schedules.dxf");
        }
        if kind.starts_with("diff") {
            let error = server.err("cad_export", args.clone()).await;
            assert!(error.contains("old_file"), "{error}");
            args["old_file"] = json!("old.dxf");
        }
        let written = server.ok("cad_export", args).await;
        let path = root.join(output);
        let bytes = fs::read(&path).unwrap();
        assert_eq!(written["bytes"], bytes.len());
        assert_eq!(
            Path::new(written["output"].as_str().unwrap()),
            path.canonicalize().unwrap()
        );
        match path.extension().unwrap().to_str().unwrap() {
            "pdf" => {
                assert!(bytes.starts_with(b"%PDF-"));
                // A page for each of the three sheets.
                let pages = b"/Type/Pages/Count 3";
                let has_three = bytes.windows(pages.len()).any(|w| w == pages);
                assert_eq!(has_three, kind == "sheets_pdf", "{kind}");
            }
            "xlsx" => {
                let sheets = XlsxWorkbook::open(&path).unwrap().sheet_names().len();
                let expected = match kind {
                    "diff_xlsx" => 6,
                    "lint_xlsx" => 2,
                    "sheets_xlsx" => 1,
                    "tables_xlsx" => 2,
                    _ => 3,
                };
                assert_eq!(sheets, expected, "{kind}");
            }
            "docx" => drop(DocxDocument::open(&path).unwrap()),
            "png" => assert!(bytes.starts_with(b"\x89PNG")),
            _ => assert!(String::from_utf8(bytes).unwrap().contains("<svg")),
        }
    }
    assert_eq!(fs::read(root.join("pier.dxf")).unwrap(), original);
}

#[tokio::test]
async fn sanitize_writes_a_new_copy_and_replaces_no_file() {
    let root = root_with_pier("sanitize");
    fs::copy(Path::new("fixtures").join(SAMPLE), root.join("sample.dwg")).unwrap();
    let original = fs::read(root.join("sample.dwg")).unwrap();
    let server = Server::new(&root, false);
    let drawn = server.ok("cad_info", json!({ "file": "sample.dwg" })).await;

    let clean = json!({ "file": "sample.dwg", "output": "clean.dwg" });
    let report = server.ok("cad_sanitize", clean.clone()).await;
    assert_eq!(report["format"], "dwg");
    assert_eq!(
        Path::new(report["output"].as_str().unwrap()),
        root.join("clean.dwg").canonicalize().unwrap()
    );
    assert!(report["xdata_records_removed"].is_u64(), "{report}");
    // The copy draws what the drawing does.
    let copy = server.ok("cad_info", json!({ "file": "clean.dwg" })).await;
    assert_eq!(copy["entity_counts"], drawn["entity_counts"]);

    let dropped = json!({
        "file": "pier.dxf", "output": "no-outline.dxf",
        "drop_layers": ["OUTLINE"], "keep_third_party_xdata": true,
    });
    let dropped = server.ok("cad_sanitize", dropped).await;
    assert_eq!(
        (&dropped["format"], &dropped["layers_dropped"]),
        (&json!("dxf_ascii"), &json!(1))
    );
    assert!(
        dropped["entities_dropped"].as_u64().unwrap() > 0,
        "{dropped}"
    );

    // Neither the copy made before, nor the drawing itself, nor any other file is written over.
    for (output, refusal) in [
        ("clean.dwg", "already exists"),
        ("sample.dwg", "already exists"),
        ("pier.dxf", "must be a .dwg file"),
        ("clean.dxf", "must be a .dwg file"),
        ("../clean.dwg", "outside --root"),
    ] {
        let args = json!({ "file": "sample.dwg", "output": output });
        let error = server.err("cad_sanitize", args).await;
        assert!(error.contains(refusal), "{output}: {error}");
    }
    assert_eq!(fs::read(root.join("sample.dwg")).unwrap(), original);
    assert_eq!(fs::read_dir(&root).unwrap().count(), 4);
    assert!(!root.with_file_name("clean.dwg").exists());
}

#[tokio::test]
async fn edit_writes_a_new_dxf_and_replaces_no_file() {
    let root = root_with_pier("edit");
    fs::copy(Path::new("fixtures").join(SAMPLE), root.join("sample.dwg")).unwrap();
    let original = fs::read(root.join("pier.dxf")).unwrap();
    let server = Server::new(&root, false);

    // A line is named by the edit_handle that cad_query gives it.
    let line = json!({ "file": "pier.dxf", "entity_type": "line", "limit": 1 });
    let line = server.ok("cad_query", line).await["entities"][0].clone();
    let ops = json!([
        { "op": "add_circle", "layer": "EDIT", "cx": 1, "cy": 2, "r": 3 },
        { "op": "move", "handles": [line["edit_handle"]], "dx": 10, "dy": 0 },
    ]);
    let args = |output: &str, ops: &Value| json!({ "file": "pier.dxf", "output": output, "operations": ops });
    let edited = server.ok("cad_edit", args("edited.dxf", &ops)).await;
    assert_eq!(
        Path::new(edited["output"].as_str().unwrap()),
        root.join("edited.dxf").canonicalize().unwrap()
    );
    assert_eq!(edited["created_handles"].as_array().unwrap().len(), 1);
    assert_eq!(edited["modified_handles"], json!([line["edit_handle"]]));
    assert_eq!(edited["removed_handles"], json!([]));
    assert!(edited["bbox"]["max_x"].is_f64(), "{edited}");
    // The copy holds both edits, and the drawing itself is as it was.
    let drawn = json!({ "file": "edited.dxf", "layer": "EDIT" });
    let drawn = server.ok("cad_query", drawn).await;
    assert_eq!(drawn["total_matched"], 1);
    assert_eq!(drawn["entities"][0]["type"], "CIRCLE");
    assert_eq!(drawn["entities"][0]["bbox"], json!([-2.0, -1.0, 4.0, 5.0]));
    let moved = json!({ "file": "edited.dxf", "entity_type": "line", "limit": 1 });
    let moved = server.ok("cad_query", moved).await["entities"][0].clone();
    assert_eq!(moved["handle"], line["handle"]);
    assert_near(&moved["bbox"][0], line["bbox"][0].as_f64().unwrap() + 10.0);
    assert_eq!(fs::read(root.join("pier.dxf")).unwrap(), original);
    // A DWG is edited into a DXF file too.
    let from_dwg = json!({ "file": "sample.dwg", "output": "sample.dxf", "operations": [ops[0]] });
    server.ok("cad_edit", from_dwg).await;
    let info = server.ok("cad_info", json!({ "file": "sample.dxf" })).await;
    assert!(
        info["entity_counts"]["CIRCLE"].as_u64().unwrap() > 0,
        "{info}"
    );

    // Neither the copy made before, nor the drawing itself, nor any other file is written over,
    // and a batch that fails writes nothing.
    for (output, refusal) in [
        ("edited.dxf", "must be a new .dxf file"),
        ("pier.dxf", "must be a new .dxf file"),
        ("edited.txt", "must be a new .dxf file"),
        ("../edited.dxf", "outside --root"),
    ] {
        let error = server.err("cad_edit", args(output, &ops)).await;
        assert!(error.contains(refusal), "{output}: {error}");
    }
    let failing = json!([ops[0], { "op": "erase", "handles": ["FFFFFF"] }]);
    let error = server.err("cad_edit", args("failed.dxf", &failing)).await;
    assert!(error.contains("FFFFFF"), "{error}");
    let unknown = json!([{ "op": "weld", "handles": [] }]);
    let error = server.err("cad_edit", args("failed.dxf", &unknown)).await;
    assert!(error.contains("operations"), "{error}");
    assert_eq!(fs::read_dir(&root).unwrap().count(), 4);
    assert!(!root.with_file_name("edited.dxf").exists());
}

// ── Path confinement ────────────────────────────────────────────────────────

#[tokio::test]
async fn paths_outside_the_root_are_refused() {
    let root = root_with_pier("outside");
    let outside = root.with_file_name("outside.dxf");
    fs::copy(root.join("pier.dxf"), &outside).unwrap();
    let server = Server::new(&root, false);
    let absolute = outside.to_str().unwrap();

    for path in ["../outside.dxf", absolute] {
        for (tool, args) in [
            ("cad_info", json!({ "file": path })),
            (
                "cad_diff",
                json!({ "old_file": path, "new_file": "pier.dxf" }),
            ),
            (
                "cad_render_png",
                json!({ "file": "pier.dxf", "diff_old": path }),
            ),
            ("cad_markup_list", json!({ "file": path })),
            ("cad_grep", json!({ "path": path, "query": "a" })),
        ] {
            let error = server.err(tool, args).await;
            assert!(error.contains("outside --root"), "{tool}: {error}");
        }
    }
    let folder = json!({ "path": "..", "query": "a" });
    let error = server.err("cad_grep", folder).await;
    assert!(error.contains("outside --root"), "{error}");
    let export = json!({ "kind": "svg", "file": "pier.dxf", "output": "../out.svg" });
    let error = server.err("cad_export", export).await;
    assert!(error.contains("outside --root"), "{error}");
    assert!(!root.with_file_name("out.svg").exists());
}

#[cfg(unix)]
#[tokio::test]
async fn links_leading_out_of_the_root_are_refused() {
    let root = root_with_pier("links");
    let outside = root.with_file_name("outside.dxf");
    let secret = root.with_file_name("secret.json");
    fs::copy(root.join("pier.dxf"), &outside).unwrap();
    fs::write(&secret, "{}").unwrap();
    std::os::unix::fs::symlink(&outside, root.join("link.dxf")).unwrap();
    std::os::unix::fs::symlink(&secret, sidecar_path_for(&root.join("pier.dxf"))).unwrap();
    let server = Server::new(&root, false);

    let report = json!({ "kind": "report_pdf", "file": "pier.dxf", "output": "out.pdf" });
    for (tool, args) in [
        ("cad_info", json!({ "file": "link.dxf" })),
        ("cad_markup_list", json!({ "file": "pier.dxf" })),
        ("cad_markup_add", crack()),
        ("cad_export", report),
    ] {
        let error = server.err(tool, args).await;
        assert!(error.contains("outside --root"), "{tool}: {error}");
    }
    assert_eq!(fs::read(&secret).unwrap(), b"{}");

    // A folder search leaves the linked file out instead.
    let link = json!({ "path": "link.dxf", "query": "a" });
    let error = server.err("cad_grep", link).await;
    assert!(error.contains("outside --root"), "{error}");
    let folder = server
        .ok("cad_grep", json!({ "path": ".", "query": "." }))
        .await;
    assert_eq!(folder["files_scanned"], 1);
    assert_eq!(folder["errors"], json!([]));
    let matches = folder["matches"].as_array().unwrap();
    assert!(!matches.is_empty() && matches.iter().all(|m| m["file"] == "pier.dxf"));
}

#[tokio::test]
async fn export_never_replaces_drawings_or_markup() {
    let root = root_with_pier("overwrite");
    let server = Server::new(&root, false);
    server.ok("cad_markup_add", crack()).await;
    fs::copy(root.join("pier.dxf"), root.join("other.dxf")).unwrap();
    let absolute = root.canonicalize().unwrap().join("pier.dxf");
    let snapshot = |name: &str| fs::read(root.join(name)).unwrap();
    let names = ["pier.dxf", "other.dxf", "pier.cad-markup.json"];
    let before = names.map(snapshot);

    for output in ["pier.dxf", "./pier.dxf", absolute.to_str().unwrap()] {
        let args = json!({ "kind": "png", "file": "pier.dxf", "output": output });
        let error = server.err("cad_export", args).await;
        assert!(error.contains("overwrite an input drawing"), "{error}");
    }
    for output in ["other.dxf", "pier.cad-markup.json"] {
        let args = json!({ "kind": "png", "file": "pier.dxf", "output": output });
        let error = server.err("cad_export", args).await;
        assert!(error.contains("must end with .png"), "{error}");
    }
    assert_eq!(names.map(snapshot), before);
}

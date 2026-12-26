//! v0.22 HTTP, MCP and CLI contracts for plan extrusion and clash reports.
use cad::edit::EditSession;
use cad::serve::{ServeArgs, start_test_server};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::fs;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use tokio::runtime::Runtime;

struct Server {
    addr: SocketAddr,
    token: String,
    _runtime: Runtime,
}

struct Reply {
    status: u16,
    headers: BTreeMap<String, String>,
    body: Vec<u8>,
}

impl Reply {
    fn json(&self) -> Value {
        serde_json::from_slice(&self.body)
            .unwrap_or_else(|e| panic!("{e}: {}", String::from_utf8_lossy(&self.body)))
    }
}

impl Server {
    fn start(root: &Path) -> Self {
        let file = root.join("plan.dxf");
        let runtime = Runtime::new().unwrap();
        let args = ServeArgs {
            file: Some(file),
            diff_old: None,
            input_unit: None,
            port: 0,
            open: false,
            root: root.to_owned(),
            mcp_allow_write: true,
        };
        let (addr, token, _) = runtime.block_on(start_test_server(args)).unwrap();
        Self {
            addr,
            token,
            _runtime: runtime,
        }
    }
    fn send(&self, method: &str, path: &str, headers: &[(&str, &str)], body: &[u8]) -> Reply {
        let mut head = format!(
            "{method} {path} HTTP/1.1\r\nHost: {}\r\nAuthorization: Bearer {}\r\n",
            self.addr, self.token
        );
        for (name, value) in headers {
            head += &format!("{name}: {value}\r\n");
        }
        head += &format!(
            "Content-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        );
        let mut stream = TcpStream::connect(self.addr).unwrap();
        stream.write_all(head.as_bytes()).unwrap();
        stream.write_all(body).unwrap();
        let mut reply = Vec::new();
        stream.read_to_end(&mut reply).unwrap();

        let split = reply.windows(4).position(|w| w == b"\r\n\r\n").unwrap();
        let head = String::from_utf8(reply[..split].to_vec()).unwrap();
        let mut lines = head.lines();
        let status = lines.next().unwrap().split(' ').nth(1).unwrap();
        Reply {
            status: status.parse().unwrap(),
            headers: lines
                .filter_map(|line| line.split_once(": "))
                .map(|(name, value)| (name.to_ascii_lowercase(), value.to_string()))
                .collect(),
            body: reply[split + 4..].to_vec(),
        }
    }

    fn get(&self, path: &str) -> Value {
        let r = self.send("GET", path, &[], &[]);
        assert_eq!(r.status, 200, "{:?}", r.json());
        r.json()
    }
    fn post(&self, path: &str, body: Value) -> Reply {
        self.send(
            "POST",
            path,
            &[("Content-Type", "application/json")],
            body.to_string().as_bytes(),
        )
    }
    fn ok(&self, path: &str, body: Value) -> Reply {
        let r = self.post(path, body);
        assert_eq!(r.status, 200, "{path} {}", String::from_utf8_lossy(&r.body));
        r
    }
}

fn plans(name: &str) -> PathBuf {
    let stamp = std::time::UNIX_EPOCH.elapsed().unwrap().as_nanos();
    let root = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("v22-{name}-{stamp}"));
    fs::create_dir_all(&root).unwrap();
    let line = |layer, x1, y1, x2, y2| json!({"op":"add_line","layer":layer,"x1":x1,"y1":y1,"x2":x2,"y2":y2});
    let write = |name: &str, ops: Value| {
        let mut edit = EditSession::new_blank(cad::model::Unit::Millimeters);
        edit.apply_batch(&serde_json::from_value::<Vec<_>>(ops).unwrap())
            .unwrap();
        fs::write(root.join(name), edit.export_dxf_bytes().unwrap()).unwrap();
    };
    write(
        "plan.dxf",
        json!([
            line("A-WALL", 10000, 20000, 18000, 20000),
            line("A-WALL", 10000, 20000, 10000, 25000),
            line("S-BEAM", 12000, 20000, 12000, 24000),
            line("S-BEAM", 16000, 20000, 16000, 24000),
            line("M-DUCT", 11000, 21000, 17000, 21000)
        ]),
    );
    write(
        "overlay.dxf",
        json!([line("M-PIPE", 11000, 23000, 17000, 23000)]),
    );
    root
}

fn envelope(bytes: &[u8]) -> (Value, &[u8]) {
    let n = u32::from_le_bytes(bytes[..4].try_into().unwrap()) as usize;
    let (prefix, stl) = bytes[4..].split_at(n);
    (serde_json::from_slice(prefix).unwrap(), stl)
}

fn check_workbook(data: Vec<u8>, overlay: bool) {
    use bitefoundry_xlsx::{CellValue, XlsxWorkbook};
    let book = XlsxWorkbook::from_bytes(data, Default::default()).unwrap();
    assert_eq!(book.sheet_names(), ["Summary", "Coordination RFI"]);
    let summary = book.read_sheet("Summary").unwrap();
    let has = |s: &str| {
        summary
            .cells
            .values()
            .any(|cell| matches!(&cell.value, CellValue::Text(text) if text == s))
    };
    assert!(has(cad::clash::PRECHECK_NOTICE_KO));
    assert_eq!(has("overlay.dxf"), overlay);
}

fn viscam(stl: &[u8]) -> u32 {
    let n = u32::from_le_bytes(stl[80..84].try_into().unwrap());
    assert!(String::from_utf8_lossy(&stl[..80]).contains("; origin=local-extrude"));
    assert_eq!(stl.len(), 84 + 50 * n as usize);
    assert!(
        stl[84..]
            .as_chunks::<50>()
            .0
            .iter()
            .any(|record| record[49] & 128 != 0)
    );
    n
}

#[test]
fn http_extrude_clash_and_workbooks() {
    let dir = plans("read");
    let s = Server::start(&dir);
    let extruded = s.send("POST", "/api/extrude-3d", &[], &[]);
    assert_eq!(
        extruded.status,
        200,
        "{}",
        String::from_utf8_lossy(&extruded.body)
    );
    assert_eq!(extruded.headers["content-type"], "application/octet-stream");
    let (meta, stl) = envelope(&extruded.body);
    assert_eq!(meta["origin_offset"], meta["extrude"]["origin_offset"]);
    assert!(meta["origin_offset"][0].as_f64().unwrap() > 0.);
    assert_eq!(meta["extrude"]["triangle_count"], viscam(stl));
    let single = s.ok("/api/clash", json!({})).json();
    assert_eq!(single["summary"]["total"], 2);
    assert!(single["overlay_file"].is_null());
    let id = s
        .ok("/api/agent-open", json!({"file":"overlay.dxf"}))
        .json()["tab_id"]
        .take();
    let pair = json!({"overlay_tab":id,"rules":["mep-struct-clash"]});
    let report = s.ok("/api/clash?tab=t1", pair.clone()).json();
    assert_eq!(report["overlay_file"], "overlay.dxf");
    assert_eq!(report["summary"]["total"], 2);
    assert_eq!(report["findings"][0]["point"][1], 23000.);
    let path = "/api/export?kind=clash_xlsx&lang=ko&tab=t1";
    for (overlay, body) in [(false, json!({})), (true, pair)] {
        let r = s.ok(path, body);
        assert!(r.headers["content-type"].ends_with("spreadsheetml.sheet"));
        assert!(r.headers["content-disposition"].contains("clash-rfi.xlsx"));
        check_workbook(r.body, overlay);
    }
    let clouds = s
        .ok("/api/clash-revclouds?tab=t1", json!({"overlay_tab":id}))
        .json();
    assert_eq!(clouds["count"], 2);
    assert_eq!(
        s.ok("/api/edit/undo?tab=t1", json!({})).json()["can_undo"],
        false
    );
    for route in ["/api/clash", path, "/api/clash-revclouds"] {
        assert_eq!(s.post(route, json!({"overlay_tab":"missing"})).status, 404);
        for bad in [
            json!({"overlay_file":"overlay.dxf"}),
            json!({"overlay_tab":4}),
            json!([]),
        ] {
            assert_eq!(s.post(route, bad).status, 400);
        }
    }
    assert_eq!(s.post(path, json!({"color":"aci:3"})).status, 400);
    assert_eq!(s.post("/api/clash", json!({"layer":null})).status, 400);
    assert_eq!(s.send("POST", path, &[], b"{").status, 400);
    assert_eq!(s.send("POST", path, &[], b"  ").status, 200);
}

#[test]
fn clouds_commit_once_and_empty_or_paper_requests_preserve_redo() {
    let dir = plans("edit");
    let s = Server::start(&dir);
    let route = "/api/clash-revclouds?tab=t1";
    let before = s.get("/api/info?tab=t1");
    let made = s.ok(route, json!({"layer":"RFI","color":"aci:2"})).json();
    assert_eq!(made["count"], 2);
    assert_eq!(made["edit"]["can_undo"], true);
    assert!(made["info"]["layers"].to_string().contains("RFI"));
    let undo = s.ok("/api/edit/undo?tab=t1", json!({})).json();
    assert_eq!(undo["can_undo"], false);
    assert_eq!(undo["can_redo"], true);
    let undone = s.get("/api/info?tab=t1");
    let names = |info: &Value| {
        info["layers"]
            .as_array()
            .unwrap()
            .iter()
            .map(|l| l["name"].clone())
            .collect::<Vec<_>>()
    };
    assert_eq!(names(&undone), names(&before));
    assert_eq!(
        s.post(&format!("{route}&layout=Sheet"), json!({})).status,
        400
    );
    assert_eq!(s.get("/api/info?tab=t1"), undone);
    let empty = s.ok(route, json!({"rules":["fire-zone-unclosed"]})).json();
    assert_eq!(empty, json!({"count":0,"info":undone,"edit":null}));
    let redo = s.ok("/api/edit/redo?tab=t1", json!({})).json();
    assert_eq!(redo["can_undo"], true);
    assert_eq!(s.get("/api/info?tab=t1")["layers"], made["info"]["layers"]);
}

fn rpc(name: &str, args: Value) -> Value {
    json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":name,"arguments":args}})
}

fn exercise_tools(dir: &Path, mut send: impl FnMut(Value) -> Value) -> Value {
    let mut call = |tool: &str, args| {
        let r = send(rpc(tool, args));
        assert_eq!(r["result"]["isError"], false, "{r}");
        r["result"]["structuredContent"].clone()
    };
    for overlay in [false, true] {
        let mut args = json!({"file":"plan.dxf","input_unit":"mm","cluster_radius_mm":250});
        if overlay {
            args["overlay_file"] = json!("overlay.dxf");
        }
        let report = call("cad_clash", args.clone());
        assert_eq!(report["summary"]["total"], 2);
        assert_eq!(report["overlay_file"].is_string(), overlay);
        let name = if overlay { "pair.xlsx" } else { "single.xlsx" };
        args["output"] = json!(name);
        args["kind"] = json!("clash_xlsx");
        args["lang"] = json!("ko");
        args["plot_style"] = json!("none");
        let result = call("cad_export", args);
        let data = fs::read(dir.join(name)).unwrap();
        assert_eq!(result["bytes"], data.len());
        check_workbook(data, overlay);
    }
    let extrude =
        json!({"file":"plan.dxf","out":"sub/model.stl","wall_height_mm":3400,"include_slab":false});
    let model = call("cad_extrude_3d", extrude.clone());
    assert_eq!(model["file"], "sub/model.stl");
    assert_eq!(model["meta"]["wall_height_mm"], 3400.);
    assert_eq!(model["meta"]["slab_included"], false);
    let path = dir.join("sub/model.stl");
    let bytes = fs::read(&path).unwrap();
    assert_eq!(model["triangles"], viscam(&bytes));
    assert!(model["parts"].as_u64().unwrap() > 0);
    let append =
        json!({"file":"sub/model.stl","append":true,"parts":[{"type":"box","size":[1,1,1]}]});
    let refused = send(rpc("cad_create_3d", append));
    assert!(
        refused.to_string().contains("local-origin extruded STL"),
        "{refused}"
    );
    assert_eq!(
        send(rpc("cad_extrude_3d", extrude))["result"]["isError"],
        true
    );
    assert_eq!(fs::read(path).unwrap(), bytes);
    let stray = json!({"file":"plan.dxf","kind":"clash_xlsx","output":"bad.xlsx","width":100});
    assert_eq!(send(rpc("cad_export", stray))["result"]["isError"], true);
    assert!(!dir.join("bad.xlsx").exists());
    model
}

#[test]
fn mcp_http_and_agent_model() {
    let root = plans("http");
    let s = Server::start(&root);
    let model = exercise_tools(&root, |req| s.ok("/mcp", req).json());
    let response = s.send("GET", "/api/agent-model?file=sub/model.stl", &[], &[]);
    assert_eq!(response.status, 200);
    let (meta, stl) = envelope(&response.body);
    assert_eq!(meta["origin_offset"], model["meta"]["origin_offset"]);
    assert_eq!(meta["parts"].as_array().unwrap().len(), model["parts"]);
    assert_eq!(stl, fs::read(root.join("sub/model.stl")).unwrap());
}

#[test]
fn mcp_stdio() {
    use std::io::{BufRead, BufReader};
    let root = plans("stdio");
    let mut child = Command::new(env!("CARGO_BIN_EXE_cad"))
        .args(["mcp", "--allow-write", "--root"])
        .arg(&root)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
    exercise_tools(&root, |req| {
        writeln!(stdin, "{req}").unwrap();
        serde_json::from_str(&lines.next().unwrap().unwrap()).unwrap()
    });
    drop(stdin);
    assert!(child.wait().unwrap().success());
}

#[test]
fn cli_clash_and_extrude() {
    let root = plans("cli");
    let run = |args: &[&str]| {
        let output = Command::new(env!("CARGO_BIN_EXE_cad"))
            .current_dir(&root)
            .args(args)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        output.stdout
    };
    let report: Value = serde_json::from_slice(&run(&[
        "clash",
        "plan.dxf",
        "--overlay",
        "overlay.dxf",
        "--json",
        "--xlsx",
        "report.xlsx",
        "--lang",
        "ko",
        "--input-unit",
        "mm",
    ]))
    .unwrap();
    assert_eq!(report["summary"]["total"], 2);
    assert_eq!(report["overlay_file"], "overlay.dxf");
    assert!(
        fs::read(root.join("report.xlsx"))
            .unwrap()
            .starts_with(b"PK")
    );
    run(&[
        "extrude",
        "plan.dxf",
        "-o",
        "model.stl",
        "--height",
        "3000",
        "--thickness",
        "180",
        "--no-slab",
        "--input-unit",
        "mm",
    ]);
    viscam(&fs::read(root.join("model.stl")).unwrap());
}

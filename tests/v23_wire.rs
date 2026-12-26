use cad::serve::{ServeArgs, start_test_server};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::fs;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use tokio::runtime::Runtime;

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
fn scratch(name: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!(
        "v23wire_{name}_{}_{:?}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("plan.dxf"), drawing(0)).unwrap();
    fs::write(dir.join("other.dxf"), drawing(0)).unwrap();
    dir
}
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
    fn start(root: &Path, diff: bool) -> Self {
        Self::with_runtime(root, diff, Runtime::new().unwrap())
    }
    fn with_runtime(root: &Path, diff: bool, runtime: Runtime) -> Self {
        let file = root.join("plan.dxf");
        let args = ServeArgs {
            file: Some(file.clone()),
            diff_old: diff.then_some(file),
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
    fn edit(&self, ops: Value) -> Value {
        self.ok("/api/edit?tab=t1", json!({"ops":ops})).json()
    }
}

const RUN: &str = "/api/coord?tab=t1&lang=en";
const CLOUD: &str = "/api/coord-revclouds?tab=t1&lang=en";
const EXPORT: &str = "/api/export?kind=coord_xlsx&tab=t1&lang=en";

#[test]
fn checks_layers_and_workbooks_use_the_requested_tabs() {
    let root = scratch("tabs");
    let s = Server::start(&root, false);
    s.ok("/api/agent-open", json!({"file":"other.dxf"}));
    for overlay in [false, true] {
        let mut body = json!({"options":{"roles_confirmed":true,"premises":{"floor":"L2"}}});
        let mut layers = "/api/coord-layers?tab=t1".to_string();
        if overlay {
            body["overlay_tab"] = json!("t2");
            layers += "&overlay_tab=t2";
        }
        let m = s.get(&layers);
        assert!(!m["base"].as_array().unwrap().is_empty());
        assert_eq!(!m["overlay"].as_array().unwrap().is_empty(), overlay);
        let r = s.ok(RUN, body.clone()).json();
        assert_eq!(r["floor"], "L2");
        assert_eq!(r["lang"], "en");
        assert_eq!(r["overlay_file"], json!(overlay.then_some("other.dxf")));
        assert!(!r["items"].as_array().unwrap().is_empty());
        let export = s.ok(EXPORT, body);
        assert_eq!(
            export.headers["content-disposition"],
            r#"attachment; filename="coord-checklist.xlsx""#
        );
        assert_eq!(
            export.headers["content-type"],
            "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet"
        );
        assert!(export.body.starts_with(b"PK"));
    }
    assert_eq!(
        s.send("GET", "/api/coord-layers?overlay_tab=missing", &[], &[])
            .status,
        404
    );
    for route in [RUN, EXPORT] {
        assert_eq!(s.post(route, json!({"overlay_tab":"missing"})).status, 404);
        for bad in [json!({"typo":1}), json!({"options":{"typo":true}})] {
            assert_eq!(s.post(route, bad).status, 400);
        }
        assert_eq!(s.send("POST", route, &[], b"{").status, 400);
        assert_eq!(s.send("POST", route, &[], b"  ").status, 200);
    }
    let diff = Server::start(&root, true);
    assert_eq!(diff.send("GET", "/api/coord-layers", &[], &[]).status, 400);
    assert_eq!(diff.post(RUN, json!({})).status, 400);
    assert_eq!(diff.post(CLOUD, json!({"selected":[]})).status, 400);
    diff.ok("/api/agent-open", json!({"file":"other.dxf"}));
    assert_eq!(
        diff.post("/api/coord?tab=t2", json!({"overlay_tab":"t1"}))
            .status,
        400
    );
}

#[test]
fn revcloud_rejections_leave_undo_and_redo_intact() {
    let root = scratch("clouds");
    let s = Server::start(&root, false);
    let old = s.ok(RUN, json!({})).json()["items"][0].clone();
    assert_eq!(old["point"], json!([0., 0.]));
    let request = json!({"selected":[selection(&old)]});
    let options = table_options();
    let table = s.ok(RUN, json!({"options":options})).json();
    let item = &table["items"][0];
    assert!(item["id"].is_number() && item["bbox"].is_null());
    for body in [
        json!({}),
        json!({"selected":[{"id":1}]}),
        json!({"selected":[],"extra":1}),
        json!({"selected":[{"id":42,"fingerprint":"no"}]}),
        json!({"options":options,"selected":[selection(item)]}),
    ] {
        assert_eq!(s.post(CLOUD, body).status, 400);
    }
    assert_eq!(
        s.post(&format!("{CLOUD}&layout=Paper"), request.clone())
            .status,
        400
    );
    assert_eq!(
        s.post(CLOUD, json!({"selected":[],"overlay_tab":"gone"}))
            .status,
        404
    );
    assert_eq!(
        s.post(
            CLOUD,
            json!({"selected":[{"id":old["id"],"fingerprint":"stale"}]})
        )
        .status,
        409
    );
    let undo = "/api/edit/undo?tab=t1";
    assert_eq!(s.post(undo, json!({})).status, 400);
    s.edit(json!([{"op":"scale","handles":["100"],"cx":0,"cy":0,"factor":2}]));
    let changed = s.ok(RUN, json!({})).json()["items"][0].clone();
    assert_eq!(old["handles"], changed["handles"]);
    assert_eq!(old["point"], changed["point"]);
    assert_ne!(old["bbox"], changed["bbox"]);
    assert_ne!(old["fingerprint"], changed["fingerprint"]);
    let before = s.get("/api/info");
    assert_eq!(s.post(CLOUD, request).status, 409);
    assert_eq!(s.get("/api/info"), before);
    let back = s.ok(undo, json!({})).json();
    assert_eq!(back["can_undo"], false);
    assert_eq!(back["can_redo"], true);
    let noop = s.ok(CLOUD, json!({"selected":[]})).json();
    assert_eq!(noop["applied"], 0);
    assert_eq!(noop["edit"], Value::Null);
    assert!(noop["info"].is_object());
    s.ok("/api/edit/redo?tab=t1", json!({}));
    assert_eq!(s.ok(RUN, json!({})).json()["items"][0], changed);
    s.ok(undo, json!({}));
    s.ok("/api/agent-open", json!({"file":"other.dxf"}));
    let report = s.ok(RUN, json!({"overlay_tab":"t2"})).json();
    let selected: Vec<_> = report["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(selection)
        .collect();
    assert!(selected.len() > 1);
    let ok = s
        .ok(
            CLOUD,
            json!({"overlay_tab":"t2","selected":selected,"layer":"QA"}),
        )
        .json();
    assert_eq!(ok["applied"], selected.len());
    assert_eq!(ok["edit"]["can_undo"], true);
    assert_eq!(ok["info"]["dirty"], true);
    assert_eq!(s.ok(undo, json!({})).json()["can_undo"], false);
}

fn stdio(root: &Path, request: &Value) -> Value {
    let mut child = Command::new(env!("CARGO_BIN_EXE_cad"))
        .args(["mcp", "--root"])
        .arg(root)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    writeln!(child.stdin.take().unwrap(), "{request}").unwrap();
    let out = child.wait_with_output().unwrap();
    assert!(out.status.success());
    serde_json::from_slice(&out.stdout).unwrap()
}

#[test]
fn stdio_and_http_mcp_page_large_drawings_and_export() {
    let root = scratch("mcp");
    fs::write(root.join("many.dxf"), drawing(1200)).unwrap();
    let server = Server::start(&root, false);
    server.ok("/api/agent-open", json!({"file":"many.dxf"}));
    let mut oversized = table_options();
    oversized["premises"]["insulation_checks"][0]["label"] = json!("W".repeat(24_000));
    let rejected = server.post(
        "/api/coord?paged=1&max_bytes=18000",
        json!({"options":oversized}),
    );
    assert_eq!(rejected.status, 400);
    assert!(String::from_utf8_lossy(&rejected.body).contains("18000"));
    let layers = server.get("/api/coord-layers?tab=t2&paged=1&max_bytes=18000");
    assert!(layers["next_offset"].as_u64().unwrap() > 0);
    assert!(layers.to_string().len() < 18_000);
    let run = server
        .ok(
            "/api/coord?tab=t2&paged=1&limit=1&max_bytes=18000",
            json!({"overlay_tab":"t1"}),
        )
        .json();
    assert_eq!(run["next_offset"], 1);
    assert!(run.to_string().len() < 18_000);
    for transport in ["http", "stdio"] {
        let call = |name: &str, args: Value| {
            let request = json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":name,"arguments":args}});
            let reply = if transport == "http" {
                server.ok("/mcp", request).json()
            } else {
                stdio(&root, &request)
            };
            reply["result"].clone()
        };
        let ok = |name: &str, args: Value| {
            let result = call(name, args);
            assert_eq!(result["isError"], false, "{result}");
            let text = result["content"][0]["text"].as_str().unwrap();
            assert!(text.len() < 24_000);
            let content = &result["structuredContent"];
            assert_eq!(serde_json::from_str::<Value>(text).unwrap(), *content);
            assert!(content.get("truncated").is_none());
            content.clone()
        };
        let rejected = call("cad_coord", json!({"file":"plan.dxf","options":oversized}));
        assert_eq!(rejected["isError"], true);
        assert!(
            rejected["content"][0]["text"]
                .as_str()
                .unwrap()
                .contains("24000")
        );
        let first = ok(
            "cad_coord",
            json!({"file":"many.dxf","overlay_file":"other.dxf","mode":"layers"}),
        );
        let next = first["next_offset"].as_u64().unwrap();
        assert!(next > 0 && next < 1200);
        let second = ok(
            "cad_coord",
            json!({"file":"many.dxf","overlay_file":"other.dxf","mode":"layers","offset":next,"limit":1}),
        );
        assert_eq!(second["base_offset"], next);
        assert_eq!(second["next_offset"], next + 1);
        let args = json!({"file":"many.dxf","overlay_file":"other.dxf","mode":"run","lang":"ko","limit":1,"options":{"roles_confirmed":true}});
        let first = ok("cad_coord", args.clone());
        assert_eq!(first["overlay_file"], "other.dxf");
        assert_eq!(first["lang"], "ko");
        assert!(
            first["coverage"]["base_unclassified_layer_count"]
                .as_u64()
                .unwrap()
                >= 1200
        );
        assert!(first["coverage"].get("base_unclassified_layers").is_none());
        assert_eq!(first["next_offset"], 1);
        let mut args = args;
        args["offset"] = first["next_offset"].clone();
        let second = ok("cad_coord", args);
        assert_ne!(first["items"][0]["id"], second["items"][0]["id"]);
        assert_eq!(ok("cad_coord", json!({"file":"plan.dxf"}))["lang"], "en");
        for overlay in [false, true] {
            let output = format!("{transport}-{overlay}.xlsx");
            let mut args = json!({"file":"plan.dxf","kind":"coord_xlsx","output":output,"lang":"en","options":{"roles_confirmed":true}});
            if overlay {
                args["overlay_file"] = json!("other.dxf");
            }
            let r = ok("cad_export", args);
            let bytes = fs::read(root.join(output)).unwrap();
            assert_eq!(r["bytes"], bytes.len());
            assert!(bytes.starts_with(b"PK"));
        }
        for bad in [
            json!({"file":"plan.dxf","kind":"svg","output":"bad.svg","options":{}}),
            json!({"file":"plan.dxf","kind":"coord_xlsx","output":"other.dxf","overlay_file":"other.dxf"}),
            json!({"file":"plan.dxf","kind":"coord_xlsx","output":"bad.xlsx","overlay_file":"../outside.dxf"}),
        ] {
            assert_eq!(call("cad_export", bad)["isError"], true);
        }
        assert_eq!(
            call("cad_coord", json!({"file":"plan.dxf","typo":true}))["isError"],
            true
        );
    }
    assert_eq!(fs::read(root.join("other.dxf")).unwrap(), drawing(0));
}

#[test]
fn cli_accepts_inline_and_file_options_and_writes_checklist() {
    let root = scratch("cli");
    fs::write(
        root.join("premises.json"),
        r#"{"floor":"L2","overlay_same_floor_scale_aligned":true}"#,
    )
    .unwrap();
    let run = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_cad"))
            .current_dir(&root)
            .args(["coord", "plan.dxf"])
            .args(args)
            .output()
            .unwrap()
    };
    let out = run(&[
        "--roles-confirmed",
        "--json",
        "--xlsx",
        "check.xlsx",
        "--lang",
        "en",
        "--overlay",
        "other.dxf",
        "--layers-json",
        r#"{"base_layers":[{"layer":"S-COL","role":"column"}]}"#,
        "--premises-json",
        "premises.json",
        "--input-unit",
        "mm",
    ]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let r: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(r["floor"], "L2");
    assert_eq!(r["overlay_file"], "other.dxf");
    assert_eq!(r["lang"], "en");
    assert!(
        r["items"]
            .as_array()
            .unwrap()
            .iter()
            .any(|i| i["kind"] == "confirmed_overlap")
    );
    assert!(
        fs::read(root.join("check.xlsx"))
            .unwrap()
            .starts_with(b"PK")
    );
    let text = run(&["--lang", "ko"]);
    assert!(text.status.success() && !text.stdout.is_empty());
    for flag in ["--layers-json", "--premises-json"] {
        assert!(!run(&[flag, r#"{"extra":1}"#]).status.success());
    }
    assert!(!run(&["--xlsx", "plan.dxf"]).status.success());
    assert_eq!(fs::read(root.join("plan.dxf")).unwrap(), drawing(0));
}

#[test]
fn overlay_closed_after_snapshot_conflicts_before_commit() {
    use std::sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
    };
    use std::thread;
    use std::time::Duration;

    // Hold the next blocking worker at startup. The handler has taken both snapshots
    // before it queues work, and DELETE runs entirely on the async worker.
    let (stopped, exits) = mpsc::channel();
    let (started, workers) = mpsc::channel();
    let armed = Arc::new(AtomicBool::new(false));
    let pause = armed.clone();
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .max_blocking_threads(1)
        .thread_keep_alive(Duration::from_millis(1))
        .on_thread_stop(move || {
            let _ = stopped.send(thread::current().id());
        })
        .on_thread_start(move || {
            if pause.swap(false, Ordering::SeqCst) {
                let (resume, wait) = mpsc::channel::<()>();
                started.send(resume).unwrap();
                let _ = wait.recv();
            }
        })
        .enable_all()
        .build()
        .unwrap();
    let s = Server::with_runtime(&scratch("close"), false, runtime);
    s.ok("/api/agent-open", json!({"file":"other.dxf"}));
    let report = s.ok(RUN, json!({"overlay_tab":"t2"})).json();
    let request = json!({"overlay_tab":"t2","selected":[selection(&report["items"][0])]});
    let last = s
        ._runtime
        .block_on(s._runtime.spawn_blocking(|| thread::current().id()))
        .unwrap();
    while exits.recv_timeout(Duration::from_secs(10)).unwrap() != last {}
    armed.store(true, Ordering::SeqCst);
    thread::scope(|scope| {
        let result = scope.spawn(|| s.post(CLOUD, request));
        let resume = workers.recv_timeout(Duration::from_secs(10)).unwrap();
        let closed = s.send("DELETE", "/api/tabs/t2", &[], &[]);
        drop(resume);
        assert_eq!(closed.status, 200);
        let result = result.join().unwrap();
        assert_eq!(result.status, 409);
        assert!(String::from_utf8_lossy(&result.body).contains("overlay"));
    });
    assert_eq!(s.post("/api/edit/undo?tab=t1", json!({})).status, 400);
}

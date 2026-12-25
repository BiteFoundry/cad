//! v0.9 regressions for the live agent watch of `cad serve`: the feed of `/mcp` tool calls
//! behind `/api/agent-events`, `/api/agent-info`, `/api/agent-open`, `cad_focus`, and
//! `--mcp-allow-write`. And what v0.11 added to it: `cad_viewer_state` behind
//! `/api/agent-state`, the 2D rotation and the 3D camera of `cad_focus`, the 3D frame a page
//! sends to `/api/agent-capture/{seq}`, and `/api/table`. Every request goes over real loopback
//! TCP.

use std::fs;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use bitefoundry_mcp::McpError;
use cad::markup::sidecar_path_for;
use cad::mcp::AgentAction;
use cad::serve::{AgentFeed, ServeArgs, start_test_server};
use serde_json::{Value, json};
use tokio::runtime::Runtime;

/// Opened by the command line as tab `t1`.
const DRAWING: &str = "demo-multi-sheet.dxf";
/// Below the root, and open in no tab.
const PIER: &str = "sub/pier.dxf";
/// Below the root, and open in no tab: two schedules.
const SCHEDULES: &str = "demo-schedule-table.dxf";
/// A 3D model, which is open in the browser alone.
const BRACKET: &str = "demo-bracket.stl";
const PNG_MAGIC: &[u8] = b"\x89PNG\r\n\x1a\n";

struct Server {
    addr: SocketAddr,
    token: String,
    root: PathBuf,
    _runtime: Runtime,
}

struct Reply {
    status: u16,
    body: Vec<u8>,
}

impl Reply {
    fn json(&self) -> Value {
        serde_json::from_slice(&self.body)
            .unwrap_or_else(|e| panic!("{e}: {}", String::from_utf8_lossy(&self.body)))
    }
}

impl Server {
    /// Serve `<root>/demo-multi-sheet.dxf` from a fresh root that also holds `sub/pier.dxf`,
    /// `demo-schedule-table.dxf`, and `notes.txt`, with `outside.dxf` beside the root.
    fn start(test: &str, mcp_allow_write: bool) -> Self {
        let parent = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("v09_{test}"));
        let _ = fs::remove_dir_all(&parent);
        let root = parent.join("root");
        fs::create_dir_all(root.join("sub")).unwrap();
        let fixtures = Path::new("fixtures/local");
        fs::copy(fixtures.join(DRAWING), root.join(DRAWING)).unwrap();
        fs::copy(fixtures.join("sample-bridge-pier.dxf"), root.join(PIER)).unwrap();
        fs::copy(fixtures.join(SCHEDULES), root.join(SCHEDULES)).unwrap();
        fs::copy(fixtures.join(DRAWING), parent.join("outside.dxf")).unwrap();
        fs::write(root.join("notes.txt"), "not a drawing").unwrap();

        let runtime = Runtime::new().unwrap();
        let args = ServeArgs {
            file: Some(root.join(DRAWING)),
            diff_old: None,
            input_unit: None,
            port: 0,
            open: false,
            root: root.clone(),
            mcp_allow_write,
        };
        let (addr, token, _task) = runtime.block_on(start_test_server(args)).unwrap();
        Self {
            addr,
            token,
            root,
            _runtime: runtime,
        }
    }

    fn send(&self, method: &str, path: &str, body: Option<&Value>) -> Reply {
        let body = body.map(Value::to_string).unwrap_or_default();
        self.send_as(method, path, "application/json", body.as_bytes())
    }

    fn send_as(&self, method: &str, path: &str, content_type: &str, body: &[u8]) -> Reply {
        let head = format!(
            "{method} {path} HTTP/1.1\r\nHost: {}\r\nAuthorization: Bearer {}\r\n\
             Content-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            self.addr,
            self.token,
            body.len()
        );
        let mut stream = TcpStream::connect(self.addr).unwrap();
        stream.write_all(head.as_bytes()).unwrap();
        stream.write_all(body).unwrap();
        let mut reply = Vec::new();
        stream.read_to_end(&mut reply).unwrap();
        let split = reply.windows(4).position(|w| w == b"\r\n\r\n").unwrap();
        let head = String::from_utf8_lossy(&reply[..split]).into_owned();
        Reply {
            status: head.split(' ').nth(1).unwrap().parse().unwrap(),
            body: reply[split + 4..].to_vec(),
        }
    }

    fn get(&self, path: &str) -> Value {
        let reply = self.send("GET", path, None);
        assert_eq!(reply.status, 200, "{path}");
        reply.json()
    }

    fn rpc(&self, method: &str, params: Value) -> Value {
        let request = json!({ "jsonrpc": "2.0", "id": 1, "method": method, "params": params });
        let reply = self.send("POST", "/mcp", Some(&request));
        assert_eq!(reply.status, 200, "{method}");
        reply.json()["result"].take()
    }

    /// The structured output of a tool call that succeeds.
    fn tool(&self, name: &str, args: Value) -> Value {
        let result = self.rpc("tools/call", json!({ "name": name, "arguments": args }));
        assert_eq!(result["isError"], false, "{name}: {result}");
        result["structuredContent"].clone()
    }

    /// The message of a tool call that is refused.
    fn tool_error(&self, name: &str, args: Value) -> String {
        let result = self.rpc("tools/call", json!({ "name": name, "arguments": args }));
        assert_eq!(result["isError"], true, "{name}: {result}");
        result["content"][0]["text"].as_str().unwrap().to_owned()
    }

    fn events(&self) -> Vec<Value> {
        let feed = self.get("/api/agent-events");
        feed["events"].as_array().unwrap().clone()
    }

    fn agent_open(&self, file: &str) -> Reply {
        self.send("POST", "/api/agent-open", Some(&json!({ "file": file })))
    }

    fn tab_count(&self) -> usize {
        self.get("/api/workspace")["tabs"].as_array().unwrap().len()
    }
}

fn crack() -> Value {
    json!({
        "file": DRAWING, "code": "C-01", "kind": "C", "geometry": "line",
        "points": [[10.0, 20.0], [30.0, 5.0]],
    })
}

#[test]
fn an_empty_feed_answers_at_once_without_since() {
    let server = Server::start("empty", false);
    let asked = Instant::now();
    assert_eq!(
        server.get("/api/agent-events"),
        json!({ "seq": 0, "events": [] })
    );
    assert!(asked.elapsed() < Duration::from_secs(2));
    assert_eq!(server.get("/api/agent-info"), json!({ "read_only": true }));
}

#[test]
fn a_read_only_server_tells_its_tool_calls_in_order() {
    let server = Server::start("read_only", false);
    let listed = server.rpc("tools/list", json!({}));
    let names: Vec<&str> = listed["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|tool| tool["name"].as_str().unwrap())
        .collect();
    // The 11 read tools of `cad mcp`, and the two that need a viewer.
    assert_eq!(names.len(), 13, "{names:?}");
    assert_eq!(names[11..], ["cad_focus", "cad_viewer_state"]);
    assert!(!names.contains(&"cad_markup_add"));

    // A page is already waiting when the first call ends.
    let (woken, waited) = thread::scope(|scope| {
        let waiting = scope.spawn(|| {
            let asked = Instant::now();
            (server.get("/api/agent-events?since=0"), asked.elapsed())
        });
        thread::sleep(Duration::from_millis(200));
        server.tool("cad_lint", json!({ "file": DRAWING }));
        waiting.join().unwrap()
    });
    assert!(waited < Duration::from_secs(10), "{waited:?}");
    assert_eq!(woken["seq"], 1);
    let lint = &woken["events"][0];
    assert_eq!(lint["seq"], 1);
    assert_eq!(lint["tool"], "cad_lint");
    // The tab was opened by a plain path and the tool by a canonical one (`\\?\` on Windows).
    assert_eq!(lint["tab_id"], "t1");
    assert_eq!(lint["file"], DRAWING);
    assert_eq!(lint["layout"], "Model");
    assert_eq!(lint["reload_markup"], false);
    assert_eq!(lint["summary"], "3 findings (0 errors, 3 warnings, 0 info)");
    let side = |key: &str| lint["bbox"][key].as_f64().unwrap();
    assert!(side("min_x") <= side("max_x") && side("min_y") <= side("max_y"));

    server.tool(
        "cad_grep",
        json!({ "path": DRAWING, "query": "pier elevation" }),
    );
    let focus = json!({
        "file": DRAWING, "layout": "Model", "bbox": [0, 0, 100, 50], "note": "look here",
    });
    assert_eq!(
        server.tool("cad_focus", focus),
        json!({ "focused": true, "file": DRAWING, "note": "look here" })
    );
    let later = server.get("/api/agent-events?since=1");
    assert_eq!(later["seq"], 3);
    let [grep, focus] = &later["events"].as_array().unwrap()[..] else {
        panic!("{later}");
    };
    assert_eq!(
        (&grep["seq"], &grep["tool"]),
        (&json!(2), &json!("cad_grep"))
    );
    assert_eq!(grep["tab_id"], "t1");
    assert_eq!(grep["layout"], "Model");
    let at = json!({ "min_x": 233700.0, "min_y": 4800.0, "max_x": 233700.0, "max_y": 4800.0 });
    assert_eq!(grep["bbox"], at);
    assert_eq!(grep["summary"], "1 matches for \"pier elevation\"");
    assert_eq!(
        (&focus["seq"], &focus["tool"]),
        (&json!(3), &json!("cad_focus"))
    );
    assert_eq!(focus["tab_id"], "t1");
    let shown = json!({ "min_x": 0.0, "min_y": 0.0, "max_x": 100.0, "max_y": 50.0 });
    assert_eq!(focus["bbox"], shown);
    assert_eq!(focus["summary"], "look here");
    // An event without what v0.11 added has the keys of v0.9 alone.
    let mut keys: Vec<&str> = focus
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    keys.sort_unstable();
    let v09 = [
        "bbox",
        "file",
        "layout",
        "reload_markup",
        "seq",
        "summary",
        "tab_id",
        "tool",
    ];
    assert_eq!(keys, v09);

    // Refused calls tell the page nothing.
    for inverted in [[100, 0, 0, 50], [0, 50, 100, 0]] {
        let error = server.tool_error("cad_focus", json!({ "file": DRAWING, "bbox": inverted }));
        assert!(error.contains("min_x <= max_x"), "{error}");
    }
    let error = server.tool_error("cad_markup_add", crack());
    assert!(error.contains("read-only"), "{error}");
    assert!(!sidecar_path_for(&server.root.join(DRAWING)).exists());
    assert_eq!(server.events().len(), 3);

    // A call about a drawing that no tab shows names the file and opens nothing.
    server.tool("cad_info", json!({ "file": PIER }));
    let info = &server.events()[3];
    assert_eq!(info["seq"], 4);
    assert_eq!(info["tab_id"], Value::Null);
    assert_eq!(info["file"], PIER);
    assert!(info["bbox"]["max_x"].is_f64());
    assert_eq!(server.tab_count(), 1);

    let open = server.agent_open(DRAWING);
    assert_eq!(open.status, 200);
    assert_eq!(open.json()["tab_id"], "t1");
    assert_eq!(server.tab_count(), 1);
}

#[test]
fn a_read_write_server_adds_markup_and_opens_drawings_below_the_root() {
    let server = Server::start("read_write", true);
    assert_eq!(server.get("/api/agent-info"), json!({ "read_only": false }));
    server.tool("cad_markup_add", crack());
    assert!(sidecar_path_for(&server.root.join(DRAWING)).exists());
    let added = &server.events()[0];
    assert_eq!(added["tool"], "cad_markup_add");
    assert_eq!(added["reload_markup"], true);
    assert_eq!(added["tab_id"], "t1");
    let around = json!({ "min_x": 10.0, "min_y": 5.0, "max_x": 30.0, "max_y": 20.0 });
    assert_eq!(added["bbox"], around);

    for _ in 0..2 {
        let open = server.agent_open(PIER);
        assert_eq!(open.status, 200);
        let open = open.json();
        assert_eq!(open["tab_id"], "t2");
        assert_eq!(open["workspace"]["tabs"].as_array().unwrap().len(), 2);
    }
    server.tool("cad_info", json!({ "file": PIER }));
    assert_eq!(server.events()[1]["tab_id"], "t2");

    let outside = server.root.parent().unwrap().join("outside.dxf");
    assert!(outside.is_file());
    for escaping in ["../outside.dxf", outside.to_str().unwrap()] {
        assert_eq!(server.agent_open(escaping).status, 403, "{escaping}");
    }
    assert_eq!(server.agent_open("notes.txt").status, 400);
    assert_eq!(server.tab_count(), 2);
}

#[test]
fn the_feed_keeps_the_last_64_calls() {
    let server = Server::start("ring", false);
    for _ in 0..70 {
        server.tool("cad_focus", json!({ "file": DRAWING }));
    }
    let feed = server.get("/api/agent-events");
    assert_eq!(feed["seq"], 70);
    let seqs: Vec<u64> = server
        .events()
        .iter()
        .map(|event| event["seq"].as_u64().unwrap())
        .collect();
    assert_eq!(seqs, (7..=70).collect::<Vec<u64>>());
}

#[tokio::test]
async fn closing_the_feed_answers_a_waiting_poll() {
    let empty = json!({ "seq": 0, "events": [] });
    let poll = Duration::from_secs(25);
    let feed = Arc::new(AgentFeed::default());
    let quiet = feed.wait_since(0, Duration::from_millis(50)).await;
    assert_eq!(quiet, empty);

    let waiting = tokio::spawn({
        let feed = feed.clone();
        async move { feed.wait_since(0, poll).await }
    });
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(!waiting.is_finished());
    feed.close();
    let woken = tokio::time::timeout(Duration::from_secs(2), waiting).await;
    assert_eq!(woken.expect("the poll is still waiting").unwrap(), empty);
    let later = tokio::time::timeout(Duration::from_secs(2), feed.wait_since(0, poll)).await;
    assert_eq!(later.expect("a poll after the close waits"), empty);
}

// ── v0.11: viewer state, rotation, 3D camera and capture, table rows ────────

#[test]
fn the_viewer_state_tells_what_a_page_has_open_and_whether_one_watches() {
    let server = Server::start("viewer_state", false);
    let state = || server.tool("cad_viewer_state", json!({}));
    let nothing = json!({ "connected": false, "active_tab": null, "tabs": [] });
    assert_eq!(state(), nothing);

    let part = json!({ "id": "p0", "name": "demo-bracket", "visible": true });
    let tabs = json!([
        { "id": "t1", "file": DRAWING, "kind": "2d", "unit": "mm", "layout": "Model" },
        { "id": "m1", "file": BRACKET, "kind": "3d", "format": "stl", "parts": [part] },
    ]);
    // A page does not say for itself that it is connected.
    let told = json!({ "active_tab": "m1", "tabs": tabs, "connected": true });
    let reply = server.send("POST", "/api/agent-state", Some(&told));
    assert_eq!((reply.status, reply.body.len()), (204, 0));
    let open = json!({ "connected": false, "active_tab": "m1", "tabs": tabs });
    assert_eq!(state(), open);
    let not_tabs = json!({ "active_tab": "m1", "tabs": "none" });
    let refused = server.send("POST", "/api/agent-state", Some(&not_tabs));
    assert_eq!(refused.status, 422);
    assert_eq!(state(), open);

    // A page on its long poll is connected, and stays so for the moment before it asks again.
    let seq = server.get("/api/agent-events")["seq"].as_u64().unwrap();
    let poll = format!("/api/agent-events?since={seq}");
    let heard = thread::scope(|scope| {
        let waiting = scope.spawn(|| server.get(&poll));
        let began = Instant::now();
        while state()["connected"] != true {
            assert!(
                began.elapsed() < Duration::from_secs(10),
                "no page connected"
            );
            thread::sleep(Duration::from_millis(20));
        }
        waiting.join().unwrap()
    });
    assert_eq!(heard["events"][0]["tool"], "cad_viewer_state");
    assert_eq!(heard["events"][0]["summary"], "2 open tabs");
    assert_eq!(heard["events"][0]["tab_id"], Value::Null);
    assert_eq!(state()["connected"], true);
}

#[test]
fn cad_focus_turns_a_drawing_or_a_3d_camera_and_refuses_the_two_mixed() {
    let server = Server::start("focus_3d", false);
    let turned = server.tool("cad_focus", json!({ "file": DRAWING, "rotation": -90 }));
    let quarter = json!({ "focused": true, "file": DRAWING, "note": "", "rotation": 270.0 });
    assert_eq!(turned, quarter);
    let twice = json!({ "file": DRAWING, "rotation": 720, "note": "upright" });
    assert_eq!(server.tool("cad_focus", twice)["rotation"], 0.0);

    let camera = json!({
        "preset": "top", "azimuth": -30, "elevation": 25.5, "distance_factor": 1.5,
        "target": [1, 2, 3], "edges": true, "part_id": "p0",
    });
    let kept = json!({
        "preset": "top", "azimuth": 330.0, "elevation": 25.5, "distance_factor": 1.5,
        "target": [1.0, 2.0, 3.0], "edges": true, "part_id": "p0",
    });
    let looked = json!({ "file": BRACKET, "camera_3d": camera, "note": "boss" });
    let looked = server.tool("cad_focus", looked);
    let boss = json!({ "focused": true, "file": BRACKET, "camera_3d": kept, "note": "boss" });
    assert_eq!(looked, boss);
    // Without a file, the page picks the 3D tab.
    let anywhere = server.tool("cad_focus", json!({ "camera_3d": {} }));
    assert_eq!(
        anywhere,
        json!({ "focused": true, "camera_3d": {}, "note": "" })
    );

    let events = server.events();
    assert_eq!(events.len(), 4);
    assert_eq!(
        (&events[0]["tab_id"], &events[0]["rotation"]),
        (&json!("t1"), &json!(270.0))
    );
    assert_eq!(events[1]["rotation"], 0.0);
    let model = &events[2];
    assert_eq!(
        (&model["tab_id"], &model["file"]),
        (&Value::Null, &Value::Null)
    );
    assert_eq!(model["model_file"], BRACKET);
    assert_eq!(model["camera_3d"], kept);
    assert_eq!(model["summary"], "boss");
    // A camera that is only turned asks the page for no frame.
    for unset in ["rotation", "capture"] {
        assert!(model.get(unset).is_none(), "{unset}: {model}");
    }
    assert!(events[3].get("model_file").is_none());
    assert_eq!(events[3]["camera_3d"], json!({}));

    let capture_2d = "capture is supported with camera_3d only; use cad_render_png for 2D";
    for (args, why) in [
        (
            json!({ "camera_3d": { "zoom": 2 } }),
            "unknown field `zoom`",
        ),
        (
            json!({ "camera_3d": { "preset": "side" } }),
            "preset must be one of iso, top",
        ),
        (
            json!({ "camera_3d": { "elevation": 90.5 } }),
            "elevation must be from -90 to 90",
        ),
        (
            json!({ "camera_3d": { "elevation": -91 } }),
            "elevation must be from -90 to 90",
        ),
        (
            json!({ "camera_3d": { "distance_factor": 0.01 } }),
            "distance_factor must be from",
        ),
        (
            json!({ "camera_3d": { "distance_factor": 21 } }),
            "distance_factor must be from",
        ),
        (json!({ "camera_3d": { "target": [0, 0] } }), "'camera_3d'"),
        (
            json!({ "camera_3d": {}, "bbox": [0, 0, 1, 1] }),
            "not a 3D camera",
        ),
        (
            json!({ "camera_3d": {}, "layout": "Model" }),
            "not a 3D camera",
        ),
        (
            json!({ "camera_3d": {}, "rotation": 90 }),
            "not a 3D camera",
        ),
        (json!({ "file": DRAWING, "capture": true }), capture_2d),
        (json!({ "file": DRAWING, "rotation": "east" }), "'rotation'"),
        (json!({ "rotation": 90 }), "file"),
        (json!({ "file": DRAWING, "zoom": 2 }), "zoom"),
    ] {
        let error = server.tool_error("cad_focus", args.clone());
        assert!(error.contains(why), "{args}: {error}");
    }
    assert_eq!(server.events().len(), 4);
}

#[test]
fn a_3d_capture_fails_at_once_without_a_page_and_returns_the_frame_one_sends() {
    let server = Server::start("capture", false);
    let shot = |azimuth: u32| {
        let camera = json!({ "azimuth": azimuth, "elevation": 25 });
        json!({ "file": BRACKET, "camera_3d": camera, "capture": true })
    };
    let asked = Instant::now();
    let error = server.tool_error("cad_focus", shot(0));
    assert!(
        asked.elapsed() < Duration::from_secs(1),
        "{:?}",
        asked.elapsed()
    );
    assert!(
        error.contains("no_viewer") && error.contains("no browser viewer"),
        "{error}"
    );
    assert!(server.events().is_empty());

    let frame = |seq: u64| [PNG_MAGIC, format!("frame {seq}").as_bytes()].concat();
    let post = |path: &str, content_type: &str, body: &[u8]| {
        server.send_as("POST", path, content_type, body).status
    };
    thread::scope(|scope| {
        // The page: it sends the frame of each capture it hears of, and is away from its long
        // poll for a moment after each answer.
        let page = scope.spawn(|| {
            let (mut since, mut captured, began) = (0, Vec::new(), Instant::now());
            while captured.len() < 3 && began.elapsed() < Duration::from_secs(30) {
                let feed = server.get(&format!("/api/agent-events?since={since}"));
                since = feed["seq"].as_u64().unwrap();
                for event in feed["events"].as_array().unwrap() {
                    if event["capture"] != true {
                        continue;
                    }
                    let seq = event["seq"].as_u64().unwrap();
                    let path = format!("/api/agent-capture/{seq}");
                    assert_eq!(post(&path, "image/png", &frame(seq)), 204);
                    // Its frame is taken once.
                    assert_eq!(post(&path, "image/png", &frame(seq)), 404);
                    captured.push(event.clone());
                }
                thread::sleep(Duration::from_millis(150));
            }
            captured
        });
        let began = Instant::now();
        while server.tool("cad_viewer_state", json!({}))["connected"] != true {
            assert!(
                began.elapsed() < Duration::from_secs(10),
                "no page connected"
            );
            thread::sleep(Duration::from_millis(20));
        }
        // One after the other, so the later ones are asked while the page is between two polls.
        for azimuth in [0, 120, 240] {
            let call = json!({ "name": "cad_focus", "arguments": shot(azimuth) });
            let result = server.rpc("tools/call", call);
            assert_eq!(result["isError"], false, "{result}");
            let output = &result["structuredContent"];
            assert_eq!(output["camera_3d"]["azimuth"], f64::from(azimuth));
            assert_eq!(
                (&output["focused"], &output["file"]),
                (&json!(true), &json!(BRACKET))
            );
            let event = server.events().pop().unwrap();
            assert_eq!(
                (&event["tool"], &event["capture"]),
                (&json!("cad_focus"), &json!(true))
            );
            let [_, image] = &result["content"].as_array().unwrap()[..] else {
                panic!("{result}");
            };
            assert_eq!(
                (&image["type"], &image["mimeType"]),
                (&json!("image"), &json!("image/png"))
            );
            let png = STANDARD.decode(image["data"].as_str().unwrap()).unwrap();
            assert!(png == frame(event["seq"].as_u64().unwrap()), "{event}");
        }
        let captured = page.join().unwrap();
        let azimuths: Vec<&Value> = captured
            .iter()
            .map(|e| &e["camera_3d"]["azimuth"])
            .collect();
        assert_eq!(azimuths, [0.0, 120.0, 240.0]);
        assert!(captured.iter().all(|event| event["model_file"] == BRACKET));
    });

    // What answers no capture, or is no PNG, is refused.
    let png = frame(0);
    assert_eq!(post("/api/agent-capture/999", "image/png", &png), 404);
    assert_eq!(
        post("/api/agent-capture/999", "application/octet-stream", &png),
        400
    );
    assert_eq!(post("/api/agent-capture/999", "image/png", b"GIF89a"), 400);
    assert_eq!(post("/api/agent-capture/999", "image/png", b""), 400);
    assert_eq!(post("/api/agent-capture/last", "image/png", &png), 400);
    let too_large = [PNG_MAGIC, &vec![0; 4 * 1024 * 1024][..]].concat();
    assert_eq!(post("/api/agent-capture/999", "image/png", &too_large), 413);
}

#[tokio::test]
async fn closing_the_feed_fails_a_capture_that_waits_for_its_frame() {
    let shot = || AgentAction {
        tool: "cad_focus".to_owned(),
        capture: true,
        ..AgentAction::default()
    };
    let coded = |error: McpError| match error {
        McpError::Coded { code, .. } => code,
        other => panic!("{other}"),
    };
    let soon = Duration::from_secs(2);
    let feed = Arc::new(AgentFeed::default());
    let capture = |feed: &Arc<AgentFeed>| {
        let feed = feed.clone();
        tokio::spawn(async move { feed.capture(shot()).await })
    };

    // No page has asked yet.
    assert!(!feed.is_connected());
    let asked = Instant::now();
    assert_eq!(coded(feed.capture(shot()).await.unwrap_err()), "no_viewer");
    assert!(
        asked.elapsed() < Duration::from_millis(50),
        "{:?}",
        asked.elapsed()
    );

    // A page on its long poll hears of the capture and sends its frame.
    let page = tokio::spawn({
        let feed = feed.clone();
        async move { feed.wait_since(0, Duration::from_secs(25)).await }
    });
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(feed.is_connected());
    let first = capture(&feed);
    let heard = tokio::time::timeout(soon, page).await;
    let heard = heard.expect("the poll is still waiting").unwrap();
    assert_eq!(
        (&heard["seq"], &heard["events"][0]["capture"]),
        (&json!(1), &json!(true))
    );
    assert!(!feed.resolve_capture(2, b"early".to_vec()));
    assert!(feed.resolve_capture(1, b"frame".to_vec()));
    let first = tokio::time::timeout(soon, first).await;
    assert_eq!(
        first
            .expect("the capture is still waiting")
            .unwrap()
            .unwrap(),
        b"frame"
    );
    assert!(!feed.resolve_capture(1, b"again".to_vec()));

    // The page is between two polls, so a capture waits for it: until the server stops.
    assert!(feed.is_connected());
    let second = capture(&feed);
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(!second.is_finished());
    feed.close();
    let second = tokio::time::timeout(soon, second).await;
    let second = second.expect("the capture is still waiting").unwrap();
    assert_eq!(coded(second.unwrap_err()), "capture_timeout");
    assert!(!feed.resolve_capture(2, b"late".to_vec()));
    assert_eq!(coded(feed.capture(shot()).await.unwrap_err()), "no_viewer");
}

#[test]
fn the_rows_of_a_table_of_a_tab_are_paged_as_cad_tables_pages_them() {
    let server = Server::start("table", false);
    assert_eq!(server.agent_open(SCHEDULES).json()["tab_id"], "t2");
    let page = server.get("/api/table?tab=t2&table=0&offset=1&limit=2");
    let asked = json!({ "file": SCHEDULES, "table": 0, "offset": 1, "limit": 2 });
    assert_eq!(page, server.tool("cad_tables", asked));
    let mut keys: Vec<&str> = page
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    keys.sort_unstable();
    let shape = [
        "bbox", "cols", "grid", "has_more", "index", "layout", "merges", "offset", "rows", "source",
    ];
    assert_eq!(keys, shape);
    assert_eq!(page["bbox"], json!([0.0, 54.0, 180.0, 110.0]));
    assert_eq!(
        (&page["rows"], &page["offset"], &page["has_more"]),
        (&json!(5), &json!(1), &json!(true))
    );
    assert_eq!(page["merges"], json!([[2, 0, 4, 0], [2, 4, 4, 4]]));
    assert_eq!(page["grid"].as_array().unwrap().len(), 2);
    assert_eq!(
        page["grid"][0],
        json!(["구분", "부호", "규격", "간격", "비고"])
    );

    // Without offset and limit, the first 50 rows; a limit of 0 still gives a row.
    let whole = server.get("/api/table?tab=t2&table=1");
    assert_eq!(whole["index"], 1);
    assert_eq!(whole["grid"].as_array().unwrap().len(), whole["rows"]);
    assert_eq!(whole["has_more"], false);
    let one = server.get("/api/table?tab=t2&table=1&limit=0");
    assert_eq!(one["grid"].as_array().unwrap().len(), 1);

    for (path, status) in [
        ("/api/table?tab=t2&table=2", 400),
        ("/api/table?tab=t2", 400),
        ("/api/table?tab=t2&table=-1", 400),
        ("/api/table?tab=t9&table=0", 404),
    ] {
        assert_eq!(server.send("GET", path, None).status, status, "{path}");
    }
    let none = server.send("GET", "/api/table?tab=t1&table=0", None);
    assert_eq!(none.status, 400);
    assert!(
        none.json().to_string().contains("of the 0 tables"),
        "{}",
        none.json()
    );
}

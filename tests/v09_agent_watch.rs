//! v0.9 regressions for the live agent watch of `cad serve`: the feed of `/mcp` tool calls
//! behind `/api/agent-events`, `/api/agent-info`, `/api/agent-open`, `cad_focus`, and
//! `--mcp-allow-write`. Every request goes over real loopback TCP.

use std::fs;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use cad::markup::sidecar_path_for;
use cad::serve::{AgentFeed, ServeArgs, start_test_server};
use serde_json::{Value, json};
use tokio::runtime::Runtime;

/// Opened by the command line as tab `t1`.
const DRAWING: &str = "demo-multi-sheet.dxf";
/// Below the root, and open in no tab.
const PIER: &str = "sub/pier.dxf";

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
    /// Serve `<root>/demo-multi-sheet.dxf` from a fresh root that also holds `sub/pier.dxf` and
    /// `notes.txt`, with `outside.dxf` beside the root.
    fn start(test: &str, mcp_allow_write: bool) -> Self {
        let parent = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("v09_{test}"));
        let _ = fs::remove_dir_all(&parent);
        let root = parent.join("root");
        fs::create_dir_all(root.join("sub")).unwrap();
        let fixtures = Path::new("fixtures/local");
        fs::copy(fixtures.join(DRAWING), root.join(DRAWING)).unwrap();
        fs::copy(fixtures.join("sample-bridge-pier.dxf"), root.join(PIER)).unwrap();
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
        let head = format!(
            "{method} {path} HTTP/1.1\r\nHost: {}\r\nAuthorization: Bearer {}\r\n\
             Content-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            self.addr,
            self.token,
            body.len()
        );
        let mut stream = TcpStream::connect(self.addr).unwrap();
        stream.write_all(head.as_bytes()).unwrap();
        stream.write_all(body.as_bytes()).unwrap();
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
    assert_eq!(names.len(), 11, "{names:?}");
    assert!(names.contains(&"cad_focus") && !names.contains(&"cad_markup_add"));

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

//! v0.22 HTTP, MCP and CLI contracts for plan extrusion.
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
    root
}

fn envelope(bytes: &[u8]) -> (Value, &[u8]) {
    let n = u32::from_le_bytes(bytes[..4].try_into().unwrap()) as usize;
    let (prefix, stl) = bytes[4..].split_at(n);
    (serde_json::from_slice(prefix).unwrap(), stl)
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
fn http_extrude() {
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
fn cli_extrude() {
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
    };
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

//! M3/M4 regressions for `cad serve`: page bootstrap, auth and origin guards, CADV viewport,
//! visibility-matched pick, Diff info, markup ETags, photo upload, reports, and read-only `/mcp`.
//! Every request goes over real loopback TCP.

use std::collections::BTreeMap;
use std::fs;
use std::io::{Cursor, Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::{Path, PathBuf};

use cad::load::load_drawing;
use cad::render::{ViewportQuery, pack_drawing_viewport_cadv};
use cad::serve::{ServeArgs, start_test_server};
use cad::spatial::Aabb;
use image::{DynamicImage, GenericImageView, ImageFormat, Rgb, RgbImage};
use serde_json::{Value, json};
use tokio::runtime::Runtime;

const GROUND: &str = "fixtures/open/contoso-cc0/Ground.dwg";
const EVIL: &str = "https://evil.example";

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

    fn text(&self) -> String {
        String::from_utf8(self.body.clone()).unwrap()
    }
}

impl Server {
    fn start(file: &Path, diff_old: Option<&Path>) -> Self {
        let runtime = Runtime::new().unwrap();
        let args = ServeArgs {
            file: Some(file.to_path_buf()),
            diff_old: diff_old.map(Path::to_path_buf),
            input_unit: None,
            port: 0,
            open: false,
            root: file.parent().unwrap().to_path_buf(),
            mcp_allow_write: false,
        };
        let (addr, token, _task) = runtime.block_on(start_test_server(args)).unwrap();
        assert!(addr.ip().is_loopback() && addr.port() != 0);
        Self {
            addr,
            token,
            _runtime: runtime,
        }
    }

    /// Send exactly these headers, plus Content-Length and Connection.
    fn raw(&self, method: &str, path: &str, headers: &[(&str, &str)], body: &[u8]) -> Reply {
        let mut head = format!("{method} {path} HTTP/1.1\r\n");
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

    fn anonymous(&self, method: &str, path: &str) -> Reply {
        self.raw(method, path, &[("Host", &self.addr.to_string())], b"")
    }

    fn send(&self, method: &str, path: &str, headers: &[(&str, &str)], body: &[u8]) -> Reply {
        let host = self.addr.to_string();
        let bearer = format!("Bearer {}", self.token);
        let mut all = vec![("Host", host.as_str()), ("Authorization", &bearer)];
        all.extend(headers);
        self.raw(method, path, &all, body)
    }

    fn get(&self, path: &str) -> Reply {
        self.send("GET", path, &[], b"")
    }

    fn put_markup(&self, condition: &[(&str, &str)], markup: &Value) -> Reply {
        let mut headers = vec![("Content-Type", "application/json")];
        headers.extend(condition);
        self.send(
            "PUT",
            "/api/markup",
            &headers,
            markup.to_string().as_bytes(),
        )
    }

    fn upload(&self, defect_id: &str, photo: &[u8]) -> Reply {
        let mut body = Vec::new();
        write!(
            body,
            "--XX\r\nContent-Disposition: form-data; name=\"defect_id\"\r\n\r\n{defect_id}\r\n\
             --XX\r\nContent-Disposition: form-data; name=\"file\"; filename=\"a.png\"\r\n\
             Content-Type: image/png\r\n\r\n"
        )
        .unwrap();
        body.extend(photo);
        body.extend(b"\r\n--XX--\r\n");
        let content_type = ("Content-Type", "multipart/form-data; boundary=XX");
        self.send("POST", "/api/photos", &[content_type], &body)
    }
}

fn fresh_dir(test: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("m3_serve_{test}"));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

/// A drawing of horizontal lines from x = 0 to 100, one `(layer, y)` each, with a
/// handle that follows from y. `GRID` is off.
fn write_lines_dxf(path: &Path, lines: &[(&str, f64)]) {
    let mut dxf = String::from(
        "0\nSECTION\n2\nHEADER\n9\n$ACADVER\n1\nAC1015\n9\n$INSUNITS\n70\n4\n0\nENDSEC\n\
         0\nSECTION\n2\nTABLES\n0\nTABLE\n2\nLAYER\n70\n3\n",
    );
    for (name, color) in [("WALL", 7), ("GRID", -3), ("DIMS", 5)] {
        dxf += &format!("0\nLAYER\n2\n{name}\n70\n0\n62\n{color}\n6\nCONTINUOUS\n");
    }
    dxf += "0\nENDTAB\n0\nENDSEC\n0\nSECTION\n2\nENTITIES\n";
    for (layer, y) in lines {
        let handle = 0xA0 + *y as u32;
        dxf += &format!(
            "0\nLINE\n5\n{handle:X}\n8\n{layer}\n10\n0.0\n20\n{y:.1}\n11\n100.0\n21\n{y:.1}\n"
        );
    }
    dxf += "0\nENDSEC\n0\nEOF\n";
    fs::write(path, dxf).unwrap();
}

fn lines_drawing(test: &str) -> PathBuf {
    let path = fresh_dir(test).join("lines.dxf");
    write_lines_dxf(&path, &[("WALL", 0.0), ("GRID", 50.0), ("DIMS", 80.0)]);
    path
}

fn seg_cnt(cadv: &[u8]) -> u32 {
    assert_eq!(&cadv[..4], b"CADV");
    u32::from_le_bytes(cadv[28..32].try_into().unwrap())
}

#[test]
fn page_carries_the_session_token_and_is_closed_to_other_sites() {
    let server = Server::start(&lines_drawing("page"), None);
    let page = server.anonymous("GET", "/");
    assert_eq!(page.status, 200);
    assert!(page.headers["content-type"].starts_with("text/html"));
    assert_eq!(page.headers["cache-control"], "no-store");
    let meta = format!(r#"<meta name="cad-token" content="{}">"#, server.token);
    assert!(page.text().contains(&meta));
    assert_eq!(server.token.len(), 64);

    for (path, content_type) in [
        ("/cadv.js", "text/javascript"),
        ("/geom2d.js", "text/javascript"),
        ("/stl.js", "text/javascript"),
        ("/viewer3d.js", "text/javascript"),
        ("/app.js", "text/javascript"),
        ("/i18n.js", "text/javascript"),
        ("/transport.js", "text/javascript"),
        ("/markup-store.js", "text/javascript"),
        ("/favicon.svg", "image/svg+xml"),
        ("/styles.css", "text/css"),
        ("/health", "application/json"),
    ] {
        let reply = server.anonymous("GET", path);
        assert_eq!(reply.status, 200, "{path}");
        assert!(reply.headers["content-type"].starts_with(content_type));
        assert!(!reply.text().contains(&server.token));
    }

    let host = server.addr.to_string();
    for headers in [
        vec![("Host", "evil.example")],
        vec![("Host", host.as_str()), ("Origin", EVIL)],
        vec![("Host", host.as_str()), ("Sec-Fetch-Site", "cross-site")],
    ] {
        let reply = server.raw("GET", "/", &headers, b"");
        assert_eq!(reply.status, 403, "{headers:?}");
        assert!(!reply.text().contains(&server.token));
    }
}

#[test]
fn api_and_mcp_need_the_token_and_a_local_origin() {
    let server = Server::start(&lines_drawing("auth"), None);
    for (method, path) in [
        ("GET", "/api/info"),
        ("GET", "/api/viewport"),
        ("GET", "/api/pick"),
        ("GET", "/api/markup"),
        ("PUT", "/api/markup"),
        ("POST", "/api/photos"),
        ("GET", "/api/photos/a.jpg"),
        ("POST", "/api/report"),
        ("GET", "/api/workspace"),
        ("POST", "/api/open"),
        ("DELETE", "/api/tabs/t1"),
        ("POST", "/api/tabs/t1/swap"),
        ("POST", "/api/folder/open"),
        ("GET", "/api/attrs"),
        ("GET", "/api/grep"),
        ("POST", "/api/export"),
        ("GET", "/api/agent-events"),
        ("GET", "/api/agent-info"),
        ("POST", "/api/agent-open"),
        ("POST", "/api/agent-state"),
        ("POST", "/api/agent-capture/1"),
        ("GET", "/api/table"),
        ("POST", "/mcp"),
    ] {
        assert_eq!(
            server.anonymous(method, path).status,
            401,
            "{method} {path}"
        );
        let foreign = server.send(method, path, &[("Origin", EVIL)], b"");
        assert_eq!(foreign.status, 403, "{method} {path}");
    }
    let own_origin = format!("http://{}", server.addr);
    let own = server.send("GET", "/api/info", &[("Origin", &own_origin)], b"");
    assert_eq!(own.status, 200);
}

#[test]
fn ground_info_and_viewport_match_the_drawing() {
    let server = Server::start(Path::new(GROUND), None);
    let drawing = load_drawing(Path::new(GROUND), None).unwrap();
    let world = drawing.world_bbox.unwrap();

    let info = server.get("/api/info").json();
    assert_eq!(info["file"], "Ground.dwg");
    assert_eq!(info["diff_mode"], false);
    assert_eq!(info["unit"], "mm");
    assert_eq!(info["unit_assumed"], true);
    assert_eq!(info["world_bbox"]["max_x"], world.max_x);
    let names: Vec<&str> = info["layers"]
        .as_array()
        .unwrap()
        .iter()
        .map(|l| l["name"].as_str().unwrap())
        .collect();
    assert!(names.iter().eq(drawing.layers.keys()));
    assert!(info["takeoff"]["total_length"].as_f64().unwrap() > 0.0);
    assert!(info["takeoff"]["blocks"].is_array());

    let path = format!(
        "/api/viewport?min_x={}&min_y={}&max_x={}&max_y={}&px_w=1600&px_h=900",
        world.min_x, world.min_y, world.max_x, world.max_y
    );
    let reply = server.get(&path);
    assert_eq!(reply.status, 200);
    assert_eq!(reply.headers["content-type"], "application/octet-stream");
    assert!(seg_cnt(&reply.body) > 100);
    let expected = pack_drawing_viewport_cadv(
        &drawing,
        &ViewportQuery {
            view: Aabb::new(world.min_x, world.min_y, world.max_x, world.max_y),
            px_w: 1600,
            px_h: 900,
            visible_layers: None,
            overscan: 1.3,
            plot_style: Default::default(),
        },
    );
    assert_eq!(reply.body[..48], expected[..48]);
    assert!(reply.body == expected);
}

#[test]
fn pick_finds_exactly_what_the_viewport_shows() {
    let server = Server::start(&lines_drawing("pick"), None);
    let shown = |y: f64, layers: &str| {
        let view = format!("min_x=0&min_y={}&max_x=100&max_y={}", y - 1.0, y + 1.0);
        let path = format!("/api/viewport?{view}&px_w=1000&px_h=20{layers}");
        seg_cnt(&server.get(&path).body)
    };
    let pick = |y: f64, layers: &str| {
        let path = format!("/api/pick?x=50&y={y}&tol=0.5{layers}");
        server.get(&path).json()["hit"].clone()
    };

    let hit = pick(0.25, "&layers=WALL");
    assert_eq!(hit["layer"], "WALL");
    assert_eq!(hit["type"], "LINE");
    assert_eq!(hit["handle"], "A0");
    assert_eq!(hit["distance"], 0.25);
    assert_eq!(hit["bbox"]["max_x"], 100.0);

    // GRID is off in the file: hidden by default, but shown and picked once switched on.
    for (y, layers, is_shown) in [
        (0.0, "", true),
        (0.0, "&layers=WALL,DIMS", true),
        (0.0, "&layers=DIMS", false),
        (0.0, "&layers=", false),
        (50.0, "", false),
        (50.0, "&layers=WALL,DIMS", false),
        (50.0, "&layers=WALL,GRID", true),
    ] {
        assert_eq!(shown(y, layers) > 0, is_shown, "viewport y={y} {layers}");
        assert_eq!(!pick(y, layers).is_null(), is_shown, "pick y={y} {layers}");
    }
    assert!(pick(20.0, "").is_null());
    let infinite = server.get("/api/pick?x=inf&y=0&tol=1");
    assert_eq!(infinite.status, 400);
}

#[test]
fn diff_mode_reports_clusters_and_picks_changes() {
    let dir = fresh_dir("diff");
    let (old, new) = (dir.join("old.dxf"), dir.join("new.dxf"));
    write_lines_dxf(&old, &[("WALL", 0.0), ("DIMS", 40.0)]);
    write_lines_dxf(&new, &[("WALL", 0.0), ("WALL", 9000.0)]);
    for (path, value) in [(&old, "D13@200"), (&new, "D13@150")] {
        let text = format!("0\nTEXT\n5\nF0\n8\nDIMS\n10\n5.0\n20\n9000.0\n40\n2.5\n1\n{value}\n");
        let dxf = fs::read_to_string(path).unwrap();
        let end = dxf.rfind("0\nENDSEC").unwrap();
        fs::write(path, format!("{}{text}{}", &dxf[..end], &dxf[end..])).unwrap();
    }
    let server = Server::start(&new, Some(&old));

    let info = server.get("/api/info").json();
    assert_eq!(info["diff_mode"], true);
    assert_eq!(info["old_file"], "old.dxf");
    assert_eq!(info["diff_summary"]["unchanged"], 1);
    assert_eq!(info["diff_summary"]["added"], 1);
    assert_eq!(info["diff_summary"]["removed"], 1);
    let clusters = info["clusters"].as_array().unwrap();
    assert_eq!(clusters.len(), 2);
    assert!(clusters.iter().all(|c| c["min_x"].is_number()));
    let change = &info["text_changes"][0];
    assert_eq!(info["text_changes"].as_array().unwrap().len(), 1);
    assert_eq!(change["kind"], "TXT");
    assert_eq!(change["old_text"], "D13@200");
    assert_eq!(change["new_text"], "D13@150");
    assert_eq!((&change["x"], &change["y"]), (&json!(5.0), &json!(9000.0)));
    assert!(change["cluster_id"].is_number());

    let pick = |y: u32, query: &str| {
        let path = format!("/api/pick?x=50&y={y}&tol=0.5{query}");
        server.get(&path).json()["hit"].clone()
    };
    assert_eq!(pick(0, "&mode=diff")["diff_status"], "unchanged");
    assert_eq!(pick(9000, "&mode=diff")["diff_status"], "added");
    assert_eq!(pick(40, "&mode=diff")["diff_status"], "removed");
    assert!(pick(40, "&mode=diff&layers=WALL").is_null());
    // The removed line is not in the new drawing itself.
    assert!(pick(40, "&mode=normal").is_null());

    let viewport = |mode: &str| {
        let view = "min_x=0&min_y=30&max_x=100&max_y=50&px_w=1000&px_h=200";
        server
            .get(&format!("/api/viewport?{view}&mode={mode}"))
            .body
    };
    let (diff, normal) = (viewport("diff"), viewport("normal"));
    assert_eq!((diff[6], seg_cnt(&diff)), (1, 1));
    assert_eq!((normal[6], seg_cnt(&normal)), (0, 0));
}

fn markup(memo: &str, photo_path: Option<&str>) -> Value {
    json!({
        "schema_version": 1,
        "drawing_file": "lines.dxf",
        "unit": "millimeters",
        "defects": [{
            "id": "def_1",
            "code": "C-01",
            "kind": "C",
            "geometry": "line",
            "points": [[10.123456789012345, 0.1], [90.0, 1e8]],
            "width_mm": 0.3,
            "length_m": 1.25,
            "area_m2": null,
            "count_ea": null,
            "member": "교각 P1",
            "memo": memo,
            "photo_path": photo_path,
            "inspector": "점검자",
            "updated_at": "2026-12-24T10:00:00+09:00",
        }],
    })
}

#[test]
fn markup_saves_need_the_current_etag() {
    let server = Server::start(&lines_drawing("markup"), None);
    let empty = server.get("/api/markup").json();
    assert!(empty["etag"].is_null());
    assert_eq!(empty["file"]["defects"], json!([]));

    let first = markup("첫 저장", None);
    assert_eq!(server.put_markup(&[], &first).status, 400);
    let created = server.put_markup(&[("If-None-Match", "*")], &first);
    assert_eq!(created.status, 200);
    let old_etag = created.json()["etag"].as_str().unwrap().to_string();
    assert_eq!(created.headers["etag"], format!("\"{old_etag}\""));
    let loaded = server.get("/api/markup").json();
    assert_eq!(loaded["etag"], *old_etag);
    assert_eq!(loaded["file"], first);

    let second = markup("두 번째", None);
    let updated = server.put_markup(&[("If-Match", &created.headers["etag"])], &second);
    assert_eq!(updated.status, 200);
    let new_etag = updated.json()["etag"].as_str().unwrap().to_string();
    assert_ne!(new_etag, old_etag);

    for condition in [("If-Match", old_etag.as_str()), ("If-None-Match", "*")] {
        let stale = server.put_markup(&[condition], &first);
        assert_eq!(stale.status, 412, "{condition:?}");
        let body = stale.json();
        assert_eq!(body["actual"], *new_etag);
        assert!(body["error"].is_string());
    }
    assert_eq!(server.get("/api/markup").json()["file"], second);
    let fresh = server.put_markup(&[("If-Match", &new_etag)], &first);
    assert_eq!(fresh.status, 200);

    let current = fresh.json()["etag"].as_str().unwrap().to_string();
    let escaping = markup("", Some("lines.cad-photos/../secret.jpg"));
    let refused = server.put_markup(&[("If-Match", &current)], &escaping);
    assert_eq!(refused.status, 400);
}

#[test]
fn large_photo_is_resized_served_and_printed_in_both_reports() {
    let drawing = lines_drawing("photos");
    fs::write(drawing.with_file_name("secret.jpg"), b"secret").unwrap();
    let server = Server::start(&drawing, None);

    // Noise does not compress, so the PNG is about 5 MB.
    let mut seed = 1_u32;
    let noise = RgbImage::from_fn(1800, 1000, |_, _| {
        seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        let [_, r, g, b] = seed.to_le_bytes();
        Rgb([r, g, b])
    });
    let mut png = Cursor::new(Vec::new());
    DynamicImage::from(noise)
        .write_to(&mut png, ImageFormat::Png)
        .unwrap();
    let png = png.into_inner();
    assert!(png.len() > 2_200_000);

    let uploaded = server.upload("def_1", &png);
    assert_eq!(uploaded.status, 200, "{}", uploaded.text());
    let photo_path = uploaded.json()["photo_path"].as_str().unwrap().to_string();
    let name = photo_path.strip_prefix("lines.cad-photos/").unwrap();

    let photo = server.get(&format!("/api/photos/{name}"));
    assert_eq!(photo.status, 200);
    assert_eq!(photo.headers["content-type"], "image/jpeg");
    let jpeg = image::load_from_memory_with_format(&photo.body, ImageFormat::Jpeg).unwrap();
    assert_eq!(jpeg.dimensions(), (1600, 889));

    for path in ["..%2Fsecret.jpg", "..%2F..%2Fsecret.jpg"] {
        let refused = server.get(&format!("/api/photos/{path}"));
        assert_eq!(refused.status, 400, "{path}");
    }
    assert_eq!(server.get("/api/photos/none.jpg").status, 404);
    assert_eq!(server.upload("def_1", b"not an image").status, 400);

    let saved = server.put_markup(
        &[("If-None-Match", "*")],
        &markup("사진", Some(&photo_path)),
    );
    assert_eq!(saved.status, 200);
    for (format, magic) in [("docx", &b"PK\x03\x04"[..]), ("pdf", b"%PDF-")] {
        let report = server.send("POST", &format!("/api/report?format={format}"), &[], b"");
        assert_eq!(
            report.status,
            200,
            "{}",
            String::from_utf8_lossy(&report.body)
        );
        assert!(report.body.starts_with(magic), "{format}");
        let disposition = &report.headers["content-disposition"];
        assert!(disposition.starts_with("attachment") && disposition.contains(format));
    }
}

#[test]
fn mcp_answers_json_rpc() {
    let server = Server::start(&lines_drawing("mcp"), None);
    let request = json!({ "jsonrpc": "2.0", "id": 7, "method": "tools/list" }).to_string();
    let headers = [("Content-Type", "application/json")];
    let reply = server.send("POST", "/mcp", &headers, request.as_bytes());
    assert_eq!(reply.status, 200);
    let body = reply.json();
    assert_eq!(body["jsonrpc"], "2.0");
    assert_eq!(body["id"], 7);
    assert!(body["result"]["tools"].is_array());
}

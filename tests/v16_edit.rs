//! v0.16 regressions for editing a drawing over the HTTP API of `cad serve`: `/api/edit` with its
//! undo and redo, object snap, box selection, grips, `edit_handle` in `/api/pick`, `/api/query`,
//! the modified DXF export, what a tab keeps across edits, and the write gate of `cad_edit`.
//! Every request goes over real loopback TCP.

use std::collections::BTreeMap;
use std::fs;
use std::io::{Cursor, Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::{Path, PathBuf};

use acadrust::entities::RasterImage;
use acadrust::objects::{ImageDefinition, ObjectType};
use acadrust::types::{Handle, Vector3};
use acadrust::{CadDocument, DxfWriter, EntityType};
use cad::edit::EditSession;
use cad::load::{load_drawing_bytes, read_document_bytes};
use cad::serve::{ServeArgs, start_test_server};
use image::{ImageFormat, RgbaImage};
use serde_json::{Value, json};
use tokio::runtime::Runtime;

const fn assert_shareable<T: Clone + Send + Sync>() {}
const _: () = assert_shareable::<EditSession>();

/// In millimeters: the block TAG of one line placed at (10, 10), a long line B5 that B6 crosses
/// at (30, 0), a circle, a quarter arc, and a text on NOTES.
const PLAN: &str = "0 SECTION\n2 HEADER\n9 $ACADVER\n1 AC1015\n9 $INSUNITS\n70 4\n0 ENDSEC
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

/// A drawing with the line 30 that names `refs\A.dxf` below its directory and `..\outside.dxf`
/// above it.
const HOST: &str = "0 SECTION\n2 BLOCKS
    0 BLOCK\n8 0\n2 A\n70 4\n10 0\n20 0\n1 refs\\A.dxf
    0 ENDBLK\n8 0
    0 BLOCK\n8 0\n2 OUT\n70 4\n10 0\n20 0\n1 ..\\outside.dxf
    0 ENDBLK\n8 0
    0 ENDSEC
    0 SECTION\n2 ENTITIES
    0 INSERT\n5 10\n8 0\n2 A\n10 50\n20 0
    0 INSERT\n5 12\n8 0\n2 OUT\n10 0\n20 0
    0 LINE\n5 30\n8 0\n10 0\n20 0\n11 5\n21 0
    0 ENDSEC\n0 EOF";

/// A line on WALL, which a host shows as `A|WALL`.
const WALL: &str = "0 SECTION\n2 TABLES\n0 TABLE\n2 LAYER\n70 1
    0 LAYER\n2 WALL\n70 0\n62 1\n6 CONTINUOUS
    0 ENDTAB\n0 ENDSEC
    0 SECTION\n2 ENTITIES
    0 LINE\n5 24\n8 WALL\n10 0\n20 10\n11 0\n21 90
    0 ENDSEC\n0 EOF";

/// A DXF file from `<code> <value>` lines.
fn dxf(body: &str) -> Vec<u8> {
    let lines = body.lines().map(str::trim).filter(|l| !l.is_empty());
    let pairs = lines.map(|l| l.split_once(' ').unwrap());
    let text: String = pairs
        .map(|(code, value)| format!("{code}\r\n{value}\r\n"))
        .collect();
    text.into_bytes()
}

/// A drawing of one line that shows `photo.png`, and the bytes of that image.
fn pictured() -> (Vec<u8>, Vec<u8>) {
    let mut doc = CadDocument::new();
    let handle = Handle::new(0x500);
    let mut file = ImageDefinition::new("photo.png");
    file.handle = handle;
    doc.objects
        .insert(handle, ObjectType::ImageDefinition(file));
    let mut image = RasterImage::new("", Vector3::new(10.0, 10.0, 0.0), 2.0, 2.0);
    image.u_vector = Vector3::new(20.0, 0.0, 0.0);
    image.v_vector = Vector3::new(0.0, 20.0, 0.0);
    image.definition_handle = Some(handle);
    doc.add_entity(EntityType::RasterImage(image)).unwrap();
    let mut png = Cursor::new(Vec::new());
    RgbaImage::new(2, 2)
        .write_to(&mut png, ImageFormat::Png)
        .unwrap();
    let drawing = DxfWriter::new(&doc).write_to_vec().unwrap();
    (drawing, png.into_inner())
}

/// An empty directory of this test below the target directory.
fn scratch(name: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("v16_{name}"));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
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

    /// The message of a refusal with `status`.
    fn refused(&self, status: u16) -> String {
        assert_eq!(
            self.status,
            status,
            "{}",
            String::from_utf8_lossy(&self.body)
        );
        self.json()["error"]["message"].as_str().unwrap().to_owned()
    }
}

/// One multipart field: its name, the file name of a file field, and its content.
type Part<'a> = (&'a str, Option<&'a str>, &'a [u8]);

impl Server {
    /// Serve `file`, which is a drawing or nothing, with `root` as `--root`.
    fn start(file: Option<&Path>, root: &Path, mcp_allow_write: bool) -> Self {
        let runtime = Runtime::new().unwrap();
        let args = ServeArgs {
            file: file.map(Path::to_path_buf),
            diff_old: None,
            input_unit: None,
            port: 0,
            open: false,
            root: root.to_path_buf(),
            mcp_allow_write,
        };
        let (addr, token, _task) = runtime.block_on(start_test_server(args)).unwrap();
        Self {
            addr,
            token,
            _runtime: runtime,
        }
    }

    fn send(&self, method: &str, path: &str, content_type: &str, body: &[u8]) -> Reply {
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

    fn get(&self, path: &str) -> Reply {
        self.send("GET", path, "application/json", b"")
    }

    /// The JSON answer of a `GET` that succeeds.
    fn ok(&self, path: &str) -> Value {
        let reply = self.get(path);
        assert_eq!(reply.status, 200, "{path}: {:?}", reply.json());
        reply.json()
    }

    fn post(&self, path: &str, body: &Value) -> Reply {
        let body = body.to_string();
        self.send("POST", path, "application/json", body.as_bytes())
    }

    /// The summary of an edit of `ops` that succeeds.
    fn edit(&self, tab: &str, ops: Value) -> Value {
        let edited = self.post(&format!("/api/edit?tab={tab}"), &json!({ "ops": ops }));
        assert_eq!(edited.status, 200, "{:?}", edited.json());
        edited.json()
    }

    /// The summary of the undo or redo `step`, which succeeds.
    fn step(&self, tab: &str, step: &str) -> Value {
        let stepped = self.post(&format!("/api/edit/{step}?tab={tab}"), &json!({}));
        assert_eq!(stepped.status, 200, "{:?}", stepped.json());
        stepped.json()
    }

    /// `POST /api/open` with `parts`, which succeeds.
    fn open(&self, parts: &[Part]) -> Value {
        let mut body = Vec::new();
        for (name, file_name, content) in parts {
            write!(
                body,
                "--XX\r\nContent-Disposition: form-data; name=\"{name}\""
            )
            .unwrap();
            if let Some(file_name) = file_name {
                write!(body, "; filename=\"{file_name}\"").unwrap();
            }
            body.extend(b"\r\n\r\n");
            body.extend(*content);
            body.extend(b"\r\n");
        }
        body.extend(b"--XX--\r\n");
        let opened = self.send(
            "POST",
            "/api/open",
            "multipart/form-data; boundary=XX",
            &body,
        );
        assert_eq!(opened.status, 200, "{:?}", opened.json());
        opened.json()
    }

    fn layers(&self, tab: &str) -> Vec<String> {
        let info = self.ok(&format!("/api/info?tab={tab}"));
        let layers = info["layers"].as_array().unwrap().iter();
        layers
            .map(|layer| layer["name"].as_str().unwrap().to_owned())
            .collect()
    }

    /// `[x, y]` of each grip of the entity `handle`.
    fn grip_points(&self, tab: &str, handle: &str) -> Value {
        let grips = self.ok(&format!("/api/grips?tab={tab}&handle={handle}"));
        let grips = grips["grips"].as_array().unwrap().iter();
        grips.map(|grip| json!([grip["x"], grip["y"]])).collect()
    }
}

/// Serve `PLAN` as the tab `t1`.
fn plan_server(test: &str) -> Server {
    let dir = scratch(test);
    let file = dir.join("plan.dxf");
    fs::write(&file, dxf(PLAN)).unwrap();
    Server::start(Some(&file), &dir, false)
}

#[test]
fn a_drawing_is_edited_undone_redone_and_exported_as_dxf() {
    let server = plan_server("edit");
    // Before the first edit there is nothing to export, and nothing to undo.
    let export = "/api/export?kind=modified_dxf&tab=t1";
    let no_edits = server.post(export, &json!({})).refused(400);
    assert_eq!(no_edits, "this drawing has no edits to export");
    let nothing = server.post("/api/edit/undo?tab=t1", &json!({}));
    assert_eq!(nothing.refused(400), "nothing to undo");
    assert_eq!(server.layers("t1"), ["0", "NOTES"]);

    // One batch draws on a layer that is new and drags the end of a line: one undo step.
    let summary = server.edit(
        "t1",
        json!([
            { "op": "add_line", "layer": "NEW", "x1": 0, "y1": 50, "x2": 10, "y2": 50 },
            { "op": "move_grip", "handle": "B5", "grip_index": 1, "x": 100, "y": 10 },
        ]),
    );
    let created = summary["created_handles"].as_array().unwrap();
    let [drawn] = &created[..] else {
        panic!("one line, not {summary}");
    };
    let drawn = drawn.as_str().unwrap();
    assert_eq!(summary["modified_handles"], json!(["B5"]));
    assert_eq!(summary["removed_handles"], json!([]));
    let state = |summary: &Value| {
        ["dirty", "can_undo", "can_redo"].map(|key| summary[key].as_bool().unwrap())
    };
    assert_eq!(state(&summary), [true, true, false]);
    let bounds = json!({ "min_x": 0.0, "min_y": 0.0, "max_x": 100.0, "max_y": 50.0 });
    assert_eq!(summary["bbox"], bounds);
    // The tab shows the edit at once: the new layer is in its info, under the same id.
    let info = server.ok("/api/info?tab=t1");
    assert_eq!(server.layers("t1"), ["0", "NEW", "NOTES"]);
    assert_eq!(
        (&info["tab_id"], &info["file"]),
        (&json!("t1"), &json!("plan.dxf"))
    );
    let line = json!([[0.0, 50.0], [10.0, 50.0], [5.0, 50.0]]);
    assert_eq!(server.grip_points("t1", drawn), line);
    assert_eq!(server.grip_points("t1", "B5")[1], json!([100.0, 10.0]));

    // Undo and redo swap the whole batch.
    let undone = server.step("t1", "undo");
    assert_eq!(state(&undone), [false, false, true]);
    assert_eq!(server.layers("t1"), ["0", "NOTES"]);
    assert_eq!(server.grip_points("t1", "B5")[1], json!([100.0, 0.0]));
    let gone = server.get(&format!("/api/grips?tab=t1&handle={drawn}"));
    assert!(gone.refused(400).contains(drawn));
    let redone = server.step("t1", "redo");
    assert_eq!(state(&redone), [true, true, false]);
    assert_eq!(server.layers("t1"), ["0", "NEW", "NOTES"]);
    let nothing = server.post("/api/edit/redo?tab=t1", &json!({}));
    assert_eq!(nothing.refused(400), "nothing to redo");

    // A batch with an operation that fails changes nothing.
    let circles = || server.ok("/api/query?tab=t1&kind=circle")["total_matched"].clone();
    let failing = json!({ "ops": [
        { "op": "add_circle", "cx": 0, "cy": 0, "r": 1 },
        { "op": "erase", "handles": ["FFFF"] },
    ]});
    let failed = server.post("/api/edit?tab=t1", &failing);
    assert!(failed.refused(400).contains("FFFF"));
    assert_eq!(circles(), 1);
    assert_eq!(state(&server.step("t1", "undo")), [false, false, true]);
    server.step("t1", "redo");

    // The edited drawing is downloaded as a DXF file that reads back with the edit in it.
    let exported = server.post(export, &json!({}));
    assert_eq!(exported.status, 200);
    assert_eq!(exported.headers["content-type"], "application/dxf");
    let disposition = &exported.headers["content-disposition"];
    assert_eq!(disposition, "attachment; filename=\"cad-export.dxf\"");
    let doc = read_document_bytes("out.dxf", &exported.body).unwrap();
    assert_eq!(
        doc.notifications.error_count(),
        0,
        "{:?}",
        doc.notifications
    );
    let reread = load_drawing_bytes("out.dxf", &exported.body, None).unwrap();
    assert!(reread.layers.contains_key("NEW"));
    assert_eq!(reread.entities.len(), 7);
    let opened = server.open(&[("file", Some("edited.dxf"), &exported.body)]);
    let tab = opened["opened_tab"].as_str().unwrap();
    assert_eq!(server.layers(tab), ["0", "NEW", "NOTES"]);
    assert_eq!(server.grip_points(tab, "B5")[1], json!([100.0, 10.0]));
}

#[test]
fn snap_finds_each_of_its_eight_modes() {
    let server = plan_server("snap");
    let snap = |query: &str| server.ok(&format!("/api/snap?tab=t1&tol=1&{query}"));
    let hit = |x: f64, y: f64, kind: &str| json!({ "x": x, "y": y, "kind": kind });
    for (query, expected) in [
        ("x=99.6&y=0.3&modes=end", hit(100.0, 0.0, "end")),
        ("x=50.3&y=0.2&modes=mid", hit(50.0, 0.0, "mid")),
        ("x=200.3&y=0.2&modes=center", hit(200.0, 0.0, "center")),
        ("x=30.2&y=0.3&modes=int", hit(30.0, 0.0, "int")),
        (
            "x=80.3&y=0.2&modes=perp&last_x=80&last_y=50",
            hit(80.0, 0.0, "perp"),
        ),
        ("x=200.2&y=10.3&modes=quad", hit(200.0, 10.0, "quad")),
        ("x=0.3&y=100.2&modes=node", hit(0.0, 100.0, "node")),
        ("x=10.2&y=10.3&modes=node", hit(10.0, 10.0, "node")),
        ("x=70&y=0.4&modes=nearest", hit(70.0, 0.0, "nearest")),
        // Every mode when none is named: the nearest point yields to the end of the line.
        ("x=99.6&y=0.3", hit(100.0, 0.0, "end")),
        ("x=70&y=0.4", hit(70.0, 0.0, "nearest")),
        ("x=30.2&y=0.3&modes=end,int", hit(30.0, 0.0, "int")),
    ] {
        assert_eq!(snap(query), expected, "{query}");
    }
    // Nothing in reach, a mode that is off, and a layer that is not shown.
    assert_eq!(snap("x=70&y=40"), Value::Null);
    assert_eq!(snap("x=99.6&y=0.3&modes=center"), Value::Null);
    assert_eq!(snap("x=99.6&y=0.3&layers=NOTES"), Value::Null);
    assert_eq!(snap("x=0.3&y=100.2&layers=NOTES"), hit(0.0, 100.0, "node"));
    let unknown = server.get("/api/snap?tab=t1&tol=1&x=0&y=0&modes=tangent");
    assert_eq!(unknown.refused(400), "unknown snap mode: tangent");
}

#[test]
fn an_unedited_drawing_is_selected_gripped_picked_and_queried() {
    let server = plan_server("select");
    let select = |query: &str| server.ok(&format!("/api/select-box?tab=t1&{query}"));
    // A window takes what lies inside it, and a crossing box what it touches.
    let along = "min_x=-1&min_y=-1&max_x=101&max_y=1";
    let window = select(along);
    assert_eq!(window["handles"], json!(["B5"]));
    let line = json!([
        { "index": 0, "kind": "endpoint", "x": 0.0, "y": 0.0 },
        { "index": 1, "kind": "endpoint", "x": 100.0, "y": 0.0 },
        { "index": 2, "kind": "midpoint", "x": 50.0, "y": 0.0 },
    ]);
    assert_eq!(window["grips"], json!({ "B5": line }));
    let crossing = select(&format!("{along}&crossing=1"));
    assert_eq!(crossing["handles"], json!(["B5", "B6"]));
    assert_eq!(crossing["grips"]["B6"][0]["y"], -10.0);
    // A line inside a block selects the INSERT that places it, by either box.
    let placed = json!({ "B1": [{ "index": 0, "kind": "insert", "x": 10.0, "y": 10.0 }] });
    let block = select("min_x=9&min_y=9&max_x=15&max_y=11");
    let by_layer = json!({
        "layer": "0", "color": "by_layer", "lineweight": "by_layer", "linetype": "ByLayer",
    });
    let selected = json!({ "handles": ["B1"], "grips": placed, "props": { "B1": by_layer } });
    assert_eq!(block, selected);
    let touched = select("min_x=11&min_y=9.5&max_x=12&max_y=10.5&crossing=1");
    assert_eq!(touched["handles"], json!(["B1"]));
    // Only what is shown is selected.
    let everything = "min_x=-50&min_y=-50&max_x=400&max_y=150";
    assert_eq!(select(everything)["handles"].as_array().unwrap().len(), 6);
    let notes = select(&format!("{everything}&layers=NOTES"));
    assert_eq!(notes["handles"], json!(["D1"]));
    assert_eq!(
        select("min_x=500&min_y=500&max_x=600&max_y=600")["handles"],
        json!([])
    );

    // Grips of one entity, before any edit.
    let mut props = by_layer;
    props["geom"] = json!({ "kind": "line", "x1": 0.0, "y1": 0.0, "x2": 100.0, "y2": 0.0 });
    assert_eq!(
        server.ok("/api/grips?tab=t1&handle=B5"),
        json!({ "handle": "B5", "grips": line, "props": props })
    );
    let circle = json!([
        [200.0, 0.0],
        [210.0, 0.0],
        [200.0, 10.0],
        [190.0, 0.0],
        [200.0, -10.0]
    ]);
    assert_eq!(server.grip_points("t1", "C1"), circle);
    let shared = server.get("/api/grips?tab=t1&handle=A1");
    assert!(shared.refused(400).contains("not in Model Space"));
    assert!(
        server
            .get("/api/grips?tab=t1&handle=FFFF")
            .refused(400)
            .contains("FFFF")
    );

    // A pick names the entity itself, and the one an edit of it goes to.
    let pick =
        |x: f64, y: f64| server.ok(&format!("/api/pick?tab=t1&x={x}&y={y}&tol=1"))["hit"].clone();
    let in_block = pick(12.0, 10.2);
    assert_eq!(
        (&in_block["handle"], &in_block["edit_handle"]),
        (&json!("A1"), &json!("B1"))
    );
    let top_level = pick(70.0, 0.2);
    assert_eq!(
        (&top_level["handle"], &top_level["edit_handle"]),
        (&json!("B5"), &json!("B5"))
    );
    assert_eq!(pick(70.0, 40.0), Value::Null);

    // A query lists leaves with both handles, filtered and paged.
    let query = |filter: &str| server.ok(&format!("/api/query?tab=t1&{filter}"));
    let lines = query("kind=line");
    let row = json!({
        "handle": "A1", "edit_handle": "B1", "type": "LINE", "layer": "0",
        "bbox": [10.0, 10.0, 14.0, 10.0],
    });
    assert_eq!(lines["entities"][0], row);
    let counts = |page: &Value| {
        ["total_matched", "returned", "offset"].map(|key| page[key].as_u64().unwrap())
    };
    assert_eq!(
        (counts(&lines), &lines["has_more"]),
        ([3, 3, 0], &json!(false))
    );
    assert_eq!(lines["unit"], "mm");
    let paged = query("kind=LINE&limit=1&offset=1");
    assert_eq!(
        (counts(&paged), &paged["has_more"]),
        ([3, 1, 1], &json!(true))
    );
    assert_eq!(paged["entities"][0]["handle"], "B5");
    let text = query("layer=notes&text=note");
    assert_eq!(counts(&text), [1, 1, 0]);
    assert_eq!(text["entities"][0]["text"], "NOTE-1");
    let boxed = query("bbox=190,-10,210,10");
    assert_eq!(boxed["entities"][0]["type"], "CIRCLE");
    assert_eq!(counts(&boxed), [1, 1, 0]);
    assert_eq!(counts(&query("layer=&kind=&text=")), [6, 6, 0]);
    assert_eq!(server.get("/api/query?tab=t1&bbox=1,2,3").status, 400);
}

#[test]
fn an_edited_tab_keeps_its_xrefs_images_id_and_unit() {
    let outer = scratch("kept");
    let root = outer.join("root");
    fs::create_dir_all(root.join("refs")).unwrap();
    let (host, wall, (plan, png)) = (dxf(HOST), dxf(WALL), pictured());
    fs::write(root.join("host.dxf"), &host).unwrap();
    fs::write(root.join("refs").join("A.dxf"), &wall).unwrap();
    fs::write(outer.join("outside.dxf"), &wall).unwrap();
    // On disk the XREF is read from inside the root, and from a folder sent by the browser
    // among its files, where the image is too.
    let server = Server::start(Some(&root.join("host.dxf")), &root, false);
    server.open(&[
        ("mode", None, b"folder"),
        ("paths", None, b"site/host.dxf"),
        ("files", Some("host.dxf"), &host),
        ("paths", None, b"site/refs/A.dxf"),
        ("files", Some("A.dxf"), &wall),
        ("paths", None, b"site/plan.dxf"),
        ("files", Some("plan.dxf"), &plan),
        ("paths", None, b"site/photo.png"),
        ("files", Some("photo.png"), &png),
    ]);
    let open = |file: &str| {
        let body = json!({ "file": file });
        let opened = server.post("/api/folder/open", &body);
        assert_eq!(opened.status, 200, "{:?}", opened.json());
        opened.json()["tab_id"].as_str().unwrap().to_owned()
    };
    let (sent_host, sent_plan) = (open("site/host.dxf"), open("site/plan.dxf"));

    for tab in ["t1", &sent_host, &sent_plan] {
        let before = server.ok(&format!("/api/info?tab={tab}"));
        let layers = server.layers(tab);
        let mut with_new = layers.clone();
        with_new.push("NEW".to_owned());
        // What the drawing names outside itself, and what the tab is known by.
        let kept = |info: &Value| {
            [
                "tab_id",
                "file",
                "images",
                "unresolved_xrefs",
                "unresolved_images",
                "uploaded",
            ]
            .map(|key| info[key].clone())
        };
        let check = |step: &str, expected: &[String], unit: &str| {
            let info = server.ok(&format!("/api/info?tab={tab}"));
            assert_eq!(kept(&info), kept(&before), "{tab} after {step}");
            assert_eq!(server.layers(tab), expected, "{tab} after {step}");
            assert_eq!(info["unit"], unit, "{tab} after {step}");
        };
        let draw =
            json!([{ "op": "add_line", "layer": "NEW", "x1": 0, "y1": 0, "x2": 1, "y2": 1 }]);
        server.edit(tab, draw);
        check("edit", &with_new, "mm");
        server.step(tab, "undo");
        check("undo", &layers, "mm");
        server.step(tab, "redo");
        check("redo", &with_new, "mm");
        // Another unit reads the edited drawing again, not the file.
        let unit = server.post(&format!("/api/tabs/{tab}/unit"), &json!({ "unit": "m" }));
        assert_eq!(unit.status, 200, "{:?}", unit.json());
        assert_eq!(unit.json()["tab_id"], *tab);
        check("unit", &with_new, "m");
        server.step(tab, "undo");
        check("undo in meters", &layers, "m");
        let export = format!("/api/export?kind=modified_dxf&tab={tab}");
        assert_eq!(server.post(&export, &json!({})).status, 200);
    }
    assert_eq!(server.layers("t1"), ["0", "A|WALL"]);
    assert_eq!(server.layers(&sent_host), ["0", "A|WALL"]);
    let escaped = json!([{ "block": "OUT", "path": "..\\outside.dxf" }]);
    for tab in ["t1", &sent_host] {
        let info = server.ok(&format!("/api/info?tab={tab}"));
        assert_eq!(info["unresolved_xrefs"], escaped);
    }
    let info = server.ok(&format!("/api/info?tab={sent_plan}"));
    assert_eq!(info["images"].as_array().unwrap().len(), 1);
    let image = server.get(&format!("/api/image/{sent_plan}/0"));
    assert_eq!((image.status, image.body == png), (200, true));
}

#[test]
fn a_diff_tab_and_a_paper_space_layout_are_not_edited() {
    let server = plan_server("refused");
    let (old, new) = (dxf(PLAN), dxf(&PLAN.replace("11 100", "11 90")));
    let opened = server.open(&[
        ("old", Some("plan.dxf"), &old),
        ("new", Some("plan.dxf"), &new),
    ]);
    let diff = opened["opened_tab"].as_str().unwrap();
    let ops = json!({ "ops": [{ "op": "erase", "handles": ["B5"] }] });
    let area = "min_x=0&min_y=0&max_x=1&max_y=1";
    for target in [format!("tab={diff}"), "tab=t1&layout=Sheet".to_owned()] {
        let refusals = [
            server.post(&format!("/api/edit?{target}"), &ops),
            server.post(&format!("/api/edit/undo?{target}"), &json!({})),
            server.post(&format!("/api/edit/redo?{target}"), &json!({})),
            server.get(&format!("/api/select-box?{target}&{area}")),
            server.get(&format!("/api/grips?{target}&handle=B5")),
        ];
        for refusal in refusals {
            let message = refusal.refused(400);
            assert!(message.contains("edited"), "{target}: {message}");
        }
    }
    // Model Space by its name is the drawing itself.
    let erased = server.post("/api/edit?tab=t1&layout=Model", &ops);
    assert_eq!(erased.json()["removed_handles"], json!(["B5"]));
    assert_eq!(server.post("/api/edit?tab=t9", &ops).status, 404);
}

#[test]
fn cad_edit_is_offered_on_mcp_only_with_write_access() {
    let tools = |mcp_allow_write: bool| {
        let dir = scratch(&format!("mcp_{mcp_allow_write}"));
        fs::write(dir.join("plan.dxf"), dxf(PLAN)).unwrap();
        let server = Server::start(None, &dir, mcp_allow_write);
        let rpc = |method: &str, params: Value| {
            let request = json!({ "jsonrpc": "2.0", "id": 1, "method": method, "params": params });
            let reply = server.post("/mcp", &request);
            assert_eq!(reply.status, 200, "{method}");
            reply.json()["result"].take()
        };
        let listed = rpc("tools/list", json!({}));
        let names = listed["tools"].as_array().unwrap().iter();
        let names: Vec<String> = names
            .map(|tool| tool["name"].as_str().unwrap().to_owned())
            .collect();
        let draw = json!([{ "op": "add_circle", "cx": 0, "cy": 0, "r": 5 }]);
        let args = json!({ "file": "plan.dxf", "output": "edited.dxf", "operations": draw });
        let called = rpc(
            "tools/call",
            json!({ "name": "cad_edit", "arguments": args }),
        );
        (names, called, dir.join("edited.dxf").exists())
    };
    let (names, called, written) = tools(false);
    assert!(!names.iter().any(|name| name == "cad_edit"), "{names:?}");
    assert_eq!(
        (&called["isError"], written),
        (&json!(true), false),
        "{called}"
    );
    let (names, called, written) = tools(true);
    assert!(names.iter().any(|name| name == "cad_edit"), "{names:?}");
    assert_eq!(
        (&called["isError"], written),
        (&json!(false), true),
        "{called}"
    );
}

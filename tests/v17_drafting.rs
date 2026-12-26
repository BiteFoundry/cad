//! v0.17 regressions for drafting over the HTTP API of `cad serve`: the solvers, arrays, and
//! explode of `/api/edit` with the layers a quick trim reads, dimensions with their grips and
//! their `*D` blocks, properties and layers as `/api/grips`, `/api/select-box`, and `/api/info`
//! give them, the modified DWG export with its `X-Cad-Dwg-Diagnostics` header, and `cad_edit`
//! writing a DWG file. Every request goes over real loopback TCP.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::{Cursor, Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::{Path, PathBuf};

use acadrust::{CadDocument, DwgReader, EntityType};
use cad::edit::{EditSession, grips_for_entity};
use cad::load::read_document_bytes;
use cad::serve::{ServeArgs, start_test_server};
use serde_json::{Value, json};
use tokio::runtime::Runtime;

/// In millimeters. B1 is cut by B2 on WALL and by B3 on HIDE; B4 stops short of B5; C1 with C2
/// and C3 with C4 would meet at a corner; D1 is an open polyline; E1 and E2 share an end.
const PLAN: &str = "0 SECTION\n2 HEADER\n9 $ACADVER\n1 AC1015\n9 $INSUNITS\n70 4\n0 ENDSEC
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

/// A DXF file from `<code> <value>` lines.
fn dxf(body: &str) -> Vec<u8> {
    let lines = body.lines().map(str::trim).filter(|l| !l.is_empty());
    let pairs = lines.map(|l| l.split_once(' ').unwrap());
    let text: String = pairs
        .map(|(code, value)| format!("{code}\r\n{value}\r\n"))
        .collect();
    text.into_bytes()
}

/// An empty directory of this test below the target directory.
fn scratch(name: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("v17_{name}"));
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
        let body = String::from_utf8_lossy(&self.body);
        assert_eq!(self.status, status, "{body}");
        self.json()["error"]["message"].as_str().unwrap().to_owned()
    }
}

impl Server {
    /// Serve `PLAN` as the tab `t1` from a directory of its own, which is `--root`.
    fn start(test: &str, mcp_allow_write: bool) -> (Self, PathBuf) {
        let root = scratch(test);
        let file = root.join("plan.dxf");
        fs::write(&file, dxf(PLAN)).unwrap();
        let runtime = Runtime::new().unwrap();
        let args = ServeArgs {
            file: Some(file),
            diff_old: None,
            input_unit: None,
            port: 0,
            open: false,
            root: root.clone(),
            mcp_allow_write,
        };
        let (addr, token, _task) = runtime.block_on(start_test_server(args)).unwrap();
        let server = Self {
            addr,
            token,
            _runtime: runtime,
        };
        (server, root)
    }

    fn send(&self, method: &str, path: &str, body: &[u8]) -> Reply {
        let head = format!(
            "{method} {path} HTTP/1.1\r\nHost: {}\r\nAuthorization: Bearer {}\r\n\
             Content-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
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

    /// The JSON answer of a `GET` that succeeds.
    fn ok(&self, path: &str) -> Value {
        let reply = self.send("GET", path, b"");
        assert_eq!(reply.status, 200, "{path}: {:?}", reply.json());
        reply.json()
    }

    fn post(&self, path: &str, body: &Value) -> Reply {
        self.send("POST", path, body.to_string().as_bytes())
    }

    /// The summary of an edit of `ops` that succeeds.
    fn edit(&self, ops: Value) -> Value {
        let edited = self.post("/api/edit?tab=t1", &json!({ "ops": ops }));
        assert_eq!(edited.status, 200, "{:?}", edited.json());
        edited.json()
    }

    /// The message an edit of `ops` is refused with, which changes nothing.
    fn refused(&self, ops: Value) -> String {
        self.post("/api/edit?tab=t1", &json!({ "ops": ops }))
            .refused(400)
    }

    /// `[x, y]` of each grip of the entity `handle`, rounded to the micrometer.
    fn points(&self, handle: &str) -> Vec<[f64; 2]> {
        let grips = self.ok(&format!("/api/grips?tab=t1&handle={handle}"));
        let grips = grips["grips"].as_array().unwrap().iter();
        let round = |v: &Value| (v.as_f64().unwrap() * 1e6).round() / 1e6 + 0.0;
        grips.map(|g| [round(&g["x"]), round(&g["y"])]).collect()
    }

    fn export(&self, kind: &str) -> Reply {
        self.post(&format!("/api/export?kind={kind}&tab=t1"), &json!({}))
    }
}

/// The handles a summary lists under `key`.
fn handles(summary: &Value, key: &str) -> Vec<String> {
    let listed = summary[key].as_array().unwrap().iter();
    listed.map(|h| h.as_str().unwrap().to_owned()).collect()
}

/// The one handle a summary lists under `key`.
fn only(summary: &Value, key: &str) -> String {
    let all = handles(summary, key);
    assert_eq!(all.len(), 1, "{key}: {summary}");
    all[0].clone()
}

/// Every handle Model Space holds.
fn model_space(doc: &CadDocument) -> BTreeSet<u64> {
    let entities = doc.model_space_entities();
    entities.map(|e| e.common().handle.value()).collect()
}

#[test]
fn every_solver_explode_and_array_edits_over_http() {
    let (server, _root) = Server::start("solvers", false);

    // OFFSET copies a line to the side picked.
    let offset = server.edit(json!([
        { "op": "offset", "handle": "B1", "distance": 5, "side_point": [50, 10] },
    ]));
    let beside = only(&offset, "created_handles");
    assert_eq!(server.points(&beside)[..2], [[0.0, 5.0], [100.0, 5.0]]);

    // A quick TRIM cuts at the nearest edge on the layers the page shows: without HIDE and
    // WALL in `visible_layers` nothing cuts, with HIDE alone B3 does, and left out the file
    // decides, which shows both.
    let quick = |target: &str, shown: Option<Value>, y: f64| {
        let ops = json!([{ "op": "trim", "target": target, "pick_point": [10, y] }]);
        let mut body = json!({ "ops": ops });
        if let Some(shown) = shown {
            body["visible_layers"] = shown;
        }
        server.post("/api/edit?tab=t1", &body)
    };
    let alone = quick("B1", Some(json!(["0"])), 0.0).refused(400);
    assert!(alone.contains("B1"), "{alone}");
    let cut = quick("B1", Some(json!(["0", "HIDE"])), 0.0).json();
    assert_eq!(handles(&cut, "removed_handles"), ["B1"]);
    let rest = only(&cut, "created_handles");
    assert_eq!(server.points(&rest)[..2], [[60.0, 0.0], [100.0, 0.0]]);
    let cut = quick(&beside, None, 5.0).json();
    let rest = only(&cut, "created_handles");
    assert_eq!(server.points(&rest)[..2], [[30.0, 5.0], [100.0, 5.0]]);

    // EXTEND runs B4 on to the boundary it names.
    let extended = server.edit(json!([
        { "op": "extend", "target": "B4", "boundary_edges": ["B5"], "pick_point": [39, 20] },
    ]));
    assert_eq!(handles(&extended, "modified_handles"), ["B4"]);
    assert_eq!(server.points("B4")[..2], [[0.0, 20.0], [50.0, 20.0]]);

    // FILLET rounds the corner of C1 and C2, and CHAMFER cuts that of C3 and C4, which a
    // fillet of no radius then makes sharp.
    let fillet = server.edit(json!([
        { "op": "fillet", "first": "C1", "second": "C2", "radius": 5, "pick1": [10, 40], "pick2": [30, 60] },
    ]));
    let arc = only(&fillet, "created_handles");
    assert_eq!(server.points(&arc)[0], [25.0, 45.0]);
    assert_eq!(server.points("C1")[1], [25.0, 40.0]);
    assert_eq!(server.points("C2")[0], [30.0, 45.0]);
    let chamfer = server.edit(json!([
        { "op": "chamfer", "first": "C3", "second": "C4", "dist1": 4, "dist2": 6, "pick1": [10, 100], "pick2": [30, 120] },
    ]));
    let bevel = only(&chamfer, "created_handles");
    assert_eq!(server.points(&bevel)[..2], [[26.0, 100.0], [30.0, 106.0]]);
    let sharp = server.edit(json!([
        { "op": "fillet", "first": "C3", "second": "C4", "pick1": [10, 100], "pick2": [30, 120] },
    ]));
    assert!(handles(&sharp, "created_handles").is_empty(), "{sharp}");
    assert_eq!(server.points("C3")[1], [30.0, 100.0]);
    assert_eq!(server.points("C4")[0], [30.0, 100.0]);

    // STRETCH moves the vertices in the box, JOIN chains what shares an end, and BREAK opens
    // a circle counterclockwise from the first point to the second.
    server.edit(json!([
        { "op": "stretch", "handles": ["D1"], "crossing_box": [205, -5, 215, 15], "dx": 5, "dy": 0 },
    ]));
    let stretched = [[200.0, 0.0], [215.0, 0.0], [215.0, 10.0]];
    assert_eq!(server.points("D1"), stretched);
    let joined = server.edit(json!([{ "op": "join", "handles": ["E1", "E2"] }]));
    let chain = only(&joined, "created_handles");
    let chained = [[300.0, 0.0], [310.0, 0.0], [310.0, 10.0]];
    assert_eq!(server.points(&chain), chained);
    let broken = server.edit(json!([
        { "op": "break", "handle": "F1", "p1": [410, 0], "p2": [400, 10] },
    ]));
    assert_eq!(handles(&broken, "removed_handles"), ["F1"]);
    let open = only(&broken, "created_handles");
    let arc = [[400.0, 0.0], [400.0, 10.0], [410.0, 0.0]];
    assert_eq!(server.points(&open), arc);

    // EXPLODE leaves the lines of a polyline, and a line as it is.
    let exploded = server.edit(json!([{ "op": "explode", "handles": ["D1"] }]));
    assert_eq!(handles(&exploded, "removed_handles"), ["D1"]);
    let parts = handles(&exploded, "created_handles");
    assert_eq!(parts.len(), 2, "{exploded}");
    assert_eq!(server.points(&parts[1])[..2], [[215.0, 0.0], [215.0, 10.0]]);
    let single = server.refused(json!([{ "op": "explode", "handles": ["A7"] }]));
    assert!(single.contains("cannot be exploded"), "{single}");
    assert_eq!(server.points("A7")[..2], [[500.0, 0.0], [510.0, 0.0]]);

    // ARRAY fills a grid and an orbit, the original being the first of each.
    let grid = server.edit(json!([
        { "op": "array_rect", "handles": ["A7"], "cols": 3, "rows": 2, "col_spacing": 20, "row_spacing": 10 },
    ]));
    let cells = handles(&grid, "created_handles");
    assert_eq!(cells.len(), 5, "{grid}");
    assert_eq!(
        server.points(&cells[4])[..2],
        [[540.0, 10.0], [550.0, 10.0]]
    );
    let orbit = server.edit(json!([
        { "op": "array_polar", "handles": ["A7"], "cx": 500, "cy": -50, "count": 4, "total_angle_deg": 360 },
    ]));
    let items = handles(&orbit, "created_handles");
    assert_eq!(items.len(), 3, "{orbit}");
    assert_eq!(
        server.points(&items[1])[..2],
        [[500.0, -100.0], [490.0, -100.0]]
    );
    let still = server.edit(json!([
        { "op": "array_polar", "handles": ["A7"], "cx": 500, "cy": -50, "count": 2, "total_angle_deg": 180, "rotate_items": false },
    ]));
    let item = only(&still, "created_handles");
    assert_eq!(
        server.points(&item)[..2],
        [[500.0, -100.0], [510.0, -100.0]]
    );
    let none = server.refused(json!([
        { "op": "array_rect", "handles": ["A7"], "cols": 0, "rows": 1, "col_spacing": 1, "row_spacing": 1 },
    ]));
    assert!(none.contains("at least 1 column"), "{none}");

    // Every edit is one undo step, and the drawing reads back as a DXF file without an error.
    let exported = server.export("modified_dxf");
    assert_eq!(exported.status, 200);
    let doc = read_document_bytes("out.dxf", &exported.body).unwrap();
    let errors = doc.notifications.error_count();
    assert_eq!(errors, 0, "{:?}", doc.notifications);
}

#[test]
fn dimensions_are_drawn_moved_and_dragged_with_grips_and_props() {
    let (server, _root) = Server::start("dimensions", false);
    let drawn = server.edit(json!([
        { "op": "add_dim_linear", "layer": "DIM", "p1": [0, 0], "p2": [100, 0], "line_pos": [50, -20] },
        { "op": "add_dim_aligned", "layer": "DIM", "p1": [0, 20], "p2": [30, 60], "line_pos": [0, 60], "text_override": "W <>" },
        { "op": "add_dim_radius", "layer": "DIM", "center": [400, 0], "chord_point": [410, 0], "text_height": 5 },
        { "op": "add_dim_diameter", "layer": "DIM", "p1": [390, 0], "p2": [410, 0] },
    ]));
    let dims = handles(&drawn, "created_handles");
    let [linear, aligned, radius, diameter] = &dims[..] else {
        panic!("four dimensions, not {drawn}");
    };

    // Each has the grips its kind is dragged by, and the properties it was drawn with.
    let kinds = |handle: &str| -> Vec<String> {
        let grips = server.ok(&format!("/api/grips?tab=t1&handle={handle}"));
        let grips = grips["grips"].as_array().unwrap().iter();
        let kind = |g: &Value| format!("{}:{}", g["index"], g["kind"].as_str().unwrap());
        grips.map(kind).collect()
    };
    let measured = ["0:endpoint", "1:endpoint", "2:dimline", "3:text"];
    assert_eq!(kinds(linear), measured);
    assert_eq!(kinds(aligned), measured);
    assert_eq!(kinds(radius), ["0:center", "1:endpoint"]);
    assert_eq!(kinds(diameter), ["0:endpoint", "1:endpoint"]);
    assert_eq!(server.points(linear)[..2], [[0.0, 0.0], [100.0, 0.0]]);
    assert_eq!(server.points(radius), [[400.0, 0.0], [410.0, 0.0]]);
    assert_eq!(server.points(diameter), [[390.0, 0.0], [410.0, 0.0]]);
    let props = json!({
        "layer": "DIM", "color": "by_layer", "lineweight": "by_layer", "linetype": "ByLayer",
    });
    let one = server.ok(&format!("/api/grips?tab=t1&handle={linear}"));
    assert_eq!((&one["handle"], &one["props"]), (&json!(linear), &props));
    let boxed =
        server.ok("/api/select-box?tab=t1&min_x=380&min_y=-30&max_x=420&max_y=30&crossing=1");
    let taken: BTreeSet<String> = handles(&boxed, "handles").into_iter().collect();
    for dim in [radius, diameter] {
        assert!(taken.contains(dim), "{dim}: {boxed}");
        assert_eq!(boxed["props"][dim], props, "{dim}");
        assert_eq!(boxed["grips"][dim].as_array().unwrap().len(), 2, "{dim}");
    }
    // The circle they measure is selected with them, and shows the geometry a panel edits.
    let circle = json!({ "kind": "circle", "cx": 400.0, "cy": 0.0, "r": 10.0 });
    assert_eq!(boxed["props"]["F1"]["geom"], circle);

    // The six edits that move a dimension, each one undo step.
    let moved = server.edit(json!([
        { "op": "move_grip", "handle": linear, "grip_index": 1, "x": 80, "y": 0 },
        { "op": "move", "handles": [linear], "dx": 0, "dy": 10 },
        { "op": "rotate", "handles": [radius], "cx": 400, "cy": 0, "angle_deg": 90 },
        { "op": "scale", "handles": [diameter], "cx": 400, "cy": 0, "factor": 2 },
        { "op": "mirror", "handles": [aligned], "x1": 0, "y1": 0, "x2": 0, "y2": 1 },
    ]));
    let in_place = [linear, radius, diameter, aligned].map(String::as_str);
    assert_eq!(handles(&moved, "modified_handles"), in_place);
    assert!(handles(&moved, "created_handles").is_empty());
    assert_eq!(server.points(linear)[..2], [[0.0, 10.0], [80.0, 10.0]]);
    assert_eq!(server.points(radius), [[400.0, 0.0], [400.0, 10.0]]);
    assert_eq!(server.points(diameter), [[380.0, 0.0], [420.0, 0.0]]);
    assert_eq!(server.points(aligned)[..2], [[0.0, 20.0], [-30.0, 60.0]]);
    let copied = server.edit(json!([
        { "op": "copy", "handles": [linear], "dx": 0, "dy": 30 },
        { "op": "mirror", "handles": [linear], "x1": 0, "y1": 0, "x2": 1, "y2": 0, "keep_source": true },
        { "op": "array_rect", "handles": [radius], "cols": 2, "rows": 1, "col_spacing": 50, "row_spacing": 0 },
    ]));
    let copies = handles(&copied, "created_handles");
    assert_eq!(copies.len(), 3, "{copied}");
    assert_eq!(server.points(&copies[0])[..2], [[0.0, 40.0], [80.0, 40.0]]);
    assert_eq!(
        server.points(&copies[1])[..2],
        [[0.0, -10.0], [80.0, -10.0]]
    );
    // A dragged text stays where it was put.
    server.edit(json!([
        { "op": "move_grip", "handle": linear, "grip_index": 3, "x": 40, "y": -30 },
        { "op": "move_grip", "handle": linear, "grip_index": 0, "x": 20, "y": 10 },
    ]));
    assert_eq!(server.points(linear)[3], [40.0, -30.0]);
    let missing = server.refused(json!([
        { "op": "move_grip", "handle": radius, "grip_index": 2, "x": 0, "y": 0 },
    ]));
    assert_eq!(missing, format!("entity {radius} has no grip 2"));

    // The file holds each dimension measured as it now is, drawn in a `*D` block of its own.
    let exported = server.export("modified_dxf");
    assert_eq!(exported.status, 200);
    let doc = read_document_bytes("out.dxf", &exported.body).unwrap();
    assert_eq!(
        doc.notifications.error_count(),
        0,
        "{:?}",
        doc.notifications
    );
    let mut blocks = BTreeSet::new();
    let mut measures = BTreeMap::new();
    for entity in doc.model_space_entities() {
        let EntityType::Dimension(dimension) = entity else {
            continue;
        };
        let base = dimension.base();
        let record = doc.block_records.get(&base.block_name);
        let drawn = record.map_or(0, |record| record.entity_handles.len());
        assert!(base.block_name.starts_with("*D") && drawn > 0, "{base:?}");
        blocks.insert(base.block_name.clone());
        let hex = format!("{:X}", base.common.handle);
        measures.insert(hex, (base.actual_measurement * 1e6).round() / 1e6);
    }
    assert_eq!((blocks.len(), measures.len()), (7, 7), "{measures:?}");
    let expected = [
        (linear, 60.0),
        (aligned, 50.0),
        (radius, 10.0),
        (diameter, 40.0),
        (&copies[0], 80.0),
        (&copies[1], 80.0),
        (&copies[2], 10.0),
    ];
    for (dim, measure) in expected {
        assert_eq!(measures[dim], measure, "{dim}");
    }

    // An erased dimension takes its block with it.
    server.edit(json!([{ "op": "erase", "handles": [linear, aligned] }]));
    let exported = server.export("modified_dxf");
    let doc = read_document_bytes("out.dxf", &exported.body).unwrap();
    let left = doc.block_records.iter();
    let left = left.filter(|record| record.name.starts_with("*D")).count();
    assert_eq!(left, 5);
}

#[test]
fn properties_layers_and_hatches_show_in_grips_and_info() {
    let (server, _root) = Server::start("layers", false);
    let layer = |name: &str| {
        let info = server.ok("/api/info?tab=t1");
        let mut layers = info["layers"].as_array().unwrap().iter();
        layers.find(|layer| layer["name"] == name).cloned()
    };
    let presets = json!(["CONTINUOUS", "DASHED", "CENTER", "HIDDEN", "DOT"]);
    // Before an edit a layer has what the file sets on it, as the drawing shows it.
    let wall = json!({
        "name": "WALL", "color": "#ff0000", "visible": true, "doc_on": true, "frozen": false,
        "lineweight": "0.25", "linetype": "CONTINUOUS",
    });
    assert_eq!(layer("WALL"), Some(wall));
    assert_eq!(server.ok("/api/info?tab=t1")["linetypes"], presets);

    // SETPROPERTIES sets what is given and registers the linetype it names.
    let set = server.edit(json!([
        { "op": "set_properties", "handles": ["B1", "B2"], "layer": "PROP", "color": "aci:1", "lineweight": "0.50", "linetype": "dashed" },
        { "op": "set_properties", "handles": ["B2"], "color": "#102030" },
    ]));
    assert_eq!(handles(&set, "modified_handles"), ["B1", "B2"]);
    let line = json!({
        "layer": "PROP", "color": "aci:1", "lineweight": "0.50", "linetype": "DASHED",
        "geom": { "kind": "line", "x1": 0.0, "y1": 0.0, "x2": 100.0, "y2": 0.0 },
    });
    assert_eq!(server.ok("/api/grips?tab=t1&handle=B1")["props"], line);
    let boxed = server.ok("/api/select-box?tab=t1&min_x=-1&min_y=-11&max_x=101&max_y=11");
    assert_eq!(handles(&boxed, "handles"), ["B1", "B2", "B3"]);
    assert_eq!(boxed["props"]["B1"], line);
    assert_eq!(boxed["props"]["B2"]["color"], "#102030");
    assert_eq!(boxed["props"]["B3"]["layer"], "HIDE");
    let bad = server.refused(json!([
        { "op": "set_properties", "handles": ["B1"], "lineweight": "0.33" },
    ]));
    assert!(bad.contains("invalid lineweight"), "{bad}");

    // UPSERTLAYER makes a layer or changes one, and the info of the tab says what the file
    // now sets: off and frozen there, whatever the page shows for a while.
    server.edit(json!([
        { "op": "upsert_layer", "name": "NEW", "color": "#112233", "lineweight": "0.30", "linetype": "CENTER", "on": false, "frozen": true },
        { "op": "upsert_layer", "name": "wall", "lineweight": "default", "on": false },
    ]));
    let new = json!({
        "name": "NEW", "color": "#112233", "visible": false, "doc_on": false, "frozen": true,
        "lineweight": "0.30", "linetype": "CENTER",
    });
    assert_eq!(layer("NEW"), Some(new));
    let wall = layer("WALL").unwrap();
    let state = (&wall["visible"], &wall["doc_on"], &wall["frozen"]);
    assert_eq!(state, (&json!(false), &json!(false), &json!(false)));
    assert_eq!(
        (&wall["lineweight"], &wall["color"]),
        (&json!("default"), &json!("#ff0000"))
    );
    let info = server.ok("/api/info?tab=t1");
    let linetypes: Vec<&str> = info["linetypes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|name| name.as_str().unwrap())
        .collect();
    for preset in presets.as_array().unwrap() {
        let preset = preset.as_str().unwrap();
        let named = linetypes
            .iter()
            .filter(|name| name.eq_ignore_ascii_case(preset));
        assert_eq!(named.count(), 1, "{preset}: {linetypes:?}");
    }
    assert!(
        linetypes.contains(&"DASHED") && linetypes.contains(&"CENTER"),
        "{linetypes:?}"
    );
    server.edit(json!([{ "op": "upsert_layer", "name": "WALL", "on": true }]));
    assert_eq!(layer("WALL").unwrap()["doc_on"], true);

    // DELETELAYER takes a layer nothing is on, and keeps layer 0 and one that holds entities.
    server.edit(json!([{ "op": "delete_layer", "name": "new" }]));
    assert_eq!(layer("NEW"), None);
    let zero = server.refused(json!([{ "op": "delete_layer", "name": "0" }]));
    assert_eq!(zero, "layer 0 cannot be deleted");
    let held = server.refused(json!([{ "op": "delete_layer", "name": "HIDE" }]));
    assert!(held.contains("still holds 1 entities"), "{held}");
    assert!(layer("HIDE").is_some());

    // A hatch is solid or one of the built-in patterns, and is brought into view by its boundary.
    let hatched = server.edit(json!([
        { "op": "add_hatch", "layer": "FILL", "boundary": [[600, 0], [640, 0], [640, 30]], "color": "aci:2" },
    ]));
    let bounds = json!({ "min_x": 600.0, "min_y": 0.0, "max_x": 640.0, "max_y": 30.0 });
    assert_eq!(hatched["bbox"], bounds);
    let solid = only(&hatched, "created_handles");
    let props = server.ok(&format!("/api/grips?tab=t1&handle={solid}"));
    assert_eq!(
        (&props["props"]["layer"], &props["props"]["color"]),
        (&json!("FILL"), &json!("aci:2"))
    );
    server.edit(json!([
        { "op": "add_hatch", "boundary": [[700, 0], [740, 0], [740, 30], [700, 30]], "solid": false, "pattern": "ansi31", "scale": 2, "angle_deg": 15 },
    ]));
    let unknown = server.refused(json!([
        { "op": "add_hatch", "boundary": [[0, 0], [1, 0], [1, 1]], "solid": false, "pattern": "BRICKS" },
    ]));
    assert!(unknown.contains("unknown hatch pattern"), "{unknown}");
    let hatches = server.ok("/api/query?tab=t1&kind=hatch");
    assert_eq!(hatches["total_matched"], 2);
}

#[test]
fn an_edited_drawing_is_exported_as_a_dwg_file_that_reads_back_whole() {
    let (server, _root) = Server::start("dwg", false);
    // Before the first edit there is nothing to export.
    let no_edits = server.export("modified_dwg").refused(400);
    assert_eq!(no_edits, "this drawing has no edits to export");

    server.edit(json!([
        { "op": "offset", "handle": "B1", "distance": 5, "side_point": [50, 10] },
        { "op": "fillet", "first": "C1", "second": "C2", "radius": 5, "pick1": [10, 40], "pick2": [30, 60] },
        { "op": "add_dim_linear", "layer": "DIM", "p1": [0, 0], "p2": [100, 0], "line_pos": [50, -20] },
        { "op": "add_dim_radius", "layer": "DIM", "center": [400, 0], "chord_point": [410, 0] },
        { "op": "add_hatch", "layer": "FILL", "boundary": [[600, 0], [640, 0], [640, 30]] },
        { "op": "add_hatch", "layer": "FILL", "boundary": [[700, 0], [740, 0], [740, 30]], "solid": false, "pattern": "NET" },
        { "op": "set_properties", "handles": ["B4"], "color": "#102030", "lineweight": "0.35", "linetype": "HIDDEN" },
        { "op": "upsert_layer", "name": "WALL", "color": "aci:5", "lineweight": "0.50", "linetype": "CENTER", "frozen": true },
    ]));
    let held = server.refused(json!([{ "op": "delete_layer", "name": "HIDE" }]));
    assert!(held.contains("still holds 1 entities"), "{held}");
    server.edit(json!([
        { "op": "erase", "handles": ["B3"] },
        { "op": "delete_layer", "name": "HIDE" },
    ]));

    let exported = server.export("modified_dwg");
    assert_eq!(
        exported.status,
        200,
        "{}",
        String::from_utf8_lossy(&exported.body)
    );
    assert_eq!(exported.headers["content-type"], "application/acad");
    let disposition = &exported.headers["content-disposition"];
    assert_eq!(disposition, "attachment; filename=\"cad-export.dwg\"");
    // No table record of this drawing is one the writer warns of.
    assert_eq!(exported.headers["x-cad-dwg-diagnostics"], "0");
    let dxf = server.export("modified_dxf");
    assert!(!dxf.headers.contains_key("x-cad-dwg-diagnostics"));

    // The file reads back without a record recovered or skipped, and holds what the DXF does.
    let outcome = DwgReader::from_stream(Cursor::new(exported.body.clone()))
        .read_with_stats()
        .unwrap();
    let stats = &outcome.stats;
    let clean = (stats.recovered_errors, stats.skipped_source_records);
    assert_eq!(clean, (0, 0), "{stats:?}");
    let (dwg, dxf) = (
        outcome.document,
        read_document_bytes("out.dxf", &dxf.body).unwrap(),
    );
    assert_eq!(model_space(&dwg), model_space(&dxf));
    assert_eq!(model_space(&dwg).len(), 19);
    let kinds = |doc: &CadDocument| {
        let mut counts = BTreeMap::new();
        for entity in doc.model_space_entities() {
            *counts
                .entry(entity.as_entity().entity_type().to_owned())
                .or_insert(0) += 1;
        }
        counts
    };
    assert_eq!(kinds(&dwg), kinds(&dxf));
    let count = |is: fn(&EntityType) -> bool| dwg.model_space_entities().filter(|e| is(e)).count();
    assert_eq!(count(|e| matches!(e, EntityType::Dimension(_))), 2);
    assert_eq!(count(|e| matches!(e, EntityType::Hatch(_))), 2);
    // Geometry and grips are those of the tab, entity by entity.
    for handle in model_space(&dwg) {
        let hex = format!("{handle:X}");
        let grips = grips_for_entity(&dwg, &hex).unwrap();
        let grips: Vec<[f64; 2]> = grips.iter().map(|g| [g.x, g.y]).collect();
        let shown = server.points(&hex);
        assert_eq!(grips.len(), shown.len(), "{hex}");
        for (read, shown) in grips.iter().zip(&shown) {
            let off = (read[0] - shown[0]).abs().max((read[1] - shown[1]).abs());
            assert!(off < 1e-6, "{hex}: {read:?} != {shown:?}");
        }
    }
    let wall = dwg.layers.get("WALL").unwrap();
    assert!(
        wall.flags.frozen && wall.line_type.eq_ignore_ascii_case("CENTER"),
        "{wall:?}"
    );
    assert!(dwg.layers.get("HIDE").is_none());
    for dimension in dwg.model_space_entities() {
        let EntityType::Dimension(dimension) = dimension else {
            continue;
        };
        let block = dwg.block_records.get(&dimension.base().block_name);
        assert!(block.is_some_and(|block| !block.entity_handles.is_empty()));
    }
    // It opens as a drawing to edit again.
    let again = EditSession::from_bytes("out.dwg", &exported.body).unwrap();
    assert_eq!(model_space(again.doc()), model_space(&dwg));
}

#[test]
fn cad_edit_writes_a_new_dwg_file_and_replaces_none() {
    let (server, root) = Server::start("mcp", true);
    let rpc = |method: &str, params: Value| {
        let request = json!({ "jsonrpc": "2.0", "id": 1, "method": method, "params": params });
        let reply = server.post("/mcp", &request);
        assert_eq!(reply.status, 200, "{method}");
        reply.json()["result"].take()
    };
    // The one tool lists every operation, the 19 of v0.17 among them.
    let listed = rpc("tools/list", json!({}));
    let tools = listed["tools"].as_array().unwrap();
    let tool = tools
        .iter()
        .find(|tool| tool["name"] == "cad_edit")
        .unwrap();
    let ops = &tool["inputSchema"]["properties"]["operations"];
    let named = ops["items"]["properties"]["op"]["enum"].as_array().unwrap();
    assert_eq!(named.len(), 49, "{named:?}");
    let described = ops["description"].as_str().unwrap();
    for op in [
        "offset",
        "trim",
        "extend",
        "fillet",
        "chamfer",
        "stretch",
        "join",
        "break",
        "explode",
        "array_rect",
        "array_polar",
        "add_dim_linear",
        "add_dim_aligned",
        "add_dim_radius",
        "add_dim_diameter",
        "add_hatch",
        "set_properties",
        "upsert_layer",
        "delete_layer",
        "create_block",
        "insert_block",
        "edit_attributes",
        "add_dim_angular",
        "align",
        "purge",
        "audit",
        "add_layout",
        "copy_layout",
        "rename_layout",
        "delete_layout",
        "add_viewport",
        "edit_viewport",
        "set_viewport_layers",
    ] {
        assert!(named.contains(&json!(op)), "{op}");
        assert!(described.contains(&format!("{op}{{")), "{op}");
    }

    let draw = json!([
        { "op": "offset", "handle": "B1", "distance": 5, "side_point": [50, 10] },
        { "op": "add_dim_aligned", "p1": [0, 0], "p2": [100, 0], "line_pos": [50, -20] },
        { "op": "add_hatch", "boundary": [[600, 0], [640, 0], [640, 30]] },
        { "op": "extend", "target": "B4", "boundary_edges": ["B5"], "pick_point": [39, 20] },
        // Without edges, a trim cuts at what the file shows: B2 at 30 is the nearest.
        { "op": "trim", "target": "B1", "pick_point": [10, 0] },
    ]);
    let edit = |output: &str| {
        let args = json!({ "file": "plan.dxf", "output": output, "operations": draw });
        rpc(
            "tools/call",
            json!({ "name": "cad_edit", "arguments": args }),
        )
    };
    let original = fs::read(root.join("plan.dxf")).unwrap();
    let written = edit("Edited.DWG");
    assert_eq!(written["isError"], false, "{written}");
    let output = &written["structuredContent"];
    assert_eq!(output["dwg_diagnostics"], 0, "{output}");
    assert_eq!(
        output["created_handles"].as_array().unwrap().len(),
        4,
        "{output}"
    );
    assert_eq!(output["removed_handles"], json!(["B1"]));
    let bytes = fs::read(root.join("Edited.DWG")).unwrap();
    let outcome = DwgReader::from_stream(Cursor::new(bytes.clone()))
        .read_with_stats()
        .unwrap();
    let stats = &outcome.stats;
    let clean = (stats.recovered_errors, stats.skipped_source_records);
    assert_eq!(clean, (0, 0), "{stats:?}");
    assert_eq!(model_space(&outcome.document).len(), 17);
    let cut = output["created_handles"][3].as_str().unwrap();
    let cut = grips_for_entity(&outcome.document, cut).unwrap();
    assert_eq!((cut[0].x.round(), cut[1].x.round()), (30.0, 100.0));

    // Neither the copy just made nor the drawing is written over, in either format, and a
    // DXF file says nothing of a DWG writer.
    for output in ["Edited.DWG", "plan.dxf", "notes.txt"] {
        let refused = edit(output);
        assert_eq!(refused["isError"], true, "{output}: {refused}");
        let message = refused["content"][0]["text"].as_str().unwrap();
        assert!(
            message.contains("must be a new .dxf file or a new .dwg file"),
            "{message}"
        );
    }
    assert_eq!(fs::read(root.join("Edited.DWG")).unwrap(), bytes);
    assert_eq!(fs::read(root.join("plan.dxf")).unwrap(), original);
    let as_dxf = edit("edited.dxf");
    assert_eq!(as_dxf["isError"], false, "{as_dxf}");
    assert!(as_dxf["structuredContent"].get("dwg_diagnostics").is_none());
    assert_eq!(fs::read_dir(&root).unwrap().count(), 3);
}

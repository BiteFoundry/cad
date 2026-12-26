//! v0.19 regressions for the MCP tools that make files: `cad_create_2d` (a DXF or a DWG composed
//! on the edit session, appended to within its session alone) and `cad_create_3d` (the eight
//! shapes of the page as a VisCAM colored binary STL, measured as the page measures a model),
//! and what `cad serve` tells its viewer of them: the reload of `/api/agent-open` and the model
//! of `/api/agent-model`. The serve requests go over real loopback TCP.

use std::f64::consts::PI;
use std::fs;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::{Path, PathBuf};

use acadrust::EntityType;
use acadrust::entities::Dimension;
use acadrust::types::{Color, DxfVersion};
use bitefoundry_mcp::{SUPPORTED_PROTOCOL_VERSIONS, dispatch_request};
use cad::load::read_document_bytes;
use cad::mcp::CadMcpHandler;
use cad::serve::{ServeArgs, start_test_server};
use serde_json::{Value, json};
use tokio::runtime::Runtime;

const PIER: &str = "fixtures/local/sample-bridge-pier.dxf";

/// An empty root directory of this test below the target directory.
fn root_of(test: &str) -> PathBuf {
    let parent = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("v19_{test}"));
    let _ = fs::remove_dir_all(&parent);
    let root = parent.join("root");
    fs::create_dir_all(&root).unwrap();
    root
}

/// The names of what is in `dir`, sorted.
fn names_in(dir: &Path) -> Vec<String> {
    let entries = fs::read_dir(dir).unwrap();
    let mut names: Vec<String> = entries
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort_unstable();
    names
}

fn assert_near(value: &Value, expected: f64) {
    let actual = value
        .as_f64()
        .unwrap_or_else(|| panic!("{value} is no number"));
    let tol = 1e-5 * expected.abs().max(1.0);
    assert!((actual - expected).abs() <= tol, "{actual} != {expected}");
}

fn floats(value: &Value) -> Vec<f64> {
    serde_json::from_value(value.clone()).unwrap_or_else(|e| panic!("{value}: {e}"))
}

/// The area of the regular polygon that a circle of `radius` is drawn as.
fn polygon_area(radius: f64, segments: f64) -> f64 {
    0.5 * segments * radius * radius * (2.0 * PI / segments).sin()
}

/// The triangles of a binary STL, which its length must agree with.
fn stl_count(stl: &[u8]) -> usize {
    let count = u32::from_le_bytes(stl[80..84].try_into().unwrap()) as usize;
    assert_eq!(84 + count * 50, stl.len());
    count
}

fn stl_attr(stl: &[u8], triangle: usize) -> u16 {
    let at = 84 + triangle * 50 + 48;
    u16::from_le_bytes([stl[at], stl[at + 1]])
}

/// A binary STL of one triangle under `header`, with `attr` as another program writes it.
fn foreign_stl(header: &str, attr: u16) -> Vec<u8> {
    let mut stl = header.as_bytes().to_vec();
    stl.resize(80, b' ');
    stl.extend(1u32.to_le_bytes());
    for v in [
        0.0f32, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0,
    ] {
        stl.extend(v.to_le_bytes());
    }
    stl.extend(attr.to_le_bytes());
    stl
}

/// The vertices and the faces of a `mesh` cube from `lo` to `hi` on every axis, numbered from
/// `first` and wound to face outwards.
fn cube(lo: f64, hi: f64, first: usize) -> (Vec<Value>, Vec<Value>) {
    let corner = |i: usize| json!([0, 1, 2].map(|k| if (i >> k) & 1 == 1 { hi } else { lo }));
    let quads = [
        [0, 4, 6, 2],
        [1, 3, 7, 5],
        [0, 1, 5, 4],
        [2, 6, 7, 3],
        [0, 2, 3, 1],
        [4, 5, 7, 6],
    ];
    let faces = quads
        .iter()
        .flat_map(|&[a, b, c, d]| [[a, b, c], [a, c, d]]);
    let faces = faces.map(|face| json!(face.map(|corner| corner + first)));
    ((0..8).map(corner).collect(), faces.collect())
}

fn with(mut args: Value, key: &str, value: Value) -> Value {
    args[key] = value;
    args
}

/// The MCP server of `cad mcp` over `root`.
struct Mcp {
    handler: CadMcpHandler,
    read_only: bool,
}

impl Mcp {
    fn new(root: &Path, read_only: bool) -> Self {
        let handler = CadMcpHandler::new(root.to_path_buf()).unwrap();
        Self { handler, read_only }
    }

    async fn request(&self, method: &str, params: Value) -> Value {
        let config = CadMcpHandler::server_config(self.read_only);
        let versions = SUPPORTED_PROTOCOL_VERSIONS;
        let response =
            dispatch_request(json!(1), method, params, &config, &self.handler, versions).await;
        serde_json::from_str(&response.to_json_string()).unwrap()
    }

    async fn call(&self, name: &str, args: Value) -> Value {
        let params = json!({ "name": name, "arguments": args });
        self.request("tools/call", params).await["result"].take()
    }

    async fn ok(&self, name: &str, args: Value) -> Value {
        let result = self.call(name, args).await;
        assert_eq!(result["isError"], false, "{name}: {result}");
        result["structuredContent"].clone()
    }

    async fn err(&self, name: &str, args: Value) -> String {
        let result = self.call(name, args).await;
        assert_eq!(result["isError"], true, "{name}: {result}");
        result["content"][0]["text"].as_str().unwrap().to_owned()
    }
}

/// A small floor plan in `unit` with every entity type, which `cad_lint` finds nothing in.
fn blueprint(file: &str, unit: &str) -> Value {
    json!({
        "file": file, "unit": unit,
        "layers": [
            { "name": "A-WALL", "color": 1 }, { "name": "A-DIM", "color": 3 },
            { "name": "A-TEXT" },
        ],
        "entities": [
            { "type": "rect", "layer": "A-WALL", "x": 0, "y": 0, "w": 6000, "h": 4000 },
            { "type": "line", "layer": "A-WALL", "x1": 3000, "y1": 0, "x2": 3000, "y2": 4000 },
            // The same wall drawn the other way is not drawn twice.
            { "type": "line", "layer": "A-WALL", "x1": 3000, "y1": 4000, "x2": 3000, "y2": 0 },
            { "type": "polyline", "points": [[500, 500], [1500, 500], [1500, 1500]] },
            // A loop back to its first point is closed, not one vertex longer.
            { "type": "polyline", "layer": "A-WALL",
              "points": [[4000, 1000], [5000, 1000], [5000, 2000], [4000, 1000]] },
            { "type": "circle", "cx": 1500, "cy": 3000, "r": 400 },
            { "type": "arc", "cx": 9000, "cy": 6000, "r": 1000, "start_deg": 30, "end_deg": 200 },
            { "type": "text", "layer": "A-TEXT", "x": 200, "y": 4200, "text": " ROOM\r\n101 ",
              "rotation": 90 },
            { "type": "dim", "layer": "A-DIM", "x1": 0, "y1": 0, "x2": 6000, "y2": 0,
              "offset": -600 },
        ],
    })
}

// ── cad_create_2d ───────────────────────────────────────────────────────────

#[tokio::test]
async fn create_2d_writes_a_dxf_and_a_dwg_of_every_entity_type() {
    let root = root_of("2d_create");
    let mcp = Mcp::new(&root, false);
    for (file, unit, mm, insunits, measurement) in [
        ("out/plan.dxf", "mm", 1.0, 4, 1),
        ("plan.dwg", "in", 25.4, 1, 0),
        ("feet.dxf", "ft", 304.8, 2, 0),
    ] {
        let made = mcp.ok("cad_create_2d", blueprint(file, unit)).await;
        let bytes = fs::read(root.join(file)).unwrap();
        assert_eq!(made["created"], true, "{made}");
        assert_eq!(made["appended"], false);
        // Below the root, and the short name of the unit.
        assert_eq!(made["file"], file);
        assert_eq!(made["unit"], unit);
        assert_eq!(made["bytes"], bytes.len());
        // The second line is the first one again, and the dimension is one entity.
        assert_eq!(made["entity_count"], 8, "{made}");
        let handles = made["created_handles"].as_array().unwrap();
        assert_eq!(handles.len(), 8, "{made}");
        let warned = made["dwg_diagnostics"].is_u64();
        assert_eq!(warned, file.ends_with(".dwg"), "{made}");

        let doc = read_document_bytes(file, &bytes).unwrap();
        assert_eq!(doc.version, DxfVersion::AC1027);
        let header = (doc.header.insertion_units, doc.header.measurement);
        assert_eq!(header, (insunits, measurement));
        // The declared layers have their colors, and a layer an entity names is there too.
        let color = |layer: &str| doc.layers.get(layer).unwrap().color;
        assert_eq!(color("A-WALL"), Color::Index(1));
        assert_eq!(color("A-DIM"), Color::Index(3));
        assert_eq!(color("A-TEXT"), Color::Index(7));
        assert!(doc.layers.get("A-GEOM").is_some());
        // A real aligned dimension with a drawn block of its own, a closed loop of three
        // vertices, and a text on one line that is turned.
        let mut kinds = Vec::new();
        for entity in doc.model_space_entities() {
            kinds.push(entity.as_entity().entity_type().to_owned());
            match entity {
                EntityType::Dimension(dimension) => {
                    assert!(
                        matches!(**dimension, Dimension::Aligned(_)),
                        "{dimension:?}"
                    );
                    let base = dimension.base();
                    let block = doc.block_records.get(&base.block_name).unwrap();
                    assert!(base.block_name.starts_with("*D"), "{base:?}");
                    assert!(!block.entity_handles.is_empty());
                    assert_eq!(base.common.layer, "A-DIM");
                    assert!((base.actual_measurement - 6000.0).abs() < 1e-6);
                }
                EntityType::LwPolyline(polyline) if polyline.common.layer == "A-WALL" => {
                    assert!(polyline.is_closed);
                    assert!(matches!(polyline.vertices.len(), 3 | 4), "{polyline:?}");
                }
                EntityType::Text(text) => {
                    assert_eq!(text.value, "ROOM 101");
                    assert!((text.rotation.to_degrees() - 90.0).abs() < 1e-9);
                    // 200 mm, in the unit of the drawing.
                    assert!((text.height - 200.0 / mm).abs() < 1e-9, "{}", text.height);
                }
                _ => {}
            }
        }
        kinds.sort_unstable();
        let expected = [
            "ARC",
            "CIRCLE",
            "DIMENSION_ALIGNED",
            "LINE",
            "LWPOLYLINE",
            "LWPOLYLINE",
            "LWPOLYLINE",
            "TEXT",
        ];
        assert_eq!(kinds, expected);

        // The bounds are those of the whole drawing. The arc reaches its top between its ends
        // and its middle, and the dimension line is 600 below the wall it measures.
        let bbox = floats(&made["bbox"]);
        assert!(bbox[0] <= 0.0 && bbox[0] > -1000.0, "{bbox:?}");
        assert!(bbox[1] <= -600.0 && bbox[1] > -1500.0, "{bbox:?}");
        let right = 9000.0 + 1000.0 * 30f64.to_radians().cos();
        assert!((bbox[2] - right).abs() < 1e-6, "{bbox:?}");
        assert!((bbox[3] - 7000.0).abs() < 1e-6, "{bbox:?}");

        let info = mcp.ok("cad_info", json!({ "file": file })).await;
        assert_eq!(info["unit"], unit);
        assert_eq!(info["unit_assumed"], false);
        assert_eq!(info["world_bbox"], made["bbox"]);
        assert_eq!(info["layer_count"], made["layer_count"]);
        let lint = mcp.ok("cad_lint", json!({ "file": file })).await;
        assert_eq!(lint["summary"]["warnings"], 0, "{lint}");
        assert_eq!(lint["summary"]["errors"], 0, "{lint}");
    }
    assert_eq!(names_in(&root), ["feet.dxf", "out", "plan.dwg"]);
}

#[tokio::test]
async fn create_2d_appends_within_its_session_and_replaces_no_other_file() {
    let root = root_of("2d_append");
    fs::copy(PIER, root.join("pier.dxf")).unwrap();
    let pier = fs::read(root.join("pier.dxf")).unwrap();
    let mcp = Mcp::new(&root, false);
    let circle = |file: &str| json!({ "file": file, "entities": [{ "type": "circle", "cx": 0, "cy": 0, "r": 5 }] });

    for file in ["stage.dxf", "stage.dwg"] {
        let in_m = with(circle(file), "unit", json!("m"));
        let first = mcp.ok("cad_create_2d", in_m).await;
        assert_eq!(first["entity_count"], 1);
        assert_eq!(first["unit"], "m");

        // The unit is that of the drawing, named again or not, and no other.
        let more = json!({
            "file": file, "append": true,
            "layers": [{ "name": "S-COL", "color": 5 }],
            "entities": [
                { "type": "rect", "layer": "S-COL", "x": 10, "y": 10, "w": 2, "h": 2 },
                { "type": "text", "x": 10, "y": 14, "text": "C1" },
            ],
        });
        let second = mcp.ok("cad_create_2d", more.clone()).await;
        assert_eq!(second["created"], false);
        assert_eq!(second["appended"], true);
        assert_eq!(second["entity_count"], 3);
        assert_eq!(second["unit"], "m");
        assert_eq!(second["created_handles"].as_array().unwrap().len(), 2);
        // With the circle that was there, and up to the top of the text, 0.2 above its line.
        let bbox = floats(&second["bbox"]);
        assert_eq!(bbox[..2], [-5.0, -5.0], "{bbox:?}");
        assert!(
            bbox[2] >= 12.0 && bbox[3] > 14.1 && bbox[3] < 14.5,
            "{bbox:?}"
        );
        let again = with(more.clone(), "unit", json!("m"));
        let third = mcp.ok("cad_create_2d", again).await;
        assert_eq!(third["entity_count"], 5);
        let in_mm = with(more.clone(), "unit", json!("mm"));
        let error = mcp.err("cad_create_2d", in_mm).await;
        assert!(error.contains("is drawn in m"), "{error}");

        let bytes = fs::read(root.join(file)).unwrap();
        let doc = read_document_bytes(file, &bytes).unwrap();
        assert_eq!(doc.header.insertion_units, 6);
        assert_eq!(doc.layers.get("S-COL").unwrap().color, Color::Index(5));
        let heights = doc
            .model_space_entities()
            .filter_map(|entity| match entity {
                EntityType::Text(text) => Some(text.height),
                _ => None,
            });
        assert_eq!(heights.collect::<Vec<_>>(), [0.2, 0.2]);

        // A file that exists is not made anew, whoever made it.
        let error = mcp.err("cad_create_2d", circle(file)).await;
        assert!(error.contains("already exists"), "{error}");
        assert_eq!(fs::read(root.join(file)).unwrap(), bytes);

        // Once the file has changed, it is no longer the drawing this session made.
        let mut changed = bytes.clone();
        changed.extend(b"\n");
        fs::write(root.join(file), &changed).unwrap();
        let error = mcp.err("cad_create_2d", more).await;
        assert!(
            error.contains("has changed") && error.contains("cad_edit"),
            "{error}"
        );
        assert_eq!(fs::read(root.join(file)).unwrap(), changed);
    }

    // Neither is a drawing from elsewhere, nor one another session made.
    let onto = |file: &str| with(circle(file), "append", json!(true));
    let error = mcp.err("cad_create_2d", onto("pier.dxf")).await;
    assert!(error.contains("cad_edit"), "{error}");
    let error = mcp.err("cad_create_2d", circle("pier.dxf")).await;
    assert!(error.contains("already exists"), "{error}");
    let other = Mcp::new(&root, false);
    other.ok("cad_create_2d", circle("theirs.dxf")).await;
    let theirs = fs::read(root.join("theirs.dxf")).unwrap();
    let error = mcp.err("cad_create_2d", onto("theirs.dxf")).await;
    let not_ours = "was not made by cad_create_2d in this session";
    assert!(error.contains(not_ours), "{error}");
    let error = mcp.err("cad_create_2d", onto("none.dxf")).await;
    assert!(
        error.contains("there is no none.dxf to append to"),
        "{error}"
    );
    assert_eq!(fs::read(root.join("pier.dxf")).unwrap(), pier);
    assert_eq!(fs::read(root.join("theirs.dxf")).unwrap(), theirs);

    // What is refused writes nothing: a path outside the root, another kind of file, a bad
    // entity named by its place, and any call of a read-only server.
    let outside = root.with_file_name("outside.dxf");
    let bad = |entities: Value| json!({ "file": "bad.dxf", "entities": entities });
    let line = json!({ "type": "line", "x1": 0, "y1": 0, "x2": 1, "y2": 1 });
    let no_radius = json!([line, { "type": "circle", "cx": 0, "cy": 0, "r": 0 }]);
    let blank = json!([{ "type": "text", "x": 0, "y": 0, "text": " \n " }]);
    let point = json!([{ "type": "dim", "x1": 1, "y1": 1, "x2": 1, "y2": 1 }]);
    let on_span = json!([{ "type": "dim", "x1": 0, "y1": 0, "x2": 1, "y2": 0, "offset": 0 }]);
    let short = json!([{ "type": "polyline", "points": [[0, 0]] }]);
    let no_height = json!([{ "type": "rect", "x": 0, "y": 0, "w": 1 }]);
    let no_aci = json!([{ "name": "A", "color": 256 }]);
    for (args, refusal) in [
        (circle("../outside.dxf"), "outside --root"),
        (circle(outside.to_str().unwrap()), "outside --root"),
        (circle("plan.stl"), "must end with .dxf or .dwg"),
        (circle("plan"), "must end with .dxf or .dwg"),
        (
            with(circle("bad.dxf"), "unit", json!("km")),
            "'unit': must be one of mm, cm, m, in, ft",
        ),
        (bad(json!([])), "entities must be a non-empty array"),
        (bad(no_radius), "entities[1]: r must be greater than 0"),
        (
            bad(json!([{ "type": "spline" }])),
            "entities[0]: type must be one of line, polyline",
        ),
        (bad(blank), "entities[0]: text must be a non-empty string"),
        (
            bad(point),
            "entities[0]: the two points of a dim must differ",
        ),
        (bad(on_span), "entities[0]: offset must not be 0"),
        (
            bad(short),
            "entities[0]: points must be at least 2 rows of 2 finite numbers",
        ),
        (bad(no_height), "entities[0]: h must be a finite number"),
        (
            with(bad(json!([line])), "layers", no_aci),
            "layers[0]: color must be an ACI integer from 1 to 255",
        ),
    ] {
        let error = mcp.err("cad_create_2d", args.clone()).await;
        assert!(error.contains(refusal), "{args}: {error}");
    }
    let read_only = Mcp::new(&root, true);
    let a_box = json!({ "file": "ro.stl", "parts": [{ "type": "box", "size": [1, 1, 1] }] });
    for (tool, args) in [
        ("cad_create_2d", circle("ro.dxf")),
        ("cad_create_3d", a_box),
    ] {
        let error = read_only.err(tool, args).await;
        assert!(error.contains("read-only"), "{tool}: {error}");
    }
    let kept = ["pier.dxf", "stage.dwg", "stage.dxf", "theirs.dxf"];
    assert_eq!(names_in(&root), kept);
    assert!(!outside.exists());
}

// ── cad_create_3d ───────────────────────────────────────────────────────────

#[tokio::test]
async fn create_3d_builds_the_eight_shapes_as_a_colored_binary_stl() {
    let root = root_of("3d_shapes");
    let mcp = Mcp::new(&root, false);
    let parts = json!([
        { "name": "교각 P1", "color": "#475569", "type": "box", "size": [10, 20, 30],
          "center": [0, 0, 15] },
        { "type": "cylinder", "radius": 5, "height": 10, "center": [40, 0, 0] },
        // A strut is put where it goes: only translate moves it.
        { "name": "Cable\nA", "color": "#C84B31", "type": "cylinder", "radius": 1,
          "from": [0, 0, 0], "to": [0, 0, 10], "rotate_deg": [90, 0, 0],
          "center": [100, 100, 100], "translate": [5, 0, 0] },
        { "type": "tube", "outer_radius": 6, "inner_radius": 4, "height": 5, "axis": "x",
          "center": [0, 60, 0] },
        { "type": "cone", "bottom_radius": 4, "height": 9, "center": [0, -60, 0] },
        { "type": "sphere", "radius": 7, "segments": 64, "center": [0, 0, -60] },
        { "type": "extrude", "depth": 2, "z0": 100,
          "profile": [[0, 0], [4, 0], [4, 1], [1, 1], [1, 3], [0, 3], [0, 0]] },
        { "type": "revolve", "translate": [0, 0, 200],
          "profile": [[2, 0], [4, 0], [4, 3], [2, 3], [2, 0]] },
        { "type": "mesh", "translate": [-50, 0, 0],
          "vertices": [[0, 0, 0], [1, 0, 0], [0, 1, 0], [0, 0, 1]],
          "faces": [[0, 2, 1], [0, 1, 3], [0, 3, 2], [1, 2, 3]] },
    ]);
    let args = json!({ "file": "out/shapes.stl", "unit": "cm", "parts": parts });
    let made = mcp.ok("cad_create_3d", args).await;
    assert_eq!(made["created"], true, "{made}");
    assert_eq!(made["appended"], false);
    assert_eq!(made["file"], "out/shapes.stl");
    assert_eq!(made["unit"], "cm");
    let added = made["added_parts"].as_array().unwrap();
    let count = |part: &Value| part["triangles"].as_u64().unwrap();
    // 32 segments around an axis and 24 around a strut, and a sphere takes 48 at most.
    let triangles: Vec<u64> = added.iter().map(count).collect();
    assert_eq!(triangles, [12, 128, 96, 256, 64, 4512, 20, 256, 4]);
    let names: Vec<&str> = added.iter().map(|p| p["name"].as_str().unwrap()).collect();
    let expected = [
        "교각 P1",
        "Part 2",
        "Cable A",
        "Part 4",
        "Part 5",
        "Part 6",
        "Part 7",
        "Part 8",
        "Part 9",
    ];
    assert_eq!(names, expected);
    assert_eq!(added[0]["color"], "#475569");
    assert_eq!(added[1]["color"], Value::Null);
    assert_eq!(added[2]["color"], "#c84b31");

    let disc = |radius: f64| polygon_area(radius, 32.0);
    let ball = 4.0 / 3.0 * PI * 343.0;
    let volumes = [
        Some(6000.0),
        Some(disc(5.0) * 10.0),
        Some(polygon_area(1.0, 24.0) * 10.0),
        Some((disc(6.0) - disc(4.0)) * 5.0),
        // Without top_radius the cone ends in a point.
        Some(disc(4.0) * 9.0 / 3.0),
        None,
        Some(12.0),
        Some((disc(4.0) - disc(2.0)) * 3.0),
        Some(1.0 / 6.0),
    ];
    for (part, volume) in added.iter().zip(volumes) {
        match volume {
            Some(volume) => assert_near(&part["volume"], volume),
            // The sphere is a little less than the ball it is drawn in.
            None => {
                let sphere = part["volume"].as_f64().unwrap();
                assert!(sphere < ball && sphere > 0.98 * ball, "{sphere} of {ball}");
            }
        }
    }
    assert_near(&added[0]["area"], 2200.0);
    let side = |part: &Value, key: &str| part["bbox"][key].as_f64().unwrap();
    let span = |part: &Value, axis: &str| {
        (
            side(part, &format!("min_{axis}")),
            side(part, &format!("max_{axis}")),
        )
    };
    assert_eq!(span(&added[0], "z"), (0.0, 30.0));
    assert_eq!(span(&added[2], "x"), (4.0, 6.0));
    assert_eq!(span(&added[2], "y"), (-1.0, 1.0));
    assert_eq!(span(&added[2], "z"), (0.0, 10.0));
    // The tube lies along X, and the extrusion starts at z0.
    assert_eq!(span(&added[3], "x"), (-2.5, 2.5));
    assert_eq!(span(&added[6], "z"), (100.0, 102.0));
    assert_eq!(span(&made, "z"), (-67.0, 203.0));

    let stats = &made["stats"];
    assert_eq!(stats["parts"], 9);
    assert_eq!(stats["triangles"], 5348);
    let sum = |key: &str| added.iter().map(|p| p[key].as_f64().unwrap()).sum::<f64>();
    assert_near(&stats["volume"], sum("volume"));
    assert_near(&stats["area"], sum("area"));

    // The file: the unit in its header, never the COLOR= of Magics, and a VisCAM color in the
    // attribute word of each triangle of a colored part.
    let stl = fs::read(root.join("out/shapes.stl")).unwrap();
    assert_eq!(made["bytes"], stl.len());
    assert_eq!(stl_count(&stl), 5348);
    let title = b"BiteFoundry CAD Binary STL; unit=cm";
    assert!(stl.starts_with(title) && stl[title.len()..80].iter().all(|b| *b == 0));
    let header = String::from_utf8_lossy(&stl[..80]).to_ascii_uppercase();
    assert!(!header.contains("COLOR="), "{header}");
    assert_eq!((stl_attr(&stl, 0), stl_attr(&stl, 11)), (0xA14D, 0xA14D));
    assert_eq!((stl_attr(&stl, 12), stl_attr(&stl, 139)), (0, 0));
    // #c84b31 is (200, 75, 49), in five bits each.
    assert_eq!(stl_attr(&stl, 140), 0x8000 | (25 << 10) | (9 << 5) | 6);
    // Each record holds the unit normal of its face.
    let float = |at: usize| f64::from(f32::from_le_bytes(stl[at..at + 4].try_into().unwrap()));
    for triangle in [0, 200, 5347] {
        let at = 84 + triangle * 50;
        let length = (0..3).map(|k| float(at + k * 4).powi(2)).sum::<f64>();
        assert!((length.sqrt() - 1.0).abs() < 1e-6, "{triangle}: {length}");
    }
}

#[tokio::test]
async fn create_3d_measures_cavities_and_open_meshes_as_the_page_does() {
    let root = root_of("3d_metrics");
    let mcp = Mcp::new(&root, false);
    // A cube with a cube inside it is hollow, whichever way the inner one is wound.
    let (mut points, mut faces) = cube(0.0, 10.0, 0);
    let (inner_points, inner_faces) = cube(3.0, 7.0, 8);
    points.extend(inner_points);
    faces.extend(inner_faces);
    // Two cubes side by side add up, though one is wound inside out.
    let (mut pair_points, mut pair_faces) = cube(20.0, 22.0, 0);
    let (beside_points, beside_faces) = cube(30.0, 33.0, 8);
    pair_points.extend(beside_points);
    pair_faces.extend(beside_faces.iter().map(|face| {
        let corners = floats(face);
        json!([corners[0], corners[2], corners[1]])
    }));
    // And a cube without its lid has no volume.
    let (open_points, mut open_faces) = cube(40.0, 41.0, 0);
    open_faces.truncate(10);
    let parts = json!([
        { "name": "hollow", "type": "mesh", "vertices": points, "faces": faces },
        { "name": "pair", "type": "mesh", "vertices": pair_points, "faces": pair_faces },
        { "name": "open", "type": "mesh", "vertices": open_points, "faces": open_faces },
    ]);
    let args = json!({ "file": "m.stl", "parts": parts });
    let made = mcp.ok("cad_create_3d", args).await;
    let added = made["added_parts"].as_array().unwrap();
    assert_near(&added[0]["volume"], 1000.0 - 64.0);
    assert_near(&added[0]["area"], 600.0 + 96.0);
    assert_near(&added[1]["volume"], 8.0 + 27.0);
    assert_eq!(added[2]["volume"], Value::Null);
    assert_near(&added[2]["area"], 5.0);
    assert_eq!(made["stats"]["volume"], Value::Null, "{made}");
    assert_near(&made["stats"]["area"], 696.0 + 24.0 + 54.0 + 5.0);
    assert_eq!(made["unit"], "mm");

    // A bad part is named by its place, and writes nothing.
    let after_a_box = |part: &Value| json!({ "file": "bad.stl", "parts": [{ "type": "box", "size": [1, 1, 1] }, part] });
    for (bad, refusal) in [
        // The edges of a bow tie cross, though ears can be cut off it.
        (
            json!({ "type": "extrude", "depth": 1, "profile": [[0, 0], [4, 3], [0, 3], [2, 0]] }),
            "profile must be a simple polygon whose edges do not cross",
        ),
        (
            json!({ "type": "extrude", "depth": 1, "profile": [[0, 0], [1, 1], [2, 2]] }),
            "profile must enclose an area",
        ),
        (
            json!({ "type": "box", "size": [1, 0, 1] }),
            "size must be three numbers greater than 0",
        ),
        (
            json!({ "type": "cylinder", "radius": -1, "height": 1 }),
            "radius must be greater than 0",
        ),
        (
            json!({ "type": "cylinder", "radius": 1, "from": [1, 2, 3], "to": [1, 2, 3] }),
            "from and to must differ",
        ),
        (
            json!({ "type": "tube", "outer_radius": 1, "inner_radius": 1, "height": 1 }),
            "outer_radius must be greater than inner_radius",
        ),
        (
            json!({ "type": "cone", "bottom_radius": 0, "height": 1 }),
            "bottom_radius and top_radius must be 0 or more",
        ),
        (
            json!({ "type": "revolve", "profile": [[0, 0], [0, 1]] }),
            "profile radii must be 0 or more",
        ),
        (
            json!({ "type": "revolve", "profile": [[1, 0], [2, 0]] }),
            "profile must enclose a volume",
        ),
        (
            json!({ "type": "mesh", "vertices": [[0, 0, 0], [1, 0, 0], [0, 1, 0], [0, 0, 1]],
                    "faces": [[0, 1, 2], [0, 1, 3], [0, 2, 3], [1, 2, 4]] }),
            "faces must hold vertex indices from 0 to 3",
        ),
        (
            json!({ "type": "box", "size": [1, 1, 1], "color": "red" }),
            "color must be a hex string",
        ),
        (
            json!({ "type": "box", "size": [1, 1, 1], "translate": [1e39, 0, 0] }),
            "coordinates must fit a 32-bit float",
        ),
        (
            json!({ "type": "cylinder", "radius": 1, "height": 1, "axis": "w" }),
            "axis must be",
        ),
        (
            json!({ "type": "torus" }),
            "type must be one of box, cylinder",
        ),
    ] {
        let error = mcp.err("cad_create_3d", after_a_box(&bad)).await;
        let refusal = format!("parts[1]: {refusal}");
        assert!(error.contains(&refusal), "{bad}: {error}");
    }
    let none = json!({ "file": "bad.stl", "parts": [] });
    let error = mcp.err("cad_create_3d", none).await;
    assert!(error.contains("parts must be a non-empty array"), "{error}");
    assert_eq!(names_in(&root), ["m.stl"]);

    // The segments of a shape are rounded into what it takes, and never refused.
    for (segments, triangles) in [(json!(3), 32), (json!(8.4), 32), (json!(1000), 256)] {
        let part = json!({ "type": "cylinder", "radius": 1, "height": 1, "segments": segments });
        let file = format!("seg{segments}.stl");
        let args = json!({ "file": file, "parts": [part] });
        let made = mcp.ok("cad_create_3d", args).await;
        assert_eq!(made["stats"]["triangles"], triangles, "{segments}");
    }
}

#[tokio::test]
async fn create_3d_appends_in_order_and_replaces_no_file() {
    let root = root_of("3d_append");
    let mcp = Mcp::new(&root, false);
    let unit_box = |x: f64| json!({ "type": "box", "size": [1, 1, 1], "center": [x, 0, 0] });
    let onto = |file: &str, parts: Value| json!({ "file": file, "append": true, "parts": parts });
    let read = |file: &str| fs::read(root.join(file)).unwrap();

    let base = json!([{ "name": "base", "color": "#475569", "type": "box", "size": [4, 4, 1] }]);
    let args = json!({ "file": "tower.stl", "unit": "m", "parts": base });
    let first = mcp.ok("cad_create_3d", args).await;
    assert_eq!(first["stats"]["parts"], 1);
    let before = read("tower.stl");

    // A file that exists is not made anew, and of two calls that race for a name one makes it.
    let again = json!({ "file": "tower.stl", "parts": [unit_box(0.0)] });
    let error = mcp.err("cad_create_3d", again).await;
    assert!(error.contains("already exists"), "{error}");
    assert_eq!(read("tower.stl"), before);
    let race = json!({ "file": "race.stl", "parts": [unit_box(0.0)] });
    let (one, other) = tokio::join!(
        mcp.call("cad_create_3d", race.clone()),
        mcp.call("cad_create_3d", race)
    );
    let made = [&one, &other].map(|result| result["isError"] == false);
    assert!(made[0] != made[1], "{one} {other}");
    assert_eq!(stl_count(&read("race.stl")), 12);

    // The parts that were there are measured again with the ones that come, in the unit of
    // the file, and the new ones are numbered after them.
    let two = json!([unit_box(0.0), unit_box(9.0)]);
    let second = mcp.ok("cad_create_3d", onto("tower.stl", two)).await;
    assert_eq!(second["created"], false);
    assert_eq!(second["appended"], true);
    assert_eq!(second["unit"], "m");
    assert_eq!(second["stats"]["parts"], 3);
    assert_eq!(second["stats"]["triangles"], 36);
    assert_near(&second["stats"]["volume"], 16.0 + 2.0);
    assert_eq!(second["bbox"]["max_x"], 9.5);
    let added = second["added_parts"].as_array().unwrap();
    let names: Vec<&str> = added.iter().map(|p| p["name"].as_str().unwrap()).collect();
    assert_eq!(names, ["Part 2", "Part 3"]);
    let in_mm = with(
        onto("tower.stl", json!([unit_box(0.0)])),
        "unit",
        json!("mm"),
    );
    let error = mcp.err("cad_create_3d", in_mm).await;
    assert!(error.contains("tower.stl is in m"), "{error}");
    let stl = read("tower.stl");
    assert!(stl.starts_with(b"BiteFoundry CAD Binary STL; unit=m\0"));
    // What was there is there still, byte for byte, with its color.
    assert_eq!(&stl[84..84 + 12 * 50], &before[84..]);
    assert_eq!((stl_attr(&stl, 11), stl_attr(&stl, 12)), (0xA14D, 0));

    // Appends that come together each add their part: none is lost, and none is torn.
    let part = |i: f64| onto("tower.stl", json!([unit_box(20.0 + i)]));
    let together = tokio::join!(
        mcp.ok("cad_create_3d", part(0.0)),
        mcp.ok("cad_create_3d", part(1.0)),
        mcp.ok("cad_create_3d", part(2.0)),
        mcp.ok("cad_create_3d", part(3.0)),
    );
    let together = [together.0, together.1, together.2, together.3];
    let mut parts: Vec<u64> = together
        .iter()
        .map(|answer| answer["stats"]["parts"].as_u64().unwrap())
        .collect();
    parts.sort_unstable();
    assert_eq!(parts, [4, 5, 6, 7]);
    assert_eq!(stl_count(&read("tower.stl")), 7 * 12);
    let last = mcp.ok("cad_create_3d", part(4.0)).await;
    assert_eq!(last["stats"]["parts"], 8);
    assert_eq!(last["added_parts"][0]["name"], "Part 8");
    assert_near(&last["stats"]["volume"], 16.0 + 7.0);

    // A binary STL from elsewhere is added to as well. One without a unit is in millimeters,
    // and its parts are its runs of one VisCAM color, or the whole of it.
    fs::write(
        root.join("plain.stl"),
        foreign_stl("made elsewhere", 0x001F),
    )
    .unwrap();
    fs::write(
        root.join("blue.stl"),
        foreign_stl("made elsewhere; UNIT=in", 0x801F),
    )
    .unwrap();
    let plain = mcp
        .ok("cad_create_3d", onto("plain.stl", json!([unit_box(0.0)])))
        .await;
    assert_eq!(plain["unit"], "mm");
    assert_eq!(plain["stats"]["parts"], 2);
    assert_eq!(plain["stats"]["triangles"], 13);
    // One triangle is no closed part.
    assert_eq!(plain["stats"]["volume"], Value::Null);
    assert_eq!(plain["added_parts"][0]["name"], "Part 2");
    assert_near(&plain["added_parts"][0]["volume"], 1.0);
    let in_m = with(onto("blue.stl", json!([unit_box(0.0)])), "unit", json!("m"));
    let error = mcp.err("cad_create_3d", in_m).await;
    assert!(error.contains("blue.stl is in in"), "{error}");
    let blue = mcp
        .ok("cad_create_3d", onto("blue.stl", json!([unit_box(0.0)])))
        .await;
    assert_eq!(blue["unit"], "in");
    let stl = read("blue.stl");
    assert!(stl.starts_with(b"BiteFoundry CAD Binary STL; unit=in\0"));
    assert_eq!((stl_attr(&stl, 0), stl_attr(&stl, 1)), (0x801F, 0));

    // Anything else is left as it is: text, a file cut short, the colors of Magics, a number
    // that is none, and a file that is not there.
    let ascii = b"solid a\nfacet normal 0 0 1\nouter loop\nvertex 0 0 0\nvertex 1 0 0\n\
                  vertex 0 1 0\nendloop\nendfacet\nendsolid a\n";
    let mut cut = foreign_stl("cut", 0);
    cut.pop();
    let mut nan = foreign_stl("nan", 0);
    nan[84 + 12..84 + 16].copy_from_slice(&f32::NAN.to_le_bytes());
    for (file, bytes, refusal) in [
        ("ascii.stl", ascii.to_vec(), "is not a binary STL"),
        ("cut.stl", cut, "is not a binary STL"),
        (
            "magics.stl",
            foreign_stl("COLOR=\u{1}\u{2}\u{3}\u{4}", 0),
            "Materialise Magics",
        ),
        ("nan.stl", nan, "is not finite"),
    ] {
        fs::write(root.join(file), &bytes).unwrap();
        let error = mcp
            .err("cad_create_3d", onto(file, json!([unit_box(0.0)])))
            .await;
        assert!(error.contains(refusal), "{file}: {error}");
        assert_eq!(read(file), bytes, "{file}");
    }
    let error = mcp
        .err("cad_create_3d", onto("none.stl", json!([unit_box(0.0)])))
        .await;
    assert!(
        error.contains("there is no none.stl to append to"),
        "{error}"
    );
    for file in ["../out.stl", "model.dxf", "model"] {
        let args = json!({ "file": file, "parts": [unit_box(0.0)] });
        let error = mcp.err("cad_create_3d", args).await;
        let refusal = if file.starts_with("..") {
            "outside --root"
        } else {
            "must end with .stl"
        };
        assert!(error.contains(refusal), "{file}: {error}");
    }
    // Nothing but the models is in the root: no lock, and no file half written.
    let kept = [
        "ascii.stl",
        "blue.stl",
        "cut.stl",
        "magics.stl",
        "nan.stl",
        "plain.stl",
        "race.stl",
        "tower.stl",
    ];
    assert_eq!(names_in(&root), kept);
    assert!(!root.with_file_name("out.stl").exists());
}

#[cfg(unix)]
#[tokio::test]
async fn the_create_tools_refuse_a_path_through_a_link() {
    let root = root_of("links");
    let outside = root.with_file_name("outside.stl");
    let foreign = foreign_stl("outside", 0);
    fs::write(&outside, &foreign).unwrap();
    std::os::unix::fs::symlink(&outside, root.join("link.stl")).unwrap();
    std::os::unix::fs::symlink(root.parent().unwrap(), root.join("up")).unwrap();
    let mcp = Mcp::new(&root, false);
    let parts = json!([{ "type": "box", "size": [1, 1, 1] }]);
    let entities = json!([{ "type": "circle", "cx": 0, "cy": 0, "r": 5 }]);
    for (file, append) in [
        ("link.stl", true),
        ("link.stl", false),
        ("up/new.stl", false),
    ] {
        let args = json!({ "file": file, "append": append, "parts": parts });
        let error = mcp.err("cad_create_3d", args).await;
        assert!(error.contains("refusing linked path"), "{file}: {error}");
    }
    let args = json!({ "file": "up/new.dxf", "entities": entities });
    let error = mcp.err("cad_create_2d", args).await;
    assert!(error.contains("refusing linked path"), "{error}");
    assert_eq!(fs::read(&outside).unwrap(), foreign);
    assert_eq!(names_in(root.parent().unwrap()), ["outside.stl", "root"]);
}

// ── cad serve ───────────────────────────────────────────────────────────────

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
    /// Serve an empty workspace over a fresh root, beside which is `outside.stl`.
    fn start(test: &str, mcp_allow_write: bool) -> Self {
        let root = root_of(test);
        fs::write(
            root.with_file_name("outside.stl"),
            foreign_stl("outside", 0),
        )
        .unwrap();
        fs::write(root.join("notes.txt"), "not a model").unwrap();
        let runtime = Runtime::new().unwrap();
        let args = ServeArgs {
            file: None,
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

    /// One request, with the session token unless `token` is another.
    fn send_as(&self, method: &str, path: &str, token: &str, body: Option<&Value>) -> Reply {
        let body = body.map(Value::to_string).unwrap_or_default();
        let head = format!(
            "{method} {path} HTTP/1.1\r\nHost: {}\r\nAuthorization: Bearer {token}\r\n\
             Content-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            self.addr,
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

    fn send(&self, method: &str, path: &str, body: Option<&Value>) -> Reply {
        self.send_as(method, path, &self.token, body)
    }

    fn get(&self, path: &str) -> Value {
        let reply = self.send("GET", path, None);
        assert_eq!(reply.status, 200, "{path}");
        reply.json()
    }

    fn post(&self, path: &str, body: Value) -> Value {
        let reply = self.send("POST", path, Some(&body));
        assert_eq!(reply.status, 200, "{path}: {}", reply.json());
        reply.json()
    }

    fn rpc(&self, method: &str, params: Value) -> Value {
        let request = json!({ "jsonrpc": "2.0", "id": 1, "method": method, "params": params });
        self.post("/mcp", request)["result"].take()
    }

    fn tool(&self, name: &str, args: Value) -> Value {
        let result = self.rpc("tools/call", json!({ "name": name, "arguments": args }));
        assert_eq!(result["isError"], false, "{name}: {result}");
        result["structuredContent"].clone()
    }

    fn tool_names(&self) -> Vec<String> {
        let listed = self.rpc("tools/list", json!({}));
        let tools = listed["tools"].as_array().unwrap();
        let names = tools.iter().map(|t| t["name"].as_str().unwrap().to_owned());
        names.collect()
    }

    fn last_event(&self) -> Value {
        let feed = self.get("/api/agent-events");
        feed["events"].as_array().unwrap().last().unwrap().clone()
    }

    fn tab_ids(&self) -> Vec<String> {
        let tabs = self.get("/api/workspace")["tabs"].take();
        let ids = tabs.as_array().unwrap().iter();
        ids.map(|tab| tab["id"].as_str().unwrap().to_owned())
            .collect()
    }

    /// What `/api/agent-open` answers to a reload of `file`: the tab, and whether it was one
    /// that was open.
    fn reload(&self, file: &str) -> (String, bool) {
        let opened = self.post("/api/agent-open", json!({ "file": file, "reload": true }));
        let tab = opened["tab_id"].as_str().unwrap().to_owned();
        assert_eq!(self.tab_ids(), ids_of(&opened["workspace"]["tabs"]));
        (tab, opened["reloaded"].as_bool().unwrap())
    }

    fn circles(&self, tab: &str) -> u64 {
        let found = self.get(&format!("/api/query?tab={tab}&kind=CIRCLE"));
        found["total_matched"].as_u64().unwrap()
    }

    /// The body of `/api/agent-model` for `file`: what it says of the model, and the STL.
    fn model(&self, file: &str) -> (Option<Value>, Vec<u8>) {
        let reply = self.send("GET", &format!("/api/agent-model?file={file}"), None);
        assert_eq!(reply.status, 200, "{file}");
        let length = u32::from_le_bytes(reply.body[..4].try_into().unwrap()) as usize;
        let (meta, stl) = reply.body[4..].split_at(length);
        let meta = (length > 0).then(|| serde_json::from_slice(meta).unwrap());
        (meta, stl.to_vec())
    }
}

fn ids_of(tabs: &Value) -> Vec<String> {
    let tabs = tabs.as_array().unwrap().iter();
    tabs.map(|tab| tab["id"].as_str().unwrap().to_owned())
        .collect()
}

fn keys(event: &Value) -> Vec<&str> {
    let mut keys: Vec<&str> = event
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    keys.sort_unstable();
    keys
}

#[test]
fn serve_offers_the_create_tools_only_with_mcp_allow_write() {
    let read_only = Server::start("serve_read_only", false);
    let names = read_only.tool_names();
    assert_eq!(names.len(), 14, "{names:?}");
    assert!(!names.iter().any(|name| name.starts_with("cad_create")));
    let circle = json!({ "type": "circle", "cx": 0, "cy": 0, "r": 5 });
    let call =
        json!({ "name": "cad_create_2d", "arguments": { "file": "a.dxf", "entities": [circle] } });
    let refused = read_only.rpc("tools/call", call);
    assert_eq!(refused["isError"], true, "{refused}");
    let message = refused["content"][0]["text"].as_str().unwrap();
    assert!(message.contains("read-only"), "{message}");
    for name in ["cad_script", "cad_import_pdf", "cad_extrude_3d"] {
        assert!(!names.iter().any(|t| t == name));
        let refused = read_only.rpc(
            "tools/call",
            json!({"name":name,"arguments":{"out_file":"new.dxf"}}),
        );
        assert_eq!(refused["isError"], true);
        assert!(
            refused["content"][0]["text"]
                .as_str()
                .unwrap()
                .contains("read-only")
        );
    }
    assert_eq!(names_in(&read_only.root), ["notes.txt"]);
    assert_eq!(read_only.get("/api/agent-events")["seq"], 0);

    let server = Server::start("serve_read_write", true);
    let names = server.tool_names();
    assert_eq!(names.len(), 23, "{names:?}");
    let tail = [
        "cad_edit",
        "cad_create_2d",
        "cad_create_3d",
        "cad_extrude_3d",
        "cad_script",
        "cad_import_pdf",
        "cad_focus",
        "cad_viewer_state",
    ];
    assert_eq!(names[15..], tail);
}

#[test]
fn serve_reloads_a_created_drawing_and_keeps_a_tab_that_holds_an_edit() {
    let server = Server::start("serve_2d", true);
    let circle = |x: f64| json!({ "type": "circle", "cx": x, "cy": 0, "r": 5 });
    let file = "gen/plan.dxf";
    let made = server.tool(
        "cad_create_2d",
        json!({ "file": file, "entities": [circle(0.0)] }),
    );
    assert_eq!(made["file"], file);

    // The viewer is told to read the file, and the call itself opens no tab.
    let event = server.last_event();
    let told = [
        "bbox",
        "file",
        "layout",
        "reload_file",
        "reload_markup",
        "seq",
        "summary",
        "tab_id",
        "tool",
    ];
    assert_eq!(keys(&event), told);
    assert_eq!(event["tool"], "cad_create_2d");
    assert_eq!(event["reload_file"], true);
    assert_eq!(event["file"], file);
    assert_eq!(event["tab_id"], Value::Null);
    assert_eq!(event["layout"], "Model");
    let around = json!({ "min_x": -5.0, "min_y": -5.0, "max_x": 5.0, "max_y": 5.0 });
    assert_eq!(event["bbox"], around);
    assert_eq!(event["summary"], "gen/plan.dxf (1 entities)");
    assert!(server.tab_ids().is_empty());

    // No tab shows it yet: it opens as one.
    assert_eq!(server.reload(file), ("t1".to_owned(), false));
    assert_eq!(server.circles("t1"), 1);

    // The tab that shows it reads what an append wrote, under its id.
    let more = |x: f64| json!({ "file": file, "append": true, "entities": [circle(x)] });
    server.tool("cad_create_2d", more(100.0));
    let event = server.last_event();
    assert_eq!(
        (&event["tab_id"], &event["reload_file"]),
        (&json!("t1"), &json!(true))
    );
    assert_eq!(server.circles("t1"), 1);
    assert_eq!(server.reload(file), ("t1".to_owned(), true));
    assert_eq!(server.circles("t1"), 2);
    assert_eq!(server.get("/api/info?tab=t1")["tab_id"], "t1");
    // Asked again, and by a second window, it is the same tab still.
    assert_eq!(server.reload(file), ("t1".to_owned(), true));
    assert_eq!(server.tab_ids(), ["t1"]);

    // A tab the page drew in keeps its edit: the file opens beside it.
    let drawn =
        json!({ "ops": [{ "op": "add_circle", "layer": "MINE", "cx": 0, "cy": 50, "r": 1 }] });
    server.post("/api/edit?tab=t1", drawn);
    assert_eq!(server.circles("t1"), 3);
    server.tool("cad_create_2d", more(200.0));
    assert_eq!(server.reload(file), ("t2".to_owned(), false));
    assert_eq!((server.circles("t1"), server.circles("t2")), (3, 3));
    let mine = |tab: &str| {
        server.get(&format!("/api/query?tab={tab}&layer=MINE"))["total_matched"].clone()
    };
    assert_eq!((mine("t1"), mine("t2")), (json!(1), json!(0)));
    // And the next append goes to the tab without an edit, not to a third one.
    server.tool("cad_create_2d", more(300.0));
    assert_eq!(server.reload(file), ("t2".to_owned(), true));
    assert_eq!((server.circles("t1"), server.circles("t2")), (3, 4));
    assert_eq!(server.tab_ids(), ["t1", "t2"]);
    // The edit goes on where it was, and can be undone.
    server.post("/api/edit/undo?tab=t1", json!({}));
    assert_eq!(server.circles("t1"), 2);

    // Without reload the answer is as before v0.19: the tab that shows the file.
    let opened = server.post("/api/agent-open", json!({ "file": file }));
    assert_eq!(opened["tab_id"], "t1");
    assert!(opened.get("reloaded").is_none(), "{opened}");
    for (escaping, status) in [("../outside.dxf", 403), ("notes.txt", 400)] {
        let body = json!({ "file": escaping, "reload": true });
        let reply = server.send("POST", "/api/agent-open", Some(&body));
        assert_eq!(reply.status, status, "{escaping}");
    }
}

#[test]
fn serve_hands_the_viewer_a_created_model_with_its_parts() {
    let server = Server::start("serve_3d", true);
    let file = "gen/bridge.stl";
    let parts = json!([
        { "name": "교각 P1", "color": "#475569", "type": "box", "size": [4, 4, 10] },
        { "type": "cylinder", "radius": 1, "height": 10, "center": [10, 0, 0] },
    ]);
    let made = server.tool(
        "cad_create_3d",
        json!({ "file": file, "unit": "m", "parts": parts }),
    );
    assert_eq!(made["stats"]["triangles"], 140);

    // A new model is looked at from the front corner, and is fetched by its name.
    let event = server.last_event();
    let told = [
        "bbox",
        "camera_3d",
        "file",
        "layout",
        "model_file",
        "model_triangles",
        "model_update",
        "reload_markup",
        "seq",
        "summary",
        "tab_id",
        "tool",
    ];
    assert_eq!(keys(&event), told);
    assert_eq!(event["tool"], "cad_create_3d");
    assert_eq!(event["model_file"], file);
    assert_eq!(event["model_update"], "created");
    assert_eq!(event["model_triangles"], 140);
    assert_eq!(event["camera_3d"], json!({ "preset": "iso" }));
    assert_eq!(
        (&event["file"], &event["tab_id"]),
        (&Value::Null, &Value::Null)
    );
    assert_eq!(event["summary"], "gen/bridge.stl (2 parts, 140 tris)");
    assert!(server.tab_ids().is_empty());

    let on_disk = || fs::read(server.root.join(file)).unwrap();
    let (meta, stl) = server.model(file);
    assert_eq!(stl, on_disk());
    let stage_1 = json!({
        "unit": "m",
        "parts": [["교각 P1", "#475569", 12], ["Part 2", null, 128]],
    });
    assert_eq!(meta, Some(stage_1));

    // One that grew keeps the camera the viewer has, and tells how far it has grown.
    let cable = json!([{ "name": "케이블", "color": "#c84b31", "type": "cylinder", "radius": 0.1,
                         "from": [0, 0, 5], "to": [10, 0, 5] }]);
    let grown = json!({ "file": file, "append": true, "parts": cable });
    server.tool("cad_create_3d", grown);
    let event = server.last_event();
    assert_eq!(event["model_update"], "appended");
    assert_eq!(event["model_triangles"], 236);
    assert!(event.get("camera_3d").is_none(), "{event}");
    assert!(event.get("reload_file").is_none(), "{event}");
    let (meta, stl) = server.model(file);
    assert_eq!((stl_count(&stl), stl == on_disk()), (236, true));
    let stage_2 = json!({
        "unit": "m",
        "parts": [["교각 P1", "#475569", 12], ["Part 2", null, 128], ["케이블", "#c84b31", 96]],
    });
    assert_eq!(meta, Some(stage_2));

    // Once the file holds anything else, its parts are no longer told: only the file is.
    let foreign = foreign_stl("replaced", 0);
    fs::write(server.root.join(file), &foreign).unwrap();
    assert_eq!(server.model(file), (None, foreign));
    // A model no tool call wrote is handed over too, as it is.
    fs::write(server.root.join("plain.stl"), foreign_stl("plain", 0)).unwrap();
    assert_eq!(server.model("plain.stl").0, None);

    // Only an STL below the root, and only with the token of the session.
    let get = |file: &str, token: &str| {
        let path = format!("/api/agent-model?file={file}");
        server.send_as("GET", &path, token, None).status
    };
    assert_eq!(get("../outside.stl", &server.token), 403);
    let outside = server.root.with_file_name("outside.stl");
    assert_eq!(
        get(&outside.to_string_lossy().replace('\\', "/"), &server.token),
        403
    );
    assert_eq!(get("notes.txt", &server.token), 400);
    assert_eq!(get("gen/plan.dxf", &server.token), 400);
    assert_eq!(get("gen/none.stl", &server.token), 404);
    assert_eq!(get(file, "not-the-token"), 401);
}

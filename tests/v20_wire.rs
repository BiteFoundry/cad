//! v0.20 loopback, CLI, MCP and viewport contracts.
use cad::edit::EditSession;
use cad::serve::{ServeArgs, start_test_server};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::fs;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::process::Command;
use tokio::runtime::Runtime;

fn plan() -> Vec<u8> {
    let mut edit = EditSession::from_document(acadrust::CadDocument::new());
    edit.apply_batch(
        &serde_json::from_value::<Vec<_>>(json!([
            {"op":"add_line","x1":0,"y1":0,"x2":100,"y2":0},
            {"op":"add_line","x1":0,"y1":0,"x2":0,"y2":100}
        ]))
        .unwrap(),
    )
    .unwrap();
    edit.export_dxf_bytes().unwrap()
}

fn scratch(name: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!(
        "v20wire_{name}_{}_{:?}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("plan.dxf"), plan()).unwrap();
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
    fn start(root: &Path, folder: bool, diff: bool) -> Self {
        let file = root.join("plan.dxf");
        let runtime = Runtime::new().unwrap();
        let args = ServeArgs {
            file: Some(if folder {
                root.to_owned()
            } else {
                file.clone()
            }),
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
fn pages(pdf: &[u8]) -> Vec<String> {
    let mut pages = Vec::new();
    let marker = b"stream\n";
    let mut rest = pdf;
    while let Some(at) = rest.windows(marker.len()).position(|w| w == marker) {
        rest = &rest[at + marker.len()..];
        if rest.first() == Some(&0x78) {
            let data = inflate(&rest[2..]);
            if data.starts_with(b"q ") {
                pages.push(String::from_utf8_lossy(&data).into_owned());
            }
        }
    }
    assert!(!pages.is_empty());
    pages
}

/// Same minimal RFC 1951 decoder as m2_pdf, for the exporter's own streams.
fn inflate(data: &[u8]) -> Vec<u8> {
    const LEN_BASE: [usize; 29] = [
        3, 4, 5, 6, 7, 8, 9, 10, 11, 13, 15, 17, 19, 23, 27, 31, 35, 43, 51, 59, 67, 83, 99, 115,
        131, 163, 195, 227, 258,
    ];
    const LEN_EXTRA: [u32; 29] = [
        0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 3, 4, 4, 4, 4, 5, 5, 5, 5, 0,
    ];
    const ORDER: [usize; 19] = [
        16, 17, 18, 0, 8, 7, 9, 6, 10, 5, 11, 4, 12, 3, 13, 2, 14, 1, 15,
    ];
    struct Bits<'a>(&'a [u8], usize);
    impl Bits<'_> {
        fn take(&mut self, n: u32) -> usize {
            (0..n).fold(0, |acc, i| {
                let bit = (self.0[self.1 / 8] >> (self.1 % 8)) & 1;
                self.1 += 1;
                acc | (usize::from(bit) << i)
            })
        }
        fn symbol(&mut self, (counts, symbols): &(Vec<usize>, Vec<usize>)) -> usize {
            let (mut code, mut first, mut index) = (0, 0, 0);
            for &count in &counts[1..] {
                code |= self.take(1);
                if code < first + count {
                    return symbols[index + code - first];
                }
                index += count;
                first = (first + count) << 1;
                code <<= 1;
            }
            panic!("invalid Huffman code");
        }
    }
    fn table(lengths: &[usize]) -> (Vec<usize>, Vec<usize>) {
        let mut counts = vec![0; 16];
        lengths.iter().for_each(|&l| counts[l] += 1);
        counts[0] = 0;
        let mut symbols: Vec<usize> = (0..lengths.len()).filter(|&s| lengths[s] > 0).collect();
        symbols.sort_by_key(|&s| lengths[s]);
        (counts, symbols)
    }

    let mut bits = Bits(data, 0);
    let mut out = Vec::new();
    loop {
        let is_last = bits.take(1) == 1;
        let (literals, distances) = match bits.take(2) {
            0 => {
                let at = bits.1.div_ceil(8);
                let len = usize::from(u16::from_le_bytes([data[at], data[at + 1]]));
                out.extend_from_slice(&data[at + 4..][..len]);
                bits.1 = (at + 4 + len) * 8;
                if is_last {
                    return out;
                }
                continue;
            }
            1 => {
                let mut lengths = vec![8; 144];
                lengths.extend([9; 112]);
                lengths.extend([7; 24]);
                lengths.extend([8; 8]);
                (table(&lengths), table(&[5; 30]))
            }
            _ => {
                let (literals, distances) = (bits.take(5) + 257, bits.take(5) + 1);
                let mut code_lengths = [0; 19];
                for &slot in &ORDER[..bits.take(4) + 4] {
                    code_lengths[slot] = bits.take(3);
                }
                let codes = table(&code_lengths);
                let mut lengths: Vec<usize> = Vec::new();
                while lengths.len() < literals + distances {
                    let (value, times) = match bits.symbol(&codes) {
                        16 => (*lengths.last().unwrap(), 3 + bits.take(2)),
                        17 => (0, 3 + bits.take(3)),
                        18 => (0, 11 + bits.take(7)),
                        length => (length, 1),
                    };
                    lengths.extend(std::iter::repeat_n(value, times));
                }
                (table(&lengths[..literals]), table(&lengths[literals..]))
            }
        };
        loop {
            match bits.symbol(&literals) {
                byte @ 0..256 => out.push(byte as u8),
                256 => break,
                symbol => {
                    let len = LEN_BASE[symbol - 257] + bits.take(LEN_EXTRA[symbol - 257]);
                    let code = bits.symbol(&distances);
                    let extra = (code as u32 / 2).saturating_sub(1);
                    let base = if code < 4 {
                        code + 1
                    } else {
                        ((2 + code % 2) << extra) + 1
                    };
                    let distance = base + bits.take(extra);
                    for _ in 0..len {
                        out.push(out[out.len() - distance]);
                    }
                }
            }
        }
        if is_last {
            return out;
        }
    }
}

#[test]
fn save_backup_history_conflict_and_audit() {
    let dir = scratch("save");
    let path = dir.join("plan.dxf");
    let old = fs::read(&path).unwrap();
    let s = Server::start(&dir, false, false);
    let save = "/api/save?tab=t1";
    assert_eq!(s.get("/api/info")["savable"], true);
    assert_eq!(s.post("/api/save", json!({})).status, 400);
    assert_eq!(s.post(save, json!({})).status, 400);
    let audit = "/api/audit?tab=t1";
    let report = s.ok(audit, json!({})).json();
    assert!(report["report"]["checked_entities"].as_u64().unwrap() >= 2);
    assert_eq!(s.get("/api/info")["dirty"], false);
    assert_eq!(s.post("/api/edit/undo?tab=t1", json!({})).status, 400);
    let fixed = s.ok(audit, json!({"fix":true})).json();
    assert_eq!(fixed["edit"]["dirty"], true);
    assert_eq!(fixed["info"]["dirty"], true);
    let id =
        s.edit(json!([{"op":"add_circle","cx":20,"cy":50,"r":3}]))["created_handles"][0].clone();
    for format in ["dxf", "dwg"] {
        let r = s.ok(
            "/api/wblock?tab=t1",
            json!({"handles":[id],"format":format,"base_point":[20,50]}),
        );
        assert_eq!(
            r.headers.contains_key("x-cad-dwg-diagnostics"),
            format == "dwg"
        );
        let e = EditSession::from_bytes(&format!("out.{format}"), &r.body).unwrap();
        assert_eq!(e.doc().model_space_entities().count(), 1);
    }
    s.ok(save, json!({}));
    assert_eq!(fs::read(path.with_extension("bak")).unwrap(), old);
    assert_ne!(fs::read(&path).unwrap(), old);
    assert_eq!(s.get("/api/info")["dirty"], false);
    for (step, dirty) in [("undo", true), ("redo", false), ("undo", true)] {
        assert_eq!(
            s.ok(&format!("/api/edit/{step}?tab=t1"), json!({})).json()["dirty"],
            dirty
        );
    }
    fs::write(&path, b"external").unwrap();
    assert_eq!(s.post(save, json!({})).status, 409);
    assert_eq!(fs::read(&path).unwrap(), b"external");
    assert_eq!(fs::read(path.with_extension("bak")).unwrap(), old);
    fs::remove_file(&path).unwrap();
    assert_eq!(s.post(save, json!({})).status, 409);
}

#[test]
fn uploads_acknowledge_the_exported_revision_only() {
    let dir = scratch("upload");
    let s = Server::start(&dir, false, true);
    assert_eq!(s.get("/api/info")["savable"], false);
    assert_eq!(s.post("/api/save?tab=t1", json!({})).status, 400);
    assert_eq!(
        s.post("/api/edit?tab=t1", json!({"ops":[{"op":"purge"}]}))
            .status,
        400
    );
    let mut body =
        b"--XX\r\nContent-Disposition: form-data; name=\"file\"; filename=\"up.dxf\"\r\n\r\n"
            .to_vec();
    body.extend(plan());
    body.extend(b"\r\n--XX--\r\n");
    let r = s.send(
        "POST",
        "/api/open",
        &[("Content-Type", "multipart/form-data; boundary=XX")],
        &body,
    );
    assert_eq!(r.json()["opened_tab"], "t2");
    let add = || {
        s.ok(
            "/api/edit?tab=t2",
            json!({"ops":[{"op":"add_circle","cx":20,"cy":10,"r":4}]}),
        )
    };
    add();
    assert_eq!(s.post("/api/save?tab=t2", json!({})).status, 400);
    let rev = |ext: &str| {
        s.ok(
            &format!("/api/export?tab=t2&kind=modified_{ext}"),
            json!({}),
        )
        .headers["x-cad-edit-rev"]
            .parse::<u64>()
            .unwrap()
    };
    let id = rev("dxf");
    assert_eq!(id, rev("dwg"));
    add();
    let r = s.ok("/api/mark-saved?tab=t2", json!({"rev_id":id})).json();
    assert_eq!(r["dirty"], true);
    assert_eq!(r["saved_rev_id"], id);
    assert_ne!(r["current_rev_id"], id);
    assert_eq!(
        s.ok("/api/edit/undo?tab=t2", json!({})).json()["dirty"],
        false
    );
}

fn layouts() -> Value {
    json!([{"op":"add_layout","name":"L","paper_mm":[120,125]},
    {"op":"add_viewport","layout":"L","center":[50,50],"width":100,"height":100,"view_center":[50,50],"scale":1,
    "clip_polygon":[[0,0],[100,0],[100,40],[60,40],[60,100],[0,100]]},
    {"op":"copy_layout","source":"L","new_name":"L2"}])
}

#[test]
fn folder_and_tab_publish_live_layouts() {
    let dir = scratch("folder");
    fs::write(dir.join("b.dxf"), plan()).unwrap();
    let s = Server::start(&dir, true, false);
    let publish = |body| pages(&s.ok("/api/publish", body).body).len();
    assert_eq!(publish(json!({"scope":"folder"})), 2);
    s.ok("/api/folder/open", json!({"file":"plan.dxf"}));
    s.ok("/api/edit?tab=t1&layout=Layout1", json!({"ops":layouts()}));
    assert_eq!(
        s.post(
            "/api/edit?tab=t1&layout=L",
            json!({"ops":[{"op":"add_line","x1":0,"y1":0,"x2":1,"y2":1}]})
        )
        .status,
        400
    );
    assert_eq!(
        publish(json!({"scope":"tab","tab":"t1","layouts":["L2","L"],"fit":"a1","scale":"1:1"})),
        2
    );
    assert_eq!(publish(json!({"scope":"folder"})), 3);
    s.ok(
        "/api/edit?tab=t1&layout=L",
        json!({"ops":[{"op":"add_layout","name":"Empty","paper_mm":[110,130]}]}),
    );
    let info = s.get("/api/info");
    let empty = info["layouts"]
        .as_array()
        .unwrap()
        .iter()
        .find(|l| l["name"] == "Empty")
        .unwrap();
    assert_eq!(empty["has_content"], false);
    assert_eq!(empty["bbox"]["max_y"], 130.);
}

fn blocks(dir: &Path) -> Value {
    let e = EditSession::from_bytes("plan.dxf", &fs::read(dir.join("plan.dxf")).unwrap()).unwrap();

    let ids: Vec<_> = e
        .doc()
        .model_space_entities()
        .map(|e| format!("{:X}", e.common().handle))
        .collect();
    json!([{"op":"create_block","name":"Door","handles":ids,"base_point":[0,0],"attdefs":[
        {"tag":"NO","prompt":"Number","pos":[10,10],"default_value":"101"},
        {"tag":"LEVEL","pos":[10,15],"default_value":"B","invisible":true}]},
        {"op":"insert_block","name":"Door","pos":[200,0],"attr_values":[{"tag":"NO","value":"102"}]}])
}

#[test]
fn query_deduplicates_before_paging_and_picks_the_attribute_owner() {
    let dir = scratch("query");
    let s = Server::start(&dir, false, false);
    s.edit(blocks(&dir));
    let exported = s.ok("/api/export?tab=t1&kind=modified_dxf", json!({}));
    let reopened = cad::load::load_drawing_bytes("out.dxf", &exported.body, None).unwrap();
    assert_eq!(
        s.get("/api/info")["blocks"],
        build_tab_core(reopened, None, true).info["blocks"]
    );
    let query = |q: &str| s.get(&format!("/api/query?tab=t1&block_name=door&{q}"));
    let first = query("limit=1");
    assert_eq!(first["total_matched"], 2);
    assert_ne!(
        first["entities"][0]["handle"],
        query("offset=1")["entities"][0]["handle"]
    );
    assert_eq!(query("attr_tag=NO&attr_value=B")["total_matched"], 0);
    let matched = query("attr_tag=no&attr_value=101&linetype=continuous&color_aci=7");
    assert_eq!(matched["total_matched"], 1, "{matched}");
    let h = matched["entities"][0]["handle"].as_str().unwrap();
    let hit = s.get("/api/pick?tab=t1&x=11&y=11&tol=2");
    assert_eq!(hit["hit"]["edit_handle"], h, "{hit}");
    let grips = s.get(&format!("/api/grips?tab=t1&handle={h}"));
    assert_eq!(grips["attributes"][1]["invisible"], true);
    assert_eq!(
        s.get("/api/info")["blocks"][0]["attdefs"][0]["prompt"],
        "Number"
    );
}

#[test]
fn mcp_blocks_query_and_exports() {
    let dir = scratch("mcp");
    let s = Server::start(&dir, false, false);
    let rpc = |method: &str, params| {
        s.ok(
            "/mcp",
            json!({"jsonrpc":"2.0","id":1,"method":method,"params":params}),
        )
        .json()["result"]
            .take()
    };
    let listed = rpc("tools/list", json!({}));
    let tools = listed["tools"].as_array().unwrap();
    assert_eq!(tools.len(), 19);
    let edit = tools.iter().find(|t| t["name"] == "cad_edit").unwrap();
    assert_eq!(
        edit["inputSchema"]["properties"]["operations"]["items"]["properties"]["op"]["enum"]
            .as_array()
            .unwrap()
            .len(),
        48
    );
    let call = |name: &str, args| {
        let r = rpc("tools/call", json!({"name":name,"arguments":args}));
        assert_eq!(r["isError"], false, "{r}");
        r["structuredContent"].clone()
    };
    call(
        "cad_edit",
        json!({"file":"plan.dxf","operations":blocks(&dir),"output":"doors.dxf"}),
    );
    let result = call(
        "cad_query",
        json!({"file":"doors.dxf","block_name":"Door","attr_tag":"NO","attr_value":"102"}),
    );
    assert_eq!(result["total_matched"], 1, "{result}");
    for (kind, out) in [
        ("publish_pdf", "doors.pdf"),
        ("wblock_dxf", "door.dxf"),
        ("wblock_dwg", "door.dwg"),
    ] {
        let r = call(
            "cad_export",
            json!({"file":"doors.dxf","kind":kind,"block":"Door","output":out,"scale":"fit","layouts":["Model"]}),
        );
        let bytes = fs::read(dir.join(out)).unwrap();
        if kind == "publish_pdf" {
            assert!(bytes.starts_with(b"%PDF"));
        } else {
            EditSession::from_bytes(out, &bytes).unwrap();
        }
        assert_eq!(r["dwg_diagnostics"].is_number(), kind == "wblock_dwg");
    }
}

#[test]
fn cli_publish_purge_audit_and_output_guards() {
    let dir = scratch("cli");
    let run = |args: &[&str], ok: bool| {
        let r = Command::new(env!("CARGO_BIN_EXE_cad"))
            .current_dir(&dir)
            .args(args)
            .arg("--json")
            .output()
            .unwrap();
        assert_eq!(
            r.status.success(),
            ok,
            "{args:?} {}",
            String::from_utf8_lossy(&r.stderr)
        );
        if ok {
            serde_json::from_slice::<Value>(&r.stdout).unwrap();
        }
    };
    run(
        &[
            "publish",
            ".",
            "--out",
            "plan.pdf",
            "--fit",
            "a3",
            "--layouts",
            "Model",
            "--scale",
            "1:100",
        ],
        true,
    );
    assert!(fs::read(dir.join("plan.pdf")).unwrap().starts_with(b"%PDF"));
    run(&["publish", ".", "--out", "plan.dxf"], false);
    run(&["audit", "plan.dxf"], true);
    run(&["audit", "plan.dxf", "--fix"], false);
    for args in [
        &["purge", "plan.dxf", "--out", "clean.dwg"][..],
        &["audit", "plan.dxf", "--fix", "--out", "fixed.dxf"],
    ] {
        run(args, true);
        run(args, false);
    }
}

use cad::model::{
    CadEntity, ColorSpec, EmbeddedImage, EntityKind, HatchLoop, HatchStyle, InfiniteLine, RawStyle,
    Rgba, TextAlign,
};
use cad::render::{
    PngOptions, RenderTheme, ViewportQuery, pack_layout_viewport_cadv, render_layout_png,
    write_layout_svg,
};
use cad::spatial::{Aabb, Affine2d, Point, index_drawing};
use cad::workspace::{build_tab_core, pick_entity};

#[test]
fn l_viewport_clips_every_pass_and_keeps_the_donut_hole() {
    let mut e = EditSession::from_bytes("plan.dxf", &plan()).unwrap();
    e.apply_batch(&serde_json::from_value::<Vec<_>>(layouts()).unwrap())
        .unwrap();
    let mut d =
        cad::load::load_drawing_bytes("layout.dxf", &e.export_dxf_bytes().unwrap(), None).unwrap();
    let vp = &mut d
        .layouts
        .iter_mut()
        .find(|l| l.name == "L")
        .unwrap()
        .viewports[0];
    assert_eq!(vp.clip_polygon.as_ref().unwrap().len(), 6);
    vp.frozen_layers = vec!["ICE".into()];
    let at = Point::new;
    let square = |a, b| [at(a, a), at(b, a), at(b, b), at(a, b)];
    let loops = [square(10., 90.), square(25., 55.)].map(|p| HatchLoop {
        is_external: true,
        is_outermost: false,
        closed: true,
        edges: Box::new([]),
        polyline: Some(p.map(|p| (p, 0.)).into()),
    });
    let mut tile = tiny_skia::Pixmap::new(2, 2).unwrap();
    tile.fill(tiny_skia::Color::from_rgba8(255, 0, 0, 255));
    d.images.push(EmbeddedImage {
        name: "tile.png".into(),
        mime: "image/png",
        bytes: tile.encode_png().unwrap().into(),
        width_px: 2,
        height_px: 2,
    });
    let text = |x, label: &str| EntityKind::Text {
        pos: at(x, 80.),
        height: 4.,
        rotation: 0.,
        align: TextAlign {
            h_align: 0,
            v_align: 0,
        },
        content: label.into(),
        is_mtext: false,
        text_style: None,
    };
    let entities = [
        EntityKind::RasterImage {
            origin: at(30., 92.),
            u_vec: at(32., 0.),
            v_vec: at(0., 3.),
            size_px: (2, 2),
            clip: None,
            image_id: 0,
        },
        EntityKind::Hatch {
            style: HatchStyle::Normal,
            loops: loops.into(),
            solid: true,
            pattern: "SOLID".into(),
            acadrust_area: None,
            pattern_lines: Box::default(),
            ocs: Affine2d::IDENTITY,
        },
        text(20., "IN"),
        text(80., "OUT"),
        EntityKind::Line {
            a: at(0., 60.),
            b: at(100., 60.),
        },
        EntityKind::Wipeout {
            boundary: [at(45., 65.), at(85., 65.), at(85., 75.), at(45., 75.)].into(),
        },
    ];
    d.entities = entities
        .into_iter()
        .enumerate()
        .map(|(i, kind)| CadEntity {
            kind,
            handle: 100 + i as u64,
            visible: true,
            style: RawStyle::default(),
        })
        .collect();
    for (layer, y, both) in [
        ("0", 82., true),
        ("0", 86., false),
        ("ICE", 5., true),
        ("ICE", 7., false),
    ] {
        d.infinite_entities.push(InfiniteLine {
            handle: y as u64,
            visible: true,
            origin: at(15., y),
            dir: at(1., 0.),
            infinite_both: both,
            style: RawStyle {
                layer: layer.into(),
                color: ColorSpec::Fixed(if layer == "ICE" {
                    Rgba::rgb(0, 255, 0)
                } else {
                    Rgba::WHITE
                }),
                ..Default::default()
            },
        });
    }
    index_drawing(&mut d);
    let l = d.layout_by_name("L").unwrap();
    let view = Aabb::new(0., 0., 100., 100.);
    let opts = PngOptions {
        width: 500,
        height: 500,
        bbox: Some(view),
        ..Default::default()
    };
    let png = render_layout_png(&d, l, &opts).unwrap();
    let pix = tiny_skia::Pixmap::decode_png(&png).unwrap();
    let pixel = |x: f64, y: f64| {
        pix.pixel((20. + 4.6 * x) as u32, (480. - 4.6 * y) as u32)
            .unwrap()
    };
    let bg = pixel(5., 20.);
    assert_ne!(pixel(15., 20.), bg);
    assert_eq!(pixel(35., 35.), bg);
    assert_eq!(pixel(50., 70.), bg);
    assert_eq!(pixel(45., 95.).red(), 255);
    assert_eq!(pixel(45., 95.).green(), 0);
    for y in 42..99 {
        for x in 62..99 {
            assert_eq!(pixel(x as f64, y as f64), bg, "{x},{y}");
        }
    }
    assert_eq!(pixel(30., 5.), bg);
    let mut svg = vec![];
    write_layout_svg(&d, l, RenderTheme::Light, &mut svg).unwrap();
    let svg = String::from_utf8(svg).unwrap();
    for key in [
        r#"<clipPath id="vp0"><polygon"#,
        r#"<g clip-path="url(#vp0)">"#,
        "<image",
        "<text",
        r#"fill-rule="evenodd""#,
    ] {
        assert!(svg.contains(key), "{key}");
    }
    let pdf = |d: &cad::model::Drawing| {
        pages(
            &cad::pdf::layout_pdf_bytes(
                d,
                d.layout_by_name("L").unwrap(),
                &cad::pdf::PdfOptions {
                    scale: cad::publish::PlotScale::parse("1:1").unwrap(),
                    ..Default::default()
                },
            )
            .unwrap(),
        )
        .remove(0)
    };
    let page = pdf(&d);
    let prefix = page.split_once("W*").unwrap().0;
    assert!(
        prefix.contains("W\nn") && prefix.matches(" l").count() >= 5,
        "{prefix}"
    );
    assert!(page.contains(" Do") && page.contains("f*"));
    let mut thaw = d.clone();
    thaw.layouts
        .iter_mut()
        .find(|l| l.name == "L")
        .unwrap()
        .viewports[0]
        .frozen_layers
        .clear();
    assert_eq!(
        pdf(&thaw).split_whitespace().filter(|&s| s == "S").count(),
        page.split_whitespace().filter(|&s| s == "S").count() + 2
    );
    let q = ViewportQuery {
        view,
        px_w: 500,
        px_h: 500,
        visible_layers: None,
        overscan: 1.,
        plot_style: Default::default(),
    };
    let bytes = pack_layout_viewport_cadv(&d, l, &q);
    assert_eq!(&bytes[..6], b"CADV\x01\0");
    let u = |i: usize| u32::from_le_bytes(bytes[i..i + 4].try_into().unwrap()) as usize;
    let f = |i: usize| f32::from_bits(u(i) as u32);
    assert_eq!(
        (u(32), u(36)),
        (2, 1),
        "one even-odd record each for hatch and mask, one visible label"
    );
    let mut i = 48 + 12 * u(24);
    let inside = |x: f32, y: f32| x <= 60.001 || y <= 40.001;
    let mut rays = Vec::new();
    for _ in 0..u(28) {
        let (x, y, a, b) = (f(i), f(i + 4), f(i + 8), f(i + 12));
        assert!(inside(x, y) && inside(a, b) && inside((x + a) * 0.5, (y + b) * 0.5));
        assert!(y != 5. && y != 7.);
        if y == 82. || y == 86. {
            rays.push((x, a));
        }
        i += 20;
    }
    assert_eq!(rays.len(), 2);
    assert!(rays[0].0.abs() < 1e-5);
    assert_eq!((rays[0].1, rays[1]), (60., (15., 60.)));
    for record in 0..2 {
        let n = u(i + 4);
        i += 8;
        let mut crossings = 0;
        for _ in 0..n {
            let count = u(i);
            i += 4;
            let pts: Vec<_> = (0..count)
                .map(|j| (f(i + 8 * j), f(i + 8 * j + 4)))
                .collect();
            for (&(x, y), &(a, b)) in pts.iter().zip(pts.iter().cycle().skip(1)) {
                assert!(inside(x, y));
                if (y > 35.) != (b > 35.) && x + (35. - y) * (a - x) / (b - y) > 35. {
                    crossings += 1;
                }
            }
            i += count * 8;
        }
        if record == 0 {
            assert!(crossings >= 2 && crossings % 2 == 0);
        }
    }
    assert_eq!(&bytes[i + 28..i + 30], b"IN");
    let tab = build_tab_core(d, None, true);
    let vis = serde_json::from_value(json!({})).unwrap();
    let pick = |x, y| {
        pick_entity(
            &tab,
            at(x, y),
            0.05,
            Aabb::from_point(at(x, y)).expand(0.05),
            &vis,
            tab.drawing.layout_by_name("L"),
        )
    };
    assert!(pick(80., 60.).is_none());
    assert_eq!(pick(30., 60.).unwrap()["type"], "LINE");
    assert_eq!(pick(60., 60.).unwrap()["kind"], "VIEWPORT");
}

#[test]
fn concurrent_edits_and_agent_open_dwg_save_keep_the_live_document() {
    let dir = scratch("concurrent");
    let original = EditSession::from_bytes("plan.dxf", &plan())
        .unwrap()
        .export_dwg_bytes()
        .unwrap()
        .0;
    let file = dir.join("live.dwg");
    fs::write(&file, &original).unwrap();
    let s = Server::start(&dir, false, false);
    let open = || {
        s.ok("/api/agent-open", json!({"file":"live.dwg","reload":true}))
            .json()
    };
    assert_eq!(open()["tab_id"], "t2");
    assert_eq!(open()["reloaded"], true);
    assert_eq!(s.get("/api/info?tab=t2")["savable"], true);
    std::thread::scope(|scope| {
        for x in [3, 8, 13, 18] {
            let s = &s;
            scope.spawn(move || {
                s.ok(
                    "/api/edit?tab=t2",
                    json!({"ops":[{"op":"add_circle","cx":x,"cy":2,"r":1}]}),
                );
            });
        }
    });
    let saved = s.ok("/api/save?tab=t2", json!({})).json();
    assert!(saved["dwg_diagnostics"].is_number());
    assert_eq!(fs::read(file.with_extension("bak")).unwrap(), original);
    let d = cad::load::load_drawing(&file, None).unwrap();
    assert_eq!(
        d.entities
            .iter()
            .filter(|e| matches!(e.kind, EntityKind::Circle { .. }))
            .count(),
        4
    );
    assert_eq!(open()["reloaded"], false);
}

#[test]
fn layout_edits_survive_viewport_changes_and_history() {
    let dir = scratch("viewport");
    let s = Server::start(&dir, false, false);
    s.edit(layouts());
    let viewport = || {
        s.get("/api/info")["layouts"]
            .as_array()
            .unwrap()
            .iter()
            .find(|l| l["name"] == "L")
            .unwrap()["viewports"][0]
            .clone()
    };
    let handle = viewport()["handle"].clone();
    s.edit(json!([{"op":"upsert_layer","name":"OFF"}]));
    s.ok("/api/edit?tab=t1&layout=L",json!({"ops":[
        {"op":"rename_layout","old_name":"L2","new_name":"Temp"},
        {"op":"delete_layout","name":"Temp"},
        {"op":"edit_viewport","layout":"L","handle":handle,"locked":true,"twist_deg":30,"scale":0.5,"clear_clip":true},
        {"op":"set_viewport_layers","layout":"L","handle":handle,"freeze":["OFF"]}
    ]}));
    let v = viewport();
    assert_eq!(v["frozen_layers"], json!(["OFF"]));
    assert_eq!(v["locked"], true);
    assert_eq!(v["scale"], 0.5);
    assert_eq!(v["non_rectangular"], false);
    s.ok("/api/edit/undo?tab=t1", json!({}));
    assert_eq!(viewport()["non_rectangular"], true);
    s.ok("/api/edit/redo?tab=t1", json!({}));
    assert_eq!(viewport(), v);
}

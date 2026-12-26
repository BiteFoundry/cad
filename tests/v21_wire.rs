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

use acadrust::{
    CadDocument, EntityType as E,
    entities::{Face3D, Insert},
    tables::BlockRecord,
    types::Vector3 as V,
};
use cad::model::Unit;
use cad::spatial::{Aabb, walk_all_leaves, walk_viewport};

fn scratch(name: &str) -> PathBuf {
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("v21-{name}-{stamp}"));
    fs::create_dir_all(&dir).unwrap();
    let mut edit = EditSession::new_blank(Unit::Millimeters);
    fs::write(dir.join("old.dxf"), edit.export_dxf_bytes().unwrap()).unwrap();
    cad::script::run_script(&mut edit, "LINE 0,0 100,0\n\nLINE 5000,5000 5100,5000\n\n").unwrap();
    fs::write(dir.join("plan.dxf"), edit.export_dxf_bytes().unwrap()).unwrap();
    dir
}

fn triangle() -> E {
    E::Face3D(Face3D::new(
        V::ZERO,
        V::new(4., 0., 0.),
        V::new(0., 3., 2.),
        V::new(0., 3., 2.),
    ))
}

fn mesh() -> Vec<u8> {
    let mut doc = CadDocument::new();
    doc.add_entity(triangle()).unwrap();
    EditSession::from_document(doc).export_dxf_bytes().unwrap()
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
        let file = root.join("plan.dxf");
        let runtime = Runtime::new().unwrap();
        let args = ServeArgs {
            file: Some(file),
            diff_old: diff.then(|| root.join("old.dxf")),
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

    fn rpc(&self, name: &str, args: Value, success: bool) -> Value {
        let result = self.ok("/mcp",json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":name,"arguments":args}})).json()["result"].take();
        assert_eq!(result["isError"], !success, "{result}");
        result["structuredContent"].clone()
    }
}

#[test]
fn nested_mesh_insert_bounds_selection_and_edit() {
    let mut doc = CadDocument::new();
    let mut b = BlockRecord::new("triangle");
    b.handle = doc.allocate_handle();
    let mut part = triangle();
    part.common_mut().owner_handle = b.handle;
    doc.block_records.add(b).unwrap();
    let child = doc.add_entity(part).unwrap().value();
    let mut insert = Insert::new("triangle", V::new(10., 20., 30.));
    insert.column_count = 2;
    insert.column_spacing = 100.;
    let owner = doc.add_entity(E::Insert(insert)).unwrap().value();
    let mut edit = EditSession::from_document(doc);
    let core = |e: EditSession| {
        cad::workspace::edited_tab_core(e, "nested.dxf".into(), None, false, &mut |_| None)
    };
    let tab = core(edit.clone());
    let d = &tab.drawing;
    assert_eq!(d.mesh3d.as_ref().unwrap().summary.triangle_count, 2);
    let bounds = Aabb::new(10., 20., 114., 23.);
    assert_eq!(d.entity_bboxes, [bounds]);
    assert_eq!(d.world_bbox, Some(bounds));
    let mut keys = vec![];
    walk_all_leaves(d, &mut |leaf| {
        assert!(leaf.entity.kind.logical().is_none());
        assert_eq!(leaf.entity.kind.type_name(), "3DFACE");
        assert_eq!(leaf.key.handle, child);
        keys.push(leaf.key.instance_path);
    });
    assert_eq!(keys, [vec![(owner, 0, 0)], vec![(owner, 1, 0)]]);
    let near = Aabb::new(111., 19., 113., 21.);
    let mut hits = vec![];
    walk_viewport(d, near, 0., &mut |leaf| {
        hits.push(cad::edit::edit_pick_handle(&leaf))
    });
    assert_eq!(hits, [owner]);
    let picked = cad::workspace::pick_entity(
        &tab,
        cad::spatial::Point::new(112., 20.),
        0.1,
        near,
        &serde_json::from_value(json!({})).unwrap(),
        None,
    )
    .unwrap();
    assert_eq!(picked["handle"], format!("{child:X}"));
    assert_eq!(picked["edit_handle"], format!("{owner:X}"));
    assert_eq!(cad::edit::select_box(d, near, true, None), [owner]);
    assert_eq!(
        cad::edit::select_box(d, bounds.expand(1.), false, None),
        [owner]
    );
    assert!(cad::edit::select_box(d, near, false, None).is_empty());
    edit.apply_batch(&[cad::edit::EditOp::Move {
        handles: vec![format!("{owner:X}")],
        dx: 10.,
        dy: 0.,
    }])
    .unwrap();
    assert_eq!(core(edit).drawing.world_bbox.unwrap().min_x, 20.);
}

#[test]
fn mesh_http_cli_and_mcp_share_stl() {
    let dir = scratch("mesh");
    fs::write(dir.join("plan.dxf"), mesh()).unwrap();
    let s = Server::start(&dir, false);
    let summary = s.get("/api/info?tab=t1")["mesh3d"].take();
    assert_eq!(summary["triangle_count"], 1);
    let envelope = s.send("GET", "/api/mesh3d?tab=t1", &[], &[]);
    assert_eq!(envelope.headers["content-type"], "application/octet-stream");
    let n = u32::from_le_bytes(envelope.body[..4].try_into().unwrap()) as usize;
    let meta: Value = serde_json::from_slice(&envelope.body[4..4 + n]).unwrap();
    assert_eq!(meta["parts"].as_array().unwrap().len(), 1);
    let stl = s.ok("/api/export?kind=mesh_stl&tab=t1", json!({}));
    assert_eq!(stl.headers["content-type"], "model/stl");
    assert_eq!(stl.body.len(), 134);
    assert_eq!(stl.body, envelope.body[4 + n..]);
    assert_eq!(
        s.rpc("cad_info", json!({"file":"plan.dxf"}), true)["mesh3d"],
        summary
    );
    s.rpc(
        "cad_export",
        json!({"file":"plan.dxf","kind":"stl","output":"mcp.stl"}),
        true,
    );
    assert_eq!(fs::read(dir.join("mcp.stl")).unwrap(), stl.body);
    assert_eq!(
        cli(
            &dir,
            &["mesh3d", "plan.dxf", "--out", "cli.stl", "--json"],
            true
        ),
        summary
    );
    assert_eq!(
        cli(&dir, &["info", "plan.dxf", "--json"], true)["mesh3d"],
        summary
    );
    assert_eq!(fs::read(dir.join("cli.stl")).unwrap(), stl.body);
}

fn cli(dir: &Path, args: &[&str], ok: bool) -> Value {
    let r = Command::new(env!("CARGO_BIN_EXE_cad"))
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap();
    assert_eq!(
        r.status.success(),
        ok,
        "{args:?} {}",
        String::from_utf8_lossy(&r.stderr)
    );
    if ok && !r.stdout.is_empty() {
        serde_json::from_slice(&r.stdout).unwrap()
    } else {
        Value::Null
    }
}

#[test]
fn diff_clouds_are_one_undoable_isolated_copy() {
    let dir = scratch("diff");
    let before = fs::read(dir.join("plan.dxf")).unwrap();
    let s = Server::start(&dir, true);
    let original = s.get("/api/info?tab=t1");
    let n = original["clusters"].as_array().unwrap().len();
    assert!(n >= 2);
    let copy = s
        .ok(
            "/api/diff-revclouds?tab=t1",
            json!({"color":"#FF0000","tag_prefix":"R"}),
        )
        .json();
    assert_eq!(copy["count"], n);
    assert_eq!(
        copy["edit"]["created_handles"].as_array().unwrap().len(),
        2 * n
    );
    assert_eq!(copy["edit"]["can_undo"], true);
    assert_eq!(copy["info"]["file"], "plan-revcloud.dxf");
    assert_eq!(copy["info"]["dirty"], true);
    assert_eq!(copy["info"]["savable"], false);
    assert_eq!(copy["workspace"]["tabs"][1]["uploaded"], true);
    assert_eq!(copy["tab_id"], "t2");
    assert_eq!(s.post("/api/save?tab=t2", json!({})).status, 400);
    assert_eq!(s.post("/api/diff-revclouds?tab=t2", json!({})).status, 400);
    assert_eq!(
        s.ok("/api/edit/undo?tab=t2", json!({})).json()["dirty"],
        false
    );
    assert_eq!(s.get("/api/info?tab=t1"), original);
    let args = [
        "diff",
        "old.dxf",
        "plan.dxf",
        "--revcloud-out",
        "marked.dxf",
        "--json",
    ];
    cli(&dir, &args, true);
    let marked = fs::read(dir.join("marked.dxf")).unwrap();
    let doc = EditSession::from_bytes("marked.dxf", &marked).unwrap();
    assert_eq!(doc.doc().model_space_entities().filter(|e|matches!(e,E::LwPolyline(p) if p.is_closed && p.vertices.iter().all(|v|v.bulge!=0.))).count(),n);
    cli(&dir, &args, false);
    assert_eq!(fs::read(dir.join("marked.dxf")).unwrap(), marked);
    assert_eq!(fs::read(dir.join("plan.dxf")).unwrap(), before);
}
fn pdf() -> Vec<u8> {
    use std::fmt::Write;
    let line = "10 10 m 82 10 l S";
    let objects = [
        "<< /Type /Catalog /Pages 2 0 R >>".into(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".into(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 100 100] /Resources << >> /Contents 4 0 R >>"
            .into(),
        format!("<< /Length {} >>\nstream\n{line}\nendstream", line.len()),
    ];
    let mut out = String::from("%PDF-1.7\n");
    let mut offsets = vec![];
    for (i, object) in objects.iter().enumerate() {
        offsets.push(out.len());
        writeln!(out, "{} 0 obj\n{object}\nendobj", i + 1).unwrap();
    }
    let xref = out.len();
    let size = objects.len() + 1;
    writeln!(out, "xref\n0 {size}\n0000000000 65535 f ").unwrap();
    for n in offsets {
        writeln!(out, "{n:010} 00000 n ").unwrap();
    }
    writeln!(
        out,
        "trailer\n<< /Size {size} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF"
    )
    .unwrap();
    out.into_bytes()
}

#[test]
fn pdf_multipart_scales_in_target_units_and_exports_from_cli_and_mcp() {
    let dir = scratch("pdf");
    let bytes = pdf();
    fs::write(dir.join("line.pdf"), &bytes).unwrap();
    let s = Server::start(&dir, false);
    let mut body=b"--page\r\nContent-Disposition: form-data; name=\"file\"; filename=\"line.pdf\"\r\nContent-Type: application/pdf\r\n\r\n".to_vec();
    body.extend(&bytes);
    body.extend(b"\r\n--page\r\nContent-Disposition: form-data; name=\"options\"\r\n\r\n{\"scale\":2}\r\n--page--\r\n");
    let import = |path| {
        let result = s.send(
            "POST",
            path,
            &[("Content-Type", "multipart/form-data; boundary=page")],
            &body,
        );
        assert_eq!(result.status, 200, "{}", result.json());
        result.json()
    };
    let fresh = import("/api/import-pdf");
    assert_eq!(fresh["tab_id"], "t2");
    assert_eq!(fresh["info"]["file"], "line.dxf");
    assert_eq!(fresh["info"]["unit"], "mm");
    assert_eq!(fresh["info"]["savable"], false);
    assert_eq!(fresh["summary"]["lines"], 1);
    let length = |v: &Value| {
        v["edit"]["bbox"]["max_x"].as_f64().unwrap() - v["edit"]["bbox"]["min_x"].as_f64().unwrap()
    };
    assert!((length(&fresh) - 50.8).abs() < 1e-6);
    s.ok("/api/tabs/t1/unit", json!({"unit":"in"}));
    let issued = import("/api/import-pdf?tab=t1");
    assert_eq!(issued["tab_id"], "t1");
    assert_eq!(issued["info"]["unit"], "in");
    assert!((length(&issued) - 2.).abs() < 1e-6);
    assert_eq!(
        s.ok("/api/edit/undo?tab=t1", json!({})).json()["dirty"],
        false
    );
    let args = [
        "import-pdf",
        "line.pdf",
        "--pages",
        "1",
        "--scale",
        "2",
        "--layer-prefix",
        "PDF_",
        "--no-text",
        "--no-fills",
        "--out",
        "line.dwg",
        "--json",
    ];
    assert_eq!(cli(&dir, &args, true)["lines"], 1);
    cli(&dir, &args, false);
    assert_eq!(
        EditSession::open(&dir.join("line.dwg"))
            .unwrap()
            .doc()
            .model_space_entities()
            .count(),
        1
    );
    let args = json!({"in_file":"line.pdf","out_file":"imported.dxf","options":{"scale":2}});
    assert_eq!(s.rpc("cad_import_pdf", args.clone(), true)["lines"], 1);
    s.rpc("cad_import_pdf", args, false);
    s.rpc(
        "cad_import_pdf",
        json!({"in_file":"line.pdf","out_file":"../outside.dxf"}),
        false,
    );
}

#[test]
fn scripts_and_clouds_preserve_undo_and_refuse_overwrite() {
    let dir = scratch("script");
    let s = Server::start(&dir, false);
    assert_eq!(s.send("GET", "/api/mesh3d?tab=t1", &[], &[]).status, 400);
    assert_eq!(
        s.post("/api/export?tab=t1&kind=mesh_stl", json!({})).status,
        400
    );
    let path = "/api/script?tab=t1";
    let cloud = "REVCLOUD 0,0 10,0 10,10 0,10 C";
    let made = s.ok(path, json!({"script":cloud})).json();
    assert_eq!(made["edit"]["can_undo"], true);
    assert_eq!(made["report"]["ops_applied"], 1);
    s.ok("/api/edit/undo?tab=t1", json!({}));
    let no_op = s.ok(path, json!({"script":"ZOOM E"})).json();
    assert!(no_op["edit"].is_null());
    assert_eq!(no_op["info"]["dirty"], false);
    let bad = s.post(path, json!({"script":"POINT 2,2\nREVCLOUD 0,0 1,1"}));
    assert_eq!(bad.status, 400);
    assert!(String::from_utf8_lossy(&bad.body).contains("line 2"));
    assert_eq!(
        s.ok("/api/edit/redo?tab=t1", json!({})).json()["dirty"],
        true
    );
    fs::write(dir.join("cloud.scr"), cloud).unwrap();
    let args = [
        "script",
        "cloud.scr",
        "--in",
        "plan.dxf",
        "--out",
        "clouds.dxf",
        "--json",
    ];
    assert_eq!(cli(&dir, &args, true)["ops_applied"], 1);
    cli(&dir, &args, false);
    let args = json!({"script_file":"cloud.scr","in_file":"plan.dxf","out_file":"clouds.dwg"});
    assert_eq!(s.rpc("cad_script", args.clone(), true)["ops_applied"], 1);
    s.rpc("cad_script", args, false);
    s.rpc(
        "cad_script",
        json!({"script":cloud,"out_file":"../escape.dxf"}),
        false,
    );
    s.rpc(
        "cad_script",
        json!({"script":cloud,"out_file":"blank.dxf","unit":"ft"}),
        true,
    );
    assert_eq!(
        EditSession::open(&dir.join("blank.dxf"))
            .unwrap()
            .doc()
            .header
            .insertion_units,
        2
    );
    let op = json!({"op":"add_revcloud","layer":"REV","points":[[0,0],[10,0],[10,10]],"color":"#FF0000","arc_length":3,"bulge":0.4,"tag":"R1","text_height":2});
    let made = s.rpc(
        "cad_edit",
        json!({"file":"old.dxf","operations":[op],"output":"tag.dxf"}),
        true,
    );
    assert_eq!(made["created_handles"].as_array().unwrap().len(), 2);
    let edit = EditSession::open(&dir.join("tag.dxf")).unwrap();
    let mut it = edit.doc().model_space_entities();
    let E::LwPolyline(cloud) = it.next().unwrap() else {
        panic!()
    };
    assert!(cloud.is_closed && cloud.vertices.iter().all(|v| v.bulge == 0.4));
    let E::Text(tag) = it.next().unwrap() else {
        panic!()
    };
    assert_eq!(tag.value, "R1");
    assert_eq!(tag.height, 2.);
    assert_eq!(tag.common.color, cloud.common.color);
    assert_eq!(tag.common.layer, "REV");
}

#[test]
fn profiles_override_rules_and_recompute_the_workbook() {
    use bitefoundry_xlsx::{CellValue, XlsxWorkbook};
    let dir = scratch("lint");
    let s = Server::start(&dir, false);
    let op = json!({"op":"add_text","layer":"NOT_AIA","x":0,"y":0,"height":1,"text":"Tiny"});
    s.ok("/api/edit?tab=t1", json!({"ops":[op]}));
    let lint = s.get("/api/lint?tab=t1&profile=compliance");
    assert_eq!(lint["by_rule"]["text-height"], 1);
    assert!(s.get("/api/lint?tab=t1&profile=default")["by_rule"]["text-height"].is_null());
    assert_eq!(
        s.send("GET", "/api/lint?profile=bogus", &[], &[]).status,
        400
    );
    let for_profile = s.ok(
        "/api/export?tab=t1&kind=lint_xlsx",
        json!({"profile":"compliance"}),
    );
    let path = dir.join("lint.xlsx");
    fs::write(&path, for_profile.body).unwrap();
    let workbook = XlsxWorkbook::open(&path).unwrap();
    assert!(
        workbook
            .read_sheet("Findings")
            .unwrap()
            .cells
            .values()
            .any(|c| matches!(&c.value,CellValue::Text(t) if t=="text-height"))
    );
    let edited = s.ok("/api/export?tab=t1&kind=modified_dxf", json!({}));
    fs::write(dir.join("text.dxf"), edited.body).unwrap();
    let rules = json!({"profile":"default","forbidden_layers":["NOT_AIA"]});
    fs::write(dir.join("rules.json"), rules.to_string()).unwrap();
    let args = [
        "lint",
        "text.dxf",
        "--rules",
        "rules.json",
        "--profile",
        "compliance",
        "--json",
    ];
    let report = cli(&dir, &args, true);
    assert_eq!(report["by_rule"]["text-height"], 1);
    assert_eq!(report["by_rule"]["layer-name"], 1);
    for source in [rules, json!("rules.json")] {
        assert_eq!(
            s.rpc(
                "cad_lint",
                json!({"file":"text.dxf","rules":source,"profile":"compliance"}),
                true
            )["by_rule"],
            report["by_rule"]
        );
    }
}

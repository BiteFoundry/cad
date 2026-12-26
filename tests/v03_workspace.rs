//! v0.3 workspace regressions for `cad serve`: an empty start, a served folder, browser uploads,
//! tabs, sidecar ownership, the twelve exports, and measured picks. Every request goes over real
//! loopback TCP.

use std::collections::BTreeMap;
use std::fs;
use std::io::{Cursor, Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::thread;

use bitefoundry_xlsx::{CellValue, XlsxWorkbook};
use cad::serve::{ServeArgs, start_test_server};
use image::{DynamicImage, ImageFormat, Rgb, RgbImage};
use serde_json::{Value, json};
use tokio::runtime::Runtime;

const SHEETS: &str = "fixtures/local/demo-sheets";
const GROUND: &str = "fixtures/open/contoso-cc0/Ground.dwg";
const LEVEL_2: &str = "fixtures/open/contoso-cc0/Level_2.dwg";
const MULTI_SHEET: &str = "fixtures/local/demo-multi-sheet.dxf";
const SCHEDULES: &str = "fixtures/local/demo-schedule-table.dxf";
/// Part of every path below the directory that keeps the uploads of a server run.
const SESSION_DIR: &str = "cad-session";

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
        String::from_utf8_lossy(&self.body).into_owned()
    }
}

/// One multipart field: its name, the file name of a file field, and its content.
type Part<'a> = (&'a str, Option<&'a str>, &'a [u8]);

fn serve_args(file: Option<&Path>, diff_old: Option<&Path>) -> ServeArgs {
    ServeArgs {
        file: file.map(Path::to_path_buf),
        diff_old: diff_old.map(Path::to_path_buf),
        input_unit: None,
        port: 0,
        open: false,
        root: Path::new(env!("CARGO_TARGET_TMPDIR")).to_path_buf(),
        mcp_allow_write: false,
    }
}

impl Server {
    fn start(file: Option<&Path>, diff_old: Option<&Path>) -> Self {
        let runtime = Runtime::new().unwrap();
        let args = serve_args(file, diff_old);
        let (addr, token, _task) = runtime.block_on(start_test_server(args)).unwrap();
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

    fn get(&self, path: &str) -> Reply {
        self.send("GET", path, &[], b"")
    }

    fn post(&self, path: &str) -> Reply {
        self.send("POST", path, &[], b"")
    }

    fn multipart(&self, path: &str, parts: &[Part]) -> Reply {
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
        let content_type = ("Content-Type", "multipart/form-data; boundary=XX");
        self.send("POST", path, &[content_type], &body)
    }

    fn open(&self, parts: &[Part]) -> Reply {
        self.multipart("/api/open", parts)
    }

    /// Open a drawing of the open folder, returning the reply and the id of its tab.
    fn folder_open(&self, file: &str) -> (Reply, String) {
        let headers = [("Content-Type", "application/json")];
        let body = json!({ "file": file }).to_string();
        let reply = self.send("POST", "/api/folder/open", &headers, body.as_bytes());
        let id = reply.json()["tab_id"]
            .as_str()
            .unwrap_or_default()
            .to_owned();
        (reply, id)
    }

    fn put_markup(&self, tab: &str, condition: (&str, &str), markup: &Value) -> Reply {
        let headers = [("Content-Type", "application/json"), condition];
        let path = format!("/api/markup?tab={tab}");
        self.send("PUT", &path, &headers, markup.to_string().as_bytes())
    }

    fn upload_photo(&self, tab: &str) -> Reply {
        let mut png = Cursor::new(Vec::new());
        DynamicImage::from(RgbImage::from_pixel(8, 6, Rgb([200, 30, 30])))
            .write_to(&mut png, ImageFormat::Png)
            .unwrap();
        let parts: [Part; 2] = [
            ("defect_id", None, b"def_1"),
            ("file", Some("a.png"), png.get_ref()),
        ];
        self.multipart(&format!("/api/photos?tab={tab}"), &parts)
    }

    fn tab_ids(&self) -> Vec<String> {
        let workspace = self.get("/api/workspace").json();
        let tabs = workspace["tabs"].as_array().unwrap().iter();
        tabs.map(|tab| tab["id"].as_str().unwrap().to_owned())
            .collect()
    }
}

fn fresh_dir(test: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("v03_{test}"));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

/// A DXF in millimeters from `<code> <value>` lines.
fn dxf(entities: &str) -> Vec<u8> {
    dxf_sections(&format!("0 SECTION\n2 ENTITIES\n{entities}\n0 ENDSEC"))
}

/// A DXF in millimeters of the `sections`, written as `<code> <value>` lines.
fn dxf_sections(sections: &str) -> Vec<u8> {
    let body = format!(
        "0 SECTION\n2 HEADER\n9 $ACADVER\n1 AC1015\n9 $INSUNITS\n70 4\n0 ENDSEC
        {sections}\n0 EOF"
    );
    let mut dxf = String::new();
    for line in body.lines().map(str::trim).filter(|l| !l.is_empty()) {
        let (code, value) = line.split_once(' ').unwrap();
        dxf.push_str(&format!("{code}\n{value}\n"));
    }
    dxf.into_bytes()
}

/// The Model Space entities `model` with the Paper Space layout `Sheet`: a viewport on `VP` over
/// the paper from (30, 30) to (70, 70) that shows the model point `(x, y)` at
/// `(25 + x / 2, 50 + y / 2)`, and the sheet's own line 52 from (40, 50) to (60, 50) on `SHEET`.
fn sheet_dxf(model: &str) -> Vec<u8> {
    dxf_sections(&format!(
        "0 SECTION\n2 TABLES\n0 TABLE\n2 BLOCK_RECORD\n5 1\n70 2
        0 BLOCK_RECORD\n5 1F\n2 *Model_Space\n340 22
        0 BLOCK_RECORD\n5 1B\n2 *Paper_Space\n340 1E
        0 ENDTAB\n0 ENDSEC
        0 SECTION\n2 BLOCKS
        0 BLOCK\n8 0\n2 *Model_Space\n70 0\n10 0\n20 0\n0 ENDBLK\n8 0
        0 BLOCK\n8 0\n2 *Paper_Space\n70 0\n10 0\n20 0\n0 ENDBLK\n8 0
        0 ENDSEC
        0 SECTION\n2 ENTITIES\n{model}
        0 VIEWPORT\n5 51\n67 1\n8 VP\n10 50\n20 50\n40 40\n41 40\n68 2\n69 2\n12 50\n22 0\n45 80
        0 LINE\n5 52\n67 1\n8 SHEET\n10 40\n20 50\n11 60\n21 50
        0 ENDSEC
        0 SECTION\n2 OBJECTS
        0 LAYOUT\n5 1E\n330 0\n100 AcDbPlotSettings\n1 page\n100 AcDbLayout\n1 Sheet\n71 1\n330 1B
        0 LAYOUT\n5 22\n330 0\n100 AcDbPlotSettings\n1 page\n100 AcDbLayout\n1 Model\n330 1F
        0 ENDSEC"
    ))
}

/// Horizontal lines from x = 0 to 100 on `WALL`, one per y, and the note `SLAB D13`.
fn lines_dxf(ys: &[u32]) -> Vec<u8> {
    let mut entities = String::from("0 TEXT\n5 F0\n8 NOTE\n10 5\n20 5\n40 2.5\n1 SLAB D13");
    for y in ys {
        let handle = 0xA0 + y;
        entities += &format!("\n0 LINE\n5 {handle:X}\n8 WALL\n10 0\n20 {y}\n11 100\n21 {y}");
    }
    dxf(&entities)
}

fn markup(drawing_file: &str, photo_path: Option<&str>) -> Value {
    json!({
        "schema_version": 1,
        "drawing_file": drawing_file,
        "unit": "millimeters",
        "defects": [{
            "id": "def_1",
            "code": "C-01",
            "kind": "C",
            "geometry": "line",
            "points": [[10.0, 0.0], [90.0, 0.0]],
            "width_mm": 0.3,
            "length_m": 0.08,
            "area_m2": null,
            "count_ea": null,
            "member": "교각 P1",
            "memo": "균열",
            "photo_path": photo_path,
            "inspector": "점검자",
            "updated_at": "2026-12-24T10:00:00+09:00",
        }],
    })
}

/// The text cells of every sheet of a downloaded workbook.
fn workbook_texts(test: &str, xlsx: &[u8]) -> Vec<String> {
    assert!(xlsx.starts_with(b"PK\x03\x04"));
    let path = fresh_dir(test).join("export.xlsx");
    fs::write(&path, xlsx).unwrap();
    let workbook = XlsxWorkbook::open(&path).unwrap();
    let mut texts = Vec::new();
    for name in workbook.sheet_names() {
        let sheet = workbook.read_sheet(name).unwrap();
        texts.extend(sheet.cells.values().filter_map(|cell| match &cell.value {
            CellValue::Text(text) => Some(text.clone()),
            _ => None,
        }));
    }
    texts
}

/// Nothing a client receives may say where the session keeps an upload.
fn assert_no_session_path(what: &str, body: &[u8]) {
    let utf16: Vec<u8> = SESSION_DIR
        .encode_utf16()
        .flat_map(u16::to_be_bytes)
        .collect();
    for needle in [SESSION_DIR.as_bytes(), &utf16[..]] {
        let leaks = body.windows(needle.len()).any(|window| window == needle);
        assert!(!leaks, "{what} names the session directory");
    }
}

/// Photo, markup, and inspection report of one uploaded tab, as the page sends them.
fn mark_up_and_report(server: &Server, tab: &str, drawing_file: &str) {
    let empty = server.get(&format!("/api/markup?tab={tab}")).json();
    assert!(empty["etag"].is_null(), "{tab}");
    assert_eq!(empty["file"]["drawing_file"], drawing_file);

    let photo = server.upload_photo(tab);
    assert_eq!(photo.status, 200, "{}", photo.text());
    let photo_path = photo.json()["photo_path"].as_str().unwrap().to_owned();
    let (photos_dir, name) = photo_path.split_once('/').unwrap();
    assert!(photos_dir.ends_with(".cad-photos"));
    let served = server.get(&format!("/api/photos/{name}?tab={tab}"));
    assert_eq!(served.status, 200);
    assert_eq!(served.headers["content-type"], "image/jpeg");

    let file = markup(drawing_file, Some(&photo_path));
    let saved = server.put_markup(tab, ("If-None-Match", "*"), &file);
    assert_eq!(saved.status, 200, "{}", saved.text());
    let loaded = server.get(&format!("/api/markup?tab={tab}")).json();
    assert_eq!(loaded["etag"], saved.json()["etag"]);
    assert_eq!(loaded["file"], file);

    let report = server.post(&format!("/api/export?kind=report_pdf&tab={tab}"));
    assert_eq!(report.status, 200, "{}", report.text());
    assert!(report.body.starts_with(b"%PDF-"));
    assert_no_session_path("the inspection report", &report.body);
}

#[test]
fn an_empty_workspace_has_no_tab_and_still_answers_for_the_folder() {
    let server = Server::start(None, None);
    let workspace = server.get("/api/workspace");
    assert_eq!(workspace.status, 200);
    assert_eq!(workspace.json(), json!({ "tabs": [], "folder": null }));

    for path in [
        "/api/info",
        "/api/info?tab=t1",
        "/api/markup",
        "/api/attrs",
        "/api/grep?q=a",
        "/api/pick?x=0&y=0&tol=1",
        "/api/photos/a.jpg",
    ] {
        assert_eq!(server.get(path).status, 404, "{path}");
    }
    for path in ["/api/export?kind=takeoff_xlsx", "/api/report?format=pdf"] {
        assert_eq!(server.post(path).status, 404, "{path}");
    }

    let attrs = server.get("/api/attrs?scope=folder");
    assert_eq!(attrs.status, 200);
    let no_attrs = json!({ "files_scanned": 0, "sheets": [], "errors": [] });
    assert_eq!(attrs.json(), no_attrs);
    let grep = server.get("/api/grep?q=a&scope=folder");
    assert_eq!(grep.status, 200);
    let nothing = json!({ "query": "a", "files_scanned": 0, "matches": [], "errors": [] });
    assert_eq!(grep.json(), nothing);
    let xlsx = server.post("/api/export?kind=attrs_xlsx&scope=folder");
    assert_eq!(xlsx.status, 200);
    assert!(xlsx.body.starts_with(b"PK\x03\x04"));
}

#[test]
fn a_served_folder_answers_attributes_and_search_and_opens_its_drawings() {
    let dir = fresh_dir("folder");
    fs::create_dir_all(dir.join("sub")).unwrap();
    fs::copy(format!("{SHEETS}/A-101_1F.dxf"), dir.join("A-101.dxf")).unwrap();
    fs::copy(format!("{SHEETS}/A-102_2F.dxf"), dir.join("sub/A-102.dxf")).unwrap();
    fs::write(dir.join("broken.dwg"), "not a drawing").unwrap();
    fs::write(dir.join("notes.txt"), "memo").unwrap();

    // --diff compares two drawings, so it cannot go with a folder.
    let with_diff = serve_args(Some(&dir), Some(&dir.join("A-101.dxf")));
    let refused = Runtime::new()
        .unwrap()
        .block_on(start_test_server(with_diff));
    assert!(refused.unwrap_err().to_string().contains("folder"));

    let server = Server::start(Some(&dir), None);
    let folder = json!({
        "label": "v03_folder",
        "uploaded": false,
        "has_attrs": true,
        "files": ["A-101.dxf", "broken.dwg", "sub/A-102.dxf"],
    });
    let workspace = server.get("/api/workspace").json();
    assert_eq!(workspace, json!({ "tabs": [], "folder": folder }));

    // With no tab open the folder is the only scope there is.
    let attrs = server.get("/api/attrs?scope=folder").json();
    assert_eq!(attrs["files_scanned"], 3);
    assert_eq!(attrs["sheets"].as_array().unwrap().len(), 1);
    let sheet = &attrs["sheets"][0];
    assert_eq!(sheet["block_name"], "TITLE_BLOCK");
    let rows = sheet["rows"].as_array().unwrap();
    let cell = |key: &str| rows.iter().map(|row| row[key].clone()).collect::<Vec<_>>();
    assert_eq!(cell("file"), ["A-101.dxf", "sub/A-102.dxf"]);
    assert_eq!(cell("layout"), ["A1-101", "A1-102"]);
    assert_eq!(rows[1]["values"]["DWG_NO"], "A-102");
    assert_eq!(attrs["errors"].as_array().unwrap().len(), 1);
    assert_eq!(attrs["errors"][0]["file"], "broken.dwg");
    assert_eq!(server.get("/api/attrs").status, 404);

    let grep = server.get("/api/grep?q=d13%40&scope=folder").json();
    assert_eq!(grep["query"], "d13@");
    assert_eq!(grep["files_scanned"], 3);
    assert_eq!(grep["errors"], attrs["errors"]);
    let found = grep["matches"].as_array().unwrap();
    let texts: Vec<_> = found.iter().map(|m| (&m["file"], &m["text"])).collect();
    let d13 = [
        (&json!("A-101.dxf"), &json!("SLAB: D13@200")),
        (&json!("sub/A-102.dxf"), &json!("SLAB: D13@150")),
    ];
    assert_eq!(texts, d13);
    assert_eq!(found[0]["layout"], "Model");
    assert_eq!(
        (&found[0]["x"], &found[0]["y"]),
        (&json!(500.0), &json!(1800.0))
    );
    let title = server.get("/api/grep?q=office&scope=folder").json();
    assert_eq!(title["matches"][0]["layout"], "A1-102");
    for path in [
        "/api/grep?scope=folder",
        "/api/grep?q=&scope=folder",
        "/api/grep?q=",
    ] {
        assert_eq!(server.get(path).status, 400, "{path}");
    }
    let xlsx = server.post("/api/export?kind=attrs_xlsx&scope=folder");
    assert_eq!(xlsx.status, 200);
    let cells = workbook_texts("folder_xlsx", &xlsx.body);
    assert!(cells.contains(&"sub/A-102.dxf".to_owned()) && cells.contains(&"REV.B".to_owned()));

    // A double click sends the request twice at once, and still opens one tab.
    let (first, second) = thread::scope(|scope| {
        let open = || server.folder_open("sub/A-102.dxf");
        let (first, second) = (scope.spawn(open), scope.spawn(open));
        (first.join().unwrap(), second.join().unwrap())
    });
    assert_eq!((first.0.status, second.0.status), (200, 200));
    assert_eq!(first.1, second.1);
    let (again, tab) = server.folder_open("sub/A-102.dxf");
    assert_eq!(tab, first.1);
    let open_tab = json!({
        "id": tab,
        "file": "A-102.dxf",
        "old_file": null,
        "diff_mode": false,
        "uploaded": false,
    });
    assert_eq!(again.json()["workspace"]["tabs"], json!([open_tab]));

    let outside = dir.join("A-101.dxf").display().to_string();
    for file in [
        "notes.txt",
        "../v03_folder/A-101.dxf",
        "sub/../A-101.dxf",
        &outside,
    ] {
        assert_eq!(server.folder_open(file).0.status, 404, "{file}");
    }
    assert_eq!(server.folder_open("broken.dwg").0.status, 400);
    assert_eq!(server.tab_ids(), [tab.as_str()]);

    let info = server.get(&format!("/api/info?tab={tab}")).json();
    assert_eq!(
        (&info["file"], &info["tab_id"]),
        (&json!("A-102.dxf"), &json!(tab))
    );
    assert_eq!(info["uploaded"], false);
    let own = server.get(&format!("/api/attrs?tab={tab}")).json();
    assert_eq!(own["files_scanned"], 1);
    assert_eq!(own["sheets"][0]["rows"][0]["file"], "A-102.dxf");
    let own = server
        .get(&format!("/api/grep?q=SLAB&scope=tab&tab={tab}"))
        .json();
    assert_eq!(own["files_scanned"], 1);
    assert_eq!(own["matches"][0]["text"], "SLAB: D13@150");
    assert_eq!(own["matches"].as_array().unwrap().len(), 1);
}

#[test]
fn uploads_open_tabs_that_can_be_swapped_and_closed() {
    let server = Server::start(None, None);
    let plan = lines_dxf(&[0]);
    let opened = server.open(&[("file", Some("rev2/평면도 1층.dxf"), &plan)]);
    assert_eq!(opened.status, 200, "{}", opened.text());
    let opened = opened.json();
    assert_eq!(opened["opened_tab"], "t1");
    let single = json!({
        "id": "t1",
        "file": "평면도 1층.dxf",
        "old_file": null,
        "diff_mode": false,
        "uploaded": true,
    });
    assert_eq!(
        opened["workspace"],
        json!({ "tabs": [single], "folder": null })
    );
    let info = server.get("/api/info?tab=t1").json();
    assert_eq!(info["file"], "평면도 1층.dxf");
    assert_eq!(info["takeoff"]["file"], "평면도 1층.dxf");
    assert_eq!(
        (&info["tab_id"], &info["uploaded"]),
        (&json!("t1"), &json!(true))
    );
    // The first tab also answers a client that names none.
    assert_eq!(server.get("/api/info").json(), info);
    mark_up_and_report(&server, "t1", "평면도 1층.dxf");

    for refused in [
        server.open(&[("file", Some("notes.txt"), b"memo")]),
        server.open(&[("file", Some("plan.dwg.bak"), &plan)]),
        server.open(&[("file", Some("broken.dwg"), b"not a drawing")]),
        server.open(&[("old", Some("plan.dxf"), &plan)]),
        server.open(&[("mode", None, b"folder")]),
        server.open(&[]),
    ] {
        assert_eq!(refused.status, 400, "{}", refused.text());
        assert_no_session_path("a refused upload", &refused.body);
    }
    assert_eq!(server.tab_ids(), ["t1"]);

    // Two revisions of one drawing keep their file name.
    let (old, new) = (fs::read(LEVEL_2).unwrap(), fs::read(GROUND).unwrap());
    let compared = server.open(&[
        ("old", Some("plan.dwg"), &old),
        ("new", Some("plan.dwg"), &new),
    ]);
    assert_eq!(compared.status, 200, "{}", compared.text());
    assert_eq!(compared.json()["opened_tab"], "t2");
    let diff_tab = |id: &str| {
        json!({
            "id": id,
            "file": "plan.dwg",
            "old_file": "plan.dwg",
            "diff_mode": true,
            "uploaded": true,
        })
    };
    assert_eq!(compared.json()["workspace"]["tabs"][1], diff_tab("t2"));
    let before = server.get("/api/info?tab=t2").json();
    assert_eq!(before["diff_mode"], true);
    assert_eq!(
        (&before["file"], &before["old_file"]),
        (&json!("plan.dwg"), &json!("plan.dwg"))
    );
    let (added, removed) = (
        &before["diff_summary"]["added"],
        &before["diff_summary"]["removed"],
    );
    assert_ne!(added, removed);

    let xlsx = server.post("/api/export?kind=diff_xlsx&tab=t2");
    assert_eq!(xlsx.status, 200, "{}", xlsx.text());
    let cells = workbook_texts("upload_diff_xlsx", &xlsx.body);
    assert!(cells.contains(&"plan.dwg".to_owned()));
    assert!(
        cells.iter().all(|cell| !cell.contains(SESSION_DIR)),
        "{cells:?}"
    );
    let pdf = server.post("/api/export?kind=diff_pdf&tab=t2");
    assert_eq!(pdf.status, 200, "{}", pdf.text());
    assert_no_session_path("the comparison PDF", &pdf.body);
    for path in [
        "/api/workspace",
        "/api/info?tab=t2",
        "/api/attrs?tab=t2",
        "/api/grep?q=a&tab=t2",
    ] {
        assert_no_session_path(path, &server.get(path).body);
    }

    assert_eq!(server.post("/api/tabs/t1/swap").status, 400);
    assert_eq!(server.post("/api/tabs/t9/swap").status, 404);
    let swapped = server.post("/api/tabs/t2/swap");
    assert_eq!(swapped.status, 200, "{}", swapped.text());
    let swapped = swapped.json();
    assert_eq!(swapped["tab_id"], "t3");
    assert_eq!(
        swapped["workspace"]["tabs"],
        json!([single, diff_tab("t3")])
    );
    assert_eq!(server.get("/api/info?tab=t2").status, 404);
    let after = server.get("/api/info?tab=t3").json();
    assert_eq!(&after["diff_summary"]["added"], removed);
    assert_eq!(&after["diff_summary"]["removed"], added);

    let closed = server.send("DELETE", "/api/tabs/t1", &[], b"");
    assert_eq!(closed.status, 200);
    assert_eq!(closed.json()["workspace"]["tabs"], json!([diff_tab("t3")]));
    assert_eq!(server.send("DELETE", "/api/tabs/t1", &[], b"").status, 404);
    assert_eq!(server.get("/api/info?tab=t1").status, 404);
    assert_eq!(server.tab_ids(), ["t3"]);
}

#[test]
fn a_tab_is_read_again_in_another_unit_under_the_same_id() {
    let server = Server::start(None, None);
    let (old, new) = (lines_dxf(&[0, 40]), lines_dxf(&[0, 90]));
    server.open(&[("file", Some("plan.dxf"), &new)]);
    server.open(&[
        ("old", Some("old.dxf"), &old),
        ("new", Some("plan.dxf"), &new),
    ]);
    let set_unit = |tab: &str, body: &str| {
        let headers = [("Content-Type", "application/json")];
        let path = format!("/api/tabs/{tab}/unit");
        server.send("POST", &path, &headers, body.as_bytes())
    };
    let before = server.get("/api/info?tab=t1").json();
    assert_eq!(
        (&before["unit"], &before["unit_to_m"]),
        (&json!("mm"), &json!(0.001))
    );
    assert_eq!(
        (&before["has_attrs"], &before["paper_space_only"]),
        (&json!(false), &json!(false))
    );
    mark_up_and_report(&server, "t1", "plan.dxf");

    let reply = set_unit("t1", r#"{"unit":"m"}"#);
    assert_eq!(reply.status, 200, "{}", reply.text());
    assert_no_session_path("the info of the tab", &reply.body);
    let info = reply.json();
    assert_eq!(
        (&info["unit"], &info["unit_to_m"]),
        (&json!("m"), &json!(1.0))
    );
    assert_eq!(
        (&info["tab_id"], &info["uploaded"]),
        (&json!("t1"), &json!(true))
    );
    assert_eq!(info["takeoff"]["out_unit"], "meters");
    assert_eq!(
        info["takeoff"]["total_length"],
        before["takeoff"]["total_length"]
    );
    assert_eq!(server.get("/api/info?tab=t1").json(), info);
    assert_eq!(server.tab_ids(), ["t1", "t2"]);
    // The tab still has the markup that was saved before.
    let kept = server.get("/api/markup?tab=t1").json();
    assert_eq!(kept["file"]["defects"][0]["code"], "C-01");

    // Both revisions of a Diff tab are read in the unit, and a swap keeps it.
    let info = set_unit("t2", r#"{"unit":"in"}"#).json();
    assert_eq!(
        (&info["unit"], &info["diff_mode"]),
        (&json!("in"), &json!(true))
    );
    assert_eq!(info["diff_summary"]["added"], 1);
    let swapped = server.post("/api/tabs/t2/swap").json();
    assert_eq!(swapped["tab_id"], "t3");
    let after = server.get("/api/info?tab=t3").json();
    assert_eq!(
        (&after["unit"], &after["file"]),
        (&json!("in"), &json!("old.dxf"))
    );

    for refused in [r#"{"unit":"furlong"}"#, r#"{"unit":7}"#, "{}"] {
        assert_eq!(set_unit("t1", refused).status, 400, "{refused}");
    }
    assert_eq!(set_unit("t9", r#"{"unit":"m"}"#).status, 404);
    // A refused unit leaves the tab as it was.
    assert_eq!(server.get("/api/info?tab=t1").json()["unit"], "m");
}

#[test]
fn an_uploaded_folder_keeps_each_drawing_and_its_markup_apart() {
    let server = Server::start(None, None);
    let (plan, dwg) = (lines_dxf(&[0, 10]), fs::read(LEVEL_2).unwrap());
    let uploaded = server.open(&[
        ("mode", None, b"folder"),
        ("folder_name", None, "현장".as_bytes()),
        ("paths", None, b"site/A/plan.dwg"),
        ("files", Some("plan.dwg"), &dwg),
        ("paths", None, br"site\A\plan.dxf"),
        ("files", Some("plan.dxf"), &plan),
        ("paths", None, b"site/notes.txt"),
        ("files", Some("notes.txt"), b"memo"),
        ("paths", None, b"../../etc/./up.dxf"),
        ("files", Some("up.dxf"), &plan),
        ("paths", None, br"C:\Users\me\drive.dxf"),
        ("files", Some("drive.dxf"), &plan),
        ("paths", None, b"/site/A/plan.dxf"),
        ("files", Some("plan.dxf"), &plan),
        ("paths", None, b"site/broken.dwg"),
        ("files", Some("broken.dwg"), b"not a drawing"),
    ]);
    assert_eq!(uploaded.status, 200, "{}", uploaded.text());
    assert_no_session_path("the workspace", &uploaded.body);
    let uploaded = uploaded.json();
    assert!(uploaded["opened_tab"].is_null());
    let folder = json!({
        "label": "현장",
        "uploaded": true,
        "has_attrs": false,
        "files": [
            "site/A/plan.dwg",
            "site/A/plan.dxf",
            "etc/up.dxf",
            "Users/me/drive.dxf",
            "site/A/plan_2.dxf",
            "site/broken.dwg",
        ],
    });
    assert_eq!(
        uploaded["workspace"],
        json!({ "tabs": [], "folder": folder })
    );

    let attrs = server.get("/api/attrs?scope=folder");
    assert_no_session_path("the folder attributes", &attrs.body);
    assert_eq!(attrs.json()["files_scanned"], 6);
    let errors = attrs.json()["errors"].clone();
    assert_eq!(errors.as_array().unwrap().len(), 1);
    assert_eq!(errors[0]["file"], "site/broken.dwg");
    assert!(
        errors[0]["error"]
            .as_str()
            .unwrap()
            .contains("site/broken.dwg")
    );
    let grep = server.get("/api/grep?q=slab&scope=folder");
    assert_no_session_path("the folder search", &grep.body);
    let found = grep.json()["matches"].clone();
    let files: Vec<_> = found
        .as_array()
        .unwrap()
        .iter()
        .map(|m| &m["file"])
        .collect();
    assert_eq!(
        files,
        [
            "site/A/plan.dxf",
            "etc/up.dxf",
            "Users/me/drive.dxf",
            "site/A/plan_2.dxf"
        ]
    );

    // plan.dwg and plan.dxf of one folder have the same stem, and a sidecar each.
    let (opened, dxf_tab) = server.folder_open("site/A/plan.dxf");
    assert_eq!(opened.status, 200, "{}", opened.text());
    assert_eq!(opened.json()["workspace"]["tabs"][0]["uploaded"], true);
    assert_eq!(server.folder_open("site/A/plan.dxf").1, dxf_tab);
    let (opened, dwg_tab) = server.folder_open("site/A/plan.dwg");
    assert_eq!(opened.status, 200, "{}", opened.text());
    assert_no_session_path("the workspace", &opened.body);
    assert_eq!(server.tab_ids(), [dxf_tab.as_str(), dwg_tab.as_str()]);
    mark_up_and_report(&server, &dxf_tab, "plan.dxf");
    mark_up_and_report(&server, &dwg_tab, "plan.dwg");
    let other = server.get(&format!("/api/markup?tab={dxf_tab}")).json();
    assert_eq!(other["file"]["drawing_file"], "plan.dxf");

    let info = server.get(&format!("/api/info?tab={dxf_tab}"));
    assert_no_session_path("the tab", &info.body);
    assert_eq!(info.json()["takeoff"]["file"], "plan.dxf");
    let xlsx = server.post(&format!("/api/export?kind=takeoff_xlsx&tab={dxf_tab}"));
    assert_eq!(xlsx.status, 200, "{}", xlsx.text());
    let cells = workbook_texts("upload_takeoff_xlsx", &xlsx.body);
    assert!(cells.contains(&"plan.dxf".to_owned()));
    assert!(
        cells.iter().all(|cell| !cell.contains(SESSION_DIR)),
        "{cells:?}"
    );
    assert_eq!(server.folder_open("site/broken.dwg").0.status, 400);
    assert_no_session_path(
        "a refused drawing",
        &server.folder_open("site/broken.dwg").0.body,
    );

    // Nothing in a second upload is a drawing, so the first folder stays.
    let nothing = server.open(&[
        ("mode", None, b"folder"),
        ("paths", None, b"site/notes.txt"),
        ("files", Some("notes.txt"), b"memo"),
    ]);
    assert_eq!(nothing.status, 400);
    assert_eq!(server.get("/api/workspace").json()["folder"], folder);
}

#[test]
fn drawings_with_one_stem_do_not_share_a_sidecar_on_disk() {
    let dir = fresh_dir("owner");
    fs::write(dir.join("plan.dxf"), lines_dxf(&[0])).unwrap();
    fs::copy(LEVEL_2, dir.join("plan.dwg")).unwrap();
    let server = Server::start(Some(&dir), None);
    let dwg = server.folder_open("plan.dwg").1;
    let dxf = server.folder_open("plan.dxf").1;
    assert_ne!(dwg, dxf);

    let photo = server.upload_photo(&dwg);
    assert_eq!(photo.status, 200, "{}", photo.text());
    let photo_path = photo.json()["photo_path"].as_str().unwrap().to_owned();
    let file = markup("plan.dwg", Some(&photo_path));
    let saved = server.put_markup(&dwg, ("If-None-Match", "*"), &file);
    assert_eq!(saved.status, 200, "{}", saved.text());
    let etag = saved.json()["etag"].as_str().unwrap().to_owned();
    let sidecar = dir.join("plan.cad-markup.json");
    let on_disk = fs::read(&sidecar).unwrap();

    // plan.dxf would use the same plan.cad-markup.json and plan.cad-photos.
    let conflicts = [
        server.get(&format!("/api/markup?tab={dxf}")),
        server.put_markup(&dxf, ("If-None-Match", "*"), &markup("plan.dxf", None)),
        server.put_markup(&dxf, ("If-Match", &etag), &markup("plan.dxf", None)),
        server.put_markup(&dxf, ("If-Match", &etag), &markup("plan.dwg", None)),
        server.upload_photo(&dxf),
        server.post(&format!("/api/export?kind=report_pdf&tab={dxf}")),
        server.post(&format!("/api/export?kind=report_docx&tab={dxf}")),
        server.post(&format!("/api/report?format=pdf&tab={dxf}")),
    ];
    for (i, conflict) in conflicts.iter().enumerate() {
        assert_eq!(conflict.status, 409, "#{i}: {}", conflict.text());
        assert!(conflict.text().contains("plan.dwg"), "#{i}");
    }
    assert_eq!(fs::read(&sidecar).unwrap(), on_disk);
    assert_eq!(
        fs::read_dir(dir.join("plan.cad-photos")).unwrap().count(),
        1
    );

    // The other drawing still opens, and the owner still saves.
    assert_eq!(server.get(&format!("/api/info?tab={dxf}")).status, 200);
    assert_eq!(
        server
            .post(&format!("/api/export?kind=drawing_pdf&tab={dxf}"))
            .status,
        200
    );
    let loaded = server.get(&format!("/api/markup?tab={dwg}")).json();
    assert_eq!((&loaded["etag"], &loaded["file"]), (&json!(etag), &file));
    let updated = server.put_markup(&dwg, ("If-Match", &etag), &markup("plan.dwg", None));
    assert_eq!(updated.status, 200, "{}", updated.text());
    let report = server.post(&format!("/api/export?kind=report_pdf&tab={dwg}"));
    assert_eq!(report.status, 200, "{}", report.text());
}

#[test]
fn every_export_kind_downloads_with_a_fixed_ascii_name() {
    let dir = fresh_dir("export");
    let (old, new) = (dir.join("평면도 rev1.dxf"), dir.join("평면도 rev2.dxf"));
    fs::write(&old, lines_dxf(&[0, 40])).unwrap();
    fs::write(&new, lines_dxf(&[0, 9000])).unwrap();
    let server = Server::start(Some(&new), Some(&old));
    let plain = server.open(&[("file", Some("plan.dxf"), &lines_dxf(&[0]))]);
    assert_eq!(plain.json()["opened_tab"], "t2");
    let sheets = fs::read(MULTI_SHEET).unwrap();
    let sheets = server.open(&[("file", Some("sheets.dxf"), &sheets)]);
    assert_eq!(sheets.json()["opened_tab"], "t3");
    let schedules = fs::read(SCHEDULES).unwrap();
    let schedules = server.open(&[("file", Some("schedules.dxf"), &schedules)]);
    assert_eq!(schedules.json()["opened_tab"], "t4");

    const PDF: (&str, &[u8], &str) = ("pdf", b"%PDF-", "application/pdf");
    const XLSX: (&str, &[u8], &str) = (
        "xlsx",
        b"PK\x03\x04",
        "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
    );
    const DOCX: (&str, &[u8], &str) = (
        "docx",
        b"PK\x03\x04",
        "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
    );
    for (kind, (extension, magic, content_type)) in [
        ("diff_pdf", PDF),
        ("diff_xlsx", XLSX),
        ("takeoff_xlsx", XLSX),
        ("attrs_xlsx", XLSX),
        ("drawing_pdf", PDF),
        ("report_docx", DOCX),
        ("report_pdf", PDF),
        ("lint_xlsx", XLSX),
        ("sheets_xlsx", XLSX),
        ("sheets_pdf", PDF),
        ("tables_xlsx", XLSX),
        ("diff_docx", DOCX),
    ] {
        for tab in ["t1", "t2", "t3", "t4"] {
            let reply = server.post(&format!("/api/export?kind={kind}&tab={tab}"));
            // A tab that compares nothing has no Diff, and one without sheets or tables
            // nothing to print.
            let is_refused = match kind {
                "diff_pdf" | "diff_xlsx" | "diff_docx" => tab != "t1",
                "sheets_pdf" => tab != "t3",
                "tables_xlsx" => tab != "t4",
                _ => false,
            };
            if is_refused {
                assert_eq!(reply.status, 400, "{kind} {tab}");
                continue;
            }
            assert_eq!(reply.status, 200, "{kind} {tab}: {}", reply.text());
            assert!(reply.body.starts_with(magic), "{kind} {tab}");
            assert_eq!(reply.headers["content-type"], content_type, "{kind}");
            let disposition = format!("attachment; filename=\"cad-export.{extension}\"");
            assert_eq!(reply.headers["content-disposition"], disposition, "{kind}");
        }
    }
    // The three sheets of the upload print a page each, and its workbooks name it by its file
    // name alone.
    let pdf = server.post("/api/export?kind=sheets_pdf&tab=t3&lang=en");
    let pages = b"/Type/Pages/Count 3";
    assert!(pdf.body.windows(pages.len()).any(|w| w == pages));
    for (kind, texts) in [
        ("lint_xlsx", ["sheets.dxf", "심각도", "2.00 mm"]),
        ("sheets_xlsx", ["sheets.dxf", "도면번호", "S-201"]),
    ] {
        let xlsx = server.post(&format!("/api/export?kind={kind}&tab=t3"));
        assert_no_session_path(kind, &xlsx.body);
        let found = workbook_texts(&format!("export_{kind}"), &xlsx.body);
        for text in texts {
            assert!(found.iter().any(|t| t == text), "{kind} {text}: {found:?}");
        }
    }
    let info = server.get("/api/info?tab=t3").json();
    assert_eq!(
        info["lint"]["summary"],
        json!({ "errors": 0, "warnings": 3, "infos": 0, "total": 3 })
    );
    let by_rule = json!({ "duplicate-geometry": 1, "layer-zero": 1, "unclosed-polyline": 1 });
    assert_eq!(info["lint"]["by_rule"], by_rule);
    assert_eq!(info["lint"]["findings"].as_array().unwrap().len(), 3);
    let sheet = json!({
        "index": 2, "sheet_no": "A-102", "title": "2F OFFICE PLAN", "scale": "1:100", "rev": "",
        "date": "2026-12-25", "layout": "Model", "source": "block_frame",
        "bbox": { "min_x": 90000.0, "min_y": 0.0, "max_x": 174100.0, "max_y": 59400.0 },
    });
    assert_eq!(info["sheets"].as_array().unwrap().len(), 3);
    assert_eq!(info["sheets"][1], sheet);
    let plain = server.get("/api/info?tab=t2").json();
    assert_eq!(
        (&plain["sheets"], &plain["lint"]["summary"]["total"]),
        (&json!([]), &json!(0))
    );
    // The two schedules of the upload are listed, and each is a sheet of its workbook.
    let info = server.get("/api/info?tab=t4").json();
    let table = json!({
        "layout": "Model", "source": "grid", "rows": 5, "cols": 5, "title": "기초 배근표",
        "bbox": { "min_x": 0.0, "min_y": 54.0, "max_x": 180.0, "max_y": 110.0 },
    });
    assert_eq!(info["tables"].as_array().unwrap().len(), 2);
    assert_eq!(info["tables"][0], table);
    assert_eq!(info["tables"][1]["title"], "창호일람표");
    assert_eq!(plain["tables"], json!([]));
    let xlsx = server.post("/api/export?kind=tables_xlsx&tab=t4");
    assert_no_session_path("tables_xlsx", &xlsx.body);
    let found = workbook_texts("export_tables_xlsx", &xlsx.body);
    for text in ["기초 배근표", "@200 (상부)", "창호일람표", "1500x1200"] {
        assert!(found.iter().any(|t| t == text), "{text}: {found:?}");
    }
    let no_tables = server.post("/api/export?kind=tables_xlsx&tab=t2");
    assert!(no_tables.text().contains("no tables were detected"));

    // Without ?tab= the first tab is exported, and a folder scope is only for attributes.
    assert_eq!(server.post("/api/export?kind=diff_pdf").status, 200);
    assert_eq!(
        server.post("/api/export?kind=diff_pdf&scope=folder").status,
        200
    );
    assert_eq!(
        server
            .post("/api/export?kind=attrs_xlsx&scope=folder")
            .status,
        200
    );
    for (path, status) in [
        ("/api/export", 400),
        ("/api/export?kind=dwg", 400),
        ("/api/export?kind=takeoff_xlsx&tab=t9", 404),
        ("/api/report?format=pdf&tab=t9", 404),
    ] {
        assert_eq!(server.post(path).status, status, "{path}");
    }
    let report = server.post("/api/report?format=docx&tab=t2");
    assert_eq!(report.status, 200);
    let disposition = &report.headers["content-disposition"];
    assert_eq!(
        disposition,
        "attachment; filename=\"inspection-report.docx\""
    );
}

#[test]
fn pick_measures_the_length_and_the_area_of_what_it_hits() {
    let square = "10 300\n20 0\n10 320\n20 0\n10 320\n20 10\n10 300\n20 10";
    let drawing = dxf(&format!(
        "0 LINE\n5 A1\n8 L\n10 0\n20 0\n11 100\n21 0
        0 LWPOLYLINE\n5 A2\n8 P\n90 4\n70 1\n10 0\n20 10\n10 40\n20 10\n10 40\n20 30\n10 0\n20 30
        0 LWPOLYLINE\n5 A3\n8 OPEN\n90 3\n70 0\n10 0\n20 50\n10 30\n20 50\n10 30\n20 90
        0 CIRCLE\n5 A4\n8 C\n10 200\n20 0\n40 10
        0 HATCH\n5 A5\n100 AcDbEntity\n8 H\n100 AcDbHatch\n10 0\n20 0\n30 0\n210 0\n220 0\n230 1
        2 SOLID\n70 1\n71 0\n91 1\n92 3\n72 0\n73 1\n93 4\n{square}\n97 0\n75 0\n76 1\n98 0"
    ));
    let server = Server::start(None, None);
    let opened = server.open(&[("file", Some("shapes.dxf"), &drawing)]);
    assert_eq!(opened.status, 200, "{}", opened.text());
    let pick = |x: f64, y: f64, layer: &str| {
        let path = format!("/api/pick?tab=t1&x={x}&y={y}&tol=0.5&layers={layer}");
        server.get(&path).json()["hit"].clone()
    };
    let close = |value: &Value, expected: f64| (value.as_f64().unwrap() - expected).abs() < 1e-6;

    let line = pick(50.0, 0.25, "L");
    assert_eq!(
        (&line["type"], &line["handle"]),
        (&json!("LINE"), &json!("A1"))
    );
    assert_eq!(line["length"], 100.0);
    assert!(line.get("area").is_none());

    let closed = pick(20.0, 10.25, "P");
    assert_eq!(closed["type"], "POLYLINE");
    assert!(
        close(&closed["length"], 120.0) && close(&closed["area"], 800.0),
        "{closed}"
    );
    let open = pick(15.0, 50.25, "OPEN");
    assert_eq!(open["length"], 70.0);
    assert!(open.get("area").is_none());

    let circle = pick(210.25, 0.0, "C");
    assert_eq!(circle["type"], "CIRCLE");
    let (around, inside) = (20.0 * std::f64::consts::PI, 100.0 * std::f64::consts::PI);
    assert!(
        close(&circle["length"], around) && close(&circle["area"], inside),
        "{circle}"
    );

    let hatch = pick(310.0, 5.0, "H");
    assert_eq!(
        (&hatch["type"], &hatch["handle"]),
        (&json!("HATCH"), &json!("A5"))
    );
    assert!(close(&hatch["area"], 200.0), "{hatch}");
    assert!(hatch.get("length").is_none());
}

#[test]
fn a_paper_space_layout_is_shown_picked_and_printed_by_name() {
    // A line of 100 along y = 0, and a 20 x 20 square around (50, 0).
    let model = "0 LINE\n5 A1\n8 WALL\n10 0\n20 0\n11 100\n21 0
        0 LWPOLYLINE\n5 A2\n8 ROOM\n90 4\n70 1\n10 40\n20 -10\n10 60\n20 -10\n10 60\n20 10\n10 40\n20 10";
    let server = Server::start(None, None);
    let opened = server.open(&[("file", Some("sheet.dxf"), &sheet_dxf(model))]);
    assert_eq!(opened.status, 200, "{}", opened.text());
    let info = server.get("/api/info?tab=t1").json();
    assert_eq!(info["paper_space_only"], false);
    let bbox = json!({ "min_x": 30.0, "min_y": 30.0, "max_x": 70.0, "max_y": 70.0 });
    let layers = info["layouts"][0]["layers"].clone();
    let layouts = json!([{ "name": "Sheet", "bbox": bbox, "layers": layers, "has_content":true,
    "viewports":[{"handle":"51","center":[50.,50.],"width":40.,"height":40.,"view_center":[50.,0.],"view_height":80.,"scale":0.5,"twist_deg":0.,"locked":false,"active":true,"non_rectangular":false,"frozen_layers":[]}]}]);
    assert_eq!(info["layouts"], layouts);
    let undeclared: Vec<&str> = layers
        .as_array()
        .unwrap()
        .iter()
        .flat_map(Value::as_str)
        .collect();
    assert!(
        undeclared.contains(&"SHEET") && undeclared.contains(&"VP"),
        "{layers}"
    );

    let viewport = |query: &str| {
        let view = "min_x=0&min_y=-20&max_x=100&max_y=100&px_w=1000&px_h=1000";
        server.get(&format!("/api/viewport?tab=t1&{view}{query}"))
    };
    let seg_cnt = |query: &str| {
        let reply = viewport(query);
        assert_eq!(reply.status, 200, "{query}: {}", reply.text());
        assert_eq!(&reply.body[..8], b"CADV\x01\0\0\0", "{query}");
        u32::from_le_bytes(reply.body[28..32].try_into().unwrap())
    };
    // Model Space is the line and the square; the sheet is both through the viewport, the
    // viewport's frame, and its own line.
    for model_space in ["", "&layout=", "&layout=Model"] {
        assert_eq!(seg_cnt(model_space), 5, "{model_space}");
    }
    assert_eq!(seg_cnt("&layout=Sheet"), 10);
    assert_eq!(seg_cnt("&layout=Sheet&mode=diff"), 10);
    assert_eq!(seg_cnt("&layout=Sheet&layers=WALL,ROOM,SHEET"), 6);
    let unknown = viewport("&layout=Nope");
    assert_eq!(
        (
            unknown.status,
            unknown.text().contains("unknown layout: Nope")
        ),
        (400, true)
    );

    let pick = |x: f64, y: f64, query: &str| {
        let reply = server.get(&format!("/api/pick?tab=t1&x={x}&y={y}&tol=0.5{query}"));
        assert_eq!(reply.status, 200, "{}", reply.text());
        reply.json()["hit"].clone()
    };
    // Through the viewport the line is half as long on the paper, and still measures 100.
    let line = pick(35.0, 50.25, "&layout=Sheet");
    assert_eq!(
        (&line["handle"], &line["layer"]),
        (&json!("A1"), &json!("WALL"))
    );
    assert_eq!(
        (&line["distance"], &line["length"]),
        (&json!(0.25), &json!(100.0))
    );
    let seen = json!({ "min_x": 30.0, "min_y": 50.0, "max_x": 70.0, "max_y": 50.0 });
    assert_eq!(line["bbox"], seen, "what the viewport shows of it");
    let square = pick(50.0, 45.0, "&layout=Sheet");
    assert_eq!(square["handle"], "A2");
    let close = |value: &Value, expected: f64| (value.as_f64().unwrap() - expected).abs() < 1e-6;
    assert!(
        close(&square["length"], 80.0) && close(&square["area"], 400.0),
        "{square}"
    );
    // The sheet's own line lies on the model line and is on top of it.
    let on_top = pick(50.0, 50.0, "&layout=Sheet");
    assert_eq!(
        (&on_top["handle"], &on_top["length"]),
        (&json!("52"), &json!(20.0))
    );
    assert_eq!(
        pick(50.0, 50.0, "&layout=Sheet&layers=WALL")["handle"],
        "A1"
    );
    // The line runs on to x = 25 on the paper, outside the viewport.
    assert!(pick(27.0, 50.0, "&layout=Sheet").is_null());
    // The same point of Model Space is nowhere near the line.
    assert!(pick(35.0, 50.25, "").is_null());
    assert_eq!(
        server
            .get("/api/pick?tab=t1&x=0&y=0&tol=1&layout=Nope")
            .status,
        400
    );

    let export = |query: &str| server.post(&format!("/api/export?tab=t1&{query}"));
    let sheet = export("kind=drawing_pdf&layout=Sheet");
    assert_eq!(sheet.status, 200, "{}", sheet.text());
    assert!(sheet.body.starts_with(b"%PDF-"));
    let model = export("kind=drawing_pdf&layout=Model");
    assert_eq!(model.body.len(), export("kind=drawing_pdf").body.len());
    assert_ne!(model.body.len(), sheet.body.len());
    assert_eq!(export("kind=drawing_pdf&layout=Nope").status, 400);
    // Only the drawing PDF is of a layout.
    assert_eq!(export("kind=takeoff_xlsx&layout=Nope").status, 200);
}

#[test]
fn a_drawing_that_is_all_on_its_sheet_opens_with_that_layout() {
    let server = Server::start(None, None);
    let opened = server.open(&[("file", Some("sheet-only.dxf"), &sheet_dxf(""))]);
    assert_eq!(opened.status, 200, "{}", opened.text());
    let info = server.get("/api/info?tab=t1").json();
    assert_eq!(
        (&info["world_bbox"], &info["paper_space_only"]),
        (&Value::Null, &json!(true))
    );
    assert_eq!(info["layouts"][0]["name"], "Sheet");

    let view = "min_x=0&min_y=0&max_x=100&max_y=100&px_w=1000&px_h=1000";
    let seg_cnt = |query: &str| {
        let reply = server.get(&format!("/api/viewport?tab=t1&{view}{query}"));
        assert_eq!(reply.status, 200, "{}", reply.text());
        u32::from_le_bytes(reply.body[28..32].try_into().unwrap())
    };
    // The frame of the empty viewport and the sheet's line.
    assert_eq!((seg_cnt(""), seg_cnt("&layout=Sheet")), (0, 5));
    let hit = server
        .get("/api/pick?tab=t1&x=50&y=50&tol=0.5&layout=Sheet")
        .json();
    assert_eq!(hit["hit"]["handle"], "52");
    let pdf = server.post("/api/export?tab=t1&kind=drawing_pdf&layout=Sheet");
    assert_eq!(pdf.status, 200, "{}", pdf.text());
    assert!(pdf.body.starts_with(b"%PDF-"));
}

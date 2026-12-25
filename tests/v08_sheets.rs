//! v0.8 regressions for `cad sheets`: no sheets in plain drawings, layouts and Model Space frames,
//! reading order, title-block fields, the multi-page PDF, the register, and the CLI.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use bitefoundry_xlsx::{CellValue, XlsxWorkbook};
use cad::load::{load_drawing, load_drawing_bytes};
use cad::pdf::PdfOptions;
use cad::report::ReportLang;
use cad::sheets::{
    DetectedSheet, FolderSheetReport, SheetSource, detect_sheets, detect_sheets_in_files,
    folder_sheets_xlsx_bytes_with_lang, sheets_pdf_bytes, sheets_xlsx_bytes_with_lang,
};

const DEMO_SHEETS: &str = "fixtures/local/demo-sheets";
const MULTI_SHEET: &str = "fixtures/local/demo-multi-sheet.dxf";
const PIER: &str = "fixtures/local/sample-bridge-pier.dxf";

fn sheets_of(path: &str) -> Vec<DetectedSheet> {
    let drawing = load_drawing(Path::new(path), None).unwrap();
    detect_sheets(&drawing).sheets
}

/// `(sheet_no, title, scale, rev, date)` of each sheet.
fn fields(sheets: &[DetectedSheet]) -> Vec<[&str; 5]> {
    fn of(s: &DetectedSheet) -> [&str; 5] {
        [&s.sheet_no, &s.title, &s.scale, &s.rev, &s.date]
    }
    sheets.iter().map(of).collect()
}

fn page_count(pdf: &[u8]) -> usize {
    assert!(pdf.starts_with(b"%PDF-") && pdf.trim_ascii_end().ends_with(b"%%EOF"));
    let marker = b"/Type/Pages/Count ";
    let at = pdf.windows(marker.len()).position(|w| w == marker).unwrap();
    let digits = pdf[at + marker.len()..]
        .iter()
        .take_while(|b| b.is_ascii_digit());
    let digits: Vec<u8> = digits.copied().collect();
    String::from_utf8(digits).unwrap().parse().unwrap()
}

fn work_dir(test: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("v08_sheets_{test}"));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

/// The rows of the first sheet of a workbook, each cell as text.
fn register_rows(xlsx: &[u8], test: &str) -> Vec<Vec<String>> {
    let path = work_dir(test).join("register.xlsx");
    fs::write(&path, xlsx).unwrap();
    let workbook = XlsxWorkbook::open(&path).unwrap();
    assert_eq!(workbook.sheet_names(), ["Sheet_Register"]);
    let sheet = workbook.read_sheet("Sheet_Register").unwrap();
    let cell = |row: u32, col: u32| match sheet.cells.get(&(row, col)).map(|c| &c.value) {
        Some(CellValue::Text(text)) => text.clone(),
        Some(CellValue::Number(n)) => n.to_string(),
        _ => String::new(),
    };
    let row = |row: u32| (1..=sheet.max_col).map(|col| cell(row, col)).collect();
    (1..=sheet.max_row).map(row).collect()
}

/// A drawing in millimeters with the block `frame` (an 841 x 594 outline) placed at each of
/// `origins` with two lines inside it, followed by the Model Space entities `extra` and the
/// Paper Space entities `paper`, all as `<code> <value>` lines.
fn frames_dxf(frame: &str, origins: &[(f64, f64)], extra: &str, paper: &str) -> Vec<u8> {
    let mut model = String::new();
    for (i, (x, y)) in origins.iter().enumerate() {
        let handle = 0x100 + 4 * i;
        model += &format!("0 INSERT\n5 {handle:X}\n8 FRAME\n2 {frame}\n10 {x}\n20 {y}\n");
        for (n, dy) in [(1, 100.0), (2, 200.0)] {
            let (x0, x1, y) = (x + 100.0, x + 700.0, y + dy);
            let handle = handle + n;
            model += &format!("0 LINE\n5 {handle:X}\n8 WALL\n10 {x0}\n20 {y}\n11 {x1}\n21 {y}\n");
        }
    }
    let body = format!(
        "0 SECTION\n2 HEADER\n9 $ACADVER\n1 AC1015\n9 $INSUNITS\n70 4\n0 ENDSEC
        0 SECTION\n2 TABLES\n0 TABLE\n2 BLOCK_RECORD\n5 1\n70 3
        0 BLOCK_RECORD\n5 1F\n2 *Model_Space\n340 22
        0 BLOCK_RECORD\n5 1B\n2 *Paper_Space\n340 1E
        0 BLOCK_RECORD\n5 30\n2 {frame}\n340 0
        0 ENDTAB\n0 ENDSEC
        0 SECTION\n2 BLOCKS
        0 BLOCK\n8 0\n2 *Model_Space\n70 0\n10 0\n20 0\n0 ENDBLK\n8 0
        0 BLOCK\n8 0\n2 *Paper_Space\n70 0\n10 0\n20 0\n0 ENDBLK\n8 0
        0 BLOCK\n8 0\n2 {frame}\n70 0\n10 0\n20 0
        0 LWPOLYLINE\n5 31\n8 0\n90 4\n70 1\n10 0\n20 0\n10 841\n20 0\n10 841\n20 594\n10 0\n20 594
        0 ENDBLK\n8 0
        0 ENDSEC
        0 SECTION\n2 ENTITIES\n{model}{extra}\n{paper}
        0 ENDSEC
        0 SECTION\n2 OBJECTS
        0 LAYOUT\n5 1E\n330 0\n100 AcDbPlotSettings\n1 page\n100 AcDbLayout\n1 Layout1\n71 1\n330 1B
        0 LAYOUT\n5 22\n330 0\n100 AcDbPlotSettings\n1 page\n100 AcDbLayout\n1 Model\n330 1F
        0 ENDSEC\n0 EOF"
    );
    let lines = body.lines().map(str::trim).filter(|l| !l.is_empty());
    let pairs = lines.map(|l| l.split_once(' ').unwrap());
    let dxf: String = pairs
        .map(|(code, value)| format!("{code}\n{value}\n"))
        .collect();
    dxf.into_bytes()
}

fn detect(dxf: &[u8]) -> Vec<DetectedSheet> {
    let drawing = load_drawing_bytes("frames.dxf", dxf, None).unwrap();
    detect_sheets(&drawing).sheets
}

/// A closed rectangle on `WALL` with the handle `handle`.
fn rectangle(handle: u32, [x0, y0, x1, y1]: [f64; 4]) -> String {
    format!(
        "0 LWPOLYLINE\n5 {handle:X}\n8 WALL\n90 4\n70 1\n10 {x0}\n20 {y0}\n10 {x1}\n20 {y0}\n\
         10 {x1}\n20 {y1}\n10 {x0}\n20 {y1}\n"
    )
}

#[test]
fn plain_drawings_have_no_sheets() {
    for path in [
        "fixtures/open/contoso-cc0/Ground.dwg",
        "fixtures/open/contoso-cc0/Level_2.dwg",
        "fixtures/open/ezdxf-mit/hatches_1.dxf",
        "fixtures/local/demo-office-rev2.dxf",
        PIER,
    ] {
        assert_eq!(sheets_of(path), [], "{path}");
    }
    // Its sheets are its three layouts: the rectangles of its Model Space are no frames.
    let layouts = sheets_of("fixtures/open/acadsharp-mit/sample_AC1032_ascii.dxf");
    let names: Vec<_> = layouts.iter().map(|s| s.sheet_no.as_str()).collect();
    assert_eq!(names, ["Layout1", "Layout2", "MyLayout"]);
    assert!(layouts.iter().all(|s| s.source == SheetSource::Layout));
}

#[test]
fn a_title_block_on_a_layout_names_its_sheet() {
    let expected = [
        (
            "A-101_1F.dxf",
            ["A-101", "1F LOBBY PLAN", "1:100", "REV.A", "2026-12-10"],
            "A1-101",
        ),
        (
            "A-102_2F.dxf",
            ["A-102", "2F OFFICE PLAN", "1:100", "REV.B", "2026-12-25"],
            "A1-102",
        ),
        (
            "S-201_PIER.dxf",
            ["S-201", "BRIDGE PIER P1", "1:50", "REV.C", "2026-12-24"],
            "A1-201",
        ),
    ];
    for (file, sheet, layout) in expected {
        // The room outline in Model Space is no frame of a drawing that has a drawn layout.
        let sheets = sheets_of(&format!("{DEMO_SHEETS}/{file}"));
        assert_eq!(fields(&sheets), [sheet], "{file}");
        assert_eq!(
            (sheets[0].source, sheets[0].index),
            (SheetSource::Layout, 1)
        );
        assert_eq!(sheets[0].layout, layout);
    }

    let files = cad::batch::collect_cad_files(Path::new(DEMO_SHEETS)).unwrap();
    let report = detect_sheets_in_files(&files, Some(Path::new(DEMO_SHEETS)), None);
    assert_eq!((report.files_scanned, report.errors.len()), (3, 0));
    let rows = report.rows.iter();
    let rows: Vec<_> = rows
        .map(|r| (r.file.as_str(), r.sheet.sheet_no.as_str()))
        .collect();
    assert_eq!(
        rows,
        [
            ("A-101_1F.dxf", "A-101"),
            ("A-102_2F.dxf", "A-102"),
            ("S-201_PIER.dxf", "S-201")
        ]
    );
    let korean = folder_sheets_xlsx_bytes_with_lang(&report, ReportLang::Ko).unwrap();
    let rows = register_rows(&korean, "folder_ko");
    assert_eq!(rows.len(), 4);
    assert_eq!(rows[0][..4], ["파일", "번호", "도면번호", "도면명"]);
    assert_eq!(
        rows[3][..4],
        ["S-201_PIER.dxf", "1", "S-201", "BRIDGE PIER P1"]
    );
}

#[test]
fn the_multi_sheet_demo_has_three_frames_in_reading_order() {
    let drawing = load_drawing(Path::new(MULTI_SHEET), None).unwrap();
    let report = detect_sheets(&drawing);
    let expected = [
        ["A-101", "1F LOBBY PLAN", "1:100", "REV.A", "2026-12-10"],
        // The title block leaves REV blank.
        ["A-102", "2F OFFICE PLAN", "1:100", "", "2026-12-25"],
        ["S-201", "PIER ELEVATION", "1:50", "REV.C", "2026-12-24"],
    ];
    assert_eq!(fields(&report.sheets), expected);
    for (i, sheet) in report.sheets.iter().enumerate() {
        assert_eq!(
            (sheet.index, sheet.source),
            (i + 1, SheetSource::BlockFrame)
        );
        assert_eq!(sheet.layout, "Model");
        let x = 90_000.0 * i as f64;
        let bbox = [
            sheet.bbox.min_x,
            sheet.bbox.min_y,
            sheet.bbox.max_x,
            sheet.bbox.max_y,
        ];
        assert_eq!(bbox, [x, 0.0, x + 84_100.0, 59_400.0]);
    }
    let json = serde_json::to_value(&report.sheets[0]).unwrap();
    assert_eq!(json["source"], "block_frame");
    assert_eq!(json["bbox"]["max_x"], 84_100.0);

    let pdf = sheets_pdf_bytes(&drawing, &report, &PdfOptions::default()).unwrap();
    assert_eq!(page_count(&pdf), 3);
    let korean = sheets_xlsx_bytes_with_lang(&report, ReportLang::Ko).unwrap();
    let rows = register_rows(&korean, "multi_ko");
    let header = [
        "파일",
        "번호",
        "도면번호",
        "도면명",
        "축척",
        "개정",
        "일자",
        "배치",
        "검출 방식",
    ];
    assert_eq!(rows[0][..9], header);
    assert_eq!(
        rows[2][1..9],
        [
            "2",
            "A-102",
            "2F OFFICE PLAN",
            "1:100",
            "",
            "2026-12-25",
            "Model",
            "도곽 블록"
        ]
    );
    assert_eq!(rows.len(), 4);
    let english = sheets_xlsx_bytes_with_lang(&report, ReportLang::En).unwrap();
    assert_eq!(register_rows(&english, "multi_en")[0][2], "Sheet No.");

    // A drawing without sheets has nothing to print, and an empty register.
    let pier = load_drawing(Path::new(PIER), None).unwrap();
    let none = detect_sheets(&pier);
    let error = sheets_pdf_bytes(&pier, &none, &PdfOptions::default()).unwrap_err();
    assert!(format!("{error:#}").contains("no sheets"), "{error:#}");
    let empty = sheets_xlsx_bytes_with_lang(&none, ReportLang::En).unwrap();
    assert_eq!(register_rows(&empty, "none").len(), 1);
}

#[test]
fn a_grid_of_frames_reads_row_by_row_from_the_top() {
    // Six columns by four rows, listed from the bottom right so that the order is not the file's.
    let mut origins = Vec::new();
    for row in 0..4 {
        for col in (0..6).rev() {
            origins.push((f64::from(col) * 900.0, f64::from(row) * 650.0));
        }
    }
    let sheets = detect(&frames_dxf("FRAME_A1", &origins, "", ""));
    assert_eq!(sheets.len(), 24);
    assert!(sheets.iter().all(|s| s.source == SheetSource::BlockFrame));
    let corners: Vec<_> = sheets
        .iter()
        .map(|s| (s.bbox.min_x, s.bbox.min_y))
        .collect();
    let mut expected = Vec::new();
    for row in (0..4).rev() {
        for col in 0..6 {
            expected.push((f64::from(col) * 900.0, f64::from(row) * 650.0));
        }
    }
    assert_eq!(corners, expected);
    // Without a title block the sheets are numbered in that order.
    let numbers: Vec<_> = sheets.iter().map(|s| s.sheet_no.as_str()).collect();
    assert_eq!((numbers[0], numbers[23]), ("S-01", "S-24"));
    assert_eq!((sheets[0].index, sheets[23].index), (1, 24));
}

#[test]
fn a_stray_line_far_away_does_not_hide_the_frames() {
    let origins = [(0.0, 0.0), (900.0, 0.0), (1800.0, 0.0)];
    let stray = "0 LINE\n5 F1\n8 WALL\n10 90000\n20 90000\n11 90100\n21 90000";
    assert_eq!(
        detect(&frames_dxf("FRAME_A1", &origins, stray, "")).len(),
        3
    );
    // Frames around a tenth of the drawing are not its sheets.
    let mut most_outside = String::new();
    for i in 0..30 {
        let (handle, y) = (0xF00 + i, 5000 + 10 * i);
        most_outside += &format!("0 LINE\n5 {handle:X}\n8 WALL\n10 0\n20 {y}\n11 100\n21 {y}\n");
    }
    assert_eq!(
        detect(&frames_dxf("FRAME_A1", &origins[..1], &most_outside, "")),
        []
    );
}

#[test]
fn frames_are_known_by_name_by_attributes_or_by_being_repeated() {
    let two = [(0.0, 0.0), (900.0, 0.0)];
    // A block that says nothing by its name is a frame when it is placed again at the same size.
    assert_eq!(detect(&frames_dxf("XREF7", &two, "", "")).len(), 2);
    assert_eq!(detect(&frames_dxf("XREF7", &two[..1], "", "")), []);
    assert_eq!(detect(&frames_dxf("도곽", &two[..1], "", "")).len(), 1);
    assert_eq!(
        detect(&frames_dxf("A1-TITLEBLOCK", &two[..1], "", "")).len(),
        1
    );
    // Twice in one place is one sheet.
    assert_eq!(
        detect(&frames_dxf("FRAME_A1", &[(0.0, 0.0), (0.0, 0.0)], "", "")).len(),
        1
    );

    // One placement with attributes is a frame, and names its sheet by them.
    let titled = "0 INSERT\n5 E1\n8 FRAME\n66 1\n2 XREF7\n10 0\n20 0
        0 ATTRIB\n5 E2\n8 FRAME\n10 600\n20 20\n40 10\n1 S-900\n2 sheet_no\n70 0
        0 ATTRIB\n5 E3\n8 FRAME\n10 600\n20 40\n40 10\n1 SECTION\n2 도면명\n70 0
        0 SEQEND\n5 E4\n8 FRAME
        0 LINE\n5 E5\n8 WALL\n10 100\n20 100\n11 700\n21 100";
    let sheets = detect(&frames_dxf("XREF7", &[], titled, ""));
    assert_eq!(fields(&sheets), [["S-900", "SECTION", "", "", ""]]);
    assert_eq!(sheets[0].source, SheetSource::BlockFrame);
}

#[test]
fn rectangles_are_frames_only_where_no_block_or_drawn_layout_is() {
    let rooms = |n: u32| {
        let mut model = String::new();
        for i in 0..n {
            let (x, handle) = (f64::from(i) * 900.0, 0xE00 + 8 * i);
            model += &rectangle(handle, [x, 0.0, x + 841.0, 594.0]);
            // A room inside the frame, and a note.
            model += &rectangle(handle + 1, [x + 100.0, 100.0, x + 500.0, 400.0]);
            let (handle, x) = (handle + 2, x + 120.0);
            model += &format!("0 TEXT\n5 {handle:X}\n8 NOTE\n10 {x}\n20 120\n40 20\n1 ROOM\n");
        }
        model
    };
    let sheets = detect(&frames_dxf("UNUSED", &[], &rooms(3), ""));
    let found = sheets.iter();
    let found: Vec<_> = found
        .map(|s| (s.sheet_no.as_str(), s.source, s.bbox.min_x))
        .collect();
    let rect = SheetSource::RectFrame;
    assert_eq!(
        found,
        [
            ("S-01", rect, 0.0),
            ("S-02", rect, 900.0),
            ("S-03", rect, 1800.0)
        ]
    );

    // A layout that only shows Model Space is left out beside frames, and is the sheet without.
    let viewport =
        "0 VIEWPORT\n5 51\n67 1\n8 VP\n10 50\n20 50\n40 40\n41 40\n68 2\n69 2\n12 50\n22 0\n45 80";
    let with_frames = detect(&frames_dxf("UNUSED", &[], &rooms(2), viewport));
    assert_eq!(with_frames.len(), 2);
    assert!(with_frames.iter().all(|s| s.source == rect));
    let line = "0 LINE\n5 F1\n8 WALL\n10 0\n20 0\n11 100\n21 0";
    let only_layout = detect(&frames_dxf("UNUSED", &[], line, viewport));
    assert_eq!(fields(&only_layout), [["Layout1", "", "", "", ""]]);
    assert_eq!(only_layout[0].source, SheetSource::Layout);

    // A layout with something drawn on it is a sheet, and rectangles are then not looked for;
    // frame blocks still are, after the layout.
    let drawn = format!("{viewport}\n0 LINE\n5 52\n67 1\n8 SHEET\n10 40\n20 50\n11 60\n21 50");
    let sources = |sheets: Vec<DetectedSheet>| -> Vec<SheetSource> {
        sheets.iter().map(|s| s.source).collect()
    };
    let layout = SheetSource::Layout;
    assert_eq!(
        sources(detect(&frames_dxf("UNUSED", &[], &rooms(2), &drawn))),
        [layout]
    );
    let blocks = frames_dxf("FRAME_A1", &[(0.0, 0.0), (900.0, 0.0)], "", &drawn);
    let block = SheetSource::BlockFrame;
    assert_eq!(sources(detect(&blocks)), [layout, block, block]);
}

#[test]
fn the_cli_lists_sheets_and_writes_pdfs_and_the_register() {
    let dir = work_dir("cli");
    let cad = |args: &[&str]| {
        let run = Command::new(env!("CARGO_BIN_EXE_cad"))
            .arg("sheets")
            .args(args)
            .output()
            .unwrap();
        (run.status.code(), String::from_utf8(run.stdout).unwrap())
    };
    let path = |name: &str| dir.join(name).to_str().unwrap().to_owned();

    // A folder: the register of every drawing below it.
    let (code, json) = cad(&[DEMO_SHEETS, "--xlsx", &path("folder.xlsx"), "--json"]);
    assert_eq!(code, Some(0));
    let report: FolderSheetReport = serde_json::from_str(&json).unwrap();
    assert_eq!(report.files_scanned, 3);
    let rows = register_rows(&fs::read(path("folder.xlsx")).unwrap(), "cli_folder");
    let numbers: Vec<_> = rows[1..].iter().map(|row| row[2].as_str()).collect();
    assert_eq!(numbers, ["A-101", "A-102", "S-201"]);
    assert_eq!(rows[0][..3], ["File", "No.", "Sheet No."]);
    let (code, _) = cad(&[DEMO_SHEETS, "--pdf", &path("folder.pdf")]);
    assert_eq!(code, Some(1));
    assert!(!dir.join("folder.pdf").exists());

    // One drawing: a page per sheet, or a file per sheet.
    let split = path("split");
    let (code, text) = cad(&[
        MULTI_SHEET,
        "--pdf",
        &path("all.pdf"),
        "--pdf-dir",
        &split,
        "--xlsx",
        &path("one.xlsx"),
        "--fit",
        "a4",
    ]);
    assert_eq!(code, Some(0), "{text}");
    assert!(
        text.contains("#2 A-102 | 2F OFFICE PLAN | 1:100 |  | 2026-12-25 | block_frame"),
        "{text}"
    );
    assert_eq!(page_count(&fs::read(path("all.pdf")).unwrap()), 3);
    let mut files: Vec<_> = fs::read_dir(&split)
        .unwrap()
        .map(|e| e.unwrap().file_name())
        .collect();
    files.sort();
    assert_eq!(files, ["01_A-101.pdf", "02_A-102.pdf", "03_S-201.pdf"]);
    for file in files {
        assert_eq!(
            page_count(&fs::read(Path::new(&split).join(file)).unwrap()),
            1
        );
    }
    assert_eq!(
        register_rows(&fs::read(path("one.xlsx")).unwrap(), "cli_one").len(),
        4
    );

    // Nothing to print, and no output over the drawing.
    assert_eq!(cad(&[PIER, "--pdf", &path("none.pdf")]).0, Some(1));
    assert!(!dir.join("none.pdf").exists());
    assert_eq!(cad(&[PIER]).0, Some(0));
    assert_eq!(cad(&[MULTI_SHEET, "--pdf", MULTI_SHEET]).0, Some(1));
}

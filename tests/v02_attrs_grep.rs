//! v0.2 regressions: folder traversal, block attribute workbooks, and text search.

use std::fs;
use std::path::{Path, PathBuf};

use bitefoundry_xlsx::{CellValue, SheetGridData, XlsxWorkbook};
use cad::attrs::{AttrRow, AttrsReport, BlockAttrSheet, extract_attrs, write_attrs_xlsx};
use cad::batch::{collect_cad_files, collect_cad_files_in_scope, map_cad_files};
use cad::grep::{GrepMatch, format_match, grep_files, grep_path};

const ACAD_DIR: &str = "fixtures/open/acadsharp-mit";
const AC1032: &str = "fixtures/open/acadsharp-mit/sample_AC1032.dwg";
const NESTED_DIMENSIONS: &str = "fixtures/open/ezdxf-mit/dimension_in_nested_blocks.dxf";

/// A fresh, empty directory for one test.
fn work_dir(test: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("v02_{test}"));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

/// A sheet with a title block and a two-paragraph note on the `A1 Sheet` layout.
fn write_layout_dxf(path: &Path) {
    let body = "0 SECTION\n2 TABLES\n0 TABLE\n2 BLOCK_RECORD\n5 1\n70 3
        0 BLOCK_RECORD\n5 1F\n2 *Model_Space\n340 22
        0 BLOCK_RECORD\n5 1B\n2 *Paper_Space\n340 1E
        0 BLOCK_RECORD\n5 30\n2 TITLE\n340 0
        0 ENDTAB\n0 ENDSEC
        0 SECTION\n2 BLOCKS
        0 BLOCK\n8 0\n2 *Model_Space\n70 0\n10 0\n20 0\n0 ENDBLK\n8 0
        0 BLOCK\n8 0\n2 *Paper_Space\n70 0\n10 0\n20 0\n0 ENDBLK\n8 0
        0 BLOCK\n8 0\n2 TITLE\n70 2\n10 0\n20 0
        0 TEXT\n5 31\n8 0\n10 1\n20 2\n40 3\n1 Drawn by
        0 ENDBLK\n8 0
        0 ENDSEC
        0 SECTION\n2 ENTITIES
        0 LINE\n5 40\n8 MODEL\n10 0\n20 0\n11 1\n21 1
        0 MTEXT\n5 41\n67 1\n8 NOTES\n10 5\n20 6\n40 3\n1 SCALE 1:100\\P축척
        0 INSERT\n5 42\n67 1\n8 FRAME\n66 1\n2 TITLE\n10 100\n20 200
        0 ATTRIB\n5 43\n67 1\n8 FRAME\n10 110\n20 210\n40 3\n1 A-101\n2 SHEET_NO\n70 0
        0 SEQEND\n5 44\n67 1\n8 FRAME
        0 ENDSEC
        0 SECTION\n2 OBJECTS
        0 LAYOUT\n5 1E\n330 0\n100 AcDbPlotSettings\n1 page\n100 AcDbLayout\n1 A1 Sheet\n330 1B
        0 LAYOUT\n5 22\n330 0\n100 AcDbPlotSettings\n1 page\n100 AcDbLayout\n1 Model\n330 1F
        0 ENDSEC\n0 EOF";
    let mut dxf = String::new();
    for line in body.lines() {
        let (code, value) = line.trim().split_once(' ').unwrap();
        dxf.push_str(&format!("{code}\n{value}\n"));
    }
    fs::write(path, dxf).unwrap();
}

fn read_sheet(workbook: &XlsxWorkbook, index: usize) -> SheetGridData {
    let name = workbook.sheet_names()[index].to_owned();
    workbook.read_sheet(&name).unwrap()
}

/// Cells of one row up to the last used column; `None` is an empty cell.
fn row(sheet: &SheetGridData, row: u32) -> Vec<Option<CellValue>> {
    (1..=sheet.max_col)
        .map(|col| sheet.cells.get(&(row, col)).map(|c| c.value.clone()))
        .collect()
}

fn text(s: &str) -> Option<CellValue> {
    Some(CellValue::Text(s.to_owned()))
}

fn headers(sheet: &SheetGridData) -> Vec<String> {
    let header = row(sheet, 1).into_iter().map(|cell| match cell {
        Some(CellValue::Text(s)) => s,
        other => panic!("not a header: {other:?}"),
    });
    header.collect()
}

// ── Folder traversal ────────────────────────────────────────────────────────

#[test]
fn folders_are_walked_recursively_in_path_order() {
    let dir = work_dir("walk");
    fs::create_dir_all(dir.join("b/deep")).unwrap();
    for name in ["c.DXF", "b/deep/x.dwg", "b/a.Dwg", "a.dxf", "a.bak", "dwg"] {
        fs::write(dir.join(name), "").unwrap();
    }
    let expected = ["a.dxf", "b/a.Dwg", "b/deep/x.dwg", "c.DXF"].map(|name| dir.join(name));
    assert_eq!(collect_cad_files(&dir).unwrap(), expected);
    assert_eq!(collect_cad_files(&expected[0]).unwrap(), expected[..1]);
    let error = collect_cad_files(&dir.join("missing")).unwrap_err();
    assert!(format!("{error:#}").contains("missing"), "{error:#}");
}

#[test]
fn in_scope_collection_rejects_paths_outside_root() {
    use bitefoundry_runtime::PathScope;

    let dir = work_dir("scope_basic");
    let root = dir.join("root");
    fs::create_dir_all(&root).unwrap();
    let ok = root.join("ok.dxf");
    fs::write(&ok, "").unwrap();
    let scope = PathScope::new(&root, true).unwrap();
    assert_eq!(
        collect_cad_files_in_scope(&root, &scope).unwrap(),
        [ok.canonicalize().unwrap()]
    );
    assert!(collect_cad_files_in_scope(&dir, &scope).is_err());
}

#[cfg(unix)]
#[test]
fn links_out_of_the_scope_are_skipped() {
    use bitefoundry_runtime::PathScope;
    use std::os::unix::fs::symlink;

    let dir = work_dir("scope");
    let root = dir.join("root");
    fs::create_dir_all(root.join("sub")).unwrap();
    fs::create_dir_all(dir.join("outside")).unwrap();
    for name in ["root/sub/in.dxf", "outside/secret.dxf"] {
        fs::write(dir.join(name), "").unwrap();
    }
    symlink(dir.join("outside/secret.dxf"), root.join("leak.dxf")).unwrap();
    symlink(dir.join("outside"), root.join("leak_dir")).unwrap();
    symlink(&root, root.join("cycle")).unwrap();
    symlink(root.join("sub/in.dxf"), root.join("ok.dxf")).unwrap();

    let scope = PathScope::new(&root, true).unwrap();
    let root = root.canonicalize().unwrap();
    assert_eq!(
        collect_cad_files_in_scope(&root, &scope).unwrap(),
        [root.join("ok.dxf"), root.join("sub/in.dxf")]
    );
    assert!(collect_cad_files_in_scope(&dir, &scope).is_err());
    assert!(collect_cad_files_in_scope(&root.join("leak.dxf"), &scope).is_err());
}

#[test]
fn mapped_results_keep_the_input_order() {
    let mut files = collect_cad_files(Path::new(ACAD_DIR)).unwrap();
    files.push(NESTED_DIMENSIONS.into());
    files.insert(1, "missing.dwg".into());
    files.reverse();
    let (seen, errors) = map_cad_files(&files, None, |path, drawing| {
        assert_eq!(drawing.source_path, path);
        path.to_path_buf()
    });
    files.retain(|f| f != Path::new("missing.dwg"));
    assert_eq!(seen, files);
    assert_eq!(errors.len(), 1);
    assert_eq!(errors[0].file, "missing.dwg");
}

// ── Attributes ──────────────────────────────────────────────────────────────

#[test]
fn attribute_workbook_has_one_sheet_per_block() {
    let report = extract_attrs(Path::new(AC1032), None).unwrap();
    assert_eq!((report.files_scanned, report.errors.len()), (1, 0));
    let dst = work_dir("sample").join("new/attrs.xlsx");
    write_attrs_xlsx(&report, &dst).unwrap();

    let workbook = XlsxWorkbook::open(&dst).unwrap();
    assert_eq!(workbook.sheet_names(), ["MyBlock", "my_block_v2"]);
    let sheet = read_sheet(&workbook, 0);
    assert_eq!(
        headers(&sheet),
        [
            "File", "Layout", "Block", "Layer", "Handle", "X", "Y", "ATTINFO"
        ]
    );
    let cells = row(&sheet, 2);
    assert_eq!(
        cells[1..5],
        [text("Model"), text("MyBlock"), text("Layer1"), text("704")]
    );
    let Some(CellValue::Number(x)) = cells[5] else {
        panic!("X: {:?}", cells[5]);
    };
    assert!((x - 920.6796).abs() < 1e-3, "{x}");
    assert_eq!(cells[7], text("17"));

    let sheet = read_sheet(&workbook, 1);
    assert_eq!(
        headers(&sheet)[7..],
        ["MULTI_LINE_ATT", "PRESET_ATT", "VERIFY_ATT"]
    );
    assert_eq!(row(&sheet, 2)[8], text("hello"));
}

#[test]
fn a_corrupt_file_does_not_stop_the_folder() {
    let dir = work_dir("folder");
    fs::create_dir_all(dir.join("sheets")).unwrap();
    fs::copy(AC1032, dir.join("a.dwg")).unwrap();
    fs::copy(AC1032, dir.join("sheets/b.dwg")).unwrap();
    write_layout_dxf(&dir.join("sheets/title.dxf"));
    fs::write(dir.join("broken.dwg"), "not a drawing").unwrap();

    let report = extract_attrs(&dir, None).unwrap();
    assert_eq!(report.files_scanned, 4);
    assert_eq!(report.errors.len(), 1);
    assert_eq!(report.errors[0].file, "broken.dwg");
    assert!(!report.errors[0].error.is_empty());

    let dst = dir.join("attrs.xlsx");
    write_attrs_xlsx(&report, &dst).unwrap();
    let workbook = XlsxWorkbook::open(&dst).unwrap();
    assert_eq!(workbook.sheet_names(), ["MyBlock", "TITLE", "my_block_v2"]);
    let sheet = read_sheet(&workbook, 0);
    assert_eq!(sheet.max_row, 3);
    let second = Path::new("sheets").join("b.dwg");
    assert_eq!(row(&sheet, 2)[0], text("a.dwg"));
    assert_eq!(row(&sheet, 3)[0], text(second.to_str().unwrap()));
    let title = row(&read_sheet(&workbook, 1), 2);
    assert_eq!((&title[1], &title[7]), (&text("A1 Sheet"), &text("A-101")));
}

fn sheet(block: &str, rows: &[&[(&str, &str)]]) -> BlockAttrSheet {
    let row = |values: &&[(&str, &str)]| AttrRow {
        file: "a.dwg".into(),
        layout: "Model".into(),
        block_name: block.into(),
        layer: "0".into(),
        handle: "1A3".into(),
        x: 1.0,
        y: 2.0,
        values: values.iter().map(|&(t, v)| (t.into(), v.into())).collect(),
    };
    let rows: Vec<AttrRow> = rows.iter().map(row).collect();
    let mut tags: Vec<_> = rows.iter().flat_map(|r| r.values.keys().cloned()).collect();
    tags.sort();
    tags.dedup();
    BlockAttrSheet {
        block_name: block.into(),
        tags,
        rows,
    }
}

fn report(sheets: Vec<BlockAttrSheet>) -> AttrsReport {
    AttrsReport {
        files_scanned: 1,
        sheets,
        errors: Vec::new(),
    }
}

#[test]
fn sheet_names_are_valid_and_unique_while_block_names_stay_exact() {
    let long = "도면표제란".repeat(8);
    let long_2 = format!("{long}-개정");
    let quote_at_the_cut = format!("{}'tail", "q".repeat(30));
    let blocks = [
        ("*U18", "_U18"),
        ("A/B:C?", "A_B_C_"),
        ("a\\b[c]", "a_b_c__2"),
        ("'''", "Block"),
        ("'quoted'", "quoted"),
        (&*long, &*long.chars().take(31).collect::<String>()),
        (
            &*long_2,
            &*(long.chars().take(29).collect::<String>() + "_2"),
        ),
        (&*quote_at_the_cut, &*"q".repeat(30)),
        ("Title", "Title"),
        ("TITLE", "TITLE_2"),
        ("title", "title_3"),
    ];
    let dst = work_dir("names").join("attrs.xlsx");
    let sheets = blocks.map(|(block, _)| sheet(block, &[&[("TAG", "v")]]));
    write_attrs_xlsx(&report(sheets.into()), &dst).unwrap();

    let workbook = XlsxWorkbook::open(&dst).unwrap();
    assert_eq!(workbook.sheet_names(), blocks.map(|(_, name)| name));
    for (i, (block, _)) in blocks.iter().enumerate() {
        assert_eq!(row(&read_sheet(&workbook, i), 2)[2], text(block));
    }
}

#[test]
fn missing_tags_stay_empty_and_no_attributes_still_make_a_workbook() {
    let dst = work_dir("empty").join("attrs.xlsx");
    let rows: [&[(&str, &str)]; 2] = [&[("A", "1")], &[("B", "2")]];
    write_attrs_xlsx(&report(vec![sheet("T", &rows)]), &dst).unwrap();
    let grid = read_sheet(&XlsxWorkbook::open(&dst).unwrap(), 0);
    assert_eq!(row(&grid, 2)[7..], [text("1"), None]);
    assert_eq!(row(&grid, 3)[7..], [None, text("2")]);

    // An earlier export is replaced.
    write_attrs_xlsx(&report(Vec::new()), &dst).unwrap();
    let workbook = XlsxWorkbook::open(&dst).unwrap();
    assert_eq!(workbook.sheet_names(), ["Attributes"]);
    let grid = read_sheet(&workbook, 0);
    assert_eq!(headers(&grid).len(), 7);
    assert_eq!(grid.max_row, 1);
}

#[test]
fn a_file_that_is_not_a_workbook_is_not_overwritten() {
    let dst = work_dir("overwrite").join("plan.dwg");
    fs::write(&dst, "drawing").unwrap();
    let error = write_attrs_xlsx(&report(Vec::new()), &dst).unwrap_err();
    assert!(error.to_string().contains("not overwriting"), "{error}");
    assert_eq!(fs::read(&dst).unwrap(), b"drawing");
}

// ── Text search ─────────────────────────────────────────────────────────────

#[test]
fn grep_finds_leaders_and_attributes_across_a_folder() {
    let leaders = grep_path(Path::new(ACAD_DIR), "multiLEADER", None).unwrap();
    assert_eq!((leaders.files_scanned, leaders.errors.len()), (9, 0));
    assert_eq!(leaders.matches.len(), 9 * 15);
    assert!(leaders.matches.is_sorted_by_key(|m| &m.file));

    let attribute = grep_path(Path::new(ACAD_DIR), "17", None).unwrap();
    let mut found = attribute.matches.iter();
    let found = found.find(|m| m.file == "sample_AC1032.dwg").unwrap();
    assert_eq!(
        format_match(found),
        "sample_AC1032.dwg:Model:705:0:(920.7,16.4): 17"
    );
    assert!(grep_path(Path::new(AC1032), "", None).is_err());
}

#[test]
fn grep_finds_dimension_text_in_nested_blocks() {
    let report = grep_path(Path::new(NESTED_DIMENSIONS), "10", None).unwrap();
    let at: Vec<_> = report.matches.iter().map(|m| (m.x, m.y)).collect();
    assert_eq!(at.len(), 6, "{report:?}");
    // The same dimension, once per placement of its block.
    assert!(report.matches.iter().all(|m| m.handle == "101"));
    assert!((at[1].0 - 60.0).abs() < 0.1 && (at[1].1 - 67.1).abs() < 0.1);
}

#[test]
fn grep_finds_layout_text_and_reports_unreadable_files() {
    let dir = work_dir("layout");
    let (good, bad) = (dir.join("title.dxf"), dir.join("broken.dwg"));
    write_layout_dxf(&good);
    fs::write(&bad, "not a drawing").unwrap();
    let grep = |query: &str| {
        let report = grep_files(&[bad.clone(), good.clone()], Some(&dir), query, None);
        assert_eq!(report.files_scanned, 2);
        assert_eq!(report.errors.len(), 1);
        assert_eq!(report.errors[0].file, "broken.dwg");
        report.matches
    };
    let found = |handle: &str, layer: &str, x, y, text: &str| GrepMatch {
        file: "title.dxf".into(),
        layout: "A1 Sheet".into(),
        handle: handle.into(),
        layer: layer.into(),
        x,
        y,
        text: text.into(),
    };
    assert_eq!(grep("a-101"), [found("43", "FRAME", 110.0, 210.0, "A-101")]);
    assert_eq!(
        grep("DRAWN"),
        [found("31", "FRAME", 101.0, 202.0, "Drawn by")]
    );
    let note = grep("scale");
    assert_eq!(note, [found("41", "NOTES", 5.0, 6.0, "SCALE 1:100\n축척")]);
    assert_eq!(
        format_match(&note[0]),
        "title.dxf:A1 Sheet:41:NOTES:(5.0,6.0): SCALE 1:100 축척"
    );
}

// ── CLI end-to-end ──────────────────────────────────────────────────────────

#[test]
fn cli_attrs_grep_and_diff_changes_end_to_end() {
    use std::process::Command;

    let bin = env!("CARGO_BIN_EXE_cad");
    let dir = work_dir("cli");

    // 1. `cad attrs --xlsx` with a corrupt drawing alongside a valid one exits 1 but writes Excel.
    let folder = dir.join("sheets");
    fs::create_dir_all(&folder).unwrap();
    fs::copy(AC1032, folder.join("valid.dwg")).unwrap();
    fs::write(folder.join("corrupt.dwg"), "not a dwg").unwrap();
    let xlsx = dir.join("attrs.xlsx");
    let out = Command::new(bin)
        .args([
            "attrs",
            folder.to_str().unwrap(),
            "--xlsx",
            xlsx.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("cannot read"), "{stderr}");
    let wb = XlsxWorkbook::open(&xlsx).unwrap();
    assert_eq!(wb.sheet_names(), ["MyBlock", "my_block_v2"]);

    // 2. `cad grep --json` returns a top-level JSON array of matches.
    let out = Command::new(bin)
        .args(["grep", AC1032, "MULTILEADER", "--json"])
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    let json: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(json.as_array().unwrap().len(), 15);

    // 3. `cad diff --xlsx` prints `old -> new` text changes and writes the 5th `Changes` sheet.
    let dxf = |note: &str| {
        format!(
            "0\nSECTION\n2\nENTITIES\n0\nLINE\n5\n10\n8\nWALL\n10\n0\n20\n0\n11\n6000\n21\n0\n\
             0\nTEXT\n5\n20\n8\nANNO\n10\n1000\n20\n5000\n40\n200\n1\n{note}\n0\nENDSEC\n0\nEOF\n"
        )
    };
    let old = dir.join("rev1.dxf");
    let new = dir.join("rev2.dxf");
    let diff_xlsx = dir.join("diff.xlsx");
    fs::write(&old, dxf("D13@200")).unwrap();
    fs::write(&new, dxf("D13@150")).unwrap();
    let out = Command::new(bin)
        .args([
            "diff",
            old.to_str().unwrap(),
            new.to_str().unwrap(),
            "--xlsx",
            diff_xlsx.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("D13@200 -> D13@150"), "{stdout}");
    let wb = XlsxWorkbook::open(&diff_xlsx).unwrap();
    assert_eq!(
        wb.sheet_names(),
        [
            "Summary",
            "Blocks",
            "Layers_Length_Area",
            "Block_Delta",
            "Layer_Delta",
            "Changes"
        ]
    );
    let changes = wb.read_sheet("Changes").unwrap();
    assert_eq!(changes.max_row, 2);
}

#[test]
fn nested_block_attributes_are_extracted_with_world_coords_and_effective_layer() {
    let dir = work_dir("nested_attrs");
    let path = dir.join("nested.dxf");
    let body = "0 SECTION\n2 TABLES\n0 TABLE\n2 BLOCK_RECORD\n5 1\n70 5
        0 BLOCK_RECORD\n5 1F\n2 *Model_Space\n340 22
        0 BLOCK_RECORD\n5 1B\n2 *Paper_Space\n340 1E
        0 BLOCK_RECORD\n5 30\n2 TAG\n340 0
        0 BLOCK_RECORD\n5 31\n2 FRAME\n340 0
        0 BLOCK_RECORD\n5 32\n2 UNUSED\n340 0
        0 ENDTAB\n0 ENDSEC
        0 SECTION\n2 BLOCKS
        0 BLOCK\n8 0\n2 *Model_Space\n70 0\n10 0\n20 0\n0 ENDBLK\n8 0
        0 BLOCK\n8 0\n2 *Paper_Space\n70 0\n10 0\n20 0\n0 ENDBLK\n8 0
        0 BLOCK\n8 0\n2 TAG\n70 2\n10 0\n20 0\n0 ENDBLK\n8 0
        0 BLOCK\n8 0\n2 FRAME\n70 0\n10 0\n20 0
        0 INSERT\n5 40\n8 0\n66 1\n2 TAG\n10 10\n20 20
        0 ATTRIB\n5 41\n8 0\n10 10\n20 20\n40 2\n1 P-01\n2 EQ_NO\n70 0
        0 SEQEND\n5 42\n8 0
        0 ENDBLK\n8 0
        0 BLOCK\n8 0\n2 UNUSED\n70 0\n10 0\n20 0
        0 INSERT\n5 50\n8 0\n66 1\n2 TAG\n10 99\n20 99
        0 ATTRIB\n5 51\n8 0\n10 99\n20 99\n40 2\n1 GHOST\n2 EQ_NO\n70 0
        0 SEQEND\n5 52\n8 0
        0 ENDBLK\n8 0
        0 ENDSEC
        0 SECTION\n2 ENTITIES
        0 INSERT\n5 60\n8 EQUIP\n2 FRAME\n10 100\n20 200
        0 INSERT\n5 61\n67 1\n8 SHEET\n2 FRAME\n10 300\n20 400
        0 ENDSEC
        0 SECTION\n2 OBJECTS
        0 LAYOUT\n5 1E\n330 0\n100 AcDbPlotSettings\n1 page\n100 AcDbLayout\n1 A1\n330 1B
        0 LAYOUT\n5 22\n330 0\n100 AcDbPlotSettings\n1 page\n100 AcDbLayout\n1 Model\n330 1F
        0 ENDSEC\n0 EOF";
    let mut dxf = String::new();
    for line in body.lines() {
        let (code, value) = line.trim().split_once(' ').unwrap();
        dxf.push_str(&format!("{code}\n{value}\n"));
    }
    fs::write(&path, dxf).unwrap();

    let report = extract_attrs(&path, None).unwrap();
    assert_eq!(report.sheets.len(), 1);
    let tag = &report.sheets[0];
    assert_eq!(tag.block_name, "TAG");
    assert_eq!(tag.rows.len(), 2);
    let summary: Vec<_> = tag
        .rows
        .iter()
        .map(|r| {
            (
                r.layout.as_str(),
                r.layer.as_str(),
                r.x,
                r.y,
                r.values["EQ_NO"].as_str(),
            )
        })
        .collect();
    assert_eq!(
        summary,
        [
            ("A1", "SHEET", 310.0, 420.0, "P-01"),
            ("Model", "EQUIP", 110.0, 220.0, "P-01"),
        ]
    );
}

#[test]
fn minsert_with_direct_attributes_emits_one_row_per_cell() {
    let dir = work_dir("minsert_attrs");
    let path = dir.join("grid.dxf");
    let body = "0 SECTION\n2 TABLES\n0 TABLE\n2 BLOCK_RECORD\n5 1\n70 3
        0 BLOCK_RECORD\n5 1F\n2 *Model_Space\n340 22
        0 BLOCK_RECORD\n5 1B\n2 *Paper_Space\n340 1E
        0 BLOCK_RECORD\n5 30\n2 TAG\n340 0
        0 ENDTAB\n0 ENDSEC
        0 SECTION\n2 BLOCKS
        0 BLOCK\n8 0\n2 *Model_Space\n70 0\n10 0\n20 0\n0 ENDBLK\n8 0
        0 BLOCK\n8 0\n2 *Paper_Space\n70 0\n10 0\n20 0\n0 ENDBLK\n8 0
        0 BLOCK\n8 0\n2 TAG\n70 2\n10 0\n20 0\n0 ENDBLK\n8 0
        0 ENDSEC
        0 SECTION\n2 ENTITIES
        0 INSERT\n5 60\n8 EQUIP\n66 1\n2 TAG\n10 100\n20 200\n70 3\n71 2\n44 50\n45 30
        0 ATTRIB\n5 61\n8 EQUIP\n10 100\n20 200\n40 2\n1 G-01\n2 EQ_NO\n70 0
        0 SEQEND\n5 62\n8 EQUIP
        0 ENDSEC
        0 SECTION\n2 OBJECTS
        0 LAYOUT\n5 1E\n330 0\n100 AcDbPlotSettings\n1 page\n100 AcDbLayout\n1 A1\n330 1B
        0 LAYOUT\n5 22\n330 0\n100 AcDbPlotSettings\n1 page\n100 AcDbLayout\n1 Model\n330 1F
        0 ENDSEC\n0 EOF";
    let mut dxf = String::new();
    for line in body.lines() {
        let (code, value) = line.trim().split_once(' ').unwrap();
        dxf.push_str(&format!("{code}\n{value}\n"));
    }
    fs::write(&path, dxf).unwrap();

    let report = extract_attrs(&path, None).unwrap();
    assert_eq!(report.sheets.len(), 1);
    let coords: Vec<(f64, f64)> = report.sheets[0].rows.iter().map(|r| (r.x, r.y)).collect();
    assert_eq!(
        coords,
        [
            (100.0, 200.0),
            (150.0, 200.0),
            (200.0, 200.0),
            (100.0, 230.0),
            (150.0, 230.0),
            (200.0, 230.0),
        ]
    );
}

#[test]
fn attrs_xlsx_bytes_with_lang_localizes_fixed_headers() {
    let report = extract_attrs(Path::new("fixtures/local/demo-sheets"), None).unwrap();
    let ko = cad::attrs::attrs_xlsx_bytes_with_lang(&report, cad::report::ReportLang::Ko).unwrap();
    let dir = work_dir("attrs_ko");
    let path = dir.join("attrs-ko.xlsx");
    fs::write(&path, ko).unwrap();
    let wb = XlsxWorkbook::open(&path).unwrap();
    let sheet = wb.read_sheet(wb.sheet_names()[0]).unwrap();
    assert_eq!(
        &headers(&sheet)[..7],
        ["파일", "배치", "블록", "레이어", "핸들", "X", "Y"]
    );
}

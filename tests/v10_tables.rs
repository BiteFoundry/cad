//! v0.10 regressions for `cad tables`: native tables of the tracked corpus and nothing else, the
//! Korean schedule fixture, title blocks, Paper Space, a large floor plan grid, and the workbook.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use bitefoundry_xlsx::{CellValue, XlsxWorkbook};
use cad::load::{load_drawing, load_drawing_bytes};
use cad::model::{TableCell, TableMerge, Unit};
use cad::spatial::Aabb;
use cad::tables::{ExtractedTable, TableReport, TableSource, extract_tables, tables_xlsx_bytes};

/// The tracked drawings that hold the same two native tables.
const NATIVE_TABLES: [&str; 9] = [
    "open/acadsharp-mit/sample_AC1015.dwg",
    "open/acadsharp-mit/sample_AC1015_ascii.dxf",
    "open/acadsharp-mit/sample_AC1018.dwg",
    "open/acadsharp-mit/sample_AC1021.dwg",
    "open/acadsharp-mit/sample_AC1024.dwg",
    "open/acadsharp-mit/sample_AC1027.dwg",
    "open/acadsharp-mit/sample_AC1032.dwg",
    "open/acadsharp-mit/sample_AC1032_ascii.dxf",
    "open/acadsharp-mit/sample_AC1032_binary.dxf",
];

/// Every other tracked drawing: floor plans, sheets, a pier, hatches. None holds a table.
const NO_TABLES: [&str; 16] = [
    "local/demo-multi-sheet.dxf",
    "local/demo-office-rev1.dxf",
    "local/demo-office-rev2.dxf",
    "local/demo-sheets/A-101_1F.dxf",
    "local/demo-sheets/A-102_2F.dxf",
    "local/demo-sheets/S-201_PIER.dxf",
    "local/sample-bridge-pier.dxf",
    "open/contoso-cc0/Ground.dwg",
    "open/contoso-cc0/Level_2.dwg",
    "open/ezdxf-mit/3_us_main.dxf",
    "open/ezdxf-mit/6_closed_loop_with_arcs.dxf",
    "open/ezdxf-mit/clockwise_arcs_hatch.dxf",
    "open/ezdxf-mit/dimension_in_nested_blocks.dxf",
    "open/ezdxf-mit/dxf_unicode.dxf",
    "open/ezdxf-mit/hatch_issues.dxf",
    "open/ezdxf-mit/hatches_1.dxf",
];

const SCHEDULES: &str = "local/demo-schedule-table.dxf";

fn tables_of(rel: &str) -> TableReport {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("fixtures")
        .join(rel);
    extract_tables(&load_drawing(&path, None).unwrap())
}

fn tables_in(dxf: &[u8]) -> Vec<ExtractedTable> {
    extract_tables(&load_drawing_bytes("tables.dxf", dxf, None).unwrap()).tables
}

/// The merges of a table as `(top, left, bottom, right)`.
fn merges(table: &ExtractedTable) -> Vec<(usize, usize, usize, usize)> {
    let merges = table.merges.iter();
    merges
        .map(|m| (m.top_row, m.left_col, m.bottom_row, m.right_col))
        .collect()
}

/// The text of every cell of a table, `""` for an empty or covered one.
fn grid(table: &ExtractedTable) -> Vec<Vec<&str>> {
    let mut grid = vec![vec![""; table.cols]; table.rows];
    for cell in &table.cells {
        grid[cell.row][cell.col] = &cell.text;
    }
    grid
}

/// The entities of a drawing as `<code> <value>` lines, each with its own handle.
#[derive(Default)]
struct Entities {
    lines: String,
    /// Handles before this list's own, for a second list in the same drawing.
    first: u32,
    count: u32,
    /// `"67 1\n"` while the entities go to Paper Space.
    space: &'static str,
}

impl Entities {
    fn head(&mut self, kind: &str) {
        self.count += 1;
        let (handle, space) = (0x100 + self.first + self.count, self.space);
        write!(self.lines, "0 {kind}\n5 {handle:X}\n{space}8 0\n").unwrap();
    }

    fn line(&mut self, [x0, y0, x1, y1]: [f64; 4]) {
        self.head("LINE");
        writeln!(self.lines, "10 {x0}\n20 {y0}\n11 {x1}\n21 {y1}").unwrap();
    }

    /// A text of height 3 that starts at `(x, y)`.
    fn text(&mut self, x: f64, y: f64, content: &str) {
        self.head("TEXT");
        writeln!(self.lines, "10 {x}\n20 {y}\n40 3\n1 {content}").unwrap();
    }

    fn insert(&mut self, block: &str, x: f64, y: f64) {
        self.head("INSERT");
        writeln!(self.lines, "2 {block}\n10 {x}\n20 {y}").unwrap();
    }

    /// A ruled grid of `cols` x `rows` cells of 30 x 10 from the origin, every cell edge a line of
    /// its own, with the texts `R<row>C<col>` in the cells that `labelled` picks (row 0 at the top).
    fn grid(&mut self, cols: usize, rows: usize, labelled: impl Fn(usize, usize) -> bool) {
        let (x, y) = (
            |col: usize| col as f64 * 30.0,
            |row: usize| row as f64 * 10.0,
        );
        for row in 0..=rows {
            for col in 0..cols {
                self.line([x(col), y(row), x(col + 1), y(row)]);
            }
        }
        for col in 0..=cols {
            for row in 0..rows {
                self.line([x(col), y(row), x(col), y(row + 1)]);
            }
        }
        for (row, col) in (0..rows).flat_map(|row| (0..cols).map(move |col| (row, col))) {
            if labelled(row, col) {
                self.text(
                    x(col) + 3.0,
                    y(rows - 1 - row) + 3.5,
                    &format!("R{row}C{col}"),
                );
            }
        }
    }
}

/// A drawing in millimeters with `blocks` as `(name, entities)` and the `entities` of its spaces.
fn dxf(blocks: &[(&str, &Entities)], entities: &Entities) -> Vec<u8> {
    let mut records = String::new();
    let mut definitions = String::new();
    for (i, (name, body)) in blocks.iter().enumerate() {
        writeln!(records, "0 BLOCK_RECORD\n5 {:X}\n2 {name}\n340 0", 0x30 + i).unwrap();
        let body = &body.lines;
        writeln!(
            definitions,
            "0 BLOCK\n8 0\n2 {name}\n70 0\n10 0\n20 0\n{body}0 ENDBLK\n8 0"
        )
        .unwrap();
    }
    let (count, entities) = (blocks.len() + 2, &entities.lines);
    let body = format!(
        "0 SECTION\n2 HEADER\n9 $ACADVER\n1 AC1027\n9 $INSUNITS\n70 4\n0 ENDSEC
        0 SECTION\n2 TABLES\n0 TABLE\n2 BLOCK_RECORD\n5 1\n70 {count}
        0 BLOCK_RECORD\n5 1F\n2 *Model_Space\n340 22
        0 BLOCK_RECORD\n5 1B\n2 *Paper_Space\n340 1E
        {records}0 ENDTAB\n0 ENDSEC
        0 SECTION\n2 BLOCKS
        0 BLOCK\n8 0\n2 *Model_Space\n70 0\n10 0\n20 0\n0 ENDBLK\n8 0
        0 BLOCK\n8 0\n2 *Paper_Space\n70 0\n10 0\n20 0\n0 ENDBLK\n8 0
        {definitions}0 ENDSEC
        0 SECTION\n2 ENTITIES\n{entities}0 ENDSEC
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

#[test]
fn the_tracked_corpus_holds_its_native_tables_and_no_others() {
    for rel in NATIVE_TABLES {
        let report = tables_of(rel);
        let [sample, formats] = &report.tables[..] else {
            panic!("{rel}: {} tables", report.tables.len());
        };
        for table in [sample, formats] {
            assert_eq!(
                (table.source, table.layout.as_str()),
                (TableSource::Native, "Model")
            );
            let bbox = table.bbox;
            assert!(bbox.min_x < bbox.max_x && bbox.min_y < bbox.max_y, "{rel}");
            assert!(
                [bbox.min_x, bbox.min_y, bbox.max_x, bbox.max_y]
                    .iter()
                    .all(|v| v.is_finite())
            );
            // MTEXT formatting is gone from every cell.
            let plain = |c: &TableCell| !c.text.is_empty() && !c.text.contains(['\\', '{', '}']);
            assert!(table.cells.iter().all(plain), "{rel}");
        }

        // The anonymous block `*T9`.
        assert_eq!(sample.handle.as_deref(), Some("528"), "{rel}");
        assert_eq!((sample.rows, sample.cols), (7, 3), "{rel}");
        assert_eq!(merges(sample), [(0, 0, 0, 2), (4, 0, 5, 2)], "{rel}");
        assert_eq!(sample.title(), "Table sample");
        let rows = grid(sample);
        assert_eq!(rows[1], ["Text", "Text", "Text"], "{rel}");
        assert_eq!(rows[6], ["cell text", "cell text", "cell text"], "{rel}");
        assert!(rows[4][0].starts_with("This table will be imported as an"));
        assert_eq!((rows[4][1], rows[5][0]), ("", ""), "{rel}");

        // The anonymous block `*T16`: numbers, a percentage, and a currency as they are shown.
        assert_eq!(formats.handle.as_deref(), Some("A35"), "{rel}");
        assert_eq!((formats.rows, formats.cols), (4, 5), "{rel}");
        assert_eq!(merges(formats), [(0, 0, 0, 4)], "{rel}");
        let rows = grid(formats);
        assert_eq!(rows[0], ["Hello this is a title", "", "", "", ""], "{rel}");
        assert_eq!(
            rows[1][..3],
            ["A2 cell", "This is my content", "CELL FORMAT 1"]
        );
        assert_eq!((rows[2][1], rows[2][4]), ("60", "5"), "{rel}");
        assert_eq!(rows[3][..2], ["35.00%", "$100.00"], "{rel}");
        // The upper table comes first.
        assert!(sample.bbox.max_y > formats.bbox.max_y);
    }
    for rel in NO_TABLES {
        assert_eq!(tables_of(rel).tables, [], "{rel}");
    }
}

#[test]
fn korean_schedules_are_read_with_their_merges() {
    let report = tables_of(SCHEDULES);
    assert_eq!(report.unit, Unit::Millimeters);
    assert!(report.file.ends_with("demo-schedule-table.dxf"));
    // The window elevation drawn inside a cell of the second schedule is not a third table.
    let [rebar, windows] = &report.tables[..] else {
        panic!("{} tables", report.tables.len());
    };
    for table in [rebar, windows] {
        assert_eq!(
            (table.source, table.layout.as_str()),
            (TableSource::Grid, "Model")
        );
        assert_eq!(table.handle, None);
    }

    // The outer line of the double border, the 1.5 mm overshoot into the title row, and the line
    // on the layer that is off add no row or column.
    assert_eq!(rebar.bbox, Aabb::new(0.0, 54.0, 180.0, 110.0));
    assert_eq!((rebar.rows, rebar.cols), (5, 5));
    assert_eq!(merges(rebar), [(0, 0, 0, 4), (2, 0, 4, 0), (2, 4, 4, 4)]);
    assert_eq!(rebar.title(), "기초 배근표");
    let remarks = "1. 콘크리트 설계기준강도 fck=27MPa\n2. 철근 항복강도 fy=400MPa\n\
        3. 피복두께 80mm 이상\n4. 이음길이 40d 이상\n5. 정착길이 35d 이상\n\
        6. 스페이서 간격 1000mm 이하\n7. 버림콘크리트 두께 60mm\n8. 상부근 이음은 중앙부\n\
        9. 하부근 이음은 단부\n10. 시공 전 감리 승인";
    assert_eq!(
        grid(rebar),
        [
            ["기초 배근표", "", "", "", ""],
            ["구분", "부호", "규격", "간격", "비고"],
            ["기초", "F1", "D22", "@200 (상부)", remarks],
            ["", "F2", "D19", "@250", ""],
            ["", "F3", "D16", "@300", ""],
        ]
    );

    assert_eq!(windows.bbox, Aabb::new(250.0, 10.0, 410.0, 110.0));
    assert_eq!((windows.rows, windows.cols), (4, 4));
    assert_eq!(merges(windows), [(0, 0, 0, 3)]);
    assert_eq!(
        grid(windows),
        [
            ["창호일람표", "", "", ""],
            ["부호", "형태", "규격", "수량"],
            // The labels of the elevation are the content of its cell.
            ["WW1", "FIX\nSLD", "1500x1200", "4"],
            ["WW2", "미서기창", "900x600", "2"],
        ]
    );
}

#[test]
fn a_grid_drawn_inside_a_cell_is_a_table_only_on_its_own() {
    // The elevation of the fixture, 2 x 2 panes with two labels, alone in a drawing.
    let mut alone = Entities::default();
    alone.grid(2, 2, |row, col| row == col);
    let [table] = &tables_in(&dxf(&[], &alone))[..] else {
        panic!("the grid alone is a table");
    };
    assert_eq!(grid(table), [["R0C0", ""], ["", "R1C1"]]);

    // A box 1.2 mm beside the grid is not part of it: the join distance of 0.9 mm (0.3 of the text
    // height) is measured between the segments, not between boxes grown by it on both sides.
    let beside = |gap: f64| {
        let mut entities = Entities::default();
        entities.grid(2, 2, |row, col| row == col);
        let (x0, x1) = (60.0 + gap, 90.0);
        for side in [
            [x0, 0.0, x1, 0.0],
            [x0, 20.0, x1, 20.0],
            [x0, 0.0, x0, 20.0],
            [x1, 0.0, x1, 20.0],
        ] {
            entities.line(side);
        }
        let tables = tables_in(&dxf(&[], &entities));
        let found = tables.iter().map(|t| (t.rows, t.cols, t.bbox.max_x));
        found.collect::<Vec<_>>()
    };
    assert_eq!(beside(1.2), [(2, 2, 60.0)]);
    // Closer than that it is: its near side is the grid's own side, and it adds a column.
    assert_eq!(beside(0.8), [(2, 3, 90.0)]);
}

#[test]
fn a_title_block_is_not_a_schedule() {
    let mut ruled = Entities {
        first: 0x1000,
        ..Entities::default()
    };
    ruled.grid(3, 2, |_, _| true);
    let placed = |block: &str| {
        let mut model = Entities::default();
        model.insert(block, 1000.0, 500.0);
        tables_in(&dxf(&[(block, &ruled)], &model))
    };
    for block in ["TITLE_BLOCK", "TITLE", "표제란", "A1도곽"] {
        assert_eq!(placed(block), [], "{block}");
    }
    for block in [
        "A1-TITLE",
        "TABLE_TITLE",
        "A1-창호일람표",
        "SCHEDULE-A3",
        "DOOR_SCHEDULE_SHEET",
    ] {
        let [table] = &placed(block)[..] else {
            panic!("{block}");
        };
        assert_eq!(
            (table.rows, table.cols, table.cells.len()),
            (2, 3, 6),
            "{block}"
        );
        assert_eq!(
            table.bbox,
            Aabb::new(1000.0, 500.0, 1090.0, 520.0),
            "{block}"
        );
        assert_eq!(table.title(), "R0C0");
    }

    // A schedule drawn straight into a space is one whatever the drawing's blocks are called.
    let mut model = Entities::default();
    model.grid(3, 2, |_, _| true);
    model.insert("TITLE_BLOCK", 1000.0, 500.0);
    assert_eq!(tables_in(&dxf(&[("TITLE_BLOCK", &ruled)], &model)).len(), 1);
}

#[test]
fn a_schedule_on_a_layout_is_named_after_it() {
    let mut entities = Entities::default();
    entities.grid(2, 3, |_, col| col == 0);
    entities.space = "67 1\n";
    entities.grid(4, 2, |row, _| row == 1);
    let tables = tables_in(&dxf(&[], &entities));
    let found: Vec<_> = tables
        .iter()
        .map(|t| (t.layout.as_str(), t.rows, t.cols))
        .collect();
    assert_eq!(found, [("Model", 3, 2), ("Layout1", 2, 4)]);
    assert_eq!(
        grid(&tables[1]),
        [[""; 4], ["R1C0", "R1C1", "R1C2", "R1C3"]]
    );
}

#[test]
fn a_large_floor_plan_grid_is_no_table() {
    // 72 x 72 rooms drawn edge by edge with five room labels: every gate up to the share of
    // cells with text runs, and that one says no.
    let rooms = 72;
    let mut plan = Entities::default();
    plan.grid(rooms, rooms, |row, col| row == col && row % 16 == 0);
    assert!(plan.count > 10_000 + 5 && rooms * rooms <= 20_000);
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("v10_tables_floor_plan");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let path: PathBuf = dir.join("floor-plan-grid.dxf");
    std::fs::write(&path, dxf(&[], &plan)).unwrap();
    let drawing = load_drawing(&path, None).unwrap();
    assert_eq!(drawing.entities.len(), plan.count as usize);
    assert_eq!(extract_tables(&drawing).tables, []);

    // The same grid with a label in every room of one in six columns is a schedule.
    let mut schedule = Entities::default();
    schedule.grid(rooms, rooms, |_, col| col % 6 == 0);
    let [table] = &tables_in(&dxf(&[], &schedule))[..] else {
        panic!("the labelled grid is a table");
    };
    assert_eq!(
        (table.rows, table.cols, table.cells.len()),
        (rooms, rooms, rooms * 12)
    );
    std::fs::remove_dir_all(&dir).unwrap();
}

/// The text cells of a sheet as `(row, col, text)`, 1-based.
fn sheet_texts(workbook: &XlsxWorkbook, sheet: &str) -> Vec<(u32, u32, String)> {
    let cells = workbook.read_sheet(sheet).unwrap().cells;
    let texts = cells
        .into_iter()
        .filter_map(|((row, col), cell)| match cell.value {
            CellValue::Text(text) => Some((row, col, text)),
            _ => None,
        });
    texts.collect()
}

#[test]
fn the_workbook_has_one_sheet_per_table() {
    let report = tables_of(SCHEDULES);
    let bytes = tables_xlsx_bytes(&report).unwrap();
    let workbook = XlsxWorkbook::from_bytes(bytes, Default::default()).unwrap();
    assert_eq!(workbook.sheet_names(), ["기초 배근표", "창호일람표"]);
    let view = workbook.view_meta();
    for (table, sheet) in report.tables.iter().zip(&view.sheets) {
        // Every cell with text is in its place, and a cell that a merge covers holds none.
        let expected = table.cells.iter();
        let expected: Vec<_> = expected
            .map(|c| (c.row as u32 + 1, c.col as u32 + 1, c.text.clone()))
            .collect();
        assert_eq!(sheet_texts(&workbook, &sheet.name), expected);
        let merged = sheet.merges.iter();
        let mut merged: Vec<_> = merged
            .map(|m| {
                (
                    m.start.row - 1,
                    m.start.col - 1,
                    m.end.row - 1,
                    m.end.col - 1,
                )
            })
            .map(|(top, left, bottom, right)| {
                (top as usize, left as usize, bottom as usize, right as usize)
            })
            .collect();
        merged.sort_unstable();
        assert_eq!(merged, merges(table));
        assert_eq!(
            sheet.freeze.map(|pane| (pane.rows, pane.cols)),
            Some((1, 0))
        );
    }
    let remarks = &sheet_texts(&workbook, "기초 배근표")[10];
    assert_eq!(
        (remarks.0, remarks.1, remarks.2.lines().count()),
        (3, 5, 10)
    );
}

#[test]
fn sheet_names_are_valid_and_a_drawing_without_tables_has_no_workbook() {
    let table = |cells: &[(usize, usize, &str)]| ExtractedTable {
        layout: "Model".into(),
        source: TableSource::Grid,
        handle: None,
        bbox: Aabb::new(0.0, 0.0, 60.0, 20.0),
        rows: 2,
        cols: 2,
        cells: cells
            .iter()
            .map(|(row, col, text)| TableCell {
                row: *row,
                col: *col,
                text: (*text).to_owned(),
            })
            .collect(),
        merges: vec![TableMerge {
            top_row: 0,
            left_col: 0,
            bottom_row: 0,
            right_col: 1,
        }],
    };
    let long = "철근콘크리트 기둥 및 보 배근 일람표 (지하 2층 ~ 지상 15층)";
    let mut report = TableReport {
        file: "tables.dxf".to_owned(),
        unit: Unit::Millimeters,
        tables: vec![
            table(&[(0, 0, "A/B:C\tD*E?[F]\nsecond line"), (1, 1, "=D13@150")]),
            table(&[(0, 0, long), (1, 0, "01")]),
            table(&[(0, 0, long), (0, 1, "covered"), (1, 0, "35.00%")]),
            table(&[]),
        ],
    };
    assert_eq!(report.tables[0].title(), "A/B:C\tD*E?[F]");
    assert_eq!(report.tables[3].title(), "");
    let bytes = tables_xlsx_bytes(&report).unwrap();
    let workbook = XlsxWorkbook::from_bytes(bytes, Default::default()).unwrap();
    let names = workbook.sheet_names();
    assert_eq!(names[0], "A_B_C_D_E__F_");
    assert_eq!(names[1], long.chars().take(31).collect::<String>());
    assert_eq!(
        names[2],
        format!("{}_2", long.chars().take(29).collect::<String>())
    );
    assert_eq!(names[3], "Table_4");
    for name in &names {
        assert!(
            name.chars().count() <= 31 && !name.contains(|c: char| c < ' '),
            "{name}"
        );
    }
    // Text stays text: no formula, no number, no lost leading zero.
    let first = sheet_texts(&workbook, names[0]);
    assert_eq!(first[0], (1, 1, "A/B:C\tD*E?[F]\nsecond line".to_owned()));
    assert_eq!(first[1], (2, 2, "=D13@150".to_owned()));
    assert_eq!(sheet_texts(&workbook, names[1])[1], (2, 1, "01".to_owned()));
    // A cell under a merge is not written.
    let third: Vec<_> = sheet_texts(&workbook, names[2]);
    assert_eq!(
        third.iter().map(|c| (c.0, c.1)).collect::<Vec<_>>(),
        [(1, 1), (2, 1)]
    );
    assert_eq!(third[1].2, "35.00%");
    assert!(
        workbook
            .view_meta()
            .sheets
            .iter()
            .all(|s| s.merges.len() == 1)
    );

    report.tables.clear();
    let error = tables_xlsx_bytes(&report).unwrap_err();
    assert_eq!(error.to_string(), "no tables were detected in this drawing");
    let error = tables_xlsx_bytes(&tables_of(NO_TABLES[0])).unwrap_err();
    assert_eq!(error.to_string(), "no tables were detected in this drawing");
}

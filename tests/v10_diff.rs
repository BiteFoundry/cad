//! v0.10 regressions for the Design Revision Summary `.docx` and the revision clouds of the Diff
//! PDF, on the two revisions of the demo office.

use std::path::{Path, PathBuf};

use bitefoundry_docx::{BodyBlock, DocxDocument, OpcConfig, TableData};
use cad::diff::{DiffOptions, DiffReport, diff_drawings};
use cad::load::load_drawing;
use cad::model::Unit;
use cad::pdf::{PdfOptions, diff_pdf_bytes};
use cad::report::{ReportLang, ReportOptions, diff_docx_bytes, write_diff_docx};
use cad::takeoff::{TakeoffDiff, TakeoffOptions, compute_takeoff, diff_takeoff};

const REV1: &str = "fixtures/local/demo-office-rev1.dxf";
const REV2: &str = "fixtures/local/demo-office-rev2.dxf";

/// The Diff of the two revisions, and their quantity delta in meters as the Diff workbook has it.
fn revisions() -> (DiffReport, TakeoffDiff) {
    let old = load_drawing(Path::new(REV1), None).unwrap();
    let new = load_drawing(Path::new(REV2), None).unwrap();
    let report = diff_drawings(&old, &new, DiffOptions::default());
    let old = compute_takeoff(&old, TakeoffOptions::default());
    let new = compute_takeoff(&new, TakeoffOptions::default());
    (report, diff_takeoff(&old, &new).in_unit(Unit::Meters))
}

fn paragraphs(doc: &DocxDocument) -> Vec<(Option<u8>, &str)> {
    let blocks = doc.blocks().iter();
    blocks
        .filter_map(|b| match b {
            BodyBlock::Paragraph(p) => Some((p.heading_level, p.text.as_str())),
            BodyBlock::Table(_) => None,
        })
        .collect()
}

fn tables(doc: &DocxDocument) -> Vec<&TableData> {
    let blocks = doc.blocks().iter();
    blocks
        .filter_map(|b| match b {
            BodyBlock::Table(table) => Some(table),
            BodyBlock::Paragraph(_) => None,
        })
        .collect()
}

fn cell_text(table: &TableData, row: usize, col: usize) -> &str {
    match &table.rows[row].cells[col].blocks[0] {
        BodyBlock::Paragraph(p) => &p.text,
        BodyBlock::Table(_) => panic!("nested table"),
    }
}

/// The value beside `label` in the two-column summary table.
fn summary_value<'a>(summary: &'a TableData, label: &str) -> &'a str {
    let row = (1..summary.rows.len()).find(|&row| cell_text(summary, row, 0) == label);
    cell_text(summary, row.unwrap_or_else(|| panic!("no row {label}")), 1)
}

#[test]
fn diff_docx_reopens_in_english_and_korean() {
    let (report, delta) = revisions();
    assert!(!report.clusters.is_empty() && !report.text_changes.is_empty());
    let block_rows = delta.blocks.iter().filter(|b| b.delta != 0).count();
    let layer_rows = delta.layers.iter();
    let layer_rows = layer_rows.filter(|l| l.delta_length != 0.0 || l.delta_area != 0.0);
    let layer_rows = layer_rows.count();
    assert!(block_rows > 0 && block_rows < delta.blocks.len());
    assert!(layer_rows > 0 && layer_rows < delta.layers.len());

    let english = [
        "Design Revision Summary",
        "Drawings: demo-office-rev1.dxf → demo-office-rev2.dxf",
        "Generated",
        "Summary",
        "Change Areas",
        "Text & Dimension Changes",
        "Block Quantity Changes",
        "Layer Quantity Changes (m, m²)",
        "Added",
        "Length delta (m)",
        "Extent (mm)",
    ];
    let korean = [
        "설계 변경 요약서",
        "도면: demo-office-rev1.dxf → demo-office-rev2.dxf",
        "작성",
        "변경 요약",
        "변경 영역",
        "문자·치수 변경",
        "블록 수량 증감",
        "레이어 물량 증감 (m, m²)",
        "추가",
        "길이 증감 (m)",
        "범위 (mm)",
    ];
    let stamp = Some("2026-12-25T03:25:25Z".to_string());
    for (lang, timestamp_utc, labels) in [
        (ReportLang::En, stamp, english),
        (ReportLang::Ko, None, korean),
    ] {
        let [title, drawings, generated, labels @ ..] = labels;
        let [headings @ .., added, length_delta, extent] = labels;
        let opts = ReportOptions {
            timestamp_utc,
            lang,
            ..ReportOptions::default()
        };
        let bytes = diff_docx_bytes(&report, &delta, &opts).unwrap();
        let doc = DocxDocument::from_bytes(bytes, OpcConfig::default()).unwrap();
        let page = doc.page_setup();
        assert_eq!((page.width_twips, page.height_twips), (11906, 16838));

        let paragraphs = paragraphs(&doc);
        let lines: Vec<&str> = paragraphs.iter().map(|p| p.1).collect();
        assert_eq!(lines[..2], [title, drawings]);
        assert!(
            lines[2].ends_with(": mm") && lines[3].ends_with(": 1 mm"),
            "{lines:?}"
        );
        // The time is printed when it is given, to the minute.
        let stamped = format!("{generated}: 2026-12-25 03:25 UTC");
        assert_eq!(
            lines.contains(&stamped.as_str()),
            opts.timestamp_utc.is_some()
        );
        assert!(opts.timestamp_utc.is_some() || lines.iter().all(|l| !l.starts_with(generated)));
        let level_2 = paragraphs.iter().filter(|p| p.0 == Some(2)).map(|p| p.1);
        assert_eq!(level_2.collect::<Vec<_>>(), headings);

        let tables = tables(&doc);
        let [summary, areas, texts, blocks, layers] = tables[..] else {
            panic!("{} tables", tables.len());
        };
        for table in &tables {
            assert_eq!(table.grid_cols_dxa.iter().sum::<u32>(), 10_204);
        }
        let n = &report.summary;
        assert_eq!(summary_value(summary, added), n.added.to_string());
        assert_eq!(
            summary_value(summary, headings[1]),
            report.clusters.len().to_string()
        );
        let length_delta = summary_value(summary, length_delta);
        assert_eq!(
            length_delta.parse::<f64>().unwrap(),
            (delta.delta_length * 1e3).round() / 1e3
        );

        assert_eq!(areas.rows.len(), 1 + report.clusters.len());
        assert_eq!(cell_text(areas, 0, 2), added);
        assert_eq!(cell_text(areas, 0, 6), extent);
        let first = &report.clusters[0];
        assert_eq!(cell_text(areas, 1, 0), "1");
        assert_eq!(cell_text(areas, 1, 1), first.item_count.to_string());
        assert!(cell_text(areas, 1, 6).starts_with(&format!("({:.2}, ", first.min_x)));

        assert_eq!(texts.rows.len(), 1 + report.text_changes.len());
        let first = &report.text_changes[0];
        assert_eq!(cell_text(texts, 1, 1), first.kind);
        assert_eq!(
            cell_text(texts, 1, 3),
            first.old_text.as_deref().unwrap_or_default()
        );
        assert_eq!(
            cell_text(texts, 1, 4),
            first.new_text.as_deref().unwrap_or_default()
        );

        // Only the blocks and layers whose quantities changed.
        assert_eq!(blocks.rows.len(), 1 + block_rows);
        assert_eq!(layers.rows.len(), 1 + layer_rows);
        let first = delta.blocks.iter().find(|b| b.delta != 0).unwrap();
        assert_eq!(cell_text(blocks, 1, 0), first.block_name);
        assert_eq!(cell_text(blocks, 1, 4), format!("{:+}", first.delta));

        // The overview is the only picture: a 1440 x 900 PNG printed 176 mm wide.
        let xml = String::from_utf8(doc.read_part_bytes("word/document.xml").unwrap()).unwrap();
        let extents: Vec<&str> = xml.split("<wp:extent ").skip(1).collect();
        assert_eq!(extents.len(), 1);
        assert!(
            extents[0].starts_with(r#"cx="6336000" cy="3960000""#),
            "{}",
            extents[0]
        );
        let id = xml
            .split("r:embed=\"")
            .nth(1)
            .unwrap()
            .split('"')
            .next()
            .unwrap();
        let rels = doc.read_part_bytes("word/_rels/document.xml.rels").unwrap();
        let rels = String::from_utf8(rels).unwrap();
        let rel = rels
            .split("<Relationship ")
            .find(|r| r.contains(&format!("\"{id}\"")));
        let target = rel.unwrap().split("Target=\"").nth(1).unwrap();
        let target = target
            .split('"')
            .next()
            .unwrap()
            .trim_start_matches("/word/");
        assert!(
            target.starts_with("media/") && target.ends_with(".png"),
            "{target}"
        );
        let media = doc.read_part_bytes(&format!("word/{target}")).unwrap();
        let png = image::load_from_memory(&media).unwrap();
        assert_eq!((png.width(), png.height()), (1440, 900));
    }
}

#[test]
fn write_diff_docx_saves_the_summary_with_a_given_title() {
    let (report, delta) = revisions();
    let dst = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("v10_diff/out/summary.docx");
    let opts = ReportOptions {
        title: Some("Office fit-out rev. 2".into()),
        ..ReportOptions::default()
    };
    write_diff_docx(&report, &delta, &opts, &dst).unwrap();
    let doc = DocxDocument::open(&dst).unwrap();
    assert_eq!(paragraphs(&doc)[0].1, "Office fit-out rev. 2");
    assert_eq!(tables(&doc).len(), 5);
}

#[test]
fn diff_pdf_draws_the_change_areas_of_the_two_revisions() {
    // `m2_pdf` reads the page and checks where every scallop lies.
    let (mut report, _) = revisions();
    let with_clouds = diff_pdf_bytes(&report, &PdfOptions::default()).unwrap();
    assert!(with_clouds.starts_with(b"%PDF-"));
    assert!(with_clouds.trim_ascii_end().ends_with(b"%%EOF"));
    report.clusters.clear();
    let without = diff_pdf_bytes(&report, &PdfOptions::default()).unwrap();
    assert!(with_clouds.len() > without.len());
}

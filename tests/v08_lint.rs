//! v0.8 regressions for `cad lint`: the fixed counts of the real drawings, every rule on small
//! drawings, the `/api/info` list, the workbook, and the CLI exit code.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use bitefoundry_xlsx::{CellValue, XlsxWorkbook};
use cad::lint::{
    LintFinding, LintOptions, LintReport, LintRules, Severity, lint_drawing,
    lint_xlsx_bytes_with_lang,
};
use cad::load::{load_drawing, load_drawing_bytes};
use cad::report::ReportLang;
use cad::workspace::build_tab_core;

const GROUND: &str = "fixtures/open/contoso-cc0/Ground.dwg";
const LEVEL_2: &str = "fixtures/open/contoso-cc0/Level_2.dwg";
const AC1032: &str = "fixtures/open/acadsharp-mit/sample_AC1032_ascii.dxf";
const BENCH_100K: &str = "fixtures/synth/bench_100k.dxf";
const MULTI_SHEET: &str = "fixtures/local/demo-multi-sheet.dxf";
const PIER: &str = "fixtures/local/sample-bridge-pier.dxf";

fn lint(path: &str) -> LintReport {
    let drawing = load_drawing(Path::new(path), None).unwrap();
    lint_drawing(&drawing, &LintOptions::default())
}

fn count(report: &LintReport, rule: &str) -> usize {
    let listed = report.findings.iter().filter(|f| f.rule == rule).count();
    let counted = report.by_rule.get(rule).copied().unwrap_or(0);
    assert_eq!(listed, counted, "{rule}");
    counted
}

/// A drawing in millimeters of the `sections`, written as `<code> <value>` lines.
fn dxf(sections: &str) -> Vec<u8> {
    let body = format!(
        "0 SECTION\n2 HEADER\n9 $ACADVER\n1 AC1015\n9 $INSUNITS\n70 4\n0 ENDSEC\n{sections}\n0 EOF"
    );
    let lines = body.lines().map(str::trim).filter(|l| !l.is_empty());
    let pairs = lines.map(|l| l.split_once(' ').unwrap_or((l, "")));
    let dxf: String = pairs
        .map(|(code, value)| format!("{code}\n{value}\n"))
        .collect();
    dxf.into_bytes()
}

fn lint_dxf(sections: &str, rules: Option<LintRules>) -> LintReport {
    let drawing = load_drawing_bytes("small.dxf", &dxf(sections), None).unwrap();
    lint_drawing(&drawing, &LintOptions { rules })
}

/// `(rule, layer, handle, detail)` of every finding, in report order.
fn rows(report: &LintReport) -> Vec<(&str, &str, &str, &str)> {
    fn row(f: &LintFinding) -> (&str, &str, &str, &str) {
        let handle = f.handle.as_deref().unwrap_or_default();
        (f.rule, f.layer.as_str(), handle, f.detail.as_str())
    }
    report.findings.iter().map(row).collect()
}

#[test]
fn real_drawings_keep_their_counts() {
    let ground = lint(GROUND);
    assert_eq!(count(&ground, "unclosed-polyline"), 0);
    assert_eq!(count(&ground, "duplicate-geometry"), 641);
    assert_eq!(count(&ground, "unit-assumed"), 1);

    // A copy inside a block counts once, however often the block is placed.
    let level_2 = lint(LEVEL_2);
    assert_eq!(count(&level_2, "unclosed-polyline"), 9);
    assert_eq!(count(&level_2, "duplicate-geometry"), 552);
}

#[test]
fn attribute_values_belong_to_their_insert() {
    let drawing = load_drawing(Path::new(AC1032), None).unwrap();
    // The ATTRIB texts on layer 0, and the layers of the INSERTs they follow.
    let (mut on_layer_0, mut insert_layers) = (Vec::new(), Vec::new());
    for attrs in &drawing.attrs {
        let entities = &drawing.entities;
        let at = entities.iter().position(|e| e.handle == attrs.handle);
        let at = at.unwrap();
        let values = entities[at + 1..].iter().take(attrs.values.len());
        let before = on_layer_0.len();
        on_layer_0.extend(values.filter(|e| e.style.layer == "0").map(|e| e.handle));
        if on_layer_0.len() > before {
            insert_layers.push(entities[at].style.layer.as_str());
        }
    }
    assert!(insert_layers.contains(&"Layer1"), "{insert_layers:?}");
    let report = lint_drawing(&drawing, &LintOptions::default());
    assert!(count(&report, "layer-zero") > 0);
    let flagged = report.findings.iter().filter(|f| f.rule == "layer-zero");
    for finding in flagged {
        let handle = u64::from_str_radix(finding.handle.as_deref().unwrap(), 16).unwrap();
        assert!(!on_layer_0.contains(&handle), "{finding:?}");
    }
}

#[test]
fn the_100k_benchmark_drawing_has_no_duplicates() {
    // `cad spike` writes the drawing, which is not kept in the repository.
    if !Path::new(BENCH_100K).exists() {
        let spike = Command::new(env!("CARGO_BIN_EXE_cad"))
            .args(["spike", "--fixtures", "fixtures"])
            .output()
            .unwrap();
        assert!(Path::new(BENCH_100K).exists(), "{spike:?}");
    }
    let report = lint(BENCH_100K);
    assert_eq!(count(&report, "duplicate-geometry"), 0);
    assert_eq!(report.summary.total, 0, "{:?}", report.by_rule);
}

#[test]
fn the_multi_sheet_demo_has_its_three_findings() {
    let report = lint(MULTI_SHEET);
    assert_eq!(count(&report, "layer-zero"), 1);
    assert_eq!(count(&report, "duplicate-geometry"), 1);
    assert_eq!(count(&report, "unclosed-polyline"), 1);
    // The unit is declared, and the blank REV of sheet A-102 is an attribute value.
    assert_eq!(count(&report, "unit-assumed"), 0);
    assert_eq!(count(&report, "empty-text"), 0);
    let n = report.summary;
    assert_eq!((n.errors, n.warnings, n.infos, n.total), (0, 3, 0, 3));
    let rules: Vec<_> = rows(&report).iter().map(|r| (r.0, r.1, r.3)).collect();
    let expected = [
        ("duplicate-geometry", "A-WALL", "LINE"),
        ("layer-zero", "0", "LINE"),
        ("unclosed-polyline", "S-CONC", "2.00 mm"),
    ];
    assert_eq!(rules, expected);
    let unclosed = &report.findings[2];
    assert_eq!(
        (unclosed.severity, unclosed.layout.as_str()),
        (Severity::Warning, "Model")
    );
    let bbox = unclosed.bbox.unwrap();
    assert_eq!((bbox.width(), bbox.height()), (1000.0, 1000.0));
}

#[test]
fn each_rule_fires_on_what_it_names_and_on_nothing_else() {
    let report = lint_dxf(
        "0 SECTION\n2 TABLES\n0 TABLE\n2 BLOCK_RECORD\n5 1\n70 3
        0 BLOCK_RECORD\n5 1F\n2 *Model_Space\n340 22
        0 BLOCK_RECORD\n5 1B\n2 *Paper_Space\n340 1E
        0 BLOCK_RECORD\n5 30\n2 DOOR\n340 0
        0 ENDTAB\n0 ENDSEC
        0 SECTION\n2 BLOCKS
        0 BLOCK\n8 0\n2 *Model_Space\n70 0\n10 0\n20 0\n0 ENDBLK\n8 0
        0 BLOCK\n8 0\n2 *Paper_Space\n70 0\n10 0\n20 0\n0 ENDBLK\n8 0
        0 BLOCK\n8 0\n2 DOOR\n70 2\n10 0\n20 0
        0 LINE\n5 31\n8 0\n10 0\n20 0\n11 9\n21 0
        0 LINE\n5 32\n8 0\n10 9\n20 0\n11 0\n21 0
        0 TEXT\n5 33\n8 0\n10 0\n20 5\n40 2\n1
        0 ENDBLK\n8 0
        0 ENDSEC
        0 SECTION\n2 ENTITIES
        0 INSERT\n5 A1\n8 A-DOOR\n66 1\n2 DOOR\n10 100\n20 0
        0 ATTRIB\n5 A2\n8 0\n10 100\n20 20\n40 3\n1 \n2 MARK\n70 0
        0 SEQEND\n5 A3\n8 A-DOOR
        0 INSERT\n5 A4\n8 A-DOOR\n2 DOOR\n10 200\n20 0
        0 INSERT\n5 A5\n8 0\n2 DOOR\n10 300\n20 0
        0 LWPOLYLINE\n5 B1\n8 A-WALL\n90 4\n70 0\n10 0\n20 100\n10 50\n20 100\n10 50\n20 150\n10 0\n20 100
        0 LWPOLYLINE\n5 B2\n8 A-WALL\n90 3\n70 0\n10 0\n20 200\n10 50\n20 200\n10 50\n20 210
        0 LWPOLYLINE\n5 B3\n8 A-WALL\n90 2\n70 0\n10 0\n20 300\n10 0\n20 300
        0 TEXT\n5 C1\n8 A-ANNO\n10 0\n20 400\n40 3\n1 \n0 TEXT\n5 C2\n8 A-ANNO\n10 0\n20 410\n40 3\n1 %%c50 pipe
        0 TEXT\n5 C3\n8 A-ANNO\n10 0\n20 420\n40 3\n1 %%x and more text than fits in a detail cell
        0 TEXT\n5 C4\n8 0\n10 0\n20 430\n40 3\n1 note
        0 TEXT\n5 C5\n67 1\n8 A-ANNO\n10 0\n20 0\n40 3\n1 \n0 ENDSEC
        0 SECTION\n2 OBJECTS
        0 LAYOUT\n5 1E\n330 0\n100 AcDbPlotSettings\n1 page\n100 AcDbLayout\n1 Sheet\n330 1B
        0 LAYOUT\n5 22\n330 0\n100 AcDbPlotSettings\n1 page\n100 AcDbLayout\n1 Model\n330 1F
        0 ENDSEC",
        None,
    );
    let expected = [
        // The second line of the block lies on the first: once for three placements.
        ("duplicate-geometry", "A-DOOR", "32", "LINE"),
        // A text on layer 0, but neither an INSERT nor the attribute value of one.
        ("layer-zero", "0", "C4", "TEXT"),
        (
            "suspicious-text",
            "A-ANNO",
            "C3",
            "%%x and more text than fits in a",
        ),
        // Ends that meet without the closed flag; a gap of 10 on a length of 60 is a shape.
        ("unclosed-polyline", "A-WALL", "B1", ""),
        // The blank text of the block in each placement, and the blank texts of each space.
        ("empty-text", "0", "33", ""),
        ("empty-text", "A-ANNO", "C1", ""),
        ("empty-text", "A-DOOR", "33", ""),
        ("empty-text", "A-DOOR", "33", ""),
        ("empty-text", "A-ANNO", "C5", ""),
    ];
    assert_eq!(rows(&report), expected);
    let layouts: Vec<_> = report.findings.iter().map(|f| f.layout.as_str()).collect();
    assert_eq!(layouts[6..], ["Model", "Model", "Sheet"]);
    let n = report.summary;
    assert_eq!((n.errors, n.warnings, n.infos, n.total), (0, 4, 5, 9));
}

#[test]
fn a_layer_standard_adds_layer_name_errors() {
    let entities = "0 SECTION\n2 ENTITIES
        0 LINE\n5 A1\n8 A-WALL\n10 0\n20 0\n11 9\n21 0
        0 LINE\n5 A2\n8 s-col\n10 0\n20 1\n11 9\n21 1
        0 LINE\n5 A3\n8 TEMP\n10 0\n20 2\n11 9\n21 2
        0 LINE\n5 A4\n8 Defpoints\n10 0\n20 3\n11 9\n21 3
        0 LINE\n5 A5\n8 A-DEMO\n10 0\n20 4\n11 9\n21 4
        0 ENDSEC";
    assert_eq!(count(&lint_dxf(entities, None), "layer-name"), 0);
    let rules: LintRules = serde_json::from_str(
        r#"{ "allowed_layer_prefixes": ["A-", "S-"], "forbidden_layers": ["a-demo"] }"#,
    )
    .unwrap();
    let report = lint_dxf(entities, Some(rules));
    let expected = [
        ("layer-name", "A-DEMO", "", "forbidden layer"),
        ("layer-name", "TEMP", "", "prefix not allowed"),
    ];
    assert_eq!(rows(&report), expected);
    assert_eq!(report.findings[0].severity, Severity::Error);
    assert_eq!(report.summary.errors, 2);

    // Layer 0 needs no prefix, and is refused only by name.
    let forbid_0 = LintRules {
        forbidden_layers: vec!["0".to_owned()],
        ..LintRules::default()
    };
    let on_0 = "0 SECTION\n2 ENTITIES\n0 LINE\n5 A1\n8 0\n10 0\n20 0\n11 9\n21 0\n0 ENDSEC";
    let only_prefixes = LintRules {
        allowed_layer_prefixes: vec!["A-".to_owned()],
        ..LintRules::default()
    };
    assert_eq!(count(&lint_dxf(on_0, Some(only_prefixes)), "layer-name"), 0);
    assert_eq!(count(&lint_dxf(on_0, Some(forbid_0)), "layer-name"), 1);
    // A misspelled key is refused instead of switching the rule off.
    assert!(serde_json::from_str::<LintRules>(r#"{ "allowed_prefixes": ["A-"] }"#).is_err());
}

#[test]
fn info_lists_at_most_100_findings_of_each_rule() {
    let drawing = load_drawing(Path::new(GROUND), None).unwrap();
    let tab = build_tab_core(drawing, None, true);
    let lint = &tab.info["lint"];
    assert_eq!(lint["by_rule"]["duplicate-geometry"], 641);
    assert_eq!(lint["summary"]["total"], 642);
    assert_eq!(lint["summary"]["warnings"], 642);
    let findings = lint["findings"].as_array().unwrap();
    let of_rule = |rule: &str| findings.iter().filter(|f| f["rule"] == rule).count();
    assert_eq!(of_rule("duplicate-geometry"), 100);
    // The noisy rule does not push the others out.
    assert_eq!(of_rule("unit-assumed"), 1);
    assert_eq!(findings.len(), 101);
    assert!(lint.get("truncated").is_none());

    let finding = &findings[0];
    let keys: Vec<_> = finding.as_object().unwrap().keys().collect();
    let expected = [
        "bbox", "detail", "handle", "layer", "layout", "rule", "severity",
    ];
    assert_eq!(keys, expected);
    assert_eq!(finding["severity"], "warning");
    assert_eq!(finding["layout"], "Model");
    assert!(finding["bbox"]["min_x"].is_f64());
    let assumed = findings
        .iter()
        .find(|f| f["rule"] == "unit-assumed")
        .unwrap();
    assert_eq!(
        (&assumed["detail"], &assumed["bbox"]),
        (&"mm".into(), &serde_json::Value::Null)
    );
}

fn work_dir(test: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("v08_lint_{test}"));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

/// The text cells of each sheet of the workbook at `path`, by sheet name.
fn sheet_texts(path: &Path) -> Vec<(String, Vec<String>)> {
    let workbook = XlsxWorkbook::open(path).unwrap();
    let texts = |name: &String| {
        let sheet = workbook.read_sheet(name).unwrap();
        let cells = sheet.cells.values().filter_map(|cell| match &cell.value {
            CellValue::Text(text) => Some(text.clone()),
            _ => None,
        });
        (name.clone(), cells.collect())
    };
    let names: Vec<String> = workbook
        .sheet_names()
        .iter()
        .map(|n| n.to_string())
        .collect();
    names.iter().map(texts).collect()
}

#[test]
fn the_workbook_lists_summary_and_findings_in_the_language_asked_for() {
    let dir = work_dir("xlsx");
    let report = lint(MULTI_SHEET);
    let path = dir.join("ko.xlsx");
    fs::write(
        &path,
        lint_xlsx_bytes_with_lang(&report, ReportLang::Ko).unwrap(),
    )
    .unwrap();
    let sheets = sheet_texts(&path);
    let names: Vec<_> = sheets.iter().map(|(name, _)| name.as_str()).collect();
    assert_eq!(names, ["Summary", "Findings"]);
    let (summary, findings) = (&sheets[0].1, &sheets[1].1);
    for text in ["항목", "경고", "닫히지 않은 폴리라인", MULTI_SHEET] {
        assert!(summary.iter().any(|t| t == text), "{text}: {summary:?}");
    }
    for text in ["심각도", "레이어", "unclosed-polyline", "2.00 mm", "S-CONC"] {
        assert!(findings.iter().any(|t| t == text), "{text}: {findings:?}");
    }

    let english = dir.join("en.xlsx");
    fs::write(
        &english,
        lint_xlsx_bytes_with_lang(&report, ReportLang::En).unwrap(),
    )
    .unwrap();
    let findings = &sheet_texts(&english)[1].1;
    assert!(findings.iter().any(|t| t == "Severity"), "{findings:?}");
    // Ends that meet have no gap to print.
    let met = lint_dxf(
        "0 SECTION\n2 ENTITIES
        0 LWPOLYLINE\n5 B1\n8 W\n90 4\n70 0\n10 0\n20 0\n10 5\n20 0\n10 5\n20 5\n10 0\n20 0
        0 ENDSEC",
        None,
    );
    fs::write(
        &english,
        lint_xlsx_bytes_with_lang(&met, ReportLang::En).unwrap(),
    )
    .unwrap();
    let findings = &sheet_texts(&english)[1].1;
    assert!(
        findings.iter().any(|t| t == "missing closed flag"),
        "{findings:?}"
    );
}

#[test]
fn the_cli_prints_findings_writes_the_workbook_and_fails_on_request() {
    let dir = work_dir("cli");
    let cad = |args: &[&str]| {
        let run = Command::new(env!("CARGO_BIN_EXE_cad"))
            .arg("lint")
            .args(args)
            .output()
            .unwrap();
        let stdout = String::from_utf8(run.stdout).unwrap();
        (run.status.code(), stdout)
    };
    let (code, text) = cad(&[MULTI_SHEET]);
    assert_eq!(code, Some(0));
    assert!(
        text.contains("Findings: 3 (errors=0 warnings=3 infos=0)"),
        "{text}"
    );
    assert!(
        text.contains("warning: unclosed-polyline Model:S-CONC:"),
        "{text}"
    );

    // The built-in rules never report an error.
    assert_eq!(cad(&[MULTI_SHEET, "--fail-on", "error"]).0, Some(0));
    assert_eq!(cad(&[MULTI_SHEET, "--fail-on", "warning"]).0, Some(2));

    let rules = dir.join("rules.json");
    fs::write(&rules, r#"{ "allowed_layer_prefixes": ["A-", "S-"] }"#).unwrap();
    let (rules, xlsx) = (rules.to_str().unwrap(), dir.join("lint.xlsx"));
    let (code, json) = cad(&[PIER, "--rules", rules, "--json", "--fail-on", "error"]);
    assert_eq!(code, Some(2));
    let report: serde_json::Value = serde_json::from_str(&json).unwrap();
    assert!(
        report["by_rule"]["layer-name"].as_u64().unwrap() > 0,
        "{json}"
    );
    assert_eq!(report["summary"]["errors"], report["by_rule"]["layer-name"]);
    assert_eq!(report["findings"][0]["severity"], "error");
    // The same standard passes a drawing that follows it.
    assert_eq!(
        cad(&[MULTI_SHEET, "--rules", rules, "--fail-on", "error"]).0,
        Some(0)
    );

    let (code, _) = cad(&[MULTI_SHEET, "--xlsx", xlsx.to_str().unwrap()]);
    assert_eq!(code, Some(0));
    let names: Vec<_> = sheet_texts(&xlsx)
        .into_iter()
        .map(|(name, _)| name)
        .collect();
    assert_eq!(names, ["Summary", "Findings"]);
    // The workbook never replaces the drawing or the rules.
    assert_eq!(cad(&[MULTI_SHEET, "--xlsx", MULTI_SHEET]).0, Some(1));
    assert_eq!(
        cad(&[MULTI_SHEET, "--rules", rules, "--xlsx", rules]).0,
        Some(1)
    );
}

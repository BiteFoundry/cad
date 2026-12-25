//! v0.10 `cad sanitize`: the open corpus and inline Korean drawings come back with the same entities
//! and text but without author, path, printer or third-party metadata; `--drop-layer` deletes a
//! layer with everything on it; unsafe requests are refused before anything is written.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::io::Cursor;
use std::path::{Path, PathBuf};

use acadrust::objects::{ObjectType, XRecordValue};
use acadrust::{CadDocument, DwgReadOptions, DwgReader, DxfReader, DxfWriter, EntityType};
use cad::load::load_raw;
use cad::model::{CadEntity, Drawing, EntityKind};
use cad::sanitize::{SanitizeOptions, SanitizeReport, write_sanitized};

/// `(fixture, object types the round trip changes the count of)`. Every drawing with an
/// `ACAD_LAST_SAVED_VERSION_INFO` record loses that XRecord; R2000 has no MLEADERSTYLE or TABLESTYLE
/// objects, so acadrust's AC1015 writer leaves them and their two dictionaries out.
const CORPUS: [(&str, &[(&str, i64)]); 13] = [
    ("open/contoso-cc0/Ground.dwg", &[]),
    ("open/contoso-cc0/Level_2.dwg", &[]),
    (
        "open/acadsharp-mit/sample_AC1015.dwg",
        &[
            ("Dictionary", -2),
            ("MultiLeaderStyle", -2),
            ("TableStyle", -1),
            ("XRecord", -1),
        ],
    ),
    ("open/acadsharp-mit/sample_AC1018.dwg", &[("XRecord", -1)]),
    ("open/acadsharp-mit/sample_AC1021.dwg", &[("XRecord", -1)]),
    ("open/acadsharp-mit/sample_AC1024.dwg", &[("XRecord", -1)]),
    ("open/acadsharp-mit/sample_AC1027.dwg", &[("XRecord", -1)]),
    ("open/acadsharp-mit/sample_AC1032.dwg", &[("XRecord", -1)]),
    (
        "open/acadsharp-mit/sample_AC1032_ascii.dxf",
        &[("XRecord", -1)],
    ),
    (
        "open/acadsharp-mit/sample_AC1032_binary.dxf",
        &[("XRecord", -1)],
    ),
    ("local/demo-multi-sheet.dxf", &[]),
    ("local/demo-office-rev2.dxf", &[]),
    ("local/sample-bridge-pier.dxf", &[]),
];

/// User names, a user path and printer names the corpus really carries.
const LEAKS: [&str; 6] = [
    "alber",
    "Brendanc",
    "MON-MUR",
    "HP OfficeJet",
    "HP LaserJet",
    r"C:\Users\",
];

const BINARY_DXF: &[u8] = b"AutoCAD Binary DXF";

fn fixture(rel: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("fixtures")
        .join(rel)
}

/// A fresh, empty directory for one test.
fn work_dir(test: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("v10_sanitize_{test}"));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn options(drop_layers: &[&str]) -> SanitizeOptions {
    SanitizeOptions {
        drop_layers: drop_layers.iter().map(|l| (*l).to_owned()).collect(),
        ..SanitizeOptions::default()
    }
}

/// Sanitize `input` to a file of the same name in `dir`.
fn sanitize(input: &Path, dir: &Path, opts: &SanitizeOptions) -> (PathBuf, SanitizeReport) {
    let output = dir.join(input.file_name().unwrap());
    let report = write_sanitized(input, &output, opts)
        .unwrap_or_else(|e| panic!("{}: {e:#}", input.display()));
    (output, report)
}

fn read_doc(path: &Path) -> CadDocument {
    let bytes = std::fs::read(path).unwrap();
    if path.extension().unwrap() == "dwg" {
        let options = DwgReadOptions::default().without_roundtrip_data();
        DwgReader::from_stream_with_options(Cursor::new(bytes), options)
            .read()
            .unwrap()
    } else {
        let reader = DxfReader::from_reader(Cursor::new(bytes)).unwrap();
        reader.read().unwrap()
    }
}

/// Build a DXF from `code value` lines.
fn dxf(body: &str) -> Vec<u8> {
    let lines = body.lines().map(str::trim).filter(|l| !l.is_empty());
    lines
        .map(|l| l.split_once(' ').unwrap())
        .flat_map(|(code, value)| format!("{code}\r\n{value}\r\n").into_bytes())
        .collect()
}

fn write_input(dir: &Path, name: &str, bytes: &[u8]) -> PathBuf {
    let path = dir.join("in").join(name);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, bytes).unwrap();
    path
}

/// Every entity of the drawing: model space, layouts and block definitions.
fn all_entities(d: &Drawing) -> impl Iterator<Item = &CadEntity> {
    let layouts = d.layouts.iter().flat_map(|l| &l.entities);
    let blocks = d.blocks.iter().flat_map(|b| &b.entities);
    d.entities.iter().chain(layouts).chain(blocks)
}

/// Decoded text as `cad::load` shows it, attribute values included.
fn texts(d: &Drawing) -> Vec<String> {
    let entity_text = all_entities(d).filter_map(|e| match &e.kind {
        EntityKind::Text { content, .. } => Some(content.to_string()),
        _ => None,
    });
    let attrs = d.attrs.iter().flat_map(|a| &a.values);
    entity_text
        .chain(attrs.map(|(tag, value)| format!("{tag}={value}")))
        .collect()
}

/// How many entities and attribute sets sit on each layer.
fn layer_uses(d: &Drawing) -> BTreeMap<String, usize> {
    let mut uses = BTreeMap::new();
    let layers = all_entities(d).map(|e| &e.style.layer);
    for layer in layers.chain(d.attrs.iter().map(|a| &a.layer)) {
        *uses.entry(layer.to_string()).or_default() += 1;
    }
    uses
}

/// The variant name of an object, or the type name of one acadrust keeps opaque.
fn object_kind(object: &ObjectType) -> String {
    struct Ident(String);
    impl std::fmt::Write for Ident {
        fn write_str(&mut self, s: &str) -> std::fmt::Result {
            for c in s.chars() {
                if !c.is_alphanumeric() {
                    return Err(std::fmt::Error);
                }
                self.0.push(c);
            }
            Ok(())
        }
    }
    if let ObjectType::Unknown { type_name, .. } = object {
        return format!("object:{type_name}");
    }
    let mut name = Ident(String::new());
    let _ = write!(name, "{object:?}");
    name.0
}

fn object_histogram(doc: &CadDocument) -> BTreeMap<String, i64> {
    let mut histogram = BTreeMap::new();
    for object in doc.objects.values() {
        *histogram.entry(object_kind(object)).or_default() += 1;
    }
    histogram
}

fn gradient_hatches(doc: &CadDocument) -> usize {
    let gradient = |e: &&EntityType| matches!(e, EntityType::Hatch(h) if h.gradient_color.enabled);
    doc.entities().filter(gradient).count()
}

/// XDATA records per application, on entities, attributes, objects and table records.
fn xdata_apps(doc: &CadDocument) -> BTreeMap<String, usize> {
    let mut apps = BTreeMap::new();
    let mut count = |xdata: &acadrust::xdata::ExtendedData| {
        for record in xdata.records() {
            *apps.entry(record.application_name.clone()).or_default() += 1;
        }
    };
    for entity in doc.entities() {
        count(&entity.common().extended_data);
        if let EntityType::Insert(insert) = entity {
            (insert.attributes.iter()).for_each(|a| count(&a.common.extended_data));
        }
    }
    doc.object_xdata.values().for_each(count);
    apps
}

/// Which of [`LEAKS`] the document still holds anywhere the ASCII DXF writer prints a string.
fn leaked(doc: &CadDocument) -> Vec<&'static str> {
    let dump = DxfWriter::new(doc).write_to_vec().unwrap();
    let dump = String::from_utf8_lossy(&dump).to_lowercase();
    let found = |leak: &&str| dump.contains(&leak.to_lowercase());
    LEAKS.into_iter().filter(found).collect()
}

/// Entities and INSERT attributes on `layer`, whatever its case, in every space and block.
fn layer_count(doc: &CadDocument, layer: &str) -> usize {
    let mut layers = Vec::new();
    for entity in doc.entities() {
        layers.push(&entity.common().layer);
        if let EntityType::Insert(insert) = entity {
            layers.extend(insert.attributes.iter().map(|a| &a.common.layer));
        }
    }
    let on_layer = |l: &&&String| l.eq_ignore_ascii_case(layer);
    layers.iter().filter(on_layer).count()
}

fn contains(haystack: &[u8], needle: &[u8]) -> bool {
    haystack.windows(needle.len()).any(|w| w == needle)
}

/// The same drawing through `cad::load`: handles, styles, geometry, decoded text and attributes.
fn assert_same_drawing(rel: &str, input: &Path, output: &Path) {
    let (a, b) = (
        load_raw(input, None).unwrap(),
        load_raw(output, None).unwrap(),
    );
    assert!(a.entities == b.entities, "{rel}: model entities differ");
    assert_eq!(a.blocks.len(), b.blocks.len(), "{rel}: block count");
    for (x, y) in a.blocks.iter().zip(&b.blocks) {
        assert!(
            x.name == y.name && x.entities == y.entities,
            "{rel}: block {}",
            x.name
        );
    }
    assert_eq!(a.layouts.len(), b.layouts.len(), "{rel}: layout count");
    for (x, y) in a.layouts.iter().zip(&b.layouts) {
        assert!(
            x.name == y.name && x.entities == y.entities,
            "{rel}: layout {}",
            x.name
        );
    }
    assert!(a.layers == b.layers, "{rel}: layers differ");
    assert!(a.attrs == b.attrs, "{rel}: attributes differ");
    assert!(texts(&a) == texts(&b), "{rel}: text differs");
    assert_eq!(
        (&a.version, &a.code_page, a.unit),
        (&b.version, &b.code_page, b.unit),
        "{rel}"
    );
}

/// Nothing that names a person, a machine path or a printer is left in the reloaded output.
fn assert_scrubbed(rel: &str, output: &Path, report: &SanitizeReport) {
    let doc = read_doc(output);
    assert_eq!(leaked(&doc), [""; 0], "{rel}");
    let bytes = std::fs::read(output).unwrap();
    for leak in LEAKS {
        let wide: Vec<u8> = leak.encode_utf16().flat_map(u16::to_le_bytes).collect();
        assert!(
            !contains(&bytes, leak.as_bytes()) && !contains(&bytes, &wide),
            "{rel}: {leak} in the file bytes"
        );
    }

    assert_eq!(doc.summary_info, Default::default(), "{rel}");
    let h = &doc.header;
    assert_eq!(
        (h.last_saved_by.as_str(), h.hyperlink_base.as_str()),
        ("", ""),
        "{rel}"
    );
    assert!(doc.preview.is_none(), "{rel}: preview");
    assert!(doc.file_dependencies.is_empty(), "{rel}");
    for block in doc.block_records.iter() {
        assert!(
            block.preview_data.is_empty() && block.description.is_empty(),
            "{rel}: block {}",
            block.name
        );
        assert!(!block.xref_path.contains(['\\', '/']), "{rel}");
    }
    for layer in doc.layers.iter() {
        assert_eq!(layer.description, "", "{rel}: layer {}", layer.name);
    }
    for style in doc.text_styles.iter() {
        let fonts = [&style.font_file, &style.big_font_file];
        assert!(!fonts.iter().any(|f| f.contains(['\\', '/'])), "{rel}");
    }

    let root = doc.named_objects_dictionary();
    assert!(
        !root.is_some_and(|d| d.contains_key("ACAD_LAST_SAVED_VERSION_INFO")),
        "{rel}"
    );
    let props = root.and_then(|d| d.get("DWGPROPS"));
    if let Some(ObjectType::XRecord(props)) = props.and_then(|h| doc.objects.get(&h)) {
        for entry in &props.entries {
            let empty = match &entry.value {
                XRecordValue::String(text) => text.is_empty() || text == "DWGPROPS COOKIE",
                XRecordValue::Double(time) => *time == 0.0,
                _ => true,
            };
            assert!(empty, "{rel}: DWGPROPS {entry:?}");
        }
    }
    for (handle, object) in &doc.objects {
        match object {
            ObjectType::Layout(layout) => {
                // A DXF layout written without a printer code reads back with no printer at all.
                let printer = layout.plot_printer_name.as_str();
                assert!(matches!(printer, "" | "none_device"), "{rel}: {printer}");
                assert_eq!(layout.plot_style_sheet, "", "{rel}: {}", layout.name);
                let xdata = doc.object_xdata(*handle);
                assert!(
                    xdata.is_none_or(|x| x.get_record("ACAD_PSEXT").is_none()),
                    "{rel}"
                );
            }
            ObjectType::ImageDefinition(i) => {
                assert!(!i.file_name.contains(['\\', '/']), "{rel}");
            }
            ObjectType::UnderlayDefinition(u) => {
                assert!(!u.file_path.contains(['\\', '/']), "{rel}");
            }
            _ => {}
        }
    }

    // What stays opaque is still in the file, and the report says so.
    let opaque = |(kind, _): &(&String, &i64)| kind.starts_with("object:");
    let in_file: Vec<(String, usize)> = (object_histogram(&doc).iter())
        .filter(opaque)
        .map(|(kind, n)| (kind.clone(), *n as usize))
        .collect();
    let reported: Vec<(String, usize)> = (report.kept_opaque.iter())
        .filter(|(kind, _)| kind.starts_with("object:"))
        .map(|(kind, n)| (kind.clone(), *n))
        .collect();
    assert_eq!(in_file, reported, "{rel}");
}

#[test]
fn corpus_round_trips_unchanged_and_scrubbed() {
    let dir = work_dir("corpus");
    for (rel, object_loss) in CORPUS {
        let input = fixture(rel);
        let source = std::fs::read(&input).unwrap();
        let (output, report) = sanitize(&input, &dir, &SanitizeOptions::default());
        assert_eq!(
            std::fs::read(&input).unwrap(),
            source,
            "{rel}: input changed"
        );

        let written = std::fs::read(&output).unwrap();
        let format = match (rel.ends_with(".dwg"), source.starts_with(BINARY_DXF)) {
            (true, _) => "dwg",
            (_, true) => "dxf_binary",
            (_, false) => "dxf_ascii",
        };
        assert_eq!(report.format, format, "{rel}");
        assert_eq!(
            written.starts_with(BINARY_DXF),
            format == "dxf_binary",
            "{rel}"
        );

        assert_same_drawing(rel, &input, &output);
        let (before, after) = (read_doc(&input), read_doc(&output));
        assert_eq!(before.entities().count(), after.entities().count(), "{rel}");
        assert_eq!(gradient_hatches(&before), gradient_hatches(&after), "{rel}");
        assert_eq!(before.header.code_page, after.header.code_page, "{rel}");
        let mut objects = object_histogram(&before);
        for (kind, lost) in object_loss {
            *objects.get_mut(*kind).unwrap() += lost;
        }
        objects.retain(|_, n| *n != 0);
        assert_eq!(objects, object_histogram(&after), "{rel}");

        assert_scrubbed(rel, &output, &report);
        // The detector is not blind: the acadsharp and contoso drawings do carry those names.
        if rel.starts_with("open/") {
            assert!(!leaked(&before).is_empty(), "{rel}");
            assert!(report.header_fields_cleared > 0, "{rel}");
        }
    }
}

#[test]
fn r2000_keeps_gradient_hatches_and_reports_opaque_objects() {
    let dir = work_dir("r2000");
    let input = fixture("open/acadsharp-mit/sample_AC1015.dwg");
    let (output, report) = sanitize(&input, &dir, &SanitizeOptions::default());
    let (before, after) = (read_doc(&input), read_doc(&output));

    // The gradient lives in GradientColor*ACI XDATA here: stripping it turns both into solid fills.
    assert_eq!(
        (gradient_hatches(&before), gradient_hatches(&after)),
        (2, 2)
    );
    assert_eq!(
        leaked(&before),
        ["alber", "MON-MUR", "HP LaserJet", r"C:\Users\"]
    );
    // R2000 keeps author and dates in the DWGPROPS record, and the path in the last-saved one.
    assert_eq!(report.xrecords_scrubbed, 2);
    assert_eq!(report.kept_opaque.get("object:DATATABLE"), Some(&2));
    assert_eq!(report.kept_opaque.get("appid:MY_APP"), Some(&1));
    assert!(report.preview_removed);
    assert!(before.layers.iter().any(|l| !l.description.is_empty()));
    let raw = |doc: &CadDocument| {
        let data = doc.objects.values().filter_map(|o| match o {
            ObjectType::Unknown { raw_dwg_data, .. } => raw_dwg_data.clone(),
            _ => None,
        });
        let mut data: Vec<Vec<u8>> = data.collect();
        data.sort();
        data
    };
    assert_eq!(raw(&before).len(), 2);
    assert_eq!(raw(&before), raw(&after));
}

#[test]
fn third_party_xdata_goes_unless_kept_and_autodesk_xdata_stays() {
    let dir = work_dir("xdata");
    let input = fixture("open/acadsharp-mit/sample_AC1032.dwg");
    let autodesk = |app: &str| {
        let app = app.to_ascii_lowercase();
        app.starts_with("ac") || app.starts_with("gradientcolor")
    };
    // The plotter record goes either way: it names the printer.
    let mut before = xdata_apps(&read_doc(&input));
    let plotters = before.remove("ACAD_PSEXT").unwrap();
    assert!(before.contains_key("MY_APP") && before.contains_key("AcadAnnotative"));

    let (output, report) = sanitize(&input, &dir, &SanitizeOptions::default());
    let mut expected = before.clone();
    expected.retain(|app, _| autodesk(app));
    assert_eq!(xdata_apps(&read_doc(&output)), expected);
    let third_party: usize = before.values().sum::<usize>() - expected.values().sum::<usize>();
    assert_eq!(report.xdata_records_removed, third_party + plotters);

    let kept = SanitizeOptions {
        keep_third_party_xdata: true,
        ..SanitizeOptions::default()
    };
    let (output, report) = sanitize(&input, &work_dir("xdata_kept"), &kept);
    assert_eq!(xdata_apps(&read_doc(&output)), before);
    assert_eq!(report.xdata_records_removed, plotters);
    assert_eq!(leaked(&read_doc(&output)), [""; 0]);
}

#[test]
fn korean_text_survives_in_cp949_and_utf8() {
    let dir = work_dir("korean");
    // CP949: 교각 = B1B3 B0A2, 균열 = B1D5 BFAD, 철근노출 = C3B6 B1D9 B3EB C3E2.
    let mut cp949 =
        b"0\nSECTION\n2\nHEADER\n9\n$ACADVER\n1\nAC1015\n9\n$DWGCODEPAGE\n3\nANSI_949\n\
        0\nENDSEC\n0\nSECTION\n2\nENTITIES\n0\nTEXT\n8\n"
            .to_vec();
    cp949.extend(b"\xB1\xB3\xB0\xA2\n10\n0.0\n20\n0.0\n40\n2.5\n1\n\xB1\xD5\xBF\xAD 0.3mm\n");
    cp949.extend(b"0\nTEXT\n8\n0\n10\n9.0\n20\n0.0\n40\n2.5\n1\n\\M+3B1B3\\M+3B0A2 \\U+AC00\n");
    cp949.extend(b"0\nMTEXT\n8\n0\n10\n0.0\n20\n9.0\n40\n2.5\n1\n");
    cp949.extend(b"\xC3\xB6\xB1\xD9\xB3\xEB\xC3\xE2\n0\nENDSEC\n0\nEOF\n");
    let utf8 = dxf(r"0 SECTION
        2 HEADER
        9 $ACADVER
        1 AC1032
        0 ENDSEC
        0 SECTION
        2 ENTITIES
        0 MTEXT
        8 결함
        10 1.0
        20 2.0
        40 2.5
        71 5
        1 {\fMalgun Gothic|b1;균열폭} \C1;0.3mm\P보수 필요
        0 ENDSEC
        0 EOF");

    // Each drawing reads the same before and after: code page, layer name and decoded text.
    let check = |name: &str, bytes: &[u8], (code_page, layer): (&str, &str), text: &[&str]| {
        let input = write_input(&dir, name, bytes);
        let (output, _) = sanitize(&input, &dir, &SanitizeOptions::default());
        for path in [&input, &output] {
            let d = load_raw(path, None).unwrap();
            assert_eq!(d.code_page, code_page, "{name}");
            assert_eq!(d.entities[0].style.layer, layer, "{name}");
            assert_eq!(texts(&d), text, "{name}");
        }
        assert_same_drawing(name, &input, &output);
    };
    let text = ["균열 0.3mm", "교각 가", "철근노출"];
    check("cp949.dxf", &cp949, ("ANSI_949", "교각"), &text);
    let text = ["균열폭 0.3mm\n보수 필요"];
    check("utf8.dxf", &utf8, ("ANSI_1252", "결함"), &text);
}

#[test]
fn drop_layer_deletes_entities_block_entities_attributes_and_the_layer() {
    let input = fixture("local/demo-office-rev2.dxf");
    let before = load_raw(&input, None).unwrap();
    let uses = layer_uses(&before);
    let in_blocks = |layer: &str| {
        let entities = before.blocks.iter().flat_map(|b| &b.entities);
        entities.filter(|e| e.style.layer == layer).count()
    };
    // Most of the dimension layer is inside block definitions, and the title layer holds attributes.
    assert_eq!((uses["A-DIM"], in_blocks("A-DIM")), (28, 24));
    assert!(before.attrs.iter().any(|a| a.layer == "A-TITLE"));

    for layer in ["A-ANNO", "A-TITLE", "A-DIM"] {
        let dir = work_dir(&format!("drop_{layer}"));
        // Layer names match whatever their case.
        let (output, report) = sanitize(&input, &dir, &options(&[&layer.to_lowercase()]));
        assert_eq!(report.layers_dropped, 1, "{layer}");
        let dropped = layer_count(&read_doc(&input), layer);
        assert!(dropped > 0, "{layer}");
        assert_eq!(report.entities_dropped, dropped, "{layer}");

        let after = load_raw(&output, None).unwrap();
        let mut expected = uses.clone();
        expected.remove(layer);
        assert_eq!(layer_uses(&after), expected, "{layer}");
        assert!(!after.layers.contains_key(layer), "{layer}");
        assert_eq!(after.blocks.len(), before.blocks.len(), "{layer}");

        let doc = read_doc(&output);
        assert_eq!(layer_count(&doc, layer), 0, "{layer}");
        assert!(doc.layers.get(layer).is_none(), "{layer}");
        assert_eq!(doc.header.current_layer_name, "0", "{layer}");
        let written = String::from_utf8(std::fs::read(&output).unwrap()).unwrap();
        assert!(!written.lines().any(|l| l.trim() == layer), "{layer}");
    }
}

#[test]
fn drop_layer_takes_undeclared_layers_and_resets_markers_and_the_current_layer() {
    let dir = work_dir("drop_ghost");
    // TEMP is declared, current, frozen in a viewport, and holds the markers of block B; GHOST is
    // only drawn on.
    let input = write_input(
        &dir,
        "ghost.dxf",
        &dxf(r"0 SECTION
        2 HEADER
        9 $ACADVER
        1 AC1027
        9 $CLAYER
        8 TEMP
        0 ENDSEC
        0 SECTION
        2 TABLES
        0 TABLE
        2 LAYER
        0 LAYER
        2 0
        70 0
        0 LAYER
        5 A1
        2 TEMP
        70 0
        0 ENDTAB
        0 ENDSEC
        0 SECTION
        2 BLOCKS
        0 BLOCK
        8 TEMP
        2 B
        70 2
        10 0.0
        20 0.0
        0 LINE
        8 0
        10 0.0
        20 0.0
        11 1.0
        21 1.0
        0 ATTDEF
        8 0
        10 0.0
        20 0.0
        40 1.0
        1 x
        3 Tag
        2 TAG
        0 ENDBLK
        8 TEMP
        0 ENDSEC
        0 SECTION
        2 ENTITIES
        0 LINE
        8 TEMP
        10 0.0
        20 0.0
        11 5.0
        21 0.0
        0 LINE
        8 GHOST
        10 0.0
        20 1.0
        11 5.0
        21 1.0
        0 LINE
        8 0
        10 0.0
        20 2.0
        11 5.0
        21 2.0
        0 INSERT
        8 0
        66 1
        2 B
        10 3.0
        20 3.0
        0 ATTRIB
        8 Ghost
        10 3.0
        20 3.0
        40 1.0
        1 hidden
        2 TAG
        0 SEQEND
        8 0
        0 VIEWPORT
        8 0
        67 1
        10 5.0
        20 5.0
        40 10.0
        41 10.0
        69 2
        331 A1
        0 ENDSEC
        0 EOF"),
    );
    let before = read_doc(&input);
    assert_eq!(before.header.current_layer_name, "TEMP");
    // A paper-space viewport that freezes TEMP refers to it by handle.
    let frozen = |doc: &CadDocument| {
        let viewports = doc.entities().filter_map(|e| match e {
            EntityType::Viewport(viewport) => Some(viewport.frozen_layers.len()),
            _ => None,
        });
        viewports.collect::<Vec<_>>()
    };
    assert_eq!(frozen(&before), [1]);
    let on = layer_count;
    assert_eq!((on(&before, "TEMP"), on(&before, "GHOST")), (1, 2));

    let (output, report) = sanitize(&input, &dir, &options(&["temp", "GHOST"]));
    assert_eq!(report.entities_dropped, 3);
    let after = read_doc(&output);
    assert_eq!((on(&after, "TEMP"), on(&after, "GHOST")), (0, 0));
    assert_eq!(on(&after, "0"), on(&before, "0"));
    assert!(after.layers.get("TEMP").is_none() && after.layers.get("GHOST").is_none());
    assert_eq!(after.header.current_layer_name, "0");
    assert_eq!(frozen(&after), [0]);
    let written = String::from_utf8(std::fs::read(&output).unwrap()).unwrap();
    let named = |name: &str| written.lines().any(|l| l.trim().eq_ignore_ascii_case(name));
    assert!(!named("TEMP") && !named("GHOST"));

    // The block whose markers sat on TEMP is still defined and still inserted.
    let d = load_raw(&output, None).unwrap();
    assert_eq!(d.blocks.iter().filter(|b| b.name == "B").count(), 1);
    let inserts = (d.entities.iter()).filter(|e| matches!(e.kind, EntityKind::Insert { .. }));
    assert_eq!(inserts.count(), 1);
    assert_eq!(texts(&d), [""; 0]);
}

#[test]
fn refuses_layer_zero_unknown_layers_other_extensions_and_existing_outputs() {
    let dir = work_dir("refusals");
    let input = fixture("local/demo-office-rev2.dxf");
    let refused = |input: &Path, output: &Path, opts: &SanitizeOptions| {
        let error = write_sanitized(input, output, opts).unwrap_err();
        format!("{error:#}")
    };
    let none = SanitizeOptions::default();

    let output = dir.join("out.dxf");
    assert!(refused(&input, &output, &options(&["0"])).contains("layer 0"));
    // A typo must not pass for a successful run, even next to a real layer.
    let typo = refused(&input, &output, &options(&["A-DIM", "A-DIMM"]));
    assert!(typo.contains("A-DIMM"), "{typo}");
    assert!(refused(&input, &dir.join("out.dwg"), &none).contains(".dxf"));
    assert!(refused(&input, &dir.join("out"), &none).contains(".dxf"));
    assert!(refused(&dir.join("notes.txt"), &dir.join("notes.txt"), &none).contains(".dwg"));
    assert!(std::fs::read_dir(&dir).unwrap().next().is_none());

    // Neither the input nor any other existing file is ever replaced.
    let source = std::fs::read(&input).unwrap();
    let copy = write_input(&dir, "copy.dxf", &source);
    assert!(refused(&copy, &copy, &none).contains("already exists"));
    assert_eq!(std::fs::read(&copy).unwrap(), source);
    std::fs::write(&output, b"another drawing").unwrap();
    assert!(refused(&input, &output, &none).contains("already exists"));
    assert_eq!(std::fs::read(&output).unwrap(), b"another drawing");
}

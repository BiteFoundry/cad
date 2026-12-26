//! Vector PDF regressions. Exercise the public importer with actual PDF streams.
use std::collections::HashMap;
use std::fmt::Write;

use acadrust::EntityType;
use acadrust::entities::{BoundaryEdge, Hatch, Line, Text};
use acadrust::types::{Color, LineWeight};
use cad::edit::EditSession;
use cad::load::read_document_bytes;
use cad::model::{CadEntity, Drawing, EntityKind, HatchLoop, HatchStyle, Unit};
use cad::pdf::PageFit;
use cad::pdf_import::{
    PdfImportOptions, PdfImportSummary, import_pdf_into_session, import_pdf_to_dxf,
};
use cad::publish::{
    PlotScale, PublishOptions, PublishPlotStyle, expand_publish_targets, publish_pdf_bytes,
};
use cad::report::ReportLang;
use cad::spatial::{Affine2d, Point, index_drawing};

const MM: Unit = Unit::Millimeters;

fn stream(dict: &str, data: &str) -> String {
    format!(
        "<< {dict} /Length {} >>\nstream\n{data}\nendstream",
        data.len()
    )
}

fn document(objects: &[String], trailer: &str) -> Vec<u8> {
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
        "trailer\n<< /Size {size} /Root 1 0 R {trailer} >>\nstartxref\n{xref}\n%%EOF"
    )
    .unwrap();
    out.into_bytes()
}

fn pdf(content: &str, res: &str, extras: Vec<String>) -> Vec<u8> {
    let mut objects = vec![
        "<< /Type /Catalog /Pages 2 0 R >>".into(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".into(),
        format!(
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 500 500] /Resources << {res} >> /Contents 4 0 R >>"
        ),
        stream("", content),
    ];
    objects.extend(extras);
    document(&objects, "")
}

fn points() -> PdfImportOptions {
    PdfImportOptions {
        scale: 72. / 25.4,
        ..Default::default()
    }
}

fn imported(bytes: &[u8], opts: &PdfImportOptions) -> (EditSession, PdfImportSummary) {
    let mut s = EditSession::new_blank(MM);
    let (summary, edit) = import_pdf_into_session(&mut s, MM, bytes, opts).unwrap();
    assert_eq!(edit.unwrap().created_handles.len(), summary.entity_count);
    (s, summary)
}

fn near(a: f64, b: f64) {
    assert!((a - b).abs() < 1e-6, "{a} vs {b}");
}

fn lines(s: &EditSession) -> Vec<&Line> {
    s.doc()
        .model_space_entities()
        .filter_map(|e| match e {
            EntityType::Line(v) => Some(v),
            _ => None,
        })
        .collect()
}

fn texts(s: &EditSession) -> Vec<&Text> {
    s.doc()
        .model_space_entities()
        .filter_map(|e| match e {
            EntityType::Text(v) => Some(v),
            _ => None,
        })
        .collect()
}

fn hatches(s: &EditSession) -> Vec<&Hatch> {
    s.doc()
        .model_space_entities()
        .filter_map(|e| match e {
            EntityType::Hatch(v) => Some(&**v),
            _ => None,
        })
        .collect()
}

fn area(h: &Hatch) -> f64 {
    h.paths
        .iter()
        .map(|path| {
            let BoundaryEdge::Polyline(poly) = &path.edges[0] else {
                panic!("expected polyline boundary")
            };
            assert!(poly.is_closed);
            let v = &poly.vertices;
            v.iter()
                .zip(v.iter().cycle().skip(1))
                .map(|(a, b)| a.x * b.y - a.y * b.x)
                .sum::<f64>()
                / 2.
        })
        .sum()
}

#[test]
fn inches_dxf_and_one_step_undo() {
    let bytes = pdf("0 0 m 72 0 l S 0 10 72 72 re S", "", vec![]);
    let opts = PdfImportOptions::default();
    let mut s = EditSession::new_blank(Unit::Inches);
    let (report, edit) = import_pdf_into_session(&mut s, Unit::Inches, &bytes, &opts).unwrap();
    assert_eq!(report.pages_imported, [1]);
    assert_eq!(report.entity_count, 2);
    assert_eq!(edit.unwrap().created_handles.len(), 2);
    near(lines(&s)[0].end.x, 1.);
    s.undo().unwrap();
    assert_eq!(s.doc().model_space_entities().count(), 0);
    assert!(!s.dirty() && !s.can_undo());
    s.redo().unwrap();
    assert_eq!(s.doc().model_space_entities().count(), 2);
    let (dxf, stats) = import_pdf_to_dxf(&bytes, Unit::Inches, &opts).unwrap();
    let back = read_document_bytes("sheet.dxf", &dxf).unwrap();
    assert_eq!(back.header.insertion_units, 1);
    assert_eq!(stats.polylines, 1);
    assert_eq!(back.model_space_entities().count(), 2);
}

#[test]
fn raster_disabled_features_and_bad_inputs_preserve_history() {
    let raster = pdf(
        "q 40 0 0 40 2 3 cm /Scan Do Q",
        "/XObject << /Scan 5 0 R >>",
        vec![stream(
            "/Type /XObject /Subtype /Image /Width 1 /Height 1 /ColorSpace /DeviceGray /BitsPerComponent 8",
            "x",
        )],
    );
    let mut s = EditSession::new_blank(MM);
    let opts = PdfImportOptions {
        import_fills: false,
        import_text: false,
        ..Default::default()
    };
    for bytes in [
        raster,
        pdf("0 0 30 30 re f BT /F1 12 Tf (hidden) Tj ET", "", vec![]),
    ] {
        let (report, edit) = import_pdf_into_session(&mut s, MM, &bytes, &opts).unwrap();
        assert!(edit.is_none());
        assert_eq!(report.entity_count, 0);
        assert!(!s.dirty() && !s.can_undo());
    }
    let bytes = pdf("0 0 m 72 0 l S", "", vec![]);
    import_pdf_into_session(&mut s, MM, &bytes, &opts).unwrap();
    s.undo().unwrap();
    for page in [0, 2] {
        let opts = PdfImportOptions {
            pages: vec![1, page],
            ..Default::default()
        };
        assert!(import_pdf_into_session(&mut s, MM, &bytes, &opts).is_err());
    }
    let encrypted = document(&["<< /Type /Catalog >>".into()], "/Encrypt 2 0 R");
    for (input, msg) in [
        (b"not PDF".as_slice(), "invalid PDF"),
        (&encrypted, "encrypted PDF"),
    ] {
        let err = import_pdf_into_session(&mut s, MM, input, &opts).unwrap_err();
        assert!(err.to_string().contains(msg), "{err}");
    }
    assert!(s.can_redo() && !s.can_undo() && !s.dirty());
}

#[test]
fn crop_rotation_and_ordered_sheet_gap() {
    let bytes=document(&[
        "<< /Type /Catalog /Pages 2 0 R >>".into(),
        "<< /Type /Pages /Kids [3 0 R 4 0 R] /Count 2 >>".into(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] /CropBox [10 20 110 70] /Rotate 90 /Contents 5 0 R >>".into(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [10 20 110 70] /Contents 5 0 R >>".into(),
        stream("","10 20 m 110 20 l S"),
    ],"");
    let opts = PdfImportOptions {
        pages: vec![2, 1],
        page_gap_mm: 25.4,
        ..points()
    };
    let (s, stats) = imported(&bytes, &opts);
    assert_eq!(stats.page_count_total, 2);
    assert_eq!(stats.pages_imported, [2, 1]);
    let l = lines(&s);
    near(l[0].start.x, 0.);
    near(l[0].end.x, 100.);
    near(l[1].start.x, 172.);
    near(l[1].start.y, 100.);
    near(l[1].end.y, 0.);
}

#[test]
fn teardrop_and_shorthand_cubics_survive_flattening() {
    let bytes = pdf(
        "0 0 m 100 0 0 100 0 0 c f 10 10 m 30 40 60 10 v 70 50 100 10 y S",
        "",
        vec![],
    );
    let (s, report) = imported(&bytes, &points());
    assert_eq!((report.hatches, report.polylines), (1, 1));
    assert!((1480.0..1500.0).contains(&area(hatches(&s)[0])));
    assert!(
        s.doc()
            .model_space_entities()
            .any(|e| matches!(e,EntityType::LwPolyline(p) if p.vertices.len()>10))
    );
}

#[test]
fn winding_union_even_odd_holes_and_self_intersection() {
    for (content, loops, expected) in [
        ("10 10 100 100 re 60 60 100 100 re f", 1, 17500.),
        ("10 10 100 100 re 60 10 100 100 re F", 1, 15000.),
        ("10 10 100 100 re 60 60 100 100 re f*", 2, 15000.),
        ("0 0 100 100 re 25 25 50 50 re f", 1, 10000.),
        ("0 0 100 100 re 25 75 50 -50 re f", 2, 7500.),
        ("0 0 m 100 100 l 0 100 l 100 0 l f", 2, 5000.),
        ("0 0 m 100 0 l 0 100 l B", 1, 5000.),
    ] {
        let (s, report) = imported(&pdf(content, "", vec![]), &points());
        assert_eq!(report.hatches, 1, "{content}");
        let h = hatches(&s)[0];
        assert_eq!(h.paths.len(), loops, "{content}");
        near(area(h), expected);
    }
}

#[test]
fn fill_clipped_at_a_small_window_on_a_long_path() {
    let bytes = pdf("1.1 1 9 9 re W n -1234567 2 2078789 4 re f", "", vec![]);
    let (s, _) = imported(&bytes, &points());
    near(area(hatches(&s)[0]), 36.);
}

#[test]
fn clip_hole_splits_strokes_and_filters_text_and_fill() {
    let bytes = pdf(
        "q 0 0 100 100 re 25 25 50 50 re W* n
        -10 50 m 110 50 l S 0 0 100 100 re f 25 25 50 50 re S
        BT /F 10 Tf 50 50 Td (hole) Tj -40 0 Td (visible) Tj ET Q
        0 0 100 100 re 25 25 50 50 re W n -10 50 m 110 50 l S",
        "",
        vec![],
    );
    let (s, stats) = imported(&bytes, &points());
    assert_eq!((stats.texts, stats.lines, stats.hatches), (1, 3, 1));
    assert!(
        s.doc().model_space_entities().any(
            |e| matches!(e, EntityType::LwPolyline(p) if p.is_closed && p.vertices.len() == 4)
        )
    );
    let l = lines(&s);
    for (line, (x1, x2)) in l.iter().zip([(0., 25.), (75., 100.), (0., 100.)]) {
        near(line.start.x, x1);
        near(line.end.x, x2);
    }
    assert_eq!(texts(&s)[0].value, "visible");
    near(area(hatches(&s)[0]), 7500.);
}

#[test]
fn form_matrix_bbox_own_resources_cycle_and_repeated_placement() {
    let bytes = pdf(
        "q 1 0 0 1 100 50 cm /F Do Q /F Do 0 0 m 1 0 l S",
        "/XObject << /F 5 0 R >> /Properties << /MC0 << /Name (Wrong) >> >>",
        vec![
            stream(
                "/Type /XObject /Subtype /Form /Matrix [0 2 -3 0 100 10] /BBox [0 0 20 20]
                /Resources << /XObject << /Self 5 0 R /Child 6 0 R >>
                /Properties << /MC0 << /Type /OCG /Name (Pipes) >> >>
                /Font << /Local << /Type /Font /Subtype /Type1 /ToUnicode 7 0 R >> >> >>",
                "/Self Do /OC /MC0 BDC -5 5 m 25 5 l S /Child Do EMC",
            ),
            stream(
                "/Type /XObject /Subtype /Form /BBox [0 0 50 50]",
                "BT /Local 5 Tf 1 0 0 1 2 3 Tm (A) Tj 30 0 Td (B) Tj ET",
            ),
            stream(
                "",
                "1 begincodespacerange <00> <ff> endcodespacerange 1 beginbfchar <41> <BC30> endbfchar",
            ),
        ],
    );
    let (s, stats) = imported(
        &bytes,
        &PdfImportOptions {
            layer_prefix: Some("PDF_".into()),
            ..points()
        },
    );
    assert_eq!(stats.layers, ["PDF_Pipes", "PDF_0"]);
    assert_eq!((stats.lines, stats.texts), (3, 2));
    let l = lines(&s);
    near(l[0].start.x, 185.);
    near(l[0].start.y, 60.);
    near(l[0].end.y, 100.);
    near(l[1].start.x, 85.);
    near(l[2].end.x, 1.);
    let t = texts(&s)[0];
    assert_eq!(t.value, "배");
    assert_eq!(t.common.layer, "PDF_Pipes");
    near(t.insertion_point.x, 191.);
    near(t.insertion_point.y, 64.);
    near(t.rotation, std::f64::consts::FRAC_PI_2);
    near(t.height, 10.8);
}

#[test]
fn color_width_and_dash_follow_graphics_stack() {
    let bytes = pdf(
        "1 0 0 RG q /MyRGB CS 0 1 0 SCN 2 w [3 1] 1 d 0 0 m 10 0 l S
        /DeviceCMYK cs 1 0 0 0 sc 0 0 10 10 re f Q 0 2 m 10 2 l S",
        "/ColorSpace << /MyRGB [/ICCBased 5 0 R] >>",
        vec![stream("/N 3", "")],
    );
    let (s, _) = imported(&bytes, &points());
    let l = lines(&s);
    assert_eq!(l[0].common.color, Color::Rgb { r: 0, g: 255, b: 0 });
    assert_eq!(l[0].common.line_weight, LineWeight::Value(70));
    let dash = s.doc().line_types.get(&l[0].common.linetype).unwrap();
    near(dash.pattern_length, 4.);
    assert_eq!(dash.elements.len(), 3);
    assert_eq!(l[1].common.color, Color::Rgb { r: 255, g: 0, b: 0 });
    assert_ne!(l[0].common.linetype, l[1].common.linetype);
    assert_eq!(
        hatches(&s)[0].common.color,
        Color::Rgb {
            r: 0,
            g: 255,
            b: 255
        }
    );
}

#[test]
fn cmap_variable_codes_ranges_surrogates_and_cid_advances() {
    let bytes=pdf("BT /F 10 Tf 10 30 Td [<418001> -40 <8002900001A0000001> -2000 <41>] TJ ET",
        "/Font << /F << /Type /Font /Subtype /Type0 /ToUnicode 5 0 R
         /DescendantFonts [<< /DW 500 /W [65 [700] 32769 32770 800] >>] >> >>",
        vec![stream("","4 begincodespacerange
         <00><7F> <8000><8FFF> <900000><9FFFFF> <A0000000><AFFFFFFF> endcodespacerange
         1 beginbfchar <41><0041> endbfchar
         3 beginbfrange <8001><8002><AC00> <900001><900001>[<4E00>] <A0000001><A0000001><D83DDE00> endbfrange")]);
    let (s, stats) = imported(&bytes, &points());
    let t = texts(&s);
    assert_eq!(stats.texts, 2);
    assert_eq!(t[0].value, "A가각一😀");
    assert_eq!(t[1].value, "A");
    near(t[1].insertion_point.x, 63.4);
}

#[test]
fn text_line_matrix_spacing_and_simple_widths() {
    let bytes = pdf(
        r#"BT /F 10 Tf 50 Tz 1 Tc 2 Tw 12 TL 10 100 Td (A A) Tj (B) Tj
        (C) ' 3 2 (D) " 5 -10 TD (E) Tj T* <80> Tj ET"#,
        "/Font << /F << /Type /Font /Subtype /Type1 /Encoding /WinAnsiEncoding /FirstChar 65 /Widths [800 400] >> >>",
        vec![],
    );
    let (s, _) = imported(&bytes, &points());
    let t = texts(&s);
    assert_eq!(
        t.iter().map(|v| v.value.as_str()).collect::<Vec<_>>(),
        ["A A", "B", "C", "D", "E", "€"]
    );
    near(t[1].insertion_point.x, 23.5);
    near(t[2].insertion_point.x, 10.);
    for (text, y) in t.iter().zip([100., 100., 88., 76., 66., 56.]) {
        near(text.insertion_point.y, y);
    }
    near(t[5].insertion_point.x, 15.);
}

#[test]
fn inline_fonts_in_one_resource_dictionary_keep_distinct_mappings() {
    let bytes = pdf(
        "BT /A 10 Tf (A) Tj /B 10 Tf (A) Tj ET",
        "/Font << /A << /ToUnicode 5 0 R >> /B << /ToUnicode 6 0 R >> >>",
        vec![
            stream("", "1 beginbfchar <41> <0041> endbfchar"),
            stream("", "1 beginbfchar <41> <0042> endbfchar"),
        ],
    );
    let (s, _) = imported(&bytes, &points());
    assert_eq!(texts(&s)[1].value, "B");
}

#[test]
fn publish_one_to_one_hundred_round_trip() {
    // Ubuntu runners ship no Hangul system font; register the bundled font before publishing.
    cad::fonts::register_font_bytes(std::fs::read("web/fonts/cad-kr.ttf").unwrap()).unwrap();
    let mut drawing = Drawing::empty("sheet.dxf".into(), MM, false);
    let rect =
        |r: f64, t: f64| [(-r, -t), (r, -t), (r, t), (-r, t)].map(|(x, y)| (Point::new(x, y), 0.));
    let loops = [400., 200.]
        .into_iter()
        .map(|r| HatchLoop {
            is_external: r == 400.,
            is_outermost: false,
            polyline: Some(rect(r, r).into()),
            closed: true,
            edges: Box::default(),
        })
        .collect();
    let label = |content: &str, y| EntityKind::Text {
        pos: Point::new(0., y),
        height: 100.,
        rotation: 0.,
        align: Default::default(),
        content: content.into(),
        is_mtext: false,
        text_style: None,
    };
    let kinds = [
        EntityKind::polyline(rect(1000., 500.), true),
        EntityKind::Line {
            a: Point::new(-1000., -500.),
            b: Point::new(1000., 500.),
        },
        EntityKind::Hatch {
            style: HatchStyle::Normal,
            loops,
            solid: true,
            pattern: "SOLID".into(),
            acadrust_area: None,
            pattern_lines: Box::default(),
            ocs: Affine2d::IDENTITY,
        },
        label("배관 일람표", 600.),
        label("Pipe schedule", -750.),
        // Exceeds A4 landscape. PUBLISH puts a W clip at both 13 mm margins.
        EntityKind::Line {
            a: Point::new(-25000., 800.),
            b: Point::new(25000., 800.),
        },
    ];
    drawing.entities = kinds
        .into_iter()
        .zip(1..)
        .map(|(kind, handle)| CadEntity {
            handle,
            kind,
            style: Default::default(),
            visible: true,
        })
        .collect();
    index_drawing(&mut drawing);
    let items =
        expand_publish_targets(&drawing, None, &HashMap::new(), &PublishPlotStyle::None).unwrap();
    let bytes = publish_pdf_bytes(
        &items,
        &PublishOptions {
            fit: PageFit::parse("A4:landscape").unwrap(),
            scale: PlotScale::parse("1:100").unwrap(),
            lang: ReportLang::En,
            title: None,
        },
    )
    .unwrap();
    let (s, stats) = imported(
        &bytes,
        &PdfImportOptions {
            scale: 100.,
            ..Default::default()
        },
    );
    let close = |x: f64, y: f64| (x - y).abs() < 1.;
    assert!(
        s.doc().model_space_entities().any(|e| {
            let EntityType::LwPolyline(poly) = e else {
                return false;
            };
            if !poly.is_closed || poly.vertices.len() != 4 {
                return false;
            }
            let a = poly.vertices[0].location;
            let b = poly.vertices[2].location;
            close((a.x - b.x).abs(), 2000.) && close((a.y - b.y).abs(), 1000.)
        }),
        "{stats:?}"
    );
    let l = lines(&s);
    let diagonal = l
        .iter()
        .find(|v| close(v.end.x - v.start.x, 2000.) && close(v.end.y - v.start.y, 1000.))
        .unwrap();
    // The title block extends beyond the model clip. Identify the long model line by height.
    let clipped: Vec<_> = l
        .iter()
        .filter(|v| close(v.start.y - diagonal.end.y, 300.))
        .collect();
    assert_eq!(clipped.len(), 1);
    assert!(close(clipped[0].start.x, 1300.) && close(clipped[0].end.x, 28400.));
    assert!(
        hatches(&s)
            .iter()
            .any(|h| h.paths.len() == 2 && (area(h) - 480000.).abs() < 1000.)
    );
    let t = texts(&s);
    for expected in ["배관 일람표", "Pipe schedule"] {
        assert!(
            t.iter()
                .any(|v| v.value == expected && close(v.height, 100.)),
            "{:?}",
            t.iter().map(|v| (&v.value, v.height)).collect::<Vec<_>>()
        );
    }
}

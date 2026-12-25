//! M4 regressions: sidecar ETag and locking, photo storage and confinement, DOCX/PDF reports.

use std::fs::{self, File};
use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::time::Duration;

use bitefoundry_docx::{BodyBlock, DocxDocument, TableData};
use cad::load::load_drawing;
use cad::markup::{
    Defect, DefectGeometry, DefectKind, MarkupFile, SaveCondition, SaveError, append_defect,
    load_markup, lock_path_for, photos_dir_for, resolve_photo_path, save_markup, sidecar_path_for,
    store_field_photo,
};
use cad::model::Unit;
use cad::report::{ReportOptions, fit_emu, write_inspection_docx, write_inspection_pdf};
use image::{DynamicImage, ImageFormat, Rgb, RgbImage};
use sha2::{Digest, Sha256};

const PIER: &str = "fixtures/local/sample-bridge-pier.dxf";
const MEMO: &str = "교각 좌측면 수직 균열";

/// A fresh directory holding a copy of the sample drawing.
fn drawing_in(test: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("m4_{test}"));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    let drawing = dir.join("pier.dxf");
    fs::copy(PIER, &drawing).unwrap();
    drawing
}

fn defect(id: &str, points: &[[f64; 2]]) -> Defect {
    Defect {
        id: id.into(),
        code: format!("C-{id}"),
        kind: DefectKind::C,
        geometry: match points.len() {
            1 => DefectGeometry::Point,
            2 => DefectGeometry::Line,
            _ => DefectGeometry::Polygon,
        },
        points: points.to_vec(),
        width_mm: Some(0.3),
        length_m: Some(1.25),
        area_m2: None,
        count_ea: Some(2),
        member: "교각 P1".into(),
        memo: MEMO.into(),
        photo_path: None,
        inspector: "점검자".into(),
        updated_at: "2026-12-24T10:00:00+09:00".into(),
    }
}

fn markup(defects: Vec<Defect>) -> MarkupFile {
    MarkupFile {
        schema_version: 1,
        drawing_file: "pier.dxf".into(),
        unit: Unit::Millimeters,
        defects,
    }
}

fn photo(width: u32, height: u32, format: ImageFormat) -> Vec<u8> {
    let pixels = RgbImage::from_fn(width, height, |x, y| {
        Rgb([(x * 255 / width) as u8, (y * 255 / height) as u8, 90])
    });
    let mut bytes = Cursor::new(Vec::new());
    DynamicImage::from(pixels)
        .write_to(&mut bytes, format)
        .unwrap();
    bytes.into_inner()
}

fn stored_size(drawing: &Path, photo_path: &str) -> (u32, u32) {
    let path = resolve_photo_path(drawing, photo_path).unwrap();
    assert_eq!(
        image::guess_format(&fs::read(&path).unwrap()).unwrap(),
        ImageFormat::Jpeg
    );
    image::image_dimensions(path).unwrap()
}

#[test]
fn etag_conditions_protect_the_newer_file() {
    let drawing = drawing_in("etag");
    let sidecar = sidecar_path_for(&drawing);
    let empty = load_markup(&drawing, Unit::Meters).unwrap();
    assert_eq!((empty.file.unit, empty.etag), (Unit::Meters, None));
    assert_eq!(empty.file.drawing_file, "pier.dxf");

    let first = markup(vec![defect("1", &[[1.0, 2.0]])]);
    let etag = save_markup(&drawing, &first, SaveCondition::IfNoneMatch).unwrap();
    let digest = Sha256::digest(fs::read(&sidecar).unwrap());
    let digest: String = digest.iter().map(|b| format!("{b:02x}")).collect();
    assert_eq!(etag, digest);
    let loaded = load_markup(&drawing, Unit::Meters).unwrap();
    assert_eq!(
        (loaded.file, loaded.etag),
        (first.clone(), Some(etag.clone()))
    );

    let again = save_markup(&drawing, &first, SaveCondition::IfNoneMatch);
    assert!(matches!(
        again,
        Err(SaveError::Conflict { expected: None, actual: Some(actual) }) if actual == etag
    ));

    let second = markup(vec![defect("1", &[[1.0, 2.0]]), defect("2", &[[3.0, 4.0]])]);
    let newer = save_markup(&drawing, &second, SaveCondition::IfMatch(etag.clone())).unwrap();
    assert_ne!(newer, etag);
    let on_disk = fs::read(&sidecar).unwrap();
    let stale = save_markup(&drawing, &first, SaveCondition::IfMatch(etag.clone()));
    assert!(matches!(
        stale,
        Err(SaveError::Conflict { expected: Some(e), actual: Some(a) }) if e == etag && a == newer
    ));
    assert_eq!(fs::read(&sidecar).unwrap(), on_disk);

    fs::remove_file(&sidecar).unwrap();
    let gone = save_markup(&drawing, &first, SaveCondition::IfMatch(newer));
    assert!(matches!(
        gone,
        Err(SaveError::Conflict { actual: None, .. })
    ));
    assert!(!sidecar.exists());
}

#[test]
fn concurrent_appends_keep_every_defect() {
    const WRITERS: usize = 8;
    const EACH: usize = 5;
    let drawing = drawing_in("append");
    std::thread::scope(|scope| {
        for writer in 0..WRITERS {
            let drawing = &drawing;
            scope.spawn(move || {
                for i in 0..EACH {
                    let id = format!("{writer}-{i}");
                    append_defect(drawing, Unit::Millimeters, defect(&id, &[[0.0, 0.0]])).unwrap();
                }
            });
        }
    });
    let loaded = load_markup(&drawing, Unit::Millimeters).unwrap();
    let mut ids: Vec<String> = loaded.file.defects.into_iter().map(|d| d.id).collect();
    ids.sort();
    ids.dedup();
    assert_eq!(ids.len(), WRITERS * EACH);
}

#[test]
fn writers_wait_for_the_fixed_lock_file() {
    let drawing = drawing_in("lock");
    let lock_path = lock_path_for(&sidecar_path_for(&drawing));
    assert!(lock_path.ends_with("pier.cad-markup.lock"));
    let lock = File::create(&lock_path).unwrap();
    lock.lock().unwrap();
    std::thread::scope(|scope| {
        let append =
            scope.spawn(|| append_defect(&drawing, Unit::Millimeters, defect("1", &[[0.0, 0.0]])));
        let save =
            scope.spawn(|| save_markup(&drawing, &markup(vec![]), SaveCondition::IfNoneMatch));
        std::thread::sleep(Duration::from_millis(200));
        assert!(!append.is_finished() && !save.is_finished());
        assert!(!sidecar_path_for(&drawing).exists());
        drop(lock);
        append.join().unwrap().unwrap();
        // Either order is valid, but the save never replaces an appended defect.
        let _ = save.join().unwrap();
    });
    let loaded = load_markup(&drawing, Unit::Millimeters).unwrap();
    assert_eq!(loaded.file.defects.len(), 1);
}

#[test]
fn defects_keep_model_coordinates_when_the_drawing_grows() {
    let drawing = drawing_in("revision");
    let points = [
        [0.1 + 0.2, -1.0 / 3.0],
        [100_000_000.123_456_78, 5e-324],
        [0.567_890_123_4, -0.0],
    ];
    let before = load_drawing(&drawing, None).unwrap().world_bbox.unwrap();
    let file = markup(vec![defect("1", &points)]);
    save_markup(&drawing, &file, SaveCondition::IfNoneMatch).unwrap();

    let dxf = fs::read_to_string(&drawing).unwrap().replace("\r\n", "\n");
    let start = dxf.find("\nENTITIES\n").unwrap() + "\nENTITIES\n".len();
    let line = "0\nLINE\n8\n0\n10\n-90000.0\n20\n-90000.0\n11\n90000.0\n21\n90000.0\n";
    fs::write(
        &drawing,
        format!("{}{line}{}", &dxf[..start], &dxf[start..]),
    )
    .unwrap();
    let after = load_drawing(&drawing, None).unwrap().world_bbox.unwrap();
    assert!(after.min_x < before.min_x && after.max_y > before.max_y);

    let loaded = load_markup(&drawing, Unit::Millimeters).unwrap().file;
    for (loaded, saved) in loaded.defects[0].points.iter().zip(&points) {
        assert_eq!(loaded.map(f64::to_bits), saved.map(f64::to_bits));
    }
    assert_eq!(loaded.defects[0].points.len(), points.len());
}

#[test]
fn photos_are_resized_to_1600_px_jpeg_without_overwriting() {
    let drawing = drawing_in("photos");
    let landscape =
        store_field_photo(&drawing, "def/../001", &photo(2400, 1200, ImageFormat::Png)).unwrap();
    assert!(landscape.starts_with("pier.cad-photos/001_") && landscape.ends_with(".jpg"));
    assert_eq!(stored_size(&drawing, &landscape), (1600, 800));

    // Replacing the photo of the same defect leaves the old file in place.
    let portrait =
        store_field_photo(&drawing, "001", &photo(1000, 2000, ImageFormat::Jpeg)).unwrap();
    assert_ne!(portrait, landscape);
    assert_eq!(stored_size(&drawing, &portrait), (800, 1600));
    assert_eq!(stored_size(&drawing, &landscape), (1600, 800));

    let small = store_field_photo(&drawing, "s", &photo(640, 480, ImageFormat::Jpeg)).unwrap();
    assert_eq!(stored_size(&drawing, &small), (640, 480));
    assert!(store_field_photo(&drawing, "bad", b"not an image").is_err());

    assert_eq!(fit_emu(800, 1600, 80.0, 60.0), (1_080_000, 2_160_000));
    assert_eq!(fit_emu(1600, 800, 80.0, 60.0), (2_880_000, 1_440_000));
}

#[test]
fn sideways_phone_photos_are_stored_upright() {
    let drawing = drawing_in("exif");
    let jpeg = photo(400, 200, ImageFormat::Jpeg);
    // APP1 Exif segment with Orientation = 6 (rotate 90 degrees clockwise).
    let mut exif = b"\xFF\xE1\x00\x22Exif\0\0MM\0\x2A\0\0\0\x08\0\x01".to_vec();
    exif.extend(b"\x01\x12\0\x03\0\0\0\x01\0\x06\0\0\0\0\0\0");
    let rotated = [&jpeg[..2], &exif, &jpeg[2..]].concat();
    let stored = store_field_photo(&drawing, "phone", &rotated).unwrap();
    assert_eq!(stored_size(&drawing, &stored), (200, 400));
}

#[test]
fn photo_paths_outside_the_photo_folder_are_rejected() {
    let drawing = drawing_in("confine");
    let photos = photos_dir_for(&drawing);
    let secret = drawing.with_file_name("secret.jpg");
    fs::write(&secret, b"secret").unwrap();
    fs::create_dir_all(&photos).unwrap();
    let bad_paths = [
        "../secret.jpg",
        "secret.jpg",
        "pier.cad-photos/../secret.jpg",
        "pier.cad-photos",
        "pier.cad-photos/",
        "pier.cad-photos-other/a.jpg",
        "",
        secret.to_str().unwrap(),
        photos.join("a.jpg").to_str().unwrap(),
    ]
    .map(str::to_string);
    for bad in &bad_paths {
        assert!(resolve_photo_path(&drawing, bad).is_err(), "{bad:?}");
        let mut outside = defect("1", &[[0.0, 0.0]]);
        outside.photo_path = Some(bad.clone());
        let file = markup(vec![outside.clone()]);
        let saved = save_markup(&drawing, &file, SaveCondition::IfNoneMatch);
        assert!(matches!(saved, Err(SaveError::Other(_))), "{bad:?}");
        assert!(append_defect(&drawing, Unit::Millimeters, outside).is_err());
        assert!(!sidecar_path_for(&drawing).exists());

        // A sidecar edited by another program is checked on load too.
        let json = serde_json::to_vec(&file).unwrap();
        fs::write(sidecar_path_for(&drawing), json).unwrap();
        assert!(load_markup(&drawing, Unit::Millimeters).is_err(), "{bad:?}");
        fs::remove_file(sidecar_path_for(&drawing)).unwrap();
    }
    assert!(resolve_photo_path(&drawing, "pier.cad-photos/a.jpg").is_ok());

    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(&secret, photos.join("link.jpg")).unwrap();
        assert!(resolve_photo_path(&drawing, "pier.cad-photos/link.jpg").is_err());
    }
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

/// Three defects on the sample pier: landscape photo, portrait photo, no photo.
fn report_input(test: &str) -> (PathBuf, MarkupFile) {
    let path = drawing_in(test);
    let world = load_drawing(&path, None).unwrap().world_bbox.unwrap();
    let at = |fx: f64, fy: f64| {
        [
            world.min_x + fx * world.width(),
            world.min_y + fy * world.height(),
        ]
    };
    let mut crack = defect("001", &[at(0.3, 0.3), at(0.32, 0.6)]);
    let landscape = photo(800, 400, ImageFormat::Jpeg);
    crack.photo_path = Some(store_field_photo(&path, &crack.id, &landscape).unwrap());
    let mut spall = defect("002", &[at(0.5, 0.5), at(0.6, 0.5), at(0.6, 0.6)]);
    spall.kind = DefectKind::SP;
    // A vertical tab, as pasted from a word processor, is not valid XML.
    spall.memo = format!("{MEMO}\u{b}박락 동반\r\n재점검 필요");
    let portrait = photo(300, 600, ImageFormat::Png);
    spall.photo_path = Some(store_field_photo(&path, &spall.id, &portrait).unwrap());
    let mut leak = defect("003", &[at(0.7, 0.2)]);
    leak.kind = DefectKind::L;
    (path, markup(vec![crack, spall, leak]))
}

#[test]
fn design_review_markup_kinds_round_trip_and_label_in_both_languages() {
    for (kind, ko, en) in [
        (DefectKind::RFI, "설계질의", "RFI"),
        (DefectKind::RV, "설계검토", "Design Review"),
        (DefectKind::LN, "도면린트", "Drawing Lint"),
    ] {
        assert_eq!((kind.label_ko(), kind.label_en()), (ko, en));
        let json = serde_json::to_string(&kind).unwrap();
        let back: DefectKind = serde_json::from_str(&json).unwrap();
        assert_eq!(back, kind);
    }
    let (path, mut file) = report_input("review-kinds");
    let mut rfi = defect("004", &[file.defects[0].points[0]]);
    rfi.code = "RFI-01".into();
    rfi.kind = DefectKind::RFI;
    rfi.geometry = DefectGeometry::Point;
    file.defects.push(rfi);
    let drawing = load_drawing(&path, None).unwrap();
    let dst = path.with_file_name("out").join("review.docx");
    write_inspection_docx(&drawing, &file, &ReportOptions::default(), &dst).unwrap();
    let doc = DocxDocument::open(&dst).unwrap();
    let xml = String::from_utf8(doc.read_part_bytes("word/document.xml").unwrap()).unwrap();
    assert!(xml.contains("설계질의 1"), "expected RFI count in report");
}

#[test]
fn docx_report_reopens_with_tables_and_undistorted_images() {
    let (path, file) = report_input("docx");
    let drawing = load_drawing(&path, None).unwrap();
    let dst = path.with_file_name("out").join("report.docx");
    write_inspection_docx(&drawing, &file, &ReportOptions::default(), &dst).unwrap();

    let doc = DocxDocument::open(&dst).unwrap();
    let page = doc.page_setup();
    assert_eq!((page.width_twips, page.height_twips), (11906, 16838));
    assert_eq!(
        (page.margins.left_twips, page.margins.right_twips),
        (850, 850)
    );

    let tables = tables(&doc);
    assert_eq!(tables.len(), 1 + 3);
    assert_eq!(tables[0].rows.len(), 1 + 3);
    assert_eq!(tables[0].grid_cols_dxa.iter().sum::<u32>(), 10_204);
    assert_eq!(cell_text(tables[0], 1, 0), "C-001");
    assert_eq!(cell_text(tables[0], 1, 4), MEMO);
    for card in &tables[1..] {
        assert_eq!(card.grid_cols_dxa, [5102, 5102]);
        assert_eq!(card.rows.len(), 3);
    }
    assert!(cell_text(tables[2], 2, 1).contains("재점검 필요"));
    assert_eq!(cell_text(tables[3], 1, 1), "사진 없음");

    // Overview, then crop and photo per card; the stub and square crops fill the box height.
    let xml = String::from_utf8(doc.read_part_bytes("word/document.xml").unwrap()).unwrap();
    let extents: Vec<&str> = xml
        .split("<wp:extent ")
        .skip(1)
        .map(|rest| rest.split("/>").next().unwrap())
        .collect();
    assert_eq!(extents.len(), 1 + 3 + 2);
    // The time of an inspection reads to the minute.
    assert!(xml.contains("점검자 2026-12-24 10:00"), "{xml}");
    assert!(!xml.contains("10:00:00"));
    assert_eq!(extents[2], r#"cx="2880000" cy="1440000""#);
    assert_eq!(extents[4], r#"cx="1080000" cy="2160000""#);
    let rels = doc.read_part_bytes("word/_rels/document.xml.rels").unwrap();
    let rels = String::from_utf8(rels).unwrap();
    for id in xml.split("r:embed=\"").skip(1) {
        let id = id.split('"').next().unwrap();
        let rel = rels
            .split("<Relationship ")
            .find(|r| r.contains(&format!("\"{id}\"")));
        let target = rel.unwrap().split("Target=\"").nth(1).unwrap();
        let target = target
            .split('"')
            .next()
            .unwrap()
            .trim_start_matches("/word/");
        let media = doc.read_part_bytes(&format!("word/{target}")).unwrap();
        assert!(image::load_from_memory(&media).is_ok());
    }
}

fn page_count(pdf: &[u8]) -> usize {
    let marker = b"/Type/Page";
    let hits = pdf
        .windows(marker.len() + 1)
        .filter(|w| w.starts_with(marker));
    hits.filter(|w| w[marker.len()] != b's').count()
}

#[test]
fn pdf_report_is_complete_and_paginates_long_content() {
    let (path, mut file) = report_input("pdf");
    let drawing = load_drawing(&path, None).unwrap();
    let export = |name: &str, file: &MarkupFile| {
        let dst = path.with_file_name(name);
        write_inspection_pdf(&drawing, file, &ReportOptions::default(), &dst).unwrap();
        let bytes = fs::read(&dst).unwrap();
        assert!(bytes.starts_with(b"%PDF-"));
        assert!(bytes.trim_ascii_end().ends_with(b"%%EOF"));
        bytes
    };
    let report = export("report.pdf", &file);
    // Both photos are embedded as stored.
    for defect in &file.defects[..2] {
        let photo = defect.photo_path.as_ref().unwrap();
        let jpeg = fs::read(resolve_photo_path(&path, photo).unwrap()).unwrap();
        assert!(report.windows(jpeg.len()).any(|w| w == jpeg));
    }

    assert_eq!(page_count(&report), 1 + 2);

    // The first memo runs past the middle of the page, so the second card moves to a new one.
    file.defects[0].memo = "긴 메모 long memo ".repeat(175);
    assert_eq!(page_count(&export("memo.pdf", &file)), 1 + 3);

    let many = (0..60).map(|i| defect(&i.to_string(), &[[0.0, 0.0]]));
    let many = export("many.pdf", &markup(many.collect()));
    assert!(page_count(&many) > 1 + 30, "the summary table spans pages");
    assert_eq!(page_count(&export("empty.pdf", &markup(vec![]))), 1);
}

#[test]
fn reports_fail_plainly_when_a_referenced_photo_is_missing() {
    let (path, file) = report_input("missing");
    let drawing = load_drawing(&path, None).unwrap();
    fs::remove_dir_all(photos_dir_for(&path)).unwrap();
    // The markup itself still loads, so the defects stay editable.
    save_markup(&path, &file, SaveCondition::IfNoneMatch).unwrap();
    assert_eq!(load_markup(&path, Unit::Millimeters).unwrap().file, file);
    let dst = path.with_file_name("report.pdf");
    let err = write_inspection_pdf(&drawing, &file, &ReportOptions::default(), &dst).unwrap_err();
    assert!(format!("{err:#}").contains("C-001"));
    assert!(!dst.exists());
}

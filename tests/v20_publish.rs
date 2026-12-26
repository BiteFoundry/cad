//! PUBLISH regressions measuring the PDF paths as printed, plus local saves.
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

use acadrust::plot_style::PlotStyleTable;
use bitefoundry_runtime::PathScope;
use cad::model::{
    CadEntity, ColorSpec, Drawing, EntityKind, LayoutSpace, LayoutViewport, RawStyle, Rgba, Unit,
};
use cad::pdf::{PageFit, PdfOptions, drawing_pdf_bytes};
use cad::plot_style::PlotStyleSpec;
use cad::publish::{
    PlotScale, PublishOptions, PublishPlotStyle, SaveError, expand_publish_targets,
    publish_pdf_bytes, save_with_backup, write_publish_pdf,
};
use cad::report::ReportLang;
use cad::spatial::{Aabb, Affine2d, Point, index_drawing};
use sha2::{Digest, Sha256};

const PT: f64 = 72.0 / 25.4;

fn options(scale: &str) -> PublishOptions {
    PublishOptions {
        fit: PageFit::parse("A4:landscape").unwrap(),
        scale: PlotScale::parse(scale).unwrap(),
        lang: ReportLang::En,
        title: None,
    }
}

fn wall(file: &str, unit: Unit, length: f64) -> Drawing {
    let mut drawing = Drawing::empty(file.into(), unit, false);
    drawing.entities.push(CadEntity {
        handle: 1,
        style: RawStyle {
            color: ColorSpec::Fixed(Rgba::rgb(255, 0, 0)),
            aci: Some(1),
            ..Default::default()
        },
        visible: true,
        kind: EntityKind::Line {
            a: Point::new(100., 50.),
            b: Point::new(100. + length, 50.),
        },
    });
    index_drawing(&mut drawing);
    drawing
}

fn paper(name: &str, order: i16, inches: bool) -> LayoutSpace {
    // 1000 mm at 1:100 projects to 10 mm (10/25.4 in), centered at (0,0).
    let scale = 0.01 / if inches { 25.4 } else { 1.0 };
    LayoutSpace {
        name: name.into(),
        tab_order: order,
        paper_units_inches: inches,
        viewports: vec![LayoutViewport {
            clip_polygon: None,
            view_center: Point::new(600., 50.),
            view_height: 1600.,
            scale,
            twist_deg: 0.,
            locked: false,
            handle: 2,
            style: RawStyle::default(),
            visible: false,
            active: true,
            clip_rect: Aabb::new(-1000. * scale, -800. * scale, 1000. * scale, 800. * scale),
            model_to_paper: Affine2d::from_insert(
                Point::new(0., 0.),
                Point::new(600., 50.),
                scale,
                scale,
                0.,
            ),
            frozen_layers: vec![],
        }],
        ..Default::default()
    }
}

fn pages(pdf: &[u8]) -> Vec<String> {
    let mut pages = Vec::new();
    let marker = b"stream\n";
    let mut rest = pdf;
    while let Some(at) = rest.windows(marker.len()).position(|w| w == marker) {
        rest = &rest[at + marker.len()..];
        if rest.first() == Some(&0x78) {
            let data = inflate(&rest[2..]);
            if data.starts_with(b"q ") {
                pages.push(String::from_utf8_lossy(&data).into_owned());
            }
        }
    }
    assert!(!pages.is_empty());
    pages
}

fn close(actual: f64, expected: f64) {
    assert!(
        (actual - expected).abs() < 0.001,
        "{actual} pt vs {expected} pt"
    );
}

#[test]
fn scale_parser_requires_positive_finite_sides() {
    assert_eq!(PlotScale::parse("fit").unwrap(), PlotScale::Fit);
    for (spec, paper_mm, model_units) in [
        ("1:1", 1., 1.),
        ("1:50", 1., 50.),
        ("1:100", 1., 100.),
        ("2:1", 2., 1.),
    ] {
        assert_eq!(
            PlotScale::parse(spec).unwrap(),
            PlotScale::Ratio {
                paper_mm,
                model_units
            }
        );
    }
    for spec in [
        "", "100", "1:2:3", "0:1", "1:0", "-1:1", "1:-2", "nan:1", "1:inf", "1e500:1",
    ] {
        assert!(PlotScale::parse(spec).is_err(), "{spec}");
    }
}

// The wall is the first stroked segment. Clip rectangles end with W n instead.
fn check_wall(page: &str, mm: f64, clips: usize) {
    let tokens: Vec<_> = page.split_whitespace().collect();
    let stroke = tokens.iter().position(|&t| t == "S").unwrap();
    let before = &tokens[..stroke];
    assert_eq!(before.iter().filter(|&&t| t == "W").count(), clips);
    let [x0, y0, "m", x1, y1, "l"] = before[stroke - 6..] else {
        panic!("{before:?}")
    };
    let num = |s: &str| s.parse::<f64>().unwrap();
    close(num(x1) - num(x0), mm * PT);
    close((num(x0) + num(x1)) * 0.5, 297. * PT * 0.5);
    close(num(y0), 210. * PT * 0.5 - 25.);
    close(num(y1), num(y0));
}

#[test]
fn model_space_uses_physical_units_and_fit_keeps_the_existing_path() {
    for (unit, length) in [(Unit::Millimeters, 1000.), (Unit::Meters, 1.)] {
        let drawing = wall("floor.dxf", unit, length);
        let items =
            expand_publish_targets(&drawing, None, &HashMap::new(), &PublishPlotStyle::Auto)
                .unwrap();
        let pdf = publish_pdf_bytes(&items, &options("1:100")).unwrap();
        check_wall(&pages(&pdf)[0], 10., 1);
        let opts = options("fit");
        let single = drawing_pdf_bytes(
            &drawing,
            &PdfOptions {
                fit: opts.fit,
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(
            pages(&publish_pdf_bytes(&items, &opts).unwrap()),
            pages(&single)
        );
    }
}

#[test]
fn oversized_model_clips_to_the_frame_before_the_border_and_title() {
    let drawing = wall("large.dxf", Unit::Millimeters, 1000.);
    let items =
        expand_publish_targets(&drawing, None, &HashMap::new(), &PublishPlotStyle::None).unwrap();
    let pdf = publish_pdf_bytes(&items, &options("1:1")).unwrap();
    let page = &pages(&pdf)[0];
    check_wall(page, 1000., 1);
    let tokens: Vec<_> = page.split_whitespace().collect();
    let clip = tokens.iter().position(|&t| t == "W").unwrap();
    let points: Vec<_> = tokens[..clip]
        .windows(3)
        .filter(|w| matches!(w[2], "m" | "l"))
        .map(|w| (w[0].parse::<f64>().unwrap(), w[1].parse::<f64>().unwrap()))
        .collect();
    // Krilla writes the clip in PDF space before flipping the y axis for strokes.
    close(points[0].0, 13. * PT);
    close(points[0].1, (210. - 13.) * PT);
    close(points[2].0, (297. - 13.) * PT);
    close(points[2].1, 13. * PT + 50.);
    let border = tokens
        .iter()
        .enumerate()
        .filter(|(_, t)| **t == "S")
        .nth(1)
        .unwrap()
        .0;
    let depth = tokens[..border].iter().fold(0, |d, t| match *t {
        "q" => d + 1,
        "Q" => d - 1,
        _ => d,
    });
    assert_eq!(depth, 1, "the border must be outside the drawing clip");
}

#[test]
fn paper_at_one_to_one_preserves_viewport_scale_in_mm_and_inches() {
    let mut drawing = wall("detail.dxf", Unit::Millimeters, 1000.);
    drawing.layouts = vec![paper("metric", 1, false), paper("imperial", 2, true)];
    index_drawing(&mut drawing);
    let items =
        expand_publish_targets(&drawing, None, &HashMap::new(), &PublishPlotStyle::Auto).unwrap();
    let pdf = publish_pdf_bytes(&items, &options("1:1")).unwrap();
    let sheets = pages(&pdf);
    assert_eq!(sheets.len(), 2);
    for page in sheets {
        check_wall(&page, 10., 2);
    }
}

#[test]
fn large_iso_media_boxes() {
    let drawing = wall("a.dxf", Unit::Millimeters, 10.);
    let items =
        expand_publish_targets(&drawing, None, &HashMap::new(), &PublishPlotStyle::Auto).unwrap();
    for (spec, width, height) in [
        ("A0:portrait", 841., 1189.),
        ("a1:landscape", 841., 594.),
        ("A2", 594., 420.),
    ] {
        let mut opts = options("fit");
        opts.fit = PageFit::parse(spec).unwrap();
        let pdf = publish_pdf_bytes(&items, &opts).unwrap();
        let text = String::from_utf8_lossy(&pdf);
        let (_, dims) = text.split_once("/MediaBox[").unwrap();
        let bounds: Vec<f64> = dims
            .split_once(']')
            .unwrap()
            .0
            .split_whitespace()
            .map(|s| s.parse().unwrap())
            .collect();
        assert_eq!(&bounds[..2], &[0., 0.]);
        close(bounds[2], width * PT);
        close(bounds[3], height * PT);
    }
}

#[test]
fn plot_style_selection_changes_the_emitted_pen() {
    let mut drawing = wall("plot.dxf", Unit::Millimeters, 1000.);
    let mut layout = paper("Plan", 1, false);
    layout.plot_style_sheet = Some("Office.CTB".into());
    drawing.layouts.push(layout);
    index_drawing(&mut drawing);
    let mut table = PlotStyleTable::identity("office.ctb");
    table.aci_entries[1].color = Some([10, 20, 30]);
    let mut sidecars = HashMap::from([("office.ctb".into(), PlotStyleSpec::Table(table.into()))]);
    for (style, expected) in [
        (PublishPlotStyle::Auto, [10, 20, 30]),
        (PublishPlotStyle::None, [255, 0, 0]),
        (
            PublishPlotStyle::Explicit(PlotStyleSpec::Grayscale),
            [76, 76, 76],
        ),
    ] {
        let items = expand_publish_targets(&drawing, None, &sidecars, &style).unwrap();
        let pdf = publish_pdf_bytes(&items, &options("1:1")).unwrap();
        let page = &pages(&pdf)[0];
        let tokens: Vec<_> = page.split_whitespace().collect();
        let rgb = tokens.windows(4).find(|w| w[3] == "RG").unwrap();
        let actual = [0, 1, 2].map(|i| (rgb[i].parse::<f64>().unwrap() * 255.).round() as u8);
        assert_eq!(actual, expected);
    }
    let no_table =
        expand_publish_targets(&drawing, None, &HashMap::new(), &PublishPlotStyle::Auto).unwrap();
    assert!(matches!(no_table[0].plot_style, PlotStyleSpec::None));

    let mut named = paper("Notes", 2, false);
    named.plot_style_sheet = Some("Named.stb".into());
    drawing.layouts.push(named);
    index_drawing(&mut drawing);
    let mut stb = PlotStyleTable::identity("named.stb");
    stb.is_stb = true;
    sidecars.insert("named.STB".into(), PlotStyleSpec::Table(stb.into()));
    let auto = expand_publish_targets(&drawing, None, &sidecars, &PublishPlotStyle::Auto).unwrap();
    assert!(matches!(&auto[0].plot_style, PlotStyleSpec::Table(t) if !t.is_stb));
    assert!(matches!(&auto[1].plot_style, PlotStyleSpec::Table(t) if t.is_stb));
    let disabled =
        expand_publish_targets(&drawing, None, &sidecars, &PublishPlotStyle::None).unwrap();
    assert!(
        disabled
            .iter()
            .all(|i| matches!(i.plot_style, PlotStyleSpec::None))
    );
}

#[test]
fn folder_combines_ordered_layouts_and_model_fallback() {
    let mut a = wall("A.dxf", Unit::Millimeters, 1000.);
    a.layouts = vec![
        paper("Last", 3, true),
        LayoutSpace::default(),
        paper("First", 1, false),
    ];
    index_drawing(&mut a);
    let mut b = wall("B.dwg", Unit::Millimeters, 25.);
    b.layouts.push(LayoutSpace::default());
    let sidecars = HashMap::new();
    let style = PublishPlotStyle::Explicit(PlotStyleSpec::Monochrome);
    let mut items = expand_publish_targets(&a, Some(&[]), &sidecars, &style).unwrap();
    items.extend(expand_publish_targets(&b, None, &sidecars, &style).unwrap());
    assert_eq!(
        items
            .iter()
            .map(|i| i.layout.as_deref())
            .collect::<Vec<_>>(),
        [Some("First"), Some("Last"), None]
    );
    assert!(
        items
            .iter()
            .all(|i| matches!(i.plot_style, PlotStyleSpec::Monochrome))
    );
    let opts = options("1:1");
    let pdf = publish_pdf_bytes(&items, &opts).unwrap();
    let sheets = pages(&pdf);
    assert_eq!(sheets.len(), 3);
    check_wall(&sheets[0], 10., 2);
    check_wall(&sheets[1], 10., 2);
    check_wall(&sheets[2], 25., 1);
    let dst = Path::new(env!("CARGO_TARGET_TMPDIR")).join("v20_folder.pdf");
    write_publish_pdf(&items, &opts, &dst).unwrap();
    assert_eq!(pages(&fs::read(dst).unwrap()), sheets);
    let names = ["Last".to_owned(), "Model".to_owned(), "First".to_owned()];
    let selected = expand_publish_targets(&a, Some(&names), &sidecars, &style).unwrap();
    assert_eq!(selected[0].layout.as_deref(), Some("Last"));
    assert!(selected[1].layout.is_none());
    assert_eq!(selected[2].layout.as_deref(), Some("First"));
    assert!(
        expand_publish_targets(&a, Some(&["missing".into()]), &sidecars, &style)
            .unwrap_err()
            .to_string()
            .contains("missing")
    );
    assert!(publish_pdf_bytes(&[], &opts).is_err());
    items[0].layout = Some("missing".into());
    assert!(publish_pdf_bytes(&items, &opts).is_err());
}

fn save_dir(name: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("publish_{name}_{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn digest(bytes: &[u8]) -> [u8; 32] {
    Sha256::digest(bytes).into()
}

#[test]
fn repeated_save_backs_up_the_previous_bytes_and_reports_the_new_hash() {
    let dir = save_dir("save");
    let scope = PathScope::new(&dir, true).unwrap();
    let raw = dir.join("plan.DWG");
    fs::write(&raw, b"initial").unwrap();
    let path = raw.canonicalize().unwrap();
    let bak = path.with_extension("bak");
    let saved = save_with_backup(
        &scope,
        &raw,
        &path,
        &digest(b"initial"),
        b"updated",
        Some(2),
    )
    .unwrap();
    assert_eq!(fs::read(&bak).unwrap(), b"initial");
    assert_eq!(fs::read(&path).unwrap(), b"updated");
    assert_eq!(saved.new_sha256, digest(b"updated"));
    assert_eq!(
        saved.sha256_prefix,
        format!("{:x}", Sha256::digest(b"updated"))[..16]
    );
    assert_eq!(saved.bytes, 7);
    let expected_path =
        bitefoundry_runtime::strip_verbatim_prefix(&path.display().to_string()).into_owned();
    let expected_bak =
        bitefoundry_runtime::strip_verbatim_prefix(&bak.display().to_string()).into_owned();
    assert_eq!(saved.path, expected_path);
    assert_eq!(saved.backup_path, Some(expected_bak));
    assert!(!saved.path.starts_with(r"\\?\"));
    let json = serde_json::to_value(&saved).unwrap();
    assert_eq!(json["dwg_diagnostics"], 2);
    assert!(json.get("new_sha256").is_none());
    save_with_backup(&scope, &raw, &path, &saved.new_sha256, b"latest", None).unwrap();
    assert_eq!(fs::read(&bak).unwrap(), b"updated");
    assert_eq!(fs::read(&path).unwrap(), b"latest");
}

#[test]
fn changed_or_deleted_drawings_are_conflicts_and_leave_the_backup_alone() {
    let dir = save_dir("conflict");
    let scope = PathScope::new(&dir, true).unwrap();
    let raw = dir.join("plan.dxf");
    fs::write(&raw, b"original").unwrap();
    let path = raw.canonicalize().unwrap();
    let bak = path.with_extension("bak");
    fs::write(&bak, b"prior").unwrap();
    let save = || save_with_backup(&scope, &raw, &path, &digest(b"original"), b"edited", None);
    fs::write(&raw, b"external").unwrap();
    assert!(matches!(save(), Err(SaveError::Conflict(_))));
    assert_eq!(fs::read(&path).unwrap(), b"external");
    assert_eq!(fs::read(&bak).unwrap(), b"prior");
    fs::remove_file(&raw).unwrap();
    assert!(matches!(save(), Err(SaveError::Conflict(_))));
    assert!(!path.exists());
    assert_eq!(fs::read(&bak).unwrap(), b"prior");
}

#[test]
fn save_rejects_wrong_format_outside_root_and_retargeting_and_stops_on_backup_error() {
    let dir = save_dir("scope");
    let root = dir.join("root");
    fs::create_dir_all(&root).unwrap();
    let scope = PathScope::new(&root, true).unwrap();
    let path = root.join("plan.dxf");
    let outside = dir.join("outside.dwg");
    let other = root.join("other.txt");
    for file in [&path, &outside, &other] {
        fs::write(file, b"original").unwrap();
    }
    let save = |raw: &Path, expected: &Path| {
        save_with_backup(
            &scope,
            raw,
            &expected.canonicalize().unwrap(),
            &digest(b"original"),
            b"edited",
            None,
        )
    };
    for (raw, expected) in [(&other, &other), (&outside, &outside), (&path, &outside)] {
        assert!(matches!(save(raw, expected), Err(SaveError::BadRequest(_))));
        assert_eq!(fs::read(raw).unwrap(), b"original");
        assert!(!raw.with_extension("bak").exists());
    }
    fs::create_dir_all(path.with_extension("bak")).unwrap();
    assert!(matches!(save(&path, &path), Err(SaveError::Io(_))));
    assert_eq!(fs::read(&path).unwrap(), b"original");
    fs::remove_dir(path.with_extension("bak")).unwrap();
}

#[test]
fn save_refuses_links_even_inside_root() {
    let dir = save_dir("link");
    let scope = PathScope::new(&dir, true).unwrap();
    let real = dir.join("real");
    fs::create_dir_all(&real).unwrap();
    let path = real.join("wall.dxf");
    fs::write(&path, b"original").unwrap();
    let link = dir.join("link");
    #[cfg(unix)]
    std::os::unix::fs::symlink(&real, &link).unwrap();
    // A junction exercises the Windows reparse-point check without symlink privileges.
    #[cfg(windows)]
    assert!(
        std::process::Command::new("cmd")
            .args(["/d", "/c", "mklink", "/J"])
            .arg(&link)
            .arg(&real)
            .status()
            .unwrap()
            .success()
    );
    let save = |raw: &Path| {
        save_with_backup(
            &scope,
            raw,
            &path.canonicalize().unwrap(),
            &digest(b"original"),
            b"edited",
            None,
        )
    };
    assert!(matches!(
        save(&link.join("wall.dxf")),
        Err(SaveError::BadRequest(_))
    ));
    let backup = path.with_extension("bak");
    assert!(!backup.exists());
    fs::rename(&link, &backup).unwrap();
    assert!(matches!(save(&path), Err(SaveError::BadRequest(_))));
    assert_eq!(fs::read(&path).unwrap(), b"original");
    #[cfg(unix)]
    fs::remove_file(backup).unwrap();
    #[cfg(windows)]
    fs::remove_dir(backup).unwrap();
}

/// Same minimal RFC 1951 decoder as m2_pdf, for the exporter's own streams.
fn inflate(data: &[u8]) -> Vec<u8> {
    const LEN_BASE: [usize; 29] = [
        3, 4, 5, 6, 7, 8, 9, 10, 11, 13, 15, 17, 19, 23, 27, 31, 35, 43, 51, 59, 67, 83, 99, 115,
        131, 163, 195, 227, 258,
    ];
    const LEN_EXTRA: [u32; 29] = [
        0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 3, 4, 4, 4, 4, 5, 5, 5, 5, 0,
    ];
    const ORDER: [usize; 19] = [
        16, 17, 18, 0, 8, 7, 9, 6, 10, 5, 11, 4, 12, 3, 13, 2, 14, 1, 15,
    ];
    struct Bits<'a>(&'a [u8], usize);
    impl Bits<'_> {
        fn take(&mut self, n: u32) -> usize {
            (0..n).fold(0, |acc, i| {
                let bit = (self.0[self.1 / 8] >> (self.1 % 8)) & 1;
                self.1 += 1;
                acc | (usize::from(bit) << i)
            })
        }
        fn symbol(&mut self, (counts, symbols): &(Vec<usize>, Vec<usize>)) -> usize {
            let (mut code, mut first, mut index) = (0, 0, 0);
            for &count in &counts[1..] {
                code |= self.take(1);
                if code < first + count {
                    return symbols[index + code - first];
                }
                index += count;
                first = (first + count) << 1;
                code <<= 1;
            }
            panic!("invalid Huffman code");
        }
    }
    fn table(lengths: &[usize]) -> (Vec<usize>, Vec<usize>) {
        let mut counts = vec![0; 16];
        lengths.iter().for_each(|&l| counts[l] += 1);
        counts[0] = 0;
        let mut symbols: Vec<usize> = (0..lengths.len()).filter(|&s| lengths[s] > 0).collect();
        symbols.sort_by_key(|&s| lengths[s]);
        (counts, symbols)
    }

    let mut bits = Bits(data, 0);
    let mut out = Vec::new();
    loop {
        let is_last = bits.take(1) == 1;
        let (literals, distances) = match bits.take(2) {
            0 => {
                let at = bits.1.div_ceil(8);
                let len = usize::from(u16::from_le_bytes([data[at], data[at + 1]]));
                out.extend_from_slice(&data[at + 4..][..len]);
                bits.1 = (at + 4 + len) * 8;
                if is_last {
                    return out;
                }
                continue;
            }
            1 => {
                let mut lengths = vec![8; 144];
                lengths.extend([9; 112]);
                lengths.extend([7; 24]);
                lengths.extend([8; 8]);
                (table(&lengths), table(&[5; 30]))
            }
            _ => {
                let (literals, distances) = (bits.take(5) + 257, bits.take(5) + 1);
                let mut code_lengths = [0; 19];
                for &slot in &ORDER[..bits.take(4) + 4] {
                    code_lengths[slot] = bits.take(3);
                }
                let codes = table(&code_lengths);
                let mut lengths: Vec<usize> = Vec::new();
                while lengths.len() < literals + distances {
                    let (value, times) = match bits.symbol(&codes) {
                        16 => (*lengths.last().unwrap(), 3 + bits.take(2)),
                        17 => (0, 3 + bits.take(3)),
                        18 => (0, 11 + bits.take(7)),
                        length => (length, 1),
                    };
                    lengths.extend(std::iter::repeat_n(value, times));
                }
                (table(&lengths[..literals]), table(&lengths[literals..]))
            }
        };
        loop {
            match bits.symbol(&literals) {
                byte @ 0..256 => out.push(byte as u8),
                256 => break,
                symbol => {
                    let len = LEN_BASE[symbol - 257] + bits.take(LEN_EXTRA[symbol - 257]);
                    let code = bits.symbol(&distances);
                    let extra = (code as u32 / 2).saturating_sub(1);
                    let base = if code < 4 {
                        code + 1
                    } else {
                        ((2 + code % 2) << extra) + 1
                    };
                    let distance = base + bits.take(extra);
                    for _ in 0..len {
                        out.push(out[out.len() - distance]);
                    }
                }
            }
        }
        if is_last {
            return out;
        }
    }
}

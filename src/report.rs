//! Shared A4 inspection report model (`ReportData`) generating both
//! `.docx` (`bitefoundry-docx v0.20.3`) and `.pdf` (`krilla 0.8`) reports with
//! full drawing overview, defect zoom-crop PNGs, and aspect-ratio-preserving field photos.
//!
//! Implemented by Wave 3A Worker 7 (`M4-Markup-Report`).

use std::collections::{BTreeSet, HashMap};
use std::io::Cursor;
use std::path::Path;

use anyhow::{Context, Result, anyhow, bail};
use bitefoundry_docx::{
    DocEdit, DocxDocument, EditOptions, ParagraphAlign, PropChange, StyledRunInput,
};
#[cfg(not(target_arch = "wasm32"))]
use bitefoundry_runtime::write_atomic_config;
use cosmic_text::{Attrs, Buffer, Family, FontSystem, Metrics, Shaping, fontdb};
use image::{ImageFormat, ImageReader};
use krilla::Document;
use krilla::color::rgb;
use krilla::geom::{PathBuilder, Point as PdfPoint, Rect, Size, Transform};
use krilla::image::Image;
use krilla::metadata::Metadata;
use krilla::page::PageSettings;
use krilla::paint::{Fill, Stroke};
use krilla::surface::Surface;
use krilla::text::{Font, GlyphId, KrillaGlyph, Tag};

#[cfg(not(target_arch = "wasm32"))]
use crate::markup::resolve_photo_path;
use serde::{Deserialize, Serialize};

use crate::diff::DiffReport;
use crate::markup::{Defect, DefectGeometry, DefectKind, MarkupFile};
use crate::model::Drawing;
use crate::pdf::file_name;
use crate::render::{OverlayMarker, PngOptions, RenderTheme, render_diff_png, render_drawing_png};
use crate::spatial::{Aabb, Point};
use crate::takeoff::{LayerDeltaRow, TakeoffDiff};

const EMU_PER_MM: f64 = 36_000.0;
const EMU_PER_PT: f32 = 12_700.0;

/// Largest printed size of the overview and of each crop or photo, in millimeters.
const OVERVIEW_MM: (f64, f64) = (176.0, 110.0);
const CARD_IMAGE_MM: (f64, f64) = (80.0, 60.0);
const OVERVIEW_PX: (u32, u32) = (1440, 900);
const CROP_PX: (u32, u32) = (800, 600);

const MARKER_COLOR: (u8, u8, u8) = (0xDC, 0x26, 0x26);

/// Language of inspection report headings, labels, and defect kind names. Defaults to Korean for
/// existing CLI and MCP callers; the web UI sends `en` or `ko`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ReportLang {
    En,
    #[default]
    Ko,
}

#[derive(Debug, Clone, Copy)]
struct Labels {
    default_title: &'static str,
    overview_alt: &'static str,
    summary_heading: &'static str,
    no_photo: &'static str,
    summary_header: [&'static str; 5],
    card_header: [&'static str; 2],
    drawing: &'static str,
    unit: &'static str,
    inspector: &'static str,
    defects: &'static str,
    kind: &'static str,
    member: &'static str,
    dimensions: &'static str,
    inspection: &'static str,
    memo: &'static str,
    width: &'static str,
    length: &'static str,
    area: &'static str,
    ea_suffix: &'static str,
}

impl ReportLang {
    /// `en` or `ko`, whichever this language is.
    pub(crate) const fn pick<'a>(self, en: &'a str, ko: &'a str) -> &'a str {
        match self {
            Self::En => en,
            Self::Ko => ko,
        }
    }

    const fn labels(self) -> Labels {
        match self {
            Self::Ko => Labels {
                default_title: "외관조사 결함 보고서",
                overview_alt: "전체 외관조사망도",
                summary_heading: "결함 총괄표",
                no_photo: "사진 없음",
                summary_header: ["번호", "종류", "부재", "치수", "메모"],
                card_header: ["결함 위치", "현장 사진"],
                drawing: "도면",
                unit: "단위",
                inspector: "점검자",
                defects: "결함",
                kind: "종류",
                member: "부재",
                dimensions: "치수",
                inspection: "점검",
                memo: "메모",
                width: "폭",
                length: "길이",
                area: "면적",
                ea_suffix: "개소",
            },
            Self::En => Labels {
                default_title: "Inspection Defect Report",
                overview_alt: "Drawing Overview",
                summary_heading: "Defect Summary",
                no_photo: "No photo",
                summary_header: ["Code", "Type", "Member", "Dimensions", "Notes"],
                card_header: ["Defect Location", "Field Photo"],
                drawing: "Drawing",
                unit: "Unit",
                inspector: "Inspector",
                defects: "Defects",
                kind: "Type",
                member: "Member",
                dimensions: "Dimensions",
                inspection: "Inspection",
                memo: "Notes",
                width: "W",
                length: "L",
                area: "Area",
                ea_suffix: " EA",
            },
        }
    }

    const fn kind_label(self, kind: DefectKind) -> &'static str {
        match self {
            Self::Ko => kind.label_ko(),
            Self::En => kind.label_en(),
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct ReportOptions {
    pub title: Option<String>,
    pub inspector: Option<String>,
    /// `YYYY-MM-DDTHH:MM:SSZ` stamped into a `.docx`. `None` reads the system clock, which a
    /// browser does not have.
    pub timestamp_utc: Option<String>,
    pub lang: ReportLang,
}

/// Everything both report formats print.
struct ReportData {
    lang: ReportLang,
    title: String,
    /// Drawing name, unit, inspector, and defect counts, one per line.
    metadata: String,
    overview: Picture,
    cards: Vec<Card>,
}

struct Card {
    code: String,
    kind: &'static str,
    member: String,
    measurements: String,
    memo: String,
    inspection: String,
    crop: Picture,
    photo: Option<Picture>,
}

struct Picture {
    bytes: Vec<u8>,
    /// `"png"` or `"jpg"`.
    extension: &'static str,
    width: u32,
    height: u32,
}

impl ReportData {
    /// `read_photo` gives the bytes of a defect's `photo_path`.
    fn build(
        drawing: &Drawing,
        markup: &MarkupFile,
        opts: &ReportOptions,
        read_photo: &impl Fn(&str) -> Result<Vec<u8>>,
    ) -> Result<Self> {
        let markers: Vec<OverlayMarker> = markup.defects.iter().map(marker).collect();
        let points = markers.iter().flat_map(|m| m.points.iter().copied());
        // Defects marked outside the linework stay visible on the overview.
        let extent = match (drawing.world_bbox, Aabb::from_points(points)) {
            (Some(world), Some(defects)) => Some(world.union(defects)),
            (world, defects) => world.or(defects),
        };
        let extent_side = extent.map_or(0.0, Aabb::max_side);

        let labels = opts.lang.labels();
        let mut cards = Vec::with_capacity(markers.len());
        for (defect, marker) in markup.defects.iter().zip(&markers) {
            let crop = Aabb::from_points(marker.points.iter().copied())
                .map(|bounds| crop_box(bounds, extent_side));
            cards.push(Card {
                code: clean(&defect.code),
                kind: opts.lang.kind_label(defect.kind),
                member: clean(&defect.member),
                measurements: measurements(defect, labels),
                memo: clean(&defect.memo),
                inspection: clean(
                    format!("{} {}", defect.inspector, minute_stamp(&defect.updated_at)).trim(),
                ),
                crop: render(drawing, CROP_PX, crop.or(extent), vec![marker.clone()])?,
                photo: field_photo(defect, read_photo)?,
            });
        }

        let file = drawing.source_path.file_name().unwrap_or_default();
        let inspector = opts.inspector.clone().unwrap_or_else(|| {
            let names = markup.defects.iter().map(|d| d.inspector.as_str());
            let names: BTreeSet<&str> = names.filter(|n| !n.is_empty()).collect();
            names.into_iter().collect::<Vec<_>>().join(", ")
        });
        let total = match opts.lang {
            ReportLang::Ko => format!("총 {}건", markup.defects.len()),
            ReportLang::En => format!("{} total", markup.defects.len()),
        };
        let metadata = format!(
            "{}: {}\n{}: {}\n{}: {}\n{}: {total}{}",
            labels.drawing,
            file.to_string_lossy(),
            labels.unit,
            markup.unit.short_name(),
            labels.inspector,
            or_dash(&inspector),
            labels.defects,
            kind_counts(&markup.defects, opts.lang),
        );
        Ok(Self {
            lang: opts.lang,
            title: clean(opts.title.as_deref().unwrap_or(labels.default_title)),
            metadata: clean(&metadata),
            overview: render(drawing, OVERVIEW_PX, extent, markers)?,
            cards,
        })
    }
}

impl Card {
    fn heading(&self, index: usize) -> String {
        format!("{}. {} {} {}", index + 1, self.code, self.kind, self.member)
    }

    fn details(&self, labels: Labels) -> String {
        format!(
            "{}: {}\n{}: {}\n{}: {}\n{}: {}",
            labels.kind,
            self.kind,
            labels.member,
            or_dash(&self.member),
            labels.dimensions,
            self.measurements,
            labels.inspection,
            or_dash(&self.inspection),
        )
    }

    fn memo_line(&self, labels: Labels) -> String {
        format!("{}: {}", labels.memo, or_dash(&self.memo))
    }
}

impl Picture {
    fn new(bytes: Vec<u8>) -> Result<Self> {
        let reader = ImageReader::new(Cursor::new(&bytes)).with_guessed_format()?;
        let extension = match reader.format() {
            Some(ImageFormat::Png) => "png",
            Some(ImageFormat::Jpeg) => "jpg",
            _ => bail!("not a PNG or JPEG image"),
        };
        let (width, height) = reader.into_dimensions()?;
        Ok(Self {
            bytes,
            extension,
            width,
            height,
        })
    }

    /// Printed size in EMU inside a `(width, height)` box in millimeters.
    fn fit(&self, max_mm: (f64, f64)) -> (i64, i64) {
        fit_emu(self.width, self.height, max_mm.0, max_mm.1)
    }
}

/// Largest size in EMU (`1 mm = 36,000 EMU`) with the pixel aspect ratio inside the given box.
pub fn fit_emu(px_w: u32, px_h: u32, max_w_mm: f64, max_h_mm: f64) -> (i64, i64) {
    let (w, h) = (f64::from(px_w), f64::from(px_h));
    let scale = (max_w_mm / w).min(max_h_mm / h) * EMU_PER_MM;
    ((w * scale).round() as i64, (h * scale).round() as i64)
}

fn marker(defect: &Defect) -> OverlayMarker {
    OverlayMarker {
        code: defect.code.clone(),
        points: defect
            .points
            .iter()
            .map(|p| Point::new(p[0], p[1]))
            .collect(),
        closed: defect.geometry == DefectGeometry::Polygon,
        color: MARKER_COLOR,
    }
}

/// `2026-12-25T03:25:25.250Z` as `2026-12-25 03:25 UTC`: a report reads to the minute. Any other
/// text is kept as it is.
fn minute_stamp(updated_at: &str) -> String {
    match (
        updated_at.get(..10),
        updated_at.get(10..11),
        updated_at.get(11..16),
    ) {
        (Some(date), Some("T"), Some(time)) => {
            let zone = if updated_at.ends_with('Z') {
                " UTC"
            } else {
                ""
            };
            format!("{date} {time}{zone}")
        }
        _ => updated_at.to_owned(),
    }
}

/// Twice the defect's span, and at least 10% of the drawing extent, centered on the defect, plus
/// 15% of headroom above, where the marker's label is drawn.
fn crop_box(bounds: Aabb, extent_side: f64) -> Aabb {
    let pad = (bounds.max_side() / 2.0).max(extent_side * 0.05);
    // A lone point on an empty model space has no scale of its own.
    let padded = bounds.expand(if pad > 0.0 { pad } else { 1.0 });
    Aabb {
        max_y: padded.max_y + 0.15 * padded.height(),
        ..padded
    }
}

fn render(
    drawing: &Drawing,
    (width, height): (u32, u32),
    bbox: Option<Aabb>,
    overlays: Vec<OverlayMarker>,
) -> Result<Picture> {
    let opts = PngOptions {
        width,
        height,
        theme: RenderTheme::Light,
        bbox,
        overlays,
        ..PngOptions::default()
    };
    Picture::new(render_drawing_png(drawing, &opts)?)
}

/// A photo that is referred to but cannot be read fails the report.
fn field_photo(
    defect: &Defect,
    read_photo: &impl Fn(&str) -> Result<Vec<u8>>,
) -> Result<Option<Picture>> {
    let Some(photo_path) = &defect.photo_path else {
        return Ok(None);
    };
    read_photo(photo_path)
        .and_then(Picture::new)
        .map(Some)
        .with_context(|| format!("defect {}: cannot read {photo_path}", defect.code))
}

/// The photo `photo_path` in the folder beside `drawing`.
#[cfg(not(target_arch = "wasm32"))]
fn disk_photo(drawing: &Drawing, photo_path: &str) -> Result<Vec<u8>> {
    let path = resolve_photo_path(&drawing.source_path, photo_path)?;
    Ok(std::fs::read(path)?)
}

fn measurements(defect: &Defect, labels: Labels) -> String {
    let parts = [
        defect.width_mm.map(|v| format!("{} {v} mm", labels.width)),
        defect.length_m.map(|v| format!("{} {v} m", labels.length)),
        defect.area_m2.map(|v| format!("{} {v} m²", labels.area)),
        defect.count_ea.map(|v| format!("{v}{}", labels.ea_suffix)),
    ];
    let parts: Vec<String> = parts.into_iter().flatten().collect();
    or_dash(&parts.join(", ")).to_string()
}

/// ` (균열 2, 누수 1)` / ` (Crack 2, Leakage 1)`, or nothing without defects.
fn kind_counts(defects: &[Defect], lang: ReportLang) -> String {
    use DefectKind::{C, DL, EF, L, LN, MC, RE, RFI, RV, SC, SP};
    let counts: Vec<String> = [C, MC, SC, SP, DL, L, EF, RE, RFI, RV, LN]
        .into_iter()
        .map(|kind| (kind, defects.iter().filter(|d| d.kind == kind).count()))
        .filter(|&(_, n)| n > 0)
        .map(|(kind, n)| format!("{} {n}", lang.kind_label(kind)))
        .collect();
    if counts.is_empty() {
        String::new()
    } else {
        format!(" ({})", counts.join(", "))
    }
}

fn or_dash(text: &str) -> &str {
    if text.is_empty() { "-" } else { text }
}

/// Text pasted from other programs holds control characters that XML does not allow.
fn clean(text: &str) -> String {
    text.replace("\r\n", "\n")
        .replace(|c: char| c.is_control() && c != '\n', " ")
}

/// Write an A4 inspection `.docx` report using `bitefoundry-docx v0.20.3`.
#[cfg(not(target_arch = "wasm32"))]
pub fn write_inspection_docx(
    drawing: &Drawing,
    markup: &MarkupFile,
    opts: &ReportOptions,
    dst: &Path,
) -> Result<()> {
    let data = ReportData::build(drawing, markup, opts, &|photo| disk_photo(drawing, photo))?;
    if let Some(parent) = dst.parent() {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("cannot create directory {}", parent.display()))?;
    }
    DocxDocument::create_blank()?
        .apply_edits_save(dst, &docx_edits(&data), &edit_options(opts))
        .with_context(|| format!("cannot save {}", dst.display()))?;
    Ok(())
}

/// [`write_inspection_docx`] as the bytes of the report, with each photo read by `read_photo` from
/// the `photo_path` of its defect.
pub fn inspection_docx_bytes<F>(
    drawing: &Drawing,
    markup: &MarkupFile,
    opts: &ReportOptions,
    read_photo: F,
) -> Result<Vec<u8>>
where
    F: Fn(&str) -> Result<Vec<u8>>,
{
    let data = ReportData::build(drawing, markup, opts, &read_photo)?;
    let (bytes, _) =
        DocxDocument::create_blank()?.apply_edits_bytes(&docx_edits(&data), &edit_options(opts))?;
    Ok(bytes)
}

fn edit_options(opts: &ReportOptions) -> EditOptions {
    EditOptions {
        timestamp_utc: opts.timestamp_utc.clone(),
        ..EditOptions::default()
    }
}

fn docx_edits(data: &ReportData) -> Vec<DocEdit> {
    let labels = data.lang.labels();
    let mut docx = DocxBuilder::new(&data.title);
    for line in data.metadata.lines() {
        docx.paragraph(line, None);
    }
    let overview = docx.paragraph("", None);
    docx.image(overview, &data.overview, OVERVIEW_MM, labels.overview_alt);

    docx.paragraph(labels.summary_heading, Some(2));
    let rows = data.cards.iter().map(|card| {
        [
            &card.code,
            card.kind,
            &card.member,
            &card.measurements,
            &card.memo,
        ]
        .map(str::to_string)
        .to_vec()
    });
    docx.table(
        &labels.summary_header,
        vec![1200, 1150, 1850, 3004, 3000],
        rows,
    );

    for (i, card) in data.cards.iter().enumerate() {
        let heading = docx.paragraph(&card.heading(i), Some(2));
        if i % 2 == 0 {
            docx.edits.push(paragraph_props(heading, None, Some(true)));
        }
        let no_photo = if card.photo.is_none() {
            labels.no_photo
        } else {
            ""
        };
        let rows = [
            vec![String::new(), no_photo.to_string()],
            vec![card.details(labels), card.memo_line(labels)],
        ];
        let table = docx.table(&labels.card_header, vec![5102, 5102], rows);
        let cell = |col: usize| format!("{table}/tr[2]/tc[{col}]/p[1]");
        docx.image(cell(1), &card.crop, CARD_IMAGE_MM, &card.code);
        if let Some(photo) = &card.photo {
            let alt = format!("{} {}", card.code, labels.card_header[1]);
            docx.image(cell(2), photo, CARD_IMAGE_MM, &alt);
        }
    }
    docx.edits
}

/// Write a bilingual A4 Design Revision Summary `.docx`: what changed between two revisions,
/// where, and by how much. Quantities are printed in the unit of `delta`.
#[cfg(not(target_arch = "wasm32"))]
pub fn write_diff_docx(
    report: &DiffReport,
    delta: &TakeoffDiff,
    opts: &ReportOptions,
    dst: &Path,
) -> Result<()> {
    let edits = diff_docx_edits(report, delta, opts)?;
    if let Some(parent) = dst.parent() {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("cannot create directory {}", parent.display()))?;
    }
    DocxDocument::create_blank()?
        .apply_edits_save(dst, &edits, &edit_options(opts))
        .with_context(|| format!("cannot save {}", dst.display()))?;
    Ok(())
}

/// [`write_diff_docx`] as the bytes of the document.
pub fn diff_docx_bytes(
    report: &DiffReport,
    delta: &TakeoffDiff,
    opts: &ReportOptions,
) -> Result<Vec<u8>> {
    let edits = diff_docx_edits(report, delta, opts)?;
    let (bytes, _) =
        DocxDocument::create_blank()?.apply_edits_bytes(&edits, &edit_options(opts))?;
    Ok(bytes)
}

fn diff_docx_edits(
    report: &DiffReport,
    delta: &TakeoffDiff,
    opts: &ReportOptions,
) -> Result<Vec<DocEdit>> {
    let t = |en: &'static str, ko: &'static str| opts.lang.pick(en, ko);
    let cells = |cells: &[&str]| cells.iter().map(|cell| clean(cell)).collect::<Vec<_>>();
    let quantity = |v: f64| format!("{v:.3}");
    let signed = |v: f64, decimals: usize| {
        if v == 0.0 {
            "0".to_string()
        } else {
            format!("{v:+.decimals$}")
        }
    };
    let unit = report.unit.short_name();
    let out_unit = delta.out_unit.short_name();
    let (added, removed) = (t("Added", "추가"), t("Removed", "삭제"));
    let (modified, relayered) = (t("Modified", "수정"), t("Layer changed", "레이어 변경"));
    let (layer, old, new) = (t("Layer", "레이어"), t("Old", "이전"), t("New", "변경"));
    let areas = t("Change Areas", "변경 영역");
    let texts = t("Text & Dimension Changes", "문자·치수 변경");

    let default_title = t("Design Revision Summary", "설계 변경 요약서");
    let mut docx = DocxBuilder::new(&clean(opts.title.as_deref().unwrap_or(default_title)));
    let file = |path: &str| file_name(Path::new(path));
    let drawings = format!("{} → {}", file(&report.old_file), file(&report.new_file));
    let tolerance = format!("{} {unit}", report.tol);
    let stamp = opts.timestamp_utc.as_deref().map(minute_stamp);
    let metadata = [
        (t("Drawings", "도면"), Some(drawings)),
        (t("Unit", "단위"), Some(unit.to_string())),
        (t("Tolerance", "허용오차"), Some(tolerance)),
        (t("Generated", "작성"), stamp),
    ];
    for (label, value) in metadata {
        if let Some(value) = value {
            docx.paragraph(&clean(&format!("{label}: {value}")), None);
        }
    }

    docx.paragraph(t("Summary", "변경 요약"), Some(2));
    let n = &report.summary;
    let counts = [
        (added, n.added),
        (removed, n.removed),
        (modified, n.modified),
        (relayered, n.layer_changed),
        (t("Unchanged", "변경 없음"), n.unchanged),
        (areas, report.clusters.len()),
        (texts, report.text_changes.len()),
    ];
    let deltas = [
        (
            t("Block count delta", "블록 개수 증감").to_string(),
            signed(delta.delta_block_instances as f64, 0),
        ),
        (
            format!("{} ({out_unit})", t("Length delta", "길이 증감")),
            signed(delta.delta_length, 3),
        ),
        (
            format!("{} ({out_unit}²)", t("Area delta", "면적 증감")),
            signed(delta.delta_area, 3),
        ),
    ];
    let counts = counts.map(|(label, n)| vec![label.to_string(), n.to_string()]);
    let deltas = deltas.map(|(label, delta)| vec![label, delta]);
    let header = [t("Item", "항목"), t("Value", "값")];
    docx.table(&header, vec![5102, 5102], counts.into_iter().chain(deltas));

    let png = PngOptions {
        width: OVERVIEW_PX.0,
        height: OVERVIEW_PX.1,
        ..PngOptions::default()
    };
    let overview = Picture::new(render_diff_png(report, &png)?)?;
    let at = docx.paragraph("", None);
    let alt = t("Revision Overview", "변경 개요도");
    docx.image(at, &overview, OVERVIEW_MM, alt);

    docx.paragraph(areas, Some(2));
    let extent = format!("{} ({unit})", t("Extent", "범위"));
    let items = t("Items", "객체 수");
    let header = [
        t("No.", "번호"),
        items,
        added,
        removed,
        modified,
        relayered,
        &extent,
    ];
    let rows = report.clusters.iter().map(|c| {
        let counts = [
            c.id,
            c.item_count,
            c.added,
            c.removed,
            c.modified,
            c.layer_changed,
        ];
        let mut row: Vec<String> = counts.iter().map(usize::to_string).collect();
        row.push(format!(
            "({:.2}, {:.2}) – ({:.2}, {:.2})",
            c.min_x, c.min_y, c.max_x, c.max_y
        ));
        row
    });
    docx.table(&header, vec![800, 1000, 1000, 1000, 1000, 1400, 4004], rows);

    docx.paragraph(texts, Some(2));
    let header = [t("Area", "영역"), t("Kind", "종류"), layer, old, new];
    let rows = report.text_changes.iter().map(|c| {
        let area = c.cluster_id.map(|id| id.to_string()).unwrap_or_default();
        let old = c.old_text.as_deref().unwrap_or_default();
        let new = c.new_text.as_deref().unwrap_or_default();
        cells(&[&area, &c.kind, &c.layer, old, new])
    });
    docx.table(&header, vec![900, 1000, 2100, 3102, 3102], rows);

    docx.paragraph(t("Block Quantity Changes", "블록 수량 증감"), Some(2));
    let header = [t("Block", "블록"), layer, old, new, t("Delta", "증감")];
    let rows = delta.blocks.iter().filter(|b| b.delta != 0).map(|b| {
        let (old, new) = (b.old_count.to_string(), b.new_count.to_string());
        let delta = signed(b.delta as f64, 0);
        cells(&[&b.block_name, &b.layer, &old, &new, &delta])
    });
    docx.table(&header, vec![3402, 3402, 1100, 1100, 1200], rows);

    let heading = t("Layer Quantity Changes", "레이어 물량 증감");
    docx.paragraph(&format!("{heading} ({out_unit}, {out_unit}²)"), Some(2));
    let header = [
        layer,
        t("Old length", "이전 길이"),
        t("New length", "변경 길이"),
        t("Length delta", "길이 증감"),
        t("Old area", "이전 면적"),
        t("New area", "변경 면적"),
        t("Area delta", "면적 증감"),
    ];
    let changed = |l: &&LayerDeltaRow| l.delta_length != 0.0 || l.delta_area != 0.0;
    let rows = delta.layers.iter().filter(changed).map(|l| {
        vec![
            clean(&l.layer),
            quantity(l.old_length),
            quantity(l.new_length),
            signed(l.delta_length, 3),
            quantity(l.old_area),
            quantity(l.new_area),
            signed(l.delta_area, 3),
        ]
    });
    docx.table(
        &header,
        vec![2404, 1300, 1300, 1300, 1300, 1300, 1300],
        rows,
    );
    Ok(docx.edits)
}

/// One batch of edits that only ever appends to the body, so every path is known up front.
struct DocxBuilder {
    edits: Vec<DocEdit>,
    paragraphs: usize,
    tables: usize,
    last_path: String,
}

impl DocxBuilder {
    /// A4 portrait with 15 mm margins; the title takes the blank document's only paragraph.
    fn new(title: &str) -> Self {
        const MARGIN_TWIPS: u32 = 850;
        let title_path = "/body/p[1]".to_string();
        let page = DocEdit::SetPageSetup {
            section_index: None,
            width_twips: Some(11906),
            height_twips: Some(16838),
            landscape: Some(false),
            margin_top_twips: Some(MARGIN_TWIPS as i32),
            margin_bottom_twips: Some(MARGIN_TWIPS as i32),
            margin_left_twips: Some(MARGIN_TWIPS),
            margin_right_twips: Some(MARGIN_TWIPS),
            margin_header_twips: None,
            margin_footer_twips: None,
            margin_gutter_twips: None,
            different_first_page: None,
            page_num_start: PropChange::Keep,
            page_num_fmt: PropChange::Keep,
        };
        let title = StyledRunInput {
            font_size_half_pt: Some(36),
            ..bold(title)
        };
        Self {
            edits: vec![
                page,
                set_paragraph(title_path.clone(), title, ParagraphAlign::Center),
            ],
            paragraphs: 1,
            tables: 0,
            last_path: title_path,
        }
    }

    fn paragraph(&mut self, text: &str, heading_level: Option<u8>) -> String {
        let run = StyledRunInput {
            text: text.to_string(),
            ..StyledRunInput::default()
        };
        self.paragraphs += 1;
        let path = format!("/body/p[{}]", self.paragraphs);
        let after = std::mem::replace(&mut self.last_path, path.clone());
        self.edits.push(DocEdit::InsertParagraphAfter {
            after_path: Some(after),
            runs: if text.is_empty() { vec![] } else { vec![run] },
            heading_level,
            align: None,
            style_id: None,
            list: None,
        });
        path
    }

    fn table(
        &mut self,
        header: &[&str],
        col_widths_dxa: Vec<u32>,
        rows: impl IntoIterator<Item = Vec<String>>,
    ) -> String {
        self.tables += 1;
        let path = format!("/body/tbl[{}]", self.tables);
        let after = std::mem::replace(&mut self.last_path, path.clone());
        self.edits.push(DocEdit::InsertTable {
            after_path: Some(after),
            rows: 1,
            cols: header.len(),
        });
        self.edits.push(DocEdit::SetTableLayout {
            table_path: path.clone(),
            width: None,
            col_widths_dxa: Some(col_widths_dxa),
        });
        for cells in rows {
            self.edits.push(DocEdit::TableAddRow {
                table_path: path.clone(),
                at_row: None,
                cells,
            });
        }
        // Added rows copy the cell style of the row above, so the header is styled last.
        self.edits.push(DocEdit::SetTableRowProps {
            table_path: path.clone(),
            row: 1,
            cant_split: None,
            tbl_header: Some(true),
            height: None,
        });
        for (i, text) in header.iter().enumerate() {
            let cell = format!("{path}/tr[1]/tc[{}]", i + 1);
            let paragraph = format!("{cell}/p[1]");
            self.edits
                .push(set_paragraph(paragraph, bold(text), ParagraphAlign::Center));
            self.edits.push(DocEdit::TableStyleCell {
                cell_path: cell,
                shading: PropChange::Set("E5E7EB".to_string()),
                v_align: PropChange::Keep,
                borders: None,
                margins: None,
                text_direction: None,
                no_wrap: None,
            });
        }
        path
    }

    fn image(&mut self, path: String, picture: &Picture, max_mm: (f64, f64), alt: &str) {
        let (width, height) = picture.fit(max_mm);
        let center = Some(ParagraphAlign::Center);
        self.edits.push(paragraph_props(path.clone(), center, None));
        self.edits.push(DocEdit::InsertInlineImage {
            path,
            at_char: None,
            image_bytes: picture.bytes.clone(),
            extension: picture.extension.to_string(),
            width_emu: Some(width.unsigned_abs()),
            height_emu: Some(height.unsigned_abs()),
            alt_name: Some(alt.to_string()),
        });
    }
}

fn bold(text: &str) -> StyledRunInput {
    StyledRunInput {
        text: text.to_string(),
        bold: true,
        ..StyledRunInput::default()
    }
}

fn set_paragraph(path: String, run: StyledRunInput, align: ParagraphAlign) -> DocEdit {
    DocEdit::SetParagraph {
        path,
        runs: vec![run],
        align: Some(align),
        spacing: None,
        indent: None,
        page_break_before: None,
        edit_hyperlinks: false,
        preserve_base_style: false,
    }
}

fn paragraph_props(
    path: String,
    align: Option<ParagraphAlign>,
    page_break_before: Option<bool>,
) -> DocEdit {
    DocEdit::SetParagraphProps {
        path,
        align,
        spacing: None,
        indent: None,
        page_break_before,
        keep_next: None,
        keep_lines: None,
        widow_control: None,
        tabs: PropChange::Keep,
        borders: PropChange::Keep,
        shading: PropChange::Keep,
    }
}

const PAGE_W: f32 = 595.28;
const PAGE_H: f32 = 841.89;
const MARGIN: f32 = 42.52;
const CONTENT_W: f32 = PAGE_W - 2.0 * MARGIN;
const BOTTOM: f32 = PAGE_H - MARGIN;
const PAD: f32 = 4.0;
const BODY_PT: f32 = 9.0;
const HEADING_PT: f32 = 12.0;
const TITLE_PT: f32 = 18.0;
/// Height of a card's heading, header row, and pictures.
const CARD_TOP_PT: f32 = 230.0;
/// Line pitch and baseline depth as fractions of the font size.
const LINE_EM: f32 = 1.45;
const BASELINE_EM: f32 = 1.08;

/// Write an A4 inspection `.pdf` report using `krilla 0.8` directly from the same report data.
#[cfg(not(target_arch = "wasm32"))]
pub fn write_inspection_pdf(
    drawing: &Drawing,
    markup: &MarkupFile,
    opts: &ReportOptions,
    dst: &Path,
) -> Result<()> {
    let bytes = inspection_pdf_bytes(drawing, markup, opts, |photo| disk_photo(drawing, photo))?;
    write_atomic_config(dst, &bytes).with_context(|| format!("cannot write {}", dst.display()))
}

/// [`write_inspection_pdf`] as the bytes of the report, with each photo read by `read_photo` from
/// the `photo_path` of its defect.
pub fn inspection_pdf_bytes<F>(
    drawing: &Drawing,
    markup: &MarkupFile,
    opts: &ReportOptions,
    read_photo: F,
) -> Result<Vec<u8>>
where
    F: Fn(&str) -> Result<Vec<u8>>,
{
    let data = ReportData::build(drawing, markup, opts, &read_photo)?;
    let labels = data.lang.labels();
    let mut pdf = PdfLayout::new(labels.no_photo);
    pdf.text(&data.title, TITLE_PT);
    pdf.y += PAD;
    pdf.text(&data.metadata, BODY_PT);
    pdf.y += PAD;
    pdf.images(&[Some(&data.overview)], OVERVIEW_MM)?;
    pdf.y += 2.0 * PAD;
    pdf.text(labels.summary_heading, HEADING_PT);
    let widths = [0.12, 0.11, 0.18, 0.3, 0.29].map(|share| share * CONTENT_W);
    pdf.row(&labels.summary_header, &widths, true);
    for card in &data.cards {
        let memo = first_chars(&card.memo, 60);
        let cells = [
            &card.code,
            card.kind,
            &card.member,
            &card.measurements,
            memo.as_str(),
        ];
        pdf.row(&cells, &widths, false);
    }

    for (i, card) in data.cards.iter().enumerate() {
        if i % 2 == 0 {
            pdf.new_page();
        } else {
            pdf.y = pdf.y.max(PAGE_H / 2.0);
            // The heading and pictures stay together after a long memo.
            pdf.reserve(CARD_TOP_PT);
        }
        pdf.text(&card.heading(i), HEADING_PT);
        pdf.row(&labels.card_header, &[CONTENT_W / 2.0; 2], true);
        pdf.images(&[Some(&card.crop), card.photo.as_ref()], CARD_IMAGE_MM)?;
        pdf.y += PAD;
        pdf.text(&card.details(labels), BODY_PT);
        pdf.text(&card.memo_line(labels), BODY_PT);
    }
    pdf.finish(&data.title)
}

/// The start of a memo on one line; the defect card prints all of it.
fn first_chars(text: &str, max: usize) -> String {
    let line = text.replace('\n', " ");
    match line.char_indices().nth(max) {
        Some((end, _)) => format!("{}…", &line[..end]),
        None => line,
    }
}

/// Page content collected top to bottom, then drawn once the page breaks are known.
struct PdfLayout {
    shaper: TextShaper,
    no_photo: &'static str,
    pages: Vec<Vec<Op>>,
    y: f32,
}

enum Op {
    Text {
        line: ShapedLine,
        x: f32,
        baseline: f32,
        size: f32,
    },
    Image {
        image: Image,
        at: (f32, f32),
        size: Size,
    },
    Cell {
        area: Rect,
        shaded: bool,
    },
}

impl PdfLayout {
    fn new(no_photo: &'static str) -> Self {
        Self {
            shaper: TextShaper::new(),
            no_photo,
            pages: vec![Vec::new()],
            y: MARGIN,
        }
    }

    fn new_page(&mut self) {
        self.pages.push(Vec::new());
        self.y = MARGIN;
    }

    /// Start a new page when `height` does not fit on this one.
    fn reserve(&mut self, height: f32) {
        if self.y + height > BOTTOM {
            self.new_page();
        }
    }

    fn push(&mut self, op: Op) {
        if let Some(page) = self.pages.last_mut() {
            page.push(op);
        }
    }

    /// Full-width wrapped text that continues on the next page when it has to.
    fn text(&mut self, text: &str, size: f32) {
        for line in self.shaper.shape(text, size, CONTENT_W) {
            self.reserve(size * LINE_EM);
            self.push(Op::Text {
                line,
                x: MARGIN,
                baseline: self.y + size * BASELINE_EM,
                size,
            });
            self.y += size * LINE_EM;
        }
    }

    fn row(&mut self, cells: &[&str], widths: &[f32], shaded: bool) {
        let shaped: Vec<Vec<ShapedLine>> = cells
            .iter()
            .zip(widths)
            .map(|(text, width)| self.shaper.shape(text, BODY_PT, width - 2.0 * PAD))
            .collect();
        let pitch = BODY_PT * LINE_EM;
        let line_count = shaped.iter().map(Vec::len).max().unwrap_or(0).max(1);
        let height = line_count as f32 * pitch + 2.0 * PAD;
        self.reserve(height);
        let mut x = MARGIN;
        for (lines, &width) in shaped.into_iter().zip(widths) {
            self.cell(x, width, height, shaded);
            for (i, line) in lines.into_iter().enumerate() {
                self.push(Op::Text {
                    line,
                    x: x + PAD,
                    baseline: self.y + PAD + i as f32 * pitch + BODY_PT * BASELINE_EM,
                    size: BODY_PT,
                });
            }
            x += width;
        }
        self.y += height;
    }

    /// Equal-width framed columns, each with a centered picture or `사진 없음`.
    fn images(&mut self, pictures: &[Option<&Picture>], max_mm: (f64, f64)) -> Result<()> {
        let to_pt = |emu: i64| emu as f32 / EMU_PER_PT;
        let height = to_pt((max_mm.1 * EMU_PER_MM) as i64) + 2.0 * PAD;
        let width = CONTENT_W / pictures.len() as f32;
        self.reserve(height);
        for (i, picture) in pictures.iter().enumerate() {
            let x = MARGIN + i as f32 * width;
            self.cell(x, width, height, false);
            if let Some(picture) = picture {
                let (w, h) = picture.fit(max_mm);
                let (w, h) = (to_pt(w), to_pt(h));
                self.push(Op::Image {
                    image: picture.to_krilla()?,
                    at: (x + (width - w) / 2.0, self.y + (height - h) / 2.0),
                    size: Size::from_wh(w, h).context("the picture has no size")?,
                });
            } else {
                for line in self.shaper.shape(self.no_photo, BODY_PT, width) {
                    let text_width = line.width;
                    self.push(Op::Text {
                        line,
                        x: x + (width - text_width) / 2.0,
                        baseline: self.y + height / 2.0,
                        size: BODY_PT,
                    });
                }
            }
        }
        self.y += height;
        Ok(())
    }

    fn cell(&mut self, x: f32, width: f32, height: f32, shaded: bool) {
        if let Some(area) = Rect::from_xywh(x, self.y, width, height) {
            self.push(Op::Cell { area, shaded });
        }
    }

    fn finish(self, title: &str) -> Result<Vec<u8>> {
        let mut document = Document::new();
        document.set_metadata(
            Metadata::new()
                .title(title.to_string())
                .creator("cad".to_string()),
        );
        for ops in self.pages {
            let settings = PageSettings::from_wh(PAGE_W, PAGE_H).context("A4 page size")?;
            let mut page = document.start_page_with(settings);
            let mut surface = page.surface();
            for op in ops {
                op.draw(&mut surface);
            }
            surface.finish();
            page.finish();
        }
        document
            .finish()
            .map_err(|e| anyhow!("generating PDF: {e}"))
    }
}

impl Op {
    fn draw(self, s: &mut Surface) {
        let gray = |v: u8| rgb::Color::new(v, v, v);
        let fill = |v: u8| Fill {
            paint: gray(v).into(),
            ..Fill::default()
        };
        match self {
            Self::Text {
                line,
                x,
                baseline,
                size,
            } => {
                s.set_stroke(None);
                s.set_fill(Some(fill(0x18)));
                for run in line.runs {
                    let start = PdfPoint::from_xy(x + run.x, baseline);
                    s.draw_glyphs(start, &run.glyphs, run.font, &line.text, size, false);
                }
            }
            Self::Image { image, at, size } => {
                s.push_transform(&Transform::from_translate(at.0, at.1));
                s.draw_image(image, size);
                s.pop();
            }
            Self::Cell { area, shaded } => {
                s.set_fill(shaded.then(|| fill(0xE8)));
                s.set_stroke(Some(Stroke {
                    paint: gray(0x9C).into(),
                    width: 0.5,
                    ..Stroke::default()
                }));
                let mut path = PathBuilder::new();
                path.push_rect(area);
                if let Some(path) = path.finish() {
                    s.draw_path(&path);
                }
            }
        }
    }
}

impl Picture {
    fn to_krilla(&self) -> Result<Image> {
        let data = self.bytes.clone().into();
        let image = match self.extension {
            "png" => Image::from_png(data, true),
            _ => Image::from_jpeg(data, true),
        };
        image.map_err(|e| anyhow!("cannot embed the picture: {e}"))
    }
}

/// System fonts and the faces already loaded for embedding.
struct TextShaper {
    system: FontSystem,
    family: Option<String>,
    faces: HashMap<(fontdb::ID, fontdb::Weight), Option<Font>>,
}

/// One wrapped line in points, from its left baseline end.
struct ShapedLine {
    text: String,
    width: f32,
    runs: Vec<GlyphRun>,
}

struct GlyphRun {
    font: Font,
    x: f32,
    glyphs: Vec<KrillaGlyph>,
}

impl TextShaper {
    fn new() -> Self {
        let (system, family) = crate::fonts::new_font_system();
        Self {
            system,
            family,
            faces: HashMap::new(),
        }
    }

    fn shape(&mut self, text: &str, size: f32, width: f32) -> Vec<ShapedLine> {
        // cosmic-text panics when no font is installed; the report then holds only pictures.
        if self.system.db().is_empty() {
            return Vec::new();
        }
        let mut buffer = Buffer::new_empty(Metrics::new(size, size * LINE_EM));
        buffer.set_size(Some(width), None);
        let family = self.family.as_deref();
        let attrs = Attrs::new().family(family.map_or(Family::SansSerif, Family::Name));
        buffer.set_text(text, &attrs, Shaping::Advanced, None);
        buffer.shape_until_scroll(&mut self.system, false);

        let mut lines = Vec::new();
        for laid_out in buffer.layout_runs() {
            let mut runs: Vec<GlyphRun> = Vec::new();
            for glyph in laid_out.glyphs {
                let (id, weight) = (glyph.font_id, glyph.font_weight);
                let face = self
                    .faces
                    .entry((id, weight))
                    .or_insert_with(|| load_face(self.system.db(), id, weight));
                // A face that cannot be embedded leaves a gap instead of failing the report.
                let Some(font) = face else { continue };
                if runs.last().is_none_or(|run| run.font != *font) {
                    runs.push(GlyphRun {
                        font: font.clone(),
                        x: glyph.x,
                        glyphs: Vec::new(),
                    });
                }
                if let Some(run) = runs.last_mut() {
                    run.glyphs.push(KrillaGlyph {
                        glyph_id: GlyphId::new(u32::from(glyph.glyph_id)),
                        text_range: glyph.start..glyph.end,
                        x_advance: glyph.w / size,
                        x_offset: glyph.x_offset,
                        y_offset: glyph.y_offset,
                        y_advance: 0.0,
                        location: None,
                    });
                }
            }
            lines.push(ShapedLine {
                text: laid_out.text.to_string(),
                width: laid_out.line_w,
                runs,
            });
        }
        lines
    }
}

/// Load a face for embedding, at the shaped weight when it is a variable font.
fn load_face(db: &fontdb::Database, id: fontdb::ID, weight: fontdb::Weight) -> Option<Font> {
    let variation = [(Tag::new(b"wght"), f32::from(weight.0))];
    db.with_face_data(id, |data, index| {
        Font::new_variable(data.to_vec().into(), index, &variation)
    })?
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn timestamps_read_to_the_minute() {
        for (stored, shown) in [
            ("2026-12-25T03:25:25.250Z", "2026-12-25 03:25 UTC"),
            ("2026-12-25T03:25Z", "2026-12-25 03:25 UTC"),
            ("2026-12-24T10:00:00+09:00", "2026-12-24 10:00"),
            // Not a timestamp: printed as it was written.
            ("2026-12-25", "2026-12-25"),
            ("2026-12-25 03:25:25", "2026-12-25 03:25:25"),
            ("어제 오후 세 시쯤 점검", "어제 오후 세 시쯤 점검"),
            ("", ""),
        ] {
            assert_eq!(minute_stamp(stored), shown, "{stored}");
        }
    }

    #[test]
    fn crops_leave_headroom_above_the_defect() {
        // Padded by half the longer side to 200 x 140, then 15% of that height on top.
        let crop = crop_box(Aabb::new(0.0, 0.0, 100.0, 40.0), 0.0);
        assert_eq!(crop, Aabb::new(-50.0, -50.0, 150.0, 90.0 + 21.0));
        // At least 5% of the drawing extent around a small defect.
        let crop = crop_box(Aabb::new(0.0, 0.0, 2.0, 2.0), 1000.0);
        assert_eq!(crop, Aabb::new(-50.0, -50.0, 52.0, 52.0 + 0.15 * 102.0));
        let lone = crop_box(Aabb::from_point(Point::new(5.0, 5.0)), 0.0);
        assert_eq!((lone.min_y, lone.max_y), (4.0, 6.0 + 0.15 * 2.0));
    }
}

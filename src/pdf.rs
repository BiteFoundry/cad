//! Pure-Rust vector PDF exporter built directly on `krilla 0.8` (`krilla::surface::Surface`)
//! and `cosmic-text 0.19` Korean/Unicode glyph shaping.
//!
//! Implemented by M2 Worker 5 (`M2-Pdf-Krilla`).

use std::path::Path;

use anyhow::Result;

use crate::diff::DiffReport;
use crate::model::Drawing;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PaperSize {
    A4,
    A3,
    Letter,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Orientation {
    Auto,
    Landscape,
    Portrait,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum PageFit {
    Paper {
        size: PaperSize,
        orientation: Orientation,
    },
    CustomMm {
        width_mm: f64,
        height_mm: f64,
    },
}

impl Default for PageFit {
    fn default() -> Self {
        Self::Paper {
            size: PaperSize::A3,
            orientation: Orientation::Auto,
        }
    }
}

impl PageFit {
    /// Parse `"a4"`, `"a3"`, `"letter"`, optional `":landscape"` / `":portrait"`, or `"WxHmm"`.
    pub fn parse(spec: &str) -> Result<Self> {
        let _ = spec;
        Ok(Self::default())
    }

    /// Page size in PDF points (`1 mm = 72 / 25.4 pt`).
    pub fn size_pt(self, content_aspect: f64) -> (f32, f32) {
        let _ = content_aspect;
        (1190.55, 841.89)
    }
}

#[derive(Debug, Clone)]
pub struct PdfOptions {
    pub fit: PageFit,
    pub title: Option<String>,
}

impl Default for PdfOptions {
    fn default() -> Self {
        Self {
            fit: PageFit::default(),
            title: None,
        }
    }
}

/// Export a single indexed [`Drawing`] to a pure-Rust vector PDF.
pub fn write_drawing_pdf(drawing: &Drawing, opts: &PdfOptions, dst: &Path) -> Result<()> {
    let _ = (drawing, opts, dst);
    anyhow::bail!("write_drawing_pdf not implemented yet")
}

/// Export a geometric [`DiffReport`] to a color-overlay vector PDF with title block and legend.
pub fn write_diff_pdf(report: &DiffReport, opts: &PdfOptions, dst: &Path) -> Result<()> {
    let _ = (report, opts, dst);
    anyhow::bail!("write_diff_pdf not implemented yet")
}

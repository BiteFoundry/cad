//! Shared A4 inspection report model (`ReportData`) generating both
//! `.docx` (`bitefoundry-docx v0.20.3`) and `.pdf` (`krilla 0.8`) reports with
//! full drawing overview, defect zoom-crop PNGs, and aspect-ratio-preserving field photos.
//!
//! Implemented by Wave 3A Worker 7 (`M4-Markup-Report`).

use std::path::Path;

use anyhow::Result;

use crate::markup::MarkupFile;
use crate::model::Drawing;

#[derive(Debug, Clone, Default)]
pub struct ReportOptions {
    pub title: Option<String>,
    pub inspector: Option<String>,
}

/// Write an A4 inspection `.docx` report using `bitefoundry-docx v0.20.3`.
pub fn write_inspection_docx(
    drawing: &Drawing,
    markup: &MarkupFile,
    opts: &ReportOptions,
    dst: &Path,
) -> Result<()> {
    let _ = (drawing, markup, opts, dst);
    anyhow::bail!("write_inspection_docx not implemented yet")
}

/// Write an A4 inspection `.pdf` report using `krilla 0.8` directly from the same report data.
pub fn write_inspection_pdf(
    drawing: &Drawing,
    markup: &MarkupFile,
    opts: &ReportOptions,
    dst: &Path,
) -> Result<()> {
    let _ = (drawing, markup, opts, dst);
    anyhow::bail!("write_inspection_pdf not implemented yet")
}

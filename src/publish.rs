//! Publish drawings and layouts as one vector PDF, and save local edits with a backup.

use std::collections::HashMap;
#[cfg(not(target_arch = "wasm32"))]
use std::path::Path;

use anyhow::{Context, Result};
#[cfg(not(target_arch = "wasm32"))]
use bitefoundry_runtime::{
    PathScope, check_unlinked, hex_encode, strip_verbatim_prefix, write_atomic_config,
    write_atomic_no_follow,
};
use serde::Serialize;
#[cfg(not(target_arch = "wasm32"))]
use sha2::{Digest, Sha256};

use crate::model::{Drawing, LayoutSpace};
use crate::pdf::{self, PageFit, PdfOptions, TextEngine};
use crate::plot_style::PlotStyleSpec;
use crate::report::ReportLang;

#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub enum PlotScale {
    #[default]
    Fit,
    /// Physical ratio applied to the drawing or the already projected paper layout.
    Ratio { paper_mm: f64, model_units: f64 },
}

impl PlotScale {
    pub fn parse(spec: &str) -> Result<Self> {
        let spec = spec.trim();
        if spec.eq_ignore_ascii_case("fit") {
            return Ok(Self::Fit);
        }
        let (paper, model) = spec
            .split_once(':')
            .with_context(|| format!("invalid scale `{spec}`: expected fit or paper:model"))?;
        let side = |s: &str| {
            s.trim()
                .parse::<f64>()
                .ok()
                .filter(|n| n.is_finite() && *n > 0.0)
                .with_context(|| {
                    format!("invalid scale `{spec}`: expected positive finite numbers")
                })
        };
        Ok(Self::Ratio {
            paper_mm: side(paper)?,
            model_units: side(model)?,
        })
    }
}

#[derive(Debug, Clone)]
pub enum PublishPlotStyle {
    /// Use the layout's named sidecar when present.
    Auto,
    /// Ignore layout plot styles.
    None,
    Explicit(PlotStyleSpec),
}

#[derive(Debug, Clone)]
pub struct PublishItem<'a> {
    pub drawing: &'a Drawing,
    /// Model Space when absent, otherwise the name of a Paper Space layout.
    pub layout: Option<String>,
    pub title: Option<String>,
    pub plot_style: PlotStyleSpec,
}

#[derive(Debug, Clone)]
pub struct PublishOptions {
    pub fit: PageFit,
    pub scale: PlotScale,
    pub lang: ReportLang,
    pub title: Option<String>,
}

fn named_layout<'a>(drawing: &'a Drawing, name: &str) -> Result<&'a LayoutSpace> {
    drawing.layout_by_name(name).with_context(|| {
        format!(
            "unknown layout `{name}` in {}",
            drawing.source_path.display()
        )
    })
}

/// Expand one drawing in requested order, or in tab order for an automatic sheet set.
pub fn expand_publish_targets<'a>(
    drawing: &'a Drawing,
    requested_layouts: Option<&[String]>,
    sidecars: &HashMap<String, PlotStyleSpec>,
    plot_style: &PublishPlotStyle,
) -> Result<Vec<PublishItem<'a>>> {
    let item = |layout: Option<&LayoutSpace>| {
        let style = match plot_style {
            PublishPlotStyle::None => PlotStyleSpec::None,
            PublishPlotStyle::Explicit(spec) => spec.clone(),
            PublishPlotStyle::Auto => layout
                .and_then(|l| l.plot_style_sheet.as_deref())
                .and_then(|name| {
                    sidecars.get(name).or_else(|| {
                        sidecars
                            .iter()
                            .find(|(key, _)| key.eq_ignore_ascii_case(name))
                            .map(|(_, spec)| spec)
                    })
                })
                .cloned()
                .unwrap_or_default(),
        };
        PublishItem {
            drawing,
            layout: layout.map(|l| l.name.to_string()),
            title: None,
            plot_style: style,
        }
    };
    if let Some(names) = requested_layouts.filter(|names| !names.is_empty()) {
        return names
            .iter()
            .map(|name| {
                if name == "Model" {
                    Ok(item(None))
                } else {
                    Ok(item(Some(named_layout(drawing, name)?)))
                }
            })
            .collect();
    }
    let mut layouts: Vec<_> = drawing.layouts.iter().filter(|l| l.has_content()).collect();
    if layouts.is_empty() {
        return Ok(vec![item(None)]);
    }
    layouts.sort_by_key(|l| l.tab_order);
    Ok(layouts.into_iter().map(|l| item(Some(l))).collect())
}

/// One page per item, in order, sharing the font engine across all drawings.
pub fn publish_pdf_bytes(items: &[PublishItem<'_>], opts: &PublishOptions) -> Result<Vec<u8>> {
    let first = items.first().context("no sheets to publish")?;
    let mut pages = Vec::with_capacity(items.len());
    for item in items {
        let page = PdfOptions {
            fit: opts.fit,
            scale: opts.scale,
            title: item.title.clone().or_else(|| opts.title.clone()),
            lang: opts.lang,
            plot_style: item.plot_style.clone(),
        };
        pages.push(match &item.layout {
            Some(name) => pdf::layout_sheet(item.drawing, named_layout(item.drawing, name)?, &page),
            None => pdf::drawing_sheet(item.drawing, &page),
        });
    }
    let title = opts
        .title
        .clone()
        .or_else(|| first.title.clone())
        .unwrap_or_else(|| pdf::file_name(&first.drawing.source_path));
    pdf::pages_pdf_bytes(pages, title, opts.fit, &mut TextEngine::new())
}

#[cfg(not(target_arch = "wasm32"))]
pub fn write_publish_pdf(
    items: &[PublishItem<'_>],
    opts: &PublishOptions,
    dst: &Path,
) -> Result<()> {
    let bytes = publish_pdf_bytes(items, opts)?;
    write_atomic_config(dst, &bytes).with_context(|| format!("writing {}", dst.display()))
}

#[derive(Debug, Clone, Serialize)]
pub struct SaveResult {
    pub path: String,
    pub backup_path: Option<String>,
    pub bytes: usize,
    pub sha256_prefix: String,
    #[serde(skip)]
    pub new_sha256: [u8; 32],
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dwg_diagnostics: Option<usize>,
}

#[derive(Debug)]
pub enum SaveError {
    Conflict(String),
    BadRequest(String),
    Io(anyhow::Error),
}

/// The caller holds the drawing's path lock from before this check through the tab update.
#[cfg(not(target_arch = "wasm32"))]
pub fn save_with_backup(
    scope: &PathScope,
    raw_target: &Path,
    expected_canonical: &Path,
    expected_disk_sha256: &[u8; 32],
    new_bytes: &[u8],
    dwg_diagnostics: Option<usize>,
) -> Result<SaveResult, SaveError> {
    use SaveError::{BadRequest, Conflict, Io};

    let ext = raw_target
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or_default();
    if !ext.eq_ignore_ascii_case("dxf") && !ext.eq_ignore_ascii_case("dwg") {
        return Err(BadRequest("expected a .dxf or .dwg drawing".into()));
    }
    let unresolved = scope
        .root()
        .map_or_else(|| raw_target.to_owned(), |root| root.join(raw_target));
    check_unlinked(&unresolved, scope.root()).map_err(|e| BadRequest(e.to_string()))?;
    if scope
        .resolve(raw_target, false)
        .map_err(|e| BadRequest(e.to_string()))?
        != expected_canonical
    {
        return Err(BadRequest(
            "drawing path changed since it was opened".into(),
        ));
    }

    let conflict = || {
        Conflict("drawing changed or removed on disk since it was opened — export a copy or reload first".into())
    };
    let on_disk = match std::fs::read(expected_canonical) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Err(conflict()),
        Err(e) => return Err(Io(e.into())),
    };
    if Sha256::digest(&on_disk).as_slice() != expected_disk_sha256 {
        return Err(conflict());
    }

    let backup = expected_canonical.with_extension("bak");
    check_unlinked(&backup, scope.root()).map_err(|e| BadRequest(e.to_string()))?;
    write_atomic_no_follow(&backup, &on_disk)
        .with_context(|| format!("writing backup {}", backup.display()))
        .map_err(Io)?;
    write_atomic_no_follow(expected_canonical, new_bytes)
        .with_context(|| format!("saving {}", expected_canonical.display()))
        .map_err(Io)?;
    let new_sha256: [u8; 32] = Sha256::digest(new_bytes).into();
    Ok(SaveResult {
        path: clean_display(expected_canonical),
        backup_path: Some(clean_display(&backup)),
        bytes: new_bytes.len(),
        sha256_prefix: hex_encode(&new_sha256[..8]),
        new_sha256,
        dwg_diagnostics,
    })
}

#[cfg(not(target_arch = "wasm32"))]
fn clean_display(path: &Path) -> String {
    let text = path.display().to_string();
    strip_verbatim_prefix(&text).into_owned()
}

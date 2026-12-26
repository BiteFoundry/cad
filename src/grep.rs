//! Case-insensitive text search over a drawing or a whole folder.

#[cfg(not(target_arch = "wasm32"))]
use std::path::{Path, PathBuf};

#[cfg(not(target_arch = "wasm32"))]
use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};
use smol_str::SmolStr;

#[cfg(not(target_arch = "wasm32"))]
use crate::batch::{collect_cad_files, display_name, map_cad_files};
#[cfg(not(target_arch = "wasm32"))]
use crate::model::Unit;
use crate::model::{Drawing, EntityKind, FileError};
use crate::spatial::{VisitedLeaf, walk_all_leaves, walk_layout_leaves};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GrepMatch {
    pub file: String,
    /// `"Model"` or the Paper Space layout name.
    pub layout: SmolStr,
    /// Uppercase hex handle of the text entity.
    pub handle: String,
    pub layer: SmolStr,
    pub x: f64,
    pub y: f64,
    pub text: SmolStr,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GrepReport {
    pub query: String,
    /// Drawings found, including those listed in `errors`.
    pub files_scanned: usize,
    pub matches: Vec<GrepMatch>,
    pub errors: Vec<FileError>,
}

/// Search the drawing at `path`, or every drawing below it, for text containing `query`. Files are
/// named relative to a folder `path`.
#[cfg(not(target_arch = "wasm32"))]
pub fn grep_path(path: &Path, query: &str, input_unit: Option<Unit>) -> Result<GrepReport> {
    ensure!(!query.is_empty(), "the text to search for is empty");
    let files = collect_cad_files(path)?;
    let base = path.is_dir().then_some(path);
    Ok(grep_files(&files, base, query, input_unit))
}

/// Search `files` for text containing the non-empty `query`, naming them relative to `base_dir`.
/// Matches keep the order of `files`, Model Space before layouts, then drawing order.
#[cfg(not(target_arch = "wasm32"))]
pub fn grep_files(
    files: &[PathBuf],
    base_dir: Option<&Path>,
    query: &str,
    input_unit: Option<Unit>,
) -> GrepReport {
    let needle = query.to_lowercase();
    let (matches, mut errors) = map_cad_files(files, input_unit, |file, drawing| {
        drawing_texts(&display_name(file, base_dir), drawing, &needle)
    });
    for error in &mut errors {
        error.file = display_name(Path::new(&error.file), base_dir);
    }
    GrepReport {
        query: query.to_owned(),
        files_scanned: files.len(),
        matches: matches.into_iter().flatten().collect(),
        errors,
    }
}

/// Every text of a loaded drawing under the name `file_label`: Model Space before layouts, then
/// drawing order.
pub fn collect_drawing_texts(file_label: &str, drawing: &Drawing) -> Vec<GrepMatch> {
    drawing_texts(file_label, drawing, "")
}

/// Search one loaded drawing, under the name `file_label`, for text containing `query`.
pub fn grep_drawing(file_label: &str, drawing: &Drawing, query: &str) -> GrepReport {
    GrepReport {
        query: query.to_owned(),
        files_scanned: 1,
        matches: drawing_texts(file_label, drawing, &query.to_lowercase()),
        errors: Vec::new(),
    }
}

/// The texts of `drawing` that contain the lowercase `needle`.
fn drawing_texts(file_label: &str, drawing: &Drawing, needle: &str) -> Vec<GrepMatch> {
    let mut found = Vec::new();
    let mut visit = |layout: &SmolStr, leaf: VisitedLeaf| {
        if let Some(EntityKind::Text { pos, content, .. }) = leaf.entity.kind.logical()
            && content.to_lowercase().contains(needle)
        {
            let at = leaf.xform.apply(*pos);
            found.push(GrepMatch {
                file: file_label.to_owned(),
                layout: layout.clone(),
                handle: format!("{:X}", leaf.entity.handle),
                layer: leaf.style.layer,
                x: at.x,
                y: at.y,
                text: content.clone(),
            });
        }
    };
    let model = SmolStr::new_static("Model");
    walk_all_leaves(drawing, &mut |leaf| visit(&model, leaf));
    for layout in &drawing.layouts {
        walk_layout_leaves(drawing, layout, &mut |leaf| visit(&layout.name, leaf));
    }
    found
}

/// `<file>:<layout>:<handle>:<layer>:(<x>,<y>): <text>` on one line, with the line breaks of an
/// `MTEXT` shown as spaces.
pub fn format_match(m: &GrepMatch) -> String {
    format!(
        "{}:{}:{}:{}:({:.1},{:.1}): {}",
        m.file,
        m.layout,
        m.handle,
        m.layer,
        m.x,
        m.y,
        m.text.replace('\n', " ")
    )
}

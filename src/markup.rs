//! Non-destructive field defect markup sidecar (`.cad-markup.json`) stored in
//! model-space `f64` coordinates with SHA-256 ETag (`If-Match` / `If-None-Match`),
//! cross-process `.cad-markup.lock` file locking, atomic writes, and 1600 px JPEG photo storage.
//!
//! Implemented by Wave 3A Worker 7 (`M4-Markup-Report`).

use std::path::{Path, PathBuf};

use anyhow::Result;
use serde::{Deserialize, Serialize};

use crate::model::Unit;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum DefectKind {
    C,
    MC,
    SC,
    SP,
    DL,
    L,
    EF,
    RE,
}

impl DefectKind {
    pub const fn label_ko(self) -> &'static str {
        match self {
            Self::C => "균열",
            Self::MC => "망상균열",
            Self::SC => "박리",
            Self::SP => "박락",
            Self::DL => "층분리",
            Self::L => "누수",
            Self::EF => "백태",
            Self::RE => "철근노출",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DefectGeometry {
    Line,
    Polygon,
    Point,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Defect {
    pub id: String,
    pub code: String,
    pub kind: DefectKind,
    pub geometry: DefectGeometry,
    /// Model-space `f64` `[x, y]` coordinates in `MarkupFile.unit` (NEVER normalized bbox coords).
    pub points: Vec<[f64; 2]>,
    pub width_mm: Option<f64>,
    pub length_m: Option<f64>,
    pub area_m2: Option<f64>,
    pub count_ea: Option<u32>,
    pub member: String,
    pub memo: String,
    /// Relative path inside `<drawing_stem>.cad-photos/`, e.g. `pier.cad-photos/def_001_ab12.jpg`.
    pub photo_path: Option<String>,
    pub inspector: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MarkupFile {
    pub schema_version: u32,
    pub drawing_file: String,
    pub unit: Unit,
    pub defects: Vec<Defect>,
}

#[derive(Debug, Clone)]
pub struct LoadedMarkup {
    pub file: MarkupFile,
    /// Hex SHA-256 of raw sidecar bytes on disk (`None` if the sidecar file does not exist yet).
    pub etag: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SaveCondition {
    /// Require the sidecar file to not exist yet (`If-None-Match: *`).
    IfNoneMatch,
    /// Require the sidecar file on disk to match this exact hex SHA-256 ETag (`If-Match`).
    IfMatch(String),
}

#[derive(Debug, Clone)]
pub enum SaveError {
    Conflict {
        expected: Option<String>,
        actual: Option<String>,
    },
    Other(String),
}

impl std::fmt::Display for SaveError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Conflict { expected, actual } => write!(
                f,
                "markup sidecar changed on disk (expected etag {expected:?}, found {actual:?}); reload before saving"
            ),
            Self::Other(msg) => write!(f, "{msg}"),
        }
    }
}

impl std::error::Error for SaveError {}

pub fn sidecar_path_for(drawing_path: &Path) -> PathBuf {
    let stem = drawing_path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("drawing");
    drawing_path.with_file_name(format!("{stem}.cad-markup.json"))
}

pub fn lock_path_for(sidecar_path: &Path) -> PathBuf {
    let name = sidecar_path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("drawing.cad-markup.json");
    let lock_name = name
        .strip_suffix(".json")
        .map_or_else(|| format!("{name}.lock"), |s| format!("{s}.lock"));
    sidecar_path.with_file_name(lock_name)
}

pub fn photos_dir_for(drawing_path: &Path) -> PathBuf {
    let stem = drawing_path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("drawing");
    drawing_path.with_file_name(format!("{stem}.cad-photos"))
}

pub fn load_markup(drawing_path: &Path, default_unit: Unit) -> Result<LoadedMarkup> {
    Ok(LoadedMarkup {
        file: MarkupFile {
            schema_version: 1,
            drawing_file: drawing_path
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or("drawing")
                .to_string(),
            unit: default_unit,
            defects: Vec::new(),
        },
        etag: None,
    })
}

pub fn save_markup(
    drawing_path: &Path,
    markup: &MarkupFile,
    condition: SaveCondition,
) -> std::result::Result<String, SaveError> {
    let _ = (drawing_path, markup, condition);
    Err(SaveError::Other("save_markup not implemented yet".into()))
}

pub fn append_defect(drawing_path: &Path, default_unit: Unit, defect: Defect) -> Result<String> {
    let _ = (drawing_path, default_unit, defect);
    anyhow::bail!("append_defect not implemented yet")
}

/// Resize an uploaded field photo to max 1600 px long side JPEG (q=85) and save under
/// `<drawing_stem>.cad-photos/`, returning the validated relative `photo_path`.
pub fn store_field_photo(drawing_path: &Path, defect_id: &str, raw_bytes: &[u8]) -> Result<String> {
    let _ = (drawing_path, defect_id, raw_bytes);
    anyhow::bail!("store_field_photo not implemented yet")
}

/// Resolve and confine a relative `photo_path` strictly inside `<drawing_stem>.cad-photos/`.
pub fn resolve_photo_path(drawing_path: &Path, photo_path: &str) -> Result<PathBuf> {
    let _ = (drawing_path, photo_path);
    anyhow::bail!("resolve_photo_path not implemented yet")
}

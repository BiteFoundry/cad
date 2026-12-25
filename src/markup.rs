//! Non-destructive field defect markup sidecar (`.cad-markup.json`) stored in
//! model-space `f64` coordinates with SHA-256 ETag (`If-Match` / `If-None-Match`),
//! cross-process `.cad-markup.lock` file locking, atomic writes, 1600 px JPEG photo storage, and
//! a `drawing_file` ownership check for drawings that share a stem.
//!
//! Implemented by Wave 3A Worker 7 (`M4-Markup-Report`).

#[cfg(not(target_arch = "wasm32"))]
use std::fs::{self, File};
use std::io::Cursor;
#[cfg(not(target_arch = "wasm32"))]
use std::io::ErrorKind;
#[cfg(not(target_arch = "wasm32"))]
use std::path::{Component, Path, PathBuf};

use anyhow::{Context, Result, bail};
#[cfg(not(target_arch = "wasm32"))]
use bitefoundry_runtime::{PathScope, check_unlinked, sanitize_filename, write_atomic_no_follow};
use image::codecs::jpeg::JpegEncoder;
use image::imageops::FilterType;
use image::{DynamicImage, ImageDecoder, ImageReader};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::model::Unit;

/// Longest side of a stored field photo, in pixels.
const PHOTO_MAX_PX: u32 = 1600;
const PHOTO_JPEG_QUALITY: u8 = 85;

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
    RFI,
    RV,
    LN,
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
            Self::RFI => "설계질의",
            Self::RV => "설계검토",
            Self::LN => "도면린트",
        }
    }

    pub const fn label_en(self) -> &'static str {
        match self {
            Self::C => "Crack",
            Self::MC => "Map Crack",
            Self::SC => "Scaling",
            Self::SP => "Spalling",
            Self::DL => "Delamination",
            Self::L => "Leakage",
            Self::EF => "Efflorescence",
            Self::RE => "Rebar Exposure",
            Self::RFI => "RFI",
            Self::RV => "Design Review",
            Self::LN => "Drawing Lint",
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
    NotOwner(OwnershipError),
    Other(String),
}

impl std::fmt::Display for SaveError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Conflict { expected, actual } => write!(
                f,
                "markup sidecar changed on disk (expected etag {expected:?}, found {actual:?}); reload before saving"
            ),
            Self::NotOwner(e) => write!(f, "{e}"),
            Self::Other(msg) => write!(f, "{msg}"),
        }
    }
}

impl std::error::Error for SaveError {}

/// The sidecar beside a drawing belongs to another drawing with the same stem, as `plan.dwg`
/// and `plan.dxf` in one folder would share `plan.cad-markup.json`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OwnershipError {
    pub drawing_file: String,
    /// `drawing_file` of the sidecar.
    pub owner: String,
}

impl std::fmt::Display for OwnershipError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "the markup beside {} belongs to '{}', so it is not opened or changed for this drawing",
            self.drawing_file, self.owner
        )
    }
}

impl std::error::Error for OwnershipError {}

/// Hex SHA-256 of `bytes`: the ETag of a sidecar, and the content hash in upload and photo names.
pub fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    digest.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// Turn an uploaded field photo upright and into a JPEG (q=85) of at most 1600 px on its long side.
pub fn encode_field_photo(raw_bytes: &[u8]) -> Result<Vec<u8>> {
    let mut decoder = ImageReader::new(Cursor::new(raw_bytes))
        .with_guessed_format()?
        .into_decoder()
        .context("cannot read the photo")?;
    // Phones store portrait shots sideways plus an EXIF flag, which re-encoding drops.
    let orientation = decoder.orientation()?;
    let mut photo = DynamicImage::from_decoder(decoder).context("cannot decode the photo")?;
    photo.apply_orientation(orientation);
    if photo.width().max(photo.height()) > PHOTO_MAX_PX {
        photo = photo.resize(PHOTO_MAX_PX, PHOTO_MAX_PX, FilterType::Lanczos3);
    }
    let mut jpeg = Vec::new();
    JpegEncoder::new_with_quality(&mut jpeg, PHOTO_JPEG_QUALITY).encode_image(&photo.to_rgb8())?;
    Ok(jpeg)
}

/// `owner`, the `drawing_file` of a markup, has to name the drawing `drawing_name`. Letter case is
/// not compared, since `PLAN.DXF` opens `plan.dxf` on Windows and macOS.
pub fn check_owner_name(
    drawing_name: &str,
    owner: &str,
) -> std::result::Result<(), OwnershipError> {
    if owner.to_lowercase() == drawing_name.to_lowercase() {
        return Ok(());
    }
    Err(OwnershipError {
        drawing_file: drawing_name.to_owned(),
        owner: owner.to_owned(),
    })
}

/// `<drawing_stem>.cad-photos`, the photo folder of the drawing named `drawing_name`.
pub fn photos_dir_name(drawing_name: &str) -> String {
    let stem = drawing_name.rsplit_once('.').map_or(drawing_name, |s| s.0);
    format!("{stem}.cad-photos")
}

/// The file name of a relative `photo_path`, which has to be `<drawing_stem>.cad-photos/<name>`.
pub fn validate_relative_photo_path(drawing_name: &str, photo_path: &str) -> Result<String> {
    let dir = photos_dir_name(drawing_name);
    let name = photo_path
        .strip_prefix(dir.as_str())
        .and_then(|rest| rest.strip_prefix('/'));
    match name {
        Some(name) if !(matches!(name, "" | "." | "..") || name.contains(['/', '\\'])) => {
            Ok(name.to_owned())
        }
        _ => bail!("photo path '{photo_path}' is outside {dir}"),
    }
}

#[cfg(not(target_arch = "wasm32"))]
pub fn sidecar_path_for(drawing_path: &Path) -> PathBuf {
    let stem = drawing_path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("drawing");
    drawing_path.with_file_name(format!("{stem}.cad-markup.json"))
}

#[cfg(not(target_arch = "wasm32"))]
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

#[cfg(not(target_arch = "wasm32"))]
pub fn photos_dir_for(drawing_path: &Path) -> PathBuf {
    let stem = drawing_path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("drawing");
    drawing_path.with_file_name(format!("{stem}.cad-photos"))
}

/// Read the sidecar of `drawing_path`, or an empty one with `etag: None` when there is none yet.
#[cfg(not(target_arch = "wasm32"))]
pub fn load_markup(drawing_path: &Path, default_unit: Unit) -> Result<LoadedMarkup> {
    let sidecar = sidecar_path_for(drawing_path);
    let Some(bytes) = read_sidecar(&sidecar)? else {
        let name = drawing_path.file_name().unwrap_or_default();
        return Ok(LoadedMarkup {
            file: MarkupFile {
                schema_version: 1,
                drawing_file: name.to_string_lossy().into_owned(),
                unit: default_unit,
                defects: Vec::new(),
            },
            etag: None,
        });
    };
    check_sidecar_owner(drawing_path, &bytes)?;
    let file: MarkupFile = serde_json::from_slice(&bytes)
        .with_context(|| format!("cannot parse {}", sidecar.display()))?;
    check_photo_paths(drawing_path, &file.defects)?;
    Ok(LoadedMarkup {
        file,
        etag: Some(sha256_hex(&bytes)),
    })
}

/// Replace the sidecar if `condition` holds for the file on disk, returning its new ETag.
#[cfg(not(target_arch = "wasm32"))]
pub fn save_markup(
    drawing_path: &Path,
    markup: &MarkupFile,
    condition: SaveCondition,
) -> std::result::Result<String, SaveError> {
    let other = |e: anyhow::Error| SaveError::Other(format!("{e:#}"));
    check_owner(drawing_path, &markup.drawing_file).map_err(SaveError::NotOwner)?;
    check_photo_paths(drawing_path, &markup.defects).map_err(other)?;
    let sidecar = sidecar_path_for(drawing_path);
    let _lock = lock_sidecar(&sidecar).map_err(other)?;
    let on_disk = read_sidecar(&sidecar).map_err(other)?;
    if let Some(bytes) = &on_disk {
        check_sidecar_owner(drawing_path, bytes).map_err(SaveError::NotOwner)?;
    }
    let actual = on_disk.map(|bytes| sha256_hex(&bytes));
    let expected = match condition {
        SaveCondition::IfNoneMatch => None,
        SaveCondition::IfMatch(etag) => Some(etag),
    };
    if actual != expected {
        return Err(SaveError::Conflict { expected, actual });
    }
    write_sidecar(&sidecar, markup).map_err(other)
}

/// Add one defect to the latest sidecar on disk, returning its new ETag.
#[cfg(not(target_arch = "wasm32"))]
pub fn append_defect(drawing_path: &Path, default_unit: Unit, defect: Defect) -> Result<String> {
    check_photo_paths(drawing_path, std::slice::from_ref(&defect))?;
    let sidecar = sidecar_path_for(drawing_path);
    let _lock = lock_sidecar(&sidecar)?;
    let mut markup = load_markup(drawing_path, default_unit)?.file;
    markup.defects.push(defect);
    write_sidecar(&sidecar, &markup)
}

/// Resize an uploaded field photo to max 1600 px long side JPEG (q=85) and save under
/// `<drawing_stem>.cad-photos/`, returning the validated relative `photo_path`.
///
/// The name holds a hash of the content, so a replacement never overwrites the photo the sidecar
/// still refers to.
#[cfg(not(target_arch = "wasm32"))]
pub fn store_field_photo(drawing_path: &Path, defect_id: &str, raw_bytes: &[u8]) -> Result<String> {
    if let Some(bytes) = read_sidecar(&sidecar_path_for(drawing_path))? {
        check_sidecar_owner(drawing_path, &bytes)?;
    }
    let jpeg = encode_field_photo(raw_bytes)?;

    let id = sanitize_filename(defect_id, "photo");
    let name = format!("{id}_{}.jpg", &sha256_hex(&jpeg)[..8]);
    let dir = photos_dir_for(drawing_path);
    let dir_name = dir.file_name().unwrap_or_default().to_string_lossy();
    let relative = format!("{dir_name}/{name}");
    resolve_photo_path(drawing_path, &relative)?;
    let path = dir.join(name);
    write_atomic_no_follow(&path, &jpeg)
        .with_context(|| format!("cannot write {}", path.display()))?;
    Ok(relative)
}

/// Resolve and confine a relative `photo_path` strictly inside `<drawing_stem>.cad-photos/`.
/// The photo itself does not have to exist.
#[cfg(not(target_arch = "wasm32"))]
pub fn resolve_photo_path(drawing_path: &Path, photo_path: &str) -> Result<PathBuf> {
    let photos_dir = photos_dir_for(drawing_path);
    let raw = Path::new(photo_path);
    let is_inside = raw
        .strip_prefix(photos_dir.file_name().unwrap_or_default())
        .is_ok_and(|rest| {
            rest.file_name().is_some()
                && rest.components().all(|c| matches!(c, Component::Normal(_)))
        });
    if !is_inside {
        bail!(
            "photo path '{photo_path}' is outside {}",
            photos_dir.display()
        );
    }
    let folder = drawing_path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let context = || format!("photo path '{photo_path}' is not allowed");
    check_unlinked(&folder.join(raw), Some(folder)).with_context(context)?;
    PathScope::new(folder, true)
        .and_then(|scope| scope.resolve(raw, true))
        .with_context(context)
}

#[cfg(not(target_arch = "wasm32"))]
fn check_photo_paths(drawing_path: &Path, defects: &[Defect]) -> Result<()> {
    for defect in defects {
        if let Some(photo) = &defect.photo_path {
            resolve_photo_path(drawing_path, photo)
                .with_context(|| format!("defect {}", defect.code))?;
        }
    }
    Ok(())
}

/// [`check_owner_name`] for the drawing at `drawing_path`.
#[cfg(not(target_arch = "wasm32"))]
fn check_owner(drawing_path: &Path, owner: &str) -> std::result::Result<(), OwnershipError> {
    let name = drawing_path.file_name().unwrap_or_default();
    check_owner_name(&name.to_string_lossy(), owner)
}

/// [`check_owner`] for the sidecar `bytes` on disk; one that names no drawing has no owner yet.
#[cfg(not(target_arch = "wasm32"))]
fn check_sidecar_owner(
    drawing_path: &Path,
    bytes: &[u8],
) -> std::result::Result<(), OwnershipError> {
    #[derive(Deserialize)]
    struct Owner {
        drawing_file: String,
    }
    match serde_json::from_slice::<Owner>(bytes) {
        Ok(Owner { drawing_file }) if !drawing_file.is_empty() => {
            check_owner(drawing_path, &drawing_file)
        }
        _ => Ok(()),
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn read_sidecar(sidecar: &Path) -> Result<Option<Vec<u8>>> {
    match fs::read(sidecar) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e).with_context(|| format!("cannot read {}", sidecar.display())),
    }
}

/// Write the sidecar and return its ETag; the caller holds the lock.
#[cfg(not(target_arch = "wasm32"))]
fn write_sidecar(sidecar: &Path, markup: &MarkupFile) -> Result<String> {
    let bytes = serde_json::to_vec_pretty(markup)?;
    write_atomic_no_follow(sidecar, &bytes)
        .with_context(|| format!("cannot write {}", sidecar.display()))?;
    Ok(sha256_hex(&bytes))
}

/// Exclusive cross-process lock, held until the returned file is dropped. It is a separate file
/// because every save replaces the sidecar itself.
#[cfg(not(target_arch = "wasm32"))]
fn lock_sidecar(sidecar: &Path) -> Result<File> {
    let path = lock_path_for(sidecar);
    let lock = File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(&path)
        .and_then(|file| file.lock().map(|()| file));
    lock.with_context(|| format!("cannot lock {}", path.display()))
}

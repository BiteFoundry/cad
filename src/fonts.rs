//! The fonts of PNG, PDF, and report text: the installed ones, and one registered at run time for
//! where none are installed, as in a browser.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, PoisonError};

use anyhow::{Result, anyhow};
use cosmic_text::{FontSystem, fontdb};

/// First available family wins; other scripts and missing glyphs use cosmic-text's fallback.
pub const PREFERRED_FAMILIES: [&str; 8] = [
    "Malgun Gothic",
    "Apple SD Gothic Neo",
    "Pretendard",
    "Noto Sans CJK KR",
    "Noto Sans KR",
    "NanumGothic",
    "Nanum Gothic",
    "DejaVu Sans",
];

static REGISTERED_FONT: Mutex<Option<Vec<u8>>> = Mutex::new(None);
static FONT_GEN: AtomicU64 = AtomicU64::new(0);

/// Use the font file `bytes` in every font system made from now on, returning its face count.
/// Bytes that hold no font face, such as a damaged file or an error page, are refused.
pub fn register_font_bytes(bytes: Vec<u8>) -> Result<usize> {
    let mut db = fontdb::Database::new();
    db.load_font_data(bytes.clone());
    let faces = db.len();
    if faces == 0 {
        return Err(anyhow!("no valid font face found"));
    }
    *REGISTERED_FONT
        .lock()
        .unwrap_or_else(PoisonError::into_inner) = Some(bytes);
    FONT_GEN.fetch_add(1, Ordering::Release);
    Ok(faces)
}

/// Counts the fonts registered so far; a cached font system is stale once this changes.
pub fn generation() -> u64 {
    FONT_GEN.load(Ordering::Acquire)
}

/// The installed fonts plus the registered one, and the family to shape text with: `None` when
/// there is no font at all.
pub fn new_font_system() -> (FontSystem, Option<String>) {
    #[cfg(not(target_arch = "wasm32"))]
    let mut system = FontSystem::new();
    // A browser has no installed fonts to scan.
    #[cfg(target_arch = "wasm32")]
    let mut system =
        FontSystem::new_with_locale_and_db("ko-KR".to_string(), fontdb::Database::new());
    let registered = REGISTERED_FONT
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    if let Some(bytes) = &*registered {
        system.db_mut().load_font_data(bytes.clone());
    }
    let families = || system.db().faces().flat_map(|face| &face.families);
    let preferred = PREFERRED_FAMILIES
        .into_iter()
        .find(|name| families().any(|(family, _)| family == name));
    let family = match preferred {
        Some(name) => Some(name.to_string()),
        None => families().next().map(|(family, _)| family.clone()),
    };
    (system, family)
}

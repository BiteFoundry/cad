//! DWG/DXF loader translating `acadrust =0.6.9` documents into [`Drawing`].
//!
//! Implemented by M1 Worker 2 (`M1-Loader-Info`).

use std::path::Path;

use anyhow::Result;

use crate::model::{Drawing, Unit};

/// Load a DWG or DXF file into an unindexed [`Drawing`] (`spatial::index_drawing` builds bottom-up
/// block bounding boxes, `FlatBvh` indices, and circular-block cycle diagnostics).
pub fn load_raw(path: &Path, input_unit_override: Option<Unit>) -> Result<Drawing> {
    let _ = (path, input_unit_override);
    anyhow::bail!("load_raw not implemented yet")
}

/// Load a DWG or DXF file and build all spatial indices (`load_raw` + `spatial::index_drawing`).
pub fn load_drawing(path: &Path, input_unit_override: Option<Unit>) -> Result<Drawing> {
    let mut drawing = load_raw(path, input_unit_override)?;
    crate::spatial::index_drawing(&mut drawing);
    Ok(drawing)
}

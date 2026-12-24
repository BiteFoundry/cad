//! Quantity takeoff / BOM aggregation (per-block counts, per-layer lengths & areas)
//! and 3-phase `bitefoundry-xlsx v0.20.3` workbook export.
//!
//! Implemented by M2 Worker 4 (`M2-Takeoff-Xlsx`).

use std::path::Path;

use anyhow::Result;
use serde::{Deserialize, Serialize};
use smol_str::SmolStr;

use crate::model::{Drawing, Unit};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TakeoffOptions {
    /// Target output unit for lengths (`out_unit`) and areas (`out_unit^2`).
    /// When `None`, uses `drawing.unit`.
    pub out_unit: Option<Unit>,
}

impl Default for TakeoffOptions {
    fn default() -> Self {
        Self { out_unit: None }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BlockCountRow {
    pub block_name: SmolStr,
    pub layer: SmolStr,
    pub count: usize,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LayerTakeoffRow {
    pub layer: SmolStr,
    pub entity_count: usize,
    pub total_length: f64,
    pub closed_polyline_area: f64,
    pub hatch_area: f64,
    pub total_area: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TakeoffReport {
    pub file: String,
    pub input_unit: Unit,
    pub unit_assumed: bool,
    pub out_unit: Unit,
    pub blocks: Vec<BlockCountRow>,
    pub layers: Vec<LayerTakeoffRow>,
    pub total_block_instances: usize,
    pub total_length: f64,
    pub total_area: f64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BlockDeltaRow {
    pub block_name: SmolStr,
    pub layer: SmolStr,
    pub old_count: usize,
    pub new_count: usize,
    pub delta: i64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LayerDeltaRow {
    pub layer: SmolStr,
    pub old_length: f64,
    pub new_length: f64,
    pub delta_length: f64,
    pub old_area: f64,
    pub new_area: f64,
    pub delta_area: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TakeoffDiff {
    pub old_file: String,
    pub new_file: String,
    pub out_unit: Unit,
    pub blocks: Vec<BlockDeltaRow>,
    pub layers: Vec<LayerDeltaRow>,
    pub delta_block_instances: i64,
    pub delta_length: f64,
    pub delta_area: f64,
}

/// Compute quantity takeoff for an indexed [`Drawing`].
pub fn compute_takeoff(drawing: &Drawing, opts: TakeoffOptions) -> TakeoffReport {
    let out_unit = opts.out_unit.unwrap_or(drawing.unit);
    TakeoffReport {
        file: drawing.source_path.display().to_string(),
        input_unit: drawing.unit,
        unit_assumed: drawing.unit_assumed,
        out_unit,
        blocks: Vec::new(),
        layers: Vec::new(),
        total_block_instances: 0,
        total_length: 0.0,
        total_area: 0.0,
    }
}

/// Compute quantity delta between two takeoff reports (converting `old` to `new.out_unit` if needed).
pub fn diff_takeoff(old: &TakeoffReport, new: &TakeoffReport) -> TakeoffDiff {
    TakeoffDiff {
        old_file: old.file.clone(),
        new_file: new.file.clone(),
        out_unit: new.out_unit,
        blocks: Vec::new(),
        layers: Vec::new(),
        delta_block_instances: 0,
        delta_length: 0.0,
        delta_area: 0.0,
    }
}

/// Write a styled `.xlsx` workbook via `bitefoundry-xlsx v0.20.3` 3-phase batching.
/// Produces 3 sheets (`Summary`, `Blocks`, `Layers_Length_Area`) or 4 sheets (`Summary_Delta`)
/// when `delta` is `Some`.
pub fn write_takeoff_xlsx(
    report: &TakeoffReport,
    delta: Option<&TakeoffDiff>,
    dst: &Path,
) -> Result<()> {
    let _ = (report, delta, dst);
    anyhow::bail!("write_takeoff_xlsx not implemented yet")
}

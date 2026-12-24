use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use anyhow::Result;
use cad::model::{Drawing, Unit};
use clap::{Parser, Subcommand};

#[derive(Parser)]
#[command(name = "cad", version, about = "Pure-Rust 2D CAD engine")]
struct Cli {
    #[command(subcommand)]
    cmd: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Summarize a DWG/DXF drawing: version, units, entities, blocks, layers, and extents.
    Info {
        file: PathBuf,
        /// Treat drawing coordinates as this unit instead of the file's $INSUNITS (mm|cm|m|in|ft).
        #[arg(long, value_parser = parse_unit)]
        input_unit: Option<Unit>,
        /// Print JSON instead of text.
        #[arg(long)]
        json: bool,
    },
    /// Run Phase 0 parser, geometry, encoding, and 100k-entity spatial benchmark gates.
    Spike {
        #[arg(long, default_value = "fixtures")]
        fixtures: PathBuf,
    },
}

fn parse_unit(s: &str) -> Result<Unit, String> {
    Unit::from_cli_str(s).ok_or_else(|| "expected mm, cm, m, in, or ft".to_string())
}

fn main() -> Result<()> {
    let cli = Cli::parse();
    match cli.cmd {
        Command::Info {
            file,
            input_unit,
            json,
        } => run_info(&file, input_unit, json),
        Command::Spike { fixtures } => cad::spike::run_spike(&fixtures),
    }
}

fn run_info(file: &Path, input_unit: Option<Unit>, json: bool) -> Result<()> {
    let drawing = cad::load::load_drawing(file, input_unit)?;
    let mut counts = BTreeMap::new();
    for e in &drawing.entities {
        *counts.entry(e.kind.type_name()).or_insert(0usize) += 1;
    }
    if json {
        let info = info_json(&drawing, &counts);
        println!("{}", serde_json::to_string_pretty(&info)?);
    } else {
        print_info(&drawing, &counts);
    }
    Ok(())
}

fn info_json(d: &Drawing, counts: &BTreeMap<&str, usize>) -> serde_json::Value {
    serde_json::json!({
        "file": d.source_path,
        "version": d.version,
        "code_page": d.code_page,
        "unit": d.unit.short_name(),
        "unit_assumed": d.unit_assumed,
        "entity_count": d.entities.len(),
        "entity_counts": counts,
        "block_count": d.blocks.len(),
        "layer_count": d.layers.len(),
        "world_bbox": d.world_bbox.map(|b| serde_json::json!({
            "min_x": b.min_x,
            "min_y": b.min_y,
            "max_x": b.max_x,
            "max_y": b.max_y,
        })),
        "skipped_types": d.skipped_types,
        "skipped_cycles": d.skipped_cycles,
    })
}

fn print_info(d: &Drawing, counts: &BTreeMap<&str, usize>) {
    println!("File:       {}", d.source_path.display());
    println!("Version:    {}", d.version);
    println!("Code page:  {}", d.code_page);
    println!("Unit:       {}", d.unit.short_name());
    if d.unit_assumed {
        eprintln!(
            "warning: assumed: true - $INSUNITS is unset or unsupported, using {}; pass --input-unit to override",
            d.unit.short_name()
        );
    }
    println!("Blocks:     {}", d.blocks.len());
    println!("Layers:     {}", d.layers.len());
    if let Some(b) = d.world_bbox {
        println!(
            "Extents:    ({}, {}) - ({}, {})",
            b.min_x, b.min_y, b.max_x, b.max_y
        );
    }
    println!("Entities:   {}", d.entities.len());
    for (kind, n) in counts {
        println!("  {kind:<18} {n}");
    }
    if !d.skipped_types.is_empty() {
        println!("Skipped types (model space and blocks):");
        for (kind, n) in &d.skipped_types {
            println!("  {kind:<18} {n}");
        }
    }
    if !d.skipped_cycles.is_empty() {
        println!("Skipped circular blocks: {}", d.skipped_cycles.join(", "));
    }
}

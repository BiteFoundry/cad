use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};

use anyhow::{Result, bail};
use cad::diff::{DiffOptions, DiffReport, diff_drawings};
use cad::model::{Drawing, Unit};
use cad::pdf::{PageFit, PdfOptions, write_diff_pdf, write_drawing_pdf};
use cad::takeoff::{TakeoffOptions, compute_takeoff, diff_takeoff, write_takeoff_xlsx};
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
    /// Compare two revisions geometrically and optionally export a color-overlay vector PDF and delta XLSX.
    Diff {
        old: PathBuf,
        new: PathBuf,
        /// Geometric matching tolerance in comparison drawing units (defaults to 1.0 mm).
        #[arg(long)]
        tol: Option<f64>,
        /// Treat drawing coordinates as this unit instead of $INSUNITS (mm|cm|m|in|ft).
        #[arg(long, value_parser = parse_unit)]
        input_unit: Option<Unit>,
        /// Convert takeoff delta quantities into this output unit (mm|cm|m|in|ft).
        #[arg(long, value_parser = parse_unit)]
        out_unit: Option<Unit>,
        /// Write color-overlay vector Diff PDF to this path.
        #[arg(long)]
        pdf: Option<PathBuf>,
        /// Page size for PDF export (a4|a3|letter[:landscape|:portrait]|WxHmm).
        #[arg(long, default_value = "a3", value_parser = parse_page_fit)]
        fit: PageFit,
        /// Write takeoff & delta workbook (.xlsx) to this path.
        #[arg(long)]
        xlsx: Option<PathBuf>,
        /// Print JSON summary instead of text.
        #[arg(long)]
        json: bool,
    },
    /// Aggregate block counts, per-layer lengths, and closed areas, optionally exporting .xlsx.
    Takeoff {
        file: PathBuf,
        /// Treat drawing coordinates as this unit instead of $INSUNITS (mm|cm|m|in|ft).
        #[arg(long, value_parser = parse_unit)]
        input_unit: Option<Unit>,
        /// Convert output lengths and areas into this unit (mm|cm|m|in|ft).
        #[arg(long, value_parser = parse_unit)]
        out_unit: Option<Unit>,
        /// Write quantity takeoff workbook (.xlsx) to this path.
        #[arg(long)]
        xlsx: Option<PathBuf>,
        /// Print JSON instead of text.
        #[arg(long)]
        json: bool,
    },
    /// Export a single drawing to a pure-Rust vector PDF.
    Pdf {
        file: PathBuf,
        #[arg(short, long)]
        out: PathBuf,
        /// Treat drawing coordinates as this unit instead of $INSUNITS (mm|cm|m|in|ft).
        #[arg(long, value_parser = parse_unit)]
        input_unit: Option<Unit>,
        /// Page size for PDF export (a4|a3|letter[:landscape|:portrait]|WxHmm).
        #[arg(long, default_value = "a3", value_parser = parse_page_fit)]
        fit: PageFit,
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

fn parse_page_fit(s: &str) -> Result<PageFit, String> {
    PageFit::parse(s).map_err(|e| e.to_string())
}

/// Normalize a path for collision detection (resolving symlinks/aliases on existing paths or parents).
fn normalize_for_collision(path: &Path) -> PathBuf {
    if let Ok(canon) = std::fs::canonicalize(path) {
        return canon;
    }
    let abs = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .map(|cwd| cwd.join(path))
            .unwrap_or_else(|_| path.to_path_buf())
    };
    if let (Some(parent), Some(name)) = (abs.parent(), abs.file_name())
        && let Ok(canon_parent) = std::fs::canonicalize(parent)
    {
        return canon_parent.join(name);
    }
    abs
}

fn check_output_collisions(inputs: &[&Path], outputs: &[&Path]) -> Result<()> {
    let input_set: HashSet<PathBuf> = inputs.iter().map(|p| normalize_for_collision(p)).collect();
    let mut seen_outputs = HashSet::new();
    for out in outputs {
        let norm = normalize_for_collision(out);
        if input_set.contains(&norm) {
            bail!(
                "output path '{}' collides with an input file",
                out.display()
            );
        }
        if !seen_outputs.insert(norm) {
            bail!(
                "output path '{}' collides with another output file",
                out.display()
            );
        }
    }
    Ok(())
}

fn main() -> Result<()> {
    let cli = Cli::parse();
    match cli.cmd {
        Command::Info {
            file,
            input_unit,
            json,
        } => run_info(&file, input_unit, json),
        Command::Diff {
            old,
            new,
            tol,
            input_unit,
            out_unit,
            pdf,
            fit,
            xlsx,
            json,
        } => run_diff(
            &old,
            &new,
            tol,
            input_unit,
            out_unit,
            pdf.as_deref(),
            fit,
            xlsx.as_deref(),
            json,
        ),
        Command::Takeoff {
            file,
            input_unit,
            out_unit,
            xlsx,
            json,
        } => run_takeoff(&file, input_unit, out_unit, xlsx.as_deref(), json),
        Command::Pdf {
            file,
            out,
            input_unit,
            fit,
        } => run_pdf(&file, &out, input_unit, fit),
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

#[allow(clippy::too_many_arguments)]
fn run_diff(
    old_path: &Path,
    new_path: &Path,
    tol: Option<f64>,
    input_unit: Option<Unit>,
    out_unit: Option<Unit>,
    pdf_out: Option<&Path>,
    fit: PageFit,
    xlsx_out: Option<&Path>,
    json: bool,
) -> Result<()> {
    let mut outputs = Vec::new();
    if let Some(p) = pdf_out {
        outputs.push(p);
    }
    if let Some(x) = xlsx_out {
        outputs.push(x);
    }
    check_output_collisions(&[old_path, new_path], &outputs)?;

    let old_doc = cad::load::load_drawing(old_path, input_unit)?;
    let new_doc = cad::load::load_drawing(new_path, input_unit)?;
    if !json && (old_doc.unit_assumed || new_doc.unit_assumed) {
        eprintln!(
            "warning: assumed: true - $INSUNITS is unset or unsupported, using {}; pass --input-unit to override",
            new_doc.unit.short_name()
        );
    }

    let report = diff_drawings(&old_doc, &new_doc, DiffOptions { tol });
    if let Some(pdf_dst) = pdf_out {
        let opts = PdfOptions { fit, title: None };
        write_diff_pdf(&report, &opts, pdf_dst)?;
    }

    let takeoff_delta = if xlsx_out.is_some() || json {
        let t_opts = TakeoffOptions { out_unit };
        let old_to = compute_takeoff(&old_doc, t_opts);
        let new_to = compute_takeoff(&new_doc, t_opts);
        let delta = diff_takeoff(&old_to, &new_to);
        if let Some(xlsx_dst) = xlsx_out {
            write_takeoff_xlsx(&new_to, Some(&delta), xlsx_dst)?;
        }
        Some(delta)
    } else {
        None
    };

    if json {
        let payload = diff_json(&report, takeoff_delta.as_ref());
        println!("{}", serde_json::to_string_pretty(&payload)?);
    } else {
        print_diff(&report, pdf_out, xlsx_out);
    }
    Ok(())
}

fn run_takeoff(
    file: &Path,
    input_unit: Option<Unit>,
    out_unit: Option<Unit>,
    xlsx_out: Option<&Path>,
    json: bool,
) -> Result<()> {
    if let Some(x) = xlsx_out {
        check_output_collisions(&[file], &[x])?;
    }
    let drawing = cad::load::load_drawing(file, input_unit)?;
    if !json && drawing.unit_assumed {
        eprintln!(
            "warning: assumed: true - $INSUNITS is unset or unsupported, using {}; pass --input-unit to override",
            drawing.unit.short_name()
        );
    }
    let report = compute_takeoff(&drawing, TakeoffOptions { out_unit });
    if let Some(xlsx_dst) = xlsx_out {
        write_takeoff_xlsx(&report, None, xlsx_dst)?;
    }
    if json {
        println!("{}", serde_json::to_string_pretty(&report)?);
    } else {
        println!("File:       {}", report.file);
        println!(
            "Unit:       {} (input: {})",
            report.out_unit.short_name(),
            report.input_unit.short_name()
        );
        println!(
            "Blocks:     {} instances ({} rows)",
            report.total_block_instances,
            report.blocks.len()
        );
        println!(
            "Total Len:  {:.3} {}",
            report.total_length,
            report.out_unit.short_name()
        );
        println!(
            "Total Area: {:.3} {}^2",
            report.total_area,
            report.out_unit.short_name()
        );
        for row in &report.layers {
            println!(
                "  {:<20} ent={:<6} len={:<12.3} poly_area={:<10.3} hatch_area={:<10.3}",
                row.layer,
                row.entity_count,
                row.total_length,
                row.closed_polyline_area,
                row.hatch_area
            );
        }
        if let Some(dst) = xlsx_out {
            println!("Wrote XLSX: {}", dst.display());
        }
    }
    Ok(())
}

fn run_pdf(file: &Path, out: &Path, input_unit: Option<Unit>, fit: PageFit) -> Result<()> {
    check_output_collisions(&[file], &[out])?;
    let drawing = cad::load::load_drawing(file, input_unit)?;
    let opts = PdfOptions { fit, title: None };
    write_drawing_pdf(&drawing, &opts, out)?;
    println!("Wrote PDF:  {}", out.display());
    Ok(())
}

fn diff_json(r: &DiffReport, delta: Option<&cad::takeoff::TakeoffDiff>) -> serde_json::Value {
    serde_json::json!({
        "old_file": r.old_file,
        "new_file": r.new_file,
        "unit": r.unit.short_name(),
        "tol": r.tol,
        "summary": r.summary,
        "by_layer": r.by_layer,
        "clusters": r.clusters,
        "takeoff_delta": delta,
    })
}

fn print_diff(r: &DiffReport, pdf_out: Option<&Path>, xlsx_out: Option<&Path>) {
    println!("Old:          {}", r.old_file);
    println!("New:          {}", r.new_file);
    println!("Unit / Tol:   {} / {:.4}", r.unit.short_name(), r.tol);
    println!(
        "Summary:      unchanged={} added={} removed={} modified={} layer_changed={}",
        r.summary.unchanged,
        r.summary.added,
        r.summary.removed,
        r.summary.modified,
        r.summary.layer_changed
    );
    println!("Clusters:     {}", r.clusters.len());
    if let Some(dst) = pdf_out {
        println!("Wrote PDF:    {}", dst.display());
    }
    if let Some(dst) = xlsx_out {
        println!("Wrote XLSX:   {}", dst.display());
    }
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

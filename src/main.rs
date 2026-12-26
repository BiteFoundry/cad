use std::collections::{BTreeMap, HashSet};
use std::fs::File;
use std::io::BufWriter;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use cad::attrs::{extract_attrs, write_attrs_xlsx};
use cad::diff::{DiffOptions, DiffReport, diff_drawings};
use cad::edit::EditSession;
use cad::grep::{format_match, grep_path};
use cad::lint::{
    LintOptions, LintProfile, LintRules, Severity, lint_drawing, load_lint_rules, write_lint_xlsx,
};
use cad::markup::{load_markup, sidecar_path_for};
use cad::model::{Drawing, Unit};
use cad::pdf::{PageFit, PdfOptions, write_diff_pdf, write_drawing_pdf};
use cad::plot_style::{PlotStyleSpec, load_plot_style_bytes};
use cad::render::{PngOptions, RenderTheme, render_drawing_png, write_drawing_svg};
use cad::report::{ReportOptions, write_diff_docx, write_inspection_docx, write_inspection_pdf};
use cad::sanitize::{SanitizeOptions, write_sanitized};
use cad::serve::ServeArgs;
use cad::setup::{Client as SetupClient, EnvPaths, SetupOptions, format_setup_text, run_setup};
use cad::sheets::{
    FolderSheetReport, SheetSource, detect_sheets, detect_sheets_in_files, write_sheets_pdf,
    write_sheets_xlsx, write_split_sheet_pdfs,
};
use cad::tables::{TableSource, extract_tables, write_tables_xlsx};
use cad::takeoff::{
    TakeoffOptions, compute_takeoff, diff_takeoff, write_diff_xlsx, write_takeoff_xlsx,
};
use clap::{Parser, Subcommand};

#[derive(Parser)]
#[command(name = "cad", version, about = "Pure-Rust 2D CAD engine")]
struct Cli {
    /// Without a subcommand, `cad` opens an empty workspace in the browser.
    #[command(subcommand)]
    cmd: Option<Command>,
}

#[derive(Subcommand)]
enum Command {
    /// Print layouts of a drawing or folder to one PDF.
    Publish(PublishArgs),
    /// Remove unused definitions and write a new drawing.
    Purge {
        file: PathBuf,
        #[arg(long)]
        out: PathBuf,
        #[arg(long)]
        json: bool,
    },
    /// Inspect a drawing and optionally write repairs to a new file.
    Audit {
        file: PathBuf,
        #[arg(long, requires = "out")]
        fix: bool,
        #[arg(long, requires = "fix")]
        out: Option<PathBuf>,
        #[arg(long)]
        json: bool,
    },
    #[command(flatten)]
    Generate(Generate),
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
    /// Compare two revisions geometrically and optionally export a color-overlay vector PDF, a delta
    /// XLSX, and a revision summary DOCX.
    Diff(DiffArgs),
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
        /// Plot style: monochrome, grayscale, or the path of a .ctb or .stb table.
        #[arg(long)]
        ctb: Option<String>,
    },
    /// Render a drawing to PNG and/or streaming SVG.
    Render {
        file: PathBuf,
        /// Write raster PNG output to this path.
        #[arg(long)]
        png: Option<PathBuf>,
        /// Write streaming SVG output to this path.
        #[arg(long)]
        svg: Option<PathBuf>,
        /// PNG width in pixels.
        #[arg(long, default_value_t = 1920)]
        width: u32,
        /// PNG height in pixels.
        #[arg(long, default_value_t = 1080)]
        height: u32,
        /// Visual theme (dark|light|plotter).
        #[arg(long, default_value = "light", value_parser = parse_theme)]
        theme: RenderTheme,
        /// Treat drawing coordinates as this unit instead of $INSUNITS (mm|cm|m|in|ft).
        #[arg(long, value_parser = parse_unit)]
        input_unit: Option<Unit>,
        /// Plot style of the PNG, on white paper: monochrome, grayscale, or the path of a .ctb
        /// or .stb table.
        #[arg(long)]
        ctb: Option<String>,
    },
    /// Generate A4 DOCX and/or PDF field defect inspection reports from a drawing and markup sidecar.
    Report {
        file: PathBuf,
        /// Path to `.cad-markup.json` (defaults to `<drawing_stem>.cad-markup.json`).
        #[arg(long)]
        markup: Option<PathBuf>,
        /// Write A4 `.docx` inspection report to this path.
        #[arg(long)]
        docx: Option<PathBuf>,
        /// Write A4 `.pdf` inspection report to this path.
        #[arg(long)]
        pdf: Option<PathBuf>,
        /// Custom report title.
        #[arg(long)]
        title: Option<String>,
        /// Inspector name override.
        #[arg(long)]
        inspector: Option<String>,
        /// Treat drawing coordinates as this unit instead of $INSUNITS (mm|cm|m|in|ft).
        #[arg(long, value_parser = parse_unit)]
        input_unit: Option<Unit>,
    },
    /// Serve the local Canvas 2D browser viewer, markup API, and HTTP /mcp endpoint, which the
    /// viewer follows live and which is read-only unless --mcp-allow-write is given.
    Serve {
        /// DWG/DXF drawing or folder of drawings to open; without one the workspace starts empty.
        file: Option<PathBuf>,
        /// Optional older revision to open directly in geometric Diff overlay mode.
        #[arg(long, requires = "file")]
        diff: Option<PathBuf>,
        /// Localhost bind port (`0` selects an available ephemeral port).
        #[arg(long, default_value_t = 0)]
        port: u16,
        /// Open the viewer in the default browser after binding.
        #[arg(long)]
        open: bool,
        /// Root directory boundary for MCP and file access (defaults to the served folder, the
        /// drawing's folder, or the current directory when nothing is opened).
        #[arg(long)]
        root: Option<PathBuf>,
        /// Treat drawing coordinates as this unit instead of $INSUNITS (mm|cm|m|in|ft).
        #[arg(long, value_parser = parse_unit)]
        input_unit: Option<Unit>,
        /// Enable the nine write tools on HTTP /mcp inside --root. cad_export replaces
        /// earlier exports. cad_extrude_3d writes a new .stl. Only the cad_create tools
        /// support append.
        #[arg(long)]
        mcp_allow_write: bool,
        /// Plot style the viewer starts with: monochrome, grayscale, or the path of a .ctb or .stb
        /// table.
        #[arg(long)]
        ctb: Option<String>,
    },
    /// Extract block attributes (including title blocks) across a drawing or folder into Excel.
    Attrs {
        /// DWG/DXF file or directory to scan recursively.
        path: PathBuf,
        /// Write one-sheet-per-block attribute workbook (.xlsx) to this path.
        #[arg(long)]
        xlsx: Option<PathBuf>,
        /// Print JSON report instead of text summary.
        #[arg(long)]
        json: bool,
        /// Treat drawing coordinates as this unit instead of $INSUNITS (mm|cm|m|in|ft).
        #[arg(long, value_parser = parse_unit)]
        input_unit: Option<Unit>,
    },
    /// Search text, attributes, dimensions, leaders, tables, and Paper Space layouts across a file or folder.
    Grep {
        /// DWG/DXF file or directory to scan recursively.
        path: PathBuf,
        /// Case-insensitive substring to search for.
        query: String,
        /// Print JSON instead of one-line matches.
        #[arg(long)]
        json: bool,
        /// Treat drawing coordinates as this unit instead of $INSUNITS (mm|cm|m|in|ft).
        #[arg(long, value_parser = parse_unit)]
        input_unit: Option<Unit>,
    },
    /// Check a drawing for what is fixed before it is issued: an assumed unit, entities on layer 0,
    /// duplicate geometry, unclosed polylines, and empty or broken text.
    Lint {
        file: PathBuf,
        /// Treat drawing coordinates as this unit instead of $INSUNITS (mm|cm|m|in|ft).
        #[arg(long, value_parser = parse_unit)]
        input_unit: Option<Unit>,
        /// Drawing standard (default, aia, iso13567, ks, compliance).
        #[arg(long)]
        profile: Option<LintProfile>,
        /// Layer standard (.json with `allowed_layer_prefixes` and `forbidden_layers`); it adds
        /// the `layer-name` rule, whose findings are errors.
        #[arg(long)]
        rules: Option<PathBuf>,
        /// Write the findings workbook (.xlsx) to this path.
        #[arg(long)]
        xlsx: Option<PathBuf>,
        /// Print JSON instead of text.
        #[arg(long)]
        json: bool,
        /// Exit with status 2 when a finding is this severe or worse (error|warning). The built-in
        /// rules report warnings and infos, so `error` fails only on `--rules` layer names.
        #[arg(long, value_parser = parse_fail_on)]
        fail_on: Option<Severity>,
    },
    /// Find the sheets of a drawing (Paper Space layouts, or frames side by side in Model Space)
    /// and export them as PDF pages and a sheet register.
    Sheets {
        /// DWG/DXF file, or a directory to scan recursively for the register.
        path: PathBuf,
        /// Treat drawing coordinates as this unit instead of $INSUNITS (mm|cm|m|in|ft).
        #[arg(long, value_parser = parse_unit)]
        input_unit: Option<Unit>,
        /// Write one PDF with a page per sheet to this path (a file, not a directory, as input).
        #[arg(long)]
        pdf: Option<PathBuf>,
        /// Write one PDF per sheet into this directory (a file, not a directory, as input).
        #[arg(long)]
        pdf_dir: Option<PathBuf>,
        /// Page size for PDF export (a4|a3|letter[:landscape|:portrait]|WxHmm).
        #[arg(long, default_value = "a3", value_parser = parse_page_fit)]
        fit: PageFit,
        /// Write the sheet register workbook (.xlsx) to this path.
        #[arg(long)]
        xlsx: Option<PathBuf>,
        /// Print JSON instead of text.
        #[arg(long)]
        json: bool,
    },
    /// Check coordination within a drawing or against an overlay.
    Coord(Box<CoordArgs>),
    /// Extract tables as rows, columns, and merges: native ACAD_TABLEs and schedules drawn from
    /// lines and text, with one Excel sheet per table.
    Tables {
        file: PathBuf,
        /// Write one sheet per table (.xlsx) to this path.
        #[arg(long)]
        xlsx: Option<PathBuf>,
        /// Print JSON instead of text.
        #[arg(long)]
        json: bool,
        /// Treat drawing coordinates as this unit instead of $INSUNITS (mm|cm|m|in|ft).
        #[arg(long, value_parser = parse_unit)]
        input_unit: Option<Unit>,
    },
    /// Write a copy of a drawing without its author, path, printer, and third-party metadata. The
    /// input is never changed, and an output that exists is never replaced.
    Sanitize {
        file: PathBuf,
        /// The sanitized copy: a new file with the extension of the input.
        #[arg(short, long)]
        out: PathBuf,
        /// Also delete this layer and everything on it (repeatable).
        #[arg(long = "drop-layer", value_name = "NAME")]
        drop_layers: Vec<String>,
        /// Keep the XDATA of third-party applications.
        #[arg(long)]
        keep_xdata: bool,
        /// Print JSON instead of text.
        #[arg(long)]
        json: bool,
    },
    /// Run the JSON-RPC 2.0 MCP server over stdio.
    Mcp(McpArgs),
    /// Configure installed AI clients (Claude Code, Codex, Claude Desktop, Cursor, VS Code,
    /// Gemini CLI) to connect to the `cad` MCP server in one command.
    Setup {
        /// Clients to configure (claude-code, codex, claude-desktop, cursor, vscode, gemini-cli,
        /// or all; comma-separated or repeatable). Omit to auto-detect installed clients.
        #[arg(long, value_delimiter = ',', value_parser = parse_setup_clients)]
        client: Vec<Vec<SetupClient>>,
        /// Root directory boundary passed to `cad mcp --root` (defaults to `.` for CLI/IDE
        /// clients and your home directory for Claude Desktop).
        #[arg(long)]
        root: Option<PathBuf>,
        /// Configure MCP clients in read-only mode (11 read tools only).
        #[arg(long)]
        read_only: bool,
        /// Remove the `cad` MCP entry from detected or selected client configs.
        #[arg(long)]
        remove: bool,
        /// Print JSON summary instead of text.
        #[arg(long)]
        json: bool,
    },
    /// Run Phase 0 parser, geometry, encoding, and 100k-entity spatial benchmark gates.
    Spike {
        #[arg(long, default_value = "fixtures")]
        fixtures: PathBuf,
    },
}

#[derive(clap::Args)]
struct ExtrudeArgs {
    file: PathBuf,
    #[arg(short, long)]
    out: PathBuf,
    /// Wall height in mm.
    #[arg(long, default_value_t = 2800.)]
    height: f64,
    /// Wall thickness in mm.
    #[arg(long, default_value_t = 200.)]
    thickness: f64,
    #[arg(long)]
    no_slab: bool,
    #[arg(long, value_parser = parse_unit)]
    input_unit: Option<Unit>,
}

#[derive(clap::Args)]
struct McpArgs {
    /// Root directory boundary for all file tools (defaults to current working directory).
    #[arg(long)]
    root: Option<PathBuf>,
    /// Expose only the 11 read-only tools.
    #[arg(long)]
    read_only: bool,
    /// Expose all 20 tools (the stdio default).
    #[arg(long, conflicts_with = "read_only")]
    allow_write: bool,
}

#[derive(clap::Args)]
struct DiffArgs {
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
    /// Write the A4 revision summary (.docx) to this path, with quantity deltas in --out-unit.
    #[arg(long)]
    docx: Option<PathBuf>,
    /// Write a new DXF or DWG with revision clouds around change clusters.
    #[arg(long)]
    revcloud_out: Option<PathBuf>,
    /// Print JSON summary instead of text.
    #[arg(long)]
    json: bool,
}

#[derive(clap::Args)]
struct CoordArgs {
    file: PathBuf,
    #[arg(long)]
    overlay: Option<PathBuf>,
    /// JSON object with base_layers and overlay_layers, inline or from a file.
    #[arg(long)]
    layers_json: Option<String>,
    /// Project premises as a JSON object or path.
    #[arg(long)]
    premises_json: Option<String>,
    /// Confirm the layer roles after reviewing the assignments.
    #[arg(long)]
    roles_confirmed: bool,
    #[arg(long, default_value = "en", value_parser = ["ko","en"])]
    lang: String,
    #[arg(long)]
    json: bool,
    #[arg(long)]
    xlsx: Option<PathBuf>,
    #[arg(long, value_parser = parse_unit)]
    input_unit: Option<Unit>,
}

#[derive(clap::Args)]
struct PublishArgs {
    path: PathBuf,
    #[arg(long)]
    out: PathBuf,
    #[arg(long,default_value="a3",value_parser=parse_page_fit)]
    fit: PageFit,
    #[arg(long, default_value = "fit")]
    scale: String,
    #[arg(long, value_delimiter = ',')]
    layouts: Vec<String>,
    #[arg(long)]
    ctb: Option<String>,
    #[arg(long,value_parser=parse_unit)]
    input_unit: Option<Unit>,
    #[arg(long)]
    json: bool,
}

#[derive(Subcommand)]
enum Generate {
    /// Run AutoCAD commands on a blank drawing or a copy of --in.
    Script {
        file: PathBuf,
        #[arg(long = "in")]
        base: Option<PathBuf>,
        #[arg(long)]
        out: PathBuf,
        #[arg(long, default_value="mm", value_parser=parse_unit)]
        unit: Unit,
        #[arg(long)]
        json: bool,
    },
    /// Import vector PDF pages into a new DXF or DWG.
    ImportPdf {
        file: PathBuf,
        #[arg(long)]
        out: PathBuf,
        #[arg(long, value_delimiter = ',')]
        pages: Vec<usize>,
        #[arg(long, default_value_t = 1.0)]
        scale: f64,
        #[arg(long)]
        layer_prefix: Option<String>,
        #[arg(long)]
        no_text: bool,
        #[arg(long)]
        no_fills: bool,
        #[arg(long)]
        json: bool,
    },
    /// Extrude plan walls, columns and openings into a local-origin STL.
    Extrude(ExtrudeArgs),
    /// Export a 3D drawing to a colored binary STL.
    Mesh3d {
        file: PathBuf,
        #[arg(long)]
        out: PathBuf,
        #[arg(long)]
        json: bool,
    },
}

fn parse_unit(s: &str) -> Result<Unit, String> {
    Unit::from_cli_str(s).ok_or_else(|| "expected mm, cm, m, in, or ft".to_string())
}

fn parse_page_fit(s: &str) -> Result<PageFit, String> {
    PageFit::parse(s).map_err(|e| e.to_string())
}

fn parse_fail_on(s: &str) -> Result<Severity, String> {
    match s {
        "error" => Ok(Severity::Error),
        "warning" => Ok(Severity::Warning),
        _ => Err("expected error or warning".to_string()),
    }
}

fn parse_theme(s: &str) -> Result<RenderTheme, String> {
    RenderTheme::from_cli_str(s).ok_or_else(|| "expected dark, light, or plotter".to_string())
}

fn parse_setup_clients(s: &str) -> Result<Vec<SetupClient>, String> {
    SetupClient::parse_list_item(s)
}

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
    let Some(cmd) = Cli::parse().cmd else {
        return run_serve(None, None, 0, true, None, None, false, None);
    };
    match cmd {
        Command::Publish(PublishArgs {
            path,
            out,
            fit,
            scale,
            layouts,
            ctb,
            input_unit,
            json,
        }) => {
            use cad::publish::{
                PlotScale, PublishOptions, PublishPlotStyle, expand_publish_targets,
                write_publish_pdf,
            };
            let mut files = if path.is_dir() {
                cad::batch::collect_cad_files(&path)?
            } else {
                vec![path]
            };
            files.sort();
            check_output_collisions(
                &files.iter().map(PathBuf::as_path).collect::<Vec<_>>(),
                &[&out],
            )?;
            let style = match ctb.as_deref() {
                None | Some("auto") => PublishPlotStyle::Auto,
                Some("none") => PublishPlotStyle::None,
                Some(name) => PublishPlotStyle::Explicit(cli_plot_style(name)?.1),
            };
            let drawings = files
                .iter()
                .map(|p| {
                    load_with_sidecars(p, input_unit)
                        .with_context(|| format!("reading {}", p.display()))
                })
                .collect::<Result<Vec<_>>>()?;
            let mut items = vec![];
            for d in &drawings {
                let dir = d
                    .source_path
                    .parent()
                    .filter(|p| !p.as_os_str().is_empty())
                    .unwrap_or(Path::new("."));
                let sidecars = cad::workspace::read_dir_sidecars(dir).into_iter().collect();
                items.extend(expand_publish_targets(
                    d,
                    Some(&layouts),
                    &sidecars,
                    &style,
                )?);
            }
            let opts = PublishOptions {
                fit,
                scale: PlotScale::parse(&scale)?,
                lang: Default::default(),
                title: None,
            };
            write_publish_pdf(&items, &opts, &out)?;
            if json {
                println!("{}", serde_json::json!({"output":out,"pages":items.len()}));
            } else {
                println!("Published {} pages to {}", items.len(), out.display());
            }
            Ok(())
        }
        Command::Purge { file, out, json } => {
            maintain(&file, Some(&out), cad::edit::EditOp::Purge {}, json)
        }
        Command::Audit {
            file,
            fix,
            out,
            json,
        } => maintain(
            &file,
            out.as_deref(),
            cad::edit::EditOp::Audit { fix },
            json,
        ),
        Command::Generate(command) => generate(command),
        Command::Info {
            file,
            input_unit,
            json,
        } => run_info(&file, input_unit, json),
        Command::Diff(DiffArgs {
            old,
            new,
            tol,
            input_unit,
            out_unit,
            pdf,
            fit,
            xlsx,
            docx,
            revcloud_out,
            json,
        }) => run_diff(
            &old,
            &new,
            tol,
            input_unit,
            out_unit,
            pdf.as_deref(),
            fit,
            xlsx.as_deref(),
            docx.as_deref(),
            revcloud_out.as_deref(),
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
            ctb,
        } => run_pdf(&file, &out, input_unit, fit, ctb.as_deref()),
        Command::Render {
            file,
            png,
            svg,
            width,
            height,
            theme,
            input_unit,
            ctb,
        } => run_render(
            &file,
            png.as_deref(),
            svg.as_deref(),
            width,
            height,
            theme,
            input_unit,
            ctb.as_deref(),
        ),
        Command::Report {
            file,
            markup,
            docx,
            pdf,
            title,
            inspector,
            input_unit,
        } => run_report(
            &file,
            markup.as_deref(),
            docx.as_deref(),
            pdf.as_deref(),
            title,
            inspector,
            input_unit,
        ),
        Command::Serve {
            file,
            diff,
            port,
            open,
            root,
            input_unit,
            mcp_allow_write,
            ctb,
        } => {
            let ctb = ctb.as_deref();
            run_serve(
                file,
                diff,
                port,
                open,
                root,
                input_unit,
                mcp_allow_write,
                ctb,
            )
        }
        Command::Attrs {
            path,
            xlsx,
            json,
            input_unit,
        } => run_attrs(&path, xlsx.as_deref(), json, input_unit),
        Command::Grep {
            path,
            query,
            json,
            input_unit,
        } => run_grep(&path, &query, json, input_unit),
        Command::Lint {
            profile,
            file,
            input_unit,
            rules,
            xlsx,
            json,
            fail_on,
        } => run_lint(
            &file,
            input_unit,
            profile,
            rules.as_deref(),
            xlsx.as_deref(),
            json,
            fail_on,
        ),
        Command::Sheets {
            path,
            input_unit,
            pdf,
            pdf_dir,
            fit,
            xlsx,
            json,
        } => run_sheets(
            &path,
            input_unit,
            pdf.as_deref(),
            pdf_dir.as_deref(),
            fit,
            xlsx.as_deref(),
            json,
        ),
        Command::Coord(args) => run_coord(&args),
        Command::Tables {
            file,
            xlsx,
            json,
            input_unit,
        } => run_tables(&file, xlsx.as_deref(), json, input_unit),
        Command::Sanitize {
            file,
            out,
            drop_layers,
            keep_xdata,
            json,
        } => run_sanitize(&file, &out, drop_layers, keep_xdata, json),
        Command::Mcp(McpArgs {
            root, read_only, ..
        }) => {
            let root = match root {
                Some(r) => r,
                None => std::env::current_dir()?,
            };
            cad::mcp::run_stdio(root, read_only)
        }
        Command::Setup {
            client,
            root,
            read_only,
            remove,
            json,
        } => {
            let env = EnvPaths::from_env()?;
            let exe_path =
                std::env::current_exe().context("cannot locate running cad executable")?;
            let opts = SetupOptions {
                clients: client.into_iter().flatten().collect(),
                root,
                read_only,
                remove,
                exe_path,
            };
            let report = run_setup(&opts, &env)?;
            if json {
                println!("{}", serde_json::to_string_pretty(&report)?);
            } else {
                print!("{}", format_setup_text(&report));
            }
            Ok(())
        }
        Command::Spike { fixtures } => cad::spike::run_spike(&fixtures),
    }
}

fn generate(command: Generate) -> Result<()> {
    match command {
        Generate::Script {
            file,
            base,
            out,
            unit,
            json,
        } => {
            let mut session = match base {
                Some(path) => EditSession::open(&path)?,
                None => EditSession::new_blank(unit),
            };
            let (report, _) =
                cad::script::run_script(&mut session, &std::fs::read_to_string(file)?)?;
            write_drawing(&session, &out, serde_json::json!(report), json)
        }
        Generate::ImportPdf {
            file,
            out,
            pages,
            scale,
            layer_prefix,
            no_text,
            no_fills,
            json,
        } => {
            let opts = cad::pdf_import::PdfImportOptions {
                pages,
                scale,
                layer_prefix,
                import_text: !no_text,
                import_fills: !no_fills,
                ..Default::default()
            };
            let unit = Unit::Millimeters;
            let mut session = EditSession::new_blank(unit);
            let (summary, _) = cad::pdf_import::import_pdf_into_session(
                &mut session,
                unit,
                &std::fs::read(file)?,
                &opts,
            )?;
            write_drawing(&session, &out, serde_json::json!(summary), json)
        }
        Generate::Extrude(ExtrudeArgs {
            file,
            out,
            height,
            thickness,
            no_slab,
            input_unit,
        }) => {
            use std::io::Write;
            let drawing = cad::load::load_drawing(&file, input_unit)?;
            let opts = cad::extrude3d::Extrude3dOptions {
                wall_height_mm: height,
                wall_thickness_mm: thickness,
                include_slab: !no_slab,
                ..Default::default()
            };
            let result = cad::extrude3d::extrude_plan_to_mesh3d(&drawing, &opts)?;
            File::create_new(&out)
                .with_context(|| format!("creating {}", out.display()))?
                .write_all(&result.bundle.stl_bytes)?;
            println!(
                "Wrote {} triangles to {} (origin offset {:?})",
                result.meta.triangle_count,
                out.display(),
                result.meta.origin_offset
            );
            Ok(())
        }
        Generate::Mesh3d { file, out, json } => {
            use std::io::Write;
            let d = cad::load::load_drawing(&file, None)?;
            let mesh = cad::workspace::mesh_bundle(&d)?;
            File::create_new(&out)
                .with_context(|| format!("creating {}", out.display()))?
                .write_all(&mesh.stl_bytes)?;
            if json {
                println!("{}", serde_json::to_string(&mesh.summary)?)
            } else {
                println!(
                    "Wrote {} triangles in {} parts to {}",
                    mesh.summary.triangle_count,
                    mesh.summary.part_count,
                    out.display()
                );
            }
            Ok(())
        }
    }
}

fn write_drawing(
    session: &EditSession,
    out: &Path,
    mut report: serde_json::Value,
    json: bool,
) -> Result<()> {
    if let Some(n) = session.write_new(out)? {
        report["dwg_diagnostics"] = serde_json::json!(n);
    }
    report["output"] = serde_json::json!(out);
    if json {
        println!("{report}");
    } else {
        println!("{report:#}");
    }
    Ok(())
}

fn maintain(file: &Path, out: Option<&Path>, op: cad::edit::EditOp, json: bool) -> Result<()> {
    use std::io::Write;
    let mut edit =
        cad::edit::EditSession::from_bytes(&file.to_string_lossy(), &std::fs::read(file)?)?;
    let summary = edit.apply_batch(&[op])?;
    let mut report = if let Some(audit) = summary.audit {
        serde_json::json!(audit)
    } else {
        serde_json::json!(summary.purge)
    };
    if let Some(path) = out {
        let bytes = match path.extension().and_then(|s| s.to_str()) {
            Some(e) if e.eq_ignore_ascii_case("dwg") => {
                let (bytes, n) = edit.export_dwg_bytes()?;
                report["dwg_diagnostics"] = serde_json::json!(n);
                bytes
            }
            Some(e) if e.eq_ignore_ascii_case("dxf") => edit.export_dxf_bytes()?,
            _ => bail!("expected a .dxf or .dwg output"),
        };
        File::create_new(path)
            .with_context(|| format!("creating {}", path.display()))?
            .write_all(&bytes)?;
        report["output"] = serde_json::json!(path);
    }
    if json {
        println!("{report}");
    } else {
        println!("{}\n{report:#}", file.display());
    }
    Ok(())
}

/// What `--ctb` names: `monochrome`, `grayscale`, or the `.ctb` or `.stb` table at a path, under
/// its file name.
fn cli_plot_style(ctb: &str) -> Result<(String, PlotStyleSpec)> {
    let builtin = match ctb {
        "monochrome" => Some(PlotStyleSpec::Monochrome),
        "grayscale" => Some(PlotStyleSpec::Grayscale),
        _ => None,
    };
    if let Some(spec) = builtin {
        return Ok((ctb.to_owned(), spec));
    }
    let bytes = std::fs::read(ctb).with_context(|| format!("cannot read {ctb}"))?;
    let name = Path::new(ctb).file_name().unwrap_or_default();
    let name = name.to_string_lossy().into_owned();
    let table = load_plot_style_bytes(&name, &bytes)?;
    Ok((name, table))
}

/// Read a drawing to plot: with the XREFs and raster images found in its own directory, and with
/// the `.shx` fonts there registered.
fn load_with_sidecars(file: &Path, input_unit: Option<Unit>) -> Result<Drawing> {
    let dir = file.parent().filter(|dir| !dir.as_os_str().is_empty());
    let dir = dir.unwrap_or(Path::new("."));
    // Without its directory the drawing is not there either, which reading it says.
    let Ok(scope) = bitefoundry_runtime::PathScope::new(dir, true) else {
        return cad::load::load_drawing(file, input_unit);
    };
    cad::workspace::read_dir_sidecars(dir);
    cad::workspace::load_drawing_in_scope(file, input_unit, &scope)
}

#[allow(clippy::too_many_arguments)]
fn run_serve(
    file: Option<PathBuf>,
    diff_old: Option<PathBuf>,
    port: u16,
    open: bool,
    root: Option<PathBuf>,
    input_unit: Option<Unit>,
    mcp_allow_write: bool,
    ctb: Option<&str>,
) -> Result<()> {
    let plot_style = ctb.map(cli_plot_style).transpose()?;
    let root = match (root, &file) {
        (Some(root), _) => root,
        // The folder itself, so that /mcp does not reach its parent.
        (None, Some(dir)) if dir.is_dir() => dir.clone(),
        (None, Some(file)) => match file.parent().filter(|p| !p.as_os_str().is_empty()) {
            Some(parent) => parent.to_path_buf(),
            None => std::env::current_dir()?,
        },
        (None, None) => std::env::current_dir()?,
    };
    let rt = tokio::runtime::Runtime::new()?;
    let args = ServeArgs {
        file,
        diff_old,
        input_unit,
        port,
        open,
        root,
        mcp_allow_write,
    };
    rt.block_on(cad::serve::run_server_plotting(args, plot_style))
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
    docx_out: Option<&Path>,
    revcloud_out: Option<&Path>,
    json: bool,
) -> Result<()> {
    let outputs: Vec<&Path> = [pdf_out, xlsx_out, docx_out, revcloud_out]
        .into_iter()
        .flatten()
        .collect();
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
    if let Some(out) = revcloud_out {
        let mut session = EditSession::open(new_path)?;
        cad::workspace::apply_revclouds(&mut session, &report, new_doc.unit, &Default::default())?;
        session.write_new(out)?;
    }
    if let Some(pdf_dst) = pdf_out {
        let opts = PdfOptions {
            fit,
            ..PdfOptions::default()
        };
        write_diff_pdf(&report, &opts, pdf_dst)?;
    }

    let takeoff_delta = if xlsx_out.is_some() || docx_out.is_some() || json {
        let t_opts = TakeoffOptions { out_unit };
        let old_to = compute_takeoff(&old_doc, t_opts);
        let new_to = compute_takeoff(&new_doc, t_opts);
        let delta = diff_takeoff(&old_to, &new_to);
        if let Some(xlsx_dst) = xlsx_out {
            write_diff_xlsx(&new_to, &delta, &report.text_changes, xlsx_dst)?;
        }
        if let Some(docx_dst) = docx_out {
            write_diff_docx(&report, &delta, &ReportOptions::default(), docx_dst)?;
        }
        Some(delta)
    } else {
        None
    };

    if json {
        let payload = diff_json(&report, takeoff_delta.as_ref());
        println!("{}", serde_json::to_string_pretty(&payload)?);
    } else {
        print_diff(&report, pdf_out, xlsx_out, docx_out);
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

fn run_pdf(
    file: &Path,
    out: &Path,
    input_unit: Option<Unit>,
    fit: PageFit,
    ctb: Option<&str>,
) -> Result<()> {
    check_output_collisions(&[file], &[out])?;
    let plot_style = ctb.map(cli_plot_style).transpose()?;
    let drawing = load_with_sidecars(file, input_unit)?;
    let opts = PdfOptions {
        fit,
        plot_style: plot_style.map_or(PlotStyleSpec::None, |(_, spec)| spec),
        ..PdfOptions::default()
    };
    write_drawing_pdf(&drawing, &opts, out)?;
    println!("Wrote PDF:  {}", out.display());
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn run_render(
    file: &Path,
    png_out: Option<&Path>,
    svg_out: Option<&Path>,
    width: u32,
    height: u32,
    theme: RenderTheme,
    input_unit: Option<Unit>,
    ctb: Option<&str>,
) -> Result<()> {
    if png_out.is_none() && svg_out.is_none() {
        bail!("specify at least one of --png <path> or --svg <path>");
    }
    let mut outputs = Vec::new();
    if let Some(p) = png_out {
        outputs.push(p);
    }
    if let Some(s) = svg_out {
        outputs.push(s);
    }
    check_output_collisions(&[file], &outputs)?;

    let plot_style = ctb.map(cli_plot_style).transpose()?;
    let drawing = load_with_sidecars(file, input_unit)?;
    if let Some(png_dst) = png_out {
        let opts = PngOptions {
            width,
            height,
            theme,
            bbox: None,
            overlays: Vec::new(),
            plot_style: plot_style.map_or(PlotStyleSpec::None, |(_, spec)| spec),
        };
        let bytes = render_drawing_png(&drawing, &opts)?;
        std::fs::write(png_dst, bytes)
            .with_context(|| format!("cannot write {}", png_dst.display()))?;
        println!("Wrote PNG:  {}", png_dst.display());
    }
    if let Some(svg_dst) = svg_out {
        let out_file = File::create(svg_dst)
            .with_context(|| format!("cannot create {}", svg_dst.display()))?;
        let mut writer = BufWriter::new(out_file);
        write_drawing_svg(&drawing, theme, &mut writer)?;
        println!("Wrote SVG:  {}", svg_dst.display());
    }
    Ok(())
}

fn run_report(
    file: &Path,
    markup_path: Option<&Path>,
    docx_out: Option<&Path>,
    pdf_out: Option<&Path>,
    title: Option<String>,
    inspector: Option<String>,
    input_unit: Option<Unit>,
) -> Result<()> {
    if docx_out.is_none() && pdf_out.is_none() {
        bail!("specify at least one of --docx <path> or --pdf <path>");
    }
    let mut inputs = vec![file];
    let default_sidecar = sidecar_path_for(file);
    let sidecar = markup_path.unwrap_or(&default_sidecar);
    if sidecar.exists() {
        inputs.push(sidecar);
    }
    let mut outputs = Vec::new();
    if let Some(d) = docx_out {
        outputs.push(d);
    }
    if let Some(p) = pdf_out {
        outputs.push(p);
    }
    check_output_collisions(&inputs, &outputs)?;

    let drawing = cad::load::load_drawing(file, input_unit)?;
    let markup = if let Some(explicit) = markup_path {
        let raw = std::fs::read(explicit)
            .with_context(|| format!("cannot read markup {}", explicit.display()))?;
        serde_json::from_slice(&raw)
            .with_context(|| format!("invalid markup JSON in {}", explicit.display()))?
    } else {
        load_markup(file, drawing.unit)?.file
    };
    let opts = ReportOptions {
        title,
        inspector,
        ..ReportOptions::default()
    };
    if let Some(docx_dst) = docx_out {
        write_inspection_docx(&drawing, &markup, &opts, docx_dst)?;
        println!("Wrote DOCX: {}", docx_dst.display());
    }
    if let Some(pdf_dst) = pdf_out {
        write_inspection_pdf(&drawing, &markup, &opts, pdf_dst)?;
        println!("Wrote PDF:  {}", pdf_dst.display());
    }
    Ok(())
}

fn run_attrs(
    path: &Path,
    xlsx_out: Option<&Path>,
    json: bool,
    input_unit: Option<Unit>,
) -> Result<()> {
    if let Some(dst) = xlsx_out
        && path.is_file()
    {
        check_output_collisions(&[path], &[dst])?;
    }
    let report = extract_attrs(path, input_unit)?;
    for err in &report.errors {
        eprintln!("{}", err.error);
    }
    if let Some(dst) = xlsx_out {
        write_attrs_xlsx(&report, dst)?;
    }
    if json {
        println!("{}", serde_json::to_string_pretty(&report)?);
    } else {
        println!(
            "Scanned {} file(s); {} block sheet(s), {} error(s).",
            report.files_scanned,
            report.sheets.len(),
            report.errors.len()
        );
        for sheet in &report.sheets {
            println!(
                "  {}: {} row(s), tags: {}",
                sheet.block_name,
                sheet.rows.len(),
                sheet.tags.join(", ")
            );
        }
        if let Some(dst) = xlsx_out {
            println!("Wrote XLSX: {}", dst.display());
        }
    }
    if !report.errors.is_empty() {
        std::process::exit(1);
    }
    Ok(())
}

fn run_grep(path: &Path, query: &str, json: bool, input_unit: Option<Unit>) -> Result<()> {
    let report = grep_path(path, query, input_unit)?;
    for err in &report.errors {
        eprintln!("{}", err.error);
    }
    if json {
        println!("{}", serde_json::to_string_pretty(&report.matches)?);
    } else {
        for m in &report.matches {
            println!("{}", format_match(m));
        }
    }
    if !report.errors.is_empty() {
        std::process::exit(1);
    }
    Ok(())
}

fn run_lint(
    file: &Path,
    input_unit: Option<Unit>,
    profile: Option<LintProfile>,
    rules_path: Option<&Path>,
    xlsx_out: Option<&Path>,
    json: bool,
    fail_on: Option<Severity>,
) -> Result<()> {
    if let Some(dst) = xlsx_out {
        let inputs: Vec<&Path> = [Some(file), rules_path].into_iter().flatten().collect();
        check_output_collisions(&inputs, &[dst])?;
    }
    let rules =
        LintRules::with_profile_override(profile, rules_path.map(load_lint_rules).transpose()?);
    let drawing = cad::load::load_drawing(file, input_unit)?;
    let report = lint_drawing(&drawing, &LintOptions { rules });
    if let Some(dst) = xlsx_out {
        write_lint_xlsx(&report, dst)?;
    }
    let n = report.summary;
    if json {
        println!("{}", serde_json::to_string_pretty(&report)?);
    } else {
        println!("File:     {}", report.file);
        println!(
            "Findings: {} (errors={} warnings={} infos={})",
            n.total, n.errors, n.warnings, n.infos
        );
        for (rule, count) in &report.by_rule {
            println!("  {rule:<20} {count}");
        }
        for f in &report.findings {
            let severity = match f.severity {
                Severity::Error => "error",
                Severity::Warning => "warning",
                Severity::Info => "info",
            };
            let handle = f.handle.as_deref().unwrap_or_default();
            println!(
                "{severity}: {} {}:{}:{handle} {}",
                f.rule, f.layout, f.layer, f.detail
            );
        }
        if let Some(dst) = xlsx_out {
            println!("Wrote XLSX: {}", dst.display());
        }
    }
    let is_failed = match fail_on {
        Some(Severity::Error) => n.errors > 0,
        Some(_) => n.errors + n.warnings > 0,
        None => false,
    };
    if is_failed {
        std::process::exit(2);
    }
    Ok(())
}

fn run_sheets(
    path: &Path,
    input_unit: Option<Unit>,
    pdf_out: Option<&Path>,
    pdf_dir: Option<&Path>,
    fit: PageFit,
    xlsx_out: Option<&Path>,
    json: bool,
) -> Result<()> {
    let mut split = Vec::new();
    let report: FolderSheetReport = if path.is_dir() {
        if pdf_out.is_some() || pdf_dir.is_some() {
            bail!("--pdf and --pdf-dir print the sheets of one drawing: give a file, not a folder");
        }
        let files = cad::batch::collect_cad_files(path)?;
        detect_sheets_in_files(&files, Some(path), input_unit)
    } else {
        let outputs: Vec<&Path> = [pdf_out, xlsx_out].into_iter().flatten().collect();
        check_output_collisions(&[path], &outputs)?;
        let drawing = cad::load::load_drawing(path, input_unit)?;
        let report = detect_sheets(&drawing);
        let opts = PdfOptions {
            fit,
            ..PdfOptions::default()
        };
        if let Some(dst) = pdf_out {
            write_sheets_pdf(&drawing, &report, &opts, dst)?;
        }
        if let Some(dir) = pdf_dir {
            split = write_split_sheet_pdfs(&drawing, &report, &opts, dir)?;
        }
        report.into()
    };
    for err in &report.errors {
        eprintln!("{}", err.error);
    }
    if let Some(dst) = xlsx_out {
        write_sheets_xlsx(&report, dst)?;
    }
    if json {
        println!("{}", serde_json::to_string_pretty(&report)?);
    } else {
        println!(
            "Scanned {} file(s); {} sheet(s), {} error(s).",
            report.files_scanned,
            report.rows.len(),
            report.errors.len()
        );
        for row in &report.rows {
            let s = &row.sheet;
            let source = match s.source {
                SheetSource::Layout => "layout",
                SheetSource::BlockFrame => "block_frame",
                SheetSource::RectFrame => "rect_frame",
            };
            println!(
                "  {} #{} {} | {} | {} | {} | {} | {source}",
                row.file, s.index, s.sheet_no, s.title, s.scale, s.rev, s.date
            );
        }
        if let Some(dst) = pdf_out {
            println!("Wrote PDF:  {}", dst.display());
        }
        for dst in &split {
            println!("Wrote PDF:  {}", dst.display());
        }
        if let Some(dst) = xlsx_out {
            println!("Wrote XLSX: {}", dst.display());
        }
    }
    if !report.errors.is_empty() {
        std::process::exit(1);
    }
    Ok(())
}

fn run_coord(args: &CoordArgs) -> Result<()> {
    use cad::coord::{self, CoordOptions, LayerOverride};

    #[derive(Default, serde::Deserialize)]
    #[serde(default, deny_unknown_fields)]
    struct Layers {
        base_layers: Vec<LayerOverride>,
        overlay_layers: Vec<LayerOverride>,
    }

    fn object<T: serde::de::DeserializeOwned + Default>(input: Option<&str>) -> Result<T> {
        match input {
            None => Ok(T::default()),
            Some(raw) if raw.trim_start().starts_with('{') => Ok(serde_json::from_str(raw)?),
            Some(path) => Ok(serde_json::from_reader(
                File::open(path).with_context(|| format!("cannot open {path}"))?,
            )?),
        }
    }

    let layers: Layers = object(args.layers_json.as_deref()).context("--layers-json")?;
    let options = CoordOptions {
        base_layers: layers.base_layers,
        overlay_layers: layers.overlay_layers,
        roles_confirmed: args.roles_confirmed,
        premises: object(args.premises_json.as_deref()).context("--premises-json")?,
        ..CoordOptions::default()
    };
    let load = |path: &Path| load_with_sidecars(path, args.input_unit);
    let name = |path: &Path| {
        path.file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned()
    };
    let base = load(&args.file)?;
    let overlay = args.overlay.as_deref().map(load).transpose()?;
    let overlay_name = args.overlay.as_deref().map(name);
    let lang = if args.lang == "ko" {
        cad::report::ReportLang::Ko
    } else {
        cad::report::ReportLang::En
    };
    let report = coord::run_coord(
        &base,
        &name(&args.file),
        overlay.as_ref().zip(overlay_name.as_deref()),
        &options,
        lang,
    )?;
    if let Some(out) = &args.xlsx {
        let mut inputs = vec![args.file.as_path()];
        inputs.extend(args.overlay.as_deref());
        inputs.extend(
            [&args.layers_json, &args.premises_json]
                .into_iter()
                .flatten()
                .filter(|s| !s.trim_start().starts_with('{'))
                .map(Path::new),
        );
        check_output_collisions(&inputs, &[out])?;
        bitefoundry_runtime::write_atomic_no_follow(
            out,
            &coord::coord_xlsx_bytes_with_lang(&report)?,
        )?;
    }
    if args.json {
        println!("{}", serde_json::to_string_pretty(&report)?);
    } else {
        println!(
            "{}\n{} ({})",
            report.scope_notice,
            report.file,
            report.items.len()
        );
        for item in report.items {
            println!(
                "#{} [{}] {} {}",
                item.id, item.rule, item.fact, item.question
            );
        }
    }
    Ok(())
}

fn run_tables(
    file: &Path,
    xlsx_out: Option<&Path>,
    json: bool,
    input_unit: Option<Unit>,
) -> Result<()> {
    if let Some(dst) = xlsx_out {
        check_output_collisions(&[file], &[dst])?;
    }
    // Indexed, because the tables are found through the bounds of what is drawn.
    let report = extract_tables(&cad::load::load_drawing(file, input_unit)?);
    if let Some(dst) = xlsx_out {
        write_tables_xlsx(&report, dst)?;
    }
    if json {
        println!("{}", serde_json::to_string_pretty(&report)?);
    } else {
        println!("File:   {}", report.file);
        println!("Tables: {}", report.tables.len());
        for (i, t) in report.tables.iter().enumerate() {
            let source = match t.source {
                TableSource::Native => "native",
                TableSource::Grid => "grid",
            };
            let (layout, rows, cols) = (&t.layout, t.rows, t.cols);
            println!("  #{i} {layout} {source} {rows}x{cols} | {}", t.title());
        }
        if let Some(dst) = xlsx_out {
            println!("Wrote XLSX: {}", dst.display());
        }
    }
    Ok(())
}

fn run_sanitize(
    file: &Path,
    out: &Path,
    drop_layers: Vec<String>,
    keep_third_party_xdata: bool,
    json: bool,
) -> Result<()> {
    let opts = SanitizeOptions {
        drop_layers,
        keep_third_party_xdata,
    };
    let r = write_sanitized(file, out, &opts)?;
    if json {
        println!("{}", serde_json::to_string_pretty(&r)?);
        return Ok(());
    }
    println!("Input:    {}", r.input);
    println!("Output:   {} ({})", r.output, r.format);
    println!(
        "Cleared:  {} summary field(s), {} header field(s), {} metadata record(s), preview {}",
        r.summary_fields_cleared,
        r.header_fields_cleared,
        r.xrecords_scrubbed,
        if r.preview_removed { "removed" } else { "none" }
    );
    println!(
        "Paths:    {} external path(s) cut to the file name, {} file dependencies removed",
        r.external_paths_scrubbed, r.file_dependencies_removed
    );
    println!("XDATA:    {} record(s) removed", r.xdata_records_removed);
    println!(
        "Dropped:  {} entities on {} layer(s)",
        r.entities_dropped, r.layers_dropped
    );
    for (what, count) in &r.kept_opaque {
        println!("Kept:     {what} x{count}");
    }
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
        "text_changes": r.text_changes,
        "takeoff_delta": delta,
    })
}

fn print_diff(
    r: &DiffReport,
    pdf_out: Option<&Path>,
    xlsx_out: Option<&Path>,
    docx_out: Option<&Path>,
) {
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
    println!("Text Changes: {}", r.text_changes.len());
    for c in &r.text_changes {
        let change = match (&c.old_text, &c.new_text) {
            (Some(old), Some(new)) => format!("{old} -> {new}"),
            (None, Some(new)) => format!("+ {new}"),
            (Some(old), None) => format!("- {old}"),
            (None, None) => String::new(),
        };
        println!(
            "  {:<5} {}  {}  ({:.1}, {:.1})",
            c.kind, c.layer, change, c.x, c.y
        );
    }
    if let Some(dst) = pdf_out {
        println!("Wrote PDF:    {}", dst.display());
    }
    if let Some(dst) = xlsx_out {
        println!("Wrote XLSX:   {}", dst.display());
    }
    if let Some(dst) = docx_out {
        println!("Wrote DOCX:   {}", dst.display());
    }
}

fn info_json(d: &Drawing, counts: &BTreeMap<&str, usize>) -> serde_json::Value {
    let mut info = serde_json::json!({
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
    });
    if let Some(mesh) = &d.mesh3d {
        info["mesh3d"] = serde_json::json!(mesh.summary);
    }
    info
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
    if let Some(mesh) = &d.mesh3d {
        println!(
            "3D mesh:    {} parts, {} triangles",
            mesh.summary.part_count, mesh.summary.triangle_count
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

//! Localhost hardened Axum 0.8 viewer & API server (`cad serve`) built on
//! `bitefoundry-serve v0.15.6` with `CADV` binary viewport streaming, `/api/pick`,
//! ETag-protected markup sidecar API, multipart photo upload, report download,
//! embedded Canvas 2D + SVG SPA, and read-only `/mcp`.
//!
//! Implemented by Wave 3B Worker 8 (`M3-Serve-Web`).

use std::path::PathBuf;

use anyhow::Result;

use crate::model::Unit;

#[derive(Debug, Clone)]
pub struct ServeArgs {
    pub file: PathBuf,
    pub diff_old: Option<PathBuf>,
    pub input_unit: Option<Unit>,
    pub port: u16,
    pub open: bool,
    pub root: PathBuf,
}

/// Start the local hardened CAD viewer HTTP server (`127.0.0.1:<port>`).
pub async fn run_server(args: ServeArgs) -> Result<()> {
    let _ = args;
    anyhow::bail!("cad serve not implemented yet")
}

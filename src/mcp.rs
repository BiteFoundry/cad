//! JSON-RPC 2.0 MCP server (`cad mcp` stdio + `cad serve` read-only `/mcp`)
//! built on `bitefoundry-mcp v0.15.6` with `PathScope` boundary checks, pagination,
//! and `ToolCallResponse::with_image("image/png", png_base64)`.
//!
//! Implemented by Wave 3B Worker 9 (`M5-Mcp`).

use std::path::PathBuf;

use anyhow::Result;
use bitefoundry_mcp::{
    BoxFuture, McpError, McpHandler, McpServerConfig, McpToolDef, ToolCallOutput, ToolCallResponse,
};
use serde_json::Value;

pub struct CadMcpHandler {
    pub root: PathBuf,
    tools: Vec<McpToolDef>,
}

impl CadMcpHandler {
    pub fn new(root: PathBuf) -> Result<Self> {
        Ok(Self {
            root,
            tools: Vec::new(),
        })
    }

    pub fn server_config(read_only: bool) -> McpServerConfig {
        McpServerConfig::new("cad", env!("CARGO_PKG_VERSION")).with_read_only(read_only)
    }
}

impl McpHandler for CadMcpHandler {
    fn tools(&self) -> &[McpToolDef] {
        &self.tools
    }

    fn call_tool<'a>(
        &'a self,
        name: &'a str,
        _args: Value,
    ) -> BoxFuture<'a, std::result::Result<ToolCallOutput, McpError>> {
        Box::pin(async move {
            Err(McpError::invalid_params(format!(
                "tool '{name}' not implemented yet"
            )))
        })
    }

    fn call_tool_response<'a>(
        &'a self,
        name: &'a str,
        args: Value,
    ) -> BoxFuture<'a, std::result::Result<ToolCallResponse, McpError>> {
        Box::pin(async move { self.call_tool(name, args).await.map(Into::into) })
    }
}

/// Run the MCP server over stdio.
pub fn run_stdio(root: PathBuf, read_only: bool) -> Result<()> {
    let _handler = CadMcpHandler::new(root)?;
    let _cfg = CadMcpHandler::server_config(read_only);
    anyhow::bail!("cad mcp stdio server not implemented yet")
}

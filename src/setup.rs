//! One-command MCP setup (`cad setup`) for Claude Code, Codex, Claude Desktop, Cursor, VS Code,
//! and Gemini CLI.

use std::collections::HashSet;
use std::fs;
use std::io::ErrorKind;
use std::path::{Component, Path, PathBuf};

use anyhow::{Context, Result, bail};
use bitefoundry_runtime::{strip_verbatim_prefix, write_atomic_config};
use serde::Serialize;
use serde_json::{Map, Value, json};

const NPM_PACKAGE: &str = "@bitefoundry/cad";
const SERVER_NAME: &str = "cad";

/// Supported MCP clients in display and auto-detection order.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Client {
    ClaudeCode,
    Codex,
    ClaudeDesktop,
    Cursor,
    VsCode,
    GeminiCli,
}

impl Client {
    pub const ALL: [Self; 6] = [
        Self::ClaudeCode,
        Self::Codex,
        Self::ClaudeDesktop,
        Self::Cursor,
        Self::VsCode,
        Self::GeminiCli,
    ];

    pub fn parse_list_item(raw: &str) -> std::result::Result<Vec<Self>, String> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "all" => Ok(Self::ALL.to_vec()),
            "claude-code" | "claude" => Ok(vec![Self::ClaudeCode]),
            "codex" => Ok(vec![Self::Codex]),
            "claude-desktop" | "desktop" => Ok(vec![Self::ClaudeDesktop]),
            "cursor" => Ok(vec![Self::Cursor]),
            "vscode" | "vs-code" | "code" => Ok(vec![Self::VsCode]),
            "gemini-cli" | "gemini" => Ok(vec![Self::GeminiCli]),
            other => Err(format!(
                "unknown client '{other}' (expected claude-code, codex, claude-desktop, cursor, vscode, gemini-cli, or all)"
            )),
        }
    }

    pub fn id(self) -> &'static str {
        match self {
            Self::ClaudeCode => "claude-code",
            Self::Codex => "codex",
            Self::ClaudeDesktop => "claude-desktop",
            Self::Cursor => "cursor",
            Self::VsCode => "vscode",
            Self::GeminiCli => "gemini-cli",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::ClaudeCode => "Claude Code",
            Self::Codex => "Codex",
            Self::ClaudeDesktop => "Claude Desktop",
            Self::Cursor => "Cursor",
            Self::VsCode => "VS Code",
            Self::GeminiCli => "Gemini CLI",
        }
    }

    pub fn needs_restart(self) -> bool {
        matches!(self, Self::ClaudeDesktop | Self::Cursor | Self::VsCode)
    }

    /// Config file path and the directory/file whose presence indicates the client is installed.
    pub fn config_path(self, env: &EnvPaths) -> PathBuf {
        match self {
            Self::ClaudeCode => env.home.join(".claude.json"),
            Self::Codex => env.home.join(".codex").join("config.toml"),
            Self::ClaudeDesktop => env
                .app_config_dir()
                .join("Claude")
                .join("claude_desktop_config.json"),
            Self::Cursor => env.home.join(".cursor").join("mcp.json"),
            Self::VsCode => env
                .app_config_dir()
                .join("Code")
                .join("User")
                .join("mcp.json"),
            Self::GeminiCli => env.home.join(".gemini").join("settings.json"),
        }
    }

    pub fn is_detected(self, env: &EnvPaths) -> bool {
        let path = self.config_path(env);
        if path.exists() {
            return true;
        }
        match self {
            Self::ClaudeCode => env.home.join(".claude").is_dir(),
            _ => path.parent().is_some_and(Path::is_dir),
        }
    }
}

/// Host directory and OS layout used to resolve client config paths.
#[derive(Clone, Debug)]
pub struct EnvPaths {
    pub home: PathBuf,
    pub app_data: Option<PathBuf>,
    pub xdg_config: Option<PathBuf>,
    pub is_windows: bool,
    pub is_macos: bool,
}

impl EnvPaths {
    pub fn from_env() -> Result<Self> {
        let home = if cfg!(windows) {
            non_empty_env("USERPROFILE").or_else(|| non_empty_env("HOME"))
        } else {
            non_empty_env("HOME").or_else(|| non_empty_env("USERPROFILE"))
        }
        .context("cannot determine home directory (set HOME or USERPROFILE)")?;
        Ok(Self {
            home,
            app_data: non_empty_env("APPDATA"),
            xdg_config: non_empty_env("XDG_CONFIG_HOME"),
            is_windows: cfg!(windows),
            is_macos: cfg!(target_os = "macos"),
        })
    }

    fn app_config_dir(&self) -> PathBuf {
        if self.is_windows {
            self.app_data
                .clone()
                .unwrap_or_else(|| self.home.join("AppData").join("Roaming"))
        } else if self.is_macos {
            self.home.join("Library").join("Application Support")
        } else {
            self.xdg_config
                .clone()
                .unwrap_or_else(|| self.home.join(".config"))
        }
    }
}

fn non_empty_env(name: &str) -> Option<PathBuf> {
    std::env::var_os(name)
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
}

#[derive(Clone, Debug)]
pub struct SetupOptions {
    /// Empty means auto-detect installed clients.
    pub clients: Vec<Client>,
    pub root: Option<PathBuf>,
    pub read_only: bool,
    pub remove: bool,
    /// Current `cad` binary path (used to decide between direct binary vs `npx`).
    pub exe_path: PathBuf,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum ClientStatus {
    Configured,
    Updated,
    Removed,
    Unchanged,
}

#[derive(Clone, Debug, Serialize)]
pub struct ClientResult {
    pub client: Client,
    pub label: String,
    pub path: String,
    pub status: ClientStatus,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub args: Option<Vec<String>>,
}

#[derive(Clone, Debug, Serialize)]
pub struct SetupReport {
    pub action: &'static str,
    pub clients: Vec<ClientResult>,
}

/// Apply `cad setup` (install/update or remove) across detected or explicitly named clients.
pub fn run_setup(opts: &SetupOptions, env: &EnvPaths) -> Result<SetupReport> {
    let targets = resolve_targets(&opts.clients, env);
    let resolved_root = match &opts.root {
        Some(dir) => Some(resolve_explicit_root(dir)?),
        None => None,
    };

    let mut results = Vec::with_capacity(targets.len());
    for client in targets {
        let path = client.config_path(env);
        if opts.remove {
            let status = remove_client(client, &path)?;
            results.push(ClientResult {
                client,
                label: client.label().to_string(),
                path: path.display().to_string(),
                status,
                command: None,
                args: None,
            });
        } else {
            let root_arg = match &resolved_root {
                Some(r) => r.clone(),
                None if client == Client::ClaudeDesktop => display_clean(&env.home),
                None => ".".to_string(),
            };
            let (command, args) = build_launch_spec(&opts.exe_path, &root_arg, opts.read_only, env);
            let status = upsert_client(client, &path, &command, &args)?;
            results.push(ClientResult {
                client,
                label: client.label().to_string(),
                path: path.display().to_string(),
                status,
                command: Some(command),
                args: Some(args),
            });
        }
    }

    Ok(SetupReport {
        action: if opts.remove { "remove" } else { "install" },
        clients: results,
    })
}

fn resolve_targets(requested: &[Client], env: &EnvPaths) -> Vec<Client> {
    if requested.is_empty() {
        return Client::ALL
            .into_iter()
            .filter(|c| c.is_detected(env))
            .collect();
    }
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for &c in requested {
        if seen.insert(c) {
            out.push(c);
        }
    }
    out
}

fn resolve_explicit_root(dir: &Path) -> Result<String> {
    let abs = if dir.is_absolute() {
        dir.to_path_buf()
    } else {
        std::env::current_dir()
            .context("cannot read current working directory")?
            .join(dir)
    };
    let clean = fs::canonicalize(&abs).unwrap_or(abs);
    Ok(display_clean(&clean))
}

fn display_clean(path: &Path) -> String {
    strip_verbatim_prefix(&path.to_string_lossy()).into_owned()
}

/// Returns true when the running binary lives inside an npm/npx cache or `node_modules` tree,
/// where registering the raw executable path would break when npm rotates caches.
pub fn is_npm_ephemeral_exe(exe: &Path) -> bool {
    exe.components().any(|c| match c {
        Component::Normal(part) => {
            let s = part.to_string_lossy();
            s.eq_ignore_ascii_case("node_modules")
                || s.eq_ignore_ascii_case("_npx")
                || s.eq_ignore_ascii_case(".npm")
        }
        _ => false,
    })
}

fn build_launch_spec(
    exe: &Path,
    root_arg: &str,
    read_only: bool,
    env: &EnvPaths,
) -> (String, Vec<String>) {
    let mut mcp_tail = vec![
        "mcp".to_string(),
        "--root".to_string(),
        root_arg.to_string(),
    ];
    if read_only {
        mcp_tail.push("--read-only".to_string());
    }

    if is_npm_ephemeral_exe(exe) {
        if env.is_windows {
            // Spawning `cmd /c npx ...` avoids both ENOENT on bare `npx` and Node 20.12+/22
            // EINVAL when clients invoke `.cmd` wrappers with `shell: false`.
            let mut args = vec![
                "/c".to_string(),
                "npx".to_string(),
                "-y".to_string(),
                NPM_PACKAGE.to_string(),
            ];
            args.extend(mcp_tail);
            ("cmd".to_string(), args)
        } else {
            let mut args = vec!["-y".to_string(), NPM_PACKAGE.to_string()];
            args.extend(mcp_tail);
            ("npx".to_string(), args)
        }
    } else {
        let cmd = display_clean(exe);
        (cmd, mcp_tail)
    }
}

fn upsert_client(
    client: Client,
    path: &Path,
    command: &str,
    args: &[String],
) -> Result<ClientStatus> {
    match client {
        Client::Codex => upsert_codex_toml(path, command, args),
        Client::VsCode => upsert_json_config(path, "servers", command, args, true),
        Client::ClaudeCode | Client::ClaudeDesktop | Client::Cursor | Client::GeminiCli => {
            upsert_json_config(path, "mcpServers", command, args, false)
        }
    }
}

fn remove_client(client: Client, path: &Path) -> Result<ClientStatus> {
    match client {
        Client::Codex => remove_codex_toml(path),
        Client::VsCode => remove_json_config(path, "servers"),
        Client::ClaudeCode | Client::ClaudeDesktop | Client::Cursor | Client::GeminiCli => {
            remove_json_config(path, "mcpServers")
        }
    }
}

fn read_optional_file(path: &Path) -> Result<Option<String>> {
    match fs::read_to_string(path) {
        Ok(text) => Ok(Some(text)),
        Err(err) if err.kind() == ErrorKind::NotFound => Ok(None),
        Err(err) => Err(err).with_context(|| format!("failed to read {}", path.display())),
    }
}

fn parse_json_object(path: &Path, raw: Option<&str>) -> Result<Map<String, Value>> {
    let Some(text) = raw.filter(|s| !s.trim().is_empty()) else {
        return Ok(Map::new());
    };
    let val: Value = serde_json::from_str(text).with_context(|| {
        format!(
            "{}: invalid JSON — fix the file first (not modified)",
            path.display()
        )
    })?;
    match val {
        Value::Object(map) => Ok(map),
        _ => bail!(
            "{}: expected a JSON object at top level (not modified)",
            path.display()
        ),
    }
}

fn upsert_json_config(
    path: &Path,
    section_key: &str,
    command: &str,
    args: &[String],
    include_stdio_type: bool,
) -> Result<ClientStatus> {
    let existing = read_optional_file(path)?;
    let mut root = parse_json_object(path, existing.as_deref())?;

    let entry = root
        .entry(section_key.to_string())
        .or_insert_with(|| Value::Object(Map::new()));
    if entry.is_null() {
        *entry = Value::Object(Map::new());
    }
    let Some(servers) = entry.as_object_mut() else {
        bail!(
            "{}: '{}' is not a JSON object (not modified)",
            path.display(),
            section_key
        );
    };

    let mut server_obj = Map::new();
    if include_stdio_type {
        server_obj.insert("type".to_string(), json!("stdio"));
    }
    server_obj.insert("command".to_string(), json!(command));
    server_obj.insert("args".to_string(), json!(args));

    let had_entry = servers.contains_key(SERVER_NAME);
    servers.insert(SERVER_NAME.to_string(), Value::Object(server_obj));

    let mut formatted = serde_json::to_string_pretty(&Value::Object(root))?;
    formatted.push('\n');
    write_atomic_config(path, formatted.as_bytes())
        .with_context(|| format!("failed to write {}", path.display()))?;

    Ok(if had_entry {
        ClientStatus::Updated
    } else {
        ClientStatus::Configured
    })
}

fn remove_json_config(path: &Path, section_key: &str) -> Result<ClientStatus> {
    let Some(existing) = read_optional_file(path)? else {
        return Ok(ClientStatus::Unchanged);
    };
    let mut root = parse_json_object(path, Some(&existing))?;
    let removed = root
        .get_mut(section_key)
        .and_then(Value::as_object_mut)
        .is_some_and(|servers| servers.remove(SERVER_NAME).is_some());
    if !removed {
        return Ok(ClientStatus::Unchanged);
    }

    let mut formatted = serde_json::to_string_pretty(&Value::Object(root))?;
    formatted.push('\n');
    write_atomic_config(path, formatted.as_bytes())
        .with_context(|| format!("failed to write {}", path.display()))?;
    Ok(ClientStatus::Removed)
}

/// Surgical TOML section editor for `~/.codex/config.toml` that preserves all comments, blank
/// lines, and unrelated tables byte-for-byte.
fn upsert_codex_toml(path: &Path, command: &str, args: &[String]) -> Result<ClientStatus> {
    let existing = read_optional_file(path)?.unwrap_or_default();
    let (cleaned, had_entry) = strip_codex_cad_entries(&existing);

    let cmd_lit = serde_json::to_string(command)?;
    let args_lit = serde_json::to_string(args)?;
    let block = format!("[mcp_servers.{SERVER_NAME}]\ncommand = {cmd_lit}\nargs = {args_lit}\n");

    let mut out = cleaned.trim_end_matches('\n').to_string();
    if !out.is_empty() {
        out.push_str("\n\n");
    }
    out.push_str(&block);

    write_atomic_config(path, out.as_bytes())
        .with_context(|| format!("failed to write {}", path.display()))?;
    Ok(if had_entry {
        ClientStatus::Updated
    } else {
        ClientStatus::Configured
    })
}

fn remove_codex_toml(path: &Path) -> Result<ClientStatus> {
    let Some(existing) = read_optional_file(path)? else {
        return Ok(ClientStatus::Unchanged);
    };
    let (cleaned, had_entry) = strip_codex_cad_entries(&existing);
    if !had_entry {
        return Ok(ClientStatus::Unchanged);
    }
    let trimmed = cleaned.trim_end_matches('\n');
    let out = if trimmed.is_empty() {
        String::new()
    } else {
        format!("{trimmed}\n")
    };
    write_atomic_config(path, out.as_bytes())
        .with_context(|| format!("failed to write {}", path.display()))?;
    Ok(ClientStatus::Removed)
}

fn strip_codex_cad_entries(src: &str) -> (String, bool) {
    let mut kept = Vec::new();
    let mut skipping_cad_section = false;
    let mut in_mcp_servers_root = false;
    let mut found = false;

    for raw_line in src.split('\n') {
        let line = raw_line.strip_suffix('\r').unwrap_or(raw_line);
        if let Some(segs) = parse_toml_header(line) {
            if is_cad_server_header(&segs) {
                skipping_cad_section = true;
                in_mcp_servers_root = false;
                found = true;
                continue;
            }
            skipping_cad_section = false;
            in_mcp_servers_root = segs.len() == 1 && segs[0] == "mcp_servers";
            kept.push(line);
            continue;
        }
        if skipping_cad_section {
            continue;
        }
        if in_mcp_servers_root && is_inline_cad_key(line) {
            found = true;
            continue;
        }
        kept.push(line);
    }

    (kept.join("\n"), found)
}

fn parse_toml_header(line: &str) -> Option<Vec<String>> {
    let trimmed = line.trim_start();
    if !trimmed.starts_with('[') {
        return None;
    }
    let is_array = trimmed.starts_with("[[");
    let rest = if is_array {
        &trimmed[2..]
    } else {
        &trimmed[1..]
    };

    // Scan to closing `]` / `]]` outside quotes.
    let mut in_quote: Option<char> = None;
    let mut escaped = false;
    let mut close_idx = None;
    let bytes = rest.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        let ch = bytes[i] as char;
        if let Some(q) = in_quote {
            if q == '"' && escaped {
                escaped = false;
            } else if q == '"' && ch == '\\' {
                escaped = true;
            } else if ch == q {
                in_quote = None;
            }
        } else {
            match ch {
                '"' | '\'' => in_quote = Some(ch),
                '#' => break,
                ']' => {
                    if is_array {
                        if i + 1 < bytes.len() && bytes[i + 1] == b']' {
                            close_idx = Some(i);
                            break;
                        }
                    } else {
                        close_idx = Some(i);
                        break;
                    }
                }
                _ => {}
            }
        }
        i += 1;
    }

    let end = close_idx?;
    let after = rest[end + if is_array { 2 } else { 1 }..].trim();
    if !after.is_empty() && !after.starts_with('#') {
        return None;
    }
    Some(split_toml_path(&rest[..end]))
}

fn split_toml_path(path: &str) -> Vec<String> {
    let mut segs = Vec::new();
    let mut cur = String::new();
    let mut in_quote: Option<char> = None;
    let mut escaped = false;
    for ch in path.chars() {
        if let Some(q) = in_quote {
            if q == '"' && escaped {
                cur.push(ch);
                escaped = false;
            } else if q == '"' && ch == '\\' {
                escaped = true;
            } else if ch == q {
                in_quote = None;
            } else {
                cur.push(ch);
            }
        } else {
            match ch {
                '"' | '\'' => in_quote = Some(ch),
                '.' => {
                    segs.push(cur.trim().to_string());
                    cur.clear();
                }
                _ => cur.push(ch),
            }
        }
    }
    if !cur.trim().is_empty() {
        segs.push(cur.trim().to_string());
    }
    segs
}

fn is_cad_server_header(segs: &[String]) -> bool {
    segs.len() >= 2 && segs[0] == "mcp_servers" && segs[1] == SERVER_NAME
}

fn is_inline_cad_key(line: &str) -> bool {
    let trimmed = line.trim_start();
    let Some((lhs, _)) = trimmed.split_once('=') else {
        return false;
    };
    matches!(lhs.trim(), "cad" | "\"cad\"" | "'cad'")
}

/// Format a concise human-readable summary of `run_setup`.
pub fn format_setup_text(report: &SetupReport) -> String {
    if report.clients.is_empty() {
        return "No supported AI clients detected.\nPass --client <name> (claude-code, codex, claude-desktop, cursor, vscode, gemini-cli, or all) to create a config.\n".to_string();
    }
    let mut out = String::new();
    let mut touched_desktop = false;
    for item in &report.clients {
        let status = match item.status {
            ClientStatus::Configured => "configured",
            ClientStatus::Updated => "updated",
            ClientStatus::Removed => "removed",
            ClientStatus::Unchanged => "unchanged",
        };
        if item.status != ClientStatus::Unchanged && item.client.needs_restart() {
            touched_desktop = true;
        }
        out.push_str(&format!(
            "  {:<15} {:<10} {}\n",
            item.label, status, item.path
        ));
    }
    if touched_desktop {
        out.push_str("\nRestart desktop apps (Claude Desktop, Cursor, VS Code) to pick up the updated MCP config.\n");
    }
    out
}

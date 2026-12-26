//! Integration tests for `cad setup`: auto-detection, JSON/TOML config preservation across all
//! six clients, OS path layouts, `npx` vs direct binary launch specs, `--root`, `--read-only`,
//! `--remove`, invalid-JSON refusal, and the real `cad setup` CLI binary.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use cad::setup::{Client, ClientStatus, EnvPaths, SetupOptions, format_setup_text, run_setup};
use serde_json::{Value, json};

fn fresh_dir(name: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("v20_setup_{name}"));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn unix_env(root: &Path, is_macos: bool) -> EnvPaths {
    let home = root.join("home");
    fs::create_dir_all(&home).unwrap();
    EnvPaths {
        home,
        app_data: None,
        xdg_config: None,
        is_windows: false,
        is_macos,
    }
}

fn windows_env(root: &Path) -> EnvPaths {
    let home = root.join("Users").join("alice");
    let app_data = home.join("AppData").join("Roaming");
    fs::create_dir_all(&app_data).unwrap();
    EnvPaths {
        home,
        app_data: Some(app_data),
        xdg_config: None,
        is_windows: true,
        is_macos: false,
    }
}

#[test]
fn auto_detects_only_installed_clients_and_preserves_existing_entries() {
    let root = fresh_dir("autodetect");
    let env = unix_env(&root, false);

    // Pretend Claude Code, Codex, and Cursor are installed; Claude Desktop, VS Code, Gemini are not.
    fs::write(
        env.home.join(".claude.json"),
        serde_json::to_string_pretty(&json!({
            "theme": "dark",
            "mcpServers": {
                "other": { "command": "other-mcp", "args": [] }
            }
        }))
        .unwrap(),
    )
    .unwrap();
    fs::create_dir_all(env.home.join(".codex")).unwrap();
    fs::write(
        env.home.join(".codex/config.toml"),
        "# user comment\nmodel = \"gpt-6.3-astra\"\n\n[mcp_servers.keep]\ncommand = \"keep\"\nargs = [\"serve\"]\n",
    )
    .unwrap();
    fs::create_dir_all(env.home.join(".cursor")).unwrap();

    let opts = SetupOptions {
        clients: vec![],
        root: None,
        read_only: false,
        remove: false,
        exe_path: PathBuf::from("/tmp/_npx/abc/node_modules/@bitefoundry/cad-linux-x64/bin/cad"),
    };

    let report = run_setup(&opts, &env).unwrap();
    let ids: Vec<&str> = report.clients.iter().map(|c| c.client.id()).collect();
    assert_eq!(ids, ["claude-code", "codex", "cursor"]);
    assert!(
        report
            .clients
            .iter()
            .all(|c| c.status == ClientStatus::Configured)
    );

    // Claude Code preserves theme + existing "other" MCP server.
    let claude: Value =
        serde_json::from_str(&fs::read_to_string(env.home.join(".claude.json")).unwrap()).unwrap();
    assert_eq!(claude["theme"], "dark");
    assert_eq!(claude["mcpServers"]["other"]["command"], "other-mcp");
    assert_eq!(claude["mcpServers"]["cad"]["command"], "npx");
    assert_eq!(
        claude["mcpServers"]["cad"]["args"],
        json!(["-y", "@bitefoundry/cad", "mcp", "--root", "."])
    );

    // Codex preserves comments and other servers, appends [mcp_servers.cad].
    let codex_toml = fs::read_to_string(env.home.join(".codex/config.toml")).unwrap();
    assert!(codex_toml.contains("# user comment"));
    assert!(codex_toml.contains("model = \"gpt-6.3-astra\""));
    assert!(codex_toml.contains("[mcp_servers.keep]"));
    assert!(codex_toml.contains("[mcp_servers.cad]\ncommand = \"npx\"\nargs = [\"-y\",\"@bitefoundry/cad\",\"mcp\",\"--root\",\".\"]\n"));

    // Cursor config was created cleanly.
    let cursor: Value =
        serde_json::from_str(&fs::read_to_string(env.home.join(".cursor/mcp.json")).unwrap())
            .unwrap();
    assert_eq!(cursor["mcpServers"]["cad"]["command"], "npx");

    // Non-detected clients were NOT created.
    assert!(!Client::ClaudeDesktop.config_path(&env).exists());
    assert!(!Client::VsCode.config_path(&env).exists());
    assert!(!Client::GeminiCli.config_path(&env).exists());

    // Re-running updates in place without duplicating entries.
    let again = run_setup(&opts, &env).unwrap();
    assert!(
        again
            .clients
            .iter()
            .all(|c| c.status == ClientStatus::Updated)
    );
    let codex_again = fs::read_to_string(env.home.join(".codex/config.toml")).unwrap();
    assert_eq!(codex_again.matches("[mcp_servers.cad]").count(), 1);

    // Text formatter notes desktop app restart because Cursor was configured.
    let text = format_setup_text(&report);
    assert!(text.contains("Claude Code"));
    assert!(text.contains("Restart desktop apps"));
}

#[test]
fn explicit_all_clients_windows_macos_linux_schemas_and_remove() {
    // Windows with npm ephemeral exe uses `cmd /c npx ...` and Claude Desktop defaults to home dir.
    let win_root = fresh_dir("windows_all");
    let win_env = windows_env(&win_root);
    let win_opts = SetupOptions {
        clients: Client::ALL.to_vec(),
        root: None,
        read_only: true,
        remove: false,
        exe_path: PathBuf::from(
            r"C:\Users\alice\AppData\Local\npm-cache\_npx\123\node_modules\@bitefoundry\cad-win32-x64\bin\cad.exe",
        ),
    };
    let win_report = run_setup(&win_opts, &win_env).unwrap();
    assert_eq!(win_report.clients.len(), 6);

    // Claude Desktop uses %APPDATA%\Claude\claude_desktop_config.json and defaults --root to home.
    let cd_path = Client::ClaudeDesktop.config_path(&win_env);
    assert!(cd_path.to_string_lossy().ends_with(&format!(
        "Claude{}claude_desktop_config.json",
        std::path::MAIN_SEPARATOR
    )));
    let cd: Value = serde_json::from_str(&fs::read_to_string(&cd_path).unwrap()).unwrap();
    assert_eq!(cd["mcpServers"]["cad"]["command"], "cmd");
    assert_eq!(
        cd["mcpServers"]["cad"]["args"],
        json!([
            "/c",
            "npx",
            "-y",
            "@bitefoundry/cad",
            "mcp",
            "--root",
            win_env.home.to_string_lossy(),
            "--read-only"
        ])
    );

    // VS Code uses %APPDATA%\Code\User\mcp.json with top-level `"servers"` and `"type": "stdio"`.
    let vs_path = Client::VsCode.config_path(&win_env);
    let vs: Value = serde_json::from_str(&fs::read_to_string(&vs_path).unwrap()).unwrap();
    assert_eq!(vs["servers"]["cad"]["type"], "stdio");
    assert_eq!(vs["servers"]["cad"]["command"], "cmd");
    assert_eq!(vs["servers"]["cad"]["args"][6], ".");
    assert_eq!(vs["servers"]["cad"]["args"][7], "--read-only");

    // Gemini CLI uses ~/.gemini/settings.json with `"mcpServers"`.
    let gm_path = Client::GeminiCli.config_path(&win_env);
    let gm: Value = serde_json::from_str(&fs::read_to_string(&gm_path).unwrap()).unwrap();
    assert_eq!(gm["mcpServers"]["cad"]["command"], "cmd");

    // macOS permanent native binary registers the binary directly, with explicit --root.
    let mac_root = fresh_dir("macos_native");
    let mac_env = unix_env(&mac_root, true);
    let drawings = mac_root.join("drawings");
    fs::create_dir_all(&drawings).unwrap();
    let mac_opts = SetupOptions {
        clients: vec![Client::ClaudeDesktop, Client::VsCode, Client::Codex],
        root: Some(drawings.clone()),
        read_only: false,
        remove: false,
        exe_path: PathBuf::from("/opt/homebrew/bin/cad"),
    };
    let mac_report = run_setup(&mac_opts, &mac_env).unwrap();
    assert_eq!(mac_report.clients.len(), 3);
    assert!(
        Client::ClaudeDesktop
            .config_path(&mac_env)
            .to_string_lossy()
            .contains("Library")
    );
    let mac_cd: Value = serde_json::from_str(
        &fs::read_to_string(Client::ClaudeDesktop.config_path(&mac_env)).unwrap(),
    )
    .unwrap();
    assert_eq!(
        mac_cd["mcpServers"]["cad"]["command"],
        "/opt/homebrew/bin/cad"
    );
    assert_eq!(mac_cd["mcpServers"]["cad"]["args"][0], "mcp");
    assert_eq!(mac_cd["mcpServers"]["cad"]["args"][1], "--root");
    assert!(
        mac_cd["mcpServers"]["cad"]["args"][2]
            .as_str()
            .unwrap()
            .ends_with("drawings")
    );

    // Removing cleans up all 6 clients cleanly and is idempotent on second run.
    let rm_opts = SetupOptions {
        remove: true,
        ..win_opts
    };
    let removed = run_setup(&rm_opts, &win_env).unwrap();
    assert!(
        removed
            .clients
            .iter()
            .all(|c| c.status == ClientStatus::Removed)
    );
    let removed_again = run_setup(&rm_opts, &win_env).unwrap();
    assert!(
        removed_again
            .clients
            .iter()
            .all(|c| c.status == ClientStatus::Unchanged)
    );
    let cd_after: Value = serde_json::from_str(&fs::read_to_string(&cd_path).unwrap()).unwrap();
    assert!(cd_after["mcpServers"].get("cad").is_none());
    let vs_after: Value = serde_json::from_str(&fs::read_to_string(&vs_path).unwrap()).unwrap();
    assert!(vs_after["servers"].get("cad").is_none());
    let codex_after = fs::read_to_string(Client::Codex.config_path(&win_env)).unwrap();
    assert!(!codex_after.contains("mcp_servers.cad"));
}

#[test]
fn codex_toml_replaces_quoted_headers_subtables_and_inline_entries() {
    let root = fresh_dir("codex_toml");
    let env = unix_env(&root, false);
    fs::create_dir_all(env.home.join(".codex")).unwrap();
    let cfg_path = env.home.join(".codex/config.toml");
    fs::write(
        &cfg_path,
        concat!(
            "# top comment\n",
            "[mcp_servers]\n",
            "cad = { command = \"old\" }\n",
            "other = { command = \"keep\" }\n",
            "\n",
            "[mcp_servers.\"cad\"] # inline comment\n",
            "command = \"stale\"\n",
            "args = [\"old\"]\n",
            "\n",
            "[mcp_servers.cad.env]\n",
            "OLD = \"1\"\n",
            "\n",
            "[projects.\"/work\"]\n",
            "trust_level = \"trusted\"\n",
        ),
    )
    .unwrap();

    let opts = SetupOptions {
        clients: vec![Client::Codex],
        root: None,
        read_only: false,
        remove: false,
        exe_path: PathBuf::from("/usr/local/bin/cad"),
    };
    let res = run_setup(&opts, &env).unwrap();
    assert_eq!(res.clients[0].status, ClientStatus::Updated);

    let after = fs::read_to_string(&cfg_path).unwrap();
    assert!(after.contains("# top comment"));
    assert!(after.contains("other = { command = \"keep\" }"));
    assert!(after.contains("[projects.\"/work\"]\ntrust_level = \"trusted\""));
    assert!(!after.contains("stale"));
    assert!(!after.contains("OLD = \"1\""));
    assert!(!after.contains("cad = { command = \"old\" }"));
    assert_eq!(after.matches("[mcp_servers.cad]").count(), 1);
}

#[test]
fn malformed_json_is_refused_without_overwriting() {
    let root = fresh_dir("bad_json");
    let env = unix_env(&root, false);
    let claude_path = env.home.join(".claude.json");
    let broken = "{ not valid json";
    fs::write(&claude_path, broken).unwrap();

    let opts = SetupOptions {
        clients: vec![Client::ClaudeCode],
        root: None,
        read_only: false,
        remove: false,
        exe_path: PathBuf::from("/usr/local/bin/cad"),
    };
    let err = run_setup(&opts, &env).unwrap_err();
    assert!(err.to_string().contains("invalid JSON"), "{err}");
    assert_eq!(fs::read_to_string(&claude_path).unwrap(), broken);
}

#[test]
fn cli_setup_subcommand_runs_end_to_end_with_json_and_remove() {
    let root = fresh_dir("cli_e2e");
    let home = root.join("home");
    let appdata = root.join("appdata");
    let xdg = root.join("xdg");
    fs::create_dir_all(home.join(".claude")).unwrap();
    fs::create_dir_all(home.join(".codex")).unwrap();
    fs::create_dir_all(&appdata).unwrap();
    fs::create_dir_all(&xdg).unwrap();

    let run = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_cad"))
            .args(args)
            .env("HOME", &home)
            .env("USERPROFILE", &home)
            .env("APPDATA", &appdata)
            .env("XDG_CONFIG_HOME", &xdg)
            .output()
            .unwrap()
    };

    let out = run(&["setup", "--json"]);
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let report: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(report["action"], "install");
    let clients: Vec<&str> = report["clients"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["client"].as_str().unwrap())
        .collect();
    assert_eq!(clients, ["claude-code", "codex"]);

    // Verify `--client` alias parsing + `--remove`.
    let rm = run(&["setup", "--client", "claude,codex", "--remove", "--json"]);
    assert!(
        rm.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&rm.stderr)
    );
    let rm_report: Value = serde_json::from_slice(&rm.stdout).unwrap();
    assert_eq!(rm_report["action"], "remove");
    assert_eq!(rm_report["clients"][0]["status"], "removed");
    assert_eq!(rm_report["clients"][1]["status"], "removed");
}

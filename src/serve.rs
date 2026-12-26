//! Localhost hardened Axum 0.8 workspace & API server (`cad`, `cad serve`) built on
//! `bitefoundry-serve v0.15.6`: drawings open as tabs from the command line, a served folder, or a
//! browser upload, with `CADV` binary viewport streaming, `/api/pick`, folder-wide attributes and
//! text search, an ETag-protected markup sidecar API, multipart photo upload, exports, the embedded
//! Canvas 2D + SVG SPA, `/mcp` (read-only unless `--mcp-allow-write`), and the feed of its tool
//! calls that lets the page follow an agent and hand it the 3D frames it asks for.
//!
//! Implemented by Wave 3B Worker 8 (`M3-Serve-Web`); the tabbed workspace is v0.3, the agent
//! feed v0.9, the viewer state and 3D capture v0.11, and the reload of a drawing and the model
//! of `/api/agent-model` that `cad_create_2d` and `cad_create_3d` wrote v0.19.

use std::collections::{HashMap, HashSet, VecDeque};
use std::fs;
use std::io::ErrorKind;
use std::net::SocketAddr;
use std::path::{MAIN_SEPARATOR, Path, PathBuf};
use std::sync::{
    Arc, Mutex, MutexGuard, OnceLock, PoisonError, RwLock, RwLockReadGuard, RwLockWriteGuard,
};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow, ensure};
use axum::body::Bytes;
use axum::extract::multipart::MultipartError;
use axum::extract::{
    DefaultBodyLimit, FromRequest, Multipart, Path as UrlPath, Query, Request, State,
};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post};
use axum::{Json, Router, middleware};
use bitefoundry_mcp::{BoxFuture, McpError, McpResult};
use bitefoundry_runtime::{PathScope, hex_encode};
use bitefoundry_serve::{ApiError, HardenedServeConfig, ServeOptions};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio::net::TcpListener;
use tokio::sync::{Notify, oneshot};
use tokio::task::JoinHandle;

use crate::attrs::{
    AttrsReport, attrs_from_drawing, attrs_xlsx_bytes_with_lang, drawing_attr_rows, group_attr_rows,
};
use crate::batch::{FileError, collect_cad_files_in_scope, map_named_cad_files};
use crate::cad_gen::PartSlice;
use crate::coord::{self, RevcloudError};
use crate::edit::{EditSession, EditSummary};
use crate::grep::{GrepMatch, GrepReport, collect_drawing_texts, grep_drawing};
use crate::load::{load_drawing, load_drawing_bytes_with_resolver};
use crate::markup::{
    MarkupFile, OwnershipError, SaveCondition, SaveError, load_markup, photos_dir_for,
    resolve_photo_path, save_markup, store_field_photo,
};
use crate::mcp::{self, AgentAction, Camera3d, LiveViewerBridge};
use crate::model::{Drawing, Unit};
use crate::plot_style::{PlotStyleSpec, load_plot_style_bytes};
use crate::report::{ReportLang, ReportOptions};
use crate::shx;
use crate::spatial::{Aabb, Point};
use crate::workspace::{
    AuditRequest, BoxParams, EditBody, EntityQuery, ExportError, ExportKind, GeneratedTab,
    PublishRequest, SavedRevision, Scope, ScriptRequest, SnapParams, TABLE_PAGE_ROWS, TabCore,
    Visibility, WblockRequest, add_sidecar_lists, build_tab_core, check_editable,
    dedup_folder_name, edit_session, edited_tab_core, export_tab_bytes, extrude_tab_to_mesh3d,
    file_name, folder_sidecar_name, folder_upload_name, grips_json, is_cad_name,
    load_drawing_in_scope, modified_dwg_bytes, parse_extrude_options, pick_entity, query_entities,
    read_dir_sidecars, register_sidecar, resolve_folder_asset, resolve_layout, resolve_plot_style,
    sanitize_name, scope_resolver, select_box_json, snap_json, table_page_json, viewport_cadv,
};
use crate::workspace::{
    coord_layers_for_tabs, coord_page_json, coord_revcloud_ops_for_tabs, coord_tabs,
    parse_coord_revcloud_request, parse_coord_run_request,
};

const INDEX_HTML: &str = include_str!("../web/index.html");
const STYLES_CSS: &str = include_str!("../web/styles.css");
const CADV_JS: &str = include_str!("../web/cadv.js");
const GEOM2D_JS: &str = include_str!("../web/geom2d.js");
const STL_JS: &str = include_str!("../web/stl.js");
const VIEWER3D_JS: &str = include_str!("../web/viewer3d.js");
const APP_JS: &str = include_str!("../web/app.js");
const I18N_JS: &str = include_str!("../web/i18n.js");
const TRANSPORT_JS: &str = include_str!("../web/transport.js");
const MARKUP_STORE_JS: &str = include_str!("../web/markup-store.js");
const FAVICON_SVG: &str = include_str!("../web/favicon.svg");
const THIRD_PARTY_NOTICES: &str = include_str!("../THIRD_PARTY_NOTICES.md");
const PUBLIC_SANS_LATIN: &[u8] = include_bytes!("../web/fonts/public-sans-latin.woff2");
const PUBLIC_SANS_LATIN_EXT: &[u8] = include_bytes!("../web/fonts/public-sans-latin-ext.woff2");
const TOKEN_SLOT: &str = "__CAD_TOKEN__";
const PAGE_CSP: &str = "default-src 'self'; img-src 'self' blob: data:; frame-ancestors 'none'";

const PHOTO_BODY_LIMIT: usize = 25 * 1024 * 1024;
/// Real building drawings and whole drawing folders pass Axum's 2 MB default.
const OPEN_BODY_LIMIT: usize = 256 * 1024 * 1024;
/// Must match `OVERSCAN` in `web/app.js`, which sizes its canvas by it.
const OVERSCAN: f64 = 1.3;
/// Tool calls `/api/agent-events` keeps for a page that opens later.
const AGENT_FEED_CAP: usize = 64;
/// How long `/api/agent-events?since=` waits for a tool call before it answers with none.
const AGENT_POLL: Duration = Duration::from_secs(25);
/// How long after its last poll a page still counts as watching: it asks again right away.
const VIEWER_GRACE: Duration = Duration::from_secs(3);
/// How long `cad_focus` waits for the page to send the 3D frame it asked for.
const CAPTURE_WAIT: Duration = Duration::from_secs(10);
/// A 1024 x 640 frame is far below this.
const CAPTURE_BODY_LIMIT: usize = 4 * 1024 * 1024;
const PNG_MAGIC: &[u8] = b"\x89PNG\r\n\x1a\n";

#[derive(Debug, Clone)]
pub struct ServeArgs {
    /// A drawing to open as the first tab, a folder of drawings, or nothing for an empty workspace.
    pub file: Option<PathBuf>,
    pub diff_old: Option<PathBuf>,
    pub input_unit: Option<Unit>,
    pub port: u16,
    pub open: bool,
    pub root: PathBuf,
    /// Offer the write tools on `/mcp`, which is read-only without this flag.
    pub mcp_allow_write: bool,
}

/// Start the local hardened CAD viewer HTTP server (`127.0.0.1:<port>`).
pub async fn run_server(args: ServeArgs) -> Result<()> {
    run_server_plotting(args, None).await
}

/// [`run_server`] with the plot style of `--ctb`: `monochrome`, `grayscale`, or a `.ctb` or `.stb` table
/// under its file name. `/api/workspace` names it as `plot_style`, for the page to start with.
pub async fn run_server_plotting(
    args: ServeArgs,
    plot_style: Option<(String, PlotStyleSpec)>,
) -> Result<()> {
    let open = args.open;
    let served = match &args.file {
        None => "CAD workspace".to_owned(),
        Some(dir) if dir.is_dir() => format!("folder {}", dir.display()),
        Some(file) => file.display().to_string(),
    };
    let access = match args.mcp_allow_write {
        true => "read-write",
        false => "read-only",
    };
    let server = Server::bind(args).await?;
    if let Some((name, spec)) = plot_style {
        let mut state = server.ws.write();
        if matches!(spec, PlotStyleSpec::Table(_)) {
            state.plot_styles.insert(name.clone(), spec);
        }
        state.plot_style = Some(name);
    }
    let origin = format!("http://{}", server.addr);
    println!("Serving {served} at {origin} (Ctrl+C to stop)");
    println!("MCP: {origin}/mcp ({access})");
    if open && let Err(e) = bitefoundry_runtime::desktop::open_external_url(&origin) {
        eprintln!("warning: cannot open the browser: {e}");
    }
    let ws = server.ws;
    axum::serve(server.listener, server.router)
        .with_graceful_shutdown(async move {
            bitefoundry_serve::shutdown_signal().await;
            // A page waiting on /api/agent-events would hold the shutdown for its whole poll.
            ws.agent_feed.close();
        })
        .await?;
    Ok(())
}

/// Start the same server in a background task, returning its address, its session Bearer token,
/// and the task to abort when done.
pub async fn start_test_server(args: ServeArgs) -> Result<(SocketAddr, String, JoinHandle<()>)> {
    let server = Server::bind(args).await?;
    let task = tokio::spawn(async move {
        if let Err(e) = axum::serve(server.listener, server.router).await {
            eprintln!("server error: {e}");
        }
    });
    Ok((server.addr, server.token, task))
}

struct Server {
    listener: TcpListener,
    addr: SocketAddr,
    token: String,
    router: Router,
    ws: Arc<Workspace>,
}

impl Server {
    async fn bind(args: ServeArgs) -> Result<Self> {
        let listener = TcpListener::bind(("127.0.0.1", args.port))
            .await
            .with_context(|| format!("cannot listen on 127.0.0.1:{}", args.port))?;
        let addr = listener.local_addr()?;
        let port = addr.port();
        let opts = ServeOptions {
            allowed_origins: vec![
                format!("http://127.0.0.1:{port}"),
                format!("http://localhost:{port}"),
            ],
            ..ServeOptions::loopback(port)
        };
        let (_, config) = HardenedServeConfig::from_options(&opts)?;
        let token = config
            .auth
            .auth
            .token()
            .context("no session token")?
            .to_string();

        let ws = Arc::new(Workspace::load(&args)?);
        let mcp = bitefoundry_serve::mcp_router(
            bitefoundry_serve::default_http_mcp_config("cad", env!("CARGO_PKG_VERSION"))
                .with_read_only(!args.mcp_allow_write),
            Arc::new(mcp::CadMcpHandler::with_live_bridge(
                args.root.clone(),
                ws.clone(),
            )?),
        );
        let api = api_routes().with_state(ws.clone()).merge(mcp);
        let router =
            bitefoundry_serve::harden_router(api, &config).merge(page_routes(&token, &config));
        Ok(Self {
            listener,
            addr,
            token,
            router,
            ws,
        })
    }
}

/// The page itself needs no token, since it is what hands the token to the browser. The Host and
/// cross-site guard keeps other sites from reading it.
fn page_routes(token: &str, config: &HardenedServeConfig) -> Router {
    let index = INDEX_HTML.replace(TOKEN_SLOT, token);
    let asset = |content_type: &'static str, body: &'static str| {
        get(move || async move { ([(header::CONTENT_TYPE, content_type)], body) })
    };
    let index_headers = [
        (header::CONTENT_TYPE, "text/html; charset=utf-8"),
        (header::CACHE_CONTROL, "no-store"),
        (header::CONTENT_SECURITY_POLICY, PAGE_CSP),
    ];
    Router::new()
        .route("/", get(move || async move { (index_headers, index) }))
        .route("/styles.css", asset("text/css; charset=utf-8", STYLES_CSS))
        .route("/cadv.js", asset("text/javascript; charset=utf-8", CADV_JS))
        .route(
            "/geom2d.js",
            asset("text/javascript; charset=utf-8", GEOM2D_JS),
        )
        .route("/stl.js", asset("text/javascript; charset=utf-8", STL_JS))
        .route(
            "/viewer3d.js",
            asset("text/javascript; charset=utf-8", VIEWER3D_JS),
        )
        .route("/app.js", asset("text/javascript; charset=utf-8", APP_JS))
        .route("/i18n.js", asset("text/javascript; charset=utf-8", I18N_JS))
        .route(
            "/transport.js",
            asset("text/javascript; charset=utf-8", TRANSPORT_JS),
        )
        .route(
            "/markup-store.js",
            asset("text/javascript; charset=utf-8", MARKUP_STORE_JS),
        )
        .route("/favicon.svg", asset("image/svg+xml", FAVICON_SVG))
        .route(
            "/THIRD_PARTY_NOTICES.txt",
            asset("text/plain; charset=utf-8", THIRD_PARTY_NOTICES),
        )
        .route(
            "/fonts/public-sans-latin.woff2",
            get(|| async {
                (
                    [
                        (header::CONTENT_TYPE, "font/woff2"),
                        (header::CACHE_CONTROL, "public, max-age=31536000, immutable"),
                    ],
                    PUBLIC_SANS_LATIN,
                )
            }),
        )
        .route(
            "/fonts/public-sans-latin-ext.woff2",
            get(|| async {
                (
                    [
                        (header::CONTENT_TYPE, "font/woff2"),
                        (header::CACHE_CONTROL, "public, max-age=31536000, immutable"),
                    ],
                    PUBLIC_SANS_LATIN_EXT,
                )
            }),
        )
        .layer(middleware::from_fn_with_state(
            Arc::new(config.guard.clone()),
            bitefoundry_serve::request_guard_middleware,
        ))
}

fn api_routes() -> Router<Arc<Workspace>> {
    let photo_limit = DefaultBodyLimit::max(PHOTO_BODY_LIMIT);
    let open_limit = DefaultBodyLimit::max(OPEN_BODY_LIMIT);
    let capture_limit = DefaultBodyLimit::max(CAPTURE_BODY_LIMIT);
    Router::new()
        .route("/health", get(|| async { Json(json!({ "ok": true })) }))
        .route("/api/workspace", get(get_workspace))
        .route("/api/open", post(post_open).layer(open_limit))
        .route("/api/tabs/{id}", delete(delete_tab))
        .route("/api/tabs/{id}/swap", post(post_swap))
        .route("/api/tabs/{id}/unit", post(post_unit))
        .route("/api/folder/open", post(post_folder_open))
        .route("/api/info", get(get_info))
        .route("/api/mesh3d", get(get_mesh))
        .route("/api/extrude-3d", post(post_extrude))
        .route("/api/lint", get(get_lint))
        .route("/api/script", post(post_script))
        .route("/api/import-pdf", post(post_import_pdf).layer(open_limit))
        .route("/api/coord-layers", get(get_coord_layers))
        .route("/api/coord", post(post_coord))
        .route("/api/coord-revclouds", post(post_coord_revclouds))
        .route("/api/diff-revclouds", post(post_revclouds))
        .route("/api/table", get(get_table))
        .route("/api/viewport", get(get_viewport))
        .route("/api/pick", get(get_pick))
        .route("/api/save", post(post_save))
        .route("/api/mark-saved", post(post_mark_saved))
        .route("/api/audit", post(post_audit))
        .route("/api/wblock", post(post_wblock))
        .route("/api/publish", post(post_publish))
        .route("/api/edit", post(post_edit))
        .route("/api/edit/undo", post(post_edit_undo))
        .route("/api/edit/redo", post(post_edit_redo))
        .route("/api/snap", get(get_snap))
        .route("/api/select-box", get(get_select_box))
        .route("/api/grips", get(get_grips))
        .route("/api/query", get(get_query))
        .route("/api/attrs", get(get_attrs))
        .route("/api/grep", get(get_grep))
        .route("/api/markup", get(get_markup).put(put_markup))
        .route("/api/photos", post(post_photo).layer(photo_limit))
        .route("/api/photos/{name}", get(get_photo))
        .route("/api/report", post(post_report))
        .route("/api/export", post(post_export))
        .route(
            "/api/plot-style",
            get(get_plot_styles).post(post_plot_style),
        )
        .route("/api/fonts/shx", post(post_shx_font).layer(open_limit))
        .route("/api/image/{tab}/{id}", get(get_image))
        .route("/api/agent-events", get(get_agent_events))
        .route("/api/agent-info", get(get_agent_info))
        .route("/api/agent-open", post(post_agent_open))
        .route("/api/agent-model", get(get_agent_model))
        .route("/api/agent-state", post(post_agent_state))
        .route(
            "/api/agent-capture/{seq}",
            post(post_agent_capture).layer(capture_limit),
        )
}

// ── Workspace ───────────────────────────────────────────────────────────────

/// Everything open in this server run. The server keeps no active tab: the browser names the tab
/// it means with `?tab=<id>`.
struct Workspace {
    input_unit: Option<Unit>,
    /// The `--root` that `/mcp` and `/api/agent-open` stay inside.
    scope: PathScope,
    mcp_allow_write: bool,
    agent_feed: AgentFeed,
    /// `{ active_tab, tabs }` as a page last sent it to `/api/agent-state`: the 3D tabs are open
    /// in the browser alone.
    viewer_state: RwLock<Option<Value>>,
    session_tmp: SessionTempDir,
    state: RwLock<WorkspaceState>,
    tab_locks: Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
}

#[derive(Default)]
struct WorkspaceState {
    next_id: u64,
    next_folder_seq: u64,
    tabs: Vec<Arc<TabEntry>>,
    folder: Option<Arc<FolderState>>,
    /// The `.ctb` and `.stb` tables by file name: uploaded, or found beside a drawing or in a
    /// folder.
    plot_styles: HashMap<String, PlotStyleSpec>,
    /// What `--ctb` named.
    plot_style: Option<String>,
    /// The parts of each model MCP wrote, by canonical path, as of the content
    /// with that SHA-256 prefix: `/api/agent-model` sends them with the file while it is so.
    model_meta: HashMap<PathBuf, ModelMeta>,
}

/// What an STL file cannot say of the model in it.
struct ModelMeta {
    sha256_prefix: String,
    unit: String,
    parts: Vec<PartSlice>,
    origin_offset: Option<[f64; 3]>,
}

#[derive(Clone)]
struct TabEntry {
    raw_path: PathBuf,
    disk_sha256: Option<[u8; 32]>,
    /// `t1`, `t2`, ... given by [`WorkspaceState::insert`].
    id: String,
    path: PathBuf,
    /// `path` as the file system names it, which is how `/mcp` names the drawings of its calls.
    canonical_path: PathBuf,
    /// The older revision of a Diff tab.
    old_path: Option<PathBuf>,
    /// The unit the drawings were read in, when `--input-unit` or the page chose one.
    unit: Option<Unit>,
    /// The uploaded folder the drawing was opened from, where its XREFs and images are.
    folder: Option<Arc<FolderState>>,
    /// The `.ctb` tables beside a drawing on disk.
    plot_styles: Vec<(String, PlotStyleSpec)>,
    core: TabCore,
    /// The document of the drawing as it was read, which a tab without an edit takes its grips
    /// from and its first edit starts on.
    parsed: OnceLock<EditSession>,
}

impl TabEntry {
    fn savable(&self, scope: &PathScope) -> bool {
        !self.core.uploaded
            && self.old_path.is_none()
            && self.disk_sha256.is_some()
            && scope.resolve(&self.raw_path, false).is_ok()
    }

    /// The edit session of this tab: see [`edit_session`].
    fn session(&self) -> Result<EditSession> {
        let read =
            || fs::read(&self.path).with_context(|| format!("cannot read {}", self.core.file_name));
        edit_session(&self.core, &self.parsed, read)
    }

    /// This tab showing the document of `edit` in `unit`, under the same id. What the drawing
    /// names outside itself is found where it was when the tab was opened: in the uploaded
    /// folder, or for a drawing on disk beside it, inside `scope`.
    fn edited(&self, edit: EditSession, unit: Option<Unit>, scope: &PathScope) -> Self {
        let source = self.core.drawing.source_path.clone();
        let uploaded = self.core.uploaded;
        let mut core = match &self.folder {
            Some(folder) => {
                let mut resolve = folder.resolver_for(folder.name_of(&self.path));
                edited_tab_core(edit, source, unit, uploaded, &mut resolve)
            }
            None if uploaded => edited_tab_core(edit, source, unit, uploaded, &mut |_| None),
            None => {
                let mut resolve = scope_resolver(&self.path, scope);
                edited_tab_core(edit, source, unit, uploaded, &mut resolve)
            }
        };
        core.info["tab_id"] = json!(self.id);
        core.info["savable"] = json!(self.savable(scope));
        Self {
            raw_path: self.raw_path.clone(),
            disk_sha256: self.disk_sha256,
            id: self.id.clone(),
            path: self.path.clone(),
            canonical_path: self.canonical_path.clone(),
            old_path: None,
            unit,
            folder: self.folder.clone(),
            plot_styles: self.plot_styles.clone(),
            core,
            parsed: OnceLock::new(),
        }
    }
}

struct FolderEntry {
    /// Path below the folder with `/` separators, as in `sub/A-101.dxf`.
    name: String,
    path: PathBuf,
}

/// The open folder, read once: attribute tables and text search answer from memory.
struct FolderState {
    label: String,
    uploaded: bool,
    files: Vec<FolderEntry>,
    attrs: AttrsReport,
    /// Every text of every drawing.
    texts: Vec<GrepMatch>,
    errors: Vec<FileError>,
    /// The other files of an uploaded folder that a drawing may name, by path below the folder.
    sidecars: HashMap<String, Arc<[u8]>>,
    /// The `.ctb` tables of the folder.
    plot_styles: Vec<(String, PlotStyleSpec)>,
}

impl FolderState {
    /// A folder of `files` that [`load_folder`] has yet to read.
    fn unread(label: String, uploaded: bool, files: Vec<FolderEntry>) -> Self {
        Self {
            label,
            uploaded,
            files,
            attrs: group_attr_rows(0, Vec::new(), Vec::new()),
            texts: Vec::new(),
            errors: Vec::new(),
            sidecars: HashMap::new(),
            plot_styles: Vec::new(),
        }
    }

    /// The name of the drawing this folder keeps at `path`, or `""` for one that is not its own.
    fn name_of(&self, path: &Path) -> &str {
        let host = self.files.iter().find(|file| file.path == path);
        host.map_or("", |file| &file.name)
    }

    /// Finds what the drawing `name` of this uploaded folder names as an XREF or a raster image
    /// among the files of the folder.
    fn resolver_for<'a>(
        &'a self,
        name: &'a str,
    ) -> impl FnMut(&str) -> Option<(String, Arc<[u8]>)> + 'a {
        let base_dir = name.rsplit_once('/').map_or("", |(dir, _)| dir);
        move |req: &str| {
            let drawings = self.files.iter().map(|file| file.name.as_str());
            let sidecars = self.sidecars.keys().map(String::as_str);
            let found = resolve_folder_asset(drawings, sidecars, base_dir, req)?;
            if let Some(bytes) = self.sidecars.get(found) {
                return Some((found.to_owned(), bytes.clone()));
            }
            // A drawing is named by where it is kept, as the one being read is.
            let file = self.files.iter().find(|file| file.name == found)?;
            let bytes = fs::read(&file.path).ok()?;
            Some((file.path.display().to_string(), bytes.into()))
        }
    }

    /// Read the drawing `name` that this uploaded folder keeps at `path`, with the XREFs and
    /// raster images it names among the files of the folder.
    fn load(&self, path: &Path, name: &str, input_unit: Option<Unit>) -> Result<Drawing> {
        let shown = path.display().to_string();
        let bytes = fs::read(path).map_err(|e| anyhow!("cannot read {shown}: {e}"))?;
        let mut resolve = self.resolver_for(name);
        load_drawing_bytes_with_resolver(&shown, &bytes, input_unit, &mut resolve)
    }
}

/// Where this server run keeps uploads. The directory is made by the first upload, and `Drop`
/// removes only that directory.
#[derive(Default)]
struct SessionTempDir(Mutex<Option<PathBuf>>);

impl SessionTempDir {
    /// Write `bytes` to `<session>/<subdir>/<name>`.
    fn store(&self, subdir: &str, name: &str, bytes: &[u8]) -> Result<PathBuf> {
        let mut made = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let session = match &*made {
            Some(session) => session.clone(),
            None => {
                let token = bitefoundry_serve::generate_session_token();
                let base = std::env::temp_dir();
                // Resolve macOS /var -> /private/var (and any symlinked temp root) so
                // symlink-rejecting sidecar/photo writes accept paths inside the upload session.
                let base = fs::canonicalize(&base).unwrap_or(base);
                let session = base.join(format!("cad-session-{}", &token[..16]));
                fs::create_dir(&session).context("cannot make the upload folder")?;
                made.insert(session).clone()
            }
        };
        drop(made);
        let dir = session.join(subdir);
        let keep = || format!("cannot keep the upload {name}");
        fs::create_dir_all(&dir).with_context(keep)?;
        let path = dir.join(name);
        fs::write(&path, bytes).with_context(keep)?;
        Ok(path)
    }
}

impl Drop for SessionTempDir {
    fn drop(&mut self) {
        let made = self.0.get_mut().unwrap_or_else(PoisonError::into_inner);
        if let Some(session) = made {
            let _ = fs::remove_dir_all(session);
        }
    }
}

impl Workspace {
    async fn lock_tab(&self, id: &str) -> tokio::sync::OwnedMutexGuard<()> {
        let gate = {
            let mut locks = self
                .tab_locks
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            locks.retain(|_, gate| Arc::strong_count(gate) > 1);
            locks.entry(id.to_owned()).or_default().clone()
        };
        gate.lock_owned().await
    }

    fn load(args: &ServeArgs) -> Result<Self> {
        let mut state = WorkspaceState::default();
        let scope = PathScope::new(&args.root, true)?;
        match &args.file {
            None => {}
            Some(dir) if dir.is_dir() => {
                ensure!(
                    args.diff_old.is_none(),
                    "--diff compares two drawings, but {} is a folder",
                    dir.display()
                );
                state.open_folder(local_folder(dir, args.input_unit, &scope)?);
            }
            Some(file) => {
                let old = args.diff_old.as_deref();
                let tab = load_tab(file, old, false, args.input_unit, &scope, None)?;
                state.insert(0, tab);
            }
        }
        Ok(Self {
            input_unit: args.input_unit,
            scope,
            mcp_allow_write: args.mcp_allow_write,
            agent_feed: AgentFeed::default(),
            viewer_state: RwLock::default(),
            session_tmp: SessionTempDir::default(),
            state: RwLock::new(state),
            tab_locks: Mutex::default(),
        })
    }

    /// A tool call on `/mcp` as the watching pages are told of it. This reads no drawing: a file
    /// that no tab shows is opened when a page asks `/api/agent-open`.
    fn event(&self, mut action: AgentAction) -> AgentEvent {
        let file = action.file.take();
        let file = file.as_deref();
        let tab_id = file.and_then(|file| Some(self.read().shown(file)?.id.clone()));
        let below_root = |file: &Path| {
            let relative = file.strip_prefix(self.scope.root()?).ok()?;
            Some(relative.display().to_string().replace(MAIN_SEPARATOR, "/"))
        };
        AgentEvent {
            tab_id,
            file: file.and_then(below_root),
            ..AgentEvent::unshown(action)
        }
    }

    // Hold either guard only for a few field reads or one state change: never across an `.await`,
    // a drawing load or export, or another call that takes the lock.
    fn read(&self) -> RwLockReadGuard<'_, WorkspaceState> {
        self.state.read().unwrap_or_else(PoisonError::into_inner)
    }

    fn write(&self) -> RwLockWriteGuard<'_, WorkspaceState> {
        self.state.write().unwrap_or_else(PoisonError::into_inner)
    }

    fn tab(&self, id: Option<&str>) -> Api<Arc<TabEntry>> {
        self.read().tab(id)
    }

    /// Block attributes of one tab, or the ones read with the open folder, which needs no tab.
    fn attrs(&self, scope: Scope, tab: Option<&str>) -> Api<AttrsReport> {
        if scope == Scope::Tab {
            let tab = self.tab(tab)?;
            return Ok(attrs_from_drawing(&tab.core.file_name, &tab.core.drawing));
        }
        let folder = self.read().folder.clone();
        Ok(folder.map_or_else(
            || group_attr_rows(0, Vec::new(), Vec::new()),
            |folder| folder.attrs.clone(),
        ))
    }

    /// Keep an uploaded drawing at `<session>/<content hash>/<name>`: two revisions with one name
    /// stay apart, and the same file sent again finds its markup.
    fn store_upload(&self, (sent_as, bytes): &Sent) -> Api<PathBuf> {
        let name = sanitize_name(sent_as, "drawing");
        if !is_cad_name(&name) {
            let message = format!("{name} is not a .dwg or .dxf drawing");
            return Err(ApiError::bad_request(message));
        }
        let hash = hex_encode(Sha256::digest(bytes));
        let stored = self.session_tmp.store(&hash[..16], &name, bytes);
        stored.map_err(internal)
    }

    fn upload_tab(&self, new: &Sent, old: Option<&Sent>) -> Api<TabEntry> {
        let path = self.store_upload(new)?;
        let old_path = old.map(|old| self.store_upload(old)).transpose()?;
        let old_path = old_path.as_deref();
        load_tab(&path, old_path, true, self.input_unit, &self.scope, None).map_err(bad_request)
    }

    /// Keep each drawing of an uploaded folder in a directory of its own, so that `A/plan.dwg`
    /// and `A/plan.dxf` do not share a markup sidecar or a photo folder.
    fn upload_folder(
        &self,
        label: Option<String>,
        paths: &[String],
        files: &[Bytes],
    ) -> Api<FolderState> {
        let seq = {
            let mut state = self.write();
            state.next_folder_seq += 1;
            state.next_folder_seq
        };
        let mut entries: Vec<FolderEntry> = Vec::new();
        let mut used = HashSet::new();
        let mut sidecars = HashMap::new();
        let mut plot_styles = Vec::new();
        for (raw, bytes) in paths.iter().zip(files) {
            if let Some(name) = folder_sidecar_name(raw) {
                plot_styles.extend(register_sidecar(&name, bytes));
                sidecars.insert(name, Arc::from(&bytes[..]));
            }
            let Some(name) = folder_upload_name(raw) else {
                continue;
            };
            let unique = dedup_folder_name(&name, &mut used);
            let subdir = format!("folder-{seq}/{:04}", entries.len());
            let base = unique.rsplit('/').next().unwrap_or(&unique);
            let stored = self.session_tmp.store(&subdir, base, bytes);
            entries.push(FolderEntry {
                path: stored.map_err(internal)?,
                name: unique,
            });
        }
        if entries.is_empty() {
            return Err(ApiError::bad_request("no .dwg or .dxf drawing was sent"));
        }
        let label = label.unwrap_or_else(|| format!("열린 도면 ({}개)", entries.len()));
        let mut folder = FolderState::unread(label, true, entries);
        (folder.sidecars, folder.plot_styles) = (sidecars, plot_styles);
        let unit = self.input_unit;
        Ok(load_folder(folder, |folder, path, name| {
            folder.load(path, name, unit)
        }))
    }

    /// The tab an edit or a selection is for: one drawing, in Model Space.
    fn editable(&self, target: &EditTarget) -> Api<Arc<TabEntry>> {
        let tab = self.tab(target.tab.as_deref())?;
        let checked = check_editable(&tab.core, target.layout.as_deref());
        checked.map_err(ApiError::bad_request)?;
        Ok(tab)
    }
}

impl LiveViewerBridge for Workspace {
    fn on_action(&self, mut action: AgentAction) {
        let created = action.created_model.take();
        let mut event = self.event(action);
        if let Some(model) = created {
            event.model_file = Some(model.rel_file);
            event.model_update = Some(match model.appended {
                true => ModelUpdateKind::Appended,
                false => ModelUpdateKind::Created,
            });
            event.model_triangles = Some(model.total_triangles);
            let meta = ModelMeta {
                sha256_prefix: model.sha256_prefix,
                unit: model.unit,
                parts: model.parts,
                origin_offset: model.origin_offset,
            };
            self.write().model_meta.insert(model.path, meta);
        }
        self.agent_feed.push(event);
    }

    fn viewer_state(&self) -> Value {
        let told = self.viewer_state.read();
        let told = told.unwrap_or_else(PoisonError::into_inner).clone();
        let mut state = told.unwrap_or_else(|| json!({ "active_tab": null, "tabs": [] }));
        state["connected"] = json!(self.agent_feed.is_connected());
        state
    }

    fn capture_3d(&self, action: AgentAction) -> BoxFuture<'_, McpResult<Vec<u8>>> {
        Box::pin(self.agent_feed.capture(action))
    }
}

impl WorkspaceState {
    /// The tab `id`. Without an id it is the first tab, which is how a client from before tabs asks.
    fn tab(&self, id: Option<&str>) -> Api<Arc<TabEntry>> {
        let tab = match id {
            Some(id) => self.tabs.iter().find(|tab| tab.id == id),
            None => self.tabs.first(),
        };
        tab.cloned().ok_or_else(|| match id {
            Some(id) => ApiError::not_found(format!("no tab {id}")),
            None => ApiError::not_found("no drawing is open"),
        })
    }

    fn edit_index(&self, base: &Arc<TabEntry>) -> Api<usize> {
        let at = self
            .tabs
            .iter()
            .position(|t| t.id == base.id)
            .ok_or_else(|| ApiError::not_found(format!("no tab {}", base.id)))?;
        if !Arc::ptr_eq(&self.tabs[at], base) {
            return Err(ApiError::conflict("tab changed during edit"));
        }
        Ok(at)
    }

    /// Give `tab` the next id and put it at `index`.
    fn insert(&mut self, index: usize, mut tab: TabEntry) -> String {
        self.next_id += 1;
        let id = format!("t{}", self.next_id);
        tab.id.clone_from(&id);
        tab.core.info["tab_id"] = json!(id);
        self.plot_styles.extend(tab.plot_styles.iter().cloned());
        self.tabs.insert(index, Arc::new(tab));
        id
    }

    /// Make `folder` the open folder, with its `.ctb` tables.
    fn open_folder(&mut self, folder: FolderState) {
        self.plot_styles.extend(folder.plot_styles.iter().cloned());
        self.folder = Some(Arc::new(folder));
    }

    /// The tab that shows `path` on its own, not compared with an older revision.
    fn plain_tab(&self, path: &Path) -> Option<&Arc<TabEntry>> {
        let is_plain = |tab: &&Arc<TabEntry>| tab.path == path && tab.old_path.is_none();
        self.tabs.iter().find(is_plain)
    }

    /// The tab that shows the drawing at the canonical `path`.
    fn shown(&self, path: &Path) -> Option<&Arc<TabEntry>> {
        self.tabs.iter().find(|tab| tab.canonical_path == path)
    }

    /// Where the tab is that shows the file at the canonical `path` on its own and without an
    /// edit: the one a reload of that file replaces. A tab with an edit keeps what the page drew.
    fn reloadable(&self, path: &Path) -> Option<usize> {
        let is_plain = |tab: &Arc<TabEntry>| {
            tab.canonical_path == path && tab.old_path.is_none() && tab.core.edit.is_none()
        };
        self.tabs.iter().position(is_plain)
    }

    /// Show `fresh`, the drawing as its file holds it now, in the tab at `at` under its id.
    fn reload(&mut self, at: usize, mut fresh: TabEntry) -> String {
        let id = self.tabs[at].id.clone();
        fresh.id.clone_from(&id);
        fresh.core.info["tab_id"] = json!(id);
        self.plot_styles.extend(fresh.plot_styles.iter().cloned());
        self.tabs[at] = Arc::new(fresh);
        id
    }
}

// ── Agent feed ──────────────────────────────────────────────────────────────

/// One tool call on `/mcp`, as `/api/agent-events` tells it to the page.
#[derive(Debug, Clone, Serialize)]
struct AgentEvent {
    /// From 1, in the order the calls ended.
    seq: u64,
    tool: String,
    /// The tab that shows `file`, when one does.
    tab_id: Option<String>,
    /// Below `--root`, with `/` separators.
    file: Option<String>,
    layout: Option<String>,
    bbox: Option<Aabb>,
    reload_markup: bool,
    summary: String,
    // What v0.11 added is left out when unset, so a v0.9 event reads as it did.
    #[serde(skip_serializing_if = "Option::is_none")]
    rotation: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    camera_3d: Option<Camera3d>,
    #[serde(skip_serializing_if = "Option::is_none")]
    model_file: Option<String>,
    /// The page is to send the frame of `camera_3d` to `/api/agent-capture/<seq>`.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    capture: bool,
    // What v0.19 added is left out when unset too.
    /// `cad_create_2d` wrote `file`: the page asks `/api/agent-open` to read it again.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    reload_file: bool,
    /// `cad_create_3d` wrote `model_file`: the page fetches it from `/api/agent-model`.
    #[serde(skip_serializing_if = "Option::is_none")]
    model_update: Option<ModelUpdateKind>,
    /// The triangles of `model_file` after this call, which a later one may have added to.
    #[serde(skip_serializing_if = "Option::is_none")]
    model_triangles: Option<u32>,
}

#[derive(Debug, Clone, Copy, Serialize)]
#[serde(rename_all = "lowercase")]
enum ModelUpdateKind {
    Created,
    Appended,
}

impl AgentEvent {
    /// The event of an `action` about no drawing of the server, as a 3D camera is.
    fn unshown(action: AgentAction) -> Self {
        Self {
            seq: 0,
            tool: action.tool,
            tab_id: None,
            file: None,
            layout: action.layout,
            bbox: action.bbox,
            reload_markup: action.reload_markup,
            summary: action.summary,
            rotation: action.rotation,
            camera_3d: action.camera_3d,
            model_file: action.model_file,
            capture: action.capture,
            reload_file: action.reload_file,
            model_update: None,
            model_triangles: None,
        }
    }
}

/// All of it is behind the one lock of [`AgentFeed`], so nothing here is locked in an order.
#[derive(Default)]
struct FeedState {
    /// The `seq` of the newest event, 0 before the first.
    last_seq: u64,
    closed: bool,
    events: VecDeque<AgentEvent>,
    /// The long polls of `/api/agent-events` that are waiting now.
    in_flight: usize,
    /// When a long poll last began or ended.
    last_poll: Option<Instant>,
    /// Where the frame of each capture event goes, by its `seq`, until a page sends it.
    pending_captures: HashMap<u64, oneshot::Sender<Vec<u8>>>,
}

impl FeedState {
    fn reply(&self, since: u64) -> Value {
        let events: Vec<&AgentEvent> = self.events.iter().filter(|e| e.seq > since).collect();
        json!({ "seq": self.last_seq, "events": events })
    }

    /// A page is waiting on a long poll, or was a moment ago and is about to ask again.
    fn is_connected(&self) -> bool {
        self.in_flight > 0 || self.last_poll.is_some_and(|at| at.elapsed() < VIEWER_GRACE)
    }

    /// Keep `event` under the next `seq`, which is returned.
    fn push(&mut self, mut event: AgentEvent) -> u64 {
        // Numbered under the lock, so that calls ending together stay in the order of their numbers.
        self.last_seq += 1;
        event.seq = self.last_seq;
        if self.events.len() == AGENT_FEED_CAP {
            self.events.pop_front();
        }
        self.events.push_back(event);
        self.last_seq
    }
}

/// One long poll of `/api/agent-events`, counted in [`FeedState`] from `new` until it is dropped:
/// when the poll answers, or when the page goes away and its request is dropped unanswered.
struct Polling<'a>(&'a AgentFeed);

impl<'a> Polling<'a> {
    fn new(feed: &'a AgentFeed) -> Self {
        let mut state = feed.state();
        state.in_flight += 1;
        state.last_poll = Some(Instant::now());
        Self(feed)
    }
}

impl Drop for Polling<'_> {
    fn drop(&mut self) {
        let mut state = self.0.state();
        state.in_flight -= 1;
        state.last_poll = Some(Instant::now());
    }
}

/// The latest tool calls on `/mcp`, kept in memory for the pages that follow them.
#[derive(Default)]
pub struct AgentFeed {
    state: Mutex<FeedState>,
    notify: Notify,
}

impl AgentFeed {
    fn state(&self) -> MutexGuard<'_, FeedState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn push(&self, event: AgentEvent) {
        self.state().push(event);
        self.notify.notify_waiters();
    }

    /// Whether a page is watching the feed.
    pub fn is_connected(&self) -> bool {
        self.state().is_connected()
    }

    /// Tell the watching pages of the 3D camera of `action` and wait for the PNG that one of them
    /// sends back. Fails at once when no page watches, and when none answers within
    /// `CAPTURE_WAIT` or before [`AgentFeed::close`].
    pub async fn capture(&self, action: AgentAction) -> McpResult<Vec<u8>> {
        let (sender, frame) = oneshot::channel();
        let seq = {
            let mut state = self.state();
            if state.closed || !state.is_connected() {
                let message = "no browser viewer is currently connected to cad serve";
                return Err(McpError::coded("no_viewer", message));
            }
            let seq = state.push(AgentEvent::unshown(action));
            state.pending_captures.insert(seq, sender);
            seq
        };
        self.notify.notify_waiters();
        if let Ok(Ok(png)) = tokio::time::timeout(CAPTURE_WAIT, frame).await {
            return Ok(png);
        }
        self.state().pending_captures.remove(&seq);
        let message =
            "browser viewer did not return a 3D frame within 10s (confirm a 3D tab is open)";
        Err(McpError::coded("capture_timeout", message))
    }

    /// Hand `png` to the capture that waits for the event `seq`. `false` when none does.
    pub fn resolve_capture(&self, seq: u64, png: Vec<u8>) -> bool {
        let waiting = self.state().pending_captures.remove(&seq);
        waiting.is_some_and(|sender| sender.send(png).is_ok())
    }

    /// `{ seq, events }` with the kept events after `since`: at once when there are some or the
    /// server is stopping, else as soon as one arrives, and empty after `wait`.
    pub async fn wait_since(&self, since: u64, wait: Duration) -> Value {
        // Made before the state is read, so a push or a close in between still wakes this call.
        let notified = self.notify.notified();
        let _polling = Polling::new(self);
        {
            let state = self.state();
            if state.closed || state.last_seq > since {
                return state.reply(since);
            }
        }
        let _ = tokio::time::timeout(wait, notified).await;
        self.state().reply(since)
    }

    /// Answer every waiting and later [`AgentFeed::wait_since`] at once, and fail every capture
    /// that waits for its frame: the server is stopping.
    pub fn close(&self) {
        let mut state = self.state();
        state.closed = true;
        state.pending_captures.clear();
        drop(state);
        self.notify.notify_waiters();
    }
}

/// Read a drawing, and the older revision it is compared with, into a tab that
/// [`WorkspaceState::insert`] then gives its id. An upload is known by its file name alone, so
/// the session directory shows in no error, report, or workbook.
///
/// The XREFs and raster images a drawing names are read from the uploaded `folder` it was opened
/// from, or for a drawing on disk from beside it, inside `scope`. A drawing sent on its own has
/// nothing beside it. The `.shx` fonts beside a drawing on disk are registered.
fn load_tab(
    path: &Path,
    old_path: Option<&Path>,
    uploaded: bool,
    input_unit: Option<Unit>,
    scope: &PathScope,
    folder: Option<Arc<FolderState>>,
) -> Result<TabEntry> {
    let load = |path: &Path| {
        let loaded = match (&folder, uploaded) {
            (Some(folder), _) => folder.load(path, folder.name_of(path), input_unit),
            (None, false) => load_drawing_in_scope(path, input_unit, scope),
            (None, true) => load_drawing(path, input_unit),
        };
        loaded.map_err(|e| {
            if !uploaded {
                return e;
            }
            anyhow!(format!("{e:#}").replace(&path.display().to_string(), &file_name(path)))
        })
    };
    let parsed = OnceLock::new();
    let mut disk_sha256 = None;
    let drawing = if uploaded {
        load(path)?
    } else {
        let bytes = fs::read(path).with_context(|| format!("cannot read {}", path.display()))?;
        disk_sha256 = Some(Sha256::digest(&bytes).into());
        let edit = EditSession::from_bytes(&path.to_string_lossy(), &bytes)?;
        let mut drawing = crate::load::translate_document(
            edit.doc(),
            path.to_owned(),
            input_unit,
            &mut scope_resolver(path, scope),
        );
        crate::spatial::index_drawing(&mut drawing);
        parsed.get_or_init(|| edit);
        drawing
    };
    let old = old_path.map(load).transpose()?;
    let mut tab = TabEntry {
        raw_path: std::path::absolute(path)?,
        disk_sha256,
        id: String::new(),
        path: path.to_path_buf(),
        canonical_path: fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf()),
        old_path: old_path.map(Path::to_path_buf),
        unit: input_unit,
        plot_styles: match path.parent() {
            Some(dir) if !uploaded => read_dir_sidecars(dir),
            _ => Vec::new(),
        },
        folder,
        core: build_tab_core(drawing, old, uploaded),
        parsed,
    };
    tab.core.info["savable"] = json!(tab.savable(scope));
    Ok(tab)
}

/// The drawings below `dir`. Links that lead out of it are not followed. What a drawing names
/// outside itself is read from anywhere inside `root_scope`, as it is when the drawing opens as
/// a tab.
fn local_folder(
    dir: &Path,
    input_unit: Option<Unit>,
    root_scope: &PathScope,
) -> Result<FolderState> {
    let scope = PathScope::new(dir, true)?;
    let root = scope.root().unwrap_or(dir);
    let files = collect_cad_files_in_scope(root, &scope)?;
    let entry = |path: &PathBuf| {
        let relative = path.strip_prefix(root).unwrap_or(path);
        FolderEntry {
            name: relative.display().to_string().replace(MAIN_SEPARATOR, "/"),
            path: dir.join(relative),
        }
    };
    let label = match file_name(root) {
        name if name.is_empty() => dir.display().to_string(),
        name => name,
    };
    let mut folder = FolderState::unread(label, false, files.iter().map(entry).collect());
    folder.plot_styles = read_dir_sidecars(root);
    Ok(load_folder(folder, |_, path, _| {
        load_drawing_in_scope(path, input_unit, root_scope)
    }))
}

/// Read every drawing of `folder` once with `load`, on all cores, for its attributes and its
/// texts. `load` gets the folder, and the path and the name of the drawing.
fn load_folder(
    mut folder: FolderState,
    load: impl Fn(&FolderState, &Path, &str) -> Result<Drawing> + Sync,
) -> FolderState {
    let named: Vec<(PathBuf, String)> = folder
        .files
        .iter()
        .map(|file| (file.path.clone(), file.name.clone()))
        .collect();
    let (read, errors) = map_named_cad_files(
        &named,
        |path, name| load(&folder, path, name),
        |name, drawing| {
            (
                drawing_attr_rows(name, drawing),
                collect_drawing_texts(name, drawing),
            )
        },
    );
    let (rows, texts): (Vec<_>, Vec<_>) = read.into_iter().unzip();
    let rows = rows.into_iter().flatten().collect();
    folder.attrs = group_attr_rows(folder.files.len(), rows, errors.clone());
    folder.texts = texts.into_iter().flatten().collect();
    folder.errors = errors;
    folder
}

fn workspace_json(state: &WorkspaceState) -> Value {
    let tab = |tab: &Arc<TabEntry>| {
        json!({
            "id": tab.id,
            "file": tab.core.file_name,
            "old_file": tab.core.old_file_name,
            "diff_mode": tab.core.diff.is_some(),
            "uploaded": tab.core.uploaded,
        })
    };
    let folder = |folder: &Arc<FolderState>| {
        json!({
            "label": folder.label,
            "uploaded": folder.uploaded,
            "has_attrs": !folder.attrs.sheets.is_empty(),
            "files": folder.files.iter().map(|file| &file.name).collect::<Vec<_>>(),
        })
    };
    let mut workspace = json!({
        "tabs": state.tabs.iter().map(tab).collect::<Vec<_>>(),
        "folder": state.folder.as_ref().map(folder),
    });
    add_sidecar_lists(&mut workspace, &state.plot_styles);
    if let Some(plot_style) = &state.plot_style {
        workspace["plot_style"] = json!(plot_style);
    }
    workspace
}

// ── Handlers ────────────────────────────────────────────────────────────────

type Api<T> = std::result::Result<T, ApiError>;

/// Run file or CPU work off the async threads.
async fn blocking<T: Send + 'static>(work: impl FnOnce() -> Api<T> + Send + 'static) -> Api<T> {
    tokio::task::spawn_blocking(work)
        .await
        .map_err(|e| ApiError::internal(e.to_string()))?
}

fn internal(e: anyhow::Error) -> ApiError {
    ApiError::internal(format!("{e:#}"))
}

fn bad_request(e: anyhow::Error) -> ApiError {
    ApiError::bad_request(format!("{e:#}"))
}

#[derive(Debug, Deserialize)]
struct ViewportParams {
    min_x: f64,
    min_y: f64,
    max_x: f64,
    max_y: f64,
    px_w: u32,
    px_h: u32,
}

#[derive(Debug, Deserialize)]
struct PickParams {
    x: f64,
    y: f64,
    tol: f64,
}

/// The spatial index needs finite query boxes.
fn finite_view(view: Aabb) -> Api<Aabb> {
    let sides = [view.min_x, view.min_y, view.max_x, view.max_y];
    if sides.iter().all(|v| v.is_finite()) {
        Ok(view)
    } else {
        Err(ApiError::bad_request("coordinates must be finite"))
    }
}

/// Which tab a request is about.
#[derive(Debug, Deserialize)]
struct TabParam {
    tab: Option<String>,
}

async fn get_workspace(State(ws): State<Arc<Workspace>>) -> Json<Value> {
    Json(workspace_json(&ws.read()))
}

/// A drawing as the browser sent it: its file name there, and its bytes.
type Sent = (String, Bytes);

enum Opened {
    Tab(Box<TabEntry>),
    Folder(Box<FolderState>),
}

fn form_error(e: MultipartError) -> ApiError {
    ApiError::new(e.status(), "bad_upload", e.body_text())
}

/// Open `file` as a tab, `old` and `new` as a Diff tab, or with `mode=folder` each of `files`
/// under the path given by the `paths` field sent with it.
async fn post_open(State(ws): State<Arc<Workspace>>, mut form: Multipart) -> Api<Json<Value>> {
    let mut drawings: HashMap<String, Sent> = HashMap::new();
    let mut texts: HashMap<String, String> = HashMap::new();
    let (mut paths, mut files) = (Vec::new(), Vec::new());
    while let Some(field) = form.next_field().await.map_err(form_error)? {
        let name = field.name().unwrap_or_default().to_owned();
        let sent_as = field.file_name().unwrap_or_default().to_owned();
        match name.as_str() {
            "paths" => paths.push(field.text().await.map_err(form_error)?),
            "files" => files.push(field.bytes().await.map_err(form_error)?),
            "file" | "old" | "new" => {
                let bytes = field.bytes().await.map_err(form_error)?;
                drawings.insert(name, (sent_as, bytes));
            }
            "mode" | "folder_name" => {
                texts.insert(name, field.text().await.map_err(form_error)?);
            }
            _ => {}
        }
    }
    let loader = ws.clone();
    let opened = blocking(move || {
        if texts.get("mode").is_some_and(|mode| mode == "folder") {
            let folder = loader.upload_folder(texts.remove("folder_name"), &paths, &files)?;
            return Ok(Opened::Folder(Box::new(folder)));
        }
        let old_and_new = drawings.remove("old").zip(drawings.remove("new"));
        let tab = match (drawings.remove("file"), old_and_new) {
            (Some(file), _) => loader.upload_tab(&file, None)?,
            (None, Some((old, new))) => loader.upload_tab(&new, Some(&old))?,
            (None, None) => {
                let expected = "expected file, or old and new, or mode=folder with paths and files";
                return Err(ApiError::bad_request(expected));
            }
        };
        Ok(Opened::Tab(Box::new(tab)))
    })
    .await?;
    let mut state = ws.write();
    let opened_tab = match opened {
        Opened::Tab(tab) => {
            let end = state.tabs.len();
            Some(state.insert(end, *tab))
        }
        Opened::Folder(folder) => {
            state.open_folder(*folder);
            None
        }
    };
    Ok(Json(
        json!({ "opened_tab": opened_tab, "workspace": workspace_json(&state) }),
    ))
}

async fn delete_tab(
    State(ws): State<Arc<Workspace>>,
    UrlPath(id): UrlPath<String>,
) -> Api<Json<Value>> {
    let _gate = ws.lock_tab(&id).await;
    let mut state = ws.write();
    let Some(at) = state.tabs.iter().position(|tab| tab.id == id) else {
        return Err(ApiError::not_found(format!("no tab {id}")));
    };
    state.tabs.remove(at);
    Ok(Json(json!({ "workspace": workspace_json(&state) })))
}

/// Compare the two drawings of a Diff tab the other way round, in a tab with a new id.
async fn post_swap(
    State(ws): State<Arc<Workspace>>,
    UrlPath(id): UrlPath<String>,
) -> Api<Json<Value>> {
    let _gate = ws.lock_tab(&id).await;
    let original = ws.tab(Some(&id))?;
    let Some(old_path) = original.old_path.clone() else {
        return Err(ApiError::bad_request(
            "this tab does not compare two drawings",
        ));
    };
    let loader = ws.clone();
    let swapped = blocking(move || {
        let (new, old, tab) = (old_path, &original.path, &original);
        let (uploaded, folder) = (tab.core.uploaded, tab.folder.clone());
        load_tab(&new, Some(old), uploaded, tab.unit, &loader.scope, folder).map_err(bad_request)
    })
    .await?;
    let mut state = ws.write();
    // The tab may have been closed while its drawings were compared again.
    let Some(at) = state.tabs.iter().position(|tab| tab.id == id) else {
        return Err(ApiError::not_found(format!("no tab {id}")));
    };
    state.tabs.remove(at);
    let tab_id = state.insert(at, swapped);
    Ok(Json(
        json!({ "tab_id": tab_id, "workspace": workspace_json(&state) }),
    ))
}

/// Read the drawings of a tab again as drawn in the `unit` of the JSON body (`mm`, `cm`, `m`,
/// `in`, or `ft`), and answer its new `/api/info`. The tab keeps its id, and with it its markup,
/// and it keeps its edits.
async fn post_unit(
    State(ws): State<Arc<Workspace>>,
    UrlPath(id): UrlPath<String>,
    Json(body): Json<Value>,
) -> Api<Json<Value>> {
    let _gate = ws.lock_tab(&id).await;
    let Some(unit) = body["unit"].as_str().and_then(Unit::from_cli_str) else {
        return Err(ApiError::bad_request("unit must be mm, cm, m, in, or ft"));
    };
    let original = ws.tab(Some(&id))?;
    let loader = ws.clone();
    let mut tab = blocking(move || {
        let (tab, old) = (&original, original.old_path.as_deref());
        // An edited drawing is no longer the one its file holds.
        if let Some(edit) = &tab.core.edit {
            return Ok(tab.edited(edit.clone(), Some(unit), &loader.scope));
        }
        let (uploaded, folder) = (tab.core.uploaded, tab.folder.clone());
        let mut fresh = load_tab(&tab.path, old, uploaded, Some(unit), &loader.scope, folder)
            .map_err(bad_request)?;
        fresh.raw_path.clone_from(&tab.raw_path);
        fresh.core.info["savable"] = json!(fresh.savable(&loader.scope));
        Ok(fresh)
    })
    .await?;
    let mut state = ws.write();
    // The tab may have been closed while its drawings were read again.
    let Some(at) = state.tabs.iter().position(|tab| tab.id == id) else {
        return Err(ApiError::not_found(format!("no tab {id}")));
    };
    tab.core.info["tab_id"] = json!(id);
    tab.id = id;
    let info = tab.core.info.clone();
    state.tabs[at] = Arc::new(tab);
    Ok(Json(info))
}

#[derive(Debug, Deserialize)]
struct FolderOpen {
    /// A name from `folder.files` of `/api/workspace`.
    file: String,
    /// For `/api/agent-open`: read the file again, which `cad_create_2d` wrote.
    #[serde(default)]
    reload: bool,
}

/// Open a drawing of the open folder as a tab, or name the tab that already shows it.
async fn post_folder_open(
    State(ws): State<Arc<Workspace>>,
    Json(FolderOpen { file, .. }): Json<FolderOpen>,
) -> Api<Json<Value>> {
    let (path, folder) = {
        let state = ws.read();
        let folder = state.folder.as_ref();
        let entry = folder.and_then(|folder| folder.files.iter().find(|entry| entry.name == file));
        let (Some(folder), Some(entry)) = (folder, entry) else {
            return Err(ApiError::not_found(format!("no {file} in the open folder")));
        };
        if let Some(tab) = state.plain_tab(&entry.path) {
            let reply = json!({ "tab_id": tab.id, "workspace": workspace_json(&state) });
            return Ok(Json(reply));
        }
        (entry.path.clone(), folder.clone())
    };
    let loader = ws.clone();
    let tab = blocking(move || {
        let (uploaded, unit) = (folder.uploaded, loader.input_unit);
        let folder = uploaded.then_some(folder);
        load_tab(&path, None, uploaded, unit, &loader.scope, folder).map_err(bad_request)
    })
    .await?;
    let mut state = ws.write();
    // A double click sends this twice: the request that loaded second names the first one's tab.
    let tab_id = match state.plain_tab(&tab.path) {
        Some(open) => open.id.clone(),
        None => {
            let end = state.tabs.len();
            state.insert(end, tab)
        }
    };
    Ok(Json(
        json!({ "tab_id": tab_id, "workspace": workspace_json(&state) }),
    ))
}

#[derive(Debug, Deserialize)]
struct SinceParam {
    since: Option<u64>,
}

/// The tool calls kept from `/mcp`: all of them at once, or with `since` a long poll for the
/// ones after that `seq`.
async fn get_agent_events(
    State(ws): State<Arc<Workspace>>,
    Query(SinceParam { since }): Query<SinceParam>,
) -> Json<Value> {
    let Some(since) = since else {
        return Json(ws.agent_feed.state().reply(0));
    };
    Json(ws.agent_feed.wait_since(since, AGENT_POLL).await)
}

async fn get_agent_info(State(ws): State<Arc<Workspace>>) -> Json<Value> {
    Json(json!({ "read_only": !ws.mcp_allow_write }))
}

/// What a page has open, which `cad_viewer_state` answers with.
#[derive(Debug, Deserialize)]
struct ViewerState {
    active_tab: Option<String>,
    #[serde(default)]
    tabs: Vec<Value>,
}

async fn post_agent_state(
    State(ws): State<Arc<Workspace>>,
    Json(ViewerState { active_tab, tabs }): Json<ViewerState>,
) -> StatusCode {
    let told = json!({ "active_tab": active_tab, "tabs": tabs });
    let state = ws.viewer_state.write();
    *state.unwrap_or_else(PoisonError::into_inner) = Some(told);
    StatusCode::NO_CONTENT
}

/// The PNG of the 3D frame that the capture event `seq` asked a page for.
async fn post_agent_capture(
    State(ws): State<Arc<Workspace>>,
    UrlPath(seq): UrlPath<u64>,
    headers: HeaderMap,
    png: Bytes,
) -> Api<StatusCode> {
    let is_png = headers
        .get(header::CONTENT_TYPE)
        .is_some_and(|sent| sent == "image/png");
    if !is_png || !png.starts_with(PNG_MAGIC) {
        return Err(ApiError::bad_request("a capture is sent as an image/png"));
    }
    if !ws.agent_feed.resolve_capture(seq, png.to_vec()) {
        return Err(ApiError::not_found(format!("no capture {seq} is waiting")));
    }
    Ok(StatusCode::NO_CONTENT)
}

/// Open the drawing `file` below `--root` as a tab, or name the tab that already shows it. The
/// page asks this for a drawing an agent looked at; a tool call on `/mcp` opens nothing.
///
/// With `reload` the file is read again, for a drawing `cad_create_2d` wrote: the tab that
/// shows it without an edit shows it anew under its id (`reloaded: true`), and when there is
/// none the drawing opens as a new tab, beside any tab that holds an edit of it.
async fn post_agent_open(
    State(ws): State<Arc<Workspace>>,
    Json(FolderOpen { file, reload }): Json<FolderOpen>,
) -> Api<Json<Value>> {
    let loader = ws.clone();
    let raw = ws
        .scope
        .root()
        .map_or_else(|| PathBuf::from(&file), |root| root.join(&file));
    let path = blocking(move || {
        if !is_cad_name(&file) {
            return Err(ApiError::bad_request(format!(
                "{file} is not a .dwg or .dxf drawing"
            )));
        }
        loader
            .scope
            .resolve(Path::new(&file), true)
            .map_err(|e| ApiError::forbidden(format!("{file}: {e}")))
    })
    .await?;
    let candidate = {
        let state = ws.read();
        if !reload && let Some(open) = state.shown(&path) {
            return Ok(Json(
                json!({"tab_id":open.id,"workspace":workspace_json(&state)}),
            ));
        }
        state.reloadable(&path).map(|at| state.tabs[at].id.clone())
    };
    let _gate = match &candidate {
        Some(id) => Some(ws.lock_tab(id).await),
        None => None,
    };
    let loader = ws.clone();
    let tab = blocking(move || {
        let mut tab = load_tab(&path, None, false, loader.input_unit, &loader.scope, None)
            .map_err(bad_request)?;
        tab.raw_path = raw;
        tab.core.info["savable"] = json!(tab.savable(&loader.scope));
        Ok(tab)
    })
    .await?;
    let mut state = ws.write();
    if reload {
        // Looked for under the lock the tab is replaced under, after the file was read.
        let (tab_id, reloaded) = match state
            .reloadable(&tab.canonical_path)
            .filter(|&at| Some(&state.tabs[at].id) == candidate.as_ref())
        {
            Some(at) => (state.reload(at, tab), true),
            None => {
                let end = state.tabs.len();
                (state.insert(end, tab), false)
            }
        };
        let workspace = workspace_json(&state);
        let reply = json!({ "tab_id": tab_id, "reloaded": reloaded, "workspace": workspace });
        return Ok(Json(reply));
    }
    // Two windows that follow the agent ask together: the second names the first one's tab.
    let tab_id = match state.shown(&tab.canonical_path) {
        Some(open) => open.id.clone(),
        None => {
            let end = state.tabs.len();
            state.insert(end, tab)
        }
    };
    Ok(Json(
        json!({ "tab_id": tab_id, "workspace": workspace_json(&state) }),
    ))
}

#[derive(Debug, Deserialize)]
struct ModelParam {
    /// Below `--root`.
    file: String,
}

/// The STL model `file` below `--root`, as `[u32 LE length of meta][meta][the file]` in one
/// body. `meta` is the JSON `{ unit, parts: [[name, color, triangles], ...] }` of what
/// `cad_create_3d` wrote there, and is empty once the file holds anything else.
async fn get_agent_model(
    State(ws): State<Arc<Workspace>>,
    Query(ModelParam { file }): Query<ModelParam>,
) -> Api<Response> {
    let body = blocking(move || {
        let path = ws.scope.resolve(Path::new(&file), true);
        let path = path.map_err(|e| ApiError::forbidden(format!("{file}: {e}")))?;
        let is_stl = path
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("stl"));
        if !is_stl {
            return Err(ApiError::bad_request(format!(
                "{file} is not an .stl model"
            )));
        }
        let stl = fs::read(&path).map_err(|e| match e.kind() {
            ErrorKind::NotFound => ApiError::not_found(format!("no model {file}")),
            _ => ApiError::internal(format!("cannot read {file}: {e}")),
        })?;
        let sha256 = hex_encode(Sha256::digest(&stl));
        let meta = {
            let state = ws.read();
            let meta = state.model_meta.get(&path);
            let meta = meta.filter(|meta| sha256.starts_with(&meta.sha256_prefix));
            meta.map(|meta| {
                let part = |part: &PartSlice| json!([part.name, part.color, part.triangles]);
                let parts: Vec<Value> = meta.parts.iter().map(part).collect();
                let mut prefix = json!({ "unit": meta.unit, "parts": parts });
                if let Some(offset) = meta.origin_offset {
                    prefix["origin_offset"] = json!(offset);
                }
                prefix.to_string()
            })
        };
        let meta = meta.unwrap_or_default();
        let length = u32::try_from(meta.len()).map_err(|e| ApiError::internal(e.to_string()))?;
        let mut body = Vec::with_capacity(4 + meta.len() + stl.len());
        body.extend(length.to_le_bytes());
        body.extend(meta.bytes());
        body.extend(stl);
        Ok(body)
    })
    .await?;
    Ok(([(header::CONTENT_TYPE, "application/octet-stream")], body).into_response())
}

async fn get_mesh(State(ws): State<Arc<Workspace>>, Query(q): Query<TabParam>) -> Api<Bytes> {
    let tab = ws.tab(q.tab.as_deref())?;
    blocking(move || {
        tab.core
            .mesh_envelope()
            .map(Bytes::from)
            .map_err(bad_request)
    })
    .await
}

fn request_text(body: &[u8]) -> Api<&str> {
    std::str::from_utf8(body).map_err(|e| ApiError::bad_request(e.to_string()))
}

async fn post_extrude(
    State(ws): State<Arc<Workspace>>,
    Query(q): Query<TabParam>,
    body: Bytes,
) -> Api<Bytes> {
    let opts = parse_extrude_options(request_text(&body)?).map_err(bad_request)?;
    let tab = ws.tab(q.tab.as_deref())?;
    blocking(move || {
        let result = extrude_tab_to_mesh3d(&tab.core, &opts).map_err(bad_request)?;
        result.to_http_envelope().map(Bytes::from).map_err(internal)
    })
    .await
}

#[derive(Deserialize)]
struct LintQuery {
    tab: Option<String>,
    #[serde(default)]
    profile: crate::lint::LintProfile,
}

async fn get_lint(
    State(ws): State<Arc<Workspace>>,
    Query(q): Query<LintQuery>,
) -> Api<Json<Value>> {
    let tab = ws.tab(q.tab.as_deref())?;
    blocking(move || Ok(Json(tab.core.lint_profile(q.profile).info_json()))).await
}

async fn post_script(
    State(ws): State<Arc<Workspace>>,
    Query(target): Query<EditTarget>,
    Json(body): Json<ScriptRequest>,
) -> Api<Json<Value>> {
    let ((report, edit), tab) = edit_tab(ws, target, move |session, _| {
        crate::script::run_script(session, &body.script)
    })
    .await?;
    Ok(Json(
        json!({"info":tab.core.info,"report":report,"edit":edit}),
    ))
}

fn open_generated(ws: &Workspace, generated: GeneratedTab) -> Api<Json<Value>> {
    let GeneratedTab {
        core,
        bytes,
        mut response,
    } = generated;
    let path = ws.store_upload(&(core.file_name.clone(), bytes.into()))?;
    let tab = TabEntry {
        id: String::new(),
        canonical_path: fs::canonicalize(&path).map_err(|e| internal(e.into()))?,
        raw_path: path.clone(),
        path,
        disk_sha256: None,
        unit: Some(core.drawing.unit),
        old_path: None,
        folder: None,
        plot_styles: Vec::new(),
        parsed: OnceLock::new(),
        core,
    };
    let mut state = ws.write();
    let at = state.tabs.len();
    response["tab_id"] = json!(state.insert(at, tab));
    response["info"] = state.tabs[at].core.info.clone();
    response["workspace"] = workspace_json(&state);
    Ok(Json(response))
}

async fn post_revclouds(
    State(ws): State<Arc<Workspace>>,
    Query(q): Query<TabParam>,
    body: Option<Json<crate::revcloud::DiffRevcloudOptions>>,
) -> Api<Json<Value>> {
    let opts = body.map(|b| b.0).unwrap_or_default();
    let tab = ws.tab(q.tab.as_deref())?;
    blocking(move || {
        let session = tab.session().map_err(bad_request)?;
        open_generated(
            &ws,
            GeneratedTab::revclouds(&tab.core, session, &opts).map_err(bad_request)?,
        )
    })
    .await
}

async fn post_import_pdf(
    State(ws): State<Arc<Workspace>>,
    Query(target): Query<EditTarget>,
    mut form: Multipart,
) -> Api<Json<Value>> {
    let mut file = None;
    let mut opts = crate::pdf_import::PdfImportOptions::default();
    while let Some(field) = form.next_field().await.map_err(form_error)? {
        match field.name() {
            Some("file") => {
                file = Some((
                    field.file_name().unwrap_or("drawing.pdf").to_owned(),
                    field.bytes().await.map_err(form_error)?,
                ))
            }
            Some("options") => {
                opts = serde_json::from_slice(&field.bytes().await.map_err(form_error)?)
                    .map_err(|e| ApiError::bad_request(e.to_string()))?
            }
            _ => {}
        }
    }
    let (name, bytes) = file.ok_or_else(|| ApiError::bad_request("expected the field: file"))?;
    if target.tab.is_none() {
        return blocking(move || {
            open_generated(
                &ws,
                GeneratedTab::pdf(&name, &bytes, &opts).map_err(bad_request)?,
            )
        })
        .await;
    }
    let ((summary, edit), tab) = edit_tab(ws.clone(), target, move |session, unit| {
        crate::pdf_import::import_pdf_into_session(session, unit, &bytes, &opts)
    })
    .await?;
    Ok(Json(
        json!({"workspace":workspace_json(&ws.read()),"tab_id":tab.id,"info":tab.core.info,"summary":summary,"edit":edit}),
    ))
}

async fn get_info(
    State(ws): State<Arc<Workspace>>,
    Query(TabParam { tab }): Query<TabParam>,
) -> Api<Json<Value>> {
    let tab = ws.tab(tab.as_deref())?;
    let mut info = tab.core.info.clone();
    info["savable"] = json!(tab.savable(&ws.scope));
    Ok(Json(info))
}

#[derive(Debug, Deserialize)]
struct TableParams {
    table: usize,
    offset: Option<usize>,
    limit: Option<usize>,
}

/// The rows of one table of a tab, paged as `cad_tables` pages them.
async fn get_table(
    State(ws): State<Arc<Workspace>>,
    Query(TabParam { tab }): Query<TabParam>,
    Query(page): Query<TableParams>,
) -> Api<Json<Value>> {
    let tab = ws.tab(tab.as_deref())?;
    let (offset, limit) = (
        page.offset.unwrap_or(0),
        page.limit.unwrap_or(TABLE_PAGE_ROWS),
    );
    let page = table_page_json(&tab.core.tables, page.table, offset, limit);
    page.map(Json).map_err(ApiError::bad_request)
}

async fn get_viewport(
    State(ws): State<Arc<Workspace>>,
    Query(TabParam { tab }): Query<TabParam>,
    Query(params): Query<ViewportParams>,
    Query(shown): Query<Visibility>,
) -> Api<Response> {
    let tab = ws.tab(tab.as_deref())?;
    let view = finite_view(Aabb::new(
        params.min_x,
        params.min_y,
        params.max_x,
        params.max_y,
    ))?;
    let (px_w, px_h) = (params.px_w, params.px_h);
    let plot_style = resolve_plot_style(shown.plot_style.as_deref(), &ws.read().plot_styles);
    let plot_style = plot_style.map_err(ApiError::bad_request)?;
    let pack = move || {
        let layout = resolve_layout(&tab.core.drawing, shown.layout.as_deref());
        let layout = layout.map_err(ApiError::bad_request)?;
        let (core, plot) = (&tab.core, &plot_style);
        Ok(viewport_cadv(
            core, view, px_w, px_h, &shown, OVERSCAN, layout, plot,
        ))
    };
    let bytes = blocking(pack).await?;
    Ok(([(header::CONTENT_TYPE, "application/octet-stream")], bytes).into_response())
}

async fn get_pick(
    State(ws): State<Arc<Workspace>>,
    Query(TabParam { tab }): Query<TabParam>,
    Query(params): Query<PickParams>,
    Query(shown): Query<Visibility>,
) -> Api<Json<Value>> {
    let tab = ws.tab(tab.as_deref())?;
    let at = Point::new(params.x, params.y);
    let near = finite_view(Aabb::from_point(at).expand(params.tol))?;
    let pick = move || {
        let layout = resolve_layout(&tab.core.drawing, shown.layout.as_deref());
        let layout = layout.map_err(ApiError::bad_request)?;
        Ok(pick_entity(&tab.core, at, params.tol, near, &shown, layout))
    };
    let hit = blocking(pick).await?;
    Ok(Json(json!({ "hit": hit })))
}

// ── Editing ─────────────────────────────────────────────────────────────────

/// The tab an edit or a selection is for, and the layout the page shows of it.
#[derive(Debug, Deserialize)]
struct EditTarget {
    tab: Option<String>,
    layout: Option<String>,
}

/// Run `step` on the edit session of a tab and show its document in the tab from then on. The
/// tab keeps its id, its unit, and what it names in its folder or beside it.
async fn edit_tab<T: Send + 'static>(
    ws: Arc<Workspace>,
    target: EditTarget,
    step: impl FnOnce(&mut EditSession, Unit) -> Result<T> + Send + 'static,
) -> Api<(T, Arc<TabEntry>)> {
    let id = ws.tab(target.tab.as_deref())?.id.clone();
    let _gate = ws.lock_tab(&id).await;
    let original = ws.tab(Some(&id))?;
    check_editable(&original.core, target.layout.as_deref()).map_err(ApiError::bad_request)?;
    let loader = ws.clone();
    let expected = Arc::clone(&original);
    let (tab, summary) = blocking(move || {
        let mut edit = original.session().map_err(bad_request)?;
        let before = edit.current_rev_id();
        let summary = step(&mut edit, original.core.drawing.unit).map_err(bad_request)?;
        let tab = if edit.current_rev_id() == before {
            original
        } else {
            Arc::new(original.edited(edit, original.unit, &loader.scope))
        };
        Ok((tab, summary))
    })
    .await?;
    let mut state = ws.write();
    let at = state.edit_index(&expected)?;
    state.tabs[at] = tab.clone();
    Ok((summary, tab))
}

/// Apply the `ops` of the JSON body to the Model Space of a tab as one undo step, or none of them.
/// Its `visible_layers` are the layers the page shows, for a trim or an extend that names no edges.
async fn post_edit(
    State(ws): State<Arc<Workspace>>,
    Query(target): Query<EditTarget>,
    Json(body): Json<EditBody>,
) -> Api<Json<EditSummary>> {
    let mut target = target;
    if body.allows_paper() {
        target.layout = None;
    }
    edit_tab(ws, target, move |edit, _| body.apply(edit))
        .await
        .map(|(summary, _)| Json(summary))
}

async fn post_edit_undo(
    State(ws): State<Arc<Workspace>>,
    Query(target): Query<EditTarget>,
) -> Api<Json<EditSummary>> {
    edit_tab(ws, target, |e, _| e.undo())
        .await
        .map(|(summary, _)| Json(summary))
}

async fn post_edit_redo(
    State(ws): State<Arc<Workspace>>,
    Query(target): Query<EditTarget>,
) -> Api<Json<EditSummary>> {
    edit_tab(ws, target, |e, _| e.redo())
        .await
        .map(|(summary, _)| Json(summary))
}

/// The object snap of a cursor in Model Space, or `null`.
async fn get_snap(
    State(ws): State<Arc<Workspace>>,
    Query(TabParam { tab }): Query<TabParam>,
    Query(params): Query<SnapParams>,
) -> Api<Json<Value>> {
    let tab = ws.tab(tab.as_deref())?;
    let snap = move || snap_json(&tab.core.drawing, &params).map_err(ApiError::bad_request);
    Ok(Json(blocking(snap).await?))
}

/// The top-level entities a selection box takes, with their grips. A tab need not be edited yet.
async fn get_select_box(
    State(ws): State<Arc<Workspace>>,
    Query(target): Query<EditTarget>,
    Query(params): Query<BoxParams>,
) -> Api<Json<Value>> {
    let tab = ws.editable(&target)?;
    let select = move || {
        let edit = tab.session().map_err(bad_request)?;
        select_box_json(&tab.core.drawing, &edit, &params).map_err(ApiError::bad_request)
    };
    Ok(Json(blocking(select).await?))
}

#[derive(Debug, Deserialize)]
struct HandleParam {
    handle: String,
}

/// The grips of one top-level entity. A tab need not be edited yet.
async fn get_grips(
    State(ws): State<Arc<Workspace>>,
    Query(target): Query<EditTarget>,
    Query(HandleParam { handle }): Query<HandleParam>,
) -> Api<Json<Value>> {
    let tab = ws.editable(&target)?;
    let grips = move || {
        let edit = tab.session().map_err(bad_request)?;
        grips_json(&edit, &handle).map_err(ApiError::bad_request)
    };
    Ok(Json(blocking(grips).await?))
}

/// The entities of Model Space that the query keeps, a page at a time.
async fn get_query(
    State(ws): State<Arc<Workspace>>,
    Query(TabParam { tab }): Query<TabParam>,
    Query(filter): Query<EntityQuery>,
) -> Api<Json<Value>> {
    let tab = ws.tab(tab.as_deref())?;
    let query = move || Ok(query_entities(&tab.core.drawing, &filter));
    Ok(Json(blocking(query).await?))
}

#[derive(Debug, Deserialize)]
struct AttrsParams {
    #[serde(default)]
    scope: Scope,
    tab: Option<String>,
}

async fn get_attrs(
    State(ws): State<Arc<Workspace>>,
    Query(AttrsParams { scope, tab }): Query<AttrsParams>,
) -> Api<Json<AttrsReport>> {
    Ok(Json(ws.attrs(scope, tab.as_deref())?))
}

#[derive(Debug, Deserialize)]
struct GrepParams {
    #[serde(default)]
    q: String,
    #[serde(default)]
    scope: Scope,
    tab: Option<String>,
}

/// Texts containing `q`, whatever their letter case, in one tab or in the open folder.
async fn get_grep(
    State(ws): State<Arc<Workspace>>,
    Query(GrepParams { q, scope, tab }): Query<GrepParams>,
) -> Api<Json<GrepReport>> {
    if q.is_empty() {
        return Err(ApiError::bad_request("the text to search for is empty"));
    }
    if scope == Scope::Tab {
        let tab = ws.tab(tab.as_deref())?;
        let search = move || {
            let core = &tab.core;
            Ok(grep_drawing(&core.file_name, &core.drawing, &q))
        };
        return Ok(Json(blocking(search).await?));
    }
    let folder = ws.read().folder.clone();
    let folder = folder.as_deref();
    let needle = q.to_lowercase();
    let texts = folder.into_iter().flat_map(|folder| &folder.texts);
    let matches = texts.filter(|m| m.text.to_lowercase().contains(&needle));
    Ok(Json(GrepReport {
        matches: matches.cloned().collect(),
        files_scanned: folder.map_or(0, |folder| folder.files.len()),
        errors: folder.map_or_else(Vec::new, |folder| folder.errors.clone()),
        query: q,
    }))
}

/// A sidecar that belongs to another drawing is `409 Conflict`; any other failure is `other`.
fn markup_error(e: anyhow::Error, other: fn(anyhow::Error) -> ApiError) -> ApiError {
    match e.downcast_ref::<OwnershipError>() {
        Some(not_owner) => ApiError::conflict(not_owner.to_string()),
        None => other(e),
    }
}

async fn get_markup(
    State(ws): State<Arc<Workspace>>,
    Query(TabParam { tab }): Query<TabParam>,
) -> Api<Json<Value>> {
    let tab = ws.tab(tab.as_deref())?;
    let load = move || {
        let loaded = load_markup(&tab.path, tab.core.drawing.unit);
        loaded.map_err(|e| markup_error(e, internal))
    };
    let loaded = blocking(load).await?;
    Ok(Json(json!({ "etag": loaded.etag, "file": loaded.file })))
}

async fn put_markup(
    State(ws): State<Arc<Workspace>>,
    Query(TabParam { tab }): Query<TabParam>,
    headers: HeaderMap,
    Json(markup): Json<MarkupFile>,
) -> Api<Response> {
    let tab = ws.tab(tab.as_deref())?;
    let condition = save_condition(&headers)?;
    let saved = blocking(move || {
        for photo in markup.defects.iter().filter_map(|d| d.photo_path.as_ref()) {
            resolve_photo_path(&tab.path, photo).map_err(bad_request)?;
        }
        Ok(save_markup(&tab.path, &markup, condition))
    })
    .await?;
    match saved {
        Ok(etag) => {
            let header = [(header::ETAG, format!("\"{etag}\""))];
            Ok((header, Json(json!({ "etag": etag }))).into_response())
        }
        Err(SaveError::Other(message)) => Err(ApiError::internal(message)),
        Err(SaveError::NotOwner(not_owner)) => Err(ApiError::conflict(not_owner.to_string())),
        Err(SaveError::Conflict { expected, actual }) => {
            let error = "markup changed on disk; reload before saving";
            let body = json!({ "error": error, "expected": expected, "actual": actual });
            Ok((StatusCode::PRECONDITION_FAILED, Json(body)).into_response())
        }
    }
}

fn save_condition(headers: &HeaderMap) -> Api<SaveCondition> {
    let value = |name| {
        headers
            .get(name)
            .and_then(|v| v.to_str().ok())
            .map(str::trim)
    };
    if let Some(etag) = value(header::IF_MATCH) {
        Ok(SaveCondition::IfMatch(etag.trim_matches('"').to_string()))
    } else if value(header::IF_NONE_MATCH) == Some("*") {
        Ok(SaveCondition::IfNoneMatch)
    } else {
        Err(ApiError::bad_request(
            "send If-Match: <etag> to update the markup, or If-None-Match: * to create it",
        ))
    }
}

async fn post_photo(
    State(ws): State<Arc<Workspace>>,
    Query(TabParam { tab }): Query<TabParam>,
    mut form: Multipart,
) -> Api<Json<Value>> {
    let tab = ws.tab(tab.as_deref())?;
    let (mut defect_id, mut photo) = (None, None);
    while let Some(field) = form.next_field().await.map_err(form_error)? {
        match field.name() {
            Some("defect_id") => defect_id = Some(field.text().await.map_err(form_error)?),
            Some("file") => photo = Some(field.bytes().await.map_err(form_error)?),
            _ => {}
        }
    }
    let (Some(defect_id), Some(photo)): (Option<String>, Option<Bytes>) = (defect_id, photo) else {
        return Err(ApiError::bad_request("expected fields: defect_id, file"));
    };
    let store = move || {
        let stored = store_field_photo(&tab.path, &defect_id, &photo);
        stored.map_err(|e| markup_error(e, bad_request))
    };
    Ok(Json(json!({ "photo_path": blocking(store).await? })))
}

async fn get_photo(
    State(ws): State<Arc<Workspace>>,
    Query(TabParam { tab }): Query<TabParam>,
    UrlPath(name): UrlPath<String>,
) -> Api<Response> {
    let tab = ws.tab(tab.as_deref())?;
    let bytes = blocking(move || {
        let relative = format!("{}/{name}", file_name(&photos_dir_for(&tab.path)));
        let path = resolve_photo_path(&tab.path, &relative).map_err(bad_request)?;
        fs::read(path).map_err(|e| match e.kind() {
            ErrorKind::NotFound => ApiError::not_found(format!("no photo {name}")),
            _ => ApiError::internal(format!("cannot read photo {name}: {e}")),
        })
    })
    .await?;
    Ok(([(header::CONTENT_TYPE, "image/jpeg")], bytes).into_response())
}

// Coordination reads both tabs from one workspace revision.
struct CoordSnapshot {
    base: Arc<TabEntry>,
    overlay: Option<Arc<TabEntry>>,
}

impl CoordSnapshot {
    fn read(ws: &Workspace, tab: Option<&str>, overlay: Option<&str>) -> Api<Self> {
        let state = ws.read();
        Ok(Self {
            base: state.tab(tab)?,
            overlay: overlay.map(|id| state.tab(Some(id))).transpose()?,
        })
    }

    fn overlay(&self) -> Option<&TabCore> {
        self.overlay.as_ref().map(|t| &t.core)
    }
}

#[derive(Deserialize)]
struct CoordQuery {
    tab: Option<String>,
    overlay_tab: Option<String>,
    #[serde(default)]
    lang: ReportLang,
    paged: Option<u8>,
    #[serde(default)]
    offset: usize,
    limit: Option<usize>,
    max_bytes: Option<usize>,
}

impl CoordQuery {
    fn response<T: Serialize>(
        &self,
        full: impl Serialize,
        page: impl FnOnce(usize) -> T,
    ) -> Api<Response> {
        if self.paged != Some(1) {
            return Ok(Json(full).into_response());
        }
        let max = self.max_bytes.unwrap_or(18_000);
        let text = coord_page_json(&page(max), max).map_err(bad_request)?;
        Ok(([(header::CONTENT_TYPE, "application/json")], text).into_response())
    }
}

async fn get_coord_layers(
    State(ws): State<Arc<Workspace>>,
    Query(q): Query<CoordQuery>,
) -> Api<Response> {
    let snap = CoordSnapshot::read(&ws, q.tab.as_deref(), q.overlay_tab.as_deref())?;
    blocking(move || {
        let layers = coord_layers_for_tabs(&snap.base.core, snap.overlay()).map_err(bad_request)?;
        q.response(&layers, |max| {
            coord::page_coord_layers(&layers.base, &layers.overlay, q.offset, q.limit, max)
        })
    })
    .await
}

fn coord_report(
    ws: &Workspace,
    tab: Option<&str>,
    body: &[u8],
    lang: ReportLang,
) -> Api<coord::CoordReport> {
    let raw = std::str::from_utf8(body).map_err(|e| ApiError::bad_request(e.to_string()))?;
    let req = parse_coord_run_request(raw).map_err(bad_request)?;
    let snap = CoordSnapshot::read(ws, tab, req.overlay_tab.as_deref())?;
    coord_tabs(&snap.base.core, snap.overlay(), &req.options, lang).map_err(bad_request)
}

async fn post_coord(
    State(ws): State<Arc<Workspace>>,
    Query(q): Query<CoordQuery>,
    body: Bytes,
) -> Api<Response> {
    blocking(move || {
        let report = coord_report(&ws, q.tab.as_deref(), &body, q.lang)?;
        q.response(&report, |max| {
            coord::page_coord_run(&report, q.offset, q.limit, max)
        })
    })
    .await
}

#[derive(Deserialize)]
struct CoordRevcloudTarget {
    tab: Option<String>,
    layout: Option<String>,
    #[serde(default)]
    lang: ReportLang,
}

async fn post_coord_revclouds(
    State(ws): State<Arc<Workspace>>,
    Query(target): Query<CoordRevcloudTarget>,
    body: String,
) -> Api<Json<Value>> {
    let req = parse_coord_revcloud_request(&body).map_err(bad_request)?;
    let id = ws.tab(target.tab.as_deref())?.id.clone();
    let _gate = ws.lock_tab(&id).await;
    let snap = CoordSnapshot::read(&ws, Some(&id), req.overlay_tab.as_deref())?;
    check_editable(&snap.base.core, target.layout.as_deref()).map_err(ApiError::bad_request)?;
    let noop = || Json(json!({"applied":0, "edit":null, "info":snap.base.core.info}));
    if req.selected.is_empty() {
        return Ok(noop());
    }
    let loader = ws.clone();
    let base = snap.base.clone();
    let overlay = snap.overlay.clone();
    let result = blocking(move || {
        let (_, ops) = coord_revcloud_ops_for_tabs(
            &base.core,
            overlay.as_ref().map(|t| &t.core),
            &req,
            target.lang,
        )
        .map_err(|e| match e {
            RevcloudError::BadRequest(msg) => ApiError::bad_request(msg),
            RevcloudError::Conflict(msg) => ApiError::conflict(msg),
        })?;
        if ops.is_empty() {
            return Ok(None);
        }
        let mut edit = base.session().map_err(bad_request)?;
        let summary = edit.apply_batch(&ops).map_err(bad_request)?;
        Ok(Some((
            Arc::new(base.edited(edit, base.unit, &loader.scope)),
            summary,
            ops.len(),
        )))
    })
    .await?;
    let Some((tab, summary, applied)) = result else {
        return Ok(noop());
    };
    {
        let mut state = ws.write();
        let at = state.edit_index(&snap.base)?;
        if let Some(overlay) = &snap.overlay {
            state
                .edit_index(overlay)
                .map_err(|_| ApiError::conflict("overlay changed or closed during edit"))?;
        }
        state.tabs[at] = tab.clone();
    }
    Ok(Json(
        json!({"applied":applied, "edit":summary, "info":tab.core.info}),
    ))
}

// ── Exports ─────────────────────────────────────────────────────────────────

#[derive(Debug, Deserialize)]
struct ExportParams {
    profile: Option<crate::lint::LintProfile>,
    kind: ExportKind,
    #[serde(default)]
    scope: Scope,
    tab: Option<String>,
    #[serde(default)]
    lang: ReportLang,
    /// The Paper Space layout a `drawing_pdf` prints; other kinds do not read it.
    layout: Option<String>,
    /// The plot style of the PDFs of the drawing, as `/api/viewport` reads it. The JSON field
    /// `plot_style` of the body says the same.
    plot_style: Option<String>,
}

async fn post_export(
    State(ws): State<Arc<Workspace>>,
    Query(mut params): Query<ExportParams>,
    body: Bytes,
) -> Api<Response> {
    if params.kind == ExportKind::CoordXlsx {
        let bytes = blocking(move || {
            let report = coord_report(&ws, params.tab.as_deref(), &body, params.lang)?;
            coord::coord_xlsx_bytes_with_lang(&report).map_err(internal)
        })
        .await?;
        let (extension, content_type) = params.kind.file_type();
        return Ok(download_response(
            bytes,
            "coord-checklist",
            extension,
            content_type,
            None,
        ));
    }
    params.layout = (params.layout).filter(|_| params.kind == ExportKind::DrawingPdf);
    let body: Option<Value> = serde_json::from_slice(&body).ok();
    if let Some(profile) = body.as_ref().and_then(|b| b.get("profile")) {
        params.profile = serde_json::from_value(profile.clone())
            .map_err(|e| ApiError::bad_request(e.to_string()))?;
    }
    let field = body.and_then(|body| Some(body["plot_style"].as_str()?.to_owned()));
    params.plot_style = field.or(params.plot_style);
    export(&ws, params, "cad-export").await
}

#[derive(Debug, Deserialize)]
struct NameParam {
    name: Option<String>,
}

/// The file an upload was sent as: the `file` field of a form, or the body, which `?name=` names.
async fn sent_file(name: Option<String>, request: Request) -> Api<Sent> {
    let content_type = request.headers().get(header::CONTENT_TYPE);
    let is_form = content_type
        .and_then(|sent| sent.to_str().ok())
        .is_some_and(|sent| sent.starts_with("multipart/form-data"));
    if !is_form {
        let body = Bytes::from_request(request, &()).await;
        let body = body.map_err(|e| ApiError::bad_request(e.to_string()))?;
        return Ok((name.unwrap_or_default(), body));
    }
    let form = Multipart::from_request(request, &()).await;
    let mut form = form.map_err(|e| ApiError::bad_request(e.to_string()))?;
    while let Some(field) = form.next_field().await.map_err(form_error)? {
        if field.name() == Some("file") {
            let sent_as = field.file_name().unwrap_or_default().to_owned();
            let bytes = field.bytes().await.map_err(form_error)?;
            return Ok((name.unwrap_or(sent_as), bytes));
        }
    }
    Err(ApiError::bad_request("expected the field: file"))
}

fn plot_style_names(state: &WorkspaceState) -> Vec<&String> {
    let mut names: Vec<&String> = state.plot_styles.keys().collect();
    names.sort_unstable();
    names
}

async fn get_plot_styles(State(ws): State<Arc<Workspace>>) -> Json<Value> {
    Json(json!({ "plot_styles": plot_style_names(&ws.read()) }))
}

/// Keep a `.ctb` or `.stb` table under its file name, which `plot_style` then names in `/api/viewport`
/// and `/api/export`.
async fn post_plot_style(
    State(ws): State<Arc<Workspace>>,
    Query(NameParam { name }): Query<NameParam>,
    request: Request,
) -> Api<Json<Value>> {
    let (name, bytes) = sent_file(name, request).await?;
    let name = sanitize_name(&name, "plot.ctb");
    let table = load_plot_style_bytes(&name, &bytes).map_err(bad_request)?;
    let mut state = ws.write();
    state.plot_styles.insert(name.clone(), table);
    Ok(Json(
        json!({ "name": name, "plot_styles": plot_style_names(&state) }),
    ))
}

/// Register an SHX font under its file name, for the text styles that name it.
async fn post_shx_font(
    Query(NameParam { name }): Query<NameParam>,
    request: Request,
) -> Api<Json<Value>> {
    let (name, bytes) = sent_file(name, request).await?;
    let name = shx::register_shx_bytes(&name, &bytes).map_err(ApiError::bad_request)?;
    Ok(Json(
        json!({ "name": name, "shx_fonts": shx::registered_shx_names() }),
    ))
}

/// The PNG or JPEG file of the raster image `id` of a tab, as `images` of `/api/info` numbers it.
async fn get_image(
    State(ws): State<Arc<Workspace>>,
    UrlPath((tab, id)): UrlPath<(String, usize)>,
) -> Api<Response> {
    let tab = ws.tab(Some(&tab))?;
    let Some(image) = tab.core.drawing.images.get(id) else {
        return Err(ApiError::not_found(format!("no image {id}")));
    };
    Ok(([(header::CONTENT_TYPE, image.mime)], image.bytes.to_vec()).into_response())
}

#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(rename_all = "lowercase")]
enum ReportFormat {
    Docx,
    Pdf,
}

#[derive(Debug, Deserialize)]
struct ReportParams {
    format: ReportFormat,
    #[serde(default)]
    lang: ReportLang,
}

async fn post_report(
    State(ws): State<Arc<Workspace>>,
    Query(TabParam { tab }): Query<TabParam>,
    Query(ReportParams { format, lang }): Query<ReportParams>,
) -> Api<Response> {
    let kind = match format {
        ReportFormat::Docx => ExportKind::ReportDocx,
        ReportFormat::Pdf => ExportKind::ReportPdf,
    };
    let params = ExportParams {
        profile: None,
        kind,
        scope: Scope::Tab,
        tab,
        lang,
        layout: None,
        plot_style: None,
    };
    export(&ws, params, "inspection-report").await
}

/// What an export prints: a tab, or the attributes of the open folder, which need no tab.
enum Exported {
    Tab(Arc<TabEntry>),
    FolderAttrs(AttrsReport),
}

/// The download is named `<download>.<extension>` in plain ASCII, which every header accepts; the
/// browser names the saved file after the drawing.
async fn export(ws: &Workspace, params: ExportParams, download: &str) -> Api<Response> {
    let ExportParams {
        profile,
        kind,
        scope,
        tab,
        lang,
        layout,
        plot_style,
    } = params;
    let exported = if kind == ExportKind::AttrsXlsx && scope == Scope::Folder {
        Exported::FolderAttrs(ws.attrs(scope, None)?)
    } else {
        Exported::Tab(ws.tab(tab.as_deref())?)
    };
    let plot_style = resolve_plot_style(plot_style.as_deref(), &ws.read().plot_styles);
    let plot_style = plot_style.map_err(ApiError::bad_request)?;
    let (extension, content_type) = kind.file_type();
    let rev = match &exported {
        Exported::Tab(t) if matches!(kind, ExportKind::ModifiedDwg | ExportKind::ModifiedDxf) => {
            t.core.edit.as_ref().map(EditSession::current_rev_id)
        }
        _ => None,
    };
    let (bytes, dwg_diagnostics) = blocking(move || match &exported {
        Exported::FolderAttrs(report) => {
            let bytes = attrs_xlsx_bytes_with_lang(report, lang).map_err(internal)?;
            Ok((bytes, None))
        }
        Exported::Tab(tab) => {
            let markup = || Ok(load_markup(&tab.path, tab.core.drawing.unit)?.file);
            let photo = |photo: &str| Ok(fs::read(resolve_photo_path(&tab.path, photo)?)?);
            let report = ReportOptions {
                lang,
                ..ReportOptions::default()
            };
            let layout = resolve_layout(&tab.core.drawing, layout.as_deref());
            let layout = layout.map_err(ApiError::bad_request)?;
            let core = &tab.core;
            let bytes = if kind == ExportKind::ModifiedDwg {
                modified_dwg_bytes(core).map(|(bytes, warned)| (bytes, Some(warned)))
            } else {
                let bytes = export_tab_bytes(
                    kind,
                    profile,
                    core,
                    layout,
                    &report,
                    &plot_style,
                    markup,
                    photo,
                );
                bytes.map(|bytes| (bytes, None))
            };
            bytes.map_err(|e| match e {
                ExportError::BadRequest(message) => ApiError::bad_request(message),
                ExportError::Conflict(message) => ApiError::conflict(message),
                ExportError::Internal(message) => ApiError::internal(message),
            })
        }
    })
    .await?;
    let mut response = download_response(bytes, download, extension, content_type, dwg_diagnostics);
    if let Some(rev) = rev {
        response
            .headers_mut()
            .insert("x-cad-edit-rev", HeaderValue::from(rev));
    }
    Ok(response)
}

fn download_response(
    bytes: Vec<u8>,
    download: &str,
    extension: &str,
    content_type: &str,
    dwg_diagnostics: Option<usize>,
) -> Response {
    let disposition = format!("attachment; filename=\"{download}.{extension}\"");
    let headers = [
        (header::CONTENT_TYPE, content_type.to_string()),
        (header::CONTENT_DISPOSITION, disposition),
    ];
    let mut response = (headers, bytes).into_response();
    if let Some(warned) = dwg_diagnostics {
        let headers = response.headers_mut();
        headers.insert("x-cad-dwg-diagnostics", HeaderValue::from(warned));
    }
    response
}

#[derive(Deserialize)]
struct RequiredTab {
    tab: String,
}

async fn post_save(
    State(ws): State<Arc<Workspace>>,
    Query(q): Query<RequiredTab>,
) -> Api<Json<crate::publish::SaveResult>> {
    let gate = ws.lock_tab(&q.tab).await;
    blocking(move || {
        use crate::publish::SaveError::*;
        let _gate = gate;
        let tab = ws.tab(Some(&q.tab))?;
        let Some(edit) = tab
            .core
            .edit
            .as_ref()
            .filter(|e| e.dirty() && tab.savable(&ws.scope))
        else {
            return Err(ApiError::bad_request(
                "save requires a local drawing with unsaved edits",
            ));
        };
        let (bytes, warned) = if tab
            .raw_path
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("dwg"))
        {
            let (bytes, w) = edit.export_dwg_bytes().map_err(bad_request)?;
            (bytes, Some(w))
        } else {
            (edit.export_dxf_bytes().map_err(bad_request)?, None)
        };
        let _lock = crate::cad_gen::PathLock::on(&tab.canonical_path)
            .map_err(|e| ApiError::internal(e.to_string()))?;
        let saved = crate::publish::save_with_backup(
            &ws.scope,
            &tab.raw_path,
            &tab.canonical_path,
            &tab.disk_sha256.unwrap(),
            &bytes,
            warned,
        )
        .map_err(|e| match e {
            Conflict(s) => ApiError::conflict(s),
            BadRequest(s) => ApiError::bad_request(s),
            Io(e) => internal(e),
        })?;
        drop(tab);
        let mut state = ws.write();
        let tab = state.mut_tab(&q.tab)?;
        tab.core.edit.as_mut().unwrap().mark_saved();
        tab.core.info["dirty"] = json!(false);
        tab.disk_sha256 = Some(saved.new_sha256);
        Ok(Json(saved))
    })
    .await
}

impl WorkspaceState {
    fn mut_tab(&mut self, id: &str) -> Api<&mut TabEntry> {
        self.tabs
            .iter_mut()
            .find(|t| t.id == id)
            .map(Arc::make_mut)
            .ok_or_else(|| ApiError::not_found(format!("no tab {id}")))
    }
}

async fn post_mark_saved(
    State(ws): State<Arc<Workspace>>,
    Query(q): Query<RequiredTab>,
    Json(body): Json<SavedRevision>,
) -> Api<Json<Value>> {
    let _gate = ws.lock_tab(&q.tab).await;
    let mut state = ws.write();
    let tab = state.mut_tab(&q.tab)?;
    if !tab.core.uploaded {
        return Err(ApiError::bad_request("mark-saved requires an upload"));
    }
    tab.core
        .mark_saved_rev(body.rev_id)
        .map(Json)
        .map_err(bad_request)
}

async fn post_audit(
    State(ws): State<Arc<Workspace>>,
    Query(q): Query<RequiredTab>,
    Json(body): Json<AuditRequest>,
) -> Api<Json<Value>> {
    let op = crate::edit::EditOp::Audit { fix: body.fix };
    if !body.fix {
        let tab = ws.tab(Some(&q.tab))?;
        return blocking(move || {
            let summary = tab
                .session()
                .and_then(|mut e| e.apply_batch(&[op]))
                .map_err(bad_request)?;
            Ok(Json(json!({"report":summary.audit})))
        })
        .await;
    }
    let target = EditTarget {
        tab: Some(q.tab),
        layout: None,
    };
    let (summary, tab) = edit_tab(ws, target, move |e, _| e.apply_batch(&[op])).await?;
    Ok(Json(
        json!({"report":summary.audit,"info":tab.core.info,"edit":summary}),
    ))
}

async fn post_wblock(
    State(ws): State<Arc<Workspace>>,
    Query(q): Query<RequiredTab>,
    Json(body): Json<WblockRequest>,
) -> Api<Response> {
    let tab = ws.tab(Some(&q.tab))?;
    blocking(move || {
        let dwg = body.format.as_deref() == Some("dwg");
        let (bytes, n) = tab
            .session()
            .and_then(|edit| body.bytes(&edit))
            .map_err(bad_request)?;
        let (ext, mime) = if dwg {
            ExportKind::ModifiedDwg
        } else {
            ExportKind::ModifiedDxf
        }
        .file_type();
        Ok(download_response(
            bytes,
            "wblock",
            ext,
            mime,
            dwg.then_some(n),
        ))
    })
    .await
}

async fn post_publish(
    State(ws): State<Arc<Workspace>>,
    Json(body): Json<PublishRequest>,
) -> Api<Response> {
    blocking(move || {
        let (tabs, folder, styles) = {
            let state = ws.read();
            (
                state.tabs.clone(),
                state.folder.clone(),
                state.plot_styles.clone(),
            )
        };
        let bytes = if body.scope == Scope::Folder {
            let folder = folder.ok_or_else(|| ApiError::bad_request("no folder is open"))?;
            let mut files: Vec<_> = folder.files.iter().collect();
            files.sort_by_key(|f| &f.name);
            let drawings = files
                .into_iter()
                .map(|f| {
                    let canonical = (!folder.uploaded)
                        .then(|| fs::canonicalize(&f.path).ok())
                        .flatten();
                    if let Some(t) = tabs.iter().find(|t| {
                        t.core.edit.is_some()
                            && (t.path == f.path || Some(&t.canonical_path) == canonical.as_ref())
                    }) {
                        return Ok(std::borrow::Cow::Borrowed(&t.core.drawing));
                    }
                    let d = if folder.uploaded {
                        folder.load(&f.path, &f.name, ws.input_unit)
                    } else {
                        load_drawing_in_scope(&f.path, ws.input_unit, &ws.scope)
                    };
                    d.map(std::borrow::Cow::Owned)
                        .map_err(|e| ApiError::bad_request(format!("{}: {e}", f.name)))
                })
                .collect::<Api<Vec<_>>>()?;
            body.pdf(drawings.iter().map(|d| d.as_ref()), &styles)
        } else {
            body.pdf([&ws.tab(body.tab.as_deref())?.core.drawing], &styles)
        }
        .map_err(bad_request)?;
        Ok(download_response(
            bytes,
            "cad-publish",
            "pdf",
            "application/pdf",
            None,
        ))
    })
    .await
}

#[cfg(test)]
#[test]
fn edit_rejects_replaced_or_closed_tab() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures/local");
    let scope = PathScope::new(&root, true).unwrap();
    let path = root.join("sample-bridge-pier.dxf");
    let tab = load_tab(&path, None, false, None, &scope, None).unwrap();
    let mut state = WorkspaceState::default();
    state.insert(0, tab);
    let base = state.tabs[0].clone();
    let commit = |state: &WorkspaceState| state.edit_index(&base);
    assert_eq!(commit(&state).unwrap(), 0);
    Arc::make_mut(&mut state.tabs[0]).core.info["changed"] = json!(true);
    assert_eq!(commit(&state).unwrap_err().status, StatusCode::CONFLICT);
    state.tabs.pop();
    assert_eq!(commit(&state).unwrap_err().status, StatusCode::NOT_FOUND);
}

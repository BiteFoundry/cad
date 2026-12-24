//! Localhost hardened Axum 0.8 workspace & API server (`cad`, `cad serve`) built on
//! `bitefoundry-serve v0.15.6`: drawings open as tabs from the command line, a served folder, or a
//! browser upload, with `CADV` binary viewport streaming, `/api/pick`, folder-wide attributes and
//! text search, an ETag-protected markup sidecar API, multipart photo upload, exports, the embedded
//! Canvas 2D + SVG SPA, and read-only `/mcp`.
//!
//! Implemented by Wave 3B Worker 8 (`M3-Serve-Web`); the tabbed workspace is v0.3.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::ErrorKind;
use std::net::SocketAddr;
use std::path::{MAIN_SEPARATOR, Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError, RwLock, RwLockReadGuard, RwLockWriteGuard};

use anyhow::{Context, Result, anyhow, ensure};
use axum::body::Bytes;
use axum::extract::multipart::MultipartError;
use axum::extract::{DefaultBodyLimit, Multipart, Path as UrlPath, Query, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post};
use axum::{Json, Router, middleware};
use bitefoundry_runtime::{PathScope, hex_encode, sanitize_filename};
use bitefoundry_serve::{ApiError, HardenedServeConfig, ServeOptions};
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use smol_str::SmolStr;
use tokio::net::TcpListener;
use tokio::task::JoinHandle;

use crate::attrs::{
    AttrsReport, attrs_from_drawing, drawing_attr_rows, group_attr_rows, write_attrs_xlsx,
};
use crate::batch::{FileError, collect_cad_files_in_scope, map_named_cad_files};
use crate::diff::{DiffOptions, DiffReport, DiffStatus, diff_drawings};
use crate::grep::{GrepMatch, GrepReport, collect_drawing_texts, grep_drawing};
use crate::load::load_drawing;
use crate::markup::{
    MarkupFile, OwnershipError, SaveCondition, SaveError, load_markup, photos_dir_for,
    resolve_photo_path, save_markup, store_field_photo,
};
use crate::model::{Drawing, EffectiveStyle, EntityKind, LayerDef, Unit};
use crate::pdf::{PdfOptions, write_diff_pdf, write_drawing_pdf};
use crate::render::{ViewportQuery, pack_diff_viewport_cadv, pack_drawing_viewport_cadv};
use crate::report::{ReportOptions, write_inspection_docx, write_inspection_pdf};
use crate::spatial::{Aabb, Affine2d, Point, walk_viewport};
use crate::takeoff::{
    TakeoffDiff, TakeoffOptions, TakeoffReport, compute_takeoff, diff_takeoff, write_diff_xlsx,
    write_takeoff_xlsx,
};
use crate::{geom, mcp};

const INDEX_HTML: &str = include_str!("../web/index.html");
const STYLES_CSS: &str = include_str!("../web/styles.css");
const CADV_JS: &str = include_str!("../web/cadv.js");
const APP_JS: &str = include_str!("../web/app.js");
const TOKEN_SLOT: &str = "__CAD_TOKEN__";
const PAGE_CSP: &str = "default-src 'self'; img-src 'self' blob: data:; frame-ancestors 'none'";

const PHOTO_BODY_LIMIT: usize = 25 * 1024 * 1024;
/// Real building drawings and whole drawing folders pass Axum's 2 MB default.
const OPEN_BODY_LIMIT: usize = 256 * 1024 * 1024;
/// Must match `OVERSCAN` in `web/app.js`, which sizes its canvas by it.
const OVERSCAN: f64 = 1.3;

#[derive(Debug, Clone)]
pub struct ServeArgs {
    /// A drawing to open as the first tab, a folder of drawings, or nothing for an empty workspace.
    pub file: Option<PathBuf>,
    pub diff_old: Option<PathBuf>,
    pub input_unit: Option<Unit>,
    pub port: u16,
    pub open: bool,
    pub root: PathBuf,
}

/// Start the local hardened CAD viewer HTTP server (`127.0.0.1:<port>`).
pub async fn run_server(args: ServeArgs) -> Result<()> {
    let open = args.open;
    let served = match &args.file {
        None => "CAD workspace".to_owned(),
        Some(dir) if dir.is_dir() => format!("folder {}", dir.display()),
        Some(file) => file.display().to_string(),
    };
    let server = Server::bind(args).await?;
    let origin = format!("http://{}", server.addr);
    println!("Serving {served} at {origin} (Ctrl+C to stop)");
    if open && let Err(e) = bitefoundry_runtime::desktop::open_external_url(&origin) {
        eprintln!("warning: cannot open the browser: {e}");
    }
    axum::serve(server.listener, server.router)
        .with_graceful_shutdown(bitefoundry_serve::shutdown_signal())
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

        let mcp = bitefoundry_serve::mcp_router(
            bitefoundry_serve::default_http_mcp_config("cad", env!("CARGO_PKG_VERSION")),
            Arc::new(mcp::CadMcpHandler::new(args.root.clone())?),
        );
        let api = api_routes()
            .with_state(Arc::new(Workspace::load(&args)?))
            .merge(mcp);
        let router =
            bitefoundry_serve::harden_router(api, &config).merge(page_routes(&token, &config));
        Ok(Self {
            listener,
            addr,
            token,
            router,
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
        .route("/app.js", asset("text/javascript; charset=utf-8", APP_JS))
        .layer(middleware::from_fn_with_state(
            Arc::new(config.guard.clone()),
            bitefoundry_serve::request_guard_middleware,
        ))
}

fn api_routes() -> Router<Arc<Workspace>> {
    let photo_limit = DefaultBodyLimit::max(PHOTO_BODY_LIMIT);
    let open_limit = DefaultBodyLimit::max(OPEN_BODY_LIMIT);
    Router::new()
        .route("/health", get(|| async { Json(json!({ "ok": true })) }))
        .route("/api/workspace", get(get_workspace))
        .route("/api/open", post(post_open).layer(open_limit))
        .route("/api/tabs/{id}", delete(delete_tab))
        .route("/api/tabs/{id}/swap", post(post_swap))
        .route("/api/folder/open", post(post_folder_open))
        .route("/api/info", get(get_info))
        .route("/api/viewport", get(get_viewport))
        .route("/api/pick", get(get_pick))
        .route("/api/attrs", get(get_attrs))
        .route("/api/grep", get(get_grep))
        .route("/api/markup", get(get_markup).put(put_markup))
        .route("/api/photos", post(post_photo).layer(photo_limit))
        .route("/api/photos/{name}", get(get_photo))
        .route("/api/report", post(post_report))
        .route("/api/export", post(post_export))
}

// ── Workspace ───────────────────────────────────────────────────────────────

/// Everything open in this server run. The server keeps no active tab: the browser names the tab
/// it means with `?tab=<id>`.
struct Workspace {
    input_unit: Option<Unit>,
    session_tmp: SessionTempDir,
    state: RwLock<WorkspaceState>,
}

#[derive(Default)]
struct WorkspaceState {
    next_id: u64,
    next_folder_seq: u64,
    tabs: Vec<Arc<TabEntry>>,
    folder: Option<Arc<FolderState>>,
}

struct TabEntry {
    /// `t1`, `t2`, ... given by [`WorkspaceState::insert`].
    id: String,
    path: PathBuf,
    /// The older revision of a Diff tab.
    old_path: Option<PathBuf>,
    /// Sent by the browser, so `path` lies in the session directory.
    uploaded: bool,
    drawing: Drawing,
    diff: Option<DiffReport>,
    takeoff: TakeoffReport,
    takeoff_delta: Option<TakeoffDiff>,
    info: Value,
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
                let session = std::env::temp_dir().join(format!("cad-session-{}", &token[..16]));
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
    fn load(args: &ServeArgs) -> Result<Self> {
        let mut state = WorkspaceState::default();
        match &args.file {
            None => {}
            Some(dir) if dir.is_dir() => {
                ensure!(
                    args.diff_old.is_none(),
                    "--diff compares two drawings, but {} is a folder",
                    dir.display()
                );
                state.folder = Some(Arc::new(local_folder(dir, args.input_unit)?));
            }
            Some(file) => {
                let tab = load_tab(file, args.diff_old.as_deref(), false, args.input_unit)?;
                state.insert(0, tab);
            }
        }
        Ok(Self {
            input_unit: args.input_unit,
            session_tmp: SessionTempDir::default(),
            state: RwLock::new(state),
        })
    }

    // Hold either guard only for a few field reads or one state change: never across an `.await`,
    // a drawing load or export, or another call that takes the lock.
    fn read(&self) -> RwLockReadGuard<'_, WorkspaceState> {
        self.state.read().unwrap_or_else(PoisonError::into_inner)
    }

    fn write(&self) -> RwLockWriteGuard<'_, WorkspaceState> {
        self.state.write().unwrap_or_else(PoisonError::into_inner)
    }

    /// The tab `id`. Without an id it is the first tab, which is how a client from before tabs asks.
    fn tab(&self, id: Option<&str>) -> Api<Arc<TabEntry>> {
        let state = self.read();
        let tab = match id {
            Some(id) => state.tabs.iter().find(|tab| tab.id == id),
            None => state.tabs.first(),
        };
        tab.cloned().ok_or_else(|| match id {
            Some(id) => ApiError::not_found(format!("no tab {id}")),
            None => ApiError::not_found("no drawing is open"),
        })
    }

    /// Block attributes of one tab, or the ones read with the open folder, which needs no tab.
    fn attrs(&self, scope: Scope, tab: Option<&str>) -> Api<AttrsReport> {
        if scope == Scope::Tab {
            let tab = self.tab(tab)?;
            return Ok(attrs_from_drawing(&file_name(&tab.path), &tab.drawing));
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
        let name = sanitize_filename(sent_as, "drawing");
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
        load_tab(&path, old_path.as_deref(), true, self.input_unit).map_err(bad_request)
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
        for (raw, bytes) in paths.iter().zip(files) {
            let Some(name) = folder_upload_name(raw) else {
                continue;
            };
            // A second file with the same name is kept beside the first, as `plan_2.dwg`.
            let (stem, extension) = name.rsplit_once('.').unwrap_or((&name, ""));
            let mut unique = name.clone();
            let mut n = 2;
            while !used.insert(unique.clone()) {
                unique = format!("{stem}_{n}.{extension}");
                n += 1;
            }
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
        Ok(load_folder(label, true, entries, self.input_unit))
    }
}

impl WorkspaceState {
    /// Give `tab` the next id and put it at `index`.
    fn insert(&mut self, index: usize, mut tab: TabEntry) -> String {
        self.next_id += 1;
        let id = format!("t{}", self.next_id);
        tab.id.clone_from(&id);
        tab.info["tab_id"] = json!(id);
        self.tabs.insert(index, Arc::new(tab));
        id
    }

    /// The tab that shows `path` on its own, not compared with an older revision.
    fn plain_tab(&self, path: &Path) -> Option<&Arc<TabEntry>> {
        let is_plain = |tab: &&Arc<TabEntry>| tab.path == path && tab.old_path.is_none();
        self.tabs.iter().find(is_plain)
    }
}

impl TabEntry {
    /// The Diff report when `mode` asks for it and one is loaded.
    fn diff_for(&self, mode: Mode) -> Option<&DiffReport> {
        self.diff.as_ref().filter(|_| mode == Mode::Diff)
    }
}

/// Read a drawing, and the older revision it is compared with, into a tab that
/// [`WorkspaceState::insert`] then gives its id. An upload is known by its file name alone, so
/// the session directory shows in no error, report, or workbook.
fn load_tab(
    path: &Path,
    old_path: Option<&Path>,
    uploaded: bool,
    input_unit: Option<Unit>,
) -> Result<TabEntry> {
    let load = |path: &Path| {
        load_drawing(path, input_unit).map_err(|e| {
            if !uploaded {
                return e;
            }
            anyhow!(format!("{e:#}").replace(&path.display().to_string(), &file_name(path)))
        })
    };
    let drawing = load(path)?;
    let old = old_path.map(load).transpose()?;
    let options = TakeoffOptions::default();
    let mut takeoff = compute_takeoff(&drawing, options);
    let mut diff = old
        .as_ref()
        .map(|old| diff_drawings(old, &drawing, DiffOptions::default()));
    let mut takeoff_delta = old
        .as_ref()
        .map(|old| diff_takeoff(&compute_takeoff(old, options), &takeoff));
    if uploaded {
        takeoff.file = file_name(path);
        if let (Some(diff), Some(delta), Some(old_path)) = (&mut diff, &mut takeoff_delta, old_path)
        {
            (diff.old_file, diff.new_file) = (file_name(old_path), file_name(path));
            (delta.old_file, delta.new_file) = (file_name(old_path), file_name(path));
        }
    }
    let mut info = info_json(&drawing, &takeoff, old.as_ref().zip(diff.as_ref()));
    info["uploaded"] = json!(uploaded);
    Ok(TabEntry {
        id: String::new(),
        path: path.to_path_buf(),
        old_path: old_path.map(Path::to_path_buf),
        uploaded,
        drawing,
        diff,
        takeoff,
        takeoff_delta,
        info,
    })
}

/// The drawings below `dir`. Links that lead out of it are not followed.
fn local_folder(dir: &Path, input_unit: Option<Unit>) -> Result<FolderState> {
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
    let entries = files.iter().map(entry).collect();
    Ok(load_folder(label, false, entries, input_unit))
}

/// Read every drawing once, on all cores, for its attributes and its texts.
fn load_folder(
    label: String,
    uploaded: bool,
    files: Vec<FolderEntry>,
    input_unit: Option<Unit>,
) -> FolderState {
    let named: Vec<(PathBuf, String)> = files
        .iter()
        .map(|file| (file.path.clone(), file.name.clone()))
        .collect();
    let (read, errors) = map_named_cad_files(&named, input_unit, |name, drawing| {
        (
            drawing_attr_rows(name, drawing),
            collect_drawing_texts(name, drawing),
        )
    });
    let (rows, texts): (Vec<_>, Vec<_>) = read.into_iter().unzip();
    let rows = rows.into_iter().flatten().collect();
    FolderState {
        label,
        uploaded,
        attrs: group_attr_rows(files.len(), rows, errors.clone()),
        texts: texts.into_iter().flatten().collect(),
        errors,
        files,
    }
}

fn is_cad_name(name: &str) -> bool {
    let extension = Path::new(name).extension();
    extension.is_some_and(|e| e.eq_ignore_ascii_case("dwg") || e.eq_ignore_ascii_case("dxf"))
}

/// The name, with `/` separators, of a drawing uploaded as the path `raw` below its folder, or
/// `None` for a file that is not a drawing. The path may come from Windows or from Unix; `.`,
/// `..`, and a drive prefix are dropped, so the name stays below the folder.
fn folder_upload_name(raw: &str) -> Option<String> {
    let parts = raw.split(['/', '\\']).enumerate();
    let kept = parts.filter(|(i, part)| {
        let is_drive = *i == 0 && part.contains(':');
        !(part.is_empty() || *part == "." || *part == ".." || is_drive)
    });
    let parts: Vec<String> = kept.map(|(_, part)| sanitize_filename(part, "_")).collect();
    is_cad_name(parts.last()?).then(|| parts.join("/"))
}

fn workspace_json(state: &WorkspaceState) -> Value {
    let tab = |tab: &Arc<TabEntry>| {
        json!({
            "id": tab.id,
            "file": file_name(&tab.path),
            "old_file": tab.old_path.as_deref().map(file_name),
            "diff_mode": tab.diff.is_some(),
            "uploaded": tab.uploaded,
        })
    };
    let folder = |folder: &Arc<FolderState>| {
        json!({
            "label": folder.label,
            "uploaded": folder.uploaded,
            "files": folder.files.iter().map(|file| &file.name).collect::<Vec<_>>(),
        })
    };
    json!({
        "tabs": state.tabs.iter().map(tab).collect::<Vec<_>>(),
        "folder": state.folder.as_ref().map(folder),
    })
}

/// `layers` and `diff_layers` are in the `layer_id` order of normal and Diff `CADV` payloads.
fn info_json(
    drawing: &Drawing,
    takeoff: &TakeoffReport,
    diff: Option<(&Drawing, &DiffReport)>,
) -> Value {
    let layer_row = |name: &SmolStr, def: Option<&LayerDef>| {
        let color = def.map_or(crate::model::Rgba::WHITE, |l| l.color);
        json!({
            "name": name,
            "color": format!("#{:02x}{:02x}{:02x}", color.r, color.g, color.b),
            "visible": def.is_none_or(LayerDef::is_visible),
        })
    };
    let layers = drawing
        .layers
        .iter()
        .map(|(name, def)| layer_row(name, Some(def)));
    let world_bbox = diff.map_or(drawing.world_bbox, |(_, report)| report.world_bbox);
    let mut info = json!({
        "file": file_name(&drawing.source_path),
        "diff_mode": diff.is_some(),
        "old_file": diff.map(|(old, _)| file_name(&old.source_path)),
        "unit": drawing.unit.short_name(),
        "unit_to_m": drawing.unit.to_meters(),
        "unit_assumed": drawing.unit_assumed,
        "world_bbox": world_bbox.map(bbox_json),
        "layers": layers.collect::<Vec<_>>(),
        "takeoff": takeoff,
    });
    if let Some((old, report)) = diff {
        let layers = report.by_layer.keys().map(|name| {
            layer_row(
                name,
                drawing.layers.get(name).or_else(|| old.layers.get(name)),
            )
        });
        info["diff_layers"] = layers.collect();
        info["diff_summary"] = json!(report.summary);
        info["clusters"] = json!(report.clusters);
        info["text_changes"] = json!(report.text_changes);
    }
    info
}

fn file_name(path: &Path) -> String {
    let name = path.file_name().unwrap_or_default();
    name.to_string_lossy().into_owned()
}

fn bbox_json(b: Aabb) -> Value {
    json!({ "min_x": b.min_x, "min_y": b.min_y, "max_x": b.max_x, "max_y": b.max_y })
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

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Mode {
    #[default]
    Normal,
    Diff,
}

/// What is shown, shared by `/api/viewport` and `/api/pick`.
#[derive(Debug, Deserialize)]
struct Visibility {
    /// Comma-separated names (a comma is not allowed in CAD layer names).
    layers: Option<String>,
    #[serde(default)]
    mode: Mode,
}

impl Visibility {
    fn layer_set(&self) -> Option<HashSet<String>> {
        let layers = self.layers.as_ref()?;
        Some(layers.split(',').map(str::to_string).collect())
    }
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

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Scope {
    #[default]
    Tab,
    Folder,
}

async fn get_workspace(State(ws): State<Arc<Workspace>>) -> Json<Value> {
    Json(workspace_json(&ws.read()))
}

/// A drawing as the browser sent it: its file name there, and its bytes.
type Sent = (String, Bytes);

enum Opened {
    Tab(Box<TabEntry>),
    Folder(FolderState),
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
            return Ok(Opened::Folder(folder));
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
            state.folder = Some(Arc::new(folder));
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
    let original = ws.tab(Some(&id))?;
    let Some(old_path) = original.old_path.clone() else {
        return Err(ApiError::bad_request(
            "this tab does not compare two drawings",
        ));
    };
    let input_unit = ws.input_unit;
    let swapped = blocking(move || {
        let (new, old) = (old_path, &original.path);
        load_tab(&new, Some(old), original.uploaded, input_unit).map_err(bad_request)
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

#[derive(Debug, Deserialize)]
struct FolderOpen {
    /// A name from `folder.files` of `/api/workspace`.
    file: String,
}

/// Open a drawing of the open folder as a tab, or name the tab that already shows it.
async fn post_folder_open(
    State(ws): State<Arc<Workspace>>,
    Json(FolderOpen { file }): Json<FolderOpen>,
) -> Api<Json<Value>> {
    let (path, uploaded) = {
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
        (entry.path.clone(), folder.uploaded)
    };
    let input_unit = ws.input_unit;
    let tab =
        blocking(move || load_tab(&path, None, uploaded, input_unit).map_err(bad_request)).await?;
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

async fn get_info(
    State(ws): State<Arc<Workspace>>,
    Query(TabParam { tab }): Query<TabParam>,
) -> Api<Json<Value>> {
    Ok(Json(ws.tab(tab.as_deref())?.info.clone()))
}

async fn get_viewport(
    State(ws): State<Arc<Workspace>>,
    Query(TabParam { tab }): Query<TabParam>,
    Query(params): Query<ViewportParams>,
    Query(shown): Query<Visibility>,
) -> Api<Response> {
    let tab = ws.tab(tab.as_deref())?;
    let query = ViewportQuery {
        view: finite_view(Aabb::new(
            params.min_x,
            params.min_y,
            params.max_x,
            params.max_y,
        ))?,
        px_w: params.px_w,
        px_h: params.px_h,
        visible_layers: shown.layer_set(),
        overscan: OVERSCAN,
    };
    let bytes = blocking(move || {
        Ok(match tab.diff_for(shown.mode) {
            Some(report) => pack_diff_viewport_cadv(report, &query),
            None => pack_drawing_viewport_cadv(&tab.drawing, &query),
        })
    })
    .await?;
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
    let hit = blocking(move || Ok(pick(&tab, at, params.tol, near, &shown))).await?;
    Ok(Json(json!({ "hit": hit })))
}

struct Hit<'a> {
    distance: f64,
    handle: u64,
    kind: &'a EntityKind,
    xform: Affine2d,
    layer: SmolStr,
    bbox: Aabb,
    status: Option<DiffStatus>,
}

/// Nearest leaf within `tol` that `/api/viewport` shows for the same `shown`; equally near ones
/// resolve to the one drawn last. `spatial::pick_nearest` always skips layers that are off in the
/// file, but the viewport shows those once the user switches them on.
fn pick(tab: &TabEntry, at: Point, tol: f64, near: Aabb, shown: &Visibility) -> Option<Value> {
    let layers = shown.layer_set();
    let is_shown = |style: &EffectiveStyle| match &layers {
        Some(layers) => layers.contains(style.layer.as_str()),
        None => style.visible,
    };
    let mut hits: Vec<Hit> = Vec::new();
    if let Some(report) = tab.diff_for(shown.mode) {
        for item in &report.items {
            let is_old_drawn = matches!(item.status, DiffStatus::Removed | DiffStatus::Modified);
            let old = item.old.as_ref().filter(|_| is_old_drawn);
            for leaf in old.into_iter().chain(&item.new) {
                if leaf.world_bbox.intersects(near) && is_shown(&leaf.style) {
                    hits.push(Hit {
                        distance: geom::point_to_entity_distance(at, &leaf.kind, leaf.xform),
                        handle: leaf.key.handle,
                        kind: &leaf.kind,
                        xform: leaf.xform,
                        layer: leaf.style.layer.clone(),
                        bbox: leaf.world_bbox,
                        status: Some(item.status),
                    });
                }
            }
        }
    } else {
        walk_viewport(&tab.drawing, near, 0.0, &mut |leaf| {
            if is_shown(&leaf.style) {
                hits.push(Hit {
                    distance: geom::point_to_entity_distance(at, &leaf.entity.kind, leaf.xform),
                    handle: leaf.entity.handle,
                    kind: &leaf.entity.kind,
                    xform: leaf.xform,
                    layer: leaf.style.layer,
                    bbox: leaf.world_bbox,
                    status: None,
                });
            }
        });
    }
    let hit = hits
        .into_iter()
        .rev()
        .filter(|hit| hit.distance <= tol)
        .min_by(|a, b| a.distance.total_cmp(&b.distance))?;
    let mut json = json!({
        "handle": format!("{:X}", hit.handle),
        "type": hit.kind.type_name(),
        "layer": hit.layer,
        "distance": hit.distance,
        "bbox": bbox_json(hit.bbox),
    });
    if let EntityKind::Text { content, .. } = hit.kind {
        json["text"] = json!(content);
    }
    if let Some(status) = hit.status {
        json["diff_status"] = json!(status);
    }
    // In drawing units; a hatch has no length and an open curve no area.
    let length = geom::entity_length(hit.kind, hit.xform);
    if length > 0.0 {
        json["length"] = json!(length);
    }
    let area = geom::entity_closed_area(hit.kind, hit.xform);
    if area > 0.0 {
        json["area"] = json!(area);
    }
    Some(json)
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
        let search = move || Ok(grep_drawing(&file_name(&tab.path), &tab.drawing, &q));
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
    let load =
        move || load_markup(&tab.path, tab.drawing.unit).map_err(|e| markup_error(e, internal));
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

// ── Exports ─────────────────────────────────────────────────────────────────

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
enum ExportKind {
    DiffPdf,
    DiffXlsx,
    TakeoffXlsx,
    AttrsXlsx,
    DrawingPdf,
    ReportDocx,
    ReportPdf,
}

impl ExportKind {
    /// File extension and `Content-Type`.
    fn file_type(self) -> (&'static str, &'static str) {
        match self {
            Self::DiffPdf | Self::DrawingPdf | Self::ReportPdf => ("pdf", "application/pdf"),
            Self::DiffXlsx | Self::TakeoffXlsx | Self::AttrsXlsx => (
                "xlsx",
                "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
            ),
            Self::ReportDocx => (
                "docx",
                "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
            ),
        }
    }
}

#[derive(Debug, Deserialize)]
struct ExportParams {
    kind: ExportKind,
    #[serde(default)]
    scope: Scope,
    tab: Option<String>,
}

async fn post_export(
    State(ws): State<Arc<Workspace>>,
    Query(ExportParams { kind, scope, tab }): Query<ExportParams>,
) -> Api<Response> {
    export(&ws, kind, scope, tab.as_deref(), "cad-export").await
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
}

async fn post_report(
    State(ws): State<Arc<Workspace>>,
    Query(TabParam { tab }): Query<TabParam>,
    Query(ReportParams { format }): Query<ReportParams>,
) -> Api<Response> {
    let kind = match format {
        ReportFormat::Docx => ExportKind::ReportDocx,
        ReportFormat::Pdf => ExportKind::ReportPdf,
    };
    export(&ws, kind, Scope::Tab, tab.as_deref(), "inspection-report").await
}

/// What an export prints: a tab, or the attributes of the open folder, which need no tab.
enum Exported {
    Tab(Arc<TabEntry>),
    FolderAttrs(AttrsReport),
}

/// The download is named `<download>.<extension>` in plain ASCII, which every header accepts; the
/// browser names the saved file after the drawing.
async fn export(
    ws: &Workspace,
    kind: ExportKind,
    scope: Scope,
    tab: Option<&str>,
    download: &str,
) -> Api<Response> {
    let exported = if kind == ExportKind::AttrsXlsx && scope == Scope::Folder {
        Exported::FolderAttrs(ws.attrs(scope, None)?)
    } else {
        Exported::Tab(ws.tab(tab)?)
    };
    let (extension, content_type) = kind.file_type();
    let bytes = blocking(move || {
        let name = format!(
            "cad-{}.{extension}",
            bitefoundry_serve::generate_session_token()
        );
        let path = std::env::temp_dir().join(name);
        let written = write_export(kind, &exported, &path);
        let bytes = written.and_then(|()| fs::read(&path).map_err(|e| internal(e.into())));
        let _ = fs::remove_file(&path);
        bytes
    })
    .await?;
    let disposition = format!("attachment; filename=\"{download}.{extension}\"");
    let headers = [
        (header::CONTENT_TYPE, content_type.to_string()),
        (header::CONTENT_DISPOSITION, disposition),
    ];
    Ok((headers, bytes).into_response())
}

fn write_export(kind: ExportKind, exported: &Exported, dst: &Path) -> Api<()> {
    let tab = match exported {
        Exported::FolderAttrs(report) => return write_attrs_xlsx(report, dst).map_err(internal),
        Exported::Tab(tab) => tab,
    };
    let diff = || {
        let diff = tab.diff.as_ref().zip(tab.takeoff_delta.as_ref());
        diff.ok_or_else(|| ApiError::bad_request("this tab does not compare two drawings"))
    };
    let markup = || {
        let loaded = load_markup(&tab.path, tab.drawing.unit);
        loaded.map_err(|e| markup_error(e, internal))
    };
    let (pdf, report) = (PdfOptions::default(), ReportOptions::default());
    let written = match kind {
        ExportKind::DiffPdf => write_diff_pdf(diff()?.0, &pdf, dst),
        ExportKind::DiffXlsx => {
            let (diff, delta) = diff()?;
            write_diff_xlsx(&tab.takeoff, delta, &diff.text_changes, dst)
        }
        ExportKind::TakeoffXlsx => write_takeoff_xlsx(&tab.takeoff, None, dst),
        ExportKind::AttrsXlsx => {
            let attrs = attrs_from_drawing(&file_name(&tab.path), &tab.drawing);
            write_attrs_xlsx(&attrs, dst)
        }
        ExportKind::DrawingPdf => write_drawing_pdf(&tab.drawing, &pdf, dst),
        ExportKind::ReportDocx => {
            write_inspection_docx(&tab.drawing, &markup()?.file, &report, dst)
        }
        ExportKind::ReportPdf => write_inspection_pdf(&tab.drawing, &markup()?.file, &report, dst),
    };
    written.map_err(internal)
}

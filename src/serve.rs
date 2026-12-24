//! Localhost hardened Axum 0.8 viewer & API server (`cad serve`) built on
//! `bitefoundry-serve v0.15.6` with `CADV` binary viewport streaming, `/api/pick`,
//! ETag-protected markup sidecar API, multipart photo upload, report download,
//! embedded Canvas 2D + SVG SPA, and read-only `/mcp`.
//!
//! Implemented by Wave 3B Worker 8 (`M3-Serve-Web`).

use std::collections::HashSet;
use std::io::ErrorKind;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{Context, Result};
use axum::body::Bytes;
use axum::extract::multipart::MultipartError;
use axum::extract::{DefaultBodyLimit, Multipart, Path as UrlPath, Query, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router, middleware};
use bitefoundry_serve::{ApiError, HardenedServeConfig, ServeOptions};
use serde::Deserialize;
use serde_json::{Value, json};
use smol_str::SmolStr;
use tokio::net::TcpListener;
use tokio::task::JoinHandle;

use crate::diff::{DiffOptions, DiffReport, DiffStatus, diff_drawings};
use crate::load::load_drawing;
use crate::markup::{
    MarkupFile, SaveCondition, SaveError, load_markup, photos_dir_for, resolve_photo_path,
    save_markup, store_field_photo,
};
use crate::model::{Drawing, EffectiveStyle, EntityKind, LayerDef, Unit};
use crate::render::{ViewportQuery, pack_diff_viewport_cadv, pack_drawing_viewport_cadv};
use crate::report::{ReportOptions, write_inspection_docx, write_inspection_pdf};
use crate::spatial::{Aabb, Point, walk_viewport};
use crate::takeoff::{TakeoffOptions, compute_takeoff};
use crate::{geom, mcp};

const INDEX_HTML: &str = include_str!("../web/index.html");
const STYLES_CSS: &str = include_str!("../web/styles.css");
const CADV_JS: &str = include_str!("../web/cadv.js");
const APP_JS: &str = include_str!("../web/app.js");
const TOKEN_SLOT: &str = "__CAD_TOKEN__";
const PAGE_CSP: &str = "default-src 'self'; img-src 'self' blob: data:; frame-ancestors 'none'";

const PHOTO_BODY_LIMIT: usize = 25 * 1024 * 1024;
/// Must match `OVERSCAN` in `web/app.js`, which sizes its canvas by it.
const OVERSCAN: f64 = 1.3;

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
    let (open, file) = (args.open, args.file.clone());
    let server = Server::bind(args).await?;
    let origin = format!("http://{}", server.addr);
    println!("Serving {} at {origin} (Ctrl+C to stop)", file.display());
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
            .with_state(Arc::new(App::load(args)?))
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

fn api_routes() -> Router<Arc<App>> {
    let photo_limit = DefaultBodyLimit::max(PHOTO_BODY_LIMIT);
    Router::new()
        .route("/health", get(|| async { Json(json!({ "ok": true })) }))
        .route("/api/info", get(get_info))
        .route("/api/viewport", get(get_viewport))
        .route("/api/pick", get(get_pick))
        .route("/api/markup", get(get_markup).put(put_markup))
        .route("/api/photos", post(post_photo).layer(photo_limit))
        .route("/api/photos/{name}", get(get_photo))
        .route("/api/report", post(post_report))
}

// ── Loaded drawing ──────────────────────────────────────────────────────────

struct App {
    path: PathBuf,
    drawing: Drawing,
    diff: Option<DiffReport>,
    info: Value,
}

impl App {
    fn load(args: ServeArgs) -> Result<Self> {
        let drawing = load_drawing(&args.file, args.input_unit)?;
        let old = args
            .diff_old
            .map(|path| load_drawing(&path, args.input_unit))
            .transpose()?;
        let diff = old
            .as_ref()
            .map(|old| diff_drawings(old, &drawing, DiffOptions::default()));
        Ok(Self {
            info: info_json(&drawing, old.as_ref().zip(diff.as_ref())),
            path: args.file,
            drawing,
            diff,
        })
    }

    /// The Diff report when `mode` asks for it and one is loaded.
    fn diff_for(&self, mode: Mode) -> Option<&DiffReport> {
        self.diff.as_ref().filter(|_| mode == Mode::Diff)
    }
}

/// `layers` and `diff_layers` are in the `layer_id` order of normal and Diff `CADV` payloads.
fn info_json(drawing: &Drawing, diff: Option<(&Drawing, &DiffReport)>) -> Value {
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
        "takeoff": compute_takeoff(drawing, TakeoffOptions::default()),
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

async fn get_info(State(app): State<Arc<App>>) -> Json<Value> {
    Json(app.info.clone())
}

async fn get_viewport(
    State(app): State<Arc<App>>,
    Query(params): Query<ViewportParams>,
    Query(shown): Query<Visibility>,
) -> Api<Response> {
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
        Ok(match app.diff_for(shown.mode) {
            Some(report) => pack_diff_viewport_cadv(report, &query),
            None => pack_drawing_viewport_cadv(&app.drawing, &query),
        })
    })
    .await?;
    Ok(([(header::CONTENT_TYPE, "application/octet-stream")], bytes).into_response())
}

async fn get_pick(
    State(app): State<Arc<App>>,
    Query(params): Query<PickParams>,
    Query(shown): Query<Visibility>,
) -> Api<Json<Value>> {
    let at = Point::new(params.x, params.y);
    let near = finite_view(Aabb::from_point(at).expand(params.tol))?;
    let hit = blocking(move || Ok(pick(&app, at, params.tol, near, &shown))).await?;
    Ok(Json(json!({ "hit": hit })))
}

struct Hit<'a> {
    distance: f64,
    handle: u64,
    kind: &'a EntityKind,
    layer: SmolStr,
    bbox: Aabb,
    status: Option<DiffStatus>,
}

/// Nearest leaf within `tol` that `/api/viewport` shows for the same `shown`; equally near ones
/// resolve to the one drawn last. `spatial::pick_nearest` always skips layers that are off in the
/// file, but the viewport shows those once the user switches them on.
fn pick(app: &App, at: Point, tol: f64, near: Aabb, shown: &Visibility) -> Option<Value> {
    let layers = shown.layer_set();
    let is_shown = |style: &EffectiveStyle| match &layers {
        Some(layers) => layers.contains(style.layer.as_str()),
        None => style.visible,
    };
    let mut hits: Vec<Hit> = Vec::new();
    if let Some(report) = app.diff_for(shown.mode) {
        for item in &report.items {
            let is_old_drawn = matches!(item.status, DiffStatus::Removed | DiffStatus::Modified);
            let old = item.old.as_ref().filter(|_| is_old_drawn);
            for leaf in old.into_iter().chain(&item.new) {
                if leaf.world_bbox.intersects(near) && is_shown(&leaf.style) {
                    hits.push(Hit {
                        distance: geom::point_to_entity_distance(at, &leaf.kind, leaf.xform),
                        handle: leaf.key.handle,
                        kind: &leaf.kind,
                        layer: leaf.style.layer.clone(),
                        bbox: leaf.world_bbox,
                        status: Some(item.status),
                    });
                }
            }
        }
    } else {
        walk_viewport(&app.drawing, near, 0.0, &mut |leaf| {
            if is_shown(&leaf.style) {
                hits.push(Hit {
                    distance: geom::point_to_entity_distance(at, &leaf.entity.kind, leaf.xform),
                    handle: leaf.entity.handle,
                    kind: &leaf.entity.kind,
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
    Some(json)
}

async fn get_markup(State(app): State<Arc<App>>) -> Api<Json<Value>> {
    let loaded =
        blocking(move || load_markup(&app.path, app.drawing.unit).map_err(internal)).await?;
    Ok(Json(json!({ "etag": loaded.etag, "file": loaded.file })))
}

async fn put_markup(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
    Json(markup): Json<MarkupFile>,
) -> Api<Response> {
    let condition = save_condition(&headers)?;
    let saved = blocking(move || {
        for photo in markup.defects.iter().filter_map(|d| d.photo_path.as_ref()) {
            resolve_photo_path(&app.path, photo).map_err(bad_request)?;
        }
        Ok(save_markup(&app.path, &markup, condition))
    })
    .await?;
    match saved {
        Ok(etag) => {
            let header = [(header::ETAG, format!("\"{etag}\""))];
            Ok((header, Json(json!({ "etag": etag }))).into_response())
        }
        Err(SaveError::Other(message)) => Err(ApiError::internal(message)),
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

async fn post_photo(State(app): State<Arc<App>>, mut form: Multipart) -> Api<Json<Value>> {
    let form_error = |e: MultipartError| ApiError::new(e.status(), "bad_upload", e.body_text());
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
    let photo_path =
        blocking(move || store_field_photo(&app.path, &defect_id, &photo).map_err(bad_request))
            .await?;
    Ok(Json(json!({ "photo_path": photo_path })))
}

async fn get_photo(State(app): State<Arc<App>>, UrlPath(name): UrlPath<String>) -> Api<Response> {
    let bytes = blocking(move || {
        let relative = format!("{}/{name}", file_name(&photos_dir_for(&app.path)));
        let path = resolve_photo_path(&app.path, &relative).map_err(bad_request)?;
        std::fs::read(path).map_err(|e| match e.kind() {
            ErrorKind::NotFound => ApiError::not_found(format!("no photo {name}")),
            _ => ApiError::internal(format!("cannot read photo {name}: {e}")),
        })
    })
    .await?;
    Ok(([(header::CONTENT_TYPE, "image/jpeg")], bytes).into_response())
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
    State(app): State<Arc<App>>,
    Query(ReportParams { format }): Query<ReportParams>,
) -> Api<Response> {
    let (extension, content_type) = match format {
        ReportFormat::Docx => (
            "docx",
            "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
        ),
        ReportFormat::Pdf => ("pdf", "application/pdf"),
    };
    let bytes = blocking(move || {
        let name = format!(
            "cad-{}.{extension}",
            bitefoundry_serve::generate_session_token()
        );
        let path = std::env::temp_dir().join(name);
        let report = write_report(&app, format, &path);
        let _ = std::fs::remove_file(&path);
        report.map_err(internal)
    })
    .await?;
    let disposition = format!("attachment; filename=\"inspection-report.{extension}\"");
    let headers = [
        (header::CONTENT_TYPE, content_type.to_string()),
        (header::CONTENT_DISPOSITION, disposition),
    ];
    Ok((headers, bytes).into_response())
}

fn write_report(app: &App, format: ReportFormat, path: &Path) -> Result<Vec<u8>> {
    let markup = load_markup(&app.path, app.drawing.unit)?.file;
    let write = match format {
        ReportFormat::Docx => write_inspection_docx,
        ReportFormat::Pdf => write_inspection_pdf,
    };
    write(&app.drawing, &markup, &ReportOptions::default(), path)?;
    Ok(std::fs::read(path)?)
}

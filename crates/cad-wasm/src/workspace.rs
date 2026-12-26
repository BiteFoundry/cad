//! The workspace of `cad serve` held in memory, for a browser that keeps no file: tabs, the open
//! folder, markup with ETags, field photos, and exports answer as the HTTP API of `src/serve.rs`
//! does, with its status codes in [`MemError`].

use std::collections::{HashMap, HashSet};
use std::fmt::Display;
use std::sync::{Arc, OnceLock};

use anyhow::anyhow;
use cad::attrs::{
    AttrsReport, attrs_from_drawing, attrs_xlsx_bytes_with_lang, drawing_attr_rows, group_attr_rows,
};
use cad::coord::{self, RevcloudError};
use cad::edit::EditSession;
use cad::grep::{GrepMatch, GrepReport, collect_drawing_texts, grep_drawing};
use cad::load::{ResolveFile, load_drawing_bytes_with_resolver};
use cad::markup::{
    MarkupFile, check_owner_name, encode_field_photo, photos_dir_name, sha256_hex,
    validate_relative_photo_path,
};
use cad::model::{FileError, Unit};
use cad::plot_style::{PlotStyleSpec, load_plot_style_bytes};
use cad::report::{ReportLang, ReportOptions};
use cad::spatial::{Aabb, Point};
use cad::workspace::{
    AuditRequest, BoxParams, EditBody, EntityQuery, ExportError, ExportKind, PublishRequest,
    SavedRevision, Scope, SnapParams, TABLE_PAGE_ROWS, TabCore, Visibility, WblockRequest,
    add_sidecar_lists, build_tab_core, check_editable, dedup_folder_name, edit_session,
    edited_tab_core, export_tab_bytes, folder_sidecar_name, folder_upload_name, grips_json,
    is_cad_name, modified_dwg_bytes, parse_bbox, pick_entity, query_entities, register_sidecar,
    resolve_folder_asset, resolve_layout, resolve_plot_style, sanitize_name, select_box_json,
    snap_json, table_page_json, viewport_cadv,
};
use cad::workspace::{GeneratedTab, ScriptRequest, extrude_tab_to_mesh3d, parse_extrude_options};
use cad::workspace::{
    coord_layers_for_tabs, coord_page_json, coord_revcloud_ops_for_tabs, coord_tabs,
    parse_coord_revcloud_request, parse_coord_run_request,
};
use serde::de::IntoDeserializer;
use serde::de::value::{Error as ValueError, StrDeserializer};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

/// Must match `OVERSCAN` in `web/app.js`, which sizes its canvas by it.
const OVERSCAN: f64 = 1.3;

/// A refusal, with the HTTP status `cad serve` gives for it: 400, 404, 409, 412, or 500.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct MemError {
    pub status: u16,
    pub message: String,
}

pub type MemResult<T> = Result<T, MemError>;

impl MemError {
    fn new(status: u16, message: impl Display) -> Self {
        let message = message.to_string();
        Self { status, message }
    }
}

fn bad_request(message: impl Display) -> MemError {
    MemError::new(400, message)
}

fn not_found(message: impl Display) -> MemError {
    MemError::new(404, message)
}

fn internal(e: anyhow::Error) -> MemError {
    MemError::new(500, format!("{e:#}"))
}

fn export_error(e: ExportError) -> MemError {
    match e {
        ExportError::BadRequest(message) => bad_request(message),
        ExportError::Conflict(message) => MemError::new(409, message),
        ExportError::Internal(message) => MemError::new(500, message),
    }
}

/// A query value such as `mode=diff`.
fn parse<'a, T: Deserialize<'a>>(name: &str, value: &'a str) -> MemResult<T> {
    let text: StrDeserializer<ValueError> = value.into_deserializer();
    T::deserialize(text).map_err(|_| bad_request(format!("unknown {name}: {value}")))
}

/// [`parse`] where a value left out is the default, as `scope` is `tab`.
fn parse_or_default<'a, T>(name: &str, value: Option<&'a str>) -> MemResult<T>
where
    T: Deserialize<'a> + Default,
{
    value.map_or_else(|| Ok(T::default()), |value| parse(name, value))
}

fn shown(mode: Option<&str>, layers: Option<&str>, layout: Option<&str>) -> MemResult<Visibility> {
    Ok(Visibility {
        layers: layers.map(str::to_owned),
        mode: parse_or_default("mode", mode)?,
        layout: layout.map(str::to_owned),
        plot_style: None,
    })
}

/// The spatial index needs finite query boxes.
fn finite_view(view: Aabb) -> MemResult<Aabb> {
    let sides = [view.min_x, view.min_y, view.max_x, view.max_y];
    if sides.iter().all(|v| v.is_finite()) {
        Ok(view)
    } else {
        Err(bad_request("coordinates must be finite"))
    }
}

/// The file extension and `Content-Type` of the export `kind`, which name its download.
pub fn export_file_type(kind: &str) -> MemResult<Value> {
    let (extension, content_type) = parse::<ExportKind>("kind", kind)?.file_type();
    Ok(json!({ "extension": extension, "content_type": content_type }))
}

/// Everything open in the page. It keeps no active tab: the page names the tab it means.
#[derive(Default)]
pub struct MemWorkspace {
    next_id: u64,
    next_folder_seq: u64,
    tabs: Vec<MemTab>,
    folder: Option<MemFolder>,
    staging_folder: Option<StagingFolder>,
    /// The markup JSON of each drawing, by its `storage_key`.
    markups: HashMap<String, Vec<u8>>,
    /// The stored JPEG of each field photo, by `(storage_key, file name)`.
    photos: HashMap<(String, String), Vec<u8>>,
    /// The `.ctb` and `.stb` tables by file name: registered, or sent with a folder.
    plot_styles: HashMap<String, PlotStyleSpec>,
}

/// The folder being sent, file by file.
#[derive(Default)]
struct StagingFolder {
    label: Option<String>,
    /// Each path below the folder, with the bytes of the file.
    files: Vec<(String, Vec<u8>)>,
    /// The plot style tables, fonts, and images among them, by path below the folder.
    sidecars: HashMap<String, Arc<[u8]>>,
}

struct MemTab {
    /// `t1`, `t2`, ... given by [`MemWorkspace::insert`].
    id: String,
    /// What the markup and photos of this drawing are kept under.
    storage_key: String,
    source_bytes: Arc<[u8]>,
    /// The older revision of a Diff tab.
    old_source_bytes: Option<Arc<[u8]>>,
    /// The unit the drawings were read in, when the page chose one.
    unit: Option<Unit>,
    core: TabCore,
    /// The document of the drawing as it was sent, which a tab without an edit takes its grips
    /// from and its first edit starts on.
    parsed: OnceLock<EditSession>,
}

impl MemTab {
    /// The edit session of this tab: see [`edit_session`].
    fn session(&self) -> MemResult<EditSession> {
        let bytes = || Ok(self.source_bytes.clone());
        edit_session(&self.core, &self.parsed, bytes).map_err(|e| bad_request(format!("{e:#}")))
    }
}

struct MemFolderEntry {
    /// Path below the folder with `/` separators, as in `sub/A-101.dxf`.
    name: String,
    storage_key: String,
    bytes: Arc<[u8]>,
}

/// The open folder, read once: attribute tables and text search answer from memory.
struct MemFolder {
    label: String,
    files: Vec<MemFolderEntry>,
    attrs: AttrsReport,
    /// Every text of every drawing.
    texts: Vec<GrepMatch>,
    errors: Vec<FileError>,
    /// The other files that a drawing of the folder may name, by path below the folder.
    sidecars: HashMap<String, Arc<[u8]>>,
}

/// Finds what the drawing `host` of a folder names as an XREF or a raster image among the
/// `files` and `sidecars` of that folder.
fn folder_resolver<'a>(
    files: &'a [MemFolderEntry],
    sidecars: &'a HashMap<String, Arc<[u8]>>,
    host: &'a str,
) -> impl FnMut(&str) -> Option<(String, Arc<[u8]>)> + 'a {
    let base_dir = host.rsplit_once('/').map_or("", |(dir, _)| dir);
    move |req| {
        let drawings = files.iter().map(|file| file.name.as_str());
        let names = sidecars.keys().map(String::as_str);
        let found = resolve_folder_asset(drawings, names, base_dir, req)?;
        let drawing = files.iter().find(|file| file.name == found);
        let bytes = drawing
            .map(|file| &file.bytes)
            .or_else(|| sidecars.get(found))?;
        Some((found.to_owned(), bytes.clone()))
    }
}

/// A drawing as the page sent it: its file name there, and its bytes.
type Sent<'a> = (&'a str, Arc<[u8]>);

/// Read a drawing, and the older revision it is compared with, into a tab that
/// [`MemWorkspace::insert`] then gives its id. An upload is kept under
/// `<content hash>/<name>`: two revisions with one name stay apart, and the same file sent again
/// finds its markup. A drawing of the open folder has the `storage_key` of its folder entry.
/// Either way `/api/info` names that `<content hash>/<name>` as `content_key`, which stays the
/// same when the page is loaded again: the page keeps saved markup under it. `resolve` finds the
/// XREFs and raster images of a drawing of the open folder, which is read under its path below
/// the folder; a drawing sent on its own has none.
fn load_tab(
    new: Sent,
    old: Option<Sent>,
    storage_key: Option<String>,
    unit: Option<Unit>,
    resolve: Option<&mut ResolveFile>,
) -> MemResult<MemTab> {
    let in_folder = resolve.is_some();
    let mut resolve = resolve;
    let mut load = |(sent_as, bytes): &Sent| {
        let name = match in_folder {
            true => (*sent_as).to_owned(),
            false => sanitize_name(sent_as, "drawing"),
        };
        if !is_cad_name(&name) {
            let message = format!("{name} is not a .dwg or .dxf drawing");
            return Err(bad_request(message));
        }
        let loaded = match &mut resolve {
            Some(resolve) => load_drawing_bytes_with_resolver(&name, bytes, unit, resolve),
            None => load_drawing_bytes_with_resolver(&name, bytes, unit, &mut |_| None),
        };
        loaded.map_err(|e| bad_request(format!("{e:#}")))
    };
    let drawing = load(&new)?;
    let old_drawing = old.as_ref().map(&mut load).transpose()?;
    let mut core = build_tab_core(drawing, old_drawing, true);
    let content_key = format!("{}/{}", &sha256_hex(&new.1)[..16], core.file_name);
    core.info["content_key"] = json!(content_key);
    Ok(MemTab {
        id: String::new(),
        storage_key: storage_key.unwrap_or(content_key),
        source_bytes: new.1,
        old_source_bytes: old.map(|old| old.1),
        unit,
        core,
        parsed: OnceLock::new(),
    })
}

impl MemWorkspace {
    /// Use the font file `bytes` for the text of PDF and report exports, returning its face count.
    pub fn register_font(&mut self, bytes: Vec<u8>) -> MemResult<usize> {
        cad::fonts::register_font_bytes(bytes).map_err(bad_request)
    }

    /// `POST /api/plot-style`: keep a `.ctb` or `.stb` table under its file name, which `plot_style` then
    /// names for a viewport or an export.
    pub fn register_plot_style(&mut self, name: &str, bytes: &[u8]) -> MemResult<Value> {
        let name = sanitize_name(name, "plot.ctb");
        let table =
            load_plot_style_bytes(&name, bytes).map_err(|e| bad_request(format!("{e:#}")))?;
        self.plot_styles.insert(name.clone(), table);
        let mut names: Vec<&String> = self.plot_styles.keys().collect();
        names.sort_unstable();
        Ok(json!({ "name": name, "plot_styles": names }))
    }

    /// `POST /api/fonts/shx`: register an SHX font under its file name, for the text styles that
    /// name it.
    pub fn register_shx(&mut self, name: &str, bytes: &[u8]) -> MemResult<Value> {
        let name = cad::shx::register_shx_bytes(name, bytes).map_err(bad_request)?;
        Ok(json!({ "name": name, "shx_fonts": cad::shx::registered_shx_names() }))
    }

    /// `GET /api/image/{tab}/{id}`: the `Content-Type` and the bytes of the PNG or JPEG file of
    /// the raster image `id`, as `images` of `/api/info` numbers it.
    pub fn image(&self, tab: Option<&str>, id: usize) -> MemResult<(&'static str, Arc<[u8]>)> {
        let image = self.tab(tab)?.core.drawing.images.get(id);
        let image = image.ok_or_else(|| not_found(format!("no image {id}")))?;
        Ok((image.mime, image.bytes.clone()))
    }

    fn plot_style(&self, plot_style: Option<&str>) -> MemResult<PlotStyleSpec> {
        resolve_plot_style(plot_style, &self.plot_styles).map_err(bad_request)
    }

    /// `GET /api/workspace`.
    pub fn workspace_json(&self) -> Value {
        let tab = |tab: &MemTab| {
            json!({
                "id": tab.id,
                "file": tab.core.file_name,
                "old_file": tab.core.old_file_name,
                "diff_mode": tab.core.diff.is_some(),
                "uploaded": true,
            })
        };
        let folder = |folder: &MemFolder| {
            json!({
                "label": folder.label,
                "uploaded": true,
                "has_attrs": !folder.attrs.sheets.is_empty(),
                "files": folder.files.iter().map(|file| &file.name).collect::<Vec<_>>(),
            })
        };
        let mut workspace = json!({
            "tabs": self.tabs.iter().map(tab).collect::<Vec<_>>(),
            "folder": self.folder.as_ref().map(folder),
        });
        add_sidecar_lists(&mut workspace, &self.plot_styles);
        workspace
    }

    /// Give `tab` the next id and put it at `index`.
    fn insert(&mut self, index: usize, mut tab: MemTab) -> String {
        self.next_id += 1;
        let id = format!("t{}", self.next_id);
        tab.id.clone_from(&id);
        tab.core.info["tab_id"] = json!(id);
        self.tabs.insert(index, tab);
        id
    }

    /// Where the tab `id` is among the tabs, or the first tab without an id.
    fn tab_at(&self, id: Option<&str>) -> MemResult<usize> {
        let at = match id {
            Some(id) => self.tabs.iter().position(|tab| tab.id == id),
            None => (!self.tabs.is_empty()).then_some(0),
        };
        at.ok_or_else(|| match id {
            Some(id) => not_found(format!("no tab {id}")),
            None => not_found("no drawing is open"),
        })
    }

    fn tab(&self, id: Option<&str>) -> MemResult<&MemTab> {
        Ok(&self.tabs[self.tab_at(id)?])
    }

    /// The open folder and the entry of it that `tab` shows, for a drawing opened from it.
    fn folder_entry(&self, tab: &MemTab) -> Option<(&MemFolder, &MemFolderEntry)> {
        let folder = self.folder.as_ref()?;
        let mut files = folder.files.iter();
        Some((
            folder,
            files.find(|file| file.storage_key == tab.storage_key)?,
        ))
    }

    /// What `tab` shows of the document of `edit` in `unit`: a drawing of the open folder still
    /// finds what it names there, and the page still finds the markup it saved under
    /// `content_key`, which stays that of the drawing as it was sent.
    fn edited_core(&self, tab: &MemTab, edit: EditSession, unit: Option<Unit>) -> TabCore {
        let source = tab.core.drawing.source_path.clone();
        let mut core = match self.folder_entry(tab) {
            Some((folder, entry)) => {
                let mut resolve = folder_resolver(&folder.files, &folder.sidecars, &entry.name);
                edited_tab_core(edit, source, unit, true, &mut resolve)
            }
            None => edited_tab_core(edit, source, unit, true, &mut |_| None),
        };
        for kept in ["tab_id", "content_key"] {
            core.info[kept] = tab.core.info[kept].clone();
        }
        core
    }

    fn opened(&mut self, tab: MemTab) -> Value {
        let id = self.insert(self.tabs.len(), tab);
        json!({ "opened_tab": id, "workspace": self.workspace_json() })
    }

    /// `POST /api/open` with `file`: open one drawing as a tab.
    pub fn open_file(&mut self, name: &str, bytes: &[u8]) -> MemResult<Value> {
        let tab = load_tab((name, bytes.into()), None, None, None, None)?;
        Ok(self.opened(tab))
    }

    /// `POST /api/open` with `old` and `new`: open two revisions as a Diff tab.
    pub fn open_diff(
        &mut self,
        old_name: &str,
        old_bytes: &[u8],
        new_name: &str,
        new_bytes: &[u8],
    ) -> MemResult<Value> {
        let old = (old_name, old_bytes.into());
        let tab = load_tab((new_name, new_bytes.into()), Some(old), None, None, None)?;
        Ok(self.opened(tab))
    }

    /// `POST /api/open` with `mode=folder`, in three steps: this one starts a folder that may be
    /// labelled `folder_name`, [`Self::push_folder_file`] sends each file, and
    /// [`Self::finish_folder`] opens it.
    pub fn begin_folder(&mut self, folder_name: Option<String>) {
        self.staging_folder = Some(StagingFolder {
            label: folder_name,
            ..StagingFolder::default()
        });
    }

    /// One file of the folder being sent, under its `path` below the folder.
    pub fn push_folder_file(&mut self, path: &str, bytes: Vec<u8>) {
        let staging = self.staging_folder.get_or_insert_default();
        match folder_sidecar_name(path) {
            Some(name) => drop(staging.sidecars.insert(name, bytes.into())),
            None => staging.files.push((path.to_owned(), bytes)),
        }
    }

    /// Open the folder that was sent, reading every drawing once for its attributes and its texts,
    /// with the XREFs and raster images it names among the files of the folder. The `.shx` fonts
    /// and `.ctb` tables of the folder are registered. The folder that was open stays when none of
    /// the files is a drawing.
    pub fn finish_folder(&mut self) -> MemResult<Value> {
        let staging = self.staging_folder.take().unwrap_or_default();
        let (label, sent, sidecars) = (staging.label, staging.files, staging.sidecars);
        self.next_folder_seq += 1;
        let seq = self.next_folder_seq;
        let mut files: Vec<MemFolderEntry> = Vec::new();
        let mut used = HashSet::new();
        for (raw, bytes) in sent {
            let Some(name) = folder_upload_name(&raw) else {
                continue;
            };
            // A second file with the same name is kept beside the first, as `plan_2.dwg`.
            let name = dedup_folder_name(&name, &mut used);
            // Each drawing has a key of its own, so that `A/plan.dwg` and `A/plan.dxf` do not
            // share their markup or their photos.
            let base = name.rsplit('/').next().unwrap_or(&name);
            files.push(MemFolderEntry {
                storage_key: format!("folder-{seq}/{:04}/{base}", files.len()),
                name,
                bytes: bytes.into(),
            });
        }
        if files.is_empty() {
            return Err(bad_request("no .dwg or .dxf drawing was sent"));
        }
        for (name, bytes) in &sidecars {
            self.plot_styles.extend(register_sidecar(name, bytes));
        }
        let (mut rows, mut texts, mut errors) = (Vec::new(), Vec::new(), Vec::new());
        for file in &files {
            let mut resolve = folder_resolver(&files, &sidecars, &file.name);
            let (name, bytes) = (&file.name, &file.bytes);
            match load_drawing_bytes_with_resolver(name, bytes, None, &mut resolve) {
                Ok(drawing) => {
                    rows.extend(drawing_attr_rows(&file.name, &drawing));
                    texts.extend(collect_drawing_texts(&file.name, &drawing));
                }
                Err(e) => errors.push(FileError {
                    file: file.name.clone(),
                    error: format!("{e:#}"),
                }),
            }
        }
        self.folder = Some(MemFolder {
            label: label.unwrap_or_else(|| format!("열린 도면 ({}개)", files.len())),
            attrs: group_attr_rows(files.len(), rows, errors.clone()),
            texts,
            errors,
            files,
            sidecars,
        });
        Ok(json!({ "opened_tab": null, "workspace": self.workspace_json() }))
    }

    /// `DELETE /api/tabs/{id}`.
    pub fn close_tab(&mut self, id: &str) -> MemResult<Value> {
        let Some(at) = self.tabs.iter().position(|tab| tab.id == id) else {
            return Err(not_found(format!("no tab {id}")));
        };
        self.tabs.remove(at);
        Ok(json!({ "workspace": self.workspace_json() }))
    }

    /// `POST /api/tabs/{id}/swap`: compare the two drawings of a Diff tab the other way round, in
    /// a tab with a new id at the same place.
    pub fn swap_tab(&mut self, id: &str) -> MemResult<Value> {
        let Some(at) = self.tabs.iter().position(|tab| tab.id == id) else {
            return Err(not_found(format!("no tab {id}")));
        };
        let tab = &self.tabs[at];
        let (Some(old_name), Some(old_bytes)) = (&tab.core.old_file_name, &tab.old_source_bytes)
        else {
            return Err(bad_request("this tab does not compare two drawings"));
        };
        let old = (tab.core.file_name.as_str(), tab.source_bytes.clone());
        let swapped = load_tab(
            (old_name, old_bytes.clone()),
            Some(old),
            None,
            tab.unit,
            None,
        )?;
        self.tabs.remove(at);
        let tab_id = self.insert(at, swapped);
        Ok(json!({ "tab_id": tab_id, "workspace": self.workspace_json() }))
    }

    /// `POST /api/tabs/{id}/unit`: read the drawings of a tab again as drawn in `unit` (`mm`,
    /// `cm`, `m`, `in`, or `ft`), and answer its new `/api/info`. The tab keeps its id and its
    /// `storage_key`, and with them its markup and photos, and it keeps its edits.
    pub fn set_tab_unit(&mut self, id: &str, unit: &str) -> MemResult<Value> {
        let Some(unit) = Unit::from_cli_str(unit) else {
            return Err(bad_request("unit must be mm, cm, m, in, or ft"));
        };
        let Some(at) = self.tabs.iter().position(|tab| tab.id == id) else {
            return Err(not_found(format!("no tab {id}")));
        };
        let tab = &self.tabs[at];
        // An edited drawing is no longer the one that was sent.
        if let Some(edit) = &tab.core.edit {
            let core = self.edited_core(tab, edit.clone(), Some(unit));
            let tab = &mut self.tabs[at];
            (tab.core, tab.unit) = (core, Some(unit));
            return Ok(tab.core.info.clone());
        }
        let new = (tab.core.file_name.as_str(), tab.source_bytes.clone());
        let old = tab
            .core
            .old_file_name
            .as_deref()
            .zip(tab.old_source_bytes.clone());
        // A drawing of the open folder is read again with what it names there.
        let key = Some(tab.storage_key.clone());
        let mut reloaded = match self.folder_entry(tab) {
            Some((folder, entry)) => {
                let mut resolve = folder_resolver(&folder.files, &folder.sidecars, &entry.name);
                let new = (entry.name.as_str(), new.1);
                load_tab(new, old, key, Some(unit), Some(&mut resolve))?
            }
            None => load_tab(new, old, key, Some(unit), None)?,
        };
        reloaded.id = id.to_owned();
        reloaded.core.info["tab_id"] = json!(id);
        let info = reloaded.core.info.clone();
        self.tabs[at] = reloaded;
        Ok(info)
    }

    /// `POST /api/folder/open`: open the drawing `file` of the open folder as a tab, or name the
    /// tab that already shows it.
    pub fn open_folder_file(&mut self, file: &str) -> MemResult<Value> {
        let entry = self.folder.as_ref().and_then(|folder| {
            let entry = folder.files.iter().find(|entry| entry.name == file)?;
            Some((folder, entry))
        });
        let Some((folder, entry)) = entry else {
            return Err(not_found(format!("no {file} in the open folder")));
        };
        let is_open =
            |tab: &&MemTab| tab.storage_key == entry.storage_key && tab.old_source_bytes.is_none();
        let tab_id = match self.tabs.iter().find(is_open) {
            Some(open) => open.id.clone(),
            None => {
                let key = Some(entry.storage_key.clone());
                let sent = (entry.name.as_str(), entry.bytes.clone());
                let tab = {
                    let mut resolve = folder_resolver(&folder.files, &folder.sidecars, sent.0);
                    load_tab(sent, None, key, None, Some(&mut resolve))?
                };
                self.insert(self.tabs.len(), tab)
            }
        };
        Ok(json!({ "tab_id": tab_id, "workspace": self.workspace_json() }))
    }

    /// `GET /api/info`.
    pub fn info_json(&self, tab: Option<&str>) -> MemResult<Value> {
        Ok(self.tab(tab)?.core.info.clone())
    }

    /// `GET /api/table`: the rows of one table of a tab, paged as `cad_tables` pages them.
    pub fn table_json(
        &self,
        tab: Option<&str>,
        table: usize,
        offset: Option<usize>,
        limit: Option<usize>,
    ) -> MemResult<Value> {
        let tables = &self.tab(tab)?.core.tables;
        let limit = limit.unwrap_or(TABLE_PAGE_ROWS);
        table_page_json(tables, table, offset.unwrap_or(0), limit).map_err(bad_request)
    }

    /// `GET /api/viewport`: the `CADV` payload of `view`.
    #[allow(clippy::too_many_arguments)]
    pub fn viewport_cadv(
        &self,
        tab: Option<&str>,
        view: Aabb,
        px_w: u32,
        px_h: u32,
        mode: Option<&str>,
        layers: Option<&str>,
        layout: Option<&str>,
        plot_style: Option<&str>,
    ) -> MemResult<Vec<u8>> {
        let tab = self.tab(tab)?;
        let (view, shown) = (finite_view(view)?, shown(mode, layers, layout)?);
        let layout = resolve_layout(&tab.core.drawing, layout).map_err(bad_request)?;
        let (core, plot) = (&tab.core, self.plot_style(plot_style)?);
        Ok(viewport_cadv(
            core, view, px_w, px_h, &shown, OVERSCAN, layout, &plot,
        ))
    }

    /// `GET /api/pick`.
    #[allow(clippy::too_many_arguments)]
    pub fn pick_json(
        &self,
        tab: Option<&str>,
        x: f64,
        y: f64,
        tol: f64,
        mode: Option<&str>,
        layers: Option<&str>,
        layout: Option<&str>,
    ) -> MemResult<Value> {
        let tab = self.tab(tab)?;
        let at = Point::new(x, y);
        let near = finite_view(Aabb::from_point(at).expand(tol))?;
        let shown = shown(mode, layers, layout)?;
        let layout = resolve_layout(&tab.core.drawing, layout).map_err(bad_request)?;
        let hit = pick_entity(&tab.core, at, tol, near, &shown, layout);
        Ok(json!({ "hit": hit }))
    }

    /// Run `step` on the edit session of a tab, which is one drawing shown in Model Space, and
    /// show its document in the tab from then on.
    fn edit_tab<T: serde::Serialize>(
        &mut self,
        tab: Option<&str>,
        layout: Option<&str>,
        step: impl FnOnce(&mut EditSession) -> anyhow::Result<T>,
    ) -> MemResult<Value> {
        let at = self.tab_at(tab)?;
        let tab = &self.tabs[at];
        check_editable(&tab.core, layout).map_err(bad_request)?;
        let mut edit = tab.session()?;
        let before = edit.current_rev_id();
        let summary = step(&mut edit).map_err(|e| bad_request(format!("{e:#}")))?;
        if edit.current_rev_id() == before {
            return Ok(json!(summary));
        }
        let core = self.edited_core(tab, edit, tab.unit);
        self.tabs[at].core = core;
        Ok(json!(summary))
    }

    pub fn mesh3d_bundle(&self, tab: Option<&str>) -> MemResult<Vec<u8>> {
        self.tab(tab)?.core.mesh_envelope().map_err(bad_request)
    }

    pub fn extrude_3d_bundle(&self, tab: Option<&str>, body: &str) -> MemResult<Vec<u8>> {
        let opts = parse_extrude_options(body).map_err(bad_request)?;
        let result = extrude_tab_to_mesh3d(&self.tab(tab)?.core, &opts).map_err(bad_request)?;
        result.to_http_envelope().map_err(internal)
    }

    pub fn lint_json(&self, tab: Option<&str>, profile: &str) -> MemResult<Value> {
        let profile = profile.parse().map_err(bad_request)?;
        Ok(self.tab(tab)?.core.lint_profile(profile).info_json())
    }

    pub fn run_script(&mut self, tab: Option<&str>, body: &str) -> MemResult<Value> {
        let body: ScriptRequest = serde_json::from_str(body).map_err(bad_request)?;
        let mut result = self.edit_tab(tab, None, |session| {
            let (report, edit) = cad::script::run_script(session, &body.script)?;
            Ok(json!({"report":report,"edit":edit}))
        })?;
        result["info"] = self.tab(tab)?.core.info.clone();
        Ok(result)
    }

    fn open_generated(&mut self, generated: GeneratedTab) -> Value {
        let GeneratedTab {
            mut core,
            bytes,
            mut response,
        } = generated;
        let storage_key = format!("{}/{}", &sha256_hex(&bytes)[..16], core.file_name);
        core.info["content_key"] = json!(storage_key);
        let tab = MemTab {
            id: String::new(),
            storage_key,
            source_bytes: bytes.into(),
            old_source_bytes: None,
            unit: Some(core.drawing.unit),
            core,
            parsed: OnceLock::new(),
        };
        let at = self.tabs.len();
        response["tab_id"] = json!(self.insert(at, tab));
        response["info"] = self.tabs[at].core.info.clone();
        response["workspace"] = self.workspace_json();
        response
    }

    fn coord_overlay(&self, id: Option<&str>) -> MemResult<Option<&TabCore>> {
        id.map(|id| self.tab(Some(id)).map(|t| &t.core)).transpose()
    }

    fn coord_layers(
        &self,
        tab: Option<&str>,
        overlay: Option<&str>,
    ) -> MemResult<cad::workspace::CoordLayersResponse> {
        coord_layers_for_tabs(&self.tab(tab)?.core, self.coord_overlay(overlay)?)
            .map_err(bad_request)
    }

    fn coord_report(
        &self,
        tab: Option<&str>,
        body: &str,
        lang: Option<&str>,
    ) -> MemResult<coord::CoordReport> {
        let req = parse_coord_run_request(body).map_err(bad_request)?;
        coord_tabs(
            &self.tab(tab)?.core,
            self.coord_overlay(req.overlay_tab.as_deref())?,
            &req.options,
            parse_or_default("lang", lang)?,
        )
        .map_err(bad_request)
    }

    pub fn coord_layers_json(&self, tab: Option<&str>, overlay: Option<&str>) -> MemResult<String> {
        serde_json::to_string(&self.coord_layers(tab, overlay)?).map_err(|e| MemError::new(500, e))
    }

    pub fn coord_layers_paged_json(
        &self,
        tab: Option<&str>,
        overlay: Option<&str>,
        offset: usize,
        limit: Option<usize>,
        max_bytes: usize,
    ) -> MemResult<String> {
        let layers = self.coord_layers(tab, overlay)?;
        coord_page_json(
            &coord::page_coord_layers(&layers.base, &layers.overlay, offset, limit, max_bytes),
            max_bytes,
        )
        .map_err(bad_request)
    }

    pub fn coord_json(
        &self,
        tab: Option<&str>,
        body: &str,
        lang: Option<&str>,
    ) -> MemResult<String> {
        serde_json::to_string(&self.coord_report(tab, body, lang)?)
            .map_err(|e| MemError::new(500, e))
    }

    pub fn coord_paged_json(
        &self,
        tab: Option<&str>,
        body: &str,
        lang: Option<&str>,
        offset: usize,
        limit: Option<usize>,
        max_bytes: usize,
    ) -> MemResult<String> {
        let report = self.coord_report(tab, body, lang)?;
        coord_page_json(
            &coord::page_coord_run(&report, offset, limit, max_bytes),
            max_bytes,
        )
        .map_err(bad_request)
    }

    pub fn export_coord_xlsx(
        &self,
        tab: Option<&str>,
        body: &str,
        lang: Option<&str>,
    ) -> MemResult<Vec<u8>> {
        coord::coord_xlsx_bytes_with_lang(&self.coord_report(tab, body, lang)?).map_err(internal)
    }

    pub fn coord_revclouds(
        &mut self,
        tab: Option<&str>,
        layout: Option<&str>,
        body: &str,
        lang: Option<&str>,
    ) -> MemResult<String> {
        let req = parse_coord_revcloud_request(body).map_err(bad_request)?;
        let lang = parse_or_default("lang", lang)?;
        let base = &self.tab(tab)?.core;
        let overlay = self.coord_overlay(req.overlay_tab.as_deref())?;
        check_editable(base, layout).map_err(bad_request)?;
        let ops = if req.selected.is_empty() {
            Vec::new()
        } else {
            coord_revcloud_ops_for_tabs(base, overlay, &req, lang)
                .map_err(|e| match e {
                    RevcloudError::BadRequest(msg) => bad_request(msg),
                    RevcloudError::Conflict(msg) => MemError::new(409, msg),
                })?
                .1
        };
        let edit = if ops.is_empty() {
            Value::Null
        } else {
            self.edit_tab(tab, layout, |e| e.apply_batch(&ops))?
        };
        Ok(json!({"applied":ops.len(), "edit":edit, "info":self.tab(tab)?.core.info}).to_string())
    }

    pub fn diff_revclouds(&mut self, tab: Option<&str>, opts_json: &str) -> MemResult<Value> {
        let opts = serde_json::from_str(opts_json).map_err(bad_request)?;
        let tab = self.tab(tab)?;
        let generated =
            GeneratedTab::revclouds(&tab.core, tab.session()?, &opts).map_err(bad_request)?;
        Ok(self.open_generated(generated))
    }

    pub fn import_pdf(
        &mut self,
        tab: Option<&str>,
        name: &str,
        pdf_bytes: &[u8],
        opts_json: &str,
    ) -> MemResult<Value> {
        let opts = serde_json::from_str(opts_json).map_err(bad_request)?;
        if tab.is_none() {
            return Ok(self
                .open_generated(GeneratedTab::pdf(name, pdf_bytes, &opts).map_err(bad_request)?));
        }
        let unit = self.tab(tab)?.core.drawing.unit;
        let mut result = self.edit_tab(tab, None, |session| {
            let (summary, edit) =
                cad::pdf_import::import_pdf_into_session(session, unit, pdf_bytes, &opts)?;
            Ok(json!({"summary":summary,"edit":edit}))
        })?;
        result["workspace"] = self.workspace_json();
        result["tab_id"] = json!(tab);
        result["info"] = self.tab(tab)?.core.info.clone();
        Ok(result)
    }

    /// `POST /api/edit`: apply the `ops` of the JSON `body` to the Model Space of a tab as one
    /// undo step, or none of them. Its `visible_layers` are the layers the page shows.
    pub fn edit(
        &mut self,
        tab: Option<&str>,
        layout: Option<&str>,
        body: &str,
    ) -> MemResult<Value> {
        let body: EditBody = serde_json::from_str(body).map_err(bad_request)?;
        self.edit_tab(tab, layout.filter(|_| !body.allows_paper()), |edit| {
            body.apply(edit)
        })
    }

    pub fn restore_draft(&mut self, tab: Option<&str>, bytes: &[u8]) -> MemResult<Value> {
        let at = self.tab_at(tab)?;
        let tab = &self.tabs[at];
        check_editable(&tab.core, None).map_err(bad_request)?;
        let mut edit = tab.session()?;
        edit.restore_draft(bytes).map_err(bad_request)?;
        let unit = Some(tab.core.drawing.unit);
        self.tabs[at].core = self.edited_core(tab, edit, unit);
        self.tabs[at].unit = unit;
        Ok(json!({"info":self.tabs[at].core.info,"dirty":true}))
    }

    pub fn mark_saved(&mut self, tab: Option<&str>, body: &str) -> MemResult<Value> {
        let req: SavedRevision = serde_json::from_str(body).map_err(bad_request)?;
        let at = self.tab_at(tab)?;
        self.tabs[at]
            .core
            .mark_saved_rev(req.rev_id)
            .map_err(bad_request)
    }

    pub fn rev_id(&self, tab: Option<&str>) -> MemResult<u64> {
        Ok(self
            .tab(tab)?
            .core
            .edit
            .as_ref()
            .map_or(0, EditSession::current_rev_id))
    }

    pub fn wblock(&self, tab: Option<&str>, body: &str) -> MemResult<(Vec<u8>, usize)> {
        let req: WblockRequest = serde_json::from_str(body).map_err(bad_request)?;
        req.bytes(&self.tab(tab)?.session()?).map_err(bad_request)
    }

    pub fn audit(&mut self, tab: Option<&str>, body: &str) -> MemResult<Value> {
        let req: AuditRequest = serde_json::from_str(body).map_err(bad_request)?;
        let op = cad::edit::EditOp::Audit { fix: req.fix };
        if !req.fix {
            let summary = self
                .tab(tab)?
                .session()?
                .apply_batch(&[op])
                .map_err(bad_request)?;
            return Ok(json!({"report":summary.audit}));
        }
        let edit = self.edit_tab(tab, None, |e| e.apply_batch(&[op]))?;
        Ok(json!({"report":edit["audit"],"edit":edit,"info":self.tab(tab)?.core.info}))
    }

    pub fn publish(&self, body: &str) -> MemResult<Vec<u8>> {
        let req: PublishRequest = serde_json::from_str(body).map_err(bad_request)?;
        if req.scope == Scope::Tab {
            return req
                .pdf(
                    [&self.tab(req.tab.as_deref())?.core.drawing],
                    &self.plot_styles,
                )
                .map_err(bad_request);
        }
        let folder = self
            .folder
            .as_ref()
            .ok_or_else(|| bad_request("no folder is open"))?;
        let mut files: Vec<_> = folder.files.iter().collect();
        files.sort_by_key(|f| &f.name);
        let drawings = files
            .into_iter()
            .map(|f| {
                if let Some(t) = self
                    .tabs
                    .iter()
                    .find(|t| t.storage_key == f.storage_key && t.core.edit.is_some())
                {
                    return Ok(std::borrow::Cow::Borrowed(&t.core.drawing));
                }
                let mut resolve = folder_resolver(&folder.files, &folder.sidecars, &f.name);
                load_drawing_bytes_with_resolver(&f.name, &f.bytes, None, &mut resolve)
                    .map(std::borrow::Cow::Owned)
                    .map_err(|e| bad_request(format!("{}: {e}", f.name)))
            })
            .collect::<MemResult<Vec<_>>>()?;
        req.pdf(drawings.iter().map(|d| d.as_ref()), &self.plot_styles)
            .map_err(bad_request)
    }

    /// `POST /api/edit/undo`.
    pub fn edit_undo(&mut self, tab: Option<&str>, layout: Option<&str>) -> MemResult<Value> {
        self.edit_tab(tab, layout, EditSession::undo)
    }

    /// `POST /api/edit/redo`.
    pub fn edit_redo(&mut self, tab: Option<&str>, layout: Option<&str>) -> MemResult<Value> {
        self.edit_tab(tab, layout, EditSession::redo)
    }

    /// `GET /api/snap`: the object snap of a cursor in Model Space, or `null`.
    pub fn snap_json(&self, tab: Option<&str>, params: &SnapParams) -> MemResult<Value> {
        snap_json(&self.tab(tab)?.core.drawing, params).map_err(bad_request)
    }

    /// The tab a selection is for: one drawing, in Model Space.
    fn editable(&self, tab: Option<&str>, layout: Option<&str>) -> MemResult<&MemTab> {
        let tab = self.tab(tab)?;
        check_editable(&tab.core, layout).map_err(bad_request)?;
        Ok(tab)
    }

    /// `GET /api/select-box`: the top-level entities a selection box takes, with their grips.
    pub fn select_box_json(
        &self,
        tab: Option<&str>,
        layout: Option<&str>,
        params: &BoxParams,
    ) -> MemResult<Value> {
        let tab = self.editable(tab, layout)?;
        select_box_json(&tab.core.drawing, &tab.session()?, params).map_err(bad_request)
    }

    /// `GET /api/grips`: the grips of one top-level entity.
    pub fn grips_json(
        &self,
        tab: Option<&str>,
        layout: Option<&str>,
        handle: &str,
    ) -> MemResult<Value> {
        let tab = self.editable(tab, layout)?;
        grips_json(&tab.session()?, handle).map_err(bad_request)
    }

    /// `GET /api/query`: the entities of Model Space that `filter` keeps inside `bbox`, which
    /// is `min_x,min_y,max_x,max_y`, a page at a time.
    pub fn query_json(
        &self,
        tab: Option<&str>,
        bbox: Option<&str>,
        mut filter: EntityQuery,
    ) -> MemResult<Value> {
        filter.bbox = bbox.map(parse_bbox).transpose().map_err(bad_request)?;
        Ok(query_entities(&self.tab(tab)?.core.drawing, &filter))
    }

    /// Block attributes of one tab, or the ones read with the open folder, which needs no tab.
    fn attrs(&self, scope: Scope, tab: Option<&str>) -> MemResult<AttrsReport> {
        if scope == Scope::Tab {
            let tab = self.tab(tab)?;
            return Ok(attrs_from_drawing(&tab.core.file_name, &tab.core.drawing));
        }
        Ok(self.folder.as_ref().map_or_else(
            || group_attr_rows(0, Vec::new(), Vec::new()),
            |folder| folder.attrs.clone(),
        ))
    }

    /// `GET /api/attrs`.
    pub fn attrs_json(&self, scope: Option<&str>, tab: Option<&str>) -> MemResult<Value> {
        Ok(json!(self.attrs(parse_or_default("scope", scope)?, tab)?))
    }

    /// `GET /api/grep`: texts containing `q`, whatever their letter case, in one tab or in the
    /// open folder.
    pub fn grep_json(&self, q: &str, scope: Option<&str>, tab: Option<&str>) -> MemResult<Value> {
        if q.is_empty() {
            return Err(bad_request("the text to search for is empty"));
        }
        if parse_or_default::<Scope>("scope", scope)? == Scope::Tab {
            let core = &self.tab(tab)?.core;
            return Ok(json!(grep_drawing(&core.file_name, &core.drawing, q)));
        }
        let folder = self.folder.as_ref();
        let needle = q.to_lowercase();
        let texts = folder.into_iter().flat_map(|folder| &folder.texts);
        let matches = texts.filter(|m| m.text.to_lowercase().contains(&needle));
        Ok(json!(GrepReport {
            matches: matches.cloned().collect(),
            files_scanned: folder.map_or(0, |folder| folder.files.len()),
            errors: folder.map_or_else(Vec::new, |folder| folder.errors.clone()),
            query: q.to_owned(),
        }))
    }

    /// The markup of `tab` and its ETag, or an empty one without an ETag when none was saved.
    fn markup(&self, tab: &MemTab) -> anyhow::Result<(MarkupFile, Option<String>)> {
        let Some(bytes) = self.markups.get(&tab.storage_key) else {
            let file = MarkupFile {
                schema_version: 1,
                drawing_file: tab.core.file_name.clone(),
                unit: tab.core.drawing.unit,
                defects: Vec::new(),
            };
            return Ok((file, None));
        };
        Ok((serde_json::from_slice(bytes)?, Some(sha256_hex(bytes))))
    }

    /// `GET /api/markup`.
    pub fn get_markup(&self, tab: Option<&str>) -> MemResult<Value> {
        let (file, etag) = self.markup(self.tab(tab)?).map_err(internal)?;
        Ok(json!({ "etag": etag, "file": file }))
    }

    /// `PUT /api/markup`: replace the markup with the JSON `body` if the condition holds, which
    /// is `If-Match: <etag>` for the markup that was loaded or `If-None-Match: *` for none yet.
    pub fn put_markup(
        &mut self,
        tab: Option<&str>,
        if_match: Option<&str>,
        if_none_match: Option<&str>,
        body: &str,
    ) -> MemResult<Value> {
        let tab = self.tab(tab)?;
        let expected = match (if_match, if_none_match.map(str::trim)) {
            (Some(etag), _) => Some(etag.trim().trim_matches('"').to_string()),
            (None, Some("*")) => None,
            _ => {
                let condition =
                    "send If-Match: <etag> to update the markup, or If-None-Match: * to create it";
                return Err(bad_request(condition));
            }
        };
        let markup: MarkupFile = serde_json::from_str(body).map_err(bad_request)?;
        let name = &tab.core.file_name;
        for photo in markup.defects.iter().filter_map(|d| d.photo_path.as_ref()) {
            validate_relative_photo_path(name, photo).map_err(bad_request)?;
        }
        check_owner_name(name, &markup.drawing_file).map_err(|e| MemError::new(409, e))?;
        let actual = self.markups.get(&tab.storage_key).map(|b| sha256_hex(b));
        if actual != expected {
            let changed = "markup changed since it was loaded; reload before saving";
            return Err(MemError::new(412, changed));
        }
        let bytes = serde_json::to_vec_pretty(&markup).map_err(|e| internal(e.into()))?;
        let etag = sha256_hex(&bytes);
        self.markups.insert(tab.storage_key.clone(), bytes);
        Ok(json!({ "etag": etag }))
    }

    /// `POST /api/photos`: keep a field photo upright as a JPEG of at most 1600 px, and return
    /// the `photo_path` a defect refers to it by. The name holds a hash of the content, so a
    /// replacement never overwrites the photo the markup still refers to.
    pub fn upload_photo(
        &mut self,
        tab: Option<&str>,
        defect_id: &str,
        raw_bytes: &[u8],
    ) -> MemResult<Value> {
        let tab = self.tab(tab)?;
        let jpeg = encode_field_photo(raw_bytes).map_err(|e| bad_request(format!("{e:#}")))?;
        let id = sanitize_name(defect_id, "photo");
        let name = format!("{id}_{}.jpg", &sha256_hex(&jpeg)[..8]);
        let photo_path = format!("{}/{name}", photos_dir_name(&tab.core.file_name));
        self.photos.insert((tab.storage_key.clone(), name), jpeg);
        Ok(json!({ "photo_path": photo_path }))
    }

    /// `PUT /api/photos/{name}`: put the stored JPEG `bytes` of a photo back under the `name` it
    /// had, as they are, for markup the page kept from an earlier visit. A `name` that is not a
    /// plain file name is refused.
    pub fn restore_photo(
        &mut self,
        tab: Option<&str>,
        name: &str,
        bytes: Vec<u8>,
    ) -> MemResult<Value> {
        let tab = self.tab(tab)?;
        let file = &tab.core.file_name;
        let photo_path = format!("{}/{name}", photos_dir_name(file));
        let name = validate_relative_photo_path(file, &photo_path).map_err(bad_request)?;
        self.photos.insert((tab.storage_key.clone(), name), bytes);
        Ok(json!({ "photo_path": photo_path }))
    }

    /// `GET /api/photos/{name}`: the stored JPEG. `name` is the URL-decoded path segment.
    pub fn get_photo(&self, tab: Option<&str>, name: &str) -> MemResult<Vec<u8>> {
        let tab = self.tab(tab)?;
        let file = &tab.core.file_name;
        let relative = format!("{}/{name}", photos_dir_name(file));
        let name = validate_relative_photo_path(file, &relative).map_err(bad_request)?;
        let key = (tab.storage_key.clone(), name);
        let photo = self.photos.get(&key).cloned();
        photo.ok_or_else(|| not_found(format!("no photo {}", key.1)))
    }

    /// `POST /api/export`: the bytes of the export `kind`. The attributes of the open folder need
    /// no tab. `timestamp_utc` is the time now as `YYYY-MM-DDTHH:MM:SSZ`, which a `.docx` holds.
    /// `layout` is the Paper Space layout a `drawing_pdf` prints; other kinds do not read it.
    /// `plot_style` is what the PDFs of the drawing are plotted with.
    #[allow(clippy::too_many_arguments)]
    pub fn export_bytes(
        &self,
        kind: &str,
        scope: Option<&str>,
        tab: Option<&str>,
        timestamp_utc: &str,
        lang: Option<&str>,
        layout: Option<&str>,
        plot_style: Option<&str>,
        profile: Option<&str>,
    ) -> MemResult<Vec<u8>> {
        let profile = profile.map(str::parse).transpose().map_err(bad_request)?;
        let kind: ExportKind = parse("kind", kind)?;
        let scope = parse_or_default("scope", scope)?;
        let lang: ReportLang = parse_or_default("lang", lang)?;
        if kind == ExportKind::AttrsXlsx && scope == Scope::Folder {
            return attrs_xlsx_bytes_with_lang(&self.attrs(scope, None)?, lang).map_err(internal);
        }
        let tab = self.tab(tab)?;
        let report = ReportOptions {
            timestamp_utc: Some(timestamp_utc.to_owned()),
            lang,
            ..ReportOptions::default()
        };
        let markup = || Ok(self.markup(tab)?.0);
        let photo = |photo_path: &str| {
            let name = validate_relative_photo_path(&tab.core.file_name, photo_path)?;
            let photo = self.photos.get(&(tab.storage_key.clone(), name));
            photo
                .cloned()
                .ok_or_else(|| anyhow!("the photo is not in this session"))
        };
        let layout = layout.filter(|_| kind == ExportKind::DrawingPdf);
        let layout = resolve_layout(&tab.core.drawing, layout).map_err(bad_request)?;
        let plot = self.plot_style(plot_style)?;
        let bytes = export_tab_bytes(
            kind, profile, &tab.core, layout, &report, &plot, markup, photo,
        );
        bytes.map_err(export_error)
    }

    /// `POST /api/export` of the kind `modified_dwg`: the DWG file of an edited tab, and the
    /// count its header `X-Cad-Dwg-Diagnostics` carries.
    pub fn export_dwg(&self, tab: Option<&str>) -> MemResult<(Vec<u8>, usize)> {
        modified_dwg_bytes(&self.tab(tab)?.core).map_err(export_error)
    }
}

#[cfg(test)]
#[test]
fn extrusion_in_memory() {
    let mut edit = EditSession::new_blank(Unit::Millimeters);
    let ops = json!([
        {"op":"add_line","layer":"S-BEAM","x1":500,"y1":0,"x2":500,"y2":2000},
        {"op":"add_line","layer":"M-PIPE","x1":0,"y1":500,"x2":2000,"y2":500},
        {"op":"add_line","layer":"A-WALL","x1":0,"y1":0,"x2":2000,"y2":0}
    ]);
    edit.apply_batch(&serde_json::from_value::<Vec<_>>(ops).unwrap())
        .unwrap();
    let plan = edit.export_dxf_bytes().unwrap();
    let mut ws = MemWorkspace::default();
    ws.open_file("base.dxf", &plan).unwrap();
    let id = Some("t1");
    assert!(!ws.extrude_3d_bundle(id, "").unwrap().is_empty());
    ws.open_diff("old.dxf", &plan, "new.dxf", &plan).unwrap();
    assert_eq!(
        ws.extrude_3d_bundle(Some("t2"), "{}").unwrap_err().status,
        400
    );
}

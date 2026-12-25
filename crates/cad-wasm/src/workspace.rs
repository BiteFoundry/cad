//! The workspace of `cad serve` held in memory, for a browser that keeps no file: tabs, the open
//! folder, markup with ETags, field photos, and exports answer as the HTTP API of `src/serve.rs`
//! does, with its status codes in [`MemError`].

use std::collections::{HashMap, HashSet};
use std::fmt::Display;
use std::sync::Arc;

use anyhow::anyhow;
use cad::attrs::{
    AttrsReport, attrs_from_drawing, attrs_xlsx_bytes_with_lang, drawing_attr_rows, group_attr_rows,
};
use cad::grep::{GrepMatch, GrepReport, collect_drawing_texts, grep_drawing};
use cad::load::load_drawing_bytes;
use cad::markup::{
    MarkupFile, check_owner_name, encode_field_photo, photos_dir_name, sha256_hex,
    validate_relative_photo_path,
};
use cad::model::{FileError, Unit};
use cad::report::{ReportLang, ReportOptions};
use cad::spatial::{Aabb, Point};
use cad::workspace::{
    ExportError, ExportKind, Scope, TABLE_PAGE_ROWS, TabCore, Visibility, build_tab_core,
    dedup_folder_name, export_tab_bytes, folder_upload_name, is_cad_name, pick_entity,
    resolve_layout, sanitize_name, table_page_json, viewport_cadv,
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
}

/// The folder being sent, file by file.
#[derive(Default)]
struct StagingFolder {
    label: Option<String>,
    /// Each path below the folder, with the bytes of the file.
    files: Vec<(String, Vec<u8>)>,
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
}

/// A drawing as the page sent it: its file name there, and its bytes.
type Sent<'a> = (&'a str, Arc<[u8]>);

/// Read a drawing, and the older revision it is compared with, into a tab that
/// [`MemWorkspace::insert`] then gives its id. An upload is kept under
/// `<content hash>/<name>`: two revisions with one name stay apart, and the same file sent again
/// finds its markup. A drawing of the open folder has the `storage_key` of its folder entry.
/// Either way `/api/info` names that `<content hash>/<name>` as `content_key`, which stays the
/// same when the page is loaded again: the page keeps saved markup under it.
fn load_tab(
    new: Sent,
    old: Option<Sent>,
    storage_key: Option<String>,
    unit: Option<Unit>,
) -> MemResult<MemTab> {
    let load = |(sent_as, bytes): &Sent| {
        let name = sanitize_name(sent_as, "drawing");
        if !is_cad_name(&name) {
            let message = format!("{name} is not a .dwg or .dxf drawing");
            return Err(bad_request(message));
        }
        load_drawing_bytes(&name, bytes, unit).map_err(|e| bad_request(format!("{e:#}")))
    };
    let drawing = load(&new)?;
    let old_drawing = old.as_ref().map(load).transpose()?;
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
    })
}

impl MemWorkspace {
    /// Use the font file `bytes` for the text of PDF and report exports, returning its face count.
    pub fn register_font(&mut self, bytes: Vec<u8>) -> MemResult<usize> {
        cad::fonts::register_font_bytes(bytes).map_err(bad_request)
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
        json!({
            "tabs": self.tabs.iter().map(tab).collect::<Vec<_>>(),
            "folder": self.folder.as_ref().map(folder),
        })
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

    /// The tab `id`, or the first tab without an id.
    fn tab(&self, id: Option<&str>) -> MemResult<&MemTab> {
        let tab = match id {
            Some(id) => self.tabs.iter().find(|tab| tab.id == id),
            None => self.tabs.first(),
        };
        tab.ok_or_else(|| match id {
            Some(id) => not_found(format!("no tab {id}")),
            None => not_found("no drawing is open"),
        })
    }

    fn opened(&mut self, tab: MemTab) -> Value {
        let id = self.insert(self.tabs.len(), tab);
        json!({ "opened_tab": id, "workspace": self.workspace_json() })
    }

    /// `POST /api/open` with `file`: open one drawing as a tab.
    pub fn open_file(&mut self, name: &str, bytes: &[u8]) -> MemResult<Value> {
        let tab = load_tab((name, bytes.into()), None, None, None)?;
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
        let tab = load_tab((new_name, new_bytes.into()), Some(old), None, None)?;
        Ok(self.opened(tab))
    }

    /// `POST /api/open` with `mode=folder`, in three steps: this one starts a folder that may be
    /// labelled `folder_name`, [`Self::push_folder_file`] sends each file, and
    /// [`Self::finish_folder`] opens it.
    pub fn begin_folder(&mut self, folder_name: Option<String>) {
        self.staging_folder = Some(StagingFolder {
            label: folder_name,
            files: Vec::new(),
        });
    }

    /// One file of the folder being sent, under its `path` below the folder.
    pub fn push_folder_file(&mut self, path: &str, bytes: Vec<u8>) {
        let staging = self.staging_folder.get_or_insert_default();
        staging.files.push((path.to_owned(), bytes));
    }

    /// Open the folder that was sent, reading every drawing once for its attributes and its texts.
    /// The folder that was open stays when none of the files is a drawing.
    pub fn finish_folder(&mut self) -> MemResult<Value> {
        let StagingFolder { label, files: sent } = self.staging_folder.take().unwrap_or_default();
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
        let (mut rows, mut texts, mut errors) = (Vec::new(), Vec::new(), Vec::new());
        for file in &files {
            match load_drawing_bytes(&file.name, &file.bytes, None) {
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
        let swapped = load_tab((old_name, old_bytes.clone()), Some(old), None, tab.unit)?;
        self.tabs.remove(at);
        let tab_id = self.insert(at, swapped);
        Ok(json!({ "tab_id": tab_id, "workspace": self.workspace_json() }))
    }

    /// `POST /api/tabs/{id}/unit`: read the drawings of a tab again as drawn in `unit` (`mm`,
    /// `cm`, `m`, `in`, or `ft`), and answer its new `/api/info`. The tab keeps its id and its
    /// `storage_key`, and with them its markup and photos.
    pub fn set_tab_unit(&mut self, id: &str, unit: &str) -> MemResult<Value> {
        let Some(unit) = Unit::from_cli_str(unit) else {
            return Err(bad_request("unit must be mm, cm, m, in, or ft"));
        };
        let Some(at) = self.tabs.iter().position(|tab| tab.id == id) else {
            return Err(not_found(format!("no tab {id}")));
        };
        let tab = &self.tabs[at];
        let new = (tab.core.file_name.as_str(), tab.source_bytes.clone());
        let old = tab
            .core
            .old_file_name
            .as_deref()
            .zip(tab.old_source_bytes.clone());
        let mut reloaded = load_tab(new, old, Some(tab.storage_key.clone()), Some(unit))?;
        reloaded.id = id.to_owned();
        reloaded.core.info["tab_id"] = json!(id);
        let info = reloaded.core.info.clone();
        self.tabs[at] = reloaded;
        Ok(info)
    }

    /// `POST /api/folder/open`: open the drawing `file` of the open folder as a tab, or name the
    /// tab that already shows it.
    pub fn open_folder_file(&mut self, file: &str) -> MemResult<Value> {
        let files = self.folder.iter().flat_map(|folder| &folder.files);
        let Some(entry) = files.into_iter().find(|entry| entry.name == file) else {
            return Err(not_found(format!("no {file} in the open folder")));
        };
        let is_open =
            |tab: &&MemTab| tab.storage_key == entry.storage_key && tab.old_source_bytes.is_none();
        let tab_id = match self.tabs.iter().find(is_open) {
            Some(open) => open.id.clone(),
            None => {
                let key = Some(entry.storage_key.clone());
                let tab = load_tab((&entry.name, entry.bytes.clone()), None, key, None)?;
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
    ) -> MemResult<Vec<u8>> {
        let tab = self.tab(tab)?;
        let (view, shown) = (finite_view(view)?, shown(mode, layers, layout)?);
        let layout = resolve_layout(&tab.core.drawing, layout).map_err(bad_request)?;
        let cadv = viewport_cadv(&tab.core, view, px_w, px_h, &shown, OVERSCAN, layout);
        Ok(cadv)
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
    pub fn export_bytes(
        &self,
        kind: &str,
        scope: Option<&str>,
        tab: Option<&str>,
        timestamp_utc: &str,
        lang: Option<&str>,
        layout: Option<&str>,
    ) -> MemResult<Vec<u8>> {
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
        let bytes = export_tab_bytes(kind, &tab.core, layout, &report, markup, photo);
        bytes.map_err(|e| match e {
            ExportError::BadRequest(message) => bad_request(message),
            ExportError::Conflict(message) => MemError::new(409, message),
            ExportError::Internal(message) => MemError::new(500, message),
        })
    }
}

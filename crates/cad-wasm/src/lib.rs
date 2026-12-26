//! `cad` in the browser: [`WasmEngine`] answers what the HTTP API of `cad serve` answers, from an
//! in-memory [`MemWorkspace`], so that `web/` runs unchanged without a server.
//!
//! JSON answers are returned as text. A refusal is thrown as the JSON text
//! `{"status": 404, "message": "..."}`, with the status `cad serve` gives for it.

mod workspace;

use cad::spatial::Aabb;
use cad::workspace::{BoxParams, EntityQuery, SnapParams};
use serde_json::{Value, json};
use wasm_bindgen::prelude::*;

pub use crate::workspace::{MemError, MemResult, MemWorkspace, export_file_type};

type Js<T> = Result<T, JsValue>;

fn thrown(e: MemError) -> JsValue {
    JsValue::from_str(&json!(e).to_string())
}

fn text(answer: MemResult<Value>) -> Js<String> {
    answer.map(|json| json.to_string()).map_err(thrown)
}

/// A drawing export, the snapshot revision and, for DWG, the count in the header
/// `X-Cad-Dwg-Diagnostics` that `cad serve` sends with it.
#[wasm_bindgen(getter_with_clone)]
pub struct DwgExport {
    pub bytes: Vec<u8>,
    pub diagnostics: u32,
    pub rev_id: u64,
}

#[wasm_bindgen]
#[derive(Default)]
pub struct WasmEngine {
    ws: MemWorkspace,
}

// Keep typed errors available to native callers. The JS bindings below convert them to exceptions.
impl WasmEngine {
    pub fn coord_layers_json(&self, tab: Option<&str>, overlay: Option<&str>) -> MemResult<String> {
        self.ws.coord_layers_json(tab, overlay)
    }

    pub fn coord_layers_paged_json(
        &self,
        tab: Option<&str>,
        overlay: Option<&str>,
        offset: usize,
        limit: Option<usize>,
        max_bytes: usize,
    ) -> MemResult<String> {
        self.ws
            .coord_layers_paged_json(tab, overlay, offset, limit, max_bytes)
    }

    pub fn coord_json(
        &self,
        tab: Option<&str>,
        body: &str,
        lang: Option<&str>,
    ) -> MemResult<String> {
        self.ws.coord_json(tab, body, lang)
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
        self.ws
            .coord_paged_json(tab, body, lang, offset, limit, max_bytes)
    }

    pub fn coord_revclouds(
        &mut self,
        tab: Option<&str>,
        layout: Option<&str>,
        body: &str,
        lang: Option<&str>,
    ) -> MemResult<String> {
        self.ws.coord_revclouds(tab, layout, body, lang)
    }

    pub fn export_coord_xlsx(
        &self,
        tab: Option<&str>,
        body: &str,
        lang: Option<&str>,
    ) -> MemResult<Vec<u8>> {
        self.ws.export_coord_xlsx(tab, body, lang)
    }
}

#[wasm_bindgen]
impl WasmEngine {
    #[wasm_bindgen(constructor)]
    pub fn new() -> Self {
        Self::default()
    }

    /// Use a font file for the text of PDF and report exports, returning its face count. Bytes
    /// that hold no font face are refused.
    pub fn register_font(&mut self, bytes: &[u8]) -> Js<usize> {
        self.ws.register_font(bytes.to_vec()).map_err(thrown)
    }

    /// `POST /api/plot-style`: keep the `.ctb` table `bytes` under its file `name`.
    pub fn register_plot_style(&mut self, name: &str, bytes: &[u8]) -> Js<String> {
        text(self.ws.register_plot_style(name, bytes))
    }

    /// `POST /api/fonts/shx`: register the SHX font `bytes` under its file `name`.
    pub fn register_shx(&mut self, name: &str, bytes: &[u8]) -> Js<String> {
        text(self.ws.register_shx(name, bytes))
    }

    /// `GET /api/image/{tab}/{id}`: the bytes of the PNG or JPEG file of a raster image.
    pub fn image_bytes(&self, tab: Option<String>, id: usize) -> Js<Vec<u8>> {
        let image = self.ws.image(tab.as_deref(), id).map_err(thrown)?;
        Ok(image.1.to_vec())
    }

    /// The `Content-Type` of [`Self::image_bytes`].
    pub fn image_mime(&self, tab: Option<String>, id: usize) -> Js<String> {
        let image = self.ws.image(tab.as_deref(), id).map_err(thrown)?;
        Ok(image.0.to_owned())
    }

    /// `GET /api/workspace`.
    pub fn workspace_json(&self) -> String {
        self.ws.workspace_json().to_string()
    }

    /// `POST /api/open` with `file`.
    pub fn open_file(&mut self, name: &str, bytes: &[u8]) -> Js<String> {
        text(self.ws.open_file(name, bytes))
    }

    /// `POST /api/open` with `old` and `new`.
    pub fn open_diff(
        &mut self,
        old_name: &str,
        old_bytes: &[u8],
        new_name: &str,
        new_bytes: &[u8],
    ) -> Js<String> {
        text(self.ws.open_diff(old_name, old_bytes, new_name, new_bytes))
    }

    /// `POST /api/open` with `mode=folder`, in three steps: this one, then
    /// `push_folder_file` for each of the `paths` and `files` pairs, then `finish_folder`.
    pub fn begin_folder(&mut self, folder_name: Option<String>) {
        self.ws.begin_folder(folder_name);
    }

    pub fn push_folder_file(&mut self, path: &str, bytes: &[u8]) {
        self.ws.push_folder_file(path, bytes.to_vec());
    }

    pub fn finish_folder(&mut self) -> Js<String> {
        text(self.ws.finish_folder())
    }

    /// `DELETE /api/tabs/{id}`.
    pub fn close_tab(&mut self, id: &str) -> Js<String> {
        text(self.ws.close_tab(id))
    }

    /// `POST /api/tabs/{id}/swap`.
    pub fn swap_tab(&mut self, id: &str) -> Js<String> {
        text(self.ws.swap_tab(id))
    }

    /// `POST /api/tabs/{id}/unit` with the JSON field `unit`: the new `/api/info` of the tab.
    pub fn set_tab_unit(&mut self, id: &str, unit: &str) -> Js<String> {
        text(self.ws.set_tab_unit(id, unit))
    }

    /// `POST /api/folder/open` with the JSON field `file`.
    pub fn open_folder_file(&mut self, file: &str) -> Js<String> {
        text(self.ws.open_folder_file(file))
    }

    /// `GET /api/info`.
    pub fn info_json(&self, tab: Option<String>) -> Js<String> {
        text(self.ws.info_json(tab.as_deref()))
    }

    /// `GET /api/table`.
    pub fn table_json(
        &self,
        tab: Option<String>,
        table: usize,
        offset: Option<usize>,
        limit: Option<usize>,
    ) -> Js<String> {
        text(self.ws.table_json(tab.as_deref(), table, offset, limit))
    }

    /// `GET /api/viewport`: the `CADV` bytes of `view`, which is
    /// `[min_x, min_y, max_x, max_y]`. `plot_style` is `monochrome`, `grayscale`, or the name of
    /// a registered `.ctb` table.
    #[allow(clippy::too_many_arguments)]
    pub fn viewport_cadv(
        &self,
        tab: Option<String>,
        view: &[f64],
        px_w: u32,
        px_h: u32,
        mode: Option<String>,
        layers: Option<String>,
        layout: Option<String>,
        plot_style: Option<String>,
    ) -> Js<Vec<u8>> {
        let view = match *view {
            [min_x, min_y, max_x, max_y] => Aabb::new(min_x, min_y, max_x, max_y),
            // Not finite, so it is refused as any other bad coordinate.
            _ => Aabb::new(f64::NAN, f64::NAN, f64::NAN, f64::NAN),
        };
        let (tab, mode, layers) = (tab.as_deref(), mode.as_deref(), layers.as_deref());
        let (layout, plot) = (layout.as_deref(), plot_style.as_deref());
        let cadv = self
            .ws
            .viewport_cadv(tab, view, px_w, px_h, mode, layers, layout, plot);
        cadv.map_err(thrown)
    }

    /// `GET /api/pick`.
    #[allow(clippy::too_many_arguments)]
    pub fn pick_json(
        &self,
        tab: Option<String>,
        x: f64,
        y: f64,
        tol: f64,
        mode: Option<String>,
        layers: Option<String>,
        layout: Option<String>,
    ) -> Js<String> {
        let (tab, mode, layers) = (tab.as_deref(), mode.as_deref(), layers.as_deref());
        let hit = self
            .ws
            .pick_json(tab, x, y, tol, mode, layers, layout.as_deref());
        text(hit)
    }

    pub fn mesh3d_bundle(&self, tab: Option<String>) -> Js<Vec<u8>> {
        self.ws.mesh3d_bundle(tab.as_deref()).map_err(thrown)
    }

    pub fn extrude_3d_bundle(&self, tab: Option<String>, body: &str) -> Js<Vec<u8>> {
        self.ws
            .extrude_3d_bundle(tab.as_deref(), body)
            .map_err(thrown)
    }

    pub fn lint_json(&self, tab: Option<String>, profile: &str) -> Js<String> {
        text(self.ws.lint_json(tab.as_deref(), profile))
    }

    pub fn run_script(&mut self, tab: Option<String>, body: &str) -> Js<String> {
        text(self.ws.run_script(tab.as_deref(), body))
    }

    pub fn import_pdf(
        &mut self,
        tab: Option<String>,
        name: &str,
        pdf_bytes: &[u8],
        opts_json: &str,
    ) -> Js<String> {
        text(
            self.ws
                .import_pdf(tab.as_deref(), name, pdf_bytes, opts_json),
        )
    }

    #[wasm_bindgen(js_name = coord_layers_json)]
    pub fn js_coord_layers_json(&self, tab: Option<String>, overlay: Option<String>) -> Js<String> {
        self.coord_layers_json(tab.as_deref(), overlay.as_deref())
            .map_err(thrown)
    }

    #[wasm_bindgen(js_name = coord_layers_paged_json)]
    pub fn js_coord_layers_paged_json(
        &self,
        tab: Option<String>,
        overlay: Option<String>,
        offset: usize,
        limit: Option<usize>,
        max_bytes: usize,
    ) -> Js<String> {
        self.coord_layers_paged_json(tab.as_deref(), overlay.as_deref(), offset, limit, max_bytes)
            .map_err(thrown)
    }

    #[wasm_bindgen(js_name = coord_json)]
    pub fn js_coord_json(
        &self,
        tab: Option<String>,
        body: &str,
        lang: Option<String>,
    ) -> Js<String> {
        self.coord_json(tab.as_deref(), body, lang.as_deref())
            .map_err(thrown)
    }

    #[wasm_bindgen(js_name = coord_paged_json)]
    pub fn js_coord_paged_json(
        &self,
        tab: Option<String>,
        body: &str,
        lang: Option<String>,
        offset: usize,
        limit: Option<usize>,
        max_bytes: usize,
    ) -> Js<String> {
        self.coord_paged_json(
            tab.as_deref(),
            body,
            lang.as_deref(),
            offset,
            limit,
            max_bytes,
        )
        .map_err(thrown)
    }

    #[wasm_bindgen(js_name = coord_revclouds)]
    pub fn js_coord_revclouds(
        &mut self,
        tab: Option<String>,
        layout: Option<String>,
        body: &str,
        lang: Option<String>,
    ) -> Js<String> {
        self.coord_revclouds(tab.as_deref(), layout.as_deref(), body, lang.as_deref())
            .map_err(thrown)
    }

    #[wasm_bindgen(js_name = export_coord_xlsx)]
    pub fn js_export_coord_xlsx(
        &self,
        tab: Option<String>,
        body: &str,
        lang: Option<String>,
    ) -> Js<Vec<u8>> {
        self.export_coord_xlsx(tab.as_deref(), body, lang.as_deref())
            .map_err(thrown)
    }

    pub fn diff_revclouds(&mut self, tab: Option<String>, opts_json: &str) -> Js<String> {
        text(self.ws.diff_revclouds(tab.as_deref(), opts_json))
    }

    /// `POST /api/edit` with the JSON `body` `{ "ops": [...], "visible_layers": [...] }`.
    pub fn edit_json(
        &mut self,
        tab: Option<String>,
        layout: Option<String>,
        body: &str,
    ) -> Js<String> {
        text(self.ws.edit(tab.as_deref(), layout.as_deref(), body))
    }

    /// `POST /api/edit/undo`.
    pub fn edit_undo(&mut self, tab: Option<String>, layout: Option<String>) -> Js<String> {
        text(self.ws.edit_undo(tab.as_deref(), layout.as_deref()))
    }

    /// `POST /api/edit/redo`.
    pub fn edit_redo(&mut self, tab: Option<String>, layout: Option<String>) -> Js<String> {
        text(self.ws.edit_redo(tab.as_deref(), layout.as_deref()))
    }

    /// `GET /api/snap`. `modes` is a comma-separated list, every mode when left out.
    #[allow(clippy::too_many_arguments)]
    pub fn snap_json(
        &self,
        tab: Option<String>,
        x: f64,
        y: f64,
        tol: f64,
        modes: Option<String>,
        last_x: Option<f64>,
        last_y: Option<f64>,
        layers: Option<String>,
    ) -> Js<String> {
        let params = SnapParams {
            x,
            y,
            tol,
            modes,
            last_x,
            last_y,
            layers,
        };
        text(self.ws.snap_json(tab.as_deref(), &params))
    }

    /// `GET /api/select-box`: `view` is `[min_x, min_y, max_x, max_y]`.
    pub fn select_box_json(
        &self,
        tab: Option<String>,
        view: &[f64],
        crossing: bool,
        layers: Option<String>,
        layout: Option<String>,
    ) -> Js<String> {
        // Not finite when a side is missing, so it is refused as any other bad coordinate.
        let side = |i: usize| view.get(i).copied().unwrap_or(f64::NAN);
        let params = BoxParams {
            min_x: side(0),
            min_y: side(1),
            max_x: side(2),
            max_y: side(3),
            crossing: u8::from(crossing),
            layers,
        };
        let selected = self
            .ws
            .select_box_json(tab.as_deref(), layout.as_deref(), &params);
        text(selected)
    }

    /// `GET /api/grips`.
    pub fn grips_json(
        &self,
        tab: Option<String>,
        handle: &str,
        layout: Option<String>,
    ) -> Js<String> {
        text(
            self.ws
                .grips_json(tab.as_deref(), layout.as_deref(), handle),
        )
    }

    /// `GET /api/query`. `bbox` is `min_x,min_y,max_x,max_y`.
    #[allow(clippy::too_many_arguments)]
    pub fn query_json(
        &self,
        tab: Option<String>,
        layer: Option<String>,
        kind: Option<String>,
        text_contains: Option<String>,
        block_name: Option<String>,
        color_aci: Option<u8>,
        linetype: Option<String>,
        attr_tag: Option<String>,
        attr_value: Option<String>,
        bbox: Option<String>,
        limit: Option<usize>,
        offset: Option<usize>,
    ) -> Js<String> {
        let filter = EntityQuery {
            block_name,
            color_aci,
            linetype,
            attr_tag,
            attr_value,
            layer,
            kind,
            text: text_contains,
            bbox: None,
            limit,
            offset,
        };
        text(self.ws.query_json(tab.as_deref(), bbox.as_deref(), filter))
    }

    /// `GET /api/attrs`.
    pub fn attrs_json(&self, scope: Option<String>, tab: Option<String>) -> Js<String> {
        text(self.ws.attrs_json(scope.as_deref(), tab.as_deref()))
    }

    /// `GET /api/grep`.
    pub fn grep_json(&self, q: &str, scope: Option<String>, tab: Option<String>) -> Js<String> {
        text(self.ws.grep_json(q, scope.as_deref(), tab.as_deref()))
    }

    /// `GET /api/markup`.
    pub fn get_markup(&self, tab: Option<String>) -> Js<String> {
        text(self.ws.get_markup(tab.as_deref()))
    }

    /// `PUT /api/markup` with the `If-Match` or `If-None-Match` header and the JSON body.
    pub fn put_markup(
        &mut self,
        tab: Option<String>,
        if_match: Option<String>,
        if_none_match: Option<String>,
        body: &str,
    ) -> Js<String> {
        let (if_match, if_none_match) = (if_match.as_deref(), if_none_match.as_deref());
        let saved = self
            .ws
            .put_markup(tab.as_deref(), if_match, if_none_match, body);
        text(saved)
    }

    /// `POST /api/photos` with the fields `defect_id` and `file`.
    pub fn upload_photo(
        &mut self,
        tab: Option<String>,
        defect_id: &str,
        bytes: &[u8],
    ) -> Js<String> {
        text(self.ws.upload_photo(tab.as_deref(), defect_id, bytes))
    }

    /// `PUT /api/photos/{name}`: put the stored JPEG `bytes` of a photo back as they are.
    pub fn restore_photo(&mut self, tab: Option<String>, name: &str, bytes: &[u8]) -> Js<String> {
        let restored = self.ws.restore_photo(tab.as_deref(), name, bytes.to_vec());
        text(restored)
    }

    /// `GET /api/photos/{name}`: the JPEG bytes. `name` is the URL-decoded path segment.
    pub fn get_photo(&self, tab: Option<String>, name: &str) -> Js<Vec<u8>> {
        self.ws.get_photo(tab.as_deref(), name).map_err(thrown)
    }

    /// `POST /api/export`: the bytes of the export `kind`. `timestamp_utc` is the time now as
    /// `YYYY-MM-DDTHH:MM:SSZ`. `lang` is `"en"` or `"ko"` (defaults to `"ko"` when omitted).
    /// `layout` is the Paper Space layout a `drawing_pdf` prints, and `plot_style` what the PDFs
    /// of the drawing are plotted with.
    #[allow(clippy::too_many_arguments)]
    pub fn export_bytes(
        &self,
        kind: &str,
        scope: Option<String>,
        tab: Option<String>,
        timestamp_utc: &str,
        lang: Option<String>,
        layout: Option<String>,
        plot_style: Option<String>,
        profile: Option<String>,
    ) -> Js<Vec<u8>> {
        let (scope, tab, lang) = (scope.as_deref(), tab.as_deref(), lang.as_deref());
        let (layout, plot) = (layout.as_deref(), plot_style.as_deref());
        let bytes = self.ws.export_bytes(
            kind,
            scope,
            tab,
            timestamp_utc,
            lang,
            layout,
            plot,
            profile.as_deref(),
        );
        bytes.map_err(thrown)
    }

    /// `POST /api/export` of the kind `modified_dwg`, which `export_bytes` answers too but
    /// without the count.
    pub fn export_modified_dwg(&self, tab: Option<String>) -> Js<DwgExport> {
        let (bytes, warned) = self.ws.export_dwg(tab.as_deref()).map_err(thrown)?;
        let diagnostics = u32::try_from(warned).unwrap_or(u32::MAX);
        Ok(DwgExport {
            bytes,
            diagnostics,
            rev_id: self.edit_rev(tab)?,
        })
    }

    pub fn export_modified_dxf(&self, tab: Option<String>) -> Js<DwgExport> {
        let bytes = self
            .ws
            .export_bytes(
                "modified_dxf",
                None,
                tab.as_deref(),
                "",
                None,
                None,
                None,
                None,
            )
            .map_err(thrown)?;
        Ok(DwgExport {
            bytes,
            diagnostics: 0,
            rev_id: self.edit_rev(tab)?,
        })
    }

    fn edit_rev(&self, tab: Option<String>) -> Js<u64> {
        self.ws.rev_id(tab.as_deref()).map_err(thrown)
    }

    pub fn wblock(&self, tab: Option<String>, body: &str) -> Js<DwgExport> {
        let (bytes, n) = self.ws.wblock(tab.as_deref(), body).map_err(thrown)?;
        Ok(DwgExport {
            bytes,
            diagnostics: n as u32,
            rev_id: self.edit_rev(tab)?,
        })
    }

    pub fn mark_saved(&mut self, tab: Option<String>, body: &str) -> Js<String> {
        text(self.ws.mark_saved(tab.as_deref(), body))
    }

    pub fn audit(&mut self, tab: Option<String>, body: &str) -> Js<String> {
        text(self.ws.audit(tab.as_deref(), body))
    }

    pub fn restore_draft(&mut self, tab: Option<String>, bytes: &[u8]) -> Js<String> {
        text(self.ws.restore_draft(tab.as_deref(), bytes))
    }

    pub fn publish(&self, body: &str) -> Js<Vec<u8>> {
        self.ws.publish(body).map_err(thrown)
    }

    /// The file extension and `Content-Type` of the export `kind`, as the JSON text
    /// `{"extension": "pdf", "content_type": "application/pdf"}`.
    pub fn export_file_type(kind: &str) -> Js<String> {
        text(export_file_type(kind))
    }
}

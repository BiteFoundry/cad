/**
 * The engine of the page without a server: answers the requests of `transport.js` as the HTTP API
 * of `cad serve` does, from a `WasmEngine` in this Worker.
 */
import init, { WasmEngine } from "./pkg/cad_wasm.js";

const FONT_ERROR = "Could not load the PDF font. Check your connection and try again.";
/** The exports that set text, which takes the Korean font. */
const FONT_KINDS = new Set(["drawing_pdf", "diff_pdf", "diff_docx", "report_pdf", "report_docx", "sheets_pdf"]);

let engine;
let fontLoaded = false;

/** Refuse a request as the engine does: by throwing the JSON text of a status and a message. */
function refuse(status, message, code) {
  throw JSON.stringify(code ? { status, message, code } : { status, message });
}

const json = (body) => ({ headers: { "Content-Type": "application/json" }, body });
const binary = (bytes, type, more) => ({ headers: { "Content-Type": type, ...more }, body: bytes.buffer });
const bytesOf = (part) => new Uint8Array(part.bytes);

/** The string field `name` of the JSON text `body`. */
function jsonField(body, name) {
  let value;
  try {
    value = JSON.parse(body)?.[name];
  } catch {
    refuse(400, "invalid JSON body");
  }
  if (typeof value !== "string") refuse(400, `expected field: ${name}`);
  return value;
}

/** The file an upload was sent as: the `file` field of a form, or the body, which `?name=` names. */
function sentFile(query, body, parts) {
  const part = parts.find((sent) => sent.name === "file" && sent.bytes);
  if (!part && !body) refuse(400, "expected the field: file");
  return [query.get("name") ?? part?.filename ?? "", part ? bytesOf(part) : new Uint8Array(body)];
}

/** Fetched for the first export that needs it, and again after a failure. */
async function ensureFont() {
  if (fontLoaded) return;
  try {
    const res = await fetch("./fonts/cad-kr.ttf");
    if (!res.ok) throw new Error(`HTTP ${res.status}`);
    engine.register_font(new Uint8Array(await res.arrayBuffer()));
    fontLoaded = true;
  } catch {
    refuse(500, FONT_ERROR, "font_load_failed");
  }
}

/** `POST /api/open`: `file`, or `old` and `new`, or with `mode=folder` each of `files` under its `paths`. */
function open(parts) {
  const named = (name) => parts.filter((part) => part.name === name);
  if (named("mode")[0]?.value === "folder") {
    const [paths, files] = [named("paths"), named("files")];
    if (!files.length || paths.length !== files.length) {
      refuse(400, "mode=folder needs paths and files, one path for each file");
    }
    engine.begin_folder(named("folder_name")[0]?.value);
    files.forEach((file, i) => engine.push_folder_file(paths[i].value, bytesOf(file)));
    return engine.finish_folder();
  }
  const [[file], [old], [next]] = ["file", "old", "new"].map(named);
  if (file) return engine.open_file(file.filename, bytesOf(file));
  if (old && next) return engine.open_diff(old.filename, bytesOf(old), next.filename, bytesOf(next));
  return refuse(400, "expected file, or old and new, or mode=folder with paths and files");
}

async function answer({ method, path, headers, body, parts }) {
  const url = new URL(path, "http://cad");
  const query = url.searchParams;
  const tab = query.get("tab");
  const number = (name) => Number(query.get(name));
  const header = (name) => Object.entries(headers).find(([key]) => key.toLowerCase() === name)?.[1];
  const at = `${method} ${url.pathname}`;
  /** The `{id}` or `{name}` of a path such as `/api/tabs/{id}/swap`. */
  const segment = (pattern) => {
    const found = at.match(pattern);
    if (!found) return null;
    try {
      return decodeURIComponent(found[1]);
    } catch {
      return refuse(400, "invalid percent-encoding");
    }
  };
  let name;

  if (at === "GET /api/workspace") return json(engine.workspace_json());
  if (at === "POST /api/open") return json(open(parts));
  if ((name = segment(/^DELETE \/api\/tabs\/([^/]+)$/)) !== null) return json(engine.close_tab(name));
  if ((name = segment(/^POST \/api\/tabs\/([^/]+)\/swap$/)) !== null) return json(engine.swap_tab(name));
  if ((name = segment(/^POST \/api\/tabs\/([^/]+)\/unit$/)) !== null) {
    return json(engine.set_tab_unit(name, jsonField(body, "unit")));
  }
  if (at === "POST /api/folder/open") return json(engine.open_folder_file(jsonField(body, "file")));
  if (at === "GET /api/info") return json(engine.info_json(tab));
  if (at === "GET /api/mesh3d") return binary(engine.mesh3d_bundle(tab), "application/octet-stream");
  if (at === "POST /api/extrude-3d") return binary(engine.extrude_3d_bundle(tab, body ?? "{}"), "application/octet-stream");
  if (at === "GET /api/lint") return json(engine.lint_json(tab, query.get("profile") ?? "default"));
  if (at === "POST /api/script") return json(engine.run_script(tab, body ?? "{}"));
  if (at === "POST /api/diff-revclouds") return json(engine.diff_revclouds(tab, body ?? "{}"));
  if (at === "POST /api/import-pdf") {
    const [filename, bytes] = sentFile(query, body, parts);
    const options = parts.find((part) => part.name === "options")?.value ?? "{}";
    return json(engine.import_pdf(tab, filename, bytes, options));
  }
  if (at === "GET /api/viewport") {
    const view = new Float64Array(["min_x", "min_y", "max_x", "max_y"].map(number));
    const [mode, layers] = [query.get("mode"), query.get("layers")];
    const cadv = engine.viewport_cadv(
      tab, view, number("px_w"), number("px_h"), mode, layers, query.get("layout"), query.get("plot_style"),
    );
    return binary(cadv, "application/octet-stream");
  }
  if (at === "GET /api/pick") {
    const [mode, layers] = [query.get("mode"), query.get("layers")];
    return json(engine.pick_json(tab, number("x"), number("y"), number("tol"), mode, layers, query.get("layout")));
  }
  const optional = (name) => (query.get(name) != null ? number(name) : undefined);
  if (at === "POST /api/restore-draft") return json(engine.restore_draft(tab, new Uint8Array(body)));
  if (at === "POST /api/mark-saved") return json(engine.mark_saved(tab, body));
  if (at === "POST /api/audit") return json(engine.audit(tab, body ?? "{}"));
  if (at === "POST /api/publish") {
    await ensureFont();
    return binary(engine.publish(body), "application/pdf", { "Content-Disposition": 'attachment; filename="cad-publish.pdf"' });
  }
  if (at === "POST /api/wblock") {
    const result = engine.wblock(tab, body);
    try {
      const dwg = JSON.parse(body).format === "dwg";
      const more = { "Content-Disposition": `attachment; filename="wblock.${dwg ? "dwg" : "dxf"}"` };
      if (dwg) more["X-Cad-Dwg-Diagnostics"] = String(result.diagnostics);
      return binary(result.bytes, dwg ? "application/acad" : "application/dxf", more);
    } finally {
      result.free();
    }
  }
  if (at === "POST /api/edit") return json(engine.edit_json(tab, query.get("layout"), body ?? ""));
  if (at === "POST /api/edit/undo") return json(engine.edit_undo(tab, query.get("layout")));
  if (at === "POST /api/edit/redo") return json(engine.edit_redo(tab, query.get("layout")));
  if (at === "GET /api/snap") {
    const [modes, layers] = [query.get("modes"), query.get("layers")];
    const last = [optional("last_x"), optional("last_y")];
    return json(engine.snap_json(tab, number("x"), number("y"), number("tol"), modes, ...last, layers));
  }
  if (at === "GET /api/select-box") {
    const view = new Float64Array(["min_x", "min_y", "max_x", "max_y"].map(number));
    const crossing = query.get("crossing") === "1";
    return json(engine.select_box_json(tab, view, crossing, query.get("layers"), query.get("layout")));
  }
  if (at === "GET /api/grips") return json(engine.grips_json(tab, query.get("handle") ?? "", query.get("layout")));
  if (at === "GET /api/query") {
    const [layer, kind, text] = ["layer", "kind", "text"].map((name) => query.get(name));
    return json(engine.query_json(tab, layer, kind, text, query.get("block_name"), optional("color_aci"),
      query.get("linetype"), query.get("attr_tag"), query.get("attr_value"), query.get("bbox"), optional("limit"), optional("offset")));
  }
  if (at === "GET /api/plot-style") {
    return json(JSON.stringify({ plot_styles: JSON.parse(engine.workspace_json()).plot_styles ?? [] }));
  }
  if (at === "POST /api/plot-style") return json(engine.register_plot_style(...sentFile(query, body, parts)));
  if (at === "POST /api/fonts/shx") return json(engine.register_shx(...sentFile(query, body, parts)));
  if ((name = segment(/^GET \/api\/image\/([^/]+)\/[^/]+$/)) !== null) {
    const id = Number(url.pathname.split("/").at(-1));
    return binary(engine.image_bytes(name, id), engine.image_mime(name, id));
  }
  if (at === "GET /api/attrs") return json(engine.attrs_json(query.get("scope"), tab));
  if (at === "GET /api/grep") return json(engine.grep_json(query.get("q") ?? "", query.get("scope"), tab));
  if (at === "GET /api/coord-layers" || at === "POST /api/coord") {
    const layers = at === "GET /api/coord-layers";
    const overlay = query.get("overlay_tab");
    const lang = query.get("lang");
    if (query.get("paged") === "1") {
      const page = [number("offset"), optional("limit"), optional("max_bytes") ?? 18000];
      return json(layers ? engine.coord_layers_paged_json(tab, overlay, ...page)
        : engine.coord_paged_json(tab, body ?? "{}", lang, ...page));
    }
    return json(layers ? engine.coord_layers_json(tab, overlay) : engine.coord_json(tab, body ?? "{}", lang));
  }
  if (at === "POST /api/coord-revclouds") {
    return json(engine.coord_revclouds(tab, query.get("layout"), body ?? "{}", query.get("lang")));
  }
  if (at === "GET /api/table") {
    return json(engine.table_json(tab, number("table"), optional("offset"), optional("limit")));
  }
  if (at === "GET /api/markup") return json(engine.get_markup(tab));
  if (at === "PUT /api/markup") {
    const saved = engine.put_markup(tab, header("if-match"), header("if-none-match"), body);
    const { etag } = JSON.parse(saved);
    return { headers: { "Content-Type": "application/json", ETag: `"${etag}"` }, body: saved };
  }
  if (at === "POST /api/photos") {
    const defectId = parts.find((part) => part.name === "defect_id")?.value;
    const photo = parts.find((part) => part.name === "file" && part.bytes);
    if (defectId === undefined || !photo) refuse(400, "expected fields: defect_id, file");
    return json(engine.upload_photo(tab, defectId, bytesOf(photo)));
  }
  if ((name = segment(/^PUT \/api\/photos\/([^/]+)$/)) !== null) {
    return json(engine.restore_photo(tab, name, new Uint8Array(body)));
  }
  if ((name = segment(/^GET \/api\/photos\/([^/]+)$/)) !== null) {
    return binary(engine.get_photo(tab, name), "image/jpeg");
  }
  if (at === "POST /api/export") {
    const kind = query.get("kind") ?? "";
    if (kind === "coord_xlsx") {
      const { content_type } = JSON.parse(WasmEngine.export_file_type(kind));
      return binary(engine.export_coord_xlsx(tab, body ?? "{}", query.get("lang")), content_type,
        { "Content-Disposition": 'attachment; filename="coord-checklist.xlsx"' });
    }
    if (FONT_KINDS.has(kind)) await ensureFont();
    const utc = new Date().toISOString().replace(/\.\d+Z$/, "Z");
    // As the server reads it: the field `plot_style` of a JSON body, and else the one of the query.
    let profile = query.get("profile");
    let plotStyle = query.get("plot_style");
    try {
      const fields = JSON.parse(body);
      if (typeof fields?.profile === "string") profile = fields.profile;
      const sent = fields?.plot_style;
      if (typeof sent === "string") plotStyle = sent;
    } catch {
      // No body, or one that is not JSON.
    }
    // A DWG comes with the count of table records its writer warns of, which is a header.
    const modified = kind === "modified_dwg" ? engine.export_modified_dwg(tab)
      : kind === "modified_dxf" ? engine.export_modified_dxf(tab) : null;
    const bytes = modified?.bytes ?? engine.export_bytes(kind, query.get("scope"), tab, utc, query.get("lang"), query.get("layout"), plotStyle, profile);
    const { extension, content_type: type } = JSON.parse(WasmEngine.export_file_type(kind));
    const more = { "Content-Disposition": `attachment; filename="cad-export.${extension}"` };
    if (modified) {
      more["X-Cad-Edit-Rev"] = String(modified.rev_id);
      if (kind === "modified_dwg") more["X-Cad-Dwg-Diagnostics"] = String(modified.diagnostics);
      modified.free();
    }
    return binary(bytes, type, more);
  }
  return refuse(404, `no ${at}`);
}

async function reply(request) {
  try {
    const { headers, body } = await answer(request);
    self.postMessage({ id: request.id, ok: true, headers, body }, typeof body === "string" ? [] : [body]);
  } catch (e) {
    if (typeof e === "string") {
      // A refusal: `{"status": 404, "message": "..."}`.
      self.postMessage({ id: request.id, ok: false, ...JSON.parse(e) });
    } else {
      // The engine itself failed, and what it holds can no longer be relied on.
      self.postMessage({ type: "fatal", message: String(e?.message ?? e) });
    }
  }
}

/** Requests are answered one at a time, in the order they came: an export may wait for its font. */
let last = Promise.resolve();
self.onmessage = ({ data }) => {
  last = last.then(() => reply(data));
};

init().then(() => {
  engine = new WasmEngine();
  self.postMessage({ type: "ready" });
}, (e) => self.postMessage({ type: "boot-error", message: String(e?.message ?? e) }));

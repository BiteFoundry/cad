//! `cad sanitize`: write a copy of a DWG/DXF without the author, path, printer and third-party
//! metadata that should not leave the office. The drawing itself — geometry, visible text, the
//! code page and Autodesk's own functional XDATA — is left alone, and the input is never modified.

use std::collections::{BTreeMap, HashSet};
use std::io::Cursor;
use std::path::Path;

use acadrust::objects::{ObjectType, XRecordValue};
use acadrust::tables::{Table, TableEntry};
use acadrust::types::Handle;
use acadrust::xdata::ExtendedData;
use acadrust::{
    CadDocument, DwgReadOptions, DwgReader, DwgWriter, DxfReader, DxfWriter, EntityType,
};
use anyhow::{Context, Result, anyhow, bail};
use bitefoundry_runtime::write_atomic_config;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SanitizeOptions {
    /// Delete entities (Model, Paper Space, block definitions, and INSERT attributes) on these layers,
    /// remove matching LAYER table entries, and reset header current_layer / viewport frozen handles.
    #[serde(default)]
    pub drop_layers: Vec<String>,
    /// Preserve non-Autodesk entity/object XDATA instead of scrubbing it (default false: strip 3rd-party XDATA).
    #[serde(default)]
    pub keep_third_party_xdata: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SanitizeReport {
    pub input: String,
    pub output: String,
    pub format: String, // "dwg" | "dxf_ascii" | "dxf_binary"
    pub summary_fields_cleared: usize,
    pub header_fields_cleared: usize,
    pub preview_removed: bool,
    pub file_dependencies_removed: usize,
    pub external_paths_scrubbed: usize,
    pub xrecords_scrubbed: usize, // ACAD_LAST_SAVED_VERSION_INFO, DWGPROPS
    pub xdata_records_removed: usize,
    pub entities_dropped: usize,
    pub layers_dropped: usize,
    /// Intact opaque carriers reported honestly (Unknown objects by type_name, Ole2Frame, remaining 3rd-party APPIDs).
    pub kept_opaque: BTreeMap<String, usize>,
}

/// Sanitize `input` into a new file `output` of the same format. Refuses an `output` that already
/// exists, so neither the input nor any other drawing can be overwritten.
pub fn write_sanitized(
    input: &Path,
    output: &Path,
    opts: &SanitizeOptions,
) -> Result<SanitizeReport> {
    let ext = |p: &Path| {
        let ext = p.extension().and_then(|e| e.to_str()).unwrap_or("");
        ext.to_ascii_lowercase()
    };
    let kind = ext(input);
    if kind != "dwg" && kind != "dxf" {
        bail!(
            "cannot sanitize {}: expected a .dwg or .dxf file",
            input.display()
        );
    }
    if ext(output) != kind {
        bail!(
            "output {} must be a .{kind} file like the input",
            output.display()
        );
    }
    if output.exists() {
        bail!("output {} already exists", output.display());
    }
    let bytes = std::fs::read(input).with_context(|| format!("cannot read {}", input.display()))?;
    let format = match (kind.as_str(), bytes.starts_with(b"AutoCAD Binary DXF")) {
        ("dwg", _) => "dwg",
        (_, true) => "dxf_binary",
        (_, false) => "dxf_ascii",
    };
    let doc = if format == "dwg" {
        let options = DwgReadOptions::default().without_roundtrip_data();
        DwgReader::from_stream_with_options(Cursor::new(bytes), options).read()
    } else {
        DxfReader::from_reader(Cursor::new(bytes)).and_then(|reader| reader.read())
    };
    let mut doc = doc.map_err(|cause| anyhow!("cannot read {}: {cause}", input.display()))?;

    let mut report = sanitize_document(&mut doc, opts)?;
    let bytes = match format {
        "dwg" => DwgWriter::write_to_vec(&doc),
        "dxf_binary" => DxfWriter::new_binary(&doc).write_to_vec(),
        _ => DxfWriter::new(&doc).write_to_vec(),
    };
    let bytes = bytes.map_err(|cause| anyhow!("cannot encode {}: {cause}", output.display()))?;
    write_atomic_config(output, &bytes)
        .with_context(|| format!("cannot write {}", output.display()))?;

    report.input = input.display().to_string();
    report.output = output.display().to_string();
    report.format = format.to_owned();
    Ok(report)
}

fn sanitize_document(doc: &mut CadDocument, opts: &SanitizeOptions) -> Result<SanitizeReport> {
    let mut report = SanitizeReport::default();
    // First, because it is the only step that can refuse.
    drop_layers(doc, &opts.drop_layers, &mut report)?;
    scrub_metadata(doc, &mut report);
    scrub_plot_devices_and_paths(doc, &mut report);
    if !opts.keep_third_party_xdata {
        strip_third_party_xdata(doc, &mut report);
    }

    let mut kept = |key: String| *report.kept_opaque.entry(key).or_default() += 1;
    for object in doc.objects.values() {
        if let ObjectType::Unknown { type_name, .. } = object {
            kept(format!("object:{type_name}"));
        }
    }
    for entity in doc.entities() {
        if matches!(entity, EntityType::Ole2Frame(_)) {
            kept("entity:OLE2FRAME".to_owned());
        }
    }
    for app in doc.app_ids.iter().filter(|app| !is_autodesk_app(&app.name)) {
        kept(format!("appid:{}", app.name));
    }
    Ok(report)
}

/// Summary info, the header allowlist, previews, file dependencies and the two metadata XRecords.
fn scrub_metadata(doc: &mut CadDocument, report: &mut SanitizeReport) {
    let s = std::mem::take(&mut doc.summary_info);
    let strings = [
        s.title,
        s.subject,
        s.author,
        s.keywords,
        s.comments,
        s.last_saved_by,
        s.revision_number,
        s.hyperlink_base,
    ];
    report.summary_fields_cleared = strings.iter().filter(|v| !v.is_empty()).count()
        + usize::from(!s.custom_properties.is_empty());

    // An explicit allowlist: the code page, style names and geometry variables must survive.
    let h = &mut doc.header;
    for text in [
        &mut h.last_saved_by,
        &mut h.hyperlink_base,
        &mut h.project_name,
        &mut h.menu_name,
        &mut h.fingerprint_guid,
        &mut h.version_guid,
    ] {
        report.header_fields_cleared += usize::from(!text.is_empty());
        text.clear();
    }
    for time in [
        &mut h.create_date_julian,
        &mut h.update_date_julian,
        &mut h.universal_create_date_julian,
        &mut h.universal_update_date_julian,
        &mut h.total_editing_time,
        &mut h.user_elapsed_time,
    ] {
        report.header_fields_cleared += usize::from(*time != 0.0);
        *time = 0.0;
    }

    report.preview_removed = doc.preview.take().is_some();
    for block in doc.block_records.iter_mut() {
        report.preview_removed |= !block.preview_data.is_empty();
        block.preview_data.clear();
        block.description.clear();
    }
    report.file_dependencies_removed = doc.file_dependencies.len();
    doc.file_dependencies.clear();

    let (last_saved, props) = match doc.named_objects_dictionary_mut() {
        Some(root) => (
            root.remove("ACAD_LAST_SAVED_VERSION_INFO"),
            root.get("DWGPROPS"),
        ),
        None => (None, None),
    };
    if last_saved.is_some_and(|handle| doc.objects.remove(&handle).is_some()) {
        report.xrecords_scrubbed += 1;
    }
    if let Some(ObjectType::XRecord(record)) = props.and_then(|h| doc.objects.get_mut(&h)) {
        for entry in &mut record.entries {
            match &mut entry.value {
                XRecordValue::String(text) if text != "DWGPROPS COOKIE" => text.clear(),
                XRecordValue::Double(time) => *time = 0.0,
                _ => {}
            }
        }
        report.xrecords_scrubbed += 1;
    }
}

/// Layout printers and style sheets go; every other external reference keeps its file name only.
fn scrub_plot_devices_and_paths(doc: &mut CadDocument, report: &mut SanitizeReport) {
    let mut scrubbed = 0;
    let mut layouts = Vec::new();
    for (handle, object) in &mut doc.objects {
        match object {
            ObjectType::Layout(layout) => {
                layouts.push(*handle);
                let named = !matches!(layout.plot_printer_name.as_str(), "" | "none_device");
                scrubbed += usize::from(named) + usize::from(!layout.plot_style_sheet.is_empty());
                layout.plot_printer_name = "none_device".to_owned();
                layout.plot_style_sheet.clear();
                for (code, value) in layout.raw_plot_settings_codes.iter_mut().flatten() {
                    match code {
                        2 => *value = "none_device".to_owned(),
                        7 => value.clear(),
                        _ => {}
                    }
                }
            }
            ObjectType::ImageDefinition(image) => scrubbed += basename(&mut image.file_name),
            ObjectType::UnderlayDefinition(underlay) => {
                scrubbed += basename(&mut underlay.file_path);
            }
            ObjectType::PlotSettings(plot) => {
                scrubbed += basename(&mut plot.printer_name);
                scrubbed += basename(&mut plot.current_style_sheet);
            }
            _ => {}
        }
    }
    for layout in layouts {
        report.xdata_records_removed +=
            usize::from(doc.remove_object_xdata_record(layout, "ACAD_PSEXT"));
    }
    for block in doc.block_records.iter_mut() {
        scrubbed += basename(&mut block.xref_path);
    }
    for style in doc.text_styles.iter_mut() {
        scrubbed += basename(&mut style.font_file) + basename(&mut style.big_font_file);
    }
    for entity in doc.entities_mut() {
        match entity {
            EntityType::RasterImage(image) => scrubbed += basename(&mut image.file_path),
            // The BLOCK marker repeats its record's description and xref path.
            EntityType::Block(block) => {
                block.description.clear();
                scrubbed += basename(&mut block.xref_path);
            }
            _ => {}
        }
    }
    report.external_paths_scrubbed = scrubbed;
}

/// Cut `path` down to its file name, whichever separator it was written with. 1 when it changed.
fn basename(path: &mut String) -> usize {
    let name = path.rsplit(['\\', '/']).next().unwrap_or_default();
    if name.len() == path.len() {
        return 0;
    }
    *path = name.to_owned();
    1
}

/// `ACAD*` / `Ac*` applications, plus the Autodesk ones named otherwise: AutoCAD needs their XDATA
/// to draw the entity (stripping `GradientColor*ACI` loses the gradient of an R2000 hatch).
fn is_autodesk_app(app: &str) -> bool {
    let app = app.to_ascii_lowercase();
    app.starts_with("ac")
        || matches!(
            app.as_str(),
            "gradientcolor1aci" | "gradientcolor2aci" | "hatchbackgroundcolor"
        )
}

fn strip_third_party_xdata(doc: &mut CadDocument, report: &mut SanitizeReport) {
    fn handles<T: TableEntry>(table: &Table<T>) -> impl Iterator<Item = Handle> + '_ {
        table.iter().map(TableEntry::handle)
    }
    // `object_xdata` lists only the blocks acadrust decoded, while its DWG writer emits every raw
    // block it read. `remove_object_xdata_record` drops both, so ask it for every object and
    // table record rather than for the decoded ones.
    let owners: Vec<Handle> = (doc.objects.keys().copied())
        .chain(handles(&doc.layers))
        .chain(handles(&doc.line_types))
        .chain(handles(&doc.text_styles))
        .chain(handles(&doc.block_records))
        .chain(handles(&doc.dim_styles))
        .chain(handles(&doc.app_ids))
        .chain(handles(&doc.views))
        .chain(handles(&doc.vports))
        .chain(handles(&doc.ucss))
        .collect();
    let (autodesk, third_party): (Vec<_>, Vec<_>) =
        (doc.app_ids.iter()).partition(|app| is_autodesk_app(&app.name));
    let autodesk: HashSet<u64> = autodesk.iter().map(|app| app.handle.value()).collect();
    let third_party: Vec<String> = third_party.iter().map(|app| app.name.clone()).collect();
    let mut removed = 0;
    for owner in owners {
        for app in &third_party {
            removed += usize::from(doc.remove_object_xdata_record(owner, app));
        }
    }
    for layer in doc.layers.iter_mut() {
        layer.description.clear();
    }

    let mut strip = |xdata: &mut ExtendedData| {
        let apps: Vec<String> = (xdata.records().iter())
            .map(|record| record.application_name.clone())
            .filter(|app| !is_autodesk_app(app))
            .collect();
        for app in &apps {
            xdata.remove_record(app);
        }
        let raw = xdata.raw_dwg_eed.len();
        xdata.raw_dwg_eed.retain(|(app, _)| autodesk.contains(app));
        removed += apps.len() + raw - xdata.raw_dwg_eed.len();
    };
    for entity in doc.entities_mut() {
        strip(&mut entity.common_mut().extended_data);
        if let EntityType::Insert(insert) = entity {
            for attribute in &mut insert.attributes {
                strip(&mut attribute.common.extended_data);
            }
        }
    }
    report.xdata_records_removed += removed;
}

/// Delete everything on the named layers, then the layers themselves. Matching ignores case.
fn drop_layers(doc: &mut CadDocument, names: &[String], report: &mut SanitizeReport) -> Result<()> {
    if names.is_empty() {
        return Ok(());
    }
    let wanted: HashSet<String> = names.iter().map(|name| name.to_lowercase()).collect();
    if wanted.contains("0") {
        bail!("layer 0 cannot be dropped");
    }
    let hit = |layer: &str| wanted.contains(&layer.to_lowercase());

    // A layer may be drawn on without being declared, so a name is known when either holds.
    let mut known: HashSet<String> = (doc.layers.iter())
        .map(|layer| layer.name.to_lowercase())
        .collect();
    let mut doomed = Vec::new();
    for entity in doc.entities() {
        let common = entity.common();
        if hit(&common.layer) {
            known.insert(common.layer.to_lowercase());
            doomed.push(common.handle);
        }
        if let EntityType::Insert(insert) = entity {
            known.extend(
                (insert.attributes.iter())
                    .filter(|attribute| hit(&attribute.common.layer))
                    .map(|attribute| attribute.common.layer.to_lowercase()),
            );
        }
    }
    if let Some(missing) = names.iter().find(|n| !known.contains(&n.to_lowercase())) {
        bail!("cannot drop layer {missing:?}: the drawing has no such layer");
    }

    for handle in doomed {
        report.entities_dropped += match doc.remove_entity(handle) {
            Some(EntityType::Insert(insert)) => 1 + insert.attributes.len(),
            Some(_) => 1,
            None => 0,
        };
    }
    let declared: Vec<String> = (doc.layers.iter())
        .filter(|layer| hit(&layer.name))
        .map(|layer| layer.name.clone())
        .collect();
    let dropped: Vec<Handle> = (declared.iter())
        .filter_map(|name| doc.layers.remove(name))
        .map(|layer| layer.handle)
        .collect();
    report.layers_dropped = dropped.len();
    let layer0 = doc.layers.get("0").map(|layer| layer.handle);

    let mut attributes = 0;
    for entity in doc.entities_mut() {
        match entity {
            EntityType::Insert(insert) => {
                let before = insert.attributes.len();
                insert.attributes.retain(|a| !hit(&a.common.layer));
                attributes += before - insert.attributes.len();
            }
            EntityType::Viewport(viewport) => {
                viewport.frozen_layers.retain(|h| !dropped.contains(h));
            }
            // A block definition outlives its marker's layer.
            EntityType::Block(_) | EntityType::BlockEnd(_) if hit(&entity.common().layer) => {
                let common = entity.common_mut();
                common.layer = "0".to_owned();
                common.layer_handle = layer0;
            }
            _ => {}
        }
    }
    report.entities_dropped += attributes;
    let header = &mut doc.header;
    if hit(&header.current_layer_name) || dropped.contains(&header.current_layer_handle) {
        header.current_layer_name = "0".to_owned();
        header.current_layer_handle = layer0.unwrap_or(Handle::NULL);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{basename, is_autodesk_app};

    #[test]
    fn autodesk_apps_are_kept_whatever_their_case() {
        for app in [
            "ACAD",
            "AcDbAttr",
            "acad_psext",
            "ACAUTHENVIRON",
            "GradientColor1ACI",
            "GRADIENTCOLOR2ACI",
            "HatchBackgroundColor",
        ] {
            assert!(is_autodesk_app(app), "{app}");
        }
        for app in ["CONTENTBLOCKDESCRIPTION", "PE_URL", "Gradient", "MY_ACAD"] {
            assert!(!is_autodesk_app(app), "{app}");
        }
    }

    #[test]
    fn basename_drops_the_directory_of_either_separator() {
        for (path, name, changed) in [
            (r"C:\Users\alber\xref\site.dwg", "site.dwg", 1),
            ("/home/alber/fonts/romans.shx", "romans.shx", 1),
            (r"\\print-server\HP LaserJet", "HP LaserJet", 1),
            ("arial.ttf", "arial.ttf", 0),
            ("", "", 0),
        ] {
            let mut text = path.to_owned();
            assert_eq!((basename(&mut text), text.as_str()), (changed, name));
        }
    }
}

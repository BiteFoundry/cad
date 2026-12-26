//! Block definitions, inline attributes, drawing maintenance and selection export.
use std::collections::{HashMap, HashSet};

use acadrust::entities::{
    AttributeDefinition, AttributeEntity, EntityCommon, Insert, MText, MTextFlag,
};
use acadrust::tables::{BlockRecord, Table, TableEntry, normalize_name as key};
use acadrust::types::{DxfVersion, Handle, Matrix4, Transform, Vector3};
use acadrust::{CadDocument, DxfWriter, EntityType};
use anyhow::{Result, anyhow, bail};
use serde::{Deserialize, Serialize};

use super::{
    Touched, edit_annot, ensure_layer, entity_mut, fresh_entity, prune_removed, resolve_all,
    transform_all,
};

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct AttDefSpec {
    pub tag: String,
    #[serde(default)]
    pub prompt: String,
    #[serde(default)]
    pub default_value: String,
    pub pos: [f64; 2], // relative to block base_point
    #[serde(default = "default_att_height")]
    pub height: f64,
    #[serde(default)]
    pub invisible: bool,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct AttrValueUpdate {
    pub tag: String,
    pub value: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct PurgeSummary {
    pub blocks: Vec<String>,
    pub layers: Vec<String>,
    pub linetypes: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct AuditIssue {
    pub code: &'static str,
    pub handle: String,
    pub detail: String,
    pub fixed: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct AuditReport {
    pub checked_entities: usize,
    pub errors_found: usize,
    pub fixed: usize,
    pub issues: Vec<AuditIssue>,
}

fn default_att_height() -> f64 {
    2.5
}

fn at([x, y]: [f64; 2]) -> Vector3 {
    Vector3::new(x, y, 0.0)
}

fn register(doc: &mut CadDocument, mut block: BlockRecord) -> Result<Handle> {
    let owner = doc.allocate_handle();
    block.handle = owner;
    block.block_entity_handle = doc.allocate_handle();
    block.block_end_handle = doc.allocate_handle();
    block.entity_handles.clear();
    block.insert_handles.clear();
    block.insert_count_bytes.clear();
    block.layout = Handle::NULL;
    doc.block_records.add(block)?;
    Ok(owner)
}

pub(super) fn create_block(
    doc: &mut CadDocument,
    name: &str,
    base_point: [f64; 2],
    handles: &[String],
    attdefs: &[AttDefSpec],
    keep_source: bool,
    touched: &mut Touched,
) -> Result<()> {
    let name = name.trim();
    if name.is_empty() || name.starts_with('*') || doc.block_records.contains(name) {
        bail!("choose an unused, non-anonymous block name: {name:?}");
    }
    let sources = resolve_all(doc, handles)?;
    if sources.is_empty()
        || sources
            .iter()
            .any(|&h| matches!(doc.get_entity(h), Some(EntityType::Viewport(_))))
    {
        bail!("select Model Space entities other than viewports for the block");
    }
    let mut block = BlockRecord::new(name);
    block.base_point = Vector3::ZERO;
    block.flags.has_attributes = !attdefs.is_empty();
    let owner = register(doc, block)?;
    let offset = Transform::from_translation(Vector3::new(-base_point[0], -base_point[1], 0.0));
    for &h in &sources {
        let source = doc.get_entity_arc(h).unwrap();
        let mut copy = fresh_entity(doc, &source);
        copy.common_mut().owner_handle = owner;
        copy.common_mut().entity_mode = None;
        copy.apply_transform(&offset);
        let handle = doc.add_entity(copy)?;
        if edit_annot::is_supported_dim_transform(doc.get_entity(handle).unwrap()) {
            super::redraw_dimension(doc, handle, true)?;
        }
    }
    for spec in attdefs {
        let mut def = AttributeDefinition::new(
            spec.tag.clone(),
            spec.prompt.clone(),
            spec.default_value.clone(),
        )
        .with_position(at(spec.pos))
        .with_height(spec.height);
        def.common.owner_handle = owner;
        def.flags.invisible = spec.invisible;
        if multiline(&spec.default_value) {
            def.mtext_flag = MTextFlag::ConstantMultiLine;
            def.is_multiline = true;
            def.embedded_mtext = Some(Box::new(
                MText::with_value(
                    spec.default_value
                        .replace("\r\n", "\\P")
                        .replace(['\n', '\r'], "\\P"),
                    def.insertion_point,
                )
                .with_height(def.height),
            ));
        }
        doc.add_entity(EntityType::AttributeDefinition(def))?;
    }
    if !keep_source {
        for &h in &sources {
            doc.remove_entity(h);
        }
        prune_removed(doc, &sources);
        touched.removed.extend(sources);
        insert_block(doc, name, "0", base_point, 1.0, 1.0, 0.0, &[], touched)?;
    }
    Ok(())
}

fn multiline(value: &str) -> bool {
    value.contains("\\P") || value.contains(['\n', '\r'])
}

fn set_attribute(a: &mut AttributeEntity, value: &str) {
    if a.embedded_mtext.is_none() && multiline(value) {
        a.is_multiline = true;
        a.mtext_flag = MTextFlag::MultiLine;
        let mut text = MText::with_value("", a.insertion_point).with_height(a.height);
        text.rotation = a.rotation;
        text.style.clone_from(&a.text_style);
        a.embedded_mtext = Some(Box::new(text));
    }
    a.common.raw_record = None;
    a.set_value(value);
}

#[allow(clippy::too_many_arguments)]
pub(super) fn insert_block(
    doc: &mut CadDocument,
    name: &str,
    layer: &str,
    pos: [f64; 2],
    scale_x: f64,
    scale_y: f64,
    rotation_deg: f64,
    attr_values: &[AttrValueUpdate],
    touched: &mut Touched,
) -> Result<()> {
    let block = doc
        .block_records
        .get(name)
        .ok_or_else(|| anyhow!("no block named {name}"))?;
    if is_space(&block.name) {
        bail!("cannot insert a drawing space");
    }
    if [scale_x, scale_y].iter().any(|&s| invalid_scale(s)) {
        bail!("block scales must be finite and nonzero");
    }
    let base = block.base_point;
    let mut insert = Insert::new(&block.name, at(pos));
    insert.common.layer = ensure_layer(doc, layer)?;
    let handle = doc.allocate_handle();
    insert.common.handle = handle;
    insert.set_x_scale(scale_x);
    insert.set_y_scale(scale_y);
    insert.set_z_scale(1.0);
    insert.rotation = rotation_deg.to_radians();
    let matrix = insert.get_transform().matrix * Matrix4::translation(-base.x, -base.y, -base.z);
    for entity in doc.entities_in_block(&insert.block_name) {
        let EntityType::AttributeDefinition(def) = entity else {
            continue;
        };
        let value = attr_values
            .iter()
            .find(|u| u.tag.eq_ignore_ascii_case(&def.tag))
            .map_or(&def.default_value, |u| &u.value);
        let mut attrib = AttributeEntity::from_definition(def, Some(value.clone()));
        set_attribute(&mut attrib, value);
        let mut e = EntityType::AttributeEntity(attrib);
        e.apply_transform(&Transform::from_matrix(matrix));
        let EntityType::AttributeEntity(attrib) = e else {
            unreachable!()
        };
        insert.attributes.push(attrib);
    }
    for a in &mut insert.attributes {
        a.common.handle = doc.allocate_handle();
        a.common.owner_handle = handle;
    }
    if !insert.attributes.is_empty() {
        insert.seqend_handle = Some(doc.allocate_handle());
    }
    doc.add_entity(EntityType::Insert(insert))?;
    doc.block_records
        .get_mut(name)
        .unwrap()
        .insert_handles
        .push(handle);
    touched.created.push(handle);
    Ok(())
}

pub(super) fn edit_attributes(
    doc: &mut CadDocument,
    handle: &str,
    attr_values: &[AttrValueUpdate],
    touched: &mut Touched,
) -> Result<()> {
    let h = resolve_all(doc, &[handle])?[0];
    let Some(EntityType::Insert(insert)) = doc.get_entity(h) else {
        bail!("entity {handle} is not an INSERT");
    };
    if attr_values.is_empty() {
        bail!("provide at least one attribute value");
    }
    for update in attr_values {
        if !insert
            .attributes
            .iter()
            .any(|a| a.tag.eq_ignore_ascii_case(&update.tag))
        {
            let tags = insert
                .attributes
                .iter()
                .map(|a| a.tag.as_str())
                .collect::<Vec<_>>();
            bail!(
                "unknown attribute {} (available tags: {})",
                update.tag,
                tags.join(", ")
            );
        }
    }
    let EntityType::Insert(insert) = entity_mut(doc, h)? else {
        unreachable!()
    };
    for a in &mut insert.attributes {
        if let Some(update) = attr_values
            .iter()
            .rfind(|u| a.tag.eq_ignore_ascii_case(&u.tag))
        {
            set_attribute(a, &update.value);
        }
    }
    touched.modified.push(h);
    Ok(())
}

pub(crate) fn insert_attributes(doc: &CadDocument, handle: Handle) -> Vec<(String, String, bool)> {
    let Some(EntityType::Insert(i)) = doc.get_entity(handle) else {
        return Vec::new();
    };
    i.attributes
        .iter()
        .map(|a| (a.tag.clone(), a.value.clone(), a.flags.invisible))
        .collect()
}

#[allow(clippy::too_many_arguments)]
pub(super) fn align_entities(
    doc: &mut CadDocument,
    handles: &[String],
    src1: [f64; 2],
    dst1: [f64; 2],
    src2: [f64; 2],
    dst2: [f64; 2],
    scale_to_fit: bool,
    touched: &mut Touched,
) -> Result<()> {
    let src = at(src2) - at(src1);
    let dst = at(dst2) - at(dst1);
    let [a, b] = [src, dst].map(|v| v.x.hypot(v.y));
    if !a.is_finite() || !b.is_finite() || a <= 1e-9 || b <= 1e-9 {
        bail!("ALIGN needs two distinct points in each pair");
    }
    let angle = dst.y.atan2(dst.x) - src.y.atan2(src.x);
    let scale = if scale_to_fit { b / a } else { 1.0 };
    let transform = Transform::from_translation(at(dst1))
        * Transform::from_rotation(Vector3::UNIT_Z, angle)
        * Transform::from_scaling(Vector3::new(scale, scale, 1.0))
        * Transform::from_translation(-at(src1));
    transform_all(doc, touched, handles, &transform, false)
}

fn is_space(name: &str) -> bool {
    name.eq_ignore_ascii_case("*Model_Space")
        || name.to_ascii_lowercase().starts_with("*paper_space")
}

fn invalid_scale(v: f64) -> bool {
    v == 0.0 || !v.is_finite()
}

// PURGE and WBLOCK differ in their roots, but follow the same drawing references.
#[derive(Default)]
struct References {
    blocks: HashSet<String>,
    layers: HashSet<String>,
    lines: HashSet<String>,
    texts: HashSet<String>,
    dims: HashSet<String>,
    handles: HashSet<Handle>,
}

impl References {
    fn common(&mut self, c: &EntityCommon) {
        self.layers.insert(key(&c.layer));
        self.lines.insert(key(&c.linetype));
        self.handles
            .extend([c.layer_handle, c.linetype_handle].into_iter().flatten());
    }

    fn collect(doc: &CadDocument, selection: Option<&[&EntityType]>) -> Self {
        let mut used = Self::default();
        let blocks: HashMap<_, _> = doc
            .block_records
            .iter()
            .filter(|b| !b.handle.is_null())
            .map(|b| (b.handle, b))
            .collect();
        let by_handle = |h| blocks.get(&h).map(|b| b.name.as_str());
        let mut pending = Vec::new();
        let mut entities = Vec::new();
        let mut styles = Vec::new();
        if let Some(roots) = selection {
            entities.extend_from_slice(roots);
        } else {
            for b in doc.block_records.iter() {
                if is_space(&b.name) || b.flags.is_xref || b.flags.is_xref_overlay {
                    pending.push(b.name.as_str());
                }
            }
            styles.extend(doc.dim_styles.iter());
            used.layers
                .extend(["0", "Defpoints", &doc.header.current_layer_name].map(key));
            used.lines.extend(
                [
                    "ByLayer",
                    "ByBlock",
                    "Continuous",
                    &doc.header.current_linetype_name,
                ]
                .map(key),
            );
        }
        loop {
            for s in styles.drain(..) {
                if !used.dims.insert(key(&s.name)) {
                    continue;
                }
                pending.extend(
                    [s.dimblk, s.dimblk1, s.dimblk2, s.dimldrblk]
                        .into_iter()
                        .filter_map(by_handle),
                );
                pending.extend([s.dimblk_name.as_str(), &s.dimblk1_name, &s.dimblk2_name]);
                used.texts.insert(key(&s.dimtxsty));
                used.handles.extend([
                    s.dimtxsty_handle,
                    s.dimltex_handle,
                    s.dimltex1_handle,
                    s.dimltex2_handle,
                ]);
            }
            for e in entities.drain(..) {
                used.common(e.common());
                match e {
                    EntityType::Insert(i) => {
                        pending.push(&i.block_name);
                        for a in &i.attributes {
                            used.common(&a.common);
                            used.texts.insert(key(&a.text_style));
                            if let Some(m) = &a.embedded_mtext {
                                used.texts.insert(key(&m.style));
                            }
                        }
                    }
                    EntityType::Dimension(d) => {
                        pending.push(&d.base().block_name);
                        styles.extend(doc.dim_styles.get(&d.base().style_name));
                    }
                    EntityType::Leader(l) => styles.extend(doc.dim_styles.get(&l.dimension_style)),
                    EntityType::Table(t) => pending.push(
                        t.block_record_handle
                            .and_then(by_handle)
                            .unwrap_or(&t.block_name),
                    ),
                    EntityType::MultiLeader(m) => {
                        pending.extend(
                            [
                                m.block_content_handle,
                                m.context.block_content_handle,
                                m.arrowhead_handle,
                            ]
                            .into_iter()
                            .flatten()
                            .filter_map(by_handle),
                        );
                        used.handles.extend(
                            [
                                m.line_type_handle,
                                m.text_style_handle,
                                m.context.text_style_handle,
                            ]
                            .into_iter()
                            .flatten(),
                        );
                    }
                    EntityType::Viewport(v) => used.handles.extend(&v.frozen_layers),
                    EntityType::Text(t) => {
                        used.texts.insert(key(&t.style));
                    }
                    EntityType::MText(t) => {
                        used.texts.insert(key(&t.style));
                    }
                    EntityType::AttributeDefinition(a) => {
                        used.texts.insert(key(&a.text_style));
                        if let Some(m) = &a.embedded_mtext {
                            used.texts.insert(key(&m.style));
                        }
                    }
                    _ => {}
                }
            }
            for name in pending.drain(..) {
                if !name.is_empty() && used.blocks.insert(key(name)) {
                    entities.extend(doc.entities_in_block(name));
                }
            }
            if entities.is_empty() && styles.is_empty() {
                break;
            }
        }
        used.handles.remove(&Handle::NULL);
        for l in doc.layers.iter() {
            if used.handles.contains(&l.handle) {
                used.layers.insert(key(&l.name));
            }
            if used.layers.contains(&key(&l.name)) {
                used.lines.insert(key(&l.line_type));
            }
        }
        for l in doc.line_types.iter() {
            if used.handles.contains(&l.handle) {
                used.lines.insert(key(&l.name));
            }
            if used.lines.contains(&key(&l.name)) {
                used.handles.extend(
                    l.elements
                        .iter()
                        .filter_map(|e| e.complex.as_ref().map(|c| c.style_handle)),
                );
            }
        }
        for t in doc.text_styles.iter() {
            if used.handles.contains(&t.handle) {
                used.texts.insert(key(&t.name));
            }
        }
        used
    }
}

pub fn purge_document(doc: &mut CadDocument) -> PurgeSummary {
    fn unused<T: TableEntry>(table: &Table<T>, used: &HashSet<String>) -> Vec<String> {
        table
            .iter()
            .map(TableEntry::name)
            .filter(|n| !used.contains(&key(n)))
            .map(str::to_owned)
            .collect()
    }
    let used = References::collect(doc, None);
    let blocks = unused(&doc.block_records, &used.blocks);
    let layers = unused(&doc.layers, &used.layers);
    let linetypes = unused(&doc.line_types, &used.lines);
    let mut removed = Vec::new();
    for name in &blocks {
        let b = doc.block_records.remove(name).unwrap();
        for h in b
            .entity_handles
            .into_iter()
            .chain([b.block_entity_handle, b.block_end_handle])
        {
            if !h.is_null() {
                doc.remove_entity(h);
                removed.push(h);
            }
        }
    }
    prune_removed(doc, &removed);
    for name in &layers {
        doc.layers.remove(name);
    }
    for name in &linetypes {
        doc.line_types.remove(name);
    }
    PurgeSummary {
        blocks,
        layers,
        linetypes,
    }
}

fn non_finite(v: Vector3) -> bool {
    !v.x.is_finite() || !v.y.is_finite() || !v.z.is_finite()
}

pub fn audit_document(doc: &mut CadDocument, fix: bool) -> AuditReport {
    let mut issues = Vec::new();
    let mut report = |code, h: Handle, detail: String| {
        issues.push(AuditIssue {
            code,
            handle: format!("{h:X}"),
            detail,
            fixed: fix,
        });
    };
    let mut checked_entities = 0;
    let mut removed = Vec::new();
    let mut scales = Vec::new();
    for block in doc.block_records.iter() {
        for &h in &block.entity_handles {
            let Some(e) = doc.get_entity(h) else {
                report("orphan_handle", h, block.name.clone());
                removed.push(h);
                continue;
            };
            checked_entities += 1;
            let mut remove = false;
            let bad_coord = match e {
                EntityType::Insert(i) => {
                    if !doc.block_records.contains(&i.block_name) {
                        report("dangling_block", h, i.block_name.clone());
                        remove = true;
                    }
                    let scale = [i.x_scale(), i.y_scale(), i.z_scale()];
                    if scale.into_iter().any(invalid_scale) {
                        report("zero_scale_insert", h, format!("scale {scale:?}"));
                        scales.push((h, scale.map(|v| if invalid_scale(v) { 1.0 } else { v })));
                    }
                    non_finite(i.insert_point)
                }
                EntityType::Circle(acadrust::entities::Circle { radius, .. })
                | EntityType::Arc(acadrust::entities::Arc { radius, .. }) => {
                    if *radius <= 0.0 || !radius.is_finite() {
                        report("zero_radius", h, format!("radius {radius}"));
                        remove = true;
                    }
                    false
                }
                EntityType::Line(l) => non_finite(l.start) || non_finite(l.end),
                EntityType::Text(t) => {
                    non_finite(t.insertion_point) || t.alignment_point.is_some_and(non_finite)
                }
                EntityType::MText(t) => non_finite(t.insertion_point),
                EntityType::LwPolyline(p) => {
                    if p.vertices.len() < 2 {
                        report(
                            "degenerate_polyline",
                            h,
                            format!("{} vertices", p.vertices.len()),
                        );
                        remove = true;
                    }
                    !p.elevation.is_finite()
                        || p.vertices
                            .iter()
                            .any(|v| !v.location.x.is_finite() || !v.location.y.is_finite())
                }
                _ => false,
            };
            if bad_coord {
                report(
                    "non_finite_coord",
                    h,
                    e.as_entity().entity_type().to_owned(),
                );
            }
            if remove || bad_coord {
                removed.push(h);
            }
        }
    }
    if fix {
        for (h, [x, y, z]) in scales {
            if let Some(EntityType::Insert(i)) = doc.get_entity_mut(h) {
                i.set_scale_unchecked(x, y, z);
            }
        }
        for &h in &removed {
            doc.remove_entity(h);
        }
        prune_removed(doc, &removed);
    }
    AuditReport {
        checked_entities,
        errors_found: issues.len(),
        fixed: if fix { issues.len() } else { 0 },
        issues,
    }
}

fn copy_table<T: TableEntry + Clone>(
    source: &Table<T>,
    names: &HashSet<String>,
    dest: &mut CadDocument,
    table: fn(&mut CadDocument) -> &mut Table<T>,
    map: &mut HashMap<Handle, Handle>,
) {
    for row in source.iter().filter(|row| names.contains(&key(row.name()))) {
        let existing = table(dest).get(row.name()).map(TableEntry::handle);
        let handle = existing.unwrap_or_else(|| dest.allocate_handle());
        map.insert(row.handle(), handle);
        let mut entry = row.clone();
        entry.set_handle(handle);
        table(dest).add_or_replace(entry);
    }
}

fn remap_entity(e: &mut EntityType, map: &HashMap<Handle, Handle>) {
    let remap = |h: Handle| map.get(&h).copied();
    let common = |c: &mut EntityCommon| {
        c.layer_handle = c.layer_handle.and_then(remap);
        c.linetype_handle = c.linetype_handle.and_then(remap);
        c.raw_record = None;
    };
    common(e.common_mut());
    match e {
        EntityType::Insert(i) => {
            for a in &mut i.attributes {
                common(&mut a.common);
                a.attdef_handle = remap(a.attdef_handle).unwrap_or(Handle::NULL);
            }
        }
        EntityType::Table(t) => t.block_record_handle = t.block_record_handle.and_then(remap),
        EntityType::MultiLeader(m) => {
            for h in [
                &mut m.block_content_handle,
                &mut m.context.block_content_handle,
                &mut m.arrowhead_handle,
                &mut m.line_type_handle,
                &mut m.text_style_handle,
                &mut m.context.text_style_handle,
            ] {
                *h = h.and_then(remap);
            }
            for a in &mut m.block_attributes {
                a.attribute_definition_handle = a.attribute_definition_handle.and_then(remap);
            }
        }
        EntityType::Viewport(v) => {
            v.frozen_layers = v.frozen_layers.iter().copied().filter_map(remap).collect();
            v.clip_boundary_handle = remap(v.clip_boundary_handle).unwrap_or(Handle::NULL);
        }
        EntityType::Leader(l) => {
            l.annotation_handle = remap(l.annotation_handle).unwrap_or(Handle::NULL)
        }
        _ => {}
    }
}

pub fn wblock_bytes(
    doc: &CadDocument,
    handles: &[Handle],
    block_name: Option<&str>,
    base_point: [f64; 2],
    as_dwg: bool,
) -> Result<(Vec<u8>, usize)> {
    if handles.is_empty() != block_name.is_some() {
        bail!("specify either entity handles or a block name");
    }
    let mut origin = at(base_point);
    let roots: Vec<_> = if let Some(name) = block_name {
        let b = doc
            .block_records
            .get(name)
            .ok_or_else(|| anyhow!("no block named {name}"))?;
        origin = origin + b.base_point;
        doc.entities_in_block(name).collect()
    } else {
        let mut seen = HashSet::new();
        handles
            .iter()
            .copied()
            .filter(|&h| seen.insert(h))
            .map(|h| {
                doc.get_entity(h)
                    .ok_or_else(|| anyhow!("no entity has handle {h:X}"))
            })
            .collect::<Result<_>>()?
    };
    let used = References::collect(doc, Some(&roots));
    let mut out = CadDocument::with_version(DxfVersion::AC1027);
    out.header.insertion_units = doc.header.insertion_units;
    out.header.measurement = doc.header.measurement;
    let mut map = HashMap::new();
    let mut members = Vec::new();
    let offset = Transform::from_translation(-origin);
    let displays: HashSet<_> = roots
        .iter()
        .filter_map(|e| match e {
            EntityType::Dimension(d) => Some(key(&d.base().block_name)),
            _ => None,
        })
        .collect();
    let blocks: Vec<_> = doc
        .block_records
        .iter()
        .filter(|b| used.blocks.contains(&key(&b.name)) && !is_space(&b.name))
        .collect();
    for b in &blocks {
        let owner = register(&mut out, (*b).clone())?;
        let target = out.block_records.get(&b.name).unwrap();
        map.insert(b.handle, owner);
        map.insert(b.block_entity_handle, target.block_entity_handle);
        map.insert(b.block_end_handle, target.block_end_handle);
        let shift = displays.contains(&key(&b.name));
        members.extend(doc.entities_in_block(&b.name).map(|e| (e, owner, shift)));
    }
    let model = out.header.model_space_block_handle;
    members.extend(roots.into_iter().map(|e| (e, model, true)));
    copy_table(
        &doc.layers,
        &used.layers,
        &mut out,
        |d| &mut d.layers,
        &mut map,
    );
    copy_table(
        &doc.line_types,
        &used.lines,
        &mut out,
        |d| &mut d.line_types,
        &mut map,
    );
    copy_table(
        &doc.text_styles,
        &used.texts,
        &mut out,
        |d| &mut d.text_styles,
        &mut map,
    );
    copy_table(
        &doc.dim_styles,
        &used.dims,
        &mut out,
        |d| &mut d.dim_styles,
        &mut map,
    );
    map.remove(&Handle::NULL);
    let remap = |h: &mut Handle| *h = map.get(h).copied().unwrap_or(Handle::NULL);
    for s in out
        .dim_styles
        .iter_mut()
        .filter(|s| used.dims.contains(&key(&s.name)))
    {
        for h in [
            &mut s.dimblk,
            &mut s.dimblk1,
            &mut s.dimblk2,
            &mut s.dimldrblk,
            &mut s.dimtxsty_handle,
            &mut s.dimltex_handle,
            &mut s.dimltex1_handle,
            &mut s.dimltex2_handle,
        ] {
            remap(h);
        }
    }
    for l in out.line_types.iter_mut() {
        for c in l.elements.iter_mut().filter_map(|e| e.complex.as_mut()) {
            remap(&mut c.style_handle);
        }
    }
    let mut copies = Vec::with_capacity(members.len());
    for (source, owner, shift) in members {
        let mut copy = fresh_entity(&mut out, source);
        map.insert(source.common().handle, copy.common().handle);
        copy.common_mut().owner_handle = owner;
        copy.common_mut().entity_mode = None;
        if shift {
            copy.apply_transform(&offset);
            if let (EntityType::Dimension(d), EntityType::Dimension(original)) = (&mut copy, source)
            {
                d.base_mut().actual_measurement = original.base().actual_measurement;
            }
        }
        copies.push(copy);
    }
    for mut e in copies {
        remap_entity(&mut e, &map);
        out.add_entity(e)?;
    }
    for b in blocks {
        if let Some(graph) = doc.export_block_graph(b.handle) {
            out.import_block_graph(&graph, map[&b.handle], &map);
        }
    }
    if as_dwg {
        edit_annot::export_dwg_bytes(&out)
    } else {
        Ok((DxfWriter::new(&out).write_to_vec()?, 0))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::edit::{EditOp, EditSession};
    use crate::load::read_document_bytes;
    use acadrust::entities::{
        Arc, Circle, Line, LwPolyline, MultiLeader, Table as AcadTable, Text, Viewport,
    };
    use acadrust::tables::{DimStyle, LineType, TextStyle};
    use std::f64::consts::FRAC_PI_2;

    fn hex(h: Handle) -> String {
        format!("{h:X}")
    }
    fn line(doc: &mut CadDocument) -> Handle {
        doc.add_entity(EntityType::Line(Line::from_points(
            at([10.0, 20.0]),
            at([14.0, 20.0]),
        )))
        .unwrap()
    }
    fn insert(doc: &CadDocument, h: Handle) -> &Insert {
        let Some(EntityType::Insert(i)) = doc.get_entity(h) else {
            panic!("missing insert {h:X}")
        };
        i
    }
    fn update(tag: &str, value: &str) -> AttrValueUpdate {
        AttrValueUpdate {
            tag: tag.into(),
            value: value.into(),
        }
    }
    fn fixture(keep: bool) -> (CadDocument, Handle, Touched) {
        let mut doc = CadDocument::with_version(DxfVersion::AC1032);
        let h = line(&mut doc);
        let mut t = Touched::default();
        let specs: Vec<AttDefSpec> = serde_json::from_value(serde_json::json!([
            {"tag":"ID","pos":[3,4],"default_value":"A\\PB","prompt":"Room","height":2},
            {"tag":"NOTE","pos":[1,2],"default_value":"n","invisible":true}
        ]))
        .unwrap();
        create_block(
            &mut doc,
            "Door",
            [10.0, 20.0],
            &[hex(h)],
            &specs,
            keep,
            &mut t,
        )
        .unwrap();
        (doc, h, t)
    }
    fn reload(doc: &CadDocument, dwg: bool) -> CadDocument {
        if dwg {
            read_document_bytes("b.dwg", &edit_annot::export_dwg_bytes(doc).unwrap().0).unwrap()
        } else {
            read_document_bytes("b.dxf", &DxfWriter::new(doc).write_to_vec().unwrap()).unwrap()
        }
    }

    #[test]
    fn create_keeps_or_replaces_and_reblocks_with_fresh_inline_handles() {
        for keep in [true, false] {
            let (mut doc, h, mut t) = fixture(keep);
            let block = doc.block_records.get("DOOR").unwrap();
            assert_eq!(block.base_point, Vector3::ZERO);
            assert!(block.flags.has_attributes);
            assert_eq!(block.entity_handles.len(), 3);
            let mut parts = doc.entities_in_block("door");
            let Some(EntityType::Line(l)) = parts.next() else {
                panic!()
            };
            assert_eq!((l.start, l.end), (Vector3::ZERO, at([4.0, 0.0])));
            assert!(
                parts.all(|e| matches!(e, EntityType::AttributeDefinition(_))
                    && e.common().owner_handle == block.handle)
            );
            assert_eq!(
                doc.block_records
                    .get("*Model_Space")
                    .unwrap()
                    .entity_handles
                    .contains(&h),
                keep
            );
            drop(parts);
            assert_eq!(doc.get_entity(h).is_some(), keep);
            if keep {
                assert!(t.created.is_empty() && t.removed.is_empty());
                continue;
            }
            assert_eq!(t.removed, [h]);
            let first = t.created[0];
            assert_eq!(block.insert_handles, [first]);
            assert_eq!(
                insert_attributes(&doc, first),
                [
                    ("ID".into(), "A\\PB".into(), false),
                    ("NOTE".into(), "n".into(), true)
                ]
            );
            let old = insert(&doc, first).clone();
            assert_eq!(old.insert_point, at([10.0, 20.0]));
            assert_eq!(old.attributes[0].insertion_point, at([13.0, 24.0]));
            create_block(
                &mut doc,
                "Pair",
                [8.0, 18.0],
                &[hex(first)],
                &[],
                false,
                &mut t,
            )
            .unwrap();
            let nested = doc.block_records.get("pair").unwrap().entity_handles[0];
            assert_eq!(
                doc.block_records.get("Door").unwrap().insert_handles,
                [nested]
            );
            let i = insert(&doc, nested);
            assert_eq!(i.insert_point, at([2.0, 2.0]));
            assert_eq!(i.attributes[0].insertion_point, at([5.0, 6.0]));
            assert_ne!(i.seqend_handle, old.seqend_handle);
            for (a, b) in i.attributes.iter().zip(old.attributes) {
                assert_ne!(a.common.handle, b.common.handle);
                assert_eq!(a.common.owner_handle, nested);
            }
            assert_eq!(audit_document(&mut doc, false).errors_found, 0);
        }
    }

    #[test]
    fn invalid_block_inputs_do_not_change_the_drawing() {
        let (mut doc, h, mut t) = fixture(true);
        let vp = doc
            .add_entity(EntityType::Viewport(Box::default()))
            .unwrap();
        let nested = doc.block_records.get("Door").unwrap().entity_handles[0];
        for (name, handles) in [
            (" ", vec![hex(h)]),
            ("*A", vec![hex(h)]),
            ("dOOr", vec![hex(h)]),
            ("New", vec![]),
            ("New", vec![hex(nested)]),
            ("New", vec![hex(vp)]),
            ("New", vec!["FFFF".to_owned()]),
        ] {
            assert!(create_block(&mut doc, name, [0.0; 2], &handles, &[], false, &mut t).is_err());
        }
        for (name, sx, sy) in [
            ("missing", 1., 1.),
            ("*Model_Space", 1., 1.),
            ("*paper_space", 1., 1.),
            ("Door", 0., 1.),
            ("Door", 1., f64::NAN),
        ] {
            assert!(insert_block(&mut doc, name, "New", [0.; 2], sx, sy, 0., &[], &mut t).is_err());
        }
        assert!(edit_attributes(&mut doc, &hex(h), &[update("ID", "bad")], &mut t).is_err());
        assert!(!doc.block_records.contains("New") && !doc.layers.contains("New"));
        assert!(t.created.is_empty() && t.removed.is_empty());
    }

    #[test]
    fn r2018_multiline_attributes_keep_world_geometry_and_edit_atomically() {
        let (mut doc, _, mut t) = fixture(true);
        doc.block_records.get_mut("Door").unwrap().base_point = at([1., 1.]);
        insert_block(
            &mut doc,
            "door",
            "Tags",
            [100., 50.],
            2.,
            3.,
            90.,
            &[update("id", "Left\\PRight")],
            &mut t,
        )
        .unwrap();
        let h = t.created[0];
        let i = insert(&doc, h);
        assert_eq!(i.block_name, "Door");
        assert_eq!(i.attributes[0].common.owner_handle, h);
        assert!(i.seqend_handle.is_some());
        let check = |doc: &CadDocument, expected: &str| {
            let a = &insert(doc, h).attributes[0];
            assert_eq!(a.value, expected);
            let m = a.embedded_mtext.as_ref().unwrap();
            assert_eq!(m.value, expected);
            for (p, height, rotation) in [
                (a.insertion_point, a.height, a.rotation),
                (m.insertion_point, m.height, m.rotation),
            ] {
                assert!((p - at([91., 54.])).length() < 1e-7, "{p:?}");
                assert!((height - 4.0).abs() < 1e-7, "{height}");
                assert!((rotation - FRAC_PI_2).abs() < 1e-7, "{rotation}");
            }
        };
        check(&doc, "Left\\PRight");
        assert!(edit_attributes(&mut doc, &hex(h), &[], &mut t).is_err());
        let error = edit_attributes(
            &mut doc,
            &hex(h),
            &[update("id", "changed"), update("X", "bad")],
            &mut t,
        )
        .unwrap_err();
        assert!(error.to_string().contains("ID, NOTE"));
        check(&doc, "Left\\PRight");
        assert!(t.modified.is_empty());
        edit_attributes(&mut doc, &hex(h), &[update("Id", "New\\PValue")], &mut t).unwrap();
        assert_eq!(t.modified, [h]);
        check(&doc, "New\\PValue");
        for dwg in [false, true] {
            let mut reopened = reload(&doc, dwg);
            check(&reopened, "New\\PValue");
            edit_attributes(&mut reopened, &hex(h), &[update("ID", "A\nB")], &mut t).unwrap();
            assert_eq!(
                insert(&reopened, h).attributes[0]
                    .embedded_mtext
                    .as_ref()
                    .unwrap()
                    .value,
                "A\\PB"
            );
        }
    }

    #[test]
    fn align_refuses_an_unsupported_selection_before_moving_the_first_member() {
        use acadrust::entities::{Dimension, DimensionOrdinate};
        let mut doc = CadDocument::new();
        let h = line(&mut doc);
        let ord = Dimension::Ordinate(DimensionOrdinate::x_ordinate(Vector3::ZERO, at([1., 1.])));
        let other = doc
            .add_entity(EntityType::Dimension(Box::new(ord)))
            .unwrap();
        assert!(
            align_entities(
                &mut doc,
                &[hex(h), hex(other)],
                [0., 0.],
                [5., 6.],
                [1., 0.],
                [5., 8.],
                true,
                &mut Touched::default()
            )
            .is_err()
        );
        assert!(matches!(doc.get_entity(h),Some(EntityType::Line(l)) if l.start==at([10.,20.])));
    }

    #[test]
    fn align_rotates_around_the_first_pair_and_optionally_scales() {
        for fit in [true, false] {
            let mut doc = CadDocument::new();
            let h = line(&mut doc);
            let mut t = Touched::default();
            let (src, dst) = ([10., 20.], [5., 6.]);
            edit_annot::add_dim_angular(
                &mut doc,
                "0",
                src,
                [14., 20.],
                [10., 24.],
                [7., 18.],
                None,
                None,
                &mut t,
            )
            .unwrap();
            let dim = t.created[0];
            for (a, b) in [(src, [5., 14.]), ([14., 20.], dst)] {
                assert!(align_entities(&mut doc, &[hex(h)], src, dst, a, b, fit, &mut t).is_err());
            }
            align_entities(
                &mut doc,
                &[hex(h), hex(dim)],
                src,
                dst,
                [14., 20.],
                [5., 14.],
                fit,
                &mut t,
            )
            .unwrap();
            let Some(EntityType::Line(l)) = doc.get_entity(h) else {
                panic!()
            };
            assert!((l.start - at(dst)).length() < 1e-8);
            assert!((l.end - at([5., if fit { 14. } else { 10. }])).length() < 1e-8);
            let Some(EntityType::Dimension(d)) = doc.get_entity(dim) else {
                panic!()
            };
            assert!((d.base().actual_measurement.to_degrees() - 270.).abs() < 1e-7);
            assert!(
                doc.entities_in_block(&d.base().block_name)
                    .any(|e| matches!(e,EntityType::Arc(a) if (a.center-at(dst)).length()<1e-7))
            );
            assert_eq!(t.modified, [h, dim]);
        }
    }

    fn block(doc: &mut CadDocument, name: &str) -> Handle {
        register(doc, BlockRecord::new(name)).unwrap()
    }
    fn linetype(doc: &mut CadDocument, name: &str) -> Handle {
        let mut l = LineType::new(name);
        let handle = doc.allocate_handle();
        l.handle = handle;
        doc.line_types.add(l).unwrap();
        handle
    }

    #[test]
    fn purge_follows_nested_blocks_styles_and_viewport_dependencies() {
        let (mut doc, _, mut t) = fixture(false);
        let first = t.created[0];
        create_block(
            &mut doc,
            "Outer",
            [0.; 2],
            &[hex(first)],
            &[],
            false,
            &mut t,
        )
        .unwrap();
        let nested = doc.block_records.get("Door").unwrap().insert_handles[0];
        for name in [
            "Attr",
            "Frozen",
            "Current",
            "Defpoints",
            "Gone",
            "PaperOnly",
        ] {
            ensure_layer(&mut doc, name).unwrap();
        }
        for name in ["AttrDash", "LayerDash", "HeaderDash", "GoneDash"] {
            linetype(&mut doc, name);
        }
        doc.layers.get_mut("Attr").unwrap().line_type = "LayerDash".into();
        doc.header.current_layer_name = "CURRENT".into();
        doc.header.current_linetype_name = "HeaderDash".into();
        let Some(EntityType::Insert(i)) = doc.get_entity_mut(nested) else {
            panic!()
        };
        i.attributes[0].common.layer = "Attr".into();
        i.attributes[0].common.linetype = "AttrDash".into();
        let mut vp = Viewport::new();
        vp.common.layer = "PaperOnly".into();
        vp.frozen_layers
            .push(doc.layers.get("Frozen").unwrap().handle);
        doc.add_entity_to_layout(EntityType::Viewport(Box::new(vp)), "Layout1")
            .unwrap();
        block(&mut doc, "Ref");
        doc.block_records.get_mut("Ref").unwrap().flags.is_xref = true;
        block(&mut doc, "Overlay");
        doc.block_records
            .get_mut("Overlay")
            .unwrap()
            .flags
            .is_xref_overlay = true;
        let mut leader = MultiLeader::new();
        leader.block_content_handle = Some(block(&mut doc, "Lead"));
        leader.context.block_content_handle = Some(block(&mut doc, "Context"));
        doc.add_entity(EntityType::MultiLeader(Box::new(leader)))
            .unwrap();
        let mut style = DimStyle::new("Arrows");
        style.handle = doc.allocate_handle();
        style.dimblk = block(&mut doc, "Arrow");
        style.dimblk1 = block(&mut doc, "Left");
        style.dimblk2 = block(&mut doc, "Right");
        style.dimldrblk = block(&mut doc, "Leader");
        doc.dim_styles.add(style).unwrap();
        edit_annot::add_dim_angular(
            &mut doc,
            "0",
            [0., 0.],
            [1., 0.],
            [0., 1.],
            [-1., 0.],
            None,
            None,
            &mut t,
        )
        .unwrap();
        let mut table = AcadTable::new(Vector3::ZERO, 1, 1);
        table.block_name = "*T3".into();
        block(&mut doc, "*T3");
        doc.add_entity(EntityType::Table(Box::new(table))).unwrap();
        let unused = block(&mut doc, "Unused");
        let mut orphan = Insert::new("Door", Vector3::ZERO);
        orphan.common.owner_handle = unused;
        let h = doc.add_entity(EntityType::Insert(orphan)).unwrap();
        doc.block_records
            .get_mut("Door")
            .unwrap()
            .insert_handles
            .push(h);
        let summary = purge_document(&mut doc);
        assert_eq!(summary.blocks, ["Unused"]);
        assert_eq!(summary.layers, ["Gone"]);
        assert_eq!(summary.linetypes, ["GoneDash"]);
        assert!(doc.get_entity(h).is_none());
        assert_eq!(
            doc.block_records.get("Door").unwrap().insert_handles,
            [nested]
        );
        assert_eq!(audit_document(&mut doc, false).errors_found, 0);
        assert!(purge_document(&mut doc).blocks.is_empty());
    }

    #[test]
    fn dwg_table_protects_its_anonymous_block_by_handle() {
        let mut doc = CadDocument::with_version(DxfVersion::AC1027);
        let b = block(&mut doc, "*T1");
        doc.block_records.get_mut("*T1").unwrap().flags.anonymous = true;
        let mut table = AcadTable::new(Vector3::ZERO, 1, 1);
        table.set_cell_text(0, 0, "Room");
        table.block_record_handle = Some(b);
        doc.add_entity(EntityType::Table(Box::new(table))).unwrap();
        let mut doc = reload(&doc, true);
        let h = doc.model_space_entities().next().unwrap().common().handle;
        let Some(EntityType::Table(t)) = doc.get_entity(h) else {
            panic!()
        };
        assert_eq!(t.block_record_handle, Some(b));
        assert!(t.block_name.is_empty());
        // The DWG reader renumbers anonymous names. The table only carries this handle.
        block(&mut doc, "*T2");
        assert_eq!(purge_document(&mut doc).blocks, ["*T2"]);
        assert!(doc.block_records.iter().any(|r| r.handle == b));
    }

    #[test]
    fn erase_prunes_both_owner_and_insert_indexes() {
        let (doc, _, t) = fixture(false);
        let mut session = EditSession::from_document(doc);
        let h = t.created[0];
        session
            .apply_batch(&[EditOp::Erase {
                handles: vec![hex(h)],
            }])
            .unwrap();
        let mut doc = session.doc().clone();
        assert!(
            doc.block_records
                .get("Door")
                .unwrap()
                .insert_handles
                .is_empty()
        );
        assert!(
            doc.block_records
                .get("*Model_Space")
                .unwrap()
                .entity_handles
                .is_empty()
        );
        assert_eq!(audit_document(&mut doc, false).errors_found, 0);
        session.undo().unwrap();
        assert_eq!(
            session
                .doc()
                .block_records
                .get("Door")
                .unwrap()
                .insert_handles,
            [h]
        );
    }

    #[test]
    fn audit_checks_all_spaces_and_fixes_all_six_issues() {
        let (mut doc, _, t) = fixture(false);
        let h = t.created[0];
        let Some(EntityType::Insert(i)) = doc.get_entity_mut(h) else {
            panic!()
        };
        i.set_scale_unchecked(0., f64::NAN, -2.);
        let mut bad = Insert::new("Missing", Vector3::ZERO);
        bad.common.owner_handle = doc.block_records.get("Door").unwrap().handle;
        doc.add_entity(EntityType::Insert(bad)).unwrap();
        let circle = Circle::from_center_radius(Vector3::ZERO, 0.);
        doc.add_entity_to_layout(EntityType::Circle(circle), "Layout1")
            .unwrap();
        let mut arc = Arc::new();
        arc.radius = f64::INFINITY;
        let inf = at([f64::NAN, 0.]);
        for e in [
            EntityType::Arc(arc),
            EntityType::LwPolyline(LwPolyline::new()),
            EntityType::Line(Line::from_points(inf, Vector3::ZERO)),
            EntityType::Text(Text::with_value("test", inf)),
            EntityType::MText(Box::new(MText::with_value("test", inf))),
            EntityType::Insert(Insert::new("Door", inf)),
            super::super::polyline(&[[1., 0.], [0., f64::INFINITY]], false),
        ] {
            doc.add_entity(e).unwrap();
        }
        doc.block_records
            .get_mut("Door")
            .unwrap()
            .entity_handles
            .push(Handle::new(0xffff));
        let result = audit_document(&mut doc, false);
        assert_eq!(result.errors_found, 11, "{:?}", result.issues);
        assert_eq!(result.fixed, 0);
        assert!(result.issues.iter().all(|i| !i.fixed));
        for code in [
            "dangling_block",
            "zero_scale_insert",
            "zero_radius",
            "non_finite_coord",
            "degenerate_polyline",
            "orphan_handle",
        ] {
            assert!(result.issues.iter().any(|issue| issue.code == code));
        }
        let fixed = audit_document(&mut doc, true);
        assert_eq!(fixed.fixed, result.errors_found);
        assert!(fixed.issues.iter().all(|i| i.fixed));
        let i = insert(&doc, h);
        assert_eq!([i.x_scale(), i.y_scale(), i.z_scale()], [1., 1., -2.]);
        assert_eq!(audit_document(&mut doc, false).errors_found, 0);
        assert_eq!(doc.model_space_entities().count(), 1);
    }

    #[test]
    fn wblock_exports_shifted_selection_or_definition_and_its_dependencies() {
        let (mut doc, _, mut t) = fixture(false);
        let h = t.created[0];
        doc.header.insertion_units = 4;
        doc.header.measurement = 1;
        block(&mut doc, "Unused");
        ensure_layer(&mut doc, "Unused").unwrap();
        let mut style = TextStyle::new("Tags");
        style.handle = doc.allocate_handle();
        doc.text_styles.add(style).unwrap();
        let dash = linetype(&mut doc, "ShortDash");
        ensure_layer(&mut doc, "Frame").unwrap();
        let door = doc.block_records.get("Door").unwrap();
        let member = door.entity_handles[0];
        let layer = doc.layers.get("Frame").unwrap().handle;
        let Some(EntityType::Line(l)) = doc.get_entity_mut(member) else {
            panic!()
        };
        l.common.layer = "Frame".into();
        l.common.layer_handle = Some(layer);
        l.common.linetype = "ShortDash".into();
        l.common.linetype_handle = Some(dash);
        let Some(EntityType::Insert(i)) = doc.get_entity_mut(h) else {
            panic!()
        };
        i.attributes[0].text_style = "Tags".into();
        create_block(
            &mut doc,
            "Container",
            [1., 2.],
            &[hex(h)],
            &[],
            true,
            &mut t,
        )
        .unwrap();
        doc.block_records.get_mut("Container").unwrap().base_point = at([3., 4.]);
        let origin = [2., 5.];
        assert!(wblock_bytes(&doc, &[], None, origin, false).is_err());
        assert!(wblock_bytes(&doc, &[h], Some("Door"), origin, false).is_err());
        assert!(wblock_bytes(&doc, &[], Some("Missing"), origin, false).is_err());
        for dwg in [false, true] {
            for (selection, name, expected) in [
                (vec![h], None, [8., 15.]),
                (vec![], Some("container"), [4., 9.]),
            ] {
                let (bytes, warnings) = wblock_bytes(&doc, &selection, name, origin, dwg).unwrap();
                if !dwg {
                    assert_eq!(warnings, 0);
                }
                let out = read_document_bytes(if dwg { "w.dwg" } else { "w.dxf" }, &bytes).unwrap();
                assert_eq!(out.version, DxfVersion::AC1027);
                assert_eq!(out.header.insertion_units, 4);
                assert_eq!(out.header.measurement, 1);
                assert!(!out.block_records.contains("Unused") && !out.layers.contains("Unused"));
                assert!(out.layers.contains("Frame") && out.line_types.contains("ShortDash"));
                assert!(out.text_styles.contains("Tags"));
                assert_eq!(out.model_space_entities().count(), 1);
                let Some(EntityType::Insert(i)) = out.model_space_entities().next() else {
                    panic!()
                };
                assert_eq!(i.insert_point, at(expected));
                assert_eq!(i.block_name, "Door");
                assert_eq!(i.attributes.len(), 2);
                assert_eq!(i.attributes[0].insertion_point, at(expected) + at([3., 4.]));
                assert_eq!(i.attributes[0].common.owner_handle, i.common.handle);
                assert_ne!(i.attributes[0].common.handle, i.common.handle);
                assert!(i.seqend_handle.is_some());
                let door = out.block_records.get("Door").unwrap();
                assert_eq!(door.entity_handles.len(), 3);
                assert!(
                    out.entities_in_block("Door")
                        .all(|e| e.common().owner_handle == door.handle)
                );
                let Some(EntityType::Line(l)) = out.entities_in_block("Door").next() else {
                    panic!()
                };
                assert_eq!(l.common.layer, "Frame");
                assert!(l.common.linetype.eq_ignore_ascii_case("ShortDash"));
            }
        }
        assert_eq!(insert(&doc, h).insert_point, at([10., 20.]));
    }

    #[test]
    fn wblock_remaps_dimension_style_arrow_and_translates_display_geometry() {
        let mut doc = CadDocument::new();
        block(&mut doc, "Unused");
        let mut style = DimStyle::new("Custom");
        style.handle = doc.allocate_handle();
        style.dimblk = block(&mut doc, "Arrow");
        doc.dim_styles.add(style).unwrap();
        doc.header.current_dimstyle_name = "Custom".into();
        let mut t = Touched::default();
        edit_annot::add_dim_angular(
            &mut doc,
            "0",
            [3., 4.],
            [6., 4.],
            [3., 7.],
            [0., 0.],
            None,
            None,
            &mut t,
        )
        .unwrap();
        for dwg in [false, true] {
            let (bytes, _) = wblock_bytes(&doc, &t.created, None, [2., 1.], dwg).unwrap();
            let out = read_document_bytes(if dwg { "d.dwg" } else { "d.dxf" }, &bytes).unwrap();
            let Some(EntityType::Dimension(d)) = out.model_space_entities().next() else {
                panic!()
            };
            assert_eq!(d.base().style_name, "Custom");
            assert!((d.base().actual_measurement.to_degrees() - 270.).abs() < 1e-7);
            assert!(
                out.entities_in_block(&d.base().block_name)
                    .any(|e| matches!(e, EntityType::Arc(a) if a.center==at([1.,3.])))
            );
            let arrow = out.block_records.get("Arrow").unwrap();
            let style = out.dim_styles.get("Custom").unwrap();
            assert!(style.dimblk == arrow.handle || style.dimblk_name == arrow.name);
        }
    }
}

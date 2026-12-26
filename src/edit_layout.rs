//! Paper Space layouts, viewports and per-viewport layer visibility.
#![cfg_attr(not(test), allow(dead_code, reason = "EditOp dispatch in wave 2"))]

use acadrust::entities::{Viewport, ViewportStatusFlags};
use acadrust::objects::{Layout, ObjectType, PlotPaperUnits};
use acadrust::tables::BlockRecord;

use super::*;

pub(super) struct AddViewportSpec {
    pub layout: String,
    pub layer: String,
    pub center: [f64; 2],
    pub width: f64,
    pub height: f64,
    pub view_center: [f64; 2],
    pub scale: Option<f64>,
    pub view_height: Option<f64>,
    pub twist_deg: f64,
    pub locked: bool,
    pub frozen_layers: Vec<String>,
    pub clip_polygon: Option<Vec<[f64; 2]>>,
    pub clip_circle: Option<[f64; 3]>,
}

#[derive(Default)]
pub(super) struct EditViewportSpec {
    pub layout: String,
    pub handle: String,
    pub center: Option<[f64; 2]>,
    pub width: Option<f64>,
    pub height: Option<f64>,
    pub view_center: Option<[f64; 2]>,
    pub scale: Option<f64>,
    pub view_height: Option<f64>,
    pub twist_deg: Option<f64>,
    pub locked: Option<bool>,
    pub active: Option<bool>,
    pub clip_polygon: Option<Vec<[f64; 2]>>,
    pub clip_circle: Option<[f64; 3]>,
    pub clear_clip: bool,
}

fn lookup<'a>(doc: &'a CadDocument, name: &str) -> Result<Option<&'a Layout>> {
    if name.eq_ignore_ascii_case("Model") {
        bail!("cannot modify the Model layout");
    }
    Ok(doc.objects.values().find_map(|obj| match obj {
        ObjectType::Layout(l) if l.name.eq_ignore_ascii_case(name) => Some(l),
        _ => None,
    }))
}

fn layout<'a>(doc: &'a CadDocument, name: &str) -> Result<&'a Layout> {
    lookup(doc, name)?.ok_or_else(|| anyhow!("no layout named {name:?}"))
}

fn block<'a>(doc: &'a CadDocument, l: &Layout) -> Result<&'a BlockRecord> {
    doc.block_records
        .iter()
        .find(|b| b.handle == l.block_record && b.is_paper_space())
        .ok_or_else(|| anyhow!("missing Paper Space block for {:?}", l.name))
}

fn check_new_name(doc: &CadDocument, name: &str) -> Result<()> {
    if lookup(doc, name)?.is_some() {
        bail!("layout {name:?} already exists");
    }
    Ok(())
}

fn new_layout<'a>(doc: &'a mut CadDocument, name: &str) -> Result<&'a mut Layout> {
    check_new_name(doc, name)?;
    let handle = doc.add_layout(name)?;
    let Some(ObjectType::Layout(l)) = doc.objects.get_mut(&handle) else {
        unreachable!()
    };
    l.raw_plot_settings_codes = None;
    Ok(l)
}

fn positive(value: f64, field: &str) -> Result<f64> {
    if !value.is_finite() || value <= 0.0 {
        bail!("{field} must be finite and positive");
    }
    Ok(value)
}

pub(super) fn add_layout(
    doc: &mut CadDocument,
    name: &str,
    paper_mm: Option<[f64; 2]>,
    plot_style_sheet: Option<&str>,
) -> Result<Handle> {
    let [w, h] = paper_mm.unwrap_or([420., 297.]);
    positive(w, "paper width")?;
    positive(h, "paper height")?;
    let l = new_layout(doc, name)?;
    l.min_limits = (0., 0.);
    l.max_limits = (w, h);
    l.paper_width = w;
    l.paper_height = h;
    l.plot_paper_units = PlotPaperUnits::Millimeters.to_code();
    l.paper_size = if [w, h] == [420., 297.] {
        "ISO_A3_(420.00_x_297.00_MM)".into()
    } else {
        format!("Custom_{w}x{h}mm")
    };
    if let Some(style) = plot_style_sheet {
        l.plot_style_sheet = style.into();
    }
    Ok(l.handle)
}

// add_entity_to_layout registers the handle and applies layer defaults to
// empty lists. An explicitly thawed viewport must stay thawed.
fn insert_viewport(doc: &mut CadDocument, name: &str, vp: Box<Viewport>) -> Result<Handle> {
    let thawed = vp.frozen_layers.is_empty();
    let h = doc.add_entity_to_layout(EntityType::Viewport(vp), name)?;
    if thawed && let EntityType::Viewport(added) = entity_mut(doc, h)? {
        added.frozen_layers.clear();
    }
    Ok(h)
}

pub(super) fn copy_layout(
    doc: &mut CadDocument,
    source_name: &str,
    new_name: &str,
) -> Result<Handle> {
    let src = layout(doc, source_name)?.clone();
    let handles = block(doc, &src)?.entity_handles.clone();
    let dest = new_layout(doc, new_name)?;
    dest.min_limits = src.min_limits;
    dest.max_limits = src.max_limits;
    dest.paper_width = src.paper_width;
    dest.paper_height = src.paper_height;
    dest.paper_size = src.paper_size;
    dest.plot_paper_units = src.plot_paper_units;
    dest.plot_style_sheet = src.plot_style_sheet;
    let result = dest.handle;
    let mut remap = HashMap::new();
    let mut viewports = Vec::new();
    for old in handles {
        let Some(mut entity) = doc.get_entity(old).cloned() else {
            continue;
        };
        let common = entity.common_mut();
        common.handle = doc.allocate_handle();
        common.xdictionary_handle = None;
        common.reactors.clear();
        match entity {
            EntityType::Viewport(vp) => {
                if vp.id != 1 {
                    viewports.push(vp);
                }
                continue;
            }
            EntityType::Insert(ref mut insert) => {
                for attr in &mut insert.attributes {
                    attr.common.handle = doc.allocate_handle();
                    attr.common.owner_handle = insert.common.handle;
                    attr.common.reactors.clear();
                    attr.common.xdictionary_handle = None;
                }
                insert.seqend_handle = insert.seqend_handle.map(|_| doc.allocate_handle());
            }
            _ => {}
        }
        remap.insert(old, doc.add_entity_to_layout(entity, new_name)?);
    }
    for mut vp in viewports {
        if let Some(&new) = remap.get(&vp.clip_boundary_handle) {
            vp.clip_boundary_handle = new;
        }
        insert_viewport(doc, new_name, vp)?;
    }
    Ok(result)
}

pub(super) fn rename_layout(doc: &mut CadDocument, old_name: &str, new_name: &str) -> Result<()> {
    let h = layout(doc, old_name)?.handle;
    check_new_name(doc, new_name)?;
    if let Some(ObjectType::Dictionary(dict)) =
        doc.objects.get_mut(&doc.header.acad_layout_dict_handle)
    {
        let hard = dict.is_entry_hard_owner(old_name);
        dict.remove(old_name);
        dict.add_entry(new_name, h);
        dict.set_entry_hard_owner(new_name, hard);
    }
    if let Some(ObjectType::Layout(l)) = doc.objects.get_mut(&h) {
        l.name = new_name.into();
    }
    Ok(())
}

pub(super) fn delete_layout(doc: &mut CadDocument, name: &str) -> Result<Vec<Handle>> {
    let l = layout(doc, name)?;
    let h = l.handle;
    let record = block(doc, l)?;
    let block_name = record.name.clone();
    let removed: Vec<_> = doc
        .entities_in_block(&block_name)
        .map(|e| e.common().handle)
        .collect();
    for &entity in &removed {
        doc.remove_entity(entity);
    }
    let gone: HashSet<_> = removed.iter().copied().collect();
    for br in doc.block_records.iter_mut() {
        br.entity_handles.retain(|h| !gone.contains(h));
        br.insert_handles.retain(|h| !gone.contains(h));
    }
    doc.objects.remove(&h);
    if let Some(ObjectType::Dictionary(dict)) =
        doc.objects.get_mut(&doc.header.acad_layout_dict_handle)
    {
        dict.remove(name);
    }
    const PRIMARY: &str = "*Paper_Space";
    if block_name.eq_ignore_ascii_case(PRIMARY) {
        let next = doc
            .objects
            .values()
            .filter_map(|o| match o {
                ObjectType::Layout(l) if !l.name.eq_ignore_ascii_case("Model") => Some(l),
                _ => None,
            })
            .min_by_key(|l| l.tab_order);
        if let Some(next) = next {
            let next_name = block(doc, next)?.name.clone();
            doc.header.paper_space_block_handle = next.block_record;
            doc.block_records.remove(PRIMARY);
            doc.block_records.rename(&next_name, PRIMARY)?;
        } else {
            // The DWG block table always needs its primary Paper Space record.
            doc.block_records.get_mut(PRIMARY).unwrap().layout = Handle::NULL;
        }
    } else {
        doc.block_records.remove(&block_name);
    }
    Ok(removed)
}

fn position([x, y]: [f64; 2]) -> Result<Vector3> {
    if !x.is_finite() || !y.is_finite() {
        bail!("viewport coordinates must be finite");
    }
    Ok(Vector3::new(x, y, 0.))
}

fn boundary(
    polygon: Option<&[[f64; 2]]>,
    circle: Option<[f64; 3]>,
    clear: bool,
) -> Result<Option<(EntityType, Aabb)>> {
    match (polygon, circle, clear) {
        (None, None, _) => Ok(None),
        (Some(points), None, false) => {
            if points.len() < 3 || !points.iter().flatten().all(|v| v.is_finite()) {
                bail!("clip_polygon needs at least three finite points");
            }
            let entity = polyline(points, true);
            let bounds = Aabb::from_points(points.iter().map(|&[x, y]| Point::new(x, y))).unwrap();
            Ok(Some((entity, bounds)))
        }
        (None, Some([x, y, r]), false) => {
            let circle = Circle::from_center_radius(position([x, y])?, positive(r, "clip radius")?);
            Ok(Some((
                EntityType::Circle(circle),
                Aabb::new(x - r, y - r, x + r, y + r),
            )))
        }
        _ => bail!("choose only one of clip_polygon, clip_circle or clear_clip"),
    }
}

fn configure(
    doc: &mut CadDocument,
    vp: &mut Viewport,
    spec: EditViewportSpec,
    touched: &mut Touched,
) -> Result<()> {
    if let Some(center) = spec.center {
        vp.center = position(center)?;
    }
    if let Some(width) = spec.width {
        vp.width = positive(width, "width")?;
    }
    if let Some(height) = spec.height {
        vp.height = positive(height, "height")?;
    }
    if let Some(center) = spec.view_center {
        vp.view_center = position(center)?;
    }
    if let Some(angle) = spec.twist_deg {
        if !angle.is_finite() {
            bail!("twist_deg must be finite");
        }
        vp.twist_angle = angle.to_radians();
    }
    if let Some(locked) = spec.locked {
        vp.status.locked = locked;
    }
    if let Some(active) = spec.active {
        if active {
            vp.turn_on();
        } else {
            vp.turn_off();
        }
        vp.dxf_status = Some(if active { vp.id } else { 0 });
    }
    if let Some(scale) = spec.scale {
        positive(scale, "scale")?;
    }
    if let Some(height) = spec.view_height {
        vp.view_height = positive(height, "view_height")?;
    }
    let clip = boundary(
        spec.clip_polygon.as_deref(),
        spec.clip_circle,
        spec.clear_clip,
    )?;
    if let Some((_, bounds)) = &clip {
        vp.center = position([
            bounds.min_x.midpoint(bounds.max_x),
            bounds.min_y.midpoint(bounds.max_y),
        ])?;
        vp.width = positive(bounds.width(), "clip width")?;
        vp.height = positive(bounds.height(), "clip height")?;
    }
    if vp.common.handle.is_null() {
        vp.common.layer = ensure_layer(doc, &vp.common.layer)?;
    }
    if let Some((mut entity, _)) = clip {
        entity.common_mut().layer = vp.common.layer.clone();
        vp.clip_boundary_handle = doc.add_entity_to_layout(entity, &spec.layout)?;
        touched.created.push(vp.clip_boundary_handle);
        vp.status.non_rectangular_clipping = true;
    } else if spec.clear_clip {
        vp.clip_boundary_handle = Handle::NULL;
        vp.status.non_rectangular_clipping = false;
    }
    // A new boundary determines the actual paper height used for 1:N.
    if let Some(scale) = spec.scale {
        vp.view_height = positive(vp.height / scale, "view_height")?;
    }
    vp.custom_scale = positive(spec.scale.unwrap_or(vp.height / vp.view_height), "scale")?;
    Ok(())
}

fn freeze_handles(doc: &CadDocument, names: &[String]) -> Result<Vec<Handle>> {
    names
        .iter()
        .map(|name| {
            doc.layers
                .get(name)
                .map(|l| l.handle)
                .ok_or_else(|| anyhow!("no layer named {name:?}"))
        })
        .collect()
}

pub(super) fn add_viewport(
    doc: &mut CadDocument,
    spec: AddViewportSpec,
    touched: &mut Touched,
) -> Result<Handle> {
    let l = layout(doc, &spec.layout)?;
    let name = l.name.clone();
    let mut overall = false;
    let mut max_id = 1;
    for entity in doc.entities_in_block(&block(doc, l)?.name) {
        if let EntityType::Viewport(vp) = entity {
            overall |= vp.id == 1;
            max_id = max_id.max(vp.id);
        }
    }
    let mut vp = Viewport::new();
    vp.id = max_id
        .checked_add(1)
        .ok_or_else(|| anyhow!("no viewport ID available"))?;
    vp.status = ViewportStatusFlags::default_on();
    vp.dxf_status = Some(vp.id);
    for layer in freeze_handles(doc, &spec.frozen_layers)? {
        vp.freeze_layer(layer);
    }
    vp.common.layer = spec.layer;
    configure(
        doc,
        &mut vp,
        EditViewportSpec {
            layout: name.clone(),
            center: Some(spec.center),
            width: Some(spec.width),
            height: Some(spec.height),
            view_center: Some(spec.view_center),
            scale: spec
                .scale
                .or_else(|| spec.view_height.is_none().then_some(1.0)),
            view_height: spec.view_height,
            twist_deg: Some(spec.twist_deg),
            locked: Some(spec.locked),
            clip_polygon: spec.clip_polygon,
            clip_circle: spec.clip_circle,
            ..Default::default()
        },
        touched,
    )?;
    if !overall {
        let mut first = Viewport::new();
        first.id = 1;
        touched
            .created
            .push(insert_viewport(doc, &name, Box::new(first))?);
    }
    let h = insert_viewport(doc, &name, Box::new(vp))?;
    touched.created.push(h);
    Ok(h)
}

fn viewport<'a>(doc: &'a CadDocument, name: &str, hex: &str) -> Result<&'a Viewport> {
    let l = layout(doc, name)?;
    let handle = Handle::new(
        u64::from_str_radix(hex.trim(), 16)
            .map_err(|_| anyhow!("invalid viewport handle {hex:?}"))?,
    );
    match doc.get_entity(handle) {
        Some(EntityType::Viewport(vp))
            if vp.id >= 2 && vp.common.owner_handle == l.block_record =>
        {
            Ok(vp)
        }
        _ => bail!("no editable viewport {hex} in layout {name:?}"),
    }
}

pub(super) fn edit_viewport(
    doc: &mut CadDocument,
    mut spec: EditViewportSpec,
    touched: &mut Touched,
) -> Result<()> {
    let mut vp = viewport(doc, &spec.layout, &spec.handle)?.clone();
    let h = vp.common.handle;
    spec.layout = layout(doc, &spec.layout)?.name.clone();
    configure(doc, &mut vp, spec, touched)?;
    *entity_mut(doc, h)? = EntityType::Viewport(Box::new(vp));
    touched.modified.push(h);
    Ok(())
}

pub(super) fn set_viewport_layers(
    doc: &mut CadDocument,
    layout: &str,
    viewport_handle: &str,
    freeze: &[String],
    thaw: &[String],
    touched: &mut Touched,
) -> Result<Vec<String>> {
    let h = viewport(doc, layout, viewport_handle)?.common.handle;
    let freeze = freeze_handles(doc, freeze)?;
    let thaw: Vec<_> = thaw
        .iter()
        .filter_map(|name| doc.layers.get(name).map(|l| l.handle))
        .collect();
    let EntityType::Viewport(vp) = entity_mut(doc, h)? else {
        unreachable!()
    };
    for layer in thaw {
        vp.thaw_layer(layer);
    }
    for layer in freeze {
        vp.freeze_layer(layer);
    }
    vp.frozen_layers.sort_unstable();
    vp.frozen_layers.dedup();
    let frozen = vp.frozen_layers.clone();
    let mut names: Vec<_> = doc
        .layers
        .iter()
        .filter(|l| frozen.binary_search(&l.handle).is_ok())
        .map(|l| l.name.clone())
        .collect();
    names.sort();
    touched.modified.push(h);
    Ok(names)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn round_trips(doc: &CadDocument) -> [CadDocument; 2] {
        let dxf = DxfWriter::new(doc).write_to_vec().unwrap();
        let (dwg, _) = edit_annot::export_dwg_bytes(doc).unwrap();
        [
            read_document_bytes("sheet.dxf", &dxf).unwrap(),
            read_document_bytes("sheet.dwg", &dwg).unwrap(),
        ]
    }

    fn registered(doc: &CadDocument, name: &str) -> Option<Handle> {
        let ObjectType::Dictionary(dict) = doc
            .objects
            .get(&doc.header.acad_layout_dict_handle)
            .unwrap()
        else {
            panic!()
        };
        dict.get(name)
    }

    fn spec(name: &str) -> AddViewportSpec {
        AddViewportSpec {
            layout: name.into(),
            layer: "Frames".into(),
            center: [12., 20.],
            width: 20.,
            height: 15.,
            view_center: [50., 25.],
            scale: Some(0.01),
            view_height: None,
            twist_deg: 30.,
            locked: true,
            frozen_layers: Vec::new(),
            clip_polygon: None,
            clip_circle: None,
        }
    }

    fn polygon() -> Option<Vec<[f64; 2]>> {
        Some(vec![
            [0., 0.],
            [80., 0.],
            [80., 10.],
            [20., 10.],
            [20., 50.],
            [0., 50.],
        ])
    }

    fn edit(h: Handle) -> EditViewportSpec {
        EditViewportSpec {
            layout: "layout1".into(),
            handle: format!("{h:X}"),
            ..Default::default()
        }
    }

    fn vp(doc: &CadDocument, h: Handle) -> &Viewport {
        let Some(EntityType::Viewport(v)) = doc.get_entity(h) else {
            panic!("missing viewport {h:X}")
        };
        v
    }

    #[test]
    fn layout_metadata_rename_and_name_guards() -> Result<()> {
        let mut doc = CadDocument::new();
        let h = add_layout(&mut doc, "Detail", None, Some("mono.ctb"))?;
        let l = layout(&doc, "detail")?;
        assert_eq!(l.raw_plot_settings_codes, None);
        assert_eq!(l.paper_size, "ISO_A3_(420.00_x_297.00_MM)");
        assert_eq!(l.plot_paper_units, PlotPaperUnits::Millimeters.to_code());
        assert!(add_layout(&mut doc, "DETAIL", None, None).is_err());
        assert!(rename_layout(&mut doc, "Layout1", "detail").is_err());
        assert!(copy_layout(&mut doc, "detail", "LAYOUT1").is_err());
        assert!(add_layout(&mut doc, "MODEL", None, None).is_err());
        for invalid in ["mOdEl", "missing"] {
            assert!(copy_layout(&mut doc, invalid, "New").is_err());
            assert!(delete_layout(&mut doc, invalid).is_err());
            assert!(rename_layout(&mut doc, invalid, "New").is_err());
        }
        assert!(rename_layout(&mut doc, "detail", "model").is_err());
        assert!(copy_layout(&mut doc, "detail", "MODEL").is_err());
        rename_layout(&mut doc, "DETAIL", "Final")?;
        assert_eq!(registered(&doc, "Detail"), None);
        for doc in round_trips(&doc) {
            let l = layout(&doc, "final")?;
            assert_eq!(l.handle, h);
            assert_eq!(registered(&doc, "Final"), Some(h));
            assert_eq!(l.min_limits, (0., 0.));
            assert_eq!(l.max_limits, (420., 297.));
            assert_eq!((l.paper_width, l.paper_height), (420., 297.));
            assert_eq!(l.plot_style_sheet, "mono.ctb");
        }
        delete_layout(&mut doc, "FINAL")?;
        assert!(!doc.objects.contains_key(&h));
        assert_eq!(registered(&doc, "Final"), None);
        Ok(())
    }

    #[test]
    fn default_and_new_layout_clip_scale_and_vplayer_round_trips() -> Result<()> {
        let mut doc = CadDocument::new();
        add_layout(&mut doc, "Detail", None, None)?;
        ensure_layer(&mut doc, "Walls")?;
        ensure_layer(&mut doc, "Axes")?;
        let mut touched = Touched::default();
        for name in ["layout1", "DETAIL"] {
            let rect = add_viewport(&mut doc, spec(name), &mut touched)?;
            let poly = add_viewport(
                &mut doc,
                AddViewportSpec {
                    clip_polygon: polygon(),
                    frozen_layers: vec!["walls".into(), "WALLS".into()],
                    ..spec(name)
                },
                &mut touched,
            )?;
            let circle = add_viewport(
                &mut doc,
                AddViewportSpec {
                    clip_circle: Some([30., 40., 4.]),
                    ..spec(name)
                },
                &mut touched,
            )?;
            let l = layout(&doc, name)?;
            assert_eq!(l.viewports.len(), 4);
            assert_eq!(vp(&doc, l.viewports[0]).id, 1);
            assert_eq!(&l.viewports[1..], &[rect, poly, circle]);
            assert_eq!(vp(&doc, poly).frozen_layers.len(), 1);
            let hex = format!("{circle:X}");
            let names = set_viewport_layers(
                &mut doc,
                name,
                &hex,
                &["walls".into(), "axes".into(), "Axes".into()],
                &[],
                &mut touched,
            )?;
            assert_eq!(names, ["Axes", "Walls"]);
            assert!(
                set_viewport_layers(
                    &mut doc,
                    name,
                    &hex,
                    &["missing".into()],
                    &["Axes".into()],
                    &mut touched
                )
                .is_err()
            );
            assert_eq!(
                set_viewport_layers(&mut doc, name, &hex, &[], &["AXES".into()], &mut touched)?,
                ["Walls"]
            );
            for d in &round_trips(&doc) {
                let r = viewport(d, name, &format!("{rect:X}"))?;
                assert_eq!(r.id, 2);
                assert!(r.clip_boundary_handle.is_null());
                assert!(!r.status.non_rectangular_clipping);
                assert_eq!(r.view_height, 1500.);
                assert!(r.status.locked);
                assert_eq!(r.view_center, Vector3::new(50., 25., 0.));
                let p = vp(d, poly);
                assert_eq!(p.id, 3);
                assert_eq!(p.center, Vector3::new(40., 25., 0.));
                assert_eq!((p.width, p.height, p.view_height), (80., 50., 5000.));
                assert!(
                    matches!(d.get_entity(p.clip_boundary_handle),Some(EntityType::LwPolyline(line)) if line.is_closed && line.vertices.len()==6)
                );
                let c = vp(d, circle);
                assert_eq!(c.id, 4);
                assert_eq!(c.center, Vector3::new(30., 40., 0.));
                assert_eq!((c.width, c.height, c.view_height), (8., 8., 800.));
                assert!(
                    matches!(d.get_entity(c.clip_boundary_handle),Some(EntityType::Circle(c)) if c.radius==4.)
                );
                for clipped in [p, c] {
                    assert!(clipped.status.non_rectangular_clipping);
                    assert_eq!(
                        clipped.frozen_layers,
                        [d.layers.get("Walls").unwrap().handle]
                    );
                    assert_eq!(clipped.scale(), 0.01);
                    assert_eq!(clipped.common.owner_handle, layout(d, name)?.block_record);
                }
            }
        }
        Ok(())
    }

    #[test]
    fn copy_clones_boundaries_before_viewports_and_preserves_thawed_layers() -> Result<()> {
        let mut doc = CadDocument::new();
        ensure_layer(&mut doc, "Walls")?;
        doc.layers
            .get_mut("Walls")
            .unwrap()
            .flags
            .frozen_in_new_viewport = true;
        let l = add_layout(&mut doc, "Sheet", Some([123., 456.]), Some("test.ctb"))?;
        let h = add_viewport(
            &mut doc,
            AddViewportSpec {
                clip_polygon: polygon(),
                ..spec("sheet")
            },
            &mut Touched::default(),
        )?;
        let boundary = vp(&doc, h).clip_boundary_handle;
        assert!(vp(&doc, h).frozen_layers.is_empty());
        let ObjectType::Layout(src) = doc.objects.get_mut(&l).unwrap() else {
            panic!()
        };
        src.raw_plot_settings_codes = Some(vec![(44, "99".into())]);
        src.plot_paper_units = PlotPaperUnits::Inches.to_code();
        let br = block(&doc, layout(&doc, "sheet")?)?.name.clone();
        doc.block_records
            .get_mut(&br)
            .unwrap()
            .entity_handles
            .reverse();
        copy_layout(&mut doc, "SHEET", "Other")?;
        let copy = layout(&doc, "Other")?;
        assert_eq!(copy.raw_plot_settings_codes, None);
        assert_eq!(copy.min_limits, (0., 0.));
        assert_eq!(copy.max_limits, (123., 456.));
        assert_eq!((copy.paper_width, copy.paper_height), (123., 456.));
        assert_eq!(copy.paper_size, "Custom_123x456mm");
        assert_eq!(copy.plot_paper_units, PlotPaperUnits::Inches.to_code());
        assert_eq!(copy.plot_style_sheet, "test.ctb");
        assert_eq!(copy.viewports.len(), 2);
        let cloned = copy.viewports[1];
        let v = vp(&doc, cloned);
        assert_ne!(cloned, h);
        assert!(v.frozen_layers.is_empty());
        assert_ne!(v.clip_boundary_handle, boundary);
        assert_eq!(
            doc.get_entity(v.clip_boundary_handle)
                .unwrap()
                .common()
                .owner_handle,
            copy.block_record
        );
        delete_layout(&mut doc, "Sheet")?;
        for d in round_trips(&doc) {
            let v = vp(&d, cloned);
            assert!(v.frozen_layers.is_empty());
            assert!(matches!(
                d.get_entity(v.clip_boundary_handle),
                Some(EntityType::LwPolyline(_))
            ));
        }
        Ok(())
    }

    #[test]
    fn deleting_primary_promotes_next_sheet_or_keeps_an_empty_shell() -> Result<()> {
        let mut doc = CadDocument::new();
        let mut touched = Touched::default();
        let first = add_viewport(
            &mut doc,
            AddViewportSpec {
                clip_circle: Some([1., 2., 3.]),
                ..spec("Layout1")
            },
            &mut touched,
        )?;
        let boundary = vp(&doc, first).clip_boundary_handle;
        add_layout(&mut doc, "Second", None, None)?;
        let survivor = add_viewport(
            &mut doc,
            AddViewportSpec {
                clip_polygon: polygon(),
                ..spec("Second")
            },
            &mut touched,
        )?;
        let removed = delete_layout(&mut doc, "LAYOUT1")?;
        assert!(removed.contains(&first) && removed.contains(&boundary));
        for d in &round_trips(&doc) {
            assert_eq!(registered(d, "Layout1"), None);
            assert!(layout(d, "Layout1").is_err());
            assert!(removed.iter().all(|&h| d.get_entity(h).is_none()));
            let primary = d.block_records.get("*Paper_Space").unwrap();
            assert_eq!(primary.handle, layout(d, "Second")?.block_record);
            assert_eq!(registered(d, "Second"), Some(layout(d, "Second")?.handle));
            assert!(primary.entity_handles.contains(&survivor));
            let v = vp(d, survivor);
            assert_eq!(v.id, 2);
            assert_eq!(v.common.owner_handle, primary.handle);
            assert!(primary.entity_handles.contains(&v.clip_boundary_handle));
        }
        delete_layout(&mut doc, "second")?;
        for d in round_trips(&doc) {
            assert!(
                d.block_records
                    .get("*Paper_Space")
                    .unwrap()
                    .entity_handles
                    .is_empty()
            );
            assert!(layout(&d, "Second").is_err());
        }
        Ok(())
    }

    #[test]
    fn edits_recompute_bounds_status_and_keep_shared_boundary() -> Result<()> {
        let mut doc = CadDocument::new();
        let mut touched = Touched::default();
        let h = add_viewport(&mut doc, spec("Layout1"), &mut touched)?;
        edit_viewport(
            &mut doc,
            EditViewportSpec {
                center: Some([40., 70.]),
                width: Some(20.),
                height: Some(10.),
                view_center: Some([8., 9.]),
                view_height: Some(500.),
                twist_deg: Some(90.),
                locked: Some(false),
                active: Some(false),
                ..edit(h)
            },
            &mut touched,
        )?;
        let v = vp(&doc, h);
        assert_eq!(v.center, Vector3::new(40., 70., 0.));
        assert_eq!(v.view_center, Vector3::new(8., 9., 0.));
        assert_eq!(v.twist_angle, FRAC_PI_2);
        assert_eq!(v.custom_scale, 0.02);
        assert!(!v.status.locked && !v.status.is_on && v.status.is_off);
        assert_eq!(v.dxf_status, Some(0));
        let loaded = read_document_bytes("off.dxf", &DxfWriter::new(&doc).write_to_vec()?)?;
        assert_eq!(vp(&loaded, h).dxf_status, Some(0));
        edit_viewport(
            &mut doc,
            EditViewportSpec {
                clip_circle: Some([5., 4., 6.]),
                scale: Some(0.1),
                active: Some(true),
                ..edit(h)
            },
            &mut touched,
        )?;
        let v = vp(&doc, h);
        assert!(v.status.is_on && !v.status.is_off);
        assert_eq!(v.dxf_status, Some(v.id));
        assert_eq!((v.width, v.height, v.view_height), (12., 12., 120.));
        assert_eq!(v.custom_scale, 0.1);
        let old = v.clip_boundary_handle;
        let second = add_viewport(&mut doc, spec("Layout1"), &mut touched)?;
        let EntityType::Viewport(other) = entity_mut(&mut doc, second)? else {
            panic!()
        };
        other.clip_boundary_handle = old;
        other.status.non_rectangular_clipping = true;
        edit_viewport(
            &mut doc,
            EditViewportSpec {
                clear_clip: true,
                ..edit(h)
            },
            &mut touched,
        )?;
        assert!(vp(&doc, h).clip_boundary_handle.is_null());
        assert!(!vp(&doc, h).status.non_rectangular_clipping);
        assert_eq!(vp(&doc, second).clip_boundary_handle, old);
        assert!(doc.get_entity(old).is_some());
        edit_viewport(
            &mut doc,
            EditViewportSpec {
                clip_polygon: polygon(),
                scale: Some(0.5),
                ..edit(h)
            },
            &mut touched,
        )?;
        assert_eq!(vp(&doc, h).view_height, 100.);
        assert_eq!(touched.modified, [h, h, h, h]);
        Ok(())
    }

    #[test]
    fn reopened_sheet_edits_survive_a_second_export() -> Result<()> {
        let mut original = CadDocument::new();
        let mut touched = Touched::default();
        let h = add_viewport(&mut original, spec("Layout1"), &mut touched)?;
        for mut doc in round_trips(&original) {
            edit_viewport(
                &mut doc,
                EditViewportSpec {
                    clip_polygon: polygon(),
                    scale: Some(0.25),
                    active: Some(false),
                    ..edit(h)
                },
                &mut touched,
            )?;
            rename_layout(&mut doc, "LAYOUT1", "Revised")?;
            let added = add_viewport(
                &mut doc,
                AddViewportSpec {
                    scale: None,
                    view_height: Some(300.),
                    ..spec("Revised")
                },
                &mut touched,
            )?;
            assert_eq!(vp(&doc, added).custom_scale, 0.05);
            for d in round_trips(&doc) {
                let v = viewport(&d, "Revised", &format!("{h:X}"))?;
                assert_eq!((v.id, v.view_height), (2, 200.));
                assert!(v.status.is_off);
                assert!(d.get_entity(v.clip_boundary_handle).is_some());
                assert_eq!(vp(&d, added).id, 3);
                assert_eq!(registered(&d, "Layout1"), None);
                assert_eq!(
                    registered(&d, "Revised"),
                    Some(layout(&d, "Revised")?.handle)
                );
            }
        }
        Ok(())
    }

    #[test]
    fn invalid_specs_and_foreign_or_overall_handles_are_refused() -> Result<()> {
        let mut doc = CadDocument::new();
        let mut touched = Touched::default();
        let base = || spec("Layout1");
        let circle = Some([1., 2., 3.]);
        for invalid in [
            spec("Model"),
            spec("missing"),
            AddViewportSpec {
                width: 0.,
                ..base()
            },
            AddViewportSpec {
                height: -1.,
                ..base()
            },
            AddViewportSpec {
                scale: Some(f64::NAN),
                ..base()
            },
            AddViewportSpec {
                view_height: Some(0.),
                ..base()
            },
            AddViewportSpec {
                frozen_layers: vec!["missing".into()],
                ..base()
            },
            AddViewportSpec {
                clip_circle: Some([1., 2., -1.]),
                ..base()
            },
            AddViewportSpec {
                clip_polygon: Some(vec![[0., 0.]; 2]),
                ..base()
            },
            AddViewportSpec {
                clip_polygon: Some(vec![[0., f64::NAN]; 3]),
                ..base()
            },
            AddViewportSpec {
                clip_polygon: polygon(),
                clip_circle: circle,
                ..base()
            },
        ] {
            assert!(add_viewport(&mut doc, invalid, &mut touched).is_err());
        }
        assert!(touched.created.is_empty());
        assert!(doc.layers.get("Frames").is_none());
        add_layout(&mut doc, "B", None, None)?;
        let h = add_viewport(&mut doc, base(), &mut touched)?;
        let overall = layout(&doc, "Layout1")?.viewports[0];
        for invalid in [
            edit(overall),
            EditViewportSpec {
                layout: "B".into(),
                ..edit(h)
            },
            EditViewportSpec {
                clip_circle: circle,
                clear_clip: true,
                ..edit(h)
            },
            EditViewportSpec {
                clip_polygon: polygon(),
                clear_clip: true,
                ..edit(h)
            },
            EditViewportSpec {
                clip_polygon: polygon(),
                clip_circle: circle,
                ..edit(h)
            },
            EditViewportSpec {
                scale: Some(0.),
                ..edit(h)
            },
        ] {
            assert!(edit_viewport(&mut doc, invalid, &mut touched).is_err());
        }
        assert!(touched.modified.is_empty());
        assert!(vp(&doc, h).clip_boundary_handle.is_null());
        Ok(())
    }
}

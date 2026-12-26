//! v0.18 Stage 3B regressions: a multileader, a multiline, a tolerance, and a point are one
//! entity each, searched and measured as what they stand for and drawn as what they show; XLINEs
//! and RAYs reach the edges of every view without widening the drawing; the properties of a
//! dynamic block show in a pick; and a named plot style table plots by plot style name.

use std::collections::BTreeMap;
use std::f64::consts::SQRT_2;
use std::path::{Path, PathBuf};
use std::process::Command;

use acadrust::entities::{
    AttributeDefinition, BlockAttribute, Circle, Insert, Line, MLine, MLineFlags, MultiLeader,
    Solid, Tolerance,
};
use acadrust::objects::{DictionaryWithDefault, MLineStyle, MLineStyleElement, ObjectType};
use acadrust::plot_style::{PlotStyleEntry, PlotStyleTable};
use acadrust::tables::{BlockRecord, DimStyle, Layer};
use acadrust::types::{Color, Handle, Vector3};
use acadrust::{CadDocument, EntityType};
use cad::geom::{entity_closed_area, entity_length};
use cad::grep::grep_drawing;
use cad::load::{load_drawing, load_drawing_bytes, translate_document};
use cad::model::{CadEntity, Drawing, EntityKind, RawStyle, Unit};
use cad::plot_style::{PlotStyleSpec, load_plot_style_bytes};
use cad::render::{
    CADV_FLAG_PLOT_STYLE, PngOptions, RenderTheme, ViewportQuery, pack_drawing_viewport_cadv,
    render_drawing_png, write_drawing_svg,
};
use cad::spatial::{Aabb, Affine2d, Point, index_drawing, walk_all_leaves};
use cad::takeoff::{TakeoffOptions, compute_takeoff};
use cad::workspace::{
    Visibility, build_tab_core, is_sidecar_name, pick_entity, read_dir_sidecars, register_sidecar,
};
use serde_json::{Value, json};
use tiny_skia::Pixmap;

const SAMPLE: &str = "open/acadsharp-mit/sample_AC1032.dwg";

fn fixture(rel: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("fixtures")
        .join(rel)
}

/// A drawing written as `code value` lines.
fn load(body: &str) -> Drawing {
    let lines = body.lines().map(str::trim).filter(|l| !l.is_empty());
    let pairs = lines.map(|l| l.split_once(' ').unwrap());
    let text: String = pairs
        .map(|(code, value)| format!("{code}\r\n{value}\r\n"))
        .collect();
    load_drawing_bytes("plan.dxf", text.as_bytes(), None).unwrap()
}

fn translated(doc: &CadDocument) -> Drawing {
    let mut drawing = translate_document(doc, "plan.dxf".into(), None, &mut |_| None);
    index_drawing(&mut drawing);
    drawing
}

fn drawing_of(kinds: Vec<EntityKind>) -> Drawing {
    let mut drawing = Drawing::empty(PathBuf::from("plan.dxf"), Unit::Millimeters, false);
    drawing.entities = (kinds.into_iter().zip(1..))
        .map(|(kind, handle)| CadEntity {
            handle,
            style: RawStyle::default(),
            visible: true,
            kind,
        })
        .collect();
    index_drawing(&mut drawing);
    drawing
}

fn kind_counts(d: &Drawing) -> BTreeMap<&'static str, usize> {
    let mut counts = BTreeMap::new();
    for e in &d.entities {
        *counts.entry(e.kind.type_name()).or_insert(0) += 1;
    }
    counts
}

fn pt(x: f64, y: f64) -> Point {
    Point::new(x, y)
}

fn v3(x: f64, y: f64) -> Vector3 {
    Vector3::new(x, y, 0.0)
}

fn near(a: Point, b: Point) -> bool {
    a.dist(b) < 1e-9
}

/// The ends of a `Line` part, or of a two-vertex `Polyline` part with its bulge.
fn ends(kind: &EntityKind) -> (Point, Point, f64) {
    match kind {
        EntityKind::Line { a, b } => (*a, *b, 0.0),
        EntityKind::Polyline { verts, .. } if verts.len() == 2 => {
            (verts[0].0, verts[1].0, verts[0].1)
        }
        other => panic!("{other:?}"),
    }
}

fn has_line(parts: &[EntityKind], a: Point, b: Point) -> bool {
    parts.iter().any(|part| match part {
        EntityKind::Line { a: p, b: q } => {
            (near(*p, a) && near(*q, b)) || (near(*p, b) && near(*q, a))
        }
        _ => false,
    })
}

fn text_of(kind: &EntityKind) -> &str {
    match kind.logical() {
        Some(EntityKind::Text { content, .. }) => content,
        other => panic!("{other:?}"),
    }
}

fn total_length(d: &Drawing) -> f64 {
    compute_takeoff(d, TakeoffOptions::default()).total_length
}

/// The segments a drawing sends for `view` on a screen `px` wide and high, each as its ends in
/// world coordinates, with how many fills and texts go with them and the `flags` of the payload.
struct Cadv {
    flags: u16,
    colors: Vec<[u8; 4]>,
    segs: Vec<[f64; 4]>,
    fills: usize,
    texts: usize,
}

fn cadv(drawing: &Drawing, view: Aabb, px: u32, plot_style: &PlotStyleSpec) -> Cadv {
    let query = ViewportQuery {
        view,
        px_w: px,
        px_h: px,
        visible_layers: None,
        overscan: 1.3,
        plot_style: plot_style.clone(),
    };
    let payload = pack_drawing_viewport_cadv(drawing, &query);
    let u32_at = |at: usize| u32::from_le_bytes(payload[at..at + 4].try_into().unwrap());
    let f32_at = |at: usize| f64::from(f32::from_le_bytes(payload[at..at + 4].try_into().unwrap()));
    // The header stays 48 bytes, a style 12, and a segment 20.
    assert_eq!(&payload[..6], b"CADV\x01\x00");
    let [styles, segs, fills, texts] = [24, 28, 32, 36].map(|at| u32_at(at) as usize);
    let at = 48 + 12 * styles;
    let origin = [view.min_x, view.min_y, view.min_x, view.min_y];
    let seg = |i: usize| [0, 1, 2, 3].map(|k| f32_at(at + 20 * i + 4 * k) + origin[k]);
    Cadv {
        flags: u16::from_le_bytes([payload[6], payload[7]]),
        colors: (0..styles)
            .map(|i| u32_at(48 + 12 * i).to_be_bytes())
            .collect(),
        segs: (0..segs).map(seg).collect(),
        fills,
        texts,
    }
}

impl Cadv {
    /// True when a segment runs between `a` and `b`, within `tol`.
    fn has(&self, a: (f64, f64), b: (f64, f64), tol: f64) -> bool {
        let close = |s: &[f64; 4], p: (f64, f64), q: (f64, f64)| {
            let d = [s[0] - p.0, s[1] - p.1, s[2] - q.0, s[3] - q.1];
            d.iter().all(|d| d.abs() <= tol)
        };
        self.segs.iter().any(|s| close(s, a, b) || close(s, b, a))
    }
}

const SQUARE: Aabb = Aabb::new(0.0, 0.0, 100.0, 100.0);

/// A 500 px image of the world from (0, 0) to (100, 100): 4.6 px a unit inside a 20 px margin.
fn png(drawing: &Drawing, plot_style: &PlotStyleSpec) -> Pixmap {
    let opts = PngOptions {
        width: 500,
        height: 500,
        theme: RenderTheme::Light,
        bbox: Some(SQUARE),
        overlays: Vec::new(),
        plot_style: plot_style.clone(),
    };
    Pixmap::decode_png(&render_drawing_png(drawing, &opts).unwrap()).unwrap()
}

/// The darkest of the 9 pixels of [`png`] around a world point: a thin line colors the pixels it
/// crosses in part only, and not always the one its point falls in.
fn pixel(image: &Pixmap, x: f64, y: f64) -> [u8; 3] {
    let (px, py) = ((20.0 + x * 4.6) as u32, (480.0 - y * 4.6) as u32);
    let around = (px - 1..=px + 1).flat_map(|x| (py - 1..=py + 1).map(move |y| (x, y)));
    let colors = around.map(|(x, y)| {
        let p = image.pixel(x, y).unwrap();
        [p.red(), p.green(), p.blue()]
    });
    colors
        .min_by_key(|c| c.iter().map(|v| u32::from(*v)).sum::<u32>())
        .unwrap()
}

const WHITE: [u8; 3] = [255, 255, 255];

/// True when `pixel` is `color` over white paper, covering a fifth of the pixel or more.
fn is_tint(pixel: [u8; 3], color: [u8; 3]) -> bool {
    let ink = |c: [u8; 3]| c.map(|v| f64::from(255 - v));
    let (has, full) = (ink(pixel), ink(color));
    let cover = has.iter().sum::<f64>() / full.iter().sum::<f64>();
    cover >= 0.2 && (0..3).all(|i| (has[i] - cover * full[i]).abs() <= 6.0)
}

// ── A real drawing ──────────────────────────────────────────────────────────

#[test]
fn rich_entities_of_a_real_drawing_are_one_entity_each_and_add_no_quantity() {
    let d = load_drawing(&fixture(SAMPLE), None).unwrap();
    let counts = kind_counts(&d);
    let count = |kind: &str| counts.get(kind).copied().unwrap_or(0);
    assert_eq!(
        [
            count("MULTILEADER"),
            count("MLINE"),
            count("TOLERANCE"),
            count("POINT")
        ],
        [15, 3, 6 / 2, 6]
    );
    for kind in ["MULTILEADER", "MLINE", "TOLERANCE", "POINT", "XLINE", "RAY"] {
        assert!(!d.skipped_types.contains_key(kind), "{kind}");
    }
    assert_eq!((d.point_display_mode, d.point_display_size), (34, 0.1));

    // Every multileader is found by its text once, as before it had lines to draw.
    let found = grep_drawing("sample", &d, "MULTILEADER");
    let mut handles: Vec<_> = found.matches.iter().map(|m| m.handle.as_str()).collect();
    handles.dedup();
    assert_eq!((found.matches.len(), handles.len()), (15, 15));
    assert_eq!(grep_drawing("sample", &d, "MLeader text").matches.len(), 1);
    assert_eq!(grep_drawing("sample", &d, "\u{2316}").matches.len(), 1);
    let leader = d.entities.iter().find(|e| e.handle == 0xB1A).unwrap();
    let EntityKind::MultiLeader { parts, .. } = &leader.kind else {
        panic!("{:?}", leader.kind);
    };
    assert_eq!(text_of(&leader.kind), "MULTILEADER TEST");
    let drawn: Vec<_> = parts.iter().map(EntityKind::type_name).collect();
    assert_eq!(drawn, ["POLYLINE", "LINE", "LINE", "MTEXT"]);
    assert!(parts[0].is_wide_polyline(), "{:?}", parts[0]);

    // The XLINE and the RAY are kept apart: the bounds are those of the entities alone.
    assert_eq!(d.infinite_entities.len(), 2);
    let bbox = d.world_bbox.unwrap();
    assert!(
        [bbox.min_x, bbox.min_y, bbox.max_x, bbox.max_y]
            .iter()
            .all(|v| v.is_finite())
    );
    let boxes = d.entity_bboxes.iter().filter(|b| !b.is_empty());
    assert_eq!(boxes.copied().reduce(Aabb::union), Some(bbox));

    // Lengths: a multiline adds that of its path, and the others nothing.
    let without = |kinds: &[&str]| {
        let mut less = d.clone();
        less.entities
            .retain(|e| !kinds.contains(&e.kind.type_name()));
        less.infinite_entities.clear();
        index_drawing(&mut less);
        let takeoff = compute_takeoff(&less, TakeoffOptions::default());
        (takeoff.total_length, takeoff.total_area)
    };
    let all = without(&[]);
    assert_eq!(without(&["MULTILEADER", "TOLERANCE", "POINT"]), all);
    let paths: f64 = (d.entities.iter())
        .filter(|e| matches!(e.kind, EntityKind::MLine { .. }))
        .map(|e| entity_length(&e.kind, Affine2d::IDENTITY))
        .sum();
    assert!(paths > 40.0, "{paths}");
    let (length, area) = without(&["MLINE"]);
    assert!(
        (all.0 - length - paths).abs() < 1e-6 && area == all.1,
        "{all:?} {length}"
    );
}

#[test]
fn a_pick_shows_the_properties_of_a_dynamic_block() {
    let d = load_drawing(&fixture(SAMPLE), None).unwrap();
    let props: Vec<_> = d.dynamic_props.keys().copied().collect();
    assert_eq!(props, [0xABA, 0xAC5]);
    let tab = build_tab_core(d, None, false);
    let d = &tab.drawing;
    let shown: Visibility = serde_json::from_value(json!({})).unwrap();
    let pick = |at: Point| {
        let near = Aabb::from_point(at).expand(1e-6);
        pick_entity(&tab, at, 1e-6, near, &shown, None)
    };
    // A point on each leaf of the block, until one of them is what the pick takes.
    let mut on_leaves = Vec::new();
    walk_all_leaves(d, &mut |leaf| {
        let first = leaf.key.instance_path.first().map(|p| p.0);
        let on = match &leaf.entity.kind {
            EntityKind::Line { a, .. } => Some(*a),
            EntityKind::Circle { center, radius } => Some(pt(center.x + radius, center.y)),
            EntityKind::Polyline { verts, .. } => verts.first().map(|v| v.0),
            _ => None,
        };
        on_leaves.extend(
            on.filter(|_| first == Some(0xABA))
                .map(|p| leaf.xform.apply(p)),
        );
    });
    let hits: Vec<Value> = on_leaves.into_iter().filter_map(pick).collect();
    let hit = hits
        .iter()
        .find(|hit| hit["edit_handle"] == "ABA")
        .expect("a hit in the block");
    let expected = json!([
        { "name": "dynamic-diameter", "value": "1.9998" },
        { "name": "custom_visibility", "value": "visibility_state_default" },
    ]);
    assert_eq!(hit["dynamic_props"], expected);

    // Any other pick answers as it did: a multileader with its text, and no properties.
    let leader = d.entities.iter().find(|e| e.handle == 0xB1A).unwrap();
    let EntityKind::MultiLeader { parts, .. } = &leader.kind else {
        panic!("{:?}", leader.kind);
    };
    let hit = pick(ends(&parts[1]).0).unwrap();
    assert_eq!(
        (&hit["type"], &hit["text"]),
        (&json!("MULTILEADER"), &json!("MULTILEADER TEST"))
    );
    assert_eq!((hit.get("dynamic_props"), hit.get("length")), (None, None));
}

// ── MULTILEADER ─────────────────────────────────────────────────────────────

/// Adds the block `name` of `parts` and returns the handle of its record.
fn add_block(doc: &mut CadDocument, name: &str, parts: Vec<EntityType>) -> Handle {
    let mut record = BlockRecord::new(name);
    record.handle = doc.allocate_handle();
    record.block_entity_handle = doc.allocate_handle();
    record.block_end_handle = doc.allocate_handle();
    let handle = record.handle;
    doc.block_records.add(record).unwrap();
    for mut part in parts {
        part.common_mut().owner_handle = handle;
        doc.add_entity(part).unwrap();
    }
    handle
}

#[test]
fn a_multileader_is_drawn_with_its_arrowhead_and_blocks_and_searched_by_its_text() {
    // A leader from (10, 10) to the text at (40, 40), with an arrowhead 6 long.
    let mut doc = CadDocument::new();
    let mut noted = MultiLeader::with_text("NOTE\\PA", v3(40.0, 40.0), vec![v3(10.0, 10.0)]);
    noted.context.arrowhead_size = 6.0;
    noted.context.text_height = 5.0;
    let noted = doc
        .add_entity(EntityType::MultiLeader(Box::new(noted)))
        .unwrap();
    // One whose arrowhead is a block, a tick across the tip, and whose content is a block: a
    // circle around the value of its attribute.
    let tick = Line::from_points(v3(0.0, -0.5), v3(0.0, 0.5));
    let tick = add_block(&mut doc, "TICK", vec![EntityType::Line(tick)]);
    let mut number = AttributeDefinition::new("NO".to_owned(), String::new(), "?".to_owned());
    number.height = 0.5;
    let circle = Circle::from_coords(0.0, 0.0, 0.0, 1.0);
    let parts = vec![
        EntityType::Circle(circle),
        EntityType::AttributeDefinition(number),
    ];
    let tag = add_block(&mut doc, "TAG", parts);
    let attdef = doc.entities_in_block("TAG").nth(1).unwrap().common().handle;
    let mut tagged = MultiLeader::new();
    tagged.set_block_content(tag, v3(70.0, 20.0));
    tagged.context.block_content_scale = Vector3::new(4.0, 4.0, 4.0);
    tagged.context.arrowhead_size = 8.0;
    tagged.arrowhead_handle = Some(tick);
    let root = tagged.add_leader_root();
    root.connection_point = v3(70.0, 20.0);
    root.create_line(vec![v3(70.0, 80.0)]);
    let mut value = BlockAttribute::new("A1");
    value.attribute_definition_handle = Some(attdef);
    tagged.block_attributes.push(value);
    let tagged = doc
        .add_entity(EntityType::MultiLeader(Box::new(tagged)))
        .unwrap();
    let d = translated(&doc);

    assert_eq!(kind_counts(&d), BTreeMap::from([("MULTILEADER", 2)]));
    let by_handle = |handle: Handle| {
        let entity = d
            .entities
            .iter()
            .find(|e| e.handle == handle.value())
            .unwrap();
        match &entity.kind {
            EntityKind::MultiLeader { text, parts } => (text.is_some(), &entity.kind, &parts[..]),
            other => panic!("{other:?}"),
        }
    };
    let (has_text, kind, parts) = by_handle(noted);
    assert!(has_text);
    assert_eq!(text_of(kind), "NOTE\nA");
    // The arrowhead widens from its tip to a third of its length, and the line goes on from it.
    let EntityKind::Polyline { verts, widths, .. } = &parts[0] else {
        panic!("{:?}", parts[0]);
    };
    let base = pt(10.0 + 6.0 / SQRT_2, 10.0 + 6.0 / SQRT_2);
    assert!(
        near(verts[0].0, pt(10.0, 10.0)) && near(verts[1].0, base),
        "{verts:?}"
    );
    assert!((widths[0].0, widths[1]) == (0.0, (0.0, 0.0)) && (widths[0].1 - 2.0).abs() < 1e-9);
    assert!(has_line(parts, base, pt(40.0, 40.0)), "{parts:?}");
    assert_eq!(parts.last().map(EntityKind::type_name), Some("MTEXT"));
    assert_eq!(
        (
            entity_length(kind, Affine2d::IDENTITY),
            entity_closed_area(kind, Affine2d::IDENTITY)
        ),
        (0.0, 0.0)
    );

    // The tick is 8 long across a leader that comes straight down, and the tag is 4 times its
    // block, with the value in place of the attribute. Nothing of it is a text to search.
    let (has_text, kind, parts) = by_handle(tagged);
    assert!(!has_text && kind.logical().is_none());
    assert!(has_line(parts, pt(66.0, 80.0), pt(74.0, 80.0)), "{parts:?}");
    assert!(has_line(parts, pt(70.0, 80.0), pt(70.0, 20.0)), "{parts:?}");
    let circle = EntityKind::Circle {
        center: pt(70.0, 20.0),
        radius: 4.0,
    };
    assert!(parts.contains(&circle), "{parts:?}");
    let value = parts.iter().find_map(|part| match part {
        EntityKind::Text {
            content, height, ..
        } => Some((content.as_str(), *height)),
        _ => None,
    });
    assert_eq!(value, Some(("A1", 2.0)));

    let found = |query: &str| grep_drawing("plan", &d, query).matches.len();
    assert_eq!((found("note"), found("a1")), (1, 0));
    assert_eq!(total_length(&d), 0.0);
    // Drawn: the lines as segments, the arrowhead as a fill, and each text once.
    let sent = cadv(&d, SQUARE, 1000, &PlotStyleSpec::None);
    assert!(
        sent.has((base.x, base.y), (40.0, 40.0), 1e-3),
        "{:?}",
        sent.segs
    );
    assert!(
        sent.has((66.0, 80.0), (74.0, 80.0), 1e-3),
        "{:?}",
        sent.segs
    );
    assert_eq!((sent.fills, sent.texts), (1, 2));
    let image = png(&d, &PlotStyleSpec::None);
    assert_ne!(pixel(&image, 25.0, 25.0), WHITE);
    assert_ne!(pixel(&image, 11.0, 11.0), WHITE);
    assert_ne!(pixel(&image, 70.0, 50.0), WHITE);
    let mut svg = Vec::new();
    write_drawing_svg(&d, RenderTheme::Light, &mut svg).unwrap();
    let svg = String::from_utf8(svg).unwrap();
    assert_eq!(
        svg.matches(">NOTE<").count() + svg.matches(">A1<").count(),
        2,
        "{svg}"
    );
}

// ── MLINE ───────────────────────────────────────────────────────────────────

#[test]
fn a_multiline_draws_the_lines_of_its_style_with_miters_breaks_and_caps() {
    // Three lines 2 apart around a corner, a joint at it, a square start and a round end.
    let mut doc = CadDocument::new();
    let mut style = MLineStyle::new("WALL");
    for offset in [1.0, 0.0, -1.0] {
        style.add_element(MLineStyleElement::new(offset));
    }
    style.flags.display_joints = true;
    style.flags.start_square_cap = true;
    style.flags.end_round_cap = true;
    style.handle = Handle::new(0x900);
    doc.objects
        .insert(style.handle, ObjectType::MLineStyle(style));
    let mut wall = MLine::from_points(&[v3(0.0, 0.0), v3(10.0, 0.0), v3(10.0, 10.0)]);
    (wall.style_handle, wall.scale_factor) = (Some(Handle::new(0x900)), 2.0);
    // The file may say where each line passes a vertex, and where it stops and starts again.
    let mut cut = MLine::from_points(&[v3(0.0, 30.0), v3(10.0, 30.0), v3(10.0, 40.0)]);
    (cut.style_handle, cut.scale_factor) = (Some(Handle::new(0x900)), 2.0);
    cut.vertices[0].segments = vec![Default::default(); 3];
    cut.vertices[0].segments[0].parameters = vec![2.0, 0.0, 3.0, 5.0];
    cut.flags |= MLineFlags::NO_START_CAPS;
    let mut ring = MLine::closed_from_points(&[v3(50.0, 0.0), v3(60.0, 0.0), v3(60.0, 10.0)]);
    ring.style_name = "wall".to_owned();
    // One without its style is drawn as Standard: half a unit to each side.
    let plain = MLine::from_points(&[v3(0.0, 50.0), v3(10.0, 50.0)]);
    let handles: Vec<Handle> = [wall, cut, ring, plain]
        .into_iter()
        .map(|mline| doc.add_entity(EntityType::MLine(mline)).unwrap())
        .collect();
    let d = translated(&doc);
    let parts_of = |i: usize| {
        let entity = d
            .entities
            .iter()
            .find(|e| e.handle == handles[i].value())
            .unwrap();
        match &entity.kind {
            EntityKind::MLine { parts, .. } => (&entity.kind, &parts[..]),
            other => panic!("{other:?}"),
        }
    };

    let (wall, parts) = parts_of(0);
    // Two segments of three lines, the joint, and the two caps.
    assert_eq!(parts.len(), 6 + 1 + 2);
    // The outer and the inner line meet on the miter of the corner.
    for (a, b) in [
        (pt(0.0, 2.0), pt(8.0, 2.0)),
        (pt(8.0, 2.0), pt(8.0, 10.0)),
        (pt(0.0, 0.0), pt(10.0, 0.0)),
        (pt(0.0, -2.0), pt(12.0, -2.0)),
        (pt(12.0, -2.0), pt(12.0, 10.0)),
        (pt(8.0, 2.0), pt(12.0, -2.0)),
        (pt(0.0, 2.0), pt(0.0, -2.0)),
    ] {
        assert!(has_line(parts, a, b), "{a:?} {b:?} in {parts:?}");
    }
    // The round cap is half a circle past the end, from the left line to the right one.
    let (from, to, bulge) = ends(parts.last().unwrap());
    assert!(
        near(from, pt(8.0, 10.0)) && near(to, pt(12.0, 10.0)) && bulge == -1.0,
        "{parts:?}"
    );
    let bbox = cad::geom::entity_bbox(wall, Affine2d::IDENTITY).unwrap();
    assert!((bbox.max_y - 12.0).abs() < 1e-9, "{bbox:?}");
    // It is as long as its path, whatever it draws, and encloses nothing.
    let id = Affine2d::IDENTITY;
    assert_eq!(
        (entity_length(wall, id), entity_closed_area(wall, id)),
        (20.0, 0.0)
    );

    // The first line stops at 3 and goes on from 5, and the start has no cap.
    let (_, parts) = parts_of(1);
    assert!(has_line(parts, pt(0.0, 32.0), pt(3.0, 32.0)), "{parts:?}");
    assert!(has_line(parts, pt(5.0, 32.0), pt(8.0, 32.0)), "{parts:?}");
    assert!(!has_line(parts, pt(0.0, 32.0), pt(0.0, 28.0)), "{parts:?}");
    assert_eq!(parts.len(), 7 + 1 + 1);

    // A closed one has a line for every side and a joint at every vertex, and no caps. Its
    // style is found by name where no handle names it.
    let (ring, parts) = parts_of(2);
    assert_eq!(parts.len(), 3 * 3 + 3);
    assert!((entity_length(ring, id) - (20.0 + 200f64.sqrt())).abs() < 1e-9);
    let (_, parts) = parts_of(3);
    assert_eq!(parts.len(), 2);
    assert!(has_line(parts, pt(0.0, 50.5), pt(10.0, 50.5)), "{parts:?}");
    assert!(has_line(parts, pt(0.0, 49.5), pt(10.0, 49.5)), "{parts:?}");

    assert_eq!(kind_counts(&d), BTreeMap::from([("MLINE", 4)]));
    let lengths = 20.0 + 20.0 + (20.0 + 200f64.sqrt()) + 10.0;
    assert!(
        (total_length(&d) - lengths).abs() < 1e-9,
        "{}",
        total_length(&d)
    );
    let sent = cadv(&d, SQUARE, 1000, &PlotStyleSpec::None);
    assert!(sent.has((0.0, -2.0), (12.0, -2.0), 1e-3), "{:?}", sent.segs);
    assert!(sent.has((0.0, 50.5), (10.0, 50.5), 1e-3), "{:?}", sent.segs);
}

// ── XLINE, RAY, and POINT ───────────────────────────────────────────────────

fn axes() -> Drawing {
    load(
        "0 SECTION\n2 HEADER\n9 $PDMODE\n70 35\n9 $PDSIZE\n40 4\n0 ENDSEC
        0 SECTION\n2 BLOCKS
        0 BLOCK\n8 0\n2 AXIS\n70 0\n10 0\n20 0
        0 XLINE\n5 A1\n8 0\n10 0\n20 0\n11 1\n21 0
        0 ENDBLK\n8 0
        0 ENDSEC
        0 SECTION\n2 ENTITIES
        0 LINE\n5 10\n8 0\n10 0\n20 0\n11 100\n21 0
        0 XLINE\n5 11\n8 0\n10 50\n20 50\n11 0\n21 1
        0 RAY\n5 12\n8 0\n10 20\n20 20\n11 1\n21 1
        0 POINT\n5 13\n8 0\n10 80\n20 20
        0 INSERT\n5 14\n8 0\n2 AXIS\n10 0\n20 70
        0 ENDSEC\n0 EOF",
    )
}

#[test]
fn xlines_and_rays_reach_the_edges_of_every_view_and_widen_nothing() {
    let d = axes();
    assert_eq!(
        kind_counts(&d),
        BTreeMap::from([("INSERT", 1), ("LINE", 1), ("POINT", 1)])
    );
    assert!(d.skipped_types.is_empty(), "{:?}", d.skipped_types);
    let lines: Vec<_> = (d.infinite_entities.iter())
        .map(|l| (l.handle, l.origin, l.dir.y / l.dir.x, l.infinite_both))
        .collect();
    let expected = [
        (0x11, pt(50.0, 50.0), f64::INFINITY, true),
        (0x12, pt(20.0, 20.0), 1.0, false),
    ];
    assert_eq!(lines, expected);
    assert_eq!(d.blocks[0].infinite_entities.len(), 1);
    assert!(d.blocks[0].has_infinite && d.blocks[0].local_bbox.is_none());
    // The bounds are those of the line and the point, and the length that of the line.
    assert_eq!(d.world_bbox, Some(Aabb::new(0.0, 0.0, 100.0, 20.0)));
    assert_eq!(total_length(&d), 100.0);
    assert_eq!(grep_drawing("plan", &d, "").matches.len(), 0);

    // What is sent for (0, 0) to (100, 100) goes 15 % past it on every side: so do they, the
    // one of the block too, while the ray starts where it starts.
    let none = PlotStyleSpec::None;
    let sent = cadv(&d, SQUARE, 1000, &none);
    assert!(
        sent.has((50.0, -15.0), (50.0, 115.0), 1e-3),
        "{:?}",
        sent.segs
    );
    assert!(
        sent.has((20.0, 20.0), (115.0, 115.0), 1e-3),
        "{:?}",
        sent.segs
    );
    assert!(
        sent.has((-15.0, 70.0), (115.0, 70.0), 1e-3),
        "{:?}",
        sent.segs
    );
    assert!(sent.has((0.0, 0.0), (100.0, 0.0), 1e-3), "{:?}", sent.segs);
    // Far from everything that has a size, a view still shows the line that crosses it.
    let far = cadv(&d, Aabb::new(1000.0, 40.0, 1100.0, 140.0), 1000, &none);
    assert_eq!(far.segs.len(), 1, "{:?}", far.segs);
    assert!(
        far.has((985.0, 70.0), (1115.0, 70.0), 1e-2),
        "{:?}",
        far.segs
    );
    let behind = cadv(&d, Aabb::new(-400.0, -400.0, -300.0, -300.0), 1000, &none);
    assert_eq!(behind.segs.len(), 0, "{:?}", behind.segs);

    // An image is crossed up to its edges, margin included.
    let image = png(&d, &none);
    let ink = |x: u32, y: u32| {
        let p = image.pixel(x, y).unwrap();
        p.red() < 200
    };
    assert!(ink(250, 1) && ink(250, 498), "the XLINE at x = 50");
    assert!(
        ink(1, 158) && ink(498, 158),
        "the XLINE of the block at y = 70"
    );
    assert_ne!(pixel(&image, 90.0, 90.0), WHITE);
    assert_eq!(pixel(&image, 10.0, 10.0), WHITE);
    // A PDF and an SVG are drawn too, as far as the drawing itself reaches: from y = 0 to 20.
    let pdf = cad::pdf::drawing_pdf_bytes(&d, &Default::default()).unwrap();
    assert!(pdf.starts_with(b"%PDF-"));
    let mut svg = Vec::new();
    write_drawing_svg(&d, RenderTheme::Light, &mut svg).unwrap();
    let svg = String::from_utf8(svg).unwrap();
    assert!(
        svg.contains("M848 368L848 48") || svg.contains("M848 48L848 368"),
        "{svg}"
    );
}

#[test]
fn points_are_drawn_as_the_pdmode_figure_however_far_the_view_is_zoomed_out() {
    let d = axes();
    assert_eq!((d.point_display_mode, d.point_display_size), (35, 4.0));
    let point = d.entities.iter().find(|e| e.handle == 0x13).unwrap();
    let id = Affine2d::IDENTITY;
    assert_eq!(
        (
            entity_length(&point.kind, id),
            entity_closed_area(&point.kind, id)
        ),
        (0.0, 0.0)
    );
    // An X whose arms reach 4 from the point, in a circle 4 across.
    let none = PlotStyleSpec::None;
    let sent = cadv(&d, SQUARE, 1000, &none);
    assert!(
        sent.has((76.0, 16.0), (84.0, 24.0), 1e-3),
        "{:?}",
        sent.segs
    );
    assert!(
        sent.has((76.0, 24.0), (84.0, 16.0), 1e-3),
        "{:?}",
        sent.segs
    );
    let on_circle = |s: &&[f64; 4]| ((s[0] - 80.0).hypot(s[1] - 20.0) - 2.0).abs() < 1e-3;
    assert!(
        sent.segs.iter().filter(on_circle).count() >= 8,
        "{:?}",
        sent.segs
    );
    let image = png(&d, &none);
    assert_ne!(pixel(&image, 82.0, 22.0), WHITE);
    assert_ne!(pixel(&image, 82.0, 20.0), WHITE);

    // Two kilometers a screen: the line is less than a pixel and is left out; the point stays.
    let zoomed_out = cadv(&d, Aabb::new(-1e6, -1e6, 1e6, 1e6), 100, &none);
    assert!(
        !zoomed_out.has((0.0, 0.0), (100.0, 0.0), 1.0),
        "{:?}",
        zoomed_out.segs
    );
    let at_point = |s: &&[f64; 4]| (s[0] - 80.0).abs() < 8.0 && (s[1] - 20.0).abs() < 8.0;
    assert!(
        zoomed_out.segs.iter().filter(at_point).count() >= 2,
        "{:?}",
        zoomed_out.segs
    );

    // Each figure, 10 across where the size is set and 5 % of the view high where it is not.
    let figure = |mode: i16, size: f64, rotation: f64| {
        let mut d = drawing_of(vec![EntityKind::Point {
            pos: pt(50.0, 50.0),
            rotation,
        }]);
        (d.point_display_mode, d.point_display_size) = (mode, size);
        cadv(&d, SQUARE, 1000, &none)
    };
    let dot = figure(0, 10.0, 0.0);
    assert_eq!(dot.segs.len(), 1);
    assert!(
        (dot.segs[0][0] - 50.0).abs() < 0.1 && dot.segs[0][1] == 50.0,
        "{:?}",
        dot.segs
    );
    assert_eq!(figure(1, 10.0, 0.0).segs.len(), 0);
    let cross = figure(2, 10.0, 0.0);
    assert_eq!(cross.segs.len(), 2);
    assert!(
        cross.has((40.0, 50.0), (60.0, 50.0), 1e-3) && cross.has((50.0, 40.0), (50.0, 60.0), 1e-3)
    );
    let tick = figure(4, 10.0, 0.0);
    assert!(
        tick.segs.len() == 1 && tick.has((50.0, 50.0), (50.0, 55.0), 1e-3),
        "{:?}",
        tick.segs
    );
    let boxed = figure(64 + 3, 10.0, 0.0);
    assert_eq!(boxed.segs.len(), 2 + 4);
    assert!(
        boxed.has((45.0, 45.0), (55.0, 45.0), 1e-3) && boxed.has((40.0, 40.0), (60.0, 60.0), 1e-3)
    );
    // The view is 100 high: 5 % of it, and 10 % where the size says -10.
    assert!(figure(2, 0.0, 0.0).has((45.0, 50.0), (55.0, 50.0), 1e-3));
    assert!(figure(2, -10.0, 0.0).has((40.0, 50.0), (60.0, 50.0), 1e-3));
    let turned = figure(2, 10.0, std::f64::consts::FRAC_PI_4);
    let reach = 10.0 / SQRT_2;
    assert!(turned.has(
        (50.0 - reach, 50.0 - reach),
        (50.0 + reach, 50.0 + reach),
        1e-3
    ));
}

// ── TOLERANCE ───────────────────────────────────────────────────────────────

#[test]
fn a_tolerance_is_a_frame_of_cells_around_its_decoded_text() {
    let mut doc = CadDocument::new();
    let mut style = DimStyle::new("GDT");
    (style.dimtxt, style.dimgap, style.dimscale) = (5.0, 1.0, 2.0);
    style.handle = Handle::new(0x901);
    doc.dim_styles.add(style).unwrap();
    let text = "{\\Fgdt;j}%%v{\\Fgdt;n}0.5{\\Fgdt;m}%%vA%%v%%vB^J{\\Fgdt;u}%%v%%c0.1";
    // DXF names the dimension style; DWG refers to it by handle, whatever the name says.
    let mut named = Tolerance::with_text(v3(10.0, 50.0), text);
    named.dimension_style_name = "gdt".to_owned();
    let mut referred = Tolerance::with_text(v3(10.0, 80.0), "A");
    referred.dimension_style_handle = Some(Handle::new(0x901));
    referred.dimension_style_name = "GONE".to_owned();
    let mut own = Tolerance::with_text(v3(60.0, 80.0), "B");
    (own.dimension_style_name, own.text_height, own.dimension_gap) = ("GONE".to_owned(), 3.0, 0.5);
    for tolerance in [
        named,
        referred,
        own,
        Tolerance::with_text(v3(0.0, 0.0), "%%v"),
    ] {
        doc.add_entity(EntityType::Tolerance(tolerance)).unwrap();
    }
    let d = translated(&doc);
    // One without a cell shows nothing, and is no entity.
    assert_eq!(kind_counts(&d), BTreeMap::from([("TOLERANCE", 3)]));
    let cells = |i: usize| match &d.entities[i].kind {
        EntityKind::Tolerance { text, parts } => (text_of(text), &parts[..]),
        other => panic!("{other:?}"),
    };

    let (content, parts) = cells(0);
    assert_eq!(
        content,
        "\u{2316} \u{2300}0.5\u{24C2} A B\n\u{23E4} \u{D8}0.1"
    );
    // A box and a text for each of the six cells: text 10 high, a gap of 2, so rows 14 high.
    assert_eq!(parts.len(), 12);
    let frame = |i: usize| match &parts[2 * i] {
        EntityKind::Polyline {
            verts,
            closed: true,
            ..
        } => Aabb::from_points(verts.iter().map(|v| v.0)).unwrap(),
        other => panic!("{other:?}"),
    };
    let label = |i: usize| match &parts[2 * i + 1] {
        EntityKind::Text {
            pos,
            height,
            align,
            content,
            ..
        } => (
            content.as_str(),
            *pos,
            *height,
            (align.h_align, align.v_align),
        ),
        other => panic!("{other:?}"),
    };
    // The symbol is 1.4 text heights wide, and a letter or a digit 0.8.
    assert_eq!(frame(0), Aabb::new(10.0, 43.0, 28.0, 57.0));
    assert_eq!(label(0), ("\u{2316}", pt(19.0, 50.0), 10.0, (1, 2)));
    assert_eq!(
        (frame(1).min_x, frame(1).max_x),
        (28.0, 28.0 + (2.8 + 2.4) * 10.0 + 4.0)
    );
    assert_eq!(label(3).0, "B");
    assert_eq!(frame(3).max_x, frame(2).max_x + 12.0);
    // The second row hangs below the first.
    assert_eq!(
        (frame(4).min_x, frame(4).min_y, frame(4).max_y),
        (10.0, 29.0, 43.0)
    );
    assert_eq!(label(5).0, "\u{D8}0.1");
    let EntityKind::Text { height, .. } = &cells(1).1[1] else {
        panic!("a text");
    };
    assert_eq!(*height, 10.0);
    let EntityKind::Text { height, .. } = &cells(2).1[1] else {
        panic!("a text");
    };
    assert_eq!(*height, 3.0);

    // Searched once, by any of its cells, and never a length.
    let found = |query: &str| grep_drawing("plan", &d, query).matches.len();
    assert_eq!((found("0.5"), found("\u{2316}"), found("b")), (1, 1, 2));
    assert_eq!(total_length(&d), 0.0);
    let sent = cadv(
        &d,
        Aabb::new(0.0, 0.0, 200.0, 200.0),
        1000,
        &PlotStyleSpec::None,
    );
    assert_eq!(sent.texts, 6 + 1 + 1);
    assert!(
        sent.has((10.0, 43.0), (28.0, 43.0), 1e-3),
        "{:?}",
        sent.segs
    );
}

// ── Named plot styles ───────────────────────────────────────────────────────

/// A named table: `Heavy` plots `(10, 20, 30)` with a 0.50 mm pen, `Thin` keeps the color and
/// plots with a 0.13 mm pen, and `Normal` changes nothing.
fn stb_table() -> PlotStyleTable {
    let mut table = PlotStyleTable::identity("office.stb");
    table.is_stb = true;
    let weight = |mm: f32| table.lineweights.iter().position(|w| *w == mm).unwrap() as u8 + 1;
    let (half, thin) = (weight(0.5), weight(0.13));
    let entry = |name: &str, color, lineweight| PlotStyleEntry {
        name: name.to_owned(),
        color,
        lineweight,
        ..PlotStyleEntry::default()
    };
    for entry in [
        entry("Normal", None, 0),
        entry("Heavy", Some([10, 20, 30]), half),
        entry("Thin", None, thin),
    ] {
        table.named_entries.insert(entry.name.clone(), entry);
    }
    table
}

fn stb() -> PlotStyleSpec {
    load_plot_style_bytes("office.stb", &stb_table().to_bytes().unwrap()).unwrap()
}

/// A drawing whose named plot styles are `Normal`, which stands for any other, `Heavy`, and
/// `Thin`: a line by its layer, one of its own, one by the INSERT of its block, and a TrueColor
/// fill of its own.
fn named_plot_styles() -> Drawing {
    let mut doc = CadDocument::new();
    doc.remove_subdictionary("ACAD_PLOTSTYLENAME");
    let root = doc.ensure_named_objects_dictionary();
    let mut styles = DictionaryWithDefault::new();
    (styles.handle, styles.owner) = (doc.allocate_handle(), root);
    let names = ["Normal", "Heavy", "Thin"].map(|name| (name.to_owned(), doc.allocate_handle()));
    let [normal, heavy, thin] = [0, 1, 2].map(|i| names[i].1);
    (styles.entries, styles.default_handle) = (names.to_vec(), normal);
    if let Some(ObjectType::Dictionary(root)) = doc.objects.get_mut(&root) {
        root.insert("ACAD_PLOTSTYLENAME", styles.handle);
    }
    doc.objects
        .insert(styles.handle, ObjectType::DictionaryWithDefault(styles));
    let mut wall = Layer::with_color("WALL", Color::Index(1));
    wall.plotstyle_handle = thin;
    doc.layers.add(wall).unwrap();

    let line = |y: f64, layer: &str| {
        let mut line = Line::from_points(v3(10.0, y), v3(90.0, y));
        line.common.layer = layer.to_owned();
        line
    };
    let mut in_block = line(0.0, "0");
    in_block.common.plotstyle_flags = 1;
    let part = add_block(&mut doc, "PART", vec![EntityType::Line(in_block)]);
    let mut own = line(40.0, "WALL");
    (own.common.plotstyle_flags, own.common.plotstyle_handle) = (3, Some(heavy));
    let mut placed = Insert::new("PART", v3(0.0, 60.0));
    (
        placed.common.plotstyle_flags,
        placed.common.plotstyle_handle,
    ) = (3, Some(heavy));
    placed.common.owner_handle = Handle::NULL;
    let _ = part;
    let mut fill = Solid::new(
        v3(10.0, 70.0),
        v3(90.0, 70.0),
        v3(10.0, 90.0),
        v3(90.0, 90.0),
    );
    fill.common.color = Color::from_rgb(200, 100, 50);
    (fill.common.plotstyle_flags, fill.common.plotstyle_handle) = (3, Some(heavy));
    let mut unstyled = line(10.0, "0");
    unstyled.common.color = Color::Index(3);
    for entity in [
        EntityType::Line(line(20.0, "WALL")),
        EntityType::Line(own),
        EntityType::Insert(placed),
        EntityType::Solid(fill),
        EntityType::Line(unstyled),
    ] {
        doc.add_entity(entity).unwrap();
    }
    translated(&doc)
}

#[test]
fn a_named_plot_style_table_plots_by_layer_block_and_entity() {
    let d = named_plot_styles();
    assert_eq!(d.layers["WALL"].plot_style.as_deref(), Some("Thin"));
    assert_eq!(d.layers["0"].plot_style.as_deref(), Some("Normal"));
    let mut names = Vec::new();
    walk_all_leaves(&d, &mut |leaf| {
        let y = leaf.world_bbox.min_y;
        names.push((
            y,
            leaf.style.plot_style.as_ref().map(|name| name.to_string()),
        ));
    });
    names.sort_by(|a, b| a.0.total_cmp(&b.0));
    let expected = [
        (10.0, "Normal"),
        (20.0, "Thin"),
        (40.0, "Heavy"),
        (60.0, "Heavy"),
        (70.0, "Heavy"),
    ];
    let expected = expected.map(|(y, name)| (y, Some(name.to_owned())));
    assert_eq!(names, expected);

    // Plotted on paper: each in the color of its plot style, the TrueColor fill too.
    let (stb, heavy) = (stb(), [10, 20, 30]);
    let plotted = png(&d, &stb);
    for (y, color) in [
        (40.0, heavy),
        (60.0, heavy),
        (20.0, [255, 0, 0]),
        (10.0, [0, 255, 0]),
    ] {
        let plotted = pixel(&plotted, 50.0, y);
        assert!(is_tint(plotted, color), "{y}: {plotted:?}");
    }
    assert_eq!(pixel(&plotted, 50.0, 80.0), heavy);
    let as_drawn = png(&d, &PlotStyleSpec::None);
    assert_eq!(pixel(&as_drawn, 50.0, 80.0), [200, 100, 50]);
    assert!(is_tint(pixel(&as_drawn, 50.0, 40.0), [255, 0, 0]));
    let sent = cadv(&d, SQUARE, 1000, &stb);
    assert_eq!(sent.flags, CADV_FLAG_PLOT_STYLE);
    let heavy_sent = sent
        .colors
        .iter()
        .filter(|c| **c == [10, 20, 30, 255])
        .count();
    assert!(
        heavy_sent >= 2 && !sent.colors.contains(&[200, 100, 50, 255]),
        "{:?}",
        sent.colors
    );
    assert_eq!(cadv(&d, SQUARE, 1000, &PlotStyleSpec::None).flags, 0);
}

#[test]
fn a_named_table_is_taken_wherever_a_color_table_is() {
    let dir = std::env::temp_dir().join(format!("cad-v18b-stb-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let bytes = stb_table().to_bytes().unwrap();
    std::fs::write(dir.join("Office.STB"), &bytes).unwrap();
    std::fs::write(dir.join("broken.stb"), b"not a plot style table").unwrap();
    std::fs::write(dir.join("empty.stb"), b"").unwrap();
    let plan = dir.join("plan.dxf");
    std::fs::write(
        &plan,
        "0\nSECTION\n2\nENTITIES\n0\nLINE\n8\n0\n10\n0\n20\n0\n11\n9\n21\n9\n0\nENDSEC\n0\nEOF\n",
    )
    .unwrap();

    // Beside a drawing and in a folder: the table is registered under its own name.
    assert!(is_sidecar_name("site/office.stb") && is_sidecar_name("Plan.STB"));
    let found: Vec<String> = read_dir_sidecars(&dir)
        .into_iter()
        .map(|(name, _)| name)
        .collect();
    assert_eq!(found, ["Office.STB"]);
    let (name, table) = register_sidecar("site/office.stb", &bytes).unwrap();
    let PlotStyleSpec::Table(table) = table else {
        panic!("a table");
    };
    assert_eq!(
        (name.as_str(), table.name.as_str(), table.is_stb),
        ("office.stb", "office.stb", true)
    );
    assert!(register_sidecar("site/broken.stb", b"junk").is_none());

    // A layout that names a table names it as the one to start with, under both keys.
    let mut d = named_plot_styles();
    d.layouts.push(cad::model::LayoutSpace {
        name: "Sheet".into(),
        plot_style_sheet: Some("Office.stb".into()),
        ..Default::default()
    });
    let info = build_tab_core(d, None, false).info;
    assert_eq!(
        (&info["default_plot_style"], &info["default_ctb"]),
        (&json!("Office.stb"), &json!("Office.stb"))
    );

    // `--ctb` takes it by its path; one that is no table stops the command and says why.
    let cad = |table: &str, out: &str| {
        let (table, out) = (dir.join(table), dir.join(out));
        let args = [
            "pdf",
            plan.to_str().unwrap(),
            "--out",
            out.to_str().unwrap(),
            "--ctb",
        ];
        let run = Command::new(env!("CARGO_BIN_EXE_cad"))
            .args(args)
            .arg(&table)
            .output()
            .unwrap();
        (
            run.status.success(),
            String::from_utf8_lossy(&run.stderr).into_owned(),
            out.exists(),
        )
    };
    let (ok, stderr, written) = cad("Office.STB", "plan.pdf");
    assert!(ok && written, "{stderr}");
    for broken in ["broken.stb", "empty.stb"] {
        let (ok, stderr, written) = cad(broken, "broken.pdf");
        assert!(
            !ok && !written && stderr.contains(&format!("cannot read {broken}: ")),
            "{stderr}"
        );
    }
    std::fs::remove_dir_all(&dir).unwrap();
}

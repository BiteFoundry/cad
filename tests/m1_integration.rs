//! End-to-end M1 cross-module integration tests (`load_drawing` + `geom` + `spatial`).

use std::collections::BTreeMap;
use std::path::Path;

use cad::geom::{entity_closed_area, entity_length, hatch_area};
use cad::load::load_drawing;
use cad::model::{Drawing, EntityKind, HatchStyle};
use cad::spatial::{Affine2d, Point, walk_all_inserts, walk_all_leaves};

#[test]
fn loaded_hatches_1_handle_277_matches_outer_area() {
    let d = load_drawing(Path::new("fixtures/open/ezdxf-mit/hatches_1.dxf"), None).unwrap();
    let hatch = d
        .entities
        .iter()
        .find(|e| e.handle == 0x277)
        .expect("hatch 0x277 must exist");
    let EntityKind::Hatch {
        style,
        loops,
        acadrust_area,
        ..
    } = &hatch.kind
    else {
        panic!("expected Hatch for 0x277");
    };
    assert_eq!(*style, HatchStyle::Outer);
    assert_eq!(loops.len(), 3);
    let area = hatch_area(*style, loops, Affine2d::IDENTITY);
    assert!(
        (area - 69.099274).abs() < 1e-4,
        "expected Outer area ~69.099274, got {area} (acadrust_area={acadrust_area:?})"
    );
}

#[test]
fn loaded_clockwise_arcs_hatch_matches_acadrust_area() {
    let d = load_drawing(
        Path::new("fixtures/open/ezdxf-mit/clockwise_arcs_hatch.dxf"),
        None,
    )
    .unwrap();
    let mut found = 0usize;
    for e in &d.entities {
        if let EntityKind::Hatch {
            style,
            loops,
            acadrust_area,
            ..
        } = &e.kind
        {
            found += 1;
            let computed = hatch_area(*style, loops, Affine2d::IDENTITY);
            let expected = acadrust_area.expect("acadrust area present");
            assert!(
                (computed - expected).abs() < 1e-2,
                "clockwise_arcs_hatch area mismatch: computed={computed}, acadrust={expected}"
            );
        }
    }
    assert_eq!(found, 1);
}

#[test]
fn loaded_bridge_pier_walk_matches_exact_ground_truth() {
    let d = load_drawing(Path::new("fixtures/local/sample-bridge-pier.dxf"), None).unwrap();
    let mut outline_len = 0.0;
    let mut outline_area = 0.0;
    let mut footing_area = 0.0;
    let mut leaf_count = 0usize;
    walk_all_leaves(&d, &mut |leaf| {
        leaf_count += 1;
        let len = entity_length(&leaf.entity.kind, leaf.xform);
        let area = entity_closed_area(&leaf.entity.kind, leaf.xform);
        if leaf.style.layer == "OUTLINE" {
            outline_len += len;
            outline_area += area;
        } else if leaf.style.layer == "FOOTING" {
            footing_area += area;
        }
    });
    assert_eq!(leaf_count, 135);
    assert!((outline_len - 172.252002).abs() < 1e-4, "len={outline_len}");
    assert!((outline_area - 53.484).abs() < 1e-4, "area={outline_area}");
    assert!((footing_area - 12.300).abs() < 1e-4, "area={footing_area}");
}

#[test]
fn contoso_ground_dwg_walks_inserts_and_leaves() {
    let d = load_drawing(Path::new("fixtures/open/contoso-cc0/Ground.dwg"), None).unwrap();
    assert!(d.world_bbox.is_some());
    let mut block_placements = 0usize;
    walk_all_inserts(&d, &mut |_name, _style, count| {
        block_placements += count;
    });
    let mut leaf_count = 0usize;
    walk_all_leaves(&d, &mut |_| {
        leaf_count += 1;
    });
    assert!(block_placements >= 89, "placements={block_placements}");
    assert!(leaf_count > 25_000, "leaves={leaf_count}");
}

fn insert_counts(d: &Drawing) -> BTreeMap<String, usize> {
    let mut counts = BTreeMap::new();
    walk_all_inserts(d, &mut |name, _, count| {
        *counts.entry(name.to_string()).or_insert(0) += count;
    });
    counts
}

/// Six placements of one dimension: two upright, three turned 45° and one turned 90°.
#[test]
fn nested_dimensions_follow_their_blocks_and_stay_out_of_the_block_count() {
    let path = "fixtures/open/ezdxf-mit/dimension_in_nested_blocks.dxf";
    let d = load_drawing(Path::new(path), None).unwrap();
    let mut actual = Vec::new();
    walk_all_leaves(&d, &mut |leaf| {
        if let EntityKind::Text { pos, content, .. } = &leaf.entity.kind
            && content == "10"
        {
            assert!(leaf.style.visible && !leaf.world_bbox.is_empty());
            let turn = leaf.xform.c.atan2(leaf.xform.a).to_degrees();
            actual.push((leaf.xform.apply(*pos), turn));
        }
    });
    let diagonal = 30.0 * 2f64.sqrt();
    let expected = [
        (30.0, 30.0, 0.0),
        (60.0, 60.0, 45.0),
        (110.0, 30.0, 0.0),
        (140.0, 60.0, 45.0),
        (190.0, 110.0, 45.0),
        (190.0, 110.0 + diagonal, 90.0),
    ];
    assert_eq!(actual.len(), expected.len());
    for ((pos, turn), (x, y, degrees)) in actual.into_iter().zip(expected) {
        let (sin, cos) = f64::to_radians(degrees).sin_cos();
        let (tx, ty) = (5.0, 4.974265266792);
        let at = Point::new(x + tx * cos - ty * sin, y + tx * sin + ty * cos);
        assert!(pos.dist(at) < 1e-9, "{pos:?} != {at:?}");
        assert!((turn - degrees).abs() < 1e-9, "{turn} != {degrees}");
    }

    let blocks = [("BLK1", 6), ("BLK2", 6), ("BLK3", 2)];
    assert_eq!(insert_counts(&d), blocks.map(|(b, n)| (b.into(), n)).into());

    let path = "fixtures/open/acadsharp-mit/sample_AC1032.dwg";
    let counts = insert_counts(&load_drawing(Path::new(path), None).unwrap());
    assert!(counts.contains_key("*U18") && counts.contains_key("*U19"));
    for name in counts.keys() {
        assert!(
            !["*D", "*T", "_"].iter().any(|p| name.starts_with(p)),
            "{name}"
        );
    }
}

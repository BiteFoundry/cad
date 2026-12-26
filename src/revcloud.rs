//! AutoCAD bulged-polyline `REVCLOUD` geometry and Diff cluster revision clouds.

use acadrust::entities::{LwPolyline, LwVertex};
use acadrust::types::{Color, Vector2};
use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};

use crate::diff::DiffReport;
use crate::model::Unit;
use crate::spatial::Aabb;

pub const DEFAULT_REVCLOUD_BULGE: f64 = 0.5206;

/// One vertex per outgoing chord, including the closing edge.
pub fn revcloud_vertices(
    polygon: &[[f64; 2]],
    arc_length: Option<f64>,
    bulge: f64,
) -> Result<Vec<([f64; 2], f64)>> {
    ensure!(
        polygon.len() >= 3 && polygon.iter().flatten().all(|v| v.is_finite()),
        "REVCLOUD needs at least three finite vertices"
    );
    let [x0, y0] = polygon[0];
    let edges = polygon
        .iter()
        .copied()
        .zip(polygon.iter().copied().cycle().skip(1));
    let mut area = 0.0;
    let mut perimeter = 0.0;
    for ([x, y], [u, v]) in edges.clone() {
        area += (x - x0) * (v - y0) - (y - y0) * (u - x0);
        perimeter += (u - x).hypot(v - y);
    }
    ensure!(
        perimeter.is_finite() && perimeter > 1e-9,
        "REVCLOUD needs a positive perimeter"
    );
    let length = arc_length.unwrap_or(perimeter / 20.0);
    ensure!(
        length.is_finite() && length > 0.0,
        "arc_length must be positive and finite"
    );
    ensure!(bulge.is_finite(), "bulge must be finite");
    // A positive DXF bulge bows to the right of its chord, outside a CCW loop.
    let ccw = area > 0.0;
    let bulge = if ccw { bulge.abs() } else { -bulge.abs() };
    let mut vertices = Vec::new();
    for ([x, y], [u, v]) in edges {
        let (dx, dy) = (u - x, v - y);
        if dx == 0.0 && dy == 0.0 {
            continue;
        }
        let count = (dx.hypot(dy) / length).ceil().max(1.0) as usize;
        vertices.try_reserve(count)?;
        for i in 0..count {
            let t = i as f64 / count as f64;
            vertices.push(([x + dx * t, y + dy * t], bulge));
        }
    }
    Ok(vertices)
}

pub fn revcloud_box_polygon(bbox: Aabb, padding: f64) -> [[f64; 2]; 4] {
    let b = bbox.expand(padding);
    [
        [b.min_x, b.min_y],
        [b.max_x, b.min_y],
        [b.max_x, b.max_y],
        [b.min_x, b.max_y],
    ]
}

pub fn build_revcloud_lwpolyline(
    layer: &str,
    polygon: &[[f64; 2]],
    arc_length: Option<f64>,
    bulge: Option<f64>,
    color: Option<Color>,
) -> Result<LwPolyline> {
    let vertices = revcloud_vertices(polygon, arc_length, bulge.unwrap_or(DEFAULT_REVCLOUD_BULGE))?;
    let mut cloud = LwPolyline::new();
    cloud.vertices = vertices
        .into_iter()
        .map(|([x, y], b)| LwVertex::with_bulge(Vector2::new(x, y), b))
        .collect();
    cloud.is_closed = true;
    cloud.common.layer = layer.to_owned();
    if let Some(color) = color {
        cloud.common.color = color;
    }
    Ok(cloud)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct DiffRevcloudOptions {
    pub layer: String,
    pub color: Option<String>,
    pub padding_mm: f64,
    pub arc_length_mm: Option<f64>,
    pub tag_prefix: Option<String>,
    pub text_height_mm: Option<f64>,
}

impl Default for DiffRevcloudOptions {
    fn default() -> Self {
        Self {
            layer: "REVCLOUD".into(),
            color: None,
            padding_mm: 5.0,
            arc_length_mm: None,
            tag_prefix: None,
            text_height_mm: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct RevcloudSpec {
    pub polygon: Vec<[f64; 2]>,
    pub arc_length: Option<f64>,
    /// Tag, baseline origin, and text height in drawing units.
    pub label: Option<(String, [f64; 2], f64)>,
}

pub fn diff_revcloud_specs(
    diff: &DiffReport,
    drawing_unit: Unit,
    opts: &DiffRevcloudOptions,
) -> Vec<RevcloudSpec> {
    let scale = diff.unit.scale_to(drawing_unit);
    let mm = Unit::Millimeters.scale_to(drawing_unit);
    diff.clusters
        .iter()
        .map(|c| {
            let bbox = Aabb::new(
                c.min_x * scale,
                c.min_y * scale,
                c.max_x * scale,
                c.max_y * scale,
            );
            let polygon = revcloud_box_polygon(bbox, opts.padding_mm * mm);
            let label = opts.tag_prefix.as_ref().map(|prefix| {
                let [x, y] = polygon[3];
                let height = opts.text_height_mm.unwrap_or(2.5) * mm;
                (format!("{prefix}{}", c.id), [x, y + height], height)
            });
            RevcloudSpec {
                polygon: polygon.to_vec(),
                arc_length: opts.arc_length_mm.map(|length| length * mm),
                label,
            }
        })
        .collect()
}

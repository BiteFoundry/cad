//! Tables of a drawing as rows, columns, and merges: native `ACAD_TABLE`s and schedules drawn from
//! lines and text, with one `.xlsx` sheet per table.

use std::collections::{BTreeMap, HashSet};
#[cfg(not(target_arch = "wasm32"))]
use std::path::Path;

#[cfg(not(target_arch = "wasm32"))]
use anyhow::Context;
use anyhow::{Result, bail};
use bitefoundry_xlsx::{
    AxisEdit, BorderEdge, BorderLineStyle, CalcDiff, CellCoord, CellRange, EditOptions, EditValue,
    MergeEdit, PaneEdit, PatchField, SheetEdit, StyleColor, StylePatch, VerticalAlign, XlsxEdit,
    XlsxWorkbook,
};
use serde::{Deserialize, Serialize};
use smol_str::SmolStr;

use crate::attrs::sheet_name;
use crate::model::{CadEntity, Drawing, EntityKind, TableCell, TableMerge, Unit};
use crate::spatial::{Aabb, FlatBvh, Point, VisitedLeaf, walk_all_leaves, walk_layout_leaves};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TableSource {
    /// A native `ACAD_TABLE`.
    Native,
    /// A grid of lines with text in its cells.
    Grid,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ExtractedTable {
    /// `"Model"` or the Paper Space layout name.
    pub layout: SmolStr,
    pub source: TableSource,
    /// Uppercase hex handle of a native table.
    pub handle: Option<String>,
    pub bbox: Aabb,
    pub rows: usize,
    pub cols: usize,
    /// Row-major non-empty text cells (top-left anchor only for merged cells; covered cells omitted).
    pub cells: Vec<TableCell>,
    /// Disjoint, non-single 0-based inclusive merge rectangles.
    pub merges: Vec<TableMerge>,
}

impl ExtractedTable {
    /// The first line of the first cell with text, or `""`.
    pub fn title(&self) -> String {
        let lines = self.cells.iter().flat_map(|c| c.text.lines().next());
        let mut titles = lines.map(str::trim).filter(|line| !line.is_empty());
        titles.next().unwrap_or_default().to_owned()
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TableReport {
    pub file: String,
    pub unit: Unit,
    pub tables: Vec<ExtractedTable>,
}

/// Most cells a grid may have and still be read as a table.
const MAX_CELLS: usize = 20_000;
/// Share of a side of the outline that must be drawn.
const MIN_PERIMETER: f64 = 0.85;
/// Share of a cell edge that must be drawn for the edge to separate two cells.
const MIN_WALL: f64 = 0.60;
/// `tan(0.5°)`: the slope up to which a segment counts as horizontal or vertical.
const AXIS_SLOPE: f64 = 0.008_726_867_790_758_5;

/// The tables of an indexed drawing (`spatial::index_drawing`): top to bottom, then left to
/// right, Model Space first.
pub fn extract_tables(drawing: &Drawing) -> TableReport {
    let mut tables = Vec::new();
    let mut native_handles = HashSet::new();
    for t in &drawing.tables {
        native_handles.insert(t.handle);
        let space = if t.layout == "Model" {
            Some((&drawing.entities, &drawing.entity_bboxes))
        } else {
            let layout = drawing.layout_by_name(&t.layout);
            layout.map(|l| (&l.entities, &l.entity_bboxes))
        };
        // The drawn anonymous block is exact; the table's own size also holds without one.
        let drawn = space.and_then(|(entities, bboxes)| {
            let is_table =
                |e: &CadEntity| e.handle == t.handle && matches!(e.kind, EntityKind::Insert { .. });
            let mut placed = entities.iter().zip(bboxes).filter(|(e, _)| is_table(e));
            placed.find_map(|(_, bbox)| (!bbox.is_empty()).then_some(*bbox))
        });
        tables.push(ExtractedTable {
            layout: t.layout.clone(),
            source: TableSource::Native,
            handle: Some(format!("{:X}", t.handle)),
            bbox: drawn.unwrap_or(t.bbox),
            rows: t.rows,
            cols: t.cols,
            cells: t.cells.clone(),
            merges: t.merges.clone(),
        });
    }

    let title_inserts = title_block_inserts(drawing);
    let mut space = Space {
        native_handles: &native_handles,
        title_inserts: &title_inserts,
        texts: Vec::new(),
        segs: Vec::new(),
    };
    walk_all_leaves(drawing, &mut |leaf| space.add(&leaf));
    tables.extend(space.take_grids("Model"));
    for layout in drawing.layouts.iter().filter(|l| l.has_content()) {
        walk_layout_leaves(drawing, layout, &mut |leaf| space.add(&leaf));
        tables.extend(space.take_grids(&layout.name));
    }

    // A grid drawn inside a cell of another table is that cell's content, not a table.
    let inside = |inner: Aabb, outer: Aabb| {
        inner != outer
            && outer.min_x <= inner.min_x
            && outer.min_y <= inner.min_y
            && inner.max_x <= outer.max_x
            && inner.max_y <= outer.max_y
    };
    let nested = |t: &ExtractedTable| {
        let around = |o: &ExtractedTable| o.layout == t.layout && inside(t.bbox, o.bbox);
        t.source == TableSource::Grid && tables.iter().any(around)
    };
    let keep: Vec<bool> = tables.iter().map(|t| !nested(t)).collect();
    let mut keep = keep.into_iter();
    tables.retain(|_| keep.next() == Some(true));

    let layout_order = |name: &str| match name {
        "Model" => 0,
        name => drawing
            .layouts
            .iter()
            .position(|l| l.name == name)
            .map_or(usize::MAX, |i| i + 1),
    };
    tables.sort_by(|a, b| {
        (layout_order(&a.layout).cmp(&layout_order(&b.layout)))
            .then(b.bbox.max_y.total_cmp(&a.bbox.max_y))
            .then(a.bbox.min_x.total_cmp(&b.bbox.min_x))
    });
    TableReport {
        file: drawing.source_path.display().to_string(),
        unit: drawing.unit,
        tables,
    }
}

/// True for the block of a sheet's title block, whose ruled boxes are not a schedule: named
/// `title` or `titleblock` once case and punctuation are dropped, or holding `도곽` or `표제란`.
fn is_table_title_block(name: &str) -> bool {
    let lower = name.to_lowercase();
    let word: String = lower.chars().filter(|c| c.is_alphanumeric()).collect();
    word == "title" || word == "titleblock" || lower.contains("도곽") || lower.contains("표제란")
}

/// Handles of the `INSERT`s that place a title block, in any space or block.
fn title_block_inserts(drawing: &Drawing) -> HashSet<u64> {
    let titles: Vec<bool> = drawing
        .blocks
        .iter()
        .map(|b| is_table_title_block(&b.name))
        .collect();
    let lists = std::iter::once(&drawing.entities)
        .chain(drawing.blocks.iter().map(|b| &b.entities))
        .chain(drawing.layouts.iter().map(|l| &l.entities));
    let inserts = lists.flatten().filter(|e| match e.kind {
        EntityKind::Insert { block_idx, .. } => titles[block_idx as usize],
        _ => false,
    });
    inserts.map(|e| e.handle).collect()
}

/// The anchor of a text in world coordinates.
struct TextAnchor<'a> {
    pos: Point,
    height: f64,
    content: &'a str,
}

/// A horizontal segment at `y == at` over `lo..=hi` in x, or a vertical one the other way round.
#[derive(Debug, Clone, Copy)]
struct Seg {
    horizontal: bool,
    at: f64,
    lo: f64,
    hi: f64,
    from_title_block: bool,
}

impl Seg {
    /// `None` for a segment more than 0.5° off both axes.
    fn new(a: Point, b: Point, from_title_block: bool) -> Option<Self> {
        let (dx, dy) = ((b.x - a.x).abs(), (b.y - a.y).abs());
        let seg = |horizontal, at, p: f64, q: f64| Self {
            horizontal,
            at,
            lo: p.min(q),
            hi: p.max(q),
            from_title_block,
        };
        if dy <= dx * AXIS_SLOPE {
            Some(seg(true, (a.y + b.y) / 2.0, a.x, b.x))
        } else if dx <= dy * AXIS_SLOPE {
            Some(seg(false, (a.x + b.x) / 2.0, a.y, b.y))
        } else {
            None
        }
    }

    fn bbox(&self) -> Aabb {
        if self.horizontal {
            Aabb::new(self.lo, self.at, self.hi, self.at)
        } else {
            Aabb::new(self.at, self.lo, self.at, self.hi)
        }
    }

    /// The exact distance between two segments.
    fn distance(&self, other: &Self) -> f64 {
        // How far `v` lies outside `lo..=hi`.
        let outside = |v: f64, lo: f64, hi: f64| (lo - v).max(v - hi).max(0.0);
        if self.horizontal == other.horizontal {
            let gap = (self.lo.max(other.lo) - self.hi.min(other.hi)).max(0.0);
            gap.hypot(self.at - other.at)
        } else {
            outside(other.at, self.lo, self.hi).hypot(outside(self.at, other.lo, other.hi))
        }
    }
}

/// The visible texts and straight segments of one space.
struct Space<'a, 's> {
    native_handles: &'s HashSet<u64>,
    title_inserts: &'s HashSet<u64>,
    texts: Vec<TextAnchor<'a>>,
    segs: Vec<Seg>,
}

impl<'a> Space<'a, '_> {
    fn add(&mut self, leaf: &VisitedLeaf<'a>) {
        let path = &leaf.key.instance_path;
        // A native table is already reported; its drawn block must not be read again as a grid.
        let native = path.iter().any(|(h, _, _)| self.native_handles.contains(h));
        if !leaf.style.visible || native {
            return;
        }
        let from_title_block = path.iter().any(|(h, _, _)| self.title_inserts.contains(h));
        let world = |p: &Point| leaf.xform.apply(*p);
        // A multileader and a tolerance are read as their text.
        match leaf.entity.kind.logical().unwrap_or(&leaf.entity.kind) {
            EntityKind::Text {
                pos,
                height,
                content,
                ..
            } => {
                let scale = leaf.xform.det().abs();
                let (height, content) = (height * scale.sqrt(), content.trim());
                if scale > 1e-12 && height > 0.0 && !content.is_empty() {
                    self.texts.push(TextAnchor {
                        pos: world(pos),
                        height,
                        content,
                    });
                }
            }
            EntityKind::Line { a, b } => {
                self.segs
                    .extend(Seg::new(world(a), world(b), from_title_block));
            }
            EntityKind::Polyline { verts, closed, .. } => {
                let ends = verts
                    .iter()
                    .skip(1)
                    .chain(verts.first().filter(|_| *closed));
                for ((a, bulge), (b, _)) in verts.iter().zip(ends) {
                    if *bulge == 0.0 {
                        self.segs
                            .extend(Seg::new(world(a), world(b), from_title_block));
                    }
                }
            }
            _ => {}
        }
    }

    /// The grid tables among what was added, leaving the space empty for the next one.
    fn take_grids(&mut self, layout: &str) -> Vec<ExtractedTable> {
        let (texts, mut segs) = (
            std::mem::take(&mut self.texts),
            std::mem::take(&mut self.segs),
        );
        if texts.len() < 2 {
            return Vec::new();
        }
        let text_height = median(texts.iter().map(|t| t.height));
        let tol = 0.30 * text_height;
        segs.retain(|s| {
            let len = s.hi - s.lo;
            len.is_finite() && len >= 0.20 * text_height
        });

        // Segments joined end to end or crossing, within `tol`, are one drawing.
        let boxes: Vec<Aabb> = segs.iter().map(Seg::bbox).collect();
        let bvh = FlatBvh::build(&boxes);
        let mut joined = Dsu::new(segs.len());
        for (i, seg) in segs.iter().enumerate() {
            bvh.query(boxes[i].expand(tol), 0.0, &mut |j| {
                let j = j as usize;
                if j > i && seg.distance(&segs[j]) <= tol {
                    joined.union(i, j);
                }
            });
        }
        let mut components: Vec<Vec<Seg>> = vec![Vec::new(); segs.len()];
        for (i, seg) in segs.iter().enumerate() {
            components[joined.find(i)].push(*seg);
        }

        let mut grids = Vec::new();
        for segs in components.iter().filter(|c| c.len() >= 6) {
            let bbox = segs.iter().fold(Aabb::EMPTY, |acc, s| acc.union(s.bbox()));
            let within = |t: &&TextAnchor| {
                (bbox.min_x..=bbox.max_x).contains(&t.pos.x)
                    && (bbox.min_y..=bbox.max_y).contains(&t.pos.y)
            };
            let texts: Vec<&TextAnchor> = texts.iter().filter(within).collect();
            if texts.len() < 2 || segs.iter().all(|s| s.from_title_block) {
                continue;
            }
            grids.extend(grid_table(layout, segs, &texts));
        }
        grids
    }
}

/// The table drawn by the connected segments `segs` around `texts`, or `None` when they are not a
/// closed grid of rectangular cells with text in enough of them.
fn grid_table(layout: &str, segs: &[Seg], texts: &[&TextAnchor]) -> Option<ExtractedTable> {
    let text_height = median(texts.iter().map(|t| t.height));
    let tol = 0.30 * text_height;
    let mut xl = levels(segs.iter().filter(|s| !s.horizontal).map(|s| s.at), tol);
    let mut yl = levels(segs.iter().filter(|s| s.horizontal).map(|s| s.at), tol);
    if xl.len() < 3 || yl.len() < 3 || (xl.len() - 1) * (yl.len() - 1) > MAX_CELLS {
        return None;
    }
    // The gap of a double border is not a row or a column.
    let xs: Vec<f64> = texts.iter().map(|t| t.pos.x).collect();
    let ys: Vec<f64> = texts.iter().map(|t| t.pos.y).collect();
    trim_border_strips(&mut xl, &xs, 1.5 * text_height);
    trim_border_strips(&mut yl, &ys, 1.5 * text_height);
    let (x0, x1, y0, y1) = (xl[0], xl[xl.len() - 1], yl[0], yl[yl.len() - 1]);

    let h_spans = level_spans(segs, true, &yl, tol);
    let v_spans = level_spans(segs, false, &xl, tol);
    let sides = [
        coverage(&h_spans[0], x0, x1),
        coverage(&h_spans[yl.len() - 1], x0, x1),
        coverage(&v_spans[0], y0, y1),
        coverage(&v_spans[xl.len() - 1], y0, y1),
    ];
    if sides.iter().any(|side| *side < MIN_PERIMETER) {
        return None;
    }

    // Bands between neighbouring levels are atomic cells, row 0 at the bottom. Two of them with
    // no wall between them are one merged cell.
    let (rows, cols) = (yl.len() - 1, xl.len() - 1);
    let mut cells = Dsu::new(rows * cols);
    let mut walls = Vec::new();
    for row in 0..rows {
        for col in 0..cols {
            let id = row * cols + col;
            let right = (col + 1 < cols)
                .then(|| (id + 1, coverage(&v_spans[col + 1], yl[row], yl[row + 1])));
            let above = (row + 1 < rows)
                .then(|| (id + cols, coverage(&h_spans[row + 1], xl[col], xl[col + 1])));
            for (neighbour, wall) in right.into_iter().chain(above) {
                if wall >= MIN_WALL {
                    walls.push((id, neighbour));
                } else {
                    cells.union(id, neighbour);
                }
            }
        }
    }
    if walls.iter().any(|(a, b)| cells.find(*a) == cells.find(*b)) {
        return None;
    }
    // Each merged cell: its bands as `(row0, row1, col0, col1)` and how many it holds.
    let mut merged: BTreeMap<usize, ([usize; 4], usize)> = BTreeMap::new();
    for id in 0..rows * cols {
        let (row, col) = (id / cols, id % cols);
        let (rect, count) = merged
            .entry(cells.find(id))
            .or_insert(([row, row, col, col], 0));
        *rect = [
            rect[0].min(row),
            rect[1].max(row),
            rect[2].min(col),
            rect[3].max(col),
        ];
        *count += 1;
    }
    let solid =
        |([r0, r1, c0, c1], count): &([usize; 4], usize)| *count == (r1 - r0 + 1) * (c1 - c0 + 1);
    if merged.len() < 4 || !merged.values().all(solid) {
        return None;
    }

    let band = |levels: &[f64], v: f64| {
        let above = levels.partition_point(|level| *level <= v);
        (1..levels.len()).contains(&above).then(|| above - 1)
    };
    let mut cell_texts: BTreeMap<usize, Vec<&TextAnchor>> = BTreeMap::new();
    for text in texts {
        if let (Some(row), Some(col)) = (band(&yl, text.pos.y), band(&xl, text.pos.x)) {
            cell_texts
                .entry(cells.find(row * cols + col))
                .or_default()
                .push(text);
        }
    }
    let filled = cell_texts.len();
    if filled < 2 || (filled as f64) < 0.15 * merged.len() as f64 {
        return None;
    }

    let mut out_cells = Vec::new();
    let mut merges = Vec::new();
    for (root, ([r0, r1, c0, c1], count)) in &merged {
        // Output rows run from the top.
        let (top_row, bottom_row) = (rows - 1 - r1, rows - 1 - r0);
        if *count > 1 {
            merges.push(TableMerge {
                top_row,
                left_col: *c0,
                bottom_row,
                right_col: *c1,
            });
        }
        if let Some(texts) = cell_texts.get_mut(root) {
            out_cells.push(TableCell {
                row: top_row,
                col: *c0,
                text: cell_text(texts, text_height),
            });
        }
    }
    out_cells.sort_by_key(|c| (c.row, c.col));
    merges.sort_by_key(|m| (m.top_row, m.left_col));
    Some(ExtractedTable {
        layout: SmolStr::new(layout),
        source: TableSource::Grid,
        handle: None,
        bbox: Aabb::new(x0, y0, x1, y1),
        rows,
        cols,
        cells: out_cells,
        merges,
    })
}

/// The text of one cell: lines from the top, the fragments of a line from the left.
fn cell_text(texts: &mut [&TextAnchor], text_height: f64) -> String {
    texts.sort_by(|a, b| b.pos.y.total_cmp(&a.pos.y));
    let mut lines: Vec<Vec<&TextAnchor>> = Vec::new();
    for text in texts.iter() {
        match lines.last_mut() {
            Some(line) if line[0].pos.y - text.pos.y <= 0.5 * text_height => line.push(text),
            _ => lines.push(vec![text]),
        }
    }
    let line_text = |line: &mut Vec<&TextAnchor>| {
        line.sort_by(|a, b| a.pos.x.total_cmp(&b.pos.x));
        let fragments: Vec<&str> = line.iter().map(|t| t.content).collect();
        fragments.join(" ")
    };
    let lines: Vec<String> = lines.iter_mut().map(line_text).collect();
    lines.join("\n")
}

fn median(values: impl Iterator<Item = f64>) -> f64 {
    let mut values: Vec<f64> = values.collect();
    values.sort_by(f64::total_cmp);
    values[values.len() / 2]
}

/// The distinct values of `coords`, ascending: values within `tol` of the first of a run are one
/// level at the middle of the run.
fn levels(coords: impl Iterator<Item = f64>, tol: f64) -> Vec<f64> {
    let mut coords: Vec<f64> = coords.collect();
    coords.sort_by(f64::total_cmp);
    let mut runs: Vec<(f64, f64)> = Vec::new();
    for v in coords {
        match runs.last_mut() {
            Some((first, last)) if v - *first <= tol => *last = v,
            _ => runs.push((v, v)),
        }
    }
    runs.into_iter()
        .map(|(first, last)| (first + last) / 2.0)
        .collect()
}

/// Drop the outermost levels while the strip they bound is at most `max_width` wide and holds
/// none of `anchors`, keeping three levels.
fn trim_border_strips(levels: &mut Vec<f64>, anchors: &[f64], max_width: f64) {
    let empty =
        |lo: f64, hi: f64| hi - lo <= max_width && !anchors.iter().any(|a| (lo..=hi).contains(a));
    while levels.len() > 3 && empty(levels[0], levels[1]) {
        levels.remove(0);
    }
    while levels.len() > 3 && empty(levels[levels.len() - 2], levels[levels.len() - 1]) {
        levels.pop();
    }
}

/// For each level, the sorted disjoint spans its segments cover.
fn level_spans(segs: &[Seg], horizontal: bool, levels: &[f64], tol: f64) -> Vec<Vec<(f64, f64)>> {
    let mut spans = vec![Vec::new(); levels.len()];
    for seg in segs.iter().filter(|s| s.horizontal == horizontal) {
        let above = levels.partition_point(|level| *level < seg.at);
        let near = [
            above.checked_sub(1),
            Some(above).filter(|i| *i < levels.len()),
        ];
        let near = near.into_iter().flatten();
        let nearest = near.min_by(|a, b| {
            (levels[*a] - seg.at)
                .abs()
                .total_cmp(&(levels[*b] - seg.at).abs())
        });
        // A segment of a trimmed border strip belongs to no level.
        if let Some(level) = nearest.filter(|i| (levels[*i] - seg.at).abs() <= tol) {
            spans[level].push((seg.lo, seg.hi));
        }
    }
    for level in &mut spans {
        level.sort_by(|a, b| a.0.total_cmp(&b.0));
        let mut disjoint: Vec<(f64, f64)> = Vec::new();
        for (lo, hi) in level.drain(..) {
            match disjoint.last_mut() {
                Some(last) if lo <= last.1 => last.1 = last.1.max(hi),
                _ => disjoint.push((lo, hi)),
            }
        }
        *level = disjoint;
    }
    spans
}

/// The share of `lo..hi` that the sorted disjoint `spans` cover.
fn coverage(spans: &[(f64, f64)], lo: f64, hi: f64) -> f64 {
    let first = spans.partition_point(|span| span.1 <= lo);
    let reaching = spans[first..].iter().take_while(|span| span.0 < hi);
    let covered: f64 = reaching.map(|span| span.1.min(hi) - span.0.max(lo)).sum();
    covered / (hi - lo)
}

/// Disjoint sets of `0..n`.
struct Dsu(Vec<u32>);

impl Dsu {
    fn new(n: usize) -> Self {
        Self((0..n as u32).collect())
    }

    fn find(&mut self, mut i: usize) -> usize {
        while self.0[i] as usize != i {
            self.0[i] = self.0[self.0[i] as usize];
            i = self.0[i] as usize;
        }
        i
    }

    fn union(&mut self, a: usize, b: usize) {
        let (a, b) = (self.find(a), self.find(b));
        self.0[a.max(b)] = a.min(b) as u32;
    }
}

/// Write one sheet per table. An existing `dst` is replaced only if it is a readable workbook.
#[cfg(not(target_arch = "wasm32"))]
pub fn write_tables_xlsx(report: &TableReport, dst: &Path) -> Result<()> {
    let (workbook, styling) = tables_workbook(report)?;
    if dst.exists() {
        XlsxWorkbook::open(dst).with_context(|| {
            format!(
                "not overwriting {}: it is not a readable .xlsx workbook",
                dst.display()
            )
        })?;
    } else if let Some(parent) = dst.parent() {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("cannot create directory {}", parent.display()))?;
    }
    workbook
        .apply_edits_save(dst, &styling, EditOptions::default())
        .with_context(|| format!("cannot save {}", dst.display()))?;
    Ok(())
}

/// [`write_tables_xlsx`] as the bytes of the workbook.
pub fn tables_xlsx_bytes(report: &TableReport) -> Result<Vec<u8>> {
    let (workbook, styling) = tables_workbook(report)?;
    let (bytes, _) = workbook.apply_edits_bytes(&styling, EditOptions::default())?;
    Ok(bytes)
}

/// The workbook with its sheets, merges, and values, and the styling edits that finish it.
fn tables_workbook(report: &TableReport) -> Result<(XlsxWorkbook, Vec<XlsxEdit>)> {
    if report.tables.is_empty() {
        bail!("no tables were detected in this drawing");
    }
    let coord = |row: usize, col: usize| CellCoord {
        row: row as u32 + 1,
        col: col as u32 + 1,
    };
    let (mut structure, mut values, mut styling) = (Vec::new(), Vec::new(), Vec::new());
    let mut used_names = HashSet::new();
    for (sheet_id, table) in (1..).zip(&report.tables) {
        let name = match table.title() {
            title if title.is_empty() => format!("Table_{sheet_id}"),
            title => title,
        };
        let name = sheet_name(&name, &mut used_names);
        structure.push(XlsxEdit::Sheet(if sheet_id == 1 {
            SheetEdit::Rename {
                sheet_id,
                new_name: name,
            }
        } else {
            SheetEdit::Add {
                name,
                after_sheet_id: None,
                sheet_id: Some(sheet_id),
            }
        }));
        structure.extend(table.merges.iter().map(|m| {
            XlsxEdit::Merge(MergeEdit::Merge {
                sheet_id,
                range: CellRange {
                    start: coord(m.top_row, m.left_col),
                    end: coord(m.bottom_row, m.right_col),
                },
                allow_data_loss: false,
            })
        }));
        // A cell that a merge covers shows nothing, so only its top-left cell is written.
        let covered = |c: &TableCell| {
            let holds = |m: &&TableMerge| {
                (m.top_row..=m.bottom_row).contains(&c.row)
                    && (m.left_col..=m.right_col).contains(&c.col)
            };
            let merge = table.merges.iter().find(holds);
            merge.is_some_and(|m| (m.top_row, m.left_col) != (c.row, c.col))
        };
        let written = || {
            table
                .cells
                .iter()
                .filter(|c| !c.text.is_empty() && !covered(c))
        };
        values.extend(written().map(|c| XlsxEdit::Set {
            sheet_id,
            coord: coord(c.row, c.col),
            value: EditValue::Text(c.text.clone()),
        }));
        push_styling(sheet_id, table, written(), &mut styling);
    }

    let opts = EditOptions::default();
    let mut workbook = XlsxWorkbook::create_blank()?;
    workbook.apply_in_memory(&structure, &CalcDiff::default(), opts)?;
    workbook.apply_in_memory(&values, &CalcDiff::default(), opts)?;
    Ok((workbook, styling))
}

fn push_styling<'a>(
    sheet_id: u32,
    table: &ExtractedTable,
    written: impl Iterator<Item = &'a TableCell>,
    edits: &mut Vec<XlsxEdit>,
) {
    let format = |last_row: usize, patch| XlsxEdit::Format {
        sheet_id,
        range: CellRange {
            start: CellCoord { row: 1, col: 1 },
            end: CellCoord {
                row: last_row as u32,
                col: table.cols as u32,
            },
        },
        patch,
    };
    let thin = || {
        PatchField::Set(BorderEdge {
            style: BorderLineStyle::Thin,
            color: None,
        })
    };
    let grid = StylePatch {
        border_outline: thin(),
        border_inner: thin(),
        vertical: PatchField::Set(VerticalAlign::Center),
        wrap_text: PatchField::Set(true),
        ..StylePatch::default()
    };
    let header = StylePatch {
        bold: PatchField::Set(true),
        fill_color: PatchField::Set(StyleColor::Rgb("FFDDEBF7".to_owned())),
        ..StylePatch::default()
    };
    edits.push(format(table.rows, grid));
    edits.push(format(1, header));

    // A column is as wide as its longest line, a CJK character counting as two; a cell merged
    // across columns does not widen any of them.
    let mut widths = vec![0usize; table.cols];
    let spans_columns = |c: &TableCell| {
        let at = |m: &&TableMerge| (m.top_row, m.left_col) == (c.row, c.col);
        table
            .merges
            .iter()
            .find(at)
            .is_some_and(|m| m.right_col > m.left_col)
    };
    for cell in written.filter(|c| c.col < table.cols && !spans_columns(c)) {
        let char_width = |c: char| if c.is_ascii() { 1 } else { 2 };
        let line_width = |line: &str| line.chars().map(char_width).sum::<usize>();
        let width = cell.text.lines().map(line_width).max().unwrap_or(0);
        widths[cell.col] = widths[cell.col].max(width);
    }
    for (col, width) in (1..).zip(widths) {
        edits.push(XlsxEdit::Columns(AxisEdit::Resize {
            sheet_id,
            start: col,
            end: col,
            size: (width + 2).clamp(8, 60) as f64,
        }));
    }
    edits.push(XlsxEdit::Freeze(PaneEdit::Freeze {
        sheet_id,
        rows: 1,
        cols: 0,
    }));
}

#[cfg(test)]
mod tests {
    use super::*;

    const CELL: f64 = 10.0;

    /// Every cell edge of an `n` x `n` grid of 10 x 10 cells, as its own segment.
    fn edges(n: usize) -> Vec<Seg> {
        let at = |i: usize| i as f64 * CELL;
        let mut segs = Vec::new();
        for level in 0..=n {
            for i in 0..n {
                let (a, b, c) = (at(level), at(i), at(i + 1));
                segs.extend(Seg::new(Point::new(b, a), Point::new(c, a), false));
                segs.extend(Seg::new(Point::new(a, b), Point::new(a, c), false));
            }
        }
        segs
    }

    /// `segs` without the edge that starts at `lo` on the level `at`.
    fn without(mut segs: Vec<Seg>, horizontal: bool, at: f64, lo: f64) -> Vec<Seg> {
        let before = segs.len();
        segs.retain(|s| (s.horizontal, s.at, s.lo) != (horizontal, at, lo));
        assert_eq!(segs.len(), before - 1);
        segs
    }

    /// The table of `segs` with a label of height 2 in the middle of each of `cells` (col, row from
    /// the bottom).
    fn table(segs: &[Seg], cells: &[(usize, usize)]) -> Option<ExtractedTable> {
        let texts: Vec<TextAnchor> = cells
            .iter()
            .map(|(col, row)| TextAnchor {
                pos: Point::new((*col as f64 + 0.5) * CELL, (*row as f64 + 0.5) * CELL),
                height: 2.0,
                content: "x",
            })
            .collect();
        grid_table("Model", segs, &texts.iter().collect::<Vec<_>>())
    }

    #[test]
    fn title_block_names_are_narrow() {
        for name in [
            "TITLE_BLOCK",
            "TITLE",
            "title-block",
            "표제란",
            "A1도곽",
            "A1-도곽-표제란",
        ] {
            assert!(is_table_title_block(name), "{name}");
        }
        for name in [
            "A1-TITLE",
            "TABLE_TITLE",
            "A1-창호일람표",
            "SCHEDULE-A3",
            "DOOR_SCHEDULE_SHEET",
        ] {
            assert!(!is_table_title_block(name), "{name}");
        }
    }

    #[test]
    fn segments_are_measured_exactly() {
        let seg = |x0, y0, x1, y1| Seg::new(Point::new(x0, y0), Point::new(x1, y1), false).unwrap();
        let base = seg(0.0, 0.0, 10.0, 0.0);
        // Collinear with a gap, parallel and overlapping, crossing, and past the end.
        assert_eq!(base.distance(&seg(11.5, 0.0, 20.0, 0.0)), 1.5);
        assert_eq!(base.distance(&seg(2.0, 1.5, 8.0, 1.5)), 1.5);
        assert_eq!(base.distance(&seg(5.0, -3.0, 5.0, 3.0)), 0.0);
        assert_eq!(base.distance(&seg(5.0, 0.5, 5.0, 3.0)), 0.5);
        assert_eq!(base.distance(&seg(13.0, 4.0, 13.0, 9.0)), 5.0);
        assert_eq!(seg(13.0, 4.0, 13.0, 9.0).distance(&base), 5.0);
        // Half a degree off an axis is still straight; a diagonal is not a grid line.
        assert!(Seg::new(Point::new(0.0, 0.0), Point::new(100.0, 0.8), false).is_some());
        assert!(Seg::new(Point::new(0.0, 0.0), Point::new(100.0, 1.0), false).is_none());
    }

    #[test]
    fn a_closed_grid_with_text_is_a_table() {
        let t = table(&edges(2), &[(0, 0), (1, 1)]).unwrap();
        assert_eq!((t.rows, t.cols, t.merges.len()), (2, 2, 0));
        assert_eq!(t.bbox, Aabb::new(0.0, 0.0, 20.0, 20.0));
        // Row 0 is the top row.
        let at: Vec<_> = t.cells.iter().map(|c| (c.row, c.col)).collect();
        assert_eq!(at, [(0, 1), (1, 0)]);

        // A side that is not drawn, and fewer than four cells.
        assert_eq!(
            table(&without(edges(2), false, 20.0, 0.0), &[(0, 0), (1, 1)]),
            None
        );
        assert_eq!(
            table(&without(edges(2), false, 10.0, 0.0), &[(0, 0), (1, 1)]),
            None
        );
        // Text in too few of the cells: 3 of 25, then 4 of 25.
        let some = [(0, 0), (1, 1), (2, 2), (3, 3)];
        assert_eq!(table(&edges(5), &some[..3]), None);
        assert_eq!(table(&edges(5), &some).map(|t| t.cells.len()), Some(4));
    }

    #[test]
    fn missing_walls_merge_cells_into_rectangles_only() {
        // The two lower left cells are one cell, two rows high.
        let merged = without(edges(3), true, 10.0, 0.0);
        let t = table(&merged, &[(0, 0), (2, 2)]).unwrap();
        let merge = TableMerge {
            top_row: 1,
            left_col: 0,
            bottom_row: 2,
            right_col: 0,
        };
        assert_eq!(
            (t.merges, t.cells[1].row, t.cells[1].col),
            (vec![merge], 1, 0)
        );

        // An L of three cells is not a cell.
        let l_shape = without(merged.clone(), false, 10.0, 0.0);
        assert_eq!(table(&l_shape, &[(0, 0), (2, 2)]), None);
        // Neither is a 2 x 2 block with a wall left standing inside it.
        let dangling = without(without(merged, false, 10.0, 10.0), true, 10.0, 10.0);
        assert_eq!(table(&dangling, &[(0, 0), (2, 2)]), None);
        let block = table(&without(dangling, false, 10.0, 0.0), &[(0, 0), (2, 2)]).unwrap();
        assert_eq!((block.merges[0].top_row, block.merges[0].right_col), (1, 1));
    }

    #[test]
    fn the_gap_of_a_double_border_is_no_band() {
        let seg = |x0, y0, x1, y1| Seg::new(Point::new(x0, y0), Point::new(x1, y1), false).unwrap();
        let mut segs = edges(2);
        let (lo, hi) = (-1.5, 21.5);
        segs.extend([
            seg(lo, lo, hi, lo),
            seg(lo, hi, hi, hi),
            seg(lo, lo, lo, hi),
            seg(hi, lo, hi, hi),
        ]);
        let t = table(&segs, &[(0, 0), (1, 1)]).unwrap();
        assert_eq!((t.rows, t.cols), (2, 2));
        assert_eq!(t.bbox, Aabb::new(0.0, 0.0, 20.0, 20.0));
    }

    #[test]
    fn a_native_table_is_reported_once_with_its_drawn_bounds() {
        use crate::model::{BlockDef, NativeTable, RawStyle, TextAlign};
        use crate::spatial::{Affine2d, index_drawing};

        // The anonymous block of a 2 x 2 table, drawn as lines and text, placed at (100, 50).
        let entity = |handle: usize, kind| CadEntity {
            handle: handle as u64,
            style: RawStyle::default(),
            visible: true,
            kind,
        };
        let line = |s: &Seg| match s.horizontal {
            true => (Point::new(s.lo, s.at), Point::new(s.hi, s.at)),
            false => (Point::new(s.at, s.lo), Point::new(s.at, s.hi)),
        };
        let lines = edges(2).into_iter().map(|s| line(&s));
        let mut drawn: Vec<EntityKind> = lines.map(|(a, b)| EntityKind::Line { a, b }).collect();
        drawn.extend([(2.0, 4.0), (12.0, 14.0)].map(|(x, y)| EntityKind::Text {
            pos: Point::new(x, y),
            height: 2.0,
            rotation: 0.0,
            align: TextAlign::default(),
            content: "x".into(),
            is_mtext: false,
            text_style: None,
        }));
        let mut drawing = Drawing::empty("table.dxf".into(), Unit::Millimeters, false);
        drawing.blocks.push(BlockDef {
            name: "*T1".into(),
            entities: (1..).zip(drawn).map(|(i, kind)| entity(i, kind)).collect(),
            ..BlockDef::default()
        });
        let placed = EntityKind::Insert {
            block_idx: 0,
            origin: Point::new(100.0, 50.0),
            sx: 1.0,
            sy: 1.0,
            rotation: 0.0,
            ocs: Affine2d::IDENTITY,
            cols: 1,
            rows: 1,
            col_spacing: 0.0,
            row_spacing: 0.0,
        };
        drawing.entities.push(entity(0x99, placed));
        let fallback = Aabb::new(300.0, 0.0, 320.0, 20.0);
        drawing.tables.push(NativeTable {
            layout: "Model".into(),
            handle: 0x99,
            bbox: fallback,
            rows: 2,
            cols: 2,
            cells: Vec::new(),
            merges: Vec::new(),
        });
        index_drawing(&mut drawing);

        // Its lines are not read a second time as a grid, and its bounds are those drawn.
        let [table] = &extract_tables(&drawing).tables[..] else {
            panic!("one table");
        };
        assert_eq!(
            (table.source, table.handle.as_deref()),
            (TableSource::Native, Some("99"))
        );
        assert_eq!(table.bbox, Aabb::new(100.0, 50.0, 120.0, 70.0));

        // A table with no block drawn for it keeps the bounds it was loaded with.
        drawing.tables[0].handle = 0x77;
        let tables = extract_tables(&drawing).tables;
        let found: Vec<_> = tables
            .iter()
            .map(|t| (t.source, t.bbox == fallback))
            .collect();
        assert_eq!(
            found,
            [(TableSource::Grid, false), (TableSource::Native, true)]
        );
    }

    #[test]
    fn sheet_names_drop_control_characters() {
        let mut used = HashSet::new();
        assert_eq!(sheet_name("배근표\n(1/2)\t*", &mut used), "배근표_(1_2)__");
        assert_eq!(
            sheet_name("배근표\r(1:2)\u{1}?", &mut used),
            "배근표_(1_2)___2"
        );
        let long = sheet_name(&"가\n".repeat(40), &mut used);
        assert_eq!(long.chars().count(), 31);
        assert!(!long.contains(|c: char| c < ' '));
    }
}

//! AutoCAD `.scr` batch script lexer and transactional executor over `EditSession`.
//!
//! TEXT takes position, height, rotation and the rest of the line. MTEXT takes
//! position, height, width and text. MVIEW takes a layout and two corners, or
//! a center, width and height. A blank line or a second space ends a selection.

use acadrust::EntityType;
use acadrust::entities::{MText, Point};
use acadrust::types::{Handle, Vector3};
use anyhow::{Result, anyhow, bail, ensure};
use serde::Serialize;

use crate::edit::{
    EditOp, EditSession, EditSummary, EntityGeom, entity_props, grips_for_entity, resolve_all,
};

#[derive(Debug, Clone, Default, Serialize)]
pub struct ScriptReport {
    pub lines_processed: usize,
    pub commands_run: usize,
    pub ops_applied: usize,
    pub created_handles: Vec<String>,
    pub modified_handles: Vec<String>,
    pub erased_handles: Vec<String>,
    pub warnings: Vec<String>,
}

type XY = [f64; 2];

fn number(s: &str) -> Result<f64> {
    s.parse()
        .ok()
        .filter(|n: &f64| n.is_finite())
        .ok_or_else(|| anyhow!("expected a number, got {s:?}"))
}

fn keyword(s: &str) -> String {
    s.trim_start_matches(['_', '-']).to_ascii_uppercase()
}

// Lex on demand so a text prompt can take the rest of a physical line verbatim.
#[derive(Clone)]
struct Input<'a> {
    lines: std::str::Lines<'a>,
    line: usize,
    rest: &'a str,
    last: Option<XY>,
}

impl<'a> Input<'a> {
    fn next(&mut self) -> Option<&'a str> {
        while self.rest.is_empty() || self.rest.starts_with(';') {
            let raw = self.lines.next()?;
            self.line += 1;
            self.rest = raw.trim_end();
            if self.rest.trim_start().starts_with(';') {
                self.rest = "";
                continue;
            }
            if self.rest.is_empty() {
                return Some("");
            }
        }
        let s = self.rest;
        let mut quoted = false;
        for (at, ch) in s.char_indices() {
            match ch {
                '"' => quoted = !quoted,
                ';' if !quoted => {
                    self.rest = "";
                    return Some(&s[..at]);
                }
                ' ' | '\t' if !quoted => {
                    self.rest = &s[at + 1..];
                    return Some(&s[..at]);
                }
                _ => {}
            }
        }
        self.rest = "";
        Some(s)
    }

    fn peek(&self) -> Option<&'a str> {
        self.clone().next()
    }

    fn eat(&mut self, options: &[&str]) -> bool {
        let mut look = self.clone();
        let Some(token) = look.next() else {
            return false;
        };
        let word = token.trim_start_matches(['_', '-']);
        if options
            .iter()
            .any(|opt| token.is_empty() == opt.is_empty() && word.eq_ignore_ascii_case(opt))
        {
            *self = look;
            return true;
        }
        false
    }

    fn word(&mut self) -> Result<&'a str> {
        let s = self
            .next()
            .ok_or_else(|| anyhow!("unexpected end of script"))?;
        let word = if let Some(q) = s.strip_prefix('"') {
            q.strip_suffix('"')
                .ok_or_else(|| anyhow!("unterminated quote"))?
        } else {
            s
        };
        ensure!(!word.is_empty(), "expected a value, got Enter");
        Ok(word)
    }

    fn body(&mut self) -> Result<String> {
        let s = if self.rest.is_empty() {
            let raw = self.lines.next().ok_or_else(|| anyhow!("expected text"))?;
            self.line += 1;
            raw
        } else {
            std::mem::take(&mut self.rest)
        };
        Ok(s.strip_prefix('"')
            .and_then(|q| q.strip_suffix('"'))
            .unwrap_or(s)
            .to_owned())
    }

    fn num(&mut self) -> Result<f64> {
        number(self.word()?)
    }

    fn optional_num(&mut self, default: f64) -> Result<f64> {
        if self.peek().is_some_and(|s| s.parse::<f64>().is_ok()) {
            self.num()
        } else {
            self.eat(&[""]);
            Ok(default)
        }
    }

    fn at_point(&self) -> bool {
        self.peek()
            .is_some_and(|s| !s.starts_with('"') && (s.contains(',') || s.starts_with('@')))
    }

    fn point(&mut self) -> Result<XY> {
        let s = self.word()?;
        let relative = s.strip_prefix('@');
        let [x, y] = if relative.is_some() {
            self.last
                .ok_or_else(|| anyhow!("relative coordinate needs a previous point"))?
        } else {
            [0., 0.]
        };
        let p = if let Some((r, deg)) = relative.and_then(|v| v.split_once('<')) {
            let (sin, cos) = number(deg)?.to_radians().sin_cos();
            let r = number(r)?;
            [x + r * cos, y + r * sin]
        } else {
            let mut coords = relative.unwrap_or(s).split(',');
            let dx = number(coords.next().unwrap())?;
            let dy = number(
                coords
                    .next()
                    .ok_or_else(|| anyhow!("expected x,y, got {s:?}"))?,
            )?;
            if let Some(z) = coords.next() {
                number(z)?;
            }
            ensure!(coords.next().is_none(), "expected x,y or x,y,z");
            [x + dx, y + dy]
        };
        ensure!(p.iter().all(|v| v.is_finite()), "coordinate out of range");
        self.last = Some(p);
        Ok(p)
    }

    fn path(&mut self) -> Result<(Vec<XY>, bool)> {
        let mut points = vec![self.point()?, self.point()?];
        while self.at_point() {
            points.push(self.point()?);
        }
        // C followed by a center starts a circle on the next command line.
        let mut look = self.clone();
        let close = look.eat(&["C", "CLOSE"]) && !look.at_point();
        if close {
            *self = look;
        }
        Ok((points, close))
    }
}

struct Script {
    stage: EditSession,
    report: ScriptReport,
    previous: Vec<String>,
}

/// Execute a command stream atomically. The report lists touches in execution order.
/// The optional edit describes the entire undo step, with handles deduplicated.
pub fn run_script(
    session: &mut EditSession,
    script_text: &str,
) -> Result<(ScriptReport, Option<EditSummary>)> {
    let mut script = Script {
        stage: EditSession::from_document(session.doc().clone()),
        report: ScriptReport::default(),
        previous: Vec::new(),
    };
    let mut input = Input {
        lines: script_text.trim_start_matches('\u{feff}').lines(),
        line: 0,
        rest: "",
        last: None,
    };
    while let Some(token) = input.next() {
        if token.is_empty() {
            continue;
        }
        let cmd = keyword(token);
        script
            .command(&cmd, &mut input)
            .map_err(|e| anyhow!("line {} ({cmd}): {e}", input.line))?;
        script.report.commands_run += 1;
    }
    let mut report = script.report;
    report.lines_processed = input.line;
    let edit = (report.ops_applied > 0).then(|| {
        // EditSummary always emits uppercase hex.
        let handles = |v: &[String]| {
            v.iter()
                .map(|s| Handle::new(u64::from_str_radix(s, 16).unwrap()))
                .collect()
        };
        session.commit_document(
            script.stage.doc().clone(),
            handles(&report.created_handles),
            handles(&report.modified_handles),
            handles(&report.erased_handles),
        )
    });
    Ok((report, edit))
}

impl Script {
    fn apply(&mut self, ops: &[EditOp]) -> Result<()> {
        let old_layer = match ops {
            [EditOp::UpsertLayer { name, .. }] => self.stage.doc().layers.get(name).cloned(),
            _ => None,
        };
        let e = self.stage.apply_batch(ops)?;
        if let Some(old) = old_layer
            && self.stage.doc().layers.get(&old.name) == Some(&old)
        {
            return Ok(());
        }
        if let Some(audit) = e.audit {
            for issue in audit.issues {
                if !issue.fixed {
                    self.report.warnings.push(issue.detail);
                }
            }
            if audit.fixed == 0 {
                return Ok(());
            }
        }
        if e.purge
            .is_some_and(|p| p.blocks.is_empty() && p.layers.is_empty() && p.linetypes.is_empty())
        {
            return Ok(());
        }
        self.report.ops_applied += ops.len();
        self.report.created_handles.extend(e.created_handles);
        self.report.modified_handles.extend(e.modified_handles);
        self.report.erased_handles.extend(e.removed_handles);
        Ok(())
    }

    fn add(&mut self, mut entity: EntityType, layer: String) -> Result<()> {
        let mut doc = self.stage.doc().clone();
        entity.common_mut().layer = layer;
        let h = doc.add_entity(entity)?;
        self.stage = EditSession::from_document(doc);
        self.report.created_handles.push(format!("{h:X}"));
        self.report.ops_applied += 1;
        Ok(())
    }

    fn selection(&mut self, i: &mut Input, single: bool) -> Result<Vec<String>> {
        let doc = self.stage.doc();
        let model = || {
            doc.model_space_entities()
                .map(|e| format!("{:X}", e.common().handle))
        };
        let mut handles = Vec::new();
        while i.peek().is_some_and(|s| !s.is_empty()) {
            let word = i.word()?;
            match keyword(word).as_str() {
                "L" | "LAST" => {
                    handles.push(model().last().ok_or_else(|| anyhow!("no last entity"))?)
                }
                "ALL" => handles.extend(model()),
                "P" | "PREVIOUS" => {
                    ensure!(!self.previous.is_empty(), "no previous selection");
                    handles.extend_from_slice(&self.previous);
                }
                _ => {
                    ensure!(
                        u64::from_str_radix(word, 16).is_ok(),
                        "expected a handle or Enter, got {word:?}"
                    );
                    handles.push(word.to_owned());
                }
            }
            if single {
                break;
            }
        }
        ensure!(!handles.is_empty(), "empty selection");
        let handles: Vec<_> = resolve_all(doc, &handles)?
            .iter()
            .map(|h| format!("{h:X}"))
            .collect();
        i.eat(&[""]);
        self.previous.clone_from(&handles);
        Ok(handles)
    }

    fn target(&mut self, i: &mut Input) -> Result<String> {
        let mut handles = self.selection(i, true)?;
        ensure!(handles.len() == 1, "select one entity");
        Ok(handles.remove(0))
    }

    fn corner(&mut self, i: &mut Input, fillet: bool) -> Result<EditOp> {
        let (dist1, dist2) = if fillet && i.eat(&["R", "RADIUS"]) {
            (i.num()?, 0.)
        } else if !fillet && i.eat(&["D", "DISTANCE"]) {
            (i.num()?, i.num()?)
        } else {
            (0., 0.)
        };
        let mut pair = self.selection(i, true)?;
        let pick = if i.at_point() { Some(i.point()?) } else { None };
        if pair.len() == 1 {
            pair.push(self.target(i)?);
        }
        let [first, second] = pair
            .try_into()
            .map_err(|_| anyhow!("select two entities"))?;
        self.previous = vec![first.clone(), second.clone()];
        let mut location = |h: &str| -> Result<XY> {
            if i.at_point() {
                return i.point();
            }
            let grips = grips_for_entity(self.stage.doc(), h)?;
            let g = grips
                .last()
                .ok_or_else(|| anyhow!("expected a pick point on {h}"))?;
            Ok([g.x, g.y])
        };
        let pick1 = match pick {
            Some(p) => p,
            None => location(&first)?,
        };
        let pick2 = location(&second)?;
        Ok(if fillet {
            EditOp::Fillet {
                first,
                second,
                radius: dist1,
                pick1,
                pick2,
            }
        } else {
            EditOp::Chamfer {
                first,
                second,
                dist1,
                dist2,
                pick1,
                pick2,
            }
        })
    }

    fn layer(&mut self, i: &mut Input) -> Result<()> {
        loop {
            let opt = keyword(i.word()?);
            let mut color = None;
            let mut linetype = None;
            let mut lineweight = None;
            let mut on = None;
            let mut frozen = None;
            match opt.as_str() {
                "N" | "M" | "S" => {}
                "C" => {
                    let value = i.word()?;
                    color = Some(if value.parse::<u16>().is_ok() {
                        format!("aci:{value}")
                    } else {
                        value.into()
                    });
                }
                "L" => linetype = Some(i.word()?.into()),
                "LW" => lineweight = Some(i.word()?.into()),
                "ON" | "OFF" => on = Some(opt == "ON"),
                "F" | "T" => frozen = Some(opt == "F"),
                _ => bail!("unknown layer option {opt}"),
            }
            let name = i.word()?.to_owned();
            let exists = self.stage.doc().layers.get(&name).is_some();
            ensure!(opt != "S" || exists, "unknown layer {name}");
            if !exists || !matches!(opt.as_str(), "N" | "M" | "S") {
                self.apply(&[EditOp::UpsertLayer {
                    name: name.clone(),
                    color,
                    lineweight,
                    linetype,
                    on,
                    frozen,
                }])?;
            }
            if matches!(opt.as_str(), "M" | "S")
                && !self
                    .stage
                    .doc()
                    .header
                    .current_layer_name
                    .eq_ignore_ascii_case(&name)
            {
                let mut doc = self.stage.doc().clone();
                let entry = doc.layers.get(&name).unwrap();
                doc.header.current_layer_name.clone_from(&entry.name);
                doc.header.current_layer_handle = entry.handle;
                self.stage = EditSession::from_document(doc);
                if exists {
                    self.report.ops_applied += 1;
                }
            }
            let mut look = i.clone();
            if !look.eat(&["N", "M", "S", "C", "L", "LW", "ON", "OFF", "F", "T"]) || look.at_point()
            {
                return Ok(());
            }
        }
    }

    fn command(&mut self, cmd: &str, i: &mut Input) -> Result<()> {
        use EditOp::*;
        let doc = self.stage.doc();
        let layer = if doc.header.current_layer_name.is_empty() {
            doc.layers
                .iter()
                .find(|l| l.handle == doc.header.current_layer_handle)
                .map_or_else(|| "0".into(), |l| l.name.clone())
        } else {
            doc.header.current_layer_name.clone()
        };
        let op = match cmd {
            "REVCLOUD" => {
                let (points, _) = i.path()?;
                EditOp::revcloud(layer, points)
            }
            "LINE" | "L" | "PLINE" | "PL" => {
                let (mut points, closed) = i.path()?;
                if matches!(cmd, "PLINE" | "PL") {
                    AddPolyline {
                        layer,
                        points,
                        closed,
                    }
                } else {
                    if closed {
                        points.push(points[0]);
                    }
                    let ops: Vec<_> = points
                        .windows(2)
                        .map(|pair| {
                            let [x1, y1] = pair[0];
                            let [x2, y2] = pair[1];
                            AddLine {
                                layer: layer.clone(),
                                x1,
                                y1,
                                x2,
                                y2,
                            }
                        })
                        .collect();
                    return self.apply(&ops);
                }
            }
            "RECTANG" | "REC" => {
                let [x, y] = i.point()?;
                let [x2, y2] = i.point()?;
                AddRect {
                    layer,
                    x,
                    y,
                    w: x2 - x,
                    h: y2 - y,
                }
            }
            "CIRCLE" | "C" => {
                let [cx, cy] = i.point()?;
                let diameter = i.eat(&["D", "DIAMETER"]);
                if !diameter {
                    i.eat(&["R", "RADIUS"]);
                }
                let r = i.num()? / if diameter { 2. } else { 1. };
                ensure!(r > 0., "expected positive radius");
                AddCircle { layer, cx, cy, r }
            }
            "ARC" | "A" => arc(i, layer)?,
            "POINT" | "PO" => {
                let [x, y] = i.point()?;
                return self.add(EntityType::Point(Point::from_coords(x, y, 0.)), layer);
            }
            "TEXT" | "DT" | "MTEXT" | "MT" => {
                let [x, y] = i.point()?;
                let multi = matches!(cmd, "MTEXT" | "MT");
                if multi {
                    i.eat(&["H", "HEIGHT"]);
                }
                let height = i.num()?;
                ensure!(height > 0., "expected positive text height");
                if multi {
                    i.eat(&["W", "WIDTH"]);
                    let width = i.num()?;
                    ensure!(width >= 0., "expected nonnegative text width");
                    let text = MText::with_value(i.body()?, Vector3::new(x, y, 0.))
                        .with_height(height)
                        .with_width(width);
                    return self.add(EntityType::MText(Box::new(text)), layer);
                }
                AddText {
                    layer,
                    x,
                    y,
                    height,
                    rotation_deg: i.num()?,
                    text: i.body()?,
                }
            }
            "HATCH" | "H" => {
                i.eat(&["P", "PROPERTIES"]);
                let solid = i.at_point()
                    || i.eat(&["SOLID"])
                    || i.peek().is_some_and(|s| {
                        matches!(keyword(s).as_str(), "S" | "SELECT" | "L" | "LAST")
                    });
                let pattern = if solid { None } else { Some(i.word()?.into()) };
                let (scale, angle_deg) =
                    if !solid && i.peek().is_some_and(|s| s.parse::<f64>().is_ok()) {
                        (Some(i.num()?), Some(i.optional_num(0.)?))
                    } else {
                        (None, None)
                    };
                let boundary = if !i.at_point() {
                    i.eat(&["S", "SELECT"]);
                    let handle = self.target(i)?;
                    grips_for_entity(self.stage.doc(), &handle)?
                        .into_iter()
                        .filter(|g| g.kind == "vertex")
                        .map(|g| [g.x, g.y])
                        .collect()
                } else {
                    i.path()?.0
                };
                AddHatch {
                    layer,
                    boundary,
                    solid,
                    pattern,
                    scale,
                    angle_deg,
                    color: None,
                }
            }
            "DIMLINEAR" | "DLI" | "DIMALIGNED" | "DAL" => {
                let (p1, p2, line_pos) = (i.point()?, i.point()?, i.point()?);
                if matches!(cmd, "DLI" | "DIMLINEAR") {
                    let beyond = |n: usize| {
                        (line_pos[n] - p1[n].max(p2[n]))
                            .max(p1[n].min(p2[n]) - line_pos[n])
                            .max(0.)
                    };
                    let angle_deg = if beyond(0) > beyond(1) { 90. } else { 0. };
                    AddDimLinear {
                        layer,
                        p1,
                        p2,
                        line_pos,
                        angle_deg,
                        text_override: None,
                        text_height: None,
                    }
                } else {
                    AddDimAligned {
                        layer,
                        p1,
                        p2,
                        line_pos,
                        text_override: None,
                        text_height: None,
                    }
                }
            }
            "DIMANGULAR" | "DAN" => AddDimAngular {
                layer,
                vertex: i.point()?,
                p1: i.point()?,
                p2: i.point()?,
                arc_point: i.point()?,
                text_override: None,
                text_height: None,
            },
            "DIMRADIUS" | "DRA" | "DIMDIAMETER" | "DDI" => {
                let radius = matches!(cmd, "DIMRADIUS" | "DRA");
                let (p1, p2) = if i.at_point() {
                    (i.point()?, i.point()?)
                } else {
                    let h = self.target(i)?;
                    let Some(EntityGeom::Circle { cx, cy, r } | EntityGeom::Arc { cx, cy, r, .. }) =
                        entity_props(self.stage.doc(), &h)?.geom
                    else {
                        bail!("expected a circle or arc")
                    };
                    let [x, y] = if i.at_point() {
                        i.point()?
                    } else {
                        [cx + r, cy]
                    };
                    let angle = (y - cy).atan2(x - cx);
                    let (dx, dy) = (r * angle.cos(), r * angle.sin());
                    (
                        if radius { [cx, cy] } else { [cx - dx, cy - dy] },
                        [cx + dx, cy + dy],
                    )
                };
                if radius {
                    AddDimRadius {
                        layer,
                        center: p1,
                        chord_point: p2,
                        text_override: None,
                        text_height: None,
                    }
                } else {
                    AddDimDiameter {
                        layer,
                        p1,
                        p2,
                        text_override: None,
                        text_height: None,
                    }
                }
            }
            "MOVE" | "M" | "COPY" | "CO" | "CP" => {
                let handles = self.selection(i, false)?;
                let [x, y] = i.point()?;
                let [x2, y2] = i.point()?;
                let (dx, dy) = (x2 - x, y2 - y);
                if matches!(cmd, "MOVE" | "M") {
                    if dx == 0. && dy == 0. {
                        return Ok(());
                    }
                    Move { handles, dx, dy }
                } else {
                    Copy { handles, dx, dy }
                }
            }
            "ROTATE" | "RO" | "SCALE" | "SC" => {
                let handles = self.selection(i, false)?;
                let [cx, cy] = i.point()?;
                if matches!(cmd, "ROTATE" | "RO") {
                    let angle_deg = i.num()?;
                    if angle_deg % 360. == 0. {
                        return Ok(());
                    }
                    Rotate {
                        handles,
                        cx,
                        cy,
                        angle_deg,
                    }
                } else {
                    let factor = i.num()?;
                    ensure!(factor > 0., "expected positive scale factor");
                    if factor == 1. {
                        return Ok(());
                    }
                    Scale {
                        handles,
                        cx,
                        cy,
                        factor,
                    }
                }
            }
            "MIRROR" | "MI" => {
                let handles = self.selection(i, false)?;
                let [x1, y1] = i.point()?;
                let [x2, y2] = i.point()?;
                ensure!([x1, y1] != [x2, y2], "expected two distinct axis points");
                let keep_source = !i.eat(&["Y", "YES"]);
                if keep_source {
                    i.eat(&["N", "NO"]);
                }
                Mirror {
                    handles,
                    x1,
                    y1,
                    x2,
                    y2,
                    keep_source,
                }
            }
            "ERASE" | "E" => Erase {
                handles: self.selection(i, false)?,
            },
            "OFFSET" | "O" => Offset {
                distance: i.num()?,
                handle: self.target(i)?,
                side_point: i.point()?,
            },
            "FILLET" | "F" => self.corner(i, true)?,
            "CHAMFER" | "CHA" => self.corner(i, false)?,
            "EXPLODE" | "X" => Explode {
                handles: self.selection(i, false)?,
            },
            "JOIN" | "J" => Join {
                handles: self.selection(i, false)?,
                tol: 1e-6,
            },
            "ALIGN" | "AL" => {
                let handles = self.selection(i, false)?;
                let (src1, dst1, src2, dst2) = (i.point()?, i.point()?, i.point()?, i.point()?);
                i.eat(&[""]);
                let scale_to_fit = i.eat(&["Y", "YES"]);
                if !scale_to_fit {
                    i.eat(&["N", "NO"]);
                }
                Align {
                    handles,
                    src1,
                    dst1,
                    src2,
                    dst2,
                    scale_to_fit,
                }
            }
            "LAYER" | "LA" => return self.layer(i),
            "BLOCK" | "B" => CreateBlock {
                name: i.word()?.into(),
                base_point: i.point()?,
                handles: self.selection(i, false)?,
                attdefs: vec![],
                keep_source: false,
            },
            "INSERT" | "I" => {
                let name = i.word()?.into();
                let pos = i.point()?;
                let scale_x = i.optional_num(1.)?;
                let scale_y = i.optional_num(scale_x)?;
                let rotation_deg = i.optional_num(0.)?;
                ensure!(
                    scale_x != 0. && scale_y != 0.,
                    "expected nonzero block scales"
                );
                InsertBlock {
                    name,
                    layer,
                    pos,
                    scale_x,
                    scale_y,
                    rotation_deg,
                    attr_values: vec![],
                }
            }
            "LAYOUT" => match keyword(i.word()?).as_str() {
                "N" | "NEW" => AddLayout {
                    name: i.word()?.into(),
                    paper_mm: None,
                    plot_style_sheet: None,
                },
                "C" | "COPY" => CopyLayout {
                    source: i.word()?.into(),
                    new_name: i.word()?.into(),
                },
                "R" | "RENAME" => RenameLayout {
                    old_name: i.word()?.into(),
                    new_name: i.word()?.into(),
                },
                "D" | "DELETE" => DeleteLayout {
                    name: i.word()?.into(),
                },
                other => bail!("unknown layout option {other}"),
            },
            "MVIEW" | "MV" => {
                let layout = if i.at_point() {
                    "Layout1".into()
                } else {
                    i.word()?.into()
                };
                let [x, y] = i.point()?;
                let (center, width, height) = if i.at_point() {
                    let [a, b] = i.point()?;
                    ([(x + a) / 2., (y + b) / 2.], (a - x).abs(), (b - y).abs())
                } else {
                    ([x, y], i.num()?, i.num()?)
                };
                let view_center = if i.at_point() { i.point()? } else { center };
                AddViewport {
                    layout,
                    layer,
                    center,
                    width,
                    height,
                    view_center,
                    scale: Some(i.optional_num(1.)?),
                    view_height: None,
                    twist_deg: 0.,
                    locked: false,
                    frozen_layers: vec![],
                    clip_polygon: None,
                    clip_circle: None,
                }
            }
            "PURGE" | "PU" => {
                if i.eat(&["A", "ALL"]) {
                    i.eat(&["*"]);
                    i.eat(&["N", "NO", "Y", "YES"]);
                }
                Purge {}
            }
            "AUDIT" => match keyword(i.word()?).as_str() {
                "Y" | "YES" => Audit { fix: true },
                "N" | "NO" => Audit { fix: false },
                _ => bail!("expected Y or N"),
            },
            "ZOOM" | "Z" => {
                match keyword(i.word()?).as_str() {
                    "W" | "WINDOW" => {
                        i.point()?;
                        i.point()?;
                    }
                    "E" | "EXTENTS" | "A" | "ALL" => {}
                    _ => bail!("expected E, A or W"),
                }
                return Ok(());
            }
            "REGEN" | "RE" => return Ok(()),
            "FILEDIA" | "CMDECHO" | "OSMODE" | "ORTHOMODE" => {
                i.num()?;
                return Ok(());
            }
            "UNITS" => {
                while i.peek().is_some_and(|s| {
                    s.parse::<f64>().is_ok() || matches!(keyword(s).as_str(), "Y" | "N" | "")
                }) {
                    i.next();
                }
                return Ok(());
            }
            "LIMITS" => {
                if !i.eat(&["ON", "OFF"]) {
                    if !i.eat(&[""]) {
                        i.point()?;
                    }
                    i.point()?;
                }
                return Ok(());
            }
            "QSAVE" | "SAVE" => {
                self.report.warnings.push(format!(
                    "line {}: {cmd} ignored, save the drawing after running the script",
                    i.line
                ));
                return Ok(());
            }
            _ => bail!("unsupported command"),
        };
        self.apply(&[op])
    }
}

fn arc(i: &mut Input, layer: String) -> Result<EditOp> {
    let center = i.eat(&["C", "CENTER"]);
    let (a, b, c) = (i.point()?, i.point()?, i.point()?);
    let ([cx, cy], start, end) = if center {
        (a, b, c)
    } else {
        // Circumcenter in local coordinates. DXF arcs always run counterclockwise.
        let (u, v) = (b[0] - a[0], b[1] - a[1]);
        let (x, y) = (c[0] - a[0], c[1] - a[1]);
        let det = 2. * (u * y - v * x);
        ensure!(det != 0., "expected three non-collinear points");
        let (p, q) = (u * u + v * v, x * x + y * y);
        let center = [a[0] + (p * y - q * v) / det, a[1] + (q * u - p * x) / det];
        if det > 0. {
            (center, a, c)
        } else {
            (center, c, a)
        }
    };
    let angle = |[x, y]: XY| (y - cy).atan2(x - cx).to_degrees();
    let r = (start[0] - cx).hypot(start[1] - cy);
    ensure!(
        r.is_finite() && r > 0. && end != [cx, cy],
        "invalid arc radius"
    );
    Ok(EditOp::AddArc {
        layer,
        cx,
        cy,
        r,
        start_deg: angle(start),
        end_deg: angle(end),
    })
}

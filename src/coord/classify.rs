//! Effective-layer suggestions and model-space collection in base drawing units.
use super::types::{LayerRole::*, *};
use crate::{
    clip_poly::point_in_polygon,
    edit, geom,
    model::{CadEntity, Drawing, EffectiveStyle, EntityKind, Unit},
    render::flatten_curve,
    spatial::{self, Aabb, Affine2d, InsertGrid},
};
use std::collections::{BTreeMap, BTreeSet};

// Alternatives are separated by spaces. A '+' requires all tokens in any order.
pub(super) fn classify(layer: &str) -> LayerRole {
    let upper = layer.to_ascii_uppercase();
    let tokens: Vec<_> = upper.split(['-', '_', '/', '.', ' ', '(', ')']).collect();
    for (role, patterns) in [
        (
            Ignore,
            "DIM ANNO TEXT TITLE BORDER DEFPOINTS FURN EQUIP 문자 치수",
        ),
        (Grid, "GRID AXIS 중심선"),
        (Foundation, "FOUNDATION FOOT FOOTING 기초"),
        (GasMeter, "GAS+METER 가스계량기"),
        (GasJoint, "GAS+JOINT GAS+FITTING 가스이음부 가스관이음부"),
        (GasPipe, "GAS 가스배관 가스관"),
        (
            Insul,
            "INSUL INSU INSULATION THERM 단열 단열재 보온단열 결로방지재",
        ),
        (FireZone, "F+ZONE FIRE+ZONE 방화구획 방화구획선"),
        (FireWall, "FIRE+WALL FIREWALL 방화벽"),
        (FireShutter, "FIRE+SHUTTER F+SHUTTER 방화셔터 자동방화셔터"),
        (
            FirePipe,
            "SPKL SPRK SPRINKLER F+PIPE FIRE+PIPE 소화배관 스프링클러",
        ),
        (FireDuct, "F+DUCT FIRE+DUCT 제연덕트"),
        (ElecConduit, "E+FIRE"),
        (Column, "COL COLUMN 기둥"),
        (Beam, "BEAM GIRDER 큰보 작은보 보"),
        (StructWall, "WALL+RC S+WALL SHEAR+WALL 옹벽 내력벽 구조벽"),
        (Slab, "SLAB 슬래브"),
        (
            ElecRoom,
            "ELEC+ROOM E+ROOM 전기실 발전기실 발전설비실 중앙감시실",
        ),
        (ElecShaft, "EPS TPS ELEC+SHAFT"),
        (EscapeStair, "피난계단 특별피난계단 ESCAPE+STAIR"),
        (
            EmergencyElevator,
            "EMERGENCY+ELEVATOR 비상용승강기 비상용+승강기",
        ),
        (
            CombustibleStorage,
            "COMBUSTIBLE+STORAGE FLAMMABLE+STORAGE 가연물보관소 인화물보관소",
        ),
        (Shaft, "AD PD PS SHAFT CORE 샤프트"),
        (ElecMeterSwitchgear, "WH+METER SWITCHGEAR 전력량계 개폐기"),
        (ElecPanel, "PANEL 분전반 배전반"),
        (ElecTray, "TRAY BUSDUCT BUS+DUCT 케이블트레이 버스덕트"),
        (ElecSwitch, "SW SWITCH 점멸기 스위치"),
        (ElecOutlet, "OUTLET SOCKET RECEPTACLE 콘센트 접속기"),
        (
            EvCharger,
            "EV+CHARGER EV+CHARGE 전기차충전기 전기차충전장치",
        ),
        (ElecConduit, "CONDUIT WIRE WIRING CABLE 전선관 배선"),
        (MechDuct, "DUCT 덕트 공조덕트"),
        (
            WetPipe,
            "WET WATER DRAIN CW HW SAN P+PIPE 급수 배수 오수 위생 급수관 배수관 급수배관 배수배관 오수관 위생배관",
        ),
        (MechPipe, "PIPE PIPING 배관 기계배관"),
        (Riser, "RISER 입상관"),
        (RoomBoundary, "ROOM 실경계 실구획"),
        (FloorBoundary, "FLOOR 층경계 층외곽선"),
        (
            HydrantExcluded,
            "HYDRANT+EXCLUDED HYDRANT+EXCLUDE 소화전제외",
        ),
        (Hydrant, "HYDRANT 소화전 옥내소화전"),
        (ArchDoor, "DOOR 방화문 출입문 문"),
        (ArchWindow, "WINDOW WIN 창호 창"),
        (ArchWall, "WALL 벽 벽체 외벽"),
    ] {
        if patterns
            .split_whitespace()
            .any(|p| p.split('+').all(|t| tokens.contains(&t)))
        {
            return role;
        }
    }
    Unclassified
}

pub fn suggest_layer_map(drawing: &Drawing) -> Vec<LayerSuggestion> {
    let mut counts = BTreeMap::<String, (usize, usize)>::new();
    for layer in drawing.layers.keys() {
        counts.entry(layer.to_string()).or_default();
    }
    spatial::walk_all_inserts(drawing, &mut |_, style, count| {
        if style.visible {
            counts.entry(style.layer.to_string()).or_default().0 += count;
        }
    });
    spatial::walk_all_leaves(drawing, &mut |leaf| {
        if leaf.style.visible {
            let counts = counts.entry(leaf.style.layer.to_string()).or_default();
            counts.0 += 1;
            counts.1 += usize::from(matches!(leaf.entity.kind, EntityKind::Hatch { .. }));
        }
    });
    counts
        .into_iter()
        .map(|(layer, (entity_count, hatch_count))| LayerSuggestion {
            suggested_role: classify(&layer),
            layer,
            entity_count,
            hatch_count,
        })
        .collect()
}

fn point_role(role: LayerRole) -> bool {
    matches!(
        role,
        ElecSwitch
            | ElecOutlet
            | ElecMeterSwitchgear
            | ElecPanel
            | GasMeter
            | GasJoint
            | Hydrant
            | EvCharger
            | Riser
    )
}

struct Blocks<'a> {
    drawing: &'a Drawing,
    sheet: &'a mut CollectedSheet,
    roles: &'a BTreeMap<String, LayerRole>,
    path: Vec<(u64, u16, u16)>,
    stack: Vec<u32>,
}

impl Blocks<'_> {
    fn visit(&mut self, entities: &[CadEntity], parent: Option<&EffectiveStyle>, world: Affine2d) {
        for e in entities.iter().filter(|e| e.visible) {
            let Some(grid) = InsertGrid::new(&e.kind, &self.drawing.blocks, world) else {
                continue;
            };
            let style = spatial::resolve_effective_style(self.drawing, &e.style, parent);
            if !style.visible || self.stack.contains(&grid.block_idx) {
                continue;
            }
            let block = &self.drawing.blocks[grid.block_idx as usize];
            let layer = style.layer.to_string();
            let role = self.roles.get(&layer).copied().unwrap_or(Unclassified);
            self.stack.push(grid.block_idx);
            for row in 0..grid.rows.max(1) {
                for col in 0..grid.cols.max(1) {
                    self.path.push((e.handle, col, row));
                    let x = grid.cell_xform(col, row);
                    let anchor = x.apply(block.base_point);
                    let bbox = block
                        .local_bbox
                        .map_or(Aabb::from_point(anchor), |b| x.apply_aabb(b));
                    self.sheet.blocks.push(CollectedBlock {
                        source: self.sheet.source,
                        handle: format!("{:X}", e.handle),
                        instance_path: self.path.clone(),
                        layer: layer.clone(),
                        role,
                        block_name: block.name.to_string(),
                        anchor,
                        bbox,
                    });
                    self.visit(&block.entities, Some(&style), x);
                    self.path.pop();
                }
            }
            self.stack.pop();
        }
    }
}

pub fn collect_sheet(
    drawing: &Drawing,
    file: &str,
    source: CoordSource,
    scale_to_base: f64,
    overrides: &[LayerOverride],
    use_suggested_defaults: bool,
) -> CollectedSheet {
    let mut sheet = CollectedSheet::new(source, file, drawing.unit);
    let scale = Affine2d {
        a: scale_to_base,
        d: scale_to_base,
        ..Affine2d::IDENTITY
    };
    let flatness = 5.0 * Unit::Millimeters.scale_to(drawing.unit) * scale_to_base;
    let mut roles = BTreeMap::new();
    for s in suggest_layer_map(drawing) {
        let role = overrides.iter().find(|o| o.layer == s.layer).map_or(
            if use_suggested_defaults {
                s.suggested_role
            } else {
                Unclassified
            },
            |o| o.role,
        );
        if role == Unclassified {
            sheet.unclassified_layers.push(s.layer.clone());
            sheet.unclassified_entities += s.entity_count;
        } else if role != Ignore {
            sheet.mapped_layers += 1;
        }
        roles.insert(s.layer, role);
    }
    Blocks {
        drawing,
        sheet: &mut sheet,
        roles: &roles,
        path: vec![],
        stack: vec![],
    }
    .visit(&drawing.entities, None, scale);
    let mut anchors = BTreeSet::new();
    for b in &sheet.blocks {
        if point_role(b.role)
            && !(1..b.instance_path.len())
                .any(|n| anchors.contains(&(b.role, &b.instance_path[..n])))
        {
            anchors.insert((b.role, &b.instance_path[..]));
            let entity = CoordEntityRef {
                source,
                handle: format!("{:X}", b.instance_path[0].0),
                leaf_handle: b.handle.clone(),
                instance_path: b.instance_path.clone(),
                layer: b.layer.clone(),
                role: b.role,
            };
            sheet.shapes.push(CollectedShape {
                entity,
                bbox: b.bbox,
                points: vec![b.anchor],
                holes: vec![],
                closed: false,
                from_hatch: false,
                is_circle: false,
                is_block_anchor: true,
            });
        }
    }
    spatial::walk_all_leaves(drawing, &mut |leaf| {
        if !leaf.style.visible {
            return;
        }
        let layer = leaf.style.layer.to_string();
        let role = roles[&layer];
        let handle = format!("{:X}", edit::edit_pick_handle(&leaf));
        let leaf_handle = format!("{:X}", leaf.key.handle);
        let instance_path = leaf.key.instance_path;
        let bbox = scale.apply_aabb(leaf.world_bbox);
        let x = leaf.xform.then(scale);
        let kind = &leaf.entity.kind;
        if let EntityKind::Text { pos, content, .. } = kind {
            sheet.texts.push(CollectedText {
                source,
                handle,
                leaf_handle,
                instance_path,
                layer,
                content: content.to_string(),
                pos: x.apply(*pos),
                bbox,
            });
            return;
        }
        let entity = CoordEntityRef {
            source,
            handle,
            leaf_handle,
            instance_path,
            layer,
            role,
        };
        if let EntityKind::Hatch { style, loops, .. } = kind {
            let before = sheet.shapes.len();
            if matches!(
                role,
                Column
                    | Shaft
                    | ElecShaft
                    | StructWall
                    | Slab
                    | Insul
                    | RoomBoundary
                    | FloorBoundary
                    | HydrantExcluded
                    | Beam
                    | FireZone
                    | ElecRoom
                    | ArchWall
            ) {
                let rings: Vec<_> = geom::select_hatch_loops(*style, loops)
                    .into_iter()
                    .map(|i| geom::flatten_hatch_loop(&loops[i], x, flatness))
                    .filter(|r| r.len() >= 3)
                    .collect();
                let depth: Vec<_> = rings
                    .iter()
                    .map(|r| {
                        rings
                            .iter()
                            .filter(|s| !std::ptr::eq(*s, r) && point_in_polygon(r[0], s))
                            .count()
                    })
                    .collect();
                for (i, r) in rings.iter().enumerate().filter(|(i, _)| depth[*i] % 2 == 0) {
                    let holes = rings
                        .iter()
                        .enumerate()
                        .filter(|(j, s)| depth[*j] == depth[i] + 1 && point_in_polygon(s[0], r))
                        .map(|(_, s)| s.clone())
                        .collect();
                    sheet.shapes.push(CollectedShape {
                        entity: entity.clone(),
                        bbox: Aabb::from_points(r.iter().copied()).unwrap(),
                        points: r.clone(),
                        holes,
                        closed: true,
                        from_hatch: true,
                        is_circle: false,
                        is_block_anchor: false,
                    });
                }
            }
            if sheet.shapes.len() > before {
                sheet.hatches_inspected += 1
            } else {
                sheet.hatches_skipped += 1
            }
            return;
        }
        let path = &entity.instance_path;
        if role == Ignore
            || (point_role(role) && (1..=path.len()).any(|n| anchors.contains(&(role, &path[..n]))))
        {
            return;
        }
        let (mut points, closed) = match kind {
            EntityKind::Point { pos, .. } => (vec![x.apply(*pos)], false),
            _ => match flatten_curve(kind, x, flatness, &mut vec![]) {
                Some(v) => v,
                None => return,
            },
        };
        if closed && points.len() > 1 && points.first() == points.last() {
            points.pop();
        }
        if !points.is_empty() {
            sheet.shapes.push(CollectedShape {
                entity,
                bbox,
                points,
                holes: vec![],
                closed,
                from_hatch: false,
                is_circle: matches!(kind, EntityKind::Circle { .. }),
                is_block_anchor: false,
            });
        }
    });
    sheet
}

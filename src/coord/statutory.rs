//! Group C checks on collected geometry (already scaled to base drawing units).
use super::types::*;
use crate::clip_poly::point_in_polygon;
use crate::geom::{midpoint, polyline_length_and_area};
use crate::model::Unit;
use crate::report::ReportLang;
use crate::spatial::{Aabb, Point};
use LayerRole::*;
use RuleStrength::{FireTechCode, Notice, Statute};

const EV: &str = "ev-charger-clearance";
const ZONE: &str = "fire-zone-area-limit";
const DOOR: &str = "legacy-fire-door-term";
const HYDRANT: &str = "hydrant-coverage-25m";
const INSUL: &str = "insul-table3-check";

pub fn run_statutory(
    base: &CollectedSheet,
    overlay: Option<&CollectedSheet>,
    opts: &CoordOptions,
    lang: ReportLang,
    cross_allowed: bool,
) -> StatutoryOutput {
    let checks = Checks {
        sheets: std::iter::once(base).chain(overlay).collect(),
        mm: Unit::Millimeters.scale_to(base.unit),
        p: &opts.premises,
        lang,
        cross_allowed,
    };
    let mut out = StatutoryOutput::default();
    for rule in [EV, ZONE, DOOR, HYDRANT, INSUL] {
        if !opts.rule_enabled(rule) {
            continue;
        }
        match rule {
            EV => checks.ev(&mut out),
            ZONE => checks.zones(&mut out),
            DOOR => checks.doors(&mut out),
            HYDRANT => checks.hydrants(&mut out),
            _ => checks.insulation(&mut out),
        }
    }
    for (i, item) in out.items.iter_mut().enumerate() {
        item.id = i + 1;
        item.floor.clone_from(&opts.premises.floor);
        if item.kind == FindingKind::PremiseThreshold {
            let mut need = |en, ko| item.missing_info.push(lang.pick(en, ko).into());
            if !opts.roles_confirmed {
                need(
                    "Layer roles unconfirmed (auto-suggested)",
                    "레이어 역할 미확인(추정 분류)",
                );
            }
            if item.source == CoordSource::Cross
                && checks.p.overlay_same_floor_scale_aligned != Some(true)
            {
                need(
                    "Overlay floor, scale, and alignment unconfirmed",
                    "중첩 도면 동일 층·축척·정렬 미확인",
                );
            }
            if item.rule == EV && checks.p.ev_measurement_origin_confirmed != Some(true) {
                need("Measurement origin unconfirmed", "측정 기점 미확인");
            }
            if !item.missing_info.is_empty() {
                item.kind = FindingKind::CoordinationQuery;
            }
        }
    }
    out
}

fn cite(
    authority: &'static str,
    clause: &'static str,
    effective_date: &'static str,
    strength: RuleStrength,
) -> Citation {
    Citation {
        authority,
        clause,
        effective_date,
        strength,
    }
}

fn item(
    rule: &'static str,
    entities: Vec<CoordEntityRef>,
    position: Option<Point>,
    bbox: Option<Aabb>,
    fact: String,
    question: &str,
    citations: Vec<Citation>,
) -> CoordItem {
    let source = entities
        .iter()
        .map(|e| e.source)
        .reduce(|a, b| if a == b { a } else { CoordSource::Cross })
        .unwrap_or(CoordSource::Base);
    let point = position.map(|p| [p.x, p.y]);
    use FindingKind::*;
    let (kind, trade) = match rule {
        DOOR => (DraftingNotice, Trade::Fire),
        INSUL => (CoordinationQuery, Trade::Energy),
        EV => (PremiseThreshold, Trade::Elec),
        _ => (PremiseThreshold, Trade::Fire),
    };
    CoordItem {
        id: 0,
        floor: None,
        rule,
        source,
        kind,
        point,
        bbox,
        fact,
        consult_trades: vec![Trade::Arch, trade],
        citations,
        fingerprint: compute_fingerprint(rule, source, &entities, point, bbox),
        layers: entities.iter().map(|e| e.layer.clone()).collect(),
        handles: entities.iter().map(|e| e.handle.clone()).collect(),
        entities,
        hit_count: 1,
        question: question.into(),
        missing_info: vec![],
    }
}

fn missing(out: &mut StatutoryOutput, rule: &'static str, reason: &str) {
    out.skipped_missing_premises.push(SkippedRule {
        rule,
        reason: reason.into(),
    });
}

fn coverage(out: &mut StatutoryOutput, rule: &'static str, examined: bool, reason: &str) {
    if examined {
        out.rules_run.push(rule);
    } else {
        out.skipped_no_geometry.push(SkippedRule {
            rule,
            reason: reason.into(),
        });
    }
}

struct Checks<'a> {
    sheets: Vec<&'a CollectedSheet>,
    mm: f64,
    p: &'a ProjectPremises,
    lang: ReportLang,
    cross_allowed: bool,
}

struct Anchor {
    entity: CoordEntityRef,
    pos: Point,
    bbox: Aabb,
}

impl Checks<'_> {
    fn shapes(&self) -> impl Iterator<Item = &CollectedShape> {
        self.sheets.iter().flat_map(|s| &s.shapes)
    }

    fn polygons(&self, role: LayerRole) -> impl Iterator<Item = &CollectedShape> {
        self.shapes()
            .filter(move |s| s.entity.role == role && s.closed && s.points.len() >= 3)
    }

    fn anchors(&self, roles: &[LayerRole]) -> Vec<Anchor> {
        let mut anchors = Vec::new();
        for sheet in &self.sheets {
            for b in sheet.blocks.iter().filter(|b| roles.contains(&b.role)) {
                anchors.push(Anchor {
                    entity: CoordEntityRef {
                        source: b.source,
                        handle: b.handle.clone(),
                        leaf_handle: b.handle.clone(),
                        instance_path: b.instance_path.clone(),
                        layer: b.layer.clone(),
                        role: b.role,
                    },
                    pos: b.anchor,
                    bbox: b.bbox,
                });
            }
            for s in sheet
                .shapes
                .iter()
                .filter(|s| roles.contains(&s.entity.role))
            {
                let e = &s.entity;
                if sheet.blocks.iter().any(|b| {
                    b.role == e.role && b.handle == e.handle && b.instance_path == e.instance_path
                }) {
                    continue;
                }
                let pos = if s.is_block_anchor && !s.points.is_empty() {
                    s.points[0]
                } else {
                    midpoint(s.bbox)
                };
                anchors.push(Anchor {
                    entity: e.clone(),
                    pos,
                    bbox: s.bbox,
                });
            }
        }
        anchors
    }

    fn ev(&self, out: &mut StatutoryOutput) {
        let (p, l) = (self.p, self.lang);
        if p.self_propelled_underground_parking != Some(true)
            || p.ev_kec_2026_applies != Some(true)
            || p.ev_same_floor_confirmed != Some(true)
        {
            let reason = l.pick(
                "Confirm self-propelled underground parking, 2026 KEC applicability and same floor",
                "자주식 지하주차장, 2026 KEC 적용 및 동일 층 확인 필요",
            );
            return missing(out, EV, reason);
        }
        let targets = self.anchors(&[EscapeStair, EmergencyElevator, CombustibleStorage]);
        let mut examined = false;
        for charger in self.anchors(&[EvCharger]) {
            for target in &targets {
                if !self.cross_allowed && charger.entity.source != target.entity.source {
                    continue;
                }
                examined = true;
                let (name, limit, clause) = match target.entity.role {
                    CombustibleStorage => (
                        l.pick("combustible storage", "가연성 물질 보관장소"),
                        10000,
                        "라목",
                    ),
                    EmergencyElevator => {
                        (l.pick("emergency elevator", "비상용 승강기"), 3000, "마목")
                    }
                    _ => (l.pick("escape stair", "피난계단"), 3000, "마목"),
                };
                let dist = charger.pos.dist(target.pos) / self.mm;
                if dist < f64::from(limit) {
                    let bbox = charger.bbox.union(target.bbox);
                    let entities = vec![charger.entity.clone(), target.entity.clone()];
                    out.items.push(item(EV, entities, Some(midpoint(bbox)), Some(bbox),
                        l.pick(
                            &format!("EV charger to {name}, horizontal anchor/center distance {dist} mm < {limit} mm ({clause})"),
                            &format!("충전장치와 {name}의 삽입점·중심 간 수평거리 {dist} mm < {limit} mm ({clause})")).into(),
                        l.pick("Can you verify the measurement points and clearance?", "측정 기점과 이격거리를 확인해 주세요."),
                        vec![cite("KEC", r#"241.17.5의 2 "라"·"마""#, "2026-01-05", Notice)]));
                }
            }
        }
        let reason = l.pick(
            "No comparable charger and clearance target",
            "비교 가능한 충전장치·이격 대상 쌍 없음",
        );
        coverage(out, EV, examined, reason);
    }

    fn zones(&self, out: &mut StatutoryOutput) {
        let (p, l) = (self.p, self.lang);
        if p.article46_1_applies != Some(true)
            || p.centerline_boundary_confirmed != Some(true)
            || p.no_article46_2_exemption != Some(true)
        {
            let reason = l.pick(
                "Confirm Article 46(1), centerlines and no Article 46(2) exemption",
                "제46조① 적용, 중심선 기준 및 제46조② 완화·예외 없음 확인 필요",
            );
            return missing(out, ZONE, reason);
        }
        let (Some(band), Some(auto)) = (p.floor_band, p.has_auto_extinguishing) else {
            let reason = l.pick(
                "Supply floor band and automatic extinguishing status",
                "층 구분 및 자동식 소화설비 유무 필요",
            );
            return missing(out, ZONE, reason);
        };
        let basic = match (band, p.non_combustible_interior_finish) {
            (FloorBand::UpTo10F, _) => 1000,
            (_, Some(true)) => 500,
            (_, Some(false)) => 200,
            (_, None) => {
                let reason = l.pick(
                    "Specify whether interior finish is non-combustible",
                    "11층 이상 실내 마감 불연 여부 필요",
                );
                return missing(out, ZONE, reason);
            }
        };
        let limit = basic * if auto { 3 } else { 1 };
        let meter = Unit::Meters.scale_to(self.sheets[0].unit);
        let mut examined = false;
        for s in self.polygons(FireZone) {
            examined = true;
            let area = net_area(s) / meter.powi(2);
            if area > f64::from(limit) {
                out.items.push(item(
                    ZONE,
                    vec![s.entity.clone()],
                    Some(midpoint(s.bbox)),
                    Some(s.bbox),
                    l.pick(
                        &format!("Fire compartment centerline area {area} m² > {limit} m²"),
                        &format!("방화구획 중심선 기준 면적 {area} ㎡ > {limit} ㎡"),
                    )
                    .into(),
                    l.pick(
                        "Can you verify the compartment boundary and area?",
                        "방화구획 경계와 면적을 확인해 주세요.",
                    ),
                    vec![
                        cite("피난방화규칙", "제14조①", "2026-10-06", Statute),
                        cite("건축법 시행령", "제119조①3", "2026-11-12", Statute),
                    ],
                ));
            }
        }
        let reason = l.pick("No closed fire compartment", "닫힌 방화구획 없음");
        coverage(out, ZONE, examined, reason);
    }

    fn doors(&self, out: &mut StatutoryOutput) {
        let l = self.lang;
        if !self
            .p
            .permit_application_date
            .as_deref()
            .is_some_and(|d| valid_date(d) && d >= "2021-08-07")
        {
            let reason = l.pick(
                "Permit application date (YYYY-MM-DD) on or after 2021-08-07 required",
                "2021-08-07 이후(당일 포함) 건축허가 신청일(YYYY-MM-DD) 필요",
            );
            return missing(out, DOOR, reason);
        }
        let mut examined = false;
        for t in self.sheets.iter().flat_map(|s| &s.texts) {
            examined = true;
            let content = t.content.split_whitespace().collect::<String>();
            if !content.contains("방화문")
                || !(content.contains("갑종") || content.contains("을종"))
            {
                continue;
            }
            let entity = CoordEntityRef {
                source: t.source,
                handle: t.handle.clone(),
                leaf_handle: t.leaf_handle.clone(),
                instance_path: t.instance_path.clone(),
                layer: t.layer.clone(),
                role: Ignore,
            };
            out.items.push(item(DOOR, vec![entity], Some(t.pos), Some(t.bbox),
                format!("{} — {}", t.content, l.pick(
                    "The legacy fire-door classes were repealed on 2021-08-07.",
                    "갑종·을종 방화문 구분은 2021-08-07 폐지되었습니다.")),
                l.pick("Check the label. Fire compartments require 60 min+ or 60 min fire doors. Use 30 min doors only at designated stair openings.",
                    "방화구획은 60분+ 또는 60분 방화문, 30분 방화문은 지정된 계단 출입구에만 사용하도록 표기를 확인해 주세요."),
                vec![cite("건축법 시행령", "제64조", "2026-11-12", Statute),
                     cite("건축법 시행령", "제46조①2", "2026-11-12", Statute)]));
        }
        let reason = l.pick("No drawing text", "도면 문자 없음");
        coverage(out, DOOR, examined, reason);
    }

    fn hydrants(&self, out: &mut StatutoryOutput) {
        let l = self.lang;
        if self.p.hydrant_set_complete != Some(true) {
            let reason = l.pick(
                "Confirm the complete set of hydrant outlets",
                "전체 소화전 방수구 입력 확인 필요",
            );
            return missing(out, HYDRANT, reason);
        }
        let step = 1000.0 * self.mm;
        let outlets = self.anchors(&[Hydrant]);
        let mut examined = false;
        for floor in self.polygons(FloorBoundary) {
            let allowed =
                |e: &CoordEntityRef| self.cross_allowed || e.source == floor.entity.source;
            let active: Vec<_> = outlets.iter().filter(|a| allowed(&a.entity)).collect();
            if active.is_empty() {
                continue;
            }
            examined = true;
            let b = floor.bbox;
            let excluded: Vec<_> = self
                .polygons(HydrantExcluded)
                .filter(|s| allowed(&s.entity) && b.intersects(s.bbox))
                .collect();
            let axis = |start: f64, len: f64| {
                let count = ((len / step).ceil() as usize).max(2);
                (1..count).map(move |i| {
                    start
                        + if len <= step {
                            len / 2.0
                        } else {
                            i as f64 * step
                        }
                })
            };
            let grid = axis(b.min_x, b.width())
                .flat_map(|x| axis(b.min_y, b.height()).map(move |y| Point::new(x, y)));
            let nearest = |pt: Point| {
                active
                    .iter()
                    .map(|a| pt.dist(a.pos))
                    .fold(f64::INFINITY, f64::min)
            };
            let worst = floor
                .points
                .iter()
                .copied()
                .chain(grid)
                .filter(|&pt| contains(floor, pt) && !excluded.iter().any(|s| contains(s, pt)))
                .map(|pt| (pt, nearest(pt)))
                .max_by(|a, b| a.1.total_cmp(&b.1));
            if let Some((pt, dist)) = worst
                && dist > 25000.0 * self.mm
            {
                let entities = std::iter::once(&floor.entity)
                    .chain(active.iter().map(|a| &a.entity))
                    .chain(excluded.iter().map(|s| &s.entity))
                    .cloned()
                    .collect();
                let meters = dist / step;
                out.items.push(item(HYDRANT, entities, Some(pt), Some(Aabb::from_point(pt)),
                    l.pick(
                        &format!("Vertices and 1,000 mm grid samples. Greatest straight-line distance to nearest hydrant {meters} m > 25 m."),
                        &format!("꼭짓점과 1,000 mm 격자 표본 중 최근접 옥내소화전 방수구까지 최대 직선거리 {meters} m > 25 m.")).into(),
                    l.pick("Check the outlet locations and excluded areas at this sample.", "이 표본 위치의 방수구 배치와 설치 제외 구역을 확인해 주세요."),
                    vec![cite("NFTC 102", "2.4.2.1", "2026-07-01", FireTechCode)]));
            }
        }
        let reason = l.pick(
            "Need a closed floor boundary and hydrant outlets",
            "닫힌 층 외곽 및 소화전 방수구 필요",
        );
        coverage(out, HYDRANT, examined, reason);
    }

    fn insulation(&self, out: &mut StatutoryOutput) {
        let (p, l) = (self.p, self.lang);
        if p.housing_units >= Some(500)
            && p.housing_approval_application_date.as_deref() >= Some("2026-06-26")
            && p.condensation_region.is_none()
        {
            missing(out, INSUL, l.pick(
                "From 2026-06-26, supply condensation region separately from energy region (Jungbu 1/2 or Nambu, including Jeju and Daegu Gunwi in Nambu).",
                "2026-06-26부터 에너지 지역과 별도로 결로 지역(중부1/중부2/남부)을 입력하세요. 제주·대구 군위는 남부입니다."));
        }
        let Some(region) = p.energy_region.filter(|_| !p.insulation_checks.is_empty()) else {
            let reason = l.pick(
                "Supply energy region and insulation checks",
                "에너지 지역 및 단열재 두께 검토 항목 필요",
            );
            return missing(out, INSUL, reason);
        };
        let mut examined = false;
        for c in &p.insulation_checks {
            let Some(required) = thickness(c, region) else {
                let reason = l.pick(
                    "Specify underfloor heating for lowest floor",
                    "최하층 바닥난방 여부 필요",
                );
                missing(out, INSUL, &format!("{} — {reason}", c.label));
                continue;
            };
            examined = true;
            let mm = c.thickness_mm;
            if mm >= f64::from(required) {
                continue;
            }
            let shape = c.source_ref.as_ref().and_then(|r| {
                let mut matches = self.shapes().filter(|s| {
                    let e = &s.entity;
                    e.source == r.source
                        && e.handle == r.handle
                        && e.leaf_handle == r.leaf_handle
                        && e.instance_path == r.instance_path
                });
                let first = matches.next()?;
                matches.next().is_none().then_some(first)
            });
            let bbox = shape.map(|s| s.bbox);
            let entities = shape.into_iter().map(|s| s.entity.clone()).collect();
            let mut result = item(INSUL, entities, bbox.map(midpoint), bbox,
                format!("{} — {}", c.label, l.pick(
                    &format!("User-supplied thickness {mm} mm is below the Table 3 value of {required} mm."),
                    &format!("사용자 입력 두께 {mm} mm가 별표3 기준 {required} mm 미만입니다."))),
                l.pick("Table 3 route unmet — verify using a Table 1 U-value calculation or a KS F 2277 test report.",
                    "별표3 경로 미충족 — 별표1 열관류율 계산서 또는 KS F 2277 시험성적서로 적합 여부를 확인하세요."),
                vec![cite("건축물의 에너지절약설계기준", "제6조제1호다목·별표3", "2026-07-08", Notice)]);
            result.missing_info.push(
                l.pick(
                    "Table 1 calculation or KS F 2277 report",
                    "별표1 계산서 또는 KS F 2277 시험성적서",
                )
                .into(),
            );
            out.items.push(result);
        }
        if examined {
            out.rules_run.push(INSUL);
        }
    }
}

fn valid_date(d: &str) -> bool {
    if d.len() != 10
        || !d.bytes().enumerate().all(|(i, b)| match i {
            4 | 7 => b == b'-',
            _ => b.is_ascii_digit(),
        })
    {
        return false;
    }
    let year = d[..4].parse::<u32>().unwrap();
    let leap = year.is_multiple_of(400) || (year.is_multiple_of(4) && !year.is_multiple_of(100));
    let day = &d[8..];
    let max = match &d[5..7] {
        "02" if leap => "29",
        "02" => "28",
        "04" | "06" | "09" | "11" => "30",
        "01" | "03" | "05" | "07" | "08" | "10" | "12" => "31",
        _ => return false,
    };
    day >= "01" && day <= max
}

fn contains(s: &CollectedShape, pt: Point) -> bool {
    point_in_polygon(pt, &s.points)
        && s.holes
            .iter()
            .filter(|h| point_in_polygon(pt, h))
            .count()
            .is_multiple_of(2)
}

fn net_area(s: &CollectedShape) -> f64 {
    let area = |pts: &[Point]| {
        polyline_length_and_area(&pts.iter().map(|&p| (p, 0.0)).collect::<Vec<_>>(), true).1
    };
    let mut total = area(&s.points);
    for h in s.holes.iter().filter(|h| h.len() >= 3) {
        let depth = s
            .holes
            .iter()
            .filter(|other| !std::ptr::eq(*other, h) && point_in_polygon(h[0], other))
            .count();
        total += if depth.is_multiple_of(2) {
            -area(h)
        } else {
            area(h)
        };
    }
    total
}

// 별표3, docs/legal-research/03-energy-insulation-details.md §1.3.
// Each row lists grades 가/나/다/라 for 중부1, 중부2, 남부 and 제주 in order.
const TABLE3: [[u16; 16]; 11] = [
    [
        220, 255, 295, 325, 190, 225, 260, 285, 145, 170, 200, 220, 110, 130, 145, 165,
    ],
    [
        190, 225, 260, 285, 135, 155, 180, 200, 100, 115, 130, 145, 75, 90, 100, 110,
    ],
    [
        150, 180, 205, 225, 130, 155, 175, 195, 100, 115, 135, 150, 75, 85, 100, 110,
    ],
    [
        130, 155, 175, 195, 90, 105, 120, 135, 65, 75, 90, 95, 50, 60, 70, 75,
    ],
    [
        220, 260, 295, 330, 220, 260, 295, 330, 180, 215, 245, 270, 130, 150, 175, 190,
    ],
    [
        155, 180, 205, 230, 155, 180, 205, 230, 120, 145, 165, 180, 90, 105, 120, 130,
    ],
    [
        215, 250, 290, 320, 190, 220, 255, 280, 140, 165, 190, 210, 105, 125, 140, 155,
    ],
    [
        195, 230, 265, 290, 165, 195, 220, 245, 130, 155, 175, 195, 100, 115, 130, 145,
    ],
    [
        145, 170, 195, 220, 125, 150, 170, 185, 95, 110, 125, 140, 65, 80, 90, 100,
    ],
    [
        135, 155, 180, 200, 110, 125, 145, 160, 90, 105, 120, 130, 65, 75, 85, 95,
    ],
    [
        30, 35, 45, 50, 30, 35, 45, 50, 30, 35, 45, 50, 30, 35, 45, 50,
    ],
];

fn thickness(c: &InsulationSpecCheck, region: EnergyRegion) -> Option<u16> {
    let indirect = usize::from(c.exposure == InsulExposure::Indirect);
    let row = match c.assembly {
        InsulAssembly::ExteriorWall => 2 * indirect + usize::from(!c.residential_apt),
        InsulAssembly::TopRoof => 4 + indirect,
        InsulAssembly::LowestFloor => 6 + 2 * indirect + usize::from(!c.underfloor_heating?),
        InsulAssembly::HeatedInterfloor => 10,
    };
    Some(TABLE3[row][region as usize * 4 + c.grade as usize])
}

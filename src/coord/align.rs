//! Alignment, structural overlaps and common finding geometry.
use super::types::{FindingKind::*, LayerRole::*, RuleStrength::*, Trade::*, *};
use crate::{clip_poly::point_in_polygon, geom, model::Unit, report::ReportLang, spatial::Point};
pub(super) type Shape = CollectedShape;

pub(super) fn service(r: LayerRole) -> bool {
    matches!(
        r,
        MechDuct | MechPipe | WetPipe | GasPipe | FirePipe | FireDuct | ElecTray | ElecConduit
    )
}
pub(super) fn trade(r: LayerRole) -> Trade {
    match r {
        ElecConduit | ElecTray => Elec,
        FirePipe | FireDuct => Fire,
        _ => Mech,
    }
}
pub(super) fn center(s: &Shape) -> Point {
    if s.is_block_anchor {
        s.points[0]
    } else {
        geom::midpoint(s.bbox)
    }
}
pub(super) fn inside(s: &Shape, p: Point) -> bool {
    s.closed && point_in_polygon(p, &s.points) && !s.holes.iter().any(|h| point_in_polygon(p, h))
}
pub(super) fn edges(s: &Shape) -> impl Iterator<Item = (Point, Point)> {
    std::iter::once(&s.points)
        .chain(&s.holes)
        .flat_map(|r| {
            r.iter().copied().zip(
                r.iter()
                    .copied()
                    .skip(1)
                    .chain(r.first().copied().filter(|_| s.closed)),
            )
        })
        .filter(|(a, b)| a != b)
}
pub(super) fn intersect((a, b): (Point, Point), (c, d): (Point, Point)) -> Option<Point> {
    let side = |a: Point, b: Point, p: Point| (b.x - a.x) * (p.y - a.y) - (b.y - a.y) * (p.x - a.x);
    let (u, v) = (side(c, d, a), side(c, d, b));
    if u == v {
        return (u == 0.).then(|| {
            [a, b, c, d].into_iter().find(|&p| {
                geom::boundary_distance(p, &[a, b]) == 0.
                    && geom::boundary_distance(p, &[c, d]) == 0.
            })
        })?;
    }
    if u * v > 0. || side(a, b, c) * side(a, b, d) > 0. {
        return None;
    }
    let t = u / (u - v);
    Some(Point::new(a.x + t * (b.x - a.x), a.y + t * (b.y - a.y)))
}
pub(super) fn overlap(a: &Shape, b: &Shape) -> Option<Point> {
    if !a.bbox.intersects(b.bbox) && !a.is_block_anchor && !b.is_block_anchor {
        return None;
    }
    edges(a)
        .find_map(|e| edges(b).find_map(|f| intersect(e, f)))
        .or_else(|| {
            a.points.iter().copied().find(|&p| {
                inside(b, p) || edges(b).any(|(x, y)| geom::boundary_distance(p, &[x, y]) == 0.)
            })
        })
        .or_else(|| b.points.iter().copied().find(|&p| inside(a, p)))
}

pub(super) const fn cite(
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
const DOC: Citation = cite("건축물의 설계도서 작성기준", "11.4", "2026-11-30", Notice);
const GEO: Citation = cite("2D", "XY", "", Geometric);
pub(super) const MEP: Citation = cite("설비기준규칙", "제17조①2", "2026-08-24", Statute);

pub(super) struct Check<'a> {
    pub opts: &'a CoordOptions,
    pub mm: f64,
    pub l: fn(&'static str, &'static str) -> &'static str,
    pub out: QueryOutput,
}
impl<'a> Check<'a> {
    pub fn new(opts: &'a CoordOptions, unit: Unit, lang: ReportLang) -> Self {
        Self {
            opts,
            mm: Unit::Millimeters.scale_to(unit),
            l: if lang == ReportLang::Ko {
                |ko, _| ko
            } else {
                |_, en| en
            },
            out: QueryOutput::default(),
        }
    }
    pub fn cover(&mut self, n: usize, ran: bool, reason: &str) {
        let rule = ALL_RULE_IDS[n - 1];
        if self.opts.rule_enabled(rule) {
            if ran {
                self.out.rules_run.push(rule)
            } else {
                self.out.skipped_no_geometry.push(SkippedRule {
                    rule,
                    reason: reason.into(),
                })
            }
        }
    }
    pub fn item(
        &mut self,
        n: usize,
        shapes: &[&Shape],
        p: Point,
        mut kind: FindingKind,
        label_source: Option<CoordSource>,
    ) -> &mut CoordItem {
        let rule = ALL_RULE_IDS[n - 1];
        let mut source = label_source.unwrap_or(shapes[0].entity.source);
        if n <= 2 || shapes.iter().any(|s| s.entity.source != source) {
            source = CoordSource::Cross
        }
        let mut missing_info = vec![];
        let l = self.l;
        if kind != CoordinationQuery {
            let mut need = |ko, en| missing_info.push(l(ko, en).into());
            let prem = &self.opts.premises;
            if !self.opts.roles_confirmed {
                need(
                    "레이어 역할 미확인(추정 분류)",
                    "Layer roles unconfirmed (auto-suggested)",
                );
            }
            if source == CoordSource::Cross
                && prem.overlay_same_floor_scale_aligned != Some(true)
                && !(n == 2 && prem.shaft_floor_to_floor == Some(true))
            {
                need(
                    "중첩 도면 동일 층·축척·정렬 미확인",
                    "Overlay floor, scale, and alignment unconfirmed",
                );
            }
            if n == 3
                && shapes[0].entity.role == ElecConduit
                && prem.services_real_route_confirmed != Some(true)
            {
                need("실제 배선 경로 미확인", "Actual wiring route unconfirmed");
            }
            if n == 4 {
                if prem.risers_through_floor_confirmed != Some(true) {
                    need("입상관 층간 관통 미확인", "Through-floor riser unconfirmed");
                }
                if !shapes[1].closed {
                    need("보 폭과 외곽선", "Beam width and outline");
                }
            }
            if !missing_info.is_empty() {
                kind = CoordinationQuery
            }
        }
        let point = Some([p.x, p.y]);
        let bbox = shapes.iter().map(|s| s.bbox).reduce(|a, b| a.union(b));
        let entities: Vec<_> = shapes.iter().map(|s| s.entity.clone()).collect();
        self.out.items.push_mut(CoordItem {
            id: 0,
            rule,
            source,
            kind,
            point,
            bbox,
            missing_info,
            floor: self.opts.premises.floor.clone(),
            fact: String::new(),
            question: String::new(),
            consult_trades: vec![],
            citations: vec![],
            hit_count: 1,
            layers: entities.iter().map(|e| e.layer.clone()).collect(),
            handles: entities.iter().map(|e| e.handle.clone()).collect(),
            fingerprint: compute_fingerprint(rule, source, &entities, point, bbox),
            entities,
        })
    }
}

fn shift(offsets: &[Point], tol: f64) -> Option<OriginShiftSuspect> {
    const R: f64 = 25.;
    let total_pairs = offsets.len();
    let required = (3 * total_pairs).div_ceil(5);
    let moved: Vec<_> = offsets
        .iter()
        .copied()
        .filter(|p| p.dist(Point::ZERO) > tol)
        .collect();
    if total_pairs < 3 || moved.len() < required {
        return None;
    }
    let mut best = None;
    for &seed in &moved {
        let group: Vec<_> = moved.iter().filter(|p| p.dist(seed) <= 2. * R).collect();
        if group.len() < required {
            continue;
        }
        let mean = Point::new(
            group.iter().map(|p| p.x).sum::<f64>() / group.len() as f64,
            group.iter().map(|p| p.y).sum::<f64>() / group.len() as f64,
        );
        // Sweep possible centers on the seed's radius-R circle. The shared
        // displacement can lie between measured offsets, even at exactly 2R.
        let mut events = vec![];
        let mut count = 0;
        for &p in &group {
            let d = seed.dist(*p);
            if d == 0. {
                count += 1;
                continue;
            }
            let angle = (p.y - seed.y).atan2(p.x - seed.x);
            let half = (d / (2. * R)).acos();
            let start = (angle - half).rem_euclid(std::f64::consts::TAU);
            let end = (angle + half).rem_euclid(std::f64::consts::TAU);
            if start > end {
                count += 1
            }
            events.extend([(start, false), (end, true)]);
        }
        events.sort_by(|a, b| a.partial_cmp(b).unwrap());
        let (mut peak, mut candidate) = (count, Point::new(seed.x + R, seed.y));
        for (angle, end) in events {
            if end {
                count -= 1;
                continue;
            }
            count += 1;
            if count > peak {
                peak = count;
                candidate = Point::new(seed.x + R * angle.cos(), seed.y + R * angle.sin());
            }
        }
        for delta in [mean, seed, candidate] {
            let mut residual_max = 0_f64;
            let mut matched_pairs = 0;
            for p in &group {
                let d = p.dist(delta);
                if d <= R {
                    matched_pairs += 1;
                    residual_max = residual_max.max(d);
                }
            }
            if delta.dist(Point::ZERO) > tol
                && matched_pairs >= required
                && best
                    .as_ref()
                    .is_none_or(|s: &OriginShiftSuspect| s.matched_pairs < matched_pairs)
            {
                best = Some(OriginShiftSuspect {
                    dx: delta.x,
                    dy: delta.y,
                    matched_pairs,
                    total_pairs,
                    residual_max,
                });
                if matched_pairs == moved.len() {
                    return best;
                }
            }
        }
    }
    best
}

pub fn run_align(
    base: &CollectedSheet,
    overlay: Option<&CollectedSheet>,
    opts: &CoordOptions,
    lang: ReportLang,
) -> AlignOutput {
    let mut check = Check::new(opts, base.unit, lang);
    let (mm, l) = (check.mm, check.l);
    let all: Vec<_> = std::iter::once(base)
        .chain(overlay)
        .flat_map(|s| &s.shapes)
        .collect();
    let mut suspect = None;
    for n in [1, 2] {
        let members = |src| {
            all.iter()
                .copied()
                .filter(|s| {
                    s.closed
                        && s.entity.source == src
                        && if n == 1 {
                            s.entity.role == Column
                        } else {
                            matches!(s.entity.role, Shaft | ElecShaft)
                        }
                })
                .collect::<Vec<_>>()
        };
        let a = members(CoordSource::Base);
        let b = members(CoordSource::Overlay);
        let ran = !a.is_empty() && !b.is_empty();
        check.cover(
            n,
            ran,
            l(
                "두 도면의 닫힌 부재 외곽선 필요",
                "Closed member outlines required in both drawings",
            ),
        );
        if !ran {
            continue;
        }
        let mut candidates = vec![];
        for (i, x) in a.iter().enumerate() {
            for (j, y) in b.iter().enumerate() {
                let d = center(x).dist(center(y)) / mm;
                if d <= opts.match_radius_mm {
                    candidates.push((d, i, j))
                }
            }
        }
        candidates.sort_by(|a, b| a.0.total_cmp(&b.0));
        let mut left = vec![false; a.len()];
        let mut right = vec![false; b.len()];
        let mut offsets = vec![];
        let mut diffs = vec![];
        for (d, i, j) in candidates {
            if left[i] || right[j] {
                continue;
            }
            left[i] = true;
            right[j] = true;
            let (x, y) = (a[i], b[j]);
            offsets.push(Point::new(
                (center(y).x - center(x).x) / mm,
                (center(y).y - center(x).y) / mm,
            ));
            let w = (x.bbox.width() - y.bbox.width()).abs() / mm;
            let h = (x.bbox.height() - y.bbox.height()).abs() / mm;
            if d > opts.align_tol_mm || w.max(h) > opts.size_tol_mm {
                diffs.push((
                    vec![x, y],
                    format!(
                        "{} {d:.2} mm, {} {w:.2} × {h:.2} mm",
                        l("중심 편차", "Center offset"),
                        l("치수 차이", "Size difference")
                    ),
                ))
            }
        }
        if n == 1 {
            suspect = shift(&offsets, opts.align_tol_mm)
        }
        if suspect.is_some() || !opts.rule_enabled(ALL_RULE_IDS[n - 1]) {
            continue;
        }
        for (s, used) in a.into_iter().zip(left).chain(b.into_iter().zip(right)) {
            if !used {
                let msg = if s.entity.source == CoordSource::Base {
                    l("중첩 도면에 대응 부재 없음", "No counterpart in overlay")
                } else {
                    l("기준 도면에 대응 부재 없음", "No counterpart in base")
                };
                diffs.push((vec![s], msg.into()))
            }
        }
        for (shapes, fact) in diffs {
            let it = check.item(n, &shapes, center(shapes[0]), AlignmentMismatch, None);
            it.fact = fact;
            it.consult_trades = vec![Arch, Struct];
            it.citations = vec![DOC];
            it.question = if n == 1 {
                l(
                    "기둥 위치와 치수를 어느 도면에서 조정할까요?",
                    "Which drawing needs a column location or size revision?",
                )
            } else {
                it.citations
                    .push(if shapes.iter().any(|s| s.entity.role == ElecShaft) {
                        it.consult_trades.push(Elec);
                        cite("KDS 32 10 11", "4.4.1(2)", "2026-03-01", DesignStandard)
                    } else {
                        GEO
                    });
                l(
                    "층간 샤프트 위치나 치수 변경이 의도된 것인가요?",
                    "Is the floor-to-floor shaft offset or size change intentional?",
                )
            }
            .into();
        }
    }
    for n in [3, 4] {
        if !opts.rule_enabled(ALL_RULE_IDS[n - 1]) {
            continue;
        }
        let mut ran = false;
        for &a in &all {
            let r = a.entity.role;
            if !(if n == 3 {
                service(r)
            } else {
                r == Riser && (a.is_circle || a.is_block_anchor)
            }) {
                continue;
            }
            for &b in &all {
                if !(b.entity.role == Column && b.closed || n == 4 && b.entity.role == Beam) {
                    continue;
                }
                if suspect.is_some() && a.entity.source != b.entity.source {
                    continue;
                }
                ran = true;
                let Some(p) = overlap(a, b) else { continue };
                let it = check.item(n, &[a, b], p, ConfirmedOverlap, None);
                it.consult_trades = vec![Struct, trade(r)];
                it.fact = format!(
                    "{} × {} {}",
                    a.entity.layer,
                    b.entity.layer,
                    l("평면 겹침", "plan overlap")
                );
                if n == 4 {
                    it.citations = vec![cite(
                        "기계설비 기술기준",
                        "별표 15 2(4)",
                        "2026-07-08",
                        Notice,
                    )];
                    it.question = l(
                        "입상관 위치와 구조 개구부 상세를 확인할까요?",
                        "Can the riser position and structural opening detail be confirmed?",
                    )
                    .into()
                } else {
                    it.citations = if trade(r) == Elec {
                        vec![DOC, GEO]
                    } else {
                        vec![MEP]
                    };
                    it.question = l(
                        "기둥을 피해 설비 경로를 조정할 수 있나요?",
                        "Can the service route clear the column?",
                    )
                    .into()
                }
            }
        }
        check.cover(
            n,
            ran,
            l(
                "검사할 설비와 구조 부재 쌍 없음",
                "No eligible service and structural member pair",
            ),
        )
    }
    let QueryOutput {
        items,
        rules_run,
        skipped_no_geometry,
    } = check.out;
    AlignOutput {
        items,
        rules_run,
        skipped_no_geometry,
        origin_shift_suspected: suspect,
    }
}

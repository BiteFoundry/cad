//! Service routes, compartment boundaries, electrical conditions and insulation gaps.
use super::{
    align::*,
    classify::classify,
    types::{FindingKind::*, LayerRole::*, RuleStrength::*, Trade::*, *},
};
use crate::{geom, report::ReportLang, spatial::Point};

pub fn run_queries(
    base: &CollectedSheet,
    overlay: Option<&CollectedSheet>,
    opts: &CoordOptions,
    lang: ReportLang,
    cross_allowed: bool,
) -> QueryOutput {
    let mut c = Check::new(opts, base.unit, lang);
    let sheets: Vec<_> = std::iter::once(base).chain(overlay).collect();
    for n in 5..=9 {
        if !opts.rule_enabled(ALL_RULE_IDS[n - 1]) {
            continue;
        }
        let mut ran = false;
        let before = c.out.skipped_no_geometry.len();
        for group in sheets.chunks(if cross_allowed { 2 } else { 1 }) {
            let all: Vec<_> = group.iter().flat_map(|s| &s.shapes).collect();
            ran |= match n {
                5 => beam_wall(&mut c, &all),
                6 => fire(&mut c, &all, group),
                7 => continuity(&mut c, &all),
                8 => electrical(&mut c, &all, group),
                _ => insulation(&mut c, &all, group),
            }
        }
        if ran || before == c.out.skipped_no_geometry.len() {
            c.cover(
                n,
                ran,
                (c.l)("검사 대상 형상 없음", "Required geometry absent"),
            )
        }
    }
    c.out
}
fn beam_wall(c: &mut Check, all: &[&Shape]) -> bool {
    let l = c.l;
    let mut ran = false;
    let p = &c.opts.premises.plenum;
    for &a in all.iter().filter(|a| service(a.entity.role)) {
        for &b in all
            .iter()
            .filter(|b| matches!(b.entity.role, Beam | StructWall))
        {
            ran = true;
            let Some(pt) = overlap(a, b) else { continue };
            let it = c.item(5, &[a, b], pt, CoordinationQuery, None);
            it.consult_trades = vec![Struct, Arch, trade(a.entity.role)];
            if b.entity.role == Beam {
                it.fact = l(
                    "설비와 보가 평면에서 교차",
                    "Service crosses a beam in plan",
                )
                .into();
                it.missing_info = l(
                    "보춤|층고|유효 천장고|설비 레벨|단열 두께",
                    "Beam depth|Floor height|Clear ceiling height|Service level|Insulation thickness",
                ).split('|').map(String::from).collect();
                if let (Some(f), Some(b), Some(h), Some(d)) = (
                    p.floor_height_mm,
                    p.beam_depth_mm,
                    p.ceiling_height_mm,
                    p.duct_height_mm,
                ) {
                    it.fact += &format!(
                        " ({}) estimated_plenum_margin_mm = {}",
                        l("사용자 입력", "user inputs"),
                        f - b - h - d
                    );
                    it.missing_info.drain(..3);
                }
                it.question = l(
                    "단면에서 보 하부 여유와 반자높이(거실 2.1 m, 관람·집회실 200㎡ 이상 4 m, 기계환기 예외)를 확인할까요?",
                    "Check clearance below the beam and ceiling height in section (habitable room 2.1 m, audience or assembly room ≥200 m² 4 m, mechanical ventilation exception)?",
                ).into();
                it.citations = vec![cite("피난방화규칙", "제16조", "2026-10-06", Statute), MEP];
            } else {
                it.fact = l(
                    "설비가 구조벽을 가로지르거나 벽을 따라 겹침",
                    "Service crosses or runs along a structural wall",
                )
                .into();
                it.missing_info.push(
                    l(
                        "벽체 관통·매설 상세",
                        "Wall penetration and embedment details",
                    )
                    .into(),
                );
                it.question = l(
                    "개구부 보강 또는 우회가 필요한가요?",
                    "Is opening reinforcement or rerouting needed?",
                )
                .into();
                it.citations = vec![
                    MEP,
                    cite("주택건설기준규정", "제43조①", "2026-11-07", Statute),
                ];
            }
        }
    }
    ran
}

fn tags(text: &str) -> [bool; 3] {
    let upper = text.to_ascii_uppercase();
    let mut tags = [false; 3];
    let mut words = upper
        .split(|c: char| !c.is_alphanumeric() && c != '-')
        .filter(|w| !w.is_empty())
        .peekable();
    while let Some(w) = words.next() {
        if ["FD-", "FSD-"].iter().any(|s| {
            w.strip_prefix(s)
                .is_some_and(|n| n.starts_with(|c: char| c.is_ascii_digit()))
        }) || w == "FD"
            && words.peek().is_some_and(|n| {
                n.strip_suffix('A')
                    .is_some_and(|s| !s.is_empty() && s.bytes().all(|c| c.is_ascii_digit()))
            })
        {
            continue;
        }
        for t in w.split('-') {
            match t {
                "DAMPER" | "방화댐퍼" => tags[0] = true,
                "FIRESTOP" | "방화채움" | "방화충진" | "내화채움" => tags[1] = true,
                "FD" => tags[2] = true,
                _ => {}
            }
        }
    }
    tags
}
fn fire(c: &mut Check, all: &[&Shape], sheets: &[&CollectedSheet]) -> bool {
    let (l, eps) = (c.l, 1e-3 * c.mm);
    let mut candidates = vec![];
    let mut ran = false;
    for &a in all {
        let r = a.entity.role;
        if r == Riser {
            ran = true;
            candidates.push((a, None, center(a)));
        } else if service(r) {
            for &b in all
                .iter()
                .filter(|b| matches!(b.entity.role, FireZone | FireWall))
            {
                ran = true;
                if !a.bbox.intersects(b.bbox) {
                    continue;
                }
                let mut hits = Vec::<Point>::new();
                for e in edges(a) {
                    for p in edges(b).filter_map(|f| intersect(e, f)) {
                        if hits.iter().all(|q| q.dist(p) > eps) {
                            hits.push(p);
                            candidates.push((a, Some(b), p));
                        }
                    }
                }
            }
        }
    }
    let duct = |a: &Shape| matches!(a.entity.role, MechDuct | FireDuct);
    let mut labels = vec![[false; 3]; candidates.len()];
    for t in sheets.iter().flat_map(|s| &s.texts) {
        for (i, found) in tags(&t.content).into_iter().enumerate() {
            if found
                && let Some((j, _)) = candidates
                    .iter()
                    .enumerate()
                    .filter(|(_, x)| i != 0 || duct(x.0))
                    .min_by(|(_, x), (_, y)| x.2.dist(t.pos).total_cmp(&y.2.dist(t.pos)))
            {
                labels[j][i] = true;
            }
        }
    }
    for ((a, b, p), [damper, stop, fd]) in candidates.into_iter().zip(labels) {
        let refs: Vec<_> = std::iter::once(a).chain(b).collect();
        let it = c.item(6, &refs, p, CoordinationQuery, None);
        it.consult_trades = vec![Arch, Fire];
        if trade(a.entity.role) != Fire {
            it.consult_trades.push(trade(a.entity.role))
        }
        it.citations = vec![
            cite("피난방화규칙", "제14조②2·3", "2026-10-06", Statute),
            cite(
                "건축자재등 품질인정 및 관리기준",
                "제35조",
                "2025-09-19",
                Notice,
            ),
        ];
        it.fact = match b.map(|s| s.entity.role) {
            Some(FireWall) => {
                it.citations
                    .push(cite("건축법 시행령", "제57조", "2026-11-12", Statute));
                l("방화벽과 설비 교차", "Fire wall crossing")
            }
            Some(_) => l("방화구획선과 설비 교차", "Fire compartment crossing"),
            None => l("입상관 층간 관통 검토", "Riser floor penetration review"),
        }
        .into();
        if refs.iter().any(|s| {
            !s.closed
                && [s.points.first(), s.points.last()]
                    .into_iter()
                    .flatten()
                    .any(|q| q.dist(p) <= eps)
        }) && b.is_some()
        {
            it.fact += l(
                " · 끝점 접촉, 관통 여부 확인 필요",
                " · Endpoint touch, verify penetration",
            )
        }
        if damper {
            it.fact += l(" · 방화댐퍼 표기", " · DAMPER tag")
        }
        if stop {
            it.fact += l(" · 방화채움 표기", " · FIRESTOP tag")
        }
        if fd {
            it.fact += l(" · FD 범례 확인 필요", " · FD ambiguous, check legend")
        }
        it.missing_info.push(
            l(
                "관통 상세와 내화채움구조 품질인정서",
                "Penetration detail and firestop quality approval",
            )
            .into(),
        );
        it.question = l(
            "내화채움구조 품질인정서와 시공 상세가 일치하나요?",
            "Does the firestop detail match its quality approval?",
        )
        .into();
        if duct(a) {
            it.question += l(
                " 방화댐퍼 비차열 1시간, 연기·불꽃 감지, 시험성적서 2년 유효기간, 반도체공장 예외와 제연 전용 풍도를 확인했나요?",
                " Check the damper's 1-hour integrity, smoke/flame sensing, 2-year test certificate validity, semiconductor factory exception and dedicated smoke-control duct?",
            )
        }
    }
    ran
}
fn continuity(c: &mut Check, all: &[&Shape]) -> bool {
    let (eps, l) = (1e-3 * c.mm, c.l);
    let mut lines = Vec::<(&Shape, Point, Point)>::new();
    for &s in all.iter().filter(|s| s.entity.role == FireZone) {
        for (a, b) in edges(s) {
            // A shorter duplicate must not close a shared end of the longer stroke.
            let covers = |x, y, p, q| {
                geom::boundary_distance(p, &[x, y]) <= eps
                    && geom::boundary_distance(q, &[x, y]) <= eps
            };
            if !lines.iter().any(|&(_, x, y)| covers(x, y, a, b)) {
                lines.retain(|&(_, x, y)| !covers(a, b, x, y));
                lines.push((s, a, b));
            }
        }
    }
    for (i, &(s, a, b)) in lines.iter().enumerate() {
        for p in [a, b] {
            if lines
                .iter()
                .enumerate()
                .any(|(j, &(_, x, y))| i != j && geom::boundary_distance(p, &[x, y]) <= eps)
            {
                continue;
            }
            if all.iter().any(|w| {
                matches!(
                    w.entity.role,
                    ArchWall | StructWall | ArchDoor | FireShutter
                ) && (inside(w, p)
                    || edges(w).any(|(x, y)| geom::boundary_distance(p, &[x, y]) <= eps))
            }) {
                continue;
            }
            let it = c.item(7, &[s], p, CoordinationQuery, None);
            it.fact = l("방화구획선의 열린 끝점", "Open fire compartment endpoint").into();
            it.missing_info.push(
                l(
                    "경계 연결 상세 및 내화성능",
                    "Boundary detail and fire rating",
                )
                .into(),
            );
            it.question = l(
                "벽·문 연결은 도면 연속성만 보여줍니다. 구획 상세와 내화성능을 확인할까요?",
                "Walls and doors show drafting continuity only. Check boundary details and fire rating?",
            ).into();
            it.consult_trades = vec![Arch, Fire];
            it.citations = vec![cite("건축법 시행령", "제46조①", "2026-11-12", Statute)];
        }
    }
    !lines.is_empty()
}
fn area(s: &Shape) -> f64 {
    fn ring(r: &[Point]) -> f64 {
        let p = r[0];
        r.windows(2)
            .map(|w| (w[0].x - p.x) * (w[1].y - p.y) - (w[1].x - p.x) * (w[0].y - p.y))
            .sum::<f64>()
            .abs()
    }
    ring(&s.points) - s.holes.iter().map(|h| ring(h)).sum::<f64>()
}
fn kec(clause: &'static str) -> Citation {
    cite("KEC", clause, "2026-01-05", Notice)
}
fn electrical(c: &mut Check, all: &[&Shape], sheets: &[&CollectedSheet]) -> bool {
    let (mm, l) = (c.mm, c.l);
    let mut ran = false;
    let mut rooms = std::collections::BTreeMap::new();
    let mut missing = false;
    for t in sheets.iter().flat_map(|s| &s.texts) {
        let name = t.content.to_ascii_uppercase();
        let bath = ["욕실", "샤워실", "BATH", "SHOWER"]
            .iter()
            .any(|w| name.contains(w));
        if !bath
            && !["화장실", "TOILET", "WC", "RESTROOM"]
                .iter()
                .any(|w| name.contains(w))
        {
            continue;
        }
        let room = all
            .iter()
            .enumerate()
            .filter(|(_, s)| {
                matches!(s.entity.role, RoomBoundary | ArchWall | StructWall) && inside(s, t.pos)
            })
            .min_by(|(_, a), (_, b)| area(a).total_cmp(&area(b)));
        if let Some((i, _)) = room {
            let entry = rooms.entry(i).or_insert((bath, t.source));
            if bath && !entry.0 || bath == entry.0 && t.source == all[i].entity.source {
                *entry = (bath, t.source);
            }
        } else {
            missing = true
        }
    }
    if missing {
        c.cover(
            8,
            false,
            l(
                "습식실 이름을 둘러싼 닫힌 실 경계 없음",
                "No closed room boundary enclosing wet-room label",
            ),
        )
    }
    for (i, (bath, source)) in rooms {
        let room = all[i];
        let mut group = vec![room];
        for &e in all
            .iter()
            .filter(|e| e.entity.role == ElecOutlet || bath && e.entity.role == ElecSwitch)
        {
            ran = true;
            let p = center(e);
            if !inside(room, p) {
                continue;
            }
            if e.entity.role == ElecOutlet {
                group.push(e);
                continue;
            }
            let it = c.item(8, &[room, e], p, PremiseThreshold, Some(source));
            it.consult_trades = vec![Arch, Elec];
            it.fact = l(
                "욕실·샤워실 내부 점멸기",
                "Switch inside bath or shower room",
            )
            .into();
            it.missing_info.push(l("회로 종류", "Circuit type").into());
            it.question = l(
                "점멸기를 밖으로 옮기거나 KEC 241.14 소세력 회로 예외를 적용할 수 있나요?",
                "Move the switch outside or confirm the KEC 241.14 low-power circuit exception?",
            )
            .into();
            it.citations = vec![kec("234.6의 4"), kec("241.14")];
        }
        if group.len() > 1 {
            let it = c.item(8, &group, center(group[1]), CoordinationQuery, Some(source));
            it.hit_count = group.len() - 1;
            it.consult_trades = vec![Arch, Elec];
            it.fact = format!(
                "{} × {}",
                l("습식실 내부 콘센트", "Wet-room outlets"),
                it.hit_count
            );
            it.missing_info.push(
                l(
                    "감전보호 방식 및 방적 사양",
                    "Shock protection and splash rating",
                )
                .into(),
            );
            it.question = l(
                "15mA·0.03s 누전차단기, 3kVA 이하 절연변압기 또는 누전차단기 부착 콘센트 중 하나와 접지극 방적형 사양을 확인했나요?",
                "Confirm a 15mA·0.03s RCD, ≤3kVA isolation transformer or RCD-equipped outlet, plus grounded splash-proof construction?",
            ).into();
            it.citations = vec![kec("234.5의 1 \"라\"")];
        }
    }
    for &a in all.iter().filter(|s| {
        matches!(
            s.entity.role,
            GasMeter | GasJoint | ElecTray | ElecConduit | ElecRoom
        )
    }) {
        for &b in all {
            let limit = match (a.entity.role, b.entity.role) {
                (GasMeter | GasJoint, ElecMeterSwitchgear) => 600.,
                (GasMeter, ElecSwitch | ElecOutlet) => 300.,
                (GasJoint, ElecSwitch | ElecOutlet) => 150.,
                (ElecTray | ElecConduit, WetPipe | GasPipe) | (ElecRoom, WetPipe) => 0.,
                _ => continue,
            };
            ran = true;
            let d = center(a).dist(center(b)) / mm;
            let p = if limit > 0. {
                if d >= limit {
                    continue;
                }
                center(a)
            } else {
                let Some(p) = overlap(a, b) else { continue };
                p
            };
            let it = c.item(8, &[a, b], p, CoordinationQuery, None);
            it.consult_trades = vec![Elec, Mech];
            if limit > 0. {
                it.fact = format!(
                    "{} {d:.2} mm < {limit} mm",
                    l("가스·전기 기기 평면 거리", "Gas/electrical plan distance")
                );
                it.missing_info.push(
                    l(
                        "실제 이격거리와 이음 방식",
                        "Actual clearance and joint type",
                    )
                    .into(),
                );
                it.question = l(
                    "3차원 이격거리와 용접 이음부 제외 여부를 확인했나요?",
                    "Check 3D separation and the welded-joint exemption?",
                )
                .into();
                it.citations = vec![kec("232.3.7의 3 \"바\"")];
            } else if a.entity.role == ElecRoom {
                it.fact = l(
                    "전기실과 급배수관이 평면에서 겹침",
                    "Wet pipe overlaps electrical room in plan",
                )
                .into();
                it.missing_info.push(
                    l(
                        "배관 높이와 누수 대책",
                        "Pipe elevation and leak protection",
                    )
                    .into(),
                );
                it.question = l(
                    "누수·침수 방지 성능을 어떻게 확보하나요?",
                    "How is protection against leaks and flooding achieved?",
                )
                .into();
                it.citations = vec![cite(
                    "KDS 32 10 11",
                    "4.1.2(3), 4.2.2(5), 4.5.2(1)",
                    "2026-03-01",
                    DesignStandard,
                )];
            } else {
                it.fact = l("배선과 배관이 평면에서 교차", "Wiring crosses pipe in plan").into();
                it.missing_info.push(
                    l(
                        "높이 및 결로 대책",
                        "Elevations and condensation protection",
                    )
                    .into(),
                );
                it.question = l(
                    "비접촉과 결로 방지 대책을 확인할까요?",
                    "Check non-contact and condensation protection?",
                )
                .into();
                it.citations = vec![kec("232.3.7의 2 \"마\""), kec("232.3.7의 3 \"나\"")];
            }
        }
    }
    ran
}

// The chord must continue both end segments in opposite directions.
fn facing(s: &Shape) -> impl Iterator<Item = (Point, Point)> {
    edges(s)
        .flat_map(|(a, b)| [(a, b), (b, a)])
        .filter(|(_, p)| s.closed || Some(p) == s.points.first() || Some(p) == s.points.last())
}
fn gap(a: &Shape, b: &Shape, eps: f64) -> Option<(Point, Point)> {
    let extends = |x: Point, p: Point, q: Point| geom::boundary_distance(p, &[x, q]) <= eps;
    for (x, p) in facing(a) {
        for (y, q) in facing(b) {
            if p.dist(q) > eps && extends(x, p, q) && extends(y, q, p) {
                return Some((p, q));
            }
        }
    }
    None
}
fn insulation(c: &mut Check, all: &[&Shape], sheets: &[&CollectedSheet]) -> bool {
    let (mm, l) = (c.mm, c.l);
    let runs: Vec<_> = all
        .iter()
        .copied()
        .filter(|s| s.entity.role == Insul)
        .collect();
    for (i, &a) in runs.iter().enumerate() {
        for &b in &runs[i + 1..] {
            if a.entity.layer != b.entity.layer
                || a.entity.source != b.entity.source
                || overlap(a, b).is_some()
            {
                continue;
            }
            let Some((p, q)) = gap(a, b, 1e-3 * mm) else {
                continue;
            };
            let crosses = |s: &Shape| {
                inside(s, p) || inside(s, q) || edges(s).any(|e| intersect((p, q), e).is_some())
            };
            if runs.iter().any(|&s| {
                s.entity.layer == a.entity.layer
                    && s.entity.source == a.entity.source
                    && !std::ptr::eq(s, a)
                    && !std::ptr::eq(s, b)
                    && crosses(s)
            }) {
                continue;
            }
            let mid = Point::new(p.x.midpoint(q.x), p.y.midpoint(q.y));
            let it = c.item(9, &[a, b], mid, CoordinationQuery, None);
            it.fact = format!(
                "{} {} mm",
                l("단열 불연속", "Insulation gap"),
                p.dist(q) / mm
            );
            let mut context = std::collections::BTreeSet::new();
            let mut openings = vec![];
            for block in sheets.iter().flat_map(|s| &s.blocks) {
                if geom::clip_segment(p, q, block.bbox).is_some() {
                    let role = match block.role {
                        ArchDoor | ArchWindow => block.role,
                        _ => classify(&block.block_name),
                    };
                    let name = match role {
                        ArchDoor => l("문", "Door"),
                        ArchWindow => l("창호", "Window"),
                        _ => continue,
                    };
                    openings.push(block);
                    context.insert(name.to_string());
                }
            }
            for &s in all.iter().filter(|s| s.entity.role != Insul && crosses(s)) {
                let name = match s.entity.role {
                    ArchDoor => l("문", "Door"),
                    ArchWindow => l("창호", "Window"),
                    Slab => l("슬래브", "Slab"),
                    StructWall => l("구조벽", "Structural wall"),
                    Column => l("기둥", "Column"),
                    Unclassified
                        if openings.iter().any(|b| {
                            b.source == s.entity.source
                                && s.entity.instance_path.starts_with(&b.instance_path)
                        }) =>
                    {
                        continue;
                    }
                    _ => {
                        context.insert(format!(
                            "{}({})",
                            l("미확인 개입 형상", "Unidentified geometry"),
                            s.entity.layer
                        ));
                        continue;
                    }
                };
                context.insert(name.into());
            }
            for note in context {
                it.fact += &format!(" · {note}")
            }
            it.missing_info
                .push(l("단열 연결 상세", "Insulation connection detail").into());
            it.question = l(
                "개구부 또는 열교 부위의 단열 연속성을 어떻게 확보하나요?",
                "How does insulation continue at openings or thermal bridges?",
            )
            .into();
            it.consult_trades = vec![Arch, Energy];
            it.citations = vec![
                cite("에너지절약설계기준", "제6조제4호나목", "2026-07-08", Notice),
                cite("KCS 41 42 01", "3.1(5)", "2021-08-13", StandardSpec),
            ];
        }
    }
    !runs.is_empty()
}

//! Bilingual coordination checklist and opt-in revision clouds.
use super::types::*;
use crate::edit::EditOp;
use crate::model::Unit;
use crate::revcloud::revcloud_box_polygon;
use crate::takeoff::{Table, int, name_col, tables_xlsx_bytes, text};
use bitefoundry_xlsx::EditValue::{self, Empty, Number, Text};
use std::collections::{BTreeMap, BTreeSet};

fn table(headers: &[&str]) -> Table {
    Table {
        sheet_id: 0,
        first_col: 1,
        has_total: false,
        cols: headers.iter().map(|h| name_col(h)).collect(),
        rows: vec![],
    }
}

fn reasons(skips: &[SkippedRule]) -> EditValue {
    Text(
        skips
            .iter()
            .map(|s| format!("{} — {}", s.rule, s.reason))
            .collect::<Vec<_>>()
            .join("\n"),
    )
}

pub fn coord_xlsx_bytes_with_lang(r: &CoordReport) -> anyhow::Result<Vec<u8>> {
    use FindingKind::*;
    let c = &r.coverage;
    let tr = |en: &'static str, ko: &'static str| r.lang.pick(en, ko);
    let yes = |b| {
        text(match b {
            true => tr("Yes", "예"),
            false => tr("No", "아니요"),
        })
    };
    let kind = |k| match k {
        ConfirmedOverlap => tr("Confirmed Overlap", "확인된 겹침"),
        AlignmentMismatch => tr("Alignment Mismatch", "정렬 불일치"),
        PremiseThreshold => tr("Premise Threshold", "입력 조건별 기준 초과·미달"),
        DraftingNotice => tr("Drafting Notice", "도서 정정 안내"),
        CoordinationQuery => tr("Coordination Query", "협의 질의"),
    };
    let mut summary = table(&[tr("Key", "항목"), tr("Value", "값")]);
    summary.cols[1].width = 110.0;
    let mut row = |en, ko, value| summary.rows.push(vec![text(tr(en, ko)), value]);
    let optional = |s: &Option<String>| s.as_deref().map_or(Empty, text);
    row("Scope Notice", "범위 안내", text(r.scope_notice));
    row("File", "기준 파일", text(&r.file));
    row("Overlay File", "중첩 파일", optional(&r.overlay_file));
    row("Floor", "층", optional(&r.floor));
    row("Base Revision", "기준 개정", optional(&r.base_revision));
    let revision = optional(&r.overlay_revision);
    row("Overlay Revision", "중첩 개정", revision);
    row("Unit", "단위", text(r.unit.short_name()));
    let roles = yes(c.roles_confirmed_by_user);
    row("Roles Confirmed", "역할 확인", roles);
    row("Rules Run", "실행 규칙", Text(c.rules_run.join(", ")));
    row(
        "Rules Skipped (Missing Premises)",
        "생략 규칙 (전제 부족)",
        reasons(&c.rules_skipped_missing_premises),
    );
    row(
        "Rules Skipped (No Geometry)",
        "생략 규칙 (도형 없음)",
        reasons(&c.rules_skipped_no_geometry),
    );
    row("Checked Entities", "검토 객체 수", int(c.checked_entities));
    let layers = |names: &[String]| Text(format!("({}) {}", names.len(), names.join(", ")));
    row(
        "Base Unclassified Layers",
        "기준 미분류 레이어",
        layers(&c.base_unclassified_layers),
    );
    row(
        "Overlay Unclassified Layers",
        "중첩 미분류 레이어",
        layers(&c.overlay_unclassified_layers),
    );
    row(
        "Base Unclassified Entities",
        "기준 미분류 객체 수",
        int(c.base_unclassified_entities),
    );
    row(
        "Overlay Unclassified Entities",
        "중첩 미분류 객체 수",
        int(c.overlay_unclassified_entities),
    );
    row("Hatches Inspected", "검토 해치", int(c.hatches_inspected));
    row("Hatches Skipped", "생략 해치", int(c.hatches_skipped));
    row("Overlay Disjoint", "중첩 분리", yes(c.overlay_disjoint));
    let shift = yes(c.origin_shift_suspected.is_some());
    row("Origin Shift Suspected", "원점 이동 의심", shift);

    for k in [
        ConfirmedOverlap,
        AlignmentMismatch,
        PremiseThreshold,
        DraftingNotice,
        CoordinationQuery,
    ] {
        let count = r.items.iter().filter(|i| i.kind == k).count();
        summary.rows.push(vec![text(kind(k)), int(count)]);
    }
    let mut checklist = table(&[
        "ID",
        tr("Kind", "구분"),
        tr("Floor", "층"),
        tr("Source", "출처"),
        "X",
        "Y",
        tr("Layers", "레이어"),
        tr("Handles", "핸들"),
        tr("Observed Fact", "관찰 사실"),
        tr("Missing Info", "누락 정보"),
        tr("Question", "질의"),
        tr("Consult Trades (Draft)", "협의 공종 (초안)"),
        tr("Citations", "근거"),
        tr("Reply", "답변"),
        tr("Responder", "답변자"),
        tr("Reply Date", "답변일"),
        tr("Status", "상태"),
    ]);
    let mut refs = table(&[
        tr("Authority", "법령·기준"),
        tr("Clause", "조항"),
        tr("Effective Date", "시행일"),
        tr("Strength", "근거 유형"),
    ]);
    let banner = text(tr("SCOPE", "범위 안내"));
    let coverage = Text(format!(
        "{} {} / {} {} / {} {}",
        tr("Rules run", "실행 규칙"),
        c.rules_run.len(),
        tr("Skipped", "생략"),
        c.rules_skipped_missing_premises.len() + c.rules_skipped_no_geometry.len(),
        tr("Unclassified entities", "미분류 객체"),
        c.base_unclassified_entities + c.overlay_unclassified_entities
    ));
    checklist.cols[8].width = 110.0;
    checklist.cols[9].width = 68.0;
    let mut scope = vec![Empty; 8];
    scope[0] = banner.clone();
    scope.extend([text(r.scope_notice), coverage.clone()]);
    checklist.rows.push(scope);
    refs.cols[1].width = 110.0;
    refs.rows.push(vec![banner, text(r.scope_notice), coverage]);

    let mut citations = BTreeSet::<&Citation>::new();
    for i in &r.items {
        let source = match i.source {
            CoordSource::Base => tr("Base", "기준"),
            CoordSource::Overlay => tr("Overlay", "중첩"),
            CoordSource::Cross => tr("Cross", "도면 간"),
        };
        let trades = i
            .consult_trades
            .iter()
            .map(|t| match t {
                Trade::Arch => tr("Architecture", "건축"),
                Trade::Struct => tr("Structure", "구조"),
                Trade::Mech => tr("Mechanical", "기계"),
                Trade::Elec => tr("Electrical", "전기"),
                Trade::Fire => tr("Fire protection", "소방"),
                Trade::Energy => tr("Energy", "에너지"),
            })
            .collect::<Vec<_>>();
        citations.extend(&i.citations);
        let cites = i
            .citations
            .iter()
            .map(|c| format!("{} {}", c.authority, c.clause))
            .collect::<Vec<_>>();
        let [x, y] = i.point.map_or([Empty, Empty], |p| p.map(Number));
        checklist.rows.push(vec![
            int(i.id),
            text(kind(i.kind)),
            optional(&i.floor),
            text(source),
            x,
            y,
            Text(i.layers.join(", ")),
            Text(i.handles.join(", ")),
            text(&i.fact),
            Text(i.missing_info.join("\n")),
            text(&i.question),
            Text(trades.join(", ")),
            Text(cites.join("\n")),
            Empty,
            Empty,
            Empty,
            text(tr("Open", "미확인")),
        ]);
    }
    for c in citations {
        use RuleStrength::*;
        let strength = match c.strength {
            Statute => tr("Statute", "법령"),
            Notice => tr("Notice", "고시"),
            FireTechCode => tr("Fire Safety Technical Code", "화재안전기술기준"),
            DesignStandard => tr("Design Standard", "설계기준"),
            StandardSpec => tr("Standard Specification", "표준시방서"),
            Geometric => tr("Geometric", "기하 기준"),
            UserSpec => tr("User Specification", "사용자 시방"),
        };
        refs.rows.push(vec![
            text(c.authority),
            text(c.clause),
            text(c.effective_date),
            text(strength),
        ]);
    }
    tables_xlsx_bytes(vec![
        ("Summary & Coverage", summary),
        ("Coordination Checklist", checklist),
        ("Statutory References", refs),
    ])
}

pub fn coord_revcloud_ops(
    report: &CoordReport,
    drawing_unit: Unit,
    selected: &[SelectedCoordItem],
    layer: Option<&str>,
    color: Option<&str>,
) -> Result<Vec<EditOp>, RevcloudError> {
    use RevcloudError::{BadRequest, Conflict};
    let mut selections = BTreeMap::new();
    for s in selected {
        if s.fingerprint.is_empty()
            || selections
                .insert(s.id, &s.fingerprint)
                .is_some_and(|old| old != &s.fingerprint)
        {
            return Err(BadRequest(format!(
                "Expected one fingerprint for item {}",
                s.id
            )));
        }
    }
    let mm = Unit::Millimeters.scale_to(drawing_unit);
    let mut ops = Vec::new();
    for (id, fp) in selections {
        let item = report
            .items
            .iter()
            .find(|i| i.id == id)
            .ok_or_else(|| BadRequest(format!("Unknown item {id}")))?;
        let bbox = item
            .bbox
            .ok_or_else(|| BadRequest(format!("Item {id} has no geometry")))?;
        if &item.fingerprint != fp {
            return Err(Conflict(format!(
                "Item {id} changed. Run coordination again."
            )));
        }
        let padding = (bbox.max_side() * 0.15).max(250.0 * mm);
        ops.push(EditOp::AddRevcloud {
            points: revcloud_box_polygon(bbox, padding).to_vec(),
            layer: layer.unwrap_or("A-COORD-MARK").to_owned(),
            arc_length: None,
            bulge: None,
            color: Some(color.unwrap_or("aci:1").to_owned()),
            tag: Some(format!("COORD-{id}")),
            text_height: Some(2.5 * mm),
        });
    }
    Ok(ops)
}

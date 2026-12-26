use acadrust::{EntityType, types::Vector3};
use anyhow::Result;
use cad::edit::{EditSession, layer_style};
use cad::model::Unit;
use cad::script::run_script;

fn blank() -> EditSession {
    EditSession::new_blank(Unit::Millimeters)
}

fn model(session: &EditSession) -> Vec<&EntityType> {
    session.doc().model_space_entities().collect()
}

#[test]
fn mixed_script_is_a_single_revision() -> Result<()> {
    let mut s = blank();
    let script = r#"; several commands refer to earlier creations
_-LAYER M "Steel; framing"

LINE 1,2,3 @10,0 @5<90

PLINE 0,0 10,0 10,4 C
RECTANG 2,3 @4,2
POINT 7,8
MOVE L  0,0 100,0
-MTEXT 3,4 2.5 80 "Note  1; keep \Pline 2"
CIRCLE 0,0 D 12
-BLOCK "Round bar" 0,0 LAST

-INSERT "Round bar" 20,30 2 2 45
-PURGE A * N
AUDIT Y
"#;
    let (report, edit) = run_script(&mut s, script)?;
    let edit = edit.unwrap();
    assert_eq!(report.lines_processed, 16);
    assert_eq!(report.commands_run, 12);
    assert_eq!(report.created_handles.len(), 9);
    assert_eq!(report.modified_handles, report.created_handles[4..5]);
    assert_eq!(report.erased_handles, report.created_handles[6..7]);
    assert_eq!(edit.created_handles.len(), 8);
    assert_eq!(edit.removed_handles, report.erased_handles);
    assert!(edit.dirty && edit.can_undo && !edit.can_redo);
    assert_eq!(s.current_rev_id(), 1);
    let entities = model(&s);
    let [
        EntityType::Line(a),
        EntityType::Line(b),
        EntityType::LwPolyline(pl),
        EntityType::LwPolyline(rect),
        EntityType::Point(pt),
        EntityType::MText(mt),
        EntityType::Insert(_),
        EntityType::Insert(_),
    ] = entities.as_slice()
    else {
        panic!("unexpected model")
    };
    assert_eq!(a.start, Vector3::new(1., 2., 0.));
    assert_eq!(a.end, b.start);
    assert_eq!(b.end, Vector3::new(11., 7., 0.));
    assert!(pl.is_closed && rect.is_closed);
    assert_eq!((pl.vertices.len(), rect.vertices.len()), (3, 4));
    assert_eq!(pt.location, Vector3::new(107., 8., 0.));
    assert_eq!(mt.insertion_point, Vector3::new(3., 4., 0.));
    assert_eq!((mt.height, mt.rectangle_width), (2.5, 80.));
    assert_eq!(mt.value, r"Note  1; keep \Pline 2");
    assert_eq!(mt.common.layer, "Steel; framing");
    assert_eq!(pt.common.layer, mt.common.layer);
    assert!(s.doc().block_records.contains("Round bar"));
    s.undo()?;
    assert!(model(&s).is_empty());
    assert!(s.doc().layers.get("Steel; framing").is_none());
    assert!(!s.dirty() && !s.can_undo());
    s.redo()?;
    assert_eq!(model(&s).len(), 8);
    Ok(())
}

#[test]
fn read_only_preserves_clean_and_dirty_redo_history() -> Result<()> {
    let mut s = blank();
    let script = "; skip me\r\n\r\n_ZOOM E\r\nREGEN\r\nAUDIT N";
    run_script(&mut s, "PO 2,2")?;
    s.undo()?;
    let (r, e) = run_script(&mut s, script)?;
    assert!(e.is_none() && !s.dirty() && s.can_redo() && !s.can_undo());
    assert_eq!(
        (r.lines_processed, r.commands_run, r.ops_applied),
        (5, 3, 0)
    );
    s.redo()?;
    run_script(&mut s, "PO 3,4")?;
    s.undo()?;
    for script in [
        "",
        ";comment\n\n",
        script,
        "Z A Z W 0,0 10,10 RE FILEDIA 0 CMDECHO 0 OSMODE 1 ORTHOMODE 0\n-UNITS 2 4 1 0 0 N\nLIMITS 0,0 100,100",
        "AUDIT Y",
    ] {
        assert!(run_script(&mut s, script)?.1.is_none());
        assert!(s.dirty() && s.can_redo() && s.can_undo());
        assert_eq!(s.current_rev_id(), 1);
    }
    let (r, e) = run_script(&mut s, "QSAVE\nSAVE")?;
    assert_eq!(r.warnings.len(), 2);
    assert!(e.is_none());
    s.redo()?;
    assert_eq!(model(&s).len(), 2);
    Ok(())
}

#[test]
fn failure_on_line_twelve_leaves_no_changes_or_history() -> Result<()> {
    let mut s = blank();
    run_script(&mut s, "POINT 2,3")?;
    s.undo()?;
    let script = "POINT 0,0\n".repeat(11) + "CIRCLE 0,0 -3";
    let error = run_script(&mut s, &script).unwrap_err();
    assert_eq!(
        error.to_string(),
        "line 12 (CIRCLE): expected positive radius"
    );
    for (script, prefix) in [
        ("line @1,1 0,0", "line 1 (LINE):"),
        ("PL 5,5\n@4<bad", "line 2 (PL):"),
        ("C\n; center\nnan,0 3", "line 3 (C):"),
        ("-layer M \"unfinished", "line 1 (LAYER):"),
        ("PO 0,0\nMOVE L 0,0 1,1", "line 2 (MOVE):"),
        ("PO 1,2\nE FFFFFF", "line 2 (E):"),
        ("MT 0,0 2 80 text\n(foo)", "line 2 ((FOO)):"),
        ("LA M Temp\nBOGUS", "line 2 (BOGUS):"),
        (
            "LA M Temp\n-INSERT Missing 0,0 1 1 0",
            "line 2 (INSERT): no block named Missing",
        ),
        ("PO 0,0\nAUDIT\nbad", "line 3 (AUDIT):"),
        ("A 0,0 1,1 2,2", "line 1 (A):"),
    ] {
        let msg = run_script(&mut s, script).unwrap_err().to_string();
        assert!(msg.starts_with(prefix), "{msg}");
        assert!(!s.dirty() && !s.can_undo() && s.can_redo());
        assert_eq!(s.current_rev_id(), 0);
        assert!(model(&s).is_empty());
        assert!(s.doc().layers.get("Temp").is_none());
    }
    s.redo()?;
    assert_eq!(model(&s).len(), 1);
    Ok(())
}

#[test]
fn prompts_preserve_text_and_ignore_comments_elsewhere() -> Result<()> {
    let mut s = blank();
    let script = "dt 1,2 3 45 a; b  c\n-text\n2,3\n4\n0\n; literal text\nmt 4,0 H 3 W 7\n\"사이  ; space\"\nC 1,1 R 5; comment\n; ignore\nPO @2<180";
    let (r, _) = run_script(&mut s, script)?;
    assert_eq!(r.commands_run, 5);
    let entities = model(&s);
    let [
        EntityType::Text(a),
        EntityType::Text(b),
        EntityType::MText(c),
        EntityType::Circle(circle),
        EntityType::Point(p),
    ] = entities.as_slice()
    else {
        panic!()
    };
    assert_eq!(a.value, "a; b  c");
    assert_eq!(b.value, "; literal text");
    assert_eq!(c.value, "사이  ; space");
    assert_eq!(circle.radius, 5.);
    assert!((p.location.x + 1.).abs() < 1e-12 && (p.location.y - 1.).abs() < 1e-12);
    Ok(())
}

#[test]
fn arcs_hatches_and_dimensions_are_real_entities() -> Result<()> {
    let mut s = blank();
    let script = "A C 1,2 3,2 1,4\nARC 2,0 0,-2 -2,0\n-HATCH SOLID 0,0 4,0 0,2 C\n\
        H ANSI31 2 45 0,0 2,0 2,2 0,2\n\n\
        REC 0,0 5,5\nH SOLID S LAST\n\n\
        DLI 0,0 10,0 0,2\nDAL 0,0 1,1 0,3\nDRA 0,0 0,5\nDDI -5,0 5,0\n\
        DAN 0,0 2,0 0,2 1,1\nCIRCLE 0,0 10\nDIMRADIUS L  10,0";
    let (r, _) = run_script(&mut s, script)?;
    assert_eq!(r.ops_applied, 13);
    let entities = model(&s);
    let [
        EntityType::Arc(a),
        EntityType::Arc(b),
        EntityType::Hatch(_),
        EntityType::Hatch(_),
        EntityType::LwPolyline(_),
        EntityType::Hatch(_),
        ..,
    ] = entities.as_slice()
    else {
        panic!()
    };
    assert_eq!((a.center, a.radius), (Vector3::new(1., 2., 0.), 2.));
    assert!((a.end_angle.to_degrees() - 90.).abs() < 1e-10);
    assert_eq!((b.center, b.radius), (Vector3::ZERO, 2.));
    assert!((b.start_angle.abs().to_degrees() - 180.).abs() < 1e-10);
    assert_eq!(
        entities
            .iter()
            .filter(|e| matches!(e, EntityType::Dimension(_)))
            .count(),
        6
    );
    Ok(())
}

#[test]
fn successive_selections_see_staged_edits() -> Result<()> {
    let mut s = blank();
    let (r, _) = run_script(&mut s, "L 0,0 10,0\n\nPO 0,1")?;
    let a = &r.created_handles[0];
    let b = &r.created_handles[1];
    let (r, e) = run_script(
        &mut s,
        &format!(
            "m {a} {b}\n\n0,0 @2,1\nCO PREVIOUS  0,0 3,0\nRO LAST  0,0 90\nSC P  0,0 2\nMI L  0,0 1,0 N\nE L\n\n"
        ),
    )?;
    assert_eq!(r.commands_run, 6);
    assert_eq!(r.erased_handles, r.created_handles[2..]);
    assert_eq!(e.unwrap().modified_handles, [a.clone(), b.clone()]);
    let entities = model(&s);
    let [
        EntityType::Line(line),
        EntityType::Point(p),
        EntityType::Line(copy),
        EntityType::Point(q),
    ] = entities.as_slice()
    else {
        panic!()
    };
    assert_eq!(line.start, Vector3::new(2., 1., 0.));
    assert_eq!(p.location, Vector3::new(2., 2., 0.));
    assert_eq!(copy.start, Vector3::new(5., 1., 0.));
    assert!((q.location.x + 4.).abs() < 1e-10 && (q.location.y - 10.).abs() < 1e-10);
    run_script(&mut s, "ALIGN ALL  0,0 1,0 1,0 3,0  Y\nERASE ALL")?;
    assert!(model(&s).is_empty());
    s.undo()?;
    assert_eq!(model(&s).len(), 4);
    Ok(())
}

#[test]
fn curve_edits_accept_handles_and_pick_points() -> Result<()> {
    let mut s = blank();
    let (r, _) = run_script(&mut s, "LINE 0,0 10,0 10,10\n\n")?;
    let a = &r.created_handles[0];
    let b = &r.created_handles[1];
    run_script(&mut s, &format!("FILLET R 2 {a} 1,0 {b} 10,9"))?;
    assert!(matches!(model(&s)[2], EntityType::Arc(_)));
    s.undo()?;
    run_script(&mut s, "CHA D 1 2 ALL")?;
    assert_eq!(model(&s).len(), 3);
    s.undo()?;
    run_script(&mut s, "J ALL\n\nX LAST\n\nO 1 L  20,2")?;
    assert_eq!(model(&s).len(), 3);
    Ok(())
}

#[test]
fn layers_and_viewports_commit_even_without_model_edits() -> Result<()> {
    let mut s = blank();
    let (r, edit) = run_script(
        &mut s,
        "-LAYER N unused M Wall C 2 Wall L DASHED Wall LW 0.25 Wall OFF Wall F Wall\n\nLA S 0\n\n",
    )?;
    assert!(edit.is_some() && r.created_handles.is_empty());
    let layer = s.doc().layers.get("Wall").unwrap();
    assert!(layer.flags.off && layer.flags.frozen);
    assert_eq!(
        layer_style(s.doc(), "Wall").unwrap(),
        ("0.25".into(), "DASHED".into())
    );
    run_script(
        &mut s,
        "LA ON Wall T Wall S Wall\n\nPURGE\n-Layout N Sheet\nMV Sheet 0,0 100,80\nLAYOUT C Sheet Second\nLAYOUT R Second Third\nLAYOUT D Third",
    )?;
    assert_eq!(s.doc().header.current_layer_name, "Wall");
    assert!(s.doc().layers.get("unused").is_none());
    assert!(
        s.doc()
            .entities()
            .any(|e| matches!(e,EntityType::Viewport(v) if v.width==100. && v.height==80.))
    );
    s.undo()?;
    assert!(s.doc().layers.get("unused").is_some());
    assert_eq!(s.doc().header.current_layer_name, "0");
    Ok(())
}

#[test]
fn aliases_and_identity_edits_do_not_consume_the_next_command_or_redo() -> Result<()> {
    let mut s = blank();
    let (r, _) = run_script(&mut s, "LA M Outline\nL 1,2 3,4 \nC 7,8 1\n")?;
    assert_eq!(r.commands_run, 3);
    assert!(matches!(
        model(&s).as_slice(),
        [EntityType::Line(_), EntityType::Circle(_)]
    ));
    s.mark_saved();
    run_script(&mut s, "PO 0,0")?;
    s.undo()?;
    let (r, e) = run_script(
        &mut s,
        "LA S Outline ON Outline\n\nM L  1,1 1,1\nRO P  0,0 360\nSC P  0,0 1",
    )?;
    assert_eq!(r.ops_applied, 0);
    assert!(e.is_none() && !s.dirty() && s.can_redo());
    s.redo()?;
    assert_eq!(model(&s).len(), 3);
    Ok(())
}

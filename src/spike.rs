use std::collections::BTreeMap;
use std::fs;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::time::Instant;

use acadrust::{CadDocument, DwgReadOptions, DwgReader, DxfReader, Entity, EntityType};
use anyhow::{Context, Result, bail};

use crate::spatial::{Aabb, Affine2d, FlatBvh, Point};

pub fn run_spike(fixtures_dir: &Path) -> Result<()> {
    let synth_dir = fixtures_dir.join("synth");
    fs::create_dir_all(&synth_dir)?;

    println!("=== PHASE 0 SPIKE: acadrust =0.6.9 ===");
    println!();

    // 1. Real open-licensed DWG/DXF corpus + bridge sample
    run_open_corpus(fixtures_dir)?;
    println!();

    // 2. DWG vs ASCII DXF vs Binary DXF parity
    run_dwg_dxf_parity(fixtures_dir)?;
    println!();

    // 3. Bridge pier DXF ground truth check
    run_bridge_ground_truth(&fixtures_dir.join("local/sample-bridge-pier.dxf"))?;
    println!();

    // 4. Synthetic torture tests: Korean CP949/UTF-8, nested INSERT/MINSERT, bulge, HATCH, Model/Paper
    run_korean_gate(&synth_dir)?;
    println!();
    run_geometry_torture_gate(&synth_dir, fixtures_dir)?;
    println!();

    // 5. 100k-entity synthetic + real DWG/DXF spatial index benchmark
    run_100k_benchmark(&synth_dir, fixtures_dir)?;

    Ok(())
}

fn load_doc(path: &Path) -> Result<(CadDocument, f64)> {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    let t0 = Instant::now();
    let doc = match ext.as_str() {
        "dwg" => {
            let opts = DwgReadOptions::default().without_roundtrip_data();
            let mut reader = DwgReader::from_file_with_options(path, opts)
                .with_context(|| format!("opening DWG {}", path.display()))?;
            reader
                .read()
                .with_context(|| format!("reading DWG {}", path.display()))?
        }
        "dxf" => DxfReader::from_file(path)
            .with_context(|| format!("opening DXF {}", path.display()))?
            .read()
            .with_context(|| format!("reading DXF {}", path.display()))?,
        other => bail!("unsupported extension .{other}"),
    };
    let ms = t0.elapsed().as_secs_f64() * 1000.0;
    Ok((doc, ms))
}

fn collect_cad_files(dir: &Path, out: &mut Vec<PathBuf>) -> Result<()> {
    if !dir.exists() {
        return Ok(());
    }
    let mut entries: Vec<_> = fs::read_dir(dir)?.filter_map(|e| e.ok()).collect();
    entries.sort_by_key(|e| e.path());
    for entry in entries {
        let p = entry.path();
        if p.is_dir() {
            collect_cad_files(&p, out)?;
        } else if let Some(ext) = p.extension().and_then(|e| e.to_str())
            && matches!(ext.to_ascii_lowercase().as_str(), "dwg" | "dxf")
        {
            out.push(p);
        }
    }
    Ok(())
}

fn entity_counts(doc: &CadDocument) -> (usize, BTreeMap<&'static str, usize>) {
    let mut map = BTreeMap::new();
    let mut total = 0usize;
    for e in doc.model_space_entities() {
        total += 1;
        *map.entry(e.entity_type()).or_insert(0) += 1;
    }
    (total, map)
}

fn run_open_corpus(fixtures_dir: &Path) -> Result<()> {
    println!("--- [G1] Open-Licensed DWG/DXF Corpus ---");
    let mut files = Vec::new();
    collect_cad_files(&fixtures_dir.join("open"), &mut files)?;
    collect_cad_files(&fixtures_dir.join("local"), &mut files)?;

    let mut ok_count = 0usize;
    let mut fail_count = 0usize;
    for p in &files {
        let rel = p.strip_prefix(fixtures_dir).unwrap_or(p);
        let bytes = fs::metadata(p).map(|m| m.len()).unwrap_or(0);
        match load_doc(p) {
            Ok((doc, ms)) => {
                ok_count += 1;
                let (ms_total, kinds) = entity_counts(&doc);
                let all_total = doc.entities().count();
                let blocks = doc.block_records.len();
                let layers = doc.layers.len();
                let top_kinds: Vec<String> = kinds
                    .iter()
                    .take(5)
                    .map(|(k, v)| format!("{k}:{v}"))
                    .collect();
                println!(
                    "PASS | {:<45} | {:>7.1} KB | {:>7.1} ms | {:?} | units={} | cp={} | MS={} (all={}) | blk={} lyr={} | {}",
                    rel.display(),
                    bytes as f64 / 1024.0,
                    ms,
                    doc.version,
                    doc.header.insertion_units,
                    doc.header.code_page,
                    ms_total,
                    all_total,
                    blocks,
                    layers,
                    top_kinds.join(",")
                );
            }
            Err(err) => {
                fail_count += 1;
                println!("FAIL | {:<45} | {err:#}", rel.display());
            }
        }
    }
    println!("Corpus summary: {ok_count} PASS / {fail_count} FAIL");
    Ok(())
}

fn run_dwg_dxf_parity(fixtures_dir: &Path) -> Result<()> {
    println!("--- [G1-Parity] DWG vs ASCII DXF vs Binary DXF ---");
    let pairs = [
        (
            "AC1015 (R2000)",
            "open/acadsharp-mit/sample_AC1015.dwg",
            "open/acadsharp-mit/sample_AC1015_ascii.dxf",
        ),
        (
            "AC1032 (R2018) DWG vs ASCII",
            "open/acadsharp-mit/sample_AC1032.dwg",
            "open/acadsharp-mit/sample_AC1032_ascii.dxf",
        ),
        (
            "AC1032 (R2018) DWG vs Binary",
            "open/acadsharp-mit/sample_AC1032.dwg",
            "open/acadsharp-mit/sample_AC1032_binary.dxf",
        ),
    ];
    for (label, a, b) in pairs {
        let (da, msa) = load_doc(&fixtures_dir.join(a))?;
        let (db, msb) = load_doc(&fixtures_dir.join(b))?;
        let (ta, ka) = entity_counts(&da);
        let (tb, kb) = entity_counts(&db);
        let mut diffs = Vec::new();
        for k in ka.keys().chain(kb.keys()) {
            let va = ka.get(k).copied().unwrap_or(0);
            let vb = kb.get(k).copied().unwrap_or(0);
            if va != vb {
                diffs.push(format!("{k}:{va}!={vb}"));
            }
        }
        diffs.sort();
        diffs.dedup();
        println!(
            "{} | A={ta} ({msa:.1}ms) vs B={tb} ({msb:.1}ms) | diffs={}",
            label,
            if diffs.is_empty() {
                "EXACT MATCH".to_string()
            } else {
                diffs.join(", ")
            }
        );
    }
    Ok(())
}

/// Exact arc length and signed shoelace area for a 2D `LwPolyline` segment with bulge.
fn bulge_segment_length_and_area_delta(p0: Point, p1: Point, bulge: f64) -> (f64, f64) {
    let chord = p0.dist(p1);
    let trap_area = 0.5 * (p0.x * p1.y - p1.x * p0.y);
    if bulge.abs() < 1e-12 || chord < 1e-12 {
        return (chord, trap_area);
    }
    let theta = 4.0 * bulge.atan(); // signed sweep angle (-2pi..2pi)
    let half = theta * 0.5;
    let radius = (chord * 0.5) / half.sin().abs();
    let arc_len = radius * theta.abs();
    // Circular segment area between chord and arc, signed with bulge (positive = CCW bulge to the right of chord -> adds area for CCW loop)
    let seg_area = 0.5 * radius * radius * (theta - theta.sin());
    (arc_len, trap_area + seg_area)
}

fn lwpolyline_length_and_area(pts: &[(Point, f64)], closed: bool) -> (f64, f64) {
    if pts.len() < 2 {
        return (0.0, 0.0);
    }
    let segs = if closed { pts.len() } else { pts.len() - 1 };
    let mut len = 0.0;
    let mut signed_area = 0.0;
    for i in 0..segs {
        let (p0, b) = pts[i];
        let (p1, _) = pts[(i + 1) % pts.len()];
        let (l, da) = bulge_segment_length_and_area_delta(p0, p1, b);
        len += l;
        signed_area += da;
    }
    (len, if closed { signed_area.abs() } else { 0.0 })
}

fn run_bridge_ground_truth(path: &Path) -> Result<()> {
    println!("--- [G1-Bridge] sample-bridge-pier.dxf Ground Truth ---");
    let (doc, ms) = load_doc(path)?;
    let (total, kinds) = entity_counts(&doc);
    let mut outline_len = 0.0;
    let mut outline_area = 0.0;
    let mut footing_area = 0.0;
    let mut first_closed_area = None;
    for e in doc.model_space_entities() {
        let layer = e.layer();
        match e {
            EntityType::Line(l) => {
                let d = Point::new(l.start.x, l.start.y).dist(Point::new(l.end.x, l.end.y));
                if layer == "OUTLINE" {
                    outline_len += d;
                }
            }
            EntityType::LwPolyline(pl) => {
                let pts: Vec<(Point, f64)> = pl
                    .vertices
                    .iter()
                    .map(|v| (Point::new(v.location.x, v.location.y), v.bulge))
                    .collect();
                let (len, area) = lwpolyline_length_and_area(&pts, pl.is_closed);
                if pl.is_closed && first_closed_area.is_none() {
                    first_closed_area = Some(area);
                }
                if layer == "OUTLINE" {
                    outline_len += len;
                    outline_area += area;
                } else if layer == "FOOTING" {
                    footing_area += area;
                }
            }
            _ => {}
        }
    }
    println!(
        "Loaded in {ms:.2}ms | units={} | total={total} | kinds={kinds:?}",
        doc.header.insertion_units
    );
    println!(
        "OUTLINE len={outline_len:.6} | OUTLINE closed area={outline_area:.6} | FOOTING closed area={footing_area:.6} | first_closed={first_closed_area:?}"
    );
    Ok(())
}

/// Encode a minimal CP949 table for our Korean torture test words so we don't need an external crate in Phase 0.
fn write_korean_cp949_dxf(path: &Path) -> Result<()> {
    let mut buf: Vec<u8> = Vec::new();
    let header = "0\r\nSECTION\r\n2\r\nHEADER\r\n9\r\n$ACADVER\r\n1\r\nAC1015\r\n9\r\n$DWGCODEPAGE\r\n3\r\nANSI_949\r\n9\r\n$INSUNITS\r\n70\r\n4\r\n0\r\nENDSEC\r\n0\r\nSECTION\r\n2\r\nENTITIES\r\n";
    buf.extend_from_slice(header.as_bytes());

    // Raw CP949 bytes:
    // "교각" = B1 B3 B0 A2
    // "균열" = B1 D5 BF AD
    // "철근노출" = C3 B6 B1 D9 B3 EB C3 E2
    buf.extend_from_slice(b"0\r\nTEXT\r\n8\r\n");
    buf.extend_from_slice(&[0xB1, 0xB3, 0xB0, 0xA2]); // layer "교각"
    buf.extend_from_slice(b"\r\n10\r\n0.0\r\n20\r\n0.0\r\n40\r\n2.5\r\n1\r\n");
    buf.extend_from_slice(&[0xB1, 0xD5, 0xBF, 0xAD]); // "균열"
    buf.extend_from_slice(b" 0.3mm\r\n");

    // TEXT with \M+3xxxx (EUC-KR hex for "교각" = B1B3, B0A2) and \U+XXXX ("가" = AC00)
    buf.extend_from_slice(
        b"0\r\nTEXT\r\n8\r\n0\r\n10\r\n10.0\r\n20\r\n0.0\r\n40\r\n2.5\r\n1\r\n\\M+3B1B3\\M+3B0A2 \\U+AC00\r\n",
    );

    // MTEXT with raw CP949 "철근노출"
    buf.extend_from_slice(b"0\r\nMTEXT\r\n8\r\n0\r\n10\r\n20.0\r\n20\r\n0.0\r\n40\r\n2.5\r\n1\r\n");
    buf.extend_from_slice(&[0xC3, 0xB6, 0xB1, 0xD9, 0xB3, 0xEB, 0xC3, 0xE2]);
    buf.extend_from_slice(b"\r\n0\r\nENDSEC\r\n0\r\nEOF\r\n");

    fs::write(path, buf)?;
    Ok(())
}

fn write_korean_utf8_dxf(path: &Path) -> Result<()> {
    let content = "\
0\r\nSECTION\r\n2\r\nHEADER\r\n\
9\r\n$ACADVER\r\n1\r\nAC1032\r\n\
9\r\n$INSUNITS\r\n70\r\n4\r\n\
0\r\nENDSEC\r\n\
0\r\nSECTION\r\n2\r\nENTITIES\r\n\
0\r\nTEXT\r\n8\r\n외벽_구조\r\n10\r\n0.0\r\n20\r\n0.0\r\n40\r\n2.5\r\n1\r\n교각 균열 0.3mm\r\n\
0\r\nMTEXT\r\n8\r\n주석\r\n10\r\n10.0\r\n20\r\n0.0\r\n40\r\n2.5\r\n1\r\n{\\fMalgun Gothic;철근노출 \\P박리 1.2m2 \\U+D55C\\U+AE00}\r\n\
0\r\nENDSEC\r\n0\r\nEOF\r\n";
    fs::write(path, content.as_bytes())?;
    Ok(())
}

fn run_korean_gate(synth_dir: &Path) -> Result<()> {
    println!("--- [G2] Korean Encoding Gate (CP949 / UTF-8 / \\M+3 / \\U+) ---");
    let cp949_path = synth_dir.join("korean_cp949.dxf");
    let utf8_path = synth_dir.join("korean_utf8.dxf");
    write_korean_cp949_dxf(&cp949_path)?;
    write_korean_utf8_dxf(&utf8_path)?;

    for (name, p) in [
        ("CP949 (AC1015)", cp949_path),
        ("UTF-8 (AC1032)", utf8_path),
    ] {
        let (doc, ms) = load_doc(&p)?;
        println!(
            "{name} loaded in {ms:.2}ms | code_page={}",
            doc.header.code_page
        );
        for e in doc.model_space_entities() {
            match e {
                EntityType::Text(t) => {
                    println!("  TEXT  layer={:?} value={:?}", t.layer(), t.value);
                }
                EntityType::MText(m) => {
                    let parsed = acadrust::entities::mtext_format::parse_mtext(&m.value, true);
                    println!(
                        "  MTEXT layer={:?} raw={:?} plain={:?}",
                        m.layer(),
                        m.value,
                        parsed.to_plain_text()
                    );
                }
                _ => {}
            }
        }
    }
    Ok(())
}

fn write_torture_geom_dxf(path: &Path) -> Result<()> {
    // 1. Block INNER (basepoint 1,2): LINE from (1,2) to (4,6)
    // 2. Block OUTER (basepoint 0,0): INSERT INNER at (10,20), sx=-2, sy=3, rot=90deg
    // 3. Model space:
    //    - INSERT OUTER at (100,50), sx=1, sy=1, rot=0
    //    - MINSERT INNER at (0,0), 3 cols x 2 rows, col_spacing=10, row_spacing=20
    //    - LWPOLYLINE semicircle: (0,0) bulge=+1 -> (2,0) bulge=0 (open chord=2 -> arc length = pi)
    //    - LWPOLYLINE closed circle from 2 semicircles: (0,0) b=+1 -> (2,0) b=+1 (closed -> len=2pi, area=pi)
    //    - HATCH 10x10 outer square + 2x2 inner hole -> exact area = 96.0
    //    - Paper space LINE (67=1) -> must NOT appear in model_space_entities()!
    let content = "\
0\r\nSECTION\r\n2\r\nHEADER\r\n\
9\r\n$ACADVER\r\n1\r\nAC1027\r\n\
9\r\n$INSUNITS\r\n70\r\n4\r\n\
0\r\nENDSEC\r\n\
0\r\nSECTION\r\n2\r\nBLOCKS\r\n\
0\r\nBLOCK\r\n8\r\n0\r\n2\r\nINNER\r\n70\r\n0\r\n10\r\n1.0\r\n20\r\n2.0\r\n30\r\n0.0\r\n\
0\r\nLINE\r\n8\r\n0\r\n10\r\n1.0\r\n20\r\n2.0\r\n11\r\n4.0\r\n21\r\n6.0\r\n\
0\r\nENDBLK\r\n8\r\n0\r\n\
0\r\nBLOCK\r\n8\r\n0\r\n2\r\nOUTER\r\n70\r\n0\r\n10\r\n0.0\r\n20\r\n0.0\r\n30\r\n0.0\r\n\
0\r\nINSERT\r\n8\r\n0\r\n2\r\nINNER\r\n10\r\n10.0\r\n20\r\n20.0\r\n41\r\n-2.0\r\n42\r\n3.0\r\n50\r\n90.0\r\n\
0\r\nENDBLK\r\n8\r\n0\r\n\
0\r\nENDSEC\r\n\
0\r\nSECTION\r\n2\r\nENTITIES\r\n\
0\r\nINSERT\r\n8\r\nBLK\r\n2\r\nOUTER\r\n10\r\n100.0\r\n20\r\n50.0\r\n41\r\n1.0\r\n42\r\n1.0\r\n50\r\n0.0\r\n\
0\r\nINSERT\r\n8\r\nGRID\r\n2\r\nINNER\r\n10\r\n0.0\r\n20\r\n0.0\r\n41\r\n1.0\r\n42\r\n1.0\r\n50\r\n0.0\r\n70\r\n3\r\n71\r\n2\r\n44\r\n10.0\r\n45\r\n20.0\r\n\
0\r\nLWPOLYLINE\r\n8\r\nARC_OPEN\r\n90\r\n2\r\n70\r\n0\r\n10\r\n0.0\r\n20\r\n0.0\r\n42\r\n1.0\r\n10\r\n2.0\r\n20\r\n0.0\r\n\
0\r\nLWPOLYLINE\r\n8\r\nARC_CLOSED\r\n90\r\n2\r\n70\r\n1\r\n10\r\n0.0\r\n20\r\n0.0\r\n42\r\n1.0\r\n10\r\n2.0\r\n20\r\n0.0\r\n42\r\n1.0\r\n\
0\r\nHATCH\r\n8\r\nSLAB\r\n2\r\nSOLID\r\n70\r\n1\r\n71\r\n0\r\n91\r\n2\r\n\
92\r\n3\r\n72\r\n0\r\n73\r\n1\r\n93\r\n4\r\n\
10\r\n0.0\r\n20\r\n0.0\r\n10\r\n10.0\r\n20\r\n0.0\r\n10\r\n10.0\r\n20\r\n10.0\r\n10\r\n0.0\r\n20\r\n10.0\r\n97\r\n0\r\n\
92\r\n18\r\n72\r\n0\r\n73\r\n1\r\n93\r\n4\r\n\
10\r\n4.0\r\n20\r\n4.0\r\n10\r\n6.0\r\n20\r\n4.0\r\n10\r\n6.0\r\n20\r\n6.0\r\n10\r\n4.0\r\n20\r\n6.0\r\n97\r\n0\r\n\
75\r\n0\r\n76\r\n1\r\n98\r\n0\r\n\
0\r\nLINE\r\n67\r\n1\r\n8\r\nPAPER_ONLY\r\n10\r\n0.0\r\n20\r\n0.0\r\n11\r\n999.0\r\n21\r\n999.0\r\n\
0\r\nENDSEC\r\n0\r\nEOF\r\n";
    fs::write(path, content.as_bytes())?;
    Ok(())
}

fn run_geometry_torture_gate(synth_dir: &Path, fixtures_dir: &Path) -> Result<()> {
    println!("--- [G3 & G5] Nested INSERT / MINSERT / Bulge / HATCH / PaperSpace ---");
    let p = synth_dir.join("torture_geom.dxf");
    write_torture_geom_dxf(&p)?;
    let (doc, ms) = load_doc(&p)?;
    println!("torture_geom.dxf loaded in {ms:.2}ms");

    let mut paper_leaked = false;
    for e in doc.model_space_entities() {
        if e.layer() == "PAPER_ONLY" {
            paper_leaked = true;
        }
        match e {
            EntityType::Insert(ins) => {
                let cols = ins.column_count.max(1);
                let rows = ins.row_count.max(1);
                let placements = usize::from(cols) * usize::from(rows);
                println!(
                    "  INSERT layer={} block={} origin=({},{}) scale=({},{}) rot_rad={:.4} grid={}x{} (placements={}) spacing=({},{})",
                    ins.layer(),
                    ins.block_name,
                    ins.insert_point.x,
                    ins.insert_point.y,
                    ins.x_scale(),
                    ins.y_scale(),
                    ins.rotation,
                    cols,
                    rows,
                    placements,
                    ins.column_spacing,
                    ins.row_spacing
                );
                if ins.block_name == "OUTER" {
                    // Walk OUTER -> INNER -> LINE using Affine2d
                    let outer_base = doc
                        .block_records
                        .get("OUTER")
                        .map(|b| Point::new(b.base_point.x, b.base_point.y))
                        .unwrap_or(Point::ZERO);
                    let m_outer = Affine2d::from_insert(
                        Point::new(ins.insert_point.x, ins.insert_point.y),
                        outer_base,
                        ins.x_scale(),
                        ins.y_scale(),
                        ins.rotation,
                    );
                    for sub in doc.entities_in_block("OUTER") {
                        if let EntityType::Insert(sub_ins) = sub {
                            let inner_base = doc
                                .block_records
                                .get(&sub_ins.block_name)
                                .map(|b| Point::new(b.base_point.x, b.base_point.y))
                                .unwrap_or(Point::ZERO);
                            let m_inner = Affine2d::from_insert(
                                Point::new(sub_ins.insert_point.x, sub_ins.insert_point.y),
                                inner_base,
                                sub_ins.x_scale(),
                                sub_ins.y_scale(),
                                sub_ins.rotation,
                            );
                            let total_xform = m_inner.then(m_outer);
                            for leaf in doc.entities_in_block(&sub_ins.block_name) {
                                if let EntityType::Line(line) = leaf {
                                    let p0 =
                                        total_xform.apply(Point::new(line.start.x, line.start.y));
                                    let p1 = total_xform.apply(Point::new(line.end.x, line.end.y));
                                    // Expected:
                                    // start (1,2) == base -> local (0,0) -> outer (10,20) -> world (110, 70)
                                    // end (4,6) -> (3,4) -> scale (-6,12) -> rot +90 (-12,-6) -> + (10,20) = (-2,14) -> + (100,50) = (98,64)
                                    let ok = (p0.x - 110.0).abs() < 1e-9
                                        && (p0.y - 70.0).abs() < 1e-9
                                        && (p1.x - 98.0).abs() < 1e-9
                                        && (p1.y - 64.0).abs() < 1e-9;
                                    println!(
                                        "    Nested LINE world: ({:.3},{:.3})->({:.3},{:.3}) | expected (110,70)->(98,64) | {}",
                                        p0.x,
                                        p0.y,
                                        p1.x,
                                        p1.y,
                                        if ok { "PASS" } else { "FAIL" }
                                    );
                                }
                            }
                        }
                    }
                }
            }
            EntityType::LwPolyline(pl) => {
                let pts: Vec<(Point, f64)> = pl
                    .vertices
                    .iter()
                    .map(|v| (Point::new(v.location.x, v.location.y), v.bulge))
                    .collect();
                let (len, area) = lwpolyline_length_and_area(&pts, pl.is_closed);
                println!(
                    "  LWPOLYLINE layer={} closed={} len={len:.6} (pi={:.6}) area={area:.6}",
                    pl.layer(),
                    pl.is_closed,
                    std::f64::consts::PI
                );
            }
            EntityType::Hatch(h) => {
                let area = h.area();
                let ok = area.is_some_and(|a| (a - 96.0).abs() < 1e-6);
                println!(
                    "  HATCH layer={} paths={} acadrust_area={area:?} (expected 96.0) | {}",
                    h.layer(),
                    h.paths.len(),
                    if ok { "PASS" } else { "FAIL" }
                );
            }
            _ => {}
        }
    }
    println!(
        "  PaperSpace isolation: {}",
        if paper_leaked {
            "FAIL (PAPER_ONLY leaked into model_space_entities)"
        } else {
            "PASS"
        }
    );

    // Check real ezdxf HATCH fixtures
    for rel in [
        "open/ezdxf-mit/clockwise_arcs_hatch.dxf",
        "open/ezdxf-mit/hatches_1.dxf",
        "open/ezdxf-mit/hatch_issues.dxf",
    ] {
        let (hdoc, _) = load_doc(&fixtures_dir.join(rel))?;
        let mut hcount = 0usize;
        let mut some_area = 0usize;
        let mut total_area = 0.0;
        for e in hdoc.model_space_entities() {
            if let EntityType::Hatch(h) = e {
                hcount += 1;
                if let Some(a) = h.area()
                    && a.is_finite()
                {
                    some_area += 1;
                    total_area += a;
                }
            }
        }
        println!(
            "  Real HATCH {rel}: hatches={hcount}, area_computed={some_area}, sum_area={total_area:.3}"
        );
    }
    Ok(())
}

fn write_bench_100k_dxf(path: &Path) -> Result<()> {
    let mut f = std::io::BufWriter::new(fs::File::create(path)?);
    write!(
        f,
        "0\r\nSECTION\r\n2\r\nHEADER\r\n9\r\n$ACADVER\r\n1\r\nAC1027\r\n9\r\n$INSUNITS\r\n70\r\n4\r\n0\r\nENDSEC\r\n0\r\nSECTION\r\n2\r\nENTITIES\r\n"
    )?;
    // 100,000 entities across 100,000 mm x 100,000 mm floorplan
    // 70,000 LINE + 15,000 LWPOLYLINE (4-vertex rooms/columns) + 10,000 CIRCLE + 5,000 TEXT
    for i in 0..70_000u32 {
        let x = f64::from((i % 500) * 200);
        let y = f64::from((i / 500) * 700);
        write!(
            f,
            "0\r\nLINE\r\n8\r\nA-WALL\r\n10\r\n{x}\r\n20\r\n{y}\r\n11\r\n{}\r\n21\r\n{}\r\n",
            x + 180.0,
            y + if i % 2 == 0 { 0.0 } else { 150.0 }
        )?;
    }
    for i in 0..15_000u32 {
        let x = f64::from((i % 250) * 400);
        let y = f64::from((i / 250) * 1600);
        write!(
            f,
            "0\r\nLWPOLYLINE\r\n8\r\nS-COL\r\n90\r\n4\r\n70\r\n1\r\n10\r\n{x}\r\n20\r\n{y}\r\n10\r\n{}\r\n20\r\n{y}\r\n10\r\n{}\r\n20\r\n{}\r\n10\r\n{x}\r\n20\r\n{}\r\n",
            x + 60.0,
            x + 60.0,
            y + 60.0,
            y + 60.0
        )?;
    }
    for i in 0..10_000u32 {
        let x = f64::from((i % 200) * 500) + 100.0;
        let y = f64::from((i / 200) * 2000) + 100.0;
        write!(
            f,
            "0\r\nCIRCLE\r\n8\r\nM-FIXT\r\n10\r\n{x}\r\n20\r\n{y}\r\n40\r\n25.0\r\n"
        )?;
    }
    for i in 0..5_000u32 {
        let x = f64::from((i % 100) * 1000) + 50.0;
        let y = f64::from((i / 100) * 2000) + 50.0;
        write!(
            f,
            "0\r\nTEXT\r\n8\r\nA-ANNO\r\n10\r\n{x}\r\n20\r\n{y}\r\n40\r\n30.0\r\n1\r\nRM-{i:04}\r\n"
        )?;
    }
    write!(f, "0\r\nENDSEC\r\n0\r\nEOF\r\n")?;
    f.flush()?;
    Ok(())
}

fn bench_document(label: &str, path: &Path) -> Result<()> {
    let (doc, load_ms) = load_doc(path)?;
    let t_bvh = Instant::now();
    let mut boxes = Vec::new();
    let mut world = None::<Aabb>;
    for e in doc.model_space_entities() {
        let bb = e.bounding_box();
        if bb.min.x.is_finite()
            && bb.min.y.is_finite()
            && bb.max.x.is_finite()
            && bb.max.y.is_finite()
            && bb.min.x <= bb.max.x
            && bb.min.y <= bb.max.y
        {
            let a = Aabb::new(bb.min.x, bb.min.y, bb.max.x, bb.max.y);
            boxes.push(a);
            world = Some(match world {
                Some(w) => w.union(a),
                None => a,
            });
        }
    }
    let bvh = FlatBvh::build(&boxes);
    let bvh_ms = t_bvh.elapsed().as_secs_f64() * 1000.0;
    let world = world.unwrap_or(Aabb::new(0.0, 0.0, 1.0, 1.0));

    // Full view query (LOD: >= 0.1% of view width)
    let min_ext_full = world.max_side() * 0.001;
    let t_q1 = Instant::now();
    let mut hits_full = 0usize;
    bvh.query(world, min_ext_full, &mut |_| hits_full += 1);
    let q1_us = t_q1.elapsed().as_secs_f64() * 1_000_000.0;

    // 10% zoomed viewport query (center 10% x 10%)
    let cx = (world.min_x + world.max_x) * 0.5;
    let cy = (world.min_y + world.max_y) * 0.5;
    let hw = world.width() * 0.05;
    let hh = world.height() * 0.05;
    let zoom_view = Aabb::new(cx - hw, cy - hh, cx + hw, cy + hh);
    let t_q2 = Instant::now();
    let mut hits_zoom = 0usize;
    bvh.query(zoom_view, 0.0, &mut |_| hits_zoom += 1);
    let q2_us = t_q2.elapsed().as_secs_f64() * 1_000_000.0;

    println!(
        "{:<28} | items={:>6} | load={:>7.1}ms | bvh={:>6.2}ms ({:>5} nodes) | full_lod={:>6} hits ({:>7.1}us) | zoom10%={:>5} hits ({:>6.1}us)",
        label,
        boxes.len(),
        load_ms,
        bvh_ms,
        bvh.node_count(),
        hits_full,
        q1_us,
        hits_zoom,
        q2_us
    );
    Ok(())
}

fn run_100k_benchmark(synth_dir: &Path, fixtures_dir: &Path) -> Result<()> {
    println!("--- [G4] Performance Benchmark (Load + FlatBvh + Query) ---");
    let bench_path = synth_dir.join("bench_100k.dxf");
    write_bench_100k_dxf(&bench_path)?;
    let size_mb = fs::metadata(&bench_path)?.len() as f64 / (1024.0 * 1024.0);
    println!("Generated bench_100k.dxf ({size_mb:.2} MB, 100,000 entities)");

    bench_document("synth/bench_100k.dxf", &bench_path)?;
    bench_document(
        "contoso-cc0/Ground.dwg",
        &fixtures_dir.join("open/contoso-cc0/Ground.dwg"),
    )?;
    bench_document(
        "contoso-cc0/Level_2.dwg",
        &fixtures_dir.join("open/contoso-cc0/Level_2.dwg"),
    )?;
    bench_document(
        "acadsharp/sample_AC1032.dwg",
        &fixtures_dir.join("open/acadsharp-mit/sample_AC1032.dwg"),
    )?;
    bench_document(
        "ezdxf/3_us_main.dxf",
        &fixtures_dir.join("open/ezdxf-mit/3_us_main.dxf"),
    )?;
    Ok(())
}

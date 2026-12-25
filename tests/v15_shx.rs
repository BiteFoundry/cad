#[path = "../src/shx.rs"]
mod shx;

// v0.15 SHX stroke fonts: synthetic `shapes`, `unifont`, and `bigfont` files, every pen command, and
// the registry a text style's fonts are looked up in. No font file is bundled.

use std::f64::consts::FRAC_PI_8;

use shx::{
    ShxFont, ShxStrokes, clear_shx_registry, layout_text_with_fonts, register_shx_bytes,
    registered_shx_names, shape_text_strokes,
};

type Point = (f64, f64);

/// A record of a font: an empty shape name, the bytecode, and the end of the shape.
fn glyph(codes: &[u8]) -> Vec<u8> {
    [&[0][..], codes, &[0]].concat()
}

/// Shape 0 of a font: its name, then what describes it.
fn info(tail: &[u8]) -> Vec<u8> {
    [&b"TEST\0"[..], tail].concat()
}

fn u16s(values: &[u16]) -> Vec<u8> {
    values.iter().flat_map(|v| v.to_le_bytes()).collect()
}

/// `AutoCAD-86 shapes`: `first, last, count`, the index, then the records.
fn shapes_file(version: &str, records: &[(u16, Vec<u8>)]) -> Vec<u8> {
    let mut file = format!("AutoCAD-86 shapes {version}\r\n\x1A").into_bytes();
    let numbers = || records.iter().map(|(number, _)| *number);
    let (first, last) = (numbers().min().unwrap_or(0), numbers().max().unwrap_or(0));
    file.extend(u16s(&[first, last, records.len() as u16]));
    for (number, record) in records {
        file.extend(u16s(&[*number, record.len() as u16]));
    }
    for (_, record) in records {
        file.extend(record);
    }
    file
}

/// A text font of 10 units above the baseline with the given glyphs.
fn shapes_font(glyphs: &[(u16, &[u8])]) -> ShxFont {
    let mut records = vec![(0, info(&[10, 2, 0, 0]))];
    records.extend(glyphs.iter().map(|(number, codes)| (*number, glyph(codes))));
    ShxFont::parse(&shapes_file("1.0", &records)).expect("a shapes font")
}

/// `AutoCAD-86 unifont` as files have it: a 4-byte count, the length of shape 0 and shape 0, then
/// `(number, length, record)` for the others.
fn unifont_file(info: &[u8], records: &[(u16, Vec<u8>)]) -> Vec<u8> {
    let mut file = b"AutoCAD-86 unifont 1.0\r\n\x1A".to_vec();
    file.extend((records.len() as u32 + 1).to_le_bytes());
    file.extend(u16s(&[info.len() as u16]));
    file.extend(info);
    for (number, record) in records {
        file.extend(u16s(&[*number, record.len() as u16]));
        file.extend(record);
    }
    file
}

/// `AutoCAD-86 bigfont`: the size of a directory entry (as compiled files have it, when
/// `entry_size`), the counts, the lead-byte ranges, a directory with one unused slot, the records.
fn bigfont_file(entry_size: bool, ranges: &[(u16, u16)], records: &[(u16, Vec<u8>)]) -> Vec<u8> {
    let mut file = b"AutoCAD-86 bigfont 1.0\r\n\x1A".to_vec();
    if entry_size {
        file.extend(u16s(&[8]));
    }
    file.extend(u16s(&[records.len() as u16 + 1, ranges.len() as u16]));
    for (start, end) in ranges {
        file.extend(u16s(&[*start, *end]));
    }
    let mut offset = file.len() + (records.len() + 1) * 8;
    file.extend([0; 8]);
    for (number, record) in records {
        file.extend(u16s(&[*number, record.len() as u16]));
        file.extend((offset as u32).to_le_bytes());
        offset += record.len();
    }
    for (_, record) in records {
        file.extend(record);
    }
    file
}

/// The Korean lead bytes of CP949.
const KOREAN: [(u16, u16); 1] = [(0x81, 0xFE)];
/// `가` and `나` in CP949.
const GA: u16 = 0xB0A1;
const NA: u16 = 0xB3AA;

/// A Korean Big Font of 20 units: `가` is named by its own two bytes and rises 20, `나` runs 10
/// along the baseline, and the single-byte `A` rises 10. Each advances 20.
fn korean_bigfont(entry_size: bool) -> ShxFont {
    let ga = [
        &[0xB0, 0xA1, 0][..],
        &[1, 8, 0, 20, 2, 8, 20, -20i8 as u8, 0],
    ]
    .concat();
    let records = [
        (0, info(&[20, 0, 0, 0])),
        (GA, ga),
        (NA, glyph(&[1, 0xA0, 2, 0xA0])),
        (0x41, glyph(&[1, 0xA4, 2, 8, 20, -10i8 as u8])),
    ];
    ShxFont::parse(&bigfont_file(entry_size, &KOREAN, &records)).expect("a Big Font")
}

/// The text at the height of the font, so that the strokes are in font units.
fn strokes(font: &ShxFont, text: &str) -> ShxStrokes {
    layout_text_with_fonts(text, font.above(), 1.0, Some(font), None, "")
}

fn close(a: Point, b: Point) -> bool {
    (a.0 - b.0).abs() < 1e-9 && (a.1 - b.1).abs() < 1e-9
}

/// The segments are one unbroken arc around `center` from `start` to `end`, through `via`.
fn assert_arc(
    segments: &[(Point, Point)],
    center: Point,
    radius: f64,
    [start, via, end]: [Point; 3],
) {
    assert!(close(segments[0].0, start), "starts at {:?}", segments[0].0);
    let last = segments[segments.len() - 1].1;
    assert!(close(last, end), "ends at {last:?}");
    for pair in segments.windows(2) {
        assert_eq!(pair[0].1, pair[1].0, "the arc is one chain");
    }
    for (_, point) in segments {
        let distance = (point.0 - center.0).hypot(point.1 - center.1);
        assert!((distance - radius).abs() < 1e-9, "{point:?} is on the arc");
    }
    assert!(
        segments.iter().any(|(_, point)| close(*point, via)),
        "passes through {via:?}"
    );
}

#[test]
fn shapes_font_lays_out_exact_segments_width_and_ascent() {
    // L: up 8 with the pen a shape starts with, then pen up to the next origin, 6 along.
    let font = shapes_font(&[(u16::from(b'L'), &[0x84, 2, 8, 6, -8i8 as u8])]);
    assert_eq!(font.above(), 10.0);

    let text = layout_text_with_fonts("LL", 5.0, 1.0, Some(&font), None, "");
    assert_eq!(
        text.segments,
        [((0.0, 0.0), (0.0, 4.0)), ((3.0, 0.0), (3.0, 4.0))]
    );
    assert_eq!((text.width, text.ascent), (6.0, 5.0));

    // The width factor stretches X only: the strokes, the advance, and the width.
    let wide = layout_text_with_fonts("LL", 5.0, 2.0, Some(&font), None, "");
    assert_eq!(
        wide.segments,
        [((0.0, 0.0), (0.0, 4.0)), ((6.0, 0.0), (6.0, 4.0))]
    );
    assert_eq!((wide.width, wide.ascent), (12.0, 5.0));

    // A character without a glyph is left out, and so is a line break.
    assert_eq!(strokes(&font, "L?\nL").width, 12.0);
    assert_eq!(
        strokes(&font, ""),
        layout_text_with_fonts("", 10.0, 1.0, None, None, "")
    );
}

#[test]
fn shapes_1_1_and_named_shapes_parse_like_1_0() {
    let records = [
        (0, info(&[10, 2, 0, 0])),
        (65, [&b"BOX\0"[..], &[0x20, 0]].concat()),
    ];
    let font = ShxFont::parse(&shapes_file("1.1", &records)).expect("shapes 1.1");
    assert_eq!(strokes(&font, "A").segments, [((0.0, 0.0), (2.0, 0.0))]);

    // A shape file has no shape 0 and is drawn in its own units.
    let shape_file = ShxFont::parse(&shapes_file("1.0", &records[1..])).expect("a shape file");
    assert_eq!(shape_file.above(), 1.0);
}

#[test]
fn vector_bytes_use_the_sixteen_shx_directions() {
    let codes: Vec<u8> = (0x20..=0x2F).collect();
    let font = shapes_font(&[(65, &codes)]);
    let steps = [
        (2.0, 0.0),
        (2.0, 1.0),
        (2.0, 2.0),
        (1.0, 2.0),
        (0.0, 2.0),
        (-1.0, 2.0),
        (-2.0, 2.0),
        (-2.0, 1.0),
        (-2.0, 0.0),
        (-2.0, -1.0),
        (-2.0, -2.0),
        (-1.0, -2.0),
        (0.0, -2.0),
        (1.0, -2.0),
        (2.0, -2.0),
        (2.0, -1.0),
    ];
    let mut at = (0.0, 0.0);
    let expected: Vec<(Point, Point)> = steps
        .iter()
        .map(|(dx, dy)| {
            let from = at;
            at = (at.0 + dx, at.1 + dy);
            (from, at)
        })
        .collect();
    assert_eq!(strokes(&font, "A").segments, expected);
}

#[test]
fn scale_stack_and_displacement_commands_move_the_pen() {
    let font = shapes_font(&[(
        65,
        &[
            4, 2, 0x10, // twice the length: to (2, 0)
            3, 4, 0x10, // a quarter of that: to (2.5, 0)
            5,    // remember (2.5, 0)
            9, 2, 2, -2i8 as u8, 2, 0, 0, // to (3.5, 1), to (2.5, 2)
            6, // back to (2.5, 0) without a stroke
            2, 8, 4, 0, // pen up to (4.5, 0)
            1, 8, 0, -4i8 as u8, // down to (4.5, -2)
            15, 0x10, // an undefined command is skipped: to (5, -2)
        ],
    )]);
    let a = strokes(&font, "A");
    assert_eq!(
        a.segments,
        [
            ((0.0, 0.0), (2.0, 0.0)),
            ((2.0, 0.0), (2.5, 0.0)),
            ((2.5, 0.0), (3.5, 1.0)),
            ((3.5, 1.0), (2.5, 2.0)),
            ((4.5, 0.0), (4.5, -2.0)),
            ((4.5, -2.0), (5.0, -2.0)),
        ]
    );
    assert_eq!(a.width, 5.0);
}

#[test]
fn vertical_only_commands_are_skipped_with_their_arguments() {
    // Each command after 14 is left out whole, so the one vector after them starts at the origin.
    let font = shapes_font(&[(
        65,
        &[
            14, 8, 5, 5, // a displacement
            14, 9, 1, 1, 2, 2, 0, 0, // displacements
            14, 10, 3, 0x02, // an octant arc
            14, 11, 0, 0, 0, 3, 0x02, // a fractional arc
            14, 12, 4, 0, 127, // a bulge
            14, 13, 4, 0, 127, 2, 2, 0, 0, 0, // bulges
            14, 7, 66, // a subshape
            14, 4, 3, // a scale
            14, 0x55, // a vector
            14, 2, // pen up
            0x10,
        ],
    )]);
    assert_eq!(strokes(&font, "A").segments, [((0.0, 0.0), (1.0, 0.0))]);
}

#[test]
fn octant_arcs_turn_both_ways_from_any_octant() {
    // From octant 0 over 2 octants: a quarter circle around (-2, 0), up to (-2, 2).
    let font = shapes_font(&[
        (65, &[10, 2, 0x02]),
        // The same clockwise, written like every negative argument: down to (-2, -2).
        (66, &[10, 2, -0x02i8 as u8]),
        // Clockwise from octant 4, where the pen is left of the center (2, 0): up to (2, 2).
        (67, &[10, 2, -0x42i8 as u8]),
        // No octants is all 8, and the vector after it starts where the circle closed.
        (68, &[10, 2, 0x00, 2, 0x30]),
        // The radius follows the scale.
        (69, &[4, 2, 10, 1, 0x02]),
    ]);
    let (cos, sin) = (2.0 * FRAC_PI_8.cos(), 2.0 * FRAC_PI_8.sin());

    let a = strokes(&font, "A").segments;
    assert_eq!(a.len(), 8, "chords of 11.25 degrees");
    assert_arc(
        &a,
        (-2.0, 0.0),
        2.0,
        [(0.0, 0.0), (cos - 2.0, sin), (-2.0, 2.0)],
    );
    let b = strokes(&font, "B").segments;
    assert_arc(
        &b,
        (-2.0, 0.0),
        2.0,
        [(0.0, 0.0), (cos - 2.0, -sin), (-2.0, -2.0)],
    );
    let c = strokes(&font, "C").segments;
    assert_arc(
        &c,
        (2.0, 0.0),
        2.0,
        [(0.0, 0.0), (2.0 - cos, sin), (2.0, 2.0)],
    );

    let d = strokes(&font, "D");
    assert_eq!(d.segments.len(), 32);
    assert_arc(
        &d.segments,
        (-2.0, 0.0),
        2.0,
        [(0.0, 0.0), (-4.0, 0.0), (0.0, 0.0)],
    );
    assert!((d.width - 3.0).abs() < 1e-9, "the pen is back at the start");

    let e = strokes(&font, "E").segments;
    assert_arc(
        &e,
        (-2.0, 0.0),
        2.0,
        [(0.0, 0.0), (cos - 2.0, sin), (-2.0, 2.0)],
    );
}

#[test]
fn fractional_arcs_start_and_end_inside_their_octants() {
    let font = shapes_font(&[
        // No offsets and a 2-byte radius: the octant arc of radius 2.
        (65, &[11, 0, 0, 0, 2, 0x02]),
        // From 22.5 to 67.5 degrees: half an octant in, and half of the second octant.
        (66, &[11, 128, 128, 0, 2, 0x02]),
        // The high byte of the radius counts 256.
        (67, &[3, 128, 11, 0, 0, 1, 0, 0x02]),
    ]);
    let (cos, sin) = (2.0 * FRAC_PI_8.cos(), 2.0 * FRAC_PI_8.sin());

    let a = strokes(&font, "A").segments;
    assert_arc(
        &a,
        (-2.0, 0.0),
        2.0,
        [(0.0, 0.0), (cos - 2.0, sin), (-2.0, 2.0)],
    );

    // The pen is at 22.5 degrees of a circle around (-cos, -sin), and stops at 67.5.
    let b = strokes(&font, "B").segments;
    assert_eq!(b.len(), 4);
    let diagonal = 2.0 * std::f64::consts::FRAC_1_SQRT_2;
    assert_arc(
        &b,
        (-cos, -sin),
        2.0,
        [
            (0.0, 0.0),
            (diagonal - cos, diagonal - sin),
            (sin - cos, cos - sin),
        ],
    );

    let c = strokes(&font, "C").segments;
    assert_arc(
        &c,
        (-2.0, 0.0),
        2.0,
        [(0.0, 0.0), (cos - 2.0, sin), (-2.0, 2.0)],
    );
}

#[test]
fn bulge_segments_are_arcs_to_the_exact_displacement() {
    let font = shapes_font(&[
        // 127 is a counterclockwise semicircle, which runs below a chord drawn to the right.
        (65, &[12, 4, 0, 127]),
        (66, &[12, 4, 0, -127i8 as u8]),
        // A straight piece, a semicircle, and the end of the list in 2 bytes, then a vector.
        (67, &[13, 2, 0, 0, 2, 0, 127, 0, 0, 0x10]),
        // A quarter of the full bulge of a chord of 4 rises 0.5.
        (68, &[12, 4, 0, 32]),
    ]);

    let a = strokes(&font, "A");
    assert_eq!(a.segments.len(), 16);
    assert_arc(
        &a.segments,
        (2.0, 0.0),
        2.0,
        [(0.0, 0.0), (2.0, -2.0), (4.0, 0.0)],
    );
    assert_eq!(
        a.segments[15].1,
        (4.0, 0.0),
        "the end is the displacement itself"
    );
    assert_eq!(a.width, 4.0);

    let b = strokes(&font, "B").segments;
    assert_arc(&b, (2.0, 0.0), 2.0, [(0.0, 0.0), (2.0, 2.0), (4.0, 0.0)]);

    let c = strokes(&font, "C").segments;
    assert_eq!(c[0], ((0.0, 0.0), (2.0, 0.0)));
    assert_arc(
        &c[1..c.len() - 1],
        (3.0, 0.0),
        1.0,
        [(2.0, 0.0), (3.0, -1.0), (4.0, 0.0)],
    );
    assert_eq!(c[c.len() - 1], ((4.0, 0.0), (5.0, 0.0)));

    let d = strokes(&font, "D").segments;
    let rise = 2.0 * 32.0 / 127.0;
    let radius = (4.0 + rise * rise) / (2.0 * rise);
    assert_arc(
        &d,
        (2.0, radius - rise),
        radius,
        [(0.0, 0.0), (2.0, -rise), (4.0, 0.0)],
    );
}

#[test]
fn subshapes_continue_the_pen_and_stop_at_depth_16() {
    let font = shapes_font(&[
        (65, &[0x20]),
        // A subshape draws from the caller's pen at the caller's scale and leaves the pen there.
        (66, &[4, 2, 7, 65, 0x14]),
        // A shape that calls itself: 17 runs, the first and its 16 subshapes.
        (67, &[0x10, 7, 67]),
        // Two shapes that call each other twice over.
        (68, &[7, 69, 7, 69]),
        (69, &[7, 68, 7, 68]),
        // A subshape the font does not have draws nothing.
        (70, &[7, 99, 0x10]),
    ]);
    assert_eq!(
        strokes(&font, "B").segments,
        [((0.0, 0.0), (4.0, 0.0)), ((4.0, 0.0), (4.0, 2.0))]
    );

    let cycle = strokes(&font, "C");
    let steps: Vec<(Point, Point)> = (0..17)
        .map(|i| ((f64::from(i), 0.0), (f64::from(i) + 1.0, 0.0)))
        .collect();
    assert_eq!(cycle.segments, steps);
    assert_eq!(cycle.width, 17.0);

    assert_eq!(strokes(&font, "D").segments, []);
    assert_eq!(strokes(&font, "F").segments, [((0.0, 0.0), (1.0, 0.0))]);
}

#[test]
fn shapes_fonts_draw_the_degree_plus_minus_and_diameter_symbols() {
    let font = shapes_font(&[(127, &[0x10]), (128, &[0x20]), (129, &[0x30])]);
    assert_eq!(strokes(&font, "°").width, 1.0);
    assert_eq!(strokes(&font, "±").width, 2.0);
    assert_eq!(strokes(&font, "Ø⌀").width, 6.0);
    // With a Big Font beside it, the text font still draws them.
    let big = korean_bigfont(true);
    let both = layout_text_with_fonts("±", 10.0, 1.0, Some(&font), Some(&big), "ANSI_949");
    assert_eq!(both.segments, [((0.0, 0.0), (2.0, 0.0))]);
}

#[test]
fn unifont_looks_glyphs_up_by_code_point() {
    let records = [
        (0x41, glyph(&[0x40])),
        (0xB0, glyph(&[0x14])),
        // Subshape numbers are 2 bytes, high byte first.
        (0xAC00, glyph(&[7, 0x01, 0x41, 0x14])),
        (0x0141, glyph(&[0x20])),
    ];
    let file = unifont_file(&info(&[8, 2, 0, 0, 0, 0]), &records);
    let font = ShxFont::parse(&file).expect("a unifont");
    assert_eq!(font.above(), 8.0);

    let text = layout_text_with_fonts("A°가", 4.0, 1.0, Some(&font), None, "UTF-8");
    assert_eq!(
        text.segments,
        [
            ((0.0, 0.0), (2.0, 0.0)),
            ((2.0, 0.0), (2.0, 0.5)),
            ((2.0, 0.0), (3.0, 0.0)),
            ((3.0, 0.0), (3.0, 0.5)),
        ]
    );
    assert_eq!((text.width, text.ascent), (3.0, 4.0));

    // A file cut off in a record keeps the records before it.
    let cut = ShxFont::parse(&file[..file.len() - 2]).expect("a cut unifont");
    assert_eq!(strokes(&cut, "A가").width, 4.0);
}

#[test]
fn bigfont_draws_hangul_through_cp949() {
    let primary = shapes_font(&[(65, &[0x84, 2, 8, 6, -8i8 as u8])]);
    let big = korean_bigfont(true);
    assert_eq!(big.above(), 20.0);

    // Each font is scaled by its own height: A is 8 of 10 tall, 가 is 20 of 20.
    let expected = ShxStrokes {
        segments: vec![
            ((0.0, 0.0), (0.0, 8.0)),
            ((6.0, 0.0), (6.0, 10.0)),
            ((16.0, 0.0), (21.0, 0.0)),
        ],
        width: 26.0,
        ascent: 10.0,
    };
    for code_page in ["ANSI_949", "korean", "", "UTF-8"] {
        let text =
            layout_text_with_fonts("A가나", 10.0, 1.0, Some(&primary), Some(&big), code_page);
        assert_eq!(text, expected, "code page {code_page:?}");
    }

    // The width factor stretches both fonts.
    let wide = layout_text_with_fonts("A가", 10.0, 0.5, Some(&primary), Some(&big), "ANSI_949");
    assert_eq!(
        wide.segments,
        [((0.0, 0.0), (0.0, 8.0)), ((3.0, 0.0), (3.0, 10.0))]
    );
    assert_eq!(wide.width, 8.0);

    // A code page without Hangul finds no glyph, and neither does a character the font lacks.
    let latin = layout_text_with_fonts("가", 10.0, 1.0, Some(&primary), Some(&big), "ANSI_1252");
    assert_eq!((latin.segments.len(), latin.width), (0, 0.0));
    let missing = layout_text_with_fonts("다", 10.0, 1.0, Some(&primary), Some(&big), "ANSI_949");
    assert_eq!((missing.segments.len(), missing.width), (0, 0.0));

    // Alone, the Big Font draws ASCII from its single-byte glyphs.
    let alone = layout_text_with_fonts("A가", 20.0, 1.0, None, Some(&big), "ANSI_949");
    assert_eq!(
        alone.segments,
        [((0.0, 0.0), (0.0, 10.0)), ((20.0, 0.0), (20.0, 20.0))]
    );

    // A file without the entry size before the counts reads the same.
    let plain = korean_bigfont(false);
    let text = layout_text_with_fonts("A가나", 10.0, 1.0, Some(&primary), Some(&plain), "");
    assert_eq!(text, expected);
}

#[test]
fn hangul_missing_from_the_bigfont_comes_from_a_unifont() {
    let records = [(0x41, glyph(&[0x40])), (0xB2E4, glyph(&[0x14, 2, 0x80]))];
    let unifont = ShxFont::parse(&unifont_file(&info(&[8, 2, 0, 0, 0, 0]), &records)).unwrap();
    let big = korean_bigfont(true);
    let text = layout_text_with_fonts("가다", 8.0, 1.0, Some(&unifont), Some(&big), "ANSI_949");
    assert_eq!(
        text.segments,
        [((0.0, 0.0), (0.0, 8.0)), ((8.0, 0.0), (8.0, 1.0))]
    );
    assert_eq!(text.width, 16.0);
}

#[test]
fn bigfont_primitives_are_fitted_into_their_cell() {
    // An extended Big Font of height 16 and width 8, with a primitive that runs 8 along.
    let primitive = (0x8140, glyph(&[1, 0x80]));
    // 가: the primitive at (2, 4) in a cell of 4 by 8, then a stroke from where the pen was.
    let extended = [
        (0, info(&[16, 0, 0, 8, 0])),
        primitive.clone(),
        (GA, glyph(&[7, 0, 0x81, 0x40, 2, 4, 4, 8, 1, 0x14])),
        // A subshape named by one byte continues the pen like any other.
        (NA, glyph(&[1, 7, 0x41, 0x14])),
        (0x41, glyph(&[0x20])),
    ];
    let font = ShxFont::parse(&bigfont_file(true, &KOREAN, &extended)).expect("extended");
    assert_eq!(font.above(), 16.0);
    let ga = layout_text_with_fonts("가", 16.0, 1.0, None, Some(&font), "ANSI_949");
    assert_eq!(
        ga.segments,
        [((2.0, 4.0), (6.0, 4.0)), ((0.0, 0.0), (0.0, 1.0))]
    );
    let na = layout_text_with_fonts("나", 16.0, 1.0, None, Some(&font), "ANSI_949");
    assert_eq!(
        na.segments,
        [((0.0, 0.0), (2.0, 0.0)), ((2.0, 0.0), (2.0, 1.0))]
    );

    // Any other Big Font gives a primitive a height only: here half of the font's 16.
    // Neither the glyph nor the primitive needs an initial `1` because SHX starts with pen down.
    let plain_primitive = (0x8140, glyph(&[0x80]));
    let plain = [
        (0, info(&[16, 2, 0, 0])),
        plain_primitive,
        (GA, glyph(&[7, 0, 0x81, 0x40, 2, 4, 8, 0x14])),
    ];
    let font = ShxFont::parse(&bigfont_file(true, &KOREAN, &plain)).expect("a Big Font");
    let ga = layout_text_with_fonts("가", 16.0, 1.0, None, Some(&font), "ANSI_949");
    assert_eq!(
        ga.segments,
        [((2.0, 4.0), (6.0, 4.0)), ((0.0, 0.0), (0.0, 1.0))]
    );
}

#[test]
fn only_compiled_shx_files_parse() {
    let font = shapes_file("1.0", &[(0, info(&[10, 2, 0, 0])), (65, glyph(&[0x10]))]);
    assert!(ShxFont::parse(&font).is_some());
    assert!(
        ShxFont::parse(&font[..font.len() - 1]).is_none(),
        "a cut record"
    );
    assert!(ShxFont::parse(&font[..30]).is_none(), "a cut index");
    assert!(ShxFont::parse(&shapes_file("1.0", &[(0, info(&[10, 2, 0, 0]))])).is_none());

    assert!(ShxFont::parse(b"").is_none());
    assert!(
        ShxFont::parse(b"*65,3,A\n1,020,0\n").is_none(),
        "a .shp source"
    );
    assert!(
        ShxFont::parse(&[0, 1, 0, 0, 0, 12, 0x1A, 0, 0]).is_none(),
        "a TrueType font"
    );
    assert!(ShxFont::parse(b"AutoCAD-86 newfont 1.0\r\n\x1A\x01\x00").is_none());
    assert!(ShxFont::parse(b"AutoCAD-86 unifont 1.0\r\n\x1A\x01\x00").is_none());

    // A Big Font directory that points outside the file, or into itself, is not one.
    let mut big = bigfont_file(true, &KOREAN, &[(GA, glyph(&[1, 0x10]))]);
    assert!(ShxFont::parse(&big).is_some());
    assert!(ShxFont::parse(&big[..big.len() - 1]).is_none());
    let offset = big.len() - 7;
    big[offset..offset + 4].copy_from_slice(&0x1Bu32.to_le_bytes());
    assert!(ShxFont::parse(&big).is_none());
}

/// The one test of the registry, which every test of this file would share.
#[test]
fn text_is_shaped_only_with_registered_fonts() {
    let romans = shapes_file(
        "1.0",
        &[
            (0, info(&[10, 2, 0, 0])),
            (65, glyph(&[0x84, 2, 8, 6, -8i8 as u8])),
        ],
    );
    let ga = (GA, glyph(&[1, 8, 0, 20, 2, 8, 20, -20i8 as u8]));
    let whgtxt = bigfont_file(true, &KOREAN, &[(0, info(&[20, 0, 0, 0])), ga]);
    let shape = |text, font, big_font| shape_text_strokes(text, 10.0, 1.0, font, big_font, "");

    clear_shx_registry();
    assert_eq!(registered_shx_names(), [""; 0]);
    assert_eq!(shape("A", "romans.shx", "whgtxt.shx"), None);

    // A font is known by its file name, whatever the directory, the case, or the extension.
    assert_eq!(
        register_shx_bytes(r"C:\Fonts\ROMANS.SHX", &romans).as_deref(),
        Ok("romans")
    );
    assert_eq!(registered_shx_names(), ["romans"]);
    let a = ShxStrokes {
        segments: vec![((0.0, 0.0), (0.0, 8.0))],
        width: 6.0,
        ascent: 10.0,
    };
    for font_file in ["romans.shx", "Romans", "fonts/ROMANS.shx", r"..\romans.SHX"] {
        assert_eq!(shape("A", font_file, "").as_ref(), Some(&a), "{font_file}");
    }
    assert_eq!(shape("", "romans.shx", ""), layout_only(""));
    assert_eq!(shape("A", "arial.ttf", ""), None);
    assert_eq!(shape("A", "", ""), None);

    // Hangul needs the Big Font: without it the whole text is left to the caller's TrueType font.
    assert_eq!(shape("A가", "romans.shx", "whgtxt.shx"), None);
    assert_eq!(
        register_shx_bytes("fonts/whgtxt.shx", &whgtxt).as_deref(),
        Ok("whgtxt")
    );
    assert_eq!(registered_shx_names(), ["romans", "whgtxt"]);
    let both = shape("A가", "romans.shx", "WHGTXT.SHX").expect("both fonts are registered");
    assert_eq!(
        both.segments,
        [((0.0, 0.0), (0.0, 8.0)), ((6.0, 0.0), (6.0, 10.0))]
    );
    assert_eq!((both.width, both.ascent), (16.0, 10.0));
    // One registered font of the two is enough, as long as it draws the text.
    assert_eq!(shape("A", "romans.shx", "ghs.shx").as_ref(), Some(&a));
    assert!(shape("가", "txt.shx", "whgtxt.shx").is_some());
    assert_eq!(shape("가나", "romans.shx", "whgtxt.shx"), None);
    assert_eq!(
        shape_text_strokes("가", 10.0, 1.0, "romans.shx", "whgtxt.shx", "ANSI_1252"),
        None
    );

    // What is not an SHX font is refused, and so is a font without a name.
    let refused = register_shx_bytes("arial.shx", b"\0\x01\0\0 not a font").unwrap_err();
    assert_eq!(refused, "arial.shx is not an SHX font file");
    assert!(register_shx_bytes("fonts/.shx", &romans).is_err());
    assert_eq!(registered_shx_names(), ["romans", "whgtxt"]);

    clear_shx_registry();
    assert_eq!(registered_shx_names(), [""; 0]);
    assert_eq!(shape("A", "romans.shx", "whgtxt.shx"), None);
}

/// What `shape_text_strokes` returns for a text at height 10 that needs no glyph.
fn layout_only(text: &str) -> Option<ShxStrokes> {
    Some(layout_text_with_fonts(text, 10.0, 1.0, None, None, ""))
}

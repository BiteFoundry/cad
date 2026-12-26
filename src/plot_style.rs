//! Color-based plot styles: the built-in monochrome and grayscale pens, and `.ctb` tables read by
//! `acadrust::plot_style`.

use std::sync::Arc;

use acadrust::plot_style::PlotStyleTable;
use anyhow::{Result, anyhow, bail};

use crate::model::{EffectiveStyle, Rgba};

/// The one ink of a monochrome plot.
const MONOCHROME_INK: Rgba = Rgba::rgb(0x11, 0x18, 0x27);

/// How indexed colors (ACI `1..=255`) are plotted. TrueColor is never restyled.
#[derive(Debug, Clone, Default)]
pub enum PlotStyleSpec {
    /// Object colors and lineweights as drawn.
    #[default]
    None,
    /// Every indexed color in one dark ink; object lineweights.
    Monochrome,
    /// Indexed colors as their BT.601 gray; object lineweights.
    Grayscale,
    /// Color, screening, and lineweight by ACI from a `.ctb` table.
    Table(Arc<PlotStyleTable>),
}

/// Read the `.ctb` file `name`. Named `.stb` tables are refused.
pub fn load_ctb_bytes(name: &str, bytes: &[u8]) -> Result<PlotStyleSpec> {
    let lower = name.to_ascii_lowercase();
    if lower.ends_with(".stb") {
        bail!("named STB plot styles are not supported yet; upload a .ctb table");
    }
    // `PlotStyleTable` tells the two kinds of table apart by the extension.
    let name = if lower.ends_with(".ctb") {
        name.to_owned()
    } else {
        format!("{name}.ctb")
    };
    let table = PlotStyleTable::from_bytes(name.as_str(), bytes)
        .map_err(|cause| anyhow!("cannot read {name}: {cause}"))?;
    Ok(PlotStyleSpec::Table(Arc::new(table)))
}

/// `style` as `spec` plots it on paper of color `paper_bg`, and whether it was restyled. A restyled
/// color is final: it must not be adjusted to a theme again.
pub fn apply_plot_style(
    style: &EffectiveStyle,
    spec: &PlotStyleSpec,
    paper_bg: Rgba,
) -> (EffectiveStyle, bool) {
    let mut out = style.clone();
    let Some(aci @ 1..=255) = style.aci else {
        return (out, false);
    };
    // ACI 7 is white on a dark screen and black on paper.
    let object = if aci == 7 { Rgba::BLACK } else { style.rgba };
    let rgb = match spec {
        PlotStyleSpec::None => return (out, false),
        PlotStyleSpec::Monochrome => [MONOCHROME_INK.r, MONOCHROME_INK.g, MONOCHROME_INK.b],
        PlotStyleSpec::Grayscale => {
            let (r, g, b) = (object.r, object.g, object.b);
            let gray = 0.299 * f64::from(r) + 0.587 * f64::from(g) + 0.114 * f64::from(b);
            [gray.round() as u8; 3]
        }
        PlotStyleSpec::Table(table) => {
            let color = table
                .resolve_color(aci)
                .map_or([object.r, object.g, object.b], |rgb| {
                    rgb.map(|c| (c * 255.0).round().clamp(0.0, 255.0) as u8)
                });
            if let Some(mm) = table.resolve_lineweight(aci) {
                out.lineweight_mm = mm;
            }
            // Screening thins the ink toward the paper.
            let screen = table.resolve_screening(aci);
            let blend = |c: u8, bg: u8| {
                let mixed = f32::from(c) * screen + f32::from(bg) * (1.0 - screen);
                mixed.round().clamp(0.0, 255.0) as u8
            };
            [
                blend(color[0], paper_bg.r),
                blend(color[1], paper_bg.g),
                blend(color[2], paper_bg.b),
            ]
        }
    };
    out.rgba = Rgba {
        r: rgb[0],
        g: rgb[1],
        b: rgb[2],
        a: style.rgba.a,
    };
    (out, true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::ResolvedLineType;

    fn style(aci: Option<u8>, rgba: Rgba) -> EffectiveStyle {
        EffectiveStyle {
            layer: "A".into(),
            rgba,
            aci,
            lineweight_mm: 0.25,
            linetype: ResolvedLineType::Solid,
            linetype_id: None,
            linetype_scale: 1.0,
            visible: true,
        }
    }

    /// A table whose ACI 1 plots `(10, 20, 30)` screened to 20 % with a 0.50 mm pen, after a trip
    /// through the bytes of a `.ctb` file.
    fn table() -> PlotStyleSpec {
        let mut table = PlotStyleTable::identity("test.ctb");
        let half_mm = table.lineweights.iter().position(|w| *w == 0.5).unwrap();
        let red = &mut table.aci_entries[1];
        red.color = Some([10, 20, 30]);
        red.screening = 20;
        red.lineweight = half_mm as u8 + 1;
        // The extension is added to a bare name.
        load_ctb_bytes("test", &table.to_bytes().unwrap()).unwrap()
    }

    #[test]
    fn ctb_table_sets_color_screening_and_lineweight_by_aci() {
        let spec = table();
        let PlotStyleSpec::Table(read) = &spec else {
            panic!("a table");
        };
        assert_eq!((read.name.as_str(), read.is_stb), ("test.ctb", false));

        let red = style(Some(1), Rgba::rgb(255, 0, 0));
        let (plotted, styled) = apply_plot_style(&red, &spec, Rgba::WHITE);
        assert!(styled);
        // 20 % of the pen over 80 % of white paper: light, never darker than the pen.
        assert_eq!(plotted.rgba, Rgba::rgb(206, 208, 210));
        assert_eq!(plotted.lineweight_mm, 0.5);
        assert_eq!((plotted.layer.as_str(), plotted.aci), ("A", Some(1)));
        // The paper it is screened toward is the caller's.
        let (on_black, _) = apply_plot_style(&red, &spec, Rgba::BLACK);
        assert_eq!(on_black.rgba, Rgba::rgb(2, 4, 6));

        // A color the table leaves alone keeps the object's color and lineweight.
        let yellow = style(Some(2), Rgba::rgb(255, 255, 0));
        assert_eq!(
            apply_plot_style(&yellow, &spec, Rgba::WHITE),
            (yellow, true)
        );
        // ACI 7 is drawn white and plotted black.
        let white = style(Some(7), Rgba::WHITE);
        let (plotted, styled) = apply_plot_style(&white, &spec, Rgba::WHITE);
        assert_eq!((plotted.rgba, styled), (Rgba::BLACK, true));
    }

    #[test]
    fn monochrome_and_grayscale_restyle_indexed_colors_only() {
        let mut red = style(Some(1), Rgba::rgb(255, 0, 0));
        red.rgba.a = 128;
        let (mono, styled) = apply_plot_style(&red, &PlotStyleSpec::Monochrome, Rgba::WHITE);
        assert!(styled);
        assert_eq!((mono.rgba.r, mono.rgba.g, mono.rgba.b), (0x11, 0x18, 0x27));
        assert_eq!((mono.rgba.a, mono.lineweight_mm), (128, 0.25));

        let (gray, styled) = apply_plot_style(&red, &PlotStyleSpec::Grayscale, Rgba::WHITE);
        assert!(styled);
        assert_eq!((gray.rgba.r, gray.rgba.g, gray.rgba.b), (76, 76, 76));
        assert_eq!((gray.rgba.a, gray.lineweight_mm), (128, 0.25));
        let white = style(Some(7), Rgba::WHITE);
        let (gray, _) = apply_plot_style(&white, &PlotStyleSpec::Grayscale, Rgba::WHITE);
        assert_eq!(gray.rgba, Rgba::BLACK);

        assert_eq!(
            apply_plot_style(&red, &PlotStyleSpec::None, Rgba::WHITE),
            (red, false)
        );
        // TrueColor passes through every plot style.
        let true_color = style(None, Rgba::rgb(255, 0, 0));
        let specs = [
            PlotStyleSpec::None,
            PlotStyleSpec::Monochrome,
            PlotStyleSpec::Grayscale,
            table(),
        ];
        for spec in specs {
            let plotted = apply_plot_style(&true_color, &spec, Rgba::WHITE);
            assert_eq!(plotted, (true_color.clone(), false), "{spec:?}");
        }
    }

    #[test]
    fn stb_tables_and_unreadable_bytes_are_refused() {
        let bytes = PlotStyleTable::identity("named.stb").to_bytes().unwrap();
        for name in ["named.stb", "Plan.STB"] {
            let err = load_ctb_bytes(name, &bytes).unwrap_err();
            assert_eq!(
                err.to_string(),
                "named STB plot styles are not supported yet; upload a .ctb table"
            );
        }
        let err = load_ctb_bytes("broken.ctb", b"not a plot style table").unwrap_err();
        assert!(
            err.to_string().starts_with("cannot read broken.ctb: "),
            "{err}"
        );
    }
}

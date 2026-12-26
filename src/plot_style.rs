//! Plot styles: the built-in monochrome and grayscale pens, and the color-based `.ctb` and named
//! `.stb` tables read by `acadrust::plot_style`.

use std::sync::Arc;

use acadrust::plot_style::PlotStyleTable;
use anyhow::{Result, anyhow, bail};

use crate::model::{EffectiveStyle, Rgba};

/// The one ink of a monochrome plot.
const MONOCHROME_INK: Rgba = Rgba::rgb(0x11, 0x18, 0x27);

/// How a drawing is plotted: its indexed colors (ACI `1..=255`), which leaves TrueColor as it
/// is, or under a `.stb` table whatever has a named plot style.
#[derive(Debug, Clone, Default)]
pub enum PlotStyleSpec {
    /// Object colors and lineweights as drawn.
    #[default]
    None,
    /// Every indexed color in one dark ink; object lineweights.
    Monochrome,
    /// Indexed colors as their BT.601 gray; object lineweights.
    Grayscale,
    /// Color, screening, and lineweight from a table: by ACI from a `.ctb`, and by the name of
    /// the plot style from a `.stb`.
    Table(Arc<PlotStyleTable>),
}

/// Read the plot style table in the file `name`: a named one when it ends in `.stb`, and a
/// color-based one otherwise. A `.stb` without a single plot style is refused.
pub fn load_plot_style_bytes(name: &str, bytes: &[u8]) -> Result<PlotStyleSpec> {
    let lower = name.to_ascii_lowercase();
    // `PlotStyleTable` tells the two kinds of table apart by the extension.
    let name = if lower.ends_with(".ctb") || lower.ends_with(".stb") {
        name.to_owned()
    } else {
        format!("{name}.ctb")
    };
    let table = PlotStyleTable::from_bytes(name.as_str(), bytes)
        .map_err(|cause| anyhow!("cannot read {name}: {cause}"))?;
    if table.is_stb && table.named_entries.is_empty() {
        bail!("cannot read {name}: it has no named plot styles");
    }
    Ok(PlotStyleSpec::Table(Arc::new(table)))
}

/// [`load_plot_style_bytes`], by the name it had while every table was a `.ctb`.
pub fn load_ctb_bytes(name: &str, bytes: &[u8]) -> Result<PlotStyleSpec> {
    load_plot_style_bytes(name, bytes)
}

/// `style` as `spec` plots it on paper of color `paper_bg`, and whether it was restyled. A restyled
/// color is final: it must not be adjusted to a theme again.
pub fn apply_plot_style(
    style: &EffectiveStyle,
    spec: &PlotStyleSpec,
    paper_bg: Rgba,
) -> (EffectiveStyle, bool) {
    let mut out = style.clone();
    // ACI 7 is white on a dark screen and black on paper.
    let object = if style.aci == Some(7) {
        Rgba::BLACK
    } else {
        style.rgba
    };
    // Screening thins the ink toward the paper.
    let screened = |color: [u8; 3], screen: f32| {
        let blend = |c: u8, bg: u8| {
            let mixed = f32::from(c) * screen + f32::from(bg) * (1.0 - screen);
            mixed.round().clamp(0.0, 255.0) as u8
        };
        Rgba {
            r: blend(color[0], paper_bg.r),
            g: blend(color[1], paper_bg.g),
            b: blend(color[2], paper_bg.b),
            a: style.rgba.a,
        }
    };
    if let PlotStyleSpec::Table(table) = spec
        && table.is_stb
    {
        // A named table goes by the plot style, whatever the color: TrueColor too.
        let styles = &table.named_entries;
        let entry = style.plot_style.as_deref().and_then(|name| {
            let any_case = || {
                styles
                    .iter()
                    .find(|(key, _)| key.eq_ignore_ascii_case(name))
            };
            styles
                .get(name)
                .or_else(|| any_case().map(|(_, entry)| entry))
        });
        let Some(entry) = entry else {
            return (out, false);
        };
        // Lineweight 0, and 255 of old, keep that of the object; N is entry N - 1 of the table.
        let weight = usize::from(entry.lineweight).checked_sub(1);
        let weight = weight.filter(|_| entry.lineweight != 255);
        if let Some(&mm) = weight.and_then(|at| table.lineweights.get(at)) {
            let factor = if table.apply_factor {
                table.scale_factor.max(0.0)
            } else {
                1.0
            };
            out.lineweight_mm = mm * factor;
        }
        let color = entry.color.unwrap_or([object.r, object.g, object.b]);
        out.rgba = screened(color, f32::from(entry.screening.min(100)) / 100.0);
        return (out, true);
    }
    let Some(aci @ 1..=255) = style.aci else {
        return (out, false);
    };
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
            let plotted = screened(color, table.resolve_screening(aci));
            [plotted.r, plotted.g, plotted.b]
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
    use acadrust::plot_style::PlotStyleEntry;

    use super::*;
    use crate::model::ResolvedLineType;

    fn style(aci: Option<u8>, rgba: Rgba) -> EffectiveStyle {
        EffectiveStyle {
            layer: "A".into(),
            rgba,
            aci,
            lineweight_mm: 0.25,
            linetype: ResolvedLineType::Solid,
            linetype_name: None,
            linetype_id: None,
            linetype_scale: 1.0,
            plot_style: None,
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

    /// A named table whose `Heavy` plots `(10, 20, 30)` screened to 20 % with a 0.50 mm pen,
    /// and whose `Normal` leaves everything as it is, after a trip through the bytes of a file.
    fn named_table(name: &str, scale_factor: Option<f32>) -> PlotStyleSpec {
        let mut table = PlotStyleTable::identity(name);
        table.is_stb = true;
        (table.apply_factor, table.scale_factor) =
            (scale_factor.is_some(), scale_factor.unwrap_or(3.0));
        let half_mm = table.lineweights.iter().position(|w| *w == 0.5).unwrap();
        let heavy = PlotStyleEntry {
            name: "Heavy".into(),
            color: Some([10, 20, 30]),
            screening: 20,
            lineweight: half_mm as u8 + 1,
            ..PlotStyleEntry::default()
        };
        let normal = PlotStyleEntry {
            name: "Normal".into(),
            ..PlotStyleEntry::default()
        };
        table.named_entries.insert("Heavy".into(), heavy);
        table.named_entries.insert("Normal".into(), normal);
        load_plot_style_bytes(name, &table.to_bytes().unwrap()).unwrap()
    }

    #[test]
    fn stb_table_sets_color_screening_and_lineweight_by_plot_style_name() {
        let spec = named_table("Plan.STB", None);
        let PlotStyleSpec::Table(read) = &spec else {
            panic!("a table");
        };
        // The name keeps its extension: no `.ctb` is put after it.
        assert_eq!((read.name.as_str(), read.is_stb), ("Plan.STB", true));
        assert_eq!(read.named_entries.len(), 2);

        let named = |aci, rgba, plot: Option<&str>| EffectiveStyle {
            plot_style: plot.map(Into::into),
            ..style(aci, rgba)
        };
        // The name decides, in any letter case, for an indexed color and for TrueColor alike.
        for (aci, name) in [(Some(1), "Heavy"), (None, "heavy")] {
            let red = named(aci, Rgba::rgb(255, 0, 0), Some(name));
            let (plotted, styled) = apply_plot_style(&red, &spec, Rgba::WHITE);
            assert!(styled, "{name}");
            assert_eq!(plotted.rgba, Rgba::rgb(206, 208, 210), "{name}");
            assert_eq!(plotted.lineweight_mm, 0.5, "{name}");
        }
        // A style that sets nothing keeps the color and the lineweight of the object, with
        // ACI 7 as black ink.
        let yellow = named(Some(2), Rgba::rgb(255, 255, 0), Some("Normal"));
        assert_eq!(
            apply_plot_style(&yellow, &spec, Rgba::WHITE),
            (yellow, true)
        );
        let white = named(Some(7), Rgba::WHITE, Some("Normal"));
        let (plotted, _) = apply_plot_style(&white, &spec, Rgba::WHITE);
        assert_eq!(plotted.rgba, Rgba::BLACK);
        // Without a plot style, or with one the table does not have, nothing is restyled.
        for plot in [None, Some("Gone")] {
            let red = named(Some(1), Rgba::rgb(255, 0, 0), plot);
            assert_eq!(apply_plot_style(&red, &spec, Rgba::WHITE), (red, false));
        }

        // The scale factor of the table widens its lineweights only when it is applied.
        let scaled = named_table("scaled.stb", Some(2.0));
        let red = named(Some(1), Rgba::rgb(255, 0, 0), Some("Heavy"));
        let (plotted, _) = apply_plot_style(&red, &scaled, Rgba::WHITE);
        assert_eq!(plotted.lineweight_mm, 1.0);
        // A lineweight past the end of the table keeps that of the object.
        let PlotStyleSpec::Table(table) = scaled else {
            panic!("a table");
        };
        let mut table = (*table).clone();
        table.named_entries.get_mut("Heavy").unwrap().lineweight = 200;
        let (plotted, styled) =
            apply_plot_style(&red, &PlotStyleSpec::Table(table.into()), Rgba::WHITE);
        assert_eq!((plotted.lineweight_mm, styled), (0.25, true));
    }

    #[test]
    fn unreadable_and_empty_tables_are_refused() {
        for name in ["broken.ctb", "broken.stb"] {
            for bytes in [&b"not a plot style table"[..], &[]] {
                let err = load_ctb_bytes(name, bytes).unwrap_err().to_string();
                assert!(err.starts_with(&format!("cannot read {name}: ")), "{err}");
            }
        }
        // A named table without a single plot style has nothing to plot with.
        let mut empty = PlotStyleTable::identity("empty.stb");
        empty.is_stb = true;
        let err = load_plot_style_bytes("empty.stb", &empty.to_bytes().unwrap()).unwrap_err();
        assert_eq!(
            err.to_string(),
            "cannot read empty.stb: it has no named plot styles"
        );
    }
}

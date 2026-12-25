//! The design of our own windows: their shape, their palette, and every single color.

use anyhow::Result;
use rs_ipc::config::{self, Color, Config, Design, Palette, UiConfig};
use rs_ui::theme::{self, Colors};

use crate::model::{After, Change, Control, Look, Row, percent};

/// Name in the file, title, what it is for, and where its value and its choice are.
type Part = (
    &'static str,
    &'static str,
    &'static str,
    char,
    fn(&Colors) -> rs_ui::geometry::Color,
    fn(&UiConfig) -> Option<Color>,
);

const PARTS: [Part; 12] = [
    (
        "accent",
        "Accent",
        "Switches, sliders, marks and main buttons",
        '\u{E790}',
        |c| c.accent,
        |ui| ui.accent,
    ),
    (
        "background",
        "Background",
        "Behind everything in a window",
        '\u{E737}',
        |c| c.background,
        |ui| ui.background,
    ),
    ("surface", "Cards and buttons", "", '\u{E8A1}', |c| c.surface, |ui| ui.surface),
    (
        "field",
        "Text boxes and pages",
        "Where one types, and where lists lie",
        '\u{E8AC}',
        |c| c.field,
        |ui| ui.field,
    ),
    (
        "popup",
        "Menus and Start",
        "Also questions and the cards of the taskbar",
        '\u{E8FD}',
        |c| c.popup,
        |ui| ui.popup,
    ),
    ("bar", "Taskbar", "", '\u{E90E}', |c| c.bar, |ui| ui.bar),
    (
        "text",
        "Text and symbols",
        "Black or white instead where it could not be read",
        '\u{E8D2}',
        |c| c.text,
        |ui| ui.text,
    ),
    (
        "highlight",
        "Selection",
        "Lies thinly over what is chosen or under the pointer",
        '\u{E7C9}',
        |c| c.highlight,
        |ui| ui.highlight,
    ),
    ("border", "Lines and borders", "", '\u{E75A}', |c| c.border, |ui| ui.border),
    ("danger", "Danger", "Close, delete, errors", '\u{E7BA}', |c| c.danger, |ui| ui.danger),
    (
        "attention",
        "Attention",
        "Programs that want something, full drives",
        '\u{EA8F}',
        |c| c.attention,
        |ui| ui.attention,
    ),
    ("good", "Good", "Progress and success", '\u{E73E}', |c| c.good, |ui| ui.good),
];

/// Writes one setting, or forgets it, and tells our windows.
fn store(key: &str, value: Option<config::Value>) -> Result<()> {
    match value {
        Some(value) => config::set("ui", key, value)?,
        None => config::remove("ui", key)?,
    }
    theme::announce();
    Ok(())
}

fn forget_colors() -> Result<()> {
    for (key, ..) in PARTS {
        config::remove("ui", key)?;
    }
    Ok(())
}

pub fn rows() -> Vec<Row> {
    let ui = Config::load().unwrap_or_default().ui;
    let colors = theme::colors_of(&ui);
    let designs = [("Soft", Design::Soft), ("Liquid Glass", Design::Glass)];
    let tiles = designs.map(|(title, design)| Look { title, design, colors }).to_vec();
    let at = usize::from(ui.design == Design::Glass);
    let mut rows = vec![Row::new('\u{E771}', "Design").group("Design").act(
        Control::Looks(tiles, at),
        move |change| {
            let Change::Pick(index) = change else { return Ok(After::Stay) };
            let design = designs[index].1;
            // Glass looks best without a color of its own, and calm surfaces with one. That
            // is only a suggestion: any palette goes with both.
            let suited = match (design, ui.palette) {
                (Design::Glass, Palette::Graphite) => Some(Palette::Clear),
                (Design::Soft, Palette::Clear) => Some(Palette::Graphite),
                _ => None,
            };
            if let Some(palette) = suited {
                config::set("ui", "palette", palette.as_str())?;
            }
            store("design", Some(design.as_str().into()))?;
            Ok(After::Reload)
        },
    )];
    let tiles = Palette::ALL
        .map(|palette| Look {
            title: palette.title(),
            design: ui.design,
            colors: theme::palette(palette),
        })
        .to_vec();
    let own = PARTS.iter().any(|(.., chosen)| chosen(&ui).is_some());
    let at = Palette::ALL.iter().position(|palette| *palette == ui.palette).filter(|_| !own);
    rows.push(Row::new('\u{E790}', "Palette").group("Palette").act(
        Control::Looks(tiles, at.unwrap_or(usize::MAX)),
        |change| {
            let Change::Pick(index) = change else { return Ok(After::Stay) };
            // A palette is meant as a whole.
            forget_colors()?;
            store("palette", Some(Palette::ALL[index].as_str().into()))?;
            Ok(After::Reload)
        },
    ));
    for (index, (key, title, about, glyph, value, chosen)) in PARTS.into_iter().enumerate() {
        let row = Row::new(glyph, title).about(about);
        let row = if index == 0 { row.group("Every color") } else { row };
        let color = value(&colors).0 & 0x00ff_ffff;
        rows.push(row.act(Control::Color(color, chosen(&ui).is_some()), move |change| {
            match change {
                Change::Color(color) => store(key, Some(format!("#{color:06X}").into()))?,
                Change::Clear => store(key, None)?,
                _ => {}
            }
            Ok(After::Stay)
        }));
    }
    let opacity = ui.opacity.map_or(1.0, |percent| percent as f32 / 100.0);
    rows.push(
        Row::new('\u{E81E}', "Opacity")
            .group("Shape")
            .about("Less lets the wallpaper shine through")
            .slider(
                (opacity - 0.3) / 0.7,
                |level| percent(0.3 + 0.7 * level),
                |level| {
                    let value = (30.0 + 70.0 * level).round() as i64;
                    store("opacity", Some(value.into()))
                },
            ),
    );
    let round = ui.roundness.map_or(0.5, |percent| percent as f32 / 200.0);
    rows.push(Row::new('\u{E71A}', "Round corners").slider(
        round,
        |level| percent(level * 2.0),
        |level| store("roundness", Some(((level * 200.0).round() as i64).into())),
    ));
    rows.push(
        Row::new('\u{E72C}', "Start again")
            .about("The colors of the palette, and corners and opacity as the design wants them")
            .button("Reset", || {
                forget_colors()?;
                config::remove("ui", "opacity")?;
                store("roundness", None)?;
                Ok(After::Reload)
            }),
    );
    rows
}

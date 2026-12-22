//! The tile that stands for a program agents run in, such as Claude Code: its letters on a color
//! of its own. The makers' logos need their permission.

use cockpit_app::state::harnesses;
use cockpit_protocol::HarnessKind;
use dioxus::prelude::*;

/// The class that gives a program's tile its color.
fn color_class(harness: HarnessKind) -> &'static str {
    match harness {
        HarnessKind::ClaudeCode => "claude-code",
    }
}

/// A screen reader skips it: the program's name goes beside it, or in its place's label.
#[component]
pub fn HarnessTile(harness: HarnessKind) -> Element {
    rsx! {
        span { class: "harness-tile {color_class(harness)}", aria_hidden: true,
            "{harnesses::letters(harness)}"
        }
    }
}

#[cfg(test)]
mod tests {
    use strum::VariantArray;

    use super::*;
    use crate::style::STYLESHEET;

    /// WCAG's least contrast for a small text.
    const MIN_CONTRAST: f64 = 4.5;

    /// The relative luminance of the color `#rrggbb` that the token holds.
    fn luminance(token: &str) -> f64 {
        let color = STYLESHEET
            .split_once(&format!("  {token}: #"))
            .and_then(|(_, rest)| rest.get(..6))
            .unwrap_or_else(|| panic!("no color {token}"));
        let channel = |from: usize| {
            let value = u8::from_str_radix(&color[from..from + 2], 16).unwrap();
            let share = f64::from(value) / 255.0;
            if share <= 0.04045 {
                share / 12.92
            } else {
                ((share + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * channel(0) + 0.7152 * channel(2) + 0.0722 * channel(4)
    }

    #[test]
    fn the_letters_of_each_tile_are_readable() {
        // Git may check the style sheet out with Windows line endings.
        let stylesheet = STYLESHEET.replace("\r\n", "\n");
        for harness in HarnessKind::VARIANTS {
            let class = color_class(*harness);
            let rule = format!(".harness-tile.{class} {{\n  background: var(--harness-{class});");

            let letters = luminance("--text") + 0.05;
            let tile = luminance(&format!("--harness-{class}")) + 0.05;

            assert!(stylesheet.contains(&rule), "{class} has no color");
            assert!(
                letters / tile >= MIN_CONTRAST,
                "{class}: {}",
                letters / tile
            );
        }
    }
}

//! The app's style sheet, split into one file per area of the window. The files sit in `style/`
//! rather than beside this file, so that `src/` does not hold 29 of them. Of two rules with the
//! same specificity, the later one wins, so the order below is part of the style.

/// The files of `style/`, joined in the order listed.
pub const STYLESHEET: &str = concat!(
    include_str!("style/theme.css"),
    include_str!("style/controls.css"),
    include_str!("style/sidebar.css"),
    include_str!("style/machines.css"),
    include_str!("style/menus.css"),
    include_str!("style/header.css"),
    include_str!("style/chat.css"),
    include_str!("style/markdown.css"),
    include_str!("style/tools.css"),
    include_str!("style/cards.css"),
    include_str!("style/blocks.css"),
    include_str!("style/mcp.css"),
    include_str!("style/composer.css"),
    include_str!("style/dictation.css"),
    include_str!("style/find.css"),
    include_str!("style/quotes.css"),
    include_str!("style/settings.css"),
    include_str!("style/palette.css"),
    include_str!("style/file-view.css"),
    include_str!("style/terminal.css"),
    include_str!("style/files-pane.css"),
    include_str!("style/dialogs.css"),
    include_str!("style/agent-map.css"),
    include_str!("style/forms.css"),
    include_str!("style/motion.css"),
    include_str!("style/daemon-update.css"),
    include_str!("style/popout.css"),
    include_str!("style/tasks.css"),
    include_str!("style/pages.css"),
);

#[cfg(test)]
mod tests {
    use super::*;

    /// The mobile app's style sheet, which follows the desktop's motion.
    const MOBILE_STYLESHEET: &str = include_str!("../../cockpit_mobile/src/style.css");

    /// The names of the keyframes whose frames set `property`.
    fn keyframes_setting<'sheet>(sheet: &'sheet str, property: &str) -> Vec<&'sheet str> {
        let mut names = Vec::new();
        let mut rest = sheet;
        while let Some(start) = rest.find("@keyframes ") {
            let after = &rest[start + "@keyframes ".len()..];
            let Some(open) = after.find('{') else { break };
            let name = after[..open].trim();
            let mut depth = 0_usize;
            let mut end = after.len();
            for (at, character) in after[open..].char_indices() {
                match character {
                    '{' => depth += 1,
                    '}' => {
                        depth -= 1;
                        if depth == 0 {
                            end = open + at;
                            break;
                        }
                    }
                    _ => {}
                }
            }
            if after[open..end].contains(&format!("{property}:")) {
                names.push(name);
            }
            rest = &after[end..];
        }
        names
    }

    /// The token of the animation that lasts as long as a note.
    const NOTE_LIFE: &str = "var(--note-life)";

    fn animations(sheet: &str) -> impl Iterator<Item = &str> {
        sheet
            .split(';')
            .filter_map(|declaration| declaration.split_once("animation:"))
            .flat_map(|(_, value)| value.split(','))
    }

    /// The names of the animations that loop, or last for seconds, as the rules write them: the
    /// name first.
    fn lasting_animations(sheet: &str) -> Vec<&str> {
        animations(sheet)
            .filter(|animation| animation.contains("infinite") || animation.contains(NOTE_LIFE))
            .filter_map(|animation| animation.split_whitespace().next())
            .collect()
    }

    #[test]
    fn no_lasting_animation_turns_or_moves_its_box() {
        // With accelerated compositing off, a transform that changes on every frame lays out the
        // page and paints the whole window again. The phone's spinner is the desktop's.
        let sheets = [("desktop", STYLESHEET), ("mobile", MOBILE_STYLESHEET)];
        for (app, sheet) in sheets {
            let turning = keyframes_setting(sheet, "transform");
            let looping = lasting_animations(sheet);
            assert!(
                looping.contains(&"spinner-frame"),
                "the {app} spinner loops, so the test must find its animation among {looping:?}"
            );
            let both: Vec<_> = looping
                .iter()
                .filter(|name| turning.contains(name))
                .collect();
            assert!(
                both.is_empty(),
                "the {app} app's lasting animations that set `transform`: {both:?}"
            );
        }
    }

    #[test]
    fn no_lasting_animation_fades_the_desktop_page() {
        // An opacity that changes at the screen's rate costs the page a frame each time, and one
        // that steps back to 1 makes its element a layer and back, which paints the whole window.
        // The phone's page runs composited, and its one fading loop is the old WebViews' spinner.
        let fading = keyframes_setting(STYLESHEET, "opacity");
        let looping = lasting_animations(STYLESHEET);
        assert!(
            looping.contains(&"step-checker"),
            "a running step's square loops, so the test must find it among {looping:?}"
        );
        let both: Vec<_> = looping
            .iter()
            .filter(|name| fading.contains(name))
            .collect();
        assert!(
            both.is_empty(),
            "lasting animations that set `opacity`: {both:?}"
        );
    }

    #[test]
    fn the_time_a_note_has_left_steps() {
        let timers: Vec<&str> = animations(STYLESHEET)
            .filter(|animation| animation.contains(NOTE_LIFE))
            .collect();

        assert_eq!(timers.len(), 1, "{timers:?}");
        assert!(timers[0].contains("steps(8)"), "one a second: {timers:?}");
    }

    #[test]
    fn a_looping_turn_is_found() {
        let sheet = "@keyframes spin {\n  to {\n    transform: rotate(360deg);\n  }\n}\n\
                     .a {\n  animation:\n    spin 1s linear infinite,\n    fade-in 1s;\n}\n";
        assert_eq!(keyframes_setting(sheet, "transform"), ["spin"]);
        assert_eq!(keyframes_setting(sheet, "opacity"), Vec::<&str>::new());
        assert_eq!(lasting_animations(sheet), ["spin"]);
    }

    /// The body of the first rule for `selector` alone.
    fn rule<'sheet>(sheet: &'sheet str, selector: &str) -> &'sheet str {
        sheet
            .split_once(&format!("\n{selector} {{"))
            .and_then(|(_, rest)| rest.split_once('}'))
            .map(|(body, _)| body)
            .unwrap_or_default()
    }

    /// A program's question may have several lines, and names of any length.
    #[test]
    fn a_question_keeps_its_lines_and_cuts_a_long_name() {
        for (app, sheet) in [("desktop", STYLESHEET), ("mobile", MOBILE_STYLESHEET)] {
            let text = rule(sheet, ".question-text");
            assert!(text.contains("white-space: pre-wrap"), "{app}: {text:?}");
            assert!(text.contains("overflow-wrap: anywhere"), "{app}: {text:?}");
            let tab = rule(sheet, ".tab-label");
            assert!(tab.contains("max-width"), "{app}: {tab:?}");
            let next = rule(sheet, ".next-label");
            assert!(next.contains("text-overflow: ellipsis"), "{app}: {next:?}");
        }
    }

    /// A program lists as many modes as it wants: past the window's top, no one could reach them.
    #[test]
    fn a_menu_of_a_programs_own_options_scrolls_inside_the_window() {
        let rule = rule(STYLESHEET, ".options-menu");

        assert!(rule.contains("max-height: calc(100vh"), "{rule:?}");
        assert!(rule.contains("overflow-y: auto"), "{rule:?}");
    }
}

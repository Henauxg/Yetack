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

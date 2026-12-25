//! The composer as the agent's page draws it: its placeholder, its end button, the choice of when
//! the agent reads a message, and the model and the mode it runs with. Above it, the bar of an
//! agent that exited, and the menu of its slash button.

use std::time::SystemTime;

use cockpit_app::format;
use cockpit_app::state::actions::{
    self, CommandMatch, MenuAction, MenuPick, MenuSection, PaletteEntry,
};
use cockpit_app::state::agent_options::AgentOptions;
use cockpit_app::state::composer::{self, DEFAULT_MODEL, EndButton};
use cockpit_app::state::model_menu::ModelMenu;
use cockpit_app::state::product::Product;
use cockpit_app::state::reload::{self, Reload};
use cockpit_app::state::resume::{self, Resume};
use cockpit_app::state::{AppState, Draft, Drafts, PaletteOrigin, Popover, harnesses, profiles};
use cockpit_protocol::{AgentId, AgentStatus, CommandKind, PermissionMode, SlashCommand};

/// The actions the slash button's menu lists before the commands. The others are the desktop's
/// alone, or wait for the phone's files.
const MENU_ACTIONS: [MenuAction; 3] = [
    MenuAction::AttachImage,
    MenuAction::CompactConversation,
    MenuAction::ClearConversation,
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ComposerView {
    pub placeholder: String,
    pub end: EndButton,
    /// Why Stop can stop nothing, while the button is a Stop that is off.
    pub stop_refusal: Option<String>,
    /// The button sent a message a moment ago: it shows an inactive Send, so that a second tap
    /// stops nothing.
    pub resting: bool,
    /// The message can go: it holds something, its images are read, and the agent has not exited.
    pub can_send: bool,
    /// The agent reads the message during a turn: the user chooses when.
    pub steers: bool,
    /// "Opus 4.6", or "Default model" before the agent says.
    pub model: String,
    pub program: Product,
    /// The settings the agent's own program lists, in the place of the model and the mode.
    pub options: Option<AgentOptions>,
    pub mode: PermissionMode,
    /// An agent that exited takes no message until it resumes.
    pub exited: bool,
}

/// What holds the send button, apart from the message and the agent.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Holds {
    /// The button sent to this agent within `STOP_AFTER_SEND`.
    pub just_sent: bool,
    /// The page still reads images picked for the message, which would leave without them.
    pub attaching: bool,
}

/// The composer of `agent`, or `None` once it is gone.
pub fn view(
    state: &AppState,
    drafts: &Drafts,
    agent: AgentId,
    holds: Holds,
) -> Option<ComposerView> {
    let summary = &state.agents.get(&agent)?.summary;
    let empty = Draft::default();
    let draft = drafts.draft(agent).unwrap_or(&empty);
    let status = profiles::turn_status(summary);
    let resting = holds.just_sent && draft.is_empty();
    let end = if resting {
        EndButton::Send
    } else {
        EndButton::new(status, draft)
    };
    let exited = status == AgentStatus::Exited;
    let program = Product::of_summary(state, summary);
    let options = AgentOptions::of(state, agent);
    let model = match (&options, summary.model.as_deref()) {
        (Some(options), _) => options.model_label().model,
        (None, Some(model)) => ModelMenu::of_agent(state, summary).label(model),
        (None, None) => DEFAULT_MODEL.to_owned(),
    };
    Some(ComposerView {
        placeholder: placeholder(status, program),
        end,
        stop_refusal: composer::stop_refusal(state, agent).filter(|_| end == EndButton::Stop),
        resting,
        can_send: !exited && !holds.attaching && !draft.is_empty(),
        steers: end == EndButton::SendNow && harnesses::steers(summary.harness),
        model,
        program,
        options,
        mode: summary.mode,
        exited,
    })
}

/// The bar above the composer of an agent that exited.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExitedBar {
    /// When the process ended, and Resume. `sending`: the Resume is on its way.
    Ended { text: String, sending: bool },
    /// The daemon refused the Resume, for this reason, which the bar offers to try again.
    /// `folder_gone`: it offers to move the agent to another folder too.
    Refused { reason: String, folder_gone: bool },
}

/// The bar of `agent` at `now`, while it shows.
pub fn exited_bar(state: &AppState, agent: AgentId, now: SystemTime) -> Option<ExitedBar> {
    if !resume::shows_bar(state, agent) {
        return None;
    }
    let entry = state.agents.get(&agent)?;
    if let Some(refusal) = resume::refusal(entry) {
        return Some(ExitedBar::Refused {
            reason: format::sentence(&refusal.reason),
            folder_gone: resume::offers_move(state, agent),
        });
    }
    let process = Product::of_summary(state, &entry.summary).process();
    let ended = match entry.summary.last_activity_at {
        Some(moment) => format!(
            "The {process} process ended {}.",
            format::ago_in_sentence(moment, now)
        ),
        None => format!("The {process} process ended."),
    };
    Some(ExitedBar::Ended {
        text: format!("{ended} Resume starts it again on the same conversation."),
        sending: entry.resume == Resume::Sending,
    })
}

/// A row of the slash button's menu.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MenuRow {
    Section(MenuSection),
    /// `disabled`: it is for a prompt, which an agent that exited does not read.
    Action {
        action: MenuAction,
        disabled: bool,
    },
    Command {
        name: String,
        description: String,
        kind: CommandKind,
    },
    /// `disabled`: the agent exited, and has no program to reload.
    Reload {
        reload: Reload,
        disabled: bool,
    },
    /// The commands are on their way.
    Loading,
}

impl MenuRow {
    pub fn command(command: &SlashCommand) -> Self {
        Self::Command {
            name: command.name.clone(),
            description: command.description.clone(),
            kind: command.kind,
        }
    }

    /// What a tap on the row does.
    pub fn pick(&self) -> Option<MenuPick> {
        match self {
            Self::Action {
                action,
                disabled: false,
            } => Some(MenuPick::Action(*action)),
            Self::Command { name, .. } => Some(MenuPick::Command(name.clone())),
            Self::Reload {
                reload,
                disabled: false,
            } => Some(MenuPick::Reload(*reload)),
            Self::Section(_) | Self::Action { .. } | Self::Reload { .. } | Self::Loading => None,
        }
    }
}

/// The rows of `agent`'s menu for the filter the drafts hold, a title over each section, or
/// `None` once the agent is gone.
pub fn menu_rows(state: &AppState, drafts: &Drafts, agent: AgentId) -> Option<Vec<MenuRow>> {
    let entry = state.agents.get(&agent)?;
    let exited = entry.summary.status == AgentStatus::Exited;
    let query = drafts.palette.query.as_str();
    let mut entries = actions::matching_actions(&MENU_ACTIONS, entry, query);
    entries.extend(actions::command_entries(
        &entry.commands,
        &reload::offered(state, agent),
        query,
        CommandMatch::Anywhere,
    ));
    let mut rows = Vec::with_capacity(entries.len() + 3);
    let mut section = None;
    for listed in entries {
        if section != Some(listed.section()) {
            section = Some(listed.section());
            rows.push(MenuRow::Section(listed.section()));
        }
        rows.push(row(listed, exited));
    }
    if entry.commands_loading() {
        if section != Some(MenuSection::Commands) {
            rows.push(MenuRow::Section(MenuSection::Commands));
        }
        rows.push(MenuRow::Loading);
    }
    Some(rows)
}

fn row(listed: PaletteEntry<'_>, exited: bool) -> MenuRow {
    match listed {
        PaletteEntry::Action(action) => MenuRow::Action {
            action,
            disabled: exited && (action.needs_running_agent() || action == MenuAction::AttachImage),
        },
        PaletteEntry::Command(command) => MenuRow::command(command),
        PaletteEntry::Reload(reload) => MenuRow::Reload {
            reload,
            disabled: exited,
        },
    }
}

/// The commands that match the "/" word typed in `agent`'s message, while their list is open and
/// holds any.
pub fn typed_commands(state: &AppState, drafts: &Drafts, agent: AgentId) -> Option<Vec<MenuRow>> {
    let open = Popover::Palette(PaletteOrigin::Typed);
    if state.ui.selected != Some(agent) || state.ui.popover != Some(open) {
        return None;
    }
    let entry = state.agents.get(&agent)?;
    let exited = entry.summary.status == AgentStatus::Exited;
    let entries = actions::palette_entries(
        state,
        entry,
        &drafts.palette.query,
        actions::command_match(&drafts.palette),
        PaletteOrigin::Typed,
    );
    let mut rows: Vec<MenuRow> = entries
        .into_iter()
        .map(|listed| row(listed, exited))
        .collect();
    if entry.commands_loading() {
        rows.push(MenuRow::Loading);
    }
    (!rows.is_empty()).then_some(rows)
}

fn placeholder(status: AgentStatus, program: Product) -> String {
    let speaker = program.speaker();
    match status {
        AgentStatus::NeedsYou => format!(
            "Answer above, or tell {} what to do instead",
            program.named()
        ),
        AgentStatus::Working => {
            let moment = harnesses::read_moment(program.harness());
            format!("{speaker} reads this {moment}.")
        }
        AgentStatus::Idle => "Ask for a change.".to_owned(),
        AgentStatus::Exited => "Resume the agent to send a message".to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use cockpit_app::state::fixtures::{
        acp_state, acp_state_with_a_waiting_subagent, codex_state, codex_state_on_an_older_daemon,
        state_with, summary,
    };
    use cockpit_app::state::{self, Loadable, Utf16Offset};
    use cockpit_protocol::{
        AgentDetails, AgentOption, AgentOptionCategory, AgentOptionId, AgentOptionValue, Base64,
        Image, ImageMediaType, SignInWait, SlashCommand, Timestamp,
    };

    use super::*;

    fn agent() -> AgentId {
        AgentId::new(1)
    }

    fn composer(status: AgentStatus, text: &str) -> ComposerView {
        let state = state_with(vec![summary(1, status)]);
        let mut drafts = Drafts::default();
        drafts.draft_mut(agent()).text = text.to_owned();
        view(&state, &drafts, agent(), Holds::default()).unwrap()
    }

    const JUST_SENT: Holds = Holds {
        just_sent: true,
        attaching: false,
    };

    #[test]
    fn a_slash_word_lists_the_commands_that_match_it_until_back_or_a_pick() {
        let mut state = state_with(vec![summary(1, AgentStatus::Idle)]);
        state.ui.selected = Some(agent());
        let command = |name: &str| SlashCommand {
            name: name.to_owned(),
            description: String::new(),
            kind: CommandKind::Skill,
        };
        state.agents.get_mut(&agent()).unwrap().commands =
            vec![command("review"), command("compact")];
        let mut drafts = Drafts::default();
        let typed = |state: &mut AppState, drafts: &mut Drafts, text: &str| {
            let caret = Utf16Offset::end_of(text);
            let change = actions::composer_input(state, drafts, agent(), text.to_owned(), caret);
            if let Some(change) = change {
                drop(actions::change_palette(state, agent(), change));
            }
            typed_commands(state, drafts, agent())
        };
        let names = |rows: Option<Vec<MenuRow>>| -> Vec<String> {
            let rows = rows.unwrap_or_default().into_iter();
            rows.filter_map(|row| match row {
                MenuRow::Command { name, .. } => Some(name),
                _ => None,
            })
            .collect()
        };

        assert_eq!(typed(&mut state, &mut drafts, "Then"), None);
        let listed = typed(&mut state, &mut drafts, "Then /rev");
        assert_eq!(names(listed), ["review"]);
        assert_eq!(typed(&mut state, &mut drafts, "Then /xyz"), None);

        state::dismiss_typed_palette(&mut state, &mut drafts);
        assert_eq!(typed(&mut state, &mut drafts, "Then /re"), None, "closed");
        let next = typed(&mut state, &mut drafts, "Then /re /co");
        assert_eq!(names(next), ["compact"], "another word opens it again");
        let pick = MenuPick::Command("compact".to_owned());
        drop(actions::pick_entry(&mut state, &mut drafts, agent(), pick));
        assert_eq!(drafts.draft(agent()).unwrap().text, "Then /re /compact ");
        assert_eq!(typed_commands(&state, &drafts, agent()), None);
    }

    #[test]
    fn a_message_waits_for_the_images_the_page_still_reads() {
        let state = state_with(vec![summary(1, AgentStatus::Idle)]);
        let mut drafts = Drafts::default();
        drafts.draft_mut(agent()).text = "What does it say?".to_owned();
        let reading = Holds {
            attaching: true,
            ..Holds::default()
        };

        assert!(!view(&state, &drafts, agent(), reading).unwrap().can_send);
        let read = view(&state, &drafts, agent(), Holds::default()).unwrap();
        assert!(read.can_send);
    }

    #[test]
    fn an_idle_agent_takes_a_message_once_it_has_text() {
        let empty = composer(AgentStatus::Idle, "");
        let written = composer(AgentStatus::Idle, "Fix the offset.");

        assert_eq!(empty.end, EndButton::Send);
        assert!(!empty.can_send);
        assert!(written.can_send);
        assert!(!written.steers, "an idle agent reads it at once");
        assert_eq!(empty.placeholder, "Ask for a change.");
    }

    #[test]
    fn a_codex_agents_composer_and_bar_name_codex() {
        let codex = |status| {
            let mut state = codex_state(vec![summary(1, status)]);
            state.ui.selected = Some(agent());
            state
        };
        let placeholder = |status| {
            let state = codex(status);
            let drafts = Drafts::default();
            view(&state, &drafts, agent(), Holds::default())
                .unwrap()
                .placeholder
        };

        assert_eq!(
            placeholder(AgentStatus::Working),
            "Codex reads this at once."
        );
        assert_eq!(
            placeholder(AgentStatus::NeedsYou),
            "Answer above, or tell Codex what to do instead"
        );
        let bar = exited_bar(&codex(AgentStatus::Exited), agent(), SystemTime::UNIX_EPOCH);
        assert_eq!(
            bar,
            Some(ExitedBar::Ended {
                text: "The codex process ended. Resume starts it again on the same conversation."
                    .to_owned(),
                sending: false,
            })
        );
    }

    #[test]
    fn a_program_without_commands_has_a_menu_of_actions_alone() {
        let state = codex_state_on_an_older_daemon(vec![summary(1, AgentStatus::Idle)]);

        let rows = menu_rows(&state, &Drafts::default(), agent()).unwrap();

        assert_eq!(rows.first(), Some(&MenuRow::Section(MenuSection::Context)));
        let actions = rows
            .iter()
            .filter(|row| matches!(row, MenuRow::Action { .. }));
        assert_eq!(actions.count(), MENU_ACTIONS.len());
        assert_eq!(rows.len(), MENU_ACTIONS.len() + 1);
    }

    #[test]
    fn a_message_of_images_alone_can_go_but_not_to_an_agent_that_exited() {
        let with_image = |status| {
            let state = state_with(vec![summary(1, status)]);
            let mut drafts = Drafts::default();
            drafts.draft_mut(agent()).images.push(Image {
                media_type: ImageMediaType::Png,
                data: Base64::encode(b"shot"),
            });
            view(&state, &drafts, agent(), Holds::default()).unwrap()
        };

        assert!(with_image(AgentStatus::Idle).can_send);
        assert_eq!(with_image(AgentStatus::Working).end, EndButton::SendNow);
        assert!(!with_image(AgentStatus::Exited).can_send);
    }

    #[test]
    fn a_busy_agent_stops_while_the_message_is_empty_and_else_asks_when_to_read_it() {
        let empty = composer(AgentStatus::Working, "");
        let written = composer(AgentStatus::Working, "Also the March night.");
        let waiting = composer(AgentStatus::NeedsYou, "");
        let answering = composer(AgentStatus::NeedsYou, "Use the old table.");

        assert_eq!(empty.end, EndButton::Stop);
        assert!(!empty.steers);
        assert_eq!(written.end, EndButton::SendNow);
        assert!(written.steers);
        assert_eq!(waiting.end, EndButton::Stop);
        assert!(answering.steers);
    }

    #[test]
    fn stop_is_off_with_a_reason_only_while_it_shows_and_stops_nothing() {
        let shown = |task, text: &str| {
            let state = acp_state_with_a_waiting_subagent(task);
            let mut drafts = Drafts::default();
            drafts.draft_mut(agent()).text = text.to_owned();
            let shown = view(&state, &drafts, agent(), Holds::default()).unwrap();
            (shown.end, shown.stop_refusal.is_some())
        };

        assert_eq!(shown(None, ""), (EndButton::Stop, true));
        assert_eq!(shown(Some("session-2"), ""), (EndButton::Stop, false));
        assert_eq!(shown(None, "Go on."), (EndButton::SendNow, false));
    }

    #[test]
    fn an_agent_that_waits_only_for_its_sign_in_has_no_turn_to_stop() {
        let mut waiting = summary(1, AgentStatus::NeedsYou);
        waiting.sign_in_wait = SignInWait::Waiting;
        waiting.pending_count = 0;
        let state = state_with(vec![waiting]);

        let shown = view(&state, &Drafts::default(), agent(), Holds::default()).unwrap();

        assert_eq!(shown.end, EndButton::Send);
        assert_eq!(shown.placeholder, "Ask for a change.");
    }

    #[test]
    fn right_after_a_send_the_button_rests_instead_of_stopping() {
        let state = state_with(vec![summary(1, AgentStatus::Working)]);

        let resting = view(&state, &Drafts::default(), agent(), JUST_SENT).unwrap();
        let later = view(&state, &Drafts::default(), agent(), Holds::default()).unwrap();

        assert_eq!(resting.end, EndButton::Send);
        assert!(resting.resting);
        assert_eq!(later.end, EndButton::Stop);
    }

    #[test]
    fn an_exited_agent_takes_no_message() {
        let exited = composer(AgentStatus::Exited, "Go on.");

        assert!(exited.exited);
        assert!(!exited.can_send);
        assert_eq!(exited.placeholder, "Resume the agent to send a message");
    }

    fn exited_at(seconds_ago: u64) -> (AppState, SystemTime) {
        let now = SystemTime::UNIX_EPOCH + Duration::from_secs(1_000_000);
        let mut exited = summary(1, AgentStatus::Exited);
        exited.last_activity_at =
            Timestamp::from_system_time(now - Duration::from_secs(seconds_ago));
        (state_with(vec![exited]), now)
    }

    #[test]
    fn an_exited_agent_says_when_its_process_ended_and_offers_resume() {
        let (mut state, now) = exited_at(3 * 24 * 60 * 60);
        let running = state_with(vec![summary(1, AgentStatus::Idle)]);

        let bar = exited_bar(&state, agent(), now);
        let _ = resume::send(&mut state, agent());
        let sending = exited_bar(&state, agent(), now);

        assert_eq!(
            bar,
            Some(ExitedBar::Ended {
                text: "The claude process ended 3 days ago. Resume starts it again on the same conversation.".to_owned(),
                sending: false,
            })
        );
        assert!(matches!(
            sending,
            Some(ExitedBar::Ended { sending: true, .. })
        ));
        assert_eq!(exited_bar(&running, agent(), now), None);
    }

    #[test]
    fn a_refused_resume_shows_the_daemons_reason() {
        use cockpit_app::state::resume::{FolderState, Refusal};
        use cockpit_protocol::SessionId;

        let (mut state, now) = exited_at(60);
        let _ = resume::send(&mut state, agent());
        let folder = state.agents[&agent()].summary.folder.clone();
        let refusal = Refusal {
            reason: "the folder no longer exists".to_owned(),
            folder_state: FolderState::Gone,
        };
        resume::refused(&mut state, agent(), folder, refusal);
        let refused = |folder_gone| {
            Some(ExitedBar::Refused {
                reason: "The folder no longer exists.".to_owned(),
                folder_gone,
            })
        };

        let without_session = exited_bar(&state, agent(), now);
        let entry = state.agents.get_mut(&agent()).unwrap();
        entry.summary.session = Some(SessionId::new("session-1".to_owned()));

        assert_eq!(without_session, refused(false), "nothing to move yet");
        assert_eq!(exited_bar(&state, agent(), now), refused(true));
    }

    fn command(name: &str, kind: CommandKind) -> SlashCommand {
        SlashCommand {
            name: name.to_owned(),
            description: format!("Run {name}"),
            kind,
        }
    }

    fn menu(status: AgentStatus, query: &str) -> Vec<MenuRow> {
        let mut state = state_with(vec![summary(1, status)]);
        state.agents.get_mut(&agent()).unwrap().commands = vec![
            command("review", CommandKind::Skill),
            command("compact-notes", CommandKind::Command),
        ];
        let mut drafts = Drafts::default();
        actions::palette_filter(&mut drafts, query.to_owned());
        menu_rows(&state, &drafts, agent()).unwrap()
    }

    #[test]
    fn the_menu_lists_its_actions_then_the_commands() {
        let rows = menu(AgentStatus::Idle, "");

        assert_eq!(
            rows[..4],
            [
                MenuRow::Section(MenuSection::Context),
                MenuRow::Action {
                    action: MenuAction::AttachImage,
                    disabled: false
                },
                MenuRow::Action {
                    action: MenuAction::CompactConversation,
                    disabled: false
                },
                MenuRow::Action {
                    action: MenuAction::ClearConversation,
                    disabled: false
                },
            ]
        );
        assert_eq!(rows[4], MenuRow::Section(MenuSection::Commands));
        assert_eq!(rows[5].pick(), Some(MenuPick::Command("review".to_owned())));
        assert!(
            rows.iter().any(|row| matches!(
                row,
                MenuRow::Reload {
                    disabled: false,
                    ..
                }
            )),
            "the reloads come with the commands"
        );
    }

    #[test]
    fn the_filter_keeps_the_rows_that_match() {
        let rows = menu(AgentStatus::Idle, "compact");

        assert_eq!(
            rows,
            [
                MenuRow::Section(MenuSection::Context),
                MenuRow::Action {
                    action: MenuAction::CompactConversation,
                    disabled: false
                },
                MenuRow::Section(MenuSection::Commands),
                MenuRow::Command {
                    name: "compact-notes".to_owned(),
                    description: "Run compact-notes".to_owned(),
                    kind: CommandKind::Command,
                },
            ]
        );
        assert!(menu(AgentStatus::Idle, "nothing like it").is_empty());
    }

    #[test]
    fn an_exited_agent_takes_commands_but_no_prompt_or_reload() {
        let rows = menu(AgentStatus::Exited, "");

        let taken: Vec<bool> = rows
            .iter()
            .filter(|row| !matches!(row, MenuRow::Section(_)))
            .map(|row| row.pick().is_some())
            .collect();

        assert_eq!(taken, [false, false, false, true, true, false, false]);
    }

    #[test]
    fn commands_on_their_way_show_under_their_title() {
        let mut state = state_with(vec![summary(1, AgentStatus::Idle)]);
        let mut drafts = Drafts::default();
        let asked = actions::start_menu(&mut state, &mut drafts, agent());
        actions::palette_filter(&mut drafts, "clear".to_owned());

        let rows = menu_rows(&state, &drafts, agent()).unwrap();

        assert_eq!(asked.len(), 1, "the menu asks for the commands");
        assert_eq!(
            rows[2..],
            [MenuRow::Section(MenuSection::Commands), MenuRow::Loading]
        );
    }

    #[test]
    fn the_model_reads_as_its_family_and_version() {
        let mut state = state_with(vec![summary(1, AgentStatus::Idle)]);
        let drafts = Drafts::default();
        let before = view(&state, &drafts, agent(), Holds::default())
            .unwrap()
            .model;
        state.agents.get_mut(&agent()).unwrap().summary.model = Some("claude-opus-4-6".to_owned());

        let after = view(&state, &drafts, agent(), Holds::default())
            .unwrap()
            .model;

        assert_eq!(before, "Default model");
        assert_eq!(after, "Opus 4.6");
    }

    #[test]
    fn the_exited_bar_names_the_process_of_an_acp_program() {
        let ended = |command: &str| {
            let state = acp_state(command, vec![summary(1, AgentStatus::Exited)]);
            match exited_bar(&state, agent(), SystemTime::UNIX_EPOCH) {
                Some(ExitedBar::Ended { text, .. }) => text,
                bar => panic!("{bar:?}"),
            }
        };

        assert!(ended("opencode acp").starts_with("The opencode process ended."));
        assert!(ended("my-agent acp").starts_with("The program process ended."));
    }

    /// The button holds the model: the details that list the program's options come after the
    /// summary, and a program can list options without a model.
    #[test]
    fn the_button_of_an_acp_agent_names_its_model_and_no_other_option() {
        let mut told = summary(1, AgentStatus::Idle);
        told.model = Some("local/coder-large".to_owned());
        let mut state = acp_state("opencode acp", vec![told]);
        let model = |state: &AppState| {
            let shown = view(state, &Drafts::default(), agent(), Holds::default()).unwrap();
            shown.model
        };
        let before = model(&state);
        let fast = AgentOption {
            id: AgentOptionId::new("fast".to_owned()),
            name: "Fast".to_owned(),
            description: None,
            category: AgentOptionCategory::Speed,
            current: AgentOptionValue::Switch(false),
            choices: Vec::new(),
        };
        state.agents.get_mut(&agent()).unwrap().details = Loadable::Loaded(AgentDetails {
            options: vec![fast],
            ..AgentDetails::default()
        });
        let with_another = model(&state);
        state.agents.get_mut(&agent()).unwrap().summary.model = None;

        assert_eq!(before, "local/coder-large");
        assert_eq!(with_another, "local/coder-large");
        assert_eq!(model(&state), DEFAULT_MODEL);
    }
}

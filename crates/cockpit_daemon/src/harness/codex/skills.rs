//! The skills Codex lists for an agent. Codex loads one only when a part of the prompt names its
//! file: to Codex, `/name` in the text is text.

use std::collections::HashMap;
use std::path::PathBuf;

use cockpit_protocol::{COMMAND_PREFIX, CommandKind, SlashCommand};
use codex_protocol::{Skill, SkillList, UserInput};
use serde_json::Value;

use crate::harness::codex::prompts::{COMPACT_COMMAND, input_text};
use crate::harness::{CLEAR_COMMAND, SkillsReloaded};
use crate::transcript::AgentView;
use crate::transcript::details::command_changes;

/// The commands the daemon runs itself, and what they do.
const COMMANDS: [(&str, &str); 2] = [
    (
        COMPACT_COMMAND,
        "Summarize the conversation to free context",
    ),
    (CLEAR_COMMAND, "Start a new conversation in this agent"),
];

/// The names of [`COMMANDS`], and what they do.
fn own_commands() -> impl Iterator<Item = (&'static str, &'static str)> {
    COMMANDS.iter().map(|(command, description)| {
        let name = command.trim_start_matches(COMMAND_PREFIX);
        (name, *description)
    })
}

/// The skills a prompt can name, and the list of them on its way.
#[derive(Debug, Default)]
pub(crate) struct Skills {
    /// The file of each skill. `None` until Codex answers the first time.
    files: Option<HashMap<String, PathBuf>>,
    listing: Listing,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum Listing {
    #[default]
    Rests,
    Runs,
    /// The skills changed since the daemon asked.
    RunsAgain,
}

impl Skills {
    /// The daemon needs a new list. Returns whether to ask for it now.
    #[must_use]
    pub(crate) fn wants_list(&mut self) -> bool {
        let asks = self.listing == Listing::Rests;
        self.listing = if asks {
            Listing::Runs
        } else {
            Listing::RunsAgain
        };
        asks
    }

    /// Codex answered. Returns whether to ask once more.
    #[must_use]
    pub(crate) fn list_ended(&mut self) -> bool {
        let asks_again = self.listing == Listing::RunsAgain;
        self.listing = if asks_again {
            Listing::Runs
        } else {
            Listing::Rests
        };
        asks_again
    }

    pub(crate) fn are_known(&self) -> bool {
        self.files.is_some()
    }

    pub(crate) fn set(&mut self, list: &SkillList) {
        let mut files = HashMap::new();
        for skill in enabled(list) {
            // As the palette does, the first skill of a name counts.
            files
                .entry(skill.name.clone())
                .or_insert_with(|| skill.path.clone());
        }
        self.files = Some(files);
    }

    /// Whether `input` may name a skill that Codex has not listed yet.
    pub(crate) fn may_come_for(&self, input: &[UserInput]) -> bool {
        self.files.is_none() && input_text(input).starts_with(COMMAND_PREFIX)
    }

    /// `input`, with the skill its text names. The text stays as typed.
    pub(crate) fn named_in(&self, mut input: Vec<UserInput>) -> Vec<UserInput> {
        let text = input_text(&input);
        let name = text
            .strip_prefix(COMMAND_PREFIX)
            .and_then(|command| command.split(char::is_whitespace).next());
        if let (Some(name), Some(files)) = (name, &self.files)
            && let Some(path) = files.get(name)
        {
            input.push(UserInput::Skill {
                name: name.to_owned(),
                path: path.clone(),
            });
        }
        input
    }
}

/// The skills the user has not turned off, but those a command of the daemon's hides.
fn enabled(list: &SkillList) -> impl Iterator<Item = &Skill> {
    let skills = list.folders.iter().flat_map(|folder| &folder.skills);
    skills.filter(|skill| skill.enabled && !own_commands().any(|(name, _)| name == skill.name))
}

/// The agent's commands, then its skills.
pub(crate) fn commands(list: &SkillList) -> Vec<SlashCommand> {
    let mut commands: Vec<SlashCommand> = own_commands()
        .map(|(name, description)| SlashCommand {
            name: name.to_owned(),
            description: description.to_owned(),
            kind: CommandKind::Command,
        })
        .collect();
    for skill in enabled(list) {
        if commands.iter().any(|command| command.name == skill.name) {
            continue;
        }
        commands.push(SlashCommand {
            name: skill.name.clone(),
            description: skill.description.clone(),
            kind: CommandKind::Skill,
        });
    }
    commands
}

/// Reads the answer to
/// [`HarnessRequest::ReloadSkills`](crate::harness::HarnessRequest::ReloadSkills) into the view.
pub(crate) fn read_skills_reload(
    view: &mut AgentView,
    body: &Value,
    before: &[SlashCommand],
) -> Result<SkillsReloaded, String> {
    let list = SkillList::try_from(body.clone()).map_err(|error| error.to_string())?;
    let after = commands(&list);
    let changes = command_changes(before, &after);
    let skills = after.len().saturating_sub(COMMANDS.len());
    view.replace_commands(after);
    Ok(SkillsReloaded {
        skills: u32::try_from(skills).unwrap_or(u32::MAX),
        changes,
    })
}

#[cfg(test)]
mod tests {
    use cockpit_protocol::CommandChanges;
    use serde_json::json;

    use super::*;

    fn skill(name: &str, path: &str, enabled: bool) -> Value {
        json!({"name": name, "description": format!("Does {name}"), "path": path,
            "scope": "user", "enabled": enabled})
    }

    fn answer(skills: &[Value]) -> Value {
        json!({"data": [{"cwd": "/srv/shop", "skills": skills, "errors": []}]})
    }

    fn list(skills: &[Value]) -> SkillList {
        SkillList::try_from(answer(skills)).unwrap()
    }

    fn typed(text: &str) -> Vec<UserInput> {
        vec![UserInput::Text {
            text: text.to_owned(),
        }]
    }

    /// The file of the skill that goes with `text`.
    fn named(skills: &Skills, text: &str) -> Option<PathBuf> {
        let input = skills.named_in(typed(text));
        assert_eq!(input.first(), typed(text).first(), "the text stays");
        input.into_iter().find_map(|part| match part {
            UserInput::Skill { path, .. } => Some(path),
            _ => None,
        })
    }

    #[test]
    fn a_prompt_names_a_skill_by_its_first_word() {
        let mut skills = Skills::default();
        skills.set(&list(&[
            skill("review", "/skills/review/SKILL.md", true),
            skill("review", "/other/review/SKILL.md", true),
            skill("notes:search", "/skills/search/SKILL.md", true),
            skill("deploy", "/skills/deploy/SKILL.md", false),
        ]));

        let review = Some(PathBuf::from("/skills/review/SKILL.md"));
        assert_eq!(named(&skills, "/review"), review);
        assert_eq!(named(&skills, "/review the cart\nand the till"), review);
        assert_eq!(named(&skills, "/review\nthe cart"), review);
        assert!(named(&skills, "/notes:search cart").is_some());
        for text in ["/deploy", "/reviews", "/ review", " /review", "review", "/"] {
            assert_eq!(named(&skills, text), None, "{text}");
        }
    }

    #[test]
    fn only_a_command_waits_for_the_first_list() {
        let mut skills = Skills::default();

        assert!(skills.may_come_for(&typed("/review")));
        assert!(!skills.may_come_for(&typed("Look at the cart")));
        skills.set(&list(&[]));
        assert!(!skills.may_come_for(&typed("/review")));
    }

    #[test]
    fn one_list_runs_at_a_time_and_a_change_meanwhile_asks_once_more() {
        let mut skills = Skills::default();

        assert!(skills.wants_list());
        assert!(!skills.wants_list());
        assert!(!skills.wants_list());
        assert!(skills.list_ended());
        assert!(!skills.list_ended());
        assert!(skills.wants_list());
    }

    #[test]
    fn the_palette_has_the_two_commands_and_each_skill_once() {
        let commands = commands(&list(&[
            skill("review", "/skills/review/SKILL.md", true),
            skill("review", "/other/review/SKILL.md", true),
            skill("clear", "/skills/clear/SKILL.md", true),
            skill("deploy", "/skills/deploy/SKILL.md", false),
        ]));

        let shown: Vec<(&str, CommandKind)> = commands
            .iter()
            .map(|command| (command.name.as_str(), command.kind))
            .collect();
        assert_eq!(
            shown,
            [
                ("compact", CommandKind::Command),
                ("clear", CommandKind::Command),
                ("review", CommandKind::Skill),
            ]
        );
    }

    #[test]
    fn a_reload_says_what_changed() {
        let mut view = AgentView::new_for_session_file("/srv/shop".into());
        let before = commands(&list(&[skill("review", "/skills/review/SKILL.md", true)]));

        let reloaded = read_skills_reload(
            &mut view,
            &answer(&[
                skill("ship", "/skills/ship/SKILL.md", true),
                skill("tidy", "/skills/tidy/SKILL.md", true),
            ]),
            &before,
        );

        let changes = CommandChanges {
            added: vec!["ship".to_owned(), "tidy".to_owned()],
            removed: vec!["review".to_owned()],
        };
        assert_eq!(reloaded, Ok(SkillsReloaded { skills: 2, changes }));
        assert_eq!(view.commands().len(), 4);
        assert!(read_skills_reload(&mut view, &Value::Null, &before).is_err());
    }
}

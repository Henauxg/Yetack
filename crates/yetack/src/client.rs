//! The client commands: each sends one request to the daemon, except `tail`, which follows its
//! events.

use std::io;
use std::path::PathBuf;

use anyhow::bail;
use clap::ValueEnum;
#[cfg(unix)]
use cockpit_client::BRIDGE_SUBCOMMAND;
use cockpit_client::{Backoff, Connection, Session, SessionUpdate, Transport, Welcome};
use cockpit_protocol::{
    AcpProgram, AgentId, AgentParams, Answer, AnswerParams, ApprovalAnswer, ApprovalDecision,
    Catchup, CredentialSource, Effort, Event, HarnessKind, ModelServerLogin, MoveParams,
    PermissionMode, PlanAnswer, PlanDecision, ProfileAddParams, ProfileChangeParams, ProfileParams,
    ProfileState, Prompt, PromptDelivery, PromptParams, QuestionAnswer, RenameParams, Request,
    ResponseBody, StartParams,
};
use serde::Serialize;
use serde_json::Value;

#[cfg(unix)]
use crate::cli::SERVE_SUBCOMMAND;
use crate::cli::{AnswerCommand, Command, HarnessArg, PROGRAM, ProfileCommand, SSH_FLAG, Target};
use cockpit_daemon::MCP_SUBCOMMAND;

/// The argument that makes a command read its text from stdin.
const STDIN_ARG: &str = "-";
/// The width of `list`'s title column; a longer title is shortened.
const TITLE_COLUMN: usize = 32;
/// What `list` prints in place of a control character.
const CONTROL_REPLACEMENT: char = '\u{fffd}';

/// Whether stdout still takes lines.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Stdout {
    Open,
    /// Its reader left, as after `| head`: not an error, but nothing more to print.
    Closed,
}

pub(crate) async fn run(target: &Target, command: Command) -> anyhow::Result<()> {
    let transport = target.transport()?;
    let request = match command {
        Command::List => return list(&transport).await,
        Command::Tail { agent } => return tail(transport, agent).await,
        Command::Profile { command } => return profile(&transport, command).await,
        #[cfg(unix)]
        Command::Serve | Command::Bridge | Command::Mcp => {
            bail!("{SERVE_SUBCOMMAND}, {BRIDGE_SUBCOMMAND} and {MCP_SUBCOMMAND} run on their own")
        }
        Command::Start {
            folder,
            prompt,
            title,
            model,
            mode,
            effort,
            profile,
        } => Request::AgentStart(StartParams {
            folder: agent_folder(target, folder)?,
            title,
            model,
            effort: effort.map(Effort::from),
            mode: mode.map(PermissionMode::from),
            prompt: prompt
                .map(|text| read_text(text).map(text_prompt))
                .transpose()?,
            profile: profile.unwrap_or_default(),
        }),
        Command::Prompt { agent, text, queue } => Request::AgentPrompt(PromptParams {
            agent,
            prompt: text_prompt(read_text(text)?),
            delivery: if queue {
                PromptDelivery::Queue
            } else {
                PromptDelivery::Steer
            },
        }),
        Command::Answer {
            agent,
            pending,
            answer,
        } => Request::AgentAnswer(AnswerParams {
            agent,
            pending,
            answer: answer_of(answer),
        }),
        Command::Interrupt { agent } => Request::AgentInterrupt(AgentParams { agent }),
        Command::ReloadSkills { agent } => Request::AgentReloadSkills(AgentParams { agent }),
        Command::ReloadPlugins { agent } => Request::AgentReloadPlugins(AgentParams { agent }),
        Command::Stop { agent } => Request::AgentStop(AgentParams { agent }),
        Command::Close { agent } => Request::AgentClose(AgentParams { agent }),
        Command::Rename { agent, title } => Request::AgentRename(RenameParams { agent, title }),
        Command::Move { agent, before } => Request::AgentMove(MoveParams { agent, before }),
    };
    let (connection, _) = connect(&transport).await?;
    match connection.request(request).await? {
        ResponseBody::AgentStarted { agent } => {
            print_line(&agent.get().to_string())?;
        }
        ResponseBody::Done => {}
        other => {
            print_line(&serde_json::to_string(&other)?)?;
        }
    }
    Ok(())
}

/// Connects as a client that drives the daemon.
async fn connect(transport: &Transport) -> anyhow::Result<(Connection, Welcome)> {
    let (connection, welcome) = Connection::connect(transport, None).await?;
    refuse_agent_session(&welcome)?;
    Ok((connection, welcome))
}

/// Fails when the daemon took this command for one of an agent's, which may only read the
/// terminals the user shares with that agent.
fn refuse_agent_session(welcome: &Welcome) -> anyhow::Result<()> {
    if let Some(agent) = welcome.agent_session {
        bail!(
            "this command runs under agent {}: a command under an agent can only read that agent's shared terminals (through `{PROGRAM} {MCP_SUBCOMMAND}`), not drive the daemon",
            agent.get()
        );
    }
    Ok(())
}

async fn list(transport: &Transport) -> anyhow::Result<()> {
    let (_, welcome) = connect(transport).await?;
    let Catchup::Snapshot(snapshot) = welcome.catchup else {
        bail!("the daemon sent no snapshot");
    };
    // TASKS counts the background tasks that still run. The update script finds the column by
    // its header, since an older binary prints none.
    let header = format!(
        "{:<4} {:<9} {:<4} {:<5} {:<5} {:<TITLE_COLUMN$} FOLDER",
        "ID", "STATUS", "WAIT", "TURNS", "TASKS", "TITLE"
    );
    if print_line(&header)? == Stdout::Closed {
        return Ok(());
    }
    let mut agents = snapshot.agents;
    agents.sort_by(|left, right| cockpit_protocol::list_order(left.place(), right.place()));
    for agent in agents {
        let row = format!(
            "{:<4} {:<9} {:<4} {:<5} {:<5} {:<TITLE_COLUMN$} {}",
            agent.id.get(),
            word(agent.status)?,
            agent.pending_count,
            agent.turns,
            agent.background_running,
            shorten(&printable(&agent.title), TITLE_COLUMN),
            printable(&agent.folder.display().to_string())
        );
        if print_line(&row)? == Stdout::Closed {
            return Ok(());
        }
    }
    Ok(())
}

/// Lists the profiles, or changes them and prints the profile as it is now.
async fn profile(transport: &Transport, command: ProfileCommand) -> anyhow::Result<()> {
    let request = match command {
        ProfileCommand::List => Request::ProfilesList,
        ProfileCommand::Add {
            name,
            harness,
            folder,
            command,
            folder_variable,
            use_environment_credentials,
        } => Request::ProfilesAdd(ProfileAddParams {
            name,
            folder,
            credentials: credentials(use_environment_credentials),
            harness: harness.into(),
            program: command.map(|command| AcpProgram {
                command,
                folder_variables: folder_variable,
            }),
            model_server: None,
            model_server_login: ModelServerLogin::Placeholder,
        }),
        ProfileCommand::Change {
            profile,
            name,
            use_environment_credentials,
        } => Request::ProfilesChange(ProfileChangeParams {
            profile,
            name,
            credentials: use_environment_credentials.map(credentials),
            program: None,
            model_server: None,
            model_server_login: None,
        }),
        ProfileCommand::Remove { profile } => Request::ProfilesRemove(ProfileParams { profile }),
    };
    let (connection, _) = connect(transport).await?;
    let profiles = match connection.request(request).await? {
        ResponseBody::Profiles { profiles, .. } => profiles,
        ResponseBody::Profile(state) => vec![state],
        ResponseBody::Done => return Ok(()),
        other => bail!("unexpected answer: {}", serde_json::to_string(&other)?),
    };
    let header = format!(
        "{:<4} {:<11} {:<13} {:<7} {:<20} FOLDER",
        "ID", "HARNESS", "SIGN-IN", "ENV KEY", "NAME"
    );
    if print_line(&header)? == Stdout::Closed {
        return Ok(());
    }
    for state in &profiles {
        if print_line(&profile_row(state)?)? == Stdout::Closed {
            return Ok(());
        }
    }
    for state in &profiles {
        let line = format!(
            "Sign in to {}: {}",
            printable(&state.profile.name),
            printable(&state.sign_in_command)
        );
        if print_line(&line)? == Stdout::Closed {
            return Ok(());
        }
    }
    Ok(())
}

fn credentials(use_environment_credentials: bool) -> CredentialSource {
    if use_environment_credentials {
        CredentialSource::Environment
    } else {
        CredentialSource::SignIn
    }
}

fn profile_row(state: &ProfileState) -> anyhow::Result<String> {
    let profile = &state.profile;
    let from_environment = match profile.credentials {
        CredentialSource::Environment => "daemon",
        CredentialSource::SignIn => "-",
    };
    Ok(format!(
        "{:<4} {:<11} {:<13} {:<7} {:<20} {}",
        profile.id.get(),
        harness_word(profile.harness),
        word(state.sign_in)?,
        from_environment,
        shorten(&printable(&profile.name), 20),
        printable(&profile.folder.display().to_string())
    ))
}

/// A harness as `--harness` takes it: "claude-code".
fn harness_word(harness: HarnessKind) -> String {
    HarnessArg::from(harness)
        .to_possible_value()
        .map_or_else(String::new, |value| value.get_name().to_owned())
}

/// Prints events as JSON lines until interrupted or stdout closes, reconnecting after a drop.
async fn tail(transport: Transport, agent: Option<AgentId>) -> anyhow::Result<()> {
    let mut session = Session::start(transport, Backoff::default());
    while let Some(update) = session.next_update().await {
        match update {
            SessionUpdate::Event(record) => {
                if (agent.is_none() || event_agent(&record.event) == agent)
                    && print_line(&serde_json::to_string(&record)?)? == Stdout::Closed
                {
                    return Ok(());
                }
            }
            SessionUpdate::Disconnected { error, retry_in } => {
                eprintln!("{PROGRAM}: disconnected ({error}); retrying in {retry_in:?}");
            }
            SessionUpdate::Connected(welcome) => refuse_agent_session(&welcome)?,
            // A terminal's output, a move's progress, the tasks, the harnesses and a search are not events of
            // the log.
            SessionUpdate::Connecting { .. }
            | SessionUpdate::Terminal(_)
            | SessionUpdate::MoveProgress(_)
            | SessionUpdate::TasksChanged(_)
            | SessionUpdate::ModelServersChanged(_)
            | SessionUpdate::HarnessesChanged(_)
            | SessionUpdate::SessionSearch(_) => {}
        }
    }
    Ok(())
}

fn event_agent(event: &Event) -> Option<AgentId> {
    match event {
        Event::AgentAdded(summary) | Event::AgentUpdated(summary) => Some(summary.id),
        Event::AgentRemoved { agent }
        | Event::TranscriptAppended { agent, .. }
        | Event::TranscriptChanged { agent, .. }
        | Event::DetailsChanged { agent, .. }
        | Event::DetailsUpdated { agent, .. }
        | Event::CommandsChanged { agent, .. } => Some(*agent),
        Event::PlanUsageChanged(_)
        | Event::SettingsChanged(_)
        | Event::ProfilePlanUsageChanged(_)
        | Event::ProfileSpendChanged { .. }
        | Event::ProfileSignInEnded { .. }
        | Event::ProfilesChanged { .. }
        | Event::ClaudeCommandChanged { .. } => None,
    }
}

fn answer_of(answer: AnswerCommand) -> Answer {
    match answer {
        AnswerCommand::Allow => Answer::Approval(ApprovalAnswer {
            decision: ApprovalDecision::Allow,
            message: None,
            always: None,
        }),
        AnswerCommand::Deny { message } => Answer::Approval(ApprovalAnswer {
            decision: ApprovalDecision::Deny,
            message,
            always: None,
        }),
        AnswerCommand::Question { answers } => Answer::Question {
            answers: answers
                .into_iter()
                .map(|answer| QuestionAnswer {
                    selected: if answer.is_empty() {
                        Vec::new()
                    } else {
                        vec![answer]
                    },
                    other: None,
                })
                .collect(),
        },
        AnswerCommand::Decline => Answer::Decline,
        AnswerCommand::Plan { decision, message } => Answer::Plan(PlanAnswer {
            decision: PlanDecision::from(decision),
            message,
        }),
    }
}

/// The daemon needs an absolute folder. A relative one is resolved here only for a local daemon:
/// this machine's working folder means nothing on an SSH host.
fn agent_folder(target: &Target, folder: PathBuf) -> anyhow::Result<PathBuf> {
    use anyhow::Context;

    if folder.is_absolute() {
        return Ok(folder);
    }
    if target.is_remote() {
        bail!(
            "give an absolute folder with --{SSH_FLAG}: {}",
            folder.display()
        );
    }
    std::path::absolute(&folder).with_context(|| format!("cannot resolve {}", folder.display()))
}

fn read_text(text: String) -> anyhow::Result<String> {
    use std::io::Read;

    use anyhow::Context;

    if text != STDIN_ARG {
        return Ok(text);
    }
    let mut read = String::new();
    io::stdin()
        .read_to_string(&mut read)
        .context("cannot read the prompt from stdin")?;
    Ok(read)
}

fn text_prompt(text: String) -> Prompt {
    Prompt {
        text,
        images: Vec::new(),
    }
}

/// Text from the daemon with its control characters replaced, since a terminal acts on them.
fn printable(text: &str) -> String {
    text.chars()
        .map(|c| {
            if c.is_control() {
                CONTROL_REPLACEMENT
            } else {
                c
            }
        })
        .collect()
}

fn shorten(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        return text.to_owned();
    }
    let mut short: String = text.chars().take(max_chars.saturating_sub(1)).collect();
    short.push('…');
    short
}

/// A protocol word, such as a status, as the daemon writes it.
fn word<T: Serialize>(value: T) -> anyhow::Result<String> {
    match serde_json::to_value(value)? {
        Value::String(word) => Ok(word),
        other => Ok(other.to_string()),
    }
}

/// Prints a line. A closed stdout, as after `| head`, is not an error.
fn print_line(line: &str) -> anyhow::Result<Stdout> {
    use std::io::Write;

    let mut stdout = io::stdout().lock();
    match writeln!(stdout, "{line}") {
        Ok(()) => Ok(Stdout::Open),
        Err(error) if error.kind() == io::ErrorKind::BrokenPipe => Ok(Stdout::Closed),
        Err(error) => Err(error.into()),
    }
}

#[cfg(test)]
mod tests {
    use cockpit_protocol::{ClaudeRoute, Profile, ProfileId, SignIn};

    use super::*;

    #[test]
    fn an_empty_answer_leaves_its_question_empty() {
        let answers = vec!["SQLite".to_owned(), String::new()];
        let given = |selected: &[&str]| QuestionAnswer {
            selected: selected.iter().map(|&label| label.to_owned()).collect(),
            other: None,
        };

        assert_eq!(
            answer_of(AnswerCommand::Question { answers }),
            Answer::Question {
                answers: vec![given(&["SQLite"]), given(&[])]
            }
        );
        assert_eq!(answer_of(AnswerCommand::Decline), Answer::Decline);
    }

    #[test]
    fn a_profiles_row_says_its_program_as_the_harness_flag_takes_it() {
        let row = |harness| {
            let row = profile_row(&ProfileState {
                profile: Profile {
                    id: ProfileId::new(2),
                    name: "Work".to_owned(),
                    folder: "/home/dev/.codex-work".into(),
                    credentials: CredentialSource::SignIn,
                    harness,
                    program: None,
                    model_server: None,
                    model_server_login: ModelServerLogin::Placeholder,
                },
                sign_in: SignIn::SignedIn,
                sign_in_command: String::new(),
                console_sign_in_command: None,
                login: None,
                spend: None,
                route: ClaudeRoute::Anthropic,
            });
            let row = row.unwrap();
            row.split_whitespace()
                .map(str::to_owned)
                .collect::<Vec<_>>()
        };

        assert_eq!(
            row(HarnessKind::Codex),
            [
                "2",
                "codex",
                "signed_in",
                "-",
                "Work",
                "/home/dev/.codex-work"
            ]
        );
        assert_eq!(row(HarnessKind::ClaudeCode)[1], "claude-code");
    }
}

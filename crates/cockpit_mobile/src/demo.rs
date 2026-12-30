//! `--demo`: made-up servers and agents, and no network, to look at the interface.

use std::collections::BTreeMap;
use std::time::{Duration, Instant, SystemTime};

use cockpit_app::machine::MachineId;
use cockpit_app::prefs::{ProfileColor, Project, ProjectId, ProjectRule};
use cockpit_app::sample::{self, GONE_FOLDER, LEXER_FILE, PARSER_FOLDER, SampleAgent};
use cockpit_app::state::machine_load::LoadView;
use cockpit_app::state::mcp_sign_in::{Finish, Poll, SignIn as McpSignIn, Waiting};
use cockpit_app::state::mcp_sign_in_page::SignInPage;
use cockpit_app::state::profiles::SignIns;
use cockpit_app::state::projects::{self, ProjectKey};
use cockpit_app::state::resume::{self, FolderState, Refusal};
use cockpit_app::state::update_offer::{GapKind, ProgramBuild, VersionGap};
use cockpit_app::state::{
    AgentEntry, Alert, AlertKind, AppState, Block, ConnectionState, Drafts, FormMenu, LastError,
    MachineState, NewAgentTab, RelocateAction, actions, apply_response, code_sign_in,
    model_servers, relocate,
};
use cockpit_client::ssh_key::public::{EcdsaPublicKey, Ed25519PublicKey, KeyData};
use cockpit_client::ssh_key::{HashAlg, PublicKey, Signature};
use cockpit_client::{SignError, SignFuture, SshSigner};
use cockpit_protocol::{
    AgentId, AgentStatus, AgentSummary, AllowOnce, AnswerState, Approval, Cores, CostUsd,
    CredentialSource, EditTexts, EffortSource, FileEdit, HarnessKind, ItemBody, ItemId,
    LoadHistory, MachineLoad, Mark, ModelFailure, ModelServerId, ModelServerLogin,
    ModelServerState, PROTOCOL_VERSION, PendingId, PermissionMode, Position, Profile, ProfileId,
    ReleaseVersion, Repository, ResourceUse, ServerLoad, SessionId, SessionUse, SignInWait,
    TaskProgress, TerminalId, Timestamp, TranscriptItem,
};
use dioxus::prelude::{Signal, WritableExt};
use p256::ecdsa::VerifyingKey;
use strum::{EnumString, IntoStaticStr, VariantArray};

use crate::add_server_form::FormError;
use crate::agents_view::FilterChoice;
use crate::app_lock::{AppLock, LockSettings};
use crate::demo_profiles::{self, ACP_PROFILE, CODEX_PROFILE, CONSOLE_PROFILE, WORK_PROFILE};
use crate::dictation::{Ask, Dictation, Field, REFUSED};
use crate::key::{KeyPlace, PhoneKey};
use crate::needs_user::NeedsUser;
use crate::phone_state::{Grouping, KeyState, PhoneState, Picker, Screen};
use crate::server::{ConfirmedKey, Server};
use crate::speech::{FromSpeech, Lacks, SpeechLanguage};

const KESTREL: MachineId = MachineId::new(1);
const ATLAS: MachineId = MachineId::new(2);
const MOTH: MachineId = MachineId::new(3);
const HERON: MachineId = MachineId::new(4);

const HOUR: u64 = 60 * 60;
const DAY: u64 = 24 * HOUR;

/// After every item of the first agent's sample.
const EDIT_APPROVAL_ITEM: u32 = 500;

/// What the demo opens on: `--demo machines`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, EnumString, IntoStaticStr, VariantArray)]
#[strum(serialize_all = "kebab-case")]
pub enum Scene {
    #[default]
    Agents,
    Filtered,
    Grouping,
    Project,
    Empty,
    Connecting,
    Nothing,
    Machines,
    AddServer,
    AddServerError,
    SshKey,
    HostKeyFirst,
    HostKeyChanged,
    HostKeysDamaged,
    ForgetHostKeys,
    KeyRefused,
    SignFailed,
    SignTimeout,
    NoKey,
    Agent,
    Tabs,
    Files,
    File,
    Menu,
    RowMenu,
    AgentProject,
    Projects,
    EditProject,
    NewProject,
    TemporaryProject,
    ProjectRule,
    DeleteProject,
    Profiles,
    ProfilesMachine,
    Profile,
    ProfileSignIn,
    ProfileBilling,
    ProfileCode,
    ProfileServer,
    PickServer,
    ModelServer,
    ModelServerFailed,
    AddProfile,
    ProfileProgram,
    AddModelServer,
    RemoveProfile,
    ProfilesMenu,
    ProfileOrder,
    CopyProfiles,
    CopyTarget,
    Blocks,
    McpServers,
    McpServer,
    McpSignInPage,
    McpSignIn,
    AgentMap,
    Subagent,
    SubagentWaits,
    Terminal,
    SharedTerminal,
    NewAgent,
    NewAgentFolder,
    NewAgentProfile,
    ResumeSession,
    WorkingFolder,
    Move,
    MoveFar,
    MoveFolder,
    FolderGone,
    Dictating,
    DictationLanguage,
    DictationDownload,
    DictationService,
    DictationRefused,
    Banner,
    Problem,
    Settings,
    LockTimes,
    NoPin,
    Locked,
}

/// The lock of a scene. Only `Locked` starts locked, and Unlock opens it.
pub fn lock(scene: Scene) -> AppLock {
    if scene == Scene::NoPin {
        return AppLock::new(LockSettings::default(), /* is_secure */ false);
    }
    AppLock::made_up(scene == Scene::Locked)
}

/// The dictation a scene opens on: one into the first agent's message, or what a menu asks about.
pub fn dictation(scene: Scene) -> Dictation {
    let field = Field::Message(first_agent());
    let mut dictation = Dictation::default();
    match scene {
        Scene::Dictating => {
            dictation.start(field, Some(Screen::Agent(first_agent())));
            let session = dictation.session.as_ref().map(|session| session.id);
            let session = session.unwrap_or_default();
            for event in [
                FromSpeech::Opened {
                    session,
                    text: Some(("Now add a test for ".to_owned(), String::new())),
                },
                FromSpeech::Ready { session },
                FromSpeech::Settled {
                    session,
                    text: "entries that are too old, and run".to_owned(),
                },
                FromSpeech::Words {
                    session,
                    text: "the whole suite".to_owned(),
                },
            ] {
                dictation.hear(event, Instant::now());
            }
        }
        Scene::DictationDownload => {
            dictation.ask = Some(Ask::Download(SpeechLanguage {
                tag: "fr-FR".to_owned(),
                name: "French".to_owned(),
                region: "France".to_owned(),
            }));
        }
        Scene::DictationService => {
            dictation.ask = Some(Ask::Service {
                lacks: Lacks::Speech,
                field,
            });
        }
        // The first note of the app.
        Scene::DictationRefused => dictation.refused_note = Some(0),
        _ => {}
    }
    dictation
}

/// The conversation and details of each agent of `state`: a sample's, the samples taken in turn.
/// An agent that runs in Codex takes one of Codex's, and one that runs in opencode its own.
/// The live sample, whose conversation comes in pages of its own, is left out.
pub fn samples(state: &AppState) -> BTreeMap<AgentId, SampleAgent> {
    let samples = paired(state).into_iter();
    samples
        .filter_map(|(agent, sample)| {
            let summary = state.agents.get(&agent)?.summary.clone();
            Some((agent, SampleAgent { summary, ..sample }))
        })
        .collect()
}

fn paired(state: &AppState) -> Vec<(AgentId, SampleAgent)> {
    let samples: Vec<SampleAgent> = sample::agents(SystemTime::now())
        .into_iter()
        .filter(|sample| !sample.items.is_empty())
        .collect();
    let agents_of = |harness: HarnessKind| {
        let of_harness = state
            .agents
            .values()
            .filter(move |entry| entry.summary.harness == harness);
        of_harness.map(AgentEntry::id)
    };
    let mut paired: Vec<(AgentId, SampleAgent)> = agents_of(HarnessKind::ClaudeCode)
        .zip(samples.iter().cycle().cloned())
        .collect();
    if let Some((_, first)) = paired.first_mut() {
        first.items.push(edit_approval());
    }
    paired.extend(agents_of(HarnessKind::Codex).zip(sample::codex_agents(SystemTime::now())));
    paired.extend(agents_of(HarnessKind::Acp).zip(sample::acp::acp_agents(SystemTime::now())));
    paired
}

/// Claude asks to change a file: none of the samples waits for that.
fn edit_approval() -> TranscriptItem {
    let edit = FileEdit {
        path: sample::in_folder(PARSER_FOLDER, LEXER_FILE),
        old_text: "    let (mut line, mut column) = (1, 1);\n".to_owned(),
        new_text: "    let mut line = 1;\n    let mut column = 1;\n".to_owned(),
        texts: EditTexts::Kept,
    };
    let approval = Approval {
        pending: PendingId::new("demo-edit".to_owned()),
        tool: "Edit".to_owned(),
        summary: LEXER_FILE.to_owned(),
        input: serde_json::Value::Null,
        edit: Some(edit),
        reason: None,
        answer: AnswerState::Waiting,
        tool_call: None,
        always: Vec::new(),
        allow_once: AllowOnce::Offered,
    };
    sample::item(EDIT_APPROVAL_ITEM, None, ItemBody::Approval(approval))
}

/// The state a scene opens on.
pub fn scene(scene: Scene) -> (AppState, PhoneState) {
    let (mut state, mut phone) = agents();
    match scene {
        Scene::Agents | Scene::Locked => {}
        Scene::Settings | Scene::LockTimes | Scene::NoPin => {
            phone.open(Screen::Settings);
            if scene == Scene::LockTimes {
                phone.picker = Some(Picker::LockAfter);
            }
        }
        Scene::Filtered => {
            FilterChoice::Status(AgentStatus::NeedsYou).choose(&mut state);
            phone.project = Some(project_key(LEDGER));
        }
        Scene::Grouping => phone.picker = Some(Picker::Grouping),
        Scene::Project => phone.picker = Some(Picker::Project),
        Scene::Empty => {
            state = AppState::new();
            phone = PhoneState {
                key: phone.key,
                ..PhoneState::default()
            };
        }
        Scene::Connecting => {
            state.agents.clear();
            for (_, known) in state.machines.all_mut() {
                known.connection = ConnectionState::Connecting { attempt: 1 };
                known.version_gap = None;
            }
        }
        Scene::Nothing => {
            FilterChoice::Status(AgentStatus::Exited).choose(&mut state);
            phone.machine = Some(KESTREL);
        }
        Scene::Machines => phone.open(Screen::Machines),
        Scene::AddServer | Scene::AddServerError => {
            phone.open(Screen::Machines);
            phone.open_add_server();
            phone.form.address = "ops@lark.example.org".to_owned();
            if scene == Scene::AddServerError {
                phone.form.error = Some(FormError::Path);
            }
        }
        Scene::SshKey => {
            phone.open(Screen::Machines);
            phone.open(Screen::SshKey);
        }
        Scene::HostKeyFirst => stop(&mut state, &mut phone, lark_key()),
        Scene::HostKeyChanged => stop(
            &mut state,
            &mut phone,
            NeedsUser::HostKeyChanged(made_up_key(5)),
        ),
        Scene::HostKeysDamaged | Scene::ForgetHostKeys => {
            for machine in [KESTREL, ATLAS, MOTH, HERON] {
                if let Some(known) = state.machines.get_mut(machine) {
                    known.connection = ConnectionState::Disconnected {
                        error: String::new(),
                        retry_at: Some(Instant::now()),
                    };
                }
                phone.stopped(machine, NeedsUser::KnownHostsDamaged { line: 3 });
            }
            phone.open(Screen::Machines);
            if scene == Scene::ForgetHostKeys {
                phone.open(Screen::Stop(ATLAS));
            }
        }
        Scene::KeyRefused => stop(
            &mut state,
            &mut phone,
            NeedsUser::KeyRefused {
                user: "deploy".to_owned(),
            },
        ),
        Scene::SignFailed => stop(
            &mut state,
            &mut phone,
            NeedsUser::SignFailed(
                "android.security.keystore.UserNotAuthenticatedException: User not authenticated"
                    .to_owned(),
            ),
        ),
        Scene::SignTimeout => stop(&mut state, &mut phone, NeedsUser::SignTimeout),
        Scene::NoKey => {
            let error = "the Android Keystore failed: java.security.KeyStoreException".to_owned();
            phone.key = KeyState::Failed(error.clone());
            stop(&mut state, &mut phone, NeedsUser::NoKey(error));
        }
        Scene::Agent => phone.open_agent(&mut state, waiting_agent()),
        Scene::Tabs => {
            let agent = open_first(&mut state, &mut phone);
            phone.open_file(&mut state, agent, LEXER_FILE.into(), None);
            phone.open_tabs(&mut state, agent);
        }
        Scene::Files => {
            let agent = open_first(&mut state, &mut phone);
            phone.open_files(&mut state, agent);
        }
        Scene::File => {
            let agent = open_first(&mut state, &mut phone);
            phone.open_file(&mut state, agent, LEXER_FILE.into(), Some(17));
        }
        Scene::Banner => {
            open_first(&mut state, &mut phone);
            let agent = waiting_agent();
            let activity = state
                .agents
                .get(&agent)
                .and_then(|entry| entry.summary.activity.clone());
            let alert = Alert {
                agent,
                kind: AlertKind::NeedsYou,
                title: String::new(),
                body: activity.unwrap_or_default(),
            };
            phone.raise_banner(&state, vec![alert]);
        }
        Scene::Menu => {
            let agent = open_first(&mut state, &mut phone);
            phone.picker = Some(Picker::Agent(agent));
        }
        Scene::RowMenu => phone.picker = Some(Picker::AgentRow(idle_agent())),
        Scene::AgentProject => phone.picker = Some(Picker::AgentProject(idle_agent())),
        Scene::Projects => {
            make_temporary(&mut state);
            phone.open(Screen::Projects);
        }
        Scene::EditProject => phone.open_project(project_key(LEDGER)),
        Scene::NewProject => {
            phone.open(Screen::Projects);
            phone.new_project(&mut state);
        }
        Scene::TemporaryProject => {
            let key = make_temporary(&mut state);
            phone.open_project(key);
        }
        Scene::ProjectRule | Scene::DeleteProject => {
            phone.open_project(project_key(LEDGER));
            let id = ProjectId::new(LEDGER);
            phone.picker = Some(if scene == Scene::ProjectRule {
                Picker::ProjectRule(id)
            } else {
                Picker::DeleteProject(id)
            });
        }
        Scene::Profiles
        | Scene::ProfilesMachine
        | Scene::ProfilesMenu
        | Scene::ProfileOrder
        | Scene::CopyProfiles
        | Scene::CopyTarget
        | Scene::Profile
        | Scene::ProfileSignIn
        | Scene::ProfileBilling
        | Scene::ProfileCode
        | Scene::ProfileServer
        | Scene::PickServer
        | Scene::ModelServer
        | Scene::ModelServerFailed
        | Scene::AddProfile
        | Scene::ProfileProgram
        | Scene::AddModelServer
        | Scene::RemoveProfile => open_profiles(&mut state, &mut phone, scene),
        Scene::Blocks => {
            let agent = open_first(&mut state, &mut phone);
            phone.open_block(&mut state, agent, Block::Tasks);
        }
        Scene::McpServers | Scene::McpServer | Scene::McpSignInPage | Scene::McpSignIn => {
            let agent = open_first(&mut state, &mut phone);
            // The demo's details give the servers' status.
            phone.open_mcp_servers(&mut state, agent);
            if scene == Scene::McpServer {
                phone.open_mcp_server(&mut state, agent, "tickets".to_owned());
            }
            let sign_in = match (scene, waiting_sign_in()) {
                (Scene::McpSignInPage, Some(waiting)) => Some(McpSignIn::ToOpen(waiting)),
                (Scene::McpSignIn, Some(waiting)) => Some(McpSignIn::InBrowser(waiting)),
                _ => None,
            };
            if let Some(sign_in) = sign_in {
                let server = "calendar".to_owned();
                state
                    .ui
                    .mcp_sign_ins
                    .insert((agent, server.clone()), sign_in);
                phone.open_mcp_server(&mut state, agent, server);
            }
        }
        Scene::AgentMap | Scene::Subagent | Scene::SubagentWaits => {
            if let Some(agent) = open_map_agent(&mut state, &mut phone) {
                match scene {
                    Scene::Subagent => phone.open_subagent(&mut state, agent, parent_subagent()),
                    Scene::SubagentWaits => {
                        phone.open_subagent(&mut state, agent, waiting_subagent())
                    }
                    _ => {}
                }
            }
        }
        Scene::Terminal | Scene::SharedTerminal => {
            let agent = open_first(&mut state, &mut phone);
            let number = if scene == Scene::Terminal { 1 } else { 2 };
            let terminal = MachineId::of(agent).app_terminal(TerminalId::new(number));
            phone.show_terminal(&mut state, agent, terminal);
        }
        Scene::NewAgent | Scene::NewAgentFolder | Scene::NewAgentProfile | Scene::ResumeSession => {
            open_form(&mut state, &mut phone, scene)
        }
        Scene::WorkingFolder
        | Scene::Move
        | Scene::MoveFar
        | Scene::MoveFolder
        | Scene::FolderGone => open_move(&mut state, &mut phone, scene),
        Scene::Dictating => {
            open_first(&mut state, &mut phone);
        }
        Scene::DictationLanguage | Scene::DictationDownload | Scene::DictationService => {
            open_first(&mut state, &mut phone);
            phone.picker = Some(match scene {
                Scene::DictationDownload => Picker::DictationDownload,
                Scene::DictationService => Picker::DictationService,
                _ => Picker::DictationLanguage,
            });
        }
        Scene::DictationRefused => {
            open_first(&mut state, &mut phone);
            state.ui.report(REFUSED.to_owned());
        }
        Scene::Problem => {
            phone.problem = Some("cannot understand servers.json: expected value".to_owned());
        }
    }
    (state, phone)
}

/// Opens the new agent form as `scene` shows it.
fn open_form(state: &mut AppState, phone: &mut PhoneState, scene: Scene) {
    let mut drafts = Drafts::default();
    phone.open_new_agent(state, &mut drafts);
    match scene {
        Scene::NewAgentFolder => phone.open(Screen::NewAgentFolder),
        Scene::NewAgentProfile => phone.open_form_menu(state, &drafts, FormMenu::Profile),
        Scene::ResumeSession => {
            actions::with_new_agent_form(state, |form| form.tab = NewAgentTab::Resume);
        }
        _ => {}
    }
}

/// Opens what `scene` shows of atlas's profiles and model servers.
fn open_profiles(state: &mut AppState, phone: &mut PhoneState, scene: Scene) {
    let mut drafts = Drafts::default();
    phone.open(Screen::Machines);
    phone.open_profiles(state, ATLAS);
    let console = ProfileId::new(CONSOLE_PROFILE);
    let codex = ProfileId::new(CODEX_PROFILE);
    let local = ProfileId::new(ACP_PROFILE);
    let small = ModelServerId::new(sample::model_servers::CODER_SMALL);
    match scene {
        Scene::ProfilesMachine => phone.picker = Some(Picker::ProfilesMachine),
        Scene::ProfilesMenu => phone.picker = Some(Picker::Profiles),
        Scene::ProfileOrder => phone.open(Screen::ProfileOrder),
        Scene::CopyProfiles | Scene::CopyTarget => {
            // The other machine has the first profile alone, so that the copy has some to add.
            if let Some(other) = state.machines.get_mut(MachineId::new(1)) {
                other.profiles.truncate(1);
            }
            phone.open_copy_profiles(state);
            if scene == Scene::CopyTarget {
                phone.picker = Some(Picker::CopyTarget);
            }
        }
        Scene::Profile => phone.open_profile(state, ProfileId::DEFAULT),
        Scene::ProfileSignIn => phone.open_profile(state, ProfileId::new(WORK_PROFILE)),
        Scene::ProfileBilling => phone.open_profile(state, console),
        Scene::RemoveProfile => {
            phone.open_profile(state, console);
            phone.picker = Some(Picker::RemoveProfile(ATLAS, console));
        }
        Scene::ProfileCode => {
            for outgoing in code_sign_in::start(state, ATLAS, codex) {
                if let Some(answer) = demo_profiles::answer(state, ATLAS, &outgoing.request) {
                    let method = outgoing.request.method();
                    apply_response(state, &mut drafts, method, outgoing.purpose, answer, ATLAS);
                }
            }
            phone.open_profile(state, codex);
        }
        Scene::ProfileServer => phone.open_profile(state, local),
        Scene::PickServer => {
            phone.open_profile(state, local);
            model_servers::toggle_menu(state);
            phone.follow_profiles(state);
        }
        Scene::ModelServer => {
            let large = ModelServerId::new(sample::model_servers::CODER_LARGE);
            phone.open_listed_server(state, large);
        }
        Scene::ModelServerFailed => {
            let mut servers = model_servers::servers(state, ATLAS).to_vec();
            let status = servers.iter_mut().find(|status| status.server.id == small);
            if let Some(status) = status {
                status.state = ModelServerState::Failed(ModelFailure {
                    reason: "The start command ended with code 127".to_owned(),
                    output: "coder-small.sh: line 12: llama-server: command not found".to_owned(),
                });
            }
            model_servers::changed(state, ATLAS, servers);
            phone.open_listed_server(state, small);
        }
        Scene::AddProfile | Scene::ProfileProgram => {
            phone.open_add_profile(state, &mut drafts);
            if scene == Scene::ProfileProgram {
                phone.picker = Some(Picker::ProfileProgram);
            }
        }
        Scene::AddModelServer => phone.open_add_model_server(state, &mut drafts),
        _ => {}
    }
}

/// Opens what `scene` shows of a conversation that moves.
fn open_move(state: &mut AppState, phone: &mut PhoneState, scene: Scene) {
    let mut drafts = Drafts::default();
    if scene == Scene::FolderGone {
        let agent = gone_agent();
        phone.open_agent(state, agent);
        let refusal = Refusal {
            reason: format!("{GONE_FOLDER} is not a folder on this machine"),
            folder_state: FolderState::Gone,
        };
        resume::refused(state, agent, GONE_FOLDER.into(), refusal);
        return;
    }
    let agent = idle_agent();
    phone.open_agent(state, agent);
    if scene == Scene::WorkingFolder {
        phone.picker = Some(Picker::WorkingFolder(agent));
        return;
    }
    phone.open_relocate(state, &mut drafts, agent, RelocateAction::Move);
    if scene == Scene::MoveFar {
        relocate::pick_machine(state, &mut drafts, KESTREL, agent);
    }
    if scene == Scene::MoveFolder {
        phone.open(Screen::RelocateFolder(agent));
    }
}

/// An agent that can move: it waits for its next message.
pub fn idle_agent() -> AgentId {
    ATLAS.app_agent(AgentId::new(RELEASE_NOTES))
}

/// Another agent than the first that waits for the user, on another server.
pub fn waiting_agent() -> AgentId {
    ATLAS.app_agent(AgentId::new(2))
}

/// The agent that exited, whose folder is gone.
pub fn gone_agent() -> AgentId {
    ATLAS.app_agent(AgentId::new(CERTIFICATES))
}

/// A sign-in whose page the demo leaves closed, and whose address the user has to paste.
fn waiting_sign_in() -> Option<Waiting> {
    Some(Waiting {
        page: SignInPage::of("https://calendar.example.com/authorize?state=demo")?,
        finish: Finish::Paste {
            reason: "The app cannot listen on port 8765 of this phone: it is taken.".to_owned(),
        },
        since: Instant::now(),
        opened: true,
        poll: Poll::default(),
    })
}

/// The agent whose sample has files.
pub fn first_agent() -> AgentId {
    KESTREL.app_agent(AgentId::new(1))
}

/// Opens the first agent's page.
fn open_first(state: &mut AppState, phone: &mut PhoneState) -> AgentId {
    let agent = first_agent();
    phone.open_agent(state, agent);
    agent
}

/// The subagent of the map's sample that runs in the background, and started others.
pub fn parent_subagent() -> ItemId {
    ItemId::new(106)
}

/// The one of those that runs.
#[cfg(test)]
pub fn child_subagent() -> ItemId {
    ItemId::new(154)
}

/// The subagent of the map's sample that waits for you.
pub fn waiting_subagent() -> ItemId {
    ItemId::new(108)
}

/// Opens the page of the agent whose sample has subagents, then its map.
fn open_map_agent(state: &mut AppState, phone: &mut PhoneState) -> Option<AgentId> {
    let (agent, sample) = paired(state).into_iter().find(|(_, sample)| {
        let mut subagents = sample.details.subagents.iter();
        subagents.any(|subagent| subagent.item == waiting_subagent())
    })?;
    // The subagents run in the turn that the sample's agent is in.
    let entry = state.agents.get_mut(&agent)?;
    entry.summary.title = sample.summary.title;
    entry.summary.status = sample.summary.status;
    entry.summary.turns = sample.summary.turns;
    phone.open_agent(state, agent);
    phone.open_map(state, agent);
    Some(agent)
}

/// Opens what atlas waits with.
fn stop(state: &mut AppState, phone: &mut PhoneState, needs: NeedsUser) {
    if let Some(known) = state.machines.get_mut(ATLAS) {
        known.connection = ConnectionState::Disconnected {
            error: String::new(),
            retry_at: Some(Instant::now()),
        };
    }
    phone.stopped(ATLAS, needs);
    phone.open(Screen::Machines);
    phone.open(Screen::Stop(ATLAS));
}

fn lark_key() -> NeedsUser {
    NeedsUser::UnknownHostKey(made_up_key(4))
}

/// A key no one has the private half of.
fn made_up_key(number: u8) -> PublicKey {
    PublicKey::from(KeyData::Ed25519(Ed25519PublicKey([number; 32])))
}

/// An ECDSA P-256 key, as the Keystore makes, that no one has the private half of: its point's x
/// is one byte repeated.
fn made_up_phone_key() -> PublicKey {
    let point = (0..=u8::MAX).find_map(|byte| {
        let mut compressed = [byte; 33];
        compressed[0] = 2;
        VerifyingKey::from_sec1_bytes(&compressed).ok()
    });
    point.map_or_else(
        || made_up_key(7),
        |point| PublicKey::from(KeyData::Ecdsa(EcdsaPublicKey::from(point))),
    )
}

/// How long the demo takes to connect.
const ATTEMPT_TIME: Duration = Duration::from_millis(1200);

/// Plays an attempt to connect that the user asked for: moth and heron fail again, and the other
/// servers answer.
pub async fn play_attempt(
    mut state: Signal<AppState>,
    mut phone: Signal<PhoneState>,
    machine: MachineId,
) {
    if let Some(known) = state.write().machines.get_mut(machine) {
        known.connecting(1, LastError::Keep);
    }
    tokio::time::sleep(ATTEMPT_TIME).await;
    let mut state = state.write();
    let Some(known) = state
        .machines
        .get_mut(machine)
        .filter(|known| !known.is_off())
    else {
        return;
    };
    let retry_at = Some(Instant::now() + DEMO_RETRY);
    match machine {
        MOTH => known.lost(MOTH_ERROR.to_owned(), retry_at),
        HERON => known.lost(String::new(), retry_at),
        _ => {
            known.connection = ConnectionState::Connected;
            known.caught_up = true;
            phone.write().connected(machine);
        }
    }
}

/// How long the demo's servers that do not answer wait before their next attempt.
const DEMO_RETRY: Duration = Duration::from_secs(20);
const MOTH_ERROR: &str = "cannot connect to moth.example.org port 22: connection timed out";

/// The servers, their agents and their loads, as the mockups show them.
pub fn agents() -> (AppState, PhoneState) {
    let mut state = AppState::new();
    let mut phone = PhoneState::with_servers(
        &mut state,
        vec![
            server("kestrel", "ops", "kestrel.lan"),
            server("atlas", "deploy", "atlas.example.net"),
            server("moth", "ops", "moth.example.org"),
            server("heron", "ops", "heron.example.org"),
        ],
    );
    phone.key = KeyState::Ready(PhoneKey::new(
        DemoSigner(made_up_phone_key()),
        KeyPlace::StrongBox,
    ));
    Grouping::ProjectThenMachine.apply(&mut state);
    state.prefs.projects.list = PROJECTS.iter().map(project).collect();
    connect(&mut state, &mut phone, KESTREL, load(6.6, 16, 22, 64));
    connect(&mut state, &mut phone, ATLAS, load(37.4, 48, 160, 256));
    if let Some(known) = state.machines.get_mut(MOTH) {
        known.connection = ConnectionState::Disconnected {
            error: MOTH_ERROR.to_owned(),
            retry_at: Some(Instant::now() + DEMO_RETRY),
        };
        phone
            .last_seen
            .insert(MOTH, SystemTime::now() - Duration::from_secs(4 * 60));
    }
    if let Some(known) = state.machines.get_mut(HERON) {
        known.connection = ConnectionState::Disconnected {
            error: String::new(),
            retry_at: Some(Instant::now() + Duration::from_secs(20)),
        };
        known.version_gap = Some(VersionGap {
            kind: GapKind::OlderProtocol,
            details: String::new(),
            daemon: Some(ProgramBuild {
                version: ReleaseVersion::new("0.4.2".to_owned()),
                commit: None,
            }),
            protocol: PROTOCOL_VERSION - 1,
        });
    }
    for agent in sample() {
        let id = agent.id;
        state.agents.insert(id, AgentEntry::new(agent));
    }
    // Each works in its sample's folder, which the conversation's paths are in.
    for (agent, sample) in paired(&state) {
        if let Some(entry) = state.agents.get_mut(&agent) {
            entry.summary.folder = sample.summary.folder;
        }
    }
    if let Some(entry) = state.agents.get_mut(&gone_agent()) {
        entry.summary.folder = GONE_FOLDER.into();
    }
    state
        .ui
        .unread
        .insert(ATLAS.app_agent(AgentId::new(RELEASE_NOTES)));
    phone.opened = Some(KESTREL.app_agent(AgentId::new(TIDE_OFFSET)));
    (state, phone)
}

fn server(name: &str, user: &str, host: &str) -> Server {
    Server {
        name: name.to_owned(),
        host: host.to_owned(),
        port: 22,
        user: user.to_owned(),
        remote_command: format!("/home/{user}/.local/bin/yetack"),
        confirmed: (name == "atlas").then(|| ConfirmedKey {
            fingerprint: made_up_key(6).fingerprint(HashAlg::Sha256).to_string(),
            at: ago(19 * DAY),
        }),
    }
}

/// Personal is signed in, Work is not, Team API is signed in to a Console login, whose agents
/// spent $5.47 here, ChatGPT's agents run in Codex, and those of Local models in opencode.
fn connect(state: &mut AppState, phone: &mut PhoneState, machine: MachineId, load: MachineLoad) {
    let profiles = vec![
        profile(0, "Personal"),
        profile(WORK_PROFILE, "Work"),
        profile(CONSOLE_PROFILE, "Team API"),
        Profile {
            folder: "/home/dev/.codex".into(),
            harness: HarnessKind::Codex,
            ..profile(CODEX_PROFILE, "ChatGPT")
        },
        sample::acp::acp_profile(ProfileId::new(ACP_PROFILE)),
    ];
    let states = profiles.iter().map(|profile| {
        let state = demo_profiles::profile_state(profile.clone(), None);
        (profile.id, state)
    });
    let mut codex_usage = sample::plan_usage(SystemTime::now());
    for window in codex_usage.windows.values_mut() {
        window.utilization = Some(0.12);
    }
    let sign_ins = SignIns {
        states: states.collect(),
        checked_at: Some(SystemTime::now()),
        ..SignIns::default()
    };
    if let Some(known) = state.machines.get_mut(machine) {
        *known = MachineState {
            connection: ConnectionState::Connected,
            daemon_version: Some(ReleaseVersion::new("0.5.0".to_owned())),
            agent_tools: true,
            home: Some("/home/dev".into()),
            profiles,
            sign_ins,
            harnesses: sample::harnesses(),
            plan_usage: sample::plan_usage(SystemTime::now()),
            other_plan_usage: BTreeMap::from([(ProfileId::new(CODEX_PROFILE), codex_usage)]),
            model_servers: sample::model_servers::servers(),
            ..known.clone()
        };
    }
    phone.loads.insert(machine, LoadView::Known(Box::new(load)));
}

fn profile(id: u32, name: &str) -> Profile {
    Profile {
        id: ProfileId::new(id),
        name: name.to_owned(),
        folder: format!("/home/dev/.claude-{id}").into(),
        credentials: CredentialSource::SignIn,
        harness: HarnessKind::ClaudeCode,
        program: None,
        model_server: None,
        model_server_login: ModelServerLogin::Placeholder,
    }
}

fn load(cpu: f64, cores: u16, used: u64, total: u64) -> MachineLoad {
    const GIGABYTE: u64 = 1 << 30;
    MachineLoad {
        taken_at: ago(0),
        server: ServerLoad {
            cores,
            cpu: Cores::new(cpu),
            memory_used_bytes: used * GIGABYTE,
            memory_total_bytes: total * GIGABYTE,
            load_average: None,
        },
        agents: Vec::new(),
        others: ResourceUse::default(),
        history: LoadHistory::default(),
    }
}

/// The moment `seconds` ago.
fn ago(seconds: u64) -> Timestamp {
    let moment = SystemTime::now() - Duration::from_secs(seconds);
    Timestamp::from_system_time(moment).unwrap_or_else(|| Timestamp::from_unix_millis(0))
}

struct DemoProject {
    id: u32,
    name: &'static str,
    repository: &'static str,
    color: ProfileColor,
}

const TIDE_CHARTS: u32 = 1;
const LEDGER: u32 = 2;

const PROJECTS: [DemoProject; 3] = [
    DemoProject {
        id: TIDE_CHARTS,
        name: "Tide charts",
        repository: TIDES,
        color: ProfileColor::Violet,
    },
    DemoProject {
        id: LEDGER,
        name: "Ledger",
        repository: LEDGERS,
        color: ProfileColor::Blue,
    },
    DemoProject {
        id: 3,
        name: "Orchard ML",
        repository: ORCHARD,
        color: ProfileColor::Green,
    },
];

fn project(demo: &DemoProject) -> Project {
    Project {
        id: ProjectId::new(demo.id),
        name: demo.name.to_owned(),
        color: demo.color,
        rules: vec![ProjectRule::Repository(Repository::from_remote(
            demo.repository,
        ))],
    }
}

/// Deletes the project of the tides, whose repository then makes a temporary one.
pub fn make_temporary(state: &mut AppState) -> ProjectKey {
    projects::delete(state, ProjectId::new(TIDE_CHARTS));
    ProjectKey::Repository(Repository::from_remote(TIDES))
}

fn project_key(id: u32) -> ProjectKey {
    ProjectKey::Kept(ProjectId::new(id))
}

const TIDE_OFFSET: u32 = 2;
const RELEASE_NOTES: u32 = 1;
const CERTIFICATES: u32 = 5;

const TIDES: &str = "github.com/acme/tides";
const LEDGERS: &str = "github.com/acme/ledger";
const ORCHARD: &str = "github.com/acme/orchard";

/// The agents, each machine's in its daemon's order.
fn sample() -> Vec<AgentSummary> {
    use AgentStatus::{Exited, Idle, NeedsYou, Working};

    let agent = |machine: MachineId, id: u32, repository: &str, title: &str, status, seconds| {
        let moment = ago(seconds);
        AgentSummary {
            id: machine.app_agent(AgentId::new(id)),
            title: title.to_owned(),
            folder: format!("/home/dev/{repository}").into(),
            status,
            activity: None,
            pending_count: u16::from(status == NeedsYou),
            model: None,
            effort: None,
            effort_source: EffortSource::Chosen,
            mode: PermissionMode::Default,
            task_progress: None,
            context_percent: None,
            cache_expires_at: None,
            turns: 4,
            cost: CostUsd::new(0.0),
            started_at: ago(4 * DAY),
            last_activity_at: Some(moment),
            quiet_since: None,
            turn_started_at: (status == Working).then_some(moment),
            session: Some(SessionId::new(format!("demo-{}-{id}", machine.get()))),
            session_use: SessionUse::Own,
            position: Position::new(1_000 - id),
            profile: ProfileId::new(u32::from(repository == LEDGERS)),
            harness: HarnessKind::ClaudeCode,
            sign_in_wait: SignInWait::NotWaiting,
            background_running: 0,
            mark: Mark::Unmarked,
            repository: Some(Repository::from_remote(repository)),
            harness_version: None,
            fork_support: None,
            starting_since: None,
            next_scheduled_at: None,
            task: None,
            model_wait: None,
        }
    };
    let says = |summary: AgentSummary, activity: &str, context: u8| AgentSummary {
        activity: Some(activity.to_owned()),
        context_percent: Some(context),
        ..summary
    };
    let quiet = |summary: AgentSummary, context: u8| AgentSummary {
        context_percent: Some(context),
        ..summary
    };
    vec![
        says(
            agent(KESTREL, 1, TIDES, "Port the chart to SVG", NeedsYou, 40),
            "Asks which renderer to keep",
            34,
        ),
        AgentSummary {
            task_progress: Some(TaskProgress { done: 2, total: 4 }),
            ..says(
                agent(
                    KESTREL,
                    TIDE_OFFSET,
                    TIDES,
                    "Fix the tide offset",
                    Working,
                    180,
                ),
                "Running cargo test tz",
                61,
            )
        },
        quiet(
            agent(
                ATLAS,
                RELEASE_NOTES,
                TIDES,
                "Release notes 2.3",
                Idle,
                2 * HOUR,
            ),
            22,
        ),
        says(
            agent(ATLAS, 2, LEDGERS, "Deploy preview", NeedsYou, 12),
            "Waits for approval: git push",
            48,
        ),
        says(
            agent(
                ATLAS,
                3,
                LEDGERS,
                "Migrate the invoices table",
                NeedsYou,
                70,
            ),
            "Proposes a plan",
            72,
        ),
        AgentSummary {
            mark: Mark::ToHandle,
            ..quiet(
                agent(
                    ATLAS,
                    4,
                    LEDGERS,
                    "Find the slow report query",
                    Idle,
                    18 * 60,
                ),
                41,
            )
        },
        quiet(
            agent(
                ATLAS,
                CERTIFICATES,
                LEDGERS,
                "Rotate staging certificates",
                Exited,
                3 * DAY,
            ),
            15,
        ),
        // Its place in the list pairs it with the sample whose turn found no login.
        AgentSummary {
            pending_count: 0,
            sign_in_wait: SignInWait::Waiting,
            ..agent(ATLAS, 6, LEDGERS, "Invoice export", NeedsYou, 5 * 60)
        },
        AgentSummary {
            profile: ProfileId::new(CODEX_PROFILE),
            harness: HarnessKind::Codex,
            mode: PermissionMode::Auto,
            ..says(
                agent(ATLAS, 7, TIDES, "Export the report as CSV", NeedsYou, 48),
                "Waits for approval: git push",
                22,
            )
        },
        AgentSummary {
            profile: ProfileId::new(ACP_PROFILE),
            harness: HarnessKind::Acp,
            ..says(
                agent(ATLAS, 8, TIDES, "Cache the exchange rates", NeedsYou, 95),
                "Waits for approval: bun test rates",
                16,
            )
        },
        says(
            agent(MOTH, 1, ORCHARD, "Train the ranking model", Working, 250),
            "Running epoch 3 of 10",
            18,
        ),
        quiet(
            agent(MOTH, 2, ORCHARD, "Profile the data loader", Idle, 40 * 60),
            9,
        ),
    ]
}

/// Signs nothing: the demo reaches no server.
struct DemoSigner(PublicKey);

#[derive(Debug, Clone, Copy, thiserror::Error)]
#[error("the demo's key signs nothing")]
struct NoSignature;

impl SshSigner for DemoSigner {
    fn public_key(&self) -> &PublicKey {
        &self.0
    }

    fn sign<'a>(&'a self, _data: &'a [u8]) -> SignFuture<'a> {
        Box::pin(async { Err::<Signature, SignError>(SignError::new(NoSignature)) })
    }
}

/// Opens the page of the demo's first agent, whose sample has files, and answers what the state
/// asks for, as the demo does.
#[cfg(test)]
pub fn opened() -> (AppState, PhoneState, AgentId) {
    let (mut state, mut phone) = agents();
    let agent = open_first(&mut state, &mut phone);
    settle(&mut state);
    (state, phone, agent)
}

/// As `opened`, on the map of the agent whose sample has subagents.
#[cfg(test)]
pub fn opened_map() -> (AppState, PhoneState, AgentId) {
    let (mut state, mut phone) = agents();
    let agent = open_map_agent(&mut state, &mut phone).unwrap();
    settle(&mut state);
    (state, phone, agent)
}

/// `state` once the samples answered what it asks for.
#[cfg(test)]
pub fn settled(mut state: AppState) -> AppState {
    settle(&mut state);
    state
}

/// Answers what `state` asks for from the samples, until it asks for nothing more they answer.
#[cfg(test)]
pub fn settle(state: &mut AppState) {
    use cockpit_app::sample::terminals::SampleTerminals;
    use cockpit_app::state::{Drafts, apply_response, needed_requests};

    let samples = samples(state);
    let mut terminals = SampleTerminals::of(first_agent());
    let mut drafts = Drafts::default();
    loop {
        let requests = needed_requests(state);
        let mut answered = false;
        for mut outgoing in requests {
            let machine = outgoing.machine();
            let terminal = terminals.answer(&outgoing.request);
            let answer = terminal
                .map(|answered| answered.answer)
                .or_else(|| sample::answer(&samples, &outgoing.request));
            if let Some(answer) = answer {
                let method = outgoing.request.method();
                apply_response(
                    state,
                    &mut drafts,
                    method,
                    outgoing.purpose,
                    answer,
                    machine,
                );
                answered = true;
            }
        }
        if !answered {
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_demo_phone_shows_a_keystore_key() {
        let (_, phone) = agents();

        let KeyState::Ready(key) = phone.key else {
            panic!("the demo's key is ready");
        };
        assert_ne!(key.place(), KeyPlace::File);
        assert!(
            key.line().starts_with("ecdsa-sha2-nistp256 "),
            "{}",
            key.line()
        );
    }

    #[test]
    fn the_agent_that_runs_in_codex_has_a_conversation_of_codexs() {
        use cockpit_app::state::WaitingKind;

        let (state, _) = agents();
        let agent = ATLAS.app_agent(AgentId::new(7));
        let sample = &samples(&state)[&agent];
        let mut entry = AgentEntry::new(sample.summary.clone());
        for item in sample.items.clone() {
            entry.transcript.append(item);
        }

        assert_eq!(entry.summary.harness, HarnessKind::Codex);
        assert_eq!(
            entry.transcript.waiting().map(|waiting| waiting.kind),
            Some(WaitingKind::Approval)
        );
        let known = state.machines.get(ATLAS).unwrap();
        assert_eq!(known.harnesses, sample::harnesses());
    }

    #[test]
    fn the_agent_that_waits_for_its_sign_in_has_the_turn_that_found_no_login() {
        use cockpit_app::state::profiles;

        let (state, _) = agents();
        let agent = ATLAS.app_agent(AgentId::new(6));
        let sample = &samples(&state)[&agent];
        let mut entry = AgentEntry::new(sample.summary.clone());
        for item in sample.items.clone() {
            entry.transcript.append(item);
        }

        assert!(profiles::sign_in_turn(&state, &entry).is_some());
        assert_eq!(entry.summary.sign_in_wait, SignInWait::Waiting);
    }

    /// The demo's daemon answers as a current one: its sign-in card gives the subscription's
    /// command, and says how to sign in to a Console account.
    #[test]
    fn the_demo_sign_in_card_names_the_console_login() {
        use cockpit_app::state::sign_in_card;

        let (mut state, _) = agents();
        let agent = ATLAS.app_agent(AgentId::new(6));
        let sample = &samples(&state)[&agent];
        let mut entry = AgentEntry::new(sample.summary.clone());
        for item in sample.items.clone() {
            entry.transcript.append(item);
        }
        state.agents.insert(agent, entry);
        let card = sign_in_card::card(&state, agent).unwrap();

        assert!(card.console_hint);
        assert!(
            card.command
                .is_some_and(|command| !command.contains("--console"))
        );
    }

    #[test]
    fn the_scenes_words_are_pinned() {
        let words: Vec<&str> = Scene::VARIANTS.iter().map(|&scene| scene.into()).collect();

        assert_eq!(
            words,
            [
                "agents",
                "filtered",
                "grouping",
                "project",
                "empty",
                "connecting",
                "nothing",
                "machines",
                "add-server",
                "add-server-error",
                "ssh-key",
                "host-key-first",
                "host-key-changed",
                "host-keys-damaged",
                "forget-host-keys",
                "key-refused",
                "sign-failed",
                "sign-timeout",
                "no-key",
                "agent",
                "tabs",
                "files",
                "file",
                "menu",
                "row-menu",
                "agent-project",
                "projects",
                "edit-project",
                "new-project",
                "temporary-project",
                "project-rule",
                "delete-project",
                "profiles",
                "profiles-machine",
                "profile",
                "profile-sign-in",
                "profile-billing",
                "profile-code",
                "profile-server",
                "pick-server",
                "model-server",
                "model-server-failed",
                "add-profile",
                "profile-program",
                "add-model-server",
                "remove-profile",
                "profiles-menu",
                "profile-order",
                "copy-profiles",
                "copy-target",
                "blocks",
                "mcp-servers",
                "mcp-server",
                "mcp-sign-in-page",
                "mcp-sign-in",
                "agent-map",
                "subagent",
                "subagent-waits",
                "terminal",
                "shared-terminal",
                "new-agent",
                "new-agent-folder",
                "new-agent-profile",
                "resume-session",
                "working-folder",
                "move",
                "move-far",
                "move-folder",
                "folder-gone",
                "dictating",
                "dictation-language",
                "dictation-download",
                "dictation-service",
                "dictation-refused",
                "banner",
                "problem",
                "settings",
                "lock-times",
                "no-pin",
                "locked",
            ]
        );
    }
}

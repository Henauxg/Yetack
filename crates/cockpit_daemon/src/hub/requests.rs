//! Which method does what. The requests that read files or run commands do it in a task of their
//! own, so the hub never waits on them.

use std::path::{Path, PathBuf};
use std::time::Instant;

use cockpit_protocol::{
    AgentId, ErrorBody, ErrorCode, Event, FindFilesParams, FoldersListParams, HistoryParams,
    ListDirParams, LocateFilesParams, MAX_LINE_BYTES, MAX_LOCATED_FILES, McpRemoveParams,
    McpToggleAction, ReadFileParams, Request, ResponseBody, SessionResumeParams, Settings,
    SlashCommand, SpeechHintsParams, StopProcessParams,
};
use tokio::time;

use crate::blocking::{self, Scope};
use crate::daemon_config::HOME_ENV;
use crate::git::GitError;
use crate::harness::HarnessRequest;
use crate::harness::claude::words;
use crate::hub::clients::ClientId;
use crate::hub::input::{ControlPurpose, Reply};
use crate::hub::restart::Restart;
use crate::hub::state::{Agent, HistoryWait, Hub};
use crate::hub::{agents, errors, history, past_sessions, start};
use crate::machine_load::AgentRoot;
use crate::profiles::ClaudeEnv;
use crate::read_file::{Content, Found};
use crate::sessions::ProfileFolder;
use crate::store::{DaemonSettings, LogName};
use crate::transcript::finished_edits;
use crate::{browse, git, machine_load, mcp_remove, read_file, sessions, speech_hints};

/// The most JSON bytes of edits a file's answer holds.
const MAX_EDITS_BYTES: usize = MAX_LINE_BYTES / 4;
/// What a file's answer adds around its text and edits, its path included, with room to spare.
const FILE_ANSWER_ENVELOPE_BYTES: usize = 64 * 1024;

/// What the requests that read the agent's files need, taken from the hub before they leave it.
struct FileAccess {
    folder: PathBuf,
    touched: Vec<PathBuf>,
    home: Option<PathBuf>,
}

impl Hub {
    /// Acts on a request from `client`: a terminal's depends on who shows it.
    pub(super) fn client_request(&mut self, client: ClientId, request: Request, reply: Reply) {
        match request {
            Request::AgentTerminalOpen(params) => self.open_terminal(client, params, reply),
            Request::MachineTerminalOpen(params) => {
                self.open_machine_terminal(client, params, reply);
            }
            Request::TerminalAttach(params) => {
                agents::respond(reply, self.attach_terminal(client, params));
            }
            Request::TerminalDetach(params) => {
                agents::respond(reply, Ok(self.detach_terminal(client, params)));
            }
            Request::TerminalInput(params) => {
                agents::respond(reply, self.type_in_terminal(client, params));
            }
            Request::TerminalResize(params) => {
                agents::respond(reply, self.resize_terminal(client, params));
            }
            request => self.request(request, reply),
        }
    }

    /// Acts on a request that is the same whoever sends it.
    pub(super) fn request(&mut self, request: Request, reply: Reply) {
        match request {
            Request::AgentStart(params) => self.start_agent(params, reply),
            Request::AgentPrompt(params) => agents::respond(
                reply,
                self.prompt(params.agent, params.prompt, params.delivery),
            ),
            Request::AgentCancelQueued(params) => {
                agents::respond(reply, self.cancel_queued(params))
            }
            Request::AgentSendQueued(params) => agents::respond(reply, self.send_queued(params)),
            Request::AgentSchedulePrompt(params) => {
                agents::respond(reply, self.schedule_prompt(params));
            }
            Request::AgentCancelScheduled(params) => {
                agents::respond(reply, self.cancel_scheduled(params));
            }
            Request::AgentSendScheduled(params) => {
                agents::respond(reply, self.send_scheduled(params));
            }
            Request::AgentAnswer(params) => agents::respond(reply, self.answer(params)),
            Request::AgentInterrupt(params) => self.interrupt(params.agent, reply),
            Request::AgentStop(params) => agents::respond(reply, self.stop(params.agent)),
            Request::AgentResume(params) => self.resume(params.agent, ResponseBody::Done, reply),
            Request::AgentRestart(params) => self.restart(params.agent, Restart::Asked(reply)),
            Request::AgentRemove(params) => agents::respond(reply, self.remove(params.agent)),
            Request::AgentClose(params) => agents::respond(reply, self.close(params.agent)),
            Request::AgentHistory(params) => self.history(params, reply),
            Request::AgentDetails(params) => {
                // The answer holds what the clients hold, so a change held for the spacing goes
                // out first.
                self.send_held_details(params.agent);
                let last_seq = self.last_seq;
                let details = self.agent(params.agent).map(|agent| ResponseBody::Details {
                    details: Box::new(agent.sent_details().clone()),
                    last_seq,
                });
                agents::respond(reply, details);
            }
            Request::AgentSetModel(params) => self.set_model(params, reply),
            Request::AgentSetEffort(params) => agents::respond(reply, self.set_effort(params)),
            Request::AgentSetMode(params) => self.set_mode(params, reply),
            Request::AgentSetOption(params) => self.set_option(params, reply),
            Request::AgentRename(params) => agents::respond(reply, self.rename(params)),
            Request::AgentMark(params) => agents::respond(reply, self.mark(params)),
            Request::AgentFork(params) => self.fork(params, reply),
            Request::AgentChangeFolder(params) => self.change_folder(params, reply),
            Request::AgentConversation(params) => self.conversation(params, reply),
            Request::AgentExportStart(params) => self.export_start(params, reply),
            Request::SessionsExportRead(params) => self.export_read(params, reply),
            Request::SessionsExportEnd(params) => self.export_end(params, reply),
            Request::SessionsImportStart(params) => self.import_start(params, reply),
            Request::SessionsImportWrite(params) => self.import_write(params, reply),
            Request::SessionsImportFinish(params) => self.import_finish(params.transfer, reply),
            Request::SessionsImportCancel(params) => self.import_cancel(params.transfer, reply),
            Request::AgentMove(params) => agents::respond(reply, self.move_agent(params)),
            Request::AgentContextUsage(params) => self.control(
                params.agent,
                HarnessRequest::ContextUsage,
                ControlPurpose::ContextUsage(reply),
            ),
            Request::AgentStopTask(params) => {
                self.stop_task(params.agent, params.task, Some(reply));
            }
            Request::AgentStopProcess(params) => self.stop_process(params, reply),
            Request::AgentMcpStatus(params) => self.control(
                params.agent,
                HarnessRequest::McpStatus,
                ControlPurpose::McpStatus(Some(reply)),
            ),
            Request::AgentMcpReconnect(params) => self.control(
                params.agent,
                HarnessRequest::McpReconnect {
                    server: params.server,
                },
                ControlPurpose::McpChanged(reply),
            ),
            Request::AgentMcpToggle(params) => self.control(
                params.agent,
                HarnessRequest::McpToggle {
                    server: params.server,
                    enabled: params.action == McpToggleAction::Enable,
                },
                ControlPurpose::McpChanged(reply),
            ),
            Request::AgentMcpSignIn(params) => self.control(
                params.agent,
                HarnessRequest::McpSignIn {
                    server: params.server,
                },
                ControlPurpose::McpSignIn(reply),
            ),
            Request::AgentMcpSignInCallback(params) => self.control(
                params.agent,
                HarnessRequest::McpSignInCallback {
                    server: params.server.clone(),
                    url: params.callback_url,
                },
                ControlPurpose::McpSignInFinished {
                    server: params.server,
                    reply,
                },
            ),
            Request::AgentReloadSkills(params) => {
                let before = self.commands_of(params.agent);
                self.control(
                    params.agent,
                    HarnessRequest::ReloadSkills,
                    ControlPurpose::ReloadSkills { reply, before },
                );
            }
            Request::AgentReloadPlugins(params) => {
                let before = self.commands_of(params.agent);
                self.control(
                    params.agent,
                    HarnessRequest::ReloadPlugins,
                    ControlPurpose::ReloadPlugins { reply, before },
                );
            }
            Request::AgentTerminals(params) => self.list_terminals(params.agent, reply),
            Request::TerminalClose(params) => agents::respond(reply, self.close_terminal(params)),
            Request::TerminalShare(params) => agents::respond(reply, self.share_terminal(params)),
            Request::TerminalRename(params) => agents::respond(reply, self.rename_terminal(params)),
            Request::TerminalListShared(params) => {
                agents::respond(reply, self.list_shared_terminals(params.agent));
            }
            Request::TerminalReadText(params) => self.read_terminal_text(params, reply),
            Request::AgentCommands(params) => {
                let commands = self
                    .agent(params.agent)
                    .map(|agent| ResponseBody::Commands {
                        commands: agent.view.commands().to_vec(),
                    });
                agents::respond(reply, commands);
            }
            Request::AgentReadFile(params) => self.read_file(params, reply),
            Request::AgentListDir(params) => self.list_dir(params, reply),
            Request::AgentFindFiles(params) => self.find_files(params, reply),
            Request::AgentLocateFiles(params) => self.locate_files(params, reply),
            Request::AgentSpeechHints(params) => self.speech_hints(params, reply),
            Request::AgentGitFile(params) => {
                self.git_request(params.agent, reply, |access| async move {
                    let answer = git::file(access.folder, access.touched, access.home, params.path);
                    answer.await.map(ResponseBody::GitFile)
                });
            }
            Request::AgentGitBlame(params) => {
                self.git_request(params.agent, reply, |access| async move {
                    let answer =
                        git::blame(access.folder, access.touched, access.home, params.path);
                    answer.await.map(ResponseBody::GitBlame)
                });
            }
            Request::AgentGitLog(params) => {
                self.git_request(params.agent, reply, |access| async move {
                    let answer = git::log(access.folder, access.touched, access.home, params.path);
                    let entries = answer.await?;
                    Ok(ResponseBody::GitLog { entries })
                });
            }
            Request::AgentGitShow(params) => {
                self.git_request(params.agent, reply, |access| async move {
                    let FileAccess {
                        folder,
                        touched,
                        home,
                    } = access;
                    let answer = git::show(folder, touched, home, params.path, params.commit);
                    answer.await.map(ResponseBody::GitCommitFile)
                });
            }
            Request::AgentGitStatus(params) => {
                self.git_request(params.agent, reply, |access| async move {
                    let answer = git::status(access.folder, access.touched, access.home);
                    answer.await.map(ResponseBody::GitStatus)
                });
            }
            Request::McpRemove(params) => self.mcp_remove(params, reply),
            Request::SettingsSet(settings) => agents::respond(reply, self.set_settings(settings)),
            Request::DaemonSetClaudeCommand(params) => {
                agents::respond(reply, self.set_claude_command(params));
            }
            Request::SessionsList => self.sessions_list(reply),
            Request::SessionsResume(params) => self.sessions_resume(params, reply),
            Request::SessionsLookup(params) => self.sessions_lookup(params, reply),
            Request::SessionsOlder(params) => self.sessions_older(params, reply),
            // The connection runs these: it keeps the search it cancels.
            Request::SessionsSearch(_) | Request::SessionsSearchCancel => agents::respond(
                reply,
                Err(ErrorBody::new(
                    ErrorCode::InvalidRequest,
                    "a search goes through a client's connection".to_owned(),
                )),
            ),
            Request::AgentTerminalOpen(_)
            | Request::MachineTerminalOpen(_)
            | Request::TerminalAttach(_)
            | Request::TerminalDetach(_)
            | Request::TerminalInput(_)
            | Request::TerminalResize(_) => agents::respond(
                reply,
                Err(ErrorBody::new(
                    ErrorCode::InvalidRequest,
                    "a terminal goes through a client's connection".to_owned(),
                )),
            ),
            Request::FoldersList(params) => list_folders(params, reply),
            Request::ClaudeDefaults(params) => self.claude_defaults(params, reply),
            Request::MachineLoad => {
                let roots = self.agent_roots();
                self.load.query(roots, reply);
            }
            Request::MachineHarnesses => self.list_harnesses(reply),
            Request::MachineUpdateHarness(params) => self.update_harness(params, reply),
            Request::MachineTerminals => self.list_machine_terminals(reply),
            Request::ProfilesList => self.profiles_list(reply),
            Request::ProfilesAdd(params) => self.profiles_add(params, reply),
            Request::ProfilesChange(params) => self.profiles_change(params, reply),
            Request::ProfilesRemove(params) => {
                agents::respond(reply, self.profiles_remove(params.profile));
            }
            Request::ProfilesRefreshUsage(params) => {
                self.profiles_refresh_usage(params.profile, reply);
            }
            Request::ProfilesResetSpend(params) => {
                agents::respond(reply, self.reset_spend(params.profile));
            }
            Request::ProfilesModels(params) => self.profiles_models(params.profile, reply),
            Request::ProfilesSignIn(params) => self.profiles_sign_in(params.profile, reply),
            Request::ProfilesSignInCancel(params) => {
                agents::respond(reply, Ok(self.profiles_sign_in_cancel(params.profile)));
            }
            Request::ModelServersList => {
                agents::respond(reply, Ok(self.list_model_servers()));
            }
            Request::ModelServersAdd(settings) => {
                agents::respond(reply, self.add_model_server(settings));
            }
            Request::ModelServersChange(params) => {
                agents::respond(reply, self.change_model_server(params));
            }
            Request::ModelServersRemove(params) => {
                agents::respond(reply, self.remove_model_server(params.server));
            }
            Request::ModelServersStart(params) => {
                agents::respond(reply, self.start_model_server(params.server));
            }
            Request::ModelServersStop(params) => {
                agents::respond(reply, self.stop_model_server(params.server));
            }
            Request::TasksList => agents::respond(reply, Ok(self.list_tasks())),
            Request::TasksSave(params) => self.save_task(params, reply),
            Request::TasksRemove(params) => agents::respond(reply, self.remove_task(params)),
            Request::TasksRunNow(params) => self.run_task_now(params, reply),
            Request::TasksSetPaused(params) => {
                agents::respond(reply, self.set_task_paused(params));
            }
            Request::TasksImages(params) => agents::respond(reply, self.images_of_task(params)),
        }
    }

    pub(super) fn agent(&self, id: AgentId) -> Result<&Agent, ErrorBody> {
        self.agents.get(&id).ok_or(errors::agent_not_found(id))
    }

    /// The agent's commands, or none for an agent the hub lacks: its request fails anyway.
    fn commands_of(&self, id: AgentId) -> Vec<SlashCommand> {
        self.agents
            .get(&id)
            .map(|agent| agent.view.commands().to_vec())
            .unwrap_or_default()
    }

    /// While the agent's program has yet to repeat the conversation, the answer waits: a page
    /// without it would read as an empty conversation.
    fn history(&mut self, params: HistoryParams, reply: Reply) {
        let Some(agent) = self.agents.get_mut(&params.agent) else {
            return agents::respond(reply, Err(errors::agent_not_found(params.agent)));
        };
        if agent.awaits_past() {
            // Those of clients that left meanwhile go.
            agent.history_waits.retain(|wait| !wait.reply.is_closed());
            agent.history_waits.push(HistoryWait { params, reply });
            return;
        }
        agents::respond(reply, Ok(history_page(agent, &params)));
    }

    /// Answers the requests that waited for the conversation, once it came or will not come.
    pub(super) fn answer_history_waits(&mut self, id: AgentId) {
        let Some(agent) = self.agents.get_mut(&id) else {
            return;
        };
        if agent.awaits_past() {
            return;
        }
        for HistoryWait { params, reply } in std::mem::take(&mut agent.history_waits) {
            agents::respond(reply, Ok(history_page(agent, &params)));
        }
    }

    /// What the requests that read the agent's files need: its folder, the files it read or
    /// changed, and the home folder.
    fn file_access(&self, agent: AgentId) -> Result<FileAccess, ErrorBody> {
        let agent = self.agent(agent)?;
        Ok(FileAccess {
            folder: agent.record.folder.clone(),
            touched: agent.view.touched_files(),
            home: std::env::var_os(HOME_ENV).map(PathBuf::from),
        })
    }

    fn read_file(&self, params: ReadFileParams, reply: Reply) {
        let access = match self.file_access(params.agent) {
            Ok(access) => access,
            Err(error) => return agents::respond(reply, Err(error)),
        };
        // The file found has the name asked for, wherever it is.
        let named = match (self.agent(params.agent), params.path.file_name()) {
            (Ok(agent), Some(name)) => {
                let edits = finished_edits(agent.view.items());
                read_file::edits_named(edits, &access.folder, name, MAX_EDITS_BYTES)
            }
            _ => Vec::new(),
        };
        tokio::spawn(async move {
            let FileAccess {
                folder,
                touched,
                home,
            } = access;
            let found = read_file::find_and_read(
                folder.clone(),
                touched,
                home,
                params.path,
                params.ignored,
                params.origin,
            )
            .await;
            let result = match found {
                Ok(Found::File {
                    path,
                    content: Content::Text(text),
                    ignored,
                }) => {
                    let max_bytes = max_edits_bytes(&text);
                    let edits = read_file::edits_of(named, &folder, &path, max_bytes);
                    Ok(ResponseBody::File {
                        path: Some(path),
                        text,
                        edits: Some(edits),
                        ignored,
                    })
                }
                Ok(Found::File {
                    path,
                    content: Content::Image(image),
                    ignored,
                }) => Ok(ResponseBody::Image {
                    path,
                    image,
                    ignored,
                }),
                Ok(Found::File {
                    path,
                    content: Content::Pdf(data),
                    ignored,
                }) => Ok(ResponseBody::Pdf {
                    path,
                    data,
                    ignored,
                }),
                Ok(Found::Several(matches)) => Ok(ResponseBody::FileMatches { matches }),
                Ok(Found::IgnoredMatches { matches, cut_short }) => {
                    Ok(ResponseBody::IgnoredFileMatches { matches, cut_short })
                }
                Ok(Found::Nowhere(ignored)) => Ok(ResponseBody::FileNotFound { ignored }),
                Err(error) => Err(error.to_error_body()),
            };
            agents::respond(reply, result);
        });
    }

    /// The `claude` process of each agent whose process runs.
    fn agent_roots(&self) -> Vec<AgentRoot> {
        let running = self
            .agents
            .iter()
            .filter_map(|(&agent, found)| AgentRoot::new(agent, found.process.as_ref()?));
        running.collect()
    }

    fn stop_process(&self, params: StopProcessParams, reply: Reply) {
        let root = match self.agent(params.agent) {
            Ok(agent) => agent
                .process
                .as_ref()
                .and_then(|process| AgentRoot::new(params.agent, process)),
            Err(error) => return agents::respond(reply, Err(error)),
        };
        let Some(root) = root else {
            return agents::respond(reply, Err(errors::agent_exited(params.agent)));
        };
        tokio::spawn(async move {
            let stopped = tokio::task::spawn_blocking(move || {
                machine_load::stop_descendant(root, params.pid)
            })
            .await;
            let result = match stopped {
                Ok(Ok(())) => Ok(ResponseBody::Done),
                Ok(Err(error)) => Err(error.to_error_body()),
                Err(error) => Err(errors::internal(error.to_string())),
            };
            agents::respond(reply, result);
        });
    }

    fn list_dir(&self, params: ListDirParams, reply: Reply) {
        let access = match self.file_access(params.agent) {
            Ok(access) => access,
            Err(error) => return agents::respond(reply, Err(error)),
        };
        tokio::spawn(async move {
            let FileAccess {
                folder,
                touched,
                home,
            } = access;
            let listed = browse::list(folder, touched, home, params.path).await;
            let result = match listed {
                Ok(listing) => Ok(ResponseBody::Directory(listing)),
                Err(error) => Err(error.to_error_body()),
            };
            agents::respond(reply, result);
        });
    }

    fn find_files(&self, params: FindFilesParams, reply: Reply) {
        let access = match self.file_access(params.agent) {
            Ok(access) => access,
            Err(error) => return agents::respond(reply, Err(error)),
        };
        tokio::spawn(async move {
            let FileAccess {
                folder,
                touched,
                home,
            } = access;
            let found = browse::find_files(folder, touched, home, params.name).await;
            let result = match found {
                Ok(matches) => Ok(ResponseBody::FileMatches { matches }),
                Err(error) => Err(error.to_error_body()),
            };
            agents::respond(reply, result);
        });
    }

    fn locate_files(&self, params: LocateFilesParams, reply: Reply) {
        let access = match self.file_access(params.agent) {
            Ok(access) => access,
            Err(error) => return agents::respond(reply, Err(error)),
        };
        let mut paths = params.paths;
        paths.truncate(MAX_LOCATED_FILES);
        tokio::spawn(async move {
            let FileAccess {
                folder,
                touched,
                home,
            } = access;
            let locations = read_file::locate_changed(folder, touched, home, paths).await;
            agents::respond(reply, Ok(ResponseBody::FileLocations { locations }));
        });
    }

    fn speech_hints(&self, params: SpeechHintsParams, reply: Reply) {
        let folder = match self.agent(params.agent) {
            Ok(agent) => agent.record.folder.clone(),
            Err(error) => return agents::respond(reply, Err(error)),
        };
        let home = std::env::var_os(HOME_ENV).map(PathBuf::from);
        tokio::spawn(async move {
            let found = speech_hints::find(folder, home).await;
            let result = match found {
                Ok(speech_hints::Found { file, folder }) => {
                    Ok(ResponseBody::SpeechHints { file, folder })
                }
                Err(error) => Err(error.to_error_body()),
            };
            agents::respond(reply, result);
        });
    }

    /// Answers a git request in a task of its own, with what `request` makes of the agent's file
    /// access.
    fn git_request<F>(&self, agent: AgentId, reply: Reply, request: impl FnOnce(FileAccess) -> F)
    where
        F: Future<Output = Result<ResponseBody, GitError>> + Send + 'static,
    {
        let access = match self.file_access(agent) {
            Ok(access) => access,
            Err(error) => return agents::respond(reply, Err(error)),
        };
        let answer = request(access);
        tokio::spawn(async move {
            let result = answer.await.map_err(|error| error.to_error_body());
            agents::respond(reply, result);
        });
    }

    fn mcp_remove(&self, params: McpRemoveParams, reply: Reply) {
        let found = self.agent(params.agent).and_then(|agent| {
            let profile = self.claude_profile(agent.record.profile)?;
            Ok((agent.record.folder.clone(), ClaudeEnv::new(&profile)))
        });
        let (folder, env) = match found {
            Ok(found) => found,
            Err(error) => return agents::respond(reply, Err(error)),
        };
        let Some(scope) = words::removable_scope(params.scope) else {
            let error = errors::invalid(
                "only the user, project and local scopes can be removed".to_owned(),
            );
            return agents::respond(reply, Err(error));
        };
        let launcher = self.claude_launcher();
        tokio::spawn(async move {
            let result = mcp_remove::remove(&launcher, &folder, &env, &params.server, scope).await;
            agents::respond(reply, result.map(|()| ResponseBody::Done));
        });
    }

    fn set_settings(&mut self, settings: Settings) -> Result<ResponseBody, ErrorBody> {
        let updated = DaemonSettings {
            shared: settings.clone(),
            ..self.settings.clone()
        };
        updated
            .save(&self.state.settings_file())
            .map_err(|error| errors::internal(errors::chain(&error)))?;
        self.settings = updated;
        self.emit(LogName::Daemon, Event::SettingsChanged(settings));
        Ok(ResponseBody::Done)
    }

    /// Finds the session on disk, reads its transcript and resolves its folder in a task, which
    /// hands them back to the hub before the agent exists.
    fn sessions_resume(&mut self, params: SessionResumeParams, reply: Reply) {
        let profile = match self.profile(params.profile) {
            Ok(profile) => profile,
            Err(error) => return agents::respond(reply, Err(error)),
        };
        if let Some(agent) = self.agent_with_session(&params.session, profile.id) {
            return self.resume_for_session(agent, reply);
        }
        if past_sessions::keeps_sessions(profile.harness) {
            return self.resume_program_session(&profile, params.session, reply);
        }
        let folder = ProfileFolder {
            profile: profile.id,
            folder: profile.folder,
        };
        let asked_at = Instant::now();
        let closed_in = self
            .closed_choices
            .folder(&params.session, profile.id)
            .map(Path::to_owned);
        let inputs = self.inputs.clone();
        tokio::spawn(async move {
            let id = params.session;
            let deadline = time::Instant::now() + sessions::READ_TIME;
            let finding = blocking::run(deadline, Scope::Sessions, move || {
                sessions::find(&folder, &id)
            });
            let found = finding.await;
            match found {
                Ok(Some(found)) => {
                    let folder = closed_in.unwrap_or_else(|| found.session.folder.clone());
                    let folder = start::resolve(folder).await;
                    past_sessions::hand_over(&inputs, found, folder, asked_at, reply).await;
                }
                Ok(None) => agents::respond(reply, Err(past_sessions::no_such_session())),
                Err(error) => agents::respond(reply, Err(error.to_error_body())),
            }
        });
    }
}

/// The most JSON bytes of edits that fit in a file's answer with `text`. A control character
/// takes six bytes in JSON, so a text can fill most of a frame on its own.
fn max_edits_bytes(text: &str) -> usize {
    let text_bytes = serde_json::to_vec(text).map_or(usize::MAX, |json| json.len());
    let room = MAX_LINE_BYTES
        .saturating_sub(FILE_ANSWER_ENVELOPE_BYTES)
        .saturating_sub(text_bytes);
    MAX_EDITS_BYTES.min(room)
}

fn list_folders(params: FoldersListParams, reply: Reply) {
    tokio::spawn(async move {
        let deadline = time::Instant::now() + browse::LIST_TIME;
        let listing = blocking::run(deadline, Scope::FolderList, move || {
            browse::list_folders(&params.path)
        });
        let listed = listing.await;
        let result = match listed {
            Ok(Ok(listing)) => Ok(ResponseBody::Directory(listing)),
            Ok(Err(error)) => Err(error.to_error_body()),
            Err(error) => Err(error.to_error_body()),
        };
        agents::respond(reply, result);
    });
}

fn history_page(agent: &Agent, params: &HistoryParams) -> ResponseBody {
    let items = agent.view.items();
    ResponseBody::History(history::page(items, params.before, params.limit))
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use cockpit_protocol::HarnessKind;

    use super::*;

    #[test]
    fn the_edits_leave_room_for_a_text_that_json_makes_larger() {
        // 2.5 MiB of control characters take 15 MiB in JSON.
        let escaped = "\u{1}".repeat(5 * 512 * 1024);

        let room = max_edits_bytes(&escaped);

        assert_eq!(max_edits_bytes("fn main() {}\n"), MAX_EDITS_BYTES);
        assert!(room < 1024 * 1024, "{room}");
        let text_bytes = serde_json::to_vec(&escaped).unwrap().len();
        assert!(text_bytes + room + FILE_ANSWER_ENVELOPE_BYTES <= MAX_LINE_BYTES);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn folders_list_answers_the_folders_and_refuses_a_relative_path() {
        use cockpit_protocol::{EntryKind, ResponseResult};
        use tokio::sync::oneshot;

        let temp = tempfile::tempdir().unwrap();
        let mut hub = Hub::for_tests(temp.path());
        let projects = temp.path().canonicalize().unwrap().join("projects");
        std::fs::create_dir_all(projects.join("shop")).unwrap();
        std::fs::write(projects.join("notes.txt"), "notes").unwrap();
        let mut ask = |path: PathBuf| {
            let (reply, answer) = oneshot::channel();
            hub.request(Request::FoldersList(FoldersListParams { path }), reply);
            answer
        };

        let listed = ask(projects.clone()).await.unwrap();
        let refused = ask(PathBuf::from("~/projects")).await.unwrap();

        let ResponseResult::Ok(ResponseBody::Directory(listing)) = listed else {
            panic!("a listing, not {listed:?}");
        };
        let names: Vec<(&str, EntryKind)> = listing
            .entries
            .iter()
            .map(|entry| (entry.name.as_str(), entry.kind))
            .collect();
        assert_eq!(names, [("shop", EntryKind::Folder)]);
        let ResponseResult::Error(error) = refused else {
            panic!("an error, not {refused:?}");
        };
        assert_eq!(error.code, ErrorCode::InvalidRequest);
    }

    #[tokio::test]
    async fn speech_hints_answer_the_agents_nearest_file_or_that_it_does_not_exist() {
        use cockpit_protocol::{
            Mark, Position, ProfileId, ResponseResult, SPEECH_HINTS_FILE, SPEECH_HINTS_FOLDER,
            SpeechHintsFile, Timestamp,
        };
        use tokio::sync::oneshot;

        use crate::store::{AgentRecord, ResumeAs};

        let temp = tempfile::tempdir().unwrap();
        let (mut hub, mut inputs) = Hub::for_tests_with_inputs(&temp.path().join("state"));
        let shop = read_file::canonical(temp.path()).unwrap().join("shop");
        std::fs::create_dir_all(shop.join(read_file::GIT_ENTRY)).unwrap();
        std::fs::create_dir_all(shop.join("src")).unwrap();
        let hints = shop.join(SPEECH_HINTS_FOLDER).join(SPEECH_HINTS_FILE);
        std::fs::create_dir_all(hints.parent().unwrap()).unwrap();
        std::fs::write(&hints, "checkout_cart\n").unwrap();
        let agent = AgentId::new(1);
        let record = AgentRecord {
            id: agent,
            title: "Fix the cart".to_owned(),
            folder: shop.join("src"),
            session: None,
            model: None,
            effort: None,
            mode: None,
            running: false,
            started_at: Timestamp::from_unix_millis(0),
            past: None,
            position: Position::default(),
            process: None,
            profile: ProfileId::DEFAULT,
            harness: HarnessKind::ClaudeCode,
            mark: Mark::Unmarked,
            resume_as: ResumeAs::Same,
            task: None,
            named: false,
            taken_up: None,
            options: Vec::new(),
            subagent_calls: Vec::new(),
        };
        hub.add_agent(record, None, None);
        let mut ask = |agent: AgentId| {
            let (reply, answer) = oneshot::channel();
            hub.request(
                Request::AgentSpeechHints(SpeechHintsParams { agent }),
                reply,
            );
            answer
        };

        let found = ask(agent);
        let missing = ask(AgentId::new(9)).await.unwrap();
        let found = hub.await_answer(&mut inputs, found).await;

        assert_eq!(
            found.unwrap(),
            ResponseBody::SpeechHints {
                file: Some(SpeechHintsFile {
                    path: hints,
                    text: "checkout_cart\n".to_owned(),
                }),
                folder: shop,
            }
        );
        let ResponseResult::Error(error) = missing else {
            panic!("an error, not {missing:?}");
        };
        assert_eq!(error.code, ErrorCode::NotFound);
    }

    #[test]
    fn settings_that_cannot_be_saved_are_not_applied() {
        let temp = tempfile::tempdir().unwrap();
        let mut hub = Hub::for_tests(temp.path());
        // A folder in the file's place makes the save fail.
        std::fs::create_dir(hub.state.settings_file()).unwrap();
        let settings = Settings {
            hidden_mcp_servers: BTreeSet::from(["notes".to_owned()]),
        };

        let result = hub.set_settings(settings);

        assert!(result.is_err(), "{result:?}");
        assert_eq!(hub.settings.shared, Settings::default());
        assert_eq!(hub.snapshot().settings, Settings::default());
    }
}

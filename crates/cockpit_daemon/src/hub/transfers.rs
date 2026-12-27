//! Conversations that leave for another machine, or come from one. The app carries the bytes: it
//! reads an export here, and writes an import to the other daemon.
//!
//! A move stops its agent first, and the agent goes back to work when the export ends without
//! having arrived: cancelled, or left alone for [`LEASE`], as when the app is gone. An import lands
//! only once it is whole, and counts once its agent's program answers.

use std::collections::hash_map::RandomState;
use std::collections::{BTreeMap, BTreeSet};
use std::hash::BuildHasher;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

use cockpit_protocol::{
    AgentId, Base64, Conversation, ConversationParams, ConversationSize, ErrorBody, ErrorCode,
    ExportEndParams, ExportOutcome, ExportReadParams, ExportStartParams, HarnessKind,
    ImportStartParams, ImportWriteParams, MAX_CHUNK_BYTES, Mark, MemoryCopy, PermissionMode,
    Position, ProfileId, ResponseBody, SessionId, TransferAction, TransferId,
};
use tokio::sync::mpsc;

use crate::harness;
use crate::harness::claude::InterruptedTurn;
use crate::harness::codex::threads::{TakenThread, ThenOpen};
use crate::hub::folders::{
    self, Clearing, MoveStage, PendingMove, Place, PlacedCopy, PlacedSession, USED_HERE, Work,
};
use crate::hub::input::{HubInput, Reply};
use crate::hub::model_servers::holds_messages;
use crate::hub::start::{AfterStart, FolderRequest, Opening};
use crate::hub::state::Hub;
use crate::hub::{agents, errors, state};
use crate::process::START_TIMEOUT;
use crate::session_copy::{
    self, COPY_TIME, CopyCount, CopyTicket, SessionPlace, SideFiles, Source,
};
use crate::session_transfer::{self, Incoming, Outgoing, TransferError};
use crate::sessions::{self, SessionPast};
use crate::store::{AgentRecord, ResumeAs, TakenUp};

/// How long a transfer waits for the app's next request before it ends.
const LEASE: Duration = Duration::from_secs(120);
/// How long an export that is all read waits. It is longer than the other machine may take to put
/// the conversation in place, [`COPY_TIME`] whatever the program, and to start the agent,
/// [`START_TIMEOUT`]: the agent must not go back to work here while it starts there. The rest is
/// for its folder's check and the way there and back.
const ARRIVAL_LEASE: Duration = COPY_TIME
    .saturating_add(START_TIMEOUT)
    .saturating_add(Duration::from_secs(120));
/// The most exports and imports at once, each.
const MAX_TRANSFERS: usize = 4;
/// How long reading or writing a chunk may take.
const CHUNK_TIME: Duration = Duration::from_secs(60);

/// Reads the size of a conversation from its files.
type Measure = Box<dyn FnOnce() -> Result<ConversationSize, TransferError> + Send>;
/// Lists the files of a conversation that leaves.
type Listing = Box<dyn FnOnce() -> Result<Vec<Outgoing>, TransferError> + Send>;

/// The transfers under way.
pub(crate) struct Transfers {
    last_id: u32,
    exports: BTreeMap<TransferId, Export>,
    imports: BTreeMap<TransferId, Import>,
    /// The imports whose agent's first `claude` starts. A cancelled one leaves the set.
    starting: BTreeSet<TransferId>,
}

impl Default for Transfers {
    /// The first id is random: an app that kept an id over a restart of the daemon must not end
    /// the transfer of another one.
    fn default() -> Self {
        let random = RandomState::new().hash_one(std::process::id());
        Self {
            last_id: u32::try_from(random >> u32::BITS).unwrap_or_default(),
            exports: BTreeMap::new(),
            imports: BTreeMap::new(),
            starting: BTreeSet::new(),
        }
    }
}

struct Export {
    agent: AgentId,
    action: TransferAction,
    session: SessionId,
    files: Arc<Vec<Outgoing>>,
    used: Instant,
    /// The end of the last file that holds something was read.
    all_read: bool,
}

impl Export {
    fn lease(&self) -> Duration {
        if self.all_read { ARRIVAL_LEASE } else { LEASE }
    }
}

/// Whether a chunk from `offset` of the file `index` ends the last file that holds something.
fn ends_files(files: &[Outgoing], index: u32, offset: u64) -> bool {
    let last = files.iter().rposition(|out| out.file.bytes > 0);
    let Some((last, bytes)) = last.and_then(|last| Some((last, files.get(last)?.file.bytes)))
    else {
        return true;
    };
    let chunk = u64::try_from(MAX_CHUNK_BYTES).unwrap_or(u64::MAX);
    usize::try_from(index).is_ok_and(|index| index == last) && offset.saturating_add(chunk) >= bytes
}

struct Import {
    /// `None` while a task writes to it.
    incoming: Option<Incoming>,
    conversation: Conversation,
    action: TransferAction,
    to: Place,
    used: Instant,
}

impl Import {
    /// What it puts in place, and where.
    fn taken(&self) -> (Conversation, TransferAction, Place) {
        (self.conversation.clone(), self.action, self.to.clone())
    }
}

/// An agent that stops to leave, and what its export takes.
pub(crate) struct Leaving {
    pub(crate) memory: MemoryCopy,
    pub(crate) reply: Reply,
}

/// An import that is in place, on its way back to the hub.
pub(crate) struct Landed {
    conversation: Conversation,
    action: TransferAction,
    to: Place,
    /// Codex gives a fork a thread of its own at once.
    session: SessionId,
    placed: PlacedSession,
    past: SessionPast,
}

/// What an imported agent that starts came with.
pub(crate) struct Arrival {
    pub(crate) transfer: TransferId,
    pub(crate) copy: PlacedCopy,
}

impl Transfers {
    fn next_id(&mut self) -> TransferId {
        self.last_id = self.last_id.wrapping_add(1);
        TransferId::new(self.last_id)
    }

    /// Whether an import of the session goes to the profile.
    pub(super) fn takes(&self, session: &SessionId, profile: ProfileId) -> bool {
        self.imports
            .values()
            .any(|import| import.conversation.session == *session && import.to.profile == profile)
    }

    /// Whether an import of the session goes to the Claude Code project of `place`.
    pub(super) fn comes_to(&self, session: &SessionId, place: &Place) -> bool {
        self.imports
            .values()
            .any(|import| import.conversation.session == *session && import.to.shares_files(place))
    }

    /// An import's agent started, or could not. False when the import was cancelled meanwhile.
    pub(super) fn started(&mut self, transfer: TransferId) -> bool {
        self.starting.remove(&transfer)
    }

    pub(super) fn uses_profile(&self, profile: ProfileId) -> bool {
        self.imports
            .values()
            .any(|import| import.to.profile == profile)
    }
}

pub(super) fn no_transfer() -> ErrorBody {
    ErrorBody::new(
        ErrorCode::NotFound,
        "the transfer ended: start it again".to_owned(),
    )
}

fn transfer_failed(error: &TransferError) -> ErrorBody {
    let code = match error {
        TransferError::Io { .. }
        | TransferError::Copy(_)
        | TransferError::Thread(_)
        | TransferError::Changed => ErrorCode::Internal,
        TransferError::NotAnId { .. }
        | TransferError::TooManyFiles
        | TransferError::TooLarge
        | TransferError::Name { .. }
        | TransferError::Twice { .. }
        | TransferError::NoSessionFile
        | TransferError::NoFile
        | TransferError::OutOfOrder
        | TransferError::ChunkTooLong
        | TransferError::NotBase64
        | TransferError::UnaskedNotes
        | TransferError::Incomplete => ErrorCode::InvalidRequest,
    };
    ErrorBody::new(code, errors::chain(error))
}

/// Runs a transfer's file work off the hub.
async fn off_the_hub<T: Send + 'static>(
    limit: Duration,
    work: impl FnOnce() -> Result<T, TransferError> + Send + 'static,
) -> Result<T, ErrorBody> {
    in_time(limit, move |_| work()).await
}

/// [`off_the_hub`] for work that puts files in place, which its ticket may stop.
async fn in_time<T: Send + 'static>(
    limit: Duration,
    work: impl FnOnce(&CopyTicket) -> Result<T, TransferError> + Send + 'static,
) -> Result<T, ErrorBody> {
    session_copy::in_time(
        limit,
        move |ticket| work(ticket).map_err(|error| transfer_failed(&error)),
        |error| error.to_error_body(),
    )
    .await
}

impl Hub {
    pub(super) fn conversation(&self, params: ConversationParams, reply: Reply) {
        let prepared = self.agent(params.agent).and_then(|agent| {
            let session = agent
                .record
                .session
                .clone()
                .ok_or_else(|| errors::no_session(params.agent))?;
            let from = Place::of(&agent.record);
            let measure: Measure = if from.harness == HarnessKind::Codex {
                let home = self.profile(from.profile)?.folder;
                Box::new(move || session_transfer::thread_size(&session, &home))
            } else {
                let from = self.session_place(&from)?;
                let to = params
                    .to
                    .map(|to| {
                        self.session_place(&Place {
                            folder: to.folder,
                            profile: to.profile,
                            harness: self.harness_of(to.profile),
                        })
                    })
                    .transpose()?;
                Box::new(move || session_transfer::size(&session, &from, to.as_ref()))
            };
            Ok(measure)
        });
        let measure = match prepared {
            Ok(measure) => measure,
            Err(error) => return agents::respond(reply, Err(error)),
        };
        tokio::spawn(async move {
            let size = off_the_hub(sessions::READ_TIME, measure).await;
            agents::respond(reply, size.map(ResponseBody::Conversation));
        });
    }

    /// Lists the conversation's files, once the agent's process ended for a move.
    pub(super) fn export_start(&mut self, params: ExportStartParams, reply: Reply) {
        if self.transfers.exports.len() >= MAX_TRANSFERS {
            return agents::respond(
                reply,
                Err(errors::invalid(
                    "too many conversations leave at once".to_owned(),
                )),
            );
        }
        let id = params.agent;
        if let Err(error) = self.can_leave(id, params.action) {
            return agents::respond(reply, Err(error));
        }
        if params.action == TransferAction::Fork {
            return self.list_export(id, params.action, params.memory, reply);
        }
        let Some(agent) = self.agents.get_mut(&id) else {
            return agents::respond(reply, Err(errors::agent_not_found(id)));
        };
        match &agent.process {
            Some(process) => {
                process.stop();
                agent.moving = Some(PendingMove::leaving(MoveStage::StoppingToLeave(Leaving {
                    memory: params.memory,
                    reply,
                })));
            }
            None => {
                agent.moving = Some(PendingMove::leaving(MoveStage::Leaving));
                self.list_export(id, params.action, params.memory, reply);
            }
        }
    }

    fn can_leave(&self, id: AgentId, action: TransferAction) -> Result<(), ErrorBody> {
        let agent = self.agent(id)?;
        let record = &agent.record;
        self.profile(record.profile)?;
        goes_between_machines(record.harness)?;
        let session = record
            .session
            .as_ref()
            .ok_or_else(|| errors::no_session(id))?;
        if record.resume_as == ResumeAs::Fork {
            return Err(errors::invalid(
                "send the fork a message before sending it to another machine".to_owned(),
            ));
        }
        if agent.moving.is_some() || agent.restarting.is_some() {
            return Err(errors::agent_working(id));
        }
        if action == TransferAction::Fork {
            return Ok(());
        }
        let working = agent.process.is_some() && agent.view.is_busy();
        if agent.starting || working || holds_messages(agent) {
            return Err(errors::agent_working(id));
        }
        if self.fork_needs(session, &Place::of(record), id) {
            return Err(folders::waiting_fork_here(record.harness));
        }
        Ok(())
    }

    pub(super) fn list_export(
        &mut self,
        id: AgentId,
        action: TransferAction,
        memory: MemoryCopy,
        reply: Reply,
    ) {
        let prepared = self.agent(id).and_then(|agent| {
            let session = agent
                .record
                .session
                .clone()
                .ok_or_else(|| errors::no_session(id))?;
            let place = Place::of(&agent.record);
            let listing: Listing = if place.harness == HarnessKind::Codex {
                let home = self.profile(place.profile)?.folder;
                Box::new(move || session_transfer::outgoing_thread(&session, &home))
            } else {
                let place = self.session_place(&place)?;
                Box::new(move || session_transfer::outgoing(&session, &place, memory))
            };
            Ok(listing)
        });
        let listing = match prepared {
            Ok(prepared) => prepared,
            Err(error) => {
                self.stay(id);
                return agents::respond(reply, Err(error));
            }
        };
        let inputs = self.inputs.clone();
        tokio::spawn(async move {
            let files = off_the_hub(COPY_TIME, listing).await;
            let input = HubInput::ExportListed {
                agent: id,
                action,
                files,
                reply,
            };
            if let Err(unsent) = inputs.send(input).await
                && let HubInput::ExportListed { reply, .. } = unsent.0
            {
                agents::respond(reply, Err(errors::stopping()));
            }
        });
    }

    pub(super) fn export_listed(
        &mut self,
        id: AgentId,
        action: TransferAction,
        files: Result<Vec<Outgoing>, ErrorBody>,
        reply: Reply,
    ) {
        let listed = files.and_then(|files| {
            let agent = self.agent(id)?;
            let record = &agent.record;
            let session = record
                .session
                .clone()
                .ok_or_else(|| errors::no_session(id))?;
            Ok((
                Conversation {
                    session,
                    harness: record.harness,
                    title: record.title.clone(),
                    model: record.model.clone(),
                    effort: record.effort,
                    mode: record.mode,
                    mark: record.mark,
                    running: record.running,
                    files: files.iter().map(|out| out.file.clone()).collect(),
                },
                files,
            ))
        });
        let (conversation, files) = match listed {
            Ok(listed) => listed,
            Err(error) => {
                if action == TransferAction::Move {
                    self.stay(id);
                }
                return agents::respond(reply, Err(error));
            }
        };
        let transfer = self.transfers.next_id();
        self.transfers.exports.insert(
            transfer,
            Export {
                agent: id,
                action,
                session: conversation.session.clone(),
                all_read: ends_files(&files, 0, 0),
                files: Arc::new(files),
                used: Instant::now(),
            },
        );
        agents::respond(
            reply,
            Ok(ResponseBody::ExportStarted {
                transfer,
                conversation,
            }),
        );
    }

    pub(super) fn export_read(&mut self, params: ExportReadParams, reply: Reply) {
        let Some(export) = self.transfers.exports.get_mut(&params.transfer) else {
            return agents::respond(reply, Err(no_transfer()));
        };
        export.used = Instant::now();
        export.all_read |= ends_files(&export.files, params.file, params.offset);
        let files = Arc::clone(&export.files);
        tokio::spawn(async move {
            let chunk = off_the_hub(CHUNK_TIME, move || {
                let index = usize::try_from(params.file).map_err(|_| TransferError::NoFile)?;
                let file = files.get(index).ok_or(TransferError::NoFile)?;
                session_transfer::read_chunk(file, params.offset)
            })
            .await;
            let answer = chunk.map(|bytes| ResponseBody::TransferChunk {
                data: Base64::encode(&bytes),
            });
            agents::respond(reply, answer);
        });
    }

    /// Ends an export: the agent stays, or leaves once its conversation is set aside.
    pub(super) fn export_end(&mut self, params: ExportEndParams, reply: Reply) {
        let Some(export) = self.transfers.exports.remove(&params.transfer) else {
            return agents::respond(reply, Err(no_transfer()));
        };
        if export.action == TransferAction::Fork {
            return agents::respond(reply, Ok(ResponseBody::Done));
        }
        match params.outcome {
            ExportOutcome::Cancelled => {
                self.stay(export.agent);
                agents::respond(reply, Ok(ResponseBody::Done));
            }
            ExportOutcome::Arrived => self.leave(export, reply),
        }
    }

    fn leave(&mut self, export: Export, reply: Reply) {
        let agent = export.agent;
        let place = self.agents.get(&agent).map(|left| Place::of(&left.record));
        let put_away = match place {
            Some(place) if place.harness == HarnessKind::Codex => {
                self.archive_left(agent, export.session, place)
            }
            _ => self.set_left_aside(export),
        };
        let inputs = self.inputs.clone();
        tokio::spawn(async move {
            let input = HubInput::Left {
                agent,
                kept: put_away.await,
                reply,
            };
            if let Err(unsent) = inputs.send(input).await
                && let HubInput::Left { reply, .. } = unsent.0
            {
                agents::respond(reply, Err(errors::stopping()));
            }
        });
    }

    /// Has Codex archive the thread that left.
    fn archive_left(
        &mut self,
        agent: AgentId,
        session: SessionId,
        place: Place,
    ) -> Work<(), ErrorBody> {
        if self.fork_needs(&session, &place, agent) {
            return Box::pin(async { Err(errors::invalid(USED_HERE.to_owned())) });
        }
        let clearing = Clearing { session, place };
        let archived = self.archive_sent(&clearing);
        let inputs = self.inputs.clone();
        Box::pin(async move {
            let archived = archived.await;
            // The daemon may be stopping.
            let _ = inputs.send(HubInput::PlaceCleared { clearing }).await;
            archived.map_err(errors::internal)
        })
    }

    /// Sets the files of the Claude Code session that left aside.
    fn set_left_aside(&self, export: Export) -> Work<(), ErrorBody> {
        let Export {
            agent,
            session,
            files,
            ..
        } = export;
        let sent = files
            .first()
            .map(|out| out.path.clone())
            .filter(|file| !self.file_used(&session, file, agent));
        let aside = self.state.set_aside();
        Box::pin(async move {
            let file = sent.ok_or_else(|| errors::invalid(USED_HERE.to_owned()))?;
            in_time(COPY_TIME, move |ticket| {
                ticket.place()?;
                let now = SystemTime::now();
                session_copy::set_aside(&session, &file, SideFiles::Too, &aside, now)?;
                Ok(())
            })
            .await
        })
    }

    /// The conversation runs on the other machine: its agent here goes.
    pub(super) fn left(&mut self, id: AgentId, kept: Result<(), ErrorBody>, reply: Reply) {
        if self.agents.contains_key(&id) {
            self.discard(id);
        }
        let answer = kept.map(|()| ResponseBody::Done).map_err(|error| {
            ErrorBody::new(
                error.code,
                format!(
                    "the conversation moved, but its original stays on this machine: {}",
                    error.message
                ),
            )
        });
        agents::respond(reply, answer);
    }

    /// The agent does not leave: it runs again when it ran.
    pub(super) fn stay(&mut self, id: AgentId) {
        let Some(agent) = self.agents.get_mut(&id) else {
            return;
        };
        if !agent.moving.as_ref().is_some_and(PendingMove::is_leaving) {
            return;
        }
        agent.moving = None;
        if agent.process.is_none() && !agent.starting && agent.record.running {
            self.start_process(id, InterruptedTurn::Leave, AfterStart::Restored);
        }
    }

    /// Ends the transfers the app left alone.
    pub(super) fn end_idle_transfers(&mut self, now: Instant) {
        let idle = |used: Instant, lease| now.saturating_duration_since(used) > lease;
        let exports: Vec<TransferId> = self
            .transfers
            .exports
            .iter()
            .filter(|(_, export)| idle(export.used, export.lease()))
            .map(|(id, _)| *id)
            .collect();
        for id in exports {
            if let Some(export) = self.transfers.exports.remove(&id)
                && export.action == TransferAction::Move
            {
                self.stay(export.agent);
            }
        }
        // One whose files a task writes is in use. Dropping the others deletes their files, off
        // the hub.
        let imports: Vec<TransferId> = self
            .transfers
            .imports
            .iter()
            .filter(|(_, import)| import.incoming.is_some() && idle(import.used, LEASE))
            .map(|(id, _)| *id)
            .collect();
        for id in imports {
            if let Some(import) = self.transfers.imports.remove(&id) {
                tokio::task::spawn_blocking(move || drop(import));
            }
        }
    }

    /// The agent was closed: its export has nothing to send.
    pub(super) fn drop_exports_of(&mut self, agent: AgentId) {
        self.transfers
            .exports
            .retain(|_, export| export.agent != agent || export.action == TransferAction::Fork);
    }

    /// Checks the conversation, then resolves its folder off the hub.
    pub(super) fn import_start(&self, params: ImportStartParams, reply: Reply) {
        let checked = session_transfer::check(&params.conversation)
            .and_then(|()| session_transfer::check_notes(&params.conversation, params.memory));
        if let Err(error) = checked {
            return agents::respond(reply, Err(transfer_failed(&error)));
        }
        let folder = params.folder.clone();
        self.resolve_folder(folder, FolderRequest::Import(Box::new(params)), reply);
    }

    pub(super) fn import_to(
        &mut self,
        mut params: ImportStartParams,
        folder: PathBuf,
        reply: Reply,
    ) {
        let to = Place {
            folder,
            profile: params.profile,
            harness: self.harness_of(params.profile),
        };
        let title = self
            .can_take(&params.conversation, params.action, &to)
            .and_then(|()| agents::client_title(&params.conversation.title));
        match title {
            Ok(title) => params.conversation.title = title,
            Err(error) => return agents::respond(reply, Err(error)),
        }
        let transfer = self.transfers.next_id();
        let root = self.state.incoming(transfer);
        let conversation = params.conversation.clone();
        self.transfers.imports.insert(
            transfer,
            Import {
                incoming: None,
                conversation: params.conversation,
                action: params.action,
                to,
                used: Instant::now(),
            },
        );
        let inputs = self.inputs.clone();
        tokio::spawn(async move {
            let incoming =
                off_the_hub(CHUNK_TIME, move || Incoming::create(&root, &conversation)).await;
            let answer = ResponseBody::ImportStarted { transfer };
            send_written(inputs, transfer, incoming, answer, reply).await;
        });
    }

    fn can_take(
        &self,
        conversation: &Conversation,
        action: TransferAction,
        to: &Place,
    ) -> Result<(), ErrorBody> {
        if self.profile(to.profile)?.harness != conversation.harness {
            return Err(errors::invalid(folders::OTHER_PROGRAM.to_owned()));
        }
        goes_between_machines(to.harness)?;
        let program = harness::HarnessKind::from(to.harness);
        if let Some(mode) = conversation.mode.filter(|&mode| !program.has_mode(mode)) {
            return Err(errors::no_mode(program, mode));
        }
        if let Some(model) = &conversation.model {
            agents::check_model(model)?;
        }
        if self.transfers.imports.len() >= MAX_TRANSFERS {
            return Err(errors::invalid(
                "too many conversations come in at once".to_owned(),
            ));
        }
        let session = &conversation.session;
        let used =
            self.transfers.takes(session, to.profile) || self.session_used(session, to, action);
        if used {
            return Err(errors::invalid(
                "an agent there has this conversation already: close it first".to_owned(),
            ));
        }
        Ok(())
    }

    pub(super) fn import_write(&mut self, params: ImportWriteParams, reply: Reply) {
        let transfer = params.transfer;
        let mut incoming = match self.take_incoming(transfer) {
            Ok(incoming) => incoming,
            Err(error) => return agents::respond(reply, Err(error)),
        };
        let inputs = self.inputs.clone();
        tokio::spawn(async move {
            let written = off_the_hub(CHUNK_TIME, move || {
                let data = params.data.decode().map_err(|_| TransferError::NotBase64)?;
                incoming.write(params.file, params.offset, &data)?;
                Ok(incoming)
            })
            .await;
            send_written(inputs, transfer, written, ResponseBody::Done, reply).await;
        });
    }

    fn take_incoming(&mut self, transfer: TransferId) -> Result<Incoming, ErrorBody> {
        let import = self
            .transfers
            .imports
            .get_mut(&transfer)
            .ok_or_else(no_transfer)?;
        import.used = Instant::now();
        import.incoming.take().ok_or_else(|| {
            errors::invalid("a request of this transfer is under way already".to_owned())
        })
    }

    /// A chunk is written. A failed one ends the import, whose files are deleted.
    pub(super) fn import_written(
        &mut self,
        transfer: TransferId,
        incoming: Result<Incoming, ErrorBody>,
        answer: ResponseBody,
        reply: Reply,
    ) {
        let result = match (incoming, self.transfers.imports.get_mut(&transfer)) {
            (Ok(incoming), Some(import)) => {
                import.incoming = Some(incoming);
                import.used = Instant::now();
                Ok(answer)
            }
            // Cancelled meanwhile.
            (Ok(incoming), None) => {
                tokio::task::spawn_blocking(move || drop(incoming));
                Err(no_transfer())
            }
            (Err(error), _) => {
                self.transfers.imports.remove(&transfer);
                Err(error)
            }
        };
        agents::respond(reply, result);
    }

    /// Also takes out the agent of an import whose program has not answered yet: the app may
    /// have lost the answer it waits for, and the agent goes on where it was.
    pub(super) fn import_cancel(&mut self, transfer: TransferId, reply: Reply) {
        if let Some(import) = self.transfers.imports.remove(&transfer) {
            tokio::task::spawn_blocking(move || drop(import));
        }
        self.transfers.starting.remove(&transfer);
        let landing = self.agents.iter().find(|(_, agent)| {
            agent
                .moving
                .as_ref()
                .is_some_and(|pending| pending.lands(transfer))
        });
        if let Some(agent) = landing.map(|(id, _)| *id) {
            self.arrival_failed(agent, no_transfer());
        }
        agents::respond(reply, Ok(ResponseBody::Done));
    }

    /// Puts the whole conversation in place in a task, then starts its agent.
    pub(super) fn import_finish(&mut self, transfer: TransferId, reply: Reply) {
        let incoming = match self.take_incoming(transfer) {
            Ok(incoming) => incoming,
            Err(error) => return agents::respond(reply, Err(error)),
        };
        let Some(import) = self.transfers.imports.get(&transfer) else {
            return agents::respond(reply, Err(no_transfer()));
        };
        let landing = match import.to.harness {
            HarnessKind::Codex => self.land_thread(incoming, import),
            HarnessKind::ClaudeCode | HarnessKind::Acp => self.land_session(incoming, import),
        };
        let landing = match landing {
            Ok(landing) => landing,
            Err(error) => {
                self.transfers.imports.remove(&transfer);
                return agents::respond(reply, Err(error));
            }
        };
        let inputs = self.inputs.clone();
        tokio::spawn(async move {
            let input = HubInput::ImportLanded {
                transfer,
                landed: landing.await,
                reply,
            };
            if let Err(unsent) = inputs.send(input).await
                && let HubInput::ImportLanded { reply, .. } = unsent.0
            {
                agents::respond(reply, Err(errors::stopping()));
            }
        });
    }

    /// Puts a session in the project of Claude Code's that has its folder.
    fn land_session(
        &self,
        incoming: Incoming,
        import: &Import,
    ) -> Result<Work<Landed, ErrorBody>, ErrorBody> {
        let (conversation, action, to) = import.taken();
        let place: SessionPlace = self.session_place(&to)?;
        let aside = self.state.set_aside();
        Ok(Box::pin(in_time(COPY_TIME, move |ticket| {
            let session = conversation.session.clone();
            let placed = incoming.put_in_place(&session, &place, &aside, ticket)?;
            let past = sessions::past_of(&placed.file, &to.folder, &session);
            Ok(Landed {
                conversation,
                action,
                to,
                session,
                placed: PlacedSession::Claude(placed),
                past,
            })
        })))
    }

    /// Has Codex take up a thread, or fork it, in the profile.
    fn land_thread(
        &self,
        incoming: Incoming,
        import: &Import,
    ) -> Result<Work<Landed, ErrorBody>, ErrorBody> {
        let (conversation, action, to) = import.taken();
        let threads = self.threads_of(to.profile)?;
        let (source, then) = match action {
            TransferAction::Move => {
                let name = conversation.title.clone();
                (Source::Ended, ThenOpen::Same { name })
            }
            // Its agent may have been writing a line.
            TransferAction::Fork => {
                let name = folders::fork_title(&conversation.title);
                (Source::Live, ThenOpen::Fork { name })
            }
        };
        let copy = self.thread_copy(&conversation.session, &to, source, then, COPY_TIME);
        Ok(Box::pin(async move {
            let thread = conversation.session.clone();
            let (incoming, rollouts) = off_the_hub(COPY_TIME, move || {
                let rollouts = incoming.rollouts(&thread)?;
                Ok((incoming, rollouts))
            })
            .await?;
            let taken = threads
                .take(copy, move || Ok(rollouts), CopyCount::default())
                .await;
            // Its files are in the profile, or serve nothing more.
            tokio::task::spawn_blocking(move || drop(incoming));
            let (session, placed) = match taken {
                Ok(TakenThread::Same(placed)) => {
                    (conversation.session.clone(), PlacedSession::Thread(placed))
                }
                Ok(TakenThread::Fork(fork)) => (fork, PlacedSession::ForkedThread),
                Err(error) => return Err(errors::internal(errors::chain(&error))),
            };
            Ok(Landed {
                conversation,
                action,
                to,
                session,
                placed,
                past: SessionPast::kept_by_program(),
            })
        }))
    }

    pub(super) fn import_landed(
        &mut self,
        transfer: TransferId,
        landed: Result<Landed, ErrorBody>,
        reply: Reply,
    ) {
        let listed = self.transfers.imports.remove(&transfer).is_some();
        let landed = match landed {
            Ok(landed) => landed,
            Err(error) => return agents::respond(reply, Err(error)),
        };
        let Landed {
            conversation,
            action,
            to,
            session,
            placed,
            past,
        } = landed;
        let is_thread = to.harness == HarnessKind::Codex;
        let arrival = Arrival {
            transfer,
            copy: PlacedCopy {
                there: Clearing {
                    session: session.clone(),
                    place: to.clone(),
                },
                placed,
            },
        };
        if !listed {
            self.take_back(arrival.copy);
            return agents::respond(reply, Err(no_transfer()));
        }
        let (resume_as, mark, running) = match action {
            TransferAction::Move => (ResumeAs::Same, conversation.mark, conversation.running),
            TransferAction::Fork if is_thread => (ResumeAs::Same, Mark::Unmarked, true),
            TransferAction::Fork => (ResumeAs::Fork, Mark::Unmarked, true),
        };
        let title = match action {
            TransferAction::Move => conversation.title,
            TransferAction::Fork => folders::fork_title(&conversation.title),
        };
        let record = AgentRecord {
            id: self.next_agent,
            title,
            folder: to.folder,
            session: Some(session),
            model: conversation.model,
            effort: conversation.effort,
            // The user let this agent skip the checks on another machine, not on this one.
            mode: conversation.mode.map(|mode| match mode {
                PermissionMode::BypassPermissions => PermissionMode::Default,
                other => other,
            }),
            running,
            started_at: state::now(),
            past: past.file,
            position: Position::default(),
            process: None,
            profile: to.profile,
            harness: to.harness,
            mark,
            resume_as,
            task: None,
            named: is_thread,
            taken_up: is_thread.then_some(TakenUp::ToShow),
            options: Vec::new(),
            subagent_calls: Vec::new(),
        };
        if running {
            self.transfers.starting.insert(transfer);
            let opening = Opening::Import(Box::new(arrival));
            self.start_new_agent(record, Some(past.items), opening, reply);
        } else {
            let id = record.id;
            let Some(next) = id.next() else {
                self.take_back(arrival.copy);
                return agents::respond(
                    reply,
                    Err(errors::internal("no agent id is left".to_owned())),
                );
            };
            self.next_agent = next;
            self.add_agent(record, Some(past.items), None);
            arrival.copy.placed.keep();
            agents::respond(reply, Ok(ResponseBody::AgentStarted { agent: id }));
        }
    }
}

/// Refuses a conversation of a program that Yetack copies to no other machine.
fn goes_between_machines(harness: HarnessKind) -> Result<(), ErrorBody> {
    match harness {
        HarnessKind::ClaudeCode | HarnessKind::Codex => Ok(()),
        HarnessKind::Acp => Err(errors::unsupported(
            "an ACP agent's program keeps its conversations on its own machine".to_owned(),
        )),
    }
}

async fn send_written(
    inputs: mpsc::Sender<HubInput>,
    transfer: TransferId,
    incoming: Result<Incoming, ErrorBody>,
    answer: ResponseBody,
    reply: Reply,
) {
    let input = HubInput::ImportWritten {
        transfer,
        incoming,
        answer,
        reply,
    };
    if let Err(unsent) = inputs.send(input).await
        && let HubInput::ImportWritten { reply, .. } = unsent.0
    {
        agents::respond(reply, Err(errors::stopping()));
    }
}

#[cfg(test)]
#[cfg(unix)]
mod tests {
    use std::path::Path;

    use cockpit_protocol::{
        AgentParams, AgentStatus, ItemBody, MessageOrigin, PlaceParams, Request,
        SessionResumeParams, StartParams, TaskId, TransferFile, TransferParams, TransferPart,
    };
    use tokio::sync::oneshot;
    use tokio::time;

    use super::*;
    use crate::hub::start::FOLDER_TIME;
    use crate::test_script::write_script;

    const SESSION: &str = "11111111-2222-3333-4444-555555555555";
    /// Reads its stdin, answers `initialize`, and exits once its stdin closes. In a folder with a
    /// `refuse` file it ends at once, and with a `silent` file it answers nothing.
    const CLAUDE: &str = r#"#!/bin/sh
[ -e refuse ] && exit 1
[ -e silent ] && while read -r line; do :; done
while read -r line; do
  case "$line" in
    *'"initialize"'*)
      id=$(printf '%s' "$line" | sed 's/.*"request_id":"\([^"]*\)".*/\1/')
      printf '{"type":"control_response","response":{"subtype":"success","request_id":"%s","response":{"commands":[]}}}\n' "$id" ;;
  esac
done
"#;

    struct Machine {
        hub: Hub,
        inputs: mpsc::Receiver<HubInput>,
        work: PathBuf,
    }

    impl Machine {
        fn new(root: &Path) -> Self {
            let (mut hub, inputs) = Hub::for_tests_with_inputs(&root.join("state"));
            let claude = root.join("claude-program");
            write_script(&claude, CLAUDE);
            hub.config.claude_program = claude;
            let work = root.join("work");
            std::fs::create_dir_all(&work).unwrap();
            Self { hub, inputs, work }
        }

        async fn ask(&mut self, request: Request) -> Result<ResponseBody, ErrorBody> {
            self.hub.ask(&mut self.inputs, request).await
        }

        fn file(&self) -> PathBuf {
            let place = SessionPlace {
                claude_folder: self.hub.config.claude_config_dir.clone(),
                folder: self.work.clone(),
            };
            session_copy::session_file(&SessionId::new(SESSION.to_owned()), &place).unwrap()
        }

        fn only_agent(&self) -> Option<AgentId> {
            self.hub.agents.keys().next().copied()
        }

        /// Hands the hub its inputs until `done`.
        async fn run_until(&mut self, done: impl Fn(&Hub) -> bool) {
            while !done(&self.hub) {
                let input = time::timeout(Duration::from_secs(10), self.inputs.recv())
                    .await
                    .expect("an input came in time")
                    .expect("the hub's inputs are open");
                self.hub.handle(input);
            }
        }
    }

    /// A machine with one running agent on [`SESSION`], which has a side file, and another one.
    async fn two_machines(temp: &Path) -> (Machine, Machine, AgentId) {
        let mut here = Machine::new(&temp.join("here"));
        let there = Machine::new(&temp.join("there"));
        let start = StartParams {
            folder: here.work.clone(),
            title: Some("Fix the cart".to_owned()),
            model: Some("opus".to_owned()),
            effort: None,
            mode: Some(PermissionMode::BypassPermissions),
            prompt: None,
            profile: ProfileId::DEFAULT,
        };
        let Ok(ResponseBody::AgentStarted { agent }) = here.ask(Request::AgentStart(start)).await
        else {
            panic!("the agent did not start");
        };
        if let Some(started) = here.hub.agents.get_mut(&agent) {
            started.record.session = Some(SessionId::new(SESSION.to_owned()));
        }
        let file = here.file();
        let side = file.parent().unwrap().join(SESSION).join("subagents");
        std::fs::create_dir_all(&side).unwrap();
        let line =
            r#"{"type":"user","cwd":"/app","message":{"role":"user","content":"Fix the cart"}}"#;
        std::fs::write(&file, format!("{line}\n")).unwrap();
        std::fs::write(side.join("agent-1.jsonl"), "sub\n").unwrap();
        (here, there, agent)
    }

    async fn export(
        here: &mut Machine,
        agent: AgentId,
        action: TransferAction,
    ) -> (TransferId, Conversation) {
        let params = ExportStartParams {
            agent,
            action,
            memory: MemoryCopy::Leave,
        };
        match here.ask(Request::AgentExportStart(params)).await {
            Ok(ResponseBody::ExportStarted {
                transfer,
                conversation,
            }) => (transfer, conversation),
            other => panic!("the export did not start: {other:?}"),
        }
    }

    async fn import(
        there: &mut Machine,
        conversation: &Conversation,
        action: TransferAction,
    ) -> Result<TransferId, ErrorBody> {
        let params = ImportStartParams {
            conversation: conversation.clone(),
            action,
            profile: ProfileId::DEFAULT,
            folder: there.work.clone(),
            memory: MemoryCopy::Leave,
        };
        match there.ask(Request::SessionsImportStart(params)).await? {
            ResponseBody::ImportStarted { transfer } => Ok(transfer),
            other => panic!("unexpected answer {other:?}"),
        }
    }

    /// Carries every file, as the app does.
    async fn carry(
        here: &mut Machine,
        there: &mut Machine,
        from: TransferId,
        to: TransferId,
        conversation: &Conversation,
    ) {
        for (index, file) in conversation.files.iter().enumerate() {
            let index = u32::try_from(index).unwrap();
            let mut offset = 0;
            while offset < file.bytes {
                let read = ExportReadParams {
                    transfer: from,
                    file: index,
                    offset,
                };
                let Ok(ResponseBody::TransferChunk { data }) =
                    here.ask(Request::SessionsExportRead(read)).await
                else {
                    panic!("no chunk");
                };
                let length = u64::try_from(data.decoded_len()).unwrap();
                assert!(data.decoded_len() <= MAX_CHUNK_BYTES);
                let write = ImportWriteParams {
                    transfer: to,
                    file: index,
                    offset,
                    data,
                };
                there
                    .ask(Request::SessionsImportWrite(write))
                    .await
                    .unwrap();
                offset += length;
            }
        }
    }

    fn finish(transfer: TransferId) -> Request {
        Request::SessionsImportFinish(TransferParams { transfer })
    }

    fn end(transfer: TransferId, outcome: ExportOutcome) -> Request {
        Request::SessionsExportEnd(ExportEndParams { transfer, outcome })
    }

    #[tokio::test]
    async fn a_moved_conversation_runs_there_and_leaves_here() {
        let temp = tempfile::tempdir().unwrap();
        let (mut here, mut there, agent) = two_machines(temp.path()).await;
        let (from, conversation) = export(&mut here, agent, TransferAction::Move).await;
        assert!(here.hub.agents[&agent].process.is_none(), "it stopped");
        let to = import(&mut there, &conversation, TransferAction::Move)
            .await
            .unwrap();
        carry(&mut here, &mut there, from, to, &conversation).await;
        assert!(!there.file().exists(), "nothing is in place before the end");

        let arrived = there.ask(finish(to)).await;
        let left = here.ask(end(from, ExportOutcome::Arrived)).await;

        let Ok(ResponseBody::AgentStarted { agent: moved }) = arrived else {
            panic!("the conversation did not arrive: {arrived:?}");
        };
        assert_eq!(left, Ok(ResponseBody::Done));
        let record = &there.hub.agents[&moved].record;
        assert_eq!(record.title, "Fix the cart");
        assert_eq!(record.model.as_deref(), Some("opus"));
        assert_eq!(record.resume_as, ResumeAs::Same);
        assert_eq!(
            record.session.as_ref().map(SessionId::as_str),
            Some(SESSION)
        );
        assert_eq!(
            record.mode,
            Some(PermissionMode::Default),
            "the bypass stays on its machine"
        );
        assert!(there.hub.agents[&moved].moving.is_none());
        assert!(there.file().is_file());
        let side = there.file().parent().unwrap().join(SESSION);
        assert!(side.join("subagents/agent-1.jsonl").is_file());
        assert!(here.only_agent().is_none());
        assert!(!here.file().exists());
        assert_eq!(
            std::fs::read_dir(here.hub.state.set_aside())
                .unwrap()
                .count(),
            1
        );
        let staged = there.hub.state.incoming(to);
        assert!(!staged.exists());
    }

    #[tokio::test]
    async fn a_fork_goes_there_while_the_agent_here_runs_on() {
        let temp = tempfile::tempdir().unwrap();
        let (mut here, mut there, agent) = two_machines(temp.path()).await;
        let (from, conversation) = export(&mut here, agent, TransferAction::Fork).await;
        let to = import(&mut there, &conversation, TransferAction::Fork)
            .await
            .unwrap();
        carry(&mut here, &mut there, from, to, &conversation).await;

        let Ok(ResponseBody::AgentStarted { agent: fork }) = there.ask(finish(to)).await else {
            panic!("the fork did not start");
        };
        let ended = here.ask(end(from, ExportOutcome::Arrived)).await;

        assert_eq!(ended, Ok(ResponseBody::Done));
        let record = &there.hub.agents[&fork].record;
        assert_eq!(record.resume_as, ResumeAs::Fork);
        assert_eq!(record.title, "Fix the cart (fork)");
        assert!(here.hub.agents[&agent].process.is_some());
        assert!(here.file().is_file());
    }

    /// A task's id belongs to its daemon: a run's agent that moves or forks to another machine is
    /// no run of a task there, and its messages name no task of that machine.
    #[tokio::test]
    async fn a_run_of_a_task_names_no_task_on_another_machine() {
        for action in [TransferAction::Move, TransferAction::Fork] {
            let temp = tempfile::tempdir().unwrap();
            let (mut here, mut there, agent) = two_machines(temp.path()).await;
            if let Some(run) = here.hub.agents.get_mut(&agent) {
                run.record.task = Some(TaskId::new(3));
            }
            let (from, conversation) = export(&mut here, agent, action).await;
            let to = import(&mut there, &conversation, action).await.unwrap();
            carry(&mut here, &mut there, from, to, &conversation).await;

            let Ok(ResponseBody::AgentStarted { agent: arrived }) = there.ask(finish(to)).await
            else {
                panic!("the conversation did not arrive");
            };

            let arrived = &there.hub.agents[&arrived];
            assert_eq!(arrived.record.task, None, "{action:?}");
            let named_tasks = arrived.view.items().iter().filter(|item| {
                matches!(
                    &item.body,
                    ItemBody::UserMessage(message)
                        if matches!(message.origin, Some(MessageOrigin::Task { .. }))
                )
            });
            assert_eq!(named_tasks.count(), 0, "{action:?}");
        }
    }

    #[tokio::test]
    async fn a_cancelled_move_takes_the_agent_back_to_work() {
        let temp = tempfile::tempdir().unwrap();
        let (mut here, mut there, agent) = two_machines(temp.path()).await;
        let (from, conversation) = export(&mut here, agent, TransferAction::Move).await;
        let to = import(&mut there, &conversation, TransferAction::Move)
            .await
            .unwrap();

        let params = TransferParams { transfer: to };
        there
            .ask(Request::SessionsImportCancel(params))
            .await
            .unwrap();
        here.ask(end(from, ExportOutcome::Cancelled)).await.unwrap();
        here.run_until(|hub| hub.agents[&agent].process.is_some())
            .await;

        assert!(here.hub.agents[&agent].moving.is_none());
        assert!(here.file().is_file());
        assert!(there.only_agent().is_none() && !there.file().exists());
        let late = there.ask(finish(to)).await.unwrap_err();
        assert_eq!(late.code, ErrorCode::NotFound);
    }

    /// The app is gone.
    #[tokio::test]
    async fn a_transfer_left_alone_ends_and_the_agent_works_again() {
        let temp = tempfile::tempdir().unwrap();
        let (mut here, mut there, agent) = two_machines(temp.path()).await;
        let (from, conversation) = export(&mut here, agent, TransferAction::Move).await;
        let to = import(&mut there, &conversation, TransferAction::Move)
            .await
            .unwrap();
        let later = Instant::now() + LEASE + Duration::from_secs(1);

        here.hub.end_idle_transfers(Instant::now());
        assert!(here.hub.agents[&agent].moving.is_some(), "still in use");
        here.hub.end_idle_transfers(later);
        there.hub.end_idle_transfers(later);
        here.run_until(|hub| hub.agents[&agent].process.is_some())
            .await;

        let read = ExportReadParams {
            transfer: from,
            file: 0,
            offset: 0,
        };
        let refused = here
            .ask(Request::SessionsExportRead(read))
            .await
            .unwrap_err();
        assert_eq!(refused.code, ErrorCode::NotFound);
        assert_eq!(
            there.ask(finish(to)).await.unwrap_err().code,
            ErrorCode::NotFound
        );
    }

    #[tokio::test]
    async fn a_conversation_whose_claude_ends_there_does_not_stay_there() {
        let temp = tempfile::tempdir().unwrap();
        let (mut here, mut there, agent) = two_machines(temp.path()).await;
        std::fs::write(there.work.join("refuse"), "").unwrap();
        let (from, conversation) = export(&mut here, agent, TransferAction::Move).await;
        let to = import(&mut there, &conversation, TransferAction::Move)
            .await
            .unwrap();
        carry(&mut here, &mut there, from, to, &conversation).await;

        let failed = there.ask(finish(to)).await.unwrap_err();
        here.ask(end(from, ExportOutcome::Cancelled)).await.unwrap();
        here.run_until(|hub| hub.agents[&agent].process.is_some())
            .await;

        assert_eq!(failed.code, ErrorCode::HarnessFailed);
        assert!(there.only_agent().is_none());
        let there_file = there.file();
        for _ in 0..200 {
            if !there_file.exists() {
                break;
            }
            time::sleep(Duration::from_millis(10)).await;
        }
        assert!(!there_file.exists(), "its files are set aside");
        assert!(here.file().is_file());
    }

    #[tokio::test]
    async fn a_stopped_agent_arrives_stopped() {
        let temp = tempfile::tempdir().unwrap();
        let (mut here, mut there, agent) = two_machines(temp.path()).await;
        here.hub.stop(agent).unwrap();
        here.run_until(|hub| hub.agents[&agent].process.is_none())
            .await;
        let (from, conversation) = export(&mut here, agent, TransferAction::Move).await;
        let to = import(&mut there, &conversation, TransferAction::Move)
            .await
            .unwrap();
        carry(&mut here, &mut there, from, to, &conversation).await;

        let Ok(ResponseBody::AgentStarted { agent: moved }) = there.ask(finish(to)).await else {
            panic!("the conversation did not arrive");
        };

        let there_agent = &there.hub.agents[&moved];
        assert!(there_agent.process.is_none() && !there_agent.starting);
        assert!(!there_agent.record.running);
        assert_eq!(there_agent.view.summary().status, AgentStatus::Exited);
    }

    #[tokio::test]
    async fn a_conversation_an_agent_there_has_is_refused() {
        let temp = tempfile::tempdir().unwrap();
        let (mut here, mut there, agent) = two_machines(temp.path()).await;
        let (_, conversation) = export(&mut here, agent, TransferAction::Move).await;
        import(&mut there, &conversation, TransferAction::Move)
            .await
            .unwrap();

        let twice = import(&mut there, &conversation, TransferAction::Move).await;
        let own = import(&mut here, &conversation, TransferAction::Move).await;

        assert_eq!(twice.unwrap_err().code, ErrorCode::InvalidRequest);
        assert_eq!(own.unwrap_err().code, ErrorCode::InvalidRequest);
    }

    #[tokio::test]
    async fn a_closed_agent_ends_its_export() {
        let temp = tempfile::tempdir().unwrap();
        let (mut here, _there, agent) = two_machines(temp.path()).await;
        let (from, _) = export(&mut here, agent, TransferAction::Move).await;

        here.hub.close(agent).unwrap();

        let ended = here.ask(end(from, ExportOutcome::Arrived)).await;
        assert_eq!(ended.unwrap_err().code, ErrorCode::NotFound);
        assert!(here.file().is_file(), "its conversation stays");
    }

    #[tokio::test]
    async fn an_agent_that_leaves_neither_resumes_nor_moves() {
        let temp = tempfile::tempdir().unwrap();
        let (mut here, _there, agent) = two_machines(temp.path()).await;
        let (_from, _) = export(&mut here, agent, TransferAction::Move).await;

        let resumed = here.ask(Request::AgentResume(AgentParams { agent })).await;
        let params = ExportStartParams {
            agent,
            action: TransferAction::Move,
            memory: MemoryCopy::Leave,
        };
        let again = here.ask(Request::AgentExportStart(params)).await;

        assert_eq!(resumed.unwrap_err().code, ErrorCode::AgentRunning);
        assert_eq!(again.unwrap_err().code, ErrorCode::AgentRunning);
    }

    /// The two sides of a transfer.
    struct Sides {
        export: TransferId,
        import: TransferId,
    }

    /// A move of which every file came.
    async fn arrived_whole(here: &mut Machine, there: &mut Machine, agent: AgentId) -> Sides {
        let (from, conversation) = export(here, agent, TransferAction::Move).await;
        let to = import(there, &conversation, TransferAction::Move)
            .await
            .unwrap();
        carry(here, there, from, to, &conversation).await;
        Sides {
            export: from,
            import: to,
        }
    }

    /// The app lost the answer, and takes the agent back where it was: it must not run here too.
    #[tokio::test]
    async fn a_cancel_while_claude_starts_there_takes_the_agent_out() {
        for (listed, silent) in [(false, true), (true, true), (true, false)] {
            let temp = tempfile::tempdir().unwrap();
            let (mut here, mut there, agent) = two_machines(temp.path()).await;
            if silent {
                std::fs::write(there.work.join("silent"), "").unwrap();
            }
            let Sides { import: to, .. } = arrived_whole(&mut here, &mut there, agent).await;
            let (reply, finished) = oneshot::channel();
            there.hub.request(finish(to), reply);
            there
                .run_until(|hub| {
                    if listed {
                        !hub.agents.is_empty()
                    } else {
                        !hub.new_agents.is_empty()
                    }
                })
                .await;

            let cancel = Request::SessionsImportCancel(TransferParams { transfer: to });
            there.ask(cancel).await.unwrap();
            let answer = there.hub.await_answer(&mut there.inputs, finished).await;

            assert_eq!(answer.unwrap_err().code, ErrorCode::NotFound);
            assert!(there.only_agent().is_none());
            assert!(there.hub.new_agents.is_empty());
            let file = there.file();
            for _ in 0..500 {
                if !file.exists() {
                    break;
                }
                time::sleep(Duration::from_millis(10)).await;
            }
            assert!(!file.exists(), "its files are set aside");
        }
    }

    /// The other machine may take all the time it has to put the conversation in place and to
    /// start the agent's program.
    #[tokio::test]
    async fn an_export_that_is_all_read_waits_for_the_other_machine() {
        let temp = tempfile::tempdir().unwrap();
        let (mut here, mut there, agent) = two_machines(temp.path()).await;
        let Sides { export: from, .. } = arrived_whole(&mut here, &mut there, agent).await;

        let there_at_most = COPY_TIME + FOLDER_TIME + START_TIMEOUT;
        here.hub.end_idle_transfers(Instant::now() + there_at_most);
        assert!(here.hub.agents[&agent].moving.is_some(), "it waits");
        let ended = here.ask(end(from, ExportOutcome::Arrived)).await;

        assert_eq!(ended, Ok(ResponseBody::Done));
    }

    #[tokio::test]
    async fn an_export_that_is_all_read_still_ends_when_left_alone() {
        let temp = tempfile::tempdir().unwrap();
        let (mut here, mut there, agent) = two_machines(temp.path()).await;
        arrived_whole(&mut here, &mut there, agent).await;

        here.hub.end_idle_transfers(Instant::now() + LEASE * 4);

        assert!(here.hub.agents[&agent].moving.is_none());
    }

    /// The import would set aside the file the resumed agent writes to.
    #[tokio::test]
    async fn a_session_on_its_way_here_does_not_resume() {
        let temp = tempfile::tempdir().unwrap();
        let (mut here, mut there, agent) = two_machines(temp.path()).await;
        let file = there.file();
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        let line = serde_json::json!({
            "type": "user", "cwd": there.work,
            "message": {"role": "user", "content": "Fix the cart"}
        });
        std::fs::write(&file, format!("{line}\n")).unwrap();
        let (_, conversation) = export(&mut here, agent, TransferAction::Move).await;
        import(&mut there, &conversation, TransferAction::Move)
            .await
            .unwrap();

        let resumed = there
            .ask(Request::SessionsResume(SessionResumeParams {
                session: SessionId::new(SESSION.to_owned()),
                profile: ProfileId::DEFAULT,
            }))
            .await;

        assert_eq!(resumed.unwrap_err().code, ErrorCode::InvalidRequest);
        assert!(there.only_agent().is_none() && there.hub.new_agents.is_empty());
    }

    /// An agent elsewhere in the profile, which a fork that comes in does not exclude.
    #[tokio::test]
    async fn an_agent_does_not_move_or_fork_where_its_conversation_comes_in() {
        let temp = tempfile::tempdir().unwrap();
        let (mut here, _there, agent) = two_machines(temp.path()).await;
        let (_, conversation) = export(&mut here, agent, TransferAction::Fork).await;
        let elsewhere = temp.path().join("here/elsewhere");
        std::fs::create_dir_all(&elsewhere).unwrap();
        let params = ImportStartParams {
            conversation,
            action: TransferAction::Fork,
            profile: ProfileId::DEFAULT,
            folder: elsewhere.clone(),
            memory: MemoryCopy::Leave,
        };
        here.ask(Request::SessionsImportStart(params))
            .await
            .unwrap();
        let place = PlaceParams {
            agent,
            folder: elsewhere,
            profile: None,
            memory: MemoryCopy::Leave,
        };

        let moved = here.ask(Request::AgentChangeFolder(place.clone())).await;
        let forked = here.ask(Request::AgentFork(place)).await;

        assert_eq!(moved.unwrap_err().code, ErrorCode::InvalidRequest);
        assert_eq!(forked.unwrap_err().code, ErrorCode::InvalidRequest);
    }

    /// The title goes into `/rename`, and into the list.
    #[tokio::test]
    async fn a_title_from_another_machine_is_one_line() {
        let temp = tempfile::tempdir().unwrap();
        let (mut here, mut there, agent) = two_machines(temp.path()).await;
        here.hub.stop(agent).unwrap();
        here.run_until(|hub| hub.agents[&agent].process.is_none())
            .await;
        let (from, mut conversation) = export(&mut here, agent, TransferAction::Move).await;
        conversation.title = " Fix\nthe\tcart ".to_owned();
        let to = import(&mut there, &conversation, TransferAction::Move)
            .await
            .unwrap();
        carry(&mut here, &mut there, from, to, &conversation).await;

        there.ask(finish(to)).await.unwrap();

        let moved = there.only_agent().unwrap();
        assert_eq!(there.hub.agents[&moved].record.title, "Fix the cart");
    }

    /// Its ends hold no whole line, as when each is a long prompt.
    #[tokio::test]
    async fn a_session_without_a_title_arrives() {
        let temp = tempfile::tempdir().unwrap();
        let (mut here, mut there, agent) = two_machines(temp.path()).await;
        let long = "word ".repeat(40_000);
        let line = serde_json::json!({
            "type": "user", "cwd": "/app", "message": {"role": "user", "content": long}
        });
        std::fs::write(here.file(), format!("{line}\n")).unwrap();
        let Sides { import: to, .. } = arrived_whole(&mut here, &mut there, agent).await;

        let arrived = there.ask(finish(to)).await;

        assert!(
            matches!(arrived, Ok(ResponseBody::AgentStarted { .. })),
            "{arrived:?}"
        );
    }

    /// The conversation here is the one that was there before.
    #[tokio::test]
    async fn an_import_that_fails_leaves_the_session_it_replaced() {
        let temp = tempfile::tempdir().unwrap();
        let (mut here, mut there, agent) = two_machines(temp.path()).await;
        std::fs::write(there.work.join("refuse"), "").unwrap();
        let file = there.file();
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(&file, "later\n").unwrap();
        let Sides { import: to, .. } = arrived_whole(&mut here, &mut there, agent).await;

        there.ask(finish(to)).await.unwrap_err();

        for _ in 0..500 {
            if std::fs::read_to_string(&file).is_ok_and(|text| text == "later\n") {
                break;
            }
            time::sleep(Duration::from_millis(10)).await;
        }
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "later\n");
    }

    /// A daemon that restarts then does not run it, since the other machine's agent goes on.
    #[tokio::test]
    async fn an_agent_is_saved_once_claude_answers_there() {
        use crate::store::AgentsFile;

        let temp = tempfile::tempdir().unwrap();
        let (mut here, mut there, agent) = two_machines(temp.path()).await;
        let Sides { import: to, .. } = arrived_whole(&mut here, &mut there, agent).await;
        let (reply, finished) = oneshot::channel();
        there.hub.request(finish(to), reply);
        there.run_until(|hub| !hub.agents.is_empty()).await;

        let starting = AgentsFile::load(&there.hub.state.agents_file()).unwrap();
        there
            .hub
            .await_answer(&mut there.inputs, finished)
            .await
            .unwrap();
        let arrived = AgentsFile::load(&there.hub.state.agents_file()).unwrap();

        assert!(starting.agents.is_empty());
        assert_eq!(arrived.agents.len(), 1);
    }

    /// The export read one file, and another copy of the session is newer.
    #[tokio::test]
    async fn the_file_that_was_sent_is_the_one_set_aside() {
        let temp = tempfile::tempdir().unwrap();
        let (mut here, mut there, agent) = two_machines(temp.path()).await;
        let projects = here.file().parent().unwrap().parent().unwrap().to_owned();
        let sent = projects.join("-elsewhere").join(format!("{SESSION}.jsonl"));
        std::fs::create_dir_all(sent.parent().unwrap()).unwrap();
        std::fs::rename(here.file(), &sent).unwrap();
        let Sides {
            export: from,
            import: to,
        } = arrived_whole(&mut here, &mut there, agent).await;
        std::fs::write(here.file(), "other\n").unwrap();
        there.ask(finish(to)).await.unwrap();

        here.ask(end(from, ExportOutcome::Arrived)).await.unwrap();

        assert!(!sent.exists());
        assert_eq!(std::fs::read_to_string(here.file()).unwrap(), "other\n");
    }

    /// An app that kept an id over a restart of the daemon must not end another app's transfer.
    #[test]
    fn the_ids_of_two_daemons_differ() {
        let first = Transfers::default().next_id();
        let others: Vec<TransferId> = (0..8).map(|_| Transfers::default().next_id()).collect();

        assert!(others.iter().any(|id| *id != first));
    }

    /// The app is gone, or lost its connection: it takes the agent back where it was.
    #[tokio::test]
    async fn an_agent_no_app_waits_for_does_not_stay() {
        let temp = tempfile::tempdir().unwrap();
        let (mut here, mut there, agent) = two_machines(temp.path()).await;
        let Sides { import: to, .. } = arrived_whole(&mut here, &mut there, agent).await;
        let (reply, finished) = oneshot::channel();
        there.hub.request(finish(to), reply);
        there.run_until(|hub| !hub.agents.is_empty()).await;

        drop(finished);
        there
            .run_until(|hub| hub.agents.values().all(|agent| agent.moving.is_none()))
            .await;

        assert!(there.only_agent().is_none());
        assert!(here.file().is_file());
    }

    /// The notes steer every agent of the project: the user chooses whether they come.
    #[tokio::test]
    async fn a_conversation_that_brings_notes_unasked_is_refused() {
        let temp = tempfile::tempdir().unwrap();
        let (mut here, mut there, agent) = two_machines(temp.path()).await;
        let (_, mut conversation) = export(&mut here, agent, TransferAction::Fork).await;
        conversation.files.push(TransferFile {
            part: TransferPart::Memory,
            name: "note.md".to_owned(),
            bytes: 4,
        });

        let unasked = import(&mut there, &conversation, TransferAction::Fork).await;
        let asked = there
            .ask(Request::SessionsImportStart(ImportStartParams {
                conversation,
                action: TransferAction::Fork,
                profile: ProfileId::DEFAULT,
                folder: there.work.clone(),
                memory: MemoryCopy::Copy,
            }))
            .await;

        assert_eq!(unasked.unwrap_err().code, ErrorCode::InvalidRequest);
        assert!(matches!(asked, Ok(ResponseBody::ImportStarted { .. })));
    }

    #[tokio::test]
    async fn a_profile_refuses_the_conversation_of_another_program() {
        let temp = tempfile::tempdir().unwrap();
        let (mut here, mut there, agent) = two_machines(temp.path()).await;
        let (_, mut conversation) = export(&mut here, agent, TransferAction::Fork).await;
        assert_eq!(conversation.harness, HarnessKind::ClaudeCode);
        conversation.harness = HarnessKind::Codex;

        let refused = import(&mut there, &conversation, TransferAction::Fork).await;

        assert_eq!(refused.unwrap_err().code, ErrorCode::InvalidRequest);
    }

    #[tokio::test]
    async fn data_that_is_not_base64_is_refused_as_such() {
        let temp = tempfile::tempdir().unwrap();
        let (mut here, mut there, agent) = two_machines(temp.path()).await;
        let (_, conversation) = export(&mut here, agent, TransferAction::Fork).await;
        let transfer = import(&mut there, &conversation, TransferAction::Fork)
            .await
            .unwrap();

        let refused = there
            .ask(Request::SessionsImportWrite(ImportWriteParams {
                transfer,
                file: 0,
                offset: 0,
                data: Base64::new("not base64!".to_owned()),
            }))
            .await
            .unwrap_err();

        assert_eq!(refused.code, ErrorCode::InvalidRequest);
        assert!(refused.message.contains("base64"), "{refused:?}");
    }
}

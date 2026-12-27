//! Terminals: shells on a PTY, run as the daemon's user, as the agents are.
//!
//! An agent's terminal runs in the agent's folder and closes with the agent. A terminal of the
//! machine belongs to none of the daemon's agents: it runs in a folder the client names, or the
//! home folder, until `terminal.close` or the daemon's stop. Its owner names an agent of another
//! daemon, which the daemon keeps for the listing and never reads.
//!
//! A shell starts in its folder, which a mount that never answers would hold, so it
//! starts in a task with a time limit, and the hub takes the terminal once the start comes back
//! as a [`HubInput`]. A shell that no terminal takes ends at once.
//!
//! Three threads serve each shell, since the PTY's reads, writes and wait block: one reads its
//! output, one writes what the user types, and one waits for it to end. The first and the last
//! report to the hub, which keeps the recent output and sends what comes to the clients that get
//! it (module `clients`).
//!
//! The user may share a terminal with its agent, which then reads the kept output as text
//! (`terminal.read_text`, module `terminal_text`), and may give its tab a name.
//!
//! Several clients may show one terminal. The one that leads it gives the PTY its size and answers
//! the shell's queries (module `terminal_viewers`).

use std::collections::{BTreeMap, VecDeque};
use std::hash::RandomState;
use std::io::{ErrorKind, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, mpsc as std_mpsc};
use std::time::Duration;

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
#[cfg(unix)]
use cockpit_protocol::ProcessId;
use cockpit_protocol::{
    AgentId, ErrorBody, ErrorCode, MAX_TEXT_LINES, MAX_WAIT_MS, MachineTerminalInfo,
    MachineTerminalOpenParams, Request, ResponseBody, SHARE_LABEL, ServerMessage, ShellChoice,
    TerminalChange, TerminalCursor, TerminalExit, TerminalId, TerminalInfo, TerminalInputParams,
    TerminalOpenParams, TerminalOwner, TerminalParams, TerminalReadParams, TerminalRenameParams,
    TerminalResizeParams, TerminalShareParams, TerminalSize, TerminalSizeAt, TerminalUpdate,
    TextRead,
};
use portable_pty::{Child, ChildKiller, CommandBuilder, MasterPty, PtySize, native_pty_system};
use tokio::sync::{Semaphore, mpsc, watch};
use tokio::time;

use crate::blocking::{self, Scope};
use crate::daemon_config::HOME_ENV;
use crate::hub::agents::{self, respond};
use crate::hub::clients::ClientId;
use crate::hub::input::{HubInput, Reply};
use crate::hub::shells::{self, Shell};
use crate::hub::state::{CLIENT_QUEUE, Hub};
use crate::hub::terminal_viewers::Viewers;
use crate::hub::{errors, start, terminal_text};
use crate::process::program::NESTED_SESSION_ENV;
#[cfg(windows)]
use crate::windows_path;

/// The output a terminal keeps for a client that shows it again: a few screens of a busy build.
const RECENT_BYTES: usize = 512 * 1024;

/// The most sizes a terminal keeps over its kept output. A pane resizes the PTY once it stops
/// moving, so the kept output rarely spans more.
const MAX_SIZES: usize = 256;

/// What one read of a shell's output takes at most.
const READ_BYTES: usize = 64 * 1024;

/// The most `terminal.read_text` renders at once, across the daemon. One takes 40 ms to 1.5 s of a
/// core for 512 KB, so agents that read in a loop would otherwise take every core.
const MAX_RENDERS: usize = 4;

/// How long a read that waits gathers output once some comes, so that a busy shell answers with
/// a second of lines rather than a few bytes.
const GATHER: Duration = Duration::from_secs(1);

/// The output a terminal keeps, as `terminal.attach` answers it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Screen {
    /// Where the kept output starts in everything the shell wrote.
    pub(super) offset: u64,
    /// The kept output, base64.
    pub(super) data: String,
    /// The sizes the PTY took over it, oldest first.
    pub(super) sizes: Vec<TerminalSizeAt>,
}

pub(super) struct Terminals {
    last: Option<TerminalId>,
    open: BTreeMap<TerminalId, Terminal>,
    /// The text renders that may run at once, each on a blocking thread of its own.
    renders: Arc<Semaphore>,
}

impl Default for Terminals {
    fn default() -> Self {
        Self {
            last: None,
            open: BTreeMap::new(),
            renders: Arc::new(Semaphore::new(MAX_RENDERS)),
        }
    }
}

/// Whom a terminal belongs to.
#[derive(Debug)]
pub(crate) enum TerminalKind {
    /// One of the daemon's agents: the shell runs in its folder and closes with it.
    Agent(AgentId),
    /// The machine: the shell runs in `folder` for `owner`, an agent of another daemon.
    Machine {
        folder: PathBuf,
        owner: TerminalOwner,
    },
}

impl TerminalKind {
    /// The agent that requests and updates name the terminal by: `None` for one of the machine's.
    fn agent(&self) -> Option<AgentId> {
        match self {
            Self::Agent(agent) => Some(*agent),
            Self::Machine { .. } => None,
        }
    }
}

struct Terminal {
    kind: TerminalKind,
    title: String,
    master: Box<dyn MasterPty + Send>,
    /// To the thread that writes to the shell.
    input: std_mpsc::Sender<Vec<u8>>,
    killer: Box<dyn ChildKiller + Send + Sync>,
    viewers: Viewers,
    /// The PTY's size.
    size: TerminalSize,
    /// The last output, at most [`RECENT_BYTES`].
    recent: VecDeque<u8>,
    /// How many bytes the shell wrote in all.
    written: u64,
    /// The sizes the PTY took over `recent`, oldest first, at most [`MAX_SIZES`]: the first is the
    /// size where `recent` starts, unless it was dropped among too many.
    sizes: VecDeque<TerminalSizeAt>,
    /// `Some` once the shell ended.
    exited: Option<TerminalExit>,
    /// Whether its agent may read it. Never set on one of the machine's.
    shared: bool,
    /// The name the user gave its tab.
    name: Option<String>,
    /// Drawn at random as it opens, for the cursors of `terminal.read_text`.
    instance: u32,
    /// What a read that waits for output watches.
    progress: watch::Sender<Progress>,
}

/// How far a terminal's shell got.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Progress {
    /// How many bytes the shell wrote in all.
    written: u64,
    ended: bool,
}

/// The kept output of a terminal, with where it starts in all the shell wrote and the sizes the
/// PTY took over it.
struct KeptOutput {
    start: u64,
    bytes: Vec<u8>,
    sizes: Vec<TerminalSizeAt>,
}

impl Terminal {
    fn info(&self, terminal: TerminalId) -> TerminalInfo {
        TerminalInfo {
            terminal,
            title: self.title.clone(),
            exited: self.exited,
            shared: self.shared,
            name: self.name.clone(),
        }
    }

    fn machine_info(&self, terminal: TerminalId) -> Option<MachineTerminalInfo> {
        let TerminalKind::Machine { folder, owner } = &self.kind else {
            return None;
        };
        Some(MachineTerminalInfo {
            info: self.info(terminal),
            folder: folder.clone(),
            owner: owner.clone(),
        })
    }

    fn kept(&self) -> KeptOutput {
        let (front, back) = self.recent.as_slices();
        let mut bytes = Vec::with_capacity(self.recent.len());
        bytes.extend_from_slice(front);
        bytes.extend_from_slice(back);
        KeptOutput {
            start: self.written - bytes.len() as u64,
            bytes,
            sizes: self.sizes.iter().copied().collect(),
        }
    }

    /// Gives the PTY the size of the client that leads the terminal, unless it has it.
    /// Returns whether its size changed.
    fn follow_lead(&mut self) -> Result<bool, String> {
        let Some(size) = self.viewers.size().map(taken) else {
            return Ok(false);
        };
        if size == self.size {
            return Ok(false);
        }
        self.master
            .resize(pty_size(size))
            .map_err(|error| format!("cannot resize the terminal: {error}"))?;
        self.note_size(size);
        Ok(true)
    }

    /// As [`Terminal::follow_lead`], where nobody waits for the outcome.
    fn follow_lead_quietly(&mut self) -> bool {
        self.follow_lead().unwrap_or_else(|error| {
            tracing::warn!("a client leads a terminal at another's size: {error}");
            false
        })
    }

    /// Says the PTY's size to the clients that show the terminal.
    fn resized(&self, terminal: TerminalId) -> TerminalUpdate {
        TerminalUpdate {
            agent: self.kind.agent(),
            terminal,
            change: TerminalChange::Resized {
                offset: self.written,
                size: self.size,
            },
        }
    }

    /// Notes that the PTY took `size` after the output so far. A size taken before any more
    /// output replaces the one before it.
    fn note_size(&mut self, size: TerminalSize) {
        let size = taken(size);
        self.size = size;
        if self
            .sizes
            .back()
            .is_some_and(|last| last.offset == self.written)
        {
            self.sizes.pop_back();
        }
        if self.sizes.back().map(|last| last.size) != Some(size) {
            self.sizes.push_back(TerminalSizeAt {
                offset: self.written,
                size,
            });
        }
        self.trim_sizes();
    }

    /// Drops the sizes that no kept output was written at: those before the one where `recent`
    /// starts, and the oldest past [`MAX_SIZES`].
    fn trim_sizes(&mut self) {
        let start = self.written - self.recent.len() as u64;
        while self.sizes.get(1).is_some_and(|next| next.offset <= start) {
            self.sizes.pop_front();
        }
        let excess = self.sizes.len().saturating_sub(MAX_SIZES);
        self.sizes.drain(..excess);
    }
}

/// A shell that runs on its PTY and waits for [`Terminals::add`]: the thread that waits for it
/// reports nothing before then. Dropping it ends the shell.
pub(crate) struct SpawnedShell {
    title: String,
    /// The PTY's size as the shell starts.
    size: TerminalSize,
    master: Box<dyn MasterPty + Send>,
    killer: Box<dyn ChildKiller + Send + Sync>,
    /// Tells the thread that waits for the shell that a terminal owns it. Dropped unsent, it
    /// makes the thread end the shell.
    owned: std_mpsc::Sender<()>,
}

impl Terminals {
    /// Takes the id of a terminal that opens. `None` when no id is left.
    pub(super) fn next_id(&mut self) -> Option<TerminalId> {
        let terminal = match self.last {
            Some(last) => last.next()?,
            None => TerminalId::new(1),
        };
        self.last = Some(terminal);
        Some(terminal)
    }

    /// Makes `shell`, started as `terminal`, a terminal of `kind` that `opener` shows, and starts
    /// the threads that read and write it. Returns its title.
    pub(super) fn add(
        &mut self,
        opener: Option<ClientId>,
        kind: TerminalKind,
        terminal: TerminalId,
        shell: SpawnedShell,
        inputs: &mpsc::Sender<HubInput>,
    ) -> Result<String, String> {
        let SpawnedShell {
            title,
            size,
            master,
            killer,
            owned,
        } = shell;
        let reader = master
            .try_clone_reader()
            .map_err(|error| format!("cannot read the terminal: {error}"))?;
        let writer = master
            .take_writer()
            .map_err(|error| format!("cannot write to the terminal: {error}"))?;
        let (input, typed) = std_mpsc::channel();
        spawn_thread(
            "terminal-read",
            read_output(terminal, reader, inputs.clone()),
        )?;
        spawn_thread("terminal-write", write_input(writer, typed))?;
        // The thread that waits for the shell is gone only if it panicked.
        let _ = owned.send(());
        self.open.insert(
            terminal,
            Terminal {
                kind,
                title: title.clone(),
                master,
                input,
                killer,
                viewers: opener
                    .map_or_else(Viewers::default, |client| Viewers::opened_by(client, size)),
                size: taken(size),
                recent: VecDeque::new(),
                written: 0,
                sizes: VecDeque::from([TerminalSizeAt {
                    offset: 0,
                    size: taken(size),
                }]),
                exited: None,
                shared: false,
                name: None,
                instance: random_instance(terminal),
                progress: watch::Sender::new(Progress {
                    written: 0,
                    ended: false,
                }),
            },
        );
        Ok(title)
    }

    /// The agent's terminals, oldest first.
    pub(super) fn list(&self, agent: AgentId) -> Vec<TerminalInfo> {
        self.open
            .iter()
            .filter(|(_, open)| open.kind.agent() == Some(agent))
            .map(|(terminal, open)| open.info(*terminal))
            .collect()
    }

    /// The machine's terminals, oldest first.
    pub(super) fn list_machine(&self) -> Vec<MachineTerminalInfo> {
        self.open
            .iter()
            .filter_map(|(terminal, open)| open.machine_info(*terminal))
            .collect()
    }

    /// The agent's terminals that it may read, oldest first.
    pub(super) fn list_shared(&self, agent: AgentId) -> Vec<TerminalInfo> {
        self.open
            .iter()
            .filter(|(_, open)| open.kind.agent() == Some(agent) && open.shared)
            .map(|(terminal, open)| open.info(*terminal))
            .collect()
    }

    /// Sets whether the agent may read the terminal. Returns whether that changed.
    pub(super) fn share(
        &mut self,
        agent: AgentId,
        terminal: TerminalId,
        shared: bool,
    ) -> Result<bool, String> {
        let open = self.named(Some(agent), terminal)?;
        let changed = open.shared != shared;
        open.shared = shared;
        Ok(changed)
    }

    /// Names the terminal's tab, or drops its name. Returns whether that changed.
    pub(super) fn rename(
        &mut self,
        agent: Option<AgentId>,
        terminal: TerminalId,
        name: Option<String>,
    ) -> Result<bool, String> {
        let open = self.named(agent, terminal)?;
        let changed = open.name != name;
        open.name = name;
        Ok(changed)
    }

    /// A terminal the agent may read.
    /// The messages speak to the agent, which reads them as its tool's answer. Another agent's
    /// terminal, or one of the machine's, reads as one not shared.
    fn shared(&self, agent: AgentId, terminal: TerminalId) -> Result<&Terminal, ErrorBody> {
        let open = self
            .open
            .get(&terminal)
            .ok_or_else(|| not_found(format!("There is no terminal {}.", terminal.get())))?;
        if open.kind.agent() != Some(agent) || !open.shared {
            return Err(errors::invalid(format!(
                "Terminal {} is not shared with you: the user can share it from its tab's menu, with \"{SHARE_LABEL}\".",
                terminal.get()
            )));
        }
        Ok(open)
    }

    /// The terminal, when `agent` names it: one of that agent's, or one of the machine's for
    /// `None`.
    fn named(
        &mut self,
        agent: Option<AgentId>,
        terminal: TerminalId,
    ) -> Result<&mut Terminal, String> {
        self.open
            .get_mut(&terminal)
            .filter(|open| open.kind.agent() == agent)
            .ok_or_else(|| "This terminal is closed.".to_owned())
    }

    /// The user typed on `client`, which leads from now on. Returns the update of a size that
    /// changed.
    pub(super) fn typed_on(
        &mut self,
        client: ClientId,
        agent: Option<AgentId>,
        terminal: TerminalId,
    ) -> Option<TerminalUpdate> {
        let open = self.named(agent, terminal).ok()?;
        open.viewers.typed(client, open.size);
        open.follow_lead_quietly().then(|| open.resized(terminal))
    }

    /// Writes to the shell what the user typed, or what `client`'s terminal answered, when it
    /// leads.
    pub(super) fn input(
        &mut self,
        client: ClientId,
        params: TerminalInputParams,
    ) -> Result<(), String> {
        let TerminalInputParams {
            agent,
            terminal,
            data,
            answer,
        } = params;
        let open = self.named(agent, terminal)?;
        if data.is_empty() || (answer && !open.viewers.takes_answers_of(client)) {
            return Ok(());
        }
        open.input
            .send(data.into_bytes())
            .map_err(|_| "The terminal's shell ended.".to_owned())
    }

    /// Notes the size of `client`'s screen, which the PTY takes when the client leads. Returns the
    /// update that says the PTY's size, changed or not: the client then knows whether it has its
    /// own.
    pub(super) fn resize(
        &mut self,
        client: ClientId,
        params: TerminalResizeParams,
    ) -> Result<TerminalUpdate, String> {
        let open = self.named(params.agent, params.terminal)?;
        open.viewers.resize(client, params.size);
        open.follow_lead()?;
        Ok(open.resized(params.terminal))
    }

    /// `client` shows the terminal. Until it gives a size, its screen has the PTY's: it gives its
    /// own when the kept output shows another. Returns the update of a size that changed, as the
    /// two below do.
    pub(super) fn attached(
        &mut self,
        client: ClientId,
        terminal: TerminalId,
    ) -> Option<TerminalUpdate> {
        let open = self.open.get_mut(&terminal)?;
        open.viewers.show(client, open.size);
        open.follow_lead_quietly().then(|| open.resized(terminal))
    }

    /// `client` shows the terminal no more.
    pub(super) fn detached(
        &mut self,
        client: ClientId,
        terminal: TerminalId,
    ) -> Option<TerminalUpdate> {
        let open = self.open.get_mut(&terminal)?;
        open.viewers.leave(client);
        open.follow_lead_quietly().then(|| open.resized(terminal))
    }

    /// `client` shows no terminal any more.
    pub(super) fn client_left(&mut self, client: ClientId) -> Vec<TerminalUpdate> {
        let terminals: Vec<TerminalId> = self.open.keys().copied().collect();
        terminals
            .into_iter()
            .filter_map(|terminal| self.detached(client, terminal))
            .collect()
    }

    /// The output kept, base64, where it starts in everything the shell wrote, and the sizes the
    /// PTY took over it.
    pub(super) fn screen(
        &mut self,
        agent: Option<AgentId>,
        terminal: TerminalId,
    ) -> Result<Screen, String> {
        let KeptOutput {
            start,
            bytes,
            sizes,
        } = self.named(agent, terminal)?.kept();
        Ok(Screen {
            offset: start,
            data: STANDARD.encode(bytes),
            sizes,
        })
    }

    /// Ends the shell and forgets the terminal.
    pub(super) fn close(
        &mut self,
        agent: Option<AgentId>,
        terminal: TerminalId,
    ) -> Result<(), String> {
        self.named(agent, terminal)?;
        if let Some(mut open) = self.open.remove(&terminal) {
            end(&mut open);
        }
        Ok(())
    }

    /// Closes every terminal of an agent, as when it is removed. Returns the closed ones.
    pub(super) fn close_agent(&mut self, agent: AgentId) -> Vec<TerminalId> {
        let closed: Vec<TerminalId> = self
            .open
            .iter()
            .filter(|(_, open)| open.kind.agent() == Some(agent))
            .map(|(terminal, _)| *terminal)
            .collect();
        for terminal in &closed {
            if let Some(mut open) = self.open.remove(terminal) {
                end(&mut open);
            }
        }
        closed
    }

    /// Keeps output the shell wrote, and returns the update every client gets.
    pub(super) fn output(&mut self, terminal: TerminalId, data: &[u8]) -> Option<TerminalUpdate> {
        let open = self.open.get_mut(&terminal)?;
        let offset = open.written;
        open.written += data.len() as u64;
        open.recent.extend(data);
        let excess = open.recent.len().saturating_sub(RECENT_BYTES);
        open.recent.drain(..excess);
        open.trim_sizes();
        let written = open.written;
        open.progress
            .send_modify(|progress| progress.written = written);
        Some(TerminalUpdate {
            agent: open.kind.agent(),
            terminal,
            change: TerminalChange::Output {
                offset,
                data: STANDARD.encode(data),
            },
        })
    }

    /// Marks the shell ended, and returns the update every client gets.
    pub(super) fn exited(
        &mut self,
        terminal: TerminalId,
        code: Option<i32>,
    ) -> Option<TerminalUpdate> {
        let open = self.open.get_mut(&terminal)?;
        open.exited = Some(TerminalExit { code });
        open.progress.send_modify(|progress| progress.ended = true);
        Some(TerminalUpdate {
            agent: open.kind.agent(),
            terminal,
            change: TerminalChange::Exited { code },
        })
    }
}

impl Drop for Terminals {
    fn drop(&mut self) {
        for open in self.open.values_mut() {
            end(open);
        }
    }
}

fn end(open: &mut Terminal) {
    if open.exited.is_none()
        && let Err(error) = open.killer.kill()
    {
        tracing::warn!(%error, "cannot end a terminal's shell");
    }
}

/// The size a PTY takes when asked for `size`: at least one row and one column.
fn taken(size: TerminalSize) -> TerminalSize {
    TerminalSize {
        cols: size.cols.max(1),
        rows: size.rows.max(1),
    }
}

fn pty_size(size: TerminalSize) -> PtySize {
    let TerminalSize { cols, rows } = taken(size);
    PtySize {
        rows,
        cols,
        pixel_width: 0,
        pixel_height: 0,
    }
}

fn spawn_thread(name: &str, run: impl FnOnce() + Send + 'static) -> Result<(), String> {
    std::thread::Builder::new()
        .name(name.to_owned())
        .spawn(run)
        .map(drop)
        .map_err(|error| format!("cannot start a thread for the terminal: {error}"))
}

/// Starts the shell whose program is `program`, or the default one, in `folder` on a PTY of
/// `size`, as terminal `terminal`. It waits until the shell runs in the folder, so a folder on a
/// stuck mount holds it.
fn spawn_shell(
    terminal: TerminalId,
    folder: &Path,
    size: TerminalSize,
    program: Option<&Path>,
    inputs: mpsc::Sender<HubInput>,
) -> Result<SpawnedShell, String> {
    let shell = shells::pick(shells::find(), program)?;
    spawn(&shell, terminal, folder, size, inputs)
}

/// The daemon's user's home folder, where a terminal of the machine starts when the client names
/// no folder. `None` when it is unset or relative.
pub(crate) fn home_folder() -> Option<PathBuf> {
    std::env::var_os(HOME_ENV)
        .map(PathBuf::from)
        .filter(|home| home.is_absolute())
}

/// Refuses a folder the client named that is not an existing folder.
fn check_folder(folder: &Path) -> Result<(), ErrorBody> {
    match std::fs::metadata(folder) {
        Ok(metadata) if metadata.is_dir() => Ok(()),
        Ok(_) => Err(errors::invalid(format!(
            "{} is not a folder",
            folder.display()
        ))),
        Err(error) if error.kind() == ErrorKind::NotFound => Err(not_found(format!(
            "the folder {} does not exist",
            folder.display()
        ))),
        Err(error) => Err(not_found(format!(
            "cannot open the folder {}: {error}",
            folder.display()
        ))),
    }
}

/// Starts `shell` in `folder` on a PTY of `size`, with the thread that waits for it.
fn spawn(
    shell: &Shell,
    terminal: TerminalId,
    folder: &Path,
    size: TerminalSize,
    inputs: mpsc::Sender<HubInput>,
) -> Result<SpawnedShell, String> {
    let pair = native_pty_system()
        .openpty(pty_size(size))
        .map_err(|error| format!("cannot open a terminal: {error}"))?;
    let program = &shell.program;
    let mut command = CommandBuilder::new(program);
    command.args(shell.args);
    command.cwd(folder);
    command.env("TERM", "xterm-256color");
    command.env("COLORTERM", "truecolor");
    // As login(1) does: what the terminal starts, as tmux or vim's `:sh`, runs the same shell.
    #[cfg(unix)]
    command.env(shells::USER_SHELL_ENV, program);
    // The shell is the user's, not one Claude Code runs.
    command.env_remove(NESTED_SESSION_ENV);
    let child = pair
        .slave
        .spawn_command(command)
        .map_err(|error| format!("cannot start {}: {error}", program.display()))?;
    drop(pair.slave);
    let mut killer = child.clone_killer();
    let (owned, owner) = std_mpsc::channel();
    let waiting = spawn_thread(
        "terminal-wait",
        wait_for_shell(terminal, child, owner, inputs),
    );
    if let Err(error) = waiting {
        // The thread's work held the shell, and never runs.
        if let Err(kill) = killer.kill() {
            tracing::warn!(error = %kill, "cannot end a terminal's shell");
        }
        return Err(error);
    }
    Ok(SpawnedShell {
        title: shell.title().to_owned(),
        size,
        master: pair.master,
        killer,
        owned,
    })
}

/// Waits for the shell to end and tells the hub, once a terminal owns the shell. When none does,
/// it ends the shell and reaps it.
fn wait_for_shell(
    terminal: TerminalId,
    mut child: Box<dyn Child + Send + Sync>,
    owner: std_mpsc::Receiver<()>,
    inputs: mpsc::Sender<HubInput>,
) -> impl FnOnce() + Send + 'static {
    move || {
        if owner.recv().is_err() {
            // On Unix, the kill sends SIGHUP, waits a moment for the shell to end, then sends
            // SIGKILL.
            if let Err(error) = child.kill() {
                tracing::warn!(%error, "cannot end a shell that no terminal took");
            }
            let _ = child.wait();
            return;
        }
        let code = child
            .wait()
            .ok()
            .filter(|status| status.signal().is_none())
            .and_then(|status| i32::try_from(status.exit_code()).ok());
        // The hub may have stopped meanwhile.
        let _ = inputs.blocking_send(HubInput::TerminalExited { terminal, code });
    }
}

/// Reads the shell's output until the PTY closes, and hands each read to the hub.
fn read_output(
    terminal: TerminalId,
    mut reader: Box<dyn Read + Send>,
    inputs: mpsc::Sender<HubInput>,
) -> impl FnOnce() + Send + 'static {
    move || {
        let mut buffer = vec![0; READ_BYTES];
        loop {
            let data = match reader.read(&mut buffer) {
                Ok(0) | Err(_) => return,
                Ok(read) => buffer.get(..read).unwrap_or_default().to_vec(),
            };
            if inputs
                .blocking_send(HubInput::TerminalOutput { terminal, data })
                .is_err()
            {
                return;
            }
        }
    }
}

/// Writes what the user types until the terminal is closed.
fn write_input(
    mut writer: Box<dyn Write + Send>,
    typed: std_mpsc::Receiver<Vec<u8>>,
) -> impl FnOnce() + Send + 'static {
    move || {
        for data in typed {
            if writer
                .write_all(&data)
                .and_then(|()| writer.flush())
                .is_err()
            {
                return;
            }
        }
    }
}

impl Hub {
    /// Starts the shell asked for, or the default one, in the agent's folder.
    pub(super) fn open_terminal(
        &mut self,
        client: ClientId,
        params: TerminalOpenParams,
        reply: Reply,
    ) {
        let TerminalOpenParams { agent, size, shell } = params;
        let folder = match self.agent(agent) {
            Ok(found) => found.record.folder.clone(),
            Err(error) => return respond(reply, Err(error)),
        };
        let kind = TerminalKind::Agent(agent);
        self.start_shell(client, kind, folder, size, shell, reply);
    }

    /// Starts the shell asked for, or the default one, in the folder the client names, or in the
    /// home folder.
    pub(super) fn open_machine_terminal(
        &mut self,
        client: ClientId,
        params: MachineTerminalOpenParams,
        reply: Reply,
    ) {
        let MachineTerminalOpenParams {
            owner,
            folder,
            size,
            shell,
        } = params;
        let Some(folder) = folder.or_else(|| self.home.clone()) else {
            let error = errors::invalid(
                "the daemon's user has no home folder: name the folder to start in".to_owned(),
            );
            return respond(reply, Err(error));
        };
        if !folder.is_absolute() {
            let error = errors::invalid(format!("the folder {} is not absolute", folder.display()));
            return respond(reply, Err(error));
        }
        // As for `folders.list`: a device path, or a name such as `NUL`, is no folder, and its
        // text alone says so, before anything opens it.
        #[cfg(windows)]
        {
            let plain = folder.to_str().is_some_and(|text| {
                windows_path::may_open(text, [text]) && !windows_path::names_a_device(text)
            });
            if !plain {
                let error = errors::invalid(format!("{} is not a folder", folder.display()));
                return respond(reply, Err(error));
            }
        }
        let kind = TerminalKind::Machine {
            folder: folder.clone(),
            owner,
        };
        self.start_shell(client, kind, folder, size, shell, reply);
    }

    /// Starts the shell in `folder` in a task, with the time limit of an agent's start. The hub
    /// takes the terminal and answers in [`Hub::terminal_spawned`].
    fn start_shell(
        &mut self,
        client: ClientId,
        kind: TerminalKind,
        folder: PathBuf,
        size: TerminalSize,
        shell: Option<PathBuf>,
        reply: Reply,
    ) {
        let Some(terminal) = self.terminals.next_id() else {
            return respond(reply, Err(unsupported("no terminal id left".to_owned())));
        };
        // An agent's start already checks the agent's folder.
        let named_folder = matches!(kind, TerminalKind::Machine { .. });
        let inputs = self.inputs.clone();
        tokio::spawn(async move {
            let (shell_folder, exits) = (folder.clone(), inputs.clone());
            let deadline = time::Instant::now() + start::FOLDER_TIME;
            // A shell that starts past the limit drops with no terminal, which ends it.
            let spawned = blocking::run(deadline, Scope::Folder(&folder), move || {
                if named_folder {
                    check_folder(&shell_folder)?;
                }
                spawn_shell(terminal, &shell_folder, size, shell.as_deref(), exits)
                    .map_err(unsupported)
            })
            .await;
            let spawned = spawned.unwrap_or_else(|error| Err(start::not_answered(&folder, &error)));
            let input = HubInput::TerminalSpawned {
                client,
                kind,
                terminal,
                spawned,
                reply,
            };
            if let Err(unsent) = inputs.send(input).await
                && let HubInput::TerminalSpawned { reply, .. } = unsent.0
            {
                respond(reply, Err(errors::stopping()));
            }
        });
    }

    /// A task started a terminal's shell, or could not.
    pub(super) fn terminal_spawned(
        &mut self,
        client: ClientId,
        kind: TerminalKind,
        terminal: TerminalId,
        spawned: Result<SpawnedShell, ErrorBody>,
        reply: Reply,
    ) {
        let opened = spawned.and_then(|shell| self.add_terminal(client, kind, terminal, shell));
        respond(reply, opened);
    }

    fn add_terminal(
        &mut self,
        client: ClientId,
        kind: TerminalKind,
        terminal: TerminalId,
        shell: SpawnedShell,
    ) -> Result<ResponseBody, ErrorBody> {
        // An agent closed meanwhile drops the shell, which ends it.
        if let TerminalKind::Agent(agent) = &kind {
            self.agent(*agent)?;
        }
        let agent = kind.agent();
        // A client that left meanwhile would lead the terminal for good.
        let opener = Some(client).filter(|client| self.clients.is_connected(*client));
        let title = self
            .terminals
            .add(opener, kind, terminal, shell, &self.inputs)
            .map_err(unsupported)?;
        self.send_terminal(TerminalUpdate {
            agent,
            terminal,
            change: TerminalChange::Opened { title },
        });
        Ok(ResponseBody::TerminalOpened { terminal })
    }

    /// Lists the agent's terminals and the shells a terminal can run.
    pub(super) fn list_terminals(&self, agent: AgentId, reply: Reply) {
        if let Err(error) = self.agent(agent) {
            return respond(reply, Err(error));
        }
        self.find_shells(Some(agent), reply);
    }

    /// Lists the machine's terminals, the shells a terminal can run, and the home folder.
    pub(super) fn list_machine_terminals(&self, reply: Reply) {
        self.find_shells(None, reply);
    }

    /// Finds the shells for the listing of `agent`'s terminals, or of the machine's for `None`.
    /// A task finds them, since it reads files, and the hub answers in [`Hub::shells_found`],
    /// with the terminals open then.
    fn find_shells(&self, agent: Option<AgentId>, reply: Reply) {
        let inputs = self.inputs.clone();
        tokio::spawn(async move {
            let deadline = time::Instant::now() + start::FOLDER_TIME;
            let found = blocking::run(deadline, Scope::Shells, shells::find).await;
            // Without the shells, the app still shows the terminals, with no menu.
            let shells = found.unwrap_or_else(|error| {
                tracing::warn!(%error, "cannot find the shells a terminal can run");
                Vec::new()
            });
            let shells: Vec<ShellChoice> = shells.into_iter().map(Shell::into_choice).collect();
            let input = HubInput::ShellsFound {
                agent,
                shells,
                reply,
            };
            if let Err(unsent) = inputs.send(input).await
                && let HubInput::ShellsFound { reply, .. } = unsent.0
            {
                respond(reply, Err(errors::stopping()));
            }
        });
    }

    /// A task found the shells that `agent.terminals` lists, or `machine.terminals` for `None`.
    pub(super) fn shells_found(
        &self,
        agent: Option<AgentId>,
        shells: Vec<ShellChoice>,
        reply: Reply,
    ) {
        let listed = match agent {
            Some(agent) => self.agent(agent).map(|_| ResponseBody::Terminals {
                terminals: self.terminals.list(agent),
                shells,
            }),
            None => Ok(ResponseBody::MachineTerminals {
                terminals: self.terminals.list_machine(),
                shells,
                home: self.home.clone(),
            }),
        };
        respond(reply, listed);
    }

    /// Answers the kept output, and sends the client what the shell writes after it. The hub does
    /// both before it takes any more output, so that none falls between them.
    pub(super) fn attach_terminal(
        &mut self,
        client: ClientId,
        params: TerminalParams,
    ) -> Result<ResponseBody, ErrorBody> {
        let Screen {
            offset,
            data,
            sizes,
        } = self
            .terminals
            .screen(params.agent, params.terminal)
            .map_err(not_found)?;
        let resized = self.terminals.attached(client, params.terminal);
        self.clients.attach(client, params.terminal);
        self.send_resized(resized);
        Ok(ResponseBody::TerminalScreen {
            offset,
            data,
            sizes,
            tells_sizes: true,
        })
    }

    /// Stops what [`Hub::attach_terminal`] started. A screen may close because its terminal did,
    /// so a closed terminal is no error.
    pub(super) fn detach_terminal(
        &mut self,
        client: ClientId,
        params: TerminalParams,
    ) -> ResponseBody {
        let resized = self.terminals.detached(client, params.terminal);
        self.clients.detach(client, params.terminal);
        self.send_resized(resized);
        ResponseBody::Done
    }

    pub(super) fn type_in_terminal(
        &mut self,
        client: ClientId,
        params: TerminalInputParams,
    ) -> Result<ResponseBody, ErrorBody> {
        if !params.answer {
            let resized = self
                .terminals
                .typed_on(client, params.agent, params.terminal);
            self.send_resized(resized);
        }
        self.terminals.input(client, params).map_err(not_found)?;
        Ok(ResponseBody::Done)
    }

    pub(super) fn resize_terminal(
        &mut self,
        client: ClientId,
        params: TerminalResizeParams,
    ) -> Result<ResponseBody, ErrorBody> {
        let size = self.terminals.resize(client, params).map_err(not_found)?;
        self.send_terminal(size);
        Ok(ResponseBody::Done)
    }

    pub(super) fn close_terminal(
        &mut self,
        params: TerminalParams,
    ) -> Result<ResponseBody, ErrorBody> {
        self.terminals
            .close(params.agent, params.terminal)
            .map_err(not_found)?;
        self.send_terminal(TerminalUpdate {
            agent: params.agent,
            terminal: params.terminal,
            change: TerminalChange::Closed,
        });
        Ok(ResponseBody::Done)
    }

    /// Lets the agent read a terminal, or stops it, and tells every client when that changed.
    pub(super) fn share_terminal(
        &mut self,
        params: TerminalShareParams,
    ) -> Result<ResponseBody, ErrorBody> {
        let TerminalShareParams {
            agent,
            terminal,
            shared,
        } = params;
        if self
            .terminals
            .share(agent, terminal, shared)
            .map_err(not_found)?
        {
            self.send_terminal(TerminalUpdate {
                agent: Some(agent),
                terminal,
                change: TerminalChange::Shared { shared },
            });
        }
        Ok(ResponseBody::Done)
    }

    /// Names a terminal's tab, or drops the name, and tells every client when that changed. A
    /// name of only blanks drops it.
    pub(super) fn rename_terminal(
        &mut self,
        params: TerminalRenameParams,
    ) -> Result<ResponseBody, ErrorBody> {
        let TerminalRenameParams {
            agent,
            terminal,
            name,
        } = params;
        let name = name
            .filter(|name| !name.trim().is_empty())
            .map(|name| agents::client_title(&name))
            .transpose()?;
        if self
            .terminals
            .rename(agent, terminal, name.clone())
            .map_err(not_found)?
        {
            self.send_terminal(TerminalUpdate {
                agent,
                terminal,
                change: TerminalChange::Renamed { name },
            });
        }
        Ok(ResponseBody::Done)
    }

    /// The agent whose running `claude` is `process`.
    #[cfg(unix)]
    pub(super) fn agent_of_process(&self, process: ProcessId) -> Option<AgentId> {
        self.agents
            .iter()
            .find(|(_, agent)| {
                agent.process.as_ref().and_then(|handle| handle.pid()) == Some(process)
            })
            .map(|(id, _)| *id)
    }

    pub(super) fn list_shared_terminals(&self, agent: AgentId) -> Result<ResponseBody, ErrorBody> {
        self.agent(agent)?;
        Ok(ResponseBody::SharedTerminals {
            terminals: self.terminals.list_shared(agent),
        })
    }

    /// Answers the last lines of a shared terminal, or those that changed after a cursor. Parsing
    /// 512 KB of output takes up to seconds, so it runs on a blocking thread and answers from
    /// there. At most [`MAX_RENDERS`] run at once, and the others wait for one to end.
    ///
    /// A read that waits for output does so in a task, then comes back to the hub without the
    /// wait, so that it reads the output, and checks the share, as they are by then.
    pub(super) fn read_terminal_text(&self, params: TerminalReadParams, mut reply: Reply) {
        let open = match self.terminals.shared(params.agent, params.terminal) {
            Ok(open) => open,
            Err(error) => return respond(reply, Err(error)),
        };
        let cursor = TerminalCursor {
            instance: open.instance,
            offset: open.written,
        };
        if let Some(wait_ms) = params.wait_ms.filter(|&wait_ms| wait_ms > 0) {
            let since = params.since.unwrap_or(cursor);
            let read = TerminalReadParams {
                since: Some(since),
                wait_ms: None,
                ..params
            };
            // Any other cursor is lost, and the read says so at once.
            let waits = since.instance == cursor.instance && since.offset <= cursor.offset;
            let limit = Duration::from_millis(u64::from(wait_ms.min(MAX_WAIT_MS)));
            let progress = open.progress.subscribe();
            let inputs = self.inputs.clone();
            tokio::spawn(async move {
                if waits && !wait_for_output(progress, since.offset, limit, &mut reply).await {
                    return;
                }
                let request = Request::TerminalReadText(read);
                // The hub is gone only when the daemon stops.
                let _ = inputs.send(HubInput::Request { request, reply }).await;
            });
            return;
        }
        let kept = open.kept();
        let exited = open.exited;
        let since = params.since.filter(|since| {
            since.instance == cursor.instance
                && (kept.start..=cursor.offset).contains(&since.offset)
        });
        let lost = params.since.is_some() && since.is_none();
        let wanted = usize::try_from(params.lines.min(MAX_TEXT_LINES)).unwrap_or(usize::MAX);
        let renders = Arc::clone(&self.terminals.renders);
        tokio::spawn(async move {
            let Ok(permit) = renders.acquire_owned().await else {
                let error =
                    ErrorBody::new(ErrorCode::Internal, "the daemon is stopping".to_owned());
                return respond(reply, Err(error));
            };
            // A client that left while its read waited, as a closed MCP server, gets no render.
            if reply.is_closed() {
                return;
            }
            tokio::task::spawn_blocking(move || {
                let (read, mut lines) = match since {
                    Some(since) => {
                        let changed = if since.offset < cursor.offset {
                            terminal_text::changed_lines(
                                &kept.bytes,
                                kept.start,
                                &kept.sizes,
                                since.offset,
                            )
                        } else {
                            None
                        };
                        let read = TextRead::Since {
                            since,
                            changed: changed.is_some(),
                        };
                        (read, changed.unwrap_or_default())
                    }
                    None => {
                        let read = if lost {
                            TextRead::SinceLost
                        } else {
                            TextRead::Last
                        };
                        (
                            read,
                            terminal_text::lines(&kept.bytes, kept.start, &kept.sizes),
                        )
                    }
                };
                drop(permit);
                let total_lines = u32::try_from(lines.len()).unwrap_or(u32::MAX);
                lines.drain(..lines.len().saturating_sub(wanted));
                respond(
                    reply,
                    Ok(ResponseBody::TerminalText {
                        lines,
                        total_lines,
                        read,
                        cursor,
                        exited,
                    }),
                );
            });
        });
    }

    /// Closes an agent's terminals as it leaves.
    pub(super) fn close_agent_terminals(&mut self, agent: AgentId) {
        for terminal in self.terminals.close_agent(agent) {
            self.send_terminal(TerminalUpdate {
                agent: Some(agent),
                terminal,
                change: TerminalChange::Closed,
            });
        }
    }

    pub(super) fn terminal_output(&mut self, terminal: TerminalId, data: &[u8]) {
        if let Some(update) = self.terminals.output(terminal, data) {
            self.send_terminal(update);
        }
    }

    pub(super) fn terminal_exited(&mut self, terminal: TerminalId, code: Option<i32>) {
        if let Some(update) = self.terminals.exited(terminal, code) {
            self.send_terminal(update);
        }
    }

    /// Sends a terminal update to every client, and output and sizes to those that get the
    /// terminal's output. Unlike an event, it has no number and no log, and a client whose queue
    /// is full misses it rather than being dropped: it asks `terminal.attach` for the output it
    /// missed. Output also skips a client whose queue is half full, since an event that finds the
    /// queue full drops the client.
    fn send_terminal(&mut self, update: TerminalUpdate) {
        let spare = match update.change {
            TerminalChange::Output { .. } => CLIENT_QUEUE / 2,
            TerminalChange::Opened { .. }
            | TerminalChange::Resized { .. }
            | TerminalChange::Exited { .. }
            | TerminalChange::Shared { .. }
            | TerminalChange::Renamed { .. }
            | TerminalChange::Closed => 0,
        };
        self.clients
            .send_unnumbered(&ServerMessage::Terminal(update), spare);
    }

    /// Sends the sizes that changed to the clients that show their terminals.
    pub(super) fn send_resized(&mut self, resized: impl IntoIterator<Item = TerminalUpdate>) {
        for update in resized {
            self.send_terminal(update);
        }
    }
}

/// Waits until the shell writes past byte `since` or ends, for at most `limit`, then for
/// [`GATHER`] more when that came during the wait. Returns false when the client left.
async fn wait_for_output(
    mut progress: watch::Receiver<Progress>,
    since: u64,
    limit: Duration,
    reply: &mut Reply,
) -> bool {
    let moved = move |progress: &Progress| progress.written > since || progress.ended;
    let wait = async {
        if moved(&progress.borrow()) {
            return;
        }
        // An error is a closed terminal, which the read then reports. `wait_for` returns a guard
        // that blocks the hub's writes, so the guard is dropped before the sleep.
        let came = matches!(
            time::timeout(limit, progress.wait_for(moved)).await,
            Ok(Ok(_))
        );
        if came {
            // The shell's last output can reach the hub after its exit.
            time::sleep(GATHER).await;
        }
    };
    tokio::select! {
        () = wait => true,
        () = reply.closed() => false,
    }
}

/// A random number for a terminal's cursors. Each `RandomState` has keys of its own, which the
/// standard library seeds from the system's randomness.
fn random_instance(terminal: TerminalId) -> u32 {
    use std::hash::BuildHasher;

    u32::try_from(RandomState::new().hash_one(terminal.get()) >> 32).unwrap_or_default()
}

fn not_found(message: String) -> ErrorBody {
    ErrorBody::new(ErrorCode::NotFound, message)
}

fn unsupported(message: String) -> ErrorBody {
    ErrorBody::new(ErrorCode::Unsupported, message)
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;
    #[cfg(target_os = "linux")]
    use std::time::Duration;

    use cockpit_protocol::{
        AgentParams, DaemonId, Frame, HarnessKind, MAX_TITLE_CHARS, Mark, Position, ProfileId,
        Request, Timestamp,
    };

    use crate::store::{AgentRecord, AgentsFile, ResumeAs, StateDir};
    #[cfg(target_os = "linux")]
    use crate::test_script;

    use super::*;
    use crate::hub::clients::OutputOf;

    /// A hub with one exited agent, 1, in `<temp>/app`, and the inputs its tasks send it.
    fn hub_with_agent(temp: &Path) -> (Hub, mpsc::Receiver<HubInput>, AgentId) {
        let state_dir = temp.join("state");
        let folder = temp.join("app");
        std::fs::create_dir_all(&folder).unwrap();
        let agent = AgentId::new(1);
        let state = StateDir::create(&state_dir).unwrap();
        AgentsFile {
            next_agent: AgentId::new(2),
            replay_floor: None,
            agents: vec![AgentRecord {
                id: agent,
                title: "Fix the cart".to_owned(),
                folder,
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
            }],
        }
        .save(&state.agents_file())
        .unwrap();
        let (hub, inputs) = Hub::for_tests_with_inputs(&state_dir);
        (hub, inputs, agent)
    }

    fn open_request(agent: AgentId) -> Request {
        Request::AgentTerminalOpen(TerminalOpenParams {
            agent,
            size: TerminalSize { cols: 80, rows: 24 },
            shell: None,
        })
    }

    /// The shell starts off the hub: the terminal is listed, and the request answered, once the
    /// start comes back.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_terminal_opens_once_its_shell_runs() {
        use tokio::sync::oneshot;

        let temp = tempfile::tempdir().unwrap();
        let (mut hub, mut inputs, agent) = hub_with_agent(temp.path());
        let (client, mut frames) = mpsc::channel(16);
        hub.clients.push(client);
        let (reply, mut answered) = oneshot::channel();

        hub.client_request(ClientId::for_test(0), open_request(agent), reply);
        let at_once = answered.try_recv().is_ok();
        let listed_at_once = hub.terminals.list(agent).len();
        let opened = hub.await_answer(&mut inputs, answered).await;

        assert!(!at_once, "the shell starts off the hub");
        assert_eq!(listed_at_once, 0);
        let Ok(ResponseBody::TerminalOpened { terminal }) = opened else {
            panic!("expected a terminal, got {opened:?}");
        };
        let listed: Vec<TerminalId> = hub
            .terminals
            .list(agent)
            .iter()
            .map(|info| info.terminal)
            .collect();
        assert_eq!(listed, [terminal]);
        let frame = frames.try_recv().unwrap();
        let sent = String::from_utf8_lossy(frame.as_bytes()).into_owned();
        assert!(sent.contains(r#""type":"opened""#), "{sent}");
    }

    /// The agent's folder is on a mount that never answers: opening a terminal there fails in
    /// time, and the hub goes on.
    #[tokio::test]
    async fn a_terminal_in_a_folder_that_does_not_answer_times_out() {
        let temp = tempfile::tempdir().unwrap();
        let (mut hub, mut inputs, agent) = hub_with_agent(temp.path());
        let folder = hub.agents[&agent].record.folder.clone();
        let releases = blocking::hold_folder(&folder).await;

        let refused = hub.ask(&mut inputs, open_request(agent)).await;
        // Lets the held threads end, so that the test's runtime can shut down.
        drop(releases);

        let refused = refused.unwrap_err();
        assert_eq!(refused.code, ErrorCode::Timeout);
        assert_eq!(
            refused.message,
            format!("the folder {} did not answer", folder.display())
        );
        assert!(hub.terminals.list(agent).is_empty());
    }

    #[tokio::test]
    async fn the_terminal_list_names_the_shells_with_one_default() {
        let temp = tempfile::tempdir().unwrap();
        let (mut hub, mut inputs, agent) = hub_with_agent(temp.path());

        let listed = hub
            .ask(&mut inputs, Request::AgentTerminals(AgentParams { agent }))
            .await;

        let Ok(ResponseBody::Terminals { terminals, shells }) = listed else {
            panic!("expected the terminals, got {listed:?}");
        };
        assert!(terminals.is_empty());
        let defaults = shells.iter().filter(|shell| shell.default).count();
        assert_eq!(defaults, 1, "{shells:?}");
    }

    /// The app names a shell from the list: any other program is refused, and nothing runs.
    #[tokio::test]
    async fn a_shell_the_machine_does_not_offer_is_refused() {
        let temp = tempfile::tempdir().unwrap();
        let (mut hub, mut inputs, agent) = hub_with_agent(temp.path());
        let program = temp.path().join("not-a-shell");
        let request = Request::AgentTerminalOpen(TerminalOpenParams {
            agent,
            size: TerminalSize { cols: 80, rows: 24 },
            shell: Some(program.clone()),
        });

        let refused = hub.ask(&mut inputs, request).await;

        let refused = refused.unwrap_err();
        assert_eq!(refused.code, ErrorCode::Unsupported);
        assert_eq!(
            refused.message,
            format!("{} is not a shell of this machine", program.display())
        );
        assert!(hub.terminals.list(agent).is_empty());
    }

    /// A shell that writes its pid in its folder, then runs until it is killed: it ignores the
    /// SIGHUP of its PTY's end. `write_script` runs it once without a terminal, and it then ends
    /// at once.
    #[cfg(target_os = "linux")]
    fn pid_shell(temp: &Path) -> Shell {
        let program = temp.join("shell");
        test_script::write_script(
            &program,
            "#!/bin/sh\n[ -t 0 ] || exit 0\ntrap '' HUP\necho $$ > shell.pid\nexec sleep 600\n",
        );
        Shell {
            program,
            args: &[],
            name: "shell".to_owned(),
            default: true,
        }
    }

    /// The pid the shell of [`pid_shell`] wrote in `folder`, once it runs.
    #[cfg(target_os = "linux")]
    async fn shell_pid(folder: &Path) -> u32 {
        let file = folder.join("shell.pid");
        for _ in 0..1000 {
            let written = std::fs::read_to_string(&file).ok();
            if let Some(pid) = written.and_then(|text| text.trim().parse().ok()) {
                return pid;
            }
            time::sleep(Duration::from_millis(10)).await;
        }
        panic!("the shell did not start");
    }

    /// Whether the process `pid` ends within 10 seconds.
    #[cfg(target_os = "linux")]
    async fn ends(pid: u32) -> bool {
        for _ in 0..1000 {
            if !test_script::runs(pid) {
                return true;
            }
            time::sleep(Duration::from_millis(10)).await;
        }
        false
    }

    /// A shell that starts once its start stopped waiting, as in a folder that answers late, ends:
    /// no terminal owns it.
    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn a_shell_that_starts_past_the_limit_ends() {
        use crate::blocking::BlockingError;

        let temp = tempfile::tempdir().unwrap();
        let folder = temp.path().join("app");
        std::fs::create_dir_all(&folder).unwrap();
        let shell = pid_shell(temp.path());
        let (inputs, _received) = mpsc::channel(16);
        let (answer, answered) = std_mpsc::channel::<()>();
        let deadline = time::Instant::now() + Duration::from_millis(50);

        let shell_folder = folder.clone();
        let started = blocking::run(deadline, Scope::Folder(&folder), move || {
            let _ = answered.recv();
            let size = TerminalSize { cols: 80, rows: 24 };
            let spawned = spawn(&shell, TerminalId::new(1), &shell_folder, size, inputs);
            // The work returns once the shell runs, so that the test sees its pid first.
            let pid_file = shell_folder.join("shell.pid");
            for _ in 0..1000 {
                if pid_file.exists() {
                    break;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            spawned
        })
        .await;
        answer.send(()).unwrap();
        let pid = shell_pid(&folder).await;

        assert!(matches!(started, Err(BlockingError::TimedOut)));
        assert!(ends(pid).await, "the late shell ended");
    }

    /// The agent closed while its terminal's shell started: the shell ends, and the request
    /// finds no agent.
    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn a_shell_whose_agent_closed_meanwhile_ends() {
        use cockpit_protocol::ResponseResult;
        use tokio::sync::oneshot;

        let temp = tempfile::tempdir().unwrap();
        let (mut hub, _inputs, agent) = hub_with_agent(temp.path());
        let folder = hub.agents[&agent].record.folder.clone();
        let shell = pid_shell(temp.path());
        let terminal = hub.terminals.next_id().unwrap();
        let size = TerminalSize { cols: 80, rows: 24 };
        let spawned = spawn(&shell, terminal, &folder, size, hub.inputs.clone());
        let pid = shell_pid(&folder).await;
        hub.close(agent).unwrap();
        let (reply, mut answered) = oneshot::channel();

        hub.terminal_spawned(
            ClientId::for_test(0),
            TerminalKind::Agent(agent),
            terminal,
            spawned.map_err(unsupported),
            reply,
        );

        let Ok(ResponseResult::Error(gone)) = answered.try_recv() else {
            panic!("expected the terminal to find no agent");
        };
        assert_eq!(gone.code, ErrorCode::NotFound);
        assert!(hub.terminals.open.is_empty());
        assert!(ends(pid).await, "the shell ended");
    }

    /// A terminal of agent 3 whose shell already ended.
    fn ended_terminal() -> Terminal {
        ended_terminal_of(TerminalKind::Agent(AgentId::new(3)))
    }

    /// A terminal of `kind` whose shell already ended.
    fn ended_terminal_of(kind: TerminalKind) -> Terminal {
        let (input, _typed) = std_mpsc::channel();
        let pair = native_pty_system()
            .openpty(pty_size(TerminalSize { cols: 80, rows: 24 }))
            .unwrap();
        let mut child = pair
            .slave
            .spawn_command(CommandBuilder::new(if cfg!(windows) {
                "cmd.exe"
            } else {
                "true"
            }))
            .unwrap();
        let killer = child.clone_killer();
        // Windows' pseudo console holds the shell until a terminal answers its cursor query, which
        // no test does: the shell is ended, not waited for.
        let _ = child.kill();
        let _ = child.wait();
        Terminal {
            kind,
            title: "sh".to_owned(),
            master: pair.master,
            input,
            killer,
            viewers: Viewers::default(),
            size: SMALL,
            recent: VecDeque::new(),
            written: 0,
            sizes: VecDeque::from([TerminalSizeAt {
                offset: 0,
                size: SMALL,
            }]),
            exited: Some(TerminalExit { code: Some(0) }),
            shared: false,
            name: None,
            instance: INSTANCE,
            progress: watch::Sender::new(Progress {
                written: 0,
                ended: true,
            }),
        }
    }

    /// The instance of the tests' terminals.
    const INSTANCE: u32 = 0x5eed;

    const SMALL: TerminalSize = TerminalSize { cols: 80, rows: 24 };
    const WIDE: TerminalSize = TerminalSize {
        cols: 200,
        rows: 24,
    };
    const TALL: TerminalSize = TerminalSize { cols: 80, rows: 60 };

    fn at(offset: u64, size: TerminalSize) -> TerminalSizeAt {
        TerminalSizeAt { offset, size }
    }

    /// Notes that terminal 1's PTY took `size`, as `terminal.resize` does once the PTY resized.
    fn resize(terminals: &mut Terminals, size: TerminalSize) {
        if let Some(open) = terminals.open.get_mut(&TerminalId::new(1)) {
            open.note_size(size);
        }
    }

    fn sizes(terminals: &mut Terminals) -> Vec<TerminalSizeAt> {
        terminals
            .screen(Some(AgentId::new(3)), TerminalId::new(1))
            .unwrap()
            .sizes
    }

    #[test]
    fn the_output_kept_stops_at_its_limit_and_knows_where_it_starts() {
        let mut terminals = Terminals::default();
        terminals.open.insert(TerminalId::new(1), ended_terminal());
        let chunk = vec![b'a'; RECENT_BYTES / 2 + 1];

        let first = terminals.output(TerminalId::new(1), &chunk);
        terminals.output(TerminalId::new(1), &chunk);
        let Screen {
            offset: start,
            data: screen,
            ..
        } = terminals
            .screen(Some(AgentId::new(3)), TerminalId::new(1))
            .unwrap();

        assert!(matches!(
            first.map(|update| update.change),
            Some(TerminalChange::Output { offset: 0, .. })
        ));
        assert_eq!(start, 2);
        assert_eq!(STANDARD.decode(screen).unwrap().len(), RECENT_BYTES);
        assert!(
            terminals
                .screen(Some(AgentId::new(4)), TerminalId::new(1))
                .is_err()
        );
    }

    /// The kept output says at which byte the PTY took each size, so a client writes each part at
    /// the size the shell wrote it for.
    #[test]
    fn the_screen_carries_each_size_from_the_byte_it_was_taken_at() {
        let mut terminals = Terminals::default();
        terminals.open.insert(TerminalId::new(1), ended_terminal());

        terminals.output(TerminalId::new(1), b"apt");
        resize(&mut terminals, WIDE);
        terminals.output(TerminalId::new(1), b" install");

        assert_eq!(sizes(&mut terminals), [at(0, SMALL), at(3, WIDE)]);
    }

    /// No output was written at a size the PTY left before writing any, and a size the PTY
    /// already has is no change.
    #[test]
    fn a_size_without_output_since_the_last_replaces_it_and_a_repeat_adds_none() {
        let mut terminals = Terminals::default();
        terminals.open.insert(TerminalId::new(1), ended_terminal());

        resize(&mut terminals, WIDE);
        resize(&mut terminals, TALL);
        resize(&mut terminals, TALL);
        terminals.output(TerminalId::new(1), b"ls\r\n");
        resize(&mut terminals, SMALL);
        resize(&mut terminals, SMALL);

        assert_eq!(sizes(&mut terminals), [at(0, TALL), at(4, SMALL)]);
    }

    /// Once the kept output starts past a size's change, the sizes before it go, but for the one
    /// the first kept byte was written at.
    #[test]
    fn the_sizes_go_with_the_output_they_were_taken_over() {
        let mut terminals = Terminals::default();
        terminals.open.insert(TerminalId::new(1), ended_terminal());
        let chunk = vec![b'a'; RECENT_BYTES / 2];

        terminals.output(TerminalId::new(1), &chunk);
        resize(&mut terminals, WIDE);
        terminals.output(TerminalId::new(1), &chunk);
        resize(&mut terminals, TALL);
        // The kept output now starts one byte past the change to WIDE.
        terminals.output(TerminalId::new(1), &vec![b'b'; RECENT_BYTES / 2 + 1]);

        let half = (RECENT_BYTES / 2) as u64;
        assert_eq!(sizes(&mut terminals), [at(half, WIDE), at(2 * half, TALL)]);
    }

    #[test]
    fn a_terminal_keeps_at_most_its_limit_of_sizes() {
        let mut terminals = Terminals::default();
        terminals.open.insert(TerminalId::new(1), ended_terminal());

        for cols in 1..=MAX_SIZES as u16 + 10 {
            terminals.output(TerminalId::new(1), b"a");
            resize(&mut terminals, TerminalSize { cols, rows: 24 });
        }

        let kept = sizes(&mut terminals);
        assert_eq!(kept.len(), MAX_SIZES);
        assert_eq!(
            kept.last().map(|last| last.size.cols),
            Some(MAX_SIZES as u16 + 10)
        );
    }

    /// A PTY has at least one row and one column, so a client that replays the output writes it
    /// at the size the shell had, not at one that no terminal can take.
    #[test]
    fn a_size_without_rows_or_columns_is_kept_as_the_one_the_pty_took() {
        let mut terminals = Terminals::default();
        terminals.open.insert(TerminalId::new(1), ended_terminal());

        terminals.output(TerminalId::new(1), b"ls\r\n");
        terminals
            .resize(
                ClientId::for_test(0),
                TerminalResizeParams {
                    agent: Some(AgentId::new(3)),
                    terminal: TerminalId::new(1),
                    size: TerminalSize { cols: 0, rows: 0 },
                },
            )
            .unwrap();

        let one = TerminalSize { cols: 1, rows: 1 };
        assert_eq!(sizes(&mut terminals), [at(0, SMALL), at(4, one)]);
    }

    #[test]
    fn output_leaves_half_of_a_slow_clients_queue_to_events() {
        let folder = tempfile::tempdir().unwrap();
        let mut hub = Hub::for_tests(folder.path());
        let (client, mut frames) = mpsc::channel(CLIENT_QUEUE);
        hub.clients.push(client);
        hub.terminals
            .open
            .insert(TerminalId::new(1), ended_terminal());

        for _ in 0..CLIENT_QUEUE {
            hub.terminal_output(TerminalId::new(1), b"a");
        }
        hub.terminal_exited(TerminalId::new(1), Some(0));
        let mut received = 0;
        while frames.try_recv().is_ok() {
            received += 1;
        }

        assert_eq!(received, CLIENT_QUEUE / 2 + 1);
        assert_eq!(hub.clients.len(), 1);
    }

    /// The hub's answer to `request`, which may come from a blocking thread rather than the hub.
    async fn answer(hub: &mut Hub, request: Request) -> Result<ResponseBody, ErrorBody> {
        answer_to(hub, ClientId::for_test(0), request).await
    }

    /// The hub's answer to `client`'s `request`.
    async fn answer_to(
        hub: &mut Hub,
        client: ClientId,
        request: Request,
    ) -> Result<ResponseBody, ErrorBody> {
        let (reply, answered) = tokio::sync::oneshot::channel();
        hub.client_request(client, request, reply);
        tokio::time::timeout(std::time::Duration::from_secs(10), answered)
            .await
            .expect("an answer in time")
            .expect("the hub answers")
            .into_result()
    }

    /// The terminal updates the hub sent a client so far.
    fn sent_updates(frames: &mut mpsc::Receiver<Frame>) -> Vec<TerminalUpdate> {
        let mut sent = Vec::new();
        while let Ok(frame) = frames.try_recv() {
            if let Ok(ServerMessage::Terminal(update)) = serde_json::from_slice(frame.as_bytes()) {
                sent.push(update);
            }
        }
        sent
    }

    /// The changes of the terminal updates the hub sent a client so far.
    fn updates(frames: &mut mpsc::Receiver<Frame>) -> Vec<TerminalChange> {
        let sent = sent_updates(frames);
        sent.into_iter().map(|update| update.change).collect()
    }

    /// Agent 1 with terminal 1, which wrote two lines, and agent 3's terminal 2.
    fn hub_with_terminals(temp: &Path) -> (Hub, AgentId, mpsc::Receiver<Frame>) {
        let (mut hub, _inputs, agent) = hub_with_agent(temp);
        let (client, frames) = mpsc::channel(16);
        hub.clients.push(client);
        hub.terminals.open.insert(
            TerminalId::new(1),
            ended_terminal_of(TerminalKind::Agent(agent)),
        );
        hub.terminals
            .open
            .insert(TerminalId::new(2), ended_terminal());
        hub.terminals.output(
            TerminalId::new(1),
            b"\x1b[32m$ cargo test\x1b[0m\r\ntest result: ok\r\n",
        );
        (hub, agent, frames)
    }

    fn share(agent: AgentId, terminal: u32, shared: bool) -> Request {
        Request::TerminalShare(TerminalShareParams {
            agent,
            terminal: TerminalId::new(terminal),
            shared,
        })
    }

    fn read(agent: AgentId, terminal: u32, lines: u32) -> Request {
        Request::TerminalReadText(TerminalReadParams {
            agent,
            terminal: TerminalId::new(terminal),
            lines,
            since: None,
            wait_ms: None,
        })
    }

    /// The bytes terminal 1 of [`hub_with_terminals`] wrote.
    const TWO_LINES: u64 = 40;

    fn cursor(offset: u64) -> TerminalCursor {
        TerminalCursor {
            instance: INSTANCE,
            offset,
        }
    }

    fn read_since(agent: AgentId, since: TerminalCursor, wait_ms: Option<u32>) -> Request {
        Request::TerminalReadText(TerminalReadParams {
            agent,
            terminal: TerminalId::new(1),
            lines: 200,
            since: Some(since),
            wait_ms,
        })
    }

    /// [`hub_with_terminals`] with terminal 1 shared and its shell still running, and the inputs
    /// the hub's tasks send it.
    async fn hub_with_running_terminal(temp: &Path) -> (Hub, AgentId, mpsc::Receiver<HubInput>) {
        let (mut hub, inputs, agent) = hub_with_agent(temp);
        let mut running = ended_terminal_of(TerminalKind::Agent(agent));
        running.exited = None;
        running
            .progress
            .send_modify(|progress| progress.ended = false);
        hub.terminals.open.insert(TerminalId::new(1), running);
        hub.terminals.output(
            TerminalId::new(1),
            b"\x1b[32m$ cargo test\x1b[0m\r\ntest result: ok\r\n",
        );
        answer(&mut hub, share(agent, 1, true)).await.unwrap();
        (hub, agent, inputs)
    }

    /// The read a waiting read sent back to the hub, within `limit`.
    async fn sent_back(
        inputs: &mut mpsc::Receiver<HubInput>,
        limit: Duration,
    ) -> Option<(Request, Reply)> {
        match time::timeout(limit, inputs.recv()).await {
            Ok(Some(HubInput::Request { request, reply })) => Some((request, reply)),
            Ok(_) => panic!("expected a request"),
            Err(_) => None,
        }
    }

    #[tokio::test]
    async fn a_read_since_a_cursor_answers_the_lines_from_the_first_that_changed() {
        let temp = tempfile::tempdir().unwrap();
        let (mut hub, agent, _inputs) = hub_with_running_terminal(temp.path()).await;
        let terminal = TerminalId::new(1);

        hub.terminals.output(terminal, b"Building 10%");
        let progress_at = TWO_LINES + 12;
        hub.terminals
            .output(terminal, b"\rBuilding 99%\r\nrunning 3 tests\r\n");
        let after = answer(&mut hub, read_since(agent, cursor(TWO_LINES), None)).await;
        let rewritten = answer(&mut hub, read_since(agent, cursor(progress_at), None)).await;
        let end = progress_at + 32;
        let unchanged = answer(&mut hub, read_since(agent, cursor(end), None)).await;
        hub.terminals.output(terminal, b"\x1b[?25h");
        let invisible = answer(&mut hub, read_since(agent, cursor(end), None)).await;

        let since = |offset, changed| TextRead::Since {
            since: cursor(offset),
            changed,
        };
        let text = |lines: &[&str], read, offset| {
            Ok(ResponseBody::TerminalText {
                lines: lines.iter().map(|line| (*line).to_owned()).collect(),
                total_lines: u32::try_from(lines.len()).unwrap(),
                read,
                cursor: cursor(offset),
                exited: None,
            })
        };
        assert_eq!(
            after,
            text(
                &["Building 99%", "running 3 tests"],
                since(TWO_LINES, true),
                end
            )
        );
        assert_eq!(
            rewritten,
            text(
                &["Building 99%", "running 3 tests"],
                since(progress_at, true),
                end
            ),
            "the line the shell rewrote counts as changed"
        );
        assert_eq!(unchanged, text(&[], since(end, false), end));
        assert_eq!(
            invisible,
            text(&[], since(end, false), end + 6),
            "output that leaves the text as it was changes no line"
        );
    }

    /// A cursor of another terminal, of a terminal of the daemon's last run, or past the output,
    /// reads the last lines and says the cursor is lost.
    #[tokio::test]
    async fn a_cursor_that_is_no_place_in_the_kept_output_is_lost() {
        let temp = tempfile::tempdir().unwrap();
        let (mut hub, agent, _inputs) = hub_with_running_terminal(temp.path()).await;
        let elsewhere = TerminalCursor {
            instance: INSTANCE + 1,
            offset: 10,
        };

        let other = answer(&mut hub, read_since(agent, elsewhere, None)).await;
        let ahead = answer(&mut hub, read_since(agent, cursor(TWO_LINES + 1), None)).await;

        for lost in [other, ahead] {
            let Ok(ResponseBody::TerminalText { lines, read, .. }) = lost else {
                panic!("expected the text, got {lost:?}");
            };
            assert_eq!(read, TextRead::SinceLost);
            assert_eq!(lines, ["$ cargo test", "test result: ok"]);
        }
    }

    /// The read waits off the hub, then comes back to it without the wait, once the shell wrote
    /// and a second more passed.
    #[tokio::test]
    async fn a_read_that_waits_comes_back_once_the_shell_writes() {
        let temp = tempfile::tempdir().unwrap();
        let (mut hub, agent, mut inputs) = hub_with_running_terminal(temp.path()).await;
        let (reply, answered) = tokio::sync::oneshot::channel();

        hub.request(
            read_since(agent, cursor(TWO_LINES), Some(MAX_WAIT_MS)),
            reply,
        );
        let early = sent_back(&mut inputs, Duration::from_millis(200)).await;
        hub.terminals.output(TerminalId::new(1), b"done\r\n");
        let (request, reply) = sent_back(&mut inputs, Duration::from_secs(10))
            .await
            .expect("the read comes back");
        hub.request(request.clone(), reply);
        let answer = time::timeout(Duration::from_secs(10), answered)
            .await
            .unwrap()
            .unwrap()
            .into_result();

        assert!(early.is_none(), "no output yet");
        assert_eq!(request, read_since(agent, cursor(TWO_LINES), None));
        let Ok(ResponseBody::TerminalText { lines, read, .. }) = answer else {
            panic!("expected the text, got {answer:?}");
        };
        assert_eq!(lines, ["done"]);
        assert_eq!(
            read,
            TextRead::Since {
                since: cursor(TWO_LINES),
                changed: true
            }
        );
    }

    /// Without a cursor, the read waits for output after the request. It comes back when its time
    /// is up, and at once when the shell ended or the cursor is another terminal's.
    #[tokio::test]
    async fn a_read_that_waits_comes_back_when_its_time_is_up_or_nothing_can_come() {
        let temp = tempfile::tempdir().unwrap();
        let (mut hub, agent, mut inputs) = hub_with_running_terminal(temp.path()).await;
        let wait = |since| {
            Request::TerminalReadText(TerminalReadParams {
                agent,
                terminal: TerminalId::new(1),
                lines: 200,
                since,
                wait_ms: Some(50),
            })
        };
        let elsewhere = TerminalCursor {
            instance: INSTANCE + 1,
            offset: 0,
        };
        let mut sent = Vec::new();

        for since in [None, Some(elsewhere)] {
            let (reply, _answered) = tokio::sync::oneshot::channel();
            hub.request(wait(since), reply);
            sent.push(sent_back(&mut inputs, Duration::from_secs(10)).await);
        }
        hub.terminal_exited(TerminalId::new(1), Some(0));
        let (reply, _answered) = tokio::sync::oneshot::channel();
        hub.request(
            read_since(agent, cursor(TWO_LINES), Some(MAX_WAIT_MS)),
            reply,
        );
        sent.push(sent_back(&mut inputs, Duration::from_secs(10)).await);

        let sent: Vec<Request> = sent
            .into_iter()
            .map(|back| back.expect("the read comes back").0)
            .collect();
        assert_eq!(
            sent,
            [
                read_since(agent, cursor(TWO_LINES), None),
                read_since(agent, elsewhere, None),
                read_since(agent, cursor(TWO_LINES), None),
            ]
        );
    }

    /// A cursor past what the shell wrote, as one the agent mistyped, is lost: the read answers
    /// at once rather than wait for the shell to reach it.
    #[tokio::test]
    async fn a_read_that_waits_on_a_cursor_past_the_output_comes_back_at_once() {
        let temp = tempfile::tempdir().unwrap();
        let (mut hub, agent, mut inputs) = hub_with_running_terminal(temp.path()).await;
        let (reply, _answered) = tokio::sync::oneshot::channel();
        let ahead = cursor(TWO_LINES * 10);

        hub.request(read_since(agent, ahead, Some(MAX_WAIT_MS)), reply);
        let back = sent_back(&mut inputs, Duration::from_secs(10)).await;

        assert_eq!(
            back.map(|(request, _)| request),
            Some(read_since(agent, ahead, None))
        );
    }

    /// The shell's exit reaches the hub before its last output: the read gathers after the exit
    /// too, and answers that output.
    #[tokio::test]
    async fn a_read_that_waits_gathers_the_output_that_comes_after_the_exit() {
        let temp = tempfile::tempdir().unwrap();
        let (mut hub, agent, mut inputs) = hub_with_running_terminal(temp.path()).await;
        let (reply, answered) = tokio::sync::oneshot::channel();

        hub.request(
            read_since(agent, cursor(TWO_LINES), Some(MAX_WAIT_MS)),
            reply,
        );
        time::sleep(Duration::from_millis(50)).await;
        hub.terminal_exited(TerminalId::new(1), Some(0));
        let early = sent_back(&mut inputs, Duration::from_millis(200)).await;
        hub.terminal_output(TerminalId::new(1), b"bye\r\n");
        let (request, reply) = sent_back(&mut inputs, Duration::from_secs(10))
            .await
            .expect("the read comes back");
        hub.request(request, reply);
        let answer = time::timeout(Duration::from_secs(10), answered)
            .await
            .unwrap()
            .unwrap()
            .into_result();

        assert!(early.is_none(), "the read gathers after the exit");
        let Ok(ResponseBody::TerminalText { lines, exited, .. }) = answer else {
            panic!("expected the text, got {answer:?}");
        };
        assert_eq!(lines, ["bye"]);
        assert_eq!(exited, Some(TerminalExit { code: Some(0) }));
    }

    /// A client that leaves while its read waits, as a cancelled tool call, ends the wait.
    #[tokio::test]
    async fn a_read_whose_client_left_stops_waiting() {
        let temp = tempfile::tempdir().unwrap();
        let (mut hub, agent, mut inputs) = hub_with_running_terminal(temp.path()).await;
        let (reply, answered) = tokio::sync::oneshot::channel();

        hub.request(
            read_since(agent, cursor(TWO_LINES), Some(MAX_WAIT_MS)),
            reply,
        );
        drop(answered);
        time::sleep(Duration::from_millis(50)).await;
        hub.terminals.output(TerminalId::new(1), b"done\r\n");
        let back = sent_back(&mut inputs, Duration::from_millis(1500)).await;

        assert!(back.is_none(), "the wait ended without coming back");
    }

    #[tokio::test]
    async fn sharing_a_terminal_tells_every_client_once_and_lists_it_for_the_agent() {
        let temp = tempfile::tempdir().unwrap();
        let (mut hub, agent, mut frames) = hub_with_terminals(temp.path());

        let shared = answer(&mut hub, share(agent, 1, true)).await;
        let again = answer(&mut hub, share(agent, 1, true)).await;
        let listed = answer(&mut hub, Request::TerminalListShared(AgentParams { agent })).await;
        let all = hub.terminals.list(agent);
        let unshared = answer(&mut hub, share(agent, 1, false)).await;
        let others = answer(&mut hub, share(agent, 2, true)).await;

        assert_eq!(shared, Ok(ResponseBody::Done));
        assert_eq!(again, Ok(ResponseBody::Done));
        assert_eq!(unshared, Ok(ResponseBody::Done));
        assert_eq!(
            updates(&mut frames),
            [
                TerminalChange::Shared { shared: true },
                TerminalChange::Shared { shared: false }
            ]
        );
        let Ok(ResponseBody::SharedTerminals { terminals }) = listed else {
            panic!("expected the shared terminals, got {listed:?}");
        };
        let ids: Vec<TerminalId> = terminals.iter().map(|info| info.terminal).collect();
        assert_eq!(ids, [TerminalId::new(1)]);
        assert!(all.iter().all(|info| info.shared), "{all:?}");
        assert_eq!(
            others.map_err(|error| error.code),
            Err(ErrorCode::NotFound),
            "another agent's terminal"
        );
    }

    #[tokio::test]
    async fn an_agent_reads_only_a_shared_terminal_of_its_own_as_text() {
        let temp = tempfile::tempdir().unwrap();
        let (mut hub, agent, _frames) = hub_with_terminals(temp.path());

        let unshared = answer(&mut hub, read(agent, 1, 200)).await;
        answer(&mut hub, share(agent, 1, true)).await.unwrap();
        let shared = answer(&mut hub, read(agent, 1, 200)).await;
        let last = answer(&mut hub, read(agent, 1, 1)).await;
        let others = answer(&mut hub, read(agent, 2, 200)).await;
        let unknown = answer(&mut hub, read(agent, 9, 200)).await;

        let unshared = unshared.unwrap_err();
        assert_eq!(unshared.code, ErrorCode::InvalidRequest);
        assert!(
            unshared.message.contains("not shared"),
            "{}",
            unshared.message
        );
        assert_eq!(
            shared,
            Ok(ResponseBody::TerminalText {
                lines: vec!["$ cargo test".to_owned(), "test result: ok".to_owned()],
                total_lines: 2,
                read: TextRead::Last,
                cursor: cursor(TWO_LINES),
                exited: Some(TerminalExit { code: Some(0) }),
            })
        );
        assert_eq!(
            last,
            Ok(ResponseBody::TerminalText {
                lines: vec!["test result: ok".to_owned()],
                total_lines: 2,
                read: TextRead::Last,
                cursor: cursor(TWO_LINES),
                exited: Some(TerminalExit { code: Some(0) }),
            })
        );
        let others = others.unwrap_err();
        assert_eq!(others.code, ErrorCode::InvalidRequest);
        assert!(
            others
                .message
                .starts_with("Terminal 2 is not shared with you"),
            "another agent's terminal reads as one not shared: {}",
            others.message
        );
        assert_eq!(
            unknown.map_err(|error| error.code),
            Err(ErrorCode::NotFound)
        );
    }

    /// Four renders hold the permits: a fifth read waits until one of them ends.
    #[tokio::test]
    async fn a_read_waits_while_the_most_renders_run() {
        use std::time::Duration;

        let temp = tempfile::tempdir().unwrap();
        let (mut hub, agent, _frames) = hub_with_terminals(temp.path());
        answer(&mut hub, share(agent, 1, true)).await.unwrap();
        let mut running = Vec::new();
        for _ in 0..MAX_RENDERS {
            let permit = Arc::clone(&hub.terminals.renders).acquire_owned().await;
            running.push(permit.unwrap());
        }

        let (reply, mut answered) = tokio::sync::oneshot::channel();
        hub.request(read(agent, 1, 200), reply);
        let waited = tokio::time::timeout(Duration::from_millis(300), &mut answered).await;
        running.pop();
        let after = tokio::time::timeout(Duration::from_secs(10), answered)
            .await
            .expect("an answer once a render ends")
            .expect("the hub answers")
            .into_result();

        assert!(waited.is_err(), "the fifth read waits: {waited:?}");
        assert!(
            matches!(after, Ok(ResponseBody::TerminalText { total_lines: 2, .. })),
            "{after:?}"
        );
    }

    #[tokio::test]
    async fn a_terminal_keeps_the_name_its_tab_gets_and_tells_every_client() {
        let temp = tempfile::tempdir().unwrap();
        let (mut hub, agent, mut frames) = hub_with_terminals(temp.path());
        let rename = |name: Option<&str>| {
            Request::TerminalRename(TerminalRenameParams {
                agent: Some(agent),
                terminal: TerminalId::new(1),
                name: name.map(str::to_owned),
            })
        };

        let named = answer(&mut hub, rename(Some("  the   tests "))).await;
        let listed = hub.terminals.list(agent);
        let blank = answer(&mut hub, rename(Some("   "))).await;
        let unnamed = hub.terminals.list(agent);
        let too_long = answer(&mut hub, rename(Some(&"x".repeat(MAX_TITLE_CHARS + 1)))).await;

        assert_eq!(named, Ok(ResponseBody::Done));
        assert_eq!(blank, Ok(ResponseBody::Done));
        assert_eq!(
            listed.first().and_then(|info| info.name.as_deref()),
            Some("the tests")
        );
        assert_eq!(unnamed.first().and_then(|info| info.name.clone()), None);
        assert_eq!(
            too_long.map_err(|error| error.code),
            Err(ErrorCode::InvalidRequest)
        );
        assert_eq!(
            updates(&mut frames),
            [
                TerminalChange::Renamed {
                    name: Some("the tests".to_owned())
                },
                TerminalChange::Renamed { name: None }
            ]
        );
    }

    fn owner() -> TerminalOwner {
        TerminalOwner {
            daemon: DaemonId::new("a1b2c3d4e5f60718293a4b5c6d7e8f90".to_owned()),
            agent: AgentId::new(7),
        }
    }

    fn machine_open(folder: Option<PathBuf>, shell: Option<PathBuf>) -> Request {
        Request::MachineTerminalOpen(MachineTerminalOpenParams {
            owner: owner(),
            folder,
            size: SMALL,
            shell,
        })
    }

    /// The machine's terminals, by id and folder.
    fn machine_folders(hub: &Hub) -> Vec<(TerminalId, PathBuf)> {
        let listed = hub.terminals.list_machine();
        listed
            .into_iter()
            .map(|listed| (listed.info.terminal, listed.folder))
            .collect()
    }

    #[tokio::test]
    async fn a_machine_terminal_opens_in_the_folder_the_client_names() {
        let temp = tempfile::tempdir().unwrap();
        let (mut hub, mut inputs, agent) = hub_with_agent(temp.path());
        let (client, mut frames) = mpsc::channel(16);
        hub.clients.push(client);
        let folder = temp.path().join("shop");
        std::fs::create_dir(&folder).unwrap();

        let opened = hub
            .ask(&mut inputs, machine_open(Some(folder.clone()), None))
            .await;

        let Ok(ResponseBody::TerminalOpened { terminal }) = opened else {
            panic!("expected a terminal, got {opened:?}");
        };
        assert_eq!(machine_folders(&hub), [(terminal, folder)]);
        let listed = hub.terminals.list_machine();
        assert_eq!(listed.first().map(|listed| &listed.owner), Some(&owner()));
        assert!(hub.terminals.list(agent).is_empty());
        let sent = sent_updates(&mut frames);
        let opened = sent.first().unwrap();
        assert_eq!((opened.agent, opened.terminal), (None, terminal));
        assert!(
            matches!(opened.change, TerminalChange::Opened { .. }),
            "{opened:?}"
        );
    }

    #[tokio::test]
    async fn a_machine_terminal_without_a_folder_opens_in_the_home_folder() {
        let temp = tempfile::tempdir().unwrap();
        let (mut hub, mut inputs, _agent) = hub_with_agent(temp.path());
        let home = temp.path().join("home");
        std::fs::create_dir(&home).unwrap();
        hub.home = Some(home.clone());

        let opened = hub.ask(&mut inputs, machine_open(None, None)).await;

        let Ok(ResponseBody::TerminalOpened { terminal }) = opened else {
            panic!("expected a terminal, got {opened:?}");
        };
        assert_eq!(machine_folders(&hub), [(terminal, home)]);
    }

    /// A device path or a device name is no folder, as `folders.list` says, even one that leads to
    /// a folder. The daemon refuses it by its text, before it opens anything.
    #[cfg(windows)]
    #[tokio::test]
    async fn a_machine_terminal_refuses_a_device_path_or_name_as_its_folder() {
        let temp = tempfile::tempdir().unwrap();
        let (mut hub, mut inputs, _agent) = hub_with_agent(temp.path());
        let through_devices = PathBuf::from(format!(r"\\.\{}", temp.path().display()));
        let device_name = temp.path().join("NUL");

        let devices = hub
            .ask(
                &mut inputs,
                machine_open(Some(through_devices.clone()), None),
            )
            .await;
        let nul = hub
            .ask(&mut inputs, machine_open(Some(device_name.clone()), None))
            .await;

        for (refused, folder) in [(devices, through_devices), (nul, device_name)] {
            let refused = refused.unwrap_err();
            assert_eq!(refused.code, ErrorCode::InvalidRequest);
            assert_eq!(
                refused.message,
                format!("{} is not a folder", folder.display())
            );
        }
        assert!(hub.terminals.open.is_empty());
    }

    /// The folder must be absolute and exist as a folder, and the refusal names it.
    #[tokio::test]
    async fn a_machine_terminal_needs_an_absolute_folder_that_exists() {
        let temp = tempfile::tempdir().unwrap();
        let (mut hub, mut inputs, _agent) = hub_with_agent(temp.path());
        let missing = temp.path().join("missing");
        let file = temp.path().join("notes.txt");
        std::fs::write(&file, "notes").unwrap();

        let relative = hub
            .ask(&mut inputs, machine_open(Some(PathBuf::from("shop")), None))
            .await;
        let gone = hub
            .ask(&mut inputs, machine_open(Some(missing.clone()), None))
            .await;
        let not_a_folder = hub
            .ask(&mut inputs, machine_open(Some(file.clone()), None))
            .await;
        hub.home = None;
        let homeless = hub.ask(&mut inputs, machine_open(None, None)).await;

        let relative = relative.unwrap_err();
        assert_eq!(relative.code, ErrorCode::InvalidRequest);
        assert_eq!(relative.message, "the folder shop is not absolute");
        let gone = gone.unwrap_err();
        assert_eq!(gone.code, ErrorCode::NotFound);
        assert_eq!(
            gone.message,
            format!("the folder {} does not exist", missing.display())
        );
        let not_a_folder = not_a_folder.unwrap_err();
        assert_eq!(not_a_folder.code, ErrorCode::InvalidRequest);
        assert_eq!(
            not_a_folder.message,
            format!("{} is not a folder", file.display())
        );
        assert_eq!(
            homeless.map_err(|error| error.code),
            Err(ErrorCode::InvalidRequest)
        );
        assert!(hub.terminals.open.is_empty());
    }

    #[tokio::test]
    async fn a_machine_terminal_runs_only_a_shell_of_the_machine() {
        let temp = tempfile::tempdir().unwrap();
        let (mut hub, mut inputs, _agent) = hub_with_agent(temp.path());
        let program = temp.path().join("not-a-shell");
        let folder = temp.path().to_owned();

        let refused = hub
            .ask(
                &mut inputs,
                machine_open(Some(folder), Some(program.clone())),
            )
            .await;

        let refused = refused.unwrap_err();
        assert_eq!(refused.code, ErrorCode::Unsupported);
        assert_eq!(
            refused.message,
            format!("{} is not a shell of this machine", program.display())
        );
        assert!(hub.terminals.open.is_empty());
    }

    /// Agent 1 with terminal 1, and the machine's terminal 2 in `<temp>/shop`, with the inputs the
    /// hub's tasks send and what a client gets.
    fn hub_with_machine_terminal(
        temp: &Path,
    ) -> (
        Hub,
        mpsc::Receiver<HubInput>,
        AgentId,
        mpsc::Receiver<Frame>,
    ) {
        let (mut hub, inputs, agent) = hub_with_agent(temp);
        // Output skips a client with less room than half of `CLIENT_QUEUE`.
        let (client, frames) = mpsc::channel(CLIENT_QUEUE);
        hub.clients.push(client);
        hub.terminals.open.insert(
            TerminalId::new(1),
            ended_terminal_of(TerminalKind::Agent(agent)),
        );
        let machine = TerminalKind::Machine {
            folder: temp.join("shop"),
            owner: owner(),
        };
        hub.terminals
            .open
            .insert(TerminalId::new(2), ended_terminal_of(machine));
        (hub, inputs, agent, frames)
    }

    #[tokio::test]
    async fn the_machine_terminals_list_their_folder_and_owner_with_the_shells_and_home() {
        let temp = tempfile::tempdir().unwrap();
        let (mut hub, mut inputs, agent, _frames) = hub_with_machine_terminal(temp.path());
        hub.home = Some(temp.path().join("home"));

        let listed = hub.ask(&mut inputs, Request::MachineTerminals).await;
        let agents = hub
            .ask(&mut inputs, Request::AgentTerminals(AgentParams { agent }))
            .await;

        let Ok(ResponseBody::MachineTerminals {
            terminals,
            shells,
            home,
        }) = listed
        else {
            panic!("expected the machine's terminals, got {listed:?}");
        };
        assert_eq!(
            terminals,
            [MachineTerminalInfo {
                info: TerminalInfo {
                    terminal: TerminalId::new(2),
                    title: "sh".to_owned(),
                    exited: Some(TerminalExit { code: Some(0) }),
                    shared: false,
                    name: None,
                },
                folder: temp.path().join("shop"),
                owner: owner(),
            }]
        );
        let defaults = shells.iter().filter(|shell| shell.default).count();
        assert_eq!(defaults, 1, "{shells:?}");
        assert_eq!(home, Some(temp.path().join("home")));
        let Ok(ResponseBody::Terminals { terminals, .. }) = agents else {
            panic!("expected the agent's terminals, got {agents:?}");
        };
        let ids: Vec<TerminalId> = terminals.iter().map(|info| info.terminal).collect();
        assert_eq!(ids, [TerminalId::new(1)]);
    }

    /// The error a request for terminal `terminal`, named with `agent`, gets: `None` when it
    /// reaches the terminal.
    async fn refusal(
        hub: &mut Hub,
        agent: Option<AgentId>,
        terminal: u32,
        request: fn(Option<AgentId>, TerminalId) -> Request,
    ) -> Option<String> {
        let answered = answer(hub, request(agent, TerminalId::new(terminal))).await;
        answered.err().map(|error| error.message)
    }

    fn attach(agent: Option<AgentId>, terminal: TerminalId) -> Request {
        Request::TerminalAttach(TerminalParams { agent, terminal })
    }

    fn resize_to_wide(agent: Option<AgentId>, terminal: TerminalId) -> Request {
        Request::TerminalResize(TerminalResizeParams {
            agent,
            terminal,
            size: WIDE,
        })
    }

    fn type_ls(agent: Option<AgentId>, terminal: TerminalId) -> Request {
        Request::TerminalInput(TerminalInputParams {
            agent,
            terminal,
            data: "ls\r".to_owned(),
            answer: false,
        })
    }

    fn name_logs(agent: Option<AgentId>, terminal: TerminalId) -> Request {
        Request::TerminalRename(TerminalRenameParams {
            agent,
            terminal,
            name: Some("logs".to_owned()),
        })
    }

    fn close(agent: Option<AgentId>, terminal: TerminalId) -> Request {
        Request::TerminalClose(TerminalParams { agent, terminal })
    }

    /// The machine's terminal 2 of [`hub_with_machine_terminal`], with a shell that reads what is
    /// typed.
    fn listening_shell(hub: &mut Hub) -> std_mpsc::Receiver<Vec<u8>> {
        let (input, typed) = std_mpsc::channel();
        hub.terminals
            .open
            .get_mut(&TerminalId::new(2))
            .unwrap()
            .input = input;
        typed
    }

    fn give_size(cols: u16) -> Request {
        Request::TerminalResize(TerminalResizeParams {
            agent: None,
            terminal: TerminalId::new(2),
            size: TerminalSize { cols, rows: 24 },
        })
    }

    fn give_input(data: &str, answer: bool) -> Request {
        Request::TerminalInput(TerminalInputParams {
            agent: None,
            terminal: TerminalId::new(2),
            data: data.to_owned(),
            answer,
        })
    }

    /// The columns of the PTY of terminal 2.
    fn pty_cols(hub: &Hub) -> u16 {
        let open = &hub.terminals.open[&TerminalId::new(2)];
        open.master.get_size().unwrap().cols
    }

    #[tokio::test]
    async fn a_terminal_has_the_size_of_the_client_typed_on_last_until_it_leaves() {
        let temp = tempfile::tempdir().unwrap();
        let (mut hub, _inputs, _agent, _frames) = hub_with_machine_terminal(temp.path());
        let _typed = listening_shell(&mut hub);
        let desktop = hub.clients.push(mpsc::channel(16).0);
        let phone = hub.clients.push(mpsc::channel(16).0);
        let on = attach(None, TerminalId::new(2));
        let off = Request::TerminalDetach(TerminalParams {
            agent: None,
            terminal: TerminalId::new(2),
        });
        let steps = [
            ("the desktop shows it", desktop, on.clone(), 80),
            ("and gives its size", desktop, give_size(120), 120),
            ("the phone shows it", phone, on.clone(), 120),
            ("and gives its size", phone, give_size(50), 120),
            ("the phone types", phone, give_input("l", false), 50),
            ("the desktop's pane grows", desktop, give_size(130), 50),
            ("the phone turns", phone, give_size(90), 90),
            ("the phone's screen closes", phone, off, 130),
            ("and opens again", phone, on, 130),
            ("with its size", phone, give_size(50), 130),
            ("the phone types again", phone, give_input("s", false), 50),
        ];

        for (step, client, request, cols) in steps {
            answer_to(&mut hub, client, request).await.unwrap();
            assert_eq!(pty_cols(&hub), cols, "{step}");
        }
        hub.handle(HubInput::ClientLeft { client: phone });
        assert_eq!(pty_cols(&hub), 130, "the phone lost its connection");

        let sizes = hub
            .terminals
            .screen(None, TerminalId::new(2))
            .unwrap()
            .sizes;
        let last = sizes.last().map(|last| last.size.cols);
        assert_eq!(last, Some(130), "the kept output's size follows");
    }

    /// The sizes `frames` holds, by their columns.
    fn told_cols(frames: &mut mpsc::Receiver<Frame>) -> Vec<u16> {
        let mut told = Vec::new();
        while let Ok(frame) = frames.try_recv() {
            let message: ServerMessage = serde_json::from_slice(frame.as_bytes()).unwrap();
            if let ServerMessage::Terminal(TerminalUpdate {
                agent: None,
                change: TerminalChange::Resized { offset: 0, size },
                ..
            }) = message
            {
                told.push(size.cols);
            }
        }
        told
    }

    #[tokio::test]
    async fn the_clients_that_show_a_terminal_learn_each_size_it_takes() {
        let temp = tempfile::tempdir().unwrap();
        let (mut hub, _inputs, _agent, _frames) = hub_with_machine_terminal(temp.path());
        let typed = listening_shell(&mut hub);
        let joins = |hub: &mut Hub| {
            let (sender, frames) = mpsc::channel(32);
            let output_of = OutputOf::Attached(BTreeSet::new());
            (hub.clients.add(sender, output_of), frames)
        };
        let (desktop, mut on_desktop) = joins(&mut hub);
        let (phone, mut on_phone) = joins(&mut hub);
        let (_other, mut on_other) = joins(&mut hub);
        let on = attach(None, TerminalId::new(2));

        answer_to(&mut hub, desktop, on.clone()).await.unwrap();
        answer_to(&mut hub, desktop, give_size(120)).await.unwrap();
        let shown = answer_to(&mut hub, phone, on).await.unwrap();
        assert!(matches!(
            shown,
            ResponseBody::TerminalScreen {
                tells_sizes: true,
                ..
            }
        ));
        assert_eq!(told_cols(&mut on_desktop), [120]);
        assert_eq!(told_cols(&mut on_phone), [0; 0], "the kept output says it");

        answer_to(&mut hub, phone, give_size(50)).await.unwrap();
        assert_eq!(told_cols(&mut on_phone), [120], "not the size it gave");
        assert_eq!(told_cols(&mut on_desktop), [120]);

        answer_to(&mut hub, phone, give_input("", false))
            .await
            .unwrap();
        answer_to(&mut hub, phone, give_input("l", false))
            .await
            .unwrap();
        assert_eq!(told_cols(&mut on_phone), [50], "once for both");
        assert_eq!(told_cols(&mut on_desktop), [50]);
        let written: Vec<Vec<u8>> = typed.try_iter().collect();
        assert_eq!(written, [b"l".to_vec()], "taking the lead types nothing");

        hub.handle(HubInput::ClientLeft { client: phone });
        assert_eq!(told_cols(&mut on_desktop), [120], "the phone left");
        assert_eq!(told_cols(&mut on_other), [0; 0], "it shows no terminal");
    }

    /// A client draws the output before the size at the old size, and the output after it at the
    /// new one.
    #[tokio::test]
    async fn a_size_goes_out_between_the_output_before_it_and_the_output_after_it() {
        let temp = tempfile::tempdir().unwrap();
        let (mut hub, _inputs, _agent, mut frames) = hub_with_machine_terminal(temp.path());

        hub.terminal_output(TerminalId::new(2), b"ls");
        answer(&mut hub, give_size(120)).await.unwrap();
        hub.terminal_output(TerminalId::new(2), b"ls");

        let output = |offset| TerminalChange::Output {
            offset,
            data: "bHM=".to_owned(),
        };
        let resized = TerminalChange::Resized {
            offset: 2,
            size: TerminalSize {
                cols: 120,
                rows: 24,
            },
        };
        assert_eq!(updates(&mut frames), [output(0), resized, output(2)]);
    }

    #[tokio::test]
    async fn a_detach_that_gives_the_size_back_tells_the_clients_that_still_show_the_terminal() {
        let temp = tempfile::tempdir().unwrap();
        let (mut hub, _inputs, _agent, mut on_desktop) = hub_with_machine_terminal(temp.path());
        let _typed = listening_shell(&mut hub);
        let (sender, mut on_phone) = mpsc::channel(32);
        let output_of = OutputOf::Attached(BTreeSet::new());
        let phone = hub.clients.add(sender, output_of);
        let detach = Request::TerminalDetach(TerminalParams {
            agent: None,
            terminal: TerminalId::new(2),
        });
        answer(&mut hub, give_size(120)).await.unwrap();
        for request in [
            attach(None, TerminalId::new(2)),
            give_size(50),
            give_input("l", false),
        ] {
            answer_to(&mut hub, phone, request).await.unwrap();
        }
        let typed = (told_cols(&mut on_desktop), told_cols(&mut on_phone));

        answer_to(&mut hub, phone, detach).await.unwrap();

        assert_eq!(typed, (vec![120, 120, 50], vec![120, 50]));
        assert_eq!(told_cols(&mut on_desktop), [120]);
        assert_eq!(told_cols(&mut on_phone), [0; 0], "it shows it no more");
    }

    /// Both clients show the terminal and answer its shell's query. The shell reads one answer.
    #[tokio::test]
    async fn the_shell_gets_the_answers_of_the_client_that_leads_alone() {
        let temp = tempfile::tempdir().unwrap();
        let (mut hub, _inputs, _agent, _frames) = hub_with_machine_terminal(temp.path());
        let typed = listening_shell(&mut hub);
        let desktop = hub.clients.push(mpsc::channel(16).0);
        let phone = hub.clients.push(mpsc::channel(16).0);
        for client in [desktop, phone] {
            answer_to(&mut hub, client, attach(None, TerminalId::new(2)))
                .await
                .unwrap();
        }

        for (client, data, answer) in [
            (phone, "phone 1", true),
            (desktop, "desktop 1", true),
            (phone, "ls", false),
            (desktop, "desktop 2", true),
            (phone, "phone 2", true),
        ] {
            answer_to(&mut hub, client, give_input(data, answer))
                .await
                .unwrap();
        }

        let read: Vec<String> = typed
            .try_iter()
            .map(|data| String::from_utf8(data).unwrap())
            .collect();
        assert_eq!(read, ["desktop 1", "ls", "phone 2"]);
    }

    /// The client's connection ends while the shell it asked for starts.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_client_that_left_before_its_terminal_opened_does_not_lead_it() {
        let temp = tempfile::tempdir().unwrap();
        let (mut hub, mut inputs, agent) = hub_with_agent(temp.path());
        let gone = hub.clients.push(mpsc::channel(16).0);
        let phone = hub.clients.push(mpsc::channel(16).0);
        let (reply, answered) = tokio::sync::oneshot::channel();

        hub.client_request(gone, open_request(agent), reply);
        hub.handle(HubInput::ClientLeft { client: gone });
        hub.await_answer(&mut inputs, answered).await.unwrap();

        let open = hub.terminals.open.values().next().unwrap();
        assert!(open.viewers.takes_answers_of(phone));
    }

    /// A request without an agent names one of the machine's terminals, and one with an agent
    /// names one of that agent's: any other reads as a closed terminal.
    #[tokio::test]
    async fn a_request_reaches_a_machine_terminal_only_without_an_agent() {
        let temp = tempfile::tempdir().unwrap();
        let (mut hub, _inputs, agent, mut frames) = hub_with_machine_terminal(temp.path());
        let closed = Some("This terminal is closed.".to_owned());
        let requests: [fn(Option<AgentId>, TerminalId) -> Request; 5] =
            [attach, resize_to_wide, type_ls, name_logs, close];

        for request in requests {
            assert_eq!(refusal(&mut hub, Some(agent), 2, request).await, closed);
            assert_eq!(refusal(&mut hub, None, 1, request).await, closed);
        }
        let attached = refusal(&mut hub, None, 2, attach).await;
        let resized = refusal(&mut hub, None, 2, resize_to_wide).await;
        let typed = refusal(&mut hub, None, 2, type_ls).await;
        let renamed = refusal(&mut hub, None, 2, name_logs).await;
        let listed = hub.terminals.list_machine();
        let closed_now = refusal(&mut hub, None, 2, close).await;

        assert_eq!(attached, None);
        assert_eq!(resized, None);
        assert_eq!(
            typed.as_deref(),
            Some("The terminal's shell ended."),
            "the input reached the ended shell"
        );
        assert_eq!(renamed, None);
        assert_eq!(
            listed
                .first()
                .and_then(|listed| listed.info.name.as_deref()),
            Some("logs")
        );
        assert_eq!(closed_now, None);
        assert!(hub.terminals.list_machine().is_empty());
        let agents: Vec<TerminalId> = hub
            .terminals
            .list(agent)
            .iter()
            .map(|info| info.terminal)
            .collect();
        assert_eq!(agents, [TerminalId::new(1)]);
        let sent = sent_updates(&mut frames);
        assert_eq!(
            sent,
            [
                TerminalUpdate {
                    agent: None,
                    terminal: TerminalId::new(2),
                    change: TerminalChange::Resized {
                        offset: 0,
                        size: WIDE
                    },
                },
                TerminalUpdate {
                    agent: None,
                    terminal: TerminalId::new(2),
                    change: TerminalChange::Renamed {
                        name: Some("logs".to_owned())
                    },
                },
                TerminalUpdate {
                    agent: None,
                    terminal: TerminalId::new(2),
                    change: TerminalChange::Closed,
                },
            ]
        );
    }

    #[tokio::test]
    async fn a_machine_terminals_output_and_exit_go_out_without_an_agent() {
        let temp = tempfile::tempdir().unwrap();
        let (mut hub, _inputs, agent, mut frames) = hub_with_machine_terminal(temp.path());

        hub.terminal_output(TerminalId::new(2), b"ls");
        hub.terminal_exited(TerminalId::new(2), Some(1));
        hub.terminal_output(TerminalId::new(1), b"ls");

        let sent = sent_updates(&mut frames);
        let named: Vec<(Option<AgentId>, TerminalId)> = sent
            .iter()
            .map(|update| (update.agent, update.terminal))
            .collect();
        assert_eq!(
            named,
            [
                (None, TerminalId::new(2)),
                (None, TerminalId::new(2)),
                (Some(agent), TerminalId::new(1)),
            ]
        );
        assert_eq!(
            sent.get(1).map(|update| &update.change),
            Some(&TerminalChange::Exited { code: Some(1) })
        );
    }

    /// Only an agent's own terminal can be shared with it, so an agent never reads one of the
    /// machine's.
    #[tokio::test]
    async fn a_machine_terminal_is_never_shared() {
        let temp = tempfile::tempdir().unwrap();
        let (mut hub, _inputs, agent, mut frames) = hub_with_machine_terminal(temp.path());

        let shared = answer(&mut hub, share(agent, 2, true)).await;
        let read_text = answer(&mut hub, read(agent, 2, 200)).await;
        let listed = hub.terminals.list_shared(agent);

        assert_eq!(shared.map_err(|error| error.code), Err(ErrorCode::NotFound));
        let read_text = read_text.unwrap_err();
        assert_eq!(read_text.code, ErrorCode::InvalidRequest);
        assert!(
            read_text
                .message
                .starts_with("Terminal 2 is not shared with you"),
            "{}",
            read_text.message
        );
        assert!(listed.is_empty(), "{listed:?}");
        assert!(updates(&mut frames).is_empty());
    }

    #[tokio::test]
    async fn removing_an_agent_closes_its_terminals_and_leaves_the_machines() {
        let temp = tempfile::tempdir().unwrap();
        let (mut hub, _inputs, agent, mut frames) = hub_with_machine_terminal(temp.path());

        let removed = answer(&mut hub, Request::AgentRemove(AgentParams { agent })).await;

        assert_eq!(removed, Ok(ResponseBody::Done));
        assert_eq!(
            machine_folders(&hub),
            [(TerminalId::new(2), temp.path().join("shop"))]
        );
        assert!(!hub.terminals.open.contains_key(&TerminalId::new(1)));
        assert_eq!(
            sent_updates(&mut frames),
            [TerminalUpdate {
                agent: Some(agent),
                terminal: TerminalId::new(1),
                change: TerminalChange::Closed,
            }]
        );
    }
}

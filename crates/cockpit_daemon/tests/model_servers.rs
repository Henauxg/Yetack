//! Model servers that a daemon starts, shares and stops, against a fake one, on Windows as on
//! Unix.

#![cfg(test)]

use std::net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::path::PathBuf;
use std::process::Command;
use std::time::{Duration, Instant};

use cockpit_client::{Connection, InAppLink, RequestError, Transport};
use cockpit_daemon::{ClaudeConfigSource, DaemonConfig, InAppDaemon};
use cockpit_protocol::{
    AgentId, AgentParams, AgentStatus, AgentSummary, Answer, AnswerParams, ApprovalAnswer,
    ApprovalDecision, ClaudeCommandLine, ErrorBody, ErrorCode, HistoryParams, ItemBody,
    ModelServerChangeParams, ModelServerChoice, ModelServerId, ModelServerParams,
    ModelServerSettings, ModelServerState, ModelServerStatus, ModelWait, ProfileChangeParams,
    ProfileId, Prompt, PromptDelivery, PromptParams, QueuedPromptParams, ReadyAddress,
    RenameParams, Request, ResponseBody, StartParams, StartedBy,
};
use serde_json::json;
use tempfile::TempDir;

const WAIT: Duration = Duration::from_secs(30);
const POLL: Duration = Duration::from_millis(50);
/// Two ACP profiles in the daemon's settings.
const PROFILE: u32 = 1;
const OTHER_PROFILE: u32 = 2;

struct Daemon {
    temp: TempDir,
    /// `None` while it is stopped.
    running: Option<(InAppDaemon, Connection)>,
    /// Dropped after the daemon, which can still start a server on it until then.
    port: ReservedPort,
}

/// Below the ports that Windows, Linux and macOS give to programs that ask for any port.
const FIRST_PORT: u16 = 20_000;
const LAST_PORT: u16 = 32_000;

/// A port that nothing listens on, and that no other test gets while this lives. The system can
/// give a port it chose to two tests at once, so a test holds the port after its own.
struct ReservedPort {
    number: u16,
    _next: TcpListener,
}

impl ReservedPort {
    /// Takes the first free port, starting at `first`.
    fn find(first: u16) -> Self {
        (first..LAST_PORT)
            .step_by(2)
            .find_map(|number| {
                let next = TcpListener::bind((Ipv4Addr::LOCALHOST, number + 1)).ok()?;
                let address = SocketAddr::from((Ipv4Addr::LOCALHOST, number));
                TcpListener::bind(address).ok()?;
                // Windows allows that bind beside a program that listens on every address.
                let limit = Duration::from_millis(100);
                let taken = TcpStream::connect_timeout(&address, limit).is_ok();
                (!taken).then_some(Self {
                    number,
                    _next: next,
                })
            })
            .expect("a free port")
    }
}

#[test]
fn two_tests_never_get_the_same_port() {
    let first = ReservedPort::find(FIRST_PORT);
    let second = ReservedPort::find(first.number);

    assert_ne!(first.number, second.number);
}

fn program(path: &str) -> String {
    // A command line reads a backslash as an escape.
    path.replace('\\', "/")
}

impl Daemon {
    /// With two profiles that run the fake agent, and no model server.
    async fn start() -> Self {
        let temp = tempfile::tempdir().unwrap();
        for folder in ["state", "work", "claude"] {
            std::fs::create_dir(temp.path().join(folder)).unwrap();
        }
        let profile = |id: u32, name: &str| {
            json!({
                "id": id, "name": name, "folder": temp.path().join(name), "credentials": "sign_in",
                "harness": "acp",
                "program": {"command": format!("'{}' acp", program(env!("CARGO_BIN_EXE_fake-acp")))},
            })
        };
        let added = [profile(PROFILE, "Local"), profile(OTHER_PROFILE, "Other")];
        let settings = json!({"accounts": {"next_account": 3, "added": added}});
        let file = temp.path().join("state/settings.json");
        std::fs::write(file, settings.to_string()).unwrap();
        let mut daemon = Self {
            temp,
            port: ReservedPort::find(FIRST_PORT),
            running: None,
        };
        daemon.run().await;
        daemon
    }

    /// With a server that `start` starts, which the first profile picks.
    async fn with_server(start: &str, stop: Option<&str>) -> (Self, ModelServerId) {
        let daemon = Self::start().await;
        let server = daemon.add(daemon.settings(start, stop)).await.unwrap();
        daemon.pick(PROFILE, server).await;
        (daemon, server)
    }

    fn folder(&self, name: &str) -> PathBuf {
        self.temp.path().join(name)
    }

    async fn run(&mut self) {
        let config = DaemonConfig {
            state_dir: self.folder("state"),
            claude_program: PathBuf::from(env!("CARGO_BIN_EXE_fake-claude")),
            codex_program: self.folder("no-codex"),
            claude_config_dir: self.folder("claude"),
            claude_config_source: ClaudeConfigSource::Home,
        };
        let (link, connections) = InAppLink::new();
        let daemon = InAppDaemon::start(config, connections).await.unwrap();
        let transport = Transport::InApp(link);
        let connect = Connection::connect(&transport, None);
        let (connection, _) = tokio::time::timeout(WAIT, connect).await.unwrap().unwrap();
        self.running = Some((daemon, connection));
    }

    /// Stops the daemon as the app does as it closes.
    fn stop(&mut self) {
        if let Some((daemon, _)) = self.running.take() {
            std::thread::spawn(move || daemon.shutdown(WAIT))
                .join()
                .unwrap();
        }
    }

    /// The daemon's own end does nothing for its servers, as when it is killed.
    fn die(&mut self) {
        if let Some((daemon, _)) = self.running.take() {
            std::thread::spawn(move || drop(daemon)).join().unwrap();
        }
    }

    fn command(&self, word: &str) -> ClaudeCommandLine {
        let program = program(env!("CARGO_BIN_EXE_fake-model"));
        let folder = self::program(&self.temp.path().display().to_string());
        let line = format!("'{program}' {word} {} '{folder}'", self.port.number);
        ClaudeCommandLine::parse(&line).unwrap().unwrap()
    }

    fn settings(&self, start: &str, stop: Option<&str>) -> ModelServerSettings {
        ModelServerSettings {
            name: "Coder".to_owned(),
            start: self.command(start),
            ready_address: ReadyAddress::parse(&format!(
                "http://127.0.0.1:{}/health",
                self.port.number
            ))
            .unwrap(),
            stop: stop.map(|word| self.command(word)),
            idle_minutes: None,
        }
    }

    async fn ask(&self, request: Request) -> Result<ResponseBody, ErrorBody> {
        let (_, connection) = self.running.as_ref().expect("the daemon runs");
        let answer = tokio::time::timeout(WAIT, connection.request(request));
        match answer.await.expect("an answer in time") {
            Ok(body) => Ok(body),
            Err(RequestError::Failed(error)) => Err(error),
            Err(error) => panic!("no answer: {error}"),
        }
    }

    async fn add(&self, settings: ModelServerSettings) -> Result<ModelServerId, ErrorBody> {
        match self.ask(Request::ModelServersAdd(settings)).await? {
            ResponseBody::ModelServer(status) => Ok(status.server.id),
            other => panic!("expected the server: {other:?}"),
        }
    }

    async fn pick(&self, profile: u32, server: ModelServerId) {
        self.choose(profile, ModelServerChoice::Server(server))
            .await
            .unwrap();
    }

    async fn choose(
        &self,
        profile: u32,
        choice: ModelServerChoice,
    ) -> Result<ResponseBody, ErrorBody> {
        self.ask(Request::ProfilesChange(ProfileChangeParams {
            profile: ProfileId::new(profile),
            name: None,
            credentials: None,
            program: None,
            model_server: Some(choice),
            model_server_login: None,
        }))
        .await
    }

    async fn servers(&self) -> Vec<ModelServerStatus> {
        match self.ask(Request::ModelServersList).await.unwrap() {
            ResponseBody::ModelServers { servers } => servers,
            other => panic!("expected the servers: {other:?}"),
        }
    }

    async fn state(&self) -> ModelServerState {
        self.servers().await[0].state.clone()
    }

    async fn until_state(
        &self,
        what: &str,
        reached: impl Fn(&ModelServerState) -> bool,
    ) -> ModelServerState {
        let started = Instant::now();
        loop {
            let state = self.state().await;
            if reached(&state) {
                return state;
            }
            assert!(started.elapsed() < WAIT, "never {what}: {state:?}");
            tokio::time::sleep(POLL).await;
        }
    }

    async fn until_running(&self) {
        self.until_state("running", |state| {
            matches!(state, ModelServerState::Running { .. })
        })
        .await;
    }

    async fn agent(&self, profile: u32, prompt: Option<&str>) -> AgentId {
        let params = StartParams {
            folder: self.folder("work"),
            title: None,
            model: None,
            effort: None,
            mode: None,
            prompt: prompt.map(text),
            profile: ProfileId::new(profile),
        };
        match self.ask(Request::AgentStart(params)).await.unwrap() {
            ResponseBody::AgentStarted { agent } => agent,
            other => panic!("expected AgentStarted: {other:?}"),
        }
    }

    async fn prompt(&self, agent: AgentId, prompt: &str) {
        let params = PromptParams {
            agent,
            prompt: text(prompt),
            delivery: PromptDelivery::Steer,
        };
        self.ask(Request::AgentPrompt(params)).await.unwrap();
    }

    /// What was said, in order: the user's messages after `> `, and notices after `! `.
    async fn said(&self, agent: AgentId) -> Vec<String> {
        let params = HistoryParams {
            agent,
            before: None,
            limit: 100,
        };
        let ResponseBody::History(page) = self.ask(Request::AgentHistory(params)).await.unwrap()
        else {
            panic!("expected the history");
        };
        page.items
            .iter()
            .filter_map(|item| match &item.body {
                ItemBody::UserMessage(message) => Some(format!("> {}", message.text)),
                ItemBody::AssistantText { markdown, .. } => Some(markdown.clone()),
                ItemBody::Notice { text, .. } => Some(format!("! {text}")),
                _ => None,
            })
            .collect()
    }

    async fn until_said(&self, agent: AgentId, wanted: &[&str]) {
        let started = Instant::now();
        loop {
            let said = self.said(agent).await;
            if said == wanted {
                return;
            }
            assert!(started.elapsed() < WAIT, "never {wanted:?}: {said:?}");
            tokio::time::sleep(POLL).await;
        }
    }

    /// The agent as a client that connects now sees it.
    async fn waiting(&self, agent: AgentId) -> Vec<String> {
        let details = Request::AgentDetails(AgentParams { agent });
        let ResponseBody::Details { details, .. } = self.ask(details).await.unwrap() else {
            panic!("expected the details");
        };
        let waiting = details.waiting_prompts.iter();
        waiting.map(|prompt| prompt.text.clone()).collect()
    }

    /// Follows the events until the agent's summary shows the wait.
    async fn until_wait(
        &mut self,
        agent: AgentId,
        what: &str,
        reached: impl Fn(&AgentSummary) -> bool,
    ) {
        use cockpit_protocol::Event;

        let (_, connection) = self.running.as_mut().expect("the daemon runs");
        loop {
            let next = tokio::time::timeout(WAIT, connection.next_event()).await;
            let record = next.unwrap_or_else(|_| panic!("never {what}"));
            if let Event::AgentUpdated(summary) | Event::AgentAdded(summary) =
                record.expect("the connection is open").event
                && summary.id == agent
                && reached(&summary)
            {
                return;
            }
        }
    }

    /// How many times the server started.
    fn runs(&self) -> usize {
        std::fs::read_to_string(self.folder("runs"))
            .map(|runs| runs.lines().count())
            .unwrap_or_default()
    }

    fn answers(&self) -> bool {
        TcpStream::connect(("127.0.0.1", self.port.number)).is_ok()
    }

    /// Until the server answers and is on record.
    async fn until_loading(&self) {
        let record = self.folder("state").join("model-servers.json");
        let started = Instant::now();
        while !self.answers()
            || !std::fs::read_to_string(&record).is_ok_and(|text| text.contains("Coder"))
        {
            assert!(started.elapsed() < WAIT, "the server never loads");
            tokio::time::sleep(POLL).await;
        }
    }

    async fn until_quiet(&self) {
        let started = Instant::now();
        while self.answers() {
            assert!(started.elapsed() < WAIT, "the server still answers");
            tokio::time::sleep(POLL).await;
        }
    }
}

impl Drop for Daemon {
    /// A server that a test left alone.
    fn drop(&mut self) {
        if self.answers() {
            let folder = self.temp.path().display().to_string();
            let _ = Command::new(env!("CARGO_BIN_EXE_fake-model"))
                .args(["stop", &self.port.number.to_string(), &folder])
                .status();
        }
    }
}

fn text(text: &str) -> Prompt {
    Prompt {
        text: text.to_owned(),
        images: Vec::new(),
    }
}

/// Listing, opening an agent and picking the server start nothing.
#[tokio::test]
async fn the_first_message_starts_the_server_and_waits_for_it() {
    let (mut daemon, _) = Daemon::with_server("serve", None).await;
    let agent = daemon.agent(PROFILE, None).await;
    let before = daemon.state().await;
    std::fs::write(daemon.folder("loading"), "").unwrap();

    daemon.prompt(agent, "Hello").await;
    daemon
        .until_wait(agent, "waiting", |agent| {
            matches!(agent.model_wait, Some(ModelWait::Starting { .. }))
        })
        .await;
    daemon.prompt(agent, "Again").await;
    let while_loading = (daemon.said(agent).await, daemon.waiting(agent).await);
    std::fs::remove_file(daemon.folder("loading")).unwrap();
    daemon.until_running().await;

    daemon
        .until_said(agent, &["> Hello", "Echo: Hello", "> Again", "Echo: Again"])
        .await;
    assert_eq!(before, ModelServerState::Stopped);
    assert_eq!(
        while_loading,
        (Vec::new(), vec!["Hello".to_owned(), "Again".to_owned()])
    );
    assert_eq!(daemon.runs(), 1);
}

/// It goes to the background and keeps the command's output open.
#[tokio::test]
async fn a_start_command_that_ends_leaves_its_server_running() {
    let (daemon, server) = Daemon::with_server("start", None).await;
    let agent = daemon.agent(PROFILE, Some("Hello")).await;
    daemon.until_said(agent, &["> Hello", "Echo: Hello"]).await;

    let stop = Request::ModelServersStop(ModelServerParams { server });
    daemon.ask(stop).await.unwrap();
    daemon
        .until_state("stopped", |state| *state == ModelServerState::Stopped)
        .await;

    assert!(!daemon.answers(), "it ended without a stop command");
    // The next message starts it again.
    daemon.prompt(agent, "Again").await;
    daemon
        .until_said(agent, &["> Hello", "Echo: Hello", "> Again", "Echo: Again"])
        .await;
    assert_eq!(daemon.runs(), 2);
}

/// The second message comes once the server's start was told.
#[tokio::test]
async fn an_agent_that_joins_a_start_shows_that_it_waits() {
    let (mut daemon, _) = Daemon::with_server("serve", None).await;
    std::fs::write(daemon.folder("loading"), "").unwrap();
    let starts =
        |agent: &AgentSummary| matches!(agent.model_wait, Some(ModelWait::Starting { .. }));
    let first = daemon.agent(PROFILE, Some("One")).await;
    daemon.until_wait(first, "waiting", starts).await;

    let second = daemon.agent(PROFILE, Some("Two")).await;

    daemon.until_wait(second, "waiting too", starts).await;
}

#[tokio::test]
async fn two_profiles_share_one_server() {
    let (daemon, server) = Daemon::with_server("serve", Some("stop")).await;
    daemon.pick(OTHER_PROFILE, server).await;

    let first = daemon.agent(PROFILE, Some("One")).await;
    let second = daemon.agent(OTHER_PROFILE, Some("Two")).await;

    daemon.until_said(first, &["> One", "Echo: One"]).await;
    daemon.until_said(second, &["> Two", "Echo: Two"]).await;
    assert_eq!(daemon.runs(), 1);
}

#[tokio::test]
async fn a_server_that_does_not_start_keeps_the_message() {
    let (mut daemon, server) = Daemon::with_server("fail", None).await;
    let agent = daemon.agent(PROFILE, Some("Hello")).await;
    daemon
        .until_wait(agent, "failed", |agent| {
            matches!(agent.model_wait, Some(ModelWait::Failed(_)))
                && agent.status == AgentStatus::Idle
        })
        .await;
    let ModelServerState::Failed(failure) = daemon.state().await else {
        panic!("it failed");
    };
    let kept = daemon.waiting(agent).await;

    let settings = daemon.settings("serve", None);
    let change = ModelServerChangeParams { server, settings };
    daemon
        .ask(Request::ModelServersChange(change))
        .await
        .unwrap();
    let start = Request::ModelServersStart(ModelServerParams { server });
    daemon.ask(start).await.unwrap();

    daemon.until_said(agent, &["> Hello", "Echo: Hello"]).await;
    assert_eq!(failure.reason, "The start command ended with code 3");
    assert!(failure.output.contains("not enough memory"), "{failure:?}");
    assert_eq!(kept, ["Hello"]);
}

/// The daemon gives no input.
#[tokio::test]
async fn a_command_that_asks_a_question_fails_at_once() {
    let (daemon, _) = Daemon::with_server("ask", None).await;
    daemon.agent(PROFILE, Some("Hello")).await;

    let failed = daemon
        .until_state("failed", |state| {
            matches!(state, ModelServerState::Failed(_))
        })
        .await;

    let ModelServerState::Failed(failure) = failed else {
        panic!("it failed");
    };
    assert_eq!(failure.output, "Start anyway?");
}

#[tokio::test]
async fn a_message_taken_back_waits_for_nothing() {
    let (mut daemon, _) = Daemon::with_server("fail", None).await;
    let agent = daemon.agent(PROFILE, Some("Hello")).await;
    daemon
        .until_wait(agent, "failed", |agent| {
            matches!(agent.model_wait, Some(ModelWait::Failed(_)))
        })
        .await;
    let details = Request::AgentDetails(AgentParams { agent });
    let ResponseBody::Details { details, .. } = daemon.ask(details).await.unwrap() else {
        panic!("expected the details");
    };

    let prompt = details.waiting_prompts[0].id;
    let cancel = Request::AgentCancelQueued(QueuedPromptParams { agent, prompt });
    daemon.ask(cancel).await.unwrap();

    daemon
        .until_wait(agent, "no wait", |agent| agent.model_wait.is_none())
        .await;
    assert!(daemon.said(agent).await.is_empty());
}

/// The name goes to the program with the messages, and nothing would send it.
#[tokio::test]
async fn a_message_taken_back_leaves_no_wait_when_the_agent_got_a_name_meanwhile() {
    let (mut daemon, server) = Daemon::with_server("fail", None).await;
    daemon.pick(0, server).await;
    let agent = daemon.agent(0, Some("Hello")).await;
    daemon
        .until_wait(agent, "failed", |agent| {
            matches!(agent.model_wait, Some(ModelWait::Failed(_)))
        })
        .await;
    let rename = Request::AgentRename(RenameParams {
        agent,
        title: "Checkout".to_owned(),
    });
    daemon.ask(rename).await.unwrap();
    let details = Request::AgentDetails(AgentParams { agent });
    let ResponseBody::Details { details, .. } = daemon.ask(details).await.unwrap() else {
        panic!("expected the details");
    };

    let prompt = details.waiting_prompts[0].id;
    let cancel = Request::AgentCancelQueued(QueuedPromptParams { agent, prompt });
    daemon.ask(cancel).await.unwrap();

    daemon
        .until_wait(agent, "no wait", |agent| agent.model_wait.is_none())
        .await;
}

/// The daemon neither starts nor stops it.
#[tokio::test]
async fn a_server_that_already_runs_stays_the_users() {
    let (mut daemon, server) = Daemon::with_server("fail", None).await;
    let folder = daemon.temp.path().display().to_string();
    let port = daemon.port.number.to_string();
    let mut own = Command::new(env!("CARGO_BIN_EXE_fake-model"))
        .args(["serve", &port, &folder])
        .spawn()
        .unwrap();
    let started = Instant::now();
    while !daemon.answers() {
        assert!(started.elapsed() < WAIT, "the test's own server runs");
        tokio::time::sleep(POLL).await;
    }

    let agent = daemon.agent(PROFILE, Some("Hello")).await;
    daemon.until_said(agent, &["> Hello", "Echo: Hello"]).await;
    let state = daemon.state().await;
    let stop = Request::ModelServersStop(ModelServerParams { server });
    let refused = daemon.ask(stop).await.unwrap_err();
    daemon.stop();

    assert!(matches!(
        state,
        ModelServerState::Running {
            started_by: StartedBy::User,
            ..
        }
    ));
    assert!(refused.message.contains("did not start"), "{refused:?}");
    assert!(daemon.answers(), "it outlives the daemon");
    own.kill().unwrap();
    own.wait().unwrap();
}

/// The daemon cannot stop such a server, so it must not ask for a stop first.
#[tokio::test]
async fn a_server_the_user_started_can_be_changed_and_removed() {
    let (daemon, server) = Daemon::with_server("fail", None).await;
    let folder = daemon.temp.path().display().to_string();
    let mut own = Command::new(env!("CARGO_BIN_EXE_fake-model"))
        .args(["serve", &daemon.port.number.to_string(), &folder])
        .spawn()
        .unwrap();
    let started = Instant::now();
    while !daemon.answers() {
        assert!(started.elapsed() < WAIT, "the test's own server runs");
        tokio::time::sleep(POLL).await;
    }
    let agent = daemon.agent(PROFILE, Some("Hello")).await;
    daemon.until_said(agent, &["> Hello", "Echo: Hello"]).await;
    own.kill().unwrap();
    own.wait().unwrap();

    let settings = daemon.settings("serve", None);
    let change = ModelServerChangeParams { server, settings };
    let changed = daemon.ask(Request::ModelServersChange(change)).await;
    let state = daemon.state().await;
    daemon
        .choose(PROFILE, ModelServerChoice::None)
        .await
        .unwrap();
    let remove = Request::ModelServersRemove(ModelServerParams { server });
    let removed = daemon.ask(remove).await;

    assert!(changed.is_ok(), "{changed:?}");
    assert_eq!(state, ModelServerState::Stopped, "of the new command");
    assert_eq!(removed, Ok(ResponseBody::Done));
}

/// Each turn asks the address, whatever the daemon knows.
#[tokio::test]
async fn a_server_that_died_starts_again_for_the_next_message() {
    let (daemon, _) = Daemon::with_server("serve", None).await;
    let agent = daemon.agent(PROFILE, Some("Hello")).await;
    daemon.until_said(agent, &["> Hello", "Echo: Hello"]).await;

    let folder = daemon.temp.path().display().to_string();
    Command::new(env!("CARGO_BIN_EXE_fake-model"))
        .args(["stop", &daemon.port.number.to_string(), &folder])
        .status()
        .unwrap();
    daemon.until_quiet().await;
    daemon.prompt(agent, "Again").await;

    daemon
        .until_said(agent, &["> Hello", "Echo: Hello", "> Again", "Echo: Again"])
        .await;
    assert_eq!(daemon.runs(), 2);
}

#[tokio::test]
async fn the_daemons_end_stops_its_servers() {
    for (start, stop) in [("serve", None), ("start", None), ("start", Some("stop"))] {
        let (mut daemon, _) = Daemon::with_server(start, stop).await;
        let agent = daemon.agent(PROFILE, Some("Hello")).await;
        daemon.until_said(agent, &["> Hello", "Echo: Hello"]).await;

        daemon.stop();

        assert!(!daemon.answers(), "{start} {stop:?}");
        daemon.run().await;
        assert_eq!(daemon.state().await, ModelServerState::Stopped);
    }
}

/// No agent of the next daemon would stop it.
#[tokio::test]
async fn the_daemons_end_stops_a_server_that_still_loads() {
    for (start, stop) in [("serve", None), ("start", Some("stop"))] {
        let (mut daemon, _) = Daemon::with_server(start, stop).await;
        std::fs::write(daemon.folder("loading"), "").unwrap();
        daemon.agent(PROFILE, Some("Hello")).await;
        daemon.until_loading().await;

        daemon.stop();

        assert!(!daemon.answers(), "{start} {stop:?}");
    }
}

/// On Windows, the server ends with the daemon, whatever ends it.
#[cfg(unix)]
#[tokio::test]
async fn the_next_daemon_takes_over_a_server_that_still_loads() {
    let (mut daemon, _) = Daemon::with_server("serve", None).await;
    std::fs::write(daemon.folder("loading"), "").unwrap();
    daemon.agent(PROFILE, Some("Hello")).await;
    daemon.until_loading().await;

    daemon.die();
    daemon.run().await;
    daemon
        .until_state("starting", |state| {
            matches!(state, ModelServerState::Starting { .. })
        })
        .await;
    std::fs::remove_file(daemon.folder("loading")).unwrap();
    let state = daemon
        .until_state("running", |state| {
            matches!(state, ModelServerState::Running { .. })
        })
        .await;

    assert!(matches!(
        state,
        ModelServerState::Running {
            started_by: StartedBy::Yetack,
            ..
        }
    ));
    assert_eq!(daemon.runs(), 1);
}

/// On Windows, the server ends with the daemon, whatever ends it.
#[tokio::test]
async fn the_next_daemon_takes_over_what_a_dead_one_left() {
    let (mut daemon, server) = Daemon::with_server("start", Some("stop")).await;
    let agent = daemon.agent(PROFILE, Some("Hello")).await;
    daemon.until_said(agent, &["> Hello", "Echo: Hello"]).await;

    daemon.die();
    if cfg!(windows) {
        daemon.until_quiet().await;
        daemon.run().await;
        daemon
            .until_state("stopped", |state| *state == ModelServerState::Stopped)
            .await;
        return;
    }
    assert!(daemon.answers(), "it outlives a daemon that dies");
    daemon.run().await;
    let state = daemon
        .until_state("running", |state| {
            matches!(state, ModelServerState::Running { .. })
        })
        .await;
    assert!(matches!(
        state,
        ModelServerState::Running {
            started_by: StartedBy::Yetack,
            ..
        }
    ));
    let stop = Request::ModelServersStop(ModelServerParams { server });
    daemon.ask(stop).await.unwrap();
    daemon
        .until_state("stopped", |state| *state == ModelServerState::Stopped)
        .await;
    assert!(!daemon.answers());
}

/// A process that leaves the group of its start command cannot be ended without a stop command.
#[cfg(unix)]
#[tokio::test]
async fn a_server_that_survives_its_stop_says_so() {
    let daemon = Daemon::start().await;
    let program = env!("CARGO_BIN_EXE_fake-model");
    let folder = daemon.temp.path().display();
    let line = format!(
        "setsid -f '{program}' serve {} '{folder}'",
        daemon.port.number
    );
    let settings = ModelServerSettings {
        start: ClaudeCommandLine::parse(&line).unwrap().unwrap(),
        ..daemon.settings("serve", None)
    };
    let server = daemon.add(settings).await.unwrap();
    daemon.pick(PROFILE, server).await;
    let agent = daemon.agent(PROFILE, Some("Hello")).await;
    daemon.until_said(agent, &["> Hello", "Echo: Hello"]).await;

    let stop = Request::ModelServersStop(ModelServerParams { server });
    daemon.ask(stop).await.unwrap();

    let state = daemon
        .until_state("still running", |state| {
            matches!(
                state,
                ModelServerState::Running {
                    stop_failed: Some(_),
                    ..
                }
            )
        })
        .await;
    let ModelServerState::Running { stop_failed, .. } = state else {
        panic!("it runs");
    };
    assert!(stop_failed.unwrap().contains("Add a stop command"));
    // The user does as told.
    let settings = ModelServerSettings {
        start: ClaudeCommandLine::parse(&line).unwrap().unwrap(),
        ..daemon.settings("serve", Some("stop"))
    };
    let change = ModelServerChangeParams { server, settings };
    daemon
        .ask(Request::ModelServersChange(change))
        .await
        .unwrap();
    let stop = Request::ModelServersStop(ModelServerParams { server });
    daemon.ask(stop).await.unwrap();
    daemon
        .until_state("stopped", |state| *state == ModelServerState::Stopped)
        .await;
    assert!(!daemon.answers());
}

#[tokio::test]
async fn a_server_in_use_keeps_its_commands_and_its_place() {
    let (daemon, server) = Daemon::with_server("serve", None).await;
    let agent = daemon.agent(PROFILE, Some("Hello")).await;
    daemon.until_said(agent, &["> Hello", "Echo: Hello"]).await;

    let renamed = ModelServerSettings {
        name: "Coder Large".to_owned(),
        idle_minutes: Some(5),
        ..daemon.settings("serve", None)
    };
    let change =
        |settings| Request::ModelServersChange(ModelServerChangeParams { server, settings });
    let new_name = daemon.ask(change(renamed)).await;
    let new_command = daemon.ask(change(daemon.settings("start", None))).await;
    let remove = Request::ModelServersRemove(ModelServerParams { server });
    let removed = daemon.ask(remove).await;
    let unknown = ModelServerChoice::Server(ModelServerId::new(9));
    let missing = daemon.choose(PROFILE, unknown).await;

    assert!(new_name.is_ok(), "{new_name:?}");
    assert!(new_command.unwrap_err().message.contains("stop it before"));
    assert!(
        removed
            .unwrap_err()
            .message
            .contains("model server of Local")
    );
    assert_eq!(missing.unwrap_err().code, ErrorCode::NotFound);
}

/// The profile that waited for a server needs none any more.
#[tokio::test]
async fn a_profile_that_drops_its_server_sends_what_waited() {
    let (mut daemon, _) = Daemon::with_server("fail", None).await;
    let agent = daemon.agent(PROFILE, Some("Hello")).await;
    daemon
        .until_wait(agent, "failed", |agent| {
            matches!(agent.model_wait, Some(ModelWait::Failed(_)))
        })
        .await;

    daemon
        .choose(PROFILE, ModelServerChoice::None)
        .await
        .unwrap();

    daemon.until_said(agent, &["> Hello", "Echo: Hello"]).await;
}

/// An approval that waits is no new turn.
#[tokio::test]
async fn an_answer_goes_on_with_its_turn() {
    let (mut daemon, _) = Daemon::with_server("serve", None).await;
    let agent = daemon.agent(PROFILE, Some("approve")).await;
    daemon
        .until_wait(agent, "an approval", |agent| {
            agent.status == AgentStatus::NeedsYou
        })
        .await;
    let params = HistoryParams {
        agent,
        before: None,
        limit: 100,
    };
    let ResponseBody::History(page) = daemon.ask(Request::AgentHistory(params)).await.unwrap()
    else {
        panic!("expected the history");
    };
    let mut items = page.items.iter();
    let pending = items
        .find_map(|item| match &item.body {
            ItemBody::Approval(approval) => Some(approval.pending.clone()),
            _ => None,
        })
        .unwrap();

    let answer = Request::AgentAnswer(AnswerParams {
        agent,
        pending,
        answer: Answer::Approval(ApprovalAnswer {
            decision: ApprovalDecision::Allow,
            message: None,
            always: None,
        }),
    });
    daemon.ask(answer).await.unwrap();

    daemon
        .until_wait(agent, "the end", |agent| agent.status == AgentStatus::Idle)
        .await;
    assert_eq!(daemon.runs(), 1);
}

/// Claude Code goes on with a turn that the daemon's end cut off, without a message.
#[tokio::test]
async fn a_turn_that_was_cut_off_waits_for_the_server_and_an_idle_agent_does_not() {
    for (prompt, runs) in [("slow", 2), ("Hello", 1)] {
        let (mut daemon, server) = Daemon::with_server("serve", None).await;
        daemon.pick(0, server).await;
        let agent = daemon.agent(0, Some(prompt)).await;
        let status = if prompt == "slow" {
            AgentStatus::Working
        } else {
            AgentStatus::Idle
        };
        daemon
            .until_wait(agent, "the turn", |agent| {
                // Without a session, there is no turn to go on with.
                agent.session.is_some() && agent.status == status
            })
            .await;
        if prompt == "Hello" {
            daemon.until_said(agent, &["> Hello", "Echo: Hello"]).await;
        }
        daemon.stop();

        daemon.run().await;

        if runs == 2 {
            daemon.until_running().await;
        } else {
            // The daemon resumed its agents before it takes a request, and says whether it starts
            // the server.
            let stop = Request::ModelServersStop(ModelServerParams { server });
            let refused = daemon.ask(stop).await.unwrap_err();
            assert!(refused.message.contains("did not start"), "{refused:?}");
            assert_eq!(daemon.state().await, ModelServerState::Stopped);
        }
        assert_eq!(daemon.runs(), runs, "{prompt}");
    }
}

/// The daemon restarts again before the model is there.
#[tokio::test]
async fn a_turn_that_was_cut_off_waits_again_after_a_second_restart() {
    let (mut daemon, server) = Daemon::with_server("serve", None).await;
    daemon.pick(0, server).await;
    let agent = daemon.agent(0, Some("slow")).await;
    daemon
        .until_wait(agent, "the turn", |agent| {
            agent.session.is_some() && agent.status == AgentStatus::Working
        })
        .await;
    std::fs::write(daemon.folder("loading"), "").unwrap();
    let starting = |state: &ModelServerState| matches!(state, ModelServerState::Starting { .. });

    daemon.stop();
    daemon.run().await;
    daemon.until_state("starting", starting).await;
    daemon.stop();
    daemon.run().await;

    daemon.until_state("starting again", starting).await;
    std::fs::remove_file(daemon.folder("loading")).unwrap();
    daemon.until_running().await;
}

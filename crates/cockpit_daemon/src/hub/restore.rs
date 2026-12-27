//! The state a restarted daemon reads back: its id, `agents.json`, `settings.json`, the event logs
//! and the agents' latest details.

use std::collections::{BTreeMap, HashMap};
use std::path::Path;

use cockpit_protocol::{
    AgentDetails, AgentId, AgentSummary, DaemonId, Event, ItemId, PlanUsage, ProfileId, Seq,
    SessionUse, SlashCommand, TranscriptItem,
};

use crate::harness::{Harness, HarnessKind};
use crate::hub::agents::initial_summary;
use crate::hub::errors;
use crate::sessions;
use crate::store::{
    AgentRecord, AgentsFile, DaemonSettings, EventLogs, LatestDetails, LogName, StateDir,
    StoreError, TakenUp, details_path, for_each_event, load_or_make_daemon_id, move_details_out,
    read_latest_details,
};
use crate::transcript::AgentView;

/// An agent read back from the state, with its view and its harness.
pub(crate) struct RestoredAgent {
    pub(crate) record: AgentRecord,
    pub(crate) view: AgentView,
    pub(crate) harness: Harness,
}

pub(crate) struct Restored {
    pub(crate) daemon_id: DaemonId,
    pub(crate) agents: Vec<RestoredAgent>,
    pub(crate) next_agent: AgentId,
    pub(crate) replay_floor: Option<Seq>,
    pub(crate) settings: DaemonSettings,
    /// Each profile's plan usage, once one of its agents reported it.
    pub(crate) plan_usage: BTreeMap<ProfileId, PlanUsage>,
    /// The last sequence number in the logs, the details or the replay floor, which numbering
    /// continues from.
    pub(crate) last_seq: Option<Seq>,
    /// Each agent's latest details, which a replay sends in place of the older ones.
    pub(crate) details: BTreeMap<AgentId, LatestDetails>,
}

/// What one agent's log says, once its events are applied in order.
#[derive(Default)]
struct LoggedAgent {
    summary: Option<AgentSummary>,
    /// The details a log still holds, when moving them out failed, with their sequence number.
    details: Option<(Seq, AgentDetails)>,
    commands: Vec<SlashCommand>,
    items: BTreeMap<ItemId, TranscriptItem>,
}

/// `default_folder` is the default profile's Claude Code folder. A profile's folder holds the
/// session files that agents made from past sessions read again.
pub(crate) fn restore(state: &StateDir, default_folder: &Path) -> Result<Restored, StoreError> {
    let file = AgentsFile::load(&state.agents_file())?;
    let settings = DaemonSettings::load(&state.settings_file())?;
    let mut last_seq: Option<Seq> = None;
    let mut plan_usage: BTreeMap<ProfileId, PlanUsage> = BTreeMap::new();
    let mut logged: HashMap<AgentId, LoggedAgent> = HashMap::new();
    let logs = EventLogs::new(state.events(), state.details()).list()?;
    // An older daemon logged every details change: they move out of the logs once.
    for (log, path) in &logs {
        if let LogName::Agent(agent) = log
            && let Err(error) = move_details_out(path, &details_path(&state.details(), *agent))
        {
            tracing::warn!(error = %errors::chain(&error), "cannot move the details out of a log");
        }
    }
    for (log, path) in logs {
        for_each_event(&path, |record| {
            last_seq = last_seq.max(Some(record.seq));
            match log {
                LogName::Daemon => match record.event {
                    Event::PlanUsageChanged(usage) => {
                        plan_usage.insert(ProfileId::DEFAULT, usage);
                    }
                    Event::ProfilePlanUsageChanged(changed) => {
                        plan_usage.insert(changed.profile, changed.usage);
                    }
                    _ => {}
                },
                LogName::Agent(agent) => logged
                    .entry(agent)
                    .or_default()
                    .apply(record.seq, record.event),
            }
        })?;
    }
    let mut details: BTreeMap<AgentId, LatestDetails> = BTreeMap::new();
    for (agent, latest) in read_latest_details(&state.details())? {
        last_seq = last_seq.max(Some(latest.seq));
        details.insert(agent, latest);
    }
    let ttl = settings.prompt_cache_ttl();
    let agents: Vec<RestoredAgent> = file
        .agents
        .into_iter()
        .map(|record| {
            let logged = logged.remove(&record.id).unwrap_or_default();
            let mut summary = logged.summary.unwrap_or_else(|| initial_summary(&record));
            // The record is the reference for what a client chose.
            summary.title = record.title.clone();
            summary.folder = record.folder.clone();
            summary.position = record.position;
            summary.profile = record.profile;
            summary.harness = record.harness;
            summary.task = record.task;
            summary.mark = record.mark;
            let items: Vec<TranscriptItem> = logged.items.into_values().collect();
            let saved = details.get(&record.id);
            let agent_details = match (logged.details, saved) {
                (Some((seq, logged)), Some(saved)) if seq > saved.seq => logged,
                (_, Some(saved)) => saved.details.clone(),
                (Some((_, logged)), None) => logged,
                (None, None) => AgentDetails::default(),
            };
            let mut view = AgentView::restore(summary, agent_details, logged.commands, items);
            let harness = Harness::restored(
                HarnessKind::from(record.harness),
                ttl,
                view.summary().cost,
                &record.subagent_calls,
            );
            // Set on the built view: when the logged summary lacks it, the next publish sends it.
            view.set_session_use(SessionUse::from(record.resume_as));
            let profile = settings.profiles.get(record.profile, default_folder);
            if let (Some(file), Some(profile)) = (&record.past, profile) {
                view.show_past(sessions::past_items(&profile.folder, &record.folder, file));
            }
            if record.taken_up == Some(TakenUp::ToShow) {
                view.await_past();
            }
            harness.classify_tool_calls(&mut view);
            RestoredAgent {
                record,
                view,
                harness,
            }
        })
        .collect();
    Ok(Restored {
        daemon_id: load_or_make_daemon_id(&state.daemon_id_file()),
        agents,
        next_agent: file.next_agent,
        replay_floor: file.replay_floor,
        settings,
        plan_usage,
        // The floor may name an event clients saw but no log holds.
        last_seq: last_seq.max(file.replay_floor),
        details,
    })
}

impl LoggedAgent {
    fn apply(&mut self, seq: Seq, event: Event) {
        match event {
            Event::AgentAdded(summary) | Event::AgentUpdated(summary) => {
                self.summary = Some(summary);
            }
            Event::TranscriptAppended { item, .. } | Event::TranscriptChanged { item, .. } => {
                self.items.insert(item.id, item);
            }
            Event::DetailsChanged { details, .. } => self.details = Some((seq, details)),
            Event::CommandsChanged { commands, .. } => self.commands = commands,
            Event::DetailsUpdated { .. }
            | Event::AgentRemoved { .. }
            | Event::PlanUsageChanged(_)
            | Event::SettingsChanged(_)
            | Event::ProfilePlanUsageChanged(_)
            | Event::ProfileSpendChanged { .. }
            | Event::ProfileSignInEnded { .. }
            | Event::ProfilesChanged { .. }
            | Event::ClaudeCommandChanged { .. } => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use cockpit_protocol::{
        AgentStatus, EffortSource, EventRecord, Frame, HarnessVersion, ItemBody, Mark, NoticeKind,
        Position, ServerMessage, SessionId, Settings, TaskListItem, TaskStatus, Timestamp,
        ToolKind,
    };

    use crate::store::{PastFile, ResumeAs};

    use super::*;

    fn record(id: u32) -> AgentRecord {
        AgentRecord {
            id: AgentId::new(id),
            title: format!("Agent {id}"),
            folder: PathBuf::from("/srv/work"),
            session: None,
            model: None,
            effort: None,
            mode: None,
            running: true,
            started_at: Timestamp::from_unix_millis(0),
            past: None,
            position: Position::default(),
            process: None,
            profile: ProfileId::DEFAULT,
            harness: cockpit_protocol::HarnessKind::ClaudeCode,
            mark: Mark::Unmarked,
            resume_as: ResumeAs::Same,
            task: None,
            named: false,
            taken_up: None,
            options: Vec::new(),
            subagent_calls: Vec::new(),
        }
    }

    fn notice(id: u32, text: &str) -> TranscriptItem {
        TranscriptItem {
            id: ItemId::new(id),
            parent: None,
            body: ItemBody::Notice {
                text: text.to_owned(),
                detail: None,
                kind: NoticeKind::Plain,
            },
        }
    }

    fn log(logs: &mut EventLogs, name: LogName, seq: u64, event: Event) {
        let frame = Frame::encode(&ServerMessage::Event(EventRecord {
            seq: Seq::new(seq),
            event,
        }))
        .unwrap();
        logs.append(name, &frame).unwrap();
    }

    #[test]
    fn rebuilds_the_agents_and_continues_the_numbering() {
        let temp = tempfile::tempdir().unwrap();
        let state = StateDir::create(temp.path()).unwrap();
        AgentsFile {
            next_agent: AgentId::new(3),
            replay_floor: None,
            agents: vec![record(1), record(2)],
        }
        .save(&state.agents_file())
        .unwrap();
        let mut logs = EventLogs::new(state.events(), state.details());
        let agent = LogName::Agent(AgentId::new(1));
        let mut summary = initial_summary(&record(1));
        summary.turns = 4;
        log(&mut logs, agent, 1, Event::AgentAdded(summary.clone()));
        log(
            &mut logs,
            agent,
            2,
            Event::TranscriptAppended {
                agent: AgentId::new(1),
                item: notice(1, "first"),
            },
        );
        log(
            &mut logs,
            LogName::Daemon,
            3,
            Event::SettingsChanged(Settings::default()),
        );
        log(
            &mut logs,
            agent,
            4,
            Event::TranscriptChanged {
                agent: AgentId::new(1),
                item: notice(1, "changed"),
            },
        );
        log(
            &mut logs,
            LogName::Daemon,
            5,
            Event::PlanUsageChanged(PlanUsage::default()),
        );

        let restored = restore(&state, &temp.path().join("claude")).unwrap();

        assert_eq!(restored.last_seq, Some(Seq::new(5)));
        assert_eq!(restored.next_agent, AgentId::new(3));
        let first = &restored.agents[0].view;
        assert_eq!(first.summary().turns, 4);
        assert_eq!(first.summary().status, AgentStatus::Exited);
        assert_eq!(first.items(), [notice(1, "changed")]);
        let second = &restored.agents[1].view;
        assert_eq!(second.summary().title, "Agent 2");
        assert!(second.items().is_empty());
    }

    /// A daemon killed as it logged the past of a session may have logged a part of it: the next
    /// start brings all of it again, under the same ids.
    #[test]
    fn a_past_that_did_not_all_show_shows_whole_after_the_next_start() {
        let temp = tempfile::tempdir().unwrap();
        let state = StateDir::create(temp.path()).unwrap();
        let taken_up = AgentRecord {
            harness: cockpit_protocol::HarnessKind::Acp,
            session: Some(SessionId::new("session-a".to_owned())),
            taken_up: Some(TakenUp::ToShow),
            ..record(1)
        };
        AgentsFile {
            next_agent: AgentId::new(2),
            replay_floor: None,
            agents: vec![taken_up],
        }
        .save(&state.agents_file())
        .unwrap();
        let mut logs = EventLogs::new(state.events(), state.details());
        for (seq, item) in [(1, notice(2002, "own")), (2, notice(1999, "one"))] {
            let agent = AgentId::new(1);
            let event = Event::TranscriptAppended { agent, item };
            log(&mut logs, LogName::Agent(agent), seq, event);
        }

        let mut restored = restore(&state, &temp.path().join("claude")).unwrap();
        let view = &mut restored.agents[0].view;
        let past = [
            notice(1999, "one"),
            notice(2000, "two"),
            notice(2001, "three"),
        ];
        view.add_past(past.to_vec());

        assert_eq!(view.items(), [&past[..], &[notice(2002, "own")]].concat());
    }

    /// The resumed `claude` reports its version at its next turn: until then, the agent keeps the
    /// one its last summary had.
    #[test]
    fn a_restart_keeps_the_claude_code_version_of_the_last_summary() {
        let temp = tempfile::tempdir().unwrap();
        let state = StateDir::create(temp.path()).unwrap();
        AgentsFile {
            next_agent: AgentId::new(2),
            replay_floor: None,
            agents: vec![record(1)],
        }
        .save(&state.agents_file())
        .unwrap();
        let mut logs = EventLogs::new(state.events(), state.details());
        let mut summary = initial_summary(&record(1));
        summary.harness_version = Some(HarnessVersion::new("9.9.9".to_owned()));
        log(
            &mut logs,
            LogName::Agent(AgentId::new(1)),
            1,
            Event::AgentAdded(summary),
        );

        let restored = restore(&state, &temp.path().join("claude")).unwrap();

        let view = &restored.agents[0].view;
        assert_eq!(
            view.summary().harness_version,
            Some(HarnessVersion::new("9.9.9".to_owned()))
        );
    }

    #[test]
    fn an_older_log_gives_its_last_details_to_the_details_file_and_the_numbering_follows_it() {
        let temp = tempfile::tempdir().unwrap();
        let state = StateDir::create(temp.path()).unwrap();
        AgentsFile {
            next_agent: AgentId::new(2),
            replay_floor: None,
            agents: vec![record(1)],
        }
        .save(&state.agents_file())
        .unwrap();
        let mut logs = EventLogs::new(state.events(), state.details());
        let agent = LogName::Agent(AgentId::new(1));
        let details = |task: &str| Event::DetailsChanged {
            agent: AgentId::new(1),
            details: AgentDetails {
                tasks: vec![TaskListItem {
                    content: task.to_owned(),
                    status: TaskStatus::Pending,
                    active_form: String::new(),
                }],
                ..AgentDetails::default()
            },
        };
        log(
            &mut logs,
            agent,
            1,
            Event::AgentAdded(initial_summary(&record(1))),
        );
        log(&mut logs, agent, 2, details("Read the code"));
        log(&mut logs, agent, 3, details("Fix the bug"));

        let restored = restore(&state, &temp.path().join("claude")).unwrap();

        let view = &restored.agents[0].view;
        let tasks: Vec<&str> = view
            .details()
            .tasks
            .iter()
            .map(|task| task.content.as_str())
            .collect();
        assert_eq!(tasks, ["Fix the bug"]);
        assert_eq!(restored.last_seq, Some(Seq::new(3)));
        assert_eq!(
            restored
                .details
                .get(&AgentId::new(1))
                .map(|latest| latest.seq),
            Some(Seq::new(3))
        );
        let mut kept = Vec::new();
        for_each_event(&logs.path(agent), |record| kept.push(record.seq.get())).unwrap();
        assert_eq!(kept, [1], "the details left the log");
    }

    /// The saved mark wins over the one the agent's last logged summary carries.
    #[test]
    fn the_mark_comes_back_from_the_agents_file() {
        let temp = tempfile::tempdir().unwrap();
        let state = StateDir::create(temp.path()).unwrap();
        let marked = AgentRecord {
            mark: Mark::ToHandle,
            ..record(1)
        };
        AgentsFile {
            next_agent: AgentId::new(3),
            replay_floor: None,
            agents: vec![marked.clone(), record(2)],
        }
        .save(&state.agents_file())
        .unwrap();
        let mut logs = EventLogs::new(state.events(), state.details());
        let mut cleared = initial_summary(&marked);
        cleared.mark = Mark::Unmarked;
        log(
            &mut logs,
            LogName::Agent(AgentId::new(1)),
            1,
            Event::AgentAdded(cleared),
        );
        let mut stale = initial_summary(&record(2));
        stale.mark = Mark::ToHandle;
        log(
            &mut logs,
            LogName::Agent(AgentId::new(2)),
            2,
            Event::AgentAdded(stale),
        );

        let restored = restore(&state, &temp.path().join("claude")).unwrap();

        let marks: Vec<Mark> = restored
            .agents
            .iter()
            .map(|agent| agent.view.summary().mark)
            .collect();
        assert_eq!(marks, [Mark::ToHandle, Mark::Unmarked]);
    }

    /// A daemon that predates `session_use` logged a fork's summary, which reads `Own`. The
    /// restored fork takes `Fork` from its record, and a client that replays the log gets it as an
    /// update.
    #[test]
    fn a_fork_logged_without_its_session_use_gets_it_from_its_record() {
        let temp = tempfile::tempdir().unwrap();
        let state = StateDir::create(temp.path()).unwrap();
        let fork = AgentRecord {
            session: Some(SessionId::new(
                "11111111-2222-3333-4444-555555555555".to_owned(),
            )),
            running: false,
            resume_as: ResumeAs::Fork,
            task: None,
            named: false,
            taken_up: None,
            options: Vec::new(),
            subagent_calls: Vec::new(),
            ..record(1)
        };
        AgentsFile {
            next_agent: AgentId::new(2),
            replay_floor: None,
            agents: vec![fork.clone()],
        }
        .save(&state.agents_file())
        .unwrap();
        let mut logs = EventLogs::new(state.events(), state.details());
        let older = AgentSummary {
            status: AgentStatus::Exited,
            session_use: SessionUse::Own,
            ..initial_summary(&fork)
        };
        log(
            &mut logs,
            LogName::Agent(AgentId::new(1)),
            1,
            Event::AgentAdded(older),
        );

        let mut restored = restore(&state, &temp.path().join("claude")).unwrap();

        let view = &mut restored.agents[0].view;
        assert_eq!(view.summary().session_use, SessionUse::Fork);
        let updates: Vec<SessionUse> = view
            .take_events()
            .into_iter()
            .filter_map(|event| match event {
                Event::AgentUpdated(summary) => Some(summary.session_use),
                _ => None,
            })
            .collect();
        assert_eq!(updates, [SessionUse::Fork]);
    }

    /// Each log applies in its own order, wherever the other logs put their numbers, and a line
    /// that does not decode costs only itself.
    #[test]
    fn interleaved_logs_and_a_broken_line_restore_the_state_they_logged() {
        use std::fs::OpenOptions;
        use std::io::Write;

        use cockpit_protocol::{ChangedFile, RateLimitStatus, UsageWindow, WindowUsage};

        let temp = tempfile::tempdir().unwrap();
        let state = StateDir::create(temp.path()).unwrap();
        AgentsFile {
            next_agent: AgentId::new(3),
            replay_floor: None,
            agents: vec![record(1), record(2)],
        }
        .save(&state.agents_file())
        .unwrap();
        let mut logs = EventLogs::new(state.events(), state.details());
        let (first, second) = (AgentId::new(1), AgentId::new(2));
        let mut summary = initial_summary(&record(1));
        let details = AgentDetails {
            changed_files: vec![ChangedFile {
                path: PathBuf::from("/srv/work/cart.rs"),
                lines_added: 3,
                lines_removed: 1,
            }],
            ..AgentDetails::default()
        };
        let usage = PlanUsage {
            windows: BTreeMap::from([(
                UsageWindow::FiveHour,
                WindowUsage {
                    utilization: Some(0.5),
                    resets_at: None,
                    status: RateLimitStatus::Allowed,
                    updated_at: Some(Timestamp::from_unix_millis(1_795_910_400_000)),
                },
            )]),
        };
        let appended = |agent, item| Event::TranscriptAppended { agent, item };
        log(
            &mut logs,
            LogName::Agent(first),
            1,
            Event::AgentAdded(summary.clone()),
        );
        log(
            &mut logs,
            LogName::Agent(second),
            2,
            appended(second, notice(1, "a")),
        );
        let details_changed = Event::DetailsChanged {
            agent: first,
            details: details.clone(),
        };
        log(&mut logs, LogName::Agent(first), 3, details_changed);
        OpenOptions::new()
            .append(true)
            .open(logs.path(LogName::Agent(second)))
            .unwrap()
            .write_all(b"not an event\n")
            .unwrap();
        log(
            &mut logs,
            LogName::Agent(second),
            4,
            appended(second, notice(2, "b")),
        );
        log(
            &mut logs,
            LogName::Daemon,
            5,
            Event::PlanUsageChanged(usage.clone()),
        );
        summary.turns = 2;
        log(
            &mut logs,
            LogName::Agent(first),
            6,
            Event::AgentUpdated(summary),
        );

        let restored = restore(&state, &temp.path().join("claude")).unwrap();

        assert_eq!(restored.last_seq, Some(Seq::new(6)));
        assert_eq!(
            restored.plan_usage,
            BTreeMap::from([(ProfileId::DEFAULT, usage)])
        );
        let first = &restored.agents[0].view;
        assert_eq!(first.summary().turns, 2);
        assert_eq!(first.details(), &details);
        let second = &restored.agents[1].view;
        assert_eq!(second.items(), [notice(1, "a"), notice(2, "b")]);
    }

    /// The floor is the sequence number of an event that could not be logged, which clients may
    /// have seen: a number at or below it must not name a new event.
    #[test]
    fn the_numbering_continues_above_the_replay_floor() {
        let temp = tempfile::tempdir().unwrap();
        let state = StateDir::create(temp.path()).unwrap();
        AgentsFile {
            next_agent: AgentId::new(1),
            replay_floor: Some(Seq::new(9)),
            agents: Vec::new(),
        }
        .save(&state.agents_file())
        .unwrap();
        let mut logs = EventLogs::new(state.events(), state.details());
        log(
            &mut logs,
            LogName::Daemon,
            8,
            Event::SettingsChanged(Settings::default()),
        );

        let restored = restore(&state, &temp.path().join("claude")).unwrap();

        assert_eq!(restored.last_seq, Some(Seq::new(9)));
    }

    #[test]
    fn an_agent_made_from_a_past_session_reads_its_past_again_above_its_own_items() {
        let temp = tempfile::tempdir().unwrap();
        let state = StateDir::create(temp.path()).unwrap();
        let session = SessionId::new("11111111-2222-3333-4444-555555555555".to_owned());
        let project = temp.path().join("claude/projects/-srv-work");
        std::fs::create_dir_all(&project).unwrap();
        let past = r#"{"type":"user","message":{"role":"user","content":"Fix the cart"}}"#;
        let own = r#"{"type":"user","message":{"role":"user","content":"Own prompt"}}"#;
        std::fs::write(
            project.join(format!("{}.jsonl", session.as_str())),
            format!("{past}\n{own}\n"),
        )
        .unwrap();
        let mut agent = record(1);
        agent.session = Some(session.clone());
        agent.past = Some(PastFile {
            session,
            bytes: u64::try_from(past.len() + 1).unwrap(),
        });
        AgentsFile {
            next_agent: AgentId::new(2),
            replay_floor: None,
            agents: vec![agent.clone()],
        }
        .save(&state.agents_file())
        .unwrap();
        let mut logs = EventLogs::new(state.events(), state.details());
        let name = LogName::Agent(AgentId::new(1));
        log(
            &mut logs,
            name,
            1,
            Event::AgentAdded(initial_summary(&agent)),
        );
        log(
            &mut logs,
            name,
            2,
            Event::TranscriptAppended {
                agent: AgentId::new(1),
                item: notice(2002, "own"),
            },
        );

        let restored = restore(&state, &temp.path().join("claude")).unwrap();

        let view = &restored.agents[0].view;
        let ids: Vec<u32> = view.items().iter().map(|item| item.id.get()).collect();
        assert_eq!(ids, [2001, 2002]);
        let ItemBody::UserMessage(message) = &view.items()[0].body else {
            panic!("expected the past prompt, got {:?}", view.items());
        };
        assert_eq!(message.text, "Fix the cart");
    }

    /// Each profile keeps the last usage logged for it.
    #[test]
    fn plan_usage_comes_back_per_profile() {
        use cockpit_protocol::{ProfilePlanUsage, RateLimitStatus, UsageWindow, WindowUsage};

        let temp = tempfile::tempdir().unwrap();
        let state = StateDir::create(temp.path()).unwrap();
        let usage = |utilization| PlanUsage {
            windows: BTreeMap::from([(
                UsageWindow::FiveHour,
                WindowUsage {
                    utilization: Some(utilization),
                    resets_at: None,
                    status: RateLimitStatus::Allowed,
                    updated_at: None,
                },
            )]),
        };
        let work = ProfileId::new(2);
        let mut logs = EventLogs::new(state.events(), state.details());
        let events = [
            Event::PlanUsageChanged(usage(0.1)),
            Event::ProfilePlanUsageChanged(ProfilePlanUsage {
                profile: work,
                usage: usage(0.6),
            }),
            Event::PlanUsageChanged(usage(0.2)),
        ];
        for (seq, event) in (1..).zip(events) {
            log(&mut logs, LogName::Daemon, seq, event);
        }

        let restored = restore(&state, &temp.path().join("claude")).unwrap();

        assert_eq!(
            restored.plan_usage,
            BTreeMap::from([(ProfileId::DEFAULT, usage(0.2)), (work, usage(0.6))])
        );
    }

    /// Files as a daemon of protocol 22 wrote them: accounts, Claude Code's own words, no harness
    /// and no tool kind.
    #[test]
    fn a_state_folder_from_before_harnesses_and_profiles_restores() {
        let temp = tempfile::tempdir().unwrap();
        let state = StateDir::create(temp.path()).unwrap();
        std::fs::write(
            state.agents_file(),
            r#"{"next_agent": 2, "agents": [{"id": 1, "title": "Cart", "folder": "/srv/shop",
                "session": "session-1", "model": null, "effort": null, "mode": null,
                "running": true, "started_at": 1700000000000, "account": 2}]}"#,
        )
        .unwrap();
        let logs = EventLogs::new(state.events(), state.details());
        std::fs::write(
            logs.path(LogName::Agent(AgentId::new(1))),
            [
                r#"{"type":"event","seq":1,"event":{"type":"agent_added","id":1,"title":"Cart","folder":"/srv/shop","status":"idle","activity":null,"pending_count":0,"model":"opus","effort":"high","effort_source":"claude_code_default","mode":"default","task_progress":null,"context_percent":null,"cache_expires_at":null,"turns":3,"cost":1.5,"started_at":1700000000000,"session":"session-1","account":2,"claude_code_version":"9.9.9"}}"#,
                "\n",
                r#"{"type":"event","seq":2,"event":{"type":"transcript_appended","agent":1,"item":{"id":1,"parent":null,"body":{"type":"tool_call","tool":"Read","summary":"src/cart.rs","input":{"file_path":"/srv/shop/src/cart.rs"},"status":"done","output":null,"exit_code":null,"edit":null}}}}"#,
                "\n",
            ]
            .concat(),
        )
        .unwrap();
        std::fs::write(
            logs.path(LogName::Daemon),
            [
                r#"{"type":"event","seq":3,"event":{"type":"account_plan_usage_changed","account":2,"usage":{"windows":{}}}}"#,
                "\n",
                r#"{"type":"event","seq":4,"event":{"type":"account_spend_changed","account":2,"spend":{"spent":1.5,"since":1700000000000}}}"#,
                "\n",
                r#"{"type":"event","seq":5,"event":{"type":"accounts_changed","accounts":[{"id":2,"name":"Work","folder":"/home/sam/.claude-work","credentials":"sign_in"}]}}"#,
                "\n",
            ]
            .concat(),
        )
        .unwrap();

        let restored = restore(&state, &temp.path().join("claude")).unwrap();

        assert_eq!(restored.last_seq, Some(Seq::new(5)));
        assert!(restored.plan_usage.contains_key(&ProfileId::new(2)));
        let agent = &restored.agents[0];
        assert_eq!(agent.record.profile, ProfileId::new(2));
        let summary = agent.view.summary();
        assert_eq!(summary.turns, 3);
        assert_eq!(summary.profile, ProfileId::new(2));
        assert_eq!(summary.harness, cockpit_protocol::HarnessKind::ClaudeCode);
        assert_eq!(summary.effort_source, EffortSource::HarnessDefault);
        assert_eq!(
            summary.harness_version,
            Some(HarnessVersion::new("9.9.9".to_owned()))
        );
        let [item] = agent.view.items() else {
            panic!("expected the tool call: {:?}", agent.view.items());
        };
        assert!(
            matches!(&item.body, ItemBody::ToolCall(call)
                if call.kind == Some(ToolKind::FileRead { path: PathBuf::from("/srv/shop/src/cart.rs") })),
            "{item:?}"
        );
    }

    #[test]
    fn an_empty_folder_restores_nothing() {
        let temp = tempfile::tempdir().unwrap();
        let state = StateDir::create(temp.path()).unwrap();

        let restored = restore(&state, &temp.path().join("claude")).unwrap();

        assert!(restored.agents.is_empty());
        assert_eq!(restored.last_seq, None);
        assert_eq!(restored.next_agent, AgentId::new(1));
    }
}

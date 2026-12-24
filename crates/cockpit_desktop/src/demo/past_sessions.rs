//! The demo's past sessions, and what a daemon would answer about them: the list with each
//! profile's count, the older ones a page at a time, a session by its id, and a search inside
//! their conversations, whose progress comes in over a few seconds.
//!
//! Every title, prompt and answer here is made up.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::time::{Duration, SystemTime};

use cockpit_app::machine::MachineId;
use cockpit_app::sample::{self, PARSER_FOLDER};
use cockpit_app::state::past_sessions::{self, SearchRun};
use cockpit_app::state::{self, AppState, Drafts, Outgoing};
use cockpit_protocol::{
    MatchedLine, PastSession, ProfileId, Request, ResponseBody, SearchOutcome, SearchScope,
    SessionCount, SessionCursor, SessionId, SessionLookupParams, SessionMatch, SessionSearchEnd,
    SessionSearchParams, SessionSearchProgress, SessionsOlderParams, Speaker,
};
use dioxus::prelude::{ReadableExt, Signal, WritableExt};

use super::{ACP_PROFILE, LAB_PROFILE, PLATFORM_FOLDER, WORK_PROFILE};

/// The newest sessions `sessions.list` gives, and the sessions of one `sessions.older`.
const PAGE: usize = 100;
/// A query that runs out of time, so that the demo shows a search cut short.
pub const SLOW_QUERY: &str = "deadline";
/// The search's time limit, as a daemon would say it.
const TIME_LIMIT_SECONDS: u32 = 20;
/// The most matches a search keeps.
const MAX_MATCHES: usize = 100;
/// The sessions one progress covers, and the time between two.
const STEP_SESSIONS: usize = 24;
const STEP: Duration = Duration::from_millis(350);
/// The characters a matched line keeps before the match, and in all.
const BEFORE_CHARS: usize = 40;
const LINE_CHARS: usize = 160;

/// A session found by its id in the default profile.
pub const DEFAULT_ID: &str = "7c1e5a90-3b2d-4f6e-9a81-2d4c6b8e0f13";
/// A session found by its id in the lab profile only.
pub const LAB_ID: &str = "b4e8d2a6-91c3-4e57-8f0a-6d3b1c9e7a25";

/// A past session and what was said in it.
struct DemoSession {
    session: PastSession,
    said: Vec<Said>,
}

/// One message of a demo conversation.
struct Said {
    speaker: Speaker,
    text: String,
}

impl Said {
    fn new(speaker: Speaker, text: &str) -> Self {
        Self {
            speaker,
            text: text.to_owned(),
        }
    }
}

/// A made-up conversation the generated sessions take their text from.
struct Topic {
    title: &'static str,
    folder: &'static str,
    prompt: &'static str,
    answer: &'static str,
}

const TOPICS: [Topic; 12] = [
    Topic {
        title: "Lexer drops tabs",
        folder: "calc-parser",
        prompt: "Why does the lexer stop at a tab in the middle of an expression?",
        answer: "The lexer treats a tab as the end of input. I changed `skip_whitespace` to take tabs too and added a test.",
    },
    Topic {
        title: "Retry the invoice upload",
        folder: "services/billing/invoice-pdf-renderer",
        prompt: "The invoice upload fails once a week with a timeout, can we retry it?",
        answer: "I added a retry with a backoff of 2, 4 and 8 seconds around the upload, and the deadline of the whole job stays at 60 seconds.",
    },
    Topic {
        title: "Search index backfill",
        folder: "services/search/indexer-backfill-jobs",
        prompt: "Backfill the search index for the orders of last March.",
        answer: "The backfill ran for 48,210 orders. Three failed on a missing customer, which I listed in the report.",
    },
    Topic {
        title: "Checkout address form",
        folder: "frontends/customer-portal/packages/checkout-flow",
        prompt: "The address form forgets the postcode after an error.",
        answer: "The form reset its state on each error. It now keeps the fields and only clears the error.",
    },
    Topic {
        title: "Bucket lifecycle rules",
        folder: "infrastructure/terraform/modules/object-storage",
        prompt: "Move the logs older than 30 days to the cold storage class.",
        answer: "The rule now moves the objects under `logs/` after 30 days, and deletes them after a year.",
    },
    Topic {
        title: "Changelog from commits",
        folder: "tools/release-automation/changelog-generator",
        prompt: "Group the changelog by the commit's scope.",
        answer: "The generator reads the scope in parentheses and writes one section per scope, sorted by name.",
    },
    Topic {
        title: "Parser error columns",
        folder: "calc-parser",
        prompt: "The parser reports the wrong column after a multibyte character.",
        answer: "It counted bytes. It now counts characters, and the test covers an expression with an emoji.",
    },
    Topic {
        title: "Late payments report",
        folder: "services/billing/reconciliation-worker",
        prompt: "Which payments came after their invoice's deadline in May?",
        answer: "Eleven payments came late, the latest by 9 days. The report is in `reports/late-may.csv`.",
    },
    Topic {
        title: "Flaky checkout test",
        folder: "frontends/customer-portal/packages/checkout-flow",
        prompt: "The checkout test fails one run in ten on the CI.",
        answer: "The test waited a fixed 200 ms for the total. It now waits for the total to show.",
    },
    Topic {
        title: "Docs search box",
        folder: "/home/dev/projects/docs-site",
        prompt: "Add a search box to the docs' header.",
        answer: "The header has a search box now. It searches the page titles first, then their text.",
    },
    Topic {
        title: "Rename the cache keys",
        folder: "services/search/indexer-backfill-jobs",
        prompt: "Prefix every cache key with the index's version.",
        answer: "Every key now starts with `v3:`, so the old entries expire on their own.",
    },
    Topic {
        title: "Benchmark the tokenizer",
        folder: "calc-parser",
        prompt: "How fast is the tokenizer on a 10 MB expression?",
        answer: "It takes 84 ms on this machine, 41 ms of which go to allocating the tokens.",
    },
];

/// What tells apart the generated sessions of one topic.
const SUFFIXES: [&str; 13] = [
    "",
    " again",
    " on Windows",
    " for the release",
    " in the nightly build",
    " after the merge",
    " with the new config",
    " on staging",
    " for the March data",
    " in the CLI",
    " under load",
    " for the docs",
    " on the old branch",
];

/// The generated sessions of each profile: the default profile and the work profile have more
/// than one list holds.
const GENERATED: [(u32, usize); 4] = [
    (0, 150),
    (WORK_PROFILE, 130),
    (LAB_PROFILE, 12),
    (ACP_PROFILE, 14),
];

fn folder_of(folder: &str) -> PathBuf {
    if folder == "calc-parser" {
        PathBuf::from(PARSER_FOLDER)
    } else {
        sample::in_folder(PLATFORM_FOLDER, folder)
    }
}

/// Every past session of this computer's demo daemon, newest first.
fn catalogue(now: SystemTime) -> Vec<DemoSession> {
    let mut sessions: Vec<DemoSession> = super::recent_sessions(now)
        .into_iter()
        .map(|session| {
            let prompt = session.first_prompt.clone().unwrap_or_default();
            DemoSession {
                said: vec![Said {
                    speaker: Speaker::User,
                    text: prompt,
                }],
                session,
            }
        })
        .collect();
    sessions.extend(odd_sessions(now));
    for (profile, count) in GENERATED {
        let kept_by_program = profile == ACP_PROFILE;
        let topics = TOPICS.iter().cycle().skip(profile as usize * 5);
        for (index, topic) in topics.take(count).enumerate() {
            let hours = 30 + index as u64 * 7 + u64::from(profile) * 2;
            let suffix = SUFFIXES
                .get(index / TOPICS.len() % SUFFIXES.len())
                .copied()
                .unwrap_or_default();
            sessions.push(DemoSession {
                session: PastSession {
                    id: SessionId::new(format!("demo-old-{profile}-{index}")),
                    title: format!("{}{suffix}", topic.title),
                    folder: folder_of(topic.folder),
                    last_activity: sample::at(now, hours * 3600),
                    turns: if kept_by_program {
                        0
                    } else {
                        3 + (index as u32 * 5) % 40
                    },
                    first_prompt: (!kept_by_program).then(|| topic.prompt.to_owned()),
                    profile: ProfileId::new(profile),
                },
                said: vec![
                    Said::new(Speaker::User, topic.prompt),
                    Said::new(Speaker::Agent, topic.answer),
                ],
            });
        }
    }
    sessions.sort_by(|left, right| {
        let newer = (right.session.last_activity, right.session.id.as_str());
        newer.cmp(&(left.session.last_activity, left.session.id.as_str()))
    });
    sessions
}

/// Sessions that show the edge cases: a title and a prompt without a space, and sessions found
/// by their id.
fn odd_sessions(now: SystemTime) -> Vec<DemoSession> {
    let long_prompt = "Comparethe/home/dev/projects/acme-platform/services/billing/reconciliation-worker/src/ledger/late_payments/matcher.rs_outputwiththe_expected_fixtures_in_tests/fixtures/late_payments_may.json";
    let session =
        |id: &str, title: &str, prompt: &str, hours: u64, profile: ProfileId| DemoSession {
            session: PastSession {
                id: SessionId::new(id.to_owned()),
                title: title.to_owned(),
                folder: sample::in_folder(
                    PLATFORM_FOLDER,
                    "services/billing/reconciliation-worker",
                ),
                last_activity: sample::at(now, hours * 3600),
                turns: 12,
                first_prompt: Some(prompt.to_owned()),
                profile,
            },
            said: vec![
                Said::new(Speaker::User, prompt),
                Said::new(
                    Speaker::Agent,
                    "The matcher skipped the payments whose deadline fell on a weekend.",
                ),
            ],
        };
    vec![
        session(
            "demo-past-no-spaces",
            "Investigate_the_flaky_reconciliation_pipeline_in_the_payment_gateway_once_more_please",
            long_prompt,
            5,
            ProfileId::DEFAULT,
        ),
        session(
            DEFAULT_ID,
            "Late payment matcher",
            "Why does the matcher miss the payments made on a Sunday?",
            200,
            ProfileId::DEFAULT,
        ),
        session(
            LAB_ID,
            "Load test of the matcher",
            "Run the load test of the matcher with a million payments.",
            260,
            ProfileId::new(LAB_PROFILE),
        ),
    ]
}

fn counts(sessions: &[DemoSession]) -> Vec<SessionCount> {
    let mut counts: BTreeMap<ProfileId, u32> = BTreeMap::new();
    for demo in sessions {
        *counts.entry(demo.session.profile).or_default() += 1;
    }
    counts
        .into_iter()
        .map(|(profile, sessions)| SessionCount { profile, sessions })
        .collect()
}

/// `sessions.list`: the newest sessions of every profile whose sessions the daemon reads itself,
/// and each one's count.
pub fn list(now: SystemTime) -> ResponseBody {
    let mut all = catalogue(now);
    all.retain(|demo| demo.session.profile != ProfileId::new(ACP_PROFILE));
    let totals = counts(&all);
    ResponseBody::Sessions {
        sessions: all
            .into_iter()
            .take(PAGE)
            .map(|demo| demo.session)
            .collect(),
        totals: Some(totals),
    }
}

/// `sessions.older`: the profile's next sessions after the cursor, or from its newest without one.
pub fn older(now: SystemTime, params: &SessionsOlderParams) -> ResponseBody {
    let all = catalogue(now);
    let after = params
        .after
        .as_ref()
        .map(|SessionCursor { last_activity, id }| (*last_activity, id.as_str()));
    let of_profile: Vec<PastSession> = all
        .into_iter()
        .map(|demo| demo.session)
        .filter(|session| session.profile == params.profile)
        .collect();
    let total = u32::try_from(of_profile.len()).unwrap_or(u32::MAX);
    ResponseBody::Sessions {
        sessions: of_profile
            .into_iter()
            .filter(|session| {
                after.is_none_or(|after| (session.last_activity, session.id.as_str()) < after)
            })
            .take(PAGE)
            .collect(),
        totals: Some(vec![SessionCount {
            profile: params.profile,
            sessions: total,
        }]),
    }
}

/// `sessions.lookup`: the session with the id, in each profile that has it.
pub fn lookup(now: SystemTime, params: &SessionLookupParams) -> ResponseBody {
    ResponseBody::Sessions {
        sessions: catalogue(now)
            .into_iter()
            .map(|demo| demo.session)
            .filter(|session| session.id == params.session)
            .collect(),
        totals: None,
    }
}

/// The first line of `said` that holds the query, cut around it.
fn first_match(said: &[Said], query: &str, scope: SearchScope) -> Option<MatchedLine> {
    let query: Vec<char> = query.to_lowercase().chars().collect();
    if query.is_empty() {
        return None;
    }
    said.iter()
        .filter(|said| said.speaker == Speaker::User || scope == SearchScope::PromptsAndAnswers)
        .find_map(|said| {
            let chars: Vec<char> = said.text.chars().collect();
            let lower: Vec<char> = chars
                .iter()
                .map(|c| c.to_lowercase().next().unwrap_or(*c))
                .collect();
            let start = lower
                .windows(query.len())
                .position(|window| window == query)?;
            let end = start + query.len();
            let from = start.saturating_sub(BEFORE_CHARS);
            let to = (from + LINE_CHARS).max(end).min(chars.len());
            let text = |range: &[char]| range.iter().collect::<String>();
            let mut before = text(chars.get(from..start).unwrap_or_default());
            if from > 0 {
                before.insert(0, '…');
            }
            let mut after = text(chars.get(end..to).unwrap_or_default());
            if to < chars.len() {
                after.push('…');
            }
            Some(MatchedLine {
                speaker: said.speaker,
                before,
                matched: text(chars.get(start..end).unwrap_or_default()),
                after,
            })
        })
}

/// Whether the machine still runs the search `search`: a new one or a cancel stops it.
fn still_runs(state: &AppState, machine: MachineId, search: &SessionSearchParams) -> bool {
    state
        .machines
        .get(machine)
        .and_then(|known| known.session_search.as_ref())
        .is_some_and(|current| current.id == search.search && current.run == SearchRun::Running)
}

/// Plays a search: its progress every few hundred milliseconds, then its answer.
pub async fn play_search(
    mut state: Signal<AppState>,
    mut drafts: Signal<Drafts>,
    mut outgoing: Outgoing,
) {
    let machine = outgoing.machine();
    let Outgoing {
        request, purpose, ..
    } = outgoing;
    let Request::SessionsSearch(params) = &request else {
        return;
    };
    let sessions: Vec<DemoSession> = catalogue(SystemTime::now())
        .into_iter()
        .filter(|demo| demo.session.profile == params.profile)
        .collect();
    let total = u32::try_from(sessions.len()).unwrap_or(u32::MAX);
    let query = params.query.trim().to_owned();
    let slow = query.eq_ignore_ascii_case(SLOW_QUERY);
    let stop_at = if slow {
        sessions.len() * 3 / 5
    } else {
        sessions.len()
    };
    let mut found: Vec<SessionMatch> = Vec::new();
    let mut searched = 0_usize;
    let mut outcome = SearchOutcome::Complete;
    for chunk in sessions.chunks(STEP_SESSIONS) {
        tokio::time::sleep(STEP).await;
        if !still_runs(&state.peek(), machine, params) {
            outcome = SearchOutcome::Cancelled;
            break;
        }
        if searched >= stop_at {
            outcome = SearchOutcome::TimeLimit {
                seconds: TIME_LIMIT_SECONDS,
            };
            break;
        }
        let mut new = Vec::new();
        for demo in chunk {
            if let Some(line) = first_match(&demo.said, &query, params.scope) {
                new.push(SessionMatch {
                    session: demo.session.clone(),
                    line,
                });
            }
        }
        searched += chunk.len();
        let room = MAX_MATCHES.saturating_sub(found.len());
        let full = new.len() >= room;
        new.truncate(room);
        found.extend(new.iter().cloned());
        let progress = SessionSearchProgress {
            search: params.search,
            searched: u32::try_from(searched).unwrap_or(u32::MAX),
            total,
            found: new,
        };
        past_sessions::progress(&mut state.write(), machine, progress);
        if full {
            outcome = SearchOutcome::MatchLimit {
                matches: u32::try_from(MAX_MATCHES).unwrap_or(u32::MAX),
            };
            break;
        }
    }
    let end = SessionSearchEnd {
        search: params.search,
        searched: u32::try_from(searched).unwrap_or(u32::MAX),
        total,
        found,
        outcome,
    };
    state::apply_response(
        &mut state.write(),
        &mut drafts.write(),
        request.method(),
        purpose,
        Ok(ResponseBody::SessionSearchEnded(end)),
        machine,
    );
}

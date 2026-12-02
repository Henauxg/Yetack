//! What the app shows of an update of a machine's daemon, whatever runs it: the line in the
//! sidebar, the steps, the question before it and the texts of a failure.

use std::cmp::Ordering;

use cockpit_protocol::AgentId;

use super::update_offer::{GapKind, VersionGap};

/// What a restart does to the agents that work, as the question before an update says it.
pub const INTERRUPTS: &str =
    "It interrupts these agents, which resume their conversations after it.";

/// What the sidebar says of an update that changed nothing.
pub const NOT_UPDATED: &str = "Was not updated.";

/// What the sidebar says of an update that may have left no daemon.
pub const FAILED_IN_RESTART: &str = "Update failed during the restart.";

/// What the screen of an update that refused for busy agents says.
pub const BUSY_LEAD: &str = "These agents are busy, and a restart would interrupt them. Let them finish, then update again.";

/// Where an update stands.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Phase {
    /// It starts once none of the machine's agents is busy. The machine stays in use meanwhile.
    Waiting,
    UnderWay(LineProgress),
    /// What the sidebar says of how it ended.
    Failed(&'static str),
}

/// The link of a machine's line that opens its update's screens.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UpdateLink {
    /// The app can update the daemon.
    Update,
    /// The app cannot update the daemon: the screens say why.
    Details,
    /// An update waits, runs or failed.
    Show,
}

impl UpdateLink {
    pub fn label(self) -> &'static str {
        match self {
            Self::Update => "Update",
            Self::Details => "Details",
            Self::Show => "Show",
        }
    }
}

/// What the app says of a machine with an update to show.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpdateLine {
    pub text: &'static str,
    /// The Machines dialog's chip.
    pub chip: &'static str,
    /// The step of an update under way, which the line shows in place of `text`.
    pub progress: Option<LineProgress>,
    /// The link that opens the update's screens.
    pub link: UpdateLink,
    /// The daemon answers no request: the panel's edge turns red.
    pub down: bool,
    /// Work under way, such as the update itself: a spinner, not a warning.
    pub under_way: bool,
    /// The line offers "Retry now" too. A daemon the app can update needs the update, not
    /// another try.
    pub retry: bool,
}

/// What the line of a machine's update depends on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LineFacts<'state> {
    pub phase: Option<Phase>,
    pub gap: Option<&'state VersionGap>,
    pub connected: bool,
    /// The link of an update the app can offer, `None` when it knows no way to update the daemon.
    pub offer: Option<UpdateLink>,
}

impl UpdateLine {
    /// The line of a machine with an update to show. A machine that stays in use during its wait
    /// or with another build shows its lost connection instead.
    pub fn new(facts: LineFacts<'_>) -> Option<Self> {
        let LineFacts {
            phase,
            gap,
            connected,
            offer,
        } = facts;
        let line = |text, chip, link, down| Self {
            text,
            chip,
            progress: None,
            link,
            down,
            under_way: false,
            retry: down,
        };
        let newer = |down| line("Runs a newer version.", "Newer version", UpdateLink::Details, down);
        match (phase, gap) {
            (Some(Phase::UnderWay(progress)), _) => Some(Self {
                progress: Some(progress),
                under_way: true,
                ..line("Updating…", "Updating", UpdateLink::Show, false)
            }),
            (Some(Phase::Waiting), _) if !connected => None,
            (Some(Phase::Waiting), _) => Some(line(
                "Updates once its agents are idle.",
                "Waiting",
                UpdateLink::Show,
                false,
            )),
            (Some(Phase::Failed(text)), _) => {
                Some(line(text, "Update failed", UpdateLink::Show, !connected))
            }
            (None, Some(gap)) => match (gap.kind, offer) {
                (GapKind::OlderProtocol, offer) => Some(Self {
                    retry: offer.is_none(),
                    ..line(
                        "Runs an older version.",
                        "Older version",
                        offer.unwrap_or(UpdateLink::Details),
                        true,
                    )
                }),
                (GapKind::NewerProtocol, _) => Some(newer(true)),
                (GapKind::OtherBuild | GapKind::NewerRelease, _) if !connected => None,
                (GapKind::OtherBuild, Some(link)) if gap.is_other_commit() => {
                    Some(line("Runs another build.", "Other build", link, false))
                }
                (GapKind::OtherBuild, Some(link)) => {
                    Some(line("Update available.", "Update available", link, false))
                }
                (GapKind::OtherBuild, None) => None,
                (GapKind::NewerRelease, _) => Some(newer(false)),
            },
            (None, None) => None,
        }
    }
}

/// An update under way, as the sidebar's line shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LineProgress {
    /// The step under way: "Sending 0.2.0", "Restarting".
    pub text: String,
    /// The share of the update done, in percent: the steps done, and the part done of the one
    /// under way.
    pub percent: u8,
}

impl LineProgress {
    /// The step of `steps` under way is `current`, `within` percent done, and `text` names it.
    pub fn new<S: PartialEq>(text: String, steps: &[S], current: &S, within: u8) -> Self {
        let done = steps
            .iter()
            .position(|step| step == current)
            .unwrap_or_default();
        let count = u64::try_from(steps.len()).unwrap_or(1).max(1);
        let done = u64::try_from(done).unwrap_or_default();
        let percent = done.saturating_mul(100).saturating_add(u64::from(within)) / count;
        Self {
            text,
            percent: u8::try_from(percent).unwrap_or(100),
        }
    }
}

/// A step of an update, as its screen lists it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StepRow {
    pub label: String,
    /// A line under the step, which says how it goes or went.
    pub detail: Option<String>,
    pub place: StepPlace,
}

/// Where a step stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StepPlace {
    Done,
    UnderWay,
    ToCome,
}

impl StepPlace {
    /// Where `step` stands while `current` is under way.
    pub fn new<S: Ord>(step: &S, current: &S) -> Self {
        match step.cmp(current) {
            Ordering::Less => Self::Done,
            Ordering::Equal => Self::UnderWay,
            Ordering::Greater => Self::ToCome,
        }
    }
}

/// What the confirmation before an update says.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Confirmation {
    pub text: String,
    /// The line above the list, when the list shows the agents as the app last saw them.
    pub list_note: Option<&'static str>,
    /// The agents it lists, in the sidebar's order.
    pub agents: Vec<AgentId>,
    /// It offers "Update when they are idle".
    pub offers_wait: bool,
}

/// What a failure's screen says.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FailureText {
    pub title: String,
    pub lead: String,
    /// What the user does before a retry, when the app cannot do it.
    pub hint: Option<String>,
}

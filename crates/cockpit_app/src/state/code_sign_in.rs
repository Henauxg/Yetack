//! A sign-in to a profile by a code, for a program that offers it (`profiles.sign_in`): the
//! daemon gives a page and a code, the user types the code there in any browser, and the daemon
//! tells how it ended.

use std::collections::BTreeMap;

use cockpit_protocol::{Capability, ProfileId, ProfileParams, Request};

use super::app_state::AppState;
use super::requests::{Outgoing, Purpose};
use super::{harnesses, profiles};
use crate::machine::MachineId;

/// The start of an address the app opens. The address comes from the daemon, so it could be a file
/// or a program.
const WEB_SCHEME: &str = "https://";

/// The button that starts a sign-in.
pub const START: &str = "Sign in with a code";

/// The page of a sign-in, and the code to type there.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SignInCode {
    pub url: String,
    pub code: String,
}

/// How the sign-in to a profile goes on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CodeSignIn {
    /// The daemon asks for the code.
    Starting,
    /// The code waits to be typed on its page.
    Waiting(SignInCode),
    /// It ended, for this reason.
    Failed(String),
}

impl CodeSignIn {
    /// The page and the code, while the user has to go there.
    pub fn code(&self) -> Option<&SignInCode> {
        match self {
            Self::Waiting(code) => Some(code),
            Self::Starting | Self::Failed(_) => None,
        }
    }

    /// Where it stands, in a few words.
    pub fn words(&self) -> &'static str {
        match self {
            Self::Starting => "Asking for a code",
            Self::Waiting(_) => "Waiting for your sign-in",
            Self::Failed(_) => "The sign-in failed",
        }
    }
}

/// One `profiles.sign_in` on its way. Its answer counts only while the profile still waits for it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AskId(u32);

#[derive(Debug, Clone, PartialEq, Eq)]
struct Started {
    ask: AskId,
    sign_in: CodeSignIn,
}

/// The sign-ins this app started to a machine's profiles, until they succeed or are cancelled.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct CodeSignIns {
    started: BTreeMap<ProfileId, Started>,
    next_ask: u32,
}

impl CodeSignIns {
    /// The connection dropped, so the app may have missed how they ended.
    pub(super) fn forget(&mut self) {
        self.started.clear();
    }
}

/// Whether the profile's program signs in by a code.
pub fn offered(state: &AppState, machine: MachineId, profile: ProfileId) -> bool {
    let harness = profiles::harness(state, machine, profile);
    harnesses::offers(state, machine, harness, Capability::CodeSignIn)
}

pub fn shown(state: &AppState, machine: MachineId, profile: ProfileId) -> Option<CodeSignIn> {
    let known = state.machines.get(machine)?;
    let started = known.code_sign_ins.started.get(&profile)?;
    Some(started.sign_in.clone())
}

/// Asks for a code. One that waits already gives way to the new one.
pub fn start(state: &mut AppState, machine: MachineId, profile: ProfileId) -> Vec<Outgoing> {
    let Some(known) = state.machines.get_mut(machine) else {
        return Vec::new();
    };
    let sign_ins = &mut known.code_sign_ins;
    let started = sign_ins.started.get(&profile);
    if started.is_some_and(|started| started.sign_in == CodeSignIn::Starting) {
        return Vec::new();
    }
    let ask = AskId(sign_ins.next_ask);
    sign_ins.next_ask = sign_ins.next_ask.wrapping_add(1);
    let sign_in = CodeSignIn::Starting;
    sign_ins.started.insert(profile, Started { ask, sign_in });
    vec![Outgoing {
        request: Request::ProfilesSignIn(ProfileParams { profile }),
        purpose: Purpose::CodeSignIn { profile, ask },
        to: machine,
    }]
}

pub fn cancel(state: &mut AppState, machine: MachineId, profile: ProfileId) -> Vec<Outgoing> {
    let Some(known) = state.machines.get_mut(machine) else {
        return Vec::new();
    };
    if known.code_sign_ins.started.remove(&profile).is_none() {
        return Vec::new();
    }
    vec![Outgoing {
        request: Request::ProfilesSignInCancel(ProfileParams { profile }),
        purpose: Purpose::Action,
        to: machine,
    }]
}

/// The daemon answered [`start`] with the page and the code, or refused.
pub(super) fn answered(
    state: &mut AppState,
    machine: MachineId,
    profile: ProfileId,
    ask: AskId,
    answer: Result<SignInCode, String>,
) {
    let Some(known) = state.machines.get_mut(machine) else {
        return;
    };
    // The answer to a sign-in cancelled or started again since changes nothing.
    let Some(started) = known
        .code_sign_ins
        .started
        .get_mut(&profile)
        .filter(|started| started.ask == ask && started.sign_in == CodeSignIn::Starting)
    else {
        return;
    };
    started.sign_in = match answer {
        Ok(code) if code.url.starts_with(WEB_SCHEME) => CodeSignIn::Waiting(code),
        Ok(_) => CodeSignIn::Failed("the daemon gave an address that is no web page".to_owned()),
        Err(reason) => CodeSignIn::Failed(reason),
    };
}

/// The daemon says that a sign-in ended, whichever client started it.
pub(super) fn ended(
    state: &mut AppState,
    machine: MachineId,
    profile: ProfileId,
    error: Option<String>,
) {
    let Some(known) = state.machines.get_mut(machine) else {
        return;
    };
    match error {
        None => {
            known.code_sign_ins.started.remove(&profile);
            profiles::check_again(state, machine);
        }
        Some(reason) => {
            if let Some(started) = known.code_sign_ins.started.get_mut(&profile) {
                started.sign_in = CodeSignIn::Failed(reason);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::SystemTime;

    use cockpit_client::RequestError;
    use cockpit_protocol::{ErrorBody, ErrorCode, Method, ResponseBody};

    use super::*;
    use crate::state::fixtures::{MACHINE, state_with, the_machine, the_machine_mut};
    use crate::state::{Drafts, apply_response};

    fn work() -> ProfileId {
        ProfileId::new(1)
    }

    fn code() -> SignInCode {
        SignInCode {
            url: "https://example.com/device".to_owned(),
            code: "ABCD-1234".to_owned(),
        }
    }

    /// The code for the Work profile waits on its page.
    fn waiting() -> AppState {
        let mut state = state_with(Vec::new());
        start(&mut state, MACHINE, work());
        answered(&mut state, MACHINE, work(), AskId(0), Ok(code()));
        state
    }

    #[test]
    fn a_sign_in_shows_its_code_until_it_ends() {
        let mut state = waiting();
        let shows = shown(&state, MACHINE, work());
        the_machine_mut(&mut state).sign_ins.checked_at = Some(SystemTime::now());

        ended(&mut state, MACHINE, work(), None);

        assert_eq!(shows, Some(CodeSignIn::Waiting(code())));
        assert_eq!(the_machine(&state).sign_ins.checked_at, None);
        assert_eq!(shown(&state, MACHINE, work()), None);
    }

    #[test]
    fn a_failed_sign_in_says_why_and_starts_again() {
        let mut state = waiting();

        ended(
            &mut state,
            MACHINE,
            work(),
            Some("The code expired".to_owned()),
        );
        let failed = shown(&state, MACHINE, work());
        let again = start(&mut state, MACHINE, work());

        assert_eq!(
            failed,
            Some(CodeSignIn::Failed("The code expired".to_owned()))
        );
        assert_eq!(again.len(), 1);
    }

    #[test]
    fn a_second_press_asks_for_no_second_code() {
        let mut state = state_with(Vec::new());

        let first = start(&mut state, MACHINE, work()).len();
        let second = start(&mut state, MACHINE, work()).len();

        assert_eq!((first, second), (1, 0));
    }

    #[test]
    fn a_cancelled_sign_in_ignores_its_late_code() {
        let mut state = state_with(Vec::new());
        start(&mut state, MACHINE, work());

        let sent = cancel(&mut state, MACHINE, work());
        answered(&mut state, MACHINE, work(), AskId(0), Ok(code()));

        assert!(matches!(
            sent.as_slice(),
            [Outgoing { request: Request::ProfilesSignInCancel(params), .. }]
                if params.profile == work()
        ));
        assert_eq!(shown(&state, MACHINE, work()), None);
    }

    #[test]
    fn an_address_that_is_no_web_page_is_not_offered() {
        let mut state = state_with(Vec::new());
        start(&mut state, MACHINE, work());
        let local = SignInCode {
            url: "file:///etc/passwd".to_owned(),
            ..code()
        };

        answered(&mut state, MACHINE, work(), AskId(0), Ok(local));

        assert!(matches!(
            shown(&state, MACHINE, work()),
            Some(CodeSignIn::Failed(_))
        ));
    }

    /// Another device may have started it.
    #[test]
    fn the_end_of_an_unknown_sign_in_shows_no_error() {
        let mut state = state_with(Vec::new());

        ended(
            &mut state,
            MACHINE,
            work(),
            Some("The code expired".to_owned()),
        );

        assert_eq!(shown(&state, MACHINE, work()), None);
    }

    /// The daemon refuses the sign-in given up, and its answer comes after the second press.
    #[test]
    fn a_sign_in_started_again_ignores_the_answer_to_the_one_given_up() {
        let mut state = state_with(Vec::new());
        let mut first = start(&mut state, MACHINE, work());
        cancel(&mut state, MACHINE, work());
        let mut second = start(&mut state, MACHINE, work());
        let answer = |state: &mut AppState, sent: Outgoing, result| {
            let method = Method::ProfilesSignIn;
            let drafts = &mut Drafts::default();
            apply_response(state, drafts, method, sent.purpose, result, MACHINE);
        };
        let given_up = ErrorBody::new(ErrorCode::InvalidRequest, "given up".to_owned());
        let SignInCode { url, code: typed } = code();

        let refusal = Err(RequestError::Failed(given_up));
        answer(&mut state, first.remove(0), refusal);
        let still = shown(&state, MACHINE, work());
        let body = ResponseBody::CodeSignIn { url, code: typed };
        answer(&mut state, second.remove(0), Ok(body));

        assert_eq!(still, Some(CodeSignIn::Starting));
        assert_eq!(
            shown(&state, MACHINE, work()),
            Some(CodeSignIn::Waiting(code()))
        );
    }
}

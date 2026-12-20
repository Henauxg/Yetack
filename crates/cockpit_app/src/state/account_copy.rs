//! The "Copy accounts" page, from the Accounts page's footer. It copies the accounts of the
//! machine that page shows to another machine: their names, colors, order and how they sign in.
//! Logins stay on each machine: a new account signs in on its own machine.

use std::collections::BTreeSet;

use cockpit_protocol::{
    AccountAddParams, AccountChangeParams, AccountId, ClaudeRoute, CredentialSource,
    EnvironmentCredentials, Request, ResponseBody,
};

use super::accounts::{self, AccountLabel, AccountsPage, AccountsView, Billing};
use super::app_state::AppState;
use super::machines::MachineName;
use super::pages::Page;
use super::requests::{Outgoing, Purpose};
use crate::format;
use crate::machine::MachineId;
use crate::prefs::AccountColor;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CopyAccountsForm {
    /// The Accounts page it came from: the copy takes its machine's accounts, and Back goes
    /// back to it.
    pub back: AccountsView,
    /// The machine whose daemon gets the accounts.
    pub to: Option<MachineId>,
    /// The accounts to copy, by their id on the machine they come from.
    pub ticked: BTreeSet<AccountId>,
    /// The dropdown of the target is open.
    pub menu: bool,
}

/// What the copy does with one account.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CopyWhat {
    /// Gives the target's default account, named `now`, this name, color and way to sign in. Its
    /// login stays the one it has. `environment` is the environment choice it takes, when that
    /// changes the target's. `provider` is as for a new account.
    NameDefault {
        now: String,
        environment: Option<bool>,
        provider: Option<ClaudeRoute>,
    },
    /// The target has an account by this name: the copy leaves it as it is.
    AlreadyThere,
    /// The target's default account, named `now`, has the name of another account here: the copy
    /// leaves it as it is.
    DefaultKept { now: String },
    /// A new account on the target, in the folder its daemon proposes, when it proposes one.
    /// `no_key`: it takes the environment's key, which the target's daemon lacks. `provider` is the
    /// one its `settings.json` picks here, which the copy leaves behind.
    New {
        folder: Option<String>,
        environment: bool,
        no_key: bool,
        provider: Option<ClaudeRoute>,
    },
}

impl CopyWhat {
    /// Whether the copy can take the account: not one the target keeps as it is.
    pub fn can_copy(&self) -> bool {
        !matches!(self, Self::AlreadyThere | Self::DefaultKept { .. })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CopyRow {
    pub label: AccountLabel,
    pub what: CopyWhat,
    pub ticked: bool,
}

/// Whether the machine can take accounts: its daemon answers, and knows of accounts.
pub fn takes_accounts(state: &AppState, machine: MachineId) -> bool {
    state
        .machines
        .get(machine)
        .is_some_and(|known| known.is_connected() && !known.accounts.is_empty())
}

/// Opens the page from the Accounts page, toward the first other machine that takes
/// accounts, with each new account ticked.
pub fn open(state: &mut AppState) {
    let Some(AccountsPage::List(view)) = state.ui.pages.accounts() else {
        return;
    };
    let back = AccountsView {
        machine_menu: false,
        ..view.clone()
    };
    let to = state
        .machines
        .all()
        .map(|(machine, _)| machine)
        .find(|&machine| machine != back.machine && takes_accounts(state, machine));
    let mut form = CopyAccountsForm {
        back,
        to,
        ticked: BTreeSet::new(),
        menu: false,
    };
    form.ticked = new_accounts(state, &form);
    state
        .ui
        .pages
        .replace(Page::Accounts(AccountsPage::Copy(form)));
    // Whether the target's daemon has a key comes with its accounts' sign-ins.
    if let Some(to) = to {
        accounts::check_again(state, to);
    }
}

/// Copies to `machine` instead, with each of its new accounts ticked.
pub fn pick_target(state: &mut AppState, machine: MachineId) {
    if !takes_accounts(state, machine) {
        return;
    }
    close_menu(state);
    let Some(AccountsPage::Copy(form)) = state.ui.pages.accounts() else {
        return;
    };
    let mut form = form.clone();
    if form.back.machine == machine || form.to == Some(machine) {
        return;
    }
    form.to = Some(machine);
    form.ticked = new_accounts(state, &form);
    state
        .ui
        .pages
        .replace(Page::Accounts(AccountsPage::Copy(form)));
    accounts::check_again(state, machine);
}

/// Opens or closes the dropdown of the target.
pub fn toggle_menu(state: &mut AppState) {
    if let Some(AccountsPage::Copy(form)) = state.ui.pages.accounts_mut() {
        form.menu = !form.menu;
    }
}

/// A click elsewhere in the page closes the dropdown of the target.
pub fn close_menu(state: &mut AppState) {
    if let Some(AccountsPage::Copy(form)) = state.ui.pages.accounts_mut() {
        form.menu = false;
    }
}

/// Ticks or unticks an account the copy can take.
pub fn toggle(state: &mut AppState, account: AccountId) {
    let Some(AccountsPage::Copy(form)) = state.ui.pages.accounts() else {
        return;
    };
    let can_tick = rows(state, form)
        .iter()
        .any(|row| row.label.id == account && row.what.can_copy());
    if let Some(AccountsPage::Copy(form)) = state.ui.pages.accounts_mut()
        && can_tick
        && !form.ticked.remove(&account)
    {
        form.ticked.insert(account);
    }
}

/// Goes back to the Accounts page it came from.
pub fn back(state: &mut AppState) {
    if let Some(AccountsPage::Copy(form)) = state.ui.pages.accounts() {
        let back = form.back.clone();
        state
            .ui
            .pages
            .replace(Page::Accounts(AccountsPage::List(back)));
    }
}

/// Each account of the machine the accounts come from, in its order, and what the copy does with
/// it. None without a target.
pub fn rows(state: &AppState, form: &CopyAccountsForm) -> Vec<CopyRow> {
    let Some(to) = form.to else {
        return Vec::new();
    };
    let from = form.back.machine;
    // The daemon adds the ticked accounts in this order, each in a folder the ones before left
    // free.
    let mut added = Vec::new();
    accounts::labels(state, from)
        .into_iter()
        .map(|label| {
            let what = what_for(state, from, to, &label, &added);
            let ticked = form.ticked.contains(&label.id) && what.can_copy();
            if ticked
                && let CopyWhat::New {
                    folder: Some(folder),
                    ..
                } = &what
            {
                added.push(folder.clone());
            }
            CopyRow {
                label,
                what,
                ticked,
            }
        })
        .collect()
}

/// What the row says the copy does with its account on `to_name`.
pub fn note(row: &CopyRow, to_name: &str) -> String {
    let (what, provider) = match &row.what {
        CopyWhat::AlreadyThere => return format!("Already on {to_name}."),
        CopyWhat::DefaultKept { now } => {
            return format!(
                "{to_name}'s default account is named {now}, as another account here, and stays as it is."
            );
        }
        CopyWhat::NameDefault {
            now,
            environment,
            provider,
        } => {
            let change = match environment {
                Some(true) => format!(
                    " Its agents then take the API key or token of {to_name}'s environment."
                ),
                Some(false) => {
                    format!(" Its agents then use its sign-in, not {to_name}'s API key or token.")
                }
                None => String::new(),
            };
            (
                format!(
                    "Names {to_name}'s default account ({now} today) {}, in this color. Its login stays the one it has.{change}",
                    row.label.name
                ),
                provider,
            )
        }
        CopyWhat::New {
            folder,
            environment,
            no_key,
            provider,
        } => {
            let place = folder.as_ref().map_or_else(
                || "in a folder its daemon picks".to_owned(),
                |folder| format!("in {folder}"),
            );
            let sign_in = if *no_key {
                format!(
                    " Uses the API key or token of {to_name}'s environment, which has none yet."
                )
            } else if *environment {
                format!(" Uses the API key or token of {to_name}'s environment.")
            } else if provider.is_some() {
                String::new()
            } else {
                format!(" Sign it in on {to_name} afterwards.")
            };
            (
                format!("New account on {to_name}, {place}.{sign_in}"),
                provider,
            )
        }
    };
    match provider {
        Some(route) => format!(
            "{what} {}, which its settings.json picks here, stays behind.",
            format::route_label(*route)
        ),
        None => what,
    }
}

/// `added` holds the folders of the ticked new accounts above this one.
fn what_for(
    state: &AppState,
    from: MachineId,
    to: MachineId,
    label: &AccountLabel,
    added: &[String],
) -> CopyWhat {
    let target = accounts::labels(state, to);
    if target
        .iter()
        .any(|other| same_name(&other.name, &label.name))
    {
        return CopyWhat::AlreadyThere;
    }
    let provider = match accounts::billing(state, from, label.id) {
        Billing::Provider(route) => Some(route),
        Billing::Plan | Billing::Console | Billing::Environment | Billing::NotSignedIn => None,
    };
    let environment = uses_environment(state, from, label.id);
    if label.id.is_default() {
        let now = accounts::account(state, to, AccountId::DEFAULT)
            .map(|account| account.name.clone())
            .unwrap_or_default();
        let named_like_another = accounts::labels(state, from)
            .iter()
            .any(|other| !other.id.is_default() && same_name(&other.name, &now));
        if named_like_another {
            return CopyWhat::DefaultKept { now };
        }
        let changes = environment != uses_environment(state, to, AccountId::DEFAULT);
        return CopyWhat::NameDefault {
            now,
            environment: changes.then_some(environment),
            provider,
        };
    }
    CopyWhat::New {
        folder: accounts::proposed_folder_after(state, to, &label.name, added),
        environment,
        no_key: environment && lacks_key(state, to),
        provider,
    }
}

/// Whether the machine's daemon answered that it has neither `ANTHROPIC_API_KEY` nor
/// `ANTHROPIC_AUTH_TOKEN`. Before its answer, nobody knows.
fn lacks_key(state: &AppState, machine: MachineId) -> bool {
    accounts::known(state, machine).is_some_and(|known| {
        known.sign_ins.checked_at.is_some()
            && known.sign_ins.environment_credentials == EnvironmentCredentials::Unset
    })
}

/// The accounts the target does not have: the page ticks them as it opens. It leaves the
/// default account, whose copy renames the target's own.
fn new_accounts(state: &AppState, form: &CopyAccountsForm) -> BTreeSet<AccountId> {
    rows(state, form)
        .into_iter()
        .filter(|row| matches!(row.what, CopyWhat::New { .. }))
        .map(|row| row.label.id)
        .collect()
}

fn uses_environment(state: &AppState, machine: MachineId, account: AccountId) -> bool {
    accounts::account(state, machine, account)
        .is_some_and(|account| account.credentials == CredentialSource::Environment)
}

/// Names compare as a person reads them: "work" is "Work".
fn same_name(one: &str, other: &str) -> bool {
    one.trim().to_lowercase() == other.trim().to_lowercase()
}

/// Asks the target's daemon, while it answers, to add the ticked new accounts, in a folder it
/// picks, and to rename its default account when that one is ticked. The page then shows the
/// target's accounts, where each new one says how to sign in.
pub fn copy(state: &mut AppState) -> Vec<Outgoing> {
    let Some(AccountsPage::Copy(form)) = state.ui.pages.accounts() else {
        return Vec::new();
    };
    let Some(to) = form.to.filter(|&to| takes_accounts(state, to)) else {
        return Vec::new();
    };
    let from = form.back.machine;
    let mut outgoing = Vec::new();
    for row in rows(state, form).into_iter().filter(|row| row.ticked) {
        let name = row.label.name;
        let credentials = if uses_environment(state, from, row.label.id) {
            CredentialSource::Environment
        } else {
            CredentialSource::SignIn
        };
        let request = match row.what {
            CopyWhat::New { .. } => Request::AccountsAdd(AccountAddParams {
                name: name.clone(),
                folder: None,
                credentials,
            }),
            CopyWhat::NameDefault { .. } => Request::AccountsChange(AccountChangeParams {
                account: AccountId::DEFAULT,
                name: Some(name.clone()),
                credentials: Some(credentials),
            }),
            CopyWhat::AlreadyThere | CopyWhat::DefaultKept { .. } => continue,
        };
        let purpose = Purpose::AccountCopied {
            from,
            name,
            color: row.label.color,
        };
        outgoing.push(Outgoing {
            request,
            purpose,
            to,
        });
    }
    if outgoing.is_empty() {
        return outgoing;
    }
    state
        .ui
        .pages
        .replace(Page::Accounts(AccountsPage::List(AccountsView {
            machine: to,
            expanded: None,
            machine_menu: false,
            login: None,
        })));
    accounts::check_again(state, to);
    outgoing
}

/// An answer to a copy's `accounts.add` or `accounts.change` on `machine`: the account takes the
/// color it had on `from`, and `machine`'s accounts take `from`'s order.
pub fn copied(
    state: &mut AppState,
    machine: MachineId,
    from: MachineId,
    name: &str,
    color: AccountColor,
    result: Result<ResponseBody, String>,
) {
    let target = MachineName::of(state, machine).name;
    match result {
        Ok(ResponseBody::Account(account_state)) => {
            let id = account_state.account.id;
            accounts::set_color(state, machine, id, color);
            accounts::keep_state(state, machine, account_state);
            // A machine removed since the copy would read as the first machine.
            if state.machines.get(from).is_some() {
                copy_order(state, from, machine);
            }
        }
        Ok(other) => state.ui.report(format!(
            "{name} was not copied to {target}: unexpected {other:?}"
        )),
        Err(error) => state
            .ui
            .report(format!("{name} was not copied to {target}: {error}")),
    }
}

/// Puts `to`'s accounts in `from`'s order, matched by name. Those `from` lacks come after, in
/// their order.
fn copy_order(state: &mut AppState, from: MachineId, to: MachineId) {
    let target = accounts::labels(state, to);
    let mut order: Vec<AccountId> = Vec::with_capacity(target.len());
    for source in accounts::labels(state, from) {
        let found = target
            .iter()
            .find(|label| same_name(&label.name, &source.name) && !order.contains(&label.id));
        if let Some(label) = found {
            order.push(label.id);
        }
    }
    for label in &target {
        if !order.contains(&label.id) {
            order.push(label.id);
        }
    }
    accounts::save_order(state, to, order);
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use cockpit_protocol::{Account, AccountState, SignIn};

    use super::*;
    use crate::daemon_label::DaemonLabel;
    use crate::state::app_state::MachineState;
    use crate::state::fixtures::{MACHINE, the_machine_mut};
    use crate::state::{ConnectionState, state_with};

    fn account(id: u32, name: &str, folder: &str, credentials: CredentialSource) -> Account {
        Account {
            id: AccountId::new(id),
            name: name.to_owned(),
            folder: PathBuf::from(folder),
            credentials,
        }
    }

    /// The first machine with four accounts, its Accounts page open, and devbox, connected, with
    /// a default account named Main and a "work" account.
    fn two_machines() -> (AppState, MachineId) {
        let mut state = state_with(Vec::new());
        let sign_in = CredentialSource::SignIn;
        the_machine_mut(&mut state).accounts = vec![
            account(0, "Personal", "/home/sam/.claude", sign_in),
            account(1, "Work", "/home/sam/.claude-work", sign_in),
            account(
                2,
                "Lab",
                "/home/sam/.claude-lab",
                CredentialSource::Environment,
            ),
            account(3, "Client", "/home/sam/.claude-client", sign_in),
        ];
        let devbox = MachineId::new(1);
        let mut known = MachineState::new(DaemonLabel::ssh("devbox".to_owned()));
        known.connection = ConnectionState::Connected;
        known.accounts = vec![
            account(0, "Main", "/home/dev/.claude", sign_in),
            account(1, "work", "/home/dev/.claude-work", sign_in),
        ];
        state.machines.insert(devbox, known);
        state
            .ui
            .pages
            .replace(Page::Accounts(AccountsPage::List(AccountsView {
                machine: MACHINE,
                expanded: None,
                machine_menu: false,
                login: None,
            })));
        (state, devbox)
    }

    fn form(state: &AppState) -> CopyAccountsForm {
        match state.ui.pages.accounts() {
            Some(AccountsPage::Copy(form)) => form.clone(),
            other => panic!("not the copy page: {other:?}"),
        }
    }

    #[test]
    fn a_pick_of_the_target_closes_its_dropdown() {
        let (mut state, devbox) = two_machines();
        open(&mut state);
        toggle_menu(&mut state);
        let opened = form(&state).menu;

        pick_target(&mut state, devbox);

        assert!(opened);
        assert_eq!((form(&state).to, form(&state).menu), (Some(devbox), false));
    }

    #[test]
    fn the_rows_say_what_the_copy_does_with_each_account() {
        let (mut state, devbox) = two_machines();
        // Client's settings.json picks Amazon Bedrock on the first machine.
        let client = AccountState {
            account: account(
                3,
                "Client",
                "/home/sam/.claude-client",
                CredentialSource::SignIn,
            ),
            sign_in: SignIn::NotSignedIn,
            sign_in_command: "claude auth login".to_owned(),
            console_sign_in_command: None,
            login: None,
            spend: None,
            route: ClaudeRoute::Bedrock,
        };
        the_machine_mut(&mut state)
            .sign_ins
            .states
            .insert(AccountId::new(3), client);

        open(&mut state);
        let form = form(&state);
        let rows: Vec<(String, CopyWhat, bool)> = rows(&state, &form)
            .into_iter()
            .map(|row| (row.label.name, row.what, row.ticked))
            .collect();

        assert_eq!(form.to, Some(devbox));
        assert_eq!(
            rows,
            [
                (
                    "Personal".to_owned(),
                    CopyWhat::NameDefault {
                        now: "Main".to_owned(),
                        environment: None,
                        provider: None
                    },
                    false
                ),
                ("Work".to_owned(), CopyWhat::AlreadyThere, false),
                (
                    "Lab".to_owned(),
                    CopyWhat::New {
                        folder: Some("/home/dev/.claude-lab".to_owned()),
                        environment: true,
                        no_key: false,
                        provider: None
                    },
                    true
                ),
                (
                    "Client".to_owned(),
                    CopyWhat::New {
                        folder: Some("/home/dev/.claude-client".to_owned()),
                        environment: false,
                        no_key: false,
                        provider: Some(ClaudeRoute::Bedrock)
                    },
                    true
                ),
            ]
        );
    }

    #[test]
    fn each_copied_row_says_that_its_provider_stays_behind() {
        let (mut state, _) = two_machines();
        let picks = [
            (
                account(0, "Personal", "/home/sam/.claude", CredentialSource::SignIn),
                ClaudeRoute::Bedrock,
            ),
            (
                account(
                    2,
                    "Lab",
                    "/home/sam/.claude-lab",
                    CredentialSource::Environment,
                ),
                ClaudeRoute::CustomServer,
            ),
            (
                account(
                    3,
                    "Client",
                    "/home/sam/.claude-client",
                    CredentialSource::SignIn,
                ),
                ClaudeRoute::Vertex,
            ),
        ];
        for (account, route) in picks {
            let id = account.id;
            let picked = AccountState {
                account,
                sign_in: SignIn::NotSignedIn,
                sign_in_command: "claude auth login".to_owned(),
                console_sign_in_command: None,
                login: None,
                spend: None,
                route,
            };
            the_machine_mut(&mut state)
                .sign_ins
                .states
                .insert(id, picked);
        }

        open(&mut state);
        let notes: Vec<String> = rows(&state, &form(&state))
            .iter()
            .map(|row| note(row, "devbox"))
            .collect();

        assert_eq!(
            notes,
            [
                "Names devbox's default account (Main today) Personal, in this color. Its login \
                 stays the one it has. Amazon Bedrock, which its settings.json picks here, stays \
                 behind.",
                "Already on devbox.",
                "New account on devbox, in /home/dev/.claude-lab. Uses the API key or token of \
                 devbox's environment. A custom server, which its settings.json picks here, stays \
                 behind.",
                "New account on devbox, in /home/dev/.claude-client. Google Vertex AI, which its \
                 settings.json picks here, stays behind.",
            ]
        );
    }

    #[test]
    fn new_accounts_of_one_folder_name_show_the_folders_the_daemon_gives_in_turn() {
        let (mut state, _) = two_machines();
        let sign_in = CredentialSource::SignIn;
        // Both names give `.claude-lab-1`.
        the_machine_mut(&mut state).accounts = vec![
            account(0, "Personal", "/home/sam/.claude", sign_in),
            account(1, "Lab 1", "/home/sam/.claude-lab-1", sign_in),
            account(2, "Lab-1", "/home/sam/.claude-lab-1-2", sign_in),
        ];
        let folders = |state: &AppState| -> Vec<Option<String>> {
            rows(state, &form(state))
                .into_iter()
                .filter_map(|row| match row.what {
                    CopyWhat::New { folder, .. } => Some(folder),
                    CopyWhat::NameDefault { .. }
                    | CopyWhat::AlreadyThere
                    | CopyWhat::DefaultKept { .. } => None,
                })
                .collect()
        };

        open(&mut state);
        let both = folders(&state);
        toggle(&mut state, AccountId::new(1));
        let second_alone = folders(&state);

        let lab = Some("/home/dev/.claude-lab-1".to_owned());
        assert_eq!(
            both,
            [lab.clone(), Some("/home/dev/.claude-lab-1-2".to_owned())]
        );
        assert_eq!(second_alone, [lab.clone(), lab]);
    }

    #[test]
    fn nothing_goes_to_a_target_that_stopped_answering() {
        let (mut state, devbox) = two_machines();
        open(&mut state);
        if let Some(known) = state.machines.get_mut(devbox) {
            known.connection = ConnectionState::Connecting { attempt: 1 };
        }

        let sent = copy(&mut state);

        assert!(sent.is_empty());
        assert!(matches!(
            state.ui.pages.accounts(),
            Some(AccountsPage::Copy(_))
        ));
    }

    #[test]
    fn an_answer_after_the_source_left_keeps_the_target_order() {
        let (mut state, devbox) = two_machines();
        let removed = MachineId::new(2);
        let added = AccountState {
            account: account(
                2,
                "Client",
                "/home/dev/.claude-client",
                CredentialSource::SignIn,
            ),
            sign_in: SignIn::NotSignedIn,
            sign_in_command: "claude auth login".to_owned(),
            console_sign_in_command: None,
            login: None,
            spend: None,
            route: Default::default(),
        };

        copied(
            &mut state,
            devbox,
            removed,
            "Client",
            AccountColor::Sand,
            Ok(ResponseBody::Account(added)),
        );

        assert_eq!(
            state.prefs.accounts.color("devbox", AccountId::new(2)),
            AccountColor::Sand
        );
        let daemon_order: Vec<AccountId> = [0, 1, 2].map(AccountId::new).into();
        assert_eq!(accounts::ordered_ids(&state, devbox), daemon_order);
    }

    #[test]
    fn the_copy_adds_the_new_accounts_and_names_the_default_one_when_ticked() {
        let (mut state, devbox) = two_machines();
        open(&mut state);
        toggle(&mut state, AccountId::DEFAULT);
        // Work is on devbox already: it cannot be ticked.
        toggle(&mut state, AccountId::new(1));

        let sent = copy(&mut state);
        let requests: Vec<(Request, MachineId)> = sent
            .iter()
            .map(|outgoing| (outgoing.request.clone(), outgoing.to))
            .collect();

        assert_eq!(
            requests,
            [
                (
                    Request::AccountsChange(AccountChangeParams {
                        account: AccountId::DEFAULT,
                        name: Some("Personal".to_owned()),
                        credentials: Some(CredentialSource::SignIn),
                    }),
                    devbox
                ),
                (
                    Request::AccountsAdd(AccountAddParams {
                        name: "Lab".to_owned(),
                        folder: None,
                        credentials: CredentialSource::Environment,
                    }),
                    devbox
                ),
                (
                    Request::AccountsAdd(AccountAddParams {
                        name: "Client".to_owned(),
                        folder: None,
                        credentials: CredentialSource::SignIn,
                    }),
                    devbox
                ),
            ]
        );
        assert!(matches!(
            sent.first().map(|outgoing| &outgoing.purpose),
            Some(Purpose::AccountCopied { from, name, .. })
                if *from == MACHINE && name == "Personal"
        ));
        assert!(matches!(
            state.ui.pages.accounts(),
            Some(AccountsPage::List(view)) if view.machine == devbox
        ));
    }

    #[test]
    fn an_answer_takes_the_color_and_the_order_of_the_machine_it_came_from() {
        let (mut state, devbox) = two_machines();
        let ids = |raw: &[u32]| raw.iter().map(|id| AccountId::new(*id)).collect::<Vec<_>>();
        state
            .prefs
            .accounts
            .set_order("build-box", ids(&[3, 0, 2, 1]));
        let added = AccountState {
            account: account(
                2,
                "Client",
                "/home/dev/.claude-client",
                CredentialSource::SignIn,
            ),
            sign_in: SignIn::NotSignedIn,
            sign_in_command: "claude auth login".to_owned(),
            console_sign_in_command: None,
            login: None,
            spend: None,
            route: Default::default(),
        };

        copied(
            &mut state,
            devbox,
            MACHINE,
            "Client",
            AccountColor::Sand,
            Ok(ResponseBody::Account(added)),
        );
        copied(
            &mut state,
            devbox,
            MACHINE,
            "Lab",
            AccountColor::Pink,
            Err("the folder is taken".to_owned()),
        );

        assert_eq!(
            state.prefs.accounts.color("devbox", AccountId::new(2)),
            AccountColor::Sand
        );
        // Client and Work in the first machine's order, then Main, which it lacks.
        assert_eq!(accounts::ordered_ids(&state, devbox), ids(&[2, 1, 0]));
        assert!(
            state
                .ui
                .errors
                .iter()
                .any(|note| note.text == "Lab was not copied to devbox: the folder is taken")
        );
    }

    #[test]
    fn a_servers_accounts_copy_to_the_first_machine() {
        let (mut state, devbox) = two_machines();
        the_machine_mut(&mut state).connection = ConnectionState::Connected;
        state
            .ui
            .pages
            .replace(Page::Accounts(AccountsPage::List(AccountsView {
                machine: devbox,
                expanded: None,
                machine_menu: false,
                login: None,
            })));

        open(&mut state);
        toggle(&mut state, AccountId::DEFAULT);
        let form = form(&state);
        let rows: Vec<(String, CopyWhat)> = rows(&state, &form)
            .into_iter()
            .map(|row| (row.label.name, row.what))
            .collect();
        let sent: Vec<(Request, MachineId)> = copy(&mut state)
            .into_iter()
            .map(|outgoing| (outgoing.request, outgoing.to))
            .collect();

        assert_eq!(form.to, Some(MACHINE));
        assert_eq!(
            rows,
            [
                (
                    "Main".to_owned(),
                    CopyWhat::NameDefault {
                        now: "Personal".to_owned(),
                        environment: None,
                        provider: None
                    }
                ),
                ("work".to_owned(), CopyWhat::AlreadyThere),
            ]
        );
        assert_eq!(
            sent,
            [(
                Request::AccountsChange(AccountChangeParams {
                    account: AccountId::DEFAULT,
                    name: Some("Main".to_owned()),
                    credentials: Some(CredentialSource::SignIn),
                }),
                MACHINE
            )]
        );
        assert!(matches!(
            state.ui.pages.accounts(),
            Some(AccountsPage::List(view)) if view.machine == MACHINE
        ));
    }

    #[test]
    fn a_default_named_like_another_account_here_stays_as_it_is() {
        let (mut state, devbox) = two_machines();
        if let Some(known) = state.machines.get_mut(devbox) {
            known.accounts = vec![account(
                0,
                "Work",
                "/home/dev/.claude",
                CredentialSource::SignIn,
            )];
        }

        open(&mut state);
        toggle(&mut state, AccountId::DEFAULT);
        let personal = rows(&state, &form(&state))
            .into_iter()
            .find(|row| row.label.id.is_default());
        let sent = copy(&mut state);

        assert_eq!(
            personal.map(|row| (row.what, row.ticked)),
            Some((
                CopyWhat::DefaultKept {
                    now: "Work".to_owned()
                },
                false
            ))
        );
        assert!(
            sent.iter()
                .all(|outgoing| !matches!(outgoing.request, Request::AccountsChange(_)))
        );
    }

    #[test]
    fn the_notes_say_when_the_default_changes_its_key_and_when_the_target_lacks_one() {
        let (mut state, devbox) = two_machines();
        if let Some(known) = state.machines.get_mut(devbox) {
            known.accounts[0].credentials = CredentialSource::Environment;
        }
        open(&mut state);
        let mut answered = |credentials| {
            if let Some(known) = state.machines.get_mut(devbox) {
                known.sign_ins.checked_at = Some(std::time::SystemTime::UNIX_EPOCH);
                known.sign_ins.environment_credentials = credentials;
            }
            let rows = rows(&state, &form(&state));
            let notes: Vec<String> = rows.iter().map(|row| note(row, "devbox")).collect();
            (rows, notes)
        };

        let (without, notes) = answered(EnvironmentCredentials::Unset);
        let (with, _) = answered(EnvironmentCredentials::Set);

        assert_eq!(
            without.first().map(|row| row.what.clone()),
            Some(CopyWhat::NameDefault {
                now: "Main".to_owned(),
                environment: Some(false),
                provider: None
            })
        );
        assert!(
            notes[0].ends_with("Its agents then use its sign-in, not devbox's API key or token."),
            "{notes:?}"
        );
        // Lab takes the environment's key.
        assert!(notes[2].ends_with("which has none yet."), "{notes:?}");
        assert!(matches!(
            with.get(2).map(|row| &row.what),
            Some(CopyWhat::New { no_key: false, .. })
        ));
    }
}

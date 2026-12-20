//! The accounts' requests, and what an agent gets from its account: its folder, its plan usage,
//! and the notice that says how to sign in to it.

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

use cockpit_protocol::{
    Account, AccountAddParams, AccountChangeParams, AccountId, AccountPlanUsage, AccountState,
    AgentId, CONSOLE_LOGIN_FLAG, CredentialSource, EnvironmentCredentials, ErrorBody, ErrorCode,
    Event, ResponseBody, SignIn, SignInWait,
};

use crate::accounts::{
    API_KEY_ENV, AUTH_TOKEN_ENV, AccountList, CheckedLogin, KnownLogin, SignInShell, account_state,
    check_logins, environment_credentials, sign_in_command,
};
use crate::daemon_config::HOME_ENV;
use crate::harness::{PlanUsageRead, PlanUsageReport};
use crate::hub::input::{HubInput, Reply};
use crate::hub::state::{self, Hub};
use crate::hub::{agents, errors};
use crate::process::program;
use crate::sessions::AccountFolder;
use crate::store::{DaemonSettings, LogName};

impl Hub {
    pub(super) fn account(&self, id: AccountId) -> Result<Account, ErrorBody> {
        self.settings
            .accounts
            .get(id, &self.config.claude_config_dir)
            .ok_or_else(|| ErrorBody::new(ErrorCode::NotFound, format!("no account {}", id.get())))
    }

    /// Every account, the default one first.
    pub(super) fn accounts(&self) -> Vec<Account> {
        self.settings
            .accounts
            .accounts(&self.config.claude_config_dir)
    }

    /// The folder of every account, for its past sessions.
    pub(super) fn account_folders(&self) -> Vec<AccountFolder> {
        let accounts = self.accounts().into_iter();
        let folders = accounts.map(|account| AccountFolder {
            account: account.id,
            folder: account.folder,
        });
        folders.collect()
    }

    /// Asks Claude Code about every account's login, whatever the last check found: the user
    /// may have signed in a moment ago.
    pub(super) fn accounts_list(&self, reply: Reply) {
        let accounts = self.accounts();
        let inputs = self.inputs.clone();
        let launcher = self.claude_launcher();
        let source = self.config.claude_config_source;
        let home = self.home.clone();
        tokio::spawn(async move {
            let checked = async {
                let checked = check_logins(
                    accounts.clone(),
                    launcher,
                    source,
                    home,
                    BTreeMap::new(),
                    BTreeSet::new(),
                )
                .await?;
                let name = checked.program.name;
                let logins = checked.logins;
                let states = tokio::task::spawn_blocking(move || {
                    let states: Vec<AccountState> = accounts
                        .into_iter()
                        .zip(&logins)
                        .map(|(account, checked)| {
                            // Not waited on: `accounts_checked` sets the sign-in again with the
                            // agents' waits.
                            let sign_in = checked.login.sign_in(false);
                            let kind = checked.known.kind();
                            account_state(
                                account,
                                sign_in,
                                kind,
                                SignInShell::CURRENT,
                                &name,
                                source,
                            )
                        })
                        .collect();
                    (states, logins)
                })
                .await
                .map_err(|error| error.to_string())?;
                Ok::<_, String>(states)
            };
            let (accounts, logins) = match checked.await {
                Ok(checked) => checked,
                Err(error) => return agents::respond(reply, Err(errors::internal(error))),
            };
            let input = HubInput::AccountsChecked {
                accounts,
                logins,
                reply,
            };
            if let Err(unsent) = inputs.send(input).await
                && let HubInput::AccountsChecked { reply, .. } = unsent.0
            {
                agents::respond(
                    reply,
                    Err(errors::internal("the daemon is stopping".to_owned())),
                );
            }
        });
    }

    /// Keeps what the check found, ends the waits the logins end, then answers `accounts.list`
    /// with each account's spend. An account removed while the check ran starts no count.
    pub(super) fn accounts_checked(
        &mut self,
        mut accounts: Vec<AccountState>,
        logins: &[CheckedLogin],
        reply: Reply,
    ) {
        for checked in logins {
            self.known_logins
                .insert(checked.account, checked.known.clone());
        }
        self.end_sign_in_waits(logins);
        let waited_on = self.accounts_waited_on();
        for (state, checked) in accounts.iter_mut().zip(logins) {
            state.sign_in = checked.login.sign_in(waited_on.contains(&state.account.id));
            let id = state.account.id;
            state.spend = self.account(id).is_ok().then(|| self.spend_or_start(id));
        }
        agents::respond(
            reply,
            Ok(ResponseBody::Accounts {
                accounts,
                environment_credentials: environment_credentials(),
            }),
        );
    }

    /// The accounts one of whose agents waits on a sign-in: its turn found no valid login after
    /// the account's credentials file was last written, as when Claude Code could not refresh an
    /// expired OAuth session. The wait ends once the file is written again. An account whose
    /// agents get the daemon's API key or token is left out: its turns never tried the file.
    fn accounts_waited_on(&self) -> BTreeSet<AccountId> {
        let keyed = environment_credentials() == EnvironmentCredentials::Set;
        let mut waited_on = BTreeSet::new();
        for agent in self.agents.values() {
            let id = agent.record.account;
            let tries_the_file = !keyed
                || self
                    .account(id)
                    .is_ok_and(|account| account.credentials == CredentialSource::SignIn);
            if agent.view.summary().sign_in_wait == SignInWait::Waiting && tries_the_file {
                waited_on.insert(id);
            }
        }
        waited_on
    }

    /// The accounts one of whose agents runs a `claude`, none of which waits on a sign-in. Their
    /// turns tell whether the login works, while their `claude` rewrite `.claude.json` all the
    /// time: the periodic check asks Claude Code nothing on that file's changes alone.
    fn accounts_at_work(&self) -> BTreeSet<AccountId> {
        let waited_on: BTreeSet<AccountId> = self
            .agents
            .values()
            .filter(|agent| agent.view.summary().sign_in_wait == SignInWait::Waiting)
            .map(|agent| agent.record.account)
            .collect();
        self.agents
            .values()
            .filter(|agent| agent.process.is_some())
            .map(|agent| agent.record.account)
            .filter(|account| !waited_on.contains(account))
            .collect()
    }

    /// Ends the wait of each agent whose account signed in after its turn found no login.
    fn end_sign_in_waits(&mut self, logins: &[CheckedLogin]) {
        let mut signed_in: Vec<AgentId> = Vec::new();
        for agent in self.agents.values_mut() {
            let written = logins
                .iter()
                .find(|login| login.account == agent.record.account)
                .and_then(|login| login.written);
            if let Some(written) = written
                && agent.view.account_signed_in(written)
            {
                signed_in.push(agent.record.id);
            }
        }
        for agent in signed_in {
            self.publish(agent);
        }
    }

    /// Checks the accounts' logins away from the hub, unless the last check still runs. Claude
    /// Code is asked only about the accounts whose files changed since the last check.
    pub(super) fn check_sign_ins(&mut self) {
        if self.checking_sign_ins {
            return;
        }
        self.checking_sign_ins = true;
        let accounts = self.accounts();
        let inputs = self.inputs.clone();
        let launcher = self.claude_launcher();
        let source = self.config.claude_config_source;
        let home = self.home.clone();
        let known = self.known_logins.clone();
        let at_work = self.accounts_at_work();
        tokio::spawn(async move {
            let checked = check_logins(accounts, launcher, source, home, known, at_work).await;
            let logins = match checked {
                Ok(checked) => Some(checked.logins),
                Err(error) => {
                    tracing::warn!("cannot check the accounts' sign-ins: {error}");
                    None
                }
            };
            // The hub is gone once the daemon stops.
            let _ = inputs.send(HubInput::SignInsChecked(logins)).await;
        });
    }

    /// Keeps what the check found, ends the waits its logins end, and tells the clients when an
    /// account signed in or out, or changed its kind of login, since the last check, so that they
    /// ask `accounts.list` again. An account the last check did not see counts as changed: it may
    /// have signed in since its client listed it. The daemon's first check tells nothing, as a
    /// client lists the accounts when it connects.
    pub(super) fn sign_ins_checked(&mut self, logins: Option<Vec<CheckedLogin>>) {
        self.checking_sign_ins = false;
        let Some(logins) = logins else {
            return;
        };
        self.end_sign_in_waits(&logins);
        let waited_on = self.accounts_waited_on();
        let sign_ins: BTreeMap<AccountId, SignIn> = logins
            .iter()
            .map(|checked| {
                let waits = waited_on.contains(&checked.account);
                (checked.account, checked.login.sign_in(waits))
            })
            .collect();
        let kind_changed = logins.iter().any(|checked| {
            self.known_logins
                .get(&checked.account)
                .is_some_and(|known| known.kind() != checked.known.kind())
        });
        self.known_logins = logins
            .into_iter()
            .map(|checked| (checked.account, checked.known))
            .collect();
        let first = self.sign_ins.is_empty();
        let changed = !first
            && (kind_changed
                || sign_ins
                    .iter()
                    .any(|(account, sign_in)| self.sign_ins.get(account) != Some(sign_in)));
        self.sign_ins = sign_ins;
        if changed {
            let accounts = self.accounts();
            self.emit(LogName::Daemon, Event::AccountsChanged { accounts });
        }
    }

    pub(super) fn accounts_add(&mut self, params: AccountAddParams, reply: Reply) {
        let mut accounts = self.settings.accounts.clone();
        let home = std::env::var_os(HOME_ENV).map(PathBuf::from);
        let added = accounts.add(params, home.as_deref(), &self.config.claude_config_dir);
        let saved = added.and_then(|account| {
            self.save_accounts(accounts)?;
            Ok(account)
        });
        self.answer_with_state(saved, reply);
    }

    pub(super) fn accounts_change(&mut self, params: AccountChangeParams, reply: Reply) {
        let mut accounts = self.settings.accounts.clone();
        let changed = accounts.change(params, &self.config.claude_config_dir);
        let saved = changed.and_then(|account| {
            self.save_accounts(accounts)?;
            Ok(account)
        });
        self.answer_with_state(saved, reply);
    }

    /// Removes an account no agent uses, running or not: an agent keeps its account for good.
    pub(super) fn accounts_remove(&mut self, id: AccountId) -> Result<ResponseBody, ErrorBody> {
        let users: Vec<AgentId> = self
            .agents
            .values()
            .filter(|agent| agent.record.account == id)
            .map(|agent| agent.record.id)
            .collect();
        if !users.is_empty() {
            let ids: Vec<String> = users.iter().map(|agent| agent.get().to_string()).collect();
            return Err(ErrorBody::new(
                ErrorCode::AccountInUse,
                format!(
                    "agents {} use the account: close them first",
                    ids.join(", ")
                ),
            ));
        }
        if self.transfers.uses_account(id) {
            return Err(ErrorBody::new(
                ErrorCode::AccountInUse,
                "a conversation comes to the account from another machine".to_owned(),
            ));
        }
        if self.moves_use_account(id) {
            return Err(ErrorBody::new(
                ErrorCode::AccountInUse,
                "a conversation moves to or from the account".to_owned(),
            ));
        }
        let mut accounts = self.settings.accounts.clone();
        accounts.remove(id)?;
        self.save_accounts(accounts)?;
        self.plan_usage.remove(&id);
        self.forget_spend(id);
        Ok(ResponseBody::Done)
    }

    /// Saves the accounts, then applies them and tells the clients. Nothing changes when they
    /// cannot be saved.
    fn save_accounts(&mut self, accounts: AccountList) -> Result<(), ErrorBody> {
        let updated = DaemonSettings {
            accounts,
            ..self.settings.clone()
        };
        updated
            .save(&self.state.settings_file())
            .map_err(|error| errors::internal(errors::chain(&error)))?;
        self.settings = updated;
        let accounts = self.accounts();
        self.emit(LogName::Daemon, Event::AccountsChanged { accounts });
        Ok(())
    }

    /// Applies what the harness of one of the account's agents said of its plan usage, and tells
    /// the clients when the usage changed.
    pub(super) fn plan_usage_reported(&mut self, account: AccountId, report: &PlanUsageReport) {
        let usage = self.plan_usage.entry(account).or_default();
        if report.apply(usage, state::now()) {
            self.plan_usage_changed(account);
        }
    }

    /// Applies what the harness read of the account's plan usage when asked, and tells the clients
    /// whatever changed.
    pub(super) fn plan_usage_refreshed(&mut self, account: AccountId, read: &PlanUsageRead) {
        let usage = self.plan_usage.entry(account).or_default();
        read.apply(usage, state::now());
        self.plan_usage_changed(account);
    }

    /// Tells the clients the account's usage: the default account's with the event an older app
    /// reads too.
    fn plan_usage_changed(&mut self, account: AccountId) {
        let usage = self.plan_usage.get(&account).cloned().unwrap_or_default();
        let event = if account.is_default() {
            Event::PlanUsageChanged(usage)
        } else {
            Event::AccountPlanUsageChanged(AccountPlanUsage { account, usage })
        };
        self.emit(LogName::Daemon, event);
    }

    /// What the transcript says when Claude Code finds no valid login for the account, with the
    /// command for the kind of login the last check found, else the subscription's and a word on
    /// the Console's. Looks for the `claude` program on Windows, as starting an agent does.
    pub(super) fn sign_in_notice(&self, id: AccountId) -> String {
        let Ok(account) = self.account(id) else {
            return format!(
                "Claude Code could not sign in, and the agent's account {} no longer exists.",
                id.get()
            );
        };
        let kind = self.known_logins.get(&id).and_then(KnownLogin::kind);
        let program = program::resolve(&self.claude_launcher()).name;
        let command = sign_in_command(
            &account,
            SignInShell::CURRENT,
            &program,
            self.config.claude_config_source,
            kind.unwrap_or_default(),
        );
        let console_note = if kind.is_none() {
            format!(" (add {CONSOLE_LOGIN_FLAG} for an Anthropic Console account)")
        } else {
            String::new()
        };
        let name = &account.name;
        if account.credentials == CredentialSource::Environment
            && environment_credentials() == EnvironmentCredentials::Set
        {
            return format!(
                "Claude Code refused the API key or token in the daemon's environment ({API_KEY_ENV}, {AUTH_TOKEN_ENV}), which the account {name} uses. Check them, or stop the account from using them and run this command in a terminal on the daemon's machine to sign in{console_note}: {command}"
            );
        }
        format!(
            "The account {name} is not signed in, or its login expired. Run this command in a terminal on the daemon's machine to sign in{console_note}, then send your message again: {command}"
        )
    }

    /// Answers with the account, whether it is signed in, how to sign in to it and its spend,
    /// from a task: the sign-in check runs `claude` and reads the folder.
    fn answer_with_state(&mut self, account: Result<Account, ErrorBody>, reply: Reply) {
        let account = match account {
            Ok(account) => account,
            Err(error) => return agents::respond(reply, Err(error)),
        };
        let launcher = self.claude_launcher();
        let source = self.config.claude_config_source;
        let home = self.home.clone();
        let waited_on = self.accounts_waited_on().contains(&account.id);
        let spend = self.spend_or_start(account.id);
        tokio::spawn(async move {
            let state = async {
                let checked = check_logins(
                    vec![account.clone()],
                    launcher,
                    source,
                    home,
                    BTreeMap::new(),
                    BTreeSet::new(),
                )
                .await?;
                let checked_login = checked.logins.first();
                let sign_in = checked_login
                    .map_or(SignIn::Unknown, |checked| checked.login.sign_in(waited_on));
                let kind = checked_login.and_then(|checked| checked.known.kind());
                let name = checked.program.name;
                tokio::task::spawn_blocking(move || AccountState {
                    spend: Some(spend),
                    ..account_state(account, sign_in, kind, SignInShell::CURRENT, &name, source)
                })
                .await
                .map_err(|error| error.to_string())
            };
            let result = match state.await {
                Ok(state) => Ok(ResponseBody::Account(state)),
                Err(error) => Err(errors::internal(error)),
            };
            agents::respond(reply, result);
        });
    }
}

#[cfg(test)]
mod tests {
    use cockpit_protocol::Frame;
    use tokio::sync::mpsc;

    use super::*;

    fn check(sign_in: SignIn) -> Option<Vec<CheckedLogin>> {
        Some(vec![CheckedLogin::for_tests(AccountId::DEFAULT, sign_in)])
    }

    /// The frames the client got, as text.
    fn sent(frames: &mut mpsc::Receiver<Frame>) -> Vec<String> {
        let mut sent = Vec::new();
        while let Ok(frame) = frames.try_recv() {
            sent.push(String::from_utf8_lossy(frame.as_bytes()).into_owned());
        }
        sent
    }

    #[test]
    fn a_sign_in_or_out_tells_the_clients_once() {
        let temp = tempfile::tempdir().unwrap();
        let mut hub = Hub::for_tests(&temp.path().join("state"));
        let (client, mut frames) = mpsc::channel(16);
        hub.clients.push(client);

        hub.sign_ins_checked(check(SignIn::NotSignedIn));
        let first = sent(&mut frames);
        hub.sign_ins_checked(check(SignIn::SignedIn));
        let signed_in = sent(&mut frames);
        hub.sign_ins_checked(check(SignIn::SignedIn));
        let unchanged = sent(&mut frames);
        hub.checking_sign_ins = true;
        hub.sign_ins_checked(None);
        let failed = sent(&mut frames);

        assert!(first.is_empty(), "{first:?}");
        assert!(
            matches!(signed_in.as_slice(), [frame] if frame.contains(r#""type":"accounts_changed""#)),
            "{signed_in:?}"
        );
        assert!(unchanged.is_empty(), "{unchanged:?}");
        assert!(failed.is_empty(), "{failed:?}");
        assert!(!hub.checking_sign_ins);
        assert_eq!(
            hub.sign_ins.get(&AccountId::DEFAULT),
            Some(&SignIn::SignedIn)
        );
    }

    /// The kind of login goes with the account's state, so a change of it alone tells the clients.
    #[test]
    fn a_change_of_the_kind_of_login_tells_the_clients() {
        use cockpit_protocol::LoginKind;

        let temp = tempfile::tempdir().unwrap();
        let mut hub = Hub::for_tests(&temp.path().join("state"));
        let (client, mut frames) = mpsc::channel(16);
        hub.clients.push(client);
        let check = |kind| {
            Some(vec![CheckedLogin {
                known: KnownLogin::for_tests(Some(kind)),
                ..CheckedLogin::for_tests(AccountId::DEFAULT, SignIn::SignedIn)
            }])
        };

        hub.sign_ins_checked(check(LoginKind::Subscription));
        hub.sign_ins_checked(check(LoginKind::Subscription));
        let unchanged = sent(&mut frames);
        hub.sign_ins_checked(check(LoginKind::Console));
        let console = sent(&mut frames);

        assert!(unchanged.is_empty(), "{unchanged:?}");
        assert!(
            matches!(console.as_slice(), [frame] if frame.contains(r#""type":"accounts_changed""#)),
            "{console:?}"
        );
    }

    #[test]
    fn an_account_added_since_the_last_check_tells_the_clients_and_a_removed_one_does_not() {
        let temp = tempfile::tempdir().unwrap();
        let mut hub = Hub::for_tests(&temp.path().join("state"));
        let (client, mut frames) = mpsc::channel(16);
        hub.clients.push(client);
        let work = AccountId::new(1);
        let checked = |accounts: &[AccountId]| -> Vec<CheckedLogin> {
            accounts
                .iter()
                .map(|account| CheckedLogin::for_tests(*account, SignIn::NotSignedIn))
                .collect()
        };

        hub.sign_ins_checked(Some(checked(&[AccountId::DEFAULT])));
        hub.sign_ins_checked(Some(checked(&[AccountId::DEFAULT, work])));
        let added = sent(&mut frames);
        hub.sign_ins_checked(Some(checked(&[AccountId::DEFAULT])));
        let removed = sent(&mut frames);

        assert!(
            matches!(added.as_slice(), [frame] if frame.contains(r#""type":"accounts_changed""#)),
            "{added:?}"
        );
        assert!(removed.is_empty(), "{removed:?}");
    }

    /// A reading goes out with the time it came, the same numbers a moment later do not, and a
    /// restart reads the last reading's time back from the log.
    #[test]
    fn plan_usage_reported_goes_out_and_comes_back_with_its_time() {
        use cockpit_protocol::{PlanUsage, UsageWindow};

        use crate::store::StateDir;

        let temp = tempfile::tempdir().unwrap();
        let state = temp.path().join("state");
        let mut hub = Hub::for_tests(&state);
        let (client, mut frames) = mpsc::channel(16);
        hub.clients.push(client);
        let info = |utilization: f64| {
            PlanUsageReport::claude(&format!(
                r#"{{"type":"rate_limit_event","rate_limit_info":{{"status":"allowed","rateLimitType":"five_hour","utilization":{utilization},"resetsAt":1800000000}}}}"#
            ))
        };

        hub.plan_usage_reported(AccountId::DEFAULT, &info(0.4));
        let first = hub.plan_usage[&AccountId::DEFAULT].clone();
        hub.plan_usage_reported(AccountId::DEFAULT, &info(0.4));
        // `updated_at` counts milliseconds.
        std::thread::sleep(std::time::Duration::from_millis(5));
        hub.plan_usage_reported(AccountId::DEFAULT, &info(0.45));
        let latest = hub.plan_usage[&AccountId::DEFAULT].clone();
        let sent = sent(&mut frames);
        drop(hub);
        let restored =
            crate::hub::restore(&StateDir::create(&state).unwrap(), &state.join("claude")).unwrap();
        let updated = |usage: &PlanUsage| usage.windows[&UsageWindow::FiveHour].updated_at;

        assert!(updated(&latest) > updated(&first));
        assert_eq!(
            sent.iter()
                .filter(|frame| frame.contains(r#""type":"plan_usage_changed""#))
                .count(),
            2,
            "{sent:?}"
        );
        assert_eq!(restored.plan_usage.get(&AccountId::DEFAULT), Some(&latest));
    }

    /// The list gives each account its spend, and starts no count for an account removed while
    /// the check ran.
    #[test]
    fn the_list_gives_the_spend_of_the_accounts_that_remain() {
        use cockpit_protocol::{ClaudeRoute, CostUsd};
        use tokio::sync::oneshot;

        let temp = tempfile::tempdir().unwrap();
        let mut hub = Hub::for_tests(&temp.path().join("state"));
        hub.spend_counted(AccountId::DEFAULT, CostUsd::new(0.5));
        let removed = AccountId::new(4);
        let state = |id: AccountId| AccountState {
            account: Account {
                id,
                name: format!("Account {}", id.get()),
                folder: temp.path().join(format!("claude-{}", id.get())),
                credentials: CredentialSource::SignIn,
            },
            sign_in: SignIn::Unknown,
            sign_in_command: "claude auth login".to_owned(),
            console_sign_in_command: None,
            login: None,
            spend: None,
            route: ClaudeRoute::Anthropic,
        };
        let logins =
            [AccountId::DEFAULT, removed].map(|id| CheckedLogin::for_tests(id, SignIn::SignedIn));
        let (reply, answered) = oneshot::channel();

        hub.accounts_checked(
            vec![state(AccountId::DEFAULT), state(removed)],
            &logins,
            reply,
        );

        let Ok(ResponseBody::Accounts { accounts, .. }) =
            answered.blocking_recv().unwrap().into_result()
        else {
            panic!("expected the accounts");
        };
        let spends: Vec<Option<CostUsd>> = accounts
            .iter()
            .map(|state| state.spend.map(|spend| spend.spent))
            .collect();
        assert_eq!(spends, [Some(CostUsd::new(0.5)), None]);
        assert!(!hub.spend.counts.contains_key(&removed));
    }

    /// A removed account's count goes, from the file too, and the others stay.
    #[test]
    fn a_removed_account_forgets_its_spend() {
        use cockpit_protocol::CostUsd;

        use crate::store::{SpendFile, StateDir};

        let temp = tempfile::tempdir().unwrap();
        let state = temp.path().join("state");
        let mut hub = Hub::for_tests(&state);
        let mut accounts = hub.settings.accounts.clone();
        let params = AccountAddParams {
            name: "Work".to_owned(),
            folder: Some(temp.path().join("work-claude")),
            credentials: CredentialSource::SignIn,
        };
        let work = accounts
            .add(params, None, &hub.config.claude_config_dir)
            .unwrap();
        hub.save_accounts(accounts).unwrap();
        hub.spend_counted(AccountId::DEFAULT, CostUsd::new(0.5));
        hub.spend_counted(work.id, CostUsd::new(1.0));

        hub.accounts_remove(work.id).unwrap();

        let saved = SpendFile::load(&StateDir::create(&state).unwrap().spend_file()).unwrap();
        assert_eq!(saved.counts, hub.spend.counts);
        assert!(!saved.counts.contains_key(&work.id));
        assert_eq!(saved.counts[&AccountId::DEFAULT].spent, CostUsd::new(0.5));
    }

    /// The notice gives the command for the kind of login the last check found, and without
    /// one, the subscription's with a word on the Console's.
    #[test]
    fn the_sign_in_notice_gives_the_command_of_the_accounts_login() {
        use cockpit_protocol::LoginKind;

        let temp = tempfile::tempdir().unwrap();
        let mut hub = Hub::for_tests(&temp.path().join("state"));
        let mut notice = |kind| {
            hub.known_logins
                .insert(AccountId::DEFAULT, KnownLogin::for_tests(kind));
            hub.sign_in_notice(AccountId::DEFAULT)
        };

        let signed_out = notice(None);
        let console = notice(Some(LoginKind::Console));
        let subscription = notice(Some(LoginKind::Subscription));

        assert!(
            signed_out.contains(" to sign in (add --console for an Anthropic Console account),")
                && signed_out.contains(" auth login"),
            "{signed_out}"
        );
        assert!(console.contains(" auth login --console"), "{console}");
        assert!(
            subscription.contains(" auth login") && !subscription.contains("--console"),
            "{subscription}"
        );
    }
}

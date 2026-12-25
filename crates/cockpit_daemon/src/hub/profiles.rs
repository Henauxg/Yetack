//! The profiles' requests, and what an agent gets from its profile: its folder, its plan usage,
//! and the notice that says how to sign in to it.

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

use cockpit_protocol::{
    AgentId, CONSOLE_LOGIN_FLAG, CredentialSource, EnvironmentCredentials, ErrorBody, ErrorCode,
    Event, HarnessKind, ModelServerChoice, ModelServerId, ModelServerLogin, Profile,
    ProfileAddParams, ProfileChangeParams, ProfileId, ProfilePlanUsage, ProfileState, ResponseBody,
    SignIn, SignInWait,
};

use crate::daemon_config::HOME_ENV;
use crate::harness::codex::CodexServer;
use crate::harness::{PlanUsageRead, PlanUsageReport, acp};
use crate::hub::input::{HubInput, Reply};
use crate::hub::state::{self, Hub};
use crate::hub::{agents, errors};
use crate::profiles::{
    API_KEY_ENV, AUTH_TOKEN_ENV, CheckedLogin, KnownLogin, ProfileList, Programs, ResolvedPrograms,
    SignInShell, check_logins, environment_credentials, keeps_login, profile_state,
    sign_in_command,
};
use crate::sessions::ProfileFolder;
use crate::store::{DaemonSettings, LogName};

impl Hub {
    pub(super) fn profile(&self, id: ProfileId) -> Result<Profile, ErrorBody> {
        self.settings
            .profiles
            .get(id, &self.config.claude_config_dir)
            .ok_or_else(|| ErrorBody::new(ErrorCode::NotFound, format!("no profile {}", id.get())))
    }

    /// The profile, for what the daemon does with Claude Code's own files and program alone.
    pub(super) fn claude_profile(&self, id: ProfileId) -> Result<Profile, ErrorBody> {
        let profile = self.profile(id)?;
        if profile.harness != HarnessKind::ClaudeCode {
            return Err(ErrorBody::new(
                ErrorCode::Unsupported,
                "Yetack does this only for Claude Code yet".to_owned(),
            ));
        }
        Ok(profile)
    }

    /// The `codex` of the profile, for what Codex alone does. `refusal` says so for Claude Code.
    pub(super) fn codex_server_of(
        &self,
        id: ProfileId,
        refusal: &str,
    ) -> Result<CodexServer, ErrorBody> {
        let profile = self.profile(id)?;
        match profile.harness {
            HarnessKind::Codex => Ok(self.codex_server(&profile)),
            HarnessKind::ClaudeCode => {
                Err(ErrorBody::new(ErrorCode::Unsupported, refusal.to_owned()))
            }
            HarnessKind::Acp => Err(ErrorBody::new(
                ErrorCode::Unsupported,
                "the daemon does this for no ACP profile: use its program in a terminal".to_owned(),
            )),
        }
    }

    /// The program a profile's agents run in. Claude Code for a profile that is gone, which a
    /// request has refused before.
    pub(super) fn harness_of(&self, id: ProfileId) -> HarnessKind {
        self.profile(id)
            .map_or_else(|_| HarnessKind::default(), |profile| profile.harness)
    }

    /// Every profile, the default one first.
    pub(super) fn profiles(&self) -> Vec<Profile> {
        self.settings
            .profiles
            .profiles(&self.config.claude_config_dir)
    }

    /// The folder of every Claude Code profile, for its past sessions.
    pub(super) fn profile_folders(&self) -> Vec<ProfileFolder> {
        let profiles = self.profiles().into_iter();
        let profiles = profiles.filter(|profile| profile.harness == HarnessKind::ClaudeCode);
        let folders = profiles.map(|profile| ProfileFolder {
            profile: profile.id,
            folder: profile.folder,
        });
        folders.collect()
    }

    /// Asks Claude Code about every profile's login, whatever the last check found: the user
    /// may have signed in a moment ago.
    pub(super) fn profiles_list(&self, reply: Reply) {
        let profiles = self.profiles();
        let inputs = self.inputs.clone();
        let programs = self.login_programs();
        let source = self.config.claude_config_source;
        let home = self.home.clone();
        tokio::spawn(async move {
            let checked = async {
                let checked = check_logins(
                    profiles.clone(),
                    programs,
                    source,
                    home,
                    BTreeMap::new(),
                    BTreeSet::new(),
                )
                .await?;
                let programs = checked.programs;
                let logins = checked.logins;
                let states = tokio::task::spawn_blocking(move || {
                    let states: Vec<ProfileState> = profiles
                        .into_iter()
                        .zip(&logins)
                        .map(|(profile, checked)| {
                            // Not waited on: `profiles_checked` sets the sign-in again with the
                            // agents' waits.
                            let sign_in = checked.login.sign_in(false);
                            let kind = checked.known.kind();
                            let name = programs.of(&profile).name;
                            let shell = SignInShell::CURRENT;
                            profile_state(profile, sign_in, kind, shell, &name, source)
                        })
                        .collect();
                    (states, logins)
                })
                .await
                .map_err(|error| error.to_string())?;
                Ok::<_, String>(states)
            };
            let (profiles, logins) = match checked.await {
                Ok(checked) => checked,
                Err(error) => return agents::respond(reply, Err(errors::internal(error))),
            };
            let input = HubInput::ProfilesChecked {
                profiles,
                logins,
                reply,
            };
            if let Err(unsent) = inputs.send(input).await
                && let HubInput::ProfilesChecked { reply, .. } = unsent.0
            {
                agents::respond(
                    reply,
                    Err(errors::internal("the daemon is stopping".to_owned())),
                );
            }
        });
    }

    /// Keeps what the check found, ends the waits the logins end, then answers `profiles.list`
    /// with each profile's spend. A profile removed while the check ran starts no count.
    pub(super) fn profiles_checked(
        &mut self,
        mut profiles: Vec<ProfileState>,
        logins: &[CheckedLogin],
        reply: Reply,
    ) {
        for checked in logins {
            self.known_logins
                .insert(checked.profile, checked.known.clone());
        }
        self.end_sign_in_waits(logins);
        let waited_on = self.profiles_waited_on();
        for (state, checked) in profiles.iter_mut().zip(logins) {
            state.sign_in = checked.login.sign_in(waited_on.contains(&state.profile.id));
            let id = state.profile.id;
            state.spend = self.profile(id).is_ok().then(|| self.spend_or_start(id));
        }
        agents::respond(
            reply,
            Ok(ResponseBody::Profiles {
                profiles,
                environment_credentials: environment_credentials(),
            }),
        );
    }

    /// The profiles one of whose agents waits on a sign-in: its turn found no valid login after
    /// the profile's credentials file was last written, as when Claude Code could not refresh an
    /// expired OAuth session. The wait ends once the file is written again. A profile whose
    /// agents get the daemon's API key or token is left out: its turns never tried the file.
    fn profiles_waited_on(&self) -> BTreeSet<ProfileId> {
        let keyed = environment_credentials() == EnvironmentCredentials::Set;
        let mut waited_on = BTreeSet::new();
        for agent in self.agents.values() {
            let id = agent.record.profile;
            let tries_the_file = !keyed
                || self
                    .profile(id)
                    .is_ok_and(|profile| profile.credentials == CredentialSource::SignIn);
            if agent.view.summary().sign_in_wait == SignInWait::Waiting && tries_the_file {
                waited_on.insert(id);
            }
        }
        waited_on
    }

    /// The profiles one of whose agents runs a `claude`, none of which waits on a sign-in. Their
    /// turns tell whether the login works, while their `claude` rewrite `.claude.json` all the
    /// time: the periodic check asks Claude Code nothing on that file's changes alone.
    fn profiles_at_work(&self) -> BTreeSet<ProfileId> {
        let waited_on: BTreeSet<ProfileId> = self
            .agents
            .values()
            .filter(|agent| agent.view.summary().sign_in_wait == SignInWait::Waiting)
            .map(|agent| agent.record.profile)
            .collect();
        self.agents
            .values()
            .filter(|agent| agent.process.is_some())
            .map(|agent| agent.record.profile)
            .filter(|profile| !waited_on.contains(profile))
            .collect()
    }

    /// Ends the wait of each agent whose profile signed in after its turn found no login.
    fn end_sign_in_waits(&mut self, logins: &[CheckedLogin]) {
        let mut signed_in: Vec<AgentId> = Vec::new();
        for agent in self.agents.values_mut() {
            let written = logins
                .iter()
                .find(|login| login.profile == agent.record.profile)
                .and_then(|login| login.written);
            if let Some(written) = written
                && agent.view.profile_signed_in(written)
            {
                signed_in.push(agent.record.id);
            }
        }
        self.sign_in_waits_ended(&signed_in);
    }

    /// Asks about the login of `profile`, which signed in, whatever the daemon knows of it: a
    /// check may have seen its files while they were written. Waits for the check that runs.
    pub(super) fn check_new_sign_in(&mut self, profile: ProfileId) {
        self.signed_in_now.insert(profile);
        if !self.checking_sign_ins {
            self.check_new_sign_ins();
        }
    }

    fn check_new_sign_ins(&mut self) {
        for profile in std::mem::take(&mut self.signed_in_now) {
            self.known_logins.remove(&profile);
        }
        self.check_sign_ins();
    }

    /// Ends the wait of the agents of `profile`, which signed in just now.
    pub(super) fn end_waits_of(&mut self, profile: ProfileId) {
        let now = state::now();
        let mut signed_in = Vec::new();
        for agent in self.agents.values_mut() {
            if agent.record.profile == profile && agent.view.profile_signed_in(now) {
                signed_in.push(agent.record.id);
            }
        }
        self.sign_in_waits_ended(&signed_in);
    }

    fn sign_in_waits_ended(&mut self, agents: &[AgentId]) {
        for &agent in agents {
            self.publish(agent);
        }
        self.restart_signed_in(agents);
    }

    /// Checks the profiles' logins away from the hub, unless the last check still runs. A harness
    /// is asked only about the profiles whose files changed since the last check.
    pub(super) fn check_sign_ins(&mut self) {
        if self.checking_sign_ins {
            return;
        }
        self.checking_sign_ins = true;
        let profiles = self.profiles();
        let inputs = self.inputs.clone();
        let programs = self.login_programs();
        let source = self.config.claude_config_source;
        let home = self.home.clone();
        let known = self.known_logins.clone();
        let at_work = self.profiles_at_work();
        tokio::spawn(async move {
            let checked = check_logins(profiles, programs, source, home, known, at_work).await;
            let logins = match checked {
                Ok(checked) => Some(checked.logins),
                Err(error) => {
                    tracing::warn!("cannot check the profiles' sign-ins: {error}");
                    None
                }
            };
            // The hub is gone once the daemon stops.
            let _ = inputs.send(HubInput::SignInsChecked(logins)).await;
        });
    }

    /// Keeps what the check found, ends the waits its logins end, and tells the clients when a
    /// profile signed in or out, or changed its kind of login, since the last check, so that they
    /// ask `profiles.list` again. A profile the last check did not see counts as changed: it may
    /// have signed in since its client listed it. The daemon's first check tells nothing, as a
    /// client lists the profiles when it connects.
    pub(super) fn sign_ins_checked(&mut self, logins: Option<Vec<CheckedLogin>>) {
        self.checking_sign_ins = false;
        if let Some(logins) = logins {
            self.apply_sign_ins(logins);
        }
        if !self.signed_in_now.is_empty() {
            self.check_new_sign_ins();
        }
    }

    fn apply_sign_ins(&mut self, logins: Vec<CheckedLogin>) {
        self.end_sign_in_waits(&logins);
        let waited_on = self.profiles_waited_on();
        let sign_ins: BTreeMap<ProfileId, SignIn> = logins
            .iter()
            .map(|checked| {
                let waits = waited_on.contains(&checked.profile);
                (checked.profile, checked.login.sign_in(waits))
            })
            .collect();
        let kind_changed = logins.iter().any(|checked| {
            self.known_logins
                .get(&checked.profile)
                .is_some_and(|known| known.kind() != checked.known.kind())
        });
        self.known_logins = logins
            .into_iter()
            .map(|checked| (checked.profile, checked.known))
            .collect();
        let first = self.sign_ins.is_empty();
        let changed = !first
            && (kind_changed
                || sign_ins
                    .iter()
                    .any(|(profile, sign_in)| self.sign_ins.get(profile) != Some(sign_in)));
        self.sign_ins = sign_ins;
        if changed {
            let profiles = self.profiles();
            self.emit(LogName::Daemon, Event::ProfilesChanged { profiles });
        }
    }

    fn login_programs(&self) -> Programs {
        Programs {
            claude: self.claude_launcher(),
            codex: self.config.codex_program.clone(),
        }
    }

    /// The server a profile picks exists.
    fn check_server(&self, server: Option<ModelServerId>) -> Result<(), ErrorBody> {
        match server {
            Some(server) => self.settings.model_servers.get(server).map(|_| ()),
            None => Ok(()),
        }
    }

    pub(super) fn profiles_add(&mut self, params: ProfileAddParams, reply: Reply) {
        if let Err(error) = self.check_server(params.model_server) {
            return agents::respond(reply, Err(error));
        }
        let mut profiles = self.settings.profiles.clone();
        let home = std::env::var_os(HOME_ENV).map(PathBuf::from);
        let added = profiles.add(params, home.as_deref(), &self.config.claude_config_dir);
        let saved = added.and_then(|profile| {
            self.save_profiles(profiles)?;
            Ok(profile)
        });
        self.answer_with_state(saved, reply);
    }

    pub(super) fn profiles_change(&mut self, params: ProfileChangeParams, reply: Reply) {
        let picked = match params.model_server {
            Some(ModelServerChoice::Server(server)) => Some(server),
            Some(ModelServerChoice::None) | None => None,
        };
        if let Err(error) = self.check_server(picked) {
            return agents::respond(reply, Err(error));
        }
        let id = params.profile;
        let server = |hub: &Self| {
            hub.profile(id)
                .ok()
                .and_then(|profile| profile.model_server)
        };
        let login_stays = |hub: &Self| hub.profile(id).is_ok_and(|profile| keeps_login(&profile));
        let before = server(self);
        let login_stayed = login_stays(self);
        let mut profiles = self.settings.profiles.clone();
        let changed = profiles.change(params, &self.config.claude_config_dir);
        let saved = changed.and_then(|profile| {
            self.save_profiles(profiles)?;
            Ok(profile)
        });
        // First: a message that waited for the old server may go at once.
        if login_stays(self) != login_stayed {
            self.login_choice_changed(id);
        }
        if server(self) != before {
            self.recheck_model_waits(id);
        }
        self.answer_with_state(saved, reply);
    }

    /// Removes a profile no agent uses, running or not: an agent keeps its profile for good.
    pub(super) fn profiles_remove(&mut self, id: ProfileId) -> Result<ResponseBody, ErrorBody> {
        let users: Vec<AgentId> = self
            .agents
            .values()
            .filter(|agent| agent.record.profile == id)
            .map(|agent| agent.record.id)
            .collect();
        if !users.is_empty() {
            let ids: Vec<String> = users.iter().map(|agent| agent.get().to_string()).collect();
            return Err(ErrorBody::new(
                ErrorCode::ProfileInUse,
                format!(
                    "agents {} use the profile: close them first",
                    ids.join(", ")
                ),
            ));
        }
        if self.transfers.uses_profile(id) {
            return Err(ErrorBody::new(
                ErrorCode::ProfileInUse,
                "a conversation comes to the profile from another machine".to_owned(),
            ));
        }
        if self.moves_use_profile(id) {
            return Err(ErrorBody::new(
                ErrorCode::ProfileInUse,
                "a conversation moves to or from the profile".to_owned(),
            ));
        }
        let mut profiles = self.settings.profiles.clone();
        profiles.remove(id)?;
        self.save_profiles(profiles)?;
        self.plan_usage.remove(&id);
        self.code_sign_ins.remove(&id);
        self.forget_spend(id);
        Ok(ResponseBody::Done)
    }

    /// Saves the profiles, then applies them and tells the clients. Nothing changes when they
    /// cannot be saved.
    fn save_profiles(&mut self, profiles: ProfileList) -> Result<(), ErrorBody> {
        let updated = DaemonSettings {
            profiles,
            ..self.settings.clone()
        };
        updated
            .save(&self.state.settings_file())
            .map_err(|error| errors::internal(errors::chain(&error)))?;
        // What another program listed is not what the profile's new one keeps.
        self.program_sessions.retain(|&id, _| {
            let program = |profiles: &ProfileList| {
                let profile = profiles.get(id, &self.config.claude_config_dir);
                profile.map(|profile| profile.program)
            };
            program(&self.settings.profiles) == program(&updated.profiles)
        });
        self.settings = updated;
        let profiles = self.profiles();
        self.emit(LogName::Daemon, Event::ProfilesChanged { profiles });
        Ok(())
    }

    /// Applies what the harness of one of the profile's agents said of its plan usage, and tells
    /// the clients when the usage changed.
    pub(super) fn plan_usage_reported(&mut self, profile: ProfileId, report: &PlanUsageReport) {
        let usage = self.plan_usage.entry(profile).or_default();
        if report.apply(usage, state::now()) {
            self.plan_usage_changed(profile);
        }
    }

    /// Applies what the harness read of the profile's plan usage when asked, and tells the clients
    /// whatever changed.
    pub(super) fn plan_usage_refreshed(&mut self, profile: ProfileId, read: &PlanUsageRead) {
        let usage = self.plan_usage.entry(profile).or_default();
        read.apply(usage, state::now());
        self.plan_usage_changed(profile);
    }

    /// Tells the clients the profile's usage: the default profile's with the event an older app
    /// reads too.
    fn plan_usage_changed(&mut self, profile: ProfileId) {
        let usage = self.plan_usage.get(&profile).cloned().unwrap_or_default();
        let event = if profile.is_default() {
            Event::PlanUsageChanged(usage)
        } else {
            Event::ProfilePlanUsageChanged(ProfilePlanUsage { profile, usage })
        };
        self.emit(LogName::Daemon, event);
    }

    /// What the transcript says when the harness finds no valid login for the profile, with the
    /// command that signs in. For Claude Code, that is the command for the kind of login the last
    /// check found, else the subscription's and a word on the Console's. Looks for the program on
    /// Windows, as starting an agent does.
    pub(super) fn sign_in_notice(&self, id: ProfileId) -> String {
        let Ok(profile) = self.profile(id) else {
            return format!(
                "Claude Code could not sign in, and the agent's profile {} no longer exists.",
                id.get()
            );
        };
        if let Some(server) = profile.model_server
            && let Ok(server) = self.settings.model_servers.get(server)
            && profile.model_server_login == ModelServerLogin::Placeholder
        {
            return format!(
                "The model server {} refused the sign-in of the profile {}. If the server needs a key, set it in the settings of the profile's program, then send your message again.",
                server.settings.name, profile.name
            );
        }
        let kind = self.known_logins.get(&id).and_then(KnownLogin::kind);
        let programs = ResolvedPrograms::resolve(&self.login_programs());
        let program = &programs.of(&profile).name;
        let command = sign_in_command(
            &profile,
            SignInShell::CURRENT,
            program,
            self.config.claude_config_source,
            kind.unwrap_or_default(),
        );
        if profile.harness == HarnessKind::Codex {
            return format!(
                "The profile {} is not signed in to Codex, or its login expired. Run this command in a terminal on the daemon's machine to sign in, then send your message again: {command}",
                profile.name
            );
        }
        if profile.harness == HarnessKind::Acp {
            return format!(
                "The program of the profile {} asks for a sign-in. Run this command in a terminal on the daemon's machine, sign in to the program there, then send your message again: {command}",
                profile.name
            );
        }
        let console_note = if kind.is_none() {
            format!(" (add {CONSOLE_LOGIN_FLAG} for an Anthropic Console account)")
        } else {
            String::new()
        };
        let name = &profile.name;
        if profile.credentials == CredentialSource::Environment
            && environment_credentials() == EnvironmentCredentials::Set
        {
            return format!(
                "Claude Code refused the API key or token in the daemon's environment ({API_KEY_ENV}, {AUTH_TOKEN_ENV}), which the profile {name} uses. Check them, or stop the profile from using them and run this command in a terminal on the daemon's machine to sign in{console_note}: {command}"
            );
        }
        format!(
            "The profile {name} is not signed in, or its login expired. Run this command in a terminal on the daemon's machine to sign in{console_note}, then send your message again: {command}"
        )
    }

    /// Answers with the profile, whether it is signed in, how to sign in to it and its spend,
    /// from a task: the sign-in check runs `claude` and reads the folder.
    fn answer_with_state(&mut self, profile: Result<Profile, ErrorBody>, reply: Reply) {
        let profile = match profile {
            Ok(profile) => profile,
            Err(error) => return agents::respond(reply, Err(error)),
        };
        let programs = self.login_programs();
        let source = self.config.claude_config_source;
        let home = self.home.clone();
        let waited_on = self.profiles_waited_on().contains(&profile.id);
        let spend = self.spend_or_start(profile.id);
        let codex = (profile.harness == HarnessKind::Codex).then(|| self.codex_server(&profile));
        let acp = (profile.harness == HarnessKind::Acp).then(|| profile.clone());
        tokio::spawn(async move {
            let state = async {
                if let Some(server) = codex {
                    // The sign-in command runs a `codex` that refuses a missing folder.
                    let made = tokio::task::spawn_blocking(move || server.make_home()).await;
                    if let Ok(Err(error)) = made {
                        tracing::warn!(%error, "cannot make the profile's folder");
                    }
                }
                if let Some(profile) = acp {
                    // The sign-in command runs a program that may refuse a missing folder.
                    let made =
                        tokio::task::spawn_blocking(move || acp::make_folder(&profile)).await;
                    if let Ok(Err(error)) = made {
                        tracing::warn!(%error, "cannot make the profile's folder");
                    }
                }
                let checked = check_logins(
                    vec![profile.clone()],
                    programs,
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
                let name = checked.programs.of(&profile).name;
                tokio::task::spawn_blocking(move || ProfileState {
                    spend: Some(spend),
                    ..profile_state(profile, sign_in, kind, SignInShell::CURRENT, &name, source)
                })
                .await
                .map_err(|error| error.to_string())
            };
            let result = match state.await {
                Ok(state) => Ok(ResponseBody::Profile(state)),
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
        Some(vec![CheckedLogin::for_tests(ProfileId::DEFAULT, sign_in)])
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
            matches!(signed_in.as_slice(), [frame] if frame.contains(r#""type":"profiles_changed""#)),
            "{signed_in:?}"
        );
        assert!(unchanged.is_empty(), "{unchanged:?}");
        assert!(failed.is_empty(), "{failed:?}");
        assert!(!hub.checking_sign_ins);
        assert_eq!(
            hub.sign_ins.get(&ProfileId::DEFAULT),
            Some(&SignIn::SignedIn)
        );
    }

    /// The kind of login goes with the profile's state, so a change of it alone tells the clients.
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
                ..CheckedLogin::for_tests(ProfileId::DEFAULT, SignIn::SignedIn)
            }])
        };

        hub.sign_ins_checked(check(LoginKind::Subscription));
        hub.sign_ins_checked(check(LoginKind::Subscription));
        let unchanged = sent(&mut frames);
        hub.sign_ins_checked(check(LoginKind::Console));
        let console = sent(&mut frames);

        assert!(unchanged.is_empty(), "{unchanged:?}");
        assert!(
            matches!(console.as_slice(), [frame] if frame.contains(r#""type":"profiles_changed""#)),
            "{console:?}"
        );
    }

    #[test]
    fn a_profile_added_since_the_last_check_tells_the_clients_and_a_removed_one_does_not() {
        let temp = tempfile::tempdir().unwrap();
        let mut hub = Hub::for_tests(&temp.path().join("state"));
        let (client, mut frames) = mpsc::channel(16);
        hub.clients.push(client);
        let work = ProfileId::new(1);
        let checked = |profiles: &[ProfileId]| -> Vec<CheckedLogin> {
            profiles
                .iter()
                .map(|profile| CheckedLogin::for_tests(*profile, SignIn::NotSignedIn))
                .collect()
        };

        hub.sign_ins_checked(Some(checked(&[ProfileId::DEFAULT])));
        hub.sign_ins_checked(Some(checked(&[ProfileId::DEFAULT, work])));
        let added = sent(&mut frames);
        hub.sign_ins_checked(Some(checked(&[ProfileId::DEFAULT])));
        let removed = sent(&mut frames);

        assert!(
            matches!(added.as_slice(), [frame] if frame.contains(r#""type":"profiles_changed""#)),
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

        hub.plan_usage_reported(ProfileId::DEFAULT, &info(0.4));
        let first = hub.plan_usage[&ProfileId::DEFAULT].clone();
        hub.plan_usage_reported(ProfileId::DEFAULT, &info(0.4));
        // `updated_at` counts milliseconds.
        std::thread::sleep(std::time::Duration::from_millis(5));
        hub.plan_usage_reported(ProfileId::DEFAULT, &info(0.45));
        let latest = hub.plan_usage[&ProfileId::DEFAULT].clone();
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
        assert_eq!(restored.plan_usage.get(&ProfileId::DEFAULT), Some(&latest));
    }

    /// The list gives each profile its spend, and starts no count for a profile removed while
    /// the check ran.
    #[test]
    fn the_list_gives_the_spend_of_the_profiles_that_remain() {
        use cockpit_protocol::{ClaudeRoute, CostUsd};
        use tokio::sync::oneshot;

        let temp = tempfile::tempdir().unwrap();
        let mut hub = Hub::for_tests(&temp.path().join("state"));
        hub.spend_counted(ProfileId::DEFAULT, CostUsd::new(0.5));
        let removed = ProfileId::new(4);
        let state = |id: ProfileId| ProfileState {
            profile: Profile {
                id,
                name: format!("Profile {}", id.get()),
                folder: temp.path().join(format!("claude-{}", id.get())),
                credentials: CredentialSource::SignIn,
                harness: HarnessKind::ClaudeCode,
                program: None,
                model_server: None,
                model_server_login: ModelServerLogin::Placeholder,
            },
            sign_in: SignIn::Unknown,
            sign_in_command: "claude auth login".to_owned(),
            console_sign_in_command: None,
            login: None,
            spend: None,
            route: ClaudeRoute::Anthropic,
        };
        let logins =
            [ProfileId::DEFAULT, removed].map(|id| CheckedLogin::for_tests(id, SignIn::SignedIn));
        let (reply, answered) = oneshot::channel();

        hub.profiles_checked(
            vec![state(ProfileId::DEFAULT), state(removed)],
            &logins,
            reply,
        );

        let Ok(ResponseBody::Profiles { profiles, .. }) =
            answered.blocking_recv().unwrap().into_result()
        else {
            panic!("expected the profiles");
        };
        let spends: Vec<Option<CostUsd>> = profiles
            .iter()
            .map(|state| state.spend.map(|spend| spend.spent))
            .collect();
        assert_eq!(spends, [Some(CostUsd::new(0.5)), None]);
        assert!(!hub.spend.counts.contains_key(&removed));
    }

    /// A removed profile's count goes, from the file too, and the others stay.
    #[test]
    fn a_removed_profile_forgets_its_spend() {
        use cockpit_protocol::CostUsd;

        use crate::store::{SpendFile, StateDir};

        let temp = tempfile::tempdir().unwrap();
        let state = temp.path().join("state");
        let mut hub = Hub::for_tests(&state);
        let mut profiles = hub.settings.profiles.clone();
        let params = ProfileAddParams {
            name: "Work".to_owned(),
            folder: Some(temp.path().join("work-claude")),
            credentials: CredentialSource::SignIn,
            harness: HarnessKind::ClaudeCode,
            program: None,
            model_server: None,
            model_server_login: ModelServerLogin::Placeholder,
        };
        let work = profiles
            .add(params, None, &hub.config.claude_config_dir)
            .unwrap();
        hub.save_profiles(profiles).unwrap();
        hub.spend_counted(ProfileId::DEFAULT, CostUsd::new(0.5));
        hub.spend_counted(work.id, CostUsd::new(1.0));

        hub.profiles_remove(work.id).unwrap();

        let saved = SpendFile::load(&StateDir::create(&state).unwrap().spend_file()).unwrap();
        assert_eq!(saved.counts, hub.spend.counts);
        assert!(!saved.counts.contains_key(&work.id));
        assert_eq!(saved.counts[&ProfileId::DEFAULT].spent, CostUsd::new(0.5));
    }

    /// The notice gives the command for the kind of login the last check found, and without
    /// one, the subscription's with a word on the Console's.
    #[test]
    fn the_sign_in_notice_gives_the_command_of_the_profiles_login() {
        use cockpit_protocol::LoginKind;

        let temp = tempfile::tempdir().unwrap();
        let mut hub = Hub::for_tests(&temp.path().join("state"));
        let mut notice = |kind| {
            hub.known_logins
                .insert(ProfileId::DEFAULT, KnownLogin::for_tests(kind));
            hub.sign_in_notice(ProfileId::DEFAULT)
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

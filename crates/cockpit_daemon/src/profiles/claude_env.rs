use std::env;
use std::path::PathBuf;

use cockpit_protocol::{CredentialSource, EnvironmentCredentials, ModelServerLogin, Profile};
use tokio::process::Command;

use crate::daemon_config::CLAUDE_CONFIG_DIR_ENV;
use crate::profiles::ROUTE_ENV;
use crate::profiles::route::{placeholder_variable, settings_file};

/// A login token that would take the place of any folder's login.
pub(crate) const OAUTH_TOKEN_ENV: &str = "CLAUDE_CODE_OAUTH_TOKEN";
/// An API key, which Claude Code prefers to the folder's login.
pub const API_KEY_ENV: &str = "ANTHROPIC_API_KEY";
/// A token sent as a bearer token, which Claude Code also prefers to the folder's login.
pub const AUTH_TOKEN_ENV: &str = "ANTHROPIC_AUTH_TOKEN";
/// The variables a profile that takes its credentials from the environment passes on.
pub const ENVIRONMENT_CREDENTIALS_ENV: [&str; 2] = [API_KEY_ENV, AUTH_TOKEN_ENV];

/// Whether the daemon's `ANTHROPIC_API_KEY` and `ANTHROPIC_AUTH_TOKEN`, and the switches of
/// [`ROUTE_ENV`], reach a profile's `claude`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum FromEnvironment {
    /// The variables pass as the daemon's environment has them, set or not.
    Keep,
    Remove,
}

impl From<CredentialSource> for FromEnvironment {
    fn from(credentials: CredentialSource) -> Self {
        match credentials {
            CredentialSource::Environment => Self::Keep,
            CredentialSource::SignIn => Self::Remove,
        }
    }
}

/// What an agent's `claude` gets from its profile.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ClaudeEnv {
    /// `CLAUDE_CONFIG_DIR`, or `None` for the default profile, whose `claude` gets the daemon's
    /// own.
    pub(crate) config_dir: Option<PathBuf>,
    pub(crate) credentials: FromEnvironment,
    pub(crate) login: LoginSent,
}

/// What `claude` sends to sign in, when nothing in its environment says so.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum LoginSent {
    /// The login of the profile's folder.
    Folder,
    /// A made-up token, unless this `settings.json` gives a credential of its own.
    Placeholder { settings: PathBuf },
}

/// What a model server gets in the place of a login. It is no secret.
const PLACEHOLDER_TOKEN: &str = "local";

impl ClaudeEnv {
    pub(crate) fn new(profile: &Profile) -> Self {
        Self {
            config_dir: (!profile.id.is_default()).then(|| profile.folder.clone()),
            credentials: credentials_of(profile),
            login: if keeps_login(profile) {
                LoginSent::Placeholder {
                    settings: settings_file(&profile.folder),
                }
            } else {
                LoginSent::Folder
            },
        }
    }

    /// The default profile's, without the daemon's credentials.
    #[cfg(test)]
    pub(crate) fn for_tests() -> Self {
        Self {
            config_dir: None,
            credentials: FromEnvironment::Remove,
            login: LoginSent::Folder,
        }
    }

    /// Sets the variables of a `claude` command. The command's other variables come from the
    /// daemon's environment. Reads the profile's settings for a model server: it blocks.
    pub(crate) fn apply(&self, command: &mut Command) {
        command.env_remove(OAUTH_TOKEN_ENV);
        if self.credentials == FromEnvironment::Remove {
            for name in ENVIRONMENT_CREDENTIALS_ENV.into_iter().chain(ROUTE_ENV) {
                command.env_remove(name);
            }
        }
        if let LoginSent::Placeholder { settings } = &self.login
            && let Some(name) = placeholder_variable(settings)
        {
            command.env(name, PLACEHOLDER_TOKEN);
        }
        if let Some(folder) = &self.config_dir {
            command.env(CLAUDE_CONFIG_DIR_ENV, folder);
        }
    }
}

/// Whether the login of the profile's folder stays off the model server.
pub(crate) fn keeps_login(profile: &Profile) -> bool {
    profile.model_server.is_some() && profile.model_server_login == ModelServerLogin::Placeholder
}

/// Whether the profile's program gets the keys of the daemon's environment. They are a provider's,
/// so a model server gets none.
pub(crate) fn credentials_of(profile: &Profile) -> FromEnvironment {
    if keeps_login(profile) {
        FromEnvironment::Remove
    } else {
        profile.credentials.into()
    }
}

/// Whether the daemon's environment has `ANTHROPIC_API_KEY` or `ANTHROPIC_AUTH_TOKEN`. Their
/// values are never read.
pub(crate) fn environment_credentials() -> EnvironmentCredentials {
    if ENVIRONMENT_CREDENTIALS_ENV
        .iter()
        .any(|name| env::var_os(name).is_some())
    {
        EnvironmentCredentials::Set
    } else {
        EnvironmentCredentials::Unset
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use cockpit_protocol::{HarnessKind, ModelServerId, ProfileId};

    use super::*;

    fn profile(id: u32, credentials: CredentialSource) -> Profile {
        Profile {
            id: ProfileId::new(id),
            name: "Work".to_owned(),
            folder: PathBuf::from("/home/sam/.claude-work"),
            credentials,
            harness: HarnessKind::ClaudeCode,
            program: None,
            model_server: None,
            model_server_login: ModelServerLogin::Placeholder,
        }
    }

    /// The variables the command sets, and `None` for those it removes.
    fn changes(env: &ClaudeEnv) -> Vec<(String, Option<String>)> {
        let mut command = Command::new("claude");
        env.apply(&mut command);
        let mut changes: Vec<(String, Option<String>)> = command
            .as_std()
            .get_envs()
            .map(|(name, value)| {
                let value = value.map(|value| value.to_string_lossy().into_owned());
                (name.to_string_lossy().into_owned(), value)
            })
            .collect();
        changes.sort();
        changes
    }

    /// What a signed-in profile's `claude` loses: the daemon's logins and route switches.
    fn removed() -> Vec<(String, Option<String>)> {
        let mut removed: Vec<(String, Option<String>)> = ENVIRONMENT_CREDENTIALS_ENV
            .into_iter()
            .chain(ROUTE_ENV)
            .chain([OAUTH_TOKEN_ENV])
            .map(|name| (name.to_owned(), None))
            .collect();
        removed.sort();
        removed
    }

    #[test]
    fn an_added_profile_names_its_folder_and_leaves_out_the_daemons_logins_and_routes() {
        let env = ClaudeEnv::new(&profile(2, CredentialSource::SignIn));
        let mut expected = removed();
        expected.push((
            CLAUDE_CONFIG_DIR_ENV.to_owned(),
            Some("/home/sam/.claude-work".to_owned()),
        ));
        expected.sort();

        assert_eq!(changes(&env), expected);
    }

    #[test]
    fn the_default_profile_keeps_the_daemons_folder() {
        let env = ClaudeEnv::new(&profile(0, CredentialSource::SignIn));

        assert_eq!(env.config_dir, None);
        assert_eq!(changes(&env), removed());
    }

    #[test]
    fn a_profile_that_uses_the_environment_keeps_its_key_token_and_routes_and_loses_the_oauth_one()
    {
        let env = ClaudeEnv::new(&profile(2, CredentialSource::Environment));

        let changes = changes(&env);

        for name in ENVIRONMENT_CREDENTIALS_ENV.into_iter().chain(ROUTE_ENV) {
            assert!(
                !changes.iter().any(|(changed, _)| changed == name),
                "{name}"
            );
        }
        assert!(changes.contains(&(OAUTH_TOKEN_ENV.to_owned(), None)));
        assert_eq!(
            env.config_dir.as_deref(),
            Some(Path::new("/home/sam/.claude-work"))
        );
    }

    /// The credentials a `claude` gets in a profile with a model server, whose `settings.json`
    /// holds `settings`.
    fn made_up(
        settings: &str,
        credentials: CredentialSource,
        login: ModelServerLogin,
    ) -> Vec<(String, String)> {
        let folder = tempfile::tempdir().unwrap();
        std::fs::write(folder.path().join("settings.json"), settings).unwrap();
        let env = ClaudeEnv::new(&Profile {
            folder: folder.path().to_owned(),
            model_server: Some(ModelServerId::new(1)),
            model_server_login: login,
            ..profile(2, credentials)
        });
        changes(&env)
            .into_iter()
            .filter(|(name, _)| {
                let mut names = ENVIRONMENT_CREDENTIALS_ENV.iter().chain(&[OAUTH_TOKEN_ENV]);
                names.any(|known| known == name)
            })
            .filter_map(|(name, value)| Some((name, value?)))
            .collect()
    }

    fn token(
        settings: &str,
        credentials: CredentialSource,
        login: ModelServerLogin,
    ) -> Option<String> {
        let mut sent = made_up(settings, credentials, login).into_iter();
        sent.next().map(|(name, value)| {
            assert_eq!(name, AUTH_TOKEN_ENV);
            value
        })
    }

    /// Claude Code would send the login of the folder to the server.
    #[test]
    fn a_model_server_gets_a_made_up_token() {
        use CredentialSource::{Environment, SignIn};
        use ModelServerLogin::{Own, Placeholder};

        let plain = r#"{"env": {"ANTHROPIC_BASE_URL": "http://127.0.0.1:8080"}}"#;
        let made_up = Some("local".to_owned());

        assert_eq!(token(plain, SignIn, Placeholder), made_up);
        assert_eq!(token("not json", SignIn, Placeholder), made_up);
        assert_eq!(token(plain, Environment, Placeholder), made_up);
        assert_eq!(token(plain, SignIn, Own), None);
    }

    /// Claude Code sends both an API key and a token when it has both.
    #[test]
    fn a_credential_of_the_profiles_settings_stands_alone() {
        for settings in [
            r#"{"env": {"ANTHROPIC_AUTH_TOKEN": "abc"}}"#,
            r#"{"env": {"ANTHROPIC_API_KEY": "abc"}}"#,
            r#"{"apiKeyHelper": "print-key"}"#,
        ] {
            let token = token(
                settings,
                CredentialSource::SignIn,
                ModelServerLogin::Placeholder,
            );
            assert_eq!(token, None, "{settings}");
        }
    }

    /// The settings' variables replace those of the environment.
    #[test]
    fn a_blank_token_of_the_profiles_settings_does_not_replace_the_made_up_one() {
        let blank = r#"{"env": {"ANTHROPIC_AUTH_TOKEN": ""}}"#;

        let sent = made_up(
            blank,
            CredentialSource::SignIn,
            ModelServerLogin::Placeholder,
        );

        assert_eq!(sent, [(API_KEY_ENV.to_owned(), "local".to_owned())]);
    }

    #[test]
    fn two_blank_credentials_of_the_settings_leave_a_third_for_the_made_up_one() {
        let blank = r#"{"env": {"ANTHROPIC_AUTH_TOKEN": "", "ANTHROPIC_API_KEY": ""}}"#;

        let sent = made_up(
            blank,
            CredentialSource::SignIn,
            ModelServerLogin::Placeholder,
        );

        assert_eq!(sent, [(OAUTH_TOKEN_ENV.to_owned(), "local".to_owned())]);
    }

    /// Claude Code takes a blank one as none, and would send the login.
    #[test]
    fn a_blank_credential_of_the_profiles_settings_counts_as_none() {
        for settings in [
            r#"{"env": {"ANTHROPIC_API_KEY": ""}}"#,
            r#"{"env": {"ANTHROPIC_API_KEY": " "}}"#,
            r#"{"env": {"ANTHROPIC_API_KEY": null}}"#,
            r#"{"apiKeyHelper": ""}"#,
        ] {
            let token = token(
                settings,
                CredentialSource::SignIn,
                ModelServerLogin::Placeholder,
            );
            assert_eq!(token.as_deref(), Some("local"), "{settings}");
        }
    }
}

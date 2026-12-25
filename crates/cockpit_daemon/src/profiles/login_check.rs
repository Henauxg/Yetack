//! Whether a profile is signed in. Claude Code says so (`claude auth status`), and the daemon
//! asks it again only when a file that holds a login changed: it costs a process. When `claude`
//! does not answer, the folder's credentials file tells, as far as its metadata can.

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use cockpit_protocol::{
    CredentialSource, HarnessKind, LoginKind, Profile, ProfileId, SignIn, Timestamp,
};
use tokio::task::JoinSet;

use crate::daemon_config::ClaudeConfigSource;
use crate::harness::codex::{CodexEnv, CodexServer, helper};
use crate::process::program::{self, ClaudeLauncher, HarnessProgram, TerminalName};
use crate::profiles::auth_status::{AuthStatus, auth_status};
use crate::profiles::{ClaudeEnv, FromEnvironment};

/// Where Claude Code keeps a subscription's login in its folder, outside the macOS Keychain.
const CREDENTIALS_FILE: &str = ".credentials.json";
/// Codex's credentials file. Its settings can choose the system's key store instead.
const CODEX_CREDENTIALS_FILE: &str = "auth.json";
/// Claude Code's own file, which holds an Anthropic Console account's key outside the macOS
/// Keychain. The default profile's is in the home folder, unless `CLAUDE_CONFIG_DIR` names it.
const CONFIG_FILE: &str = ".claude.json";
/// The size under which a credentials file holds no login: `claude auth logout` leaves `{}`.
const MIN_LOGIN_BYTES: u64 = 16;

/// Where Claude Code can keep a subscription's login, which decides what a missing credentials
/// file means.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LoginStore {
    File,
    /// The macOS Keychain, or the folder's file when the Keychain cannot be used.
    #[cfg_attr(
        not(any(target_os = "macos", test)),
        expect(dead_code, reason = "only macOS has the Keychain")
    )]
    KeychainOrFile,
}

impl LoginStore {
    #[cfg(target_os = "macos")]
    const CURRENT: Self = Self::KeychainOrFile;
    #[cfg(not(target_os = "macos"))]
    const CURRENT: Self = Self::File;

    fn sign_in(self, has_credentials_file: bool) -> SignIn {
        match (has_credentials_file, self) {
            (true, _) => SignIn::SignedIn,
            (false, Self::File) => SignIn::NotSignedIn,
            (false, Self::KeychainOrFile) => SignIn::Unknown,
        }
    }

    /// The sign-in, once a turn failed on the login after the credentials file was last written:
    /// the file holds no login Claude Code can use. The Keychain, which the daemon cannot see,
    /// may hold a newer one.
    fn failed_on(self, sign_in: SignIn) -> SignIn {
        match (sign_in, self) {
            (SignIn::SignedIn, Self::File) => SignIn::NotSignedIn,
            (SignIn::SignedIn, Self::KeychainOrFile) => SignIn::Unknown,
            (SignIn::NotSignedIn | SignIn::Unknown, _) => sign_in,
        }
    }
}

/// A profile's login as the daemon found it.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Login {
    sign_in: SignIn,
    /// What the sign-in reads as while one of the profile's agents waits on a sign-in: its turn
    /// failed on the login after the credentials file was last written.
    failed: SignIn,
}

impl Login {
    /// An ACP profile's: its program alone knows.
    const UNKNOWN: Self = Self {
        sign_in: SignIn::Unknown,
        failed: SignIn::Unknown,
    };

    /// The login `status` tells of, else the one the credentials file tells of.
    fn new(status: Option<AuthStatus>, has_credentials_file: bool) -> Self {
        let store = LoginStore::CURRENT;
        match status {
            Some(AuthStatus::SignedOut) => Self {
                sign_in: SignIn::NotSignedIn,
                failed: SignIn::NotSignedIn,
            },
            Some(AuthStatus::Subscription) => Self {
                sign_in: SignIn::SignedIn,
                failed: store.failed_on(SignIn::SignedIn),
            },
            // The daemon cannot tell when a key was written after a failed turn: Claude Code
            // rewrites `.claude.json` all the time.
            Some(AuthStatus::Key) => Self {
                sign_in: SignIn::SignedIn,
                failed: SignIn::Unknown,
            },
            None => {
                let sign_in = store.sign_in(has_credentials_file);
                Self {
                    sign_in,
                    failed: store.failed_on(sign_in),
                }
            }
        }
    }

    /// The profile's sign-in, `waited_on` when one of its agents waits on a sign-in.
    pub(crate) fn sign_in(self, waited_on: bool) -> SignIn {
        if waited_on { self.failed } else { self.sign_in }
    }
}

/// When a file was last written, and its size.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct FileStamp {
    modified: SystemTime,
    len: u64,
}

impl FileStamp {
    /// Reads the file's metadata: it blocks.
    fn of(path: &Path) -> Option<Self> {
        let metadata = std::fs::metadata(path).ok()?;
        Some(Self {
            modified: metadata.modified().ok()?,
            len: metadata.len(),
        })
    }
}

/// What the last check found of a profile's login: the stamps of the files that hold one, and
/// what Claude Code said of them through `program`. A check asks Claude Code again once a stamp
/// or the program changes.
#[derive(Debug, Clone)]
pub(crate) struct KnownLogin {
    credentials: Option<FileStamp>,
    config: Option<FileStamp>,
    status: Option<AuthStatus>,
    program: HarnessProgram,
}

impl KnownLogin {
    /// What Claude Code said of a login of `kind`, with no file, through plain `claude`.
    #[cfg(test)]
    pub(crate) fn for_tests(kind: Option<LoginKind>) -> Self {
        let status = match kind {
            None => AuthStatus::SignedOut,
            Some(LoginKind::Subscription) => AuthStatus::Subscription,
            Some(LoginKind::Console) => AuthStatus::Key,
        };
        Self {
            credentials: None,
            config: None,
            status: Some(status),
            program: HarnessProgram {
                path: PathBuf::from("claude"),
                name: program::TerminalName::Plain,
                leading: Vec::new(),
            },
        }
    }

    /// The kind of login Claude Code found, `None` without one or without its answer.
    pub(crate) fn kind(&self) -> Option<LoginKind> {
        self.status.and_then(AuthStatus::kind)
    }
}

/// What a check found of a profile's login.
#[derive(Debug)]
pub(crate) struct CheckedLogin {
    pub(crate) profile: ProfileId,
    pub(crate) login: Login,
    /// When the credentials file was last written, as by a sign-in.
    pub(crate) written: Option<Timestamp>,
    pub(crate) known: KnownLogin,
}

impl CheckedLogin {
    /// The profile's login as `sign_in` says, with no file and nothing Claude Code said.
    #[cfg(test)]
    pub(crate) fn for_tests(profile: ProfileId, sign_in: SignIn) -> Self {
        Self {
            profile,
            login: Login {
                sign_in,
                failed: LoginStore::CURRENT.failed_on(sign_in),
            },
            written: None,
            known: KnownLogin::for_tests(None),
        }
    }
}

/// The programs the daemon asks about the profiles' logins, by harness.
#[derive(Debug, Clone)]
pub(crate) struct Programs {
    pub(crate) claude: ClaudeLauncher,
    /// `codex`, or the path of another program.
    pub(crate) codex: PathBuf,
}

/// The programs a check ran.
#[derive(Debug, Clone)]
pub(crate) struct ResolvedPrograms {
    claude: HarnessProgram,
    codex: HarnessProgram,
}

impl ResolvedPrograms {
    /// Looks for files on Windows: it blocks. An ACP profile names its own program, which no check
    /// runs.
    pub(crate) fn resolve(programs: &Programs) -> Self {
        Self {
            claude: program::resolve(&programs.claude),
            codex: program::resolve_codex(&programs.codex),
        }
    }

    /// The program of `profile`. Claude Code's for an ACP profile without one, which starts no
    /// agent.
    pub(crate) fn of(&self, profile: &Profile) -> HarnessProgram {
        match (profile.harness, &profile.program) {
            (HarnessKind::Codex, _) => self.codex.clone(),
            (HarnessKind::Acp, Some(program)) => {
                let command = &program.command;
                HarnessProgram {
                    path: PathBuf::from(command.program()),
                    name: TerminalName::Words(command.words().to_vec()),
                    leading: command.leading_args().iter().map(OsString::from).collect(),
                }
            }
            (HarnessKind::ClaudeCode | HarnessKind::Acp, _) => self.claude.clone(),
        }
    }
}

/// The logins a check found, and the programs it ran.
pub(crate) struct LoginsChecked {
    pub(crate) programs: ResolvedPrograms,
    pub(crate) logins: Vec<CheckedLogin>,
}

/// What the daemon reads of a profile's folder: the files' metadata alone.
struct FolderFiles {
    profile: Profile,
    credentials: Option<FileStamp>,
    config: Option<FileStamp>,
    /// Whether the folder exists: `claude` would make it.
    exists: bool,
}

impl FolderFiles {
    /// Reads the metadata of the profile's files: it blocks.
    fn read(profile: Profile, source: ClaudeConfigSource, home: Option<&Path>) -> Self {
        let (credentials, config) = match profile.harness {
            HarnessKind::ClaudeCode => {
                (Some(CREDENTIALS_FILE), config_file(&profile, source, home))
            }
            HarnessKind::Codex => (Some(CODEX_CREDENTIALS_FILE), None),
            HarnessKind::Acp => (None, None),
        };
        let config = config.and_then(|path| FileStamp::of(&path));
        Self {
            credentials: credentials.and_then(|name| FileStamp::of(&profile.folder.join(name))),
            config,
            exists: profile.id.is_default() || profile.folder.is_dir(),
            profile,
        }
    }

    fn has_credentials_file(&self) -> bool {
        has_login(self.credentials)
    }

    /// Whether `known` saw the files as they are, through `program`. `.claude.json` counts only
    /// for a profile not `at_work`.
    fn unchanged_since(&self, known: &KnownLogin, program: &HarnessProgram, at_work: bool) -> bool {
        known.credentials == self.credentials
            && (at_work || known.config == self.config)
            && known.program == *program
    }
}

/// Whether a credentials file with this stamp holds a login.
fn has_login(credentials: Option<FileStamp>) -> bool {
    credentials.is_some_and(|stamp| stamp.len >= MIN_LOGIN_BYTES)
}

/// The profile's `.claude.json`: in its folder, else in the home folder for the default profile
/// when the daemon's environment names no `CLAUDE_CONFIG_DIR`.
fn config_file(
    profile: &Profile,
    source: ClaudeConfigSource,
    home: Option<&Path>,
) -> Option<PathBuf> {
    if profile.id.is_default() && source == ClaudeConfigSource::Home {
        home.map(|home| home.join(CONFIG_FILE))
    } else {
        Some(profile.folder.join(CONFIG_FILE))
    }
}

/// Checks each profile's login. Its harness is asked again for a profile whose files changed
/// since `known` saw them, or that `known` does not hold. The program runs in `home`.
///
/// The agents of a profile `at_work` rewrite its `.claude.json` all the time, and their turns
/// tell whether its login works: a change of that file alone asks nothing then, and stays to
/// ask about once the profile rests.
pub(crate) async fn check_logins(
    profiles: Vec<Profile>,
    programs: Programs,
    source: ClaudeConfigSource,
    home: Option<PathBuf>,
    known: BTreeMap<ProfileId, KnownLogin>,
    at_work: BTreeSet<ProfileId>,
) -> Result<LoginsChecked, String> {
    let read_home = home.clone();
    let codex_program = programs.codex.clone();
    let (programs, folders) = tokio::task::spawn_blocking(move || {
        let programs = ResolvedPrograms::resolve(&programs);
        let folders: Vec<FolderFiles> = profiles
            .into_iter()
            .map(|profile| FolderFiles::read(profile, source, read_home.as_deref()))
            .collect();
        (programs, folders)
    })
    .await
    .map_err(|error| error.to_string())?;
    let mut asked = JoinSet::new();
    for folder in &folders {
        let id = folder.profile.id;
        let program = programs.of(&folder.profile);
        if !folder.exists
            || known
                .get(&id)
                .is_some_and(|known| folder.unchanged_since(known, &program, at_work.contains(&id)))
        {
            continue;
        }
        let home = home.clone();
        match folder.profile.harness {
            HarnessKind::ClaudeCode => {
                let program = program.clone();
                let env = signed_in_env(&folder.profile);
                asked
                    .spawn(async move { (id, auth_status(&program, &env, home.as_deref()).await) });
            }
            HarnessKind::Codex => {
                let server = CodexServer {
                    program: codex_program.clone(),
                    env: CodexEnv {
                        home: folder.profile.folder.clone(),
                        // Whether the folder has a login, whatever the environment holds.
                        credentials: FromEnvironment::Remove,
                    },
                };
                asked.spawn(async move { (id, codex_login(&server, home.as_deref()).await) });
            }
            // No question is the same for every program, and a check must not run one.
            HarnessKind::Acp => {}
        }
    }
    let mut statuses = BTreeMap::new();
    while let Some(answer) = asked.join_next().await {
        let (id, status) = answer.map_err(|error| error.to_string())?;
        statuses.insert(id, status);
    }
    let logins = folders
        .into_iter()
        .map(|folder| {
            let id = folder.profile.id;
            let previous = known.get(&id);
            let (status, kept) = match statuses.remove(&id) {
                Some(status) => (status, None),
                // The check keeps the missing files' stamps, so that the folder is asked about once
                // it comes back.
                None if !folder.exists && folder.profile.harness != HarnessKind::Acp => {
                    (Some(AuthStatus::SignedOut), None)
                }
                None => (previous.and_then(|known| known.status), previous),
            };
            let program = programs.of(&folder.profile);
            let mut checked = checked(&folder, status, &program);
            // The answer kept stays tied to the stamp it was given on, so that a change it did
            // not ask about asks once the profile rests.
            if let Some(previous) = kept {
                checked.known.config = previous.config;
            }
            checked
        })
        .collect();
    Ok(LoginsChecked { programs, logins })
}

/// `None` when Codex does not tell the login.
async fn codex_login(server: &CodexServer, home: Option<&Path>) -> Option<AuthStatus> {
    helper::login(server, home)
        .await
        .inspect_err(|error| tracing::debug!(%error, "codex did not tell its login"))
        .ok()
}

fn checked(
    folder: &FolderFiles,
    status: Option<AuthStatus>,
    program: &HarnessProgram,
) -> CheckedLogin {
    // A file Claude Code finds no login in, as one that holds only MCP servers' tokens, is no
    // sign-in, whatever its size.
    let written = folder
        .credentials
        .filter(|stamp| has_login(Some(*stamp)) && status != Some(AuthStatus::SignedOut))
        .and_then(|stamp| Timestamp::from_system_time(stamp.modified));
    CheckedLogin {
        profile: folder.profile.id,
        login: match folder.profile.harness {
            HarnessKind::ClaudeCode | HarnessKind::Codex => {
                Login::new(status, folder.has_credentials_file())
            }
            HarnessKind::Acp => Login::UNKNOWN,
        },
        written,
        known: KnownLogin {
            credentials: folder.credentials,
            config: folder.config,
            status,
            program: program.clone(),
        },
    }
}

/// The profile's environment as for its folder's login: the status tells of the folder's login
/// even for a profile whose agents take the daemon's key, or a model server's token.
fn signed_in_env(profile: &Profile) -> ClaudeEnv {
    ClaudeEnv::new(&Profile {
        credentials: CredentialSource::SignIn,
        model_server: None,
        ..profile.clone()
    })
}

#[cfg(test)]
mod tests {
    use cockpit_protocol::{HarnessKind, ModelServerId, ModelServerLogin};

    use crate::profiles::claude_env::LoginSent;

    use super::*;

    const HOME: ClaudeConfigSource = ClaudeConfigSource::Home;

    fn work(folder: PathBuf) -> Profile {
        Profile {
            id: ProfileId::new(1),
            name: "Work".to_owned(),
            folder,
            credentials: CredentialSource::SignIn,
            harness: HarnessKind::ClaudeCode,
            program: None,
            model_server: None,
            model_server_login: ModelServerLogin::Placeholder,
        }
    }

    /// The programs of a check that asks `claude` alone.
    fn asking(claude: ClaudeLauncher) -> Programs {
        Programs {
            claude,
            codex: PathBuf::from("no-codex"),
        }
    }

    /// A launcher whose `claude` is absent: checks fall back to the credentials file.
    fn absent(temp: &Path) -> ClaudeLauncher {
        ClaudeLauncher::Program(temp.join("absent-claude"))
    }

    #[test]
    fn a_missing_credentials_file_means_no_login_unless_the_keychain_may_hold_it() {
        assert_eq!(LoginStore::File.sign_in(true), SignIn::SignedIn);
        assert_eq!(LoginStore::File.sign_in(false), SignIn::NotSignedIn);
        assert_eq!(LoginStore::KeychainOrFile.sign_in(true), SignIn::SignedIn);
        assert_eq!(LoginStore::KeychainOrFile.sign_in(false), SignIn::Unknown);
    }

    #[test]
    fn a_login_a_turn_failed_on_is_none_unless_the_keychain_may_hold_a_newer_one() {
        let file = LoginStore::File;
        let keychain = LoginStore::KeychainOrFile;

        assert_eq!(file.failed_on(SignIn::SignedIn), SignIn::NotSignedIn);
        assert_eq!(keychain.failed_on(SignIn::SignedIn), SignIn::Unknown);
        assert_eq!(file.failed_on(SignIn::NotSignedIn), SignIn::NotSignedIn);
        assert_eq!(keychain.failed_on(SignIn::Unknown), SignIn::Unknown);
    }

    /// The made-up token would read as a login.
    #[test]
    fn a_profile_with_a_model_server_is_asked_about_its_own_login() {
        let profile = Profile {
            model_server: Some(ModelServerId::new(1)),
            ..work(PathBuf::from("/home/sam/.claude-work"))
        };

        let env = signed_in_env(&profile);

        assert_eq!(env.login, LoginSent::Folder);
        assert_eq!(env.credentials, FromEnvironment::Remove);
    }

    /// Claude Code's answer wins over the credentials file, and a key, which the daemon cannot
    /// date, is unknown once a turn failed on it.
    #[test]
    fn claude_codes_answer_decides_the_sign_in() {
        let signed_out = Login::new(Some(AuthStatus::SignedOut), true);
        let subscription = Login::new(Some(AuthStatus::Subscription), false);
        let key = Login::new(Some(AuthStatus::Key), false);
        let unanswered = Login::new(None, true);

        assert_eq!(signed_out.sign_in(false), SignIn::NotSignedIn);
        assert_eq!(signed_out.sign_in(true), SignIn::NotSignedIn);
        assert_eq!(subscription.sign_in(false), SignIn::SignedIn);
        assert_eq!(
            subscription.sign_in(true),
            LoginStore::CURRENT.failed_on(SignIn::SignedIn)
        );
        assert_eq!(key.sign_in(false), SignIn::SignedIn);
        assert_eq!(key.sign_in(true), SignIn::Unknown);
        assert_eq!(unanswered.sign_in(false), SignIn::SignedIn);
    }

    #[tokio::test]
    async fn without_claude_a_profile_is_signed_in_once_its_folder_holds_a_login() {
        let temp = tempfile::tempdir().unwrap();
        let profile = work(temp.path().join(".claude-work"));
        let check = || {
            check_logins(
                vec![profile.clone()],
                asking(absent(temp.path())),
                HOME,
                None,
                BTreeMap::new(),
                BTreeSet::new(),
            )
        };

        let before = check().await.unwrap().logins.remove(0);
        std::fs::create_dir(&profile.folder).unwrap();
        std::fs::write(
            profile.folder.join(CREDENTIALS_FILE),
            r#"{"claudeAiOauth": {"accessToken": "made-up"}}"#,
        )
        .unwrap();
        let after = check().await.unwrap().logins.remove(0);

        assert_eq!(before.login.sign_in(false), SignIn::NotSignedIn);
        assert_eq!(before.written, None);
        assert_eq!(after.login.sign_in(false), SignIn::SignedIn);
        assert!(after.written.is_some());
    }

    /// `claude auth logout` leaves `{}`: no login, and no sign-in that would end a wait.
    #[tokio::test]
    async fn a_credentials_file_left_by_a_logout_holds_no_login() {
        let temp = tempfile::tempdir().unwrap();
        let profile = work(temp.path().join(".claude-work"));
        std::fs::create_dir(&profile.folder).unwrap();
        std::fs::write(profile.folder.join(CREDENTIALS_FILE), "{}").unwrap();

        let checked = check_logins(
            vec![profile],
            asking(absent(temp.path())),
            HOME,
            None,
            BTreeMap::new(),
            BTreeSet::new(),
        )
        .await
        .unwrap()
        .logins
        .remove(0);

        assert_eq!(
            checked.login.sign_in(false),
            LoginStore::CURRENT.sign_in(false)
        );
        assert_eq!(checked.written, None);
    }

    /// A credentials file Claude Code finds no login in, as one that holds only an MCP server's
    /// token, ends no wait when it is written.
    #[test]
    fn a_credentials_file_claude_code_finds_no_login_in_ends_no_wait() {
        let temp = tempfile::tempdir().unwrap();
        let profile = work(temp.path().join(".claude-work"));
        std::fs::create_dir(&profile.folder).unwrap();
        std::fs::write(
            profile.folder.join(CREDENTIALS_FILE),
            r#"{"mcpOAuth": {"notes": {"accessToken": "made-up"}}}"#,
        )
        .unwrap();
        let folder = FolderFiles::read(profile, HOME, None);
        let program = program::resolve(&absent(temp.path()));

        let signed_out = checked(&folder, Some(AuthStatus::SignedOut), &program);
        let subscription = checked(&folder, Some(AuthStatus::Subscription), &program);

        assert_eq!(signed_out.login.sign_in(false), SignIn::NotSignedIn);
        assert_eq!(signed_out.written, None);
        assert!(subscription.written.is_some());
    }

    /// A `claude` that counts its runs in `runs`, and answers signed in with a Console key.
    #[cfg(unix)]
    fn counting_claude(temp: &Path) -> ClaudeLauncher {
        let claude = temp.join("claude");
        let runs = temp.join("runs");
        crate::test_script::write_script(
            &claude,
            &format!(
                "#!/bin/sh\n[ $# -gt 0 ] || exit 0\necho run >> '{}'\necho '{{\"loggedIn\": true, \"authMethod\": \"api_key\"}}'\n",
                runs.display()
            ),
        );
        ClaudeLauncher::Program(claude)
    }

    #[cfg(unix)]
    fn runs(temp: &Path) -> usize {
        std::fs::read_to_string(temp.join("runs")).map_or(0, |runs| runs.lines().count())
    }

    /// While the profile's agents work, a change of `.claude.json` alone asks nothing, and the
    /// check keeps it to ask about once the profile rests. A credentials file still asks at once.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_profile_at_work_is_asked_about_its_config_file_once_it_rests() {
        let temp = tempfile::tempdir().unwrap();
        let profile = work(temp.path().join(".claude-work"));
        std::fs::create_dir(&profile.folder).unwrap();
        let launcher = counting_claude(temp.path());
        let check = |known: BTreeMap<ProfileId, KnownLogin>, at_work: bool| {
            let at_work = if at_work {
                BTreeSet::from([profile.id])
            } else {
                BTreeSet::new()
            };
            check_logins(
                vec![profile.clone()],
                asking(launcher.clone()),
                HOME,
                None,
                known,
                at_work,
            )
        };
        let known = |checked: LoginsChecked| -> BTreeMap<ProfileId, KnownLogin> {
            checked
                .logins
                .into_iter()
                .map(|login| (login.profile, login.known))
                .collect()
        };

        let first = known(check(BTreeMap::new(), true).await.unwrap());
        std::fs::write(profile.folder.join(CONFIG_FILE), r#"{"numStartups": 2}"#).unwrap();
        let at_work = known(check(first, true).await.unwrap());
        let still_at_work = known(check(at_work, true).await.unwrap());
        let after_work = runs(temp.path());
        let rested = known(check(still_at_work, false).await.unwrap());
        let after_rest = runs(temp.path());
        check(rested.clone(), false).await.unwrap();
        let after_second_rest = runs(temp.path());
        std::fs::write(
            profile.folder.join(CREDENTIALS_FILE),
            r#"{"claudeAiOauth": {"accessToken": "made-up"}}"#,
        )
        .unwrap();
        check(rested, true).await.unwrap();
        let after_sign_in = runs(temp.path());

        assert_eq!(after_work, 1, "the config file asked nothing at work");
        assert_eq!(after_rest, 2, "the change asked once the profile rested");
        assert_eq!(after_second_rest, 2);
        assert_eq!(after_sign_in, 3, "the credentials file asked at work");
    }

    /// Claude Code is asked once, then again only when a file that holds a login changes. A
    /// folder that does not exist is not asked about: `claude` would make it.
    #[cfg(unix)]
    #[tokio::test]
    async fn claude_is_asked_again_only_when_a_login_file_changes() {
        let temp = tempfile::tempdir().unwrap();
        let profile = work(temp.path().join(".claude-work"));
        let missing = Profile {
            id: ProfileId::new(2),
            ..work(temp.path().join(".claude-gone"))
        };
        std::fs::create_dir(&profile.folder).unwrap();
        let launcher = counting_claude(temp.path());
        let check = |known: BTreeMap<ProfileId, KnownLogin>| {
            check_logins(
                vec![profile.clone(), missing.clone()],
                asking(launcher.clone()),
                HOME,
                None,
                known,
                BTreeSet::new(),
            )
        };
        let known = |checked: &LoginsChecked| -> BTreeMap<ProfileId, KnownLogin> {
            checked
                .logins
                .iter()
                .map(|login| (login.profile, login.known.clone()))
                .collect()
        };

        let first = check(BTreeMap::new()).await.unwrap();
        let after_first = runs(temp.path());
        let second = check(known(&first)).await.unwrap();
        let after_second = runs(temp.path());
        std::fs::write(
            profile.folder.join(CONFIG_FILE),
            r#"{"primaryApiKey": "made-up"}"#,
        )
        .unwrap();
        let third = check(known(&second)).await.unwrap();
        let after_third = runs(temp.path());

        assert_eq!(after_first, 1);
        assert_eq!(after_second, 1);
        assert_eq!(after_third, 2);
        for checked in [&first, &second, &third] {
            assert_eq!(checked.logins[0].login.sign_in(false), SignIn::SignedIn);
            assert_eq!(checked.logins[0].login.sign_in(true), SignIn::Unknown);
            assert_eq!(checked.logins[1].login.sign_in(false), SignIn::NotSignedIn);
        }
        assert!(!missing.folder.exists());
    }

    /// A folder that comes back, as one moved away and back, is asked about again, though its
    /// `.claude.json` is as the check before it left saw it.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_folder_that_comes_back_is_asked_about_again() {
        let temp = tempfile::tempdir().unwrap();
        let profile = work(temp.path().join(".claude-work"));
        let away = temp.path().join(".claude-away");
        std::fs::create_dir(&profile.folder).unwrap();
        std::fs::write(
            profile.folder.join(CONFIG_FILE),
            r#"{"primaryApiKey": "made-up"}"#,
        )
        .unwrap();
        let launcher = counting_claude(temp.path());
        let check = |known: BTreeMap<ProfileId, KnownLogin>| {
            check_logins(
                vec![profile.clone()],
                asking(launcher.clone()),
                HOME,
                None,
                known,
                BTreeSet::new(),
            )
        };
        let known = |checked: LoginsChecked| -> BTreeMap<ProfileId, KnownLogin> {
            checked
                .logins
                .into_iter()
                .map(|login| (login.profile, login.known))
                .collect()
        };

        let first = known(check(BTreeMap::new()).await.unwrap());
        std::fs::rename(&profile.folder, &away).unwrap();
        let gone = known(check(first).await.unwrap());
        std::fs::rename(&away, &profile.folder).unwrap();
        let back = check(gone).await.unwrap().logins.remove(0);

        assert_eq!(runs(temp.path()), 2);
        assert_eq!(back.login.sign_in(false), SignIn::SignedIn);
        assert_eq!(back.known.kind(), Some(LoginKind::Console));
    }

    /// Another Claude command may answer otherwise, as one that now runs where the last one
    /// failed: Claude Code is asked again through it.
    #[cfg(unix)]
    #[tokio::test]
    async fn claude_is_asked_again_through_another_claude_command() {
        let temp = tempfile::tempdir().unwrap();
        let profile = work(temp.path().join(".claude-work"));
        std::fs::create_dir(&profile.folder).unwrap();
        let first = counting_claude(temp.path());
        let other = temp.path().join("other");
        std::fs::create_dir(&other).unwrap();
        crate::test_script::write_script(
            &other.join("claude"),
            &std::fs::read_to_string(temp.path().join("claude")).unwrap(),
        );
        let check = |launcher: ClaudeLauncher, known| {
            check_logins(
                vec![profile.clone()],
                asking(launcher),
                HOME,
                None,
                known,
                BTreeSet::new(),
            )
        };

        let checked = check(first, BTreeMap::new()).await.unwrap();
        let known = BTreeMap::from([(profile.id, checked.logins[0].known.clone())]);
        check(ClaudeLauncher::Program(other.join("claude")), known)
            .await
            .unwrap();

        assert_eq!(runs(temp.path()), 2);
    }

    #[test]
    fn the_default_profiles_config_file_is_in_the_home_folder_unless_the_environment_names_it() {
        let default = Profile {
            id: ProfileId::DEFAULT,
            ..work(PathBuf::from("/home/sam/.claude"))
        };
        let home = Some(Path::new("/home/sam"));

        assert_eq!(
            config_file(&default, HOME, home),
            Some(PathBuf::from("/home/sam/.claude.json"))
        );
        assert_eq!(
            config_file(&default, ClaudeConfigSource::Environment, home),
            Some(PathBuf::from("/home/sam/.claude/.claude.json"))
        );
        assert_eq!(
            config_file(&work(PathBuf::from("/home/sam/.claude-work")), HOME, home),
            Some(PathBuf::from("/home/sam/.claude-work/.claude.json"))
        );
    }
}

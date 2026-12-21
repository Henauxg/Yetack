use std::path::Path;

use cockpit_protocol::{CONSOLE_LOGIN_FLAG, LoginKind, Profile, ProfileState, SignIn};

use crate::daemon_config::{CLAUDE_CONFIG_DIR_ENV, ClaudeConfigSource, DEFAULT_CLAUDE_PROGRAM};
use crate::process::program::TerminalName;
use crate::profiles::route;

/// The quote a PowerShell word is written in.
const SINGLE_QUOTE: char = '\'';
/// The characters PowerShell reads as a single quote: the ASCII one and four typographic ones.
const POWERSHELL_QUOTES: [char; 5] = [SINGLE_QUOTE, '\u{2018}', '\u{2019}', '\u{201a}', '\u{201b}'];
/// Claude Code's command that signs in and exits, after `claude`.
const AUTH_LOGIN: &str = "auth login";
/// The characters besides ASCII letters and digits that a word of the Claude command may hold
/// unquoted in a sign-in command: neither shell gives them a meaning inside a word.
const PLAIN_PUNCTUATION: [char; 5] = ['-', '_', '.', '/', ':'];

/// The shell a sign-in command is written for: the daemon's machine's.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SignInShell {
    #[cfg_attr(
        all(windows, not(test)),
        expect(dead_code, reason = "a Windows daemon writes for PowerShell")
    )]
    Posix,
    #[cfg_attr(
        not(any(windows, test)),
        expect(dead_code, reason = "only a Windows daemon writes for PowerShell")
    )]
    PowerShell,
}

impl SignInShell {
    #[cfg(windows)]
    pub(crate) const CURRENT: Self = Self::PowerShell;
    #[cfg(not(windows))]
    pub(crate) const CURRENT: Self = Self::Posix;

    /// The command that runs `program auth login`, for a login of `kind`, with `folder` as its
    /// config folder, or with none. In PowerShell, the variable is removed after, so the
    /// terminal's next `claude` uses its own folder again.
    pub(crate) fn command(
        self,
        folder: Option<&Path>,
        program: &TerminalName,
        kind: LoginKind,
    ) -> String {
        let program = match program {
            TerminalName::Plain => DEFAULT_CLAUDE_PROGRAM.to_owned(),
            TerminalName::Path(path) => {
                let quoted = self.quoted(&path.to_string_lossy());
                match self {
                    Self::Posix => quoted,
                    // A quoted path is a string to PowerShell: `&` runs it.
                    Self::PowerShell => format!("& {quoted}"),
                }
            }
            TerminalName::Words(words) => {
                let words: Vec<String> = words.iter().map(|word| self.word(word)).collect();
                let line = words.join(" ");
                match self {
                    Self::PowerShell
                        if words
                            .first()
                            .is_some_and(|first| first.starts_with(SINGLE_QUOTE)) =>
                    {
                        format!("& {line}")
                    }
                    Self::Posix | Self::PowerShell => line,
                }
            }
        };
        let login = match kind {
            LoginKind::Subscription => format!("{program} {AUTH_LOGIN}"),
            LoginKind::Console => format!("{program} {AUTH_LOGIN} {CONSOLE_LOGIN_FLAG}"),
        };
        let Some(folder) = folder else {
            return login;
        };
        let folder = self.quoted(&folder.to_string_lossy());
        match self {
            Self::Posix => format!("{CLAUDE_CONFIG_DIR_ENV}={folder} {login}"),
            Self::PowerShell => format!(
                "$env:{CLAUDE_CONFIG_DIR_ENV} = {folder}; {login}; Remove-Item Env:{CLAUDE_CONFIG_DIR_ENV}"
            ),
        }
    }

    /// `text` as one word: as it is when the shell passes it unchanged, else quoted.
    fn word(self, text: &str) -> String {
        let plain = |character: char| {
            character.is_ascii_alphanumeric()
                || PLAIN_PUNCTUATION.contains(&character)
                || (matches!(self, Self::PowerShell) && character == '\\')
        };
        // PowerShell splits `-Dkey.name` at its dot into two arguments.
        let parameter = matches!(self, Self::PowerShell) && text.starts_with('-');
        if !text.is_empty() && !parameter && text.chars().all(plain) {
            text.to_owned()
        } else {
            self.quoted(text)
        }
    }

    /// `text` in single quotes, which keep the shell from reading anything in it.
    fn quoted(self, text: &str) -> String {
        match self {
            Self::Posix => format!("'{}'", text.replace('\'', r"'\''")),
            Self::PowerShell => {
                let mut quoted = String::with_capacity(text.len() + 2);
                quoted.push(SINGLE_QUOTE);
                for character in text.chars() {
                    if POWERSHELL_QUOTES.contains(&character) {
                        quoted.push(character);
                    }
                    quoted.push(character);
                }
                quoted.push(SINGLE_QUOTE);
                quoted
            }
        }
    }
}

/// The command that signs in to the profile with `program`, the `claude` the daemon runs, to a
/// login of `kind`. The default profile's `claude` gets the daemon's own `CLAUDE_CONFIG_DIR`, so
/// its command sets the variable only when the daemon's environment does (`source`).
pub(crate) fn sign_in_command(
    profile: &Profile,
    shell: SignInShell,
    program: &TerminalName,
    source: ClaudeConfigSource,
    kind: LoginKind,
) -> String {
    let variable = if profile.id.is_default() && source == ClaudeConfigSource::Home {
        None
    } else {
        Some(profile.folder.as_path())
    };
    shell.command(variable, program, kind)
}

/// The profile, its sign-in and the kind of its login, how to sign in to it with `program`, and
/// its route, without its spend. Reads the switches of the profile's `settings.json`: it blocks.
pub(crate) fn profile_state(
    profile: Profile,
    sign_in: SignIn,
    login: Option<LoginKind>,
    shell: SignInShell,
    program: &TerminalName,
    source: ClaudeConfigSource,
) -> ProfileState {
    let command = |kind| sign_in_command(&profile, shell, program, source, kind);
    ProfileState {
        sign_in,
        sign_in_command: command(LoginKind::Subscription),
        console_sign_in_command: Some(command(LoginKind::Console)),
        login,
        spend: None,
        route: route(&profile),
        profile,
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use cockpit_protocol::{CredentialSource, HarnessKind, ProfileId};

    use super::*;

    const PLAIN: TerminalName = TerminalName::Plain;
    const HOME: ClaudeConfigSource = ClaudeConfigSource::Home;
    const SUBSCRIPTION: LoginKind = LoginKind::Subscription;

    fn path(text: &str) -> TerminalName {
        TerminalName::Path(PathBuf::from(text))
    }

    #[test]
    fn a_posix_command_quotes_the_folder_in_single_quotes() {
        let plain = SignInShell::Posix.command(
            Some(Path::new("/home/sam/.claude-work")),
            &PLAIN,
            SUBSCRIPTION,
        );
        let tricky = SignInShell::Posix.command(
            Some(Path::new("/home/sam/it's $HOME `x`")),
            &PLAIN,
            SUBSCRIPTION,
        );

        assert_eq!(
            plain,
            "CLAUDE_CONFIG_DIR='/home/sam/.claude-work' claude auth login"
        );
        assert_eq!(
            tricky,
            r#"CLAUDE_CONFIG_DIR='/home/sam/it'\''s $HOME `x`' claude auth login"#
        );
    }

    #[test]
    fn a_powershell_command_doubles_every_kind_of_single_quote() {
        let plain = SignInShell::PowerShell.command(
            Some(Path::new(r"C:\Users\sam\.claude-work")),
            &PLAIN,
            SUBSCRIPTION,
        );
        let tricky = SignInShell::PowerShell.command(
            Some(Path::new("C:\\Users\\sam\\it's \u{2019}$env:x\u{2018}")),
            &PLAIN,
            SUBSCRIPTION,
        );

        assert_eq!(
            plain,
            r"$env:CLAUDE_CONFIG_DIR = 'C:\Users\sam\.claude-work'; claude auth login; Remove-Item Env:CLAUDE_CONFIG_DIR"
        );
        assert_eq!(
            tricky,
            "$env:CLAUDE_CONFIG_DIR = 'C:\\Users\\sam\\it''s \u{2019}\u{2019}$env:x\u{2018}\u{2018}'; claude auth login; Remove-Item Env:CLAUDE_CONFIG_DIR"
        );
    }

    #[test]
    fn a_posix_command_names_a_program_off_the_path_by_its_quoted_path() {
        let alone = SignInShell::Posix.command(None, &path("/opt/claude/bin/claude"), SUBSCRIPTION);
        let tricky = SignInShell::Posix.command(
            Some(Path::new("/home/sam/.claude-work")),
            &path("/home/sam/it's $HOME/claude"),
            SUBSCRIPTION,
        );

        assert_eq!(alone, "'/opt/claude/bin/claude' auth login");
        assert_eq!(
            tricky,
            r"CLAUDE_CONFIG_DIR='/home/sam/.claude-work' '/home/sam/it'\''s $HOME/claude' auth login"
        );
    }

    #[test]
    fn a_powershell_command_runs_a_program_off_the_path_by_its_quoted_path() {
        let native = path(r"C:\Users\sam\.local\bin\claude.exe");
        let npm = path("C:\\Users\\o'neil \u{2018}x\u{2019}\\AppData\\Roaming\\npm\\claude.cmd");

        let alone = SignInShell::PowerShell.command(None, &native, SUBSCRIPTION);
        let in_folder = SignInShell::PowerShell.command(
            Some(Path::new(r"C:\Users\sam\.claude-work")),
            &native,
            SUBSCRIPTION,
        );
        let tricky = SignInShell::PowerShell.command(None, &npm, SUBSCRIPTION);

        assert_eq!(alone, r"& 'C:\Users\sam\.local\bin\claude.exe' auth login");
        assert_eq!(
            in_folder,
            r"$env:CLAUDE_CONFIG_DIR = 'C:\Users\sam\.claude-work'; & 'C:\Users\sam\.local\bin\claude.exe' auth login; Remove-Item Env:CLAUDE_CONFIG_DIR"
        );
        assert_eq!(
            tricky,
            "& 'C:\\Users\\o''neil \u{2018}\u{2018}x\u{2019}\u{2019}\\AppData\\Roaming\\npm\\claude.cmd' auth login"
        );
    }

    #[test]
    fn without_a_folder_the_command_is_the_login_alone() {
        assert_eq!(
            SignInShell::Posix.command(None, &PLAIN, SUBSCRIPTION),
            "claude auth login"
        );
        assert_eq!(
            SignInShell::PowerShell.command(None, &PLAIN, SUBSCRIPTION),
            "claude auth login"
        );
    }

    /// The default profile's `claude` finds `.claude` by itself, so its command names the folder
    /// only when the daemon's `CLAUDE_CONFIG_DIR` did. Another profile's command always does.
    #[test]
    fn the_default_profiles_command_names_its_folder_only_after_the_environment() {
        let profile = |id, folder: &str| Profile {
            id,
            name: "Personal".to_owned(),
            folder: PathBuf::from(folder),
            credentials: CredentialSource::SignIn,
            harness: HarnessKind::ClaudeCode,
        };
        let default = profile(ProfileId::DEFAULT, "/home/sam/.claude");
        let work = profile(ProfileId::new(1), "/home/sam/.claude-work");
        let command = |profile: &Profile, source| {
            sign_in_command(profile, SignInShell::Posix, &PLAIN, source, SUBSCRIPTION)
        };

        assert_eq!(command(&default, HOME), "claude auth login");
        assert_eq!(
            command(&default, ClaudeConfigSource::Environment),
            "CLAUDE_CONFIG_DIR='/home/sam/.claude' claude auth login"
        );
        assert_eq!(
            command(&work, HOME),
            "CLAUDE_CONFIG_DIR='/home/sam/.claude-work' claude auth login"
        );
    }

    /// The Console flag goes after `auth login`, before PowerShell removes the variable.
    #[test]
    fn a_console_command_signs_in_with_the_console_flag() {
        let folder = Some(Path::new("/home/sam/.claude-work"));
        let windows = Some(Path::new(r"C:\Users\sam\.claude-work"));

        let posix = SignInShell::Posix.command(folder, &PLAIN, LoginKind::Console);
        let powershell = SignInShell::PowerShell.command(windows, &PLAIN, LoginKind::Console);

        assert_eq!(
            posix,
            "CLAUDE_CONFIG_DIR='/home/sam/.claude-work' claude auth login --console"
        );
        assert_eq!(
            powershell,
            r"$env:CLAUDE_CONFIG_DIR = 'C:\Users\sam\.claude-work'; claude auth login --console; Remove-Item Env:CLAUDE_CONFIG_DIR"
        );
    }

    #[test]
    fn a_profiles_state_gives_both_commands() {
        let profile = Profile {
            id: ProfileId::new(1),
            name: "Work".to_owned(),
            folder: PathBuf::from("/home/sam/.claude-work"),
            credentials: CredentialSource::SignIn,
            harness: HarnessKind::ClaudeCode,
        };

        let state = profile_state(
            profile.clone(),
            SignIn::SignedIn,
            Some(LoginKind::Console),
            SignInShell::Posix,
            &PLAIN,
            HOME,
        );

        assert_eq!(state.sign_in, SignIn::SignedIn);
        assert_eq!(state.login, Some(LoginKind::Console));
        assert_eq!(
            state.sign_in_command,
            "CLAUDE_CONFIG_DIR='/home/sam/.claude-work' claude auth login"
        );
        assert_eq!(
            state.console_sign_in_command.as_deref(),
            Some("CLAUDE_CONFIG_DIR='/home/sam/.claude-work' claude auth login --console")
        );
        assert_eq!(state.profile, profile);
    }

    fn words(words: &[&str]) -> TerminalName {
        TerminalName::Words(words.iter().map(|word| (*word).to_owned()).collect())
    }

    #[test]
    fn a_claude_command_signs_in_with_its_words_quoted_only_where_needed() {
        let direnv = words(&["direnv", "exec", ".", "claude"]);
        let tricky = words(&["/opt/my tools/wrap", "--env=A B", "it's", "claude"]);

        let posix = SignInShell::Posix.command(
            Some(Path::new("/home/sam/.claude-work")),
            &direnv,
            SUBSCRIPTION,
        );
        let posix_tricky = SignInShell::Posix.command(None, &tricky, SUBSCRIPTION);
        let powershell = SignInShell::PowerShell.command(None, &direnv, SUBSCRIPTION);
        let powershell_tricky = SignInShell::PowerShell.command(None, &tricky, SUBSCRIPTION);

        assert_eq!(
            posix,
            "CLAUDE_CONFIG_DIR='/home/sam/.claude-work' direnv exec . claude auth login"
        );
        assert_eq!(
            posix_tricky,
            r"'/opt/my tools/wrap' '--env=A B' 'it'\''s' claude auth login"
        );
        assert_eq!(powershell, "direnv exec . claude auth login");
        assert_eq!(
            powershell_tricky,
            "& '/opt/my tools/wrap' '--env=A B' 'it''s' claude auth login"
        );
    }

    #[test]
    fn powershell_gets_a_word_that_starts_with_a_dash_quoted() {
        let wrap = words(&["wrap", "-Dconfig.file", "-p:a.b", "--verbose", "claude"]);

        let posix = SignInShell::Posix.command(None, &wrap, SUBSCRIPTION);
        let powershell = SignInShell::PowerShell.command(None, &wrap, SUBSCRIPTION);

        assert_eq!(
            posix,
            "wrap -Dconfig.file -p:a.b --verbose claude auth login"
        );
        assert_eq!(
            powershell,
            "wrap '-Dconfig.file' '-p:a.b' '--verbose' claude auth login"
        );
    }
}

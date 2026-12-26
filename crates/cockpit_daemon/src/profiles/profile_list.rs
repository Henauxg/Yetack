use std::path::{Component, Path, PathBuf};

use cockpit_protocol::{
    AcpProgram, CredentialSource, ErrorBody, ErrorCode, FOLDER_SEPARATOR, HarnessKind,
    MAX_FOLDER_VARIABLES, MAX_PROFILE_NAME_CHARS, ModelServerChoice, ModelServerId,
    ModelServerLogin, Profile, ProfileAddParams, ProfileChangeParams, ProfileId,
    enum_or_stored_bool, profile_folder_name,
};
use serde::{Deserialize, Serialize};

/// The default profile's name until the user changes it.
const DEFAULT_NAME: &str = "Default";
const NOT_AN_ACP_PROFILE: &str = "only an ACP profile has a program of its own";

/// The profiles, as `settings.json` keeps them. The default profile's folder is the daemon's own,
/// so only its name and its credentials are kept. The daemon's files call them accounts, so that an
/// older daemon still reads them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct ProfileList {
    default_name: String,
    /// Files of older daemons hold `default_uses_environment_api_key`, a `bool`, in its place.
    #[serde(
        alias = "default_uses_environment_api_key",
        deserialize_with = "enum_or_stored_bool"
    )]
    default_credentials: CredentialSource,
    #[serde(skip_serializing_if = "Option::is_none")]
    default_model_server: Option<ModelServerId>,
    #[serde(skip_serializing_if = "ModelServerLogin::is_placeholder")]
    default_model_server_login: ModelServerLogin,
    added: Vec<Profile>,
    /// Ids are never reused, so an agent never moves to a later profile.
    #[serde(rename = "next_account")]
    next_profile: ProfileId,
}

impl Default for ProfileList {
    fn default() -> Self {
        Self {
            default_name: DEFAULT_NAME.to_owned(),
            default_credentials: CredentialSource::SignIn,
            default_model_server: None,
            default_model_server_login: ModelServerLogin::Placeholder,
            added: Vec::new(),
            next_profile: ProfileId::new(1),
        }
    }
}

impl ProfileList {
    /// Every profile, the default one first, whose folder is `default_folder`.
    pub(crate) fn profiles(&self, default_folder: &Path) -> Vec<Profile> {
        let mut profiles = Vec::with_capacity(self.added.len() + 1);
        profiles.push(self.default_profile(default_folder));
        profiles.extend(self.added.iter().cloned());
        profiles
    }

    pub(crate) fn get(&self, id: ProfileId, default_folder: &Path) -> Option<Profile> {
        if id.is_default() {
            return Some(self.default_profile(default_folder));
        }
        self.added.iter().find(|profile| profile.id == id).cloned()
    }

    /// Adds a profile. Without a folder, it takes one in `home`, when absolute, named after the
    /// profile.
    pub(crate) fn add(
        &mut self,
        params: ProfileAddParams,
        home: Option<&Path>,
        default_folder: &Path,
    ) -> Result<Profile, ErrorBody> {
        let program = checked_program(params.harness, params.program)?;
        let name = self.free_name(&params.name, None)?;
        let taken = self.folders(default_folder);
        let folder = match params.folder {
            Some(folder) => free_folder(&folder, &taken, FolderCase::CURRENT)?,
            None => {
                let home = home.filter(|home| home.is_absolute()).ok_or_else(|| {
                    invalid("the daemon has no home folder: give the profile's folder".to_owned())
                })?;
                proposed_folder(home, &name, params.harness, &taken, FolderCase::CURRENT)
            }
        };
        let id = self.next_profile;
        let next = id
            .next()
            .ok_or_else(|| invalid("no profile id is left".to_owned()))?;
        let profile = Profile {
            id,
            name,
            folder,
            credentials: params.credentials,
            harness: params.harness,
            program,
            model_server: params.model_server,
            model_server_login: params.model_server_login,
        };
        self.added.push(profile.clone());
        self.next_profile = next;
        Ok(profile)
    }

    pub(crate) fn change(
        &mut self,
        params: ProfileChangeParams,
        default_folder: &Path,
    ) -> Result<Profile, ErrorBody> {
        if self.get(params.profile, default_folder).is_none() {
            return Err(not_found(params.profile));
        }
        let name = params
            .name
            .map(|name| self.free_name(&name, Some(params.profile)))
            .transpose()?;
        let program = match params.program {
            Some(program) => checked_program(self.harness_of(params.profile), Some(program))?,
            None => None,
        };
        if params.profile.is_default() {
            if let Some(name) = name {
                self.default_name = name;
            }
            if let Some(credentials) = params.credentials {
                self.default_credentials = credentials;
            }
            pick_server(
                &mut self.default_model_server,
                &mut self.default_model_server_login,
                params.model_server,
                params.model_server_login,
            );
            return Ok(self.default_profile(default_folder));
        }
        let profile = self
            .added
            .iter_mut()
            .find(|profile| profile.id == params.profile)
            .ok_or_else(|| not_found(params.profile))?;
        if let Some(name) = name {
            profile.name = name;
        }
        if let Some(credentials) = params.credentials {
            profile.credentials = credentials;
        }
        if program.is_some() {
            profile.program = program;
        }
        pick_server(
            &mut profile.model_server,
            &mut profile.model_server_login,
            params.model_server,
            params.model_server_login,
        );
        Ok(profile.clone())
    }

    /// Claude Code for the default profile, and for one that does not exist.
    fn harness_of(&self, id: ProfileId) -> HarnessKind {
        let added = self.added.iter().find(|profile| profile.id == id);
        added.map_or_else(HarnessKind::default, |profile| profile.harness)
    }

    /// Removes a profile other than the default one. Its folder stays as it is.
    pub(crate) fn remove(&mut self, id: ProfileId) -> Result<(), ErrorBody> {
        if id.is_default() {
            return Err(invalid("the default profile cannot be removed".to_owned()));
        }
        let index = self
            .added
            .iter()
            .position(|profile| profile.id == id)
            .ok_or_else(|| not_found(id))?;
        self.added.remove(index);
        Ok(())
    }

    /// The list `settings.json`'s pinned sample holds.
    #[cfg(test)]
    pub(crate) fn sample() -> Self {
        Self {
            default_name: "Personal".to_owned(),
            default_credentials: CredentialSource::Environment,
            default_model_server: Some(ModelServerId::new(3)),
            default_model_server_login: ModelServerLogin::Own,
            added: vec![Profile {
                id: ProfileId::new(2),
                name: "Work".to_owned(),
                folder: PathBuf::from("/home/sam/.claude-work"),
                credentials: CredentialSource::SignIn,
                harness: HarnessKind::ClaudeCode,
                program: None,
                model_server: Some(ModelServerId::new(3)),
                model_server_login: ModelServerLogin::Own,
            }],
            next_profile: ProfileId::new(4),
        }
    }

    pub(crate) fn default_profile(&self, default_folder: &Path) -> Profile {
        Profile {
            id: ProfileId::DEFAULT,
            name: self.default_name.clone(),
            folder: default_folder.to_owned(),
            credentials: self.default_credentials,
            harness: HarnessKind::ClaudeCode,
            program: None,
            model_server: self.default_model_server,
            model_server_login: self.default_model_server_login,
        }
    }

    fn folders<'list>(&'list self, default_folder: &'list Path) -> Vec<&'list Path> {
        let added = self.added.iter().map(|profile| profile.folder.as_path());
        std::iter::once(default_folder).chain(added).collect()
    }

    /// A name from a client, its whitespace collapsed and trimmed, that no profile but `renamed`
    /// has, whatever its case.
    fn free_name(&self, text: &str, renamed: Option<ProfileId>) -> Result<String, ErrorBody> {
        let name = text.split_whitespace().collect::<Vec<_>>().join(" ");
        if name.is_empty() {
            return Err(invalid("the profile's name is empty".to_owned()));
        }
        let chars = name.chars().count();
        if chars > MAX_PROFILE_NAME_CHARS {
            return Err(invalid(format!(
                "the profile's name has {chars} characters, more than {MAX_PROFILE_NAME_CHARS}"
            )));
        }
        if name.chars().any(char::is_control) {
            return Err(invalid(
                "the profile's name holds a control character".to_owned(),
            ));
        }
        let lower = name.to_lowercase();
        let default = (ProfileId::DEFAULT, self.default_name.as_str());
        let added = self
            .added
            .iter()
            .map(|profile| (profile.id, profile.name.as_str()));
        let taken = std::iter::once(default)
            .chain(added)
            .any(|(id, other)| Some(id) != renamed && other.to_lowercase() == lower);
        if taken {
            return Err(invalid(format!("a profile is already named {name}")));
        }
        Ok(name)
    }
}

/// Changes a profile's server and what it gets to sign in. The user agreed to send the login to
/// one server: another one gets the made-up token until they agree again.
fn pick_server(
    server: &mut Option<ModelServerId>,
    login: &mut ModelServerLogin,
    choice: Option<ModelServerChoice>,
    chosen_login: Option<ModelServerLogin>,
) {
    let picked = match choice {
        None => *server,
        Some(ModelServerChoice::None) => None,
        Some(ModelServerChoice::Server(id)) => Some(id),
    };
    if picked != *server {
        *login = ModelServerLogin::Placeholder;
    }
    *server = picked;
    if let Some(chosen) = chosen_login {
        *login = chosen;
    }
}

/// The program of a new or changed profile of `harness`: an ACP profile needs one, and no other
/// takes one.
fn checked_program(
    harness: HarnessKind,
    program: Option<AcpProgram>,
) -> Result<Option<AcpProgram>, ErrorBody> {
    match (harness, &program) {
        (HarnessKind::Acp, None) => Err(invalid(
            "an ACP profile needs the command that runs its program".to_owned(),
        )),
        (HarnessKind::Acp, Some(asked)) if asked.folder_variables.len() > MAX_FOLDER_VARIABLES => {
            Err(invalid(format!(
                "a program takes at most {MAX_FOLDER_VARIABLES} variables for its folder"
            )))
        }
        (HarnessKind::ClaudeCode | HarnessKind::Codex, Some(_)) => {
            Err(invalid(NOT_AN_ACP_PROFILE.to_owned()))
        }
        (HarnessKind::Acp, Some(_)) | (HarnessKind::ClaudeCode | HarnessKind::Codex, None) => {
            Ok(program)
        }
    }
}

/// Whether the file system tells folders apart by the case of their names.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FolderCase {
    #[cfg_attr(
        any(windows, all(target_os = "macos", not(test))),
        expect(dead_code, reason = "Windows and macOS ignore case")
    )]
    Matters,
    #[cfg_attr(
        not(any(windows, target_os = "macos", test)),
        expect(dead_code, reason = "only Windows and macOS ignore case")
    )]
    Ignored,
}

impl FolderCase {
    /// The default file systems of Windows and macOS ignore case.
    #[cfg(any(windows, target_os = "macos"))]
    const CURRENT: Self = Self::Ignored;
    #[cfg(not(any(windows, target_os = "macos")))]
    const CURRENT: Self = Self::Matters;

    fn same(self, left: &Path, right: &Path) -> bool {
        match self {
            Self::Matters => left == right,
            Self::Ignored => {
                let names = |path: &Path| -> Vec<String> {
                    path.components()
                        .map(|component| component.as_os_str().to_string_lossy().to_lowercase())
                        .collect()
                };
                names(left) == names(right)
            }
        }
    }

    fn taken(self, folder: &Path, taken: &[&Path]) -> bool {
        taken.iter().any(|other| self.same(other, folder))
    }
}

/// A folder from a client: absolute, one line of text, and no other profile's.
fn free_folder(folder: &Path, taken: &[&Path], case: FolderCase) -> Result<PathBuf, ErrorBody> {
    if !folder.is_absolute() {
        return Err(invalid(format!(
            "the folder {} is not absolute",
            folder.display()
        )));
    }
    if folder
        .components()
        .any(|component| component == Component::ParentDir)
    {
        return Err(invalid(format!(
            "the folder {} holds `..`",
            folder.display()
        )));
    }
    if folder.to_string_lossy().chars().any(char::is_control) {
        return Err(invalid(
            "the folder's path holds a control character".to_owned(),
        ));
    }
    if case.taken(folder, taken) {
        return Err(invalid(format!(
            "another profile uses the folder {}",
            folder.display()
        )));
    }
    Ok(folder.to_owned())
}

/// `.claude-<name>` or `.codex-<name>` in `home`, the name made safe for a folder, and a number
/// added when another profile has that folder.
fn proposed_folder(
    home: &Path,
    name: &str,
    harness: HarnessKind,
    taken: &[&Path],
    case: FolderCase,
) -> PathBuf {
    let folder_name = profile_folder_name(name, harness);
    let mut folder = home.join(&folder_name);
    let mut number: u32 = 2;
    while case.taken(&folder, taken) {
        folder = home.join(format!("{folder_name}{FOLDER_SEPARATOR}{number}"));
        number = number.saturating_add(1);
    }
    folder
}

fn invalid(message: String) -> ErrorBody {
    ErrorBody::new(ErrorCode::InvalidRequest, message)
}

fn not_found(id: ProfileId) -> ErrorBody {
    ErrorBody::new(ErrorCode::NotFound, format!("no profile {}", id.get()))
}

#[cfg(test)]
mod tests {
    use cockpit_protocol::FolderVariable;

    use super::*;

    /// A made-up home folder, absolute on the platform the tests run on.
    fn home() -> PathBuf {
        if cfg!(windows) {
            PathBuf::from(r"C:\Users\Sam")
        } else {
            PathBuf::from("/home/sam")
        }
    }

    fn default_folder() -> PathBuf {
        home().join(".claude")
    }

    fn add(list: &mut ProfileList, name: &str, folder: Option<&str>) -> Result<Profile, ErrorBody> {
        let params = ProfileAddParams {
            name: name.to_owned(),
            folder: folder.map(PathBuf::from),
            credentials: CredentialSource::SignIn,
            harness: HarnessKind::ClaudeCode,
            program: None,
            model_server: None,
            model_server_login: ModelServerLogin::Placeholder,
        };
        list.add(params, Some(&home()), &default_folder())
    }

    fn acp(command: &str) -> Option<AcpProgram> {
        serde_json::from_value(serde_json::json!({"command": command})).ok()
    }

    #[test]
    fn an_acp_profile_has_a_program_and_no_other_does() {
        let mut list = ProfileList::default();
        let params = |name: &str, harness, program| ProfileAddParams {
            name: name.to_owned(),
            folder: None,
            credentials: CredentialSource::SignIn,
            harness,
            program,
            model_server: None,
            model_server_login: ModelServerLogin::Placeholder,
        };
        let change = |profile, program| ProfileChangeParams {
            profile,
            name: None,
            credentials: None,
            program,
            model_server: None,
            model_server_login: None,
        };
        let mut added = |params| list.add(params, Some(&home()), &default_folder());

        let local = added(params("Local", HarnessKind::Acp, acp("qwen --acp"))).unwrap();
        let without = added(params("None", HarnessKind::Acp, None));
        let codex = added(params("Codex", HarnessKind::Codex, acp("codex acp")));
        let mut crowded = acp("qwen --acp").unwrap();
        let name: FolderVariable = "QWEN_HOME".to_owned().try_into().unwrap();
        crowded.folder_variables = vec![name; MAX_FOLDER_VARIABLES + 1];
        let crowded_program = crowded.clone();
        let crowded = added(params("Many", HarnessKind::Acp, Some(crowded)));
        let changed = list
            .change(change(local.id, acp("opencode acp")), &default_folder())
            .unwrap();
        let kept = list.change(change(local.id, None), &default_folder());
        let default = list.change(change(ProfileId::DEFAULT, acp("x")), &default_folder());

        assert_eq!(local.folder, home().join(".acp-local"));
        for refused in [without, codex, crowded, default] {
            assert_eq!(refused.unwrap_err().code, ErrorCode::InvalidRequest);
        }
        // A refused change leaves the profile as it was.
        let half = ProfileChangeParams {
            name: Some("Renamed".to_owned()),
            ..change(local.id, Some(crowded_program))
        };
        list.change(half, &default_folder()).unwrap_err();
        let after = list.get(local.id, &default_folder()).unwrap();
        assert_eq!(after.name, "Local");
        assert_eq!(changed.program, acp("opencode acp"));
        assert_eq!(kept.unwrap().program, acp("opencode acp"));
    }

    #[test]
    fn a_new_profile_gets_the_next_id_and_a_folder_named_after_it() {
        let mut list = ProfileList::default();

        let work = add(&mut list, "  Client   Work ", None).unwrap();
        let again = add(&mut list, "client/work", None).unwrap();

        assert_eq!(work.id, ProfileId::new(1));
        assert_eq!(work.name, "Client Work");
        assert_eq!(work.folder, home().join(".claude-client-work"));
        assert_eq!(again.id, ProfileId::new(2));
        assert_eq!(again.folder, home().join(".claude-client-work-2"));
        let ids: Vec<ProfileId> = list
            .profiles(&default_folder())
            .iter()
            .map(|profile| profile.id)
            .collect();
        assert_eq!(ids, [ProfileId::DEFAULT, work.id, again.id]);
    }

    #[test]
    fn a_name_must_be_new_whatever_its_case_and_not_too_long() {
        let mut list = ProfileList::default();
        add(&mut list, "Work", None).unwrap();

        let same = add(&mut list, "WORK", None).unwrap_err();
        let default = add(&mut list, "default", None).unwrap_err();
        let empty = add(&mut list, " \t", None).unwrap_err();
        let long = add(&mut list, &"w".repeat(MAX_PROFILE_NAME_CHARS + 1), None).unwrap_err();

        for error in [same, default, empty, long] {
            assert_eq!(error.code, ErrorCode::InvalidRequest, "{error:?}");
        }
    }

    /// The folders are Unix paths, which Windows does not take as absolute.
    #[cfg(unix)]
    #[test]
    fn a_given_folder_must_be_absolute_plain_and_no_other_profiles() {
        let mut list = ProfileList::default();
        add(&mut list, "Work", Some("/srv/claude/work")).unwrap();

        let relative = add(&mut list, "A", Some("claude")).unwrap_err();
        let home = add(&mut list, "B", Some("~/.claude-b")).unwrap_err();
        let parent = add(&mut list, "C", Some("/home/sam/x/../.claude")).unwrap_err();
        let default = add(&mut list, "D", Some("/home/sam/.claude/")).unwrap_err();
        let other = add(&mut list, "E", Some("/srv/claude/work")).unwrap_err();
        let line_break = add(&mut list, "F", Some("/srv/claude/f\nrm")).unwrap_err();

        for error in [relative, home, parent, default, other, line_break] {
            assert_eq!(error.code, ErrorCode::InvalidRequest, "{error:?}");
        }
        assert_eq!(list.profiles(&default_folder()).len(), 2);
    }

    /// Where the file system ignores case, a folder that differs from another profile's only in
    /// case is that profile's, and a proposal moves past it. The folders are Unix paths.
    #[cfg(unix)]
    #[test]
    fn folders_that_differ_only_in_case_clash_where_case_is_ignored() {
        let work = Path::new("/home/sam/.Claude-Work");
        let taken = [default_folder(), work.to_owned()];
        let taken: Vec<&Path> = taken.iter().map(PathBuf::as_path).collect();
        let given = Path::new("/home/sam/.CLAUDE");
        let home = Path::new("/home/sam");

        let refused = free_folder(given, &taken, FolderCase::Ignored).unwrap_err();
        let accepted = free_folder(given, &taken, FolderCase::Matters).unwrap();
        let proposed = proposed_folder(
            home,
            "Work",
            HarnessKind::ClaudeCode,
            &taken,
            FolderCase::Ignored,
        );
        let kept = proposed_folder(
            home,
            "Work",
            HarnessKind::ClaudeCode,
            &taken,
            FolderCase::Matters,
        );

        assert_eq!(refused.code, ErrorCode::InvalidRequest);
        assert_eq!(accepted, given);
        assert_eq!(proposed, Path::new("/home/sam/.claude-work-2"));
        assert_eq!(kept, Path::new("/home/sam/.claude-work"));
    }

    /// Windows compares folder names whatever their case, and takes `/` for `\`.
    #[cfg(windows)]
    #[test]
    fn a_windows_folder_is_no_other_profiles_whatever_its_case() {
        let mut list = ProfileList::default();
        let default_folder = Path::new(r"C:\Users\Sam\.claude");
        let home = Path::new(r"C:\Users\Sam");
        let mut add = |name: &str, folder: Option<&str>| {
            let params = ProfileAddParams {
                name: name.to_owned(),
                folder: folder.map(PathBuf::from),
                credentials: CredentialSource::SignIn,
                harness: HarnessKind::ClaudeCode,
                program: None,
                model_server: None,
                model_server_login: ModelServerLogin::Placeholder,
            };
            list.add(params, Some(home), default_folder)
        };

        let default = add("A", Some(r"c:\users\sam\.CLAUDE")).unwrap_err();
        let slashes = add("B", Some("C:/Users/Sam/.claude")).unwrap_err();
        add("Work", Some(r"C:\Users\Sam\.Claude-Work")).unwrap();
        let proposed = add("work!", None).unwrap();

        assert_eq!(default.code, ErrorCode::InvalidRequest);
        assert_eq!(slashes.code, ErrorCode::InvalidRequest);
        assert_eq!(proposed.folder, Path::new(r"C:\Users\Sam\.claude-work-2"));
    }

    /// A folder `claude` would take as relative to each agent's folder is no profile's folder.
    #[test]
    fn a_relative_home_folder_proposes_no_folder() {
        let mut list = ProfileList::default();
        let params = ProfileAddParams {
            name: "Work".to_owned(),
            folder: None,
            credentials: CredentialSource::SignIn,
            harness: HarnessKind::ClaudeCode,
            program: None,
            model_server: None,
            model_server_login: ModelServerLogin::Placeholder,
        };

        let error = list
            .add(params, Some(Path::new("home")), &default_folder())
            .unwrap_err();

        assert_eq!(error.code, ErrorCode::InvalidRequest);
        assert_eq!(list.profiles(&default_folder()).len(), 1);
    }

    /// The user agreed to send the login to the server picked then, and to no other one.
    #[test]
    fn a_profile_that_picks_another_server_keeps_its_login_to_itself_again() {
        use ModelServerChoice::{None as Without, Server};

        let mut list = ProfileList::default();
        let work = add(&mut list, "Work", None).unwrap();
        let [first, second] = [1, 2].map(|id| Server(ModelServerId::new(id)));
        for profile in [ProfileId::DEFAULT, work.id] {
            let mut login_after = |model_server, model_server_login| {
                let params = ProfileChangeParams {
                    profile,
                    name: None,
                    credentials: None,
                    program: None,
                    model_server,
                    model_server_login,
                };
                let changed = list.change(params, &default_folder()).unwrap();
                changed.model_server_login
            };
            let own = Some(ModelServerLogin::Own);

            assert_eq!(login_after(Some(first), own), ModelServerLogin::Own);
            assert_eq!(login_after(None, None), ModelServerLogin::Own);
            assert_eq!(login_after(Some(first), None), ModelServerLogin::Own);
            assert_eq!(
                login_after(Some(second), None),
                ModelServerLogin::Placeholder
            );
            login_after(None, own);
            assert_eq!(
                login_after(Some(Without), None),
                ModelServerLogin::Placeholder
            );
        }
    }

    #[test]
    fn a_change_renames_or_sets_the_api_key_choice_of_any_profile() {
        let mut list = ProfileList::default();
        let work = add(&mut list, "Work", None).unwrap();
        let change = |profile, name: Option<&str>, credentials| ProfileChangeParams {
            profile,
            name: name.map(str::to_owned),
            credentials,
            program: None,
            model_server: None,
            model_server_login: None,
        };

        let renamed = list
            .change(
                change(ProfileId::DEFAULT, Some("Personal"), None),
                &default_folder(),
            )
            .unwrap();
        let keyed = list
            .change(
                change(work.id, None, Some(CredentialSource::Environment)),
                &default_folder(),
            )
            .unwrap();
        let same_name = list
            .change(change(work.id, Some("work"), None), &default_folder())
            .unwrap();
        let taken = list
            .change(change(work.id, Some("personal"), None), &default_folder())
            .unwrap_err();
        let missing = list
            .change(change(ProfileId::new(9), None, None), &default_folder())
            .unwrap_err();
        let missing_renamed = list
            .change(
                change(ProfileId::new(9), Some("Personal"), None),
                &default_folder(),
            )
            .unwrap_err();

        assert_eq!(renamed.name, "Personal");
        assert_eq!(renamed.folder, default_folder());
        assert_eq!(keyed.credentials, CredentialSource::Environment);
        assert_eq!(keyed.folder, work.folder);
        assert_eq!(same_name.name, "work");
        assert_eq!(taken.code, ErrorCode::InvalidRequest);
        assert_eq!(missing.code, ErrorCode::NotFound);
        assert_eq!(missing_renamed.code, ErrorCode::NotFound);
    }

    #[test]
    fn the_default_profile_stays_and_a_removed_id_is_not_reused() {
        let mut list = ProfileList::default();
        let work = add(&mut list, "Work", None).unwrap();

        let default = list.remove(ProfileId::DEFAULT).unwrap_err();
        list.remove(work.id).unwrap();
        let again = list.remove(work.id).unwrap_err();
        let next = add(&mut list, "Work", None).unwrap();

        assert_eq!(default.code, ErrorCode::InvalidRequest);
        assert_eq!(again.code, ErrorCode::NotFound);
        assert_eq!(next.id, ProfileId::new(2));
        assert_eq!(list.get(work.id, &default_folder()), None);
    }
}

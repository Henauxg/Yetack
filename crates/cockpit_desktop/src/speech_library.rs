//! Loads dictation's library, transcribe.dll, from the app's folder, before any call into it.
//!
//! The binary links the DLL with `/DELAYLOAD` (build.rs), so it starts without it, and its first
//! call into the DLL loads it. A call into a DLL that does not load ends the process, so the app
//! turns dictation off unless [`load`] succeeds. Once loaded here, the DLL is the one those calls
//! reach: Windows takes a DLL already loaded by its name.
//!
//! The unsafe code is the calls to `LoadLibraryExW`, `SetThreadErrorMode` and
//! `SetDefaultDllDirectories`, which the standard library does not wrap.

use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::{fmt, io};

use windows_sys::Win32::Foundation::{ERROR_BAD_EXE_FORMAT, ERROR_MOD_NOT_FOUND};
use windows_sys::Win32::System::Diagnostics::Debug::{
    SEM_FAILCRITICALERRORS, SEM_NOOPENFILEERRORBOX, SetThreadErrorMode,
};
use windows_sys::Win32::System::LibraryLoader::{
    LOAD_LIBRARY_SEARCH_DEFAULT_DIRS, LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR, LoadLibraryExW,
    SetDefaultDllDirectories,
};

use crate::self_update::{SPEECH_FOLDER, SPEECH_LIBRARY as LIBRARY};

/// Leaves the current folder and PATH out of the places Windows looks for a DLL loaded by its name
/// alone, as ggml's Vulkan module loads vulkan-1.dll: only the app's folder and System32 remain.
/// Call it before anything loads a DLL.
pub fn restrict_dll_search() {
    // SAFETY: the call takes a flag and touches no memory of the process.
    if unsafe { SetDefaultDllDirectories(LOAD_LIBRARY_SEARCH_DEFAULT_DIRS) } == 0 {
        tracing::warn!(
            "cannot keep DLLs from loading from the current folder and PATH: {}",
            io::Error::last_os_error()
        );
    }
}

/// The DLLs of a place, in the order they load: each needs the ones before it.
const DLLS: [&str; 3] = ["ggml-base.dll", "ggml.dll", LIBRARY];

/// Where the library is, from the app's folder.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Place {
    /// `speech\`, as in the release's zip.
    InSpeech,
    /// Beside the app, as a development build may have it.
    BesideTheApp,
}

impl Place {
    const ALL: [Self; 2] = [Self::InSpeech, Self::BesideTheApp];

    /// The path of `name`, a DLL of this place, from the app's folder.
    fn shown(self, name: &str) -> String {
        match self {
            Self::InSpeech => format!(r"{SPEECH_FOLDER}\{name}"),
            Self::BesideTheApp => name.to_owned(),
        }
    }

    fn folder(self, app_folder: &Path) -> PathBuf {
        match self {
            Self::InSpeech => app_folder.join(SPEECH_FOLDER),
            Self::BesideTheApp => app_folder.to_owned(),
        }
    }
}

/// The library's path from the app's folder.
impl fmt::Display for Place {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.shown(LIBRARY))
    }
}

/// Why the library did not load. A DLL is named by its path from the app's folder.
#[derive(Debug, thiserror::Error)]
pub enum SpeechLibraryError {
    #[error("the app cannot find its own folder: {0}")]
    NoFolder(io::Error),
    #[error("{} is missing beside the app", Place::InSpeech)]
    Missing,
    #[error("{file} is missing")]
    DllMissing { file: String },
    #[error("{file} is damaged or not made for this computer")]
    Damaged { file: String },
    #[error("{file} needs a DLL that is missing from this computer")]
    SystemDllMissing { file: String },
    #[error("{file} did not load: {source}")]
    Load { file: String, source: io::Error },
}

/// Loads [`DLLS`] from the first place that has transcribe.dll. Returns that place. The DLLs stay
/// loaded until the app ends.
pub fn load() -> Result<Place, SpeechLibraryError> {
    let app = std::env::current_exe().map_err(SpeechLibraryError::NoFolder)?;
    match app.parent() {
        Some(folder) => load_beside(folder),
        None => Err(SpeechLibraryError::Missing),
    }
}

/// [`load`] from the places in `folder`, the app's. Only the first place that has transcribe.dll
/// is tried. Another place's DLLs would bind to the ones already loaded from it, which cannot be
/// freed: ggml-base.dll leaves its terminate handler behind.
fn load_beside(folder: &Path) -> Result<Place, SpeechLibraryError> {
    let place = Place::ALL
        .into_iter()
        .find(|place| place.folder(folder).join(LIBRARY).is_file())
        .ok_or(SpeechLibraryError::Missing)?;
    let dlls = place.folder(folder);
    for name in DLLS {
        load_one(place, &dlls, name)?;
    }
    Ok(place)
}

fn load_one(place: Place, dlls: &Path, name: &str) -> Result<(), SpeechLibraryError> {
    let path = dlls.join(name);
    if !path.is_file() {
        return Err(SpeechLibraryError::DllMissing {
            file: place.shown(name),
        });
    }
    load_from(&path).map_err(|source| failure(place.shown(name), source))
}

/// Why `file` did not load. Windows' texts for errors 193 and 126 name no file. The one for 193
/// shows "%1" where the name should be.
fn failure(file: String, source: io::Error) -> SpeechLibraryError {
    let code = source
        .raw_os_error()
        .and_then(|code| u32::try_from(code).ok());
    match code {
        Some(ERROR_BAD_EXE_FORMAT) => SpeechLibraryError::Damaged { file },
        Some(ERROR_MOD_NOT_FOUND) => SpeechLibraryError::SystemDllMissing { file },
        _ => SpeechLibraryError::Load { file, source },
    }
}

/// `path` is absolute, as `LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR` needs. Windows reports a damaged DLL
/// in a dialog that holds the call until the user closes it, unless the thread turns it off.
fn load_from(path: &Path) -> io::Result<()> {
    let wide: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
    let mut mode = 0;
    // SAFETY: `mode` lives through the call, which writes the thread's mode there.
    unsafe { SetThreadErrorMode(SEM_FAILCRITICALERRORS | SEM_NOOPENFILEERRORBOX, &mut mode) };
    // SAFETY: `wide` is a path ending with a null, which lives through the call, and the second
    // argument must be null. The module is never freed, so the calls the delay-load resolves to it
    // stay valid.
    let module = unsafe {
        LoadLibraryExW(
            wide.as_ptr(),
            std::ptr::null_mut(),
            LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_DEFAULT_DIRS,
        )
    };
    let loaded = if module.is_null() {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    };
    // SAFETY: a null pointer means the old mode is not wanted.
    unsafe { SetThreadErrorMode(mode, std::ptr::null_mut()) };
    loaded
}

#[cfg(test)]
mod tests {
    use std::process::Command;

    use tempfile::TempDir;

    use super::*;

    /// Names the app's folder to [`load_for_another_test`], in the process [`load_alone`] starts.
    const ALONE_APP_VAR: &str = "YETACK_SPEECH_LIBRARY_TEST_APP";
    /// The file of the app's folder where [`load_for_another_test`] writes what it got.
    const RESULT_FILE: &str = "result.txt";

    /// The folder of the speech library this build made, from build.rs.
    fn built_library() -> &'static Path {
        let Some(folder) = option_env!("SPEECH_LIBRARY_DIR") else {
            panic!("build.rs names no folder of the speech library");
        };
        Path::new(folder)
    }

    fn copy_built(names: &[&str], to: &Path) {
        for name in names {
            let copied = std::fs::copy(built_library().join(name), to.join(name));
            assert!(copied.is_ok(), "{name}: {copied:?}");
        }
    }

    /// An app's folder whose `speech\` holds `real` copied from this build, and `junk` written as
    /// text.
    fn app_folder(real: &[&str], junk: &[&str]) -> TempDir {
        let Ok(app) = tempfile::tempdir() else {
            panic!("no temporary folder");
        };
        let speech = app.path().join(SPEECH_FOLDER);
        let created = std::fs::create_dir(&speech);
        assert!(created.is_ok(), "{created:?}");
        copy_built(real, &speech);
        for name in junk {
            let written = std::fs::write(speech.join(name), "not a DLL");
            assert!(written.is_ok(), "{name}: {written:?}");
        }
        app
    }

    /// What [`load_beside`] gives for `app`, in a process of its own: the DLLs it loads cannot bind
    /// to another test's, and they go with that process, so `app` can then be deleted.
    fn load_alone(app: &TempDir) -> String {
        let Ok(tests) = std::env::current_exe() else {
            panic!("the tests cannot find their own program");
        };
        let ran = Command::new(tests)
            .args(["--exact", "speech_library::tests::load_for_another_test"])
            .args(["--ignored", "--quiet"])
            .env(ALONE_APP_VAR, app.path())
            .output();
        assert!(
            ran.as_ref().is_ok_and(|output| output.status.success()),
            "{ran:?}"
        );
        let Ok(result) = std::fs::read_to_string(app.path().join(RESULT_FILE)) else {
            panic!("the load in its own process wrote no result");
        };
        result
    }

    #[test]
    #[ignore = "load_alone runs it, in a process of its own"]
    fn load_for_another_test() {
        let Some(app) = std::env::var_os(ALONE_APP_VAR) else {
            return;
        };
        let app = Path::new(&app);
        let result = match load_beside(app) {
            Ok(place) => format!("loaded {place}"),
            Err(error) => error.to_string(),
        };
        let written = std::fs::write(app.join(RESULT_FILE), result);
        assert!(written.is_ok(), "{written:?}");
    }

    #[test]
    fn the_library_loads_from_its_folder_and_is_the_apps_version() {
        let loaded = load_beside(built_library()).map_err(|error| error.to_string());
        assert_eq!(loaded, Ok(Place::BesideTheApp));
        let checked = cockpit_voice::check_library().map_err(|error| error.to_string());
        assert_eq!(checked, Ok(()));
    }

    #[test]
    fn a_folder_without_the_library_says_it_is_missing() {
        let Ok(folder) = tempfile::tempdir() else {
            panic!("no temporary folder");
        };
        let error = load_beside(folder.path()).err();
        assert!(
            matches!(error, Some(SpeechLibraryError::Missing)),
            "{error:?}"
        );
        assert_eq!(
            error.map(|error| error.to_string()).as_deref(),
            Some(r"speech\transcribe.dll is missing beside the app")
        );
    }

    #[test]
    fn a_damaged_library_gives_an_error_and_no_dialog() {
        use std::sync::mpsc;
        use std::time::Duration;

        use windows_sys::Win32::System::Diagnostics::Debug::SetErrorMode;

        let Ok(folder) = tempfile::tempdir() else {
            panic!("no temporary folder");
        };
        let path = folder.path().join(LIBRARY);
        assert!(std::fs::write(&path, "not a DLL").is_ok());
        // An app started from Explorer has the default mode, in which Windows shows the dialog.
        // SAFETY: SetErrorMode takes any mode.
        let before = unsafe { SetErrorMode(0) };
        let (done, loaded) = mpsc::channel();
        std::thread::spawn(move || {
            let _ = done.send(load_from(&path).map_err(|error| error.raw_os_error()));
        });
        // A dialog holds the load until someone closes it.
        let result = loaded.recv_timeout(Duration::from_secs(10));
        // SAFETY: as above.
        unsafe { SetErrorMode(before) };
        let Ok(result) = result else {
            panic!("the load did not end within 10 s: Windows shows a dialog");
        };
        assert_eq!(result, Err(i32::try_from(ERROR_BAD_EXE_FORMAT).ok()));
    }

    #[test]
    fn the_dll_that_fails_is_the_one_named() {
        let damaged_base = app_folder(&[], &["ggml-base.dll", "ggml.dll", LIBRARY]);
        let missing_base = app_folder(&[], &[LIBRARY]);
        let damaged_library = app_folder(&["ggml-base.dll", "ggml.dll"], &[LIBRARY]);

        assert_eq!(
            load_alone(&damaged_base),
            r"speech\ggml-base.dll is damaged or not made for this computer"
        );
        assert_eq!(
            load_alone(&missing_base),
            r"speech\ggml-base.dll is missing"
        );
        assert_eq!(
            load_alone(&damaged_library),
            r"speech\transcribe.dll is damaged or not made for this computer"
        );
    }

    #[test]
    fn a_whole_set_loads_from_the_first_place_with_the_library() {
        let in_speech = app_folder(&DLLS, &[]);
        copy_built(&DLLS, in_speech.path());
        let beside = app_folder(&["ggml-base.dll", "ggml.dll"], &[]);
        copy_built(&DLLS, beside.path());

        assert_eq!(load_alone(&in_speech), r"loaded speech\transcribe.dll");
        assert_eq!(load_alone(&beside), "loaded transcribe.dll");
    }

    #[test]
    fn only_the_first_place_with_the_library_is_tried() {
        let partly_loaded = app_folder(&["ggml-base.dll"], &["ggml.dll", LIBRARY]);
        copy_built(&DLLS, partly_loaded.path());
        let none_loaded = app_folder(&[], &[LIBRARY]);
        copy_built(&DLLS, none_loaded.path());

        // A whole set beside the app changes nothing.
        assert_eq!(
            load_alone(&partly_loaded),
            r"speech\ggml.dll is damaged or not made for this computer"
        );
        assert_eq!(load_alone(&none_loaded), r"speech\ggml-base.dll is missing");
    }

    #[test]
    fn a_missing_system_dll_and_other_errors_name_the_file() {
        let not_found = failure(
            Place::InSpeech.shown(LIBRARY),
            io::Error::from_raw_os_error(126),
        );
        let denied = failure(
            Place::BesideTheApp.shown(LIBRARY),
            io::Error::from_raw_os_error(5),
        );

        assert_eq!(
            not_found.to_string(),
            r"speech\transcribe.dll needs a DLL that is missing from this computer"
        );
        assert!(
            denied
                .to_string()
                .starts_with("transcribe.dll did not load: "),
            "{denied}"
        );
    }
}

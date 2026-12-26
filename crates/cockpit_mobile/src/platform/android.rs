//! The phone, reached through Java.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use dioxus::LaunchBuilder;
use jni::errors::Error;
use jni::objects::{JObject, JString, JThrowable, JValue};
use jni::refs::Global;
use jni::vm::AttachConfig;
use jni::{Env, JavaVM, jni_sig, jni_str};

use cockpit_app::render;

use crate::app::{self, BACKGROUND};
use crate::key::AndroidKeyStore;
use crate::platform::image_requests;
use crate::startup::Startup;
use crate::ui;

/// The local references a call may make: a few dozen at most.
const LOCAL_REFERENCES: usize = 64;

/// The name Android's clipboard gives the copied text.
const CLIP_LABEL: &str = "Yetack";

const ACTION_VIEW: &str = "android.intent.action.VIEW";
/// Limits the apps that may take a link to those that open links from a browser.
const CATEGORY_BROWSABLE: &str = "android.intent.category.BROWSABLE";
/// The app's context is no activity: what it starts needs a task of its own.
const FLAG_ACTIVITY_NEW_TASK: i32 = 0x1000_0000;

/// `MainActivity.kt` sets it in an app that starts again because its web view ended.
const REOPENS_PAGE_VAR: &str = "YETACK_REOPENS_PAGE";

/// `MainActivity.kt` sets it on a phone that has a PIN, a pattern or a password.
const HAS_PIN_VAR: &str = "YETACK_HAS_PIN";

/// The Java machine, and the app's context in it.
pub struct Android {
    vm: JavaVM,
    context: Global<JObject<'static>>,
}

#[derive(Debug, thiserror::Error)]
pub enum JavaError {
    #[error("a Java call failed")]
    Jni(#[from] Error),
    /// The exception, as its `toString` says it.
    #[error("{0}")]
    Exception(String),
}

impl JavaError {
    /// `error`, with the exception that caused it. It clears the exception, so that the thread can
    /// call Java again.
    pub fn take(env: &mut Env<'_>, error: Self) -> Self {
        if let Some(thrown) = env.exception_occurred() {
            // Reading the exception calls Java, which a waiting exception forbids.
            env.exception_clear();
            return Self::read(env, &thrown).unwrap_or(error);
        }
        // jni cleared the exceptions of its own calls, and keeps some of them in the error.
        let text = match &error {
            Self::Jni(
                Error::NoClassDefFound {
                    cause: Some(thrown),
                    ..
                }
                | Error::LinkageError {
                    cause: Some(thrown),
                    ..
                }
                | Error::ExceptionInInitializer {
                    exception: Some(thrown),
                },
            ) => Self::read(env, thrown),
            Self::Jni(missing @ (Error::MethodNotFound { .. } | Error::FieldNotFound { .. })) => {
                Some(Self::Exception(missing.to_string()))
            }
            _ => None,
        };
        text.unwrap_or(error)
    }

    /// The exception in words. `None` when its `toString` throws in turn.
    fn read(env: &mut Env<'_>, thrown: &JThrowable<'_>) -> Option<Self> {
        let text = text_of(env, thrown);
        env.exception_clear();
        text.ok().map(Self::Exception)
    }
}

fn text_of(env: &mut Env<'_>, object: &JObject<'_>) -> Result<String, JavaError> {
    let text = env
        .call_method(
            object,
            jni_str!("toString"),
            jni_sig!("()Ljava/lang/String;"),
            &[],
        )?
        .l()?;
    string(env, text)
}

/// The text of `text`, a Java string.
fn string(env: &Env<'_>, text: JObject<'_>) -> Result<String, JavaError> {
    Ok(env.cast_local::<JString>(text)?.try_to_string(env)?)
}

/// Runs `call` on this thread, in a frame of its own that frees its local references. A thread that
/// this attaches to the Java machine is detached at the end.
fn attached<T>(
    vm: &JavaVM,
    call: impl FnOnce(&mut Env<'_>) -> Result<T, JavaError>,
) -> Result<T, JavaError> {
    vm.attach_current_thread_with_config(
        || AttachConfig::new().scoped(/* scoped */ true),
        Some(LOCAL_REFERENCES),
        |env| call(env).map_err(|error| JavaError::take(env, error)),
    )
}

/// The system's clipboard.
fn clipboard<'local>(
    env: &mut Env<'local>,
    context: &JObject<'_>,
) -> Result<JObject<'local>, JavaError> {
    let service = env.new_string("clipboard")?;
    Ok(env
        .call_method(
            context,
            jni_str!("getSystemService"),
            jni_sig!("(Ljava/lang/String;)Ljava/lang/Object;"),
            &[JValue::Object(&service)],
        )?
        .l()?)
}

impl Android {
    /// The running app's. Android must have started the activity, which it does before `main`.
    fn current() -> Result<Self, JavaError> {
        let current = ndk_context::android_context();
        // SAFETY: tao sets the pointer to the process's Java machine before it runs `main`, and
        // the machine lasts as long as the process.
        let vm = unsafe { JavaVM::from_raw(current.vm().cast()) };
        let context = attached(&vm, |env| {
            let activity = current.context().cast();
            // SAFETY: tao sets the pointer to a global reference to the activity, which it holds
            // while the activity lives. It is read here only, as `main` starts, and the cast
            // borrows it: dropping the cast leaves tao's reference as it is.
            let activity = unsafe { env.as_cast_raw::<Global<JObject>>(&activity) }?;
            // The application outlives the activity.
            let application = env
                .call_method(
                    &activity,
                    jni_str!("getApplicationContext"),
                    jni_sig!("()Landroid/content/Context;"),
                    &[],
                )?
                .l()?;
            Ok(env.new_global_ref(application)?)
        })?;
        Ok(Self { vm, context })
    }

    /// Runs `call` on this thread with the app's context. An exception it meets is its error, and
    /// does not outlive it.
    pub fn call<T>(
        &self,
        call: impl FnOnce(&mut Env<'_>, &JObject<'_>) -> Result<T, JavaError>,
    ) -> Result<T, JavaError> {
        attached(&self.vm, |env| call(env, &self.context))
    }

    /// The folder of the app's files, which no other app reads.
    fn files_folder(&self) -> Result<PathBuf, JavaError> {
        self.call(|env, context| {
            let folder = env
                .call_method(
                    context,
                    jni_str!("getFilesDir"),
                    jni_sig!("()Ljava/io/File;"),
                    &[],
                )?
                .l()?;
            let path = env
                .call_method(
                    &folder,
                    jni_str!("getAbsolutePath"),
                    jni_sig!("()Ljava/lang/String;"),
                    &[],
                )?
                .l()?;
            Ok(PathBuf::from(string(env, path)?))
        })
    }

    fn copy(&self, text: &str) -> Result<(), JavaError> {
        self.call(|env, context| {
            let clipboard = clipboard(env, context)?;
            let label = env.new_string(CLIP_LABEL)?;
            let text = env.new_string(text)?;
            let clip = env
                .call_static_method(
                    jni_str!("android/content/ClipData"),
                    jni_str!("newPlainText"),
                    jni_sig!("(Ljava/lang/CharSequence;Ljava/lang/CharSequence;)Landroid/content/ClipData;"),
                    &[JValue::Object(&label), JValue::Object(&text)],
                )?
                .l()?;
            env.call_method(
                &clipboard,
                jni_str!("setPrimaryClip"),
                jni_sig!("(Landroid/content/ClipData;)V"),
                &[JValue::Object(&clip)],
            )?;
            Ok(())
        })
    }

    /// The text of the clipboard's first item. Android gives it only to the app in front, and
    /// tells the user.
    fn clipboard_text(&self) -> Result<Option<String>, JavaError> {
        self.call(|env, context| {
            let clipboard = clipboard(env, context)?;
            let clip = env
                .call_method(
                    &clipboard,
                    jni_str!("getPrimaryClip"),
                    jni_sig!("()Landroid/content/ClipData;"),
                    &[],
                )?
                .l()?;
            if clip.is_null()
                || env
                    .call_method(&clip, jni_str!("getItemCount"), jni_sig!("()I"), &[])?
                    .i()?
                    == 0
            {
                return Ok(None);
            }
            let item = env
                .call_method(
                    &clip,
                    jni_str!("getItemAt"),
                    jni_sig!("(I)Landroid/content/ClipData$Item;"),
                    &[JValue::Int(0)],
                )?
                .l()?;
            let text = env
                .call_method(
                    &item,
                    jni_str!("coerceToText"),
                    jni_sig!("(Landroid/content/Context;)Ljava/lang/CharSequence;"),
                    &[JValue::Object(context)],
                )?
                .l()?;
            if text.is_null() {
                return Ok(None);
            }
            Ok(Some(text_of(env, &text)?))
        })
    }

    fn open_url(&self, url: &str) -> Result<(), JavaError> {
        self.call(|env, context| {
            let url = env.new_string(url)?;
            let uri = env
                .call_static_method(
                    jni_str!("android/net/Uri"),
                    jni_str!("parse"),
                    jni_sig!("(Ljava/lang/String;)Landroid/net/Uri;"),
                    &[JValue::Object(&url)],
                )?
                .l()?;
            let action = env.new_string(ACTION_VIEW)?;
            let intent = env.new_object(
                jni_str!("android/content/Intent"),
                jni_sig!("(Ljava/lang/String;Landroid/net/Uri;)V"),
                &[JValue::Object(&action), JValue::Object(&uri)],
            )?;
            let category = env.new_string(CATEGORY_BROWSABLE)?;
            env.call_method(
                &intent,
                jni_str!("addCategory"),
                jni_sig!("(Ljava/lang/String;)Landroid/content/Intent;"),
                &[JValue::Object(&category)],
            )?;
            env.call_method(
                &intent,
                jni_str!("addFlags"),
                jni_sig!("(I)Landroid/content/Intent;"),
                &[JValue::Int(FLAG_ACTIVITY_NEW_TASK)],
            )?;
            env.call_method(
                context,
                jni_str!("startActivity"),
                jni_sig!("(Landroid/content/Intent;)V"),
                &[JValue::Object(&intent)],
            )?;
            Ok(())
        })
    }
}

#[derive(Clone)]
pub struct Platform {
    android: Arc<Android>,
}

impl Platform {
    pub fn new() -> Result<Self, JavaError> {
        Ok(Self {
            android: Arc::new(Android::current()?),
        })
    }

    pub fn data_folder(&self) -> anyhow::Result<PathBuf> {
        Ok(self.android.files_folder()?)
    }

    pub fn key_store(&self, _folder: &Path) -> AndroidKeyStore {
        AndroidKeyStore::new(Arc::clone(&self.android))
    }

    /// Whether the text was copied.
    pub fn copy(&self, text: String) -> bool {
        match self.android.copy(&text) {
            Ok(()) => true,
            Err(error) => {
                tracing::warn!("cannot copy: {error}");
                false
            }
        }
    }

    /// The text on the clipboard. Async as the window's, which waits for its page to read it.
    pub async fn clipboard_text(&self) -> Option<String> {
        match self.android.clipboard_text() {
            Ok(text) => text.filter(|text| !text.is_empty()),
            Err(error) => {
                tracing::warn!("cannot read the clipboard: {error}");
                None
            }
        }
    }

    /// Opens `url` in the browser. Only a web address opens: another can start any app.
    pub fn open_url(&self, url: &str) -> anyhow::Result<()> {
        anyhow::ensure!(render::is_web_url(url), "only web addresses open");
        Ok(self.android.open_url(url)?)
    }
}

/// Whether the app starts again because its web view ended, and returns to the page it had open:
/// `MainActivity.kt` says so.
pub fn reopens_page() -> bool {
    std::env::var_os(REOPENS_PAGE_VAR).is_some()
}

/// Whether the phone has a PIN, a pattern or a password as the app starts.
pub fn has_pin() -> bool {
    std::env::var_os(HAS_PIN_VAR).is_some()
}

pub fn launch(startup: Startup) {
    let config = dioxus::mobile::Config::new()
        .with_background_color(BACKGROUND)
        .with_custom_head(app::page_head());
    let config = image_requests::serve(config, startup.images.clone());
    LaunchBuilder::mobile()
        .with_cfg(config)
        .with_context(startup)
        .launch(ui::App);
}

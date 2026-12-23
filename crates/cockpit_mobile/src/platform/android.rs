//! The phone, reached through Java.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use dioxus::LaunchBuilder;
use jni::objects::{GlobalRef, JObject, JThrowable, JValue};
use jni::{JNIEnv, JavaVM};

use cockpit_app::render;

use crate::app::{self, BACKGROUND};
use crate::key::AndroidKeyStore;
use crate::platform::image_requests;
use crate::startup::Startup;
use crate::ui;

/// The local references a call may make: a few dozen at most.
const LOCAL_REFERENCES: i32 = 64;

/// The name Android's clipboard gives the copied text.
const CLIP_LABEL: &str = "Yetack";

const ACTION_VIEW: &str = "android.intent.action.VIEW";
/// Limits the apps that may take a link to those that open links from a browser.
const CATEGORY_BROWSABLE: &str = "android.intent.category.BROWSABLE";
/// The app's context is no activity: what it starts needs a task of its own.
const FLAG_ACTIVITY_NEW_TASK: i32 = 0x1000_0000;

/// `MainActivity.kt` sets it in an app that starts again because its web view ended.
const REOPENS_PAGE_VAR: &str = "YETACK_REOPENS_PAGE";

/// The Java machine, and the app's context in it.
pub struct Android {
    vm: JavaVM,
    context: GlobalRef,
}

#[derive(Debug, thiserror::Error)]
pub enum JavaError {
    #[error("a Java call failed")]
    Jni(#[from] jni::errors::Error),
    /// The exception, as its `toString` says it.
    #[error("{0}")]
    Exception(String),
}

impl JavaError {
    /// `error`, with the exception that caused it. It clears the exception, so that the thread can
    /// call Java again.
    pub fn take(env: &mut JNIEnv<'_>, error: Self) -> Self {
        let Ok(thrown) = env.exception_occurred() else {
            return error;
        };
        if thrown.is_null() {
            return error;
        }
        // Reading the exception calls Java, which a waiting exception forbids.
        if env.exception_clear().is_err() {
            return error;
        }
        match text_of(env, &thrown) {
            Ok(text) => Self::Exception(text),
            Err(_) => {
                // `toString` threw in turn.
                let _ = env.exception_clear();
                error
            }
        }
    }
}

fn text_of(env: &mut JNIEnv<'_>, thrown: &JThrowable<'_>) -> Result<String, JavaError> {
    let text = env
        .call_method(thrown, "toString", "()Ljava/lang/String;", &[])?
        .l()?;
    Ok(env.get_string(&text.into())?.into())
}

/// The system's clipboard.
fn clipboard<'local>(
    env: &mut JNIEnv<'local>,
    context: &JObject<'_>,
) -> Result<JObject<'local>, JavaError> {
    let service = env.new_string("clipboard")?;
    Ok(env
        .call_method(
            context,
            "getSystemService",
            "(Ljava/lang/String;)Ljava/lang/Object;",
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
        let vm = unsafe { JavaVM::from_raw(current.vm().cast()) }?;
        let context = {
            let mut env = vm.attach_current_thread()?;
            // SAFETY: tao sets the pointer to a global reference to the activity, which it holds
            // while the activity lives. It is read here only, as `main` starts.
            let activity = unsafe { JObject::from_raw(current.context().cast()) };
            // The application outlives the activity.
            let application = env
                .call_method(
                    &activity,
                    "getApplicationContext",
                    "()Landroid/content/Context;",
                    &[],
                )?
                .l()?;
            env.new_global_ref(application)?
        };
        Ok(Self { vm, context })
    }

    /// Runs `call` on this thread with the app's context. An exception it meets is its error, and
    /// does not outlive it.
    pub fn call<T>(
        &self,
        call: impl FnOnce(&mut JNIEnv<'_>, &JObject<'_>) -> Result<T, JavaError>,
    ) -> Result<T, JavaError> {
        let mut env = self.vm.attach_current_thread()?;
        env.with_local_frame(LOCAL_REFERENCES, |env| {
            call(env, self.context.as_obj()).map_err(|error| JavaError::take(env, error))
        })
    }

    /// The folder of the app's files, which no other app reads.
    fn files_folder(&self) -> Result<PathBuf, JavaError> {
        self.call(|env, context| {
            let folder = env
                .call_method(context, "getFilesDir", "()Ljava/io/File;", &[])?
                .l()?;
            let path = env
                .call_method(&folder, "getAbsolutePath", "()Ljava/lang/String;", &[])?
                .l()?;
            let path: String = env.get_string(&path.into())?.into();
            Ok(PathBuf::from(path))
        })
    }

    fn copy(&self, text: &str) -> Result<(), JavaError> {
        self.call(|env, context| {
            let clipboard = clipboard(env, context)?;
            let label = env.new_string(CLIP_LABEL)?;
            let text = env.new_string(text)?;
            let clip = env
                .call_static_method(
                    "android/content/ClipData",
                    "newPlainText",
                    "(Ljava/lang/CharSequence;Ljava/lang/CharSequence;)Landroid/content/ClipData;",
                    &[JValue::Object(&label), JValue::Object(&text)],
                )?
                .l()?;
            env.call_method(
                &clipboard,
                "setPrimaryClip",
                "(Landroid/content/ClipData;)V",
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
                    "getPrimaryClip",
                    "()Landroid/content/ClipData;",
                    &[],
                )?
                .l()?;
            if clip.is_null() || env.call_method(&clip, "getItemCount", "()I", &[])?.i()? == 0 {
                return Ok(None);
            }
            let item = env
                .call_method(
                    &clip,
                    "getItemAt",
                    "(I)Landroid/content/ClipData$Item;",
                    &[JValue::Int(0)],
                )?
                .l()?;
            let text = env
                .call_method(
                    &item,
                    "coerceToText",
                    "(Landroid/content/Context;)Ljava/lang/CharSequence;",
                    &[JValue::Object(context)],
                )?
                .l()?;
            if text.is_null() {
                return Ok(None);
            }
            let text = env
                .call_method(&text, "toString", "()Ljava/lang/String;", &[])?
                .l()?;
            Ok(Some(env.get_string(&text.into())?.into()))
        })
    }

    fn open_url(&self, url: &str) -> Result<(), JavaError> {
        self.call(|env, context| {
            let url = env.new_string(url)?;
            let uri = env
                .call_static_method(
                    "android/net/Uri",
                    "parse",
                    "(Ljava/lang/String;)Landroid/net/Uri;",
                    &[JValue::Object(&url)],
                )?
                .l()?;
            let action = env.new_string(ACTION_VIEW)?;
            let intent = env.new_object(
                "android/content/Intent",
                "(Ljava/lang/String;Landroid/net/Uri;)V",
                &[JValue::Object(&action), JValue::Object(&uri)],
            )?;
            let category = env.new_string(CATEGORY_BROWSABLE)?;
            env.call_method(
                &intent,
                "addCategory",
                "(Ljava/lang/String;)Landroid/content/Intent;",
                &[JValue::Object(&category)],
            )?;
            env.call_method(
                &intent,
                "addFlags",
                "(I)Landroid/content/Intent;",
                &[JValue::Int(FLAG_ACTIVITY_NEW_TASK)],
            )?;
            env.call_method(
                context,
                "startActivity",
                "(Landroid/content/Intent;)V",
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

//! Saves the preferences while the window runs.

use std::path::PathBuf;

use dioxus::prelude::*;

use crate::connection::Cockpit;
use crate::prefs_file::PrefsFile;

/// Writes the preferences, the shared ones and the desktop's, to `file` each time they change,
/// one write at a time, off the window's thread.
pub fn use_prefs_saver(cockpit: Cockpit, file: Option<PathBuf>) {
    let prefs = use_memo(move || PrefsFile {
        app: cockpit.state.read().prefs.clone(),
        desktop: cockpit.desktop.read().prefs.clone(),
    });
    let saver = use_coroutine(move |mut changes: UnboundedReceiver<PrefsFile>| {
        let file = file.clone();
        async move {
            use futures_util::StreamExt;

            let Some(file) = file else {
                return;
            };
            let mut saved = prefs.peek().clone();
            while let Some(changed) = changes.next().await {
                if changed == saved {
                    continue;
                }
                let target = file.clone();
                let writing = changed.clone();
                match tokio::task::spawn_blocking(move || writing.save(&target)).await {
                    Ok(Ok(())) => saved = changed,
                    Ok(Err(error)) => {
                        tracing::warn!("cannot save {}: {error}", file.display());
                    }
                    Err(error) => tracing::warn!("the preferences were not saved: {error}"),
                }
            }
        }
    });
    use_effect(move || saver.send(prefs()));
}

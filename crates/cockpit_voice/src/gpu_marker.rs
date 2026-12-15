//! A file that is there only while the GPU runs code for the first time: a broken driver can
//! end the process then, and the file left behind tells the app's next start.

use std::path::PathBuf;
use std::{fs, io};

use crate::processor;

/// A file that exists while the speech library does what a broken GPU driver can end the
/// process on: loading the driver, loading the model on the GPU, and the warm-up. A clean exit
/// removes it, so a file found at the app's start means that one of these ended the last run.
#[derive(Debug, Clone)]
pub struct GpuMarker {
    path: PathBuf,
}

impl GpuMarker {
    pub fn new(path: PathBuf) -> Self {
        Self { path }
    }

    /// Whether the last run of the app ended while the GPU ran.
    pub fn left(&self) -> bool {
        self.path.is_file()
    }

    pub fn remove(&self) {
        if let Err(error) = fs::remove_file(&self.path)
            && error.kind() != io::ErrorKind::NotFound
        {
            tracing::warn!("cannot remove {}: {error}", self.path.display());
        }
    }

    /// Runs `work` with the file in place. A file that cannot be written only loses the check.
    pub(crate) fn around<T>(&self, work: impl FnOnce() -> T) -> T {
        // A build without the GPU's module runs no GPU code, and its switch cannot turn the GPU
        // back on.
        if !processor::gpu_built() {
            return work();
        }
        let written = self
            .path
            .parent()
            .map_or(Ok(()), fs::create_dir_all)
            .and_then(|()| fs::write(&self.path, b""));
        if let Err(error) = written {
            tracing::warn!("cannot write {}: {error}", self.path.display());
        }
        // Removed on unwinding too: a panic is not the driver's.
        let _removal = Removal(self);
        work()
    }
}

struct Removal<'m>(&'m GpuMarker);

impl Drop for Removal<'_> {
    fn drop(&mut self) {
        self.0.remove();
    }
}

#[cfg(test)]
mod tests {
    use std::thread;

    use super::*;

    #[test]
    fn the_file_is_there_only_while_the_work_runs() {
        let folder = tempfile::tempdir().unwrap();
        let marker = GpuMarker::new(folder.path().join("state").join("gpu-first-run"));

        let during = marker.around(|| marker.left());

        assert_eq!(
            during,
            processor::gpu_built(),
            "a build without the GPU's module runs no GPU code"
        );
        assert!(!marker.left());
    }

    #[test]
    fn a_panic_during_the_work_removes_the_file() {
        let folder = tempfile::tempdir().unwrap();
        let marker = GpuMarker::new(folder.path().join("gpu-first-run"));

        let worker = marker.clone();
        let panicked = thread::spawn(move || worker.around(|| panic!("not the driver"))).join();

        assert!(panicked.is_err());
        assert!(!marker.left());
    }

    #[test]
    fn a_file_left_by_a_crash_tells_the_next_start() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("gpu-first-run");
        fs::write(&path, b"").unwrap();
        let marker = GpuMarker::new(path);

        assert!(marker.left());
        marker.remove();
        assert!(!marker.left());
        marker.remove();
    }
}

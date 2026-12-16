//! `task-images/<task>.json`: the images of a task's prompt, which stay out of `tasks.json` and of
//! the task list every change sends.

use std::fs::File;
use std::io::{self, Read};
use std::path::Path;

use cockpit_protocol::{Image, MAX_PROMPT_IMAGES_BYTES};
use serde::{Deserialize, Serialize};

use crate::store::atomic_file;
use crate::store::store_error::StoreError;

/// The largest file read: the images' base64 and room for the JSON around it.
const MAX_FILE_BYTES: usize = MAX_PROMPT_IMAGES_BYTES + 64 * 1024;

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub(crate) struct TaskImagesFile {
    pub(crate) images: Vec<Image>,
}

impl TaskImagesFile {
    /// The file at `path`, or no image when it does not exist. A file larger than a task's images
    /// can be is refused before it fills the memory.
    pub(crate) fn load(path: &Path) -> Result<Self, StoreError> {
        let read_error = |source| StoreError::Read {
            path: path.to_owned(),
            source,
        };
        let file = match File::open(path) {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Self::default()),
            Err(error) => return Err(read_error(error)),
        };
        let limit = u64::try_from(MAX_FILE_BYTES).unwrap_or(u64::MAX);
        let mut bytes = Vec::new();
        file.take(limit.saturating_add(1))
            .read_to_end(&mut bytes)
            .map_err(read_error)?;
        if bytes.len() > MAX_FILE_BYTES {
            return Err(read_error(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("the file is larger than {MAX_FILE_BYTES} bytes"),
            )));
        }
        serde_json::from_slice(&bytes).map_err(|source| StoreError::Malformed {
            path: path.to_owned(),
            source,
        })
    }

    /// Writes the images, or deletes the file when there is none.
    pub(crate) fn save(&self, path: &Path) -> Result<(), StoreError> {
        if self.images.is_empty() {
            return Self::remove(path).map_err(|source| StoreError::Write {
                path: path.to_owned(),
                source,
            });
        }
        atomic_file::write_json(path, self)
    }

    /// Deletes the file of a task that leaves. A missing file is no error.
    pub(crate) fn remove(path: &Path) -> io::Result<()> {
        match std::fs::remove_file(path) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
            _ => Ok(()),
        }
    }
}

#[cfg(test)]
mod tests {
    use cockpit_protocol::{Base64, ImageMediaType};

    use super::*;

    /// A file as the daemon writes it.
    const IMAGES_JSON: &str = r#"{
  "images": [
    {
      "media_type": "image/png",
      "data": "iVBORw0KGgo="
    }
  ]
}
"#;

    fn sample() -> TaskImagesFile {
        TaskImagesFile {
            images: vec![Image {
                media_type: ImageMediaType::Png,
                data: Base64::new("iVBORw0KGgo=".to_owned()),
            }],
        }
    }

    #[test]
    fn reads_and_writes_the_saved_format() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("3.json");

        sample().save(&path).unwrap();
        let written = std::fs::read_to_string(&path).unwrap();
        std::fs::write(&path, IMAGES_JSON).unwrap();

        assert_eq!(written, IMAGES_JSON);
        assert_eq!(TaskImagesFile::load(&path).unwrap(), sample());
    }

    #[test]
    fn saving_no_image_deletes_the_file_and_a_missing_file_holds_none() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("3.json");
        sample().save(&path).unwrap();

        TaskImagesFile::default().save(&path).unwrap();

        assert!(!path.exists());
        assert_eq!(
            TaskImagesFile::load(&path).unwrap(),
            TaskImagesFile::default()
        );
    }

    #[test]
    fn a_file_larger_than_a_tasks_images_can_be_is_not_read() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("3.json");
        let image = r#"{"media_type": "image/png", "data": "AAAA"}"#;
        let many = vec![image; MAX_FILE_BYTES / image.len() + 1].join(",");
        std::fs::write(&path, format!(r#"{{"images": [{many}]}}"#)).unwrap();

        let loaded = TaskImagesFile::load(&path);

        assert!(matches!(loaded, Err(StoreError::Read { .. })));
    }
}

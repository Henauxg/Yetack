//! How a file's path shows where there is no room for the whole of it.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use super::{file_edits, file_tree};
use crate::path_style::PathStyle;

/// A file's path as the file view shows it: relative to the agent's folder, or, for a file outside
/// it, relative to the folder beside it that holds it, which `root` names.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShortPath {
    /// The outside folder's name, as "app_feature/".
    pub root: Option<String>,
    pub rest: String,
}

impl ShortPath {
    pub fn new(folder: &Path, path: &Path) -> Self {
        let style = PathStyle::of(folder);
        let path = file_edits::relative_path(folder, path);
        let path = path.to_string_lossy();
        if !style.is_absolute(&path) {
            return Self {
                root: None,
                rest: style.shown(&path).into_owned(),
            };
        }
        let root = file_tree::outside_root(folder, Path::new(path.as_ref()));
        let rest = style
            .strip_prefix(&path, &root.to_string_lossy())
            .unwrap_or(&path)
            .to_owned();
        Self {
            root: Some(file_tree::root_label(&root)),
            rest: style.shown(&rest).into_owned(),
        }
    }

    /// The file's name, and the folders before it, the outside folder first, without the last
    /// separator.
    pub fn name_and_folders(&self) -> (&str, String) {
        let cut = self
            .rest
            .rfind(['/', '\\'])
            .map_or(0, |separator| separator + 1);
        let (folders, name) = self.rest.split_at(cut);
        let folders = format!("{}{folders}", self.root.as_deref().unwrap_or_default());
        (name, folders.trim_end_matches(['/', '\\']).to_owned())
    }
}

/// A tab's path in full, as its tooltip shows it.
pub fn full_path(folder: &Path, tab: &Path) -> String {
    let style = PathStyle::of(folder);
    let tab = tab.to_string_lossy();
    let full = if style.is_absolute(&tab) {
        tab.into_owned()
    } else {
        style.join(&folder.to_string_lossy(), &tab)
    };
    style.shown(&full).into_owned()
}

/// Each tab's file name, with as many of its folders as tell it apart from another tab of the same
/// name: "lib.rs", or "src/lib.rs" beside "tests/lib.rs".
pub fn tab_labels(style: PathStyle, tabs: &[PathBuf]) -> Vec<String> {
    let texts: Vec<String> = tabs
        .iter()
        .map(|tab| tab.to_string_lossy().into_owned())
        .collect();
    let names: Vec<Vec<&str>> = texts
        .iter()
        .map(|tab| style.names_from_the_end(tab))
        .collect();
    // Only a tab of the same name takes a longer label: an agent can change hundreds of files.
    let mut namesakes: HashMap<String, Vec<usize>> = HashMap::new();
    let key = |names: &[&str]| style.key(names.first().copied().unwrap_or_default());
    for (index, own) in names.iter().enumerate() {
        namesakes.entry(key(own)).or_default().push(index);
    }
    let mut labels = Vec::with_capacity(tabs.len());
    for (index, own) in names.iter().enumerate() {
        let others = namesakes
            .get(&key(own))
            .into_iter()
            .flatten()
            .filter(|other| **other != index)
            .filter_map(|other| names.get(*other));
        let mut shown = 1;
        for other in others {
            // The fewest names that differ from this other tab's, as far as this path goes.
            let shared = own
                .iter()
                .zip(other)
                .take_while(|(left, right)| style.same_name(left, right))
                .count();
            shown = shown.max((shared + 1).min(own.len()));
        }
        let mut label: Vec<&str> = own.iter().take(shown).copied().collect();
        label.reverse();
        labels.push(label.join(&style.separator().to_string()));
    }
    labels
}

#[cfg(test)]
mod tests {
    use super::*;

    fn labels(tabs: &[&str]) -> Vec<String> {
        let tabs: Vec<PathBuf> = tabs.iter().map(PathBuf::from).collect();
        tab_labels(PathStyle::Unix, &tabs)
    }

    #[test]
    fn a_tab_shows_its_name_and_only_the_folders_that_tell_it_apart() {
        assert_eq!(
            labels(&[
                "src/error.rs",
                "/work/app_feature/src/tokens/unexpected_token.rs"
            ]),
            ["error.rs", "unexpected_token.rs"]
        );
        assert_eq!(
            labels(&["src/lib.rs", "tests/lib.rs", "src/main.rs"]),
            ["src/lib.rs", "tests/lib.rs", "main.rs"]
        );
        // The relative path has no more folders: the other tab shows the one beyond.
        assert_eq!(
            labels(&["src/lib.rs", "/work/app_feature/src/lib.rs"]),
            ["src/lib.rs", "app_feature/src/lib.rs"]
        );
        let tabs: Vec<PathBuf> = [
            r"src\lib.rs",
            r"Tests\lib.rs",
            r"C:\work\feature\SRC\lib.rs",
        ]
        .iter()
        .map(PathBuf::from)
        .collect();
        assert_eq!(
            tab_labels(PathStyle::Windows, &tabs),
            [r"src\lib.rs", r"Tests\lib.rs", r"feature\SRC\lib.rs"]
        );
    }

    #[test]
    fn a_path_outside_the_folder_shows_under_the_folder_beside_it() {
        let folder = Path::new("/work/app");

        let inside = ShortPath::new(folder, Path::new("/work/app/src/main.rs"));
        let beside = ShortPath::new(
            folder,
            Path::new("/work/app_GH42Q-a-long-branch-name/crates/lexer/src/position.rs"),
        );

        assert_eq!(
            inside,
            ShortPath {
                root: None,
                rest: "src/main.rs".to_owned()
            }
        );
        assert_eq!(
            beside,
            ShortPath {
                root: Some("app_GH42Q-a-long-branch-name/".to_owned()),
                rest: "crates/lexer/src/position.rs".to_owned()
            }
        );

        let folder = Path::new(r"C:\work\app");
        assert_eq!(
            ShortPath::new(folder, Path::new("c:/work/app/src/main.rs")),
            ShortPath {
                root: None,
                rest: r"src\main.rs".to_owned()
            }
        );
        assert_eq!(
            ShortPath::new(folder, Path::new("C:/work/app_feature/src/lib.rs")),
            ShortPath {
                root: Some(r"app_feature\".to_owned()),
                rest: r"src\lib.rs".to_owned()
            }
        );
        assert_eq!(
            full_path(folder, Path::new("src/main.rs")),
            r"C:\work\app\src\main.rs"
        );
    }
}

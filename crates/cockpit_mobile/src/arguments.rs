//! The app's command line.

use std::path::PathBuf;

use crate::demo::Scene;

/// Shows made-up servers and agents, and reaches nothing: `--demo`, or `--demo machines`.
const DEMO_FLAG: &str = "--demo";
/// Keeps the app's files in another folder than its own: `--data /tmp/phone`.
const DATA_FLAG: &str = "--data";

#[derive(Debug, Default, PartialEq)]
pub struct Arguments {
    pub demo: Option<Scene>,
    pub data: Option<PathBuf>,
}

impl Arguments {
    pub fn parse(arguments: impl Iterator<Item = String>) -> anyhow::Result<Self> {
        use anyhow::Context;

        let mut parsed = Self::default();
        let mut arguments = arguments.peekable();
        while let Some(argument) = arguments.next() {
            match argument.as_str() {
                DEMO_FLAG => {
                    let scene = arguments.next_if(|next| !next.starts_with('-'));
                    parsed.demo = Some(match scene {
                        Some(scene) => scene
                            .parse()
                            .with_context(|| format!("{DEMO_FLAG} knows no scene {scene}"))?,
                        None => Scene::default(),
                    });
                }
                DATA_FLAG => {
                    let folder = arguments
                        .next()
                        .with_context(|| format!("{DATA_FLAG} names a folder"))?;
                    parsed.data = Some(PathBuf::from(folder));
                }
                other => anyhow::bail!("unknown argument {other}"),
            }
        }
        Ok(parsed)
    }
}

/// The arguments after the program's name.
#[cfg(not(target_os = "android"))]
pub fn command_line() -> impl Iterator<Item = String> {
    std::env::args().skip(1)
}

/// None: Android starts the app with no command line. `std::env::args` panics there, since the
/// library Android loads has no valid count of arguments.
#[cfg(target_os = "android")]
pub fn command_line() -> impl Iterator<Item = String> {
    std::iter::empty()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(arguments: &[&str]) -> anyhow::Result<Arguments> {
        Arguments::parse(arguments.iter().map(|&argument| argument.to_owned()))
    }

    #[test]
    fn the_demo_takes_an_optional_scene() {
        let scene = |arguments: &[&str]| parse(arguments).unwrap().demo;

        assert_eq!(scene(&[]), None);
        assert_eq!(scene(&["--demo"]), Some(Scene::Agents));
        assert_eq!(scene(&["--demo", "machines"]), Some(Scene::Machines));
        assert_eq!(scene(&["--demo", "--data", "/tmp/a"]), Some(Scene::Agents));
        assert!(parse(&["--demo", "unknown"]).is_err());
    }

    #[test]
    fn the_folder_is_named_whole() {
        let folder = parse(&["--data", "/tmp/a"]).unwrap().data;

        assert_eq!(folder, Some(PathBuf::from("/tmp/a")));
        assert!(parse(&["--data"]).is_err());
        assert!(parse(&["--unknown"]).is_err());
    }
}

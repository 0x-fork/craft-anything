//! Strict `nightly-v1` launch-profile argument protocol (`--launch-profile nightly-v1 --profile-root <dir> -- [args...]`).

use std::ffi::OsString;
use std::path::{Component, Path, PathBuf};
use std::sync::OnceLock;

pub const VERSION: &str = "nightly-v1";

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Profile {
    Stable,
    NightlyV1(PathBuf),
}

impl Profile {
    pub fn is_nightly(&self) -> bool {
        matches!(self, Self::NightlyV1(_))
    }

    pub fn root(&self) -> Option<&Path> {
        match self {
            Self::Stable => None,
            Self::NightlyV1(root) => Some(root.as_path()),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Launch {
    pub profile: Profile,
    pub args: Vec<OsString>,
}

static CURRENT: OnceLock<Profile> = OnceLock::new();

pub fn install(profile: Profile) -> Result<(), String> {
    CURRENT.set(profile).map_err(|_| "launch profile was already selected".into())
}

pub fn current() -> &'static Profile {
    CURRENT.get().unwrap_or(&Profile::Stable)
}

fn valid_absolute_root(value: &OsString) -> Option<PathBuf> {
    if value.is_empty() {
        return None;
    }
    let path = PathBuf::from(value);
    if !path.is_absolute() || path.components().any(|c| matches!(c, Component::ParentDir)) {
        return None;
    }
    Some(path)
}

/// The ArtCraft Launcher's version query: `--launch-profile nightly-v1 --profile-root <abs> --version`
/// (or `-V`, in either flag order), with no trailing arguments. Answered before root validation.
pub fn version_query(argv: &[OsString]) -> bool {
    let [a0, a1, a2, a3, flag] = argv else { return false };
    if flag != "--version" && flag != "-V" {
        return false;
    }
    match (a0.to_str(), a2.to_str()) {
        (Some("--launch-profile"), Some("--profile-root")) => a1 == VERSION && valid_absolute_root(a3).is_some(),
        (Some("--profile-root"), Some("--launch-profile")) => a3 == VERSION && valid_absolute_root(a1).is_some(),
        _ => false,
    }
}

pub fn parse(argv: Vec<OsString>) -> Result<Launch, String> {
    let Some(first) = argv.first() else {
        return Ok(Launch { profile: Profile::Stable, args: argv });
    };
    if first != "--launch-profile" && first != "--profile-root" {
        return Ok(Launch { profile: Profile::Stable, args: argv });
    }
    let mut profile: Option<OsString> = None;
    let mut root: Option<OsString> = None;
    let mut index = 0;
    while index < argv.len() {
        if argv[index] == "--" {
            let Some(profile) = profile else {
                return Err("missing --launch-profile before --".into());
            };
            if profile != VERSION {
                return Err(format!("unsupported launch profile: {}", profile.to_string_lossy()));
            }
            let Some(root) = root.as_ref().and_then(valid_absolute_root) else {
                return Err("--profile-root must be an absolute path without parent traversal".into());
            };
            return Ok(Launch { profile: Profile::NightlyV1(root), args: argv[index..].to_vec() });
        }
        match argv[index].to_str() {
            Some("--launch-profile") => {
                if profile.is_some() {
                    return Err("duplicate --launch-profile argument".into());
                }
                let Some(value) = argv.get(index + 1) else {
                    return Err("missing value for --launch-profile".into());
                };
                profile = Some(value.clone());
                index += 2;
            }
            Some("--profile-root") => {
                if root.is_some() {
                    return Err("duplicate --profile-root argument".into());
                }
                let Some(value) = argv.get(index + 1) else {
                    return Err("missing value for --profile-root".into());
                };
                root = Some(value.clone());
                index += 2;
            }
            _ => return Err("unexpected argument before -- in nightly-v1 launch protocol".into()),
        }
    }
    Err("nightly-v1 launch arguments must end with --".into())
}

pub fn prepare(launch: Launch, validate: impl FnOnce(&Path) -> Result<PathBuf, String>) -> Result<Launch, String> {
    match launch.profile {
        Profile::Stable => Ok(launch),
        Profile::NightlyV1(root) => {
            let checked = validate(&root)?;
            Ok(Launch { profile: Profile::NightlyV1(checked), args: launch.args })
        }
    }
}

pub fn validate_root(root: &Path, env: impl Fn(&str) -> Option<OsString>, exe: Option<&Path>) -> Result<PathBuf, String> {
    crate::profile_root::validate(root, env, exe, crate::profile_root::probe_writable)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    fn args(values: &[&str]) -> Vec<OsString> {
        values.iter().map(OsString::from).collect()
    }

    fn absolute() -> &'static str {
        if cfg!(windows) { r"C:\NightlyData\profiles\craft-anything" } else { "/nightly-data/profiles/craft-anything" }
    }

    fn nightly() -> Vec<OsString> {
        args(&["--launch-profile", VERSION, "--profile-root", absolute(), "--"])
    }

    #[test]
    fn stable_arguments_and_directory_policy_are_unchanged() {
        for argv in [args(&[]), args(&["sample.bin"]), args(&["--", "--launch-profile", "file.bin"])] {
            let launch = prepare(parse(argv.clone()).unwrap(), |_| panic!("stable must never validate a nightly root")).unwrap();
            assert_eq!(launch, Launch { profile: Profile::Stable, args: argv });
        }
    }

    #[test]
    fn exact_version_and_root_are_parsed_without_reinterpreting_file_names() {
        let mut argv = nightly();
        argv.extend(args(&["--profile-root", "target with spaces.bin"]));
        let launch = parse(argv).unwrap();
        assert_eq!(launch.profile, Profile::NightlyV1(PathBuf::from(absolute())));
        assert_eq!(launch.args, args(&["--", "--profile-root", "target with spaces.bin"]));
    }

    #[test]
    fn missing_duplicate_unknown_and_conflicting_profile_arguments_are_refused() {
        for argv in [
            args(&["--launch-profile", VERSION]),
            args(&["--profile-root", absolute()]),
            args(&["--launch-profile", "future-v2", "--profile-root", absolute(), "--"]),
            args(&["--launch-profile", VERSION, "--launch-profile", VERSION, "--profile-root", absolute(), "--"]),
            args(&["--launch-profile", VERSION, "--profile-root", absolute(), "--profile-root", absolute(), "--"]),
            args(&["--launch-profile", VERSION, "--profile-root", "relative", "--"]),
            args(&["--launch-profile", VERSION, "--profile-root", "", "--"]),
            args(&["--launch-profile", VERSION, "--profile-root", absolute(), "--other", "--"]),
            args(&["--launch-profile", VERSION, "--profile-root", absolute()]),
        ] {
            assert!(parse(argv).is_err());
        }
    }

    #[test]
    fn the_launcher_version_check_is_a_version_query_only_in_its_exact_form() {
        let pair = &["--launch-profile", VERSION, "--profile-root", absolute()];
        let reversed = &["--profile-root", absolute(), "--launch-profile", VERSION];
        for flag in ["--version", "-V"] {
            for form in [pair, reversed] {
                let mut argv = args(form);
                argv.push(flag.into());
                assert!(version_query(&argv), "{argv:?}");
            }
        }
        for argv in [
            args(&["--version"]),
            args(&["--launch-profile", VERSION, "--profile-root", absolute(), "--", "--version"]),
            args(&["--launch-profile", VERSION, "--profile-root", absolute(), "--version", "--"]),
            args(&["--launch-profile", VERSION, "--profile-root", absolute(), "--extra", "--version"]),
            args(&["--launch-profile", VERSION, "--profile-root", absolute(), "--version", "--version"]),
            args(&["--version", "--launch-profile", VERSION, "--profile-root", absolute()]),
            args(&["--launch-profile", "future-v2", "--profile-root", absolute(), "--version"]),
            args(&["--launch-profile", VERSION, "--profile-root", "relative", "--version"]),
            args(&["--launch-profile", VERSION, "--version"]),
            args(&["--launch-profile", VERSION, "--profile-root", absolute(), "--help"]),
        ] {
            assert!(!version_query(&argv), "{argv:?}");
        }
        assert!(parse(args(&["--launch-profile", VERSION, "--profile-root", absolute(), "--version"])).is_err());
    }

    #[test]
    fn failed_root_validation_never_reaches_startup_or_falls_back_to_stable() {
        let reached = Cell::new(false);
        let result = prepare(parse(nightly()).unwrap(), |_| Err("read-only or unsafe profile".into())).map(|_| reached.set(true));
        assert!(result.is_err());
        assert!(!reached.get());
    }

    #[test]
    fn successful_root_validation_keeps_the_persistent_root_not_the_binary_tag() {
        let checked = PathBuf::from(absolute()).join("checked");
        let launch = prepare(parse(nightly()).unwrap(), |_| Ok(checked.clone())).unwrap();
        assert_eq!(launch.profile.root(), Some(checked.as_path()));
        assert!(launch.profile.is_nightly());
        assert_eq!(Profile::Stable.root(), None);
        assert!(!current().is_nightly());
    }

    #[test]
    fn reversed_flag_order_and_missing_values_are_handled_strictly() {
        let reversed = args(&["--profile-root", absolute(), "--launch-profile", VERSION, "--", "target.bin"]);
        let launch = parse(reversed).unwrap();
        assert_eq!(launch.profile, Profile::NightlyV1(PathBuf::from(absolute())));
        assert_eq!(launch.args, args(&["--", "target.bin"]));
        for bad in [
            args(&["--launch-profile"]),
            args(&["--profile-root"]),
            args(&["--profile-root", absolute(), "--"]),
            args(&["--launch-profile", VERSION, "--profile-root", "/a/../b", "--"]),
        ] {
            assert!(parse(bad).is_err());
        }
    }
}

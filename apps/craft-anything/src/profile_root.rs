//! App-owned nightly profile fences; no stable fallback, migration or process environment changes.

use std::ffi::OsString;
use std::fs::OpenOptions;
use std::path::{Component, Path, PathBuf};

/// The app id of the nightly Flatpak bundle (`packaging/linux/flatpak-bundle.sh`): the one Flatpak
/// instance whose sandbox is this channel's own. D-Bus / Flatpak allows hyphens only in the final
/// segment, so the non-final segment uses an underscore.
pub const NIGHTLY_FLATPAK_ID: &str = "ai.storyteller.craft_anything.nightly";

/// The app id eframe derives stable's storage folder from. A profile that sits there would
/// overwrite stable's `app.ron`, so its folder is fenced too.
const EFRAME_APP_ID: &str = "ai.storyteller.craft-anything";

/// The portable data folder name used beside `portable.txt` (`crates/engine/src/settings.rs`).
const PORTABLE_DATA_DIR: &str = "CraftAnythingData";
const PORTABLE_MARKER: &str = "portable.txt";

/// Subfolders inside the profile that must stay directories (never replaced by regular files).
const PROFILE_FOLDERS: [&str; 2] = ["logs", "engines"];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Platform {
    Windows,
    Linux,
    Mac,
}

impl Platform {
    fn current() -> Result<Self, String> {
        match std::env::consts::OS {
            "windows" => Ok(Self::Windows),
            "linux" => Ok(Self::Linux),
            "macos" => Ok(Self::Mac),
            // Craft Anything also builds for FreeBSD: nightly-v1 is Windows, macOS and Linux only.
            _ => Err("nightly-v1 is not defined for this operating system".into()),
        }
    }

    fn ignores_case(self) -> bool {
        self != Self::Linux
    }
}

fn absolute(path: PathBuf, label: &str) -> Result<PathBuf, String> {
    if !path.is_absolute() || path.components().any(|c| matches!(c, Component::ParentDir)) {
        return Err(format!("{label} must be absolute and contain no parent traversal"));
    }
    Ok(path)
}

fn required_base(env: &impl Fn(&str) -> Option<OsString>, key: &str) -> Result<PathBuf, String> {
    let value = env(key).filter(|v| !v.is_empty()).ok_or_else(|| format!("cannot establish the stable {key} boundary"))?;
    absolute(PathBuf::from(value), key)
}

fn xdg_base(env: &impl Fn(&str) -> Option<OsString>, key: &str, fallback: &str) -> Result<PathBuf, String> {
    match env(key).filter(|v| !v.is_empty()) {
        Some(value) => absolute(PathBuf::from(value), key),
        None => Ok(required_base(env, "HOME")?.join(fallback)),
    }
}

/// Resolve existing ancestors before creating anything. A dangling link or inaccessible ancestor
/// is not a missing directory that may be replaced or followed later.
fn canonical_future(path: &Path) -> Result<PathBuf, String> {
    let mut parent = path;
    let mut missing = Vec::new();
    loop {
        match std::fs::symlink_metadata(parent) {
            Ok(_) => break,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                missing.push(parent.file_name().ok_or("the profile root has no existing ancestor")?.to_os_string());
                parent = parent.parent().ok_or("the profile root has no existing ancestor")?;
            }
            Err(error) => return Err(format!("cannot inspect the profile boundary: {error}")),
        }
    }
    let mut resolved = std::fs::canonicalize(parent).map_err(|e| format!("cannot resolve the profile boundary: {e}"))?;
    for part in missing.into_iter().rev() {
        resolved.push(part);
    }
    Ok(resolved)
}

fn overlaps(a: &Path, b: &Path, platform: Platform) -> bool {
    let parts = |p: &Path| {
        p.components()
            .map(|c| {
                let value = c.as_os_str();
                match (platform.ignores_case(), value.to_str()) {
                    (true, Some(text)) => OsString::from(text.to_lowercase()),
                    _ => value.to_os_string(),
                }
            })
            .collect::<Vec<_>>()
    };
    let (a, b) = (parts(a), parts(b));
    a.starts_with(&b) || b.starts_with(&a)
}

fn installation_boundary(platform: Platform, exe: &Path) -> Result<PathBuf, String> {
    let parent = exe.parent().ok_or("cannot establish the installation boundary")?;
    if platform == Platform::Mac
        && let Some(bundle) = exe.ancestors().find(|p| p.extension().is_some_and(|ext| ext.eq_ignore_ascii_case("app")))
    {
        return Ok(bundle.to_path_buf());
    }
    Ok(parent.to_path_buf())
}

/// Every stable Craft Anything data root of this platform, plus the install folders and the running
/// install ([`installation_boundary`]).
fn forbidden_roots(platform: Platform, env: &impl Fn(&str) -> Option<OsString>, exe: &Path) -> Result<Vec<PathBuf>, String> {
    let mut roots = match platform {
        Platform::Windows => {
            let mut roots =
                ["APPDATA", "LOCALAPPDATA"].into_iter().map(|key| required_base(env, key).map(|p| p.join("craft-anything"))).collect::<Result<Vec<_>, _>>()?;
            roots.push(required_base(env, "APPDATA")?.join(EFRAME_APP_ID));
            for key in ["ProgramW6432", "ProgramFiles", "ProgramFiles(x86)"] {
                if let Some(base) = env(key).filter(|v| !v.is_empty()) {
                    roots.push(absolute(PathBuf::from(base), key)?.join("ArtCraft").join("Craft Anything"));
                }
            }
            roots
        }
        Platform::Linux => {
            let mut roots =
                [("XDG_CONFIG_HOME", ".config"), ("XDG_DATA_HOME", ".local/share"), ("XDG_CACHE_HOME", ".cache"), ("XDG_STATE_HOME", ".local/state")]
                    .into_iter()
                    .map(|(key, fallback)| xdg_base(env, key, fallback).map(|p| p.join("craft-anything")))
                    .collect::<Result<Vec<_>, _>>()?;
            roots.extend(["/usr/bin/craft-anything", "/usr/local/bin/craft-anything", "/opt/craft-anything"].map(PathBuf::from));
            roots.push(required_base(env, "HOME")?.join(".var/app/ai.storyteller.craft-anything"));
            roots.push(xdg_base(env, "XDG_DATA_HOME", ".local/share")?.join(EFRAME_APP_ID));
            roots
        }
        Platform::Mac => {
            let home = required_base(env, "HOME")?;
            let library = home.join("Library");
            vec![
                library.join("Application Support/craft-anything"),
                library.join("Caches/craft-anything"),
                library.join("Caches/ai.storyteller.craft-anything"),
                library.join("Application Support").join(EFRAME_APP_ID),
                library.join("Preferences/craft-anything"),
                library.join("Preferences/ai.storyteller.craft-anything.plist"),
                library.join("Saved Application State/ai.storyteller.craft-anything.savedState"),
                home.join("Applications/Craft Anything.app"),
                PathBuf::from("/Applications/Craft Anything.app"),
            ]
        }
    };
    roots.push(installation_boundary(platform, exe)?);
    roots.into_iter().map(|p| canonical_future(&p)).collect()
}

fn private_subdirectory(root: &Path, name: impl AsRef<Path>, label: &str) -> Result<PathBuf, String> {
    let chosen = canonical_future(&absolute(root.to_path_buf(), "the nightly profile root")?)?;
    let child = canonical_future(&chosen.join(name))?;
    if child == chosen || !child.starts_with(&chosen) {
        return Err(format!("the nightly {label} must stay inside its selected profile"));
    }
    match std::fs::symlink_metadata(&child) {
        Ok(metadata) if !metadata.file_type().is_dir() => {
            return Err(format!("the nightly {label} must be a directory, not a file or an alias"));
        }
        Ok(_) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(format!("cannot inspect the nightly {label}: {error}")),
    }
    Ok(child)
}

/// Every existing entry directly in the profile (logs, settings and so on) must resolve inside it,
/// so a link there cannot point Nightly's writes at another app's data.
fn entries_stay_inside(root: &Path) -> Result<(), String> {
    let entries = match std::fs::read_dir(root) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(format!("cannot inspect the nightly profile: {error}")),
    };
    for entry in entries {
        let entry = entry.map_err(|e| format!("cannot inspect the nightly profile: {e}"))?;
        let path = entry.path();
        let metadata = std::fs::symlink_metadata(&path).map_err(|e| format!("cannot inspect the nightly profile: {e}"))?;
        // Settings, desktop.log, app.ron and start_guard markers are ordinary files, not
        // directories. Keep the directory-boundary check for folders (including folder-only names).
        let folder_only = PROFILE_FOLDERS.iter().any(|name| entry.file_name().eq_ignore_ascii_case(name));
        if metadata.is_file() && !folder_only {
            private_regular_file(&path, &metadata)?;
        } else {
            private_subdirectory(root, entry.file_name(), "profile entry")?;
        }
    }
    Ok(())
}

/// Persisted files must have their own ordinary file identity, not an alias to other data.
fn private_regular_file(path: &Path, metadata: &std::fs::Metadata) -> Result<(), String> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt as _;
        if metadata.nlink() != 1 {
            return Err("the nightly profile file must not be shared".into());
        }
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt as _;
        const FILE_ATTRIBUTE_DIRECTORY: u32 = 0x0010;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
        if metadata.file_attributes() & (FILE_ATTRIBUTE_REPARSE_POINT | FILE_ATTRIBUTE_DIRECTORY) != 0 {
            return Err("the nightly profile file must not be an alias or directory".into());
        }
    }
    let _ = (path, metadata);
    Ok(())
}

/// Recognise the shared portable data namespace in both the supplied and resolved path.
fn is_portable_layout(path: &Path, platform: Platform) -> bool {
    if path.ancestors().any(|dir| dir.join(PORTABLE_MARKER).exists()) {
        return true;
    }
    path.components().any(|component| match component {
        Component::Normal(name) if platform.ignores_case() => name.eq_ignore_ascii_case(PORTABLE_DATA_DIR),
        Component::Normal(name) => name == PORTABLE_DATA_DIR,
        _ => false,
    })
}

/// Exclusive writability probe inside a validated profile root.
pub fn probe_writable(dir: &Path) -> std::io::Result<()> {
    let probe = dir.join(format!(".nightly-probe-{}", std::process::id()));
    let _ = OpenOptions::new().write(true).create_new(true).open(&probe)?;
    let _ = std::fs::remove_file(&probe);
    Ok(())
}

/// Validate a nightly profile root against stable data roots, portable layouts, and symlink escapes.
pub fn validate(
    root: &Path,
    env: impl Fn(&str) -> Option<OsString>,
    exe: Option<&Path>,
    writable: impl FnOnce(&Path) -> std::io::Result<()>,
) -> Result<PathBuf, String> {
    validate_for(Platform::current()?, root, env, exe, writable)
}

fn validate_for(
    platform: Platform,
    root: &Path,
    env: impl Fn(&str) -> Option<OsString>,
    exe: Option<&Path>,
    writable: impl FnOnce(&Path) -> std::io::Result<()>,
) -> Result<PathBuf, String> {
    absolute(root.to_path_buf(), "the nightly profile root")?;
    let chosen = canonical_future(root)?;
    if let Some(configured) = env("CRAFT_ANYTHING_CONFIG_DIR").filter(|v| !v.is_empty()) {
        let configured = canonical_future(&absolute(PathBuf::from(configured), "CRAFT_ANYTHING_CONFIG_DIR")?)?;
        if !configured.starts_with(&chosen) {
            return Err("nightly-v1 cannot be combined with CRAFT_ANYTHING_CONFIG_DIR outside its own profile".into());
        }
    }
    if platform != Platform::Windows
        && let Some(id) = env("FLATPAK_ID").filter(|v| !v.is_empty())
        && id.to_string_lossy() != NIGHTLY_FLATPAK_ID
    {
        return Err("nightly-v1 cannot inherit another Flatpak app's instance; launch through the native Launcher".into());
    }
    if is_portable_layout(root, platform) || is_portable_layout(&chosen, platform) {
        return Err("the nightly root must not use a portable Craft Anything installation or its CraftAnythingData settings folder".into());
    }
    let exe = absolute(exe.ok_or("cannot establish the installation boundary")?.to_path_buf(), "the executable")?;
    let forbidden = forbidden_roots(platform, &env, &exe)?;
    if forbidden.iter().any(|stable| overlaps(&chosen, stable, platform)) {
        return Err("the nightly root must not overlap stable data or an installation".into());
    }
    entries_stay_inside(&chosen)?;
    for folder in PROFILE_FOLDERS {
        private_subdirectory(&chosen, folder, "profile folder")?;
    }
    let mut create = std::fs::DirBuilder::new();
    create.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt as _;
        create.mode(0o700);
    }
    create.create(&chosen).map_err(|e| format!("cannot create the nightly profile: {e}"))?;
    let confirmed = std::fs::canonicalize(&chosen).map_err(|e| format!("cannot resolve the created nightly profile: {e}"))?;
    if confirmed != chosen || forbidden.iter().any(|stable| overlaps(&confirmed, stable, platform)) {
        return Err("the nightly profile changed while it was being validated".into());
    }
    for folder in PROFILE_FOLDERS {
        private_subdirectory(&confirmed, folder, "profile folder")?;
    }
    entries_stay_inside(&confirmed)?;
    writable(&confirmed).map_err(|e| format!("the nightly profile is not writable: {e}"))?;
    Ok(confirmed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    struct Fixture {
        _tmp: tempfile::TempDir,
        root: PathBuf,
        env: HashMap<&'static str, OsString>,
        exe: PathBuf,
    }

    impl Fixture {
        fn new() -> Self {
            let tmp = tempfile::tempdir().unwrap();
            let root = std::fs::canonicalize(tmp.path()).unwrap();
            let home = root.join("home");
            let appdata = root.join("appdata");
            let local = root.join("localappdata");
            let prog = root.join("program-files");
            std::fs::create_dir_all(&home).unwrap();
            std::fs::create_dir_all(&appdata).unwrap();
            std::fs::create_dir_all(&local).unwrap();
            std::fs::create_dir_all(&prog).unwrap();
            let exe = root.join("install").join("craft-anything");
            std::fs::create_dir_all(exe.parent().unwrap()).unwrap();
            let mut env = HashMap::new();
            env.insert("HOME", home.into_os_string());
            env.insert("APPDATA", appdata.into_os_string());
            env.insert("LOCALAPPDATA", local.into_os_string());
            env.insert("ProgramFiles", prog.into_os_string());
            Self { _tmp: tmp, root, env, exe }
        }

        fn check(&self, platform: Platform, candidate: &Path) -> Result<PathBuf, String> {
            validate_for(platform, candidate, |k| self.env.get(k).cloned(), Some(&self.exe), probe_writable)
        }
    }

    #[test]
    fn nightly_profile_reopens_after_saving_settings_and_logs() {
        let fixture = Fixture::new();
        for platform in [Platform::Mac, Platform::Linux, Platform::Windows] {
            let private = fixture.root.join(format!("nightly-reopen-{platform:?}"));
            assert_eq!(fixture.check(platform, &private).unwrap(), private);
            for name in ["app.ron", "config.toml", "desktop.log", "starting"] {
                std::fs::write(private.join(name), b"saved profile data").unwrap();
            }
            for name in PROFILE_FOLDERS {
                std::fs::create_dir(private.join(name)).unwrap();
            }
            assert_eq!(fixture.check(platform, &private).unwrap(), private);
            assert_eq!(std::fs::read(private.join("app.ron")).unwrap(), b"saved profile data");
            for name in PROFILE_FOLDERS {
                let path = private.join(name);
                std::fs::remove_dir(&path).unwrap();
                std::fs::write(&path, b"not a directory").unwrap();
                assert!(fixture.check(platform, &private).is_err(), "{name} must stay a directory");
                std::fs::remove_file(&path).unwrap();
                std::fs::create_dir(&path).unwrap();
            }
        }
    }

    #[test]
    fn stable_roots_and_install_boundaries_are_refused() {
        let fixture = Fixture::new();
        let home = PathBuf::from(fixture.env["HOME"].clone());
        assert!(fixture.check(Platform::Linux, &home.join(".config/craft-anything")).is_err());
        assert!(fixture.check(Platform::Linux, &home.join(".local/share/ai.storyteller.craft-anything")).is_err());
        assert!(fixture.check(Platform::Mac, &home.join("Library/Application Support/craft-anything")).is_err());
        assert!(fixture.check(Platform::Mac, &home.join("Library/Application Support/ai.storyteller.craft-anything")).is_err());
        assert!(fixture.check(Platform::Windows, &PathBuf::from(fixture.env["APPDATA"].clone()).join("craft-anything")).is_err());
        assert!(fixture.check(Platform::Linux, &fixture.root.join("install/sub")).is_err());
        assert!(fixture.check(Platform::Linux, &fixture.root.join("CraftAnythingData/sub")).is_err());
    }

    #[test]
    fn flatpak_id_only_allows_the_nightly_bundle_id() {
        let mut fixture = Fixture::new();
        let private = fixture.root.join("flatpak-nightly");
        fixture.env.insert("FLATPAK_ID", OsString::from(NIGHTLY_FLATPAK_ID));
        assert!(fixture.check(Platform::Linux, &private).is_ok());
        fixture.env.insert("FLATPAK_ID", OsString::from("ai.storyteller.craft-anything"));
        assert!(fixture.check(Platform::Linux, &private).is_err());
    }

    #[test]
    fn config_dir_override_and_mac_bundle_boundaries_are_enforced() {
        let mut fixture = Fixture::new();
        let private = fixture.root.join("profile-cfg");
        fixture.env.insert("CRAFT_ANYTHING_CONFIG_DIR", private.join("sub").into_os_string());
        assert!(fixture.check(Platform::Linux, &private).is_ok());
        fixture.env.insert("CRAFT_ANYTHING_CONFIG_DIR", fixture.root.join("other").into_os_string());
        assert!(fixture.check(Platform::Linux, &private).is_err());
        fixture.env.remove("CRAFT_ANYTHING_CONFIG_DIR");

        assert!(fixture.check(Platform::Linux, Path::new("relative/profile")).is_err());
        assert!(fixture.check(Platform::Linux, &fixture.root.join("a/../b")).is_err());

        let app_exe = fixture.root.join("CraftAnything Nightly.app/Contents/MacOS/CraftAnything");
        std::fs::create_dir_all(app_exe.parent().unwrap()).unwrap();
        fixture.exe = app_exe;
        assert!(fixture.check(Platform::Mac, &fixture.root.join("CraftAnything Nightly.app/Contents/Resources/profile")).is_err());
        #[cfg(any(windows, target_os = "linux", target_os = "macos"))]
        assert!(Platform::current().is_ok());
    }

    #[cfg(unix)]
    #[test]
    fn symlinks_and_hardlinks_inside_profile_are_refused() {
        let fixture = Fixture::new();
        let private = fixture.root.join("unix-links");
        assert_eq!(fixture.check(Platform::Linux, &private).unwrap(), private);
        let outside = fixture.root.join("outside-file");
        std::fs::write(&outside, b"stable").unwrap();

        let sym = private.join("escape");
        std::os::unix::fs::symlink(&outside, &sym).unwrap();
        assert!(fixture.check(Platform::Linux, &private).is_err());
        std::fs::remove_file(&sym).unwrap();

        let hard = private.join("shared.ron");
        std::fs::hard_link(&outside, &hard).unwrap();
        assert!(fixture.check(Platform::Linux, &private).is_err());
        std::fs::remove_file(&hard).unwrap();
        assert!(fixture.check(Platform::Linux, &private).is_ok());
    }
}

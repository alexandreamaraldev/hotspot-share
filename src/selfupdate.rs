//! `update` and `uninstall`: replace or remove this executable.
//!
//! Releases come from GitHub: `update` downloads the asset built for this
//! platform, checks it against the `.sha256` published with it, and swaps it
//! for the running executable. A copy installed by winget is left to winget,
//! so its records keep matching what is on disk.

use std::cmp::Ordering;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};

use crate::error::{Error, Result};
use crate::http::{Http, HttpError, fetch};

pub const LATEST_RELEASE_URL: &str =
    "https://api.github.com/repos/alexandreamaraldev/hotspot-share/releases/latest";
pub const WINGET_ID: &str = "AlexandreAmaral.HotspotShare";
const MAX_METADATA_BYTES: u64 = 1024 * 1024;
const MAX_EXECUTABLE_BYTES: u64 = 64 * 1024 * 1024;

/// Release asset built for this platform, if releases include one.
pub const ASSET: Option<&str> = if cfg!(all(windows, target_arch = "x86_64")) {
    Some("hotspot-share.exe")
} else if cfg!(all(target_os = "linux", target_arch = "x86_64")) {
    Some("hotspot-share-linux-x86_64")
} else {
    None
};

// -- versions -----------------------------------------------------------------

/// A semantic version: `1.0.0` sorts after `1.0.0-rc.1`, `rc.10` after `rc.9`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Version {
    core: [u64; 3],
    pre: Vec<String>,
}

impl Version {
    pub fn parse(text: &str) -> Option<Self> {
        let text = text.trim();
        let text = text.strip_prefix('v').unwrap_or(text);
        let text = text.split('+').next()?;
        let (core, pre) = match text.split_once('-') {
            Some((core, pre)) => (core, pre.split('.').map(str::to_owned).collect()),
            None => (text, Vec::new()),
        };
        let mut parts = core.split('.');
        let mut numbers = [0; 3];
        for number in &mut numbers {
            *number = parts.next()?.parse().ok()?;
        }
        parts
            .next()
            .is_none()
            .then_some(Version { core: numbers, pre })
    }
}

fn compare_identifier(left: &str, right: &str) -> Ordering {
    match (left.parse::<u64>(), right.parse::<u64>()) {
        (Ok(left), Ok(right)) => left.cmp(&right),
        (Ok(_), Err(_)) => Ordering::Less,
        (Err(_), Ok(_)) => Ordering::Greater,
        (Err(_), Err(_)) => left.cmp(right),
    }
}

impl Ord for Version {
    fn cmp(&self, other: &Self) -> Ordering {
        self.core
            .cmp(&other.core)
            .then_with(|| match (self.pre.is_empty(), other.pre.is_empty()) {
                (true, true) => Ordering::Equal,
                (true, false) => Ordering::Greater,
                (false, true) => Ordering::Less,
                (false, false) => {
                    let pairs = self.pre.iter().zip(&other.pre);
                    pairs
                        .map(|(left, right)| compare_identifier(left, right))
                        .find(|order| order.is_ne())
                        .unwrap_or_else(|| self.pre.len().cmp(&other.pre.len()))
                }
            })
    }
}

impl PartialOrd for Version {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

// -- where this copy lives ------------------------------------------------------

/// Installed by winget (portable package or its link)?
pub fn managed_by_winget(exe: &Path) -> bool {
    let path = exe.to_string_lossy().replace('/', "\\").to_lowercase();
    path.contains("\\microsoft\\winget\\packages\\")
        || path.contains("\\microsoft\\winget\\links\\")
}

fn sibling(exe: &Path, suffix: &str) -> PathBuf {
    let mut name = exe.file_name().unwrap_or_default().to_os_string();
    name.push(suffix);
    exe.with_file_name(name)
}

/// Left behind by an update on Windows, where the running exe can only be renamed.
pub fn remove_leftovers(exe: &Path) {
    let _ = fs::remove_file(sibling(exe, ".old"));
}

pub(crate) fn io_error(action: &str, path: &Path, error: io::Error) -> Error {
    let hint = if error.kind() == io::ErrorKind::PermissionDenied {
        if cfg!(windows) {
            " Run it again as administrator."
        } else {
            " Run it again with sudo."
        }
    } else {
        ""
    };
    Error::Hotspot(format!(
        "Cannot {action} {}: {error}.{hint}",
        path.display()
    ))
}

// -- update -------------------------------------------------------------------

struct Release {
    tag: String,
    assets: Vec<(String, String)>,
}

impl Release {
    fn asset(&self, name: &str) -> Result<&str> {
        self.assets
            .iter()
            .find(|(asset, _)| asset == name)
            .map(|(_, url)| url.as_str())
            .ok_or_else(|| {
                Error::Hotspot(format!("Release {} has no {name} to download.", self.tag))
            })
    }
}

fn http_error(what: &str) -> impl Fn(HttpError) -> Error + '_ {
    move |error| match error {
        // GitHub allows 60 anonymous API requests an hour per IP address.
        HttpError::Status(403 | 429) => Error::Hotspot(format!(
            "Cannot download {what}: GitHub is rate-limiting this network ({error}). Try again in an hour."
        )),
        error => Error::Hotspot(format!("Cannot download {what}: {error}")),
    }
}

fn latest_release(http: &dyn Http) -> Result<Release> {
    let body = fetch(http, LATEST_RELEASE_URL, MAX_METADATA_BYTES)
        .map_err(http_error("the release list"))?;
    let json: serde_json::Value = serde_json::from_slice(&body)
        .map_err(|error| Error::Hotspot(format!("Unexpected reply from GitHub: {error}")))?;
    let tag = json["tag_name"]
        .as_str()
        .ok_or_else(|| Error::Hotspot("Unexpected reply from GitHub: no tag_name".to_owned()))?;
    let assets = json["assets"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default();
    Ok(Release {
        tag: tag.to_owned(),
        assets: assets
            .iter()
            .filter_map(|asset| {
                Some((
                    asset["name"].as_str()?.to_owned(),
                    asset["browser_download_url"].as_str()?.to_owned(),
                ))
            })
            .collect(),
    })
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// Swap `staged` in for `exe`. Windows lets a running exe be renamed but not
/// replaced, so it moves aside to `<exe>.old`, removed on the next start.
pub(crate) fn replace(exe: &Path, staged: &Path) -> io::Result<()> {
    if cfg!(windows) {
        if !exe.exists() {
            return fs::rename(staged, exe);
        }
        let old = sibling(exe, ".old");
        let _ = fs::remove_file(&old);
        fs::rename(exe, &old)?;
        if let Err(error) = fs::rename(staged, exe) {
            let _ = fs::rename(&old, exe);
            return Err(error);
        }
        Ok(())
    } else {
        fs::rename(staged, exe)
    }
}

/// Replace `exe` (running `current`) with the latest release's `asset` if it is newer.
pub fn update(exe: &Path, current: &str, asset: &str, http: &dyn Http) -> Result<String> {
    if managed_by_winget(exe) {
        return Err(Error::Hotspot(format!(
            "hotspot-share was installed with winget: run winget upgrade {WINGET_ID}"
        )));
    }
    let release = latest_release(http)?;
    let latest = Version::parse(&release.tag)
        .ok_or_else(|| Error::Hotspot(format!("Unexpected release tag {}.", release.tag)))?;
    let running = Version::parse(current)
        .ok_or_else(|| Error::Hotspot(format!("Unexpected version {current}.")))?;
    if latest <= running {
        return Ok(format!(
            "hotspot-share {current} is up to date (latest release: {}).",
            release.tag
        ));
    }

    let checksum = fetch(
        http,
        release.asset(&format!("{asset}.sha256"))?,
        MAX_METADATA_BYTES,
    )
    .map_err(http_error("the checksum"))?;
    let expected = String::from_utf8_lossy(&checksum)
        .split_whitespace()
        .next()
        .unwrap_or_default()
        .to_lowercase();
    if expected.len() != 64 || !expected.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err(Error::Hotspot(format!(
            "Release {} has a malformed {asset}.sha256.",
            release.tag
        )));
    }
    let binary =
        fetch(http, release.asset(asset)?, MAX_EXECUTABLE_BYTES).map_err(http_error(asset))?;
    let actual = hex(&Sha256::digest(&binary));
    if actual != expected {
        return Err(Error::Hotspot(format!(
            "SHA-256 mismatch for {asset}: got {actual}, expected {expected}. Nothing was changed."
        )));
    }

    let staged = sibling(exe, ".new");
    if let Err(error) = fs::write(&staged, &binary) {
        #[cfg(windows)]
        if error.kind() == io::ErrorKind::PermissionDenied {
            // Installed for every user: the administrator step swaps it in.
            let staged =
                std::env::temp_dir().join(format!("hotspot-share-{}.exe", std::process::id()));
            fs::write(&staged, &binary).map_err(|error| io_error("write", &staged, error))?;
            let arguments = format!(
                "{} \"{}\" \"{}\"",
                crate::install::ELEVATED_REPLACE,
                staged.display(),
                exe.display()
            );
            let result = crate::install::elevate(&arguments, "Update");
            let _ = fs::remove_file(&staged);
            result?;
            return Ok(format!(
                "Updated hotspot-share {current} -> {}.",
                release.tag.trim_start_matches('v')
            ));
        }
        return Err(io_error("write", &staged, error));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(&staged, fs::Permissions::from_mode(0o755));
    }
    if let Err(error) = replace(exe, &staged) {
        let _ = fs::remove_file(&staged);
        return Err(io_error("replace", exe, error));
    }
    Ok(format!(
        "Updated hotspot-share {current} -> {}.",
        release.tag.trim_start_matches('v')
    ))
}

// -- uninstall ----------------------------------------------------------------

/// How `uninstall` touches the machine; the real one is [`System`].
pub trait Uninstaller {
    /// Ask a yes/no question.
    fn confirm(&mut self, question: &str) -> Result<bool>;
    /// Stop the hotspot and drop what the OS keeps for it.
    fn forget_hotspot(&mut self) -> Result<()>;
    /// Fail early, before anything is touched, if `exe` cannot be removed.
    fn check_removable(&mut self, exe: &Path) -> Result<()>;
    /// Remove the running executable (and its install folder and PATH entry);
    /// a line saying what happened.
    fn remove_executable(&mut self, exe: &Path) -> Result<String>;
}

pub struct Options {
    /// Do not ask: remove the program (and keep `.env` unless `purge`).
    pub yes: bool,
    /// Also delete `.env` without asking.
    pub purge: bool,
}

pub fn uninstall(
    exe: &Path,
    env_file: Option<&Path>,
    options: &Options,
    system: &mut dyn Uninstaller,
) -> Result<Vec<String>> {
    if managed_by_winget(exe) {
        return Err(Error::Hotspot(format!(
            "hotspot-share was installed with winget: run winget uninstall {WINGET_ID}"
        )));
    }
    system.check_removable(exe)?;
    if !options.yes && !system.confirm(&format!("Remove hotspot-share ({})?", exe.display()))? {
        return Ok(vec!["Nothing removed.".to_owned()]);
    }
    let env_file = env_file.filter(|path| path.is_file());
    let delete_env = match env_file {
        Some(path) => {
            options.purge
                || (!options.yes
                    && system.confirm(&format!(
                        "Also delete {} (hotspot name and password)?",
                        path.display()
                    ))?)
        }
        None => false,
    };

    let mut lines = Vec::new();
    if let Err(error) = system.forget_hotspot() {
        lines.push(format!("warning: could not turn the hotspot off: {error}"));
    }
    match env_file {
        Some(path) if delete_env => {
            fs::remove_file(path).map_err(|error| io_error("delete", path, error))?;
            // The per-user settings folder is hotspot-share's own: drop it once empty.
            if let Some(folder) = path
                .parent()
                .filter(|folder| folder.ends_with("hotspot-share"))
            {
                let _ = fs::remove_dir(folder);
            }
            lines.push(format!("Deleted {}.", path.display()));
        }
        Some(path) => lines.push(format!(
            "Kept {} (hotspot name and password).",
            path.display()
        )),
        None => {}
    }
    lines.push(system.remove_executable(exe)?);
    if cfg!(windows) {
        lines.push(
            "The iPhone driver (Apple Mobile Device Support) stays installed; remove it from Settings > Apps \
             > Installed apps if nothing else needs it."
                .to_owned(),
        );
    }
    Ok(lines)
}

/// The real machine: questions on the terminal, the OS backend, the filesystem.
pub struct System<'a> {
    pub backend: Option<&'a dyn crate::backend::HotspotBackend>,
}

impl Uninstaller for System<'_> {
    fn confirm(&mut self, question: &str) -> Result<bool> {
        use std::io::{BufRead, IsTerminal, Write};
        if !io::stdin().is_terminal() {
            return Err(Error::Hotspot(
                "Not a terminal: pass --yes to uninstall without questions.".to_owned(),
            ));
        }
        print!("{question} [y/N] ");
        let _ = io::stdout().flush();
        let mut answer = String::new();
        io::stdin()
            .lock()
            .read_line(&mut answer)
            .map_err(|error| Error::Hotspot(error.to_string()))?;
        Ok(matches!(
            answer.trim().to_lowercase().as_str(),
            "y" | "yes" | "s" | "sim"
        ))
    }

    fn forget_hotspot(&mut self) -> Result<()> {
        match self.backend {
            Some(backend) => backend.forget(),
            None => Ok(()),
        }
    }

    fn check_removable(&mut self, exe: &Path) -> Result<()> {
        let folder = exe.parent().unwrap_or(exe);
        if cfg!(windows) || crate::install::writable(folder) {
            return Ok(()); // Windows asks for administrator rights when needed
        }
        Err(Error::Hotspot(format!(
            "Cannot remove {}: it was installed for every user. Run it with sudo.",
            exe.display()
        )))
    }

    fn remove_executable(&mut self, exe: &Path) -> Result<String> {
        let Some((scope, layout)) = crate::install::installed_scope(exe) else {
            return remove_running(exe).map_err(|error| io_error("remove", exe, error));
        };
        if crate::install::writable(&layout.dir) {
            remove_install(&layout, scope)?;
        } else {
            #[cfg(windows)]
            crate::install::elevate(
                &format!("{} {}", crate::install::ELEVATED_UNINSTALL, scope.flag()),
                "Uninstall",
            )?;
            #[cfg(not(windows))]
            return Err(io_error(
                "remove",
                exe,
                io::ErrorKind::PermissionDenied.into(),
            ));
        }
        Ok(format!(
            "Removed {}.",
            if layout.owned {
                &layout.dir
            } else {
                &layout.exe
            }
            .display()
        ))
    }
}

/// Remove an installed copy: its folder and `PATH` entry on Windows, the file elsewhere.
pub fn remove_install(layout: &crate::install::Layout, scope: crate::install::Scope) -> Result<()> {
    #[cfg(windows)]
    {
        if layout.owned {
            crate::platforms::windows::path::remove(
                scope == crate::install::Scope::System,
                &layout.dir.to_string_lossy(),
            )?;
            return delete_later(
                &format!("rmdir /s /q \"{}\"", layout.dir.display()),
                &layout.dir,
            )
            .map_err(|error| io_error("remove", &layout.dir, error));
        }
    }
    let _ = scope;
    remove_running(&layout.exe)
        .map(drop)
        .map_err(|error| io_error("remove", &layout.exe, error))
}

/// Windows keeps a running exe locked: a hidden `cmd` runs `command` until
/// `target` is gone (up to a minute), which happens once this process exits.
#[cfg(windows)]
fn delete_later(command: &str, target: &Path) -> io::Result<()> {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    std::process::Command::new("cmd.exe")
        .raw_arg(format!(
            "/d /c for /l %i in (1,1,30) do @(ping -n 3 127.0.0.1 >nul & {command} 2>nul & if not exist \"{}\" exit /b 0)",
            target.display()
        ))
        .creation_flags(CREATE_NO_WINDOW)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .map(drop)
}

/// A portable copy: moved aside, then deleted once this process exits.
#[cfg(windows)]
fn remove_running(exe: &Path) -> io::Result<String> {
    let staged = sibling(exe, ".old");
    let _ = fs::remove_file(&staged);
    fs::rename(exe, &staged)?;
    delete_later(&format!("del /f /q \"{}\"", staged.display()), &staged)?;
    Ok(format!("Removed {}.", exe.display()))
}

#[cfg(not(windows))]
fn remove_running(exe: &Path) -> io::Result<String> {
    fs::remove_file(exe)?;
    Ok(format!("Removed {}.", exe.display()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::http::Response;
    use std::cell::RefCell;
    use std::collections::HashMap;

    const ASSET: &str = "hotspot-share.exe";
    const NEW_BINARY: &[u8] = b"new build";

    fn version(text: &str) -> Version {
        Version::parse(text).unwrap_or_else(|| panic!("{text}"))
    }

    #[test]
    fn versions_sort_like_semver() {
        let ordered = [
            "0.3.0",
            "1.0.0-alpha.1",
            "1.0.0-alpha.2",
            "1.0.0-rc.1",
            "1.0.0-rc.10",
            "1.0.0",
            "1.0.1",
            "1.10.0",
        ];
        for pair in ordered.windows(2) {
            assert!(
                version(pair[0]) < version(pair[1]),
                "{} < {}",
                pair[0],
                pair[1]
            );
        }
        assert_eq!(version("v1.2.3"), version("1.2.3+build.5"));
        for bad in ["1.0", "1.0.0.0", "x.1.0", ""] {
            assert_eq!(Version::parse(bad), None, "{bad}");
        }
    }

    #[test]
    fn winget_installs_are_recognised() {
        let package = r"C:\Users\me\AppData\Local\Microsoft\WinGet\Packages\AlexandreAmaral.HotspotShare_x\hotspot-share.exe";
        assert!(managed_by_winget(Path::new(package)));
        assert!(managed_by_winget(Path::new(
            r"C:\Users\me\AppData\Local\Microsoft\WinGet\Links\hotspot-share.exe"
        )));
        assert!(!managed_by_winget(Path::new(r"C:\Tools\hotspot-share.exe")));
    }

    struct Body(io::Cursor<Vec<u8>>);

    impl Response for Body {
        fn content_length(&self) -> Option<u64> {
            None
        }
        fn read(&mut self, buffer: &mut [u8]) -> std::result::Result<usize, HttpError> {
            Ok(io::Read::read(&mut self.0, buffer).unwrap())
        }
    }

    #[derive(Default)]
    struct FakeGitHub {
        files: HashMap<String, Vec<u8>>,
        requests: RefCell<Vec<String>>,
    }

    impl FakeGitHub {
        /// A latest release `tag` with ASSET (`binary`) and its checksum (`sha`, default: correct).
        fn release(tag: &str, binary: &[u8], sha: Option<&str>) -> Self {
            let url = |name: &str| format!("https://github.com/x/releases/download/{tag}/{name}");
            let json = serde_json::json!({
                "tag_name": tag,
                "assets": [
                    {"name": ASSET, "browser_download_url": url(ASSET)},
                    {"name": format!("{ASSET}.sha256"), "browser_download_url": url(&format!("{ASSET}.sha256"))},
                    {"name": "other", "browser_download_url": url("other")},
                ],
            });
            let checksum = sha.map_or_else(|| hex(&Sha256::digest(binary)), str::to_owned);
            FakeGitHub {
                files: HashMap::from([
                    (LATEST_RELEASE_URL.to_owned(), json.to_string().into_bytes()),
                    (url(ASSET), binary.to_vec()),
                    (
                        url(&format!("{ASSET}.sha256")),
                        format!("{checksum}  {ASSET}\n").into_bytes(),
                    ),
                ]),
                requests: RefCell::default(),
            }
        }
    }

    impl Http for FakeGitHub {
        fn get(&self, url: &str) -> std::result::Result<Box<dyn Response>, HttpError> {
            self.requests.borrow_mut().push(url.to_owned());
            let body = self.files.get(url).ok_or(HttpError::Status(404))?;
            Ok(Box::new(Body(io::Cursor::new(body.clone()))))
        }
    }

    /// A scratch directory holding an "installed" exe, removed on drop.
    struct Install(PathBuf);

    impl Install {
        fn new(tag: &str) -> Self {
            let dir = std::env::temp_dir().join(format!(
                "hotspot-share-selfupdate-{}-{tag}",
                std::process::id()
            ));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(&dir).unwrap();
            fs::write(dir.join(ASSET), b"old build").unwrap();
            Install(dir)
        }
        fn exe(&self) -> PathBuf {
            self.0.join(ASSET)
        }
        fn env(&self) -> PathBuf {
            self.0.join(".env")
        }
        fn files(&self) -> Vec<String> {
            let mut names: Vec<String> = fs::read_dir(&self.0)
                .unwrap()
                .map(|e| e.unwrap().file_name().into_string().unwrap())
                .collect();
            names.sort();
            names
        }
    }

    impl Drop for Install {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn update_replaces_the_executable() {
        let install = Install::new("replace");
        let github = FakeGitHub::release("v1.0.1", NEW_BINARY, None);
        let message = update(&install.exe(), "1.0.0", ASSET, &github).unwrap();
        assert_eq!(message, "Updated hotspot-share 1.0.0 -> 1.0.1.");
        assert_eq!(fs::read(install.exe()).unwrap(), NEW_BINARY);
        remove_leftovers(&install.exe());
        assert_eq!(install.files(), [ASSET]);
    }

    #[test]
    fn release_candidates_update_to_the_final_release() {
        let install = Install::new("rc");
        let github = FakeGitHub::release("v1.0.0", NEW_BINARY, None);
        update(&install.exe(), "1.0.0-rc.1", ASSET, &github).unwrap();
        assert_eq!(fs::read(install.exe()).unwrap(), NEW_BINARY);
    }

    #[test]
    fn older_or_equal_releases_are_never_installed() {
        // Until 1.0.0 ships, GitHub's latest release is the python 0.3.0 build.
        for (tag, running) in [("v0.3.0", "1.0.0-rc.1"), ("v1.0.0", "1.0.0")] {
            let install = Install::new("older");
            let github = FakeGitHub::release(tag, NEW_BINARY, None);
            let message = update(&install.exe(), running, ASSET, &github).unwrap();
            assert_eq!(
                message,
                format!("hotspot-share {running} is up to date (latest release: {tag}).")
            );
            assert_eq!(fs::read(install.exe()).unwrap(), b"old build");
            assert_eq!(*github.requests.borrow(), [LATEST_RELEASE_URL]);
        }
    }

    #[test]
    fn checksum_mismatch_changes_nothing() {
        let install = Install::new("mismatch");
        let github = FakeGitHub::release("v1.0.1", NEW_BINARY, Some(&"0".repeat(64)));
        let message = update(&install.exe(), "1.0.0", ASSET, &github)
            .unwrap_err()
            .to_string();
        assert!(message.contains("SHA-256 mismatch"), "{message}");
        assert_eq!(fs::read(install.exe()).unwrap(), b"old build");
        assert_eq!(install.files(), [ASSET]);
    }

    #[test]
    fn malformed_checksum_is_rejected() {
        let install = Install::new("malformed");
        let github = FakeGitHub::release("v1.0.1", NEW_BINARY, Some("<html>"));
        assert!(
            update(&install.exe(), "1.0.0", ASSET, &github)
                .unwrap_err()
                .to_string()
                .contains("malformed")
        );
    }

    #[test]
    fn missing_asset_is_reported() {
        let install = Install::new("asset");
        let github = FakeGitHub::release("v1.0.1", NEW_BINARY, None);
        let message = update(
            &install.exe(),
            "1.0.0",
            "hotspot-share-linux-x86_64",
            &github,
        )
        .unwrap_err();
        assert_eq!(
            message.to_string(),
            "Release v1.0.1 has no hotspot-share-linux-x86_64.sha256 to download."
        );
    }

    #[test]
    fn offline_update_explains() {
        let install = Install::new("offline");
        let message = update(&install.exe(), "1.0.0", ASSET, &FakeGitHub::default()).unwrap_err();
        assert_eq!(
            message.to_string(),
            "Cannot download the release list: HTTP 404"
        );
    }

    #[test]
    fn rate_limits_are_explained() {
        struct Limited;
        impl Http for Limited {
            fn get(&self, _url: &str) -> std::result::Result<Box<dyn Response>, HttpError> {
                Err(HttpError::Status(403))
            }
        }
        let install = Install::new("limited");
        let message = update(&install.exe(), "1.0.0", ASSET, &Limited)
            .unwrap_err()
            .to_string();
        assert!(message.contains("rate-limiting"), "{message}");
    }

    #[test]
    fn winget_copies_are_left_to_winget() {
        let exe = Path::new(r"C:\Users\me\AppData\Local\Microsoft\WinGet\Links\hotspot-share.exe");
        let github = FakeGitHub::release("v9.0.0", NEW_BINARY, None);
        assert!(
            update(exe, "1.0.0", ASSET, &github)
                .unwrap_err()
                .to_string()
                .contains("winget upgrade")
        );
        assert!(github.requests.borrow().is_empty());
        let mut system = FakeSystem::answering(&[]);
        let options = Options {
            yes: true,
            purge: true,
        };
        assert!(
            uninstall(
                exe,
                Some(&exe.with_file_name(".env")),
                &options,
                &mut system
            )
            .is_err()
        );
        assert!(system.events.is_empty());
    }

    struct FakeSystem {
        answers: Vec<bool>,
        events: Vec<String>,
    }

    impl FakeSystem {
        fn answering(answers: &[bool]) -> Self {
            FakeSystem {
                answers: answers.iter().rev().copied().collect(),
                events: Vec::new(),
            }
        }
    }

    impl Uninstaller for FakeSystem {
        fn confirm(&mut self, question: &str) -> Result<bool> {
            self.events.push(format!(
                "ask {}",
                question.split(' ').take(2).collect::<Vec<_>>().join(" ")
            ));
            Ok(self.answers.pop().expect("an answer"))
        }
        fn forget_hotspot(&mut self) -> Result<()> {
            self.events.push("forget".into());
            Err(Error::Hotspot("NetworkManager is not running".into()))
        }
        fn check_removable(&mut self, _exe: &Path) -> Result<()> {
            Ok(())
        }
        fn remove_executable(&mut self, exe: &Path) -> Result<String> {
            self.events.push("remove".into());
            fs::remove_file(exe).unwrap();
            Ok("Removed.".into())
        }
    }

    fn run_uninstall(
        install: &Install,
        options: Options,
        answers: &[bool],
    ) -> (Vec<String>, Vec<String>) {
        fs::write(install.env(), "HOTSPOT_PASSWORD=secret").unwrap();
        let mut system = FakeSystem::answering(answers);
        let lines = uninstall(&install.exe(), Some(&install.env()), &options, &mut system).unwrap();
        (lines, system.events)
    }

    #[test]
    fn uninstall_asks_and_keeps_env_by_default() {
        let install = Install::new("keep");
        let (lines, events) = run_uninstall(
            &install,
            Options {
                yes: false,
                purge: false,
            },
            &[true, false],
        );
        assert_eq!(
            events,
            [
                "ask Remove hotspot-share",
                "ask Also delete",
                "forget",
                "remove"
            ]
        );
        assert_eq!(install.files(), [".env"]);
        assert_eq!(
            lines[0],
            "warning: could not turn the hotspot off: NetworkManager is not running"
        );
        assert!(lines[1].starts_with("Kept"));
    }

    #[test]
    fn uninstall_deletes_env_when_told_to() {
        let install = Install::new("delete");
        run_uninstall(
            &install,
            Options {
                yes: false,
                purge: false,
            },
            &[true, true],
        );
        assert!(install.files().is_empty());
        let install = Install::new("purge");
        let (_, events) = run_uninstall(
            &install,
            Options {
                yes: true,
                purge: true,
            },
            &[],
        );
        assert_eq!(events, ["forget", "remove"]);
        assert!(install.files().is_empty());
    }

    #[test]
    fn uninstall_yes_keeps_env_without_asking() {
        let install = Install::new("yes");
        let (_, events) = run_uninstall(
            &install,
            Options {
                yes: true,
                purge: false,
            },
            &[],
        );
        assert_eq!(events, ["forget", "remove"]);
        assert_eq!(install.files(), [".env"]);
    }

    #[test]
    fn uninstall_can_be_cancelled() {
        let install = Install::new("cancel");
        let (lines, events) = run_uninstall(
            &install,
            Options {
                yes: false,
                purge: false,
            },
            &[false],
        );
        assert_eq!(lines, ["Nothing removed."]);
        assert_eq!(events, ["ask Remove hotspot-share"]);
        assert_eq!(install.files(), [".env", ASSET]);
    }
}

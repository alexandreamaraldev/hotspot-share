//! `install`: copy this executable into a real install folder and set it up.
//!
//! For every user by default (`C:\Program Files\hotspot-share`, on the system
//! `PATH`; `/usr/local/bin`), or just for this user with `--user`
//! (`%LOCALAPPDATA%\Programs\hotspot-share`, on the user's `PATH`;
//! `~/.local/bin`). Settings always go to the user's own folder (see
//! [`crate::config::user_env_file`]), never next to a shared executable.
//!
//! On Windows only the copy and the `PATH` change run elevated, in a second
//! copy of this program started through UAC; everything that belongs to the
//! user (questions, the settings file) stays in this process, because UAC may
//! elevate to a different account.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use crate::config::{self, HotspotSettings};
use crate::error::{Error, Result};

pub const EXE_NAME: &str = if cfg!(windows) {
    "hotspot-share.exe"
} else {
    "hotspot-share"
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scope {
    System,
    User,
}

impl Scope {
    pub fn flag(self) -> &'static str {
        match self {
            Scope::System => "system",
            Scope::User => "user",
        }
    }

    fn from_flag(flag: &str) -> Option<Self> {
        match flag {
            "system" => Some(Scope::System),
            "user" => Some(Scope::User),
            _ => None,
        }
    }
}

/// Where an install puts the executable.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Layout {
    pub dir: PathBuf,
    pub exe: PathBuf,
    /// The folder is hotspot-share's own (Windows): it goes on `PATH` and is
    /// deleted by `uninstall`. Linux installs into a shared `bin` folder.
    pub owned: bool,
}

impl Layout {
    fn new(dir: PathBuf, owned: bool) -> Self {
        Layout {
            exe: dir.join(EXE_NAME),
            dir,
            owned,
        }
    }
}

pub fn layout(scope: Scope) -> Option<Layout> {
    #[cfg(windows)]
    {
        let base = match scope {
            Scope::System => PathBuf::from(std::env::var_os("ProgramFiles")?),
            Scope::User => PathBuf::from(std::env::var_os("LOCALAPPDATA")?).join("Programs"),
        };
        Some(Layout::new(base.join("hotspot-share"), true))
    }
    #[cfg(not(windows))]
    {
        let dir = match scope {
            Scope::System => PathBuf::from("/usr/local/bin"),
            Scope::User => crate::platforms::sudo_user_home()
                .or_else(|| std::env::var_os("HOME").map(PathBuf::from))?
                .join(".local/bin"),
        };
        Some(Layout::new(dir, false))
    }
}

fn same_path(left: &Path, right: &Path) -> bool {
    let normal = |path: &Path| {
        let path = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
        let text = path.to_string_lossy().into_owned();
        if cfg!(windows) {
            text.to_lowercase()
        } else {
            text
        }
    };
    normal(left) == normal(right)
}

/// The install `exe` belongs to, if it is not a portable copy.
pub fn installed_scope(exe: &Path) -> Option<(Scope, Layout)> {
    [Scope::System, Scope::User].into_iter().find_map(|scope| {
        layout(scope)
            .filter(|layout| same_path(&layout.exe, exe))
            .map(|layout| (scope, layout))
    })
}

/// Can this process create files in `dir` (creating it if needed)?
pub fn writable(dir: &Path) -> bool {
    if fs::create_dir_all(dir).is_err() {
        return false;
    }
    let probe = dir.join(format!(".hotspot-share-{}.tmp", std::process::id()));
    let created = fs::write(&probe, b"").is_ok();
    let _ = fs::remove_file(&probe);
    created
}

/// Copy `source` over `target`, even while `target` is running.
pub fn put_file(source: &Path, target: &Path) -> io::Result<()> {
    let mut staged = target.as_os_str().to_owned();
    staged.push(".new");
    let staged = PathBuf::from(staged);
    fs::copy(source, &staged)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&staged, fs::Permissions::from_mode(0o755))?;
    }
    crate::selfupdate::replace(target, &staged).inspect_err(|_| {
        let _ = fs::remove_file(&staged);
    })
}

/// The part of an install that may need administrator rights.
fn place_here(source: &Path, layout: &Layout, scope: Scope) -> Result<()> {
    let failed = |error: io::Error| crate::selfupdate::io_error("install to", &layout.dir, error);
    fs::create_dir_all(&layout.dir).map_err(failed)?;
    put_file(source, &layout.exe).map_err(failed)?;
    #[cfg(windows)]
    if layout.owned {
        crate::platforms::windows::path::add(
            scope == Scope::System,
            &layout.dir.to_string_lossy(),
        )?;
    }
    let _ = scope;
    Ok(())
}

/// What `install` needs from the machine; the real one is [`System`].
pub trait Machine {
    /// Put `source` at `layout.exe` (and on `PATH`), elevating if needed.
    fn place(&mut self, source: &Path, layout: &Layout, scope: Scope) -> Result<()>;
    /// Ask for a value; `None` when there is no terminal to ask on.
    fn ask(&mut self, question: &str, hidden: bool) -> Result<Option<String>>;
    fn say(&mut self, line: &str);
    fn on_path(&self, dir: &Path) -> bool;
    /// Something in `PATH` that hides the install from some shells.
    fn path_problem(&self, scope: Scope) -> Option<String>;
    /// Save the settings file, owned by the user (not root under sudo).
    fn save_settings(&mut self, path: &Path, contents: &str) -> Result<()>;
}

const ATTEMPTS: usize = 3;

/// Ask for the hotspot name and password until they are valid.
fn ask_credentials(machine: &mut dyn Machine) -> Result<Option<(String, String)>> {
    for _ in 0..ATTEMPTS {
        let Some(ssid) = machine.ask("Hotspot name (SSID): ", false)? else {
            return Ok(None);
        };
        let Some(password) = machine.ask("Password (8-63 characters): ", true)? else {
            return Ok(None);
        };
        let Some(repeated) = machine.ask("Repeat the password: ", true)? else {
            return Ok(None);
        };
        if repeated != password {
            machine.say("The passwords do not match.");
            continue;
        }
        let (ssid, password) = (
            ssid.trim().to_owned(),
            password.trim_end_matches(['\r', '\n']).to_owned(),
        );
        let settings = HotspotSettings {
            ssid: Some(ssid.clone()),
            password: Some(password.clone()),
            ..Default::default()
        };
        let control = ssid.chars().chain(password.chars()).any(char::is_control);
        match config::validate_credentials(&settings) {
            Ok(()) if ssid.is_empty() => machine.say("The hotspot name cannot be empty."),
            Ok(()) if control => machine.say("Use printable characters only."),
            Ok(()) => return Ok(Some((ssid, password))),
            Err(error) => machine.say(&error.to_string()),
        }
    }
    Err(Error::Config(
        "No valid hotspot name and password; run hotspot-share install again.".to_owned(),
    ))
}

/// Set up the settings file at `settings`: keep it, copy a portable `.env`, or ask.
fn configure(
    settings: &Path,
    portable: Option<&Path>,
    machine: &mut dyn Machine,
) -> Result<String> {
    if settings.is_file() {
        return Ok(format!("Settings: {} (kept).", settings.display()));
    }
    if let Some(portable) = portable.filter(|path| path.is_file()) {
        let contents = fs::read_to_string(portable).map_err(|error| {
            Error::Config(format!("cannot read {}: {error}", portable.display()))
        })?;
        machine.save_settings(settings, &contents)?;
        return Ok(format!(
            "Settings: copied {} to {}.",
            portable.display(),
            settings.display()
        ));
    }
    match ask_credentials(machine)? {
        Some((ssid, password)) => {
            let contents =
                config::format_env(&[("HOTSPOT_SSID", &ssid), ("HOTSPOT_PASSWORD", &password)]);
            machine.save_settings(settings, &contents)?;
            Ok(format!("Settings: saved to {}.", settings.display()))
        }
        None => Ok(format!(
            "Settings: put HOTSPOT_SSID and HOTSPOT_PASSWORD in {} (see .env.example).",
            settings.display()
        )),
    }
}

pub fn install(
    source: &Path,
    scope: Scope,
    layout: &Layout,
    settings: &Path,
    portable: Option<&Path>,
    machine: &mut dyn Machine,
) -> Result<Vec<String>> {
    if crate::selfupdate::managed_by_winget(source) {
        return Err(Error::Hotspot(
            "hotspot-share is already installed with winget.".to_owned(),
        ));
    }
    let mut lines = Vec::new();
    let reinstall = same_path(source, &layout.exe);
    if reinstall {
        lines.push(format!(
            "hotspot-share is already installed at {}.",
            layout.exe.display()
        ));
    } else {
        machine.place(source, layout, scope)?;
        lines.push(format!(
            "Installed hotspot-share {} to {}.",
            env!("CARGO_PKG_VERSION"),
            layout.exe.display()
        ));
    }
    lines.push(configure(settings, portable, machine)?);
    if layout.owned {
        if !reinstall {
            lines.push("Open a new terminal to run hotspot-share from anywhere.".to_owned());
        }
        if let Some(warning) = machine.path_problem(scope) {
            lines.push(warning);
        }
    } else if !machine.on_path(&layout.dir) {
        lines.push(format!(
            "{} is not on your PATH: add export PATH=\"{}:$PATH\" to ~/.profile.",
            layout.dir.display(),
            layout.dir.display()
        ));
    }
    if !reinstall {
        lines.push(format!("You can delete {} now.", source.display()));
    }
    Ok(lines)
}

// -- the real machine ---------------------------------------------------------

pub struct System;

impl Machine for System {
    fn place(&mut self, source: &Path, layout: &Layout, scope: Scope) -> Result<()> {
        if writable(&layout.dir) {
            return place_here(source, layout, scope);
        }
        #[cfg(windows)]
        {
            let arguments = format!(
                "{ELEVATED_INSTALL} {} \"{}\"",
                scope.flag(),
                source.display()
            );
            elevate(&arguments, "Installation")?;
            if layout.exe.is_file() {
                return Ok(());
            }
            Err(Error::Hotspot(format!(
                "Installation failed: {} was not created.",
                layout.exe.display()
            )))
        }
        #[cfg(not(windows))]
        Err(Error::Hotspot(format!(
            "Cannot write to {}: installing for every user needs root. Run it with sudo, or use install --user.",
            layout.dir.display()
        )))
    }

    fn ask(&mut self, question: &str, hidden: bool) -> Result<Option<String>> {
        terminal::ask(question, hidden)
            .map_err(|error| Error::Hotspot(format!("Cannot read the answer: {error}")))
    }

    fn say(&mut self, line: &str) {
        println!("{line}");
    }

    fn on_path(&self, dir: &Path) -> bool {
        std::env::var_os("PATH")
            .is_some_and(|path| std::env::split_paths(&path).any(|entry| same_path(&entry, dir)))
    }

    fn path_problem(&self, scope: Scope) -> Option<String> {
        #[cfg(windows)]
        {
            use crate::platforms::windows::path;
            let current = path::value(scope == Scope::System).ok()?;
            let entry = path::stray_quote(&current)?;
            Some(format!(
                "warning: the {} PATH has a stray quote in {entry}, so cmd.exe ignores every folder after it \
                 (PowerShell does not). Remove the quote in Settings > System > About > Advanced system settings \
                 > Environment Variables.",
                if scope == Scope::System {
                    "system"
                } else {
                    "user"
                }
            ))
        }
        #[cfg(not(windows))]
        {
            let _ = scope;
            None
        }
    }

    fn save_settings(&mut self, path: &Path, contents: &str) -> Result<()> {
        let failed =
            |error: io::Error| Error::Config(format!("cannot write {}: {error}", path.display()));
        config::write_private(path, contents).map_err(failed)?;
        #[cfg(target_os = "linux")]
        if let Some((uid, gid, _)) = crate::platforms::sudo_user() {
            use std::os::unix::fs::chown;
            for created in [path.parent().unwrap_or(path), path] {
                chown(created, Some(uid), Some(gid)).map_err(failed)?;
            }
        }
        Ok(())
    }
}

// -- elevation (Windows) --------------------------------------------------------

/// Hidden arguments of the elevated copy started by [`elevate`].
pub const ELEVATED_INSTALL: &str = "--elevated-install";
pub const ELEVATED_REPLACE: &str = "--elevated-replace";
pub const ELEVATED_UNINSTALL: &str = "--elevated-uninstall";

/// Run this program again as administrator with `arguments`, and wait for it.
#[cfg(windows)]
pub fn elevate(arguments: &str, what: &str) -> Result<()> {
    let exe = std::env::current_exe()
        .map_err(|error| Error::Hotspot(format!("{what} failed: {error}")))?;
    match crate::platforms::windows::native::run_elevated(&exe.to_string_lossy(), arguments)? {
        0 => Ok(()),
        1223 => Err(Error::Hotspot(format!(
            "{what} cancelled: administrator permission was declined."
        ))),
        code => Err(Error::Hotspot(format!(
            "{what} failed in the administrator step (exit code {code})."
        ))),
    }
}

/// The elevated step, when this process was started for one; `None` otherwise.
pub fn elevated_main(arguments: &[String]) -> Option<std::process::ExitCode> {
    let [_, step, rest @ ..] = arguments else {
        return None;
    };
    let result = match (step.as_str(), rest) {
        (ELEVATED_INSTALL, [scope, source]) => Scope::from_flag(scope)
            .and_then(|scope| Some((scope, layout(scope)?)))
            .ok_or_else(|| Error::Hotspot("bad scope".to_owned()))
            .and_then(|(scope, layout)| place_here(Path::new(source), &layout, scope)),
        (ELEVATED_REPLACE, [source, target]) => put_file(Path::new(source), Path::new(target))
            .map_err(|error| crate::selfupdate::io_error("replace", Path::new(target), error)),
        (ELEVATED_UNINSTALL, [scope]) => Scope::from_flag(scope)
            .and_then(|scope| Some((scope, layout(scope)?)))
            .ok_or_else(|| Error::Hotspot("bad scope".to_owned()))
            .and_then(|(scope, layout)| crate::selfupdate::remove_install(&layout, scope)),
        (ELEVATED_INSTALL | ELEVATED_REPLACE | ELEVATED_UNINSTALL, _) => {
            Err(Error::Hotspot("bad arguments".to_owned()))
        }
        _ => return None,
    };
    Some(match result {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("error: {error}");
            std::process::ExitCode::from(1)
        }
    })
}

// -- terminal questions ---------------------------------------------------------

mod terminal {
    use std::io::{self, BufRead, IsTerminal, Write};

    /// Read one line; `None` when stdin is not a terminal.
    pub fn ask(question: &str, hidden: bool) -> io::Result<Option<String>> {
        if !io::stdin().is_terminal() {
            return Ok(None);
        }
        print!("{question}");
        io::stdout().flush()?;
        let _echo = if hidden { EchoOff::new() } else { None };
        let mut answer = String::new();
        io::stdin().lock().read_line(&mut answer)?;
        if hidden {
            println!();
        }
        Ok(Some(answer.trim_end_matches(['\r', '\n']).to_owned()))
    }

    /// Turns terminal echo off until dropped.
    #[cfg(windows)]
    struct EchoOff(
        ::windows::Win32::Foundation::HANDLE,
        ::windows::Win32::System::Console::CONSOLE_MODE,
    );

    #[cfg(windows)]
    impl EchoOff {
        fn new() -> Option<Self> {
            use ::windows::Win32::System::Console::{
                CONSOLE_MODE, ENABLE_ECHO_INPUT, GetConsoleMode, GetStdHandle, STD_INPUT_HANDLE,
                SetConsoleMode,
            };
            // SAFETY: console calls on our own stdin handle.
            unsafe {
                let handle = GetStdHandle(STD_INPUT_HANDLE).ok()?;
                let mut mode = CONSOLE_MODE::default();
                GetConsoleMode(handle, &mut mode).ok()?;
                SetConsoleMode(handle, mode & !ENABLE_ECHO_INPUT).ok()?;
                Some(EchoOff(handle, mode))
            }
        }
    }

    #[cfg(windows)]
    impl Drop for EchoOff {
        fn drop(&mut self) {
            // SAFETY: restores the mode read in `new`.
            let _ = unsafe { ::windows::Win32::System::Console::SetConsoleMode(self.0, self.1) };
        }
    }

    #[cfg(target_os = "linux")]
    struct EchoOff(libc::termios);

    #[cfg(target_os = "linux")]
    impl EchoOff {
        fn new() -> Option<Self> {
            // SAFETY: termios calls on stdin with a valid struct.
            unsafe {
                let mut saved: libc::termios = std::mem::zeroed();
                if libc::tcgetattr(libc::STDIN_FILENO, &mut saved) != 0 {
                    return None;
                }
                let mut quiet = saved;
                quiet.c_lflag &= !libc::ECHO;
                (libc::tcsetattr(libc::STDIN_FILENO, libc::TCSANOW, &quiet) == 0)
                    .then_some(EchoOff(saved))
            }
        }
    }

    #[cfg(target_os = "linux")]
    impl Drop for EchoOff {
        fn drop(&mut self) {
            // SAFETY: restores the attributes read in `new`.
            unsafe { libc::tcsetattr(libc::STDIN_FILENO, libc::TCSANOW, &self.0) };
        }
    }

    #[cfg(not(any(windows, target_os = "linux")))]
    struct EchoOff;

    #[cfg(not(any(windows, target_os = "linux")))]
    impl EchoOff {
        fn new() -> Option<Self> {
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::VecDeque;

    struct Scratch(PathBuf);

    impl Scratch {
        fn new(tag: &str) -> Self {
            let dir = std::env::temp_dir().join(format!(
                "hotspot-share-install-{}-{tag}",
                std::process::id()
            ));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(dir.join("downloads")).unwrap();
            fs::write(
                dir.join("downloads").join("hotspot-share-download"),
                b"binary",
            )
            .unwrap();
            Scratch(dir)
        }
        fn source(&self) -> PathBuf {
            self.0.join("downloads").join("hotspot-share-download")
        }
        fn layout(&self, owned: bool) -> Layout {
            Layout::new(self.0.join("bin"), owned)
        }
        fn settings(&self) -> PathBuf {
            self.0.join("config").join("hotspot-share").join(".env")
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[derive(Default)]
    struct FakeMachine {
        answers: VecDeque<Option<&'static str>>,
        said: Vec<String>,
        placed: Vec<Scope>,
        on_path: bool,
        path_problem: Option<String>,
    }

    impl Machine for FakeMachine {
        fn place(&mut self, source: &Path, layout: &Layout, scope: Scope) -> Result<()> {
            self.placed.push(scope);
            fs::create_dir_all(&layout.dir).unwrap();
            put_file(source, &layout.exe).unwrap();
            Ok(())
        }
        fn ask(&mut self, question: &str, hidden: bool) -> Result<Option<String>> {
            assert_eq!(
                hidden,
                question.starts_with("Password") || question.starts_with("Repeat")
            );
            Ok(self
                .answers
                .pop_front()
                .expect("an answer")
                .map(str::to_owned))
        }
        fn say(&mut self, line: &str) {
            self.said.push(line.to_owned());
        }
        fn on_path(&self, _dir: &Path) -> bool {
            self.on_path
        }
        fn path_problem(&self, _scope: Scope) -> Option<String> {
            self.path_problem.clone()
        }
        fn save_settings(&mut self, path: &Path, contents: &str) -> Result<()> {
            config::write_private(path, contents).unwrap();
            Ok(())
        }
    }

    fn read_settings(path: &Path) -> std::collections::HashMap<String, String> {
        let mut values = std::collections::HashMap::new();
        config::load_env(path, &mut values).unwrap();
        values
    }

    #[test]
    fn installs_and_asks_for_the_settings() {
        let scratch = Scratch::new("asks");
        let mut machine = FakeMachine {
            answers: VecDeque::from([
                Some("My Hotspot"),
                Some("p@ss \"word\""),
                Some("p@ss \"word\""),
            ]),
            ..Default::default()
        };
        let layout = scratch.layout(true);
        let lines = install(
            &scratch.source(),
            Scope::System,
            &layout,
            &scratch.settings(),
            None,
            &mut machine,
        )
        .unwrap();
        assert_eq!(fs::read(&layout.exe).unwrap(), b"binary");
        assert_eq!(machine.placed, [Scope::System]);
        let values = read_settings(&scratch.settings());
        assert_eq!(
            (
                values["HOTSPOT_SSID"].as_str(),
                values["HOTSPOT_PASSWORD"].as_str()
            ),
            ("My Hotspot", "p@ss \"word\"")
        );
        assert!(lines[0].starts_with("Installed hotspot-share"));
        assert!(
            lines
                .iter()
                .any(|line| line.starts_with("Open a new terminal"))
        );
        assert!(lines.last().unwrap().starts_with("You can delete"));
    }

    #[test]
    fn path_problems_are_reported() {
        let scratch = Scratch::new("pathproblem");
        config::write_private(&scratch.settings(), "").unwrap();
        let mut machine = FakeMachine {
            path_problem: Some("warning: stray quote".into()),
            ..Default::default()
        };
        let lines = install(
            &scratch.source(),
            Scope::System,
            &scratch.layout(true),
            &scratch.settings(),
            None,
            &mut machine,
        )
        .unwrap();
        assert!(
            lines.contains(&"warning: stray quote".to_owned()),
            "{lines:?}"
        );
    }

    #[test]
    fn invalid_answers_are_asked_again() {
        let scratch = Scratch::new("again");
        let answers = [
            Some("Home"),
            Some("short"),
            Some("short"),
            Some(""),
            Some("longenough"),
            Some("longenough"),
            Some("Home"),
            Some("longenough"),
            Some("longenough"),
        ];
        let mut machine = FakeMachine {
            answers: VecDeque::from(answers),
            ..Default::default()
        };
        install(
            &scratch.source(),
            Scope::User,
            &scratch.layout(true),
            &scratch.settings(),
            None,
            &mut machine,
        )
        .unwrap();
        assert_eq!(machine.said.len(), 2, "{:?}", machine.said);
        assert!(
            machine.said[0].contains("between 8 and 63"),
            "{:?}",
            machine.said
        );
        assert_eq!(machine.said[1], "The hotspot name cannot be empty.");
        assert_eq!(read_settings(&scratch.settings())["HOTSPOT_SSID"], "Home");
    }

    #[test]
    fn the_password_must_be_typed_the_same_twice() {
        let scratch = Scratch::new("twice");
        let answers = [
            Some("Home"),
            Some("password1"),
            Some("password2"),
            Some("Home"),
            Some("password1"),
            Some("password1"),
        ];
        let mut machine = FakeMachine {
            answers: VecDeque::from(answers),
            ..Default::default()
        };
        install(
            &scratch.source(),
            Scope::User,
            &scratch.layout(true),
            &scratch.settings(),
            None,
            &mut machine,
        )
        .unwrap();
        assert_eq!(machine.said, ["The passwords do not match."]);
        assert_eq!(
            read_settings(&scratch.settings())["HOTSPOT_PASSWORD"],
            "password1"
        );
    }

    #[test]
    fn gives_up_after_three_bad_answers() {
        let scratch = Scratch::new("giveup");
        let mut machine = FakeMachine {
            answers: VecDeque::from([Some("x"), Some("short"), Some("short")].repeat(3)),
            ..Default::default()
        };
        let error = install(
            &scratch.source(),
            Scope::User,
            &scratch.layout(true),
            &scratch.settings(),
            None,
            &mut machine,
        );
        assert!(
            error
                .unwrap_err()
                .to_string()
                .contains("run hotspot-share install again")
        );
        assert!(!scratch.settings().exists());
    }

    #[test]
    fn existing_settings_are_kept() {
        let scratch = Scratch::new("kept");
        config::write_private(&scratch.settings(), "HOTSPOT_SSID=old\n").unwrap();
        let portable = scratch.0.join("downloads").join(".env");
        fs::write(&portable, "HOTSPOT_SSID=portable\n").unwrap();
        let mut machine = FakeMachine::default();
        let lines = install(
            &scratch.source(),
            Scope::User,
            &scratch.layout(true),
            &scratch.settings(),
            Some(&portable),
            &mut machine,
        )
        .unwrap();
        assert!(lines[1].ends_with("(kept)."), "{lines:?}");
        assert_eq!(read_settings(&scratch.settings())["HOTSPOT_SSID"], "old");
    }

    #[test]
    fn a_portable_env_is_copied() {
        let scratch = Scratch::new("portable");
        let portable = scratch.0.join("downloads").join(".env");
        fs::write(
            &portable,
            "HOTSPOT_SSID=portable\nHOTSPOT_PASSWORD=password1\n",
        )
        .unwrap();
        let mut machine = FakeMachine::default();
        install(
            &scratch.source(),
            Scope::User,
            &scratch.layout(true),
            &scratch.settings(),
            Some(&portable),
            &mut machine,
        )
        .unwrap();
        assert_eq!(
            read_settings(&scratch.settings())["HOTSPOT_PASSWORD"],
            "password1"
        );
    }

    #[test]
    fn without_a_terminal_it_says_where_settings_go() {
        let scratch = Scratch::new("noterm");
        let mut machine = FakeMachine {
            answers: VecDeque::from([None]),
            ..Default::default()
        };
        let lines = install(
            &scratch.source(),
            Scope::User,
            &scratch.layout(true),
            &scratch.settings(),
            None,
            &mut machine,
        )
        .unwrap();
        assert!(
            lines[1].starts_with("Settings: put HOTSPOT_SSID and HOTSPOT_PASSWORD in"),
            "{lines:?}"
        );
        assert!(!scratch.settings().exists());
    }

    #[test]
    fn shared_bin_folder_missing_from_path_is_explained() {
        let scratch = Scratch::new("path");
        config::write_private(&scratch.settings(), "").unwrap();
        let mut machine = FakeMachine::default();
        let lines = install(
            &scratch.source(),
            Scope::User,
            &scratch.layout(false),
            &scratch.settings(),
            None,
            &mut machine,
        )
        .unwrap();
        assert!(
            lines
                .iter()
                .any(|line| line.contains("is not on your PATH")),
            "{lines:?}"
        );
        machine.on_path = true;
        let lines = install(
            &scratch.source(),
            Scope::User,
            &scratch.layout(false),
            &scratch.settings(),
            None,
            &mut machine,
        )
        .unwrap();
        assert!(!lines.iter().any(|line| line.contains("PATH")), "{lines:?}");
    }

    #[test]
    fn running_the_installed_copy_does_not_copy_it_over_itself() {
        let scratch = Scratch::new("self");
        let layout = scratch.layout(true);
        fs::create_dir_all(&layout.dir).unwrap();
        fs::write(&layout.exe, b"installed").unwrap();
        config::write_private(&scratch.settings(), "").unwrap();
        let mut machine = FakeMachine::default();
        let lines = install(
            &layout.exe,
            Scope::System,
            &layout,
            &scratch.settings(),
            None,
            &mut machine,
        )
        .unwrap();
        assert!(machine.placed.is_empty());
        assert!(lines[0].starts_with("hotspot-share is already installed at"));
        assert_eq!(lines.len(), 2, "{lines:?}");
    }

    #[test]
    fn reinstalling_replaces_the_previous_copy() {
        let scratch = Scratch::new("replace");
        let layout = scratch.layout(true);
        fs::create_dir_all(&layout.dir).unwrap();
        fs::write(&layout.exe, b"previous").unwrap();
        put_file(&scratch.source(), &layout.exe).unwrap();
        assert_eq!(fs::read(&layout.exe).unwrap(), b"binary");
    }

    #[test]
    fn scopes_round_trip_through_their_flags() {
        for scope in [Scope::System, Scope::User] {
            assert_eq!(Scope::from_flag(scope.flag()), Some(scope));
        }
        assert_eq!(Scope::from_flag("everyone"), None);
    }

    #[test]
    fn elevated_steps_are_only_taken_for_their_arguments() {
        let args = |list: &[&str]| list.iter().map(|arg| arg.to_string()).collect::<Vec<_>>();
        assert!(elevated_main(&args(&["hotspot-share", "list"])).is_none());
        assert!(elevated_main(&args(&["hotspot-share"])).is_none());
        assert!(
            elevated_main(&args(&["hotspot-share", ELEVATED_INSTALL, "everyone", "x"])).is_some()
        );
    }
}

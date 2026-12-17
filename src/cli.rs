//! Command-line parsing and error handling.

use std::collections::HashMap;
use std::process::ExitCode;

use clap::error::{ContextKind, ContextValue, ErrorKind};
use clap::{CommandFactory, Parser, ValueEnum};

use crate::backend::{HotspotBackend, get_backend};
use crate::config::{self, Overrides};
use crate::error::{Error, Result};
use crate::suggest;
use crate::{install, selfupdate};
use std::ffi::OsString;
use std::io::{self, IsTerminal, Write};

use crate::models::{DriverStatus, HotspotStatus, Source, Transmitter};

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum Command {
    List,
    Start,
    Stop,
    Status,
    Driver,
    /// Copy this program to a real install folder and put it on PATH
    Install,
    /// Replace this program with the latest release from GitHub
    Update,
    /// Turn the hotspot off and remove this program
    Uninstall,
    /// Print help
    Help,
    /// Print version
    Version,
}

#[derive(Debug, Parser)]
#[command(
    name = "hotspot-share",
    version,
    about = "Share an internet connection through a Wi-Fi hotspot."
)]
pub struct Cli {
    /// Operation to perform
    #[arg(value_enum, default_value_t = Command::Status)]
    pub command: Command,

    /// Transmitter: Wi-Fi adapter that broadcasts the hotspot (overrides HOTSPOT_INTERFACE)
    #[arg(short, long, value_name = "NAME")]
    pub interface: Option<String>,

    /// Receiver: connection whose internet is shared (overrides HOTSPOT_SOURCE)
    #[arg(short, long, value_name = "NAME")]
    pub source: Option<String>,

    /// With 'driver': download Apple's iPhone USB driver from Apple and install it (Windows; Android needs no driver)
    #[arg(long)]
    pub install: bool,

    /// With 'driver --install': reinstall even if already installed
    #[arg(long, requires = "install")]
    pub force: bool,

    /// With 'install': just for this user, without administrator rights
    #[arg(long)]
    pub user: bool,

    /// With 'uninstall': do not ask (keeps .env unless --purge)
    #[arg(short, long)]
    pub yes: bool,

    /// With 'uninstall': also delete .env (hotspot name and password)
    #[arg(long)]
    pub purge: bool,
}

impl Cli {
    /// Checks clap cannot express: `--install`/`--force` only make sense with `driver`.
    pub fn validate(&self) -> std::result::Result<(), clap::Error> {
        if self.command != Command::Driver && (self.install || self.force) {
            return Err(Cli::command().error(
                ErrorKind::ArgumentConflict,
                "--install and --force only apply to the 'driver' command",
            ));
        }
        if self.command != Command::Install && self.user {
            return Err(Cli::command().error(
                ErrorKind::ArgumentConflict,
                "--user only applies to the 'install' command",
            ));
        }
        if self.command != Command::Uninstall && (self.yes || self.purge) {
            return Err(Cli::command().error(
                ErrorKind::ArgumentConflict,
                "--yes and --purge only apply to the 'uninstall' command",
            ));
        }
        Ok(())
    }

    pub fn overrides(&self) -> Overrides {
        Overrides {
            interface: self.interface.clone(),
            source: self.source.clone(),
        }
    }
}

/// The closest valid word to the one clap rejected, and the arguments with it in place.
fn suggestion(error: &clap::Error, args: &[OsString]) -> Option<(String, Vec<OsString>)> {
    let (context, candidates): (_, Vec<String>) = match error.kind() {
        ErrorKind::InvalidValue => (
            ContextKind::InvalidValue,
            Command::value_variants()
                .iter()
                .filter_map(|command| Some(command.to_possible_value()?.get_name().to_owned()))
                .collect(),
        ),
        ErrorKind::UnknownArgument => {
            let mut cli = Cli::command();
            cli.build();
            let options = cli.get_arguments().filter_map(|arg| arg.get_long());
            (
                ContextKind::InvalidArg,
                options.map(|long| format!("--{long}")).collect(),
            )
        }
        _ => return None,
    };
    let Some(ContextValue::String(wrong)) = error.get(context) else {
        return None;
    };
    let candidates: Vec<&str> = candidates.iter().map(String::as_str).collect();
    let word = suggest::closest(wrong, &candidates)?;

    // The same text may also be a valid value (`--source lst lst`): replace the
    // occurrence that makes this error go away.
    (1..args.len()).find_map(|index| {
        let rest = args[index].to_str()?.strip_prefix(wrong.as_str())?;
        if !rest.is_empty() && !rest.starts_with('=') {
            return None;
        }
        let mut fixed = args.to_vec();
        fixed[index] = format!("{word}{rest}").into();
        let solved = match Cli::try_parse_from(&fixed) {
            Ok(_) => true,
            Err(next) => next.kind() != error.kind() || next.get(context) != error.get(context),
        };
        solved.then(|| (word.to_owned(), fixed))
    })
}

/// Shows the suggestion as clap's own "tip:" line.
fn with_tip(mut error: clap::Error, word: String) -> clap::Error {
    let tip = if error.kind() == ErrorKind::InvalidValue {
        ContextKind::SuggestedValue
    } else {
        ContextKind::SuggestedArg
    };
    error.insert(tip, ContextValue::String(word));
    error
}

/// Parses the arguments. A mistyped word is asked about in a terminal and is a
/// tip in the error message everywhere else.
fn parse_cli() -> Cli {
    let mut args: Vec<OsString> = std::env::args_os().collect();
    loop {
        let error = match Cli::try_parse_from(&args) {
            Ok(cli) => return cli,
            Err(error) => error,
        };
        let Some((word, fixed)) = suggestion(&error, &args) else {
            error.exit();
        };
        if !io::stdin().is_terminal() {
            with_tip(error, word).exit();
        }
        eprint!("Did you mean '{word}'? [y/N] ");
        let _ = io::stderr().flush();
        let mut answer = String::new();
        if io::stdin().read_line(&mut answer).is_err()
            || !matches!(answer.trim().to_ascii_lowercase().as_str(), "y" | "yes")
        {
            error.exit();
        }
        args = fixed;
    }
}

pub fn format_transmitters(transmitters: &[Transmitter]) -> Vec<String> {
    let mut lines =
        vec!["Transmitters (Wi-Fi adapters, HOTSPOT_INTERFACE / --interface):".to_owned()];
    if transmitters.is_empty() {
        lines.push("  none found".to_owned());
    }
    for (index, transmitter) in transmitters.iter().enumerate() {
        let marker = if index == 0 { "*" } else { " " };
        let description = if transmitter.description.is_empty() {
            String::new()
        } else {
            format!("  {}", transmitter.description)
        };
        lines.push(format!(
            " {marker} {}{description}  [{}]",
            transmitter.name, transmitter.id
        ));
    }
    lines
}

pub fn format_sources(sources: &[Source]) -> Vec<String> {
    let mut lines = vec!["Sources (upstream connections, HOTSPOT_SOURCE / --source):".to_owned()];
    if sources.is_empty() {
        lines.push("  none found".to_owned());
    }
    for source in sources {
        let marker = if source.primary { "*" } else { " " };
        let state = if source.connected {
            "connected"
        } else {
            "disconnected"
        };
        let label = source
            .phone
            .as_ref()
            .map(|phone| format!(" [{}]", phone.kind))
            .unwrap_or_default();
        let name = source
            .phone
            .as_ref()
            .and_then(|phone| phone.name.as_deref())
            .unwrap_or(&source.name);
        lines.push(format!(
            " {marker} {name}  via {}{label}  ({state})  [{}]",
            source.adapter, source.id
        ));
    }
    lines
}

pub fn format_status(status: &HotspotStatus) -> Vec<String> {
    let mut lines = vec![format!(
        "State: {}",
        if status.active { "ON" } else { "OFF" }
    )];
    if let Some(ssid) = status.ssid.as_deref().filter(|ssid| !ssid.is_empty()) {
        lines.push(format!("SSID: {ssid}"));
    }
    if let Some(transmitter) = status
        .transmitter
        .as_deref()
        .filter(|name| !name.is_empty())
    {
        lines.push(format!("Transmitter: {transmitter}"));
    }
    if status.active {
        lines.push(match (status.clients, status.max_clients) {
            (None, _) => "Connected clients: unavailable".to_owned(),
            (Some(clients), None) => format!("Connected clients: {clients}"),
            (Some(clients), Some(max)) => format!("Connected clients: {clients} / {max}"),
        });
    }
    lines
}

pub fn format_driver(status: &DriverStatus) -> Vec<String> {
    let title = format!("{} USB driver ({})", status.device, status.name);
    let head = if status.installed {
        let version = status
            .version
            .as_deref()
            .map(|v| format!(" {v}"))
            .unwrap_or_default();
        let detail = status
            .detail
            .as_deref()
            .map(|d| format!(" - {d}"))
            .unwrap_or_default();
        format!("{title}: installed{version}{detail}")
    } else {
        format!("{title}: not installed")
    };
    std::iter::once(head)
        .chain(status.hints.iter().map(|hint| format!("  {hint}")))
        .collect()
}

pub fn format_drivers(statuses: &[DriverStatus]) -> Vec<String> {
    statuses.iter().flat_map(format_driver).collect()
}

fn print_progress(message: &str) {
    let mut stdout = std::io::stdout().lock();
    let _ = stdout.write_all(message.as_bytes());
    let _ = stdout.flush();
}

/// Execute `command` and return the lines to print.
pub fn run(
    command: Command,
    install: bool,
    force: bool,
    backend: &dyn HotspotBackend,
) -> Result<Vec<String>> {
    run_with_progress(command, install, force, backend, &mut print_progress)
}

fn run_with_progress(
    command: Command,
    install: bool,
    force: bool,
    backend: &dyn HotspotBackend,
    progress: &mut dyn FnMut(&str),
) -> Result<Vec<String>> {
    Ok(match command {
        Command::Driver if !install => format_drivers(&backend.driver_statuses()?),
        Command::Driver => {
            let note = backend.install_driver(force, progress)?;
            note.into_iter()
                .chain(format_drivers(&backend.driver_statuses()?))
                .collect()
        }
        Command::List => {
            let mut lines = format_transmitters(&backend.list_transmitters()?);
            lines.push(String::new());
            lines.extend(format_sources(&backend.list_sources()?));
            lines.extend([String::new(), "* = default when not configured".to_owned()]);
            lines
        }
        Command::Start if !backend.start()? => vec!["Hotspot is already on.".to_owned()],
        Command::Start | Command::Status => format_status(&backend.status()?),
        Command::Stop if backend.stop()? => vec!["Hotspot off.".to_owned()],
        Command::Stop => vec!["Hotspot is already off.".to_owned()],
        Command::Install
        | Command::Update
        | Command::Uninstall
        | Command::Help
        | Command::Version => {
            unreachable!("handled before the backend")
        }
    })
}

/// `update`/`uninstall` act on the installed executable, never on a development build.
fn installed_exe() -> Result<std::path::PathBuf> {
    if cfg!(debug_assertions) {
        return Err(Error::Hotspot(
            "install, update and uninstall only work on a release build, not a development build."
                .to_owned(),
        ));
    }
    std::env::current_exe()
        .map_err(|error| Error::Hotspot(format!("Cannot locate this program: {error}")))
}

fn self_update() -> Result<Vec<String>> {
    let asset = selfupdate::ASSET.ok_or_else(|| {
        Error::Hotspot("No release is built for this platform; update it from source.".to_owned())
    })?;
    let http = crate::http::system();
    let exe = installed_exe()?;
    selfupdate::update(&exe, env!("CARGO_PKG_VERSION"), asset, http.as_ref()).map(|line| vec![line])
}

fn self_uninstall(cli: &Cli) -> Result<Vec<String>> {
    let exe = installed_exe()?;
    let backend = config::load_settings(
        false,
        std::env::vars().collect::<HashMap<_, _>>(),
        config::env_file().as_deref(),
        cli.overrides(),
    )
    .and_then(get_backend);
    let mut system = selfupdate::System {
        backend: backend.as_ref().ok().map(|backend| backend.as_ref()),
    };
    let options = selfupdate::Options {
        yes: cli.yes,
        purge: cli.purge,
    };
    selfupdate::uninstall(&exe, config::env_file().as_deref(), &options, &mut system)
}

fn self_install(cli: &Cli) -> Result<Vec<String>> {
    let source = installed_exe()?;
    let scope = if cli.user {
        install::Scope::User
    } else {
        install::Scope::System
    };
    let layout = install::layout(scope).ok_or_else(|| {
        Error::Hotspot("Cannot find the install folder for this system.".to_owned())
    })?;
    let settings = config::user_env_file()
        .ok_or_else(|| Error::Hotspot("Cannot find your settings folder.".to_owned()))?;
    let portable = config::portable_env_file();
    install::install(
        &source,
        scope,
        &layout,
        &settings,
        portable.as_deref(),
        &mut install::System,
    )
}

pub fn main() -> ExitCode {
    if let Some(code) = install::elevated_main(&std::env::args().collect::<Vec<_>>()) {
        return code;
    }
    // Before parsing: --version and --help exit inside it.
    if cfg!(all(windows, not(debug_assertions)))
        && let Ok(exe) = std::env::current_exe()
    {
        selfupdate::remove_leftovers(&exe);
    }
    let cli = parse_cli();
    if let Err(error) = cli.validate() {
        error.exit();
    }
    let result = match cli.command {
        Command::Install => self_install(&cli),
        Command::Update => self_update(),
        Command::Uninstall => self_uninstall(&cli),
        Command::Help => Ok(vec![
            Cli::command()
                .render_long_help()
                .to_string()
                .trim_end()
                .to_owned(),
        ]),
        Command::Version => Ok(vec![Cli::command().render_version().trim_end().to_owned()]),
        _ => config::load_settings(
            cli.command == Command::Start,
            std::env::vars().collect::<HashMap<_, _>>(),
            config::env_file().as_deref(),
            cli.overrides(),
        )
        .and_then(get_backend)
        .and_then(|backend| run(cli.command, cli.install, cli.force, backend.as_ref())),
    };

    match result {
        Ok(lines) => {
            println!("{}", lines.join("\n"));
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("error: {error}");
            ExitCode::from(1)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(args: &[&str]) -> std::result::Result<Cli, clap::Error> {
        let cli =
            Cli::try_parse_from(std::iter::once("hotspot-share").chain(args.iter().copied()))?;
        cli.validate()?;
        Ok(cli)
    }

    /// The suggested word and the corrected arguments.
    fn suggest(args: &[&str]) -> Option<(String, Vec<String>)> {
        let args: Vec<OsString> = std::iter::once("hotspot-share")
            .chain(args.iter().copied())
            .map(Into::into)
            .collect();
        let error = Cli::try_parse_from(&args).unwrap_err();
        let (word, fixed) = super::suggestion(&error, &args)?;
        let fixed = fixed.into_iter().skip(1);
        Some((word, fixed.map(|arg| arg.into_string().unwrap()).collect()))
    }

    #[test]
    fn mistyped_words_are_corrected_wherever_they_are() {
        for (typed, word, fixed) in [
            (&["lst"][..], "list", &["list"][..]),
            (&["helpe"], "help", &["help"]),
            (&["INSTALL"], "install", &["install"]),
            (&["--versoin"], "--version", &["--version"]),
            (&["-i", "x", "strt"], "start", &["-i", "x", "start"]),
            (
                &["start", "--sorce", "x"],
                "--source",
                &["start", "--source", "x"],
            ),
            (
                &["start", "--sorce=x"],
                "--source",
                &["start", "--source=x"],
            ),
            (
                &["--source", "lst", "lst"],
                "list",
                &["--source", "lst", "list"],
            ),
        ] {
            let fixed = fixed.iter().map(|arg| arg.to_string()).collect();
            assert_eq!(suggest(typed), Some((word.to_owned(), fixed)), "{typed:?}");
        }
    }

    #[test]
    fn nothing_similar_is_not_corrected() {
        for typed in [&["banana"][..], &["start", "--banana"], &["start", "lst"]] {
            assert_eq!(suggest(typed), None, "{typed:?}");
        }
    }

    #[test]
    fn only_our_matcher_gives_tips() {
        let error = Cli::try_parse_from(["hotspot-share", "lst"]).unwrap_err();
        assert!(!error.to_string().contains("similar"), "{error}");
        let error = super::with_tip(error, "list".to_owned()).to_string();
        assert!(error.contains("a similar value exists: 'list'"), "{error}");
    }

    #[test]
    fn clap_definition_is_valid() {
        Cli::command().debug_assert();
    }

    #[test]
    fn status_is_the_default_command() {
        assert_eq!(parse(&[]).unwrap().command, Command::Status);
    }

    #[test]
    fn parses_every_command_and_selection_flags() {
        for (name, command) in [
            ("list", Command::List),
            ("start", Command::Start),
            ("stop", Command::Stop),
            ("status", Command::Status),
            ("driver", Command::Driver),
        ] {
            assert_eq!(parse(&[name]).unwrap().command, command);
        }
        let cli = parse(&["start", "-i", "Wi-Fi 2", "--source", "Ethernet 3"]).unwrap();
        assert_eq!(
            cli.overrides(),
            Overrides {
                interface: Some("Wi-Fi 2".into()),
                source: Some("Ethernet 3".into())
            }
        );
    }

    #[test]
    fn rejects_unknown_commands() {
        assert_eq!(
            parse(&["restart"]).unwrap_err().kind(),
            ErrorKind::InvalidValue
        );
    }

    #[test]
    fn install_and_force_only_apply_to_driver() {
        assert!(parse(&["driver", "--install", "--force"]).is_ok());
        assert_eq!(
            parse(&["start", "--install"]).unwrap_err().kind(),
            ErrorKind::ArgumentConflict
        );
        assert_eq!(
            parse(&["status", "--force", "--install"])
                .unwrap_err()
                .kind(),
            ErrorKind::ArgumentConflict
        );
    }

    #[test]
    fn force_requires_install() {
        assert_eq!(
            parse(&["driver", "--force"]).unwrap_err().kind(),
            ErrorKind::MissingRequiredArgument
        );
    }

    #[test]
    fn version_flag_prints_the_package_version() {
        let error = parse(&["-V"]).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::DisplayVersion);
        assert_eq!(
            error.to_string().trim(),
            format!("hotspot-share {}", env!("CARGO_PKG_VERSION"))
        );
    }

    struct FakeBackend {
        active: bool,
    }

    impl HotspotBackend for FakeBackend {
        fn list_transmitters(&self) -> Result<Vec<Transmitter>> {
            Ok(vec![Transmitter {
                name: "Wi-Fi".into(),
                description: "Intel".into(),
                id: "guid-1".into(),
            }])
        }
        fn list_sources(&self) -> Result<Vec<Source>> {
            use crate::models::{Phone, PhoneKind};
            let source = |name: &str, adapter: &str, connected, primary, phone| Source {
                name: name.into(),
                adapter: adapter.into(),
                id: "guid-2".into(),
                connected,
                primary,
                phone,
            };
            Ok(vec![
                source(
                    "Ethernet 3",
                    "Ethernet 3",
                    true,
                    true,
                    Some(Phone {
                        kind: PhoneKind::IPhone,
                        name: Some("Alice".into()),
                    }),
                ),
                source(
                    "Ethernet 6",
                    "Ethernet 6",
                    true,
                    false,
                    Some(Phone {
                        kind: PhoneKind::Android,
                        name: None,
                    }),
                ),
                source("Home", "Wi-Fi", false, false, None),
            ])
        }
        fn start(&self) -> Result<bool> {
            Ok(!self.active)
        }
        fn stop(&self) -> Result<bool> {
            Ok(self.active)
        }
        fn status(&self) -> Result<HotspotStatus> {
            Ok(HotspotStatus {
                active: true,
                ssid: Some("Demo".into()),
                transmitter: Some("Wi-Fi".into()),
                clients: Some(1),
                max_clients: Some(8),
            })
        }
        fn driver_statuses(&self) -> Result<Vec<DriverStatus>> {
            use crate::models::PhoneKind;
            let installed = self.active; // reuse the flag: after install the iPhone driver is there
            Ok(vec![
                DriverStatus {
                    installed,
                    name: "AMDS".into(),
                    version: installed.then(|| "19.4".into()),
                    hints: if installed {
                        Vec::new()
                    } else {
                        vec!["Run: hotspot-share driver --install".into()]
                    },
                    device: PhoneKind::IPhone,
                    detail: None,
                },
                DriverStatus {
                    installed: true,
                    name: "RNDIS".into(),
                    version: None,
                    hints: Vec::new(),
                    device: PhoneKind::Android,
                    detail: Some("Pixel 6 connected as Ethernet 5".into()),
                },
            ])
        }
        fn install_driver(
            &self,
            force: bool,
            progress: &mut dyn FnMut(&str),
        ) -> Result<Option<String>> {
            assert!(force);
            progress("downloading\n");
            Ok(Some(
                "Restart Windows to finish installing the driver.".into(),
            ))
        }
    }

    fn run_with(command: Command, active: bool) -> Vec<String> {
        run_with_progress(command, false, false, &FakeBackend { active }, &mut |_| {}).unwrap()
    }

    #[test]
    fn driver_reports_status() {
        assert_eq!(
            run_with(Command::Driver, false),
            [
                "iPhone USB driver (AMDS): not installed",
                "  Run: hotspot-share driver --install",
                "Android USB driver (RNDIS): installed - Pixel 6 connected as Ethernet 5",
            ]
        );
    }

    #[test]
    fn driver_install_streams_progress_then_reports() {
        let mut messages = Vec::new();
        let lines = run_with_progress(
            Command::Driver,
            true,
            true,
            &FakeBackend { active: true },
            &mut |m| messages.push(m.to_owned()),
        )
        .unwrap();
        assert_eq!(messages, ["downloading\n"]);
        assert_eq!(
            lines,
            [
                "Restart Windows to finish installing the driver.",
                "iPhone USB driver (AMDS): installed 19.4",
                "Android USB driver (RNDIS): installed - Pixel 6 connected as Ethernet 5",
            ]
        );
    }

    #[test]
    fn list_shows_transmitters_sources_and_phones() {
        let out = run_with(Command::List, false);
        assert_eq!(
            out,
            [
                "Transmitters (Wi-Fi adapters, HOTSPOT_INTERFACE / --interface):",
                " * Wi-Fi  Intel  [guid-1]",
                "",
                "Sources (upstream connections, HOTSPOT_SOURCE / --source):",
                " * Alice  via Ethernet 3 [iPhone]  (connected)  [guid-2]",
                "   Ethernet 6  via Ethernet 6 [Android]  (connected)  [guid-2]",
                "   Home  via Wi-Fi  (disconnected)  [guid-2]",
                "",
                "* = default when not configured",
            ]
        );
    }

    #[test]
    fn start_stop_and_status_messages() {
        assert_eq!(
            run_with(Command::Start, false),
            [
                "State: ON",
                "SSID: Demo",
                "Transmitter: Wi-Fi",
                "Connected clients: 1 / 8"
            ]
        );
        assert_eq!(run_with(Command::Start, true), ["Hotspot is already on."]);
        assert_eq!(run_with(Command::Stop, true), ["Hotspot off."]);
        assert_eq!(run_with(Command::Stop, false), ["Hotspot is already off."]);
    }

    #[test]
    fn format_status_clients() {
        let status = |clients, max_clients| HotspotStatus {
            active: true,
            clients,
            max_clients,
            ..Default::default()
        };
        assert_eq!(
            format_status(&status(None, None)).last().unwrap(),
            "Connected clients: unavailable"
        );
        assert_eq!(
            format_status(&status(Some(3), None)).last().unwrap(),
            "Connected clients: 3"
        );
        assert_eq!(
            format_status(&status(Some(3), Some(8))).last().unwrap(),
            "Connected clients: 3 / 8"
        );
        assert_eq!(format_status(&HotspotStatus::default()), ["State: OFF"]);
    }

    #[test]
    fn empty_lists_are_explicit() {
        assert_eq!(format_transmitters(&[]).last().unwrap(), "  none found");
        assert_eq!(format_sources(&[]).last().unwrap(), "  none found");
    }

    #[test]
    fn transmitter_without_description_has_no_gap() {
        let t = Transmitter {
            name: "wlan0".into(),
            description: String::new(),
            id: "x".into(),
        };
        assert_eq!(format_transmitters(&[t])[1], " * wlan0  [x]");
    }
}

//! Command-line parsing and error handling.

use std::collections::HashMap;
use std::process::ExitCode;

use clap::error::ErrorKind;
use clap::{CommandFactory, Parser, ValueEnum};

use crate::backend::{HotspotBackend, get_backend};
use crate::config::{self, Overrides};
use crate::error::{Error, Result};
use crate::models::{HotspotStatus, Source, Transmitter};

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum Command {
    List,
    Start,
    Stop,
    Status,
    Driver,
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
        Ok(())
    }

    pub fn overrides(&self) -> Overrides {
        Overrides {
            interface: self.interface.clone(),
            source: self.source.clone(),
        }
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

/// Execute `command` and return the lines to print.
pub fn run(command: Command, backend: &dyn HotspotBackend) -> Result<Vec<String>> {
    Ok(match command {
        Command::Driver => {
            return Err(Error::Hotspot(
                "'driver' is not ported to the rust build yet; use the python build for now"
                    .to_owned(),
            ));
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
    })
}

pub fn main() -> ExitCode {
    let cli = Cli::parse();
    if let Err(error) = cli.validate() {
        error.exit();
    }
    let result = config::load_settings(
        cli.command == Command::Start,
        std::env::vars().collect::<HashMap<_, _>>(),
        Some(&config::project_env_file()),
        cli.overrides(),
    )
    .and_then(get_backend)
    .and_then(|backend| run(cli.command, backend.as_ref()));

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
    }

    fn run_with(command: Command, active: bool) -> Vec<String> {
        run(command, &FakeBackend { active }).unwrap()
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

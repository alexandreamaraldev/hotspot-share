//! Command-line parsing and error handling.

use std::collections::HashMap;
use std::process::ExitCode;

use clap::error::ErrorKind;
use clap::{CommandFactory, Parser, ValueEnum};

use crate::config::{self, HotspotSettings, Overrides};
use crate::error::{Error, Result};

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

/// Execute `command` and return the lines to print.
pub fn run(cli: &Cli, _settings: &HotspotSettings) -> Result<Vec<String>> {
    Err(Error::Hotspot(format!(
        "'{}' is not ported to the rust build yet; use the python build for now",
        cli.command
            .to_possible_value()
            .expect("no skipped variants")
            .get_name()
    )))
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
    .and_then(|settings| run(&cli, &settings));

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
}

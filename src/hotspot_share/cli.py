"""Command-line parsing, output rendering and error handling."""

from __future__ import annotations

import argparse
import sys
from collections.abc import Sequence

from . import __version__
from .backends import HotspotBackend, get_backend
from .config import ConfigurationError, load_settings
from .errors import HotspotError
from .models import DriverStatus, HotspotStatus, Source, Transmitter

COMMANDS = ("list", "start", "stop", "status", "driver")


def build_parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(
        prog="hotspot-share",
        description="Share an internet connection through a Wi-Fi hotspot.",
    )
    parser.add_argument(
        "command",
        choices=COMMANDS,
        default="status",
        nargs="?",
        help="operation to perform (default: status)",
    )
    parser.add_argument(
        "-i",
        "--interface",
        metavar="NAME",
        help="transmitter: Wi-Fi adapter that broadcasts the hotspot (overrides HOTSPOT_INTERFACE)",
    )
    parser.add_argument(
        "-s",
        "--source",
        metavar="NAME",
        help="receiver: connection whose internet is shared (overrides HOTSPOT_SOURCE)",
    )
    parser.add_argument(
        "--install",
        action="store_true",
        help="with 'driver': download Apple's iPhone USB driver from Apple and install it (Windows; "
        "Android needs no driver)",
    )
    parser.add_argument(
        "--force",
        action="store_true",
        help="with 'driver --install': reinstall even if already installed",
    )
    parser.add_argument("-V", "--version", action="version", version=f"%(prog)s {__version__}")
    return parser


def format_transmitters(transmitters: Sequence[Transmitter]) -> list[str]:
    lines = ["Transmitters (Wi-Fi adapters, HOTSPOT_INTERFACE / --interface):"]
    if not transmitters:
        return [*lines, "  none found"]
    for index, transmitter in enumerate(transmitters):
        marker = "*" if index == 0 else " "
        description = f"  {transmitter.description}" if transmitter.description else ""
        lines.append(f" {marker} {transmitter.name}{description}  [{transmitter.id}]")
    return lines


def format_sources(sources: Sequence[Source]) -> list[str]:
    lines = ["Sources (upstream connections, HOTSPOT_SOURCE / --source):"]
    if not sources:
        return [*lines, "  none found"]
    for source in sources:
        marker = "*" if source.primary else " "
        state = "connected" if source.connected else "disconnected"
        phone = source.phone
        label = f" [{phone.kind}]" if phone else ""
        name = phone.name if phone and phone.name else source.name
        lines.append(f" {marker} {name}  via {source.adapter}{label}  ({state})  [{source.id}]")
    return lines


def format_status(status: HotspotStatus) -> list[str]:
    lines = [f"State: {'ON' if status.active else 'OFF'}"]
    if status.ssid:
        lines.append(f"SSID: {status.ssid}")
    if status.transmitter:
        lines.append(f"Transmitter: {status.transmitter}")
    if status.active:
        if status.clients is None:
            lines.append("Connected clients: unavailable")
        elif status.max_clients is None:
            lines.append(f"Connected clients: {status.clients}")
        else:
            lines.append(f"Connected clients: {status.clients} / {status.max_clients}")
    return lines


def format_driver(status: DriverStatus) -> list[str]:
    title = f"{status.device} USB driver ({status.name})"
    if status.installed:
        version = f" {status.version}" if status.version else ""
        detail = f" - {status.detail}" if status.detail else ""
        head = f"{title}: installed{version}{detail}"
    else:
        head = f"{title}: not installed"
    return [head, *(f"  {hint}" for hint in status.hints)]


def format_drivers(statuses: Sequence[DriverStatus]) -> list[str]:
    return [line for status in statuses for line in format_driver(status)]


def _progress(message: str) -> None:
    sys.stdout.write(message)
    sys.stdout.flush()


def run(command: str, backend: HotspotBackend, *, install: bool = False, force: bool = False) -> list[str]:
    """Execute ``command`` and return the lines to print."""
    if command == "driver":
        if not install:
            return format_drivers(backend.driver_statuses())
        note = backend.install_driver(force=force, progress=_progress)
        return [*([note] if note else []), *format_drivers(backend.driver_statuses())]
    if command == "list":
        return [
            *format_transmitters(backend.list_transmitters()),
            "",
            *format_sources(backend.list_sources()),
            "",
            "* = default when not configured",
        ]
    if command == "start":
        if not backend.start():
            return ["Hotspot is already on."]
        return format_status(backend.status())
    if command == "stop":
        return ["Hotspot off."] if backend.stop() else ["Hotspot is already off."]
    return format_status(backend.status())


def main(argv: Sequence[str] | None = None) -> None:
    parser = build_parser()
    arguments = parser.parse_args(argv)
    if arguments.command != "driver" and (arguments.install or arguments.force):
        parser.error("--install and --force only apply to the 'driver' command")
    if arguments.force and not arguments.install:
        parser.error("--force requires --install")
    try:
        settings = load_settings(
            require_credentials=arguments.command == "start",
            overrides={"interface": arguments.interface, "source": arguments.source},
        )
        lines = run(
            arguments.command,
            get_backend(settings),
            install=arguments.install,
            force=arguments.force,
        )
    except (ConfigurationError, HotspotError) as error:
        parser.exit(1, f"error: {error}\n")
    except KeyboardInterrupt:
        parser.exit(130, "\n")
    print("\n".join(lines))

"""Command-line parsing and error handling."""

from __future__ import annotations

import argparse
from collections.abc import Sequence

from .backends import HotspotError, get_backend
from .config import ConfigurationError, load_settings


def build_parser() -> argparse.ArgumentParser:
    """Build the intentionally small command-line interface."""
    parser = argparse.ArgumentParser(
        prog="hotspot-share",
        description="Share an internet connection through a Wi-Fi hotspot.",
    )
    parser.add_argument(
        "command",
        choices=("list", "start", "stop", "status"),
        default="status",
        nargs="?",
        help="operation to perform (default: status)",
    )
    return parser


def main(argv: Sequence[str] | None = None) -> None:
    """Run the selected command and present operating-system errors cleanly."""
    parser = build_parser()
    arguments = parser.parse_args(argv)
    try:
        settings = load_settings(require_credentials=arguments.command == "start")
        backend = get_backend(settings)
        commands = {
            "list": backend.list_cards,
            "start": backend.start,
            "stop": backend.stop,
            "status": backend.status,
        }
        commands[arguments.command]()
    except (ConfigurationError, HotspotError) as error:
        parser.exit(1, f"error: {error}\n")

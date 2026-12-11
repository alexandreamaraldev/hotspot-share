"""Configuration loading and validation for hotspot-share."""

from __future__ import annotations

import os
from dataclasses import dataclass
from pathlib import Path
import sys
import sys
from typing import Mapping

MIN_PASSWORD_LENGTH = 8
MAX_PASSWORD_LENGTH = 63
MAX_SSID_BYTES = 32


class ConfigurationError(ValueError):
    """Raised when hotspot credentials are missing or invalid."""


@dataclass(frozen=True)
class HotspotSettings:
    """User-configurable hotspot values.

    Credentials are optional for non-mutating commands such as ``list`` and
    ``status``. They are required only when starting a hotspot.
    """

    ssid: str | None
    password: str | None
    interface: str | None


def load_env(path: Path, environment: dict[str, str] | None = None) -> None:
    """Load simple ``KEY=value`` entries without replacing existing variables."""
    target = os.environ if environment is None else environment
    try:
        lines = path.read_text(encoding="utf-8").splitlines()
    except FileNotFoundError:
        return

    for raw_line in lines:
        line = raw_line.strip()
        if not line or line.startswith("#") or "=" not in line:
            continue
        key, _, value = line.partition("=")
        target.setdefault(key.strip(), value.strip().strip("\"'"))


def project_env_file() -> Path:
    if getattr(sys, "frozen", False):
        # When running as a PyInstaller bundle, the .env file is in the same
        # directory as the executable.
        return Path(sys.executable).parent / ".env"
    return Path(__file__).resolve().parents[2] / ".env"


def load_settings(
    *,
    require_credentials: bool,
    environment: Mapping[str, str] | None = None,
    env_file: Path | None = None,
) -> HotspotSettings:
    """Read settings and validate credentials only for commands that need them."""
    if environment is None:
        loaded_environment = os.environ
        load_env(env_file or project_env_file(), loaded_environment)
    else:
        loaded_environment = dict(environment)
        if env_file is not None:
            load_env(env_file, loaded_environment)

    settings = HotspotSettings(
        ssid=loaded_environment.get("HOTSPOT_SSID"),
        password=loaded_environment.get("HOTSPOT_PASSWORD"),
        interface=loaded_environment.get("HOTSPOT_INTERFACE"),
    )
    if require_credentials:
        validate_credentials(settings)
    return settings


def validate_credentials(settings: HotspotSettings) -> None:
    """Validate values shared by the Windows and NetworkManager backends."""
    if not settings.ssid or not settings.password:
        raise ConfigurationError(
            "Set HOTSPOT_SSID and HOTSPOT_PASSWORD in .env "
            "(copy .env.example first)."
        )
    if len(settings.ssid.encode("utf-8")) > MAX_SSID_BYTES:
        raise ConfigurationError("HOTSPOT_SSID must be at most 32 UTF-8 bytes long.")
    if not MIN_PASSWORD_LENGTH <= len(settings.password) <= MAX_PASSWORD_LENGTH:
        raise ConfigurationError(
            f"HOTSPOT_PASSWORD must be between {MIN_PASSWORD_LENGTH} and "
            f"{MAX_PASSWORD_LENGTH} characters long."
        )

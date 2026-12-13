"""Configuration loading and validation for hotspot-share."""

from __future__ import annotations

import os
import sys
from collections.abc import Mapping, MutableMapping
from dataclasses import dataclass
from pathlib import Path

MIN_PASSWORD_LENGTH = 8
MAX_PASSWORD_LENGTH = 63
MAX_SSID_BYTES = 32


class ConfigurationError(ValueError):
    """Raised when hotspot credentials are missing or invalid."""


@dataclass(frozen=True)
class HotspotSettings:
    """User-configurable hotspot values.

    ``interface`` is the transmitter (Wi-Fi adapter broadcasting the hotspot) and
    ``source`` the receiver (upstream connection being shared). Both default to
    the operating system's choice. Credentials are only required by ``start``.
    """

    ssid: str | None = None
    password: str | None = None
    interface: str | None = None
    source: str | None = None


def load_env(path: Path, environment: MutableMapping[str, str] | None = None) -> None:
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
    """Locate ``.env``: next to the executable when frozen, else the repository root."""
    if getattr(sys, "frozen", False):
        return Path(sys.executable).parent / ".env"
    return Path(__file__).resolve().parents[2] / ".env"


def load_settings(
    *,
    require_credentials: bool,
    environment: Mapping[str, str] | None = None,
    env_file: Path | None = None,
    overrides: Mapping[str, str | None] | None = None,
) -> HotspotSettings:
    """Read settings, apply non-empty ``overrides`` and validate when required."""
    if environment is None:
        values: MutableMapping[str, str] = os.environ
        load_env(env_file or project_env_file(), values)
    else:
        values = dict(environment)
        if env_file is not None:
            load_env(env_file, values)

    def read(name: str) -> str | None:
        return values.get(name) or None

    fields = {
        "ssid": read("HOTSPOT_SSID"),
        "password": read("HOTSPOT_PASSWORD"),
        "interface": read("HOTSPOT_INTERFACE"),
        "source": read("HOTSPOT_SOURCE"),
    }
    fields.update({key: value for key, value in (overrides or {}).items() if value})
    settings = HotspotSettings(**fields)

    if require_credentials:
        validate_credentials(settings)
    return settings


def validate_credentials(settings: HotspotSettings) -> None:
    """Validate values shared by the Windows and NetworkManager backends."""
    if not settings.ssid or not settings.password:
        raise ConfigurationError(
            "Set HOTSPOT_SSID and HOTSPOT_PASSWORD in .env (copy .env.example first)."
        )
    if len(settings.ssid.encode("utf-8")) > MAX_SSID_BYTES:
        raise ConfigurationError(f"HOTSPOT_SSID must be at most {MAX_SSID_BYTES} UTF-8 bytes long.")
    if not MIN_PASSWORD_LENGTH <= len(settings.password) <= MAX_PASSWORD_LENGTH:
        raise ConfigurationError(
            f"HOTSPOT_PASSWORD must be between {MIN_PASSWORD_LENGTH} and "
            f"{MAX_PASSWORD_LENGTH} characters long."
        )
    if not settings.password.isascii():
        raise ConfigurationError("HOTSPOT_PASSWORD must contain only ASCII characters (WPA2-PSK).")

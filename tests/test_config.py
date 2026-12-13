from __future__ import annotations

from pathlib import Path

import pytest

from hotspot_share.config import ConfigurationError, HotspotSettings, load_env, load_settings

VALID = {"HOTSPOT_SSID": "Demo", "HOTSPOT_PASSWORD": "password"}


def test_list_can_run_without_credentials() -> None:
    assert load_settings(require_credentials=False, environment={}) == HotspotSettings()


def test_start_requires_credentials() -> None:
    with pytest.raises(ConfigurationError):
        load_settings(require_credentials=True, environment={})


@pytest.mark.parametrize("password", ["short", "x" * 64, "senha-ção-123"])
def test_password_must_be_ascii_wpa_length(password: str) -> None:
    with pytest.raises(ConfigurationError):
        load_settings(require_credentials=True, environment={**VALID, "HOTSPOT_PASSWORD": password})


def test_ssid_is_limited_to_32_utf8_bytes() -> None:
    with pytest.raises(ConfigurationError, match="32"):
        load_settings(require_credentials=True, environment={**VALID, "HOTSPOT_SSID": "é" * 17})
    load_settings(require_credentials=True, environment={**VALID, "HOTSPOT_SSID": "é" * 16})


def test_reads_transmitter_and_source() -> None:
    settings = load_settings(
        require_credentials=False,
        environment={"HOTSPOT_INTERFACE": "wlan1", "HOTSPOT_SOURCE": "iPhone USB"},
    )
    assert (settings.interface, settings.source) == ("wlan1", "iPhone USB")


def test_overrides_win_over_environment_but_none_does_not() -> None:
    settings = load_settings(
        require_credentials=False,
        environment={"HOTSPOT_INTERFACE": "wlan1", "HOTSPOT_SOURCE": "eth0"},
        overrides={"interface": "wlan2", "source": None},
    )
    assert (settings.interface, settings.source) == ("wlan2", "eth0")


def test_blank_values_are_treated_as_unset() -> None:
    settings = load_settings(require_credentials=False, environment={"HOTSPOT_INTERFACE": ""})
    assert settings.interface is None


def test_env_file_does_not_override_existing_values(tmp_path: Path) -> None:
    env_file = tmp_path / ".env"
    env_file.write_text(
        "# comment\nHOTSPOT_SSID=file-value\nHOTSPOT_INTERFACE='wlan1'\ninvalid line\n",
        encoding="utf-8",
    )
    environment = {"HOTSPOT_SSID": "shell-value"}

    load_env(env_file, environment)

    assert environment == {"HOTSPOT_SSID": "shell-value", "HOTSPOT_INTERFACE": "wlan1"}


def test_missing_env_file_is_ignored(tmp_path: Path) -> None:
    environment: dict[str, str] = {}
    load_env(tmp_path / "missing", environment)
    assert environment == {}


def test_env_file_is_used_with_explicit_environment(tmp_path: Path) -> None:
    env_file = tmp_path / ".env"
    env_file.write_text("HOTSPOT_SOURCE=usb0\n", encoding="utf-8")
    settings = load_settings(require_credentials=False, environment={}, env_file=env_file)
    assert settings.source == "usb0"

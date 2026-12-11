"""Tests for configuration that do not change system network settings."""

from __future__ import annotations

import tempfile
import unittest
from pathlib import Path

from hotspot_share.config import ConfigurationError, HotspotSettings, load_env, load_settings


class ConfigurationTests(unittest.TestCase):
    def test_list_can_run_without_credentials(self) -> None:
        settings = load_settings(require_credentials=False, environment={})

        self.assertEqual(settings, HotspotSettings(None, None, None))

    def test_start_requires_credentials(self) -> None:
        with self.assertRaises(ConfigurationError):
            load_settings(require_credentials=True, environment={})

    def test_password_must_use_wpa_length_range(self) -> None:
        with self.assertRaises(ConfigurationError):
            load_settings(
                require_credentials=True,
                environment={"HOTSPOT_SSID": "Demo", "HOTSPOT_PASSWORD": "short"},
            )
        with self.assertRaises(ConfigurationError):
            load_settings(
                require_credentials=True,
                environment={"HOTSPOT_SSID": "Demo", "HOTSPOT_PASSWORD": "x" * 64},
            )

    def test_env_file_does_not_override_existing_values(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            env_file = Path(directory) / ".env"
            env_file.write_text("HOTSPOT_SSID=file-value\nHOTSPOT_INTERFACE=wlan1\n")
            environment = {"HOTSPOT_SSID": "shell-value"}

            load_env(env_file, environment)

        self.assertEqual(environment["HOTSPOT_SSID"], "shell-value")
        self.assertEqual(environment["HOTSPOT_INTERFACE"], "wlan1")

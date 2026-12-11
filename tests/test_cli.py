"""CLI tests that avoid interacting with Wi-Fi hardware."""

from __future__ import annotations

import unittest
from unittest.mock import patch

from hotspot_share import cli
from hotspot_share.config import HotspotSettings


class FakeBackend:
    def __init__(self) -> None:
        self.called: str | None = None

    def list_cards(self) -> None:
        self.called = "list"

    def start(self) -> None:
        self.called = "start"

    def stop(self) -> None:
        self.called = "stop"

    def status(self) -> None:
        self.called = "status"


class CliTests(unittest.TestCase):
    def test_list_does_not_require_credentials(self) -> None:
        backend = FakeBackend()
        with patch.object(cli, "load_settings", return_value=HotspotSettings(None, None, None)) as load:
            with patch.object(cli, "get_backend", return_value=backend):
                cli.main(["list"])

        load.assert_called_once_with(require_credentials=False)
        self.assertEqual(backend.called, "list")

    def test_start_requires_credentials(self) -> None:
        backend = FakeBackend()
        with patch.object(cli, "load_settings", return_value=HotspotSettings("Demo", "password", None)) as load:
            with patch.object(cli, "get_backend", return_value=backend):
                cli.main(["start"])

        load.assert_called_once_with(require_credentials=True)
        self.assertEqual(backend.called, "start")

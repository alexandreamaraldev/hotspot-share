from __future__ import annotations

from unittest.mock import patch

import pytest

from hotspot_share import __version__, cli
from hotspot_share.backends import get_backend
from hotspot_share.config import HotspotSettings
from hotspot_share.errors import HotspotError
from hotspot_share.models import DriverStatus, HotspotStatus, Phone, Source, Transmitter
from hotspot_share.phones import ANDROID, IPHONE


class FakeBackend:
    def __init__(self, *, active: bool = False) -> None:
        self.active = active
        self.driver_installed = False
        self.calls: list[str] = []

    def list_transmitters(self):
        self.calls.append("list_transmitters")
        return [Transmitter("Wi-Fi", "Intel", "guid-1")]

    def list_sources(self):
        self.calls.append("list_sources")
        return [
            Source("Ethernet 3", "Ethernet 3", "guid-2", connected=True, primary=True, phone=Phone(IPHONE, "Alice")),
            Source("Ethernet 5", "Ethernet 5", "guid-3", connected=True, phone=Phone(ANDROID, "Pixel 6")),
            Source("Ethernet 6", "Ethernet 6", "guid-4", connected=True, phone=Phone(ANDROID)),
            Source("Home", "Wi-Fi", "guid-1", connected=False),
        ]

    def start(self) -> bool:
        self.calls.append("start")
        was_active, self.active = self.active, True
        return not was_active

    def stop(self) -> bool:
        self.calls.append("stop")
        was_active, self.active = self.active, False
        return was_active

    def driver_statuses(self) -> list[DriverStatus]:
        self.calls.append("driver_statuses")
        android = DriverStatus(True, "RNDIS", device=ANDROID, detail="Pixel 6 connected as Ethernet 5")
        if self.driver_installed:
            return [DriverStatus(True, "AMDS", "19.4"), android]
        return [DriverStatus(False, "AMDS", hints=("Run: hotspot-share driver --install",)), android]

    def install_driver(self, *, force: bool, progress) -> str | None:
        self.calls.append(f"install_driver(force={force})")
        progress("downloading\n")
        self.driver_installed = True
        return "Restart Windows to finish installing the driver."

    def status(self) -> HotspotStatus:
        self.calls.append("status")
        if not self.active:
            return HotspotStatus(active=False)
        return HotspotStatus(True, ssid="Demo", transmitter="Wi-Fi", clients=1, max_clients=8)


def invoke(argv, backend, capsys, settings=HotspotSettings("Demo", "password")):
    with patch.object(cli, "load_settings", return_value=settings) as load, \
         patch.object(cli, "get_backend", return_value=backend):
        cli.main(argv)
    return load, capsys.readouterr().out


def test_list_does_not_require_credentials(capsys) -> None:
    load, out = invoke(["list"], FakeBackend(), capsys)

    load.assert_called_once_with(require_credentials=False, overrides={"interface": None, "source": None})
    assert "* Wi-Fi  Intel  [guid-1]" in out
    assert "* Alice  via Ethernet 3 [iPhone]  (connected)" in out
    assert "   Pixel 6  via Ethernet 5 [Android]  (connected)" in out
    assert "   Ethernet 6  via Ethernet 6 [Android]  (connected)" in out  # no name: the connection's own
    assert "   Home  via Wi-Fi  (disconnected)" in out


def test_start_requires_credentials_and_forwards_selection(capsys) -> None:
    load, out = invoke(["start", "--interface", "wlan1", "-s", "usb0"], FakeBackend(), capsys)

    load.assert_called_once_with(require_credentials=True, overrides={"interface": "wlan1", "source": "usb0"})
    assert out.splitlines() == ["State: ON", "SSID: Demo", "Transmitter: Wi-Fi", "Connected clients: 1 / 8"]


def test_start_when_already_on(capsys) -> None:
    _, out = invoke(["start"], FakeBackend(active=True), capsys)
    assert out == "Hotspot is already on.\n"


@pytest.mark.parametrize(("active", "message"), [(True, "Hotspot off."), (False, "Hotspot is already off.")])
def test_stop(capsys, active: bool, message: str) -> None:
    _, out = invoke(["stop"], FakeBackend(active=active), capsys)
    assert out == f"{message}\n"


def test_status_is_default_command(capsys) -> None:
    backend = FakeBackend()
    _, out = invoke([], backend, capsys)
    assert backend.calls == ["status"]
    assert out == "State: OFF\n"


def test_backend_errors_exit_with_status_1(capsys) -> None:
    backend = FakeBackend()
    backend.status = lambda: (_ for _ in ()).throw(HotspotError("boom"))
    with pytest.raises(SystemExit) as exit_info:
        invoke(["status"], backend, capsys)
    assert exit_info.value.code == 1
    assert capsys.readouterr().err == "error: boom\n"


def test_configuration_errors_exit_with_status_1(capsys) -> None:
    with patch.object(cli, "load_settings", side_effect=cli.ConfigurationError("missing")):
        with pytest.raises(SystemExit) as exit_info:
            cli.main(["start"])
    assert exit_info.value.code == 1
    assert capsys.readouterr().err == "error: missing\n"


@pytest.mark.parametrize(
    ("status", "expected"),
    [
        (HotspotStatus(True, clients=None), "Connected clients: unavailable"),
        (HotspotStatus(True, clients=3), "Connected clients: 3"),
        (HotspotStatus(True, clients=3, max_clients=8), "Connected clients: 3 / 8"),
    ],
)
def test_format_status_clients(status: HotspotStatus, expected: str) -> None:
    assert cli.format_status(status)[-1] == expected


def test_empty_lists_are_explicit() -> None:
    assert cli.format_transmitters([])[-1] == "  none found"
    assert cli.format_sources([])[-1] == "  none found"


def test_version_flag(capsys) -> None:
    with pytest.raises(SystemExit):
        cli.main(["--version"])
    assert capsys.readouterr().out.strip() == f"hotspot-share {__version__}"


def test_unknown_platform_is_rejected() -> None:
    with pytest.raises(HotspotError, match="Unsupported"):
        get_backend(HotspotSettings(), platform="darwin")


def test_driver_reports_status_without_credentials(capsys) -> None:
    backend = FakeBackend()
    load, out = invoke(["driver"], backend, capsys)
    load.assert_called_once_with(require_credentials=False, overrides={"interface": None, "source": None})
    assert backend.calls == ["driver_statuses"]
    assert out.splitlines() == [
        "iPhone USB driver (AMDS): not installed",
        "  Run: hotspot-share driver --install",
        "Android USB driver (RNDIS): installed - Pixel 6 connected as Ethernet 5",
    ]


def test_driver_install_streams_progress_then_reports(capsys) -> None:
    backend = FakeBackend()
    _, out = invoke(["driver", "--install", "--force"], backend, capsys)
    assert backend.calls == ["install_driver(force=True)", "driver_statuses"]
    assert out.splitlines() == [
        "downloading",
        "Restart Windows to finish installing the driver.",
        "iPhone USB driver (AMDS): installed 19.4",
        "Android USB driver (RNDIS): installed - Pixel 6 connected as Ethernet 5",
    ]


@pytest.mark.parametrize("argv", [["start", "--install"], ["status", "--force"], ["driver", "--force"]])
def test_driver_flags_are_validated(argv, capsys) -> None:
    with pytest.raises(SystemExit) as exit_info:
        cli.main(argv)
    assert exit_info.value.code == 2

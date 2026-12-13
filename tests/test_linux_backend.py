from __future__ import annotations

import pytest

from hotspot_share.config import HotspotSettings
from hotspot_share.errors import HotspotError
from hotspot_share.models import Phone
from hotspot_share.phones import ANDROID
from hotspot_share.platforms.linux import networkmanager as nm
from hotspot_share.platforms.linux.backend import CONNECTION_NAME, LinuxHotspotBackend

from fakes import FakeNetworkManagerBus, ethernet_settings

ETHERNET_TYPE = 1


@pytest.fixture
def bus() -> FakeNetworkManagerBus:
    bus = FakeNetworkManagerBus()
    eth = bus.add_device("eth0", ETHERNET_TYPE)
    bus.add_device("wlan0")
    bus.add_device("wlan1")
    bus.primary = bus.activate(bus.add_connection(ethernet_settings("Wired")), (eth,))
    return bus


def backend(bus, sleeps=None, stations=lambda interface: 2, phones=None, **settings) -> LinuxHotspotBackend:
    settings = {"ssid": "Demo", "password": "password", **settings}
    return LinuxHotspotBackend(
        HotspotSettings(**settings),
        nm.NetworkManager(bus),
        station_count=stations,
        identify_phone=(phones or {}).get,
        sleep=(sleeps.append if sleeps is not None else lambda _: None),
    )


def hotspot_connection(bus) -> dict:
    (settings,) = [s for s in bus.connections.values() if s["connection"]["id"][1] == CONNECTION_NAME]
    return settings


def test_list_transmitters_only_returns_wifi(bus) -> None:
    assert [t.name for t in backend(bus).list_transmitters()] == ["wlan0", "wlan1"]


def test_list_sources_marks_primary_and_skips_hotspot(bus) -> None:
    backend(bus).start()
    (source,) = backend(bus).list_sources()
    assert (source.name, source.adapter, source.connected, source.primary) == ("Wired", "eth0", True, True)
    assert source.phone is None


def test_list_sources_labels_phones_by_their_interface(bus) -> None:
    usb0 = bus.add_device("usb0", ETHERNET_TYPE)
    bus.activate(bus.add_connection(ethernet_settings("Pixel")), (usb0,))
    phones = {"usb0": Phone(ANDROID, "Pixel 6")}
    sources = {s.name: s.phone for s in backend(bus, phones=phones).list_sources()}
    assert sources == {"Wired": None, "Pixel": Phone(ANDROID, "Pixel 6")}


def test_driver_statuses_cover_iphone_and_android(bus, monkeypatch) -> None:
    from hotspot_share.models import DriverStatus
    from hotspot_share.platforms.linux import backend as linux

    monkeypatch.setattr(linux.iphone, "status", lambda: DriverStatus(True, "ipheth"))
    monkeypatch.setattr(linux.phones, "android_status", lambda: DriverStatus(True, "rndis_host", device=ANDROID))
    assert [s.device for s in backend(bus).driver_statuses()] == ["iPhone", ANDROID]


def test_start_uses_first_wifi_card_by_default(bus) -> None:
    assert backend(bus).start() is True

    settings = hotspot_connection(bus)
    assert settings["connection"]["interface-name"] == ("s", "wlan0")
    assert settings["802-11-wireless"]["ssid"] == ("ay", b"Demo")
    assert settings["802-11-wireless"]["mode"] == ("s", "ap")
    assert settings["802-11-wireless"]["band"] == ("s", "bg")
    assert settings["802-11-wireless-security"]["psk"] == ("s", "password")
    assert settings["ipv4"]["method"] == ("s", "shared")


def test_start_honours_interface_case_insensitively(bus) -> None:
    backend(bus, interface="WLAN1").start()
    assert hotspot_connection(bus)["connection"]["interface-name"] == ("s", "wlan1")


def test_start_with_unknown_interface_lists_cards(bus) -> None:
    with pytest.raises(HotspotError, match="Available: wlan0, wlan1"):
        backend(bus, interface="wlan9").start()
    assert "AddAndActivateConnection" not in bus.methods()


def test_start_without_wifi_cards(bus) -> None:
    bus.devices = {p: d for p, d in bus.devices.items() if d["DeviceType"] != nm.DEVICE_TYPE_WIFI}
    with pytest.raises(HotspotError, match="No Wi-Fi card"):
        backend(bus).start()


def test_start_recreates_previous_profile(bus) -> None:
    stale = bus.add_connection({"connection": {"id": ("s", CONNECTION_NAME)}})
    backend(bus).start()
    assert stale not in bus.connections
    assert bus.methods().index("Delete") < bus.methods().index("AddAndActivateConnection")


def test_start_is_idempotent(bus) -> None:
    backend(bus).start()
    assert backend(bus).start() is False
    assert bus.methods().count("AddAndActivateConnection") == 1


def test_start_waits_for_activation(bus) -> None:
    bus.activation_states = [nm.ACTIVE_STATE_ACTIVATING, nm.ACTIVE_STATE_ACTIVATING, nm.ACTIVE_STATE_ACTIVATED]
    sleeps: list[float] = []
    backend(bus, sleeps=sleeps).start()
    assert sleeps == [0.5, 0.5]


def test_start_reports_failed_activation(bus) -> None:
    bus.activation_states = [nm.ACTIVE_STATE_DEACTIVATED]
    with pytest.raises(HotspotError, match="AP mode"):
        backend(bus).start()


def test_start_times_out(bus) -> None:
    bus.activation_states = []
    with pytest.raises(HotspotError, match="Timed out"):
        backend(bus).start()


def test_source_must_be_default_route(bus) -> None:
    usb = bus.add_device("usb0", ETHERNET_TYPE)
    bus.activate(bus.add_connection(ethernet_settings("iPhone USB")), (usb,))

    with pytest.raises(HotspotError, match=r"not the default route \(primary: Wired\)"):
        backend(bus, source="iphone usb").start()
    backend(bus, source="eth0").start()  # by device name


def test_source_cannot_be_the_transmitter(bus) -> None:
    bus.primary = bus.activate(bus.add_connection(ethernet_settings("Home Wi-Fi")), ("/org/freedesktop/NetworkManager/Devices/2",), type_="802-11-wireless")
    with pytest.raises(HotspotError, match="source's own device"):
        backend(bus, source="Home Wi-Fi").start()


def test_unknown_source_lists_candidates(bus) -> None:
    with pytest.raises(HotspotError, match=r"Available: Wired \(eth0\)"):
        backend(bus, source="nope").start()


def test_stop(bus) -> None:
    assert backend(bus).stop() is False
    backend(bus).start()
    assert backend(bus).stop() is True
    assert backend(bus).status().active is False


def test_status_reports_ssid_device_and_clients(bus) -> None:
    backend(bus, interface="wlan1").start()
    status = backend(bus, stations=lambda interface: {"wlan1": 3}[interface]).status()
    assert (status.active, status.ssid, status.transmitter, status.clients) == (True, "Demo", "wlan1", 3)


def test_status_survives_netlink_errors(bus) -> None:
    backend(bus).start()

    def fail(interface: str) -> int:
        raise PermissionError(1, "Operation not permitted")

    assert backend(bus, stations=fail).status().clients is None


def test_install_driver_never_downloads_on_linux(bus, monkeypatch) -> None:
    from hotspot_share.models import DriverStatus
    from hotspot_share.platforms.linux import backend as linux

    monkeypatch.setattr(linux.iphone, "status", lambda: DriverStatus(False, "ipheth", hints=("usbmuxd missing",)))
    with pytest.raises(HotspotError, match="nothing to download. usbmuxd missing"):
        backend(bus).install_driver(force=False, progress=print)

    monkeypatch.setattr(linux.iphone, "status", lambda: DriverStatus(True, "ipheth"))
    assert "nothing to download" in backend(bus).install_driver(force=False, progress=print)

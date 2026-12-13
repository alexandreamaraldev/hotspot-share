"""Windows backend logic with WinRT replaced by fakes (requires the winrt wheels)."""

from __future__ import annotations

import sys
from types import SimpleNamespace
from unittest.mock import MagicMock, patch

import pytest

pytestmark = pytest.mark.skipif(sys.platform != "win32", reason="WinRT is Windows-only")

if sys.platform == "win32":
    from winrt.windows.networking.connectivity import NetworkConnectivityLevel
    from winrt.windows.networking.networkoperators import (
        TetheringCapability,
        TetheringOperationalState,
        TetheringOperationStatus,
    )

    from hotspot_share.platforms.windows import backend as win
    from hotspot_share.platforms.windows.network import AdapterInfo, get_network_adapters

from hotspot_share.config import HotspotSettings
from hotspot_share.errors import HotspotError

WIFI = "0f32332e-bbf1-4224-a3a7-c3157f45de75"
WIFI2 = "11111111-2222-3333-4444-555555555555"
USB = "c2e54dec-e50e-4ff9-8559-ed50176f8474"
PHONE_SERIAL = "0000810100012D542E28801E"


def adapter(guid: str):
    return SimpleNamespace(network_adapter_id=guid.upper())


def profile(name: str, guid: str | None, level):
    return SimpleNamespace(
        profile_name=name,
        network_adapter=adapter(guid) if guid else None,
        get_network_connectivity_level=lambda: level,
    )


class AsyncResult:
    def __init__(self, value):
        self.value = value

    def __await__(self):
        if False:
            yield
        return self.value


@pytest.fixture
def winrt():
    internet = profile("iPhone", USB, NetworkConnectivityLevel.INTERNET_ACCESS)
    profiles = [
        profile("Home", WIFI, NetworkConnectivityLevel.NONE),
        internet,
        profile("Stale", None, NetworkConnectivityLevel.NONE),
    ]
    names = {
        WIFI: AdapterInfo("{%s}" % WIFI.upper(), "Wi-Fi", "Intel AX201", 71, 1, 1),
        WIFI2: AdapterInfo("{%s}" % WIFI2.upper(), "Wi-Fi 2", "Realtek USB", 71, 2, 1),
        USB: AdapterInfo("{%s}" % USB.upper(), "Ethernet 3", "Apple Mobile Device", 6, 3, 1),
    }
    wifi = [SimpleNamespace(network_adapter=adapter(WIFI)), SimpleNamespace(network_adapter=adapter(WIFI2))]

    manager = MagicMock()
    manager.tethering_operational_state = TetheringOperationalState.OFF
    manager.client_count, manager.max_client_count = 2, 8
    manager.get_current_access_point_configuration.return_value = SimpleNamespace(ssid="Demo")
    ok = SimpleNamespace(status=TetheringOperationStatus.SUCCESS, additional_error_message="")
    manager.configure_access_point_async.return_value = AsyncResult(None)
    manager.start_tethering_async.return_value = AsyncResult(ok)
    manager.stop_tethering_async.return_value = AsyncResult(ok)

    tethering = MagicMock()
    tethering.get_tethering_capability_from_connection_profile.return_value = TetheringCapability.ENABLED
    tethering.create_from_connection_profile.return_value = manager

    with patch.object(win.network, "adapters_by_guid", return_value=names), \
         patch.object(win.usbmux, "connected_devices", return_value=[win.usbmux.Device(PHONE_SERIAL, "Pedro")]), \
         patch.object(win.pnp, "apple_usb_serial", return_value=PHONE_SERIAL), \
         patch.object(win.NetworkInformation, "get_internet_connection_profile", return_value=internet), \
         patch.object(win.NetworkInformation, "get_connection_profiles", return_value=profiles), \
         patch.object(win.WiFiAdapter, "find_all_adapters_async", return_value=AsyncResult(wifi)), \
         patch.object(win, "NetworkOperatorTetheringManager", tethering), \
         patch.object(win, "NetworkOperatorTetheringAccessPointConfiguration", SimpleNamespace):
        yield SimpleNamespace(manager=manager, tethering=tethering, profiles=profiles, wifi=wifi)


def make(**settings):
    return win.WindowsHotspotBackend(HotspotSettings(**{"ssid": "Demo", "password": "password", **settings}))


def selected(winrt):
    source, transmitter = winrt.tethering.create_from_connection_profile.call_args.args
    return source.profile_name, transmitter.network_adapter_id.lower()


def test_list_transmitters_uses_friendly_names(winrt) -> None:
    assert [(t.name, t.description, t.id) for t in make().list_transmitters()] == [
        ("Wi-Fi", "Intel AX201", WIFI),
        ("Wi-Fi 2", "Realtek USB", WIFI2),
    ]


def test_list_sources_skips_unbound_profiles(winrt) -> None:
    sources = make().list_sources()
    assert [(s.name, s.adapter, s.connected, s.primary, s.device) for s in sources] == [
        ("Home", "Wi-Fi", False, False, None),
        ("iPhone", "Ethernet 3", True, True, "iPhone"),
    ]
    assert [s.device_name for s in sources] == [None, "Pedro"]


def two_phones(winrt, ana_serial: str | None):
    """A second Apple adapter next to the fixture's, with its own phone."""
    ana = "99999999-8888-7777-6666-555555555555"
    names = dict(win.network.adapters_by_guid())
    names[ana] = AdapterInfo("{%s}" % ana.upper(), "Ethernet 4", "Apple Mobile Device Ethernet", 6, 4, 1)
    serials = {"{%s}" % USB.upper(): PHONE_SERIAL, "{%s}" % ana.upper(): ana_serial}
    winrt.profiles.append(profile("Ethernet 4", ana, NetworkConnectivityLevel.INTERNET_ACCESS))
    return (
        patch.object(win.network, "adapters_by_guid", return_value=names),
        patch.object(win.pnp, "apple_usb_serial", side_effect=lambda adapter_id: serials[adapter_id]),
        patch.object(
            win.usbmux,
            "connected_devices",
            return_value=[win.usbmux.Device("ANA0001", "Ana"), win.usbmux.Device(PHONE_SERIAL, "Pedro")],
        ),
    )


def test_each_adapter_gets_the_name_of_its_own_phone(winrt) -> None:
    # usbmuxd lists Ana first, but the serials say which adapter is whose.
    names, serial, devices = two_phones(winrt, "ANA0001")
    with names, serial, devices:
        named = {s.adapter: s.device_name for s in make().list_sources()}
    assert named == {"Wi-Fi": None, "Ethernet 3": "Pedro", "Ethernet 4": "Ana"}


def test_unmatched_serials_leave_the_name_out_with_several_phones(winrt) -> None:
    names, serial, devices = two_phones(winrt, None)
    with names, serial, devices:
        named = {s.adapter: s.device_name for s in make().list_sources()}
    assert named["Ethernet 4"] is None  # never guess between phones


def test_lone_phone_is_paired_even_without_a_readable_serial(winrt) -> None:
    with patch.object(win.pnp, "apple_usb_serial", return_value=None):
        assert [s.device_name for s in make().list_sources()] == [None, "Pedro"]


def test_source_can_be_chosen_by_the_phone_name(winrt) -> None:
    winrt.profiles.append(profile("Pedro", WIFI, NetworkConnectivityLevel.NONE))  # its own Wi-Fi hotspot
    make(source="pedro").start()
    assert selected(winrt) == ("iPhone", WIFI)  # the USB connection, not the Wi-Fi profile


def test_source_by_connection_name_still_works(winrt) -> None:
    make(source="Ethernet 3").start()
    assert selected(winrt) == ("iPhone", WIFI)


def test_defaults_to_internet_profile_and_first_adapter(winrt) -> None:
    assert make().start() is True
    assert selected(winrt) == ("iPhone", WIFI)
    configuration = winrt.manager.configure_access_point_async.call_args.args[0]
    assert (configuration.ssid, configuration.passphrase) == ("Demo", "password")
    assert configuration.band == win.TetheringWiFiBand.TWO_POINT_FOUR_GIGAHERTZ


@pytest.mark.parametrize("interface", ["wi-fi 2", "realtek usb", "{%s}" % WIFI2.upper()])
def test_transmitter_selection(winrt, interface: str) -> None:
    make(interface=interface).start()
    assert selected(winrt)[1] == WIFI2


@pytest.mark.parametrize("source", ["iphone", "Ethernet 3", USB])
def test_source_selection(winrt, source: str) -> None:
    make(source=source, interface="Wi-Fi 2").start()
    assert selected(winrt) == ("iPhone", WIFI2)


def test_disconnected_source_is_rejected(winrt) -> None:
    with pytest.raises(HotspotError, match="'Home' has no internet"):
        make(source="home").start()


def test_unknown_adapter_lists_candidates(winrt) -> None:
    with pytest.raises(HotspotError, match="Available: Wi-Fi, Wi-Fi 2"):
        make(interface="nope").start()


def test_no_internet_profile(winrt) -> None:
    with patch.object(win.NetworkInformation, "get_internet_connection_profile", return_value=None):
        with pytest.raises(HotspotError, match="No internet connection"):
            make().start()


def test_no_wifi_adapters(winrt) -> None:
    with patch.object(win.WiFiAdapter, "find_all_adapters_async", return_value=AsyncResult([])):
        with pytest.raises(HotspotError, match="No Wi-Fi adapters"):
            make().start()


def test_tethering_capability_is_checked(winrt) -> None:
    winrt.tethering.get_tethering_capability_from_connection_profile.return_value = (
        TetheringCapability.DISABLED_BY_GROUP_POLICY
    )
    with pytest.raises(HotspotError, match="DISABLED_BY_GROUP_POLICY"):
        make().start()


def test_start_is_idempotent(winrt) -> None:
    winrt.manager.tethering_operational_state = TetheringOperationalState.ON
    assert make().start() is False
    winrt.manager.start_tethering_async.assert_not_called()


def test_start_failure_reports_status_name(winrt) -> None:
    winrt.manager.start_tethering_async.return_value = AsyncResult(
        SimpleNamespace(status=TetheringOperationStatus.WI_FI_DEVICE_OFF, additional_error_message="radio off")
    )
    with pytest.raises(HotspotError, match="WI_FI_DEVICE_OFF radio off"):
        make().start()


def test_stop(winrt) -> None:
    assert make().stop() is False
    winrt.manager.tethering_operational_state = TetheringOperationalState.ON
    assert make().stop() is True


def test_status(winrt) -> None:
    assert make().status().active is False
    winrt.manager.tethering_operational_state = TetheringOperationalState.ON
    status = make().status()
    assert (status.ssid, status.transmitter, status.clients, status.max_clients) == ("Demo", "Wi-Fi", 2, 8)


def test_iphlpapi_errors_become_hotspot_errors(winrt) -> None:
    with patch.object(win.network, "adapters_by_guid", side_effect=OSError(87, "bad")):
        with pytest.raises(HotspotError, match="GetAdaptersAddresses"):
            make().list_sources()


def test_get_network_adapters_against_real_iphlpapi() -> None:
    adapters = get_network_adapters()
    assert any(a.name == "Loopback Pseudo-Interface 1" or a.interface_type == 24 for a in adapters)


def test_stop_works_after_source_loses_internet(winrt) -> None:
    winrt.manager.tethering_operational_state = TetheringOperationalState.ON
    winrt.tethering.get_tethering_capability_from_connection_profile.return_value = TetheringCapability.DISABLED_DUE_TO_UNKNOWN_CAUSE
    assert make(source="home").stop() is True
    assert selected(winrt)[0] == "Home"


def test_stop_and_status_fall_back_when_source_is_gone(winrt) -> None:
    winrt.manager.tethering_operational_state = TetheringOperationalState.ON
    with patch.object(win.NetworkInformation, "get_internet_connection_profile", return_value=None):
        assert make(source="unplugged iphone").status().active is True
        assert make(source="unplugged iphone").stop() is True
    assert selected(winrt)[0] == "Home"


def test_start_still_rejects_missing_source(winrt) -> None:
    with pytest.raises(HotspotError, match="not found"):
        make(source="unplugged iphone").start()


def test_driver_status(winrt) -> None:
    with patch.object(win.iphone, "installed_version", return_value=None):
        status = make().driver_status()
        assert (status.installed, status.hints) == (False, ("Run: hotspot-share driver --install",))
    with patch.object(win.iphone, "installed_version", return_value="19.4.0.10"):
        assert make().driver_status().version == "19.4.0.10"


@pytest.mark.parametrize(("version", "hinted"), [(None, True), ("19.4.0.10", False)])
def test_no_internet_error_hints_at_driver(winrt, version, hinted: bool) -> None:
    with patch.object(win.NetworkInformation, "get_internet_connection_profile", return_value=None), \
         patch.object(win.iphone, "installed_version", return_value=version):
        with pytest.raises(HotspotError) as error:
            make().start()
    assert ("driver --install" in str(error.value)) is hinted


def test_install_driver_wraps_os_errors(winrt) -> None:
    with patch.object(win.iphone, "install", side_effect=OSError(5, "denied")):
        with pytest.raises(HotspotError, match="Driver installation failed"):
            make().install_driver(force=False, progress=print)

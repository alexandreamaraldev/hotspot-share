from __future__ import annotations

import pytest

from hotspot_share.platforms.linux import networkmanager as nm


def test_hotspot_settings_use_wpa2_only() -> None:
    settings = nm.hotspot_settings("hs", "wlan0", "Café", "password")
    security = settings["802-11-wireless-security"]
    assert security["key-mgmt"] == ("s", "wpa-psk")
    assert security["proto"] == ("as", ["rsn"])
    assert settings["802-11-wireless"]["ssid"] == ("ay", "Café".encode())
    assert settings["connection"]["autoconnect"] == ("b", False)


def test_hotspot_settings_serialise_as_dbus_signature() -> None:
    jeepney = pytest.importorskip("jeepney")
    address = jeepney.DBusAddress(nm.NM_PATH, bus_name=nm.NM_BUS, interface=nm.NM_IFACE)
    message = jeepney.new_method_call(
        address,
        "AddAndActivateConnection",
        "a{sa{sv}}oo",
        (nm.hotspot_settings("hs", "wlan0", "Demo", "password"), "/dev/1", "/"),
    )
    assert message.serialise(serial=1)

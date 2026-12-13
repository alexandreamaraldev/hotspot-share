"""Recognizing phones among Windows adapters, with realistic adapter and USB data."""

from __future__ import annotations

import sys
from pathlib import Path
from unittest.mock import patch

import pytest

from hotspot_share import usbmux
from hotspot_share.models import Phone
from hotspot_share.phones import ANDROID, IPHONE

if sys.platform != "win32":
    # The module builds Windows adapter objects at import time, so it cannot even be collected elsewhere.
    pytest.skip("Windows-only APIs", allow_module_level=True)

from hotspot_share.platforms.windows import phones, pnp
from hotspot_share.platforms.windows.network import AdapterInfo


@pytest.mark.parametrize(
    ("description", "expected"),
    [
        ("Apple Mobile Device Ethernet", IPHONE),
        ("Remote NDIS based Internet Sharing Device", ANDROID),  # Windows' generic name
        ("Remote NDIS Compatible Device", ANDROID),
        ("SAMSUNG Mobile USB Remote NDIS Network Device", ANDROID),
        ("USB Ethernet/RNDIS Gadget", ANDROID),
        ("Realtek PCIe GbE Family Controller", None),
        ("ASIX AX88179 USB 3.0 to Gigabit Ethernet Adapter", None),
        ("Microsoft Wi-Fi Direct Virtual Adapter", None),
        ("Realtek 8852BE Wireless LAN WiFi 6 PCI-E NIC", None),
        ("Bluetooth Device (Personal Area Network)", None),
    ],
)
def test_kind_from_the_adapter_description(description: str, expected) -> None:
    assert phones.kind(description) == expected


def adapter(guid: str, name: str, description: str) -> AdapterInfo:
    return AdapterInfo("{%s}" % guid.upper(), name, description, 6, 1, 1)


APPLE = "11111111-1111-1111-1111-111111111111"
PIXEL = "22222222-2222-2222-2222-222222222222"
LAN = "33333333-3333-3333-3333-333333333333"
ADAPTERS = {
    APPLE: adapter(APPLE, "Ethernet", "Apple Mobile Device Ethernet"),
    PIXEL: adapter(PIXEL, "Ethernet 2", "Remote NDIS based Internet Sharing Device"),
    LAN: adapter(LAN, "Ethernet 3", "Realtek PCIe GbE Family Controller"),
}


def test_identify_names_each_phone() -> None:
    with patch.object(phones.usbmux, "connected_devices", return_value=[usbmux.Device("ABC", "Pedro's iPhone")]), \
         patch.object(phones.pnp, "apple_usb_serial", return_value="ABC"), \
         patch.object(phones.pnp, "usb_product", return_value="Pixel 6"):
        found = phones.identify(ADAPTERS)
    assert found == {APPLE: Phone(IPHONE, "Pedro's iPhone"), PIXEL: Phone(ANDROID, "Pixel 6")}


def test_identify_does_not_ask_usbmuxd_without_an_iphone() -> None:
    only_android = {PIXEL: ADAPTERS[PIXEL], LAN: ADAPTERS[LAN]}
    with patch.object(phones.usbmux, "connected_devices", side_effect=AssertionError("no iPhone here")), \
         patch.object(phones.pnp, "usb_product", return_value="Pixel 6"):
        assert phones.identify(only_android) == {PIXEL: Phone(ANDROID, "Pixel 6")}


# -- the USB device behind an adapter (registry + cfgmgr32 faked, real strings) --

PIXEL_RNDIS_INTERFACE = "USB\\VID_18D1&PID_4EE3&MI_00\\7&2B1A4C0&0&0000"
PIXEL_COMPOSITE = "USB\\VID_18D1&PID_4EE3\\1A2B3C4D5E6F"
SAMSUNG_RNDIS_ONLY = "USB\\VID_04E8&PID_6863\\R58M123ABCD"
IPHONE_INTERFACE = "USB\\VID_05AC&PID_12A8&MI_02\\9&30B36D8D&0&0002"
IPHONE_COMPOSITE = "USB\\VID_05AC&PID_12A8\\0000810100012D542E28801E"


def fake_pnp(monkeypatch, instance: str | None, parent: str | None = None, product: str | None = None) -> None:
    monkeypatch.setattr(pnp, "pnp_instance_id", lambda adapter_id: instance)
    monkeypatch.setattr(pnp, "parent_instance_id", lambda instance_id: parent)
    monkeypatch.setattr(pnp, "string_property", lambda instance_id, key: product if instance_id in (parent, instance) else None)


def test_composite_device_is_the_parent_of_the_adapter_interface(monkeypatch) -> None:
    fake_pnp(monkeypatch, PIXEL_RNDIS_INTERFACE, PIXEL_COMPOSITE, "Pixel 6")
    assert pnp.usb_device_id("{x}") == PIXEL_COMPOSITE
    assert pnp.usb_serial("{x}") == ("VID_18D1", "1A2B3C4D5E6F")
    assert pnp.usb_product("{x}") == "Pixel 6"
    assert pnp.apple_usb_serial("{x}") is None  # a Google device


def test_rndis_only_phone_is_its_own_device(monkeypatch) -> None:
    # No composite: the adapter's instance is the USB device, so no parent is looked up.
    fake_pnp(monkeypatch, SAMSUNG_RNDIS_ONLY, parent=None, product="SAMSUNG_Android")
    assert pnp.usb_device_id("{x}") == SAMSUNG_RNDIS_ONLY
    assert pnp.usb_product("{x}") == "SAMSUNG_Android"


def test_iphone_serial_comes_from_the_parent(monkeypatch) -> None:
    fake_pnp(monkeypatch, IPHONE_INTERFACE, IPHONE_COMPOSITE, "iPhone")
    assert pnp.apple_usb_serial("{x}") == "0000810100012D542E28801E"


@pytest.mark.parametrize("instance", [None, "PCI\\VEN_8086&DEV_2723\\4&1&0&00E0", "ROOT\\NET\\0000"])
def test_adapters_that_are_not_usb_have_no_usb_device(monkeypatch, instance) -> None:
    fake_pnp(monkeypatch, instance, "PCI\\parent")
    assert pnp.usb_device_id("{x}") is None
    assert pnp.usb_product("{x}") is None
    assert pnp.apple_usb_serial("{x}") is None


def test_unreadable_product_is_none(monkeypatch) -> None:
    fake_pnp(monkeypatch, PIXEL_RNDIS_INTERFACE, PIXEL_COMPOSITE, product=None)
    assert pnp.usb_product("{x}") is None


def test_product_is_sanitized(monkeypatch) -> None:
    fake_pnp(monkeypatch, PIXEL_RNDIS_INTERFACE, PIXEL_COMPOSITE, "\x1b[2JPixel\n6")
    assert pnp.usb_product("{x}") == "[2JPixel6"


def test_unknown_adapter_has_no_pnp_device() -> None:
    assert pnp.apple_usb_serial("{00000000-0000-0000-0000-000000000000}") is None
    assert pnp.usb_product("{00000000-0000-0000-0000-000000000000}") is None


def test_real_device_property_lookup_of_a_missing_device() -> None:
    assert pnp.string_property("USB\\VID_0000&PID_0000\\does-not-exist", pnp.BUS_REPORTED_DEVICE_DESC) is None


# -- the Android line of `driver` --------------------------------------------

def windows_dir(tmp_path: Path, *, rndis: bool = True) -> Path:
    (tmp_path / "INF").mkdir()
    if rndis:
        (tmp_path / "INF" / phones.RNDIS_DRIVER).write_text("")
    return tmp_path


def test_android_status_lists_the_connected_phone(tmp_path: Path) -> None:
    with patch.object(phones.pnp, "usb_product", return_value="Pixel 6"):
        status = phones.android_status(ADAPTERS, windows_dir(tmp_path))
    assert (status.device, status.installed, status.hints) == (ANDROID, True, ())
    assert status.detail == "Pixel 6 connected as Ethernet 2"


def test_android_status_tells_how_to_plug_the_phone(tmp_path: Path) -> None:
    status = phones.android_status({LAN: ADAPTERS[LAN]}, windows_dir(tmp_path))
    assert status.installed and status.detail is None
    assert "turn on USB tethering" in status.hints[0]


def test_android_status_when_windows_lacks_rndis(tmp_path: Path) -> None:
    status = phones.android_status({}, windows_dir(tmp_path, rndis=False))
    assert not status.installed
    assert "netrndis.inf is missing" in status.hints[0]

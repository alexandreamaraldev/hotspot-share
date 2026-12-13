"""Phones recognized from a fake sysfs, laid out like a real Linux machine."""

from __future__ import annotations

from pathlib import Path

from hotspot_share.models import Phone
from hotspot_share.phones import ANDROID, IPHONE
from hotspot_share.platforms.linux import phones

RELEASE = "6.8.0-test"


def add_interface(root: Path, interface: str, driver: str | None, product: str | None = None) -> None:
    """``/sys/class/net/<if>/device`` is the USB interface; ``device/../product`` the USB device's."""
    device = root / "sys/class/net" / interface / "device"
    device.mkdir(parents=True)
    if driver:
        (device / "uevent").write_text(f"DRIVER={driver}\nPRODUCT=18d1/4ee3/410\nINTERFACE=224/1/3\n")
    if product is not None:
        (root / "sys/class/net" / interface / "product").write_text(product + "\n")


def modules(root: Path, dep: str = "") -> None:
    directory = root / "lib/modules" / RELEASE
    directory.mkdir(parents=True)
    (directory / "modules.dep").write_text(dep)
    (directory / "modules.builtin").write_text("")


def test_android_is_recognized_by_rndis_host_and_named_by_its_usb_product(tmp_path: Path) -> None:
    add_interface(tmp_path, "usb0", "rndis_host", "Pixel 6")
    assert phones.identify("usb0", tmp_path) == Phone(ANDROID, "Pixel 6")


def test_iphone_is_recognized_by_ipheth_without_a_name(tmp_path: Path) -> None:
    add_interface(tmp_path, "eth1", "ipheth", "iPhone")
    assert phones.identify("eth1", tmp_path) == Phone(IPHONE)  # its real name needs usbmuxd


def test_other_devices_are_not_phones(tmp_path: Path) -> None:
    add_interface(tmp_path, "enp3s0", "r8169")
    add_interface(tmp_path, "lo", None)
    assert phones.identify("enp3s0", tmp_path) is None
    assert phones.identify("lo", tmp_path) is None
    assert phones.identify("wlan0", tmp_path) is None  # no sysfs entry at all


def test_android_without_a_product_file_is_still_labelled(tmp_path: Path) -> None:
    add_interface(tmp_path, "usb0", "rndis_host")
    assert phones.identify("usb0", tmp_path) == Phone(ANDROID)


def test_product_name_is_sanitized(tmp_path: Path) -> None:
    add_interface(tmp_path, "usb0", "rndis_host", "\x1b[2JPixel 6")
    assert phones.identify("usb0", tmp_path).name == "[2JPixel 6"


def test_connected_lists_every_phone(tmp_path: Path) -> None:
    add_interface(tmp_path, "enp3s0", "r8169")
    add_interface(tmp_path, "usb0", "rndis_host", "Pixel 6")
    add_interface(tmp_path, "eth1", "ipheth")
    assert phones.connected(tmp_path) == [("eth1", Phone(IPHONE)), ("usb0", Phone(ANDROID, "Pixel 6"))]
    assert phones.connected(tmp_path / "nowhere") == []


def test_android_status_with_a_phone_plugged_in(tmp_path: Path) -> None:
    modules(tmp_path, "kernel/drivers/net/usb/rndis_host.ko.zst: kernel/drivers/net/usb/cdc_ether.ko.zst\n")
    add_interface(tmp_path, "usb0", "rndis_host", "Pixel 6")
    status = phones.android_status(tmp_path, RELEASE)
    assert (status.device, status.installed, status.hints) == (ANDROID, True, ())
    assert status.detail == "Pixel 6 connected as usb0"


def test_android_status_explains_how_to_connect(tmp_path: Path) -> None:
    modules(tmp_path, "kernel/drivers/net/usb/rndis_host.ko.zst:\n")
    status = phones.android_status(tmp_path, RELEASE)
    assert status.installed and status.detail is None
    assert "turn on USB tethering" in status.hints[0]


def test_android_status_when_the_module_is_missing(tmp_path: Path) -> None:
    modules(tmp_path)
    status = phones.android_status(tmp_path, RELEASE)
    assert not status.installed
    assert "rndis_host kernel module missing" in status.hints[0]

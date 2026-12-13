"""Recognize the phones plugged in over USB among the Windows network adapters.

Windows calls their connection ``Ethernet`` or ``Ethernet 2``, whatever the phone.
What gives them away is the adapter description, which comes from the driver:

* iPhone: Apple's driver creates "Apple Mobile Device Ethernet".
* Android: USB tethering is RNDIS, which Windows lists as "Remote NDIS based
  Internet Sharing Device", "Remote NDIS Compatible Device", "USB Ethernet/RNDIS
  Gadget" and the like.
"""

from __future__ import annotations

import os
import re
from pathlib import Path

from ... import usbmux
from ...models import DriverStatus, Phone
from ...phones import ANDROID, IPHONE
from . import network, pnp

RNDIS_DRIVER = "netrndis.inf"  # Windows ships it in %SystemRoot%\INF since Windows 7
ANDROID_TIP = (
    "No Android phone found. Plug it in and turn on USB tethering "
    "(usually Settings > Network & internet > Hotspot & tethering)."
)
APPLE_ADAPTER = re.compile(r"^Apple Mobile Device", re.IGNORECASE)
RNDIS_ADAPTER = re.compile(r"\bRNDIS\b|Remote NDIS", re.IGNORECASE)


def kind(adapter_description: str) -> str | None:
    """``IPHONE``, ``ANDROID`` or ``None`` for an ordinary adapter."""
    if APPLE_ADAPTER.search(adapter_description):
        return IPHONE
    if RNDIS_ADAPTER.search(adapter_description):
        return ANDROID
    return None


def identify(adapters: dict[str, network.AdapterInfo]) -> dict[str, Phone]:
    """The phone behind each adapter that is one, by adapter GUID."""
    kinds = {guid: kind(info.description) for guid, info in adapters.items()}
    iphones = {guid: adapters[guid] for guid, found in kinds.items() if found == IPHONE}
    iphone_names = _iphone_names(iphones)

    phones = {}
    for guid, found in kinds.items():
        if found == IPHONE:
            phones[guid] = Phone(IPHONE, iphone_names.get(guid))
        elif found == ANDROID:
            phones[guid] = Phone(ANDROID, pnp.usb_product(adapters[guid].id))
    return phones


def _iphone_names(adapters: dict[str, network.AdapterInfo]) -> dict[str, str]:
    """Name of the iPhone behind each Apple adapter, by adapter GUID.

    The adapter and the phone share the USB serial: Windows has it in the USB
    device behind the adapter, usbmuxd reports it for every phone. A lone phone
    with a lone adapter is paired even when the serial cannot be read; with
    several, nothing is guessed.
    """
    if not adapters:
        return {}
    devices = usbmux.connected_devices()
    by_serial = {device.serial: device.name for device in devices}

    names = {}
    for guid, info in adapters.items():
        serial = pnp.apple_usb_serial(info.id)
        name = by_serial.get(usbmux.normalize_serial(serial)) if serial else None
        if name:
            names[guid] = name
    if not names and len(adapters) == 1 and len(devices) == 1:
        names[next(iter(adapters))] = devices[0].name
    return names


def android_status(adapters: dict[str, network.AdapterInfo], windows_dir: Path | None = None) -> DriverStatus:
    """Android needs no download: Windows has an RNDIS driver, the phone just has to offer it."""
    inf = (windows_dir or Path(os.environ.get("SystemRoot", r"C:\Windows"))) / "INF" / RNDIS_DRIVER
    connected = [
        f"{pnp.usb_product(info.id) or 'Android phone'} connected as {info.name}"
        for info in adapters.values()
        if kind(info.description) == ANDROID
    ]
    hints = []
    if not inf.exists():
        hints.append(f"{RNDIS_DRIVER} is missing from Windows: run Windows Update or install your phone maker's USB driver.")
    if not connected:
        hints.append(ANDROID_TIP)
    return DriverStatus(
        inf.exists(), "RNDIS, built into Windows", hints=tuple(hints), device=ANDROID, detail=", ".join(connected) or None
    )

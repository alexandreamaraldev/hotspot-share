"""Recognize phones tethering over USB from sysfs.

The kernel binds each kind of phone to its own network driver: ``ipheth`` for an
iPhone, ``rndis_host`` for Android's USB tethering. ``device/uevent`` names the
driver and the USB device's ``product`` file holds the name it reports.
"""

from __future__ import annotations

from pathlib import Path

from ...models import DriverStatus, Phone
from ...phones import ANDROID, IPHONE, clean_name
from .kernel import module_available

DRIVERS = {"ipheth": IPHONE, "rndis_host": ANDROID}
ANDROID_MODULE = "rndis_host"
ANDROID_TIP = (
    "No Android phone found. Plug it in and turn on USB tethering "
    "(usually Settings > Network & internet > Hotspot & tethering)."
)


def _read(path: Path) -> str | None:
    try:
        return path.read_text(encoding="utf-8", errors="replace")
    except OSError:
        return None


def identify(interface: str, root: Path = Path("/")) -> Phone | None:
    """The phone behind network ``interface``, ``None`` for any other device."""
    device = root / "sys/class/net" / interface / "device"
    uevent = _read(device / "uevent")
    driver = next((line.partition("=")[2] for line in (uevent or "").splitlines() if line.startswith("DRIVER=")), None)
    kind = DRIVERS.get(driver or "")
    if kind is None:
        return None
    # The iPhone's USB product is just "iPhone"; its real name needs usbmuxd.
    name = clean_name(_read(device / ".." / "product")) if kind == ANDROID else None
    return Phone(kind, name)


def connected(root: Path = Path("/")) -> list[tuple[str, Phone]]:
    """``(interface, phone)`` for every phone currently plugged in."""
    try:
        interfaces = sorted(path.name for path in (root / "sys/class/net").iterdir())
    except OSError:
        return []
    return [(name, phone) for name in interfaces if (phone := identify(name, root))]


def android_status(root: Path = Path("/"), release: str | None = None) -> DriverStatus:
    """Android needs no download: the kernel ships ``rndis_host``."""
    present = module_available(ANDROID_MODULE, root, release)
    plugged = [
        f"{phone.name or 'Android phone'} connected as {interface}"
        for interface, phone in connected(root)
        if phone.kind == ANDROID
    ]
    hints = []
    if not present:
        hints.append(f"{ANDROID_MODULE} kernel module missing: install your distribution's extra kernel modules package.")
    if not plugged:
        hints.append(ANDROID_TIP)
    return DriverStatus(present, ANDROID_MODULE, hints=tuple(hints), device=ANDROID, detail=", ".join(plugged) or None)

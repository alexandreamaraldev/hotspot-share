"""iPhone USB tethering prerequisites on Linux: the in-kernel ipheth driver and usbmuxd.

Nothing is downloaded here: both ship with the kernel / distribution packages.
"""

from __future__ import annotations

import shutil
from collections.abc import Callable
from pathlib import Path

from ...models import DriverStatus
from .kernel import module_available

DRIVER_NAME = "ipheth + usbmuxd"
USBMUXD_PATHS = ("usr/sbin/usbmuxd", "usr/bin/usbmuxd")


def usbmuxd_available(root: Path = Path("/"), which: Callable[[str], str | None] = shutil.which) -> bool:
    return which("usbmuxd") is not None or any((root / path).exists() for path in USBMUXD_PATHS)


def status(root: Path = Path("/"), release: str | None = None, which=shutil.which) -> DriverStatus:
    hints = []
    if not module_available("ipheth", root, release):
        hints.append("ipheth kernel module missing: install your distribution's extra kernel modules package.")
    if not usbmuxd_available(root, which):
        hints.append("usbmuxd missing: install it (apt/dnf/pacman install usbmuxd), then trust the computer on the iPhone.")
    return DriverStatus(installed=not hints, name=DRIVER_NAME, hints=tuple(hints))

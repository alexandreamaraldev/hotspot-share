"""iPhone USB tethering prerequisites on Linux: the in-kernel ipheth driver and usbmuxd.

Nothing is downloaded here: both ship with the kernel / distribution packages.
"""

from __future__ import annotations

import platform
import shutil
from collections.abc import Callable
from pathlib import Path

from ...models import DriverStatus

DRIVER_NAME = "ipheth + usbmuxd"
USBMUXD_PATHS = ("usr/sbin/usbmuxd", "usr/bin/usbmuxd")


def ipheth_available(root: Path = Path("/"), release: str | None = None) -> bool:
    """True when ipheth is loaded, built in, or installed as a module for this kernel."""
    if (root / "sys/module/ipheth").exists():
        return True
    modules = root / "lib/modules" / (release or platform.release())
    for index in ("modules.builtin", "modules.dep"):
        try:
            if "/ipheth.ko" in (modules / index).read_text(encoding="utf-8", errors="replace"):
                return True
        except OSError:
            continue
    return False


def usbmuxd_available(root: Path = Path("/"), which: Callable[[str], str | None] = shutil.which) -> bool:
    return which("usbmuxd") is not None or any((root / path).exists() for path in USBMUXD_PATHS)


def status(root: Path = Path("/"), release: str | None = None, which=shutil.which) -> DriverStatus:
    hints = []
    if not ipheth_available(root, release):
        hints.append("ipheth kernel module missing: install your distribution's extra kernel modules package.")
    if not usbmuxd_available(root, which):
        hints.append("usbmuxd missing: install it (apt/dnf/pacman install usbmuxd), then trust the computer on the iPhone.")
    return DriverStatus(installed=not hints, name=DRIVER_NAME, hints=tuple(hints))

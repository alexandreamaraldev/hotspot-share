"""Backend selection shared by the command-line interface."""

from __future__ import annotations

import sys
from typing import Protocol

from .config import HotspotSettings


class HotspotError(RuntimeError):
    """Raised when the operating system cannot manage the hotspot."""


class HotspotBackend(Protocol):
    """Operations available on every supported operating system."""

    def list_cards(self) -> None: ...

    def start(self) -> None: ...

    def stop(self) -> None: ...

    def status(self) -> None: ...


def get_backend(settings: HotspotSettings) -> HotspotBackend:
    """Create the backend supported by the current operating system."""
    if sys.platform == "win32":
        from .platforms.windows import WindowsHotspotBackend

        return WindowsHotspotBackend(settings)
    if sys.platform.startswith("linux"):
        from .platforms.linux.backend import LinuxHotspotBackend

        return LinuxHotspotBackend(settings)
    raise HotspotError("Unsupported operating system. hotspot-share supports Windows and Linux.")

"""Backend contract and selection for the current operating system."""

from __future__ import annotations

import sys
from collections.abc import Callable
from typing import Protocol

from .config import HotspotSettings
from .errors import HotspotError
from .models import DriverStatus, HotspotStatus, Source, Transmitter

__all__ = ["HotspotBackend", "HotspotError", "get_backend"]


class HotspotBackend(Protocol):
    """Operations available on every supported operating system."""

    def list_transmitters(self) -> list[Transmitter]: ...

    def list_sources(self) -> list[Source]: ...

    def start(self) -> bool:
        """Start the hotspot; return ``False`` when it was already on."""
        ...

    def stop(self) -> bool:
        """Stop the hotspot; return ``False`` when it was already off."""
        ...

    def status(self) -> HotspotStatus: ...

    def driver_statuses(self) -> list[DriverStatus]:
        """Report, per kind of phone, whether what it needs to tether over USB is present."""
        ...

    def install_driver(self, *, force: bool, progress: Callable[[str], None]) -> str | None:
        """Install the iPhone driver where the OS needs one; return an optional note."""
        ...


def get_backend(settings: HotspotSettings, platform: str = sys.platform) -> HotspotBackend:
    """Create the backend supported by ``platform``."""
    if platform == "win32":
        from .platforms.windows import WindowsHotspotBackend

        return WindowsHotspotBackend(settings)
    if platform.startswith("linux"):
        from .platforms.linux import LinuxHotspotBackend

        return LinuxHotspotBackend(settings)
    raise HotspotError("Unsupported operating system. hotspot-share supports Windows and Linux.")

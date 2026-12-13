"""Platform-neutral views of adapters, upstream connections and hotspot state."""

from __future__ import annotations

from dataclasses import dataclass


@dataclass(frozen=True)
class Transmitter:
    """A Wi-Fi adapter able to broadcast the hotspot."""

    name: str
    description: str
    id: str


@dataclass(frozen=True)
class Source:
    """An upstream connection whose internet access can be shared (the receiver)."""

    name: str
    adapter: str
    id: str
    connected: bool
    primary: bool = False
    device: str | None = None  # e.g. "iPhone", when the adapter is a known tethering device
    device_name: str | None = None  # the name the owner gave that device, when it can be read


@dataclass(frozen=True)
class HotspotStatus:
    active: bool
    ssid: str | None = None
    transmitter: str | None = None
    clients: int | None = None
    max_clients: int | None = None


@dataclass(frozen=True)
class DriverStatus:
    """Whether the iPhone USB tethering driver stack is present."""

    installed: bool
    name: str
    version: str | None = None
    hints: tuple[str, ...] = ()

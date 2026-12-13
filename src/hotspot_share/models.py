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
class Phone:
    """A phone tethering over USB: what it is and, when it can be read, what its owner called it."""

    kind: str  # IPHONE or ANDROID
    name: str | None = None


@dataclass(frozen=True)
class Source:
    """An upstream connection whose internet access can be shared (the receiver)."""

    name: str
    adapter: str
    id: str
    connected: bool
    primary: bool = False
    phone: Phone | None = None  # set when the connection is a phone plugged in over USB


@dataclass(frozen=True)
class HotspotStatus:
    active: bool
    ssid: str | None = None
    transmitter: str | None = None
    clients: int | None = None
    max_clients: int | None = None


@dataclass(frozen=True)
class DriverStatus:
    """Whether what a phone needs to tether over USB is present (``device`` says which phone)."""

    installed: bool
    name: str
    version: str | None = None
    hints: tuple[str, ...] = ()
    device: str = "iPhone"
    detail: str | None = None  # e.g. the phones currently connected

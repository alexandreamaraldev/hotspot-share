"""Manage a NetworkManager hotspot profile through D-Bus."""

from __future__ import annotations

import time
from collections.abc import Callable

from ...config import HotspotSettings
from ...errors import HotspotError
from ...models import DriverStatus, HotspotStatus, Phone, Source, Transmitter
from ...selection import find_one
from . import iphone, nl80211, phones
from .networkmanager import (
    ACTIVE_STATE_ACTIVATED,
    ActiveConnection,
    Device,
    JeepneyBus,
    NetworkManager,
    hotspot_settings,
)

CONNECTION_NAME = "hotspot-share"
ACTIVATION_TIMEOUT = 30.0
IGNORED_SOURCE_TYPES = frozenset({"loopback", "bridge", "tun"})


class LinuxHotspotBackend:
    """``interface`` selects the Wi-Fi device; ``source`` must be the primary connection.

    NetworkManager's ``ipv4.method=shared`` masquerades through the default
    route, so the upstream cannot be chosen independently of routing: a
    ``source`` is validated against ``PrimaryConnection`` instead.
    """

    def __init__(
        self,
        settings: HotspotSettings,
        manager: NetworkManager | None = None,
        *,
        station_count: Callable[[str], int] = nl80211.station_count,
        identify_phone: Callable[[str], Phone | None] = phones.identify,
        sleep: Callable[[float], None] = time.sleep,
    ) -> None:
        self.settings = settings
        self._manager = manager
        self._station_count = station_count
        self._identify_phone = identify_phone
        self._sleep = sleep

    @property
    def nm(self) -> NetworkManager:
        if self._manager is None:
            self._manager = NetworkManager(JeepneyBus())
        return self._manager

    # -- public API -------------------------------------------------------

    def list_transmitters(self) -> list[Transmitter]:
        return [_transmitter(device) for device in self.nm.wifi_devices()]

    def list_sources(self) -> list[Source]:
        interfaces = {device.path: device.interface for device in self.nm.devices()}
        primary = self.nm.primary_connection()
        sources = []
        for active in self.nm.active_connections():
            if active.id == CONNECTION_NAME or active.type in IGNORED_SOURCE_TYPES:
                continue
            names = [interfaces.get(path, path) for path in active.devices]
            sources.append(
                Source(
                    name=active.id,
                    adapter=", ".join(names) or "-",
                    id=active.uuid,
                    connected=active.state == ACTIVE_STATE_ACTIVATED,
                    primary=active.path == primary,
                    phone=next((phone for name in names if (phone := self._identify_phone(name))), None),
                )
            )
        return sources

    def start(self) -> bool:
        if self._active_hotspot() is not None:
            return False

        device = self._select_device()
        if self.settings.source:
            self._validate_source(device)

        for path in self.nm.connections_named(CONNECTION_NAME):
            self.nm.delete_connection(path)  # recreate so SSID/password changes apply

        settings = hotspot_settings(
            CONNECTION_NAME, device.interface, self.settings.ssid or "", self.settings.password or ""
        )
        active = self.nm.add_and_activate(settings, device.path)
        self.nm.wait_activated(active, timeout=ACTIVATION_TIMEOUT, sleep=self._sleep)
        return True

    def stop(self) -> bool:
        active = self._active_hotspot()
        if active is None:
            return False
        self.nm.deactivate(active.path)
        return True

    def status(self) -> HotspotStatus:
        active = self._active_hotspot()
        if active is None:
            return HotspotStatus(active=False)

        interfaces = {device.path: device.interface for device in self.nm.devices()}
        interface = next((interfaces[p] for p in active.devices if p in interfaces), None)
        ssid = bytes(self.nm.connection_settings(active.connection)["802-11-wireless"]["ssid"][1])

        clients = None
        if interface is not None:
            try:
                clients = self._station_count(interface)
            except OSError:
                clients = None
        return HotspotStatus(
            active=True,
            ssid=ssid.decode("utf-8", "replace"),
            transmitter=interface,
            clients=clients,
        )

    def driver_statuses(self) -> list[DriverStatus]:
        return [iphone.status(), phones.android_status()]

    def install_driver(self, *, force: bool, progress: Callable[[str], None]) -> str | None:
        status = iphone.status()
        if status.installed:
            return "Linux uses the in-kernel ipheth driver; nothing to download."
        raise HotspotError("Linux uses the in-kernel ipheth driver; nothing to download. " + " ".join(status.hints))

    # -- helpers ----------------------------------------------------------

    def _active_hotspot(self) -> ActiveConnection | None:
        return next((a for a in self.nm.active_connections() if a.id == CONNECTION_NAME), None)

    def _select_device(self) -> Device:
        devices = self.nm.wifi_devices()
        if not devices:
            raise HotspotError("No Wi-Fi card found.")
        if not self.settings.interface:
            return devices[0]
        return find_one(
            devices,
            self.settings.interface,
            kind="Wi-Fi card",
            keys=lambda device: (device.interface,),
            label=lambda device: device.interface,
        )

    def _validate_source(self, transmitter: Device) -> None:
        sources = self.list_sources()
        source = find_one(
            sources,
            self.settings.source or "",
            kind="Source",
            keys=lambda s: (s.name, s.id, *s.adapter.split(", ")),
            label=lambda s: f"{s.name} ({s.adapter})",
        )
        if transmitter.interface in source.adapter.split(", "):
            raise HotspotError(
                f"{transmitter.interface} is the source's own device; pick another Wi-Fi card with --interface."
            )
        if not source.primary:
            primary = next((s.name for s in sources if s.primary), "none")
            raise HotspotError(
                f"Source {source.name!r} is not the default route (primary: {primary}). "
                "NetworkManager shares through the default route; lower the source's "
                "ipv4.route-metric or omit --source."
            )


def _transmitter(device: Device) -> Transmitter:
    return Transmitter(name=device.interface, description="", id=device.path)

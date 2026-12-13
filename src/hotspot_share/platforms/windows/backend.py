"""Manage Windows Mobile Hotspot through the Windows Runtime API."""

from __future__ import annotations

import asyncio
from dataclasses import dataclass
from collections.abc import Callable
from typing import Any

from winrt.windows.devices.wifi import WiFiAdapter
from winrt.windows.networking.connectivity import NetworkConnectivityLevel, NetworkInformation
from winrt.windows.networking.networkoperators import (
    NetworkOperatorTetheringAccessPointConfiguration,
    NetworkOperatorTetheringManager,
    TetheringCapability,
    TetheringOperationalState,
    TetheringOperationStatus,
    TetheringWiFiBand,
)

from ...config import HotspotSettings
from ...errors import HotspotError
from ... import usbmux
from ...models import DriverStatus, HotspotStatus, Source, Transmitter
from ...selection import find_one, fold, normalize_guid
from . import iphone, network, pnp


@dataclass(frozen=True)
class _Candidate:
    """A platform-neutral model paired with the WinRT object it describes."""

    model: Any
    native: Any


class WindowsHotspotBackend:
    """``source`` selects the ConnectionProfile, ``interface`` the target WiFiAdapter."""

    def __init__(self, settings: HotspotSettings) -> None:
        self.settings = settings

    # -- public API -------------------------------------------------------

    def list_transmitters(self) -> list[Transmitter]:
        return [candidate.model for candidate in asyncio.run(self._transmitters())]

    def list_sources(self) -> list[Source]:
        return [candidate.model for candidate in self._sources()]

    def start(self) -> bool:
        return asyncio.run(self._start())

    def stop(self) -> bool:
        return asyncio.run(self._stop())

    def status(self) -> HotspotStatus:
        return asyncio.run(self._status())

    def driver_status(self) -> DriverStatus:
        version = _driver_version()
        hints = () if version else ("Run: hotspot-share driver --install",)
        return DriverStatus(version is not None, iphone.DRIVER_NAME, version, hints)

    def install_driver(self, *, force: bool, progress: Callable[[str], None]) -> str | None:
        try:
            return iphone.install(force=force, progress=progress)
        except OSError as error:
            raise HotspotError(f"Driver installation failed: {error}") from error

    # -- discovery --------------------------------------------------------

    @staticmethod
    def _adapter_names() -> dict[str, network.AdapterInfo]:
        try:
            return network.adapters_by_guid()
        except OSError as error:
            raise HotspotError(f"GetAdaptersAddresses failed: {error}") from error

    async def _transmitters(self) -> list[_Candidate]:
        names = self._adapter_names()
        candidates = []
        for wifi in await WiFiAdapter.find_all_adapters_async():
            guid = normalize_guid(str(wifi.network_adapter.network_adapter_id))
            info = names.get(guid)
            model = Transmitter(
                name=info.name if info else guid,
                description=info.description if info else "",
                id=guid,
            )
            candidates.append(_Candidate(model, wifi.network_adapter))
        return candidates

    def _sources(self) -> list[_Candidate]:
        names = self._adapter_names()
        internet = NetworkInformation.get_internet_connection_profile()
        primary = _profile_key(internet) if internet is not None else None

        phones = _phone_names(names)

        candidates = []
        for profile in NetworkInformation.get_connection_profiles():
            key = _profile_key(profile)
            if key is None:
                continue  # stale profile without a bound adapter
            guid = key[1]
            info = names.get(guid)
            model = Source(
                name=profile.profile_name,
                adapter=info.name if info else guid,
                id=guid,
                connected=profile.get_network_connectivity_level()
                == NetworkConnectivityLevel.INTERNET_ACCESS,
                primary=key == primary,
                device=iphone.device_label(info.description) if info else None,
                device_name=phones.get(guid),
            )
            candidates.append(_Candidate(model, profile))
        return candidates

    # -- selection --------------------------------------------------------

    def _select_source(self, *, strict: bool) -> _Candidate:
        """Resolve the ConnectionProfile the tethering manager is built from.

        ``strict`` (``start``) requires the configured source to exist and have
        internet. ``stop``/``status`` only need *a* bound profile, so they fall
        back to the internet profile or any profile: unplugging the source must
        not prevent turning the hotspot off.
        """
        candidates = self._sources()
        if self.settings.source:
            try:
                selected = _select_by_device_name(candidates, self.settings.source) or find_one(
                    candidates,
                    self.settings.source,
                    kind="Source",
                    keys=lambda c: (c.model.name, c.model.adapter, c.model.id),
                    label=lambda c: f"{c.model.name} ({c.model.adapter})",
                )
            except HotspotError:
                if strict:
                    raise
            else:
                if strict and not selected.model.connected:
                    raise HotspotError(f"Source {selected.model.name!r} has no internet access.")
                return selected

        selected = next((c for c in candidates if c.model.primary), None)
        if selected is None and not strict and candidates:
            selected = candidates[0]
        if selected is None:
            hint = "" if _driver_version() else " iPhone over USB? Run: hotspot-share driver --install"
            raise HotspotError(f"No internet connection found to share. Pass --source.{hint}")
        return selected

    async def _select_transmitter(self) -> _Candidate:
        candidates = await self._transmitters()
        if not candidates:
            raise HotspotError("No Wi-Fi adapters found.")
        if not self.settings.interface:
            return candidates[0]
        return find_one(
            candidates,
            self.settings.interface,
            kind="Wi-Fi adapter",
            keys=lambda c: (c.model.name, c.model.description, c.model.id),
            label=lambda c: c.model.name,
        )

    async def _manager(self, *, strict: bool = False) -> tuple[Any, Transmitter]:
        source = self._select_source(strict=strict)
        transmitter = await self._select_transmitter()

        if strict:
            capability = NetworkOperatorTetheringManager.get_tethering_capability_from_connection_profile(
                source.native
            )
            if capability != TetheringCapability.ENABLED:
                raise HotspotError(
                    f"Mobile Hotspot is unavailable for {source.model.name!r}: {_name(capability)}"
                )
        manager = NetworkOperatorTetheringManager.create_from_connection_profile(
            source.native, transmitter.native
        )
        return manager, transmitter.model

    # -- operations -------------------------------------------------------

    async def _start(self) -> bool:
        manager, _ = await self._manager(strict=True)
        if manager.tethering_operational_state == TetheringOperationalState.ON:
            return False

        configuration = NetworkOperatorTetheringAccessPointConfiguration()
        configuration.ssid = self.settings.ssid or ""
        configuration.passphrase = self.settings.password or ""
        # 2.4 GHz generally offers the widest device compatibility.
        configuration.band = TetheringWiFiBand.TWO_POINT_FOUR_GIGAHERTZ
        await manager.configure_access_point_async(configuration)

        _check(await manager.start_tethering_async(), "start")
        return True

    async def _stop(self) -> bool:
        manager, _ = await self._manager()
        if manager.tethering_operational_state == TetheringOperationalState.OFF:
            return False
        _check(await manager.stop_tethering_async(), "stop")
        return True

    async def _status(self) -> HotspotStatus:
        manager, transmitter = await self._manager()
        if manager.tethering_operational_state != TetheringOperationalState.ON:
            return HotspotStatus(active=False)
        return HotspotStatus(
            active=True,
            ssid=manager.get_current_access_point_configuration().ssid,
            transmitter=transmitter.name,
            clients=manager.client_count,
            max_clients=manager.max_client_count,
        )


def _driver_version() -> str | None:
    try:
        return iphone.installed_version()
    except OSError as error:
        raise HotspotError(f"Cannot query Windows Installer: {error}") from error


def _select_by_device_name(candidates: list[_Candidate], query: str) -> _Candidate | None:
    """The phone called ``query``, preferred over a Wi-Fi profile that shares its name.

    A phone's Personal Hotspot is named after the phone, so the saved Wi-Fi profile
    and the USB connection often carry the same name; ``list`` shows that name for
    the USB one, so that is the one asked for.
    """
    wanted = fold(query)
    matches = [c for c in candidates if c.model.device_name and fold(c.model.device_name) == wanted]
    if len(matches) > 1:
        raise HotspotError(
            f"Source {query!r} is ambiguous: " + ", ".join(f"{c.model.device_name} ({c.model.adapter})" for c in matches)
        )
    return matches[0] if matches else None


def _phone_names(adapters: dict[str, network.AdapterInfo]) -> dict[str, str]:
    """Name of the iPhone behind each Apple adapter, by adapter GUID.

    The adapter and the phone share the USB serial: Windows has it in the parent
    device of the adapter, usbmuxd reports it for every phone. A lone phone with
    a lone adapter is paired even when the serial cannot be read.
    """
    apple = {guid: info for guid, info in adapters.items() if iphone.device_label(info.description)}
    if not apple:
        return {}
    devices = usbmux.connected_devices()
    by_serial = {device.serial: device.name for device in devices}

    names = {}
    for guid, info in apple.items():
        serial = pnp.apple_usb_serial(info.id)
        name = by_serial.get(usbmux.normalize_serial(serial)) if serial else None
        if name:
            names[guid] = name
    if not names and len(apple) == 1 and len(devices) == 1:
        names[next(iter(apple))] = devices[0].name
    return names


def _profile_key(profile) -> tuple[str, str] | None:
    adapter = profile.network_adapter
    if adapter is None:
        return None
    return profile.profile_name, normalize_guid(str(adapter.network_adapter_id))


def _name(value) -> str:
    return getattr(value, "name", str(value))


def _check(result, action: str) -> None:
    if result.status != TetheringOperationStatus.SUCCESS:
        detail = result.additional_error_message or ""
        raise HotspotError(f"Failed to {action} the hotspot: {_name(result.status)} {detail}".strip())

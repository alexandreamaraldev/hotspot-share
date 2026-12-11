"""Windows Mobile Hotspot backend."""

import asyncio

from winrt.windows.networking.connectivity import NetworkInformation
from winrt.windows.networking.networkoperators import (
    NetworkOperatorTetheringAccessPointConfiguration,
    NetworkOperatorTetheringManager,
    TetheringOperationalState,
    TetheringWiFiBand,
)

from . import adapters, connection, tethering
from ...backends import HotspotError
from ...config import HotspotSettings


class WindowsHotspotBackend:
    """Manage Mobile Hotspot through the Windows Runtime API."""

    def __init__(self, settings: HotspotSettings) -> None:
        self.settings = settings

    async def _manager(self):
        profile = connection.get_internet_connection_profile()

        if profile is None:
            raise HotspotError("No internet connection profile found.")

        wifi_adapters = await adapters.list_wifi_adapters()

        if not wifi_adapters:
            raise HotspotError("No Wi-Fi adapters found.")

        selected = None
        
        if self.settings.interface:
            network_adapters = adapters.get_network_adapters()

            selected = next(
                (
                    adapter
                    for adapter in wifi_adapters
                    if any(
                        network["name"].casefold() == self.settings.interface.casefold()
                        and adapters._normalize_adapter_id(network["id"])
                        == adapters._normalize_adapter_id(
                            str(adapter.network_adapter.network_adapter_id)
                        )
                        for network in network_adapters
                    )
                ),
                None,
            )

            if selected is None:
                raise HotspotError(
                    f"Wi-Fi adapter {self.settings.interface!r} not found."
                )
        
        if selected is None:
            selected = wifi_adapters[0]

        return tethering.create_tethering_manager(profile, selected.network_adapter)

    async def _start(self) -> None:
        manager = await self._manager()
        if manager.tethering_operational_state == TetheringOperationalState.ON:
            print("Hotspot is already on.")
            return

        configuration = NetworkOperatorTetheringAccessPointConfiguration()
        configuration.ssid = self.settings.ssid or ""
        configuration.passphrase = self.settings.password or ""
        # 2.4 GHz generally offers the widest device compatibility.
        configuration.band = TetheringWiFiBand.TWO_POINT_FOUR_GIGAHERTZ
        await manager.configure_access_point_async(configuration)

        result = await manager.start_tethering_async()
        if result.status != 0:
            raise HotspotError(
                f"Failed to start the hotspot: {result.status} "
                f"{result.additional_error_message or ''}".strip()
            )
        print(f"Hotspot on: {self.settings.ssid} (2.4 GHz)")

    async def _stop(self) -> None:
        manager = await self._manager()
        result = await manager.stop_tethering_async()
        if result.status != 0:
            raise HotspotError(
                f"Failed to stop the hotspot: {result.status} "
                f"{result.additional_error_message or ''}".strip()
            )
        print("Hotspot off.")

        # Parada do hotspot.
    async def _status(self):
        manager = await self._manager()

        print(f"State: {manager.tethering_operational_state.name}")
        print(f"Connected clients: {manager.client_count} / {manager.max_client_count}")
    
    def start(self) -> None:
        asyncio.run(self._start())

    def stop(self) -> None:
        asyncio.run(self._stop())
        
    def list_cards(self) -> None:
        """List available Wi-Fi adapters."""
        asyncio.run(adapters._list_cards())
        
    def status(self) -> None:
        asyncio.run(self._status())
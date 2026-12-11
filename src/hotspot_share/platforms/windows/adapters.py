"""Windows network adapter enumeration."""

import asyncio
import uuid

from winrt.windows.devices.wifi import WiFiAdapter

from .network import get_network_adapters


async def list_wifi_adapters():
    """Return available Wi-Fi adapters."""
    return await WiFiAdapter.find_all_adapters_async()


async def get_wifi_adapter(adapter_id: str):
    """Find a Wi-Fi adapter by its network adapter ID."""
    adapters = await list_wifi_adapters()

    return next(
        (
            adapter
            for adapter in adapters
            if str(adapter.network_adapter_id).casefold()
            == adapter_id.casefold()
        ),
        None,
    )


def _normalize_adapter_id(value: str) -> str:
    """Normalize a network adapter GUID."""
    return str(uuid.UUID(value.strip("{}").split("_")[-1])).casefold()


async def _list_cards():
    """Print available Wi-Fi adapters."""

    wifi_adapters = await list_wifi_adapters()
    network_adapters = get_network_adapters()

    network_by_id = {
        _normalize_adapter_id(item["id"]): item
        for item in network_adapters
        if item["id"]
    }

    if not wifi_adapters:
        print("No Wi-Fi adapters found.")
        return

    for adapter in wifi_adapters:
        network_adapter = adapter.network_adapter
        adapter_id = str(network_adapter.network_adapter_id)

        network = network_by_id.get(
            _normalize_adapter_id(adapter_id)
        )

        name = network["name"] if network else "Unknown"
        description = (
            network["description"] if network else "Unknown"
        )

        print(
            f"Name: {name}\n"
            f"Description: {description}\n"
            f"ID: {adapter_id}\n"
            f"Type: {network_adapter.iana_interface_type}\n"
            f"Speed: {network_adapter.outbound_max_bits_per_second}\n"
        )


def list_cards() -> None:
    """List available Wi-Fi adapters."""
    asyncio.run(_list_cards())
"""Windows Mobile Hotspot management."""

from winrt.windows.networking.networkoperators import (
    NetworkOperatorTetheringManager,
)


def create_tethering_manager(profile, adapter):
    return NetworkOperatorTetheringManager.create_from_connection_profile(
        profile,
        adapter
        )
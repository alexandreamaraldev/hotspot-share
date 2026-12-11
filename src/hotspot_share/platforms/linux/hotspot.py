"""Linux hotspot operations."""

from ...config import HotspotSettings
from . import network

CONNECTION_NAME = "hotspot-share"


def is_active() -> bool:
    active = network.nmcli(
        "-t", "-f", "NAME", "connection", "show", "--active"
    ).splitlines()

    return CONNECTION_NAME in active


def start(settings: HotspotSettings) -> None:
    if is_active():
        print("Hotspot is already on.")
        return

    device = network.wifi_device(settings)

    network.nmcli("connection", "delete", CONNECTION_NAME, check=False)

    network.nmcli(
        "device",
        "wifi",
        "hotspot",
        "ifname",
        device,
        "con-name",
        CONNECTION_NAME,
        "ssid",
        settings.ssid or "",
        "password",
        settings.password or "",
        "band",
        "bg",
    )

    print(f"Hotspot on: {settings.ssid} (2.4 GHz) on {device}")


def stop() -> None:
    if not is_active():
        print("Hotspot is already off.")
        return

    network.nmcli("connection", "down", CONNECTION_NAME)
    print("Hotspot off.")
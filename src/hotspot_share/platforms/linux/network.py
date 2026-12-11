"""NetworkManager and Wi-Fi device utilities."""

import shutil
import subprocess

from ...backends import HotspotError
from ...config import HotspotSettings


def nmcli(*args: str, check: bool = True) -> str:
    if shutil.which("nmcli") is None:
        raise HotspotError("nmcli not found. Install or enable NetworkManager.")

    process = subprocess.run(
        ["nmcli", *args],
        capture_output=True,
        text=True,
    )

    if check and process.returncode != 0:
        message = (process.stderr or process.stdout).strip()
        raise HotspotError(f"nmcli failed: {message}")

    return process.stdout.strip()


def wifi_devices() -> list[str]:
    devices = []

    for line in nmcli("-t", "-f", "DEVICE,TYPE", "device").splitlines():
        device, _, kind = line.partition(":")
        if kind == "wifi":
            devices.append(device)

    return devices


def wifi_device(settings: HotspotSettings) -> str:
    devices = wifi_devices()

    if not devices:
        raise HotspotError("No Wi-Fi card found.")

    if settings.interface:
        if settings.interface not in devices:
            available = ", ".join(devices)
            raise HotspotError(
                f"Wi-Fi card {settings.interface!r} not found. "
                f"Available: {available}"
            )

        return settings.interface

    return devices[0]
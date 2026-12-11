"""NetworkManager implementation for Linux."""

import shutil
import subprocess

from ...config import HotspotSettings
from . import hotspot, network


class LinuxHotspotBackend:
    """Manage a hotspot profile through NetworkManager's nmcli command."""

    def __init__(self, settings: HotspotSettings) -> None:
        self.settings = settings

    def list_cards(self) -> None:
        devices = network.wifi_devices()
        print("\n".join(devices) if devices else "No Wi-Fi cards found.")

    def start(self) -> None:
        hotspot.start(self.settings)

    def stop(self) -> None:
        hotspot.stop()

    def status(self) -> None:
        active = hotspot.is_active()

        print(f"State: {'ON' if active else 'OFF'}")

        if not active:
            return

        if shutil.which("iw") is None:
            print("Connected clients: unavailable (iw not found).")
            return

        device = network.wifi_device(self.settings)

        process = subprocess.run(
            ["iw", "dev", device, "station", "dump"],
            capture_output=True,
            text=True,
        )

        if process.returncode != 0:
            message = (process.stderr or process.stdout).strip()
            print(f"Connected clients: unavailable ({message or 'iw failed'}).")
            return

        print(f"Connected clients: {process.stdout.count('Station ')}")
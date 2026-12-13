"""Minimal NetworkManager client over the system D-Bus (replaces ``nmcli``).

Reference: https://networkmanager.dev/docs/api/latest/spec.html
"""

from __future__ import annotations

from collections.abc import Callable
from dataclasses import dataclass
from typing import Any, Protocol

from ...errors import HotspotError

NM_BUS = "org.freedesktop.NetworkManager"
NM_PATH = "/org/freedesktop/NetworkManager"
NM_IFACE = NM_BUS
DEVICE_IFACE = f"{NM_BUS}.Device"
ACTIVE_IFACE = f"{NM_BUS}.Connection.Active"
SETTINGS_PATH = f"{NM_PATH}/Settings"
SETTINGS_IFACE = f"{NM_BUS}.Settings"
CONNECTION_IFACE = f"{NM_BUS}.Settings.Connection"
PROPERTIES_IFACE = "org.freedesktop.DBus.Properties"
NO_OBJECT = "/"

# NMDeviceType
DEVICE_TYPE_WIFI = 2
# NMActiveConnectionState
ACTIVE_STATE_ACTIVATING = 1
ACTIVE_STATE_ACTIVATED = 2
ACTIVE_STATE_DEACTIVATED = 4

Settings = dict[str, dict[str, tuple[str, Any]]]


class Bus(Protocol):
    def call(self, path: str, interface: str, method: str, signature: str = "", body: tuple = ()) -> tuple:
        """Invoke a method on NetworkManager and return the reply body."""
        ...


class JeepneyBus:
    """System bus connection implemented with jeepney (pure-Python D-Bus)."""

    def __init__(self) -> None:
        try:
            from jeepney.io.blocking import open_dbus_connection
        except ImportError as error:  # pragma: no cover - dependency is declared for linux
            raise HotspotError("The 'jeepney' package is required on Linux.") from error
        try:
            self._connection = open_dbus_connection(bus="SYSTEM")
        except (OSError, KeyError) as error:
            raise HotspotError(f"Cannot connect to the system D-Bus: {error}") from error

    def call(self, path: str, interface: str, method: str, signature: str = "", body: tuple = ()) -> tuple:
        from jeepney import DBusAddress, DBusErrorResponse, new_method_call
        from jeepney.wrappers import unwrap_msg

        address = DBusAddress(path, bus_name=NM_BUS, interface=interface)
        message = new_method_call(address, method, signature or None, body)
        try:
            return unwrap_msg(self._connection.send_and_get_reply(message, timeout=30))
        except DBusErrorResponse as error:
            detail = error.data[0] if error.data else error.name
            if error.name == "org.freedesktop.DBus.Error.ServiceUnknown":
                detail = "NetworkManager is not running"
            raise HotspotError(f"NetworkManager {method} failed: {detail}") from error
        except (OSError, TimeoutError) as error:
            raise HotspotError(f"NetworkManager {method} failed: {error}") from error


@dataclass(frozen=True)
class Device:
    path: str
    interface: str
    device_type: int


@dataclass(frozen=True)
class ActiveConnection:
    path: str
    id: str
    uuid: str
    type: str
    state: int
    connection: str
    devices: tuple[str, ...]


def hotspot_settings(name: str, interface: str, ssid: str, password: str) -> Settings:
    """Connection settings equivalent to ``nmcli device wifi hotspot ... band bg``."""
    return {
        "connection": {
            "id": ("s", name),
            "type": ("s", "802-11-wireless"),
            "interface-name": ("s", interface),
            "autoconnect": ("b", False),
        },
        "802-11-wireless": {
            "ssid": ("ay", ssid.encode("utf-8")),
            "mode": ("s", "ap"),
            "band": ("s", "bg"),
            "security": ("s", "802-11-wireless-security"),
        },
        "802-11-wireless-security": {
            "key-mgmt": ("s", "wpa-psk"),
            "psk": ("s", password),
            "proto": ("as", ["rsn"]),
            "pairwise": ("as", ["ccmp"]),
            "group": ("as", ["ccmp"]),
        },
        "ipv4": {"method": ("s", "shared")},
        "ipv6": {"method": ("s", "ignore")},
    }


class NetworkManager:
    """Typed wrapper around the NetworkManager D-Bus objects used by the backend."""

    def __init__(self, bus: Bus) -> None:
        self._bus = bus

    def _get(self, path: str, interface: str, name: str) -> Any:
        ((_signature, value),) = self._bus.call(path, PROPERTIES_IFACE, "Get", "ss", (interface, name))
        return value

    def devices(self) -> list[Device]:
        (paths,) = self._bus.call(NM_PATH, NM_IFACE, "GetDevices")
        return [
            Device(
                path=path,
                interface=self._get(path, DEVICE_IFACE, "Interface"),
                device_type=self._get(path, DEVICE_IFACE, "DeviceType"),
            )
            for path in paths
        ]

    def wifi_devices(self) -> list[Device]:
        return [device for device in self.devices() if device.device_type == DEVICE_TYPE_WIFI]

    def active_connection(self, path: str) -> ActiveConnection:
        return ActiveConnection(
            path=path,
            id=self._get(path, ACTIVE_IFACE, "Id"),
            uuid=self._get(path, ACTIVE_IFACE, "Uuid"),
            type=self._get(path, ACTIVE_IFACE, "Type"),
            state=self._get(path, ACTIVE_IFACE, "State"),
            connection=self._get(path, ACTIVE_IFACE, "Connection"),
            devices=tuple(self._get(path, ACTIVE_IFACE, "Devices")),
        )

    def active_connections(self) -> list[ActiveConnection]:
        return [self.active_connection(path) for path in self._get(NM_PATH, NM_IFACE, "ActiveConnections")]

    def primary_connection(self) -> str | None:
        """Path of the active connection that owns the default route."""
        path = self._get(NM_PATH, NM_IFACE, "PrimaryConnection")
        return None if path == NO_OBJECT else path

    def connection_settings(self, path: str) -> Settings:
        (settings,) = self._bus.call(path, CONNECTION_IFACE, "GetSettings")
        return settings

    def connections_named(self, name: str) -> list[str]:
        (paths,) = self._bus.call(SETTINGS_PATH, SETTINGS_IFACE, "ListConnections")
        return [path for path in paths if self.connection_settings(path)["connection"]["id"][1] == name]

    def delete_connection(self, path: str) -> None:
        self._bus.call(path, CONNECTION_IFACE, "Delete")

    def add_and_activate(self, settings: Settings, device: str) -> str:
        """Persist ``settings`` and activate them on ``device``; return the active path."""
        _connection, active = self._bus.call(
            NM_PATH, NM_IFACE, "AddAndActivateConnection", "a{sa{sv}}oo", (settings, device, NO_OBJECT)
        )
        return active

    def deactivate(self, active: str) -> None:
        self._bus.call(NM_PATH, NM_IFACE, "DeactivateConnection", "o", (active,))

    def wait_activated(
        self,
        active: str,
        *,
        timeout: float,
        sleep: Callable[[float], None],
        interval: float = 0.5,
    ) -> None:
        """Poll ``active`` until it is activated, like ``nmcli`` does before returning."""
        waited = 0.0
        while True:
            try:
                state = self._get(active, ACTIVE_IFACE, "State")
            except HotspotError:
                state = ACTIVE_STATE_DEACTIVATED  # object vanished: activation failed
            if state == ACTIVE_STATE_ACTIVATED:
                return
            if state > ACTIVE_STATE_ACTIVATED:
                raise HotspotError(
                    "NetworkManager could not activate the hotspot. "
                    "Check that the Wi-Fi card supports AP mode (`iw list`)."
                )
            if waited >= timeout:
                raise HotspotError(f"Timed out after {timeout:.0f}s waiting for the hotspot to activate.")
            sleep(interval)
            waited += interval

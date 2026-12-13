"""Shared fakes. Nothing here touches real network hardware."""

from __future__ import annotations

from hotspot_share.platforms.linux import networkmanager as nm


class FakeNetworkManagerBus:
    """In-memory model of the NetworkManager D-Bus objects the client uses."""

    def __init__(self) -> None:
        self.devices: dict[str, dict] = {}
        self.active: dict[str, dict] = {}
        self.connections: dict[str, dict] = {}
        self.primary = nm.NO_OBJECT
        self.calls: list[tuple[str, str, tuple]] = []
        self.activation_states: list[int] = [nm.ACTIVE_STATE_ACTIVATED]
        self._next = 0

    # -- fixtures ---------------------------------------------------------

    def add_device(self, interface: str, device_type: int = nm.DEVICE_TYPE_WIFI) -> str:
        path = f"{nm.NM_PATH}/Devices/{len(self.devices) + 1}"
        self.devices[path] = {"Interface": interface, "DeviceType": device_type}
        return path

    def add_connection(self, settings: dict) -> str:
        self._next += 1
        path = f"{nm.SETTINGS_PATH}/{self._next}"
        self.connections[path] = settings
        return path

    def activate(self, connection: str, devices: tuple[str, ...], *, type_: str = "802-3-ethernet",
                 state: int = nm.ACTIVE_STATE_ACTIVATED) -> str:
        self._next += 1
        path = f"{nm.NM_PATH}/ActiveConnection/{self._next}"
        conn_id = self.connections[connection]["connection"]["id"][1]
        self.active[path] = {
            "Id": conn_id,
            "Uuid": f"uuid-{conn_id}",
            "Type": type_,
            "State": state,
            "Connection": connection,
            "Devices": list(devices),
        }
        return path

    # -- Bus protocol -----------------------------------------------------

    def call(self, path, interface, method, signature="", body=()):
        self.calls.append((path, method, body))
        if method == "Get":
            return (("v", self._property(path, *body)),)
        if (path, method) == (nm.NM_PATH, "GetDevices"):
            return (list(self.devices),)
        if (path, method) == (nm.SETTINGS_PATH, "ListConnections"):
            return (list(self.connections),)
        if method == "GetSettings":
            return (self.connections[path],)
        if method == "Delete":
            del self.connections[path]
            return ()
        if method == "AddAndActivateConnection":
            settings, device, _specific = body
            connection = self.add_connection(settings)
            active = self.activate(connection, (device,), type_="802-11-wireless", state=nm.ACTIVE_STATE_ACTIVATING)
            return (connection, active)
        if method == "DeactivateConnection":
            del self.active[body[0]]
            return ()
        raise AssertionError(f"unexpected call {path} {interface}.{method}")

    def _property(self, path, interface, name):
        if path == nm.NM_PATH:
            return {"ActiveConnections": list(self.active), "PrimaryConnection": self.primary}[name]
        if interface == nm.DEVICE_IFACE:
            return self.devices[path][name]
        if interface == nm.ACTIVE_IFACE:
            if path not in self.active:
                from hotspot_share.errors import HotspotError

                raise HotspotError("UnknownObject")
            if name == "State" and self.active[path]["State"] == nm.ACTIVE_STATE_ACTIVATING:
                state = self.activation_states.pop(0) if self.activation_states else nm.ACTIVE_STATE_ACTIVATING
                if state != nm.ACTIVE_STATE_ACTIVATING:
                    self.active[path]["State"] = state
                return state
            return self.active[path][name]
        raise AssertionError(f"unexpected property {path} {interface}.{name}")

    def methods(self) -> list[str]:
        return [method for _path, method, _body in self.calls if method != "Get"]


def ethernet_settings(name: str) -> dict:
    return {"connection": {"id": ("s", name), "type": ("s", "802-3-ethernet")}}

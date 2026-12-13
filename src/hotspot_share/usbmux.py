"""Read the name of the iPhones plugged in over USB.

Windows only knows them as "Apple iPhone". The name the owner gave the phone
lives on the phone: Apple's usbmuxd (the *Apple Mobile Device Service* installed
with the driver, listening on localhost) tunnels to the phone's ``lockdownd``,
which answers ``GetValue DeviceName`` even before the computer is trusted.
Everything is best effort: any failure just means "no names".
"""

from __future__ import annotations

import plistlib
import socket
import struct
from contextlib import closing
from dataclasses import dataclass

USBMUXD_ADDRESS = ("127.0.0.1", 27015)
LOCKDOWN_PORT = 62078
TIMEOUT = 2.0
MAX_MESSAGE = 1024 * 1024
MAX_NAME = 64
CLIENT = {"ClientVersionString": "hotspot-share", "ProgName": "hotspot-share"}
USBMUX_VERSION_PLIST = 1
USBMUX_TYPE_PLIST = 8


@dataclass(frozen=True)
class Device:
    serial: str  # normalized, see normalize_serial
    name: str


def normalize_serial(serial: str) -> str:
    """Windows writes ``0000810100012D54...``, usbmuxd ``00008101-00012D54...``."""
    return serial.replace("-", "").strip().upper()


def _read(connection: socket.socket, size: int) -> bytes:
    data = b""
    while len(data) < size:
        chunk = connection.recv(size - len(data))
        if not chunk:
            raise EOFError("connection closed")
        data += chunk
    return data


def _mux(connection: socket.socket, request: dict) -> dict:
    body = plistlib.dumps({**request, **CLIENT})
    connection.sendall(struct.pack("<IIII", 16 + len(body), USBMUX_VERSION_PLIST, USBMUX_TYPE_PLIST, 1) + body)
    length, *_ = struct.unpack("<IIII", _read(connection, 16))
    if not 16 <= length <= MAX_MESSAGE:
        raise ValueError("bad usbmuxd packet")
    return plistlib.loads(_read(connection, length - 16))


def _lockdown(connection: socket.socket, request: dict) -> dict:
    body = plistlib.dumps({**request, "Label": "hotspot-share"})
    connection.sendall(struct.pack(">I", len(body)) + body)
    (length,) = struct.unpack(">I", _read(connection, 4))
    if length > MAX_MESSAGE:
        raise ValueError("bad lockdown message")
    return plistlib.loads(_read(connection, length))


def clean(name: object) -> str | None:
    """A printable one-line name: the phone is not trusted not to send escape codes."""
    if not isinstance(name, str):
        return None
    name = "".join(char for char in name if char.isprintable()).strip()[:MAX_NAME]
    return name or None


def lookup_name(device_id: int, address: tuple[str, int], timeout: float) -> str | None:
    with closing(socket.create_connection(address, timeout=timeout)) as connection:
        reply = _mux(
            connection,
            # PortNumber is big-endian on the wire.
            {"MessageType": "Connect", "DeviceID": device_id, "PortNumber": socket.htons(LOCKDOWN_PORT)},
        )
        if reply.get("Number") != 0:
            return None
        return clean(_lockdown(connection, {"Request": "GetValue", "Key": "DeviceName"}).get("Value"))


def connected_devices(address: tuple[str, int] = USBMUXD_ADDRESS, timeout: float = TIMEOUT) -> list[Device]:
    """The devices connected over USB with their names; empty when usbmuxd is not running."""
    try:
        with closing(socket.create_connection(address, timeout=timeout)) as connection:
            devices = _mux(connection, {"MessageType": "ListDevices"}).get("DeviceList", [])
    except (OSError, EOFError, ValueError, struct.error, plistlib.InvalidFileException):
        return []

    found = []
    for device in devices:
        try:
            properties = device.get("Properties", {})
            if properties.get("ConnectionType", "USB") != "USB":
                continue
            name = lookup_name(device["DeviceID"], address, timeout)
            serial = properties["SerialNumber"]
        except (OSError, EOFError, ValueError, KeyError, AttributeError, struct.error, plistlib.InvalidFileException):
            continue
        if name and isinstance(serial, str):
            found.append(Device(normalize_serial(serial), name))
    return found

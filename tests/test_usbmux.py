"""usbmuxd/lockdownd client against a fake daemon on a local socket."""

from __future__ import annotations

import plistlib
import socket
import struct
import threading

import pytest

from hotspot_share import usbmux


def read(connection: socket.socket, size: int) -> bytes:
    data = b""
    while len(data) < size:
        chunk = connection.recv(size - len(data))
        if not chunk:
            raise EOFError
        data += chunk
    return data


def mux_reply(connection: socket.socket, payload: dict) -> None:
    body = plistlib.dumps(payload)
    connection.sendall(struct.pack("<IIII", 16 + len(body), 1, 8, 1) + body)


def serve(listener: socket.socket, devices: list[dict], names: dict[int, object], connect_result: int = 0) -> None:
    while True:
        try:
            connection, _ = listener.accept()
        except OSError:
            return
        with connection:
            try:
                length, *_ = struct.unpack("<IIII", read(connection, 16))
                request = plistlib.loads(read(connection, length - 16))
                if request["MessageType"] == "ListDevices":
                    mux_reply(connection, {"DeviceList": devices})
                    continue
                assert request["PortNumber"] == socket.htons(usbmux.LOCKDOWN_PORT)
                mux_reply(connection, {"MessageType": "Result", "Number": connect_result})
                if connect_result:
                    continue
                (size,) = struct.unpack(">I", read(connection, 4))
                asked = plistlib.loads(read(connection, size))
                assert asked["Key"] == "DeviceName"
                # binary plist: the XML flavour cannot carry control characters
                body = plistlib.dumps({"Request": "GetValue", "Value": names[request["DeviceID"]]}, fmt=plistlib.FMT_BINARY)
                connection.sendall(struct.pack(">I", len(body)) + body)
            except (EOFError, OSError):
                pass


@pytest.fixture
def daemon():
    listener = socket.socket()
    listener.bind(("127.0.0.1", 0))
    listener.listen()
    started = []

    def start(devices, names, **kwargs):
        thread = threading.Thread(target=serve, args=(listener, devices, names), kwargs=kwargs, daemon=True)
        thread.start()
        started.append(thread)
        return listener.getsockname()

    yield start
    listener.close()


def usb(device_id: int, serial: str = "00008101-00012D542E28801E") -> dict:
    return {"DeviceID": device_id, "Properties": {"ConnectionType": "USB", "SerialNumber": serial}}


def test_reads_the_name_the_owner_gave_the_phone(daemon) -> None:
    address = daemon([usb(3)], {3: " -..- / ...- .. -.. . --- ..."})
    assert usbmux.connected_devices(address, timeout=2) == [
        usbmux.Device("0000810100012D542E28801E", "-..- / ...- .. -.. . --- ...")
    ]


def test_name_is_stripped_of_control_characters(daemon) -> None:
    address = daemon([usb(1)], {1: "\x1b[31mPedro\x07's\niPhone"})
    assert [d.name for d in usbmux.connected_devices(address, timeout=2)] == ["[31mPedro'siPhone"]


def test_each_phone_keeps_its_own_name(daemon) -> None:
    address = daemon([usb(1, "AAAA-1111"), usb(2, "BBBB-2222")], {1: "Pedro", 2: "Ana"})
    assert usbmux.connected_devices(address, timeout=2) == [
        usbmux.Device("AAAA1111", "Pedro"),
        usbmux.Device("BBBB2222", "Ana"),
    ]


def test_serials_compare_without_dashes_and_case() -> None:
    assert usbmux.normalize_serial("00008101-00012d542e28801e") == "0000810100012D542E28801E"


def test_network_devices_are_ignored(daemon) -> None:
    wifi = {"DeviceID": 9, "Properties": {"ConnectionType": "Network"}}
    assert usbmux.connected_devices(daemon([wifi], {}), timeout=2) == []


def test_refused_connection_gives_no_name(daemon) -> None:
    assert usbmux.connected_devices(daemon([usb(1)], {1: "x"}, connect_result=3), timeout=2) == []


def test_non_string_name_is_dropped(daemon) -> None:
    assert usbmux.connected_devices(daemon([usb(1)], {1: 42}), timeout=2) == []


def test_no_daemon_means_no_names() -> None:
    probe = socket.socket()
    probe.bind(("127.0.0.1", 0))
    address = probe.getsockname()
    probe.close()
    assert usbmux.connected_devices(address, timeout=0.5) == []


def test_clean_caps_the_length() -> None:
    assert len(usbmux.clean("a" * 500)) == usbmux.MAX_NAME
    assert usbmux.clean("   ") is None

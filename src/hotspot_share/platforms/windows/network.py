
"""Windows network adapter information through the IP Helper API."""

from __future__ import annotations

import ctypes
import socket
from ctypes import wintypes


ULONG = wintypes.ULONG
DWORD = wintypes.DWORD
ULONG_PTR = ctypes.c_size_t

GAA_FLAG_INCLUDE_PREFIX = 0x0010
ERROR_BUFFER_OVERFLOW = 111
ERROR_SUCCESS = 0


class IP_ADAPTER_ADDRESSES(ctypes.Structure):
    pass


PIP_ADAPTER_ADDRESSES = ctypes.POINTER(IP_ADAPTER_ADDRESSES)


IP_ADAPTER_ADDRESSES._fields_ = [
    ("Length", ULONG),
    ("IfIndex", DWORD),
    ("Next", PIP_ADAPTER_ADDRESSES),
    ("AdapterName", ctypes.c_char_p),
    ("FirstUnicastAddress", ctypes.c_void_p),
    ("FirstAnycastAddress", ctypes.c_void_p),
    ("FirstMulticastAddress", ctypes.c_void_p),
    ("FirstDnsServerAddress", ctypes.c_void_p),
    ("DnsSuffix", wintypes.LPWSTR),
    ("Description", wintypes.LPWSTR),
    ("FriendlyName", wintypes.LPWSTR),
    ("PhysicalAddress", ctypes.c_ubyte * 8),
    ("PhysicalAddressLength", DWORD),
    ("Flags", DWORD),
    ("Mtu", DWORD),
    ("IfType", DWORD),
    ("OperStatus", DWORD),
    ("Ipv6IfIndex", DWORD),
    ("ZoneIndices", DWORD * 16),
    ("FirstPrefix", ctypes.c_void_p),
]


_iphlpapi = ctypes.WinDLL("iphlpapi.dll")

_get_adapters_addresses = _iphlpapi.GetAdaptersAddresses
_get_adapters_addresses.argtypes = [
    ULONG,
    ULONG,
    ctypes.c_void_p,
    PIP_ADAPTER_ADDRESSES,
    ctypes.POINTER(ULONG),
]
_get_adapters_addresses.restype = ULONG


def get_network_adapters() -> list[dict[str, str | int]]:
    """Return Windows network adapters and their friendly names."""

    buffer_size = ULONG(15000)

    while True:
        buffer = ctypes.create_string_buffer(buffer_size.value)

        adapters = ctypes.cast(
            buffer,
            PIP_ADAPTER_ADDRESSES,
        )

        result = _get_adapters_addresses(
            socket.AF_UNSPEC,
            GAA_FLAG_INCLUDE_PREFIX,
            None,
            adapters,
            ctypes.byref(buffer_size),
        )

        if result == ERROR_BUFFER_OVERFLOW:
            continue

        if result != ERROR_SUCCESS:
            raise OSError(
                result,
                "GetAdaptersAddresses failed.",
            )

        break

    result_adapters = []
    current = adapters

    while current:
        adapter = current.contents

        result_adapters.append(
            {
                "name": adapter.FriendlyName or "",
                "description": adapter.Description or "",
                "id": adapter.AdapterName.decode("ascii")
                if adapter.AdapterName
                else "",
                "interface_type": adapter.IfType,
                "interface_index": adapter.IfIndex,
            }
        )

        current = adapter.Next

    return result_adapters

"""Windows network adapter information through the IP Helper API (iphlpapi)."""

from __future__ import annotations

import ctypes
import socket
from ctypes import wintypes
from dataclasses import dataclass

from ...selection import normalize_guid

ULONG = wintypes.ULONG
DWORD = wintypes.DWORD

# Only names are needed: skip the address lists to keep the buffer small.
GAA_FLAG_SKIP_UNICAST = 0x0001
GAA_FLAG_SKIP_ANYCAST = 0x0002
GAA_FLAG_SKIP_MULTICAST = 0x0004
GAA_FLAG_SKIP_DNS_SERVER = 0x0008
GAA_FLAGS = (
    GAA_FLAG_SKIP_UNICAST
    | GAA_FLAG_SKIP_ANYCAST
    | GAA_FLAG_SKIP_MULTICAST
    | GAA_FLAG_SKIP_DNS_SERVER
)

ERROR_SUCCESS = 0
ERROR_BUFFER_OVERFLOW = 111
ERROR_NO_DATA = 232
MAX_ATTEMPTS = 3


class IP_ADAPTER_ADDRESSES(ctypes.Structure):
    pass


PIP_ADAPTER_ADDRESSES = ctypes.POINTER(IP_ADAPTER_ADDRESSES)

# Prefix of IP_ADAPTER_ADDRESSES_LH up to the fields we read; the API owns the
# buffer, so declaring fewer trailing fields than the real struct is safe.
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


@dataclass(frozen=True)
class AdapterInfo:
    id: str
    name: str
    description: str
    interface_type: int
    interface_index: int
    oper_status: int


def get_network_adapters() -> list[AdapterInfo]:
    """Return every network adapter known to the IP stack."""
    size = ULONG(16 * 1024)
    for _ in range(MAX_ATTEMPTS):
        buffer = ctypes.create_string_buffer(size.value)
        head = ctypes.cast(buffer, PIP_ADAPTER_ADDRESSES)
        result = _get_adapters_addresses(socket.AF_UNSPEC, GAA_FLAGS, None, head, ctypes.byref(size))
        if result == ERROR_SUCCESS:
            return list(_walk(head))
        if result == ERROR_NO_DATA:
            return []
        if result != ERROR_BUFFER_OVERFLOW:
            raise ctypes.WinError(result)
    raise ctypes.WinError(ERROR_BUFFER_OVERFLOW)


def _walk(current):
    while current:
        adapter = current.contents
        if adapter.AdapterName:
            yield AdapterInfo(
                id=adapter.AdapterName.decode("ascii"),
                name=adapter.FriendlyName or "",
                description=adapter.Description or "",
                interface_type=adapter.IfType,
                interface_index=adapter.IfIndex,
                oper_status=adapter.OperStatus,
            )
        current = adapter.Next


def adapters_by_guid() -> dict[str, AdapterInfo]:
    """Index adapters by canonical GUID, the key WinRT exposes as NetworkAdapterId."""
    indexed = {}
    for adapter in get_network_adapters():
        try:
            indexed[normalize_guid(adapter.id)] = adapter
        except ValueError:
            continue
    return indexed

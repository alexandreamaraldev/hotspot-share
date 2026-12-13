"""Tie a network adapter to the USB device behind it (registry + cfgmgr32)."""

from __future__ import annotations

import ctypes
import uuid
import winreg
from ctypes import wintypes

from ...phones import clean_name

NET_CLASS = "{4d36e972-e325-11ce-bfc1-08002be10318}"
CR_SUCCESS = 0
MAX_DEVICE_ID = 200
APPLE_USB_VENDOR = "VID_05AC"
DEVPROP_TYPE_STRING = 0x12


class DEVPROPKEY(ctypes.Structure):
    _fields_ = [("fmtid", ctypes.c_ubyte * 16), ("pid", wintypes.ULONG)]


def _key(guid: str, pid: int) -> DEVPROPKEY:
    return DEVPROPKEY((ctypes.c_ubyte * 16).from_buffer_copy(uuid.UUID(guid).bytes_le), pid)


# The product string the device reports in its USB descriptor, e.g. "iPhone" or "Pixel 6".
BUS_REPORTED_DEVICE_DESC = _key("540b947e-8b40-45bc-a8a2-6a0b894cbda2", 4)


def _cfgmgr():
    cfgmgr = ctypes.WinDLL("cfgmgr32.dll")
    cfgmgr.CM_Locate_DevNodeW.argtypes = [ctypes.POINTER(wintypes.DWORD), wintypes.LPCWSTR, wintypes.ULONG]
    cfgmgr.CM_Get_Parent.argtypes = [ctypes.POINTER(wintypes.DWORD), wintypes.DWORD, wintypes.ULONG]
    cfgmgr.CM_Get_Device_IDW.argtypes = [wintypes.DWORD, wintypes.LPWSTR, wintypes.ULONG, wintypes.ULONG]
    cfgmgr.CM_Get_DevNode_PropertyW.argtypes = [
        wintypes.DWORD,
        ctypes.POINTER(DEVPROPKEY),
        ctypes.POINTER(wintypes.ULONG),
        ctypes.c_void_p,
        ctypes.POINTER(wintypes.ULONG),
        wintypes.ULONG,
    ]
    return cfgmgr


def pnp_instance_id(adapter_id: str) -> str | None:
    """The device instance of ``adapter_id`` (``{GUID}``), e.g. ``USB\\VID_05AC&PID_12A8&MI_02\\...``."""
    key = rf"SYSTEM\CurrentControlSet\Control\Network\{NET_CLASS}\{adapter_id}\Connection"
    try:
        with winreg.OpenKey(winreg.HKEY_LOCAL_MACHINE, key) as handle:
            value, _ = winreg.QueryValueEx(handle, "PnpInstanceID")
    except OSError:
        return None
    return value if isinstance(value, str) else None


def parent_instance_id(instance_id: str) -> str | None:
    cfgmgr = _cfgmgr()
    node, parent = wintypes.DWORD(), wintypes.DWORD()
    if cfgmgr.CM_Locate_DevNodeW(ctypes.byref(node), instance_id, 0) != CR_SUCCESS:
        return None
    if cfgmgr.CM_Get_Parent(ctypes.byref(parent), node, 0) != CR_SUCCESS:
        return None
    buffer = ctypes.create_unicode_buffer(MAX_DEVICE_ID)
    if cfgmgr.CM_Get_Device_IDW(parent, buffer, MAX_DEVICE_ID, 0) != CR_SUCCESS:
        return None
    return buffer.value


def string_property(instance_id: str, key: DEVPROPKEY) -> str | None:
    cfgmgr = _cfgmgr()
    node = wintypes.DWORD()
    if cfgmgr.CM_Locate_DevNodeW(ctypes.byref(node), instance_id, 0) != CR_SUCCESS:
        return None
    kind, size = wintypes.ULONG(), wintypes.ULONG(512)
    buffer = ctypes.create_unicode_buffer(256)
    result = cfgmgr.CM_Get_DevNode_PropertyW(node, ctypes.byref(key), ctypes.byref(kind), buffer, ctypes.byref(size), 0)
    if result != CR_SUCCESS or kind.value != DEVPROP_TYPE_STRING:
        return None
    return buffer.value


def usb_device_id(adapter_id: str) -> str | None:
    """Instance id of the USB device that owns ``adapter_id``; ``None`` if it is not USB.

    Phones expose the network adapter as one interface (``...&MI_02``) of a
    composite device (``USB\\VID_05AC&PID_12A8\\<serial>``); some Android phones
    expose only RNDIS, and then the adapter is the device itself.
    """
    instance = pnp_instance_id(adapter_id)
    if not instance or not instance.upper().startswith("USB\\"):
        return None
    return parent_instance_id(instance) if "&MI_" in instance.upper() else instance


def usb_serial(adapter_id: str) -> tuple[str, str] | None:
    """``(vendor, serial)`` of the USB device behind ``adapter_id``."""
    device = usb_device_id(adapter_id)
    if not device:
        return None
    bus, _, rest = device.partition("\\")
    ids, _, serial = rest.partition("\\")
    vendor = ids.split("&")[0].upper()
    if bus.upper() != "USB" or not serial:
        return None
    return vendor, serial


def apple_usb_serial(adapter_id: str) -> str | None:
    """Serial of the Apple USB device behind ``adapter_id``; ``None`` if it is not one."""
    found = usb_serial(adapter_id)
    return found[1] if found and found[0] == APPLE_USB_VENDOR else None


def usb_product(adapter_id: str) -> str | None:
    """The product name the USB device behind ``adapter_id`` reports about itself."""
    device = usb_device_id(adapter_id)
    return clean_name(string_property(device, BUS_REPORTED_DEVICE_DESC)) if device else None

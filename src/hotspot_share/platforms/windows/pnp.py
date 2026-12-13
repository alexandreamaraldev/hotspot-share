"""Tie a network adapter to the USB device behind it (registry + cfgmgr32)."""

from __future__ import annotations

import ctypes
import winreg
from ctypes import wintypes

NET_CLASS = "{4d36e972-e325-11ce-bfc1-08002be10318}"
CR_SUCCESS = 0
MAX_DEVICE_ID = 200
APPLE_USB_VENDOR = "VID_05AC"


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
    cfgmgr = ctypes.WinDLL("cfgmgr32.dll")
    cfgmgr.CM_Locate_DevNodeW.argtypes = [ctypes.POINTER(wintypes.DWORD), wintypes.LPCWSTR, wintypes.ULONG]
    cfgmgr.CM_Get_Parent.argtypes = [ctypes.POINTER(wintypes.DWORD), wintypes.DWORD, wintypes.ULONG]
    cfgmgr.CM_Get_Device_IDW.argtypes = [wintypes.DWORD, wintypes.LPWSTR, wintypes.ULONG, wintypes.ULONG]

    node, parent = wintypes.DWORD(), wintypes.DWORD()
    if cfgmgr.CM_Locate_DevNodeW(ctypes.byref(node), instance_id, 0) != CR_SUCCESS:
        return None
    if cfgmgr.CM_Get_Parent(ctypes.byref(parent), node, 0) != CR_SUCCESS:
        return None
    buffer = ctypes.create_unicode_buffer(MAX_DEVICE_ID)
    if cfgmgr.CM_Get_Device_IDW(parent, buffer, MAX_DEVICE_ID, 0) != CR_SUCCESS:
        return None
    return buffer.value


def apple_usb_serial(adapter_id: str) -> str | None:
    """Serial of the Apple USB device that owns ``adapter_id``; ``None`` if it is not one.

    The adapter is an interface (``...&MI_02``) of the composite device whose
    instance id ends in the serial: ``USB\\VID_05AC&PID_12A8\\<serial>``.
    """
    instance = pnp_instance_id(adapter_id)
    parent = parent_instance_id(instance) if instance else None
    if not parent:
        return None
    bus, _, rest = parent.partition("\\")
    ids, _, serial = rest.partition("\\")
    if bus.upper() != "USB" or not ids.upper().startswith(APPLE_USB_VENDOR) or not serial:
        return None
    return serial

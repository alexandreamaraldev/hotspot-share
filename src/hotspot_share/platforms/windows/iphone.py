"""Apple Mobile Device Support: the driver behind iPhone USB tethering on Windows.

The MSI is downloaded at run time straight from Apple's CDN; it is never
redistributed. Before it runs it must match the pinned SHA-256 *and* carry a
valid Authenticode signature from Apple Inc. Everything goes through native
APIs: msi.dll (detection), wintrust.dll (signature) and ShellExecuteExW with the
``runas`` verb (UAC-elevated msiexec).

Apple's CDN paths are per build: when Apple pulls this one, update the four
constants below from the ``Apple.AppleMobileDeviceSupport`` winget manifest.
"""

from __future__ import annotations

import ctypes
import hashlib
import os
import platform
import shutil
import tempfile
import urllib.error
import urllib.request
from collections.abc import Callable
from ctypes import wintypes
from pathlib import Path

from ...errors import HotspotError

DRIVER_NAME = "Apple Mobile Device Support"
DRIVER_VERSION = "19.4.0.10"
DRIVER_URL = (
    "https://swcdn.apple.com/content/downloads/20/49/047-76422/"
    "qcw2a7028lr8yp4rdkrfyzkvlhi9q1gg2g/AppleMobileDeviceSupport64.msi"
)
DRIVER_SHA256 = "b60533fb54e7bd81ffc52d99678a9cce04e58cb54a76281bd7b1309f20d360e9"
# Stable across versions, unlike the ProductCode.
UPGRADE_CODE = "{5CF0656E-F3B8-11DB-BA81-804E56D89593}"
# 19.x: the feature holding usbaapl64/netaapl64. Its Condition table entry
# disables it on Windows 10+ unless INSTALL_DRIVERS is set, so a plain install
# registers the product *without* the tethering driver. 20.x dropped the feature
# (the drivers ship in the main one), so the feature alone cannot tell.
DRIVER_FEATURE = "MobileDrivers"
# What actually matters is that both packages are staged in the driver store:
# the USB device (appleusb) and the "Apple Mobile Device Ethernet" adapter
# (netaapl64). This holds across versions and however the product was installed.
APPLE_ADAPTER_PREFIX = "Apple Mobile Device"  # "Apple Mobile Device Ethernet"
DRIVER_STORE_PACKAGES = ("appleusb.inf_*", "netaapl64.inf_*")
MSIEXEC_PROPERTIES = "INSTALL_DRIVERS=1 ADDLOCAL=ALL"
INSTALLSTATE_LOCAL = 3
EXPECTED_SIGNER = "Apple Inc."

MAX_DOWNLOAD_BYTES = 100 * 1024 * 1024
CHUNK = 1024 * 1024
SUPPORTED_MACHINES = frozenset({"AMD64", "X86_64"})

ERROR_SUCCESS = 0
ERROR_NO_MORE_ITEMS = 259
ERROR_MORE_DATA = 234
ERROR_CANCELLED = 1223
ERROR_INSTALL_USEREXIT = 1602
ERROR_INSTALL_ALREADY_RUNNING = 1618
ERROR_PRODUCT_VERSION = 1638  # another version of the product is installed (newer)
ERROR_SUCCESS_REBOOT_INITIATED = 1641
ERROR_SUCCESS_REBOOT_REQUIRED = 3010

Progress = Callable[[str], None]


# -- detection (msi.dll) ------------------------------------------------------

def _msi():
    msi = ctypes.WinDLL("msi.dll")
    msi.MsiEnumRelatedProductsW.argtypes = [wintypes.LPCWSTR, wintypes.DWORD, wintypes.DWORD, wintypes.LPWSTR]
    msi.MsiEnumRelatedProductsW.restype = wintypes.UINT
    msi.MsiGetProductInfoW.argtypes = [
        wintypes.LPCWSTR,
        wintypes.LPCWSTR,
        wintypes.LPWSTR,
        ctypes.POINTER(wintypes.DWORD),
    ]
    msi.MsiGetProductInfoW.restype = wintypes.UINT
    msi.MsiQueryFeatureStateW.argtypes = [wintypes.LPCWSTR, wintypes.LPCWSTR]
    msi.MsiQueryFeatureStateW.restype = ctypes.c_int
    return msi


def related_products(upgrade_code: str = UPGRADE_CODE) -> list[str]:
    """ProductCodes of installed products sharing ``upgrade_code``."""
    msi = _msi()
    products = []
    index = 0
    while True:
        buffer = ctypes.create_unicode_buffer(39)  # GUID + NUL
        result = msi.MsiEnumRelatedProductsW(upgrade_code, 0, index, buffer)
        if result == ERROR_NO_MORE_ITEMS:
            return products
        if result != ERROR_SUCCESS:
            raise ctypes.WinError(result)
        products.append(buffer.value)
        index += 1


def product_version(product_code: str) -> str | None:
    msi = _msi()
    size = wintypes.DWORD(64)
    buffer = ctypes.create_unicode_buffer(size.value)
    result = msi.MsiGetProductInfoW(product_code, "VersionString", buffer, ctypes.byref(size))
    if result == ERROR_MORE_DATA:
        size.value += 1
        buffer = ctypes.create_unicode_buffer(size.value)
        result = msi.MsiGetProductInfoW(product_code, "VersionString", buffer, ctypes.byref(size))
    return buffer.value if result == ERROR_SUCCESS else None


def driver_store() -> Path:
    return Path(os.environ.get("SystemRoot", r"C:\Windows")) / "System32" / "DriverStore" / "FileRepository"


def drivers_staged(store: Path | None = None) -> bool:
    """Whether the USB and Ethernet driver packages are in the Windows driver store."""
    store = store or driver_store()
    return all(next(store.glob(package), None) is not None for package in DRIVER_STORE_PACKAGES)


def drivers_installed(product_code: str, *, staged: Callable[[], bool] = drivers_staged) -> bool:
    """Whether the tethering drivers came with ``product_code``.

    True when the 19.x ``MobileDrivers`` feature is installed locally, or when
    the driver packages are staged (20.x has no such feature).
    """
    if _msi().MsiQueryFeatureStateW(product_code, DRIVER_FEATURE) == INSTALLSTATE_LOCAL:
        return True
    return staged()


def installed_version(
    *,
    related: Callable[[], list[str]] = related_products,
    version: Callable[[str], str | None] = product_version,
    has_drivers: Callable[[str], bool] = drivers_installed,
) -> str | None:
    """Version of Apple Mobile Device Support *with its drivers*, ``None`` otherwise.

    The product alone is not enough: without the drivers no "Apple Mobile Device
    Ethernet" adapter can appear.
    """
    for product in related():
        if has_drivers(product):
            return version(product) or "unknown"
    return None


def device_label(adapter_description: str) -> str | None:
    """"iPhone" for the adapter Apple's driver creates: Windows only names it "Ethernet N"."""
    return "iPhone" if adapter_description.startswith(APPLE_ADAPTER_PREFIX) else None


# -- download -----------------------------------------------------------------

def download(directory: Path, *, urlopen=urllib.request.urlopen, progress: Progress = lambda _: None) -> Path:
    """Download the pinned MSI into ``directory``; reject anything not matching the hash."""
    target = directory / Path(DRIVER_URL).name
    digest = hashlib.sha256()
    size = 0
    try:
        with urlopen(DRIVER_URL, timeout=60) as response, target.open("wb") as output:
            total = int(response.headers.get("Content-Length") or 0)
            if total > MAX_DOWNLOAD_BYTES:
                raise HotspotError(f"Refusing {total} byte download (limit {MAX_DOWNLOAD_BYTES}).")
            while chunk := response.read(CHUNK):
                size += len(chunk)
                if size > MAX_DOWNLOAD_BYTES:
                    raise HotspotError(f"Download exceeded {MAX_DOWNLOAD_BYTES} bytes; aborting.")
                digest.update(chunk)
                output.write(chunk)
                if total:
                    progress(f"\r  {size * 100 // total:3d}% of {total // (1024 * 1024)} MiB")
        progress("\n")
    except urllib.error.HTTPError as error:
        target.unlink(missing_ok=True)
        if error.code in (403, 404, 410):
            raise HotspotError(
                f"Apple no longer serves {DRIVER_NAME} {DRIVER_VERSION} at the pinned URL "
                f"(HTTP {error.code}). Update hotspot-share, or install the 'Apple Devices' "
                "app from the Microsoft Store."
            ) from error
        raise HotspotError(f"Download failed: HTTP {error.code}") from error
    except (urllib.error.URLError, OSError) as error:
        target.unlink(missing_ok=True)
        raise HotspotError(f"Download failed: {getattr(error, 'reason', error)}") from error
    except BaseException:
        target.unlink(missing_ok=True)
        raise

    if digest.hexdigest() != DRIVER_SHA256:
        target.unlink(missing_ok=True)
        raise HotspotError(
            f"SHA-256 mismatch for {target.name}: got {digest.hexdigest()}, "
            f"expected {DRIVER_SHA256}. The file was deleted and not executed."
        )
    return target


def sha256_file(path: Path) -> str:
    digest = hashlib.sha256()
    with path.open("rb") as handle:
        while chunk := handle.read(CHUNK):
            digest.update(chunk)
    return digest.hexdigest()


# -- Authenticode (wintrust.dll) ----------------------------------------------

class _GUID(ctypes.Structure):
    _fields_ = [
        ("Data1", wintypes.DWORD),
        ("Data2", wintypes.WORD),
        ("Data3", wintypes.WORD),
        ("Data4", ctypes.c_ubyte * 8),
    ]


WINTRUST_ACTION_GENERIC_VERIFY_V2 = _GUID(
    0x00AAC56B, 0xCD44, 0x11D0, (ctypes.c_ubyte * 8)(0x8C, 0xC2, 0x00, 0xC0, 0x4F, 0xC2, 0x95, 0xEE)
)


class _WINTRUST_FILE_INFO(ctypes.Structure):
    _fields_ = [
        ("cbStruct", wintypes.DWORD),
        ("pcwszFilePath", wintypes.LPCWSTR),
        ("hFile", wintypes.HANDLE),
        ("pgKnownSubject", ctypes.c_void_p),
    ]


class _WINTRUST_DATA(ctypes.Structure):
    _fields_ = [
        ("cbStruct", wintypes.DWORD),
        ("pPolicyCallbackData", ctypes.c_void_p),
        ("pSIPClientData", ctypes.c_void_p),
        ("dwUIChoice", wintypes.DWORD),
        ("fdwRevocationChecks", wintypes.DWORD),
        ("dwUnionChoice", wintypes.DWORD),
        ("pFile", ctypes.POINTER(_WINTRUST_FILE_INFO)),
        ("dwStateAction", wintypes.DWORD),
        ("hWVTStateData", wintypes.HANDLE),
        ("pwszURLReference", wintypes.LPWSTR),
        ("dwProvFlags", wintypes.DWORD),
        ("dwUIContext", wintypes.DWORD),
        ("pSignatureSettings", ctypes.c_void_p),
    ]


class _CRYPT_PROVIDER_CERT(ctypes.Structure):
    # Only the prefix we read; wintrust owns the memory.
    _fields_ = [("cbStruct", wintypes.DWORD), ("pCert", ctypes.c_void_p)]


WTD_UI_NONE = 2
WTD_REVOKE_NONE = 0
WTD_CHOICE_FILE = 1
WTD_STATEACTION_VERIFY = 1
WTD_STATEACTION_CLOSE = 2
CERT_NAME_SIMPLE_DISPLAY_TYPE = 4


def authenticode_signer(path: Path) -> str:
    """Verify ``path``'s Authenticode signature and return the signer's display name."""
    wintrust = ctypes.WinDLL("wintrust.dll")
    crypt32 = ctypes.WinDLL("crypt32.dll")
    wintrust.WinVerifyTrust.argtypes = [wintypes.HWND, ctypes.POINTER(_GUID), ctypes.c_void_p]
    wintrust.WinVerifyTrust.restype = wintypes.LONG
    wintrust.WTHelperProvDataFromStateData.argtypes = [wintypes.HANDLE]
    wintrust.WTHelperProvDataFromStateData.restype = ctypes.c_void_p
    wintrust.WTHelperGetProvSignerFromChain.argtypes = [ctypes.c_void_p, wintypes.DWORD, wintypes.BOOL, wintypes.DWORD]
    wintrust.WTHelperGetProvSignerFromChain.restype = ctypes.c_void_p
    wintrust.WTHelperGetProvCertFromChain.argtypes = [ctypes.c_void_p, wintypes.DWORD]
    wintrust.WTHelperGetProvCertFromChain.restype = ctypes.POINTER(_CRYPT_PROVIDER_CERT)
    crypt32.CertGetNameStringW.argtypes = [
        ctypes.c_void_p,
        wintypes.DWORD,
        wintypes.DWORD,
        ctypes.c_void_p,
        wintypes.LPWSTR,
        wintypes.DWORD,
    ]
    crypt32.CertGetNameStringW.restype = wintypes.DWORD

    file_info = _WINTRUST_FILE_INFO(ctypes.sizeof(_WINTRUST_FILE_INFO), str(path), None, None)
    data = _WINTRUST_DATA()
    data.cbStruct = ctypes.sizeof(_WINTRUST_DATA)
    data.dwUIChoice = WTD_UI_NONE
    data.fdwRevocationChecks = WTD_REVOKE_NONE
    data.dwUnionChoice = WTD_CHOICE_FILE
    data.pFile = ctypes.pointer(file_info)
    data.dwStateAction = WTD_STATEACTION_VERIFY

    action = WINTRUST_ACTION_GENERIC_VERIFY_V2
    result = wintrust.WinVerifyTrust(None, ctypes.byref(action), ctypes.byref(data))
    try:
        if result != 0:
            raise HotspotError(f"Invalid Authenticode signature on {path.name} (0x{result & 0xFFFFFFFF:08X}).")
        provider = wintrust.WTHelperProvDataFromStateData(data.hWVTStateData)
        signer = wintrust.WTHelperGetProvSignerFromChain(provider, 0, False, 0) if provider else None
        cert = wintrust.WTHelperGetProvCertFromChain(signer, 0) if signer else None
        if not cert:
            raise HotspotError(f"Cannot read the signer of {path.name}.")
        name = ctypes.create_unicode_buffer(256)
        crypt32.CertGetNameStringW(cert.contents.pCert, CERT_NAME_SIMPLE_DISPLAY_TYPE, 0, None, name, 256)
        return name.value
    finally:
        data.dwStateAction = WTD_STATEACTION_CLOSE
        wintrust.WinVerifyTrust(None, ctypes.byref(action), ctypes.byref(data))


# -- elevated install (shell32 + kernel32) ------------------------------------

class _SHELLEXECUTEINFOW(ctypes.Structure):
    _fields_ = [
        ("cbSize", wintypes.DWORD),
        ("fMask", wintypes.ULONG),
        ("hwnd", wintypes.HWND),
        ("lpVerb", wintypes.LPCWSTR),
        ("lpFile", wintypes.LPCWSTR),
        ("lpParameters", wintypes.LPCWSTR),
        ("lpDirectory", wintypes.LPCWSTR),
        ("nShow", ctypes.c_int),
        ("hInstApp", wintypes.HINSTANCE),
        ("lpIDList", ctypes.c_void_p),
        ("lpClass", wintypes.LPCWSTR),
        ("hkeyClass", wintypes.HKEY),
        ("dwHotKey", wintypes.DWORD),
        ("hIconOrMonitor", wintypes.HANDLE),
        ("hProcess", wintypes.HANDLE),
    ]


SEE_MASK_NOCLOSEPROCESS = 0x00000040
SEE_MASK_NOASYNC = 0x00000100
SW_SHOWNORMAL = 1
INFINITE = 0xFFFFFFFF
GENERIC_READ = 0x80000000
FILE_SHARE_READ = 0x00000001
OPEN_EXISTING = 3
INVALID_HANDLE_VALUE = wintypes.HANDLE(-1).value


def run_elevated_msiexec(msi: Path) -> int:
    """Run ``msiexec /i`` through a UAC prompt and return its exit code."""
    shell32 = ctypes.WinDLL("shell32.dll", use_last_error=True)
    kernel32 = ctypes.WinDLL("kernel32.dll", use_last_error=True)
    shell32.ShellExecuteExW.argtypes = [ctypes.POINTER(_SHELLEXECUTEINFOW)]
    shell32.ShellExecuteExW.restype = wintypes.BOOL
    kernel32.WaitForSingleObject.argtypes = [wintypes.HANDLE, wintypes.DWORD]
    kernel32.GetExitCodeProcess.argtypes = [wintypes.HANDLE, ctypes.POINTER(wintypes.DWORD)]
    kernel32.CloseHandle.argtypes = [wintypes.HANDLE]

    info = _SHELLEXECUTEINFOW()
    info.cbSize = ctypes.sizeof(info)
    info.fMask = SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC
    info.lpVerb = "runas"
    info.lpFile = "msiexec.exe"
    info.lpParameters = f'/i "{msi}" /qb /norestart {MSIEXEC_PROPERTIES}'
    info.nShow = SW_SHOWNORMAL
    if not shell32.ShellExecuteExW(ctypes.byref(info)):
        return ctypes.get_last_error()  # ERROR_CANCELLED when UAC is declined
    try:
        kernel32.WaitForSingleObject(info.hProcess, INFINITE)
        code = wintypes.DWORD()
        if not kernel32.GetExitCodeProcess(info.hProcess, ctypes.byref(code)):
            raise ctypes.WinError(ctypes.get_last_error())
        return code.value
    finally:
        kernel32.CloseHandle(info.hProcess)


class _ReadLock:
    """Hold a handle that denies writes/deletes so the verified file cannot be swapped."""

    def __init__(self, path: Path) -> None:
        self._kernel32 = ctypes.WinDLL("kernel32.dll", use_last_error=True)
        self._kernel32.CreateFileW.argtypes = [
            wintypes.LPCWSTR,
            wintypes.DWORD,
            wintypes.DWORD,
            ctypes.c_void_p,
            wintypes.DWORD,
            wintypes.DWORD,
            wintypes.HANDLE,
        ]
        self._kernel32.CreateFileW.restype = wintypes.HANDLE
        self._kernel32.CloseHandle.argtypes = [wintypes.HANDLE]
        self._path = path
        self._handle = None

    def __enter__(self) -> _ReadLock:
        handle = self._kernel32.CreateFileW(
            str(self._path), GENERIC_READ, FILE_SHARE_READ, None, OPEN_EXISTING, 0, None
        )
        if handle == INVALID_HANDLE_VALUE:
            raise ctypes.WinError(ctypes.get_last_error())
        self._handle = handle
        return self

    def __exit__(self, *_exc) -> None:
        self._kernel32.CloseHandle(self._handle)


# -- orchestration ------------------------------------------------------------

def interpret_exit_code(code: int) -> str | None:
    """Return a note for successful codes, raise ``HotspotError`` for failures."""
    if code == ERROR_SUCCESS:
        return None
    if code in (ERROR_SUCCESS_REBOOT_REQUIRED, ERROR_SUCCESS_REBOOT_INITIATED):
        return "Restart Windows to finish installing the driver."
    if code in (ERROR_CANCELLED, ERROR_INSTALL_USEREXIT):
        raise HotspotError("Installation cancelled.")
    if code == ERROR_INSTALL_ALREADY_RUNNING:
        raise HotspotError("Another installation is in progress; try again when it finishes.")
    if code == ERROR_PRODUCT_VERSION:
        raise HotspotError(
            f"A newer {DRIVER_NAME} than {DRIVER_VERSION} is already installed and Windows "
            "Installer will not downgrade it. Repair it from Apps > Installed apps, or "
            "uninstall it and run this again."
        )
    raise HotspotError(f"msiexec failed with exit code {code}.")


def install(
    *,
    force: bool = False,
    progress: Progress = lambda _: None,
    machine: Callable[[], str] = platform.machine,
    current_version: Callable[[], str | None] = installed_version,
    fetch: Callable[..., Path] = download,
    signer: Callable[[Path], str] = authenticode_signer,
    lock: Callable[[Path], object] = _ReadLock,
    rehash: Callable[[Path], str] = sha256_file,
    run: Callable[[Path], int] = run_elevated_msiexec,
) -> str | None:
    """Download, verify and install the driver. Returns an optional note (e.g. reboot)."""
    if machine().upper() not in SUPPORTED_MACHINES:
        raise HotspotError(
            f"The pinned {DRIVER_NAME} package is x64-only; this machine is {machine()}. "
            "Install the 'Apple Devices' app from the Microsoft Store instead."
        )
    version = current_version()
    if version is not None and not force:
        return f"{DRIVER_NAME} {version} is already installed (use --force to reinstall)."

    directory = Path(tempfile.mkdtemp(prefix="hotspot-share-"))
    try:
        progress(f"Downloading {DRIVER_NAME} {DRIVER_VERSION} from {DRIVER_URL.split('/')[2]}\n")
        msi = fetch(directory, progress=progress)
        with lock(msi):
            if rehash(msi) != DRIVER_SHA256:
                raise HotspotError("The installer changed on disk after download; aborting.")
            name = signer(msi)
            if name != EXPECTED_SIGNER:
                raise HotspotError(f"Installer is signed by {name!r}, expected {EXPECTED_SIGNER!r}.")
            progress(f"SHA-256 and Apple signature verified. Approve the UAC prompt to install.\n")
            return interpret_exit_code(run(msi))
    finally:
        shutil.rmtree(directory, ignore_errors=True)

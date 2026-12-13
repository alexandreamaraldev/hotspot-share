"""Apple Mobile Device Support: the driver behind iPhone USB tethering on Windows.

The MSI is downloaded at run time straight from Apple's CDN; it is never
redistributed. Before it runs it must match the pinned SHA-256 *and* carry a
valid Authenticode signature from Apple Inc. (see ``authenticode``). Everything
goes through native APIs: msi.dll (detection) and, in ``elevation``,
ShellExecuteExW with the ``runas`` verb (UAC-elevated msiexec).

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
from .authenticode import authenticode_signer
from .elevation import ReadLock, run_elevated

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


# -- elevated install ---------------------------------------------------------

def run_elevated_msiexec(msi: Path) -> int:
    """Run ``msiexec /i`` on ``msi`` through a UAC prompt and return its exit code."""
    return run_elevated("msiexec.exe", f'/i "{msi}" /qb /norestart {MSIEXEC_PROPERTIES}')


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
    lock: Callable[[Path], object] = ReadLock,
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
            progress("SHA-256 and Apple signature verified. Approve the UAC prompt to install.\n")
            return interpret_exit_code(run(msi))
    finally:
        shutil.rmtree(directory, ignore_errors=True)

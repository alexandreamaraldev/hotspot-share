"""iPhone driver installer logic; network, UAC and msiexec are always faked."""

from __future__ import annotations

import hashlib
import io
import sys
import urllib.error
from pathlib import Path

import pytest

from hotspot_share.errors import HotspotError

pytestmark = pytest.mark.skipif(sys.platform != "win32", reason="Windows-only APIs")

if sys.platform == "win32":
    from hotspot_share.platforms.windows import iphone as ip

PAYLOAD = b"fake msi payload"


class FakeResponse(io.BytesIO):
    def __init__(self, data: bytes, length: int | None = None) -> None:
        super().__init__(data)
        self.headers = {"Content-Length": str(len(data) if length is None else length)}


def opener(data: bytes = PAYLOAD, length: int | None = None):
    def urlopen(url, timeout):
        assert url == ip.DRIVER_URL
        return FakeResponse(data, length)

    return urlopen


@pytest.fixture
def pinned(monkeypatch):
    monkeypatch.setattr(ip, "DRIVER_SHA256", hashlib.sha256(PAYLOAD).hexdigest())


def test_download_accepts_pinned_hash(tmp_path: Path, pinned) -> None:
    messages: list[str] = []
    path = ip.download(tmp_path, urlopen=opener(), progress=messages.append)
    assert path.read_bytes() == PAYLOAD
    assert path.name == "AppleMobileDeviceSupport64.msi"
    assert any("%" in message for message in messages)


def test_download_deletes_file_on_hash_mismatch(tmp_path: Path, pinned) -> None:
    with pytest.raises(HotspotError, match="SHA-256 mismatch.*not executed"):
        ip.download(tmp_path, urlopen=opener(b"tampered"))
    assert list(tmp_path.iterdir()) == []


def test_download_refuses_oversized_content_length(tmp_path: Path, pinned) -> None:
    with pytest.raises(HotspotError, match="Refusing"):
        ip.download(tmp_path, urlopen=opener(length=ip.MAX_DOWNLOAD_BYTES + 1))
    assert list(tmp_path.iterdir()) == []


def test_download_caps_streamed_size(tmp_path: Path, pinned, monkeypatch) -> None:
    monkeypatch.setattr(ip, "MAX_DOWNLOAD_BYTES", 4)
    with pytest.raises(HotspotError, match="exceeded"):
        ip.download(tmp_path, urlopen=opener(length=0))
    assert list(tmp_path.iterdir()) == []


@pytest.mark.parametrize("code", [404, 410])
def test_download_explains_removed_url(tmp_path: Path, code: int) -> None:
    def urlopen(url, timeout):
        raise urllib.error.HTTPError(url, code, "gone", {}, None)

    with pytest.raises(HotspotError, match="no longer serves.*Apple Devices"):
        ip.download(tmp_path, urlopen=urlopen)


def test_download_network_error(tmp_path: Path) -> None:
    def urlopen(url, timeout):
        raise urllib.error.URLError("offline")

    with pytest.raises(HotspotError, match="Download failed: offline"):
        ip.download(tmp_path, urlopen=urlopen)


class Installer:
    """Records the pipeline; every step can be overridden per test."""

    def __init__(self, *, version=None, machine="AMD64", signer=None, code=0, rehash=None) -> None:
        self.steps: list[str] = []
        self.version = version
        self.machine = machine
        self.signer_name = signer or ip.EXPECTED_SIGNER
        self.code = code
        self.rehash_value = rehash
        self.directory: Path | None = None

    def fetch(self, directory: Path, progress) -> Path:
        self.steps.append("fetch")
        self.directory = directory
        path = directory / "x.msi"
        path.write_bytes(PAYLOAD)
        return path

    def lock(self, path: Path):
        installer = self

        class Lock:
            def __enter__(self):
                installer.steps.append("lock")

            def __exit__(self, *exc):
                installer.steps.append("unlock")

        return Lock()

    def rehash(self, path: Path) -> str:
        self.steps.append("rehash")
        return self.rehash_value or ip.DRIVER_SHA256

    def signer(self, path: Path) -> str:
        self.steps.append("signer")
        return self.signer_name

    def run(self, path: Path) -> int:
        self.steps.append("run")
        assert path.exists()
        return self.code

    def __call__(self, **kwargs):
        return ip.install(
            machine=lambda: self.machine,
            current_version=lambda: self.version,
            fetch=self.fetch,
            signer=self.signer,
            lock=self.lock,
            rehash=self.rehash,
            run=self.run,
            **kwargs,
        )


def test_install_pipeline_order_and_cleanup() -> None:
    installer = Installer()
    assert installer() is None
    assert installer.steps == ["fetch", "lock", "rehash", "signer", "run", "unlock"]
    assert not installer.directory.exists()


def test_already_installed_skips_download() -> None:
    installer = Installer(version="19.4.0.10")
    assert "already installed" in installer()
    assert installer.steps == []


def test_force_reinstalls() -> None:
    installer = Installer(version="19.4.0.10")
    installer(force=True)
    assert "run" in installer.steps


def test_arm64_is_refused() -> None:
    installer = Installer(machine="ARM64")
    with pytest.raises(HotspotError, match="x64-only"):
        installer()
    assert installer.steps == []


def test_wrong_signer_never_runs() -> None:
    installer = Installer(signer="Evil Corp")
    with pytest.raises(HotspotError, match="'Evil Corp'"):
        installer()
    assert "run" not in installer.steps
    assert not installer.directory.exists()


def test_file_swapped_after_download_never_runs() -> None:
    installer = Installer(rehash="0" * 64)
    with pytest.raises(HotspotError, match="changed on disk"):
        installer()
    assert "run" not in installer.steps


@pytest.mark.parametrize(
    ("code", "outcome"),
    [
        (0, None),
        (3010, "Restart Windows"),
        (1641, "Restart Windows"),
        (1223, HotspotError("cancelled")),
        (1602, HotspotError("cancelled")),
        (1618, HotspotError("Another installation")),
        (1638, HotspotError("newer Apple Mobile Device Support")),
        (1603, HotspotError("exit code 1603")),
    ],
)
def test_exit_codes(code: int, outcome) -> None:
    installer = Installer(code=code)
    if isinstance(outcome, HotspotError):
        with pytest.raises(HotspotError, match=str(outcome)):
            installer()
    elif outcome is None:
        assert installer() is None
    else:
        assert outcome in installer()


def test_installed_version_requires_the_driver_feature() -> None:
    def version(**overrides):
        kwargs = {"related": lambda: ["{A}"], "version": lambda code: "19.4", "has_drivers": lambda code: True}
        return ip.installed_version(**{**kwargs, **overrides})

    assert version() == "19.4"
    assert version(related=lambda: []) is None
    assert version(version=lambda code: None) == "unknown"
    # product registered but MobileDrivers skipped (the default on Windows 10+)
    assert version(has_drivers=lambda code: False) is None


def test_device_label_names_the_apple_adapter() -> None:
    assert ip.device_label("Apple Mobile Device Ethernet") == "iPhone"
    assert ip.device_label("Realtek PCIe GbE Family Controller") is None


def test_apple_usb_serial_reads_the_parent_device(monkeypatch) -> None:
    from hotspot_share.platforms.windows import pnp

    monkeypatch.setattr(pnp, "pnp_instance_id", lambda adapter: "USB\\VID_05AC&PID_12A8&MI_02\\9&1&0&0002")
    parent = "USB\\VID_05AC&PID_12A8\\0000810100012D542E28801E"
    monkeypatch.setattr(pnp, "parent_instance_id", lambda instance: parent)
    assert pnp.apple_usb_serial("{x}") == "0000810100012D542E28801E"
    monkeypatch.setattr(pnp, "parent_instance_id", lambda instance: "USB\\VID_0BDA&PID_8153\\000001")
    assert pnp.apple_usb_serial("{x}") is None  # not an Apple device
    monkeypatch.setattr(pnp, "parent_instance_id", lambda instance: "PCI\\VEN_8086&DEV_1\\4&1&0&00E0")
    assert pnp.apple_usb_serial("{x}") is None


def test_unknown_adapter_has_no_pnp_device() -> None:
    from hotspot_share.platforms.windows import pnp

    assert pnp.apple_usb_serial("{00000000-0000-0000-0000-000000000000}") is None


def staged_store(tmp_path: Path, *packages: str) -> Path:
    for package in packages:
        (tmp_path / package).mkdir()
    return tmp_path


def test_drivers_staged_needs_both_packages(tmp_path: Path) -> None:
    assert not ip.drivers_staged(tmp_path)
    store = staged_store(tmp_path, "netaapl64.inf_amd64_56f23639c9617984")
    assert not ip.drivers_staged(store)  # Ethernet without the USB driver
    staged_store(tmp_path, "appleusb.inf_amd64_3866887075459a3d")
    assert ip.drivers_staged(store)


def test_drivers_installed_without_the_feature_uses_the_driver_store() -> None:
    # 20.x has no MobileDrivers feature (state -1), 19.x without INSTALL_DRIVERS has it
    # skipped; only the staged packages tell them apart.
    unknown_product = "{00000000-0000-0000-0000-000000000000}"
    assert ip.drivers_installed(unknown_product, staged=lambda: True)
    assert not ip.drivers_installed(unknown_product, staged=lambda: False)


def test_msiexec_forces_the_driver_feature() -> None:
    # AMDS disables MobileDrivers on Windows 10+ unless INSTALL_DRIVERS is set.
    assert "INSTALL_DRIVERS=1" in ip.MSIEXEC_PROPERTIES
    assert "ADDLOCAL=ALL" in ip.MSIEXEC_PROPERTIES


def test_related_products_against_real_msi_dll() -> None:
    assert ip.related_products("{00000000-0000-0000-0000-000000000000}") == []


def test_unsigned_file_fails_authenticode(tmp_path: Path) -> None:
    unsigned = tmp_path / "unsigned.msi"
    unsigned.write_bytes(b"not signed")
    with pytest.raises(HotspotError, match="Invalid Authenticode"):
        ip.authenticode_signer(unsigned)


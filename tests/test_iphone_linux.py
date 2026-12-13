from __future__ import annotations

from pathlib import Path

from hotspot_share.platforms.linux import iphone
from hotspot_share.platforms.linux.kernel import module_available

RELEASE = "6.8.0-test"


def rootfs(tmp_path: Path, *, loaded=False, dep="", builtin="", usbmuxd=False) -> Path:
    modules = tmp_path / "lib/modules" / RELEASE
    modules.mkdir(parents=True)
    (modules / "modules.dep").write_text(dep)
    (modules / "modules.builtin").write_text(builtin)
    if loaded:
        (tmp_path / "sys/module/ipheth").mkdir(parents=True)
    if usbmuxd:
        (tmp_path / "usr/sbin").mkdir(parents=True)
        (tmp_path / "usr/sbin/usbmuxd").write_text("")
    return tmp_path


def status(root: Path):
    return iphone.status(root, RELEASE, which=lambda name: None)


def test_everything_present_via_loaded_module(tmp_path: Path) -> None:
    result = status(rootfs(tmp_path, loaded=True, usbmuxd=True))
    assert result.installed and result.hints == ()


def test_module_found_in_modules_dep(tmp_path: Path) -> None:
    dep = "kernel/drivers/net/usb/ipheth.ko.zst: kernel/drivers/net/mii.ko.zst\n"
    assert module_available("ipheth", rootfs(tmp_path, dep=dep), RELEASE)


def test_module_found_as_builtin(tmp_path: Path) -> None:
    assert module_available("ipheth", rootfs(tmp_path, builtin="kernel/drivers/net/usb/ipheth.ko\n"), RELEASE)


def test_missing_pieces_produce_hints(tmp_path: Path) -> None:
    result = status(rootfs(tmp_path))
    assert not result.installed
    assert [hint.split(" ")[0] for hint in result.hints] == ["ipheth", "usbmuxd"]


def test_usbmuxd_on_path(tmp_path: Path) -> None:
    assert iphone.usbmuxd_available(tmp_path, which=lambda name: "/usr/bin/usbmuxd")


def test_missing_kernel_tree_is_not_an_error(tmp_path: Path) -> None:
    assert not module_available("ipheth", tmp_path, "nonexistent")

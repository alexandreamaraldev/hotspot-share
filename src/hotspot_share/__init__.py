"""Cross-platform Wi-Fi hotspot management."""

from importlib.metadata import PackageNotFoundError, version

try:
    __version__ = version("hotspot-share")
except PackageNotFoundError:  # pragma: no cover - source tree without metadata
    __version__ = "0+unknown"

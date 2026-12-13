"""What the project knows about phones, whatever the operating system."""

from __future__ import annotations

IPHONE = "iPhone"
ANDROID = "Android"

MAX_NAME = 64


def clean_name(name: object) -> str | None:
    """A printable one-line name.

    Names come from the phone (or its USB descriptors) and end up in the
    terminal, so control characters such as escape sequences are dropped.
    """
    if not isinstance(name, str):
        return None
    name = "".join(char for char in name if char.isprintable()).strip()[:MAX_NAME]
    return name or None

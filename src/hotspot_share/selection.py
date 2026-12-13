"""Pure helpers to resolve user-supplied adapter and connection names."""

from __future__ import annotations

import uuid
from collections.abc import Callable, Iterable, Sequence
from typing import TypeVar

from .errors import HotspotError

T = TypeVar("T")


def normalize_guid(value: str) -> str:
    """Normalize ``{GUID}``, ``prefix_GUID`` and bare GUIDs to lowercase form.

    Raises ``ValueError`` when ``value`` does not contain a GUID.
    """
    return str(uuid.UUID(value.strip().strip("{}").rsplit("_", 1)[-1]))


def fold(value: str) -> str:
    """Comparison key: canonical GUID when ``value`` is one, casefolded text otherwise."""
    try:
        return normalize_guid(value)
    except ValueError:
        return value.strip().casefold()


def find_one(
    items: Sequence[T],
    query: str,
    *,
    kind: str,
    keys: Callable[[T], Iterable[str | None]],
    label: Callable[[T], str],
) -> T:
    """Return the single item for which any key matches ``query``.

    Raises ``HotspotError`` listing the candidates when nothing or more than one
    item matches, so the user can fix the name without running ``list``.
    """
    wanted = fold(query)
    matches = [item for item in items if any(key and fold(key) == wanted for key in keys(item))]
    if len(matches) == 1:
        return matches[0]

    if not matches:
        available = ", ".join(label(item) for item in items) or "none"
        raise HotspotError(f"{kind} {query!r} not found. Available: {available}")
    ambiguous = ", ".join(label(item) for item in matches)
    raise HotspotError(f"{kind} {query!r} is ambiguous: {ambiguous}")

from __future__ import annotations

import pytest

from hotspot_share.errors import HotspotError
from hotspot_share.selection import find_one, fold, normalize_guid

GUID = "c2e54dec-e50e-4ff9-8559-ed50176f8474"


@pytest.mark.parametrize(
    "value",
    [GUID, GUID.upper(), "{" + GUID.upper() + "}", "\\DEVICE\\TCPIP_{" + GUID + "}", f"  {GUID} "],
)
def test_normalize_guid_accepts_windows_spellings(value: str) -> None:
    assert normalize_guid(value) == GUID


def test_normalize_guid_rejects_names() -> None:
    with pytest.raises(ValueError):
        normalize_guid("Wi-Fi 2")


def test_fold_is_case_insensitive_for_names() -> None:
    assert fold(" Wi-Fi ") == fold("wi-fi")


ITEMS = [("Wi-Fi", "Intel AX201", GUID), ("Wi-Fi 2", "Realtek", "0f32332e-bbf1-4224-a3a7-c3157f45de75")]


def pick(query: str):
    return find_one(ITEMS, query, kind="Adapter", keys=lambda item: item, label=lambda item: item[0])


@pytest.mark.parametrize("query", ["wi-fi", "INTEL ax201", "{" + GUID.upper() + "}"])
def test_find_one_matches_any_key(query: str) -> None:
    assert pick(query) is ITEMS[0]


def test_find_one_lists_candidates_when_missing() -> None:
    with pytest.raises(HotspotError, match=r"'eth9' not found\. Available: Wi-Fi, Wi-Fi 2"):
        pick("eth9")


def test_find_one_reports_ambiguity() -> None:
    items = [("a", "same"), ("b", "same")]
    with pytest.raises(HotspotError, match="ambiguous: a, b"):
        find_one(items, "same", kind="Source", keys=lambda item: item, label=lambda item: item[0])


def test_find_one_ignores_empty_keys() -> None:
    items = [("a", None), ("b", "")]
    with pytest.raises(HotspotError, match="not found"):
        find_one(items, "", kind="X", keys=lambda item: item[1:], label=lambda item: item[0])

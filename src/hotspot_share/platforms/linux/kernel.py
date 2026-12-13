"""Is a kernel module loaded, built in, or installed for the running kernel?"""

from __future__ import annotations

import platform
from pathlib import Path


def module_available(name: str, root: Path = Path("/"), release: str | None = None) -> bool:
    if (root / "sys/module" / name).exists():
        return True
    modules = root / "lib/modules" / (release or platform.release())
    for index in ("modules.builtin", "modules.dep"):
        try:
            if f"/{name}.ko" in (modules / index).read_text(encoding="utf-8", errors="replace"):
                return True
        except OSError:
            continue
    return False

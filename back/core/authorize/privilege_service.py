"""Read the bundled privilege declarations for Python development tools."""

import re
from pathlib import Path


_SOURCE = Path(__file__).with_name("privileges.catalog")
_DECLARATION = re.compile(r"(?:app|core|bridge)(?:\.[a-z0-9_]+)+\s+([A-Z][A-Z0-9_]{0,99})")


class PrivilegeService:
    def get_code_privileges(self) -> dict[str, str]:
        """Return the labels declared in the same source that Rust embeds."""
        labels: dict[str, str] = {}
        for number, line in enumerate(_SOURCE.read_text(encoding="utf-8").splitlines(), 1):
            declaration = line.strip()
            if not declaration or declaration.startswith("#"):
                continue
            match = _DECLARATION.fullmatch(declaration)
            if match is None:
                raise ValueError(f"Invalid privilege declaration on line {number}")
            code = match.group(1)
            if code in labels:
                raise ValueError(f"Duplicate privilege declaration for {code} on line {number}")
            labels[code] = f"privilege.{code}"
        if not labels:
            raise ValueError("The privilege catalogue is empty")
        return labels

"""Credential retention and redaction shared by editor deployment controllers."""

import os
from pathlib import Path
import re
import secrets


_credential_values: set[str] = set()


def diagnostic_text(value: str) -> str:
    for secret in _credential_values:
        value = value.replace(secret, "[redacted]")
    value = re.sub(r"-----BEGIN [^-]*PRIVATE KEY-----.*?(?:-----END [^-]*PRIVATE KEY-----|$)",
                   "[redacted private key]", value, flags=re.S)
    value = re.sub(r"[a-zA-Z][a-zA-Z0-9+.-]*://[^\s<>\"']+", "[redacted URL]", value)
    value = re.sub(r"(?i)\bBearer\s+[^\s,;\"']+", "Bearer [redacted]", value)
    value = re.sub(r'''(?i)(["']?(?:password|passwd|token|secret|credential|api[_-]?key|authorization)["']?\s*[:=]\s*)(?:"[^"]*"|'[^']*'|[^\s,;]+)''',
                   r"\1[redacted]", value)
    value = re.sub(r"[A-Za-z0-9_+/=-]{32,}", "[redacted opaque value]", value)
    return value[-8000:]



def credential(root: Path, *, existing: bool = False) -> str:
    path = root / "credential"
    if not existing:
        try:
            descriptor = os.open(path, os.O_WRONLY | os.O_CREAT | os.O_EXCL | os.O_NOFOLLOW, 0o600)
        except FileExistsError:
            pass
        else:
            value = secrets.token_urlsafe(48)
            _credential_values.add(value)
            with os.fdopen(descriptor, "w") as target:
                target.write(value)
            return value
    descriptor = os.open(path, os.O_RDONLY | os.O_NOFOLLOW)
    with os.fdopen(descriptor) as source:
        value = source.read(129).strip()
    if not 32 <= len(value) <= 128:
        raise RuntimeError("The retained editor credential is invalid")
    _credential_values.add(value)
    return value

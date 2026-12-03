"""Export the pinned historical Mail Unicode profile for the Rust replay.

Run with the locked backend test image and direct stdout to
app/memory/contact_email_profile.dat. No application services are loaded.
IDNA tables retain the accompanying idna BSD notice and are based on the
Unicode Character Database (https://www.unicode.org/license.txt).
"""

from itertools import groupby
from struct import pack
from sys import stdout
import unicodedata as ucd

import idna
from email_validator import __version__ as email_validator_version
from email_validator.syntax import uts46_valid_char
from idna.idnadata import codepoint_classes, scripts
from idna.intranges import intranges_contain
from idna.uts46data import uts46_replacements, uts46_starts, uts46_statuses


assert (ucd.unidata_version, idna.__version__, email_validator_version) == ("16.0.0", "3.20", "2.3.0")

# Keep in sync with contact_email.rs. Python categories and IDNA tables have
# deliberately separate versions. Do not silently use the build host's UCD.
directions = ("", "L", "R", "AL", "AN", "EN", "ES", "CS", "ET", "ON", "BN", "NSM")
japanese = ("Hiragana", "Katakana", "Han")


def properties(cp: int) -> int:
    ch = chr(cp)
    major = ucd.category(ch)[0]
    def script(name: str) -> bool:
        return intranges_contain(cp, scripts[name])
    return (
        (major in "LNMPS")
        | (major == "M") << 1
        | ch.isalnum() << 2
        | uts46_valid_char(ch) << 3
        | intranges_contain(cp, codepoint_classes["PVALID"]) << 4
        | script("Greek") << 5
        | script("Hebrew") << 6
        | any(map(script, japanese)) << 7
        | (directions.index(direction) if (direction := ucd.bidirectional(ch)) in directions else 0) << 8
    )


def profile() -> bytes:
    classes = bytearray()
    for flags, scalars in groupby(range(0x110000), key=properties):
        classes += pack("<IH", next(scalars), flags)
    mappings = bytearray()
    pool = bytearray()
    offsets: dict[bytes, int] = {}
    for first, status, substitution in zip(uts46_starts, uts46_statuses, uts46_replacements, strict=True):
        if status in b"VD":
            descriptor = 0xFFFFFFFF
        elif status == ord("X"):
            descriptor = 0xFFFFFFFE
        else:
            assert status in b"MI"
            replacement = (substitution or "").encode()
            assert len(replacement) < 256 and len(pool) < 0xFFFFFF
            if replacement not in offsets:
                offsets[replacement] = len(pool)
                pool += replacement
            descriptor = offsets[replacement] << 8 | len(replacement)
        mappings += pack("<II", first, descriptor)
    return b"GMAIL01\0" + pack("<II", len(classes), len(mappings)) + classes + mappings + pool


if __name__ == "__main__":
    stdout.buffer.write(profile())

"""Capture the exact Python contract for the synthetic Rust editorial corpus.

Run inside the pinned Python reference container, with back on PYTHONPATH.
Only the two pure source files are loaded. No application is bootstrapped.
"""

import importlib
import json
import sys
from pathlib import Path
from types import ModuleType


package = ModuleType("editorial_reference")
package.__path__ = [str(Path(sys.argv[1]) / "core" / "util")]
sys.modules[package.__name__] = package
reference = importlib.import_module("editorial_reference.rich_text")


def result(action):
    try:
        return {"ok": action()}
    except reference.RichTextError as error:
        return {"error": str(error)}


cases = json.loads(Path(sys.argv[2]).read_text("utf-8"))
expected = []
for case in cases:
    content = case["html"]
    selected = case["profile"]
    witness = {
        "id": case["id"],
        "parsed": result(lambda: reference.parse_html(content, profile=selected).html()),
        "normalized": result(lambda: reference.normalize_html(content, profile=selected)),
    }
    if "ok" in witness["normalized"] and selected == "document":
        witness["image_references"] = sorted(reference.image_references(witness["normalized"]["ok"]))
    expected.append(witness)
print(json.dumps(expected, ensure_ascii=False, indent=2))

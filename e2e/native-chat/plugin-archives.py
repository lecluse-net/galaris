"""Generate the existing signed E2E archives in an offline test runner, not the backend."""

from hashlib import sha256
from io import BytesIO
import json
from pathlib import Path
from runpy import run_path
import sys
import tarfile
from zipfile import ZipFile


fixture = run_path("/fixture-source.py")
publisher = fixture["_CODE"].split(".", 1)[0]
metadata = {
    "publishers": {publisher: fixture["_KEY"].public_key().public_bytes_raw().hex()},
    "executable": [publisher],
    "releases": {},
}
with tarfile.open(fileobj=sys.stdout.buffer, mode="w|") as files:
    def write(name: str, payload: bytes) -> None:
        info = tarfile.TarInfo(name)
        info.mode = 0o644
        info.size = len(payload)
        files.addfile(info, BytesIO(payload))

    for version in ("1.0.0", "2.0.0", "3.0.0"):
        archive = fixture["_fixture"](version)
        with ZipFile(BytesIO(archive)) as source:
            manifest = json.loads(source.read("manifest.json"))
        digest = sha256(archive).hexdigest()
        metadata["releases"][version] = {
            "digest": digest,
            "frontend_sha256": manifest["contributions"][0]["frontend_sha256"],
        }
        write(f"qualification-{version}.zip", archive)
    if Path("/editor-fixture.py").is_file():
        edit = run_path("/editor-fixture.py")["editable_archive"]
        archive, metadata["editable"] = edit(fixture)
        write("qualification-editable.zip", archive)
    write("metadata.json", json.dumps(metadata, sort_keys=True).encode())

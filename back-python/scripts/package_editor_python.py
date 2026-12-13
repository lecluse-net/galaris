"""Package the locked, architecture-independent Python dependencies of the SSH editor."""

import hashlib
from io import BytesIO
from pathlib import Path
import sys
import tomllib
from urllib.request import urlopen
from zipfile import ZIP_DEFLATED, ZipFile, ZipInfo


def package_editor_python(lock: Path, output: Path) -> None:
    with lock.open("rb") as source:
        packages = {package["name"]: package for package in tomllib.load(source)["package"]}

    # The backend lock resolves for Python 3.14. Older Console interpreters also
    # need typing_extensions for the same dependencies.
    pending = {"aiohttp", "typing-extensions"}
    included: set[str] = set()
    with ZipFile(output, "w") as bundle:
        while pending:
            name = min(pending)
            pending.remove(name)
            package = packages[name]
            wheel, = [item for item in package["wheels"] if item["url"].endswith("-py3-none-any.whl")]
            with urlopen(wheel["url"], timeout=30) as response:
                content = response.read()
            if f"sha256:{hashlib.sha256(content).hexdigest()}" != wheel["hash"]:
                raise ValueError(f"Hash mismatch for the {name} wheel")
            with ZipFile(BytesIO(content)) as archive:
                for entry in archive.namelist():
                    bundle.writestr(ZipInfo(entry), archive.read(entry), compress_type=ZIP_DEFLATED)
            included.add(name)
            pending.update(dependency["name"] for dependency in package.get("dependencies", [])
                           if dependency["name"] not in included)


if __name__ == "__main__":
    package_editor_python(Path(sys.argv[1]), Path(sys.argv[2]))

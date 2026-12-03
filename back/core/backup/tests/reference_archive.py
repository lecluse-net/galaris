"""Exercise the v1 backup producer and reader in the historical Python image.

Run only against the isolated PostgreSQL from this test's container network.
The Rust verifier consumes these files; this script never invokes Rust.
"""

import io
import json
import os
from pathlib import Path
import sys
import tarfile
from typing import Final

from core import backup as historical

ROOT: Final = Path("/fixture")
ORIGINAL: Final = ROOT / "published.tar.gz"
KEY: Final = "synthetic-target-backup-key-0123456789"
AUTH: Final = "synthetic-target-backup-auth-0123456789"


def fixture_name() -> str:
    if os.environ.get("BACKUP_PAX_EDGE") == "1":
        return "données-" * 15 + "\narchive.dat"
    return "données-" * 15 + ".dat"


def publish() -> None:
    assert os.environ.get("POSTGRES_DB") == "galaris_backup_verify_fixture"
    assert os.environ.get("ENCRYPTION_MASTER_KEY") == KEY
    assert os.environ.get("AUTH_SECRET_KEY") == AUTH
    data = ROOT / "live-data"
    (data / "skills" / "nested" / "files").mkdir(parents=True)
    (data / "files").mkdir()
    (data / "files" / "separate").write_bytes(b"outside the backup")
    (data / "skills" / "nested" / "files" / "included").write_bytes(b"nested folder stays in the archive")
    original = data / "skills" / fixture_name()
    original.write_bytes(b"private historical data")
    original.chmod(0o600)
    os.link(original, data / "skills" / "hard-link")
    (data / "root-link").symlink_to("/data/files/separate")
    configuration = ROOT / "installation.env"
    configuration.write_text("POSTGRES_DB=galaris_backup_verify_fixture\n", encoding="utf-8")
    historical._sql("CREATE TABLE public.verifier_marker (content text); "
                    "INSERT INTO public.verifier_marker VALUES ('unchanged fixture')",
                    database="galaris_backup_verify_fixture")
    historical.save(ORIGINAL, data, configuration)
    assert ORIGINAL.stat().st_mode & 0o777 == 0o600

    with tarfile.open(ORIGINAL, "r:gz") as archive:
        payloads: dict[str, bytes] = {}
        for member in archive.getmembers():
            source = archive.extractfile(member)
            assert source is not None
            payloads[member.name] = source.read()

    def variation(name: str, changes: dict[str, bytes], *, refresh_checksums: bool = True,
                  postgres_version: str | None = None) -> None:
        import hashlib

        modified = dict(payloads, **changes)
        manifest = json.loads(payloads["manifest.json"])
        if refresh_checksums:
            for entry, value in changes.items():
                manifest["sha256"][entry] = hashlib.sha256(value).hexdigest()
        if postgres_version is not None:
            manifest["postgres_version"] = postgres_version
        modified["manifest.json"] = json.dumps(manifest).encode()
        with tarfile.open(ROOT / f"{name}.tar.gz", "w:gz") as output:
            for entry, value in modified.items():
                member = tarfile.TarInfo(entry)
                member.size = len(value)
                output.addfile(member, io.BytesIO(value))

    variation("wrong-checksum", {"configuration.env": b"changed"}, refresh_checksums=False)
    variation("wrong-major", {}, postgres_version="160000")
    variation("bad-dump", {"database.dump": b"synthetic invalid PostgreSQL dump"})
    raw_inner = io.BytesIO()
    with tarfile.open(fileobj=raw_inner, mode="w") as archive:
        member = tarfile.TarInfo("files/unavailable")
        archive.addfile(member, io.BytesIO())
    variation("forbidden-file-branch", {"data.tar": raw_inner.getvalue()})


def verify_reference() -> None:
    import tempfile

    with tempfile.TemporaryDirectory(prefix="reference-", dir=ROOT) as folder:
        work = Path(folder)
        historical.verify(ORIGINAL, work)
        assert not (work / "data" / "files").exists()
        assert (work / "data" / "root-link").readlink() == Path("/data/files/separate")
        assert (work / "data" / "skills" / "nested" / "files" / "included").is_file()
        original = work / "data" / "skills" / fixture_name()
        assert original.read_bytes() == b"private historical data"
        assert original.stat().st_ino == (work / "data" / "skills" / "hard-link").stat().st_ino
    for case, message in [
        ("wrong-checksum", "Checksum mismatch"),
        ("wrong-major", "same PostgreSQL major version"),
        ("bad-dump", "pg_restore failed"),
        ("forbidden-file-branch", "Unsafe data archive member"),
    ]:
        with tempfile.TemporaryDirectory(prefix="reference-", dir=ROOT) as folder:
            try:
                historical.verify(ROOT / f"{case}.tar.gz", Path(folder))
            except historical.BackupError as error:
                assert message in str(error)
            else:
                raise AssertionError(f"historical reader accepted {case}")
    assert historical._sql("SELECT content FROM public.verifier_marker",
                           database="galaris_backup_verify_fixture").strip() == "unchanged fixture"
    print("Python save produced v1 with PAX/hardlink/absolute symlink; verifier accepted it and refused four invalid variants.")


if __name__ == "__main__":
    if sys.argv[1:] == ["publish"]:
        publish()
    elif sys.argv[1:] == ["verify"]:
        verify_reference()
    else:
        raise SystemExit("Expected publish or verify")

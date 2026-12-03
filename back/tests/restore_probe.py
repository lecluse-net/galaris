"""Canaries for the isolated PostgreSQL/files/master-key restore rehearsal."""

import asyncio
import hashlib
import json
import os
from pathlib import Path
import re
from uuid import uuid4
import sys
from io import BytesIO

from cryptography.fernet import Fernet, InvalidToken
import jwt
from sqlalchemy import select, text
from fastapi import FastAPI, UploadFile
import httpx

ROOT = Path("/restore")
CANARY = "restore-canary-only-not-a-production-credential"
PASSWORD = "Restore-drill-password-42!"
FIRST_DOCUMENT_CONTENT = f"<p>{CANARY} — première version synthétique.</p>"
CURRENT_DOCUMENT_CONTENT = f"<p>{CANARY} — deuxième version synthétique.</p>"
DOCUMENT_SUMMARY = "<p>Description manuelle synthétique — à conserver.</p>"
ARCHIVED_SUMMARY = "<p>Ancienne description synthétique — conservée pour récupération.</p>"
DATASET_CONTENT = ' {"synthetic": [false, "é", null]}\n'


async def seed_application_document() -> None:
    from app.agent.models import Agent, Title
    from app.document import document_service, document_attachment_service, resource_service
    from app.document.schemas import DocumentUpdate, DocumentPayload
    from core.authorize.models import Assignment, Role
    from core.user.models import User
    from core.user.user_service import encrypt_password
    from app.dataset.models import Dataset, DatasetRevision
    from core.database import get_db_session

    async with get_db_session() as db:
        owner = User(email="restore-owner@example.com", display_name="Restore owner", hashed_password=encrypt_password(PASSWORD), is_active=True)
        outsider = User(email="restore-outsider@example.com", display_name="Restore outsider", hashed_password=encrypt_password(PASSWORD), is_active=True)
        title = Title(label="Restore probe", gender="X")
        db.add_all([owner, outsider, title])
        await db.flush()
        role = await db.scalar(select(Role).where(Role.code == "admin"))
        assert role is not None
        db.add(Assignment(user_id=owner.id, role_id=role.id, is_default=True))
        agent = Agent(user_id=owner.id, title_id=title.id, first_name="Restore", last_name="Probe", code="restore-probe", agent_driver="internal")
        db.add(agent)
        await db.flush()
        # A text-only canary cannot detect Dataset preparation queries against
        # columns that do not yet exist in the previous release's schema.
        dataset = Dataset(owner_agent_id=agent.id, title="Synthetic upgrade Data", content=DATASET_CONTENT)
        db.add(dataset)
        await db.flush()
        db.add(DatasetRevision(dataset_id=dataset.id, revision=1, content=DATASET_CONTENT,
            author_agent_id=agent.id, author_user_id=owner.id))
        document = await document_service.create_document(owner_agent_id=agent.id, title="Restored document", content=FIRST_DOCUMENT_CONTENT, task_id=None)
        await resource_service.update_item(document.id, DocumentUpdate(expected_revision=1,
            payload=DocumentPayload(text=CURRENT_DOCUMENT_CONTENT)), actor_agent_id=agent.id)
        await resource_service.update_summary(document.id, DocumentUpdate(
            payload=DocumentPayload(text=ARCHIVED_SUMMARY)), actor_agent_id=agent.id)
        await resource_service.update_summary(document.id, DocumentUpdate(
            payload=DocumentPayload(text=DOCUMENT_SUMMARY), keywords=["synthetic", "restore"]), actor_agent_id=agent.id)
        attachment = await document_attachment_service.add_document_attachment(
            document.id, actor_agent_id=agent.id,
            upload=UploadFile(file=BytesIO(b"restored application attachment"), filename="canary.txt"),
        )
        historical = await db.scalar(text("SELECT to_regclass('public.document_summary_revisions')"))
        if historical:
            # Seed through the old binary's real summary workflow. Candidate
            # DbAdmin must preserve this row; rollback must read the old table.
            archive_identity = await db.scalar(text("SELECT id FROM document_summary_revisions WHERE document_id=:document AND content=:content ORDER BY revision DESC LIMIT 1"),
                {"document": document.id, "content": ARCHIVED_SUMMARY})
            assert archive_identity is not None
        else:
            # Current-only restore drills still exercise retained history bytes.
            from app.document.summary_retirement import preserve_current
            from core.dbadmin import SchemaTransitionSet
            archive_identity = uuid4()
            await db.execute(text("CREATE TABLE document_summary_revisions (id uuid PRIMARY KEY, provider_code text, resource_id text, content text)"))
            await db.execute(text("INSERT INTO document_summary_revisions VALUES (:id,'native',:pointer,:content)"),
                {"id": archive_identity, "pointer": str(uuid4()), "content": ARCHIVED_SUMMARY})
            await preserve_current(db, SchemaTransitionSet())
            await db.execute(text("DROP TABLE document_summary_revisions"))
        await db.commit()
        (ROOT / "application.json").write_text(json.dumps({
            "agent_id": agent.id, "document_id": str(document.id), "attachment_id": str(attachment.id),
            "dataset_id": str(dataset.id),
            "summary_archive_identity": str(archive_identity),
        }))


async def verify_document_http(
    client: httpx.AsyncClient, identifiers: dict[str, str | int], *, report: bool = False,
) -> None:
    document_url = f"/api/documents/{identifiers['document_id']}"
    attachment_url = f"{document_url}/attachments/{identifiers['attachment_id']}?agent_id={identifiers['agent_id']}"
    failures: list[tuple[str, str, int]] = []
    for identity, allowed in (("owner", True), ("outsider", False)):
        login = await client.post("/api/auth/login-json", json={"email": f"restore-{identity}@example.com", "password": PASSWORD})
        assert login.status_code == 200, login.text
        headers = {"Authorization": f"Bearer {login.json()['access_token']}"}
        document = await client.get(document_url, headers=headers)
        attachment = await client.get(attachment_url, headers=headers)
        summary = await client.get(f"{document_url}/summary?agent_id={identifiers['agent_id']}", headers=headers)
        historical = await client.get(f"{document_url}/content-revisions/1", headers=headers)
        dataset = await client.get(f"/api/datasets/{identifiers['dataset_id']}", headers=headers)
        dataset_history = await client.get(f"/api/datasets/{identifiers['dataset_id']}/revisions/1", headers=headers)
        responses = {
            "document": document, "attachment": attachment, "summary": summary,
            "revision": historical, "dataset": dataset, "dataset_revision": dataset_history,
        }
        if report:
            print(f"{identity}: " + " ".join(f"{name}={response.status_code}" for name, response in responses.items()), flush=True)
        expected = {200} if allowed else {403, 404}
        failures.extend(
            (identity, name, response.status_code)
            for name, response in responses.items() if response.status_code not in expected
        )
        if allowed and not failures:
            assert document.json()["item"]["payload"]["text"] == CURRENT_DOCUMENT_CONTENT
            assert document.json()["item"]["revision"] == 2
            assert summary.json()["payload"]["text"] == DOCUMENT_SUMMARY
            assert summary.json()["keywords"] == ["synthetic", "restore"]
            assert historical.json()["content"] == FIRST_DOCUMENT_CONTENT
            assert attachment.content == b"restored application attachment"
            assert dataset.json()["content"] == DATASET_CONTENT
            assert dataset_history.json()["content"] == DATASET_CONTENT
    assert not failures, failures


async def verify_application_document(app: FastAPI) -> None:
    from core.database import get_db_session

    identifiers = json.loads((ROOT / "application.json").read_text())
    # A fresh process imports the real routers, middleware and authorization after restore.
    async with httpx.AsyncClient(transport=httpx.ASGITransport(app=app), base_url="http://localhost") as client:
        await verify_document_http(client, identifiers)
    async with get_db_session() as db:
        if await db.scalar(text("SELECT to_regclass('public.document_summary_revisions')")):
            assert await db.scalar(text("SELECT content FROM document_summary_revisions WHERE id=CAST(:id AS uuid)"),
                {"id": identifiers["summary_archive_identity"]}) == ARCHIVED_SUMMARY
        else:
            assert await db.scalar(text("SELECT snapshot->>'content' FROM galaris_migration.document_summary_history_sources WHERE identity=CAST(:id AS uuid)"),
                {"id": identifiers["summary_archive_identity"]}) == ARCHIVED_SUMMARY
            assert not await db.scalar(text("SELECT EXISTS(SELECT 1 FROM galaris_migration.document_summary_history_sources WHERE digest<>encode(sha256(convert_to(snapshot::text,'UTF8')),'hex'))"))


def verify_files() -> None:
    for name, digest in json.loads((ROOT / "manifest.json").read_text()).items():
        assert hashlib.sha256((ROOT / name).read_bytes()).hexdigest() == digest


def verify_wrong_key(value: str) -> None:
    try:
        Fernet(Fernet.generate_key()).decrypt(value.encode())
    except InvalidToken:
        return
    raise AssertionError("The canary was not bound to the restored key.")


async def run_native(base_url: str) -> None:
    # This process is an external witness. Never import or launch any backend
    # modules here, nor rely on the candidate having an interpreter.
    import asyncpg

    if (re.fullmatch(r"http://galaris-upgrade-[0-9]+-native:8000", base_url) is None
            or os.environ.get("APP_ENV") != "test"
            or os.environ.get("POSTGRES_HOST") != "db-test"
            or os.environ.get("POSTGRES_DB") != "test_db"):
        raise RuntimeError("The native restore probe requires its isolated test stack.")
    identifiers = json.loads((ROOT / "application.json").read_text())
    key_path = ROOT / "keys/ENCRYPTION_MASTER_KEY"
    assert key_path.stat().st_mode & 0o777 == 0o600
    master = Fernet(key_path.read_bytes().strip())
    signing = (ROOT / "keys/AUTH_SECRET_KEY").read_text().strip()
    connection = await asyncpg.connect(
        host="db-test", port=5432, database="test_db",
        user=os.environ["POSTGRES_USER"], password=os.environ["POSTGRES_PASSWORD"], timeout=10,
    )
    try:
        async with connection.transaction(readonly=True):
            encrypted = await connection.fetchval("SELECT value FROM public.params WHERE name='PROCESS_N8N_API_TOKEN'")
            signed = await connection.fetchval("SELECT value FROM public.params WHERE name='PROCESS_N8N_WEBHOOK_AUTH_TOKEN'")
            assert encrypted and master.decrypt(encrypted.encode()).decode() == CANARY
            assert signed and jwt.decode(master.decrypt(signed.encode()), signing, algorithms=["HS256"])["sub"] == CANARY
            verify_wrong_key(encrypted)
            assert await connection.fetchval(
                """SELECT snapshot->>'content' FROM galaris_migration.document_summary_history_sources
                 WHERE identity=CAST($1 AS text)::uuid""", identifiers["summary_archive_identity"],
            ) == ARCHIVED_SUMMARY
            assert not await connection.fetchval(
                """SELECT EXISTS(SELECT 1 FROM galaris_migration.document_summary_history_sources
                 WHERE digest<>encode(sha256(convert_to(snapshot::text,'UTF8')),'hex'))""",
            )
    finally:
        await connection.close()
    verify_files()
    print("Encrypted canaries, retained files and the historical summary archive passed.", flush=True)
    async with httpx.AsyncClient(base_url=base_url, timeout=15, trust_env=False) as client:
        await verify_document_http(client, identifiers, report=True)


async def run(mode: str) -> None:
    import main  # Register the ORM models without starting workers.
    from core.database import get_db_session
    from core.params.models import Param
    from core.settings import settings
    from core.util.encryption import EncryptionService, decrypt_value, encrypt_value

    if settings.APP_ENV != "test" or settings.POSTGRES_HOST != "db-test" or settings.POSTGRES_DB not in {"test_db", "test_restored", "test_rollback"}:
        raise RuntimeError("Restore probes require the isolated test stack.")
    key_path = ROOT / "keys/ENCRYPTION_MASTER_KEY"
    if mode == "seed":
        key_path.parent.mkdir(parents=True, mode=0o700)
        key_path.write_bytes(Fernet.generate_key())
        key_path.chmod(0o600)
        auth_key = ROOT / "keys/AUTH_SECRET_KEY"
        auth_key.write_bytes(Fernet.generate_key())
        auth_key.chmod(0o600)
        files = {
            "files/chat/attachments/canary.txt": b"chat attachment restore canary\n",
            "files/memory/document.md": b"# Persistent document restore canary\n",
            "files/skills/canary/SKILL.md": b"---\nname: canary\ndescription: Restore test.\n---\n",
            "files/ssh-executor/homes/agent/work.txt": b"executor home restore canary\n",
            "harness-manager/agent/data/workspace/result.txt": b"managed runtime output canary\n",
            "harness-manager/agent/data/.galaris/session.json": b'{"session":"restore-canary"}\n',
        }
        for name, content in files.items():
            path = ROOT / name
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_bytes(content)
        (ROOT / "manifest.json").write_text(json.dumps({
            name: hashlib.sha256(content).hexdigest() for name, content in files.items()
        }))
    settings.ENCRYPTION_MASTER_KEY = key_path.read_text().strip()
    assert key_path.stat().st_mode & 0o777 == 0o600
    auth_secret = (ROOT / "keys/AUTH_SECRET_KEY").read_text().strip()
    if "AUTH_SECRET_KEY" in type(settings).model_fields:
        # Historical binaries used by rollback drills still read this setting.
        setattr(settings, "AUTH_SECRET_KEY", auth_secret)
    EncryptionService._instance = None
    async with get_db_session() as db:
        if mode == "seed":
            auth_param = await db.scalar(select(Param).where(Param.name == "AUTH_SECRET_KEY"))
            if auth_param is not None:
                auth_param.value = encrypt_value(auth_secret)
            push_param = await db.scalar(select(Param).where(Param.name == "WEB_PUSH_VAPID_KEYS"))
            if push_param is not None:
                from core.params.web_push import create_vapid_keys, serialize_vapid_keys
                push_param.value = encrypt_value(serialize_vapid_keys(create_vapid_keys()))
            # Declared string parameters survive DbAdmin's removal of obsolete names.
            # These credentials belong only to this isolated stack; no provider is called.
            encrypted = await db.scalar(select(Param).where(Param.name == "PROCESS_N8N_API_TOKEN"))
            signed_param = await db.scalar(select(Param).where(Param.name == "PROCESS_N8N_WEBHOOK_AUTH_TOKEN"))
            assert encrypted is not None and signed_param is not None
            encrypted.value = encrypt_value(CANARY)
            signed_param.value = encrypt_value(jwt.encode(
                {"sub": CANARY}, auth_secret, algorithm=settings.ALGORITHM,
            ))
        else:
            value = await db.scalar(select(Param.value).where(Param.name == "PROCESS_N8N_API_TOKEN"))
            assert value and decrypt_value(value) == CANARY
            signed = await db.scalar(select(Param.value).where(Param.name == "PROCESS_N8N_WEBHOOK_AUTH_TOKEN"))
            assert signed and jwt.decode(decrypt_value(signed), auth_secret, algorithms=[settings.ALGORITHM])["sub"] == CANARY
            # A different key must fail; restoring only the database is insufficient.
            verify_wrong_key(value)
            verify_files()
    # Current binaries load the internal signing key before any authenticated API
    # call. The probe also runs against historical binaries during rollback drills.
    from core.params import params_service
    async with get_db_session():
        await params_service.load_params()
    if mode == "seed":
        await seed_application_document()
    else:
        await verify_application_document(main.app)


if __name__ == "__main__":
    match sys.argv[1:]:
        case ["seed" | "verify" as mode]:
            asyncio.run(run(mode))
        case ["verify-native", base_url]:
            asyncio.run(run_native(base_url))
        case _:
            raise SystemExit("Usage: restore_probe.py seed|verify|verify-native BASE_URL")

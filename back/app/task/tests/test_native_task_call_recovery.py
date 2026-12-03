"""The Axum command must commit the same receipt that the live lease polls."""

import asyncio
from datetime import datetime, timedelta, timezone
from hashlib import sha256
from uuid import UUID, uuid4

import httpx
import pytest
from sqlalchemy import select, text, update
from sqlalchemy.ext.asyncio import AsyncSession, async_sessionmaker

from app.agent.models import Agent, Title
from app.task.call_recovery import deliver_recovery
from app.task.models import Task, TaskAttempt, TaskStatus
from core.authorize import Assignment, Privilege, Role
from core.database import get_db_session, middleware as database_middleware
from core.http.tests.test_native_http import _standalone
from core.settings import settings
from core.user.models import User, UserRefreshSession, UserToken
from core.user.user_service import encrypt_password


@pytest.mark.asyncio
async def test_native_call_recovery_matches_http_scope_and_real_lease_delivery(
    committed_database: async_sessionmaker[AsyncSession], monkeypatch: pytest.MonkeyPatch,
) -> None:
    from main import app

    monkeypatch.setattr(database_middleware, "AsyncSessionLocal", committed_database)
    password = "A synthetic field notice under blue skies 23"
    hashed_password = encrypt_password(password)
    task_id, foreign_id, unassigned_id, retired_id, missing_id = (uuid4() for _ in range(5))
    run, lease, old_lease, attempt_id, old_attempt_id = (uuid4() for _ in range(5))
    active_until = datetime.now(timezone.utc) + timedelta(minutes=5)
    identity = {"_agent_run_identity": {
        "driver_code": "internal", "request_run_id": str(run), "local_interrupt": True, "call_recovery": True,
    }}
    proof = {"agent_checkpoint": {"receipt": "synthetic preserved checkpoint"}, "another_receipt": {"state": "kept"}}

    async with committed_database.begin() as writer:
        codes = ["TASK_EDIT", "TASK_ACCESS", "AGENT_MANAGE_ALL"]
        grants = {grant.code: grant for grant in await writer.scalars(select(Privilege).where(Privilege.code.in_(codes)))}
        edit, access, global_edit = (Role(code=code, privileges=[grants[key] for key in privileges])
            for code, privileges in (("synthetic-recovery-editor", ["TASK_EDIT"]),
                                     ("synthetic-recovery-reader", ["TASK_ACCESS"]),
                                     ("synthetic-recovery-global", ["TASK_EDIT", "AGENT_MANAGE_ALL"])))
        title = Title(label="Synthetic call recovery", gender="F")
        editor, reader, supervisor = (User(email=f"native-recovery-{name}@example.com", is_active=True,
            hashed_password=hashed_password, language="fr") for name in ("editor", "reader", "supervisor"))
        writer.add_all([edit, access, global_edit, title, editor, reader, supervisor])
        await writer.flush()
        # A global assignment outside the editor's selected role must not promote it.
        assignment = Assignment(user_id=editor.id, role_id=edit.id, is_default=True)
        writer.add_all([assignment, Assignment(user_id=editor.id, role_id=global_edit.id),
            Assignment(user_id=reader.id, role_id=access.id, is_default=True),
            Assignment(user_id=supervisor.id, role_id=global_edit.id, is_default=True)])
        own, foreign = (Agent(title_id=title.id, user_id=user.id, code=f"synthetic-recovery-agent-{name}",
            first_name="Synthetic", last_name="Operator") for name, user in (("owner", editor), ("other", reader)))
        writer.add_all([own, foreign])
        await writer.flush()
        editor_email, reader_email, supervisor_email = editor.email, reader.email, supervisor.email
        assignment_id, foreign_agent_id, supervisor_id = assignment.id, foreign.id, supervisor.id
        running = Task(id=task_id, label="Synthetic stalled call", agent_id=own.id, status=TaskStatus.EXEC,
                       lease_token=lease, lease_expires_at=active_until, data=identity)
        writer.add_all([
            running,
            Task(id=foreign_id, label="Synthetic foreign idle task", agent_id=foreign.id),
            Task(id=unassigned_id, label="Synthetic unassigned task"),
            Task(id=retired_id, label="Synthetic retired task", agent_id=own.id,
                deleted_at=datetime.now(timezone.utc)),
        ])
        await writer.flush()
        revision = running.revision
        writer.add_all([
            TaskAttempt(id=attempt_id, task_id=task_id, attempt_number=2, phase="EXEC", status="CLAIMED",
                lease_token=lease, worker_id="synthetic-current-worker", data=proof),
            TaskAttempt(id=old_attempt_id, task_id=task_id, attempt_number=1, phase="EXEC", status="FAILED",
                lease_token=old_lease, worker_id="synthetic-retired-worker", data=proof,
                finished_at=datetime.now(timezone.utc)),
        ])

    async with (
        _standalone(settings.POSTGRES_DB) as native,
        httpx.AsyncClient(transport=httpx.ASGITransport(app=app), base_url="http://localhost") as legacy,
    ):
        async def auth(email: str) -> dict[str, str]:
            native.cookies.clear()
            login = await native.post("/api/auth/login-json", json={"email": email, "password": password})
            assert login.status_code == 200, login.text
            return {"Authorization": f"Bearer {login.json()['access_token']}"}

        def url(task: UUID | str = task_id) -> str:
            return f"/api/tasks/{task}/recover-call"

        editor_auth, reader_auth, supervisor_auth = [await auth(email) for email in
            (editor_email, reader_email, supervisor_email)]
        command = {"run_id": str(run), "request_id": str(uuid4()), "expected_control_version": 0}

        async def compare(path: str, expected: int, headers: dict[str, str] | None = editor_auth,
                          body: object = command, *, validation: bool = False) -> dict[str, object]:
            candidate = await native.post(path, headers=headers, json=body)
            baseline = await legacy.post(path, headers=headers, json=body)
            assert candidate.status_code == baseline.status_code == expected, (candidate.text, baseline.text)
            assert candidate.headers.get("WWW-Authenticate") == baseline.headers.get("WWW-Authenticate")
            assert "Set-Cookie" not in candidate.headers
            if not validation:
                assert candidate.json() == baseline.json(), (candidate.text, baseline.text)
            return candidate.json()

        await compare(url(), 401, None)
        await compare(url(), 403, reader_auth)
        for hidden in [foreign_id, unassigned_id, retired_id, missing_id]:
            await compare(url(hidden), 404)
        await compare(url(unassigned_id), 404, supervisor_auth)
        unavailable = await compare(url(foreign_id), 409, supervisor_auth)
        await compare(url("not-a-uuid"), 422, validation=True)
        await compare(url(), 422, body={**command, "expected_control_version": -1})
        stale = await compare(url(), 409, body={**command, "run_id": str(uuid4())})
        assert stale != unavailable

        # Real concurrent browser retries cannot consume another control version.
        pending = await asyncio.gather(*(native.post(url(), headers=editor_auth, json=command) for _ in range(2)))
        first = {"run_id": str(run), "request_id": command["request_id"], "version": 1, "state": "requested"}
        for response in pending:
            assert response.status_code == 200 and response.json() == first, response.text
        assert await compare(url(), 200) == first
        competing = {**command, "request_id": str(uuid4()), "expected_control_version": 1}
        assert await compare(url(), 409, body=competing) == stale

        async with get_db_session() as worker:
            await deliver_recovery(task_id, old_lease)
            attempt = await worker.get(TaskAttempt, attempt_id)
            assert attempt is not None and attempt.data == {**proof, "call_recovery": first}
        async with get_db_session():
            # Use the actual lease consumer and agent facade. A recorded live lease
            # whose process no longer owns this driver run is correctly refused.
            await deliver_recovery(task_id, lease)
        refused = {**first, "state": "refused"}
        assert await compare(url(), 200) == refused

        async with committed_database.begin() as writer:
            task = await writer.get(Task, task_id)
            old = await writer.get(TaskAttempt, old_attempt_id)
            assert task is not None and old is not None and old.data == proof
            assert task.status == TaskStatus.EXEC and not task.cancel_requested and task.data == identity
            assert task.revision == revision and task.lease_token == lease
            task.paused = True
        assert await compare(url(), 409, body=competing) == unavailable
        async with committed_database.begin() as writer:
            task = await writer.get(Task, task_id)
            assert task is not None
            task.paused = False
            task.lease_expires_at = datetime.now(timezone.utc) - timedelta(seconds=1)
        assert await compare(url(), 409, body=competing) == unavailable
        async with committed_database.begin() as writer:
            task = await writer.get(Task, task_id)
            assert task is not None
            task.lease_expires_at = active_until
            task.agent_id = foreign_agent_id
        await compare(url(), 404, body=competing)
        second = await native.post(url(), headers=supervisor_auth, json=competing)
        assert second.status_code == 200 and second.json() == {
            "run_id": str(run), "request_id": competing["request_id"], "version": 2, "state": "requested",
        }, second.text
        revoked = {**competing, "request_id": str(uuid4()), "expected_control_version": 2}
        async with get_db_session():
            await deliver_recovery(task_id, lease)
        # A family revocation that wins the account lock after preliminary auth
        # must yield 401, not version 3. Observe actual PostgreSQL lock contention.
        async with asyncio.TaskGroup() as work:
            async with committed_database.begin() as writer:
                await writer.scalar(select(User.id).where(User.id == supervisor_id).with_for_update())
                blocker = await writer.scalar(text("SELECT pg_backend_pid()"))
                raced_post = work.create_task(native.post(url(), headers=supervisor_auth, json=revoked))
                async with asyncio.timeout(3):
                    while True:
                        async with committed_database() as observer:
                            waiting = await observer.scalar(text("""
                                SELECT EXISTS(SELECT 1 FROM pg_stat_activity
                                  WHERE application_name = 'galaris-http-write'
                                    AND wait_event_type = 'Lock'
                                    AND :blocker = ANY(pg_blocking_pids(pid)))
                            """), {"blocker": blocker})
                        if waiting:
                            break
                        await asyncio.sleep(0.01)
                await writer.execute(update(UserRefreshSession).where(
                    UserRefreshSession.user_id == supervisor_id,
                    UserRefreshSession.revoked_at.is_(None),
                ).values(revoked_at=datetime.now(timezone.utc)))
        assert raced_post.result().status_code == 401, raced_post.result().text
        async with committed_database.begin() as writer:
            assignment = await writer.get(Assignment, assignment_id)
            assert assignment is not None
            assignment.deleted_at = datetime.now(timezone.utc)
        await compare(url(), 403, body=revoked)
        async with committed_database.begin() as reader:
            attempt = await reader.get(TaskAttempt, attempt_id)
            assert attempt is not None and attempt.data == {**proof, "call_recovery": {**second.json(), "state": "refused"}}


@pytest.mark.asyncio
@pytest.mark.parametrize("credential", ["browser", "personal"])
async def test_standalone_recovery_binds_private_authority_without_rebinding_retries(
    committed_database: async_sessionmaker[AsyncSession], credential: str,
) -> None:
    user_email = f"native-recovery-proof-{credential}@example.com"
    password = "A synthetic credential for a deferred action 39"
    personal = f"synthetic-recovery-{uuid4().hex}"
    task, attempt, run, lease, request = (uuid4() for _ in range(5))
    is_personal = credential == "personal"
    async with committed_database.begin() as db:
        codes = ["TASK_EDIT", "AGENT_MANAGE_ALL"]
        grants = list(await db.scalars(select(Privilege).where(Privilege.code.in_(codes))))
        assert {grant.code for grant in grants} == set(codes)
        requester = User(email=user_email, is_active=True, hashed_password=encrypt_password(password))
        other = User(email=f"native-recovery-proof-other-{credential}@example.com", is_active=True,
                     hashed_password="unused")
        role = Role(code=f"native-recovery-proof-{credential}", privileges=grants)
        title = Title(label=f"Synthetic recovery role {credential}", gender="F")
        db.add_all([requester, other, role, title])
        await db.flush()
        assignment = Assignment(user_id=requester.id, role_id=role.id, is_default=True)
        personal_token = UserToken(user_id=requester.id, token_hash=sha256(personal.encode()).hexdigest(),
                                   token_encrypted="synthetic-unused-for-verification", enabled=True)
        agent = Agent(title_id=title.id, user_id=other.id if is_personal else requester.id,
                      code=f"native-recovery-proof-agent-{credential}", first_name="Synthetic", last_name="Agent")
        db.add_all([assignment, personal_token, agent])
        await db.flush()
        user, role_id, assignment_id = requester.id, role.id, assignment.id
        auth_version, token_id = requester.auth_version, personal_token.id
        db.add(Task(id=task, label="Synthetic pending call", agent_id=agent.id, status=TaskStatus.EXEC,
                    lease_token=lease, lease_expires_at=datetime.now(timezone.utc) + timedelta(minutes=5),
                    data={"_agent_run_identity": {"driver_code": "internal", "request_run_id": str(run),
                          "call_recovery": True, "local_interrupt": True, "task_admission": "standalone-task/v1"}}))
        await db.flush()
        db.add(TaskAttempt(id=attempt, task_id=task, attempt_number=1, phase="EXEC", status="CLAIMED",
                           lease_token=lease, worker_id="standalone-task/v1", data={"other": "unchanged"}))

    async with _standalone(settings.POSTGRES_DB) as native:
        async def login() -> str:
            native.cookies.clear()
            response = await native.post("/api/auth/login-json", json={"email": user_email, "password": password})
            assert response.status_code == 200, response.text
            return str(response.json()["access_token"])

        access = personal if is_personal else await login()
        command = {"run_id": str(run), "request_id": str(request), "expected_control_version": 0}
        receipt = {"run_id": str(run), "request_id": str(request), "version": 1, "state": "requested"}
        path = f"/api/tasks/{task}/recover-call"
        response = await native.post(path, headers={"Authorization": f"Bearer {access}"}, json=command)
        assert response.status_code == 200 and response.json() == receipt, response.text
        async with committed_database() as db:
            if is_personal:
                expected_credential = {"kind": "personal_token", "token_id": token_id}
            else:
                family = (await db.scalars(select(UserRefreshSession.family_id).where(
                    UserRefreshSession.user_id == user,
                ))).one()
                expected_credential = {"kind": "browser_jwt", "session_family": family, "auth_version": auth_version}
            expected = {
                "other": "unchanged", "call_recovery": receipt, "call_recovery_authority": {
                    "user_id": user, "role_id": None if is_personal else role_id,
                    "assignment_id": None if is_personal else assignment_id,
                    "global": is_personal, "credential": expected_credential,
                    "lease_token": str(lease), "run_id": str(run), "request_id": str(request), "version": 1,
                },
            }
            stored = await db.get(TaskAttempt, attempt)
            assert stored is not None and stored.data == expected
            assert access not in str(stored.data)

        # A retry from a new credential returns the receipt without replacing
        # the revocation target originally admitted for the deferred effect.
        headers = {"Authorization": f"Bearer {await login()}"}
        retry = await native.post(path, headers=headers, json=command)
        assert retry.status_code == 200 and retry.json() == receipt, retry.text
        activity = await native.post("/api/tasks/activity", headers=headers, json={"task_ids": [str(task)]})
        assert activity.is_success and activity.json()[0]["call_recovery"] == receipt, activity.text
        assert "call_recovery_authority" not in activity.text
        async with committed_database() as db:
            stored = await db.get(TaskAttempt, attempt)
            assert stored is not None and stored.data == expected

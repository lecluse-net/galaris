"""A populated Mail journal survives Atlas expansion, failure and native retry."""

import json
from datetime import datetime, timezone
from uuid import UUID, uuid4

import pytest
from sqlalchemy import insert, select, text

from app.agent import Agent, Title
from app.connection import Connection
from app.services.authorization_models import ActionAuthorization
from app.services import ServiceModel
from bridge.mail.dbadmin import register_dbadmin
from bridge.mail.models import MailOutboundDelivery
from core.dbadmin import DbAdminActionStatus, DbAdminRegistry, DbAdminVerdict, orchestrator
from core.user import UserModel
from core.util import get_encryption_service


SNAPSHOTS = "bridge.mail.backfill_outbound_agent_snapshots"
LINKS = "bridge.mail.link_prepared_authorizations"


@pytest.mark.asyncio
async def test_old_mail_journal_recovers_scoped_authorizations_without_reopening_sends(committed_database, monkeypatch):
    registry = DbAdminRegistry()
    register_dbadmin(registry)
    monkeypatch.setattr(orchestrator, "_load_contributions", lambda _: None)
    delivery_id, incumbent_id, orphan_id = uuid4(), uuid4(), uuid4()
    first, newer, denied_cross_scope, invalid, incumbent, older = map(UUID, [
        "00000000-0000-4000-8000-000000000001",
        "00000000-0000-4000-8000-000000000200",
        "00000000-0000-4000-8000-000000000201",
        "00000000-0000-4000-8000-000000000203",
        "00000000-0000-4000-8000-000000000204",
        "00000000-0000-4000-8000-000000000205",
    ])
    synthetic_corruption = "synthetic-corrupted-authorization-do-not-log"
    encryption = get_encryption_service()

    def payload(value):
        return encryption.encrypt(json.dumps(value))

    async with committed_database.begin() as db:
        manager = UserModel(email="mail-migration-manager@example.test", hashed_password="unused", is_active=True)
        approver = UserModel(email="mail-migration-approver@example.test", hashed_password="unused", is_active=True)
        title = Title(label="Synthetic", gender="X")
        service = ServiceModel(code="synthetic-journal-mail", label="Synthetic Mail")
        second_service = ServiceModel(code="synthetic-journal-other", label="Synthetic separate account")
        db.add_all([manager, approver, title, service, second_service])
        await db.flush()
        agent = Agent(user_id=manager.id, title_id=title.id, first_name="Audit", last_name="Agent", code="synthetic-mail-agent")
        db.add(agent)
        await db.flush()
        connection = Connection(service_id=service.id, agent_id=agent.id, active=False)
        separate_account = Connection(service_id=second_service.id, agent_id=agent.id, active=True)
        db.add_all([connection, separate_account])
        await db.flush()
        agent_id, connection_id, approver_id = agent.id, connection.id, approver.id
        db.add_all([
            MailOutboundDelivery(
                id=identifier, connection_id=owner, agent_id=None, agent_label=label,
                idempotency_key=f"synthetic-{index}", payload_fingerprint="a" * 64,
                rfc_message_id=f"<synthetic-{index}@example.test>", ai_disclosure_version="synthetic-v1",
                status="sent", subject="Synthetic retained message", accepted_recipients=1,
            ) for index, (identifier, owner, label) in enumerate((
                (delivery_id, connection_id, ""), (incumbent_id, connection_id, "Historical label"), (orphan_id, None, ""),
            ))
        ])
        await db.flush()

        def authorization(identifier, *, time=1, **values):
            return {
                "id": identifier, "operation_key": identifier.hex, "agent_id": agent_id,
                "approver_user_id": manager.id, "connection_id": connection_id, "source": "domain",
                "capability_kind": "tool", "capability_name": "mail_send", "runtime": "synthetic",
                "context_key": "synthetic", "fingerprint": "a" * 64, "configuration_fingerprint": "b" * 64,
                "policy_source": "synthetic", "mode": "ask", "status": "completed", "policy_version": 1,
                "preview": "Synthetic", "created_at": datetime(2026, 1, time, tzinfo=timezone.utc),
                "encrypted_arguments": None, "encrypted_receipt": None, **values,
            }

        # 199 filler rows force the first update into an earlier page than the
        # corrupt payload. Both pages must roll back together on failure.
        fillers = [authorization(UUID(int=first.int + offset)) for offset in range(1, 200)]
        await db.execute(insert(ActionAuthorization), [
            authorization(first, encrypted_arguments=payload({"prepared": {"delivery_id": str(delivery_id)}})),
            *fillers,
            authorization(newer, time=2, approver_user_id=approver_id, capability_name="mail_forward",
                          encrypted_arguments=payload({"prepared": {"delivery_id": "not-a-uuid"}}),
                          encrypted_receipt=payload({"delivery_id": "urn:uuid:" + delivery_id.hex})),
            authorization(denied_cross_scope, time=3, connection_id=separate_account.id,
                          encrypted_arguments=payload({"delivery_id": str(delivery_id)})),
            authorization(invalid, encrypted_receipt=synthetic_corruption),
            authorization(incumbent, time=3, capability_name="unrelated_to_mail"),
            authorization(older, encrypted_arguments=payload({"delivery_id": str(incumbent_id)})),
        ])
        await db.execute(text("ALTER TABLE public.mail_outbound_deliveries DROP COLUMN agent_id, DROP COLUMN authorization_id"))
        await db.execute(text("""
            INSERT INTO public.dbadmin_actions (key, phase, checksum, status, attempts)
            VALUES (:key, 'after_expand', 'prepared-mail-authorization-links-v1', 'failed', 1)
        """), {"key": LINKS})

    interrupted = await orchestrator.synchronize_database(target_registry=registry)
    assert interrupted.verdict is DbAdminVerdict.FATAL
    assert [(result.key, result.status) for result in interrupted.action_results] == [
        (SNAPSHOTS, DbAdminActionStatus.APPLIED), (LINKS, DbAdminActionStatus.FAILED),
    ]
    assert any(issue.object_name == LINKS and "decrypt" in issue.message for issue in interrupted.issues)
    async with committed_database.begin() as db:
        delivery = await db.get(MailOutboundDelivery, delivery_id)
        assert (delivery.agent_id, delivery.agent_label, delivery.authorization_id) == (agent_id, "Audit Agent", None)
        assert delivery.approval_required is False
        assert (await db.get(MailOutboundDelivery, orphan_id)).agent_id is None
        assert synthetic_corruption not in (await db.scalar(
            text("SELECT last_error FROM dbadmin_actions WHERE key = :key"), {"key": LINKS},
        ))
        (await db.get(ActionAuthorization, invalid)).encrypted_receipt = None
        existing_delivery = await db.get(MailOutboundDelivery, incumbent_id)
        existing_delivery.authorization_id = incumbent
        existing_delivery.approval_required = True
        existing_delivery.approver_user_id = approver_id

    resumed = await orchestrator.synchronize_database(target_registry=registry)
    assert resumed.verdict is DbAdminVerdict.CONVERGED
    assert not resumed.transitions.added_columns
    assert [(result.key, result.status) for result in resumed.action_results] == [(LINKS, DbAdminActionStatus.APPLIED)]
    async with committed_database() as db:
        delivery = await db.get(MailOutboundDelivery, delivery_id)
        assert (delivery.authorization_id, delivery.approver_user_id, delivery.approval_required) == (newer, approver_id, True)
        assert (delivery.status, delivery.subject, delivery.accepted_recipients) == ("sent", "Synthetic retained message", 1)
        existing_delivery = await db.get(MailOutboundDelivery, incumbent_id)
        assert (existing_delivery.authorization_id, existing_delivery.agent_label) == (incumbent, "Historical label")
        touched_at = delivery.updated_at
        assert await db.scalar(text(
            "SELECT attempts FROM dbadmin_actions WHERE key = :key AND status = 'applied'",
        ), {"key": LINKS}) == 3

    replayed = await orchestrator.synchronize_database(target_registry=registry)
    assert replayed.verdict is DbAdminVerdict.CONVERGED
    assert not replayed.action_results
    async with committed_database() as db:
        assert await db.scalar(select(MailOutboundDelivery.updated_at).where(MailOutboundDelivery.id == delivery_id)) == touched_at

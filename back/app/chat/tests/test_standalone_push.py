"""Verify the browser Web Push API and its encrypted, account-scoped state."""

import asyncio
from datetime import datetime, timezone
from hashlib import sha256
from threading import Event

import httpx
import pytest
from sqlalchemy import delete, func, select, text, update

from app.chat import push_service
from app.chat.models import ChatPushDelivery, ChatPushSubscription
from app.chat.tests.test_push_service import _message_scope
from app.messenger.models import Message
from core.authorize import Assignment, Privilege, Role
from core.authorize.models import RolePrivilege
from core.database import get_db_session
from core.database import middleware as database_middleware
from core.http.tests.test_native_http import _standalone
from core.params import Param, Params, web_push
from core.settings import settings
from core.user.models import User, UserRefreshSession
from core.user.user_service import encrypt_password
from core.util.encryption import decrypt_value

CONFIG = "/api/chat/push/configuration"
SUBSCRIPTIONS = "/api/chat/push/subscriptions"
PASSWORD = "Synthetic push subscription fixture 73"
ENDPOINT = "https://push.example.test/synthetic-browser-68"
EXPIRATION_MS = 2082758400123


async def login(client, email):
    client.cookies.clear()
    opened = await client.post("/api/auth/login-json", json={"email": email, "password": PASSWORD})
    assert opened.status_code == 200, opened.text
    return {"Authorization": f"Bearer {opened.json()['access_token']}"}


@pytest.mark.asyncio
async def test_native_web_push_subscription_preserves_live_chat_authority(committed_database, monkeypatch):
    from main import app

    def reject_outbound(*_args):
        pytest.fail("The subscription API must not send Web Push")

    monkeypatch.setattr(push_service, "_send_web_push", reject_outbound)
    monkeypatch.setattr(database_middleware, "AsyncSessionLocal", committed_database)
    keys = web_push.web_push_keys()
    assert keys is not None
    expected_config = {"available": True, "public_key": keys.public_key}
    async with committed_database.begin() as writer:
        access = (await writer.scalars(select(Privilege).where(Privilege.code == "CHAT_ACCESS"))).one()
        reader, other, denied = [
            Role(code=f"synthetic-push-{name}", privileges=[access] if name != "denied" else [])
            for name in ("reader", "other", "denied")
        ]
        users = [
            User(email=f"synthetic-push-{name}@example.com", is_active=True, language="en",
                 hashed_password=encrypt_password(PASSWORD))
            for name in ("browser", "other", "denied")
        ]
        writer.add_all([reader, other, denied, *users])
        await writer.flush()
        writer.add_all(Assignment(user_id=user.id, role_id=role.id, is_default=True)
                       for user, role in zip(users, (reader, other, denied), strict=True))
        account_ids = [user.id for user in users]
        emails = [user.email for user in users]
        reader_role, chat_access = reader.id, access.id
        encrypted_identity = await writer.scalar(select(Param.value).where(Param.name == Params.WEB_PUSH_VAPID_KEYS))
    assert encrypted_identity is not None
    subscribed = {
        "endpoint": f" {ENDPOINT} ",
        "expiration_time": EXPIRATION_MS,
        "keys": {"p256dh": "synthetic-public-browser-key", "auth": "synthetic-browser-auth"},
    }
    remove = {"endpoint": ENDPOINT}

    async def subscription():
        async with committed_database() as reader:
            assert await reader.scalar(select(func.count()).select_from(ChatPushDelivery)) == 0
            return (await reader.scalars(select(ChatPushSubscription))).one_or_none()

    async with (
        _standalone(settings.POSTGRES_DB) as native,
        httpx.AsyncClient(transport=httpx.ASGITransport(app=app), base_url="http://localhost") as legacy,
    ):
        owner_headers, other_headers, denied_headers = [await login(native, email) for email in emails]
        reference = await legacy.get(CONFIG, headers=owner_headers)
        assert reference.status_code == 200 and reference.json() == expected_config, reference.text
        actual = await native.get(CONFIG, headers={**owner_headers, "If-None-Match": '"synthetic-stale"'})
        assert actual.status_code == 200 and actual.json() == reference.json(), actual.text
        assert "no-store" in actual.headers["cache-control"]
        assert keys.private_key not in actual.text

        for headers, status in (({}, 401), (denied_headers, 403)):
            for method, path, body in (
                ("GET", CONFIG, None), ("POST", SUBSCRIPTIONS, subscribed), ("DELETE", SUBSCRIPTIONS, remove),
            ):
                rust = await native.request(method, path, headers=headers, json=body)
                python = await legacy.request(method, path, headers=headers, json=body)
                assert rust.status_code == python.status_code == status, (rust.text, python.text)
        assert await subscription() is None

        # An existing browser can synchronize a real legacy-created subscription
        # across the cutover. The same receipt survives Rust retries and deletion.
        original = await legacy.post(SUBSCRIPTIONS, headers=owner_headers, json=subscribed)
        assert original.status_code == 201 and original.json()["enabled"], original.text
        new_keys = {"p256dh": "synthetic-rotated-browser-key", "auth": "synthetic-rotated-auth"}
        new_body = {**subscribed, "keys": new_keys}
        for _ in range(2):
            synced = await native.post(SUBSCRIPTIONS, headers=owner_headers, json=new_body)
            assert synced.status_code == 201 and synced.json() == original.json(), synced.text
        stored = await subscription()
        assert stored is not None and stored.user_id == account_ids[0] and stored.enabled
        assert stored.endpoint_hash == sha256(ENDPOINT.encode()).hexdigest()
        for ciphertext, plain in (
            (stored.endpoint_encrypted, ENDPOINT),
            (stored.p256dh_encrypted, new_keys["p256dh"]),
            (stored.auth_encrypted, new_keys["auth"]),
        ):
            assert plain not in ciphertext and decrypt_value(ciphertext) == plain
            assert ciphertext not in synced.text and plain not in synced.text
        assert stored.expiration_time == datetime.fromtimestamp(EXPIRATION_MS / 1000, tz=timezone.utc)

        for headers, still_enabled in ((other_headers, True), (owner_headers, False), (owner_headers, False)):
            removed = await native.request("DELETE", SUBSCRIPTIONS, headers=headers, json=remove)
            assert removed.status_code == 200 and removed.json() == {"ok": True}, removed.text
            stored = await subscription()
            assert stored is not None and stored.enabled == still_enabled
            assert str(stored.id) == original.json()["id"]

        for invalid in (
            {**new_body, "endpoint": "http://push.example.test/synthetic-browser"},
            {**new_body, "endpoint": "https://synthetic:sample@push.example.test"},
            {**new_body, "keys": {"p256dh": "synthetic", "auth": ""}},
            {**new_body, "user_id": account_ids[1]},
            {**new_body, "expiration_time": -1},
        ):
            rust = await native.post(SUBSCRIPTIONS, headers=owner_headers, json=invalid)
            python = await legacy.post(SUBSCRIPTIONS, headers=owner_headers, json=invalid)
            assert rust.status_code == python.status_code == 422, (rust.text, python.text)
        stored = await subscription()
        assert stored is not None and not stored.enabled

        # A family revoked during admission cannot re-enable the subscription.
        waiting: asyncio.Task[httpx.Response] | None = None
        try:
            async with committed_database.begin() as locker, committed_database() as observer:
                await locker.execute(text("SELECT id FROM public.users WHERE id = :id FOR UPDATE"),
                                     {"id": account_ids[0]})
                blocker = await locker.scalar(text("SELECT pg_backend_pid()"))
                waiting = asyncio.create_task(native.post(SUBSCRIPTIONS, headers=owner_headers, json=new_body))
                async with asyncio.timeout(3):
                    while True:
                        await observer.execute(text("SELECT pg_stat_clear_snapshot()"))
                        if await observer.scalar(text("""
                            SELECT EXISTS (SELECT 1 FROM pg_stat_activity
                            WHERE datname=current_database() AND application_name='galaris-http-write'
                              AND CAST(:blocker AS integer)=ANY(pg_blocking_pids(pid)))
                            """), {"blocker": blocker}):
                            break
                        await asyncio.sleep(.01)
                await locker.execute(update(UserRefreshSession).where(UserRefreshSession.user_id == account_ids[0])
                                     .values(revoked_at=func.now()))
            revoked = await waiting
            assert revoked.status_code == 401, revoked.text
        finally:
            if waiting is not None and not waiting.done():
                waiting.cancel()
                await asyncio.gather(waiting, return_exceptions=True)
        assert (await native.get(CONFIG, headers=owner_headers)).status_code == 401
        owner_headers = await login(native, emails[0])
        async with committed_database.begin() as writer:
            await writer.execute(delete(RolePrivilege).where(RolePrivilege.role_id == reader_role,
                                                             RolePrivilege.privilege_id == chat_access))
        assert (await native.get(CONFIG, headers=owner_headers)).status_code == 403
        assert (await native.post(SUBSCRIPTIONS, headers=owner_headers, json=new_body)).status_code == 403
        assert (await native.request("DELETE", SUBSCRIPTIONS, headers=owner_headers, json=remove)).status_code == 403
        stored = await subscription()
        assert stored is not None and not stored.enabled

    # Process restart does not replace the deployment public identity or create
    # a new subscription. A different active reader keeps the same configuration.
    async with _standalone(settings.POSTGRES_DB) as reopened:
        assert (await reopened.get(CONFIG, headers=other_headers)).json() == expected_config
        async with committed_database() as reader:
            unchanged = await reader.scalar(select(Param.value).where(Param.name == Params.WEB_PUSH_VAPID_KEYS))
        assert unchanged == encrypted_identity
        async with committed_database.begin() as writer:
            await writer.execute(update(Param).where(Param.name == Params.WEB_PUSH_VAPID_KEYS).values(value=None))
        missing = await reopened.get(CONFIG, headers=other_headers)
        assert missing.status_code == 200 and missing.json() == {"available": False, "public_key": ""}
        assert (await reopened.post(SUBSCRIPTIONS, headers=other_headers, json=subscribed)).status_code == 503
        async with committed_database.begin() as writer:
            await writer.execute(update(Param).where(Param.name == Params.WEB_PUSH_VAPID_KEYS)
                                 .values(value="synthetic-corrupt-encrypted-vapid-value"))
        malformed = await reopened.get(CONFIG, headers=other_headers)
        assert malformed.status_code == 503 and "synthetic-corrupt" not in malformed.text
        assert (await reopened.post(SUBSCRIPTIONS, headers=other_headers, json=subscribed)).status_code == 503
        stored = await subscription()
        assert stored is not None and not stored.enabled


@pytest.mark.asyncio
async def test_native_web_push_rebind_preserves_only_the_current_accounts_jobs(committed_database, monkeypatch):
    # Keep one real legacy claim suspended at its synthetic transport boundary.
    # A committed transfer must cancel it without waiting for the transport.
    async with get_db_session() as writer:
        owner, membership, anchor = await _message_scope(writer)
        owner.email = "synthetic-push-displaced@example.com"
        owner.hashed_password = encrypt_password(PASSWORD)
        other = User(email="synthetic-push-rebound@example.com", is_active=True,
                     hashed_password=encrypt_password(PASSWORD))
        access = (await writer.scalars(select(Privilege).where(Privilege.code == "CHAT_ACCESS"))).one()
        browser = Role(code="synthetic-push-transfer", privileges=[access])
        writer.add_all([other, browser])
        await writer.flush()
        writer.add_all(Assignment(user_id=user.id, role_id=browser.id, is_default=True) for user in (owner, other))
        notices = [anchor]
        for suffix in ("queued", "sent", "late"):
            message = Message(
                connection_id=anchor.connection_id, service_id=anchor.service_id, platform="internal",
                direction="outbound", remote_message_id=f"synthetic-push-{suffix}", room_id=anchor.room_id,
                messenger_room_id=membership.room_id, sender_messenger_user_id=anchor.sender_messenger_user_id,
                text="Synthetic browser transfer fixture", counts_as_unread=True,
            )
            notices.append(message)
            writer.add(message)
        await writer.commit()
        owner_id, other_id, room_id = owner.id, other.id, membership.room_id
        message_ids = [message.id for message in notices]
        emails = owner.email, other.email

    transport_started = asyncio.Event()
    release_transport = Event()
    loop = asyncio.get_running_loop()
    outbound = []

    def fake_send(subscription, _payload):
        outbound.append(subscription.user_id)
        loop.call_soon_threadsafe(transport_started.set)
        assert release_transport.wait(5)

    monkeypatch.setattr(push_service, "_send_web_push", fake_send)

    async def process(delivery_id):
        async with get_db_session():
            await push_service._process_delivery(delivery_id)

    async with _standalone(settings.POSTGRES_DB) as native:
        old, new = [await login(native, email) for email in emails]
        input = {"endpoint": ENDPOINT, "keys": {"p256dh": "synthetic-old-key", "auth": "synthetic-old-auth"}}
        first = await native.post(SUBSCRIPTIONS, headers=old, json=input)
        assert first.status_code == 201, first.text
        async with committed_database.begin() as writer:
            sub_id = (await writer.scalars(select(ChatPushSubscription.id))).one()
            sending, queued, sent = [
                ChatPushDelivery(
                    subscription_id=sub_id, user_id=owner_id, message_id=message_id, room_id=room_id, status=status,
                    attempts=1 if status != "pending" else 0,
                    locked_at=datetime.now(timezone.utc) if status == "sending" else None,
                )
                for message_id, status in zip(message_ids[:3], ("sending", "pending", "sent"), strict=True)
            ]
            writer.add_all([sending, queued, sent])
            await writer.flush()
            send_id, queue_id, sent_id = sending.id, queued.id, sent.id

        # A same-account synchronization preserves eligible deliveries.
        same = await native.post(SUBSCRIPTIONS, headers=old, json=input)
        assert same.status_code == 201 and same.json() == first.json(), same.text
        sending_task = asyncio.create_task(process(send_id))
        try:
            await asyncio.wait_for(transport_started.wait(), timeout=4)
            replacement = {**input, "keys": {"p256dh": "synthetic-new-key", "auth": "synthetic-new-auth"}}
            moved = await native.post(SUBSCRIPTIONS, headers=new, json=replacement)
            assert moved.status_code == 201 and moved.json() == first.json(), moved.text
            async with committed_database.begin() as writer:
                # Model a previously persisted, stale claim. Its delivery
                # recipient must not inherit the new endpoint owner.
                late = ChatPushDelivery(subscription_id=sub_id, user_id=owner_id, message_id=message_ids[3],
                                        room_id=room_id, status="sending", attempts=1)
                writer.add(late)
                await writer.flush()
                late_id = late.id
                for delivery_id in (send_id, queue_id):
                    cancelled = await writer.get(ChatPushDelivery, delivery_id)
                    assert cancelled is not None and cancelled.status == "cancelled" and cancelled.locked_at is None
                untouched = await writer.get(ChatPushDelivery, sent_id)
                assert untouched is not None and untouched.status == "sent"
        finally:
            release_transport.set()
            await sending_task

        await process(late_id)
        deleted = await native.request("DELETE", SUBSCRIPTIONS, headers=old, json={"endpoint": ENDPOINT})
        assert deleted.status_code == 200 and deleted.json() == {"ok": True}, deleted.text
        async with committed_database() as reader:
            subscription = await reader.get(ChatPushSubscription, sub_id)
            assert subscription is not None and subscription.user_id == other_id and subscription.enabled
            assert decrypt_value(subscription.auth_encrypted) == "synthetic-new-auth"
            assert subscription.last_success_at is None and subscription.failure_count == 0
            for delivery_id in (send_id, queue_id, late_id):
                cancelled = await reader.get(ChatPushDelivery, delivery_id)
                assert cancelled is not None and cancelled.status == "cancelled" and cancelled.delivered_at is None
        assert outbound == [owner_id]

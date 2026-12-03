"""Legacy MCP result and display envelope for the native owner receipt."""

import json

import pytest
from fastmcp.client import Client

from app.document.tests.test_document_show import display_scope as display_scope, server_for
from app.share import ShareGrant
from core.user.models import User


def _recipient(kind, identity, label, can_write=False):
    return {"kind": kind, "id": identity, "label": label, "group_ids": [],
            "avatar_url": None, "has_avatar": False, "can_write": can_write}


@pytest.mark.asyncio
async def test_legacy_chat_document_owner_shapes(display_scope, db):
    agent, peer, turn, document, _, emit = display_scope
    agent.first_name, agent.last_name = "Synthetic", "Author"
    peer.first_name, peer.last_name = "Synthetic", "Peer"
    one = User(email="owner-port-one@example.test", is_active=True,
               display_name="Straße One", hashed_password="no-credential")
    two = User(email="owner-port-two@example.test", is_active=True,
               display_name="Straße Two", hashed_password="no-credential")
    db.add_all([one, two, ShareGrant(share_id=document.share_id, agent_id=peer.id, can_write=False)])
    await db.flush()
    before = (document.lock_version, document.revision, document.visibility)
    uri = f"document://{document.id}"
    async with Client(await server_for(agent, turn)) as client:
        inspected = await client.call_tool("document_sharing", {
            "document_id": uri, "search": "  STRASSE  ", "kind": "user", "offset": 1, "limit": 1,
        })
        shown = await client.call_tool("document_show", {"document": f"/documents?document_id={document.id}"})
    assert json.loads(inspected.content[0].text) == {
        "owner": _recipient("agent", agent.id, "Synthetic Author"), "can_manage": True,
        "grants": [_recipient("agent", peer.id, "Synthetic Peer")], "owner_groups": [],
        "level": "private", "lock_version": before[0], "can_write": False,
        "options": [_recipient("user", two.id, "Straße Two")], "total": 2, "has_more": False,
    }
    assert shown.data == {"status": "requested", "uri": uri, "room_id": str(turn.room_id)}
    assert (document.lock_version, document.revision, document.visibility) == before
    emit.assert_awaited_once()
    assert emit.call_args.args == ("chat", "document_show", {
        "room_id": str(turn.room_id), "document_id": str(document.id),
    })
    assert emit.call_args.kwargs["room"].resource_id == turn.room_id

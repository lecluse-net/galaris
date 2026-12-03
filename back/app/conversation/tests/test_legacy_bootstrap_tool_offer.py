"""Audit definitions offered by the historical SDK on a first-install Chat."""

import json
from uuid import UUID, uuid4

import pytest
from sqlalchemy import select

from app.agent.defaults import installed_galaris_agent_id
from app.connection import Connection, ConnectionFunctionState
from app.connection.facade import get_management_scope, set_management_scope
from app.conversation.contracts import ConversationTurn
from app.harness.conversation_protocol import ConversationTurnProtocol
from app.harness.mcp_toolset import build_conversation_toolset
from app.harness.skills import build_internal_skill_capabilities
from app.services import ServiceModel
from app.services.mcp_loader import BUILTIN_CONVERSATION_TOOLS, load_mcp_tools
from core.database import get_db_session
from core.http.tests.test_native_http import _standalone
from core.settings import settings


@pytest.mark.asyncio
async def test_bootstrap_agent_offers_live_mcp_and_skill_definitions_in_both_text_turns(committed_database):
    pytest.importorskip("pydantic_ai")
    from pydantic_ai import Agent
    from pydantic_ai.messages import ModelResponse, TextPart
    from pydantic_ai.models.function import FunctionModel

    identity = {"email": "synthetic-bootstrap-tools@example.com", "password": "Synthetic-Unused-Password-298"}
    async with _standalone(settings.POSTGRES_DB) as native:
        signup = await native.post("/api/auth/register", json=identity, timeout=20)
        assert signup.status_code == 201, signup.text
        token = await native.post("/api/auth/login-json", json=identity)
        assert token.status_code == 200
        headers = {"Authorization": f"Bearer {token.json()['access_token']}"}
        configured = await native.put("/api/llm-providers/catalog/openrouter", headers=headers,
                                      json={"api_key": "synthetic-inert-openrouter-key", "is_active": True})
        assert configured.status_code == 200, configured.text
        async with get_db_session() as db:
            agent = await installed_galaris_agent_id()
            assert agent is not None
            connection = await db.scalar(select(Connection.id).join(ServiceModel).where(
                ServiceModel.code == "chat", Connection.agent_id == agent, Connection.active
            ))
            assert connection is not None
            agent_account = await db.scalar(select(Connection.id).join(ServiceModel).where(
                ServiceModel.code == "agent", Connection.agent_id == agent, Connection.active
            ))
            assert agent_account is not None
            bootstrap_scope = await get_management_scope(agent, "agent")
            assert bootstrap_scope == "all"
            active = list(await db.scalars(select(ServiceModel.code).join(Connection).where(
                Connection.agent_id == agent, Connection.active
            ).order_by(ServiceModel.code)))
            local = {(code, name): state or ("enabled" if enabled else "disabled")
                     for code, name, state, enabled in await db.execute(
                select(ServiceModel.code, ConnectionFunctionState.function_name,
                       ConnectionFunctionState.state, ConnectionFunctionState.enabled)
                .join(Connection, Connection.service_id == ServiceModel.id)
                .join(ConnectionFunctionState, ConnectionFunctionState.connection_id == Connection.id)
                .where(Connection.agent_id == agent, Connection.active,
                       ConnectionFunctionState.capability_kind == "tool")
            )}
        created = await native.post("/api/chat/rooms", headers=headers,
                                    json={"agent_id": agent, "label": "Synthetic bootstrap definition audit",
                                          "topic_id": None, "show_last_message": False})
        assert created.status_code == 201, created.text
        room = created.json()

    offered = []
    advertised = []
    history = None
    definitions = {d.name: d for d in load_mcp_tools()}
    for prompt in ("Hello!", "Which official documentation is available?"):
        turn = ConversationTurn(
            room_id=UUID(room["id"]), round_id=uuid4(), agent_id=agent, language="en", objective=prompt,
            messages=(), messaging_context={"platform": "internal", "connection_id": connection,
                                           "room_id": room["external_id"]},
        )
        async with get_db_session():
            toolset, advertisement = await build_conversation_toolset(agent, resources={"conversation_turn": turn})
            skills = await build_internal_skill_capabilities(agent)
        advertised.append(sorted(advertisement.tool_names))

        def capture(_messages, info):
            offered.append({tool.name: {"description": tool.description, "schema": tool.parameters_json_schema}
                            for tool in info.function_tools})
            assert len(offered[-1]) == len(info.function_tools)
            # Never execute even a local tool. Capture the SDK's actual first model request.
            return ModelResponse(parts=[TextPart("Synthetic inert reply.")])

        runtime = Agent(FunctionModel(capture), toolsets=[toolset],
                        capabilities=[*skills, ConversationTurnProtocol(prompt, prompt).hooks])
        result = await runtime.run(prompt, message_history=history)
        history = result.all_messages()

    assert len(offered) == 2 and offered[0] == offered[1]
    builtin = set().union(*(BUILTIN_CONVERSATION_TOOLS.get(service, ()) for service in active))
    expected_mcp = builtin - {"chat_screenshot"}  # No eligible desktop session in this real browser room.
    sdk = {"load_capability", "skill_galaris_knowledge_read_file"}
    assert set(offered[0]) == expected_mcp | sdk
    assert all(set(names) == expected_mcp for names in advertised)

    def local_state(name):
        return (local.get((definitions[name].service_code, name)) or local.get(("chat", name))) if name in definitions else None

    assert all(local_state(name) == "enabled" for name in expected_mcp)
    assert "agent_team_list" in offered[0]
    async with get_db_session():
        # Remove the installed LOCAL override, without disabling any function
        # or changing the manager's roles. The installed software fallback
        # for this optional Service is Usage.
        await set_management_scope(agent_account, None, authorized=True, commit=False)
        assert await get_management_scope(agent, "agent") == "usage"
    async with get_db_session():
        usage_toolset, usage_advertisement = await build_conversation_toolset(
            agent, resources={"conversation_turn": turn},
        )
        usage_skills = await build_internal_skill_capabilities(agent)
    expected_usage_mcp = expected_mcp - {"agent_team_list"}
    assert set(usage_advertisement.tool_names) == expected_usage_mcp

    def usage_capture(_messages, info):
        assert {tool.name for tool in info.function_tools} == expected_usage_mcp | sdk
        return ModelResponse(parts=[TextPart("Synthetic inert Usage reply.")])

    await Agent(FunctionModel(usage_capture), toolsets=[usage_toolset], capabilities=usage_skills).run(
        "Hello from a regular Agent account.",
    )
    print("BOOTSTRAP_OFFER " + json.dumps({
        "active_services": active,
        "bootstrap_agent_scope": bootstrap_scope,
        "usage_agent_team_list": False,
        "offered": {name: {
            **definition,
            "owner": definitions[name].service_code if name in definitions else "skill_sdk",
            "bootstrapped_local_state": local_state(name),
            "effect": definitions[name].effect_policy if name in definitions else None,
        } for name, definition in offered[0].items()},
    }, ensure_ascii=False, sort_keys=True))

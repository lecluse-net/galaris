"""Synthetic site policy for the real, empty normal Conversation catalogue."""

from sqlalchemy import text
from sqlalchemy.ext.asyncio import AsyncSession

from app.services.mandatory_services import sync_integrated_service_connections
from app.services.mcp_loader import BUILTIN_CONVERSATION_TOOLS, list_enabled_native_mcp_definitions


async def configure_empty_normal_chat(db: AsyncSession, agent_id: int) -> None:
    """Keep the existing system connections and block their actual functions."""
    await db.commit()
    await sync_integrated_service_connections(agent_id=agent_id)
    assert await list_enabled_native_mcp_definitions(agent_id, runtime="internal", conversation_only=True)
    await db.execute(text(
        "INSERT INTO public.params(name,value) "
        "VALUES ('CONTACT_CAPTURE_ENABLED','false'), ('MEMORY_CAPTURE_ENABLED','false'), ('MEMORY_CONTEXT_ENABLED','false') "
        "ON CONFLICT(name) DO UPDATE SET value=excluded.value",
    ))
    await db.execute(text(
        "INSERT INTO public.agent_skills(agent_id,skill_id,active) "
        "SELECT :agent,id,false FROM public.skills "
        "ON CONFLICT(agent_id,skill_id) DO UPDATE SET active=false",
    ), {"agent": agent_id})
    for service, names in BUILTIN_CONVERSATION_TOOLS.items():
        await db.execute(text(
            "INSERT INTO public.connection_function_state(connection_id,function_name,enabled,state) "
            "SELECT c.id,tool,false,'disabled' FROM public.connections c JOIN public.services s ON s.id=c.service_id "
            "CROSS JOIN unnest(CAST(:tools AS text[])) AS listed(tool) WHERE c.agent_id=:agent AND c.active AND s.code=:code "
            "ON CONFLICT(connection_id,capability_kind,function_name) DO UPDATE SET enabled=false,state='disabled'",
        ), {"agent": agent_id, "code": service, "tools": sorted(names)})
    await db.commit()
    assert not await list_enabled_native_mcp_definitions(agent_id, runtime="internal", conversation_only=True)

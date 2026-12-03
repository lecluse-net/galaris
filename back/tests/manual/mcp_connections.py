"""List an agent's mounted MCP tools without a model or tool calls."""

import os

from fastmcp import Client
from loguru import logger

from app.agent import agent_service
from app.services import build_agent_mcp
from core.database import release_db_transaction


async def main() -> None:
    agent_id = int(os.getenv("AGENT_ID", "1"))
    if await agent_service.get(agent_id) is None:
        raise LookupError(f"Agent {agent_id} not found")
    server = await build_agent_mcp(agent_id)
    await release_db_transaction()

    async with Client(server) as client:
        tools = await client.list_tools()
    logger.info("Mounted MCP catalogue agent_id={} count={}", agent_id, len(tools))
    for tool in sorted(tools, key=lambda tool: tool.name):
        logger.info("- {}", tool.name)

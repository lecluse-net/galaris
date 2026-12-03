"""Synthetic Process definitions shared by conversation scenarios."""

from app.agent import Agent
from app.process.bpmn import Flow, Node, Workflow
from app.process.models import ProcessDefinition
from app.process.native_definitions import create
from app.process.values import Variable


async def workflow(owner: Agent, variables: list[Variable]) -> ProcessDefinition:
    names = [item.name for item in variables]
    return await create(actor_agent_id=owner.id, title="Synthetic complete dossier", graph=Workflow(
        schema_version="galaris.bpmn/v2", variables=variables,
        nodes=[Node(id="start", kind="start", inputs=names), Node(id="end", kind="end", outputs=names)],
        flows=[Flow(id="done", source="start", target="end")]))

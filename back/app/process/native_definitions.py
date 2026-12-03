"""Process-owned BPMN definitions. All launches use the current saved content."""

from __future__ import annotations

import re
import json
from hashlib import sha256
from collections.abc import Iterable, Mapping
from difflib import SequenceMatcher
from typing import Any
from uuid import uuid4
from xml.dom.minidom import parseString

from sqlalchemy import select, func, or_
from sqlalchemy.orm import defer, undefer

from app.agent import Agent, AgentManagementScope
from app.services import ServiceModel
from core.database import get_db
from core.user import get_user_record

from .bpmn import (Node, Workflow, compile_bpmn, compile_bpmn_with_execution_declaration,
                   signal_catalogue, to_bpmn)
from .bpmn_calls import CallOutputs, MAX_CALL_DEPTH
from .bpmn_collaboration import (CollaborationDocument, CollaborationEdit, edit_collaboration, read_collaborations,
                                 validate_collaboration_connections)
from .bpmn_document import document_root, edit_document_graph, select_document_process, select_model_document
from .bpmn_imports import BpmnImports
from .bpmn_schema import validate_bpmn_schema
from .bpmn_sequence_flows import validate_sequence_flows
from .models import BpmnSources, ProcessDefinition, ProcessDefinitionRevision
from .native_access import ProcessActor, accessible_clause, administrative_definition_clause
from .parallel_starts import discard_parallel_starts
from .query_policy import prepare_process_read


class DefinitionConflictError(Exception):
    """A saved definition changed since the caller's last read."""


class CallImpactError(Exception):
    def __init__(self, callers: list[dict[str, str]], truncated: bool, review: str) -> None:
        self.callers = callers
        self.truncated = truncated
        self.review = review
        super().__init__("This change affects calls from other processes")


def validate_bpmn_document(xml: str, process_ref: str | None = None, *, previous_xml: str | None = None,
                       imports: Mapping[str, str] | None = None, location: str | None = None) -> str:
    return _prepare_document(xml, process_ref, imports, location, previous_xml=previous_xml)[0]


def prepare_execution_xml(xml: str, process_ref: str | None = None, *, imports: Mapping[str, str] | None = None,
                          location: str | None = None, previous_xml: str | None = None,
                          previous_sources: BpmnSources | None = None) -> tuple[str, Workflow, BpmnSources | None]:
    if imports is not None or previous_sources is not None:
        xml, sources = _prepare_document(xml, process_ref, imports, location, previous_xml=previous_xml,
            previous_sources=previous_sources)
        content, graph = select_document_process(xml, process_ref, sources=sources)
        return content, graph, sources
    content, graph = select_document_process(xml, process_ref)
    validate_sequence_flows(document_root(parseString(content)), previous_xml)
    return content, graph, None


def _validate_sources(xml: str, imports: Mapping[str, str], location: str, *, previous_xml: str | None = None,
                      previous_sources: BpmnSources | None = None, validate_dependencies: bool = False) -> BpmnSources:
    root = document_root(parseString(xml))
    bundle = BpmnImports(root, xml, imports, location)
    if validate_dependencies:
        for source, dependency in bundle.imported_xml.items():
            validate_bpmn_schema(dependency, bundle.location_of(source))
    bundle.validate_references()
    validate_sequence_flows(root, previous_xml, bundle=bundle, previous_sources=previous_sources)
    for source in bundle.roots.values():
        validate_collaboration_connections(source, bundle=bundle)
        if validate_dependencies and source is not root:
            try:
                validate_sequence_flows(source, bundle=bundle)
            except ValueError as error:
                raise ValueError(f"{error} in {bundle.location_of(source)}") from error
    return BpmnSources(location=location, imports=bundle.sources)


def _prepare_document(xml: str, process_ref: str | None, imports: Mapping[str, str] | None, location: str | None, *,
                   previous_xml: str | None = None, previous_sources: BpmnSources | None = None) -> tuple[str, BpmnSources | None]:
    content = select_model_document(xml, process_ref, validate=True)
    if previous_sources is not None:
        imports = previous_sources["imports"] if imports is None else imports
        location = previous_sources["location"] if location is None else location
    validate_bpmn_schema(xml, location or "the document")
    if imports is not None:
        return content, _validate_sources(content, imports, location or "process.bpmn", previous_xml=previous_xml,
            previous_sources=previous_sources, validate_dependencies=True)
    root = document_root(parseString(content))
    validate_sequence_flows(root, previous_xml, previous_sources=previous_sources)
    if content != previous_xml:
        validate_collaboration_connections(root, previous_xml)
    return content, None


async def create(*, actor_agent_id: int, title: str, graph: Workflow | None = None,
                 xml: str | None = None, code: str | None = None,
                 owner_user_id: int | None = None, description: str | None = None,
                 process_ref: str | None = None,
                 imports: Mapping[str, str] | None = None,
                 location: str | None = None) -> ProcessDefinition:
    if (graph is None) == (xml is None):
        raise ValueError("Provide either a graph or BPMN XML")
    title = title.strip()
    if not title or len(title) > 255:
        raise ValueError("A Process title must contain 1 to 255 characters")
    identifier = code or "proc_" + uuid4().hex
    if not re.fullmatch(r"[A-Za-z_][A-Za-z0-9_.-]{0,254}", identifier):
        raise ValueError("Invalid immutable process code")
    existing = await get_db().scalar(select(ProcessDefinition.id).where(ProcessDefinition.code == identifier)
        .execution_options(include_historized=True))
    if existing is not None:
        raise ValueError("This process code has already been used")
    if graph is not None and process_ref is not None:
        raise ValueError("A BPMN process selection requires XML")
    if graph is not None and imports is not None or location is not None and imports is None:
        raise ValueError("BPMN imports require XML and a source location requires imports")
    sources: BpmnSources | None = None
    if graph is not None:
        content = to_bpmn(graph, identifier)
        compile_bpmn(content)
    else:
        assert xml is not None
        content, _, sources = prepare_execution_xml(xml, process_ref, imports=imports, location=location)
    tool = await get_db().scalar(select(ServiceModel).where(ServiceModel.code == "galaris"))
    if tool is None:
        raise ValueError("The Galaris system Tool is unavailable")
    record = ProcessDefinition(agent_id=actor_agent_id if owner_user_id is None else None,
        owner_user_id=owner_user_id, service_id=tool.id, engine_process_id=identifier,
        code=identifier, label=title, description=description, bpmn_xml=content, revision=1, lock_version=1)
    get_db().add(record)
    await get_db().flush()
    get_db().add(ProcessDefinitionRevision(process_id=record.id, revision=1, bpmn_xml=content, bpmn_sources=sources,
        author_agent_id=actor_agent_id if owner_user_id is None else None))
    await get_db().commit()
    return record


async def get(code: str, actor: ProcessActor, *, write: bool = False, lock: bool = False,
              content: bool = True) -> tuple[ProcessDefinition, ProcessActor]:
    record, _ = await _get_record(code, actor, write=write, lock=lock, content=content)
    return record, actor


async def _get_record(code: str, actor: ProcessActor, *, write: bool = False, lock: bool = False,
                      content: bool = True, sources: bool = False) -> tuple[ProcessDefinition, BpmnSources | None]:
    content_option = undefer(ProcessDefinition.bpmn_xml) if content else defer(ProcessDefinition.bpmn_xml, raiseload=True)
    query = select(ProcessDefinition).options(content_option).where(
        ProcessDefinition.code == code, ProcessDefinition.bpmn_xml.is_not(None)).execution_options(populate_existing=True)
    if lock:
        query = query.with_for_update().execution_options(populate_existing=True)
    source_set = None
    if sources:
        # Read XML and its immutable dependency set in one statement, even during a concurrent save.
        row = (await get_db().execute(query.add_columns(ProcessDefinitionRevision.current_sources()))).one_or_none()
        record, source_set = row if row is not None else (None, None)
    else:
        record = await get_db().scalar(query)
    if record is None:
        raise LookupError("Process not found")
    if not await _can_access(record.id, actor, write=write):
        raise PermissionError("Process edit access denied")
    return record, source_set


async def _can_access(identity: int, actor: ProcessActor, *, write: bool) -> bool:
    return bool(await get_db().scalar(select(ProcessDefinition.id).where(ProcessDefinition.id == identity,
        or_(accessible_clause(actor, write=write), await administrative_definition_clause(actor)))))


async def compile_saved(code: str, actor: ProcessActor, *, lock: bool = False) -> tuple[ProcessDefinition, Workflow, bool | None]:
    record, graph, declared_executable, _ = await compile_saved_with_sources(code, actor, lock=lock)
    return record, graph, declared_executable


async def compile_saved_with_sources(code: str, actor: ProcessActor, *,
                                     lock: bool = False) -> tuple[ProcessDefinition, Workflow, bool | None, BpmnSources | None]:
    record, sources = await _get_record(code, actor, lock=lock, sources=True)
    assert record.bpmn_xml is not None
    graph, declared_executable = compile_bpmn_with_execution_declaration(record.bpmn_xml, sources=sources)
    return record, graph, declared_executable, sources


async def compatible_call_targets(actor: ProcessActor, variables: CallOutputs, *,
                                  selected_code: str | None) -> dict[str, Any]:
    variables.validate_declarations()
    await prepare_process_read()
    query = select(ProcessDefinition.code, ProcessDefinition.label, ProcessDefinition.bpmn_xml, ProcessDefinition.archived,
        ProcessDefinitionRevision.current_sources()).where(
        or_(accessible_clause(actor), await administrative_definition_clause(actor)),
        ProcessDefinition.bpmn_xml.is_not(None), ProcessDefinition.archived.is_(False)
            if selected_code is None else or_(ProcessDefinition.archived.is_(False), ProcessDefinition.code == selected_code)
    ).order_by(ProcessDefinition.label, ProcessDefinition.id)
    options: list[dict[str, str]] = []
    selected_title = None
    for code, title, xml, archived, sources in (await get_db().execute(query)).all():
        if code == selected_code:
            selected_title = title
        if code is None or xml is None or archived:
            continue
        try:
            target, executable = compile_bpmn_with_execution_declaration(xml, sources=sources)
            variables.validate_against(target, executable)
        except ValueError:
            continue
        options.append({"code": code, "title": title})
    return {"options": options, "selected_title": selected_title}


async def validate_direct_calls(graph: Workflow, actor: ProcessActor) -> list[dict[str, Any]]:
    diagnostics = await call_diagnostics(graph, actor)
    errors = [str(item["message"]) for item in diagnostics if item["severity"] == "error"]
    if errors:
        raise ValueError("\n".join(errors))
    return diagnostics


def scoped_nodes(graph: Workflow) -> Iterable[tuple[list[str], Node]]:
    scopes: list[tuple[Workflow, list[str]]] = [(graph, [])]
    while scopes:
        scope, path = scopes.pop()
        for node in scope.nodes:
            if node.body is not None:
                scopes.append((node.body, [*path, node.id]))
            yield path, node


async def call_diagnostics(graph: Workflow, actor: ProcessActor, *, process_code: str | None = None) -> list[dict[str, Any]]:
    targets: dict[str, tuple[ProcessDefinition, Workflow, bool | None] | None] = {}
    verified: dict[str, int] = {}

    async def target_for(code: str) -> tuple[ProcessDefinition, Workflow, bool | None] | None:
        if code not in targets:
            try:
                targets[code] = await compile_saved(code, actor)
            except (LookupError, PermissionError, ValueError):
                targets[code] = None
        return targets[code]

    async def check_chain(code: str, chain: tuple[str, ...]) -> int:
        if code in chain:
            raise ValueError("Process call cycle: " + " → ".join((*chain[chain.index(code):], code)))
        known_depth = verified.get(code)
        if len(chain) + (known_depth or 1) > MAX_CALL_DEPTH:
            raise ValueError(f"Process call depth exceeds {MAX_CALL_DEPTH}")
        if known_depth is not None:
            return known_depth
        target = await target_for(code)
        depth = 1
        if target is not None and not target[0].archived:
            for _, child in scoped_nodes(target[1]):
                if child.direct_call and (next_code := child.called_process_code) is not None:
                    depth = max(depth, 1 + await check_chain(next_code, (*chain, code)))
        verified[code] = depth
        return depth

    result: list[dict[str, Any]] = []
    for path, node in scoped_nodes(graph):
        code = node.called_process_code
        if not node.direct_call or code is None:
            continue
        location = {"node": node.id, "body_path": path}
        try:
            await check_chain(code, (process_code,) if process_code is not None else ())
        except ValueError as error:
            result.append({**location, "severity": "error", "code": "call_chain", "message": f"{node.title or node.id}: {error}"})
            continue
        target = await target_for(code)
        outputs = CallOutputs.from_node(graph, node)
        try:
            if target is None or target[0].archived:
                raise ValueError("The called process is unavailable")
            outputs.validate_against(target[1], target[2])
        except ValueError as error:
            result.append({**location, "severity": "error", "code": "call_target", "message": f"{node.title or node.id}: {error}"})
            continue
        for variable, endings in outputs.conditional_outputs(target[1]).items():
            result.append({**location, "severity": "warning", "code": "conditional_call_output", "variable": variable,
                "endings": endings, "title": node.title or node.id,
                "message": f"{node.title or node.id}: {variable} is not declared at these Ends: {', '.join(endings)}"})
    return result


def _call_contract(graph: Workflow, executable: bool | None) -> tuple[object, ...]:
    names = set(graph.outputs)
    return (graph.typed, executable, graph.io_specification, graph.link_targets(), {var.name: var for var in graph.variables if var.name in names},
        [(node.id, node.kind, node.start_event, node.end_event, node.outputs, node.link_event) for node in graph.nodes],
        [(flow.source, flow.target, flow.compensation_association) for flow in graph.flows])


def _compile_for_impact(xml: str, sources: BpmnSources | None) -> tuple[Workflow, bool | None] | None:
    try:
        return compile_bpmn_with_execution_declaration(xml, sources=sources)
    except ValueError:
        return None


async def _check_call_impact(record: ProcessDefinition, actor: ProcessActor, previous: tuple[Workflow, bool | None] | None,
                             proposed: tuple[Workflow, bool | None] | None, *, change: str, review: str | None) -> None:
    code = record.code
    if code is None or record.archived or previous is None:
        return
    if proposed is not None and _call_contract(*previous) == _call_contract(*proposed):
        return
    query = select(ProcessDefinition.code, ProcessDefinition.label, ProcessDefinition.bpmn_xml, ProcessDefinitionRevision.current_sources()).where(
        ProcessDefinition.id != record.id, ProcessDefinition.archived.is_(False),
        ProcessDefinition.bpmn_xml.contains(code, autoescape=True),
        or_(accessible_clause(actor), await administrative_definition_clause(actor)),
    ).order_by(ProcessDefinition.label, ProcessDefinition.id)
    callers: list[dict[str, str]] = []
    digest = sha256(json.dumps([code, record.revision, change]).encode())
    count = 0
    rows = await get_db().stream(query)
    try:
        async for caller_code, title, xml, sources in rows:
            if caller_code is None or xml is None:
                continue
            try:
                graph = compile_bpmn(xml, sources=sources)
            except ValueError:
                continue
            for path, node in scoped_nodes(graph):
                if not node.direct_call or node.called_process_code != code:
                    continue
                outputs = CallOutputs.from_node(graph, node)
                try:
                    outputs.validate_against(*previous)
                except ValueError:
                    continue
                reason = "archived"
                if proposed is not None:
                    try:
                        outputs.validate_against(*proposed)
                    except ValueError as error:
                        reason = str(error)
                    else:
                        earlier = outputs.conditional_outputs(previous[0])
                        later = outputs.conditional_outputs(proposed[0])
                        if not (later.keys() - earlier.keys()):
                            continue
                        reason = "conditional_output"
                entry = {"code": caller_code, "title": title, "node": node.title or node.id, "reason": reason}
                digest.update(json.dumps([entry, path, node.id], sort_keys=True).encode())
                count += 1
                if len(callers) < 50:
                    callers.append(entry)
    finally:
        await rows.close()
    expected = digest.hexdigest()
    if (count or review is not None) and expected != review:
        raise CallImpactError(callers, count > len(callers), expected)


async def read(code: str, actor: int | AgentManagementScope, *,
               allow_uncompiled: bool = False, include_imports: bool = False) -> dict[str, Any]:
    record, sources = await _get_record(code, actor, sources=True)
    assert record.bpmn_xml is not None
    xml, revision = record.bpmn_xml, record.revision
    try:
        graph, declared_executable = compile_bpmn_with_execution_declaration(xml, sources=sources)
    except ValueError:
        if not allow_uncompiled:
            raise
        graph, declared_executable = None, None
    diagnostics = _execution_diagnostics(graph) if graph is not None else []
    can_write = await _can_access(record.id, actor, write=True)
    owner: dict[str, object] | None = None
    if record.agent_id is not None:
        agent = (await get_db().execute(select(Agent.first_name, Agent.last_name, Agent.code, Agent.avatar.is_not(None))
            .where(Agent.id == record.agent_id))).one_or_none()
        owner = {"kind": "agent", "id": record.agent_id, "label": f"{agent.first_name} {agent.last_name}".strip() or agent.code,
            "has_avatar": agent[3]} if agent else {"kind": "agent", "id": record.agent_id, "label": f"#{record.agent_id}", "has_avatar": False}
    elif record.owner_user_id is not None:
        user = await get_user_record(record.owner_user_id)
        owner = {"kind": "user", "id": record.owner_user_id, "label": user.display_name or user.email,
            "avatar_url": user.avatar_url} if user else {"kind": "user", "id": record.owner_user_id, "label": f"#{record.owner_user_id}"}
        owner["is_current_user"] = not isinstance(actor, int) and actor.user_id == record.owner_user_id
    can_manage = bool(await get_db().scalar(select(ProcessDefinition.id).where(
        ProcessDefinition.id == record.id, accessible_clause(actor, manage=True))))
    if graph is None:
        target_namespace = None
        signals = []
    else:
        target_namespace, signals = signal_catalogue(xml, sources=sources)
    return {"id": record.id, "code": record.code, "archived": record.archived,
            "owner": owner, "can_manage": can_manage, "lock_version": record.lock_version,
            "title": record.label, "description": record.description, "revision": revision, "can_write": can_write,
            "xml": xml, "target_namespace": target_namespace, "declared_executable": declared_executable,
            "signal_definitions": [signal.model_dump(mode="json") for signal in signals],
            "graph": graph.model_dump(mode="json") if graph is not None else None, "diagnostics": diagnostics,
            **(sources if sources is not None and include_imports else {})}


def _execution_diagnostics(graph: Workflow) -> list[dict[str, str]]:
    from .program_contracts import program_executor
    from .isolated_code import isolated_code_runner
    from .remote_python import configured_python_runner
    remote_python_available = configured_python_runner() is not None
    diagnostics: list[dict[str, str]] = []
    bodies = [graph]
    while bodies:
        body = bodies.pop()
        for node in body.nodes:
            if node.global_rule_task is not None and node.tool_operation is None:
                diagnostics.append({"node": node.id, "severity": "warning", "code": "bpmn_rule_engine_unavailable",
                    "message": "Configure a supported BPMN rule engine implementation"})
            if node.kind == "python" and not remote_python_available:
                diagnostics.append({"node": node.id, "severity": "warning", "code": "remote_python_unavailable",
                    "message": "Isolated Python requires a configured runner on a dedicated host"})
            if isolated_code_runner() is None and (
                    node.kind == "code" or node.kind == "if" and node.config.get("mode") == "code"
                    or node.global_task is not None and node.global_task.script is not None
                    or any(str(node.config.get(phase, "")).strip() for phase in ("preprocess", "postprocess"))):
                diagnostics.append({"node": node.id, "severity": "warning", "code": "isolated_runner_unavailable",
                    "message": "Python requires a qualified runner on a separate VM or host"})
            if node.kind == "program" and program_executor() is None:
                diagnostics.append({"node": node.id, "severity": "warning", "code": "program_executor_unavailable",
                    "message": "Documentary programs require their separately qualified executor"})
            if node.body:
                bodies.append(node.body)
    return diagnostics


async def update(code: str, actor: int | AgentManagementScope, *, expected_revision: int,
                 graph: Workflow | None = None, xml: str | None = None, title: str | None = None,
                 description: str | None = None, process_ref: str | None = None,
                 imports: Mapping[str, str] | None = None,
                 location: str | None = None, check_call_impact: bool = False,
                 call_impact_review: str | None = None) -> dict[str, Any]:
    record, previous_sources = await _get_record(code, actor, write=True, lock=True, sources=True)
    if (graph is None) == (xml is None):
        raise ValueError("Provide either a graph or BPMN XML")
    if record.revision != expected_revision:
        raise DefinitionConflictError("Process revision changed; reload before saving")
    if graph is not None and process_ref is not None:
        raise ValueError("A BPMN process selection requires XML")
    if graph is not None and imports is not None or location is not None and imports is None:
        raise ValueError("BPMN imports require XML and a source location requires imports")
    assert record.bpmn_xml is not None
    if graph is not None:
        content, _, sources = _prepare_graph_revision(code, record.bpmn_xml, graph, previous_sources)
    else:
        assert xml is not None
        content, _, sources = prepare_execution_xml(xml, process_ref, imports=imports, location=location,
            previous_sources=previous_sources, previous_xml=record.bpmn_xml)
    if check_call_impact and (content != record.bpmn_xml or sources != previous_sources):
        change = sha256(json.dumps([content, sources], sort_keys=True).encode()).hexdigest()
        await _check_call_impact(record, actor, _compile_for_impact(record.bpmn_xml, previous_sources),
            _compile_for_impact(content, sources), change=change, review=call_impact_review)
    await _store_revision(record, actor, content, sources, previous_sources, title=title, description=description)
    return await read(code, actor, include_imports=True)


async def validate_revision(code: str, actor: ProcessActor, *, expected_revision: int,
                            graph: Workflow | None, xml: str | None, process_ref: str | None,
                            imports: Mapping[str, str] | None, location: str | None) -> tuple[str, Workflow]:
    record, sources = await _get_record(code, actor, sources=True)
    if record.revision != expected_revision:
        raise DefinitionConflictError("Process revision changed; reload before validating")
    assert record.bpmn_xml is not None
    if graph is not None and xml is None:
        content, compiled, _ = _prepare_graph_revision(code, record.bpmn_xml, graph, sources)
        return content, compiled
    if xml is None or graph is not None:
        raise ValueError("Provide BPMN XML or an executable graph")
    content, compiled, _ = prepare_execution_xml(xml, process_ref, imports=imports, location=location,
        previous_sources=sources, previous_xml=record.bpmn_xml)
    return content, compiled


async def collaborations(code: str, actor: ProcessActor) -> CollaborationDocument:
    record, _ = await get(code, actor)
    assert record.bpmn_xml is not None
    return read_collaborations(record.bpmn_xml, record.revision)


async def update_collaboration(code: str, actor: ProcessActor, identity: str, edit: CollaborationEdit) -> CollaborationDocument:
    record, previous_sources = await _get_record(code, actor, write=True, lock=True, sources=True)
    if record.revision != edit.expected_revision:
        raise DefinitionConflictError("Process revision changed; reload before saving")
    assert record.bpmn_xml is not None
    content = edit_collaboration(record.bpmn_xml, identity, edit, sources=previous_sources)
    if content != record.bpmn_xml:
        await _store_revision(record, actor, content, _validate_edited_document(content, previous_sources, record.bpmn_xml), previous_sources)
    return read_collaborations(content, record.revision)


def _revalidate_saved_sources(content: str, previous_sources: BpmnSources | None, previous_xml: str) -> BpmnSources | None:
    if previous_sources is None:
        return None
    return _validate_sources(content, previous_sources["imports"], previous_sources["location"], previous_xml=previous_xml,
        previous_sources=previous_sources)


def _prepare_graph_revision(code: str, previous_xml: str, graph: Workflow,
                            sources: BpmnSources | None) -> tuple[str, Workflow, BpmnSources | None]:
    content = edit_document_graph(previous_xml, graph, code, sources=sources)
    compiled = compile_bpmn(content, sources=sources)
    validated_sources = (_validate_edited_document(content, sources, previous_xml) if content != previous_xml
        else _revalidate_saved_sources(content, sources, previous_xml))
    return content, compiled, validated_sources


def _validate_edited_document(content: str, sources: BpmnSources | None, previous_xml: str) -> BpmnSources | None:
    validate_bpmn_schema(content, sources["location"] if sources is not None else "the document")
    if sources is not None:
        return _revalidate_saved_sources(content, sources, previous_xml)
    validate_sequence_flows(document_root(parseString(content)), previous_xml)
    return None


async def _store_revision(record: ProcessDefinition, actor: ProcessActor, content: str, sources: BpmnSources | None,
                          previous_sources: BpmnSources | None, *,
                          title: str | None = None, description: str | None = None) -> None:
    normalized = title.strip() if title is not None else None
    if normalized is not None and (not normalized or len(normalized) > 255):
        raise ValueError("A Process title must contain 1 to 255 characters")
    xml_changed = record.bpmn_xml != content
    if xml_changed or sources != previous_sources:
        record.bpmn_xml = content
        record.revision += 1
        await discard_parallel_starts(record.id)
        get_db().add(ProcessDefinitionRevision(process_id=record.id, revision=record.revision, bpmn_xml=content, bpmn_sources=sources,
            author_agent_id=actor if isinstance(actor, int) else None))
    if normalized is not None:
        record.label = normalized
    if description is not None:
        record.description = description
    record.lock_version += 1
    await get_db().commit()


async def list_for(actor: int | AgentManagementScope, *, offset: int = 0, limit: int = 50) -> list[dict[str, Any]]:
    await prepare_process_read()
    records = await get_db().scalars(select(ProcessDefinition).where(
        or_(accessible_clause(actor), await administrative_definition_clause(actor)),
        ProcessDefinition.bpmn_xml.is_not(None)).order_by(ProcessDefinition.label, ProcessDefinition.id).offset(offset).limit(limit))
    return [{"id": record.id, "code": record.code, "title": record.label,
             "archived": record.archived} for record in records]


async def page_for(actor: int | AgentManagementScope, *, page: int = 1, page_size: int = 50) -> dict[str, Any]:
    await prepare_process_read()
    total = await get_db().scalar(select(func.count()).select_from(ProcessDefinition).where(
        or_(accessible_clause(actor), await administrative_definition_clause(actor)), ProcessDefinition.bpmn_xml.is_not(None)))
    return {"items": await list_for(actor, offset=(page - 1) * page_size, limit=page_size),
        "total": total or 0, "page": page, "page_size": page_size}


async def execution_agents_for(scope: AgentManagementScope) -> list[dict[str, Any]]:
    from app.agent import Agent
    query = select(Agent.id, Agent.code, Agent.first_name, Agent.last_name, Agent.avatar.is_not(None)).order_by(Agent.first_name, Agent.last_name, Agent.id)
    if scope.agent_ids is not None:
        query = query.where(Agent.id.in_(scope.agent_ids))
    return [{"id": identity, "label": f"{first} {last}".strip() or code, "has_avatar": has_avatar}
        for identity, code, first, last, has_avatar in (await get_db().execute(query)).all()]


async def archive(code: str, actor: int | AgentManagementScope, value: bool, *, check_call_impact: bool = False,
                  call_impact_review: str | None = None) -> dict[str, Any]:
    inspect_calls = value and check_call_impact
    record, sources = await _get_record(code, actor, write=True, lock=True, content=inspect_calls, sources=inspect_calls)
    if inspect_calls and record.bpmn_xml is not None:
        await _check_call_impact(record, actor, _compile_for_impact(record.bpmn_xml, sources), None,
            change="archive", review=call_impact_review)
    if value:
        await discard_parallel_starts(record.id)
    record.archived = value
    await get_db().commit()
    return await read(code, actor, allow_uncompiled=True)


async def history(code: str, actor: int | AgentManagementScope, *, limit: int = 50, offset: int = 0, exclude_current: bool = False) -> dict[str, Any]:
    record, _ = await get(code, actor, content=False)
    return await _history_page(record.id, limit, offset, through=record.revision - 1 if exclude_current else None)


async def editor_history_before_update(code: str, actor: int, *, revision: int, head: int,
                                       limit: int, offset: int) -> dict[str, Any]:
    """Re-read the original page under the current Process authority and a known head."""
    record, _ = await get(code, actor, write=True, content=False)
    if not 1 <= revision < head or record.revision != head:
        raise DefinitionConflictError("The Process head no longer matches the editor's saved updates")
    return await _history_page(record.id, limit, offset, through=revision)


async def editor_revision_matches(code: str, actor: int, receipt: Mapping[str, object], *,
                                  head_revision: int, head_lock_version: int) -> bool:
    """Prove the BPMN and imported sources of an older save without restoring it."""
    record, _ = await get(code, actor, write=True, content=False)
    revision = receipt.get("revision")
    if (record.id != receipt.get("id") or code != receipt.get("code") or record.archived
            or record.revision != head_revision or record.lock_version != head_lock_version
            or type(revision) is not int or not 1 <= revision <= head_revision):
        return False
    entry = await _revision(record.id, revision)
    sources = ({key: receipt[key] for key in ("imports", "location") if key in receipt} or None)
    return entry.bpmn_xml == receipt.get("xml") and entry.bpmn_sources == sources


async def _history_page(definition_id: int, limit: int, offset: int, *, through: int | None) -> dict[str, Any]:
    if not 1 <= limit <= 500 or offset < 0:
        raise ValueError("Invalid revision pagination")
    query = select(ProcessDefinitionRevision).where(ProcessDefinitionRevision.process_id == definition_id)
    if through is not None:
        query = query.where(ProcessDefinitionRevision.revision <= through)
    total = int(await get_db().scalar(select(func.count()).select_from(query.subquery())) or 0)
    rows = await get_db().scalars(query.order_by(ProcessDefinitionRevision.revision.desc()).offset(offset).limit(limit))
    return {"items": [_revision_metadata(entry) for entry in rows], "total": total,
        "limit": limit, "offset": offset, "has_more": offset + limit < total}


async def restore(code: str, actor: int | AgentManagementScope, revision: int, expected_revision: int, *,
                  check_call_impact: bool = False, call_impact_review: str | None = None) -> dict[str, Any]:
    record, previous_sources = await _get_record(code, actor, write=True, lock=True, sources=True)
    entry = await _revision(record.id, revision)
    if record.revision != expected_revision:
        raise DefinitionConflictError("Process revision changed; reload before saving")
    graph, declared = compile_bpmn_with_execution_declaration(entry.bpmn_xml, sources=entry.bpmn_sources)
    if declared is False:
        raise ValueError("A saved Process must be executable")
    if check_call_impact and record.bpmn_xml is not None:
        await _check_call_impact(record, actor, _compile_for_impact(record.bpmn_xml, previous_sources),
            (graph, declared), change=f"restore:{revision}", review=call_impact_review)
    await _store_revision(record, actor, entry.bpmn_xml, entry.bpmn_sources, previous_sources)
    return await read(code, actor, include_imports=True)


async def revision_detail(code: str, actor: int | AgentManagementScope, revision: int) -> dict[str, Any]:
    record, current_sources = await _get_record(code, actor, sources=True)
    current_xml, current_revision = record.bpmn_xml, record.revision
    entry = await _revision(record.id, revision)
    additions = deletions = 0
    for tag, old_start, old_end, new_start, new_end in SequenceMatcher(None,
        entry.bpmn_xml.splitlines(), (current_xml or "").splitlines(), autojunk=False).get_opcodes():
        if tag in {"replace", "delete"}:
            deletions += old_end - old_start
        if tag in {"replace", "insert"}:
            additions += new_end - new_start
    detail = {**_revision_metadata(entry), "content": entry.bpmn_xml}
    diff: dict[str, Any] = {"revision": revision, "current_revision": current_revision, "additions": additions, "deletions": deletions}
    historical = entry.bpmn_sources
    if historical is not None:
        detail.update(historical)
    if historical is not None or current_sources is not None:
        old_files = historical["imports"] if historical is not None else {}
        new_files = current_sources["imports"] if current_sources is not None else {}
        diff["import_changes"] = {
            "added": sorted(new_files.keys() - old_files.keys()),
            "removed": sorted(old_files.keys() - new_files.keys()),
            "modified": sorted(path for path in old_files.keys() & new_files.keys() if old_files[path] != new_files[path]),
            "location_changed": (historical["location"] if historical is not None else None)
                != (current_sources["location"] if current_sources is not None else None),
        }
    return {"detail": detail, "diff": diff}


async def delete_revision(code: str, actor: int | AgentManagementScope, revision: int) -> None:
    record, _ = await get(code, actor, write=True, lock=True)
    if revision >= record.revision:
        raise DefinitionConflictError("The current Process revision cannot be deleted")
    await get_db().delete(await _revision(record.id, revision, content=False))
    await get_db().commit()


async def _revision(identity: int, revision: int, *, content: bool = True) -> ProcessDefinitionRevision:
    query = select(ProcessDefinitionRevision).where(
        ProcessDefinitionRevision.process_id == identity, ProcessDefinitionRevision.revision == revision)
    if content:
        query = query.options(undefer(ProcessDefinitionRevision.bpmn_xml), undefer(ProcessDefinitionRevision.bpmn_sources))
    entry = await get_db().scalar(query)
    if entry is None:
        raise LookupError("Process revision not found")
    return entry


def _revision_metadata(entry: ProcessDefinitionRevision) -> dict[str, Any]:
    return {"revision": entry.revision, "created_at": entry.created_at.isoformat(),
        "author_agent_id": entry.author_agent_id}

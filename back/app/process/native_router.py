"""Human WYSIWYG and live-run API using Process-owned definitions and ACLs."""

from collections.abc import Generator
from contextlib import contextmanager
from typing import Any, Literal, Self
from uuid import UUID

from fastapi import APIRouter, HTTPException, Query, Response, UploadFile
from fastapi.responses import FileResponse, JSONResponse
from starlette.background import BackgroundTask
from pydantic import BaseModel, ConfigDict, Field, StrictInt, model_validator

from app.agent import AgentManagementScope, current_management_scope
from app.llm.facade import ProfileOptions, list_profile_options
from app.memory import MemoryConflictError, MemoryPermissionError, MemoryNotFoundError
from app.share import SharingUpdate as DocumentSharingLevelUpdate
from core.authorize import authorize, Privileges
from core.util import source_code_response_headers
from core.storage import FileRename

from . import native_definitions as definitions, native_runs as runs, process_service
from . import native_sharing as definition_sharing
from .bpmn import Workflow, to_bpmn, validate_graph
from .bpmn_calls import CallOutputs
from .bpmn_collaboration import CollaborationDocument, CollaborationEdit, ParticipantReference
from .schemas import ProcessFileInput
from .run_data import RunDataConflictError
from .simulation_contracts import SimulationEvent
from .variable_diagnostics import missing_variable_diagnostics
from .wait_events import ProcessSignal, signal_run

routes = APIRouter(prefix="/internal")


async def _preview_actor(agent_id: int | None) -> int | AgentManagementScope:
    scope = await current_management_scope()
    if agent_id is not None:
        scope.require(agent_id)
        return agent_id
    return scope


@contextmanager
def domain_errors() -> Generator[None]:
    try:
        yield
    except definitions.CallImpactError as error:
        raise HTTPException(status_code=409, detail={"code": "process_call_impact", "callers": error.callers,
            "truncated": error.truncated, "review": error.review}) from error
    except (MemoryConflictError, definitions.DefinitionConflictError, RunDataConflictError) as error:
        raise HTTPException(status_code=409, detail=str(error)) from error
    except (PermissionError, MemoryPermissionError) as error:
        raise HTTPException(status_code=403, detail=str(error)) from error
    except (LookupError, FileNotFoundError, MemoryNotFoundError) as error:
        raise HTTPException(status_code=404, detail=str(error)) from error
    except ValueError as error:
        raise HTTPException(status_code=422, detail=str(error)) from error


class DefinitionContent(BaseModel):
    model_config = ConfigDict(extra="forbid")
    graph: Workflow | None = None
    xml: str | None = Field(default=None, max_length=2_000_000)
    process_ref: str | None = Field(default=None, min_length=1, max_length=2048)
    imports: dict[str, str] | None = Field(default=None, max_length=32)
    location: str | None = Field(default=None, min_length=1, max_length=2048)

    @model_validator(mode="after")
    def check_import_sources(self) -> Self:
        if self.graph is not None and self.imports is not None or self.location is not None and self.imports is None:
            raise ValueError("BPMN imports require XML and a source location requires imports")
        return self


class DefinitionRevisionContext(BaseModel):
    model_config = ConfigDict(extra="forbid")
    code: str = Field(min_length=1, max_length=255)
    revision: int = Field(gt=0)


class DefinitionValidation(DefinitionContent):
    definition: DefinitionRevisionContext | None = None


class DefinitionSimulation(DefinitionValidation):
    input: dict[str, Any] = Field(default_factory=dict, max_length=500)
    responses: dict[str, dict[str, Any]] = Field(default_factory=dict, max_length=500)
    expected: dict[str, Any] | None = Field(default=None, max_length=500)
    events: dict[str, SimulationEvent] = Field(default_factory=dict, max_length=500)
    expected_error: str | None = Field(default=None, min_length=1, max_length=100)
    start_event_id: str | None = Field(default=None, min_length=1, max_length=255)


class CallTargetRequest(CallOutputs):
    selected_code: str | None = Field(default=None, min_length=1, max_length=255)


class DefinitionCreate(DefinitionContent):
    title: str = Field(min_length=1, max_length=255)
    description: str | None = None
    agent_id: int = Field(gt=0)
    owner: Literal["user", "agent"] = "user"
    owner_id: int | None = Field(default=None, gt=0)
    code: str | None = None


class DefinitionUpdate(DefinitionContent):
    expected_revision: int = Field(ge=1)
    title: str | None = Field(default=None, min_length=1, max_length=255)
    description: str | None = None
    confirm_call_impact: str | None = Field(default=None, pattern=r"^[0-9a-f]{64}$")


class OwnerUpdate(BaseModel):
    model_config = ConfigDict(extra="forbid")
    kind: Literal["user", "agent"]
    id: int = Field(gt=0)
    expected_lock_version: int = Field(ge=1)


class RestoreRequest(BaseModel):
    model_config = ConfigDict(extra="forbid")
    revision: int = Field(ge=1)
    expected_revision: int = Field(ge=1)
    confirm_call_impact: str | None = Field(default=None, pattern=r"^[0-9a-f]{64}$")


class LaunchRequest(BaseModel):
    model_config = ConfigDict(extra="forbid")
    agent_id: int = Field(gt=0)
    input: dict[str, Any] = Field(default_factory=dict)
    files: list[ProcessFileInput] = Field(default_factory=lambda: list[ProcessFileInput]())
    idempotency_key: str | None = Field(default=None, max_length=255)
    start_event_id: str | None = Field(default=None, min_length=1, max_length=255)
    actor_assignments: dict[str, StrictInt] | None = None
    bpmn_participant: ParticipantReference | None = None


class DebuggerRequest(BaseModel):
    model_config = ConfigDict(extra="forbid")
    action: Literal["pause", "resume", "step", "breakpoints"]
    nodes: list[str] = Field(default_factory=list)
    command_key: UUID | None = None
    expected_revision: int | None = Field(default=None, ge=0)


class InputContribution(BaseModel):
    model_config = ConfigDict(extra="forbid", strict=True)
    values: dict[str, Any] = Field(default_factory=dict)
    expected_revision: int = Field(ge=1)
    start: bool = False


@routes.get("/humans")
@authorize(privileges=["PROCESS_EDIT", Privileges.PROCESS_ADMIN])
async def native_human_options(agent_id: int = Query(..., gt=0)) -> list[dict[str, Any]]:
    from .native_actors import human_options
    with domain_errors():
        (await current_management_scope()).require(agent_id)
        return await human_options(agent_id)


@routes.get("/decision-models")
@authorize(privileges=[Privileges.PROCESS_READ, "PROCESS_EDIT", Privileges.PROCESS_ADMIN])
async def native_decision_models() -> list[dict[str, Any]]:
    from .llm_decisions import model_options
    return await model_options()


@routes.get("/llm-profiles")
@authorize(privileges=[Privileges.PROCESS_READ, "PROCESS_EDIT", Privileges.PROCESS_ADMIN])
async def native_llm_profiles() -> ProfileOptions:
    return await list_profile_options()


@routes.get("/sharing-options")
@authorize(privileges=["PROCESS_EDIT", Privileges.PROCESS_ADMIN])
async def native_sharing_options(agent_id: int = Query(..., gt=0), owner: Literal["user", "agent"] = "user",
    owner_id: int | None = Query(default=None, gt=0)) -> dict[str, Any]:
    with domain_errors():
        scope = await current_management_scope()
        scope.require(agent_id)
        return (await definition_sharing.preview(scope, owner_agent_id=(owner_id or agent_id) if owner == "agent" else None,
            owner_user_id=owner_id if owner == "user" else None)).model_dump(mode="json")


@routes.get("/owner-options")
@authorize(privileges=["PROCESS_EDIT", Privileges.PROCESS_ADMIN])
async def native_owner_options() -> list[dict[str, Any]]:
    with domain_errors():
        scope = await current_management_scope()
        return [{**option.model_dump(mode="json"), "is_current_user": option.kind == "user" and option.id == scope.user_id}
            for option in await definition_sharing.owner_options(scope)]


@routes.post("/validate", response_model=None)
@authorize(privileges=[Privileges.PROCESS_READ, "PROCESS_EDIT", Privileges.PROCESS_ADMIN])
async def native_validate_definition(data: DefinitionValidation) -> dict[str, Any] | Response:
    with domain_errors():
        scope = await current_management_scope()
        try:
            xml, graph = await _compile_definition(data, scope)
        except ValueError as error:
            message = str(error)
            issue: dict[str, Any] = {"code": "invalid_graph", "severity": "error", "message": message}
            if data.graph is not None:
                for path, node in definitions.scoped_nodes(data.graph):
                    if message.startswith(f"{node.id}:"):
                        issue.update(node=node.id, body_path=path)
                        break
            return _invalid_definition([issue])
        diagnostics = await definitions.call_diagnostics(graph, scope, process_code=data.definition.code if data.definition else None)
        diagnostics.extend(missing_variable_diagnostics(graph))
        if any(item["severity"] == "error" for item in diagnostics):
            return _invalid_definition(diagnostics)
        return {"valid": True, "diagnostics": diagnostics, "graph": graph.model_dump(mode="json"), "xml": xml}


async def _compile_definition(data: DefinitionValidation, scope: AgentManagementScope) -> tuple[str, Workflow]:
    if (data.graph is None) == (data.xml is None):
        raise ValueError("Provide either a graph or BPMN XML")
    if data.graph is not None and data.process_ref is not None:
        raise ValueError("A BPMN process selection requires XML")
    if data.definition is not None:
        return await definitions.validate_revision(data.definition.code, scope,
            expected_revision=data.definition.revision, graph=data.graph, xml=data.xml, process_ref=data.process_ref,
            imports=data.imports, location=data.location)
    if data.graph is not None:
        graph = validate_graph(data.graph)
        return to_bpmn(graph), graph
    xml, graph, _ = definitions.prepare_execution_xml(data.xml or "", data.process_ref, imports=data.imports, location=data.location)
    return xml, graph


@routes.post("/simulate")
@authorize(privileges=["PROCESS_EDIT", Privileges.PROCESS_ADMIN])
async def native_simulate_definition(data: DefinitionSimulation) -> dict[str, Any]:
    from .simulation import compare_draft

    with domain_errors():
        scope = await current_management_scope()
        _, draft = await _compile_definition(data, scope)
        saved = None
        code = ""
        if data.definition is not None:
            code = data.definition.code
            record, saved, _ = await definitions.compile_saved(code, scope)
            if record.archived:
                raise PermissionError("This process is archived")
            if record.revision != data.definition.revision:
                raise definitions.DefinitionConflictError("Process revision changed; reload before simulating")
        return await compare_draft(scope, draft, saved, code, data.input, data.responses, data.start_event_id,
            expected=data.expected, events=data.events, expected_error=data.expected_error)


def _invalid_definition(diagnostics: list[dict[str, Any]]) -> JSONResponse:
    return JSONResponse(status_code=422, content={"valid": False, "diagnostics": diagnostics,
        "detail": "\n".join(item["message"] for item in diagnostics if item["severity"] == "error")})


@routes.post("/call-targets")
@authorize(privileges=[Privileges.PROCESS_READ, "PROCESS_EDIT", Privileges.PROCESS_ADMIN])
async def native_call_targets(data: CallTargetRequest) -> dict[str, Any]:
    with domain_errors():
        return await definitions.compatible_call_targets(await current_management_scope(), data, selected_code=data.selected_code)


@routes.get("/agents")
@authorize(privileges=[Privileges.PROCESS_READ, "PROCESS_EDIT", Privileges.PROCESS_LAUNCH, Privileges.PROCESS_ADMIN])
async def native_execution_agents() -> list[dict[str, Any]]:
    from .native_definitions import execution_agents_for
    return await execution_agents_for(await current_management_scope())


@routes.get("/definitions")
@authorize(privileges=[Privileges.PROCESS_READ, "PROCESS_EDIT", Privileges.PROCESS_ADMIN])
async def native_list_definitions(page: int = Query(1, ge=1), page_size: int = Query(50, ge=1, le=500)) -> dict[str, Any]:
    with domain_errors():
        return await definitions.page_for(await current_management_scope(), page=page, page_size=page_size)


@routes.post("/definitions", status_code=201)
@authorize(privileges=["PROCESS_EDIT", Privileges.PROCESS_ADMIN])
async def native_create_definition(data: DefinitionCreate) -> dict[str, Any]:
    with domain_errors():
        scope = await current_management_scope()
        scope.require(data.agent_id)
        principal = data.owner_id or (scope.user_id if data.owner == "user" else data.agent_id)
        await definition_sharing.require_owner(scope, data.owner, principal)
        record = await definitions.create(actor_agent_id=principal if data.owner == "agent" else data.agent_id, title=data.title, graph=data.graph,
            xml=data.xml, code=data.code, owner_user_id=principal if data.owner == "user" else None,
            description=data.description, process_ref=data.process_ref,
            imports=data.imports, location=data.location)
        return await definitions.read(record.code or "", scope, include_imports=True)


@routes.get("/definitions/{code}")
@authorize(privileges=[Privileges.PROCESS_READ, "PROCESS_EDIT", Privileges.PROCESS_ADMIN])
async def native_read_definition(code: str) -> dict[str, Any]:
    with domain_errors():
        return await definitions.read(code, await current_management_scope(), allow_uncompiled=True, include_imports=True)


@routes.get("/definitions/{code}/collaborations")
@authorize(privileges=[Privileges.PROCESS_READ, "PROCESS_EDIT", Privileges.PROCESS_ADMIN])
async def native_read_collaborations(code: str) -> CollaborationDocument:
    with domain_errors():
        return await definitions.collaborations(code, await current_management_scope())


@routes.patch("/definitions/{code}/collaborations/{identity}")
@authorize(privileges=["PROCESS_EDIT", Privileges.PROCESS_ADMIN])
async def native_update_collaboration(code: str, identity: str, data: CollaborationEdit) -> CollaborationDocument:
    with domain_errors():
        return await definitions.update_collaboration(code, await current_management_scope(), identity, data)


@routes.patch("/definitions/{code}/owner")
@authorize(privileges=["PROCESS_EDIT", Privileges.PROCESS_ADMIN])
async def native_transfer_owner(code: str, data: OwnerUpdate) -> dict[str, object]:
    with domain_errors():
        return await definition_sharing.transfer_owner(code, await current_management_scope(), kind=data.kind,
            principal=data.id, expected_lock_version=data.expected_lock_version)


@routes.get("/resource-preview")
@authorize(privileges=[Privileges.PROCESS_READ, Privileges.PROCESS_EDIT, Privileges.PROCESS_ADMIN])
async def native_resource_preview(response: Response, uri: str = Query(max_length=4096),
    agent_id: int | None = Query(default=None, gt=0), thumbnail: bool = False) -> dict[str, Any]:
    from .resource_previews import process_resource_preview
    response.headers["Cache-Control"] = "private, no-store"
    with domain_errors():
        scope = await current_management_scope()
        if agent_id is not None:
            scope.require(agent_id)
        return await process_resource_preview(uri, agent_id if agent_id is not None else scope, thumbnail=thumbnail)


@routes.get("/resource-options")
@authorize(privileges=[Privileges.PROCESS_READ, Privileges.PROCESS_EDIT, Privileges.PROCESS_ADMIN])
async def native_resource_options(response: Response, query: str = Query(default="", max_length=200),
    agent_id: int | None = Query(default=None, gt=0)) -> list[dict[str, str]]:
    from .resource_previews import process_resource_options
    response.headers["Cache-Control"] = "private, no-store"
    with domain_errors():
        scope = await current_management_scope()
        if agent_id is not None:
            scope.require(agent_id)
        return await process_resource_options(query, agent_id if agent_id is not None else scope)


@routes.put("/definitions/{code}")
@authorize(privileges=["PROCESS_EDIT", Privileges.PROCESS_ADMIN])
async def native_update_definition(code: str, data: DefinitionUpdate) -> dict[str, Any]:
    with domain_errors():
        return await definitions.update(code, await current_management_scope(), expected_revision=data.expected_revision,
            graph=data.graph, xml=data.xml, title=data.title, description=data.description, process_ref=data.process_ref,
            imports=data.imports, location=data.location, check_call_impact=True, call_impact_review=data.confirm_call_impact)


@routes.get("/definitions/{code}/history")
@authorize(privileges=[Privileges.PROCESS_READ, "PROCESS_EDIT", Privileges.PROCESS_ADMIN])
async def native_definition_history(code: str, page: int = Query(1, ge=1), page_size: int = Query(50, ge=1, le=500), exclude_current: bool = False) -> dict[str, Any]:
    with domain_errors():
        return await definitions.history(code, await current_management_scope(), offset=(page - 1) * page_size, limit=page_size, exclude_current=exclude_current)


@routes.get("/definitions/{code}/history/{revision}")
@authorize(privileges=[Privileges.PROCESS_READ, "PROCESS_EDIT", Privileges.PROCESS_ADMIN])
async def native_history_detail(code: str, revision: int) -> dict[str, Any]:
    with domain_errors():
        return await definitions.revision_detail(code, await current_management_scope(), revision)


@routes.post("/definitions/{code}/restore")
@authorize(privileges=["PROCESS_EDIT", Privileges.PROCESS_ADMIN])
async def native_restore_definition(code: str, data: RestoreRequest) -> dict[str, Any]:
    with domain_errors():
        return await definitions.restore(code, await current_management_scope(), data.revision, data.expected_revision,
            check_call_impact=True, call_impact_review=data.confirm_call_impact)


@routes.delete("/definitions/{code}/history/{revision}", status_code=204)
@authorize(privileges=["PROCESS_EDIT", Privileges.PROCESS_ADMIN])
async def native_delete_revision(code: str, revision: int) -> None:
    with domain_errors():
        await definitions.delete_revision(code, await current_management_scope(), revision)


@routes.get("/definitions/{code}/sharing")
@authorize(privileges=[Privileges.PROCESS_READ, "PROCESS_EDIT", Privileges.PROCESS_ADMIN])
async def native_sharing(code: str) -> dict[str, Any]:
    with domain_errors():
        scope = await current_management_scope()
        return (await definition_sharing.read(code, scope)).model_dump(mode="json")


@routes.put("/definitions/{code}/sharing")
@authorize(privileges=["PROCESS_EDIT", Privileges.PROCESS_ADMIN])
async def native_update_sharing(code: str, data: DocumentSharingLevelUpdate) -> dict[str, Any]:
    with domain_errors():
        scope = await current_management_scope()
        return (await definition_sharing.update(code, scope, data)).model_dump(mode="json")


@routes.post("/definitions/{code}/archive")
@authorize(privileges=["PROCESS_EDIT", Privileges.PROCESS_ADMIN])
async def native_archive_definition(code: str, archived: bool = True,
                                    confirm_call_impact: str | None = Query(None, pattern=r"^[0-9a-f]{64}$")) -> dict[str, Any]:
    with domain_errors():
        return await definitions.archive(code, await current_management_scope(), archived,
            check_call_impact=True, call_impact_review=confirm_call_impact)


@routes.post("/definitions/{code}/runs", status_code=202)
@authorize(privileges=[Privileges.PROCESS_LAUNCH, Privileges.PROCESS_ADMIN])
async def native_launch(code: str, data: LaunchRequest) -> dict[str, Any]:
    with domain_errors():
        scope = await current_management_scope()
        scope.require(data.agent_id)
        return (await process_service.start_process(agent_id=data.agent_id, workflow_id=code, input_data=data.input,
            files=data.files, idempotency_key=data.idempotency_key, requester_user_id=scope.user_id,
            start_event_id=data.start_event_id, bpmn_participant=data.bpmn_participant,
            actor_assignments=data.actor_assignments)).model_dump(mode="json")


@routes.get("/runs")
@authorize(privileges=[Privileges.PROCESS_READ, Privileges.PROCESS_ADMIN])
async def native_run_list(code: str | None = None, page: int = Query(1, ge=1),
                          page_size: int = Query(50, ge=1, le=500)) -> dict[str, Any]:
    with domain_errors():
        return await runs.list_runs(await current_management_scope(), code=code, page=page, page_size=page_size)


@routes.get("/runs/{identity}")
@authorize(privileges=[Privileges.PROCESS_READ, Privileges.PROCESS_EDIT, Privileges.PROCESS_ADMIN])
async def native_inspect_run(identity: UUID, page: int = Query(1, ge=1), page_size: int = Query(50, ge=1, le=500),
                      after_event: int = Query(0, ge=0), agent_id: int | None = Query(default=None, gt=0)) -> dict[str, Any]:
    with domain_errors():
        scope = await current_management_scope()
        if agent_id is not None:
            scope.require(agent_id)
        return await runs.inspect_run(identity, agent_id if agent_id is not None else scope,
            page=page, page_size=page_size, after_event=after_event, viewer_user_id=scope.user_id)


@routes.get("/runs/{identity}/nodes/{node_identity}")
@authorize(privileges=[Privileges.PROCESS_READ, Privileges.PROCESS_EDIT, Privileges.PROCESS_ADMIN])
async def native_inspect_node(identity: UUID, node_identity: UUID, agent_id: int | None = None) -> dict[str, Any]:
    with domain_errors():
        return await runs.inspect_occurrence(identity, node_identity, await _preview_actor(agent_id))


@routes.patch("/runs/{identity}/inputs")
@authorize(privileges=[Privileges.PROCESS_LAUNCH, Privileges.PROCESS_ADMIN])
async def native_contribute_inputs(identity: UUID, data: InputContribution) -> dict[str, Any]:
    from .input_editing import update_inputs
    with domain_errors():
        return await update_inputs(identity, await current_management_scope(), data.values,
            expected_revision=data.expected_revision, start=data.start)


@routes.post("/runs/{identity}/inputs/{name}/file")
@authorize(privileges=[Privileges.PROCESS_LAUNCH, Privileges.PROCESS_ADMIN])
async def native_upload_input(identity: UUID, name: str, upload: UploadFile,
                              expected_revision: int = Query(..., ge=1)) -> dict[str, Any]:
    from .input_editing import upload_input
    with domain_errors():
        return await upload_input(identity, await current_management_scope(), name, upload, expected_revision=expected_revision)


@routes.patch("/runs/{identity}/files/{file_id}")
@authorize(privileges=[Privileges.PROCESS_LAUNCH, Privileges.PROCESS_ADMIN])
async def native_rename_run_file(identity: UUID, file_id: UUID, data: FileRename, agent_id: int | None = None) -> None:
    from .run_resources import rename_run_file
    with domain_errors():
        await rename_run_file(identity, file_id, await _preview_actor(agent_id), data.name)


@routes.get("/runs/{identity}/files/{file_id}", response_class=FileResponse)
@authorize(privileges=[Privileges.PROCESS_READ, Privileges.PROCESS_EDIT, Privileges.PROCESS_ADMIN])
async def native_run_file(identity: UUID, file_id: UUID, agent_id: int | None = None) -> FileResponse:
    from .run_resources import run_file_path
    with domain_errors():
        metadata, path = await run_file_path(identity, file_id, await _preview_actor(agent_id))
        if not path.is_file():
            raise HTTPException(404, "Run attachment not found")
        return FileResponse(path, filename=metadata["name"], media_type=metadata["media_type"],
            headers={"Cache-Control": "private, no-store", "X-Content-Type-Options": "nosniff",
                **source_code_response_headers(metadata["name"], metadata["media_type"])})


@routes.get("/runs/{identity}/variables/resource")
@authorize(privileges=[Privileges.PROCESS_READ, Privileges.PROCESS_EDIT, Privileges.PROCESS_ADMIN])
async def native_variable_resource(identity: UUID, name: str = Query(max_length=1024), agent_id: int | None = None) -> dict[str, Any]:
    from .run_resources import run_variable_resource
    from app.file_share import resource_info
    from app.file_share.facade import browser_context
    with domain_errors():
        owner, uri = await run_variable_resource(identity, name, await _preview_actor(agent_id))
        async with browser_context(owner) as ctx:
            return (await resource_info(ctx, uri)).model_dump(mode="json")


@routes.get("/runs/{identity}/inputs/provenance")
@authorize(privileges=[Privileges.PROCESS_READ, Privileges.PROCESS_EDIT, Privileges.PROCESS_ADMIN])
async def native_input_provenance(identity: UUID, name: str = Query(max_length=200), history: bool = False,
    before: int | None = Query(default=None, ge=1), page_size: int = Query(default=50, ge=1, le=500)) -> dict[str, Any]:
    from .input_provenance import read_input_provenance, ProvenanceUnavailable
    with domain_errors():
        try:
            return await read_input_provenance(identity, await current_management_scope(), name,
                history=history, before=before, page_size=page_size)
        except ProvenanceUnavailable as error:
            raise HTTPException(status_code=503, detail=str(error)) from error


@routes.get("/runs/{identity}/variables/history")
@authorize(privileges=[Privileges.PROCESS_READ, Privileges.PROCESS_EDIT, Privileges.PROCESS_ADMIN])
async def native_variable_history(identity: UUID, name: str = Query(min_length=1, max_length=200),
    before: int | None = Query(default=None, ge=1), page_size: int = Query(default=50, ge=1, le=500),
    agent_id: int | None = None) -> dict[str, Any]:
    with domain_errors():
        return await runs.variable_history(identity, await _preview_actor(agent_id), name, before=before, page_size=page_size)


@routes.get("/runs/{identity}/variables/thumbnail")
@authorize(privileges=[Privileges.PROCESS_READ, Privileges.PROCESS_EDIT, Privileges.PROCESS_ADMIN])
async def native_variable_thumbnail(identity: UUID, name: str = Query(max_length=1024), agent_id: int | None = None) -> Response:
    from .run_resources import run_variable_resource
    from app.file_share.facade import browser_context, browser_thumbnail
    with domain_errors():
        owner, uri = await run_variable_resource(identity, name, await _preview_actor(agent_id))
        async with browser_context(owner) as ctx:
            thumbnail = await browser_thumbnail(ctx, uri)
        if thumbnail is None:
            raise HTTPException(404, "Thumbnail unavailable")
        return Response(thumbnail, media_type="image/webp", headers={"Cache-Control": "private, no-store"})


@routes.get("/runs/{identity}/variables/content", response_class=FileResponse)
@authorize(privileges=[Privileges.PROCESS_READ, Privileges.PROCESS_EDIT, Privileges.PROCESS_ADMIN])
async def native_variable_content(identity: UUID, name: str = Query(max_length=1024), preview: bool = True,
                                  agent_id: int | None = None) -> FileResponse:
    from .run_resources import run_variable_resource
    from app.file_share.facade import browser_context, browser_content
    with domain_errors():
        owner, uri = await run_variable_resource(identity, name, await _preview_actor(agent_id))
        async with browser_context(owner) as ctx:
            manager = browser_content(ctx, uri, preview=preview)
            source = await manager.__aenter__()
            try:
                return FileResponse(source.path, filename=source.name, media_type=source.media_type,
                    background=BackgroundTask(manager.__aexit__, None, None, None),
                    headers={"Cache-Control": "private, no-store", "X-Content-Type-Options": "nosniff",
                        **source_code_response_headers(source.name, source.media_type)})
            except BaseException:
                await manager.__aexit__(None, None, None)
                raise


@routes.get("/runs/{identity}/activities/{node_key}")
@authorize(privileges=[Privileges.PROCESS_READ, Privileges.PROCESS_EDIT, Privileges.PROCESS_ADMIN])
async def native_activity_occurrences(identity: UUID, node_key: str, body_path: list[str] | None = Query(None),
                                      page: int = Query(1, ge=1), page_size: int = Query(50, ge=1, le=500), agent_id: int | None = None) -> dict[str, Any]:
    with domain_errors():
        return await runs.activity_occurrences(identity, node_key, await _preview_actor(agent_id), body_path=body_path, page=page, page_size=page_size)


@routes.get("/runs/{identity}/children")
@authorize(privileges=[Privileges.PROCESS_READ, Privileges.PROCESS_EDIT, Privileges.PROCESS_ADMIN])
async def native_run_children(identity: UUID, page: int = Query(1, ge=1), page_size: int = Query(50, ge=1, le=500), agent_id: int | None = None) -> dict[str, Any]:
    with domain_errors():
        return await runs.children(identity, await _preview_actor(agent_id), page=page, page_size=page_size)


@routes.get("/runs/{identity}/metrics")
@authorize(privileges=[Privileges.PROCESS_READ, Privileges.PROCESS_EDIT, Privileges.PROCESS_ADMIN])
async def native_metrics(identity: UUID, agent_id: int | None = None) -> dict[str, Any]:
    with domain_errors():
        return await runs.run_metrics(identity, await _preview_actor(agent_id))


@routes.post("/runs/{identity}/control")
@authorize(privileges=[Privileges.PROCESS_LAUNCH, Privileges.PROCESS_ADMIN])
async def native_control(identity: UUID, data: DebuggerRequest) -> dict[str, Any]:
    with domain_errors():
        return await runs.control_run(identity, await current_management_scope(), data.action, data.nodes,
            command_key=data.command_key, expected_revision=data.expected_revision)


@routes.post("/runs/{identity}/events")
@authorize(privileges=[Privileges.PROCESS_LAUNCH, Privileges.PROCESS_ADMIN])
async def native_signal(identity: UUID, data: ProcessSignal) -> dict[str, Any]:
    with domain_errors():
        return await signal_run(identity, await current_management_scope(), data)


@routes.post("/runs/{identity}/cancel")
@authorize(privileges=[Privileges.PROCESS_LAUNCH, Privileges.PROCESS_ADMIN])
async def native_cancel(identity: UUID) -> dict[str, Any]:
    with domain_errors():
        await runs.require_run(identity, await current_management_scope(), control=True)
        run = await process_service.cancel_run(identity)
        return {"id": str(run.id), "status": run.status}


class RetryRunRequest(BaseModel):
    model_config = ConfigDict(extra="forbid")
    mode: Literal["restart", "continue"] = "restart"
    command_key: UUID | None = None
    revision: int | None = Field(default=None, ge=1)


@routes.post("/runs/{identity}/retry")
@authorize(privileges=[Privileges.PROCESS_LAUNCH, Privileges.PROCESS_ADMIN])
async def native_retry(identity: UUID, data: RetryRunRequest | None = None) -> dict[str, Any]:
    with domain_errors():
        scope = await current_management_scope()
        run = await runs.require_run(identity, scope, control=True)
        key = f"retry:{identity}:{data.mode}:{data.command_key}" if data is not None and data.command_key is not None else None
        checkpoint = None
        if data is not None and data.mode == "continue":
            from .retry_planning import retry_plan
            if key is not None:
                checkpoint = await process_service.admitted_retry_checkpoint(run, key)
            if checkpoint is None:
                _, checkpoint = await retry_plan(run, scope)
            if checkpoint is None or checkpoint.revision != data.revision:
                raise ValueError("This run no longer has a safe continuation on the reviewed revision")
        return (await process_service.launch_retry(run, agent_id=run.launcher_agent_id,
            workflow_id=str(run.launch_snapshot["workflow_id"]), requester_user_id=scope.user_id,
            checkpoint=checkpoint, idempotency_key=key)).model_dump(mode="json")

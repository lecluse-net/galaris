from types import SimpleNamespace
from dataclasses import replace
from html import escape
from unittest.mock import AsyncMock
from uuid import uuid4

import pytest

from app.agent import AgentRunContext
from app.conversation import ConversationTurn
from app.conversation import work_objective
from app.llm import LLMCallPurpose, StructuredOutputRetry, model_usages
from core.params import Params
from core.util import visible_text


@pytest.mark.asyncio
@pytest.mark.parametrize("invalid_html", [
    "<unsupported>Keep the request</unsupported>",
    "<p><strong>Keep the request</p>",
])
async def test_generated_work_html_is_corrected_before_admission(monkeypatch, invalid_html):
    from pydantic_ai.messages import ModelResponse, ToolCallPart
    from pydantic_ai.models.function import FunctionModel
    from app.llm import structured_service

    requests = 0
    valid_html = "<p>Preserve <strong>all requirements</strong> &amp; the source.</p>"

    def respond(messages, info):
        nonlocal requests
        requests += 1
        return ModelResponse(parts=[ToolCallPart(info.output_tools[0].name, {
            "label": "Synthetic report",
            "objective": invalid_html if requests == 1 else valid_html,
        })])

    monkeypatch.setattr(structured_service, "build_model_for_llm",
                        AsyncMock(return_value=FunctionModel(respond)))
    monkeypatch.setattr(structured_service, "estimate_cost_from_usage", lambda *_: 0.0)
    result = await structured_service.run_structured(
        llm=SimpleNamespace(), output_type=work_objective._GeneratedWorkFields,
        prompt="Prepare the report.", system_prompt="Return editorial HTML.",
        work_id=None, agent_id=None, temperature=0, request_limit=3,
        output_retries=2, count_tokens_before_request=False,
    )

    objective = work_objective.compose_work_objective(_turn(), result.output.objective)
    assert requests == 2
    assert visible_text(valid_html) in visible_text(objective)
    assert _turn().objective in visible_text(objective)


def _turn() -> ConversationTurn:
    return ConversationTurn(
        room_id=uuid4(),
        round_id=uuid4(),
        agent_id=7,
        language="fr",
        objective="@work vas-y, fais-le",
        messages=(
            {
                "external_message_id": "previous",
                "text": "Prépare le rapport et conserve le HTML.",
                "sender_external_id": "nicolas",
                "sender_display_name": "Nicolas",
                "attachments": [
                    {
                        "local_id": str(uuid4()),
                        "name": "chiffres.xlsx",
                        "uri": "matrix://room/chiffres.xlsx",
                    }
                ],
            },
            {
                "external_message_id": "current",
                "text": "@work vas-y, fais-le",
                "sender_external_id": "nicolas",
                "sender_display_name": "Nicolas",
            },
        ),
        messaging_context={
            "connection_id": 19,
            "platform": "matrix",
            "room_id": "room-1",
        },
        linked_work=(
            {
                "work_id": str(uuid4()),
                "revision": 2,
                "status": "SUCCESS",
                "label": "Rapport existant",
                "objective": "Produire le rapport HTML.",
                "working_set": [
                    {
                        "role": "output",
                        "resource_type": "document",
                        "reference": "document://report/current",
                        "revision": "3",
                    }
                ],
            },
        ),
        reasoning_effort_override="xhigh",
    )


@pytest.mark.parametrize("source, origin", [
    ("Garde exactement <script>exemple()</script> & les valeurs < 7.\nExporte en CSV.", "text"),
    ("Oui, fais-le avec ces restrictions.", "text"),
    ("[file: mesures.csv] matrix://room/mesures.csv", "text"),
    (None, "voice"),
])
def test_work_keeps_original_request_separate_from_incomplete_context(source, origin):
    turn = replace(_turn(), source_request=source, origin=origin)
    context = "<p>Utiliser le catalogue fictif ; conserver les filtres demandés auparavant.</p>"

    objective = work_objective.compose_work_objective(turn, context)

    expected_source = source if source is not None else turn.objective
    assert expected_source in visible_text(objective)
    assert visible_text(context) in visible_text(objective)
    assert "<script>" not in objective
    # Fallback callers, especially voice, must not quote their entire history as a new request.
    assert "Prépare le rapport et conserve le HTML." not in visible_text(objective)


@pytest.mark.asyncio
@pytest.mark.parametrize("source_contains_current_messages", [False, True])
async def test_work_fields_use_standard_model_and_complete_conversation_context(
    monkeypatch: pytest.MonkeyPatch,
    source_contains_current_messages: bool,
) -> None:
    turn = _turn()
    objective_hint = "vas-y, fais-le"
    if source_contains_current_messages:
        source = work_objective._render_messages(turn.messages)
        turn = replace(turn, objective=source, source_request=source)
        objective_hint = source
    agent = SimpleNamespace(
        id=7,
        code="alice",
        first_name="Alice",
        last_name="Agent",
        agent_driver="internal",
        title=SimpleNamespace(gender="F"),
        personality=None,
        job_description=None,
        job_title="Analyste",
    )
    llm = SimpleNamespace(id=42)
    get_agent = AsyncMock(return_value=agent)
    get_llm = AsyncMock(return_value=llm)
    get_prompt = AsyncMock(
        return_value=work_objective.built_in_work_objective_system_prompt()
    )
    build_context = AsyncMock(
        return_value=AgentRunContext(
            # A context provider may deliberately return no Messenger history when its
            # contact scope is unresolved. The frozen admitted turn must still survive.
            conversation_history=(),
            memory_context="Le rapport doit également être livré en PDF.",
            continuity_context="Ressource active: document://report/current",
        )
    )
    inference = SimpleNamespace(
        output=SimpleNamespace(
            label="Mise à jour du rapport",
            write_targets=[],
            objective=(
                "Mettre à jour document://report/current avec les chiffres de "
                "matrix://room/chiffres.xlsx, conserver le HTML et produire le PDF."
            ),
        ),
        cost=0.125,
    )
    run = AsyncMock(return_value=inference)
    monkeypatch.setattr(work_objective, "get_agent_record", get_agent)
    monkeypatch.setattr(work_objective.llm_service, "get_profile_llm", get_llm)
    monkeypatch.setattr(work_objective.params_service, "get_or_default", get_prompt)
    monkeypatch.setattr(work_objective, "build_agent_run_context", build_context)
    monkeypatch.setattr(work_objective, "run_structured", run)

    prepared = await work_objective.generate_work_fields(
        turn,
        label_hint="Rapport",
        objective_hint=objective_hint,
    )

    assert prepared.label == "Mise à jour du rapport"
    assert "matrix://room/chiffres.xlsx" in prepared.objective
    assert prepared.cost == 0.125
    get_llm.assert_awaited_once_with(model_usages.EXECUTOR, agent=agent)
    get_prompt.assert_awaited_once_with(Params.AI_WORK_OBJECTIVE_SYSTEM_PROMPT)
    request = build_context.await_args.args[0]
    assert request.contact_memory_item_id == turn.contact_memory_item_id
    assert request.fallback_history == turn.messages
    assert request.work_data["room_id"] == "room-1"
    assert request.work_data["sender.user_id"] == "nicolas"
    assert request.work_data["sender.nickname"] == "Nicolas"
    kwargs = run.await_args.kwargs
    assert kwargs["llm"] is llm
    assert kwargs["conversation_round_id"] == turn.round_id
    assert kwargs["purpose"] == LLMCallPurpose.CONVERSATION_WORK_OBJECTIVE
    assert kwargs["reasoning_effort_override"] == "xhigh"
    assert "@work vas-y, fais-le" in kwargs["prompt"]
    if source_contains_current_messages:
        assert kwargs["prompt"].count("@work vas-y, fais-le") == 1
        assert kwargs["prompt"].count("Prépare le rapport et conserve le HTML.") == 1
    assert "vas-y, fais-le" in kwargs["prompt"]
    assert "Prépare le rapport et conserve le HTML." in kwargs["prompt"]
    assert "Le rapport doit également être livré en PDF." in kwargs["prompt"]
    assert "document://report/current" in kwargs["prompt"]
    assert "matrix://room/chiffres.xlsx" in kwargs["prompt"]
    assert "Pass canonical resource URIs directly" in kwargs["prompt"]
    assert "Do not turn 'open/read this file' into a requirement" in kwargs["prompt"]
    system_prompt = " ".join(kwargs["system_prompt"].split())
    assert "automatically returns the terminal result" in system_prompt
    assert "not work to add to the objective" in system_prompt
    assert "only when the user explicitly requested it as the work itself" in system_prompt
    assert "Never infer such an action" in system_prompt


@pytest.mark.asyncio
@pytest.mark.parametrize("source_is_html", [False, True])
@pytest.mark.parametrize("reference", [
    "archive-test://<collection>/<asset-key>",
    "archive-test://sample/<asset-key>",
    "https://example.test/report?year=2030&not=archived",
    "https://example.test/report?year=2030&copy;=literal",
])
async def test_work_reference_html_encoding_does_not_exhaust_output_retries(
    monkeypatch, reference, source_is_html,
):
    from pydantic_ai.messages import ModelResponse, ToolCallPart
    from pydantic_ai.models.function import FunctionModel
    from pydantic_ai.usage import RequestUsage
    from app.llm import structured_service

    source = f"<code>{escape(reference)}</code>" if source_is_html else reference
    turn = replace(_turn(), objective=f"Use this reference or URI format: {source}")
    agent = SimpleNamespace(
        id=7, code="alice", first_name="Alice", last_name="Agent",
        agent_driver="internal", title=None, personality=None,
        job_description=None, job_title=None,
    )
    monkeypatch.setattr(work_objective, "get_agent_record", AsyncMock(return_value=agent))
    monkeypatch.setattr(work_objective.llm_service, "get_profile_llm",
                        AsyncMock(return_value=SimpleNamespace(id=42)))
    monkeypatch.setattr(work_objective.params_service, "get_or_default",
                        AsyncMock(return_value="Return valid editorial HTML."))
    monkeypatch.setattr(work_objective, "build_agent_run_context",
                        AsyncMock(return_value=AgentRunContext()))

    requests = 0
    valid_html = f"<p>Use <code>{escape(reference)}</code>.</p>"

    def respond(messages, info):
        nonlocal requests
        requests += 1
        # Exercise the real HTML retry, then preserve the template as literal text.
        objective = "<unsupported>Retry this HTML</unsupported>" if requests == 1 else valid_html
        return ModelResponse(parts=[ToolCallPart(info.output_tools[0].name, {
            "label": "Synthetic import", "objective": objective,
        })])

    model = FunctionModel(respond)
    monkeypatch.setattr(model, "count_tokens", AsyncMock(return_value=RequestUsage()))
    monkeypatch.setattr(structured_service, "build_model_for_llm",
                        AsyncMock(return_value=model))
    monkeypatch.setattr(structured_service, "estimate_cost_from_usage", lambda *_: 0.0)

    prepared = await work_objective.generate_work_fields(
        turn, label_hint="Synthetic import", objective_hint=turn.objective,
    )

    objective = work_objective.compose_work_objective(turn, prepared.objective)
    assert requests == 2
    assert reference in visible_text(objective)
    assert visible_text(valid_html) in visible_text(objective)


@pytest.mark.asyncio
@pytest.mark.parametrize("reference_origin", ["absent", "request", "history", "hint", "continuity"])
async def test_work_fields_reject_model_invented_resource_references(
    monkeypatch: pytest.MonkeyPatch,
    reference_origin: str,
) -> None:
    turn = _turn()
    probe = "https://example.test/robots.txt"
    inspected = "https://example.test/metadata-only"
    source = "https://example.test/research"
    produced = "https://example.test/published-report"
    attachment = f"document://{uuid4()}/attachments/{uuid4()}"
    linked = dict(turn.linked_work[0])
    # Terminal work is omitted from the live snapshot; exercise resource filtering
    # on a work item that can actually contribute its working set to this prompt.
    linked["status"] = "RUNNING"
    linked["working_set"] = [*linked["working_set"],
        {"role": "probe", "resource_type": "artifact", "reference": probe,
         "metadata": {"last_operation": "file_read"}},
        {"role": "inspection", "resource_type": "artifact", "reference": inspected,
         "metadata": {"last_operation": "file_info"}},
        {"role": "source", "resource_type": "artifact", "reference": source,
         "metadata": {"last_operation": "file_read"}},
        {"role": "published", "resource_type": "artifact", "reference": produced,
         "metadata": {"last_operation": "file_info", "produced": True}},
        {"role": "attachment", "resource_type": "artifact", "reference": attachment,
         "metadata": {"last_operation": "file_info"}},
    ]
    turn = replace(turn, linked_work=(linked,), objective=(
        f"Analyse aussi {probe}" if reference_origin == "request" else turn.objective
    ))
    agent = SimpleNamespace(
        id=7,
        code="alice",
        first_name="Alice",
        last_name="Agent",
        agent_driver="internal",
        title=None,
        personality=None,
        job_description=None,
        job_title=None,
    )
    monkeypatch.setattr(work_objective, "get_agent_record", AsyncMock(return_value=agent))
    monkeypatch.setattr(
        work_objective.llm_service,
        "get_profile_llm",
        AsyncMock(return_value=SimpleNamespace(id=42)),
    )
    monkeypatch.setattr(
        work_objective.params_service,
        "get_or_default",
        AsyncMock(return_value="Custom Work objective prompt"),
    )
    monkeypatch.setattr(
        work_objective,
        "build_agent_run_context",
        AsyncMock(return_value=AgentRunContext(
            conversation_history=(
                (*turn.messages, {"text": f"Diagnostic précédent : {probe}", "sender_is_ai": True})
                if reference_origin == "history" else turn.messages
            ),
            continuity_context=f"Diagnostic précédent : {probe}" if reference_origin == "continuity" else "",
        )),
    )

    async def inspect_validator(**kwargs: object) -> SimpleNamespace:
        validator = kwargs["output_validator"]
        assert callable(validator)
        output = work_objective._GeneratedWorkFields(  # pyright: ignore[reportPrivateUsage]
            label="Rapport",
            objective="Modifier document://invented/resource.",
        )
        with pytest.raises(StructuredOutputRetry):
            validator(output)
        for objective in (
            '<p><a href="https://invented.test/report?a=1&amp;b=2">Report</a></p>',
            '<p><code>archive-test://invented/real-asset</code></p>',
        ):
            with pytest.raises(StructuredOutputRetry):
                validator(work_objective._GeneratedWorkFields(label="Invented", objective=objective))
        assert source in kwargs["prompt"]
        assert produced in kwargs["prompt"]
        assert attachment in kwargs["prompt"]
        assert inspected not in kwargs["prompt"]
        assert "document://report/current" in kwargs["prompt"]
        probe_output = work_objective._GeneratedWorkFields(label="Probe", objective=f"Read {probe}")
        if reference_origin != "absent":
            # Reference validation proves provenance, not relevance. Free-text
            # history/hints remain available; do not silently redact their content.
            assert probe in kwargs["prompt"]
            assert validator(probe_output) == probe_output
        else:
            assert probe not in kwargs["prompt"]
            with pytest.raises(StructuredOutputRetry):
                validator(probe_output)
        # Filtering the preparation projection must leave the audit ledger intact.
        assert len(turn.linked_work[0]["working_set"]) == 6
        return SimpleNamespace(
            output=work_objective._GeneratedWorkFields(  # pyright: ignore[reportPrivateUsage]
                label="Rapport",
                objective="Utiliser matrix://room/chiffres.xlsx.",
            ),
            cost=0.0,
        )

    monkeypatch.setattr(work_objective, "run_structured", inspect_validator)

    await work_objective.generate_work_fields(
        turn,
        label_hint="Rapport",
        objective_hint=f"Vérifier {probe}" if reference_origin == "hint" else "vas-y",
    )


@pytest.mark.asyncio
async def test_empty_work_objective_prompt_uses_repository_default(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    get_prompt = AsyncMock(return_value=" \n ")
    monkeypatch.setattr(work_objective.params_service, "get_or_default", get_prompt)

    resolved = await work_objective.work_objective_system_prompt()

    assert resolved == work_objective.built_in_work_objective_system_prompt()
    get_prompt.assert_awaited_once_with(Params.AI_WORK_OBJECTIVE_SYSTEM_PROMPT)


@pytest.mark.asyncio
@pytest.mark.parametrize("evidence", ["history", "escaped_history", "current_execution"])
@pytest.mark.parametrize("defect", [None, "context_paraphrase", "target", "request_quote", "context_quote", "objective", "hint_only"])
async def test_continued_work_binds_only_selected_contextual_write_targets(monkeypatch, defect, evidence):
    """Continuing a batch can update its existing ledger without granting all context."""
    from app.agent import admitted_scope, preflight, EffectDescriptorV1

    ledger = f"document://{uuid4()}"
    if evidence == "escaped_history":
        ledger = "synthetic://tracking?first=one&second=two"
    unrelated = f"document://{uuid4()}"
    request = "Continue the next batch with the same tracking document."
    turn = replace(_turn(), objective=request, source_request=request)
    context_quote = f"Batch tracking document: {ledger}"
    if evidence == "escaped_history":
        context_quote = escape(context_quote)
    if evidence == "current_execution":
        context_quote = ledger
        if defect != "hint_only":
            turn = replace(turn, produced_document_references=lambda: (ledger,))
    agent = SimpleNamespace(id=7, code="synthetic", first_name="Synthetic", last_name="Agent",
                            agent_driver="internal", title=None, personality=None,
                            job_description=None, job_title=None)
    monkeypatch.setattr(work_objective, "get_agent_record", AsyncMock(return_value=agent))
    monkeypatch.setattr(work_objective.llm_service, "get_profile_llm",
                        AsyncMock(return_value=SimpleNamespace(id=42)))
    monkeypatch.setattr(work_objective.params_service, "get_or_default", AsyncMock(return_value="Prepare the work item."))
    monkeypatch.setattr(work_objective, "build_agent_run_context", AsyncMock(return_value=AgentRunContext(
        continuity_context="" if defect == "hint_only" else (
            f"Unrelated resource: {unrelated}" if evidence == "current_execution"
            else f"{context_quote}\nUnrelated resource: {unrelated}"),
    )))

    async def prepare(**kwargs):
        binding = {"target": ledger, "request_quote": request, "context_quote": context_quote}
        if defect in {"target", "request_quote", "context_quote"}:
            binding[defect] = "synthetic://invented"
        elif defect == "context_paraphrase":
            binding["context_quote"] = f"The earlier batch used {ledger} as its tracking document."
        output = work_objective._GeneratedWorkFields.model_validate({
            "label": "Next batch", "objective": "<p>Prepare the batch.</p>" if defect == "objective"
                else f"<p>Update {ledger}; leave {unrelated} untouched.</p>",
            "write_targets": [binding],
        })
        return SimpleNamespace(output=kwargs["output_validator"](output), cost=0.0)

    monkeypatch.setattr(work_objective, "run_structured", prepare)
    if defect not in {None, "context_paraphrase"}:
        with pytest.raises(StructuredOutputRetry):
            await work_objective.generate_work_fields(turn, label_hint="Batch", objective_hint=context_quote)
        return
    prepared = await work_objective.generate_work_fields(turn, label_hint="Batch", objective_hint=request)
    assert prepared.write_targets[0].context_quote == (ledger if defect == "context_paraphrase" else context_quote)
    scope = admitted_scope(uuid4(), request, resolved_write_targets=tuple(item.target for item in prepared.write_targets))
    write = EffectDescriptorV1(capability="file.write", kind="mutate", target_arguments=("uri",))
    assert preflight(scope, write, "file_edit", {"uri": ledger}).decision == "allow"
    assert preflight(scope, write, "file_edit", {"uri": unrelated}).decision == "clarify"

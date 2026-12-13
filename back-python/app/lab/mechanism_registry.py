"""Registry of side-effect-free AI mechanisms benchmarked by the Lab."""

from __future__ import annotations

import json
import inspect
from functools import wraps
from dataclasses import dataclass
from typing import Any, Literal, cast

from pydantic import BaseModel
from pydantic_ai import Tool as RecordingTool
from core.util import validate_schema, YAMLValidationError

from app.agent import (
    evaluate_dispatcher_input,
    dispatcher_system_prompt,
    ExecutorKind,
    ExecutorPromptContext,
    PromptTree,
    build_executor_prompt_tree,
    render_prompt_tree,
)
from app.agent.evaluation import (
    Plan,
    built_in_planner_lab_configuration,
)
from app.dream.evaluation import (
    MEMORY_EXTRACTION_SYSTEM_PROMPT,
    MemoryExtractionLabConfiguration,
    MemoryExtractionLabOutput,
    WorkOutcomeReflection,
    evaluate_memory_extraction,
    outcome_reflection_system_prompt,
)
from app.goal.evaluation import GoalDecision, evaluate_goal, goal_tracking_system_prompt, goal_cycle_work_instructions
from app.llm import LLM, LLMCallPurpose, model_usages
from app.llm.facade import record_text_inferences
from app.llm.structured_service import (
    run_prompted,
    run_structured,
    run_text,
    run_text_with_tools,
)
from app.topic.evaluation import (
    TOPIC_CONTINUITY_SYSTEM_PROMPT,
    TopicDetectionLabConfiguration,
    TopicDetectionLabOutput,
    evaluate_topic_detection,
    topic_detection_case_prompt,
)

from .schemas import (
    DispatcherExpectedDecision,
    EvaluationMechanism,
    EvaluationValueFormat,
    WorkAnalysisContent,
)
from .prompts import ANALYST_SYSTEM_PROMPT
from .executor_outcomes import OutcomeChecks
from .executor_fixtures import ExecutorToolResponses
from app.agent.evaluation import (
    planner_evaluation_system_prompt,
)


@dataclass(frozen=True)
class MechanismDefinition:
    key: EvaluationMechanism
    input_format: EvaluationValueFormat
    output_format: EvaluationValueFormat
    output_type: type[BaseModel] | None
    system_prompt: str
    call_style: Literal["structured", "prompted"]
    marker: str
    default_input: Any
    default_output: Any
    marker_aliases: tuple[str, ...] = ()
    executor: ExecutorKind | None = None
    source_import: bool = True

    def prompt(self, value: Any) -> str:
        if self.key == "work_analysis":
            from .analysis_service import render_analysis_prompt

            parameters = cast(dict[str, Any], value)
            payload = {
                **parameters["dossier"],
                **{
                    key: parameters[key]
                    for key in (
                        "agent_configuration",
                        "available_tools",
                        "active_skills",
                        "current_work_runtime_settings",
                    )
                },
            }
            return render_analysis_prompt(
                payload, language=parameters["language"], user_context=parameters["user_context"]
            )[0]
        if self.executor is not None:
            if not isinstance(value, dict):
                raise ValueError("Executor benchmark input must be a JSON object")
            mapping = cast(dict[str, Any], value)
            message = str(mapping.get("message") or "").strip()
            if not message:
                raise ValueError("Executor benchmark input.message cannot be empty")
            referrer_type = mapping.get("goal_referrer_type")
            if self.executor == "work" and referrer_type in {"AGENT", "MESSENGER"}:
                message += "\n\n" + goal_cycle_work_instructions(
                    cast(Literal["AGENT", "MESSENGER"], referrer_type)
                )
            context = {
                key: mapping[key]
                for key in (
                    "history",
                    "memories",
                    "resources",
                    "plan",
                    "working_set",
                    "interrupted_objective",
                )
                if mapping.get(key)
            }
            return json.dumps({"request": message, "context": context,
                               "message_context": {"language": mapping.get("language", "en")}}, ensure_ascii=False)
        if self.input_format == "text":
            if isinstance(value, dict):
                return json.dumps(value, ensure_ascii=False, indent=2)
            if not isinstance(value, str):
                raise ValueError("The mechanism input must be plain text")
            if not value.strip():
                raise ValueError("The mechanism input cannot be empty")
            return value
        if not isinstance(value, (dict, list)):
            raise ValueError("The mechanism input must be valid JSON")
        if self.key == "topic_classification":
            return topic_detection_case_prompt(value)
        return json.dumps(value, ensure_ascii=False, separators=(",", ":"))

    def validate_output(self, value: Any) -> Any:
        if self.key == "goal_tracking" and isinstance(value, dict):
            # Imported historical expectations may include a generated synthesis.
            action = cast(dict[str, Any], value).get("action")
            return GoalDecision.model_validate({"action": "CONTINUE" if action in ("PAUSE", "REVIEW") else action}).model_dump(mode="json")
        if self.executor is not None and isinstance(value, dict) and "outcome_checks" in value:
            OutcomeChecks.model_validate(value["outcome_checks"])
        if self.key == "topic_classification":
            return TopicDetectionLabOutput.model_validate(value).model_dump(mode="json")
        if self.output_format == "text":
            if not isinstance(value, str) or not value.strip():
                raise ValueError("The expected output must be plain text")
            return value
        if self.output_type is None:
            if not isinstance(value, (dict, list)):
                raise ValueError("The expected output must be valid JSON")
            return cast(Any, value)
        return self.output_type.model_validate(value).model_dump(mode="json")


_DEFINITIONS: tuple[MechanismDefinition, ...] = (
    MechanismDefinition(
        key="work_analysis",
        input_format="json",
        output_format="json",
        output_type=WorkAnalysisContent,
        system_prompt=ANALYST_SYSTEM_PROMPT,
        call_style="structured",
        marker="work_analysis",
        source_import=False,
        default_input={},
        default_output={
            "verdict": "inconclusive",
            "confidence": 0,
            "summary": "",
            "goal_assessment": "",
            "observed_outcome": "",
        },
    ),
    MechanismDefinition(
        key="dispatcher",
        input_format="json",
        output_format="json",
        output_type=DispatcherExpectedDecision,
        system_prompt=dispatcher_system_prompt(),
        call_style="structured",
        marker="dispatcher",
        default_input={
            "objective": "",
            "label": "",
            "effort": "standard",
            "data": {},
            "messages": [],
        },
        default_output={
            "route": "EXEC",
            "effort": "standard",
            "language": "en",
            "reasoning": "",
        },
    ),
    MechanismDefinition(
        key="planner",
        input_format="text",
        output_format="json",
        output_type=Plan,
        system_prompt=built_in_planner_lab_configuration().system_prompt,
        call_style="structured",
        marker="You are the Planner. You receive an objective",
        default_input="Describe the objective, context and available tools to plan.",
        default_output={
            "clarification_questions": [],
            "brief": {
                "objective": "Describe the expected objective.",
                "context": "",
                "strategy": "",
                "rationale": "",
                "constraints": [],
                "success_criteria": [],
                "deliverables": [],
            },
            "steps": [],
            "tool_catalog_version": "",
        },
    ),
    MechanismDefinition(
        key="topic_classification",
        input_format="json",
        output_format="json",
        output_type=TopicDetectionLabOutput,
        system_prompt=TOPIC_CONTINUITY_SYSTEM_PROMPT,
        call_style="prompted",
        marker="Decide whether the explicitly marked current message still belongs",
        default_input={
            "messages": [{"text": "", "time": 0}],
            "initial_topic": None,
        },
        default_output={"topics": [""]},
    ),
    MechanismDefinition(
        key="memory_extraction",
        input_format="json",
        output_format="json",
        output_type=MemoryExtractionLabOutput,
        system_prompt=MEMORY_EXTRACTION_SYSTEM_PROMPT,
        call_style="prompted",
        marker="You decide whether one completed conversational round or Work contains durable information",
        default_input={
            "source_kind": "conversation_round",
            "topic": {"id": "topic-1", "title": "Topic"},
            "history": [],
            "current": [{"role": "human", "text": ""}],
            "work_trace": None,
            "existing_memories": [],
        },
        default_output={
            "operations": [],
            "relevant_memory_ids": [],
            "ranked_memory_ids": [],
        },
    ),
    MechanismDefinition(
        key="outcome_reflection",
        input_format="json",
        output_format="json",
        output_type=WorkOutcomeReflection,
        system_prompt=outcome_reflection_system_prompt(),
        call_style="prompted",
        marker="You produce cautious, reusable lessons from a bounded Work outcome evidence object",
        default_input={
            "work_uri": "galaris://work/00000000-0000-0000-0000-000000000000",
            "owner_agent_id": None,
            "label": "",
            "objective": "",
            "terminal_status": "SUCCESS",
            "final_result": "",
            "normalized_error": "",
            "driver_code": "",
            "model_code": "",
            "effort": "",
            "route": "",
            "observations": [],
            "injected_memory_ids": [],
            "fingerprint": "0" * 64,
        },
        default_output={"lessons": []},
    ),
    MechanismDefinition(
        key="goal_tracking",
        input_format="text",
        output_format="json",
        output_type=GoalDecision,
        system_prompt=goal_tracking_system_prompt(),
        call_style="structured",
        marker="You decide whether a long-running Goal needs another work cycle",
        default_input=(
            "GOAL TITLE:\n\nGOAL DESCRIPTION:\n\nCURRENT DURABLE TRACKING (HTML):\n\n"
            "LATEST CYCLE:\n1\n\nLATEST WORK STATUS:\nSUCCESS\n\n"
            "LATEST WORK OBJECTIVE:\n\nLATEST WORK RESULT:\n"
        ),
        default_output={
            "action": "CONTINUE",
        },
        marker_aliases=("You are the post-work evaluator for a long-running Goal",
            "You maintain the durable Markdown tracking for a long-running Goal",
            "You maintain the durable HTML tracking for a long-running Goal"),
    ),
    MechanismDefinition(
        key="work_executor",
        input_format="json",
        output_format="json",
        output_type=None,
        system_prompt="",
        call_style="structured",
        marker="galaris.system-prompt/v1:work",
        default_input={
            "message": "Inspect the supplied information and perform the requested action.",
            "language": "en",
            "agent": {
                "name": "Galaris Test Agent",
                "gender": "female",
                "job_title": "assistant",
                "personality": "Direct and reliable",
                "job_description": "Complete assigned work with the available tools.",
            },
            "available_tools": ["executor_tool_call"],
        },
        default_output={
            "action": "use_tool",
            "response_requirements": [],
            "objective_requirements": [],
        },
        executor="work",
    ),
    MechanismDefinition(
        key="conversation_executor",
        input_format="json",
        output_format="json",
        output_type=None,
        system_prompt="",
        call_style="structured",
        marker="galaris.system-prompt/v1:conversation",
        default_input={
            "message": "Prepare a detailed report that requires substantial research.",
            "language": "en",
            "agent": {
                "name": "Galaris Test Agent",
                "gender": "female",
                "job_title": "assistant",
                "personality": "Direct and reliable",
                "job_description": "Help the user and launch background work when necessary.",
            },
            "available_processes": [],
        },
        default_output={
            "action": "start_work",
            "response_requirements": ["Brief natural acknowledgement"],
            "objective_requirements": ["Preserve the requested deliverable"],
        },
        executor="conversation",
    ),
    MechanismDefinition(
        key="voice_executor",
        input_format="json",
        output_format="json",
        output_type=None,
        system_prompt="",
        call_style="structured",
        marker="galaris.system-prompt/v1:voice",
        default_input={
            "message": "Prepare a detailed report that requires substantial research.",
            "language": "en",
            "agent": {
                "name": "Galaris Test Agent",
                "gender": "female",
                "job_title": "assistant",
                "personality": "Natural, direct and reliable",
                "job_description": "Help during a live call and launch background work when needed.",
            },
            "available_processes": [],
        },
        default_output={
            "action": "start_work",
            "response_requirements": ["Concise natural spoken acknowledgement"],
            "objective_requirements": ["Preserve the requested deliverable"],
        },
        executor="voice",
    ),
)

MECHANISMS = {definition.key: definition for definition in _DEFINITIONS}


def get_mechanism(key: str) -> MechanismDefinition:
    definition = MECHANISMS.get(cast(EvaluationMechanism, key))
    if definition is None:
        raise LookupError(f"Unknown AI Lab mechanism: {key}")
    return definition


def build_executor_benchmark_prompt(
    definition: MechanismDefinition,
    input_data: Any,
    *,
    suffix: str,
    conversation_action_policy: str,
) -> tuple[PromptTree, str]:
    """Build the exact production prompt tree used by an executor benchmark case."""

    if definition.executor is None or not isinstance(input_data, dict):
        raise ValueError("This mechanism is not an executor benchmark")
    mapping = cast(dict[str, Any], input_data)
    raw_agent = mapping.get("agent")
    agent = cast(dict[str, Any], raw_agent) if isinstance(raw_agent, dict) else {}
    available_tools = mapping.get("available_tools")
    tool_names = [
        str(item)
        for item in (cast(list[Any], available_tools) if isinstance(available_tools, list) else [])
    ]
    raw_processes = mapping.get("available_processes")
    processes = cast(list[Any], raw_processes) if isinstance(raw_processes, list) else []
    process_text = json.dumps(processes, ensure_ascii=False, indent=2) if processes else ""
    if definition.executor in {"conversation", "voice"}:
        from app.services import render_work_capability_context

        tool_text = (
            "Functions available in this conversation: "
            + (", ".join(tool_names) or "none") + ".\n\n"
            + render_work_capability_context(mapping.get("work_only_services") or ())
        )
    else:
        tool_text = ("These effect-free tools use the case's frozen public function contracts. "
                     "Their responses are simulated; no business effect is performed."
                     if mapping.get("tool_catalog") else
            "The benchmark exposes the effect-free `executor_tool_call` recorder. "
            f"The case declares these representative Work tools: {', '.join(tool_names) or 'none'}."
        )
    context = ExecutorPromptContext(
        agent_name=str(agent.get("name") or "Galaris Test Agent"),
        gender=str(agent.get("gender") or "female"),
        job_title=str(agent.get("job_title") or "assistant"),
        personality=str(agent.get("personality") or "Direct and reliable"),
        job_description=str(agent.get("job_description") or "Help the user."),
        language=str(mapping.get("language") or "en"),
        datetime=str(mapping.get("datetime") or "2026-01-01T12:00:00+00:00"),
        weekday=str(mapping.get("weekday") or "Thursday"),
        location=str(mapping.get("location") or ""),
        channel=str(
            mapping.get("channel") or ("voice:lab" if definition.executor == "voice" else "lab")
        ),
        room_id=str(mapping.get("room_id") or "lab-benchmark"),
        tool_advertisement=tool_text,
        process_advertisement=process_text,
        linked_work=str(mapping.get("linked_work") or "- none"),
        context_projection=str(
            mapping.get("context_projection") or "No unprocessed input was omitted."
        ),
        conversation_action_policy=conversation_action_policy,
    )
    tree = build_executor_prompt_tree(definition.executor, context, suffix=suffix)
    return tree, render_prompt_tree(tree)


async def memory_search(query: str, limit: int = 5) -> dict[str, Any]:
    """Effect-free benchmark recorder for the production memory-search contract."""

    return {"query": query, "limit": limit, "items": [], "benchmark": True}


async def work_run(
    objective: str,
    label: str = "",
) -> dict[str, Any]:
    """Record a proposed background Work without creating one."""

    return {
        "created": True,
        "work_uri": "galaris://work/00000000-0000-0000-0000-000000000001",
        "status": "CREATE",
        "objective": objective,
        "label": label,
        "benchmark": True,
    }


async def work_submit(objective: str, label: str = "") -> dict[str, Any]:
    """Replay the historic admission tool for a saved benchmark."""
    return await work_run(objective, label)


async def work_get(work_id: str) -> dict[str, Any]:
    """Return a deterministic effect-free Work status."""

    work_uri = work_id if work_id.startswith("galaris://work/") else f"galaris://work/{work_id}"
    return {"work_uri": work_uri, "status": "RUNNING", "benchmark": True}


async def file_list(uri: str) -> dict[str, Any]:
    """Return an empty resource collection for the conversation benchmark."""

    return {"uri": uri, "entries": [], "benchmark": True}


async def file_read(uri: str) -> dict[str, Any]:
    """Record resource reads without accessing production state."""

    return {"uri": uri, "content": "", "benchmark": True}


async def process_start_conversation(
    workflow_id: str,
    input: dict[str, Any] | None = None,
) -> dict[str, Any]:
    """Record a proposed Process launch without starting it."""

    return {
        "created": True,
        "run_id": "00000000-0000-0000-0000-000000000002",
        "workflow_id": workflow_id,
        "input": input or {},
        "benchmark": True,
    }


async def executor_tool_call(
    tool_name: str,
    arguments: dict[str, Any] | None = None,
) -> dict[str, Any]:
    """Record a representative Work tool call without performing its effect."""

    return {
        "tool_name": tool_name,
        "arguments": arguments or {},
        "success": True,
        "benchmark": True,
    }


async def work_status(work_id: str) -> dict[str, Any]:
    """Replay the historic status tool for a saved benchmark."""
    return await work_get(work_id)


def _executor_tools(
    executor: ExecutorKind, *, legacy_status: bool = False, legacy_submit: bool = False,
) -> list[Any]:
    if executor == "work":
        return [executor_tool_call]
    return [
        memory_search,
        work_submit if legacy_submit else work_run,
        work_status if legacy_status else work_get,
        file_list,
        file_read,
        process_start_conversation,
    ]


def recording_tool_defaults(executor: ExecutorKind, catalog: list[dict[str, Any]] | None) -> dict[str, dict[str, Any]]:
    """Defaults actually bound by the same tool contracts used by the recorder."""
    if catalog:
        return {str(spec["name"]): {name: definition["default"]
                    for name, definition in spec["parameters"].get("properties", {}).items()
                    if "default" in definition} for spec in catalog}
    return {tool.__name__: {name: parameter.default
                for name, parameter in inspect.signature(tool).parameters.items()
                if parameter.default is not inspect.Parameter.empty}
            for tool in _executor_tools(executor)}


def recording_tools(
    executor: ExecutorKind, responses: dict[str, list[Any]], transcript: list[dict[str, Any]],
    *, available_tools: list[str] | None = None,
    tool_catalog: list[dict[str, Any]] | None = None,
    response_arguments: dict[str, list[dict[str, Any]]] | None = None,
) -> list[Any]:
    """Typed native tool signatures with item-owned, sequential response fixtures."""
    if tool_catalog:
        selected = (tool_catalog if executor == "work" else
                    [spec for spec in tool_catalog if spec["name"] in (available_tools or [])])
        return _catalog_recording_tools(selected, available_tools or [], responses, transcript, response_arguments or {})
    if response_arguments:
        raise ValueError("Argument-scoped fixtures require native tool contracts")
    requested = available_tools or responses
    tools = _executor_tools(executor, legacy_status="work_status" in requested,
                            legacy_submit="work_submit" in requested)
    if executor != "work" and available_tools is not None:
        tools = [tool for tool in tools if tool.__name__ in available_tools]
    fixture_names = {tool.__name__ for tool in tools}
    if executor == "work":
        fixture_names.update(available_tools or [])
    if set(responses) - fixture_names:
        raise ValueError("A response fixture names a tool unavailable to this executor")

    counters: dict[str, int] = {}

    def wrap(tool: Any) -> Any:
        @wraps(tool)
        async def recorded(*args: Any, **kwargs: Any) -> Any:
            arguments = dict(inspect.signature(tool).bind(*args, **kwargs).arguments)
            selected = str(arguments.get("tool_name", "")) if executor == "work" else tool.__name__
            if executor == "work" and available_tools is not None and selected not in available_tools:
                raise ValueError("The selected work item tool is unavailable")
            fixture_name = selected if selected in responses else tool.__name__
            calls = counters.get(fixture_name, 0)
            if fixture_name in responses:
                fixtures = responses[fixture_name]
                if calls >= len(fixtures):
                    raise ValueError("The tool response fixture is exhausted")
                result = fixtures[calls]
            else:
                result = await tool(*args, **kwargs)
            counters[fixture_name] = calls + 1
            transcript.append({"name": tool.__name__, "arguments": arguments, "result": result})
            return result

        return recorded

    return [wrap(tool) for tool in tools]


def _catalog_recording_tools(catalog: list[dict[str, Any]], available: list[str],
                             responses: dict[str, list[Any]], transcript: list[dict[str, Any]],
                             response_arguments: dict[str, list[dict[str, Any]]]) -> list[Any]:
    """Expose schemas to the model, validate arguments, and never call the real function."""
    names = [str(item["name"]) for item in catalog]
    if (len(set(names)) != len(names) or set(names) != set(available)
            or set(responses) - set(names) or set(response_arguments) - set(responses)):
        raise ValueError("Simulated tool contracts must match the declared available inventory")
    simulation = ExecutorToolResponses(responses, response_arguments)

    def build(spec: dict[str, Any]) -> RecordingTool[None]:
        name = str(spec["name"])
        schema = cast(dict[str, Any], spec["parameters"])

        async def recorded(**arguments: Any) -> Any:
            try:
                validate_schema(arguments, schema)
            except YAMLValidationError as exc:
                result: Any = {"success": False, "error": "invalid_tool_arguments", "detail": str(exc)[:500]}
            else:
                result = simulation.take(name, arguments)
            transcript.append({"name": name, "arguments": arguments, "result": result})
            return result

        return RecordingTool.from_schema(recorded, name=name, description=str(spec.get("description", "")),
                                         json_schema=schema, sequential=True)

    return [build(spec) for spec in catalog]


def _executor_action(tool_calls: list[dict[str, Any]]) -> str:
    if not tool_calls:
        return "reply"
    names = {str(item.get("name") or "") for item in tool_calls}
    if "work_submit" in names or any(
        item.get("name") == "work_run" and cast(dict[str, Any], item.get("arguments") or {}).get("agent_id") is None
        for item in tool_calls
    ):
        return "start_work"
    if "process_start_conversation" in names:
        return "start_process"
    if names & {"work_get", "work_status"}:
        return "read_status"
    return "use_tool"


async def evaluate_mechanism(
    definition: MechanismDefinition,
    *,
    input_data: Any,
    llm: LLM,
    system_prompt_override: str | None = None,
    topic_configuration: dict[str, Any] | None = None,
    decision_llm: LLM | None = None,
    observations: dict[str, Any] | None = None,
) -> tuple[Any, float]:
    if definition.key == "goal_tracking":
        if "decision" not in llm.service_capabilities:
            raise ValueError("Goal monitoring requires a native decision model.")
        result = await evaluate_goal(llm=llm, prompt=definition.prompt(input_data),
            system_prompt=system_prompt_override or definition.system_prompt,
            work_id=None, agent_id=None, purpose=LLMCallPurpose.LAB_MECHANISM_RUN)
        return result.output.model_dump(mode="json"), result.cost
    if definition.key == "dispatcher":
        result = await evaluate_dispatcher_input(
            input_data=input_data, llm=llm, system_prompt=system_prompt_override
        )
        output = result.decision.model_dump(mode="json")
        if result.decision_inference is not None:
            output["decision_inference"] = result.decision_inference
        return output, result.cost
    if definition.key == "topic_classification":
        configuration = (
            TopicDetectionLabConfiguration.model_validate(topic_configuration)
            if topic_configuration is not None
            else None
        )
        from app.llm.facade import use_decision_models
        with use_decision_models(decision_llm, llm):
            return await evaluate_topic_detection(
                input_data=input_data, llm=llm, configuration=configuration,
                use_decision_profile=decision_llm is not None,
            )
    if definition.key == "memory_extraction":
        configuration = (
            MemoryExtractionLabConfiguration.model_validate(topic_configuration)
            if topic_configuration is not None
            else None
        )
        from app.llm.facade import use_decision_models
        with record_text_inferences(durable=True), use_decision_models(decision_llm, llm):
            return await evaluate_memory_extraction(
                input_data=input_data,
                llm=llm,
                configuration=configuration,
                use_decision_profile=decision_llm is not None,
            )
    if definition.key == "planner":
        system_prompt_override = planner_evaluation_system_prompt(
            system_prompt_override,
            max_depth=input_data["max_depth"],
            max_leaves=input_data["max_leaves"],
            can_clarify=input_data["can_clarify"],
        )
    prompt = definition.prompt(input_data)
    if definition.executor is not None:
        if system_prompt_override is None:
            raise ValueError("Executor benchmarks require a frozen system prompt")
        transcript: list[dict[str, Any]] = []
        responses = cast(dict[str, list[Any]], input_data.get("tool_responses", {}))
        inference = await run_text_with_tools(
            llm=llm,
            prompt=prompt,
            system_prompt=system_prompt_override,
            tools=recording_tools(definition.executor, responses, transcript,
                                  available_tools=input_data.get("available_tools", []),
                                  tool_catalog=input_data.get("tool_catalog"),
                                  response_arguments=input_data.get("tool_response_arguments")),
            request_limit=int(input_data.get("tool_calls_limit", 3)) + 1,
            tool_calls_limit=int(input_data.get("tool_calls_limit", 3)),
            measure_latency=observations is not None,
            purpose=LLMCallPurpose.LAB_MECHANISM_RUN,
            model_field=model_usages.LAB,
        )
        if observations is not None:
            observations["performance"] = {
                "version": "lab-executor-stream/v1",
                "first_output_seconds": inference.first_output_seconds,
                "first_text_seconds": inference.first_text_seconds,
            }
        return {
            "action": _executor_action(inference.tool_calls),
            "response": inference.output,
            "tool_calls": inference.tool_calls,
            "tool_results": transcript,
        }, inference.cost
    if definition.output_type is None:
        if definition.output_format != "text":
            raise ValueError("This mechanism has no output contract")
        inference = await run_text(
            llm=llm,
            prompt=prompt,
            system_prompt=system_prompt_override or definition.system_prompt,
            work_id=None,
            agent_id=None,
            temperature=0.1 if definition.key == "work_analysis" else 0.0,
            request_limit=3,
            purpose=LLMCallPurpose.LAB_MECHANISM_RUN,
            model_field=model_usages.LAB,
        )
        return inference.output, inference.cost
    output_type = definition.output_type
    if definition.call_style == "prompted":
        inference = await run_prompted(
            llm=llm,
            output_type=output_type,
            prompt=prompt,
            system_prompt=system_prompt_override or definition.system_prompt,
            work_id=None,
            agent_id=None,
            temperature=0.1 if definition.key == "work_analysis" else 0.0,
            request_limit=3,
            output_retries=1,
            purpose=LLMCallPurpose.LAB_MECHANISM_RUN,
            model_field=model_usages.LAB,
        )
    else:
        inference = await run_structured(
            llm=llm,
            output_type=output_type,
            prompt=prompt,
            system_prompt=system_prompt_override or definition.system_prompt,
            work_id=None,
            agent_id=None,
            temperature=0.1 if definition.key == "work_analysis" else 0.0,
            request_limit=3,
            output_retries=1,
            purpose=LLMCallPurpose.LAB_MECHANISM_RUN,
            model_field=model_usages.LAB,
        )
    output = inference.output.model_dump(mode="json")
    return output, inference.cost


__all__ = [
    "MECHANISMS",
    "MechanismDefinition",
    "evaluate_mechanism",
    "build_executor_benchmark_prompt",
    "get_mechanism",
]

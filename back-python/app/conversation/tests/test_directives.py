from app.conversation.directives import (
    available_chat_directives,
    parse_direct_work_directive,
)


def test_work_directives_combine_in_any_order() -> None:
    directive = parse_direct_work_directive(
        "  Construis @high la scène @work 3D @approve @plan  "
    )

    assert directive is not None
    assert directive.objective == "Construis la scène 3D"
    assert directive.forced_route == "PLAN"
    assert directive.forced_effort == "high"
    assert directive.auto_approve is True
    assert directive.error is None


def test_unknown_tag_is_plain_objective_text() -> None:
    directive = parse_direct_work_directive("@work @unknown Vas-y, fais-le")

    assert directive is not None
    assert directive.objective == "@unknown Vas-y, fais-le"
    assert directive.forced_route is None
    assert directive.forced_effort is None


def test_plan_directive_implies_a_direct_work() -> None:
    directive = parse_direct_work_directive("@plan Construis la scène 3D.")

    assert directive is not None
    assert directive.objective == "Construis la scène 3D."
    assert directive.forced_route == "PLAN"
    assert directive.forced_effort == "high"


def test_non_work_text_remains_in_the_conversation_dispatch_path() -> None:
    assert parse_direct_work_directive("Explique les commandes disponibles.") is None


def test_work_directive_is_recognized_at_the_end_of_the_objective() -> None:
    directive = parse_direct_work_directive("Calcule 5 + 5 @high @work")

    assert directive is not None
    assert directive.objective == "Calcule 5 + 5"
    assert directive.forced_effort == "high"


def test_reasoning_effort_directive_implies_a_direct_work() -> None:
    directive = parse_direct_work_directive("@effort Analyse ce rapport")

    assert directive is not None
    assert directive.objective == "Analyse ce rapport"
    assert directive.error is None


def test_hidden_work_control_is_recognized_from_message_metadata() -> None:
    directive = parse_direct_work_directive(
        "Analyse ce rapport",
        work_requested=True,
    )

    assert directive is not None
    assert directive.objective == "Analyse ce rapport"
    assert directive.error is None


def test_work_directive_reports_conflicts_without_model_interpretation() -> None:
    route_conflict = parse_direct_work_directive("@work @exec @plan Fais ça")
    effort_conflict = parse_direct_work_directive("@standard @work @high Fais ça")
    missing = parse_direct_work_directive("@work @plan")
    incompatible = parse_direct_work_directive("@work @plan @standard Fais ça")

    assert route_conflict is not None and route_conflict.error == "conflicting_route"
    assert effort_conflict is not None and effort_conflict.error == "conflicting_effort"
    assert missing is not None and missing.error == "missing_objective"
    assert incompatible is not None and incompatible.error == "conflicting_effort"


def test_exec_and_plan_are_catalogued_only_for_internal_driver() -> None:
    assert available_chat_directives("internal") == (
        "work",
        "exec",
        "plan",
        "standard",
        "high",
        "effort",
        "approve",
    )
    assert available_chat_directives("hermes") == (
        "work",
        "standard",
        "high",
        "effort",
        "approve",
    )

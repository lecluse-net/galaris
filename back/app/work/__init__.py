"""Durable work scheduling, state, persistence, and administration."""

# Models and schemas are always available.
from .models import Work, WorkAttemptStatus, WorkStatus
from . import timing_events as _timing_events  # noqa: F401 - persistence observers # pyright: ignore[reportUnusedImport]
from app.agent.contracts import WorkMessage, WorkMessageAttachment
from .schemas import (
    Work as WorkRead,
    WorkCreate,
    WorkCommand,
    WorkUpdate,
    WorkFull,
)
from .privileges import WORK_ACCESS, WORK_EDIT
from .agent_slot import try_lock_agent
from .settings_service import register_runtime_settings
from .activity import has_active_work
from .retention import protected_work_ids
from .active_lease import unique_leased_work_for_agent
from .conversation import (
    ConversationFollowup,
    ConversationPredecessor,
    ConversationScope,
    get_conversation_followup,
    get_conversation_predecessor,
    get_conversation_scope,
)
from .outcome import (
    WorkOutcomeObservation, get_work_outcome_observation,
    is_executing_work as is_executing_work,
    list_retrospective_source_work_items as list_retrospective_source_work_items,
)
from .startup_timing import STARTUP_TIMING_DATA_KEY, WorkAdmissionTiming, WorkStartupTiming, work_startup_timings
from .working_set import (
    parse_working_set,
    register_working_set_context,
    upsert_working_resource,
)
from .resource_facade import (
    work_index_readable as work_index_readable,
    list_work_amendments_by_source,
    list_work_resources,
    read_work_resource,
)

__all__ = [
    "STARTUP_TIMING_DATA_KEY",
    "WorkAdmissionTiming",
    "WorkStartupTiming",
    "work_startup_timings",
    "protected_work_ids",
    "Work",
    "WorkStatus",
    "WorkAttemptStatus",
    "WorkMessage",
    "WorkMessageAttachment",
    "WorkCreate",
    "WorkRead",
    "WorkCommand",
    "WorkUpdate",
    "WorkFull",
    "WORK_ACCESS",
    "WORK_EDIT",
    "try_lock_agent",
    "register_runtime_settings",
    "has_active_work",
    "unique_leased_work_for_agent",
    "ConversationFollowup",
    "ConversationPredecessor",
    "ConversationScope",
    "get_conversation_followup",
    "get_conversation_predecessor",
    "get_conversation_scope",
    "WorkOutcomeObservation",
    "get_work_outcome_observation",
    "register_working_set_context",
    "parse_working_set",
    "upsert_working_resource",
    "list_work_amendments_by_source",
    "list_work_resources",
    "read_work_resource",
    "amendment_basis",
    "prepare_replacement",
    "reconcile_replacements",
    "replacement_state",
    "register_replacement_blocker",
    "register_replacement_coordinator",
    "register_queued_chat_force_stop",
    "initialize_scope",
]

# Required public surfaces must fail visibly if an import is broken.
from . import work_service as work_service
from .work_service import register_queued_chat_force_stop
__all__.append("work_service")

# Register the durable port consumed by ``app.agent`` without reversing the dependency.
from . import agent_adapter as _agent_adapter  # noqa: F401 - registers the durable port # pyright: ignore[reportUnusedImport]
from .amendment_service import amendment_basis
from .replacement import prepare_replacement, reconcile_replacements, replacement_state, register_replacement_blocker, register_replacement_coordinator
from .run_events import register_events as _register_run_events

_register_run_events()

from .runner import go_next as go_next, run_stream as run_stream
__all__.extend(["go_next", "run_stream"])
from .execution_scope import initialize_scope as initialize_scope

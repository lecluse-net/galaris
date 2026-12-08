"""Priority conversation control plane.

Human messages are grouped into durable room-scoped rounds and executed independently from the
Work scheduler. Concrete LLM runtimes register through :mod:`app.conversation.controller`.

Messenger rooms and messages are the only persisted conversational scope and content.
"""

from .contracts import (
    ConversationController,
    ConversationActivity,
    ConversationActivityDetail,
    ConversationActivityInteraction,
    ConversationActivityPage,
    ConversationDocument,
    ConversationDocumentList,
    ConversationProcessList,
    ConversationWork,
    ConversationWorkTree,
    ConversationExecutionError,
    ConversationOutcome,
    ConversationProgressPublisher,
    ConversationProgressResetter,
    ConversationRuntimeEvent,
    ConversationTurn,
    FreshnessGuard,
    public_ai_message,
    public_ai_result,
)
from .controller import register_controller
from .checkpoint_journal import RoundCheckpointWriter
from .process_interactions import ProcessHumanMessenger
from .management_service import delete_round
from .contracts import ConversationControlAction, ConversationControlConflict, ConversationControlResult
from .repository_display import register_repository_display_publisher
from .preparation import ConversationSuperseded, ConversationSuspended, run_preparation
from .document_display import (
    can_display_conversation_document,
    display_conversation_document,
    register_document_display_publisher,
    register_document_read_authorizer,
)
from .runtime import ConversationRuntimeStream
from .directives import (
    ChatDirective,
    get_agent_chat_directives,
    parse_direct_work_directive,
)
from .context import register_recent_conversation_document_context
from .document_metadata import (
    ConversationDocumentMetadata,
    ConversationDocumentMetadataResolver,
    create_conversation_room_document,
    register_conversation_document_metadata_resolver,
    resolve_conversation_document_metadata,
    register_conversation_room_document_creator,
    register_conversation_room_document_resolver,
)
from .facade import (
    admit_messenger_input,
    publish_round_activity,
    publish_runtime_event,
    register_activity_listener,
    register_runtime,
    register_runtime_listener,
    wake,
)
from .inspection_service import inspect_round as inspect_conversation_round
from .resource_facade import (
    list_conversation_round_resources,
    read_conversation_round_resource,
)
from .activity_facade import active_chat_agent_ids, get_room_activity_detail, list_room_activity
from .work_link_projection import list_room_work_items
from .work_projection import list_room_documents, list_room_processes
from .models import (
    DeepSession,
    ConversationProcessLink,
    ConversationRound,
    ConversationRoundAttempt,
    ConversationRoundMessage,
    ConversationWorkLink,
)
from .service import (
    LEASE_SECONDS, VOICE_LEASE_PREFIX, ConversationLeaseLostError, admit_round_inference,
    authorize_round_inference, control_round, linked_work_snapshot, mark_effect_if_fresh,
    open_round_attempt, release_round_attempt, renew_round_lease,
)
from .contact_authorization import pause_for_contact_authorization as pause_for_contact_authorization
from .deep import (
    ChatModeConflict, DeepActivityEvent, DeepRoomInfo, admit_deep_input, authorize_deep_runtime, authorize_embedded_deep_inference,
    deep_events, deep_room_info, deep_session_agent, fork_deep_submission, forkable_deep_replies,
    deep_running, register_deep_listener, register_deep_workspace_access, start_deep, stop_deep, verify_chat_input_mode,
    stop_deep_submission, terminal_deep_submission_ids,
)

__all__ = [
    "authorize_round_inference",
    "admit_round_inference",
    "open_round_attempt",
    "release_round_attempt",
    "renew_round_lease",
    "mark_effect_if_fresh",
    "LEASE_SECONDS",
    "VOICE_LEASE_PREFIX",
    "ConversationLeaseLostError",
    "RoundCheckpointWriter",
    "DeepSession",
    "ChatModeConflict", "DeepActivityEvent", "DeepRoomInfo", "admit_deep_input", "authorize_deep_runtime", "authorize_embedded_deep_inference", "verify_chat_input_mode",
    "deep_events", "deep_room_info", "fork_deep_submission", "forkable_deep_replies",
    "deep_session_agent", "deep_running", "register_deep_listener", "register_deep_workspace_access",
    "start_deep", "stop_deep", "stop_deep_submission", "terminal_deep_submission_ids",
    "delete_round",
    "control_round", "ConversationControlAction", "ConversationControlConflict", "ConversationControlResult",
    "register_repository_display_publisher",
    "ConversationSuperseded",
    "ConversationSuspended",
    "run_preparation",
    "can_display_conversation_document",
    "display_conversation_document",
    "register_document_display_publisher",
    "register_document_read_authorizer",
    "ConversationController",
    "ProcessHumanMessenger",
    "ConversationActivity",
    "ConversationActivityDetail",
    "ConversationActivityInteraction",
    "ConversationActivityPage",
    "ConversationDocument",
    "ConversationDocumentList",
    "ConversationProcessList",
    "ConversationWork",
    "ConversationWorkTree",
    "ConversationExecutionError",
    "ConversationOutcome",
    "ConversationProgressPublisher",
    "ConversationProgressResetter",
    "ConversationRuntimeEvent",
    "ConversationRuntimeStream",
    "ConversationProcessLink",
    "ConversationRound",
    "ConversationRoundAttempt",
    "ConversationRoundMessage",
    "ConversationWorkLink",
    "ConversationTurn",
    "ChatDirective",
    "FreshnessGuard",
    "public_ai_message",
    "public_ai_result",
    "admit_messenger_input",
    "register_controller",
    "register_recent_conversation_document_context",
    "ConversationDocumentMetadata",
    "ConversationDocumentMetadataResolver",
    "create_conversation_room_document",
    "register_conversation_document_metadata_resolver",
    "resolve_conversation_document_metadata",
    "register_conversation_room_document_creator",
    "register_conversation_room_document_resolver",
    "register_runtime",
    "inspect_conversation_round",
    "list_conversation_round_resources",
    "list_room_activity",
    "active_chat_agent_ids",
    "get_room_activity_detail",
    "get_agent_chat_directives",
    "list_room_work_items",
    "list_room_documents",
    "list_room_processes",
    "linked_work_snapshot",
    "read_conversation_round_resource",
    "publish_round_activity",
    "publish_runtime_event",
    "parse_direct_work_directive",
    "register_activity_listener",
    "register_runtime_listener",
    "wake",
]

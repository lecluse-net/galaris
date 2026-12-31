//! Native approval declarations shared by configuration and scheduled execution.

use sqlx::{PgConnection, Postgres, Transaction};

use super::builtin_documentation::{FILE_SHARING, GALARIS};
use crate::app::multimedia::contracts::Operation as MediaOperation;
use crate::app::{
    agent::directory::DirectoryError,
    connection::capabilities::{self, Capability, Kind, State},
    connection::runtime::MANAGEMENT_SCOPE,
    inference::contracts::InferenceError,
    harnesses::configuration::{ReadError, load_for_execution},
};

pub(crate) mod calendar;
pub(crate) mod console;
pub(crate) mod search;
pub(crate) mod browser;
pub(crate) mod mail;
mod catalogue;
pub(crate) use catalogue::Catalogue;
pub(super) use catalogue::manager_grants;
mod lab;
mod process;
pub(crate) use process::{ProcessChange, ProcessRead};
mod references;
pub(crate) use lab::{LabRead,LabChange};
#[cfg(test)]
#[path = "tests/native_capabilities/mod.rs"]
mod tests;
pub(crate) use references::Reference;

#[derive(Debug, Eq, PartialEq)]
pub(crate) struct Tool {
    pub(crate) name: &'static str,
    pub(crate) description: &'static str,
    default: State,
    pub(crate) conversation: bool,
}

impl Tool {
    pub(crate) fn capability(&self) -> Capability<'static> {
        Capability {
            name: self.name,
            kind: Kind::Tool,
            default: self.default,
            native: true,
        }
    }
}

pub(crate) const SKILLS_LIST: Tool = Tool {
    name: "skills_list",
    description: "List the generic and personal skill packages available to you, with stable IDs and canonical URIs. Administrative views require an explicit request and a live delegation.",
    default: State::Enabled,
    conversation: true,
};
pub(crate) const SKILL_READ: Tool = Tool {
    name: "skill_read",
    description: "Read SKILL.md for an assigned package by skill_id or skill_code. Include owner_agent_id for a personal code. An administrative read requires a live team or global delegation.",
    default: State::Enabled,
    conversation: true,
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Inspection {
    Media,
    Round,
    Voice,
    Incident,
    Incidents,
    Call,
    Calls,
}
impl Inspection {
    pub(crate) const ALL: [Self; 7] = [Self::Media,Self::Round,Self::Voice, Self::Incident, Self::Incidents, Self::Call, Self::Calls];
    pub(crate) fn service(self)->&'static str{match self {Self::Voice|Self::Round=>"chat",Self::Media=>"multimedia",_=>GALARIS}}
    pub(crate) fn structured(self)->bool{matches!(self,Self::Voice|Self::Round|Self::Media)||self.incident()}
    pub(crate) fn incident(self) -> bool {
        matches!(self, Self::Incident | Self::Incidents)
    }
    pub(crate) fn tool(self) -> &'static Tool {
        match self {
            Self::Media=>&MULTIMEDIA_GET_RUN,
            Self::Round=>&Tool{name:"chat_round_get",description:"Inspect a text round, authorized messages, attempts, linked Work and processes, timings and LLM calls by exact UUID.",default:State::Ask,conversation:false},
            Self::Voice=>&Tool{name:"voice_turn_get",description:"Inspect a voice turn, its session, agent, transcript, execution result and authorized LLM calls by exact turn UUID. Audio is excluded.",default:State::Ask,conversation:false},
            Self::Incident => &Tool {
                name: "incident_get",
                description: "Inspect one failure incident by its exact UUID returned by incidents_list. Returns its correlations, sanitized trace, redaction/truncation metadata and hash. Rechecks the active Galaris administration connection and personal/team/all scope. Global pattern diagnosis, remediation and counters are included only with all scope. Read-only: does not resolve, purge or replay the incident.",
                default: State::Disabled,
                conversation: false,
            },
            Self::Incidents => &Tool {
                name: "incidents_list",
                description: "List persisted LLM and tool failure incidents, newest first, within your live personal/team/all Galaris administration scope. Returns items, total, page and page_size without traces; use incident_get with a returned ID for full diagnostics. Optional occurred_from/occurred_until are inclusive ISO datetimes with timezone offsets. Pages default to 50. Global pattern status/counts require all scope.",
                default: State::Disabled,
                conversation: false,
            },
            Self::Call => &Tool {
                name: "llm_call",
                description: "Return a complete LLM-call inspection as JSON text, including request and response content, reasoning, tools, usage, costs, timings, errors, and safe summaries of its related work, agent, configured LLM, and process run. Accept a full UUID or a unique prefix.",
                default: State::Disabled,
                conversation: false,
            },
            Self::Calls => &Tool {
                name: "llm_calls",
                description: "Return a JSON array containing only the IDs of the most recent LLM calls started in the inclusive datetime range. Datetimes must include a timezone offset.",
                default: State::Disabled,
                conversation: false,
            },
        }
    }
    pub(crate) fn schema(self) -> serde_json::Value {
        match self {
            Self::Media=>multimedia_get_run_schema(),
            Self::Round=>serde_json::json!({"type":"object","additionalProperties":false,"required":["round_id"],"properties":{"round_id":{"type":"string","format":"uuid"}}}),
            Self::Voice=>serde_json::json!({"type":"object","additionalProperties":false,"required":["turn_id"],"properties":{"turn_id":{"type":"string","format":"uuid"}}}),
            Self::Incident => {
                serde_json::json!({"additionalProperties":false,"properties":{"incident_id":{"format":"uuid","type":"string"}},"required":["incident_id"],"type":"object"})
            }
            Self::Incidents => {
                serde_json::json!({"additionalProperties":false,"properties":{"page":{"default":1,"minimum":1,"type":"integer"},"page_size":{"default":50,"minimum":1,"type":"integer"},"occurred_from":{"anyOf":[{"format":"date-time","type":"string"},{"type":"null"}],"default":null},"occurred_until":{"anyOf":[{"format":"date-time","type":"string"},{"type":"null"}],"default":null},"kind":{"anyOf":[{"type":"string"},{"type":"null"}],"default":null},"category":{"anyOf":[{"type":"string"},{"type":"null"}],"default":null},"recovered":{"anyOf":[{"type":"boolean"},{"type":"null"}],"default":null},"search":{"anyOf":[{"type":"string"},{"type":"null"}],"default":null}},"type":"object"})
            }
            Self::Call => {
                serde_json::json!({"additionalProperties":false,"properties":{"llm_call_id":{"type":"string"}},"required":["llm_call_id"],"type":"object"})
            }
            Self::Calls => {
                serde_json::json!({"additionalProperties":false,"properties":{"date_debut":{"format":"date-time","type":"string"},"date_fin":{"format":"date-time","type":"string"},"limit":{"default":20,"type":"integer"}},"required":["date_debut","date_fin"],"type":"object"})
            }
        }
    }
}

#[derive(Debug,Clone,Copy,PartialEq,Eq)]
pub(crate) enum DocumentRead {List,Compare,Sharing,Chart,Query,Schemes,Search}
impl DocumentRead {
    pub(crate) const ALL:[Self;7]=[Self::List,Self::Compare,Self::Sharing,Self::Chart,Self::Query,Self::Schemes,Self::Search];
    pub(crate) fn tool(self)->&'static Tool {match self {
        Self::List=>&Tool{name:"document_revision_list",description:"List saved document versions newest first, with their exact revision numbers.",default:State::Enabled,conversation:true},
        Self::Compare=>&Tool{name:"document_revision_compare",description:"Compare two saved native text document revisions by content hash. This reports whether the content changed.",default:State::Enabled,conversation:true},
        Self::Sharing=>&Tool{name:"document_sharing",description:"Inspect the current grants, lock_version and paginated recipients of an agent-owned document. Requires ownership or delegated write access.",default:State::Enabled,conversation:false},
        Self::Schemes=>&Tool{name:"file_schemes",description:"Start here when the user gives a filename or describes a resource. Use list_uri for browsing, search_uri for search, and create_path for new files. Check each target before editing.",default:State::Enabled,conversation:true},
        Self::Search=>&Tool{name:"file_search",description:"Search mounted folders by name or by UTF-8 text with read access. Search file:// or document://folders/ by name. Search a returned document folder by name or text, including subfolders unless recursive=false. Search galaris:// collections, document:// or data:// by name or text. Use memory:// for private recall only when listed by file_schemes. Search UTF-8 text files by exact file://<uuid> or document://<uuid>/attachments/<uuid> URI. Check retrieval_mode for lexical fallback. Data passages include JSON pointers. Follow next_cursor with the same query.",default:State::Enabled,conversation:true},
        Self::Query=>&Tool{name:"dataset_query",description:"Query an accessible data:// UUID using RFC 6901 paths, filters, ordering and projection. Aggregates cover all matching rows. Use expected_revision to reject changes. Numeric totals are decimal strings.",default:State::Enabled,conversation:true},
        Self::Chart=>&Tool{name:"document_chart",description:"Prepare an editable bar, line or pie chart for a Text document or mind map node. Provide 1–20 labelled numeric values. Insert the returned HTML verbatim. This call does not save anything.",default:State::Enabled,conversation:true},
    }}
}
pub(crate) const ANALYSIS_GET: Tool = Tool {
    name: "document_analysis_get",
    description: "Read a document analysis in your delegated Document scope after rechecking source access and version.",
    default: State::Enabled,
    conversation: false,
};
pub(crate) const VOICE_START: Tool = read("voice_call_start", "When the Chat participant asks you to call them, ring the current Galaris Chat with service_code='chat' and room_id='current'. Wait for acceptance. For direct calls on eligible channels (including unencrypted Matrix) use the exact provider room_id and service_code. Use account_email to distinguish external accounts.");
pub(crate) const VOICE_STOP: Tool = read("voice_call_stop", "End the current audio call when the caller asks to hang up. Chat always targets the current room. For Work use the exact call_id from voice_call_list or the provider room_id.");
pub(crate) const VOICE_LIST: Tool = read("voice_call_list", "List active voice calls for this AI agent.");

pub(crate) async fn voice_tools_enabled(
    tx: &mut Transaction<'_, Postgres>,
) -> Result<bool, InferenceError> {
    let policy = load_for_execution(tx, "internal").await.map_err(|error| match error {
        ReadError::Database(_) => InferenceError::Storage,
        ReadError::InvalidStoredPolicy => InferenceError::Forbidden,
    })?;
    Ok(!policy.disabled_capabilities.contains("voice_calling")
        && !policy.disabled_capabilities.contains("execute"))
}

pub(crate) const SCREENSHOT: Tool = Tool {
    name: "chat_screenshot",
    description: "Ask the current Desktop participant to share one screenshot. Explain why. Desktop uses the active shared source or asks the participant to select and approve a screenshot. Use the returned file:// URI to attach it. Call this tool alone.",
    default: State::Ask,
    conversation: true,
};

pub(crate) async fn screenshot_account(
    db: &mut Transaction<'_, Postgres>, agent: i32,
) -> Result<(i32, i32), InferenceError> {
    let (service, connection) = room_account(db, agent, None).await?;
    let current = policy(db, service, connection, SCREENSHOT.capability()).await?;
    matches!(current.effective_state, State::Ask | State::Enabled)
        .then_some((service, connection)).ok_or(InferenceError::Forbidden)
}

pub(crate) const REPOSITORY_SHOW: Tool = Tool {
    name: "chat_repository_show",
    description: "Present a galaris://code/<uuid> repository or a console:// Git directory in the current Chat. Only the Console owner can register a new checkout. Both participants need access. An optional file must be relative to that repository. No editing.",
    default: State::Enabled,
    conversation: true,
};
pub(crate) const DOCUMENT_SHOW: Tool = Tool {
    name: "document_show",
    description: "Request display in the current Chat of an existing document accessible to both participants. Pass document://<UUID>, UUID or a local document URL. No sharing, editing or confirmation of viewing.",
    default: State::Enabled,
    conversation: true,
};
pub(crate) async fn document_access(
    tx: &mut Transaction<'_, Postgres>,
    agent: i32,
    tool: &Tool,
) -> Result<(i32, i32, String), InferenceError> {
    document_offer(tx, agent, tool, &mut ConversationApproval::default()).await
}

pub(crate) async fn document_offer(
    tx: &mut Transaction<'_, Postgres>,
    agent: i32,
    tool: &Tool,
    approval: &mut ConversationApproval,
) -> Result<(i32, i32, String), InferenceError> {
    let (service, connection, scope, _) = document_offer_with_manager(tx, agent, tool, approval).await?;
    Ok((service, connection, scope))
}

pub(crate) async fn document_offer_with_manager(
    tx: &mut Transaction<'_, Postgres>,
    agent: i32,
    tool: &Tool,
    approval: &mut ConversationApproval,
) -> Result<(i32, i32, String, i32), InferenceError> {
    let owner = lock_active_manager(tx, agent).await?;
    lock_internal_execute(tx).await?;
    let query = matches!(tool.name, "dataset_query" | "file_schemes" | "file_search");
    let (service, connection) = lock_native_account(tx, agent, if query { FILE_SHARING } else { "document" }).await?;
    if query {
        require_enabled(tx, service, connection, tool).await?;
    } else {
        approval.check(tx,service,connection,tool).await?;
    }
    if query || tool.name == DocumentRead::Chart.tool().name {
        return Ok((service, connection, "usage".into(), owner));
    }
    let scope = local_management_scope(tx, connection)
        .await?
        .filter(|s| matches!(s.as_str(), "personal" | "team" | "all"))
        .ok_or(InferenceError::Forbidden)?;
    Ok((service, connection, scope, owner))
}
pub(crate) const AUDIO_LISTEN: Tool = read("audio_listen",
    "Analyze sounds and music in a readable recording.");
pub(crate) const VIDEO_READ: Tool = read("video_read",
    "Analyze a readable video. Supply an optional readable subtitle file as subtitles_uri. Check transcript status for unavailable speech.");

pub(crate) struct MediaAccess {
    pub(crate) source: (i32, i32, i32),
    pub(crate) files: (i32, i32),
    pub(crate) enabled: Vec<&'static str>,
    pub(crate) can_edit: bool,
}

pub(crate) async fn media_tools(
    tx: &mut Transaction<'_, Postgres>,
    agent: i32,
    service_code: &'static str,
    tools: &[&'static Tool],
) -> Result<MediaAccess, InferenceError> {
    let owner = lock_active_manager(tx, agent).await?;
    lock_internal_execute(tx).await?;
    let (service, connection) = lock_native_account(tx, agent, service_code).await?;
    let grants = tool_policies(tx, service, Some(connection), tools).await?;
    let enabled: Vec<_> = tools.iter().zip(grants).filter_map(|(tool, grant)| {
        (grant.effective_state == State::Enabled).then_some(tool.name)
    }).collect();
    if enabled.is_empty() {
        return Err(InferenceError::Forbidden);
    }
    let (files,file_account)=lock_native_account(tx,agent,FILE_SHARING).await?;
    require_all(tx, files, file_account, &[&FILE_INFO, &FILE_READ]).await?;
    let rights = crate::core::authorize::lock_granted_codes_in(
        tx, owner, None, &["FILE_ACCESS", "FILE_EDIT"],
    ).await.map_err(|_| InferenceError::Storage)?;
    if rights.is_empty() {
        return Err(InferenceError::Forbidden);
    }
    Ok(MediaAccess {
        source: (service, connection, owner),
        files: (files, file_account),
        enabled,
        can_edit: rights.contains("FILE_EDIT"),
    })
}

pub(crate) async fn analysis_access(
    tx: &mut Transaction<'_, Postgres>,
    agent: i32,
    approval: &mut ConversationApproval,
) -> Result<(i32, i32, i32, String), InferenceError> {
    let (service, connection, scope) = document_offer(tx, agent, &ANALYSIS_GET, approval).await?;
    let (files, file_account) = lock_native_account(tx, agent, FILE_SHARING).await?;
    require_all(tx, files, file_account, &[&FILE_INFO, &FILE_READ]).await?;
    Ok((service, connection, file_account, scope))
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum WorkControl {
    Cancel,
    Pause,
    Resume,
}
impl WorkControl {
    pub(crate) const ALL: [Self; 3] = [Self::Cancel, Self::Pause, Self::Resume];
    pub(crate) fn tool(self) -> &'static Tool {
        match self {
            Self::Cancel => &Tool {
                name: "work_cancel",
                description: "Stop a work item identified by its UUID or galaris://work/<uuid> URI. In a conversation, use this when the user requests cancellation. During a work item, stop an authorized root or delegated subtree and its unfinished descendants. You cannot stop your own running work or its ancestors. An optional reason is recorded when stopping from a work item. An already terminal target is left intact.",
                default: State::Enabled,
                conversation: true,
            },
            Self::Pause => &Tool {
                name: "work_pause",
                description: "Pause an authorized work item and its unfinished descendants.",
                default: State::Enabled,
                conversation: true,
            },
            Self::Resume => &Tool {
                name: "work_resume",
                description: "Continue the work item identified by its UUID or galaris://work/<uuid> URI. The server releases the caller's manual pause during Work execution. In Chat, use only on an explicit user request. Resume a paused Work or start a new attempt in any other state, including success. This can repeat actions. Keep the original history and follow new_work_uri when supplied. The action in the receipt is resumed, retried, or unchanged.",
                default: State::Enabled,
                conversation: true,
            },
        }
    }
    pub(crate) fn schema(self) -> serde_json::Value {
        match self {
            Self::Cancel => {
                serde_json::json!({"additionalProperties":false,"properties":{"work_id":{"type":"string"},"reason":{"anyOf":[{"type":"string"},{"type":"null"}],"default":null}},"required":["work_id"],"type":"object"})
            }
            Self::Pause => {
                serde_json::json!({"additionalProperties":false,"properties":{"work_id":{"type":"string"}},"required":["work_id"],"type":"object"})
            }
            Self::Resume => {
                serde_json::json!({"additionalProperties":false,"properties":{"work_id":{"type":"string"}},"required":["work_id"],"type":"object"})
            }
        }
    }
}

pub(crate) const WORK_LIST: Tool = Tool {
    name: "work_list",
    description: "List recent root Work items in this conversation. Use work_get with a returned resource_uri to inspect the bounded result.",
    default: State::Enabled,
    conversation: true,
};
pub(crate) const WORK_RUN: Tool = Tool {
    name: "work_run",
    description: "Start a Work with a self-contained objective. In a conversation omit agent_id. During execution, delegate to another authorized agent with agent_id and label.",
    default: State::Enabled,
    conversation: true,
};
pub(crate) const PEER_MESSAGE: Tool = Tool {
    name: "messenger_send_message_to_user",
    description: "Ask a colleague on internal Chat for a text contribution. Use service_code chat, channel internal, user agent:<ID> from agent_list and wait_for_reply true. This Work waits for the response. No human message or document sharing.",
    default: State::Enabled,
    conversation: false,
};

pub(crate) const ROOMS: Tool = Tool {
    name: "messenger_list_rooms",
    description: "List your manager's personal direct rooms on this Work's exact internal Chat connection.",
    default: State::Enabled,
    conversation: false,
};
pub(crate) const CHAT_DIRECTORY: Tool = Tool {
    name: "messenger_search_users",
    description: "Search the internal Chat directory by name, address, agent code or role. An empty query lists the visible directory. Discovery grants no permission to contact them.",
    default: State::Enabled,
    conversation: false,
};
pub(crate) const HISTORY: Tool = Tool {
    name: "messenger_room_history",
    description: "Read a page of direct Chat history. Pass the next_cursor as cursor for older messages on the same connection and room.",
    default: State::Enabled,
    conversation: false,
};
pub(crate) const ROOM_FILE:Tool=Tool{
    name:"messenger_room_send_file",description:"Send one data:// JSON file created by this Work to your requester's private internal room. Pass its exact URI as filename and the existing room_id.",
    default:State::Enabled,conversation:false,
};
pub(crate) const AUDIO_MESSAGE: Tool = Tool {
    name: "messenger_send_audio_message",
    description: "Synthesize an MP3 with your configured voice and send it to the requester's personal Chat. Use user:<ID> or their Chat UUID. Only internal Chat is supported.",
    default: State::Ask,
    conversation: false,
};
pub(crate) const DIRECT_FILE:Tool=Tool{
    name:"messenger_send_file_to_user",description:"Send one data:// JSON file created by this Work to your requester. Their exact user:<ID> or Chat UUID must identify a single personal room. Internal Chat only.",
    default:State::Enabled,conversation:false,
};
pub(crate) async fn file_delivery_access(tx:&mut Transaction<'_,Postgres>,agent:i32)->Result<(i32,i32),InferenceError>{
    let pair=lock_native_account(tx,agent,FILE_SHARING).await?;
    require_enabled(tx,pair.0,pair.1,&FILE_READ).await?;
    Ok(pair)
}

pub(crate) const ROOM_MESSAGE: Tool = Tool {
    name: "messenger_room_send_message",
    description: "Send one Markdown message to your manager's existing personal room on the Work's internal Chat connection. Use a room_id from messenger_list_rooms.",
    default: State::Enabled,
    conversation: false,
};
pub(crate) async fn room_account(
    db:&mut Transaction<'_,Postgres>,agent:i32,tool:Option<&Tool>,
)->Result<(i32,i32),InferenceError>{
    lock_active_manager(db,agent).await?;
    lock_internal_execute(db).await?;
    let (service,connection)=lock_native_account(db,agent,"chat").await?;
    catalogue::require_chat(db, (service, connection)).await?;
    if let Some(tool)=tool {require_enabled(db,service,connection,tool).await?;}
    Ok((service,connection))
}

pub(crate) async fn dialogue_account(
    db: &mut Transaction<'_, Postgres>,
    agent: i32,
    sender: bool,
) -> Result<(i32, i32, String), InferenceError> {
    lock_active_manager(db, agent).await?;
    let (service, connection) = lock_native_account(db, agent, "chat").await?;
    if sender {
        lock_internal_execute(db).await?;
        require_enabled(db, service, connection, &PEER_MESSAGE).await?;
    }
    catalogue::require_chat(db, (service, connection)).await?;
    let scope = local_management_scope(db, connection)
        .await?
        .unwrap_or_else(|| "team".into());
    matches!(scope.as_str(), "team" | "all")
        .then_some((service, connection, scope))
        .ok_or(InferenceError::Forbidden)
}
pub(crate) const WORK_GET: Tool = Tool {
    name: "work_get",
    description: "Read a visible Work's operational state, progress and diagnostics. Tracked leaves may inspect their own Work only. Pass a UUID or galaris://work/<uuid> URI.",
    default: State::Enabled,
    conversation: true,
};
pub(crate) const WORK_UPDATE: Tool = Tool {
    name: "work_update",
    description: "Save progress on the current Work. Reuse a milestone key and send changed fields such as plan={\"key\":\"research\",\"state\":\"done\"}. States are pending, doing, done, blocked and skipped for optional milestones. Add observation for verified results or blockers, and next_action when useful. Use plan.milestones for several changes. Check work_plan in the result.",
    default: State::Enabled,
    conversation: false,
};

/// The built-in Work account is separate from the Galaris service. This
/// policy does not itself grant authority over any Work attempt.
pub(crate) async fn work_progress_access(
    db: &mut Transaction<'_, Postgres>,
    agent_id: i32,
    read: bool,
) -> Result<(i32, i32), InferenceError> {
    work_tool_access(db, agent_id, if read { &WORK_GET } else { &WORK_UPDATE }).await
}

pub(crate) async fn work_tool_access(
    db: &mut Transaction<'_, Postgres>,
    agent_id: i32,
    tool: &Tool,
) -> Result<(i32, i32), InferenceError> {
    lock_active_manager(db, agent_id).await?;
    lock_internal_execute(db).await?;
    let (service, connection) = lock_native_account(db, agent_id, "work").await?;
    require_enabled(db, service, connection, tool).await?;
    Ok((service, connection))
}

pub(crate) const CHAT_CHOICE:Tool=read("chat_choice_resolve","Acknowledge the human’s exact one-time decision, only for the reference and option they explicitly supplied. Never infer consent or a different option.");
pub(crate) async fn choice_access(tx:&mut Transaction<'_,Postgres>,agent:i32)->Result<(i32,i32),InferenceError>{
    lock_active_manager(tx,agent).await?;
    lock_internal_execute(tx).await?;
    let (service,connection)=lock_native_account(tx,agent,"chat").await?;
    require_enabled(tx,service,connection,&CHAT_CHOICE).await?;
    Ok((service,connection))
}

pub(crate) const PROCESS_RESPOND:Tool=read("process_respond","Submit the human’s answer to a pending process activity using its exact reference and declared JSON values. For file outputs use only the exact URI of an upload from this human answer or an earlier incomplete answer to this activity. For historical activities use output={text: summary}. Use this tool alone. Never invent answers or choose between ambiguous requests. If completed is false, keep the activity open and ask for the missing information. Explicit button decisions require the human’s own selection.");
pub(crate) const PROCESS_QUESTION:Tool=Tool{name:"process_activity_question",description:"Ask the requester one question during your current native Process activity. Select a nonempty subset of its declared inputs or outputs in variables. Use this tool alone. When waiting_for_human is true, stop until the answer arrives.",default:State::Enabled,conversation:false};
mod review;
pub(crate) use review::{ReviewOperation,ASK_REFERRER,referrer_account};
pub(crate) const PROCESS_COMPLETE:Tool=Tool{name:"process_activity_complete",description:"For your current native Process activity Work only: submit changes to its process variables as ordinary JSON (for example output={\"age\": 42}). Optionally provide a concise user-facing message. The engine validates and stores typed data; your final prose is not parsed as JSON. Stop after acceptance.",default:State::Enabled,conversation:false};
pub(crate) const PROCESS_PREPARE:Tool=read("process_prepare","Collect the selected Start inputs of an internal process in this direct human conversation. Supply workflow_id and optional input. Reuse earlier answers. Find missing files with file_search or file_list and check file_info before asking the human. Provide exact accessible URIs from those results or human attachments. Ask only for unresolved fields or ambiguous choices. A nullable field still needs an answer. Call this tool alone, then prepare again after finding missing pieces. Preparing never launches an activity.");
pub(crate) const PROCESS_CHAT_START:Tool=action("process_start_conversation","Release the exact ready dossier assessed by process_prepare for a single explicitly requested launch. Use the same workflow_id, omit input and occurrence. An activity response does not authorize launch.",true);
pub(crate) const PROCESS_PENDING:Tool=read("process_pending","Read complete pending process requests and expected output variables for the current conversation participant. Use before interpreting a reply or a file attachment, and page through multiple requests when necessary. Returns no other participant's work.");
pub(crate) async fn process_tool_access(tx:&mut Transaction<'_,Postgres>,agent:i32,tool:&'static Tool)->Result<(i32,i32),InferenceError>{
    process_offer(tx,agent,tool,&mut ConversationApproval::default()).await
}

pub(crate) async fn process_offer(tx:&mut Transaction<'_,Postgres>,agent:i32,tool:&'static Tool,approval:&mut ConversationApproval)->Result<(i32,i32),InferenceError>{
    lock_active_manager(tx,agent).await?;
    lock_internal_execute(tx).await?;
    let (service,connection)=lock_native_account(tx,agent,"process").await?;
    approval.check(tx,service,connection,tool).await?;
    Ok((service,connection))
}
pub(crate) const PROCESS_START: Tool = action(
    "process_start",
    "Start an authorized business process with workflow_id and optional input, files, actor_assignments, start_event_id and idempotency_key. Use wait_for_completion to attach a durable wait to the calling Work.",
    false,
);
pub(crate) const TEAM_LIST: Tool = read(
    "team_list",
    "Discover shared teams, including empty teams, with IDs, name and description previews, and counts of active humans and non-deleted agents. Search matches a literal case-insensitive substring. Follow next_offset until null, preserving the search.",
);
pub(crate) const TEAM_MEMBERS: Tool = read(
    "team_members",
    "List one active team's users and non-deleted agents by team_id. The pair (kind, id) identifies a member. Filter by kind or a literal case-insensitive name substring. Follow next_offset until null, preserving the team and filters. Human account details are excluded and discovery grants no contact or management rights.",
);
pub(crate) const AGENT_LIST: Tool = read(
    "agent_list",
    "List Galaris agents in compact JSON pages with ID, profile URI, photo avatar_uri (null if absent), code, name and job title. Optionally filter by team_id or exact team_name (case-insensitive); both filters intersect. Follow next_offset until null, preserving the same team filters. A page may contain fewer than limit entries to stay bounded.",
);
pub(crate) const AGENT_GET: Tool = Tool {
    name: "agent_get",
    description: "Return JSON with agent_id and the complete professional profile, including job and personality text, using an ID obtained from agent_list. Profile and optional photo URIs do not grant file access.",
    default: State::Enabled,
    conversation: true,
};

pub(crate) async fn agent_get_access(
    db: &mut Transaction<'_, Postgres>,
    agent_id: i32,
) -> Result<(i32, i32), InferenceError> {
    lock_active_manager(db, agent_id).await?;
    lock_internal_execute(db).await?;
    let (service, connection) = lock_native_account(db, agent_id, "agent").await?;
    require_enabled(db, service, connection, &AGENT_GET).await?;
    Ok((service, connection))
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum AccountRead {
    Functions,
    Get,
    List,
    Services,
}
impl AccountRead {
    pub(crate) const ALL: [Self; 4] = [Self::Functions, Self::Get, Self::List, Self::Services];
    pub(crate) const fn tool(self) -> &'static Tool {
        match self {
            Self::Functions => &AGENT_CONNECTION_FUNCTION_LIST,
            Self::Get => &AGENT_CONNECTION_GET,
            Self::List => &AGENT_CONNECTION_LIST,
            Self::Services => &AGENT_SERVICE_LIST,
        }
    }
}
const AGENT_CONNECTION_FUNCTION_LIST: Tool = Tool {
    name: "agent_connection_function_list",
    description: "List local/global function states and effective permissions, including inactive connections.",
    default: State::Enabled,
    conversation: false,
};
const AGENT_CONNECTION_GET: Tool = Tool {
    name: "agent_connection_get",
    description: "Read a connection and effective parameters with secrets masked.",
    default: State::Enabled,
    conversation: false,
};
const AGENT_CONNECTION_LIST: Tool = Tool {
    name: "agent_connection_list",
    description: "List managed agent connections, including inactive connections.",
    default: State::Enabled,
    conversation: false,
};
const AGENT_SERVICE_LIST: Tool = Tool {
    name: "agent_service_list",
    description: "List configurable Services, public parameter schemas and mandatory status.",
    default: State::Enabled,
    conversation: false,
};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum AgentReference {
    Account(AccountRead),
    Change(Reference),
    Options,
    Titles,
    Groups,
    Memberships,
    Harness,
    Blockers,
    SetHarness,
    ResetHarness,
}


// Account locks and policy reads distinguish denied access from database failures.
pub(super) fn directory_access_error(error: InferenceError) -> DirectoryError {
    match error {
        InferenceError::Forbidden => DirectoryError::Forbidden,
        _ => DirectoryError::Storage,
    }
}

impl AgentReference {
    pub(crate) const fn tool(self) -> &'static Tool {
        match self {
            Self::Change(item) => item.tool(),
            Self::Account(item) => item.tool(),
            Self::Options => &AGENT_OPTIONS,
            Self::Titles => &AGENT_TITLE_LIST,
            Self::Groups => &AGENT_GROUP_LIST,
            Self::Memberships => &AGENT_TEAM_LIST,
            Self::Harness => &AGENT_HARNESS_GET,
            Self::Blockers => &AGENT_HARNESS_BLOCKERS,
            Self::SetHarness => &AGENT_HARNESS_SET,
            Self::ResetHarness => &AGENT_HARNESS_RESET,
        }
    }

    /// The local account may narrow the human manager's current permissions.
    /// No default, personal account or global parameter delegates management.
    pub(crate) async fn account(
        self,
        db: &mut Transaction<'_, Postgres>,
        agent: i32,
        asking: bool,
    ) -> Result<(i32, i32, bool), DirectoryError> {
        lock_active_manager(db, agent).await.map_err(directory_access_error)?;
        lock_internal_execute(db).await.map_err(directory_access_error)?;
        let (service, connection) = lock_native_account(db, agent, "agent").await.map_err(directory_access_error)?;
        if asking {
            // A remembered local allow still uses the sealed management
            // operation, including the manager and delegation checks below.
            let rule = policy(db, service, connection, self.tool().capability()).await.map_err(directory_access_error)?;
            if !matches!(
                self,
                Self::SetHarness | Self::ResetHarness | Self::Change(_)
            ) || !(rule.effective_state == State::Ask
                || (rule.effective_state == State::Enabled && rule.policy_source() == "connection"))
            {
                return Err(DirectoryError::Forbidden);
            }
        } else {
            require_enabled(db, service, connection, self.tool()).await.map_err(directory_access_error)?;
        }
        let all = match local_management_scope(db, connection).await.map_err(directory_access_error)?.as_deref() {
            Some("team") => false,
            Some("all") => true,
            _ => return Err(DirectoryError::Forbidden),
        };
        Ok((service, connection, all))
    }
}
const AGENT_HARNESS_SET: Tool = Tool {
    name: "agent_harness_set",
    description: "Select an existing Harness for a managed agent with no open Work.",
    default: State::Ask,
    conversation: false,
};
const AGENT_HARNESS_RESET: Tool = Tool {
    name: "agent_harness_reset",
    description: "Restore the internal driver or select an available embedded driver for an idle managed agent.",
    default: State::Ask,
    conversation: false,
};
const AGENT_HARNESS_GET: Tool = Tool {
    name: "agent_harness_get",
    description: "Read a managed agent's selected Harness and public execution settings.",
    default: State::Enabled,
    conversation: false,
};
const AGENT_HARNESS_BLOCKERS: Tool = Tool {
    name: "agent_harness_blockers",
    description: "List a managed agent's active and paused Work items blocking a Harness change.",
    default: State::Enabled,
    conversation: false,
};
const AGENT_OPTIONS: Tool = Tool {
    name: "agent_options",
    description: "List selectable managers, LLM profiles, voices or existing Harnesses without credentials.",
    default: State::Enabled,
    conversation: false,
};
const AGENT_TITLE_LIST: Tool = Tool {
    name: "agent_title_list",
    description: "List existing titles and their gender values.",
    default: State::Enabled,
    conversation: false,
};
const AGENT_GROUP_LIST: Tool = Tool {
    name: "agent_group_list",
    description: "List shared agent groups and teams.",
    default: State::Enabled,
    conversation: false,
};
const AGENT_TEAM_LIST: Tool = Tool {
    name: "agent_team_list",
    description: "List shared teams and the target agent's membership within your administration scope.",
    default: State::Enabled,
    conversation: true,
};

pub(crate) const AUDIO_TRANSCRIBE: Tool = Tool {
    name: "audio_transcribe",
    description: "Transcribe a readable audio or video file to a private text file. Use destination file://. Omit minutes for the whole recording or specify a prefix in minutes. Returns the transcript URI.",
    default: State::Enabled,
    conversation: false,
};
pub(crate) const IMAGE_READ: Tool = Tool {
    name: "image_read",
    description: "Pass the exact image URI as file to see an attachment or other readable image. No file_read or base64 is needed. Optionally provide a prompt. The private Memory result may be reused for identical bytes, prompt and language.",
    default: State::Enabled,
    conversation: true,
};
pub(crate) const FILE_TO_PDF: Tool = Tool {
    name: "file_to_pdf",
    description: "Convert a readable image, office document, text, HTML, Markdown or PDF to a private PDF. Use a managed file, Chat, Document or Process attachment URI as source and file:// as destination. Never overwrites the original.",
    default: State::Enabled,
    conversation: false,
};
#[cfg(target_os="linux")]
pub(crate) async fn pdf_access(tx:&mut Transaction<'_,Postgres>,agent:i32)->Result<(i32,i32),InferenceError>{
    let owner = lock_active_manager(tx,agent).await?;
    lock_internal_execute(tx).await?;
    let pair = lock_native_account(tx, agent, FILE_SHARING).await?;
    require_all(tx, pair.0, pair.1, &[&FILE_READ, &FILE_TO_PDF]).await?;
    if crate::core::storage::configured_file_root().is_none()
        || !crate::core::authorize::lock_any(tx, owner, None, &["FILE_EDIT"]).await.map_err(|_|InferenceError::Storage)? {
        return Err(InferenceError::Forbidden)
    }
    Ok(pair)
}
pub(crate) const FILE_CREATE: Tool = Tool {
    name: "file_create",
    description: "Create a new file using an available create_path from file_schemes. Use a folder's create_path for a new file without overwriting existing files, file:// for immutable UTF-8 text or binary content with encoding=base64, document:// for editable HTML fragments or data:// for complete JSON. Supply name separately. Read the returned URI with file_read.",
    default: State::Ask,
    conversation: false,
};
/// A durable creation has already passed effect admission. Recovery only
/// requires that file_create is still visible, including the Ask policy.
pub(crate) async fn file_creation_visible(
    db: &mut Transaction<'_, Postgres>,
    agent: i32,
) -> Result<bool, InferenceError> {
    let accounts = sqlx::query_as::<_, (i32, i32)>(
        "SELECT s.id,c.id FROM public.services s JOIN public.connections c ON s.id=c.service_id
         WHERE s.code=$1 AND c.agent_id=$2 AND c.active ORDER BY c.id FOR SHARE OF s,c",
    )
    .bind(FILE_SHARING)
    .bind(agent)
    .fetch_all(&mut **db)
    .await
    .map_err(|_| InferenceError::Storage)?;
    for (service, connection) in accounts {
        capabilities::lock_service_policy_read(db, service)
            .await
            .map_err(|_| InferenceError::Storage)?;
        let resolution = policy(db, service, connection, FILE_CREATE.capability()).await?;
        if matches!(resolution.effective_state, State::Enabled | State::Ask) {
            return Ok(true);
        }
    }
    Ok(false)
}

pub(crate) async fn file_proposal(
    db: &mut Transaction<'_, Postgres>,
    agent: i32,
) -> Result<(i32, i32), InferenceError> {
    lock_active_manager(db, agent).await?;
    lock_internal_execute(db).await?;
    let (service, connection) = lock_native_account(db, agent, FILE_SHARING).await?;
    if policy(db, service, connection, FILE_CREATE.capability())
        .await?
        .effective_state
        != State::Ask
    {
        return Err(InferenceError::Forbidden);
    }
    Ok((service, connection))
}
pub(crate) async fn file_creation(
    db: &mut Transaction<'_, Postgres>,
    agent: i32,
) -> Result<(i32, i32), InferenceError> {
    lock_active_manager(db, agent).await?;
    lock_internal_execute(db).await?;
    let (service, connection) = lock_native_account(db, agent, FILE_SHARING).await?;
    require_enabled(db, service, connection, &FILE_CREATE).await?;
    Ok((service, connection))
}

pub(crate) const FILE_READ: Tool = read(
    "file_read",
    "Read an authorized resource by its exact URI. For visual analysis, pass the exact image URI (including avatar_uri) to image_read when available. Use file_read on an image only when its raw base64 bytes are needed. Packaged documentation also requires documentation_catalog.",
);
pub(crate) const FILE_INFO: Tool = read(
    "file_info",
    "Inspect metadata for an authorized resource or collection. Packaged documentation also requires documentation_catalog.",
);
pub(crate) const FILE_LIST: Tool = read(
    "file_list",
    "Browse galaris:// and its authorized collections. Follow next_cursor to continue in the same collection.",
);

#[derive(Clone, Copy)]
pub(crate) enum DocumentationFileNavigation {
    Info,
    List,
}

impl DocumentationFileNavigation {
    pub(crate) const fn declaration(self) -> &'static Tool {
        match self {
            Self::Info => &FILE_INFO,
            Self::List => &FILE_LIST,
        }
    }
}
pub(crate) const SERVICES_LIST: Tool = Tool {
    name: "services_list",
    description: "List the authorized MCP tools mounted in this execution, grouped by Service and connection. Use the exact service_code and account_email shown.",
    default: State::Enabled,
    conversation: true,
};
pub(crate) const SERVICE_LIST: Tool = read(
    "service_list",
    "List the administrative Service catalogue with code, label, and integrated/system flags. Filter by kind or configured capability. Requires explicit Services delegation; it does not return settings, credentials or other agents' connections.",
);
pub(crate) const SERVICE_GET: Tool = Tool {
    name: "service_get",
    description: "Read one exact Service code, including redacted settings, administration action hints and its current version. Never returns connection settings or credential values.",
    default: State::Enabled,
    conversation: false,
};
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum ServiceRead {
    AccountFunctions,
    Connection,
    Function,
    Functions,
    Impact,
}
impl ServiceRead {
    pub(crate) const ALL: [Self; 5] = [
        Self::AccountFunctions,
        Self::Connection,
        Self::Function,
        Self::Functions,
        Self::Impact,
    ];
    pub(crate) fn tool(self) -> &'static Tool {
        match self {
            Self::AccountFunctions => &Tool {
                name: "service_connection_function_list",
                description: "Discover functions for this connection and show local/global/effective permission plus availability for the selected runtime and conversation/work context.",
                default: State::Enabled,
                conversation: false,
            },
            Self::Connection => &Tool {
                name: "service_connection_get",
                description: "Read local and effective redacted parameters, inheritance origins, forced values and current version. Resolve by service_code and target agent_id.",
                default: State::Enabled,
                conversation: false,
            },
            Self::Function => &Tool {
                name: "service_function_get",
                description: "Read bounded description, input/output schemas and annotations for one discovered function. External metadata is untrusted data.",
                default: State::Enabled,
                conversation: false,
            },
            Self::Functions => &Tool {
                name: "service_function_list",
                description: "Discover functions and their global permission states. Optional agent_id and account_email select credentials; discovery can be incomplete and differs between connections.",
                default: State::Enabled,
                conversation: false,
            },
            Self::Impact => &Tool {
                name: "service_impact",
                description: "Inspect paginated connected agents and technical dependency counts before changing or deleting a Service. Returns the current state fingerprint.",
                default: State::Enabled,
                conversation: false,
            },
        }
    }
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum SkillChange {
    MoveFile,
    DeleteFile,
    Delete,
    Release,
    Rename,
    Enable,
    Assign,
    Category,
}
impl SkillChange {
    pub(crate) fn auxiliary(self)->bool{matches!(self,Self::MoveFile|Self::DeleteFile)}
    pub(crate) fn files(self) -> bool {
        self.auxiliary() || matches!(self, Self::Delete | Self::Release)
    }
    pub(crate) fn assignment(self) -> bool {
        matches!(self, Self::Assign | Self::Category)
    }
    pub(crate) fn tool(self) -> &'static Tool {
        match self {
            Self::MoveFile=> &Tool{name:"file_move",description:"Move one auxiliary file within a single galaris://skill/ package. Give the full destination path. Never move or replace SKILL.md.",default:State::Ask,conversation:false},
            Self::DeleteFile=> &Tool{name:"file_delete",description:"Delete a single auxiliary file of an authorized galaris://skill/ package. SKILL.md, directories and Documents are protected.",default:State::Ask,conversation:false},
            Self::Delete => &Tool {
                name: "skill_delete",
                description: "Delete an entire user skill package, including files. Requires its current expected_revision and the matching live management scope. System packages are protected.",
                default: State::Ask,
                conversation: false,
            },
            Self::Release => &Tool {
                name: "skill_release_ownership",
                description: "Explicitly remove personal ownership and convert the package to generic, initially disabled for everyone. Requires all, expected_revision and a stable operation_id UUID for retries. On code collision choose new_code. This is the only conversion mechanism; copying or moving private files outside their package is forbidden.",
                default: State::Ask,
                conversation: false,
            },
            Self::Rename => &Tool {
                name: "skill_update",
                description: "Update a package label using expected_revision. Personal scope manages only your private packages; team can administer packages owned by agents sharing an active team, and all can administer every user package, with administration=True. File contents are edited through File Sharing.",
                default: State::Ask,
                conversation: false,
            },
            Self::Enable => &Tool {
                name: "skill_set_enabled",
                description: "Enable or disable a personal package for its owner, or a generic package for everyone. Generic packages (including system packages) require all scope and administration=True: disabling hides them from runtime skills regardless of agent/category grants, while administrative MCP listing and reading remain available. Personal packages require personal scope for your own, or team within your teams, or all, with administration=True for another owner. Use skill_set_authorization for generic per-agent grants.",
                default: State::Ask,
                conversation: false,
            },
            Self::Assign => &Tool {
                name: "skill_set_authorization",
                description: "Set an agent's generic skill authorization to default, enabled or disabled. Requires team for agents sharing an active team, or all. Personal skills can never be assigned to another agent, including by administrators.",
                default: State::Ask,
                conversation: false,
            },
            Self::Category => &Tool {
                name: "skill_set_category_authorization",
                description: "Set an agent's generic category authorization. Requires team for agents sharing an active team, or all. Personal packages have no shared category and cannot be distributed this way.",
                default: State::Ask,
                conversation: false,
            },
        }
    }
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum GoalChange { Create, Pause, Resume, RunNow, Complete, Update, Tracking, Delete }
impl GoalChange {
    pub(crate) fn tool(self)->&'static Tool {
        match self {
Self::Complete=> &Tool{name:"goal_complete",description:"Mark a Goal completed and stop future cycles, using the revision read from galaris://goal/<uuid>.",default: State::Ask,conversation:false},
Self::Update=> &Tool{name:"goal_update",description:"Update a Goal using the revision read from galaris://goal/<uuid>. Any omitted field is preserved. description must be a rich-text HTML fragment; title stays plain text. The owner assignment can only change before the first cycle; a supplied referrer is always a human Galaris user. An enabled schedule can only further restrict the global Goal time window. Use the exact native process_code to select a process available to the owner agent, or clear_process=true to return to ordinary WorkItems. Omit both to preserve the current choice.",default: State::Ask,conversation:false},
Self::Tracking=> &Tool{name:"goal_update_suivi",description:"Replace the tracking HTML of one visible Goal using the revision returned by file_read on galaris://goal/<uuid>. By default only the current agent's Goals can be updated; an explicit goal scope permits the delegated agents' Goals.",default: State::Ask,conversation:false},
Self::Delete=> &Tool{name:"goal_delete",description:"Soft-delete a Goal. A Goal with an unfinished execution cycle cannot be deleted; complete or wait for it first.",default: State::Ask,conversation:false},
Self::Create=> &Tool{name:"goal_create",description:"Create a Goal for a managed agent. Use service_code chat and an active human referrer. Supply the exact process_code for a process with automatic process_start enabled, or omit it for ordinary Work.",default: State::Ask,conversation:false},
Self::Pause=> &Tool{name:"goal_pause",description:"Pause a Goal using the revision read from galaris://goal/<uuid>.",default: State::Ask,conversation:false},
Self::Resume=> &Tool{name:"goal_resume",description:"Resume a paused or errored Goal, or restart a completed Goal while preserving its history, using the revision read from galaris://goal/<uuid>.",default: State::Ask,conversation:false},
Self::RunNow=> &Tool{name:"goal_run_now",description:"Schedule a Goal cycle immediately, using the revision read from galaris://goal/<uuid>. This also reactivates a paused or errored Goal when its referrer is available. By default only the current agent's Goals can be launched. Delegated scope controls any wider access.",default: State::Ask,conversation:false},
        }
    }
}
#[derive(Clone,Copy,Debug,Eq,PartialEq)]
pub(crate) enum TopicChange { Update, Merge, Move, Split }
impl TopicChange {
    pub(crate) fn tool(self)->&'static Tool {
        const UPDATE: Tool=action("topic_update","Replace title, description and keywords at the expected Topic revision.",false);
        const MERGE: Tool=action("topic_merge","Move all assignments and links into another Topic and retire the source.",false);
        const MOVE: Tool=action("topic_item_move","Move one exact item between Topics after checking the current assignment.",false);
        const SPLIT: Tool=action("topic_split","Move selected items out of a source Topic into a new Topic.",false);
        match self {Self::Update=>&UPDATE,Self::Merge=>&MERGE,Self::Move=>&MOVE,Self::Split=>&SPLIT}
    }
}
const TOPIC_DIRECT: &[Tool]=&[
    Tool{name:"topic_create",description:"Create a global Topic.",default:State::Enabled,conversation:false},
    Tool{name:"topic_list",description:"List Topics and monthly activity for the agent.",default:State::Enabled,conversation:false},
    Tool{name:"topic_items_list",description:"List authorized items linked to a Topic.",default:State::Enabled,conversation:false},
];

#[derive(Clone,Copy,Debug,Eq,PartialEq)]
pub(crate) enum ServiceChange {
    File(FileChange),
    Topic(TopicChange),
    Lab(LabChange),
    Calendar(calendar::Change),
    Goal(GoalChange),
    Skill(SkillChange),
    PdfPage,
    GenerateImage,
    Generation(MediaOperation),
    AnalysisCancel,
    AnalysisStart,
    DocumentShare,
    Process(ProcessChange),
    TestAccount,
    TestService,
    RefreshCatalogue,
    AudioMessage,
    Add,
    Edit,
    Remove,
    Defaults,
    Global,
    Create,
    Delete,
    Function,
    RemoveParam,
    Params,
    Update,
}
impl ServiceChange {
    pub(crate) fn service_code(self) -> &'static str {
        match self {
            Self::Skill(op) if op.auxiliary()=>FILE_SHARING,
            Self::Skill(_) => "skills",
            Self::Topic(_) => "topic",
            Self::File(_) => FILE_SHARING,
            Self::Lab(_) => "lab",
            Self::AudioMessage => "chat",
            Self::Calendar(_) => "calendar",
            Self::Goal(_) => "goal",
            Self::Process(_) => "process",
            Self::PdfPage | Self::GenerateImage | Self::Generation(_) => "multimedia",
            Self::DocumentShare | Self::AnalysisStart | Self::AnalysisCancel => "document",
            _ => super::service_catalogue::CODE,
        }
    }
    pub(crate) const ALL: [Self; 95] = [
        Self::AudioMessage,
        Self::Generation(MediaOperation::SoundGenerate),
        Self::Generation(MediaOperation::MusicGenerate),
        Self::GenerateImage,
        Self::PdfPage,
        Self::File(FileChange::Copy),
        Self::File(FileChange::Write),Self::File(FileChange::Edit),Self::File(FileChange::Append),Self::File(FileChange::Rename),
        Self::Lab(LabChange::CancelOperation),
        Self::Lab(LabChange::GenerateDataset),
        Self::Lab(LabChange::StartCampaign),
        Self::Lab(LabChange::CancelCampaign),
        Self::Lab(LabChange::ProcessDataset),
        Self::Topic(TopicChange::Move), Self::Topic(TopicChange::Split),
        Self::Topic(TopicChange::Update), Self::Topic(TopicChange::Merge),
        Self::Lab(LabChange::Create),
        Self::Lab(LabChange::Content),
        Self::Lab(LabChange::WorkAdd),
        Self::Lab(LabChange::WorkRemove),
        Self::Lab(LabChange::WorkDiagnoses),
        Self::Lab(LabChange::CancelRun),
        Self::Lab(LabChange::DeleteRun),
        Self::Lab(LabChange::Review),
        Self::Lab(LabChange::Update),
        Self::Lab(LabChange::CaseUpdate),
        Self::Lab(LabChange::Clone),
        Self::Lab(LabChange::Delete),
        Self::Lab(LabChange::TopicImport),
        Self::Lab(LabChange::SourceImport),
        Self::Lab(LabChange::CaseCreate),
        Self::Lab(LabChange::Restore),
        Self::Lab(LabChange::Duplicate),
        Self::Lab(LabChange::CaseDelete),
        Self::Goal(GoalChange::Complete),
        Self::Calendar(calendar::Change::Create),
        Self::Calendar(calendar::Change::Action),
        Self::Calendar(calendar::Change::Update),
        Self::Calendar(calendar::Change::Delete),
        Self::Goal(GoalChange::Update),
        Self::Goal(GoalChange::Tracking),
        Self::Goal(GoalChange::Delete),
        Self::Goal(GoalChange::Create),
        Self::Goal(GoalChange::Pause),
        Self::Goal(GoalChange::Resume),
        Self::Goal(GoalChange::RunNow),
        Self::Skill(SkillChange::MoveFile),Self::Skill(SkillChange::DeleteFile),
        Self::Skill(SkillChange::Delete),
        Self::Skill(SkillChange::Release),
        Self::Skill(SkillChange::Rename),
        Self::Skill(SkillChange::Enable),
        Self::Skill(SkillChange::Assign),
        Self::Skill(SkillChange::Category),
        Self::AnalysisCancel,
        Self::AnalysisStart,
        Self::DocumentShare,
        Self::Process(ProcessChange::Analyze),
        Self::Process(ProcessChange::AdminAnalyze),
        Self::Process(ProcessChange::Refresh),
        Self::Process(ProcessChange::Retry),
        Self::Process(ProcessChange::AdminRetry),
        Self::Process(ProcessChange::DeleteRun),
        Self::Process(ProcessChange::Sync),
        Self::Process(ProcessChange::Signal),
        Self::Process(ProcessChange::Control),
        Self::Process(ProcessChange::Cancel),
        Self::Process(ProcessChange::AdminCancel),
        Self::Process(ProcessChange::Start),
        Self::Process(ProcessChange::AdminStart),
        Self::Process(ProcessChange::New),
        Self::Process(ProcessChange::Save),
        Self::Process(ProcessChange::Restore),
        Self::Process(ProcessChange::Archive),
        Self::Process(ProcessChange::Share),
        Self::Process(ProcessChange::Create),
        Self::Process(ProcessChange::Edit),
        Self::Process(ProcessChange::Delete),
        Self::TestAccount,
        Self::TestService,
        Self::RefreshCatalogue,
        Self::Add,
        Self::Edit,
        Self::Remove,
        Self::Defaults,
        Self::Global,
        Self::Create,
        Self::Delete,
        Self::Function,
        Self::RemoveParam,
        Self::Params,
        Self::Update,
    ];
    pub(crate) fn account(self) -> Option<Reference> {
        Some(match self {
            Self::Add | Self::Edit | Self::Remove | Self::Global | Self::Defaults => return None,
            Self::TestAccount
            | Self::TestService
            | Self::RefreshCatalogue
            | Self::AudioMessage
            | Self::Calendar(_)
            | Self::Goal(_) | Self::Topic(_) | Self::Lab(_) | Self::Skill(_)
            | Self::Process(_)
            | Self::File(_) | Self::PdfPage | Self::GenerateImage | Self::Generation(_) | Self::DocumentShare | Self::AnalysisStart | Self::AnalysisCancel => return None,
            Self::Create => Reference::AccountCreate,
            Self::Delete => Reference::AccountDelete,
            Self::Function => Reference::AccountFunction,
            Self::RemoveParam => Reference::AccountRemoveParam,
            Self::Params => Reference::AccountParams,
            Self::Update => Reference::AccountUpdate,
        })
    }
    pub(crate) fn tool(self) -> &'static Tool {
        match self {
            Self::Goal(op)=>op.tool(),
            Self::Topic(op)=>op.tool(),
            Self::File(op)=>op.tool(),
            Self::Lab(op)=>op.tool(),
            Self::AudioMessage => &AUDIO_MESSAGE,
            Self::Calendar(op) => op.tool(),
            Self::Skill(op) => op.tool(),
            Self::Process(op) => op.tool(),
            Self::DocumentShare => &Tool {
                name: "document_share",
                description: "Change one direct grant on an agent-owned native text Document. Pass one agent_id, user_id or team_id from document_sharing, or recipient=requester for your root Work. Access defaults to edit for explicit IDs and read for requester. Pass expected_lock_version from document_sharing.",
                default: State::Ask,
                conversation: false,
            },
            Self::PdfPage => &Tool {
                name: "image_from_pdf",
                description: "Render one physical page of a readable PDF to a private PNG. Use destination file:// and a 1-based page. Rendered at 144 dpi when memory permits. Never overwrites the original.",
                default: State::Ask,
                conversation: false,
            },
            Self::AnalysisStart => &Tool {
                name:"document_analyze",
                description: "Analyze a text document:// (optionally specify a revision), a published chat:// PDF, a plain text or PDF document attachment or your own file:// text or PDF in bounded batches. The final synthesis also consumes one call. Poll document_analysis_get for the answer.",
                default: State::Ask,
                conversation: false,
            },
            Self::Generation(MediaOperation::SoundGenerate) => &Tool {
                name: "sound_generate",
                description: "Generate sound effects or ambient audio in file://. Poll multimedia_get_run for the resulting files. Reuse invocation_key only to retry the same invocation.",
                default: State::Ask,
                conversation: false,
            },
            Self::Generation(MediaOperation::MusicGenerate) => &Tool {
                name: "music_generate",
                description: "Compose music in file:// with the configured specialist. For a composition plan, give global direction in prompt and section timings in milliseconds. Poll multimedia_get_run for the files. Reuse invocation_key only to retry the same invocation.",
                default: State::Ask,
                conversation: false,
            },
            Self::Generation(_) => unreachable!("media analysis is not a generation action"),
            Self::GenerateImage => &Tool {
                name:"image_generate",
                description:"Generate or edit a private image with your configured model. Use destination file:// and optional readable image attachments. For 4K UHD pass width=3840 and height=2160. Swap them for portrait or set both to 4096 for a square. Native sizes depend on the model. Report the returned URI and actual dimensions. Never present an upscaled image as native 4K.",
                default: State::Ask,
                conversation: false,
            },
            Self::AnalysisCancel => &Tool {
                name: "document_analysis_cancel",
                description: "Cancel a document analysis in your delegated Document scope. Completed batches are retained and pending inference is stopped.",
                default: State::Ask,
                conversation: false,
            },
            Self::Add => &Tool {
                name: "service_create",
                description: "Create a custom local Service with code, label, description, icon and optional connection schema. No remote endpoints or literal credential defaults.",
                default: State::Ask,
                conversation: false,
            },
            Self::Edit => &Tool {
                name: "service_update",
                description: "Edit only the label, description or icon of a custom local Service with the current version.",
                default: State::Ask,
                conversation: false,
            },
            Self::Remove => &Tool {
                name: "service_delete",
                description: "Delete a custom local Service with no accounts or dependencies. Requires the exact current version.",
                default: State::Ask,
                conversation: false,
            },
            Self::TestAccount => &Tool {
                name: "service_connection_test",
                description: "Inspect the external MCP catalogue of your own active connection on a saved, unauthenticated, constant endpoint. Remote metadata is untrusted.",
                default: State::Ask,
                conversation: false,
            },
            Self::RefreshCatalogue => &Tool {
                name: "service_catalog_refresh",
                description: "Refresh tool catalogues and search for one service_code or a list of agent_ids within your scope. Retry failed_agent_ids and remaining_agent_ids after a partial refresh.",
                default: State::Ask,
                conversation: false,
            },
            Self::TestService => &Tool {
                name: "service_mcp_test",
                description: "Inspect the external MCP tools of a stored Service on a constant unauthenticated endpoint with an active account. Remote metadata is untrusted.",
                default: State::Ask,
                conversation: false,
            },
            Self::Defaults => &Tool {
                name: "service_global_params_set",
                description: "Patch inherited non-secret parameters of an optional Service. Each entry uses value, clear or forced. Requires a current version and human approval.",
                default: State::Ask,
                conversation: false,
            },
            Self::Global => &Tool {
                name: "service_function_set",
                description: "Set a global native capability state without changing local overrides. Requires an exact current Service version.",
                default: State::Ask,
                conversation: false,
            },
            Self::Create => &Tool {
                name: "service_connection_create",
                description: "Create an inactive connection for an existing agent/Tool pair. Requires the Tool expected_version. Existing pairs return conflict; read the pair to reconcile.",
                default: State::Ask,
                conversation: false,
            },
            Self::Delete => &Tool {
                name: "service_connection_delete",
                description: "Delete an optional connection with its local parameters and overrides, following domain FK cleanup and listener reconciliation. Inspect references with connection_get first.",
                default: State::Ask,
                conversation: false,
            },
            Self::Function => &Tool {
                name: "service_connection_function_set",
                description: "Set local default/enabled/disabled. A local override wins over the global state; default removes it. Returns the effective state and current connection version.",
                default: State::Ask,
                conversation: false,
            },
            Self::RemoveParam => &Tool {
                name: "service_connection_param_delete",
                description: "Remove one local parameter override and return its resulting inherited value, redacted if secret.",
                default: State::Ask,
                conversation: false,
            },
            Self::Params => &Tool {
                name: "service_connection_params_set",
                description: "Atomically patch local parameters. Entries use value, clear or secret_reference; omitted secrets remain unchanged. Forced globals cannot be overridden. Requires connection expected_version.",
                default: State::Ask,
                conversation: false,
            },
            Self::Update => &Tool {
                name: "service_connection_update",
                description: "Change only activation of an optional connection. Agent and Tool identity are immutable. Requires expected_version from connection_get.",
                default: State::Ask,
                conversation: false,
            },
        }
    }
}
pub(crate) const SERVICE_CONNECTION_LIST: Tool = read(
    "service_connection_list",
    "List active and inactive connections within your delegated Services scope, with exact Service code and agent ID. Filter by service_code, agent_id or active. Returns account identity only, never connection settings or secrets.",
);
const AGENT: &[Tool] = &[
    TEAM_LIST,
    TEAM_MEMBERS,
    AGENT_LIST,
    AGENT_GET,
    AGENT_OPTIONS,
    AGENT_TITLE_LIST,
    AGENT_GROUP_LIST,
    AGENT_TEAM_LIST,
    AGENT_CONNECTION_FUNCTION_LIST,
    AGENT_CONNECTION_GET,
    AGENT_CONNECTION_LIST,
    AGENT_SERVICE_LIST,
    AGENT_HARNESS_GET,
    AGENT_HARNESS_SET,
    AGENT_HARNESS_RESET,
    AGENT_HARNESS_BLOCKERS,
];
const CONTACT: &[Tool] = &[
    read(
        "contact_list",
        "List or search Contacts by name or coordinates within your delegated Contact scope. Optionally filter by owner_agent_id. Returns the owning agent, canonical contact UUIDs, identities, phone numbers and postal addresses. Use contact_get before editing a contact.",
    ),
    read(
        "contact_get",
        "Read one Contact in your delegated scope by exact canonical UUID, including its owner, name, identities and coordinates.",
    ),
    Tool {
        name: "contact_create",
        description: "Create a Contact in your address book by default, or specify owner_agent_id within your Contact scope. Supply a display_name and at least one email, phone or postal address. Search the target address book with contact_list first. Creates no user and sends no message. A saved email becomes a known contact for the address-book owner's default inbound Mail policy.",
        default: State::Enabled,
        conversation: true,
    },
    action(
        "contact_update",
        "Update a Contact's display_name within your delegated Contact scope and optionally replace its phone numbers and postal addresses. Read contact_get first. Omit coordinates to preserve them; supply the complete desired lists to replace them, or empty lists to clear them. Email and messaging identities are preserved and cannot be edited here.",
        true,
    ),
];

#[derive(Clone, Copy)]
pub(crate) enum ContactTool {
    List,
    Get,
    Create,
    Update,
}

impl ContactTool {
    pub(crate) const fn declaration(self) -> &'static Tool {
        match self {
            Self::List => &CONTACT[0],
            Self::Get => &CONTACT[1],
            Self::Create => &CONTACT[2],
            Self::Update => &CONTACT[3],
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum ContactDelegation {
    Personal,
    Team,
    All,
}

const DOCUMENTATION: &[Tool] = &[
    read(
        "documentation_catalog",
        "Discover the official Galaris documentation shipped with this installation: version, languages, domains and entrypoints. Use documentation_search for questions and file_read to verify sources.",
    ),
    read(
        "documentation_search",
        "Search official Galaris documentation and return source URIs, sections, excerpts and character offsets. Plans describe intent. Requires documentation_catalog too.",
    ),
];

#[derive(Clone, Copy)]
pub(crate) enum DocumentationTool {
    Catalogue,
    Search,
}

impl DocumentationTool {
    pub(crate) const fn declaration(self) -> &'static Tool {
        match self {
            Self::Catalogue => &DOCUMENTATION[0],
            Self::Search => &DOCUMENTATION[1],
        }
    }

    pub(crate) const fn name(self) -> &'static str {
        self.declaration().name
    }

    pub(crate) const fn description(self) -> &'static str {
        self.declaration().description
    }
}
pub(crate) const MULTIMEDIA_GET_RUN: Tool = action(
    "multimedia_get_run",
    "Read a media generation's progress and final file URIs using its run_id. Generation advances in the background.",
    false,
);

pub(crate) fn multimedia_get_run_schema() -> serde_json::Value {
    serde_json::json!({
        "type":"object",
        "properties":{"run_id":{"type":"string","format":"uuid"}},
        "required":["run_id"],
        "additionalProperties":false
    })
}

pub(crate) const MEMORY_SUMMARIZE: Tool = Tool {
    name: "memory_summarize",
    description: "In a separate turn, extract durable facts from a personal direct Chat with this agent. Use only for explicit retention. No raw transcript fallback.",
    default: State::Enabled,
    conversation: true,
};
pub(crate) const MEMORY_REMEMBER: Tool = Tool {
    name: "memory_remember",
    description: "Save one personal fact for this agent using fact={predicate,value}. Use snake_case and a short raw scalar. Never include contact coordinates. Existing identical facts are linked to the current Work.",
    default: State::Enabled,
    conversation: true,
};
pub(crate) const MEMORY_FORGET: Tool = Tool {
    name: "memory_forget",
    description: "Permanently forget one personal memory and every revision. Use the exact memory UUID. Protected items and resources managed by another source cannot be forgotten.",
    default: State::Enabled,
    conversation: true,
};
pub(crate) const MEMORY_UPCOMING:Tool=read("memory_upcoming","List upcoming memories within the configured time window, in chronological order.");
const CALENDAR: &[Tool] = &[
    read(
        "calendar_list",
        "List calendars. Use the returned id as calendar_id. For private reminders select your active personal=true agenda with writable and actions_enabled. Check its timezone. Delegated calendars run for their owner.",
    ),
    read(
        "calendar_events",
        "List bounded occurrences and report whether the local result is complete.",
    ),
    read(
        "calendar_is_available",
        "Check whether the requested window conflicts with calendar events.",
    ),
    read(
        "calendar_find_free_slots",
        "Find available intervals in a bounded window.",
    ),
    Tool {
        name: "calendar_create_event",
        description: "Create an event without invitations. Use zoned start/end and positive reminder_minutes_before for advance notice. Check next_reminder_at (UTC, null if no future alarm scheduled). This schedules a Work or linked Process, it does not confirm delivery. Reuse uid on retries.",
        default: State::Enabled,
        conversation: true,
    },
    action(
        "calendar_update_event",
        "Update an event or recurrence scope at its current revision. Check next_reminder_at for the next scheduled alarm in UTC. clear_reminder removes alarms, not separate actions or the event itself.",
        true,
    ),
    action(
        "calendar_delete_event",
        "Delete an event or cancel a recurrence scope at its current revision.",
        true,
    ),
    read(
        "calendar_event_get",
        "Read an event and its revision from the local replica.",
    ),
    read(
        "calendar_actions",
        "Read scheduled agent actions for an event.",
    ),
    action(
        "calendar_action_set",
        "Schedule a distinct follow-up or preparation on an event. Check calendar_actions first. Use negative offset_minutes before start, e.g. -1440 for 24 hours. Check next_trigger_at (UTC, null if none scheduled for this action). To change or stop it, use action_id, expected_revision and the desired active flag.",
        true,
    ),
];

const fn read(name: &'static str, description: &'static str) -> Tool {
    Tool {
        name,
        description,
        default: State::Enabled,
        conversation: true,
    }
}

const fn action(name: &'static str, description: &'static str, conversation: bool) -> Tool {
    Tool {
        name,
        description,
        default: State::Ask,
        conversation,
    }
}

pub(crate) const PROJECT: &[Tool] = &[
    read(
        "project_list",
        "Find authorized project tasks across branches, or use mine and open to see your pending tasks.",
    ),
    read(
        "project_get",
        "Read a project task by number, including its current version, history, discussion, files and time.",
    ),
    read(
        "project_catalog",
        "List task statuses, trackers, categories and available principals.",
    ),
    read(
        "project_preview",
        "Preview how moving a branch changes inherited access. Use null to preview a root.",
    ),
    action(
        "project_create",
        "Create a project task. Provide title and project_id. A subtask inherits its parent project if project_id is omitted. Omit the owner to assign yourself. Description is editorial HTML.",
        false,
    ),
    action(
        "project_edit",
        "Edit task fields at the current version. Description is editorial HTML. Use null to remove optional dates or category.",
        false,
    ),
    action(
        "project_transition",
        "Change a leaf status and progress. Only its owner can close a completed leaf.",
        false,
    ),
    action(
        "project_move",
        "Move a task branch after project_preview. Use null to make it a root.",
        false,
    ),
    action(
        "project_transfer",
        "Transfer ownership to one user or agent.",
        false,
    ),
    action(
        "project_share",
        "Replace direct grants and access level. Inherited access remains live.",
        false,
    ),
    action(
        "project_comment",
        "Post an editorial HTML comment and optional File Share URIs.",
        false,
    ),
    action(
        "project_attach",
        "Attach a File Share URI to the task description. Source rights apply.",
        false,
    ),
    action(
        "project_time",
        "Record time spent in minutes with the date and optional comment.",
        false,
    ),
    action(
        "project_archive",
        "Archive or restore a task and recalculate its ancestors.",
        false,
    ),
    action(
        "project_link",
        "Add one reciprocal relation to another authorized task.",
        false,
    ),
    action(
        "project_unlink",
        "Remove a task relation using its current direction.",
        false,
    ),
    action(
        "project_configure",
        "Create, rename, reorder or archive a shared catalogue value with configuration permission.",
        false,
    ),
];

pub(crate) async fn enabled_project_tools(
    db: &mut Transaction<'_, Postgres>,
    agent_id: i32,
) -> Result<Vec<&'static Tool>, InferenceError> {
    lock_active_manager(db, agent_id).await?;
    lock_internal_execute(db).await?;
    let (service, connection) = lock_native_account(db, agent_id, "project").await?;
    let tools: Vec<_> = PROJECT.iter().collect();
    let policies = tool_policies(db, service, Some(connection), &tools).await?;
    Ok(tools.into_iter().zip(policies).filter_map(|(tool, grant)| {
        (grant.effective_state == State::Enabled).then_some(tool)
    }).collect())
}

pub(crate) async fn project_offer(
    db: &mut Transaction<'_, Postgres>,
    agent: i32,
    tool: &Tool,
    approval: &mut ConversationApproval,
) -> Result<(i32, i32), InferenceError> {
    lock_active_manager(db, agent).await?;
    lock_internal_execute(db).await?;
    let pair = lock_native_account(db, agent, "project").await?;
    approval.check(db, pair.0, pair.1, tool).await?;
    Ok(pair)
}

pub(crate) async fn authorize_project(
    db: &mut Transaction<'_, Postgres>,
    agent_id: i32,
    action: &str,
    approved_connection: Option<i32>,
) -> Result<i32, InferenceError> {
    let manager = lock_active_manager(db, agent_id).await?;
    lock_internal_execute(db).await?;
    let tool = PROJECT
        .iter()
        .find(|t| t.name.strip_prefix("project_") == Some(action))
        .ok_or(InferenceError::Forbidden)?;
    let (service, connection) = lock_native_account(db, agent_id, "project").await?;
    let grant = policy(db, service, connection, tool.capability()).await?;
    match grant.effective_state {
        State::Enabled => Ok(manager),
        State::Ask if approved_connection == Some(connection) => Ok(manager),
        _ => Err(InferenceError::Forbidden),
    }
}

pub(crate) fn for_configuration(
    code: &str,
    calendar_configured: bool,
) -> impl Iterator<Item = &'static Tool> {
    for_service(code, calendar_configured)
        .chain((code == "project").then_some(PROJECT).into_iter().flatten())
}

pub(crate) fn for_service(
    code: &str,
    calendar_configured: bool,
) -> impl Iterator<Item = &'static Tool> {
    (code == "process")
        .then_some(&PROCESS_START)
        .into_iter()
        .chain((code=="goal").then_some(&ASK_REFERRER))
        .chain((code == "browser").then_some(&search::SEARCH_WEB))
        .chain(browser::TOOLS.iter().filter(move |_| code == "browser"))
        .chain((code == "console").then_some(&console::STATUS))
        .chain(console::Operation::ALL.into_iter().filter(move |_| code == "console").map(console::Operation::tool))
        .chain(ReviewOperation::ALL.into_iter().filter(move |_|code=="goal").map(ReviewOperation::tool))
        .chain((code=="process").then_some(&PROCESS_COMPLETE))
        .chain((code=="process").then_some(&PROCESS_QUESTION))
        .chain((code=="process").then_some(&PROCESS_PENDING))
        .chain((code=="process").then_some(&PROCESS_PREPARE))
        .chain((code=="process").then_some(&PROCESS_CHAT_START))
        .chain((code=="process").then_some(&PROCESS_RESPOND))
        .chain(
            (code == "process")
                .then_some(ProcessRead::ALL)
                .into_iter()
                .flatten()
                .map(ProcessRead::tool),
        )
        .chain(
            Inspection::ALL.into_iter().filter(move |op|op.service()==code)
                .map(Inspection::tool),
        )
        .chain((code=="topic").then_some(TOPIC_DIRECT).into_iter().flatten())
        .chain((code == "document").then_some([
            DocumentRead::List, DocumentRead::Compare, DocumentRead::Sharing, DocumentRead::Chart,
        ]).into_iter().flatten().map(DocumentRead::tool))
        .chain((code == "document").then_some(&ANALYSIS_GET))
        .chain((code == "document").then_some(&DOCUMENT_SHOW))
        .chain(
            (code == "work")
                .then_some(WorkControl::ALL)
                .into_iter()
                .flatten()
                .map(WorkControl::tool),
        )
        .chain(
            (code == "lab")
                .then_some(LabRead::ALL)
                .into_iter()
                .flatten()
                .map(LabRead::tool),
        )
        .chain((code == "work").then_some(&WORK_LIST))
        .chain((code == "work").then_some(&WORK_RUN))
        .chain((code == "chat").then_some([
            &PEER_MESSAGE, &CHAT_CHOICE, &ROOMS, &CHAT_DIRECTORY, &HISTORY,
            &ROOM_FILE, &DIRECT_FILE, &ROOM_MESSAGE, &REPOSITORY_SHOW,
            &SCREENSHOT, &VOICE_LIST, &VOICE_STOP, &VOICE_START,
        ]).into_iter().flatten())
        .chain((code == "work").then_some(&WORK_GET))
        .chain((code == "memory").then_some(&MEMORY_UPCOMING))
        .chain((code == "memory").then_some(&MEMORY_FORGET))
        .chain((code == "memory").then_some(&MEMORY_REMEMBER))
        .chain((code == "memory").then_some(&MEMORY_SUMMARIZE))
        .chain((code == "work").then_some(&WORK_UPDATE))
        .chain((code == "skills").then_some(&SKILLS_LIST))
        .chain((code == "skills").then_some(&SKILL_READ))
        .chain(
            (code == "calendar" || calendar_configured)
                .then_some(CALENDAR)
                .into_iter()
                .flatten(),
        )
        .chain((code == "agent").then_some(AGENT).into_iter().flatten())
        .chain(
            (code == "agent")
                .then_some(references::TOOLS)
                .into_iter()
                .flatten(),
        )
        .chain((code == super::service_catalogue::CODE).then_some(&SERVICES_LIST))
        .chain((code == super::service_catalogue::CODE).then_some(&SERVICE_LIST))
        .chain((code == super::service_catalogue::CODE).then_some(&SERVICE_GET))
        .chain((code == super::service_catalogue::CODE).then_some(&SERVICE_CONNECTION_LIST))
        .chain(
            ServiceChange::ALL
                .into_iter()
                .filter(move |op| {
                    op.service_code() == code && !matches!(op, ServiceChange::Calendar(_)) && *op != ServiceChange::Process(ProcessChange::Start)
                })
                .map(ServiceChange::tool),
        )
        .chain(
            (code == super::service_catalogue::CODE)
                .then_some(ServiceRead::ALL)
                .into_iter()
                .flatten()
                .map(ServiceRead::tool),
        )
        .chain((code == "contact").then_some(CONTACT).into_iter().flatten())
        .chain(
            (code == GALARIS)
                .then_some(DOCUMENTATION)
                .into_iter()
                .flatten(),
        )
        .chain((code == FILE_SHARING).then_some(&FILE_CREATE))
        .chain((code == FILE_SHARING).then_some(&FILE_TO_PDF))
        .chain((code == "multimedia").then_some(&IMAGE_READ))
        .chain((code == "multimedia").then_some(&AUDIO_TRANSCRIBE))
        .chain((code == "multimedia").then_some(&AUDIO_LISTEN))
        .chain((code == "multimedia").then_some(&VIDEO_READ))
        .chain((code == FILE_SHARING).then_some(DocumentRead::Query.tool()))
        .chain((code == FILE_SHARING).then_some(DocumentRead::Schemes.tool()))
        .chain((code == FILE_SHARING).then_some(DocumentRead::Search.tool()))
        .chain((code == FILE_SHARING).then_some(&FILE_READ))
        .chain((code == FILE_SHARING).then_some(&FILE_INFO))
        .chain((code == FILE_SHARING).then_some(&FILE_LIST))
}

/// Bind exactly one active account. The parent's shared lock serializes with
/// Connection's policy writers, including insertion of a previously absent rule.
/// A durable principal may only resume with exactly the built-in profile
/// and no account-specific parameters. Read parameters after both parent
/// locks have been obtained, including when a configuration writer waited.
pub(crate) async fn lock_bare_account(
    db: &mut PgConnection,
    agent: i32,
    service: Option<i32>,
    connection: Option<i32>,
    code: &str,
) -> Result<Option<bool>, sqlx::Error> {
    let Some(can_disable) = sqlx::query_scalar(
        "SELECT s.can_disable FROM public.services s
         JOIN public.connections c ON c.service_id=s.id AND c.id=$2 AND c.agent_id=$3 AND c.active
         WHERE s.id=$1 AND s.code=$4
         AND COALESCE(s.mcp_config,'null'::jsonb)='null'::jsonb
         AND COALESCE(s.rest_config,'null'::jsonb)='null'::jsonb
         AND COALESCE(s.file_share_config,'null'::jsonb)='null'::jsonb
         AND COALESCE(s.messenger_config,'null'::jsonb)='null'::jsonb
         AND COALESCE(s.mail_config,'null'::jsonb)='null'::jsonb
         AND COALESCE(s.calendar_config,'null'::jsonb)='null'::jsonb
         AND COALESCE(s.listener_config,'null'::jsonb)='null'::jsonb
         AND COALESCE(s.work_config,'null'::jsonb)='null'::jsonb
         AND s.connection_schema IN ('{}'::jsonb,'{\"params\":{}}'::jsonb)
         AND COALESCE(s.global_params,'null'::jsonb) IN ('null'::jsonb,'{}'::jsonb)
         FOR SHARE OF s,c",
    )
    .bind(service)
    .bind(connection)
    .bind(agent)
    .bind(code)
    .fetch_optional(&mut *db)
    .await? else {
        return Ok(None);
    };
    let parameter = sqlx::query_scalar::<_, bool>(
        "SELECT true FROM public.connection_params WHERE connection_id=$1
         AND param_value IS NOT NULL AND param_value<>'' LIMIT 1 FOR SHARE",
    )
    .bind(connection)
    .fetch_optional(db)
    .await?;
    Ok(parameter.is_none().then_some(can_disable))
}

pub(super) async fn lock_native_account(
    db: &mut Transaction<'_, Postgres>,
    agent_id: i32,
    code: &str,
) -> Result<(i32, i32), InferenceError> {
    if let Some(account) = catalogue::account(db, agent_id, code) {
        return account.ok_or(InferenceError::Forbidden);
    }
    let Some(service_id) = super::management_read::lock_by_code(db, code)
        .await
        .map_err(|_| InferenceError::Storage)?
    else {
        catalogue::remember_account(db, agent_id, code, None);
        return Err(InferenceError::Forbidden);
    };
    let accounts: Vec<i32> = sqlx::query_scalar(
        "SELECT id FROM public.connections WHERE service_id=$1 AND agent_id=$2 AND active
         ORDER BY id LIMIT 2 FOR SHARE",
    )
    .bind(service_id)
    .bind(agent_id)
    .fetch_all(&mut **db)
    .await
    .map_err(|_| InferenceError::Storage)?;
    let account = match accounts.as_slice() {
        [connection] => Some((service_id, *connection)),
        _ => None,
    };
    catalogue::remember_account(db, agent_id, code, account);
    account.ok_or(InferenceError::Forbidden)
}

/// Skills delegates management through a single active account. Keep the
/// live agent, Service and matching accounts locked for the whole operation.
pub(crate) async fn lock_skill_account(
    db: &mut Transaction<'_, Postgres>,
    agent: i32,
) -> Result<Option<i32>, sqlx::Error> {
    let accounts: Vec<i32> = sqlx::query_scalar(
        "SELECT c.id FROM public.agents a
         JOIN public.connections c ON c.agent_id=a.id AND c.active
         JOIN public.services s ON s.id=c.service_id AND s.code='skills'
         WHERE a.id=$1 AND a.deleted_at IS NULL
         ORDER BY c.id LIMIT 2 FOR SHARE OF a,c,s",
    )
    .bind(agent)
    .fetch_all(&mut **db)
    .await?;
    Ok(match accounts.as_slice() {
        [id] => Some(*id),
        _ => None,
    })
}

pub(crate) async fn policy<'a>(
    db: &mut Transaction<'_, Postgres>,
    service_id: i32,
    connection_id: i32,
    capability: Capability<'a>,
) -> Result<capabilities::Resolution<'a>, InferenceError> {
    if let Some(policy) = catalogue::policy(db, (service_id, connection_id), capability).await? {
        return Ok(policy);
    }
    capabilities::resolve(db, connection_id, service_id, capability)
        .await
        .map_err(policy_error)
}

fn policy_error(error: capabilities::Error) -> InferenceError {
    match error {
        capabilities::Error::Storage(_) => InferenceError::Storage,
        capabilities::Error::Invalid | capabilities::Error::Missing => InferenceError::Forbidden,
    }
}

pub(crate) async fn tool_policies(
    db: &mut PgConnection,
    service: i32,
    connection: Option<i32>,
    tools: &[&Tool],
) -> Result<Vec<capabilities::Resolution<'static>>, InferenceError> {
    let capabilities: Vec<_> = tools.iter().map(|tool| tool.capability()).collect();
    capabilities::tool_policies(db, service, connection, &capabilities)
        .await
        .map_err(policy_error)
}

async fn require_all(
    db: &mut PgConnection,
    service: i32,
    connection: i32,
    tools: &[&Tool],
) -> Result<(), InferenceError> {
    let grants = tool_policies(db, service, Some(connection), tools).await?;
    grants.iter().all(|grant| grant.effective_state == State::Enabled)
        .then_some(()).ok_or(InferenceError::Forbidden)
}

/// Read overrides after acquiring all parent locks. A missing override on
/// one locked account must never inherit a sibling's state.
async fn account_states(
    db: &mut PgConnection,
    accounts: &[(i32, i32)],
    tool: &Tool,
) -> Result<std::collections::BTreeMap<i32, State>, InferenceError> {
    let mut overrides = std::collections::BTreeMap::new();
    for (id, local, _, _, state) in
        capabilities::account_policies(db, accounts, Some(Kind::Tool), Some(tool.name))
            .await
            .map_err(|_| InferenceError::Storage)?
    {
        let pair = overrides.entry(id).or_insert((None, None));
        if local {
            pair.0 = Some(state);
        } else {
            pair.1 = Some(state);
        }
    }
    Ok(accounts.iter().map(|&(id, _)| {
        let (local, global) = overrides.remove(&id).unwrap_or_default();
        (id, capabilities::project(tool.capability(), local, global, 0).effective_state)
    }).collect())
}

pub(super) async fn lock_active_manager(
    db: &mut Transaction<'_, Postgres>,
    agent_id: i32,
) -> Result<i32, InferenceError> {
    if let Some(manager) = catalogue::manager(db, agent_id) {
        return manager.ok_or(InferenceError::Forbidden);
    }
    let manager = crate::app::agent::lock_active_manager(db, agent_id)
        .await
        .map_err(|_| InferenceError::Storage)?;
    catalogue::remember_manager(db, agent_id, manager);
    manager.ok_or(InferenceError::Forbidden)
}

/// The internal harness reads assigned packages directly, without a
/// Services account. Guidance cannot grant any Service capability.
pub(crate) async fn skill_access(
    db: &mut Transaction<'_, Postgres>,
    agent_id: i32,
) -> Result<(), InferenceError> {
    lock_skill_owner(db, agent_id).await.map(|_| ())
}

async fn lock_skill_owner(
    db: &mut Transaction<'_, Postgres>,
    agent: i32,
) -> Result<i32, InferenceError> {
    let owner = lock_active_manager(db, agent).await?;
    lock_internal_execute(db).await?;
    Ok(owner)
}

pub(crate) async fn skill_service_access(
    db: &mut Transaction<'_, Postgres>,
    agent: i32,
    tool: &'static Tool,
) -> Result<(i32, (i32, i32)), InferenceError> {
    if !matches!(tool.name, "skills_list" | "skill_read") {
        return Err(InferenceError::Forbidden);
    }
    let owner = lock_skill_owner(db, agent).await?;
    let (service, connection) = lock_native_account(db, agent, "skills").await?;
    require_enabled(db, service, connection, tool).await?;
    Ok((owner, (service, connection)))
}

pub(crate) async fn lock_internal_execute(
    db: &mut Transaction<'_, Postgres>,
) -> Result<(), InferenceError> {
    if let Some(allowed) = catalogue::execute(db) {
        return allowed.then_some(()).ok_or(InferenceError::Forbidden);
    }
    let result = check_internal_execute(db).await;
    if matches!(result, Ok(()) | Err(InferenceError::Forbidden)) {
        catalogue::remember_execute(db, result.is_ok());
    }
    result
}

async fn check_internal_execute(
    db: &mut Transaction<'_, Postgres>,
) -> Result<(), InferenceError> {
    // The native tool mount uses the internal execution policy independently
    // of the driver's permission to admit a model call.
    let runtime_policy = load_for_execution(db, "internal")
        .await
        .map_err(|error| match error {
            ReadError::Database(_) => InferenceError::Storage,
            ReadError::InvalidStoredPolicy => InferenceError::Forbidden,
        })?;
    if runtime_policy.disabled_capabilities.contains("execute") {
        return Err(InferenceError::Forbidden);
    }
    Ok(())
}

/// A tool policy allows an operation, not access to another address book.
/// Return the live connection-local delegation for Contact to enforce on each call.
pub(crate) async fn contact_delegation(
    db: &mut Transaction<'_, Postgres>,
    agent_id: i32,
    tool: ContactTool,
) -> Result<(i32, i32, ContactDelegation), InferenceError> {
    lock_active_manager(db, agent_id).await?;
    lock_internal_execute(db).await?;
    let (service, connection) = lock_native_account(db, agent_id, "contact").await?;
    require_enabled(db, service, connection, tool.declaration()).await?;
    match local_management_scope(db, connection).await?.as_deref() {
        None | Some("personal") => Ok((service, connection, ContactDelegation::Personal)),
        Some("team") => Ok((service, connection, ContactDelegation::Team)),
        Some("all") => Ok((service, connection, ContactDelegation::All)),
        Some(_) => Err(InferenceError::Forbidden),
    }
}

/// None denotes explicit global delegation. A missing, ambiguous or disabled
/// connection never removes the caller's own read access or extends it.
pub(crate) async fn resource_owners(
    tx: &mut Transaction<'_, Postgres>,
    agent: i32,
    service: &str,
) -> Result<Option<Vec<i32>>, InferenceError> {
    Ok(match resource_scope(tx, agent, service).await? {
        ResourceScope::Personal => Some(vec![agent]),
        ResourceScope::Team(ids) => Some(ids),
        ResourceScope::All => None,
    })
}

pub(crate) enum ResourceScope {
    Personal,
    Team(Vec<i32>),
    All,
}

pub(crate) async fn resource_scope(
    tx: &mut Transaction<'_, Postgres>,
    agent: i32,
    service: &str,
) -> Result<ResourceScope, InferenceError> {
    let (scope, mut ids) = sqlx::query_as::<_, (Option<String>, Vec<i32>)>(
        include_str!("resource_scope.sql"),
    )
    .bind(agent)
    .bind(service)
    .bind(MANAGEMENT_SCOPE)
    .fetch_optional(&mut **tx)
    .await
    .map_err(|_| InferenceError::Storage)?
    .ok_or(InferenceError::Forbidden)?;
    Ok(match scope.as_deref() {
        Some("all") => ResourceScope::All,
        Some("team") => {
            if let Err(index) = ids.binary_search(&agent) {
                ids.insert(index, agent);
            }
            ResourceScope::Team(ids)
        }
        _ => ResourceScope::Personal,
    })
}

/// The console caller already checked the target Agent. Lock the unique
/// active account and its local delegation without assuming an agent runtime.
pub(crate) async fn lock_local_scope(
    db: &mut PgConnection,
    agent: i32,
    service: &str,
) -> Result<Option<String>, sqlx::Error> {
    Ok(sqlx::query_scalar::<_, Option<String>>(
        "WITH active AS MATERIALIZED (
            SELECT c.id FROM public.connections c JOIN public.services s ON s.id=c.service_id
            WHERE c.agent_id=$1 AND c.active AND s.code=$2 LIMIT 2 FOR SHARE OF c,s
         )
         SELECT p.param_value FROM active a JOIN public.connection_params p ON p.connection_id=a.id
         WHERE (SELECT count(*) FROM active)=1 AND p.param_name=$3 FOR SHARE OF p",
    )
    .bind(agent)
    .bind(service)
    .bind(MANAGEMENT_SCOPE)
    .fetch_optional(db)
    .await?
    .flatten())
}

/// A discovery hint. The write path still locks and resolves the exact scope.
pub(crate) async fn has_management_scope(
    db: &mut PgConnection,
    agent: i32,
    service: &str,
) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT count(*)=1 AND coalesce(bool_and(p.param_value IN ('personal','team','all')),false)
         FROM public.connections c JOIN public.services s ON s.id=c.service_id
         LEFT JOIN public.connection_params p ON p.connection_id=c.id AND p.param_name=$3
         WHERE c.active AND c.agent_id=$1 AND s.code=$2",
    )
    .bind(agent)
    .bind(service)
    .bind(MANAGEMENT_SCOPE)
    .fetch_one(db)
    .await
}

/// Management delegation is connection-local. Globals are never an authority.
pub(crate) async fn local_management_scope(
    db: &mut Transaction<'_, Postgres>,
    connection: i32,
) -> Result<Option<String>, InferenceError> {
    if let Some(scope) = catalogue::scope(db, connection) {
        return Ok(scope);
    }
    let scope = sqlx::query_scalar::<_, Option<String>>(
        "SELECT param_value FROM public.connection_params
         WHERE connection_id=$1 AND param_name=$2 FOR SHARE",
    )
    .bind(connection)
    .bind(MANAGEMENT_SCOPE)
    .fetch_optional(&mut **db)
    .await
    .map(Option::flatten)
    .map_err(|_| InferenceError::Storage)?;
    catalogue::remember_scope(db, connection, &scope);
    Ok(scope)
}

/// Public native MCP has no action receipt to authorize an Ask. Recheck this
/// in the transaction serving the result, independently of prior discovery.
pub(crate) async fn documentation_access(
    db: &mut Transaction<'_, Postgres>,
    agent_id: i32,
    tool: DocumentationTool,
) -> Result<(), InferenceError> {
    lock_active_manager(db, agent_id).await?;
    lock_internal_execute(db).await?;
    require_documentation_policies(db, agent_id, tool).await.map(|_| ())
}

/// Read admission for an existing analysis. The Catalogue controls direct
/// source metadata independently of MCP file_read or tool execution.
pub(crate) async fn documentation_source_access(
    db: &mut Transaction<'_, Postgres>,
    agent_id: i32,
) -> Result<(), InferenceError> {
    require_documentation_policies(db, agent_id, DocumentationTool::Catalogue).await.map(|_| ())
}

async fn require_documentation_policies(
    db: &mut Transaction<'_, Postgres>,
    agent_id: i32,
    tool: DocumentationTool,
) -> Result<(i32, i32), InferenceError> {
    let (service, connection) = lock_native_account(db, agent_id, GALARIS).await?;
    let catalogue = DocumentationTool::Catalogue.declaration();
    if matches!(tool, DocumentationTool::Search) {
        require_all(db, service, connection, &[catalogue, tool.declaration()]).await?;
    } else {
        require_enabled(db, service, connection, catalogue).await?;
    }
    Ok((service, connection))
}

/// Maintenance can use the configured VECTOR model only if there is at least
/// one active account with the catalog enabled. This is not a consumer grant;
/// search and source reads continue to check their own live permissions.
pub(crate) async fn documentation_index_needed(
    db: &mut PgConnection,
) -> Result<bool, capabilities::Error> {
    capabilities::any_active_enabled(
        db,
        GALARIS,
        DocumentationTool::Catalogue.declaration().capability(),
    )
    .await
}

/// Document sources remain subject to both Services. A successful search or an
/// earlier source read grants neither permission on a subsequent request.
pub(crate) async fn documentation_file_read_access(
    db: &mut Transaction<'_, Postgres>,
    agent_id: i32,
) -> Result<(), InferenceError> {
    documentation_access(db, agent_id, DocumentationTool::Catalogue).await?;
    let (service, connection) = lock_native_account(db, agent_id, FILE_SHARING).await?;
    require_enabled(db, service, connection, &FILE_READ).await
}

/// Root navigation needs the exact File Share function even without access to
/// Documentation. Only a live Catalogue grant reveals the Documentation child
/// or admits calls on its URIs. Lock Galaris before File Share, as for file_read.
pub(crate) async fn documentation_file_navigation_access(
    db: &mut Transaction<'_, Postgres>,
    agent_id: i32,
    tool: DocumentationFileNavigation,
) -> Result<bool, InferenceError> {
    lock_active_manager(db, agent_id).await?;
    lock_internal_execute(db).await?;
    let catalogue =
        match require_documentation_policies(db, agent_id, DocumentationTool::Catalogue).await {
            Ok(_) => true,
            Err(InferenceError::Forbidden) => false,
            Err(error) => return Err(error),
        };
    let (service, connection) = lock_native_account(db, agent_id, FILE_SHARING).await?;
    require_enabled(db, service, connection, tool.declaration()).await?;
    Ok(catalogue)
}

/// Discovery can mark a binding as requiring a decision. This never grants
/// permission to dispatch it. Other callers only accept enabled functions.
#[derive(Default)]
pub(crate) struct ConversationApproval {
    pub available: bool,
    pub required: bool,
}
impl ConversationApproval {
    pub(crate) async fn check(&mut self, db: &mut Transaction<'_, Postgres>, service: i32,
        connection: i32, tool: &Tool) -> Result<(), InferenceError> {
        match policy(db, service, connection, tool.capability()).await?.effective_state {
            State::Enabled => Ok(()),
            State::Ask if self.available => { self.required = true; Ok(()) }
            _ => Err(InferenceError::Forbidden),
        }
    }
}

pub(crate) async fn require_enabled(
    db: &mut Transaction<'_, Postgres>,
    service: i32,
    connection: i32,
    tool: &Tool,
) -> Result<(), InferenceError> {
    let current = policy(db, service, connection, tool.capability()).await?;
    (current.effective_state == State::Enabled)
        .then_some(())
        .ok_or(InferenceError::Forbidden)
}

/// Both Services are part of the frozen account binding for file projections.
/// Navigation without a catalogue may expose only the unprivileged root.
#[derive(Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct DocumentationAccounts {
    pub(crate) primary: (i32, i32),
    catalogue: Option<(i32, i32)>,
}

pub(crate) async fn documentation_accounts(
    db: &mut Transaction<'_, Postgres>,
    agent: i32,
    name: &str,
) -> Result<DocumentationAccounts, InferenceError> {
    lock_active_manager(db, agent).await?;
    lock_internal_execute(db).await?;
    let required = if name == "documentation_search" {
        DocumentationTool::Search
    } else {
        DocumentationTool::Catalogue
    };
    let catalogue =
        match require_documentation_policies(db, agent, required).await {
            Ok(pair) => Some(pair),
            Err(InferenceError::Forbidden) => None,
            Err(error) => return Err(error),
        };
    let primary = match name {
        "documentation_catalog" | "documentation_search" => catalogue.ok_or(InferenceError::Forbidden)?,
        "file_read" | "file_info" | "file_list" => {
            let declaration = match name {
                "file_read" => &FILE_READ,
                "file_info" => &FILE_INFO,
                "file_list" => &FILE_LIST,
                _ => return Err(InferenceError::Forbidden),
            };
            let (service, connection) = lock_native_account(db, agent, FILE_SHARING).await?;
            require_enabled(db, service, connection, declaration).await?;
            (service, connection)
        }
        _ => return Err(InferenceError::Forbidden),
    };
    Ok(DocumentationAccounts { primary, catalogue })
}
pub(crate) async fn memory_account(
    tx: &mut Transaction<'_, Postgres>,
    agent: i32,
) -> Result<Option<(i32, i32)>, InferenceError> {
    memory_tool_account(tx,agent,&MEMORY_UPCOMING).await
}

pub(crate) async fn memory_tool_account(
    tx: &mut Transaction<'_, Postgres>,
    agent: i32,
    tool:&Tool,
) -> Result<Option<(i32, i32)>, InferenceError> {
    let result = async {
        lock_active_manager(tx, agent).await?;
        lock_internal_execute(tx).await?;
        let (service, connection) = lock_native_account(tx, agent, "memory").await?;
        require_enabled(
            tx,
            service,
            connection,
            tool,
        )
        .await?;
        Ok((service, connection))
    }
    .await;
    match result {
        Ok(account) => Ok(Some(account)),
        Err(InferenceError::Forbidden) => Ok(None),
        Err(error) => Err(error),
    }
}

mod files;
pub(crate) use files::FileChange;

/// Resolve the read-only Work prompt contributions in one round trip. An
/// ambiguous account or an approval requirement never grants a preview.
pub(crate) async fn dispatch_reads(
    tx: &mut Transaction<'_, Postgres>,
    agent: i32,
    requester: i32,
) -> Result<Vec<String>, sqlx::Error> {
    let rows = sqlx::query_as::<_, (String, String, Option<State>, Option<State>, Option<String>)>(
        "WITH accounts AS (
            SELECT s.code,s.id AS service,c.id,count(*) OVER (PARTITION BY s.id) AS n
            FROM services s JOIN connections c ON c.service_id=s.id AND c.active
            JOIN agents a ON a.id=c.agent_id AND a.deleted_at IS NULL
            JOIN users u ON u.id=a.user_id AND u.is_active
            WHERE a.id=$1 AND u.id=$2 AND s.code IN ('work','project','process','topic')
         )
         SELECT a.code,f.name,
           coalesce(l.state,case l.enabled when true then 'enabled' when false then 'disabled' end)::text,
           coalesce(g.state,case g.enabled when true then 'enabled' when false then 'disabled' end)::text,
           p.param_value
         FROM accounts a JOIN (VALUES ('work','work_get'),('project','project_list'),
           ('process','process_prepare'),('process','process_pending'),('topic','topic_list')) f(code,name)
           ON f.code=a.code AND a.n=1
         LEFT JOIN connection_function_state l ON l.connection_id=a.id AND l.capability_kind='tool' AND l.function_name=f.name
         LEFT JOIN service_function_state g ON g.service_id=a.service AND g.capability_kind='tool' AND g.function_name=f.name
         LEFT JOIN connection_params p ON p.connection_id=a.id AND p.param_name='services.management_scope'"
    ).bind(agent).bind(requester).fetch_all(&mut **tx).await?;
    Ok(rows.into_iter().filter_map(|(code, name, local, global, scope)| {
        if code == "work" && !matches!(scope.as_deref(), None | Some("personal" | "team" | "all")) {
            return None;
        }
        let tool = for_configuration(&code, false).find(|t| t.name == name)?;
        (capabilities::project(tool.capability(), local, global, 0).effective_state == State::Enabled)
            .then_some(name)
    }).collect())
}

use serde_json::{Map, Value};
pub(crate) use super::schema::{issue, normalize, unknown_fields};

/// Fallback for domain constraints that are not simple JSON Schema checks.
/// Only call this with a name from the mounted or registered tool catalogue.
pub(super) fn argument_hint(name: &str, arguments: &Map<String, Value>) -> String {
    if name.starts_with("contact_")
        && (arguments.contains_key("service_code")
            || arguments.contains_key("address_book_connection_id"))
    {
        let detail = match name {
            "contact_create" => {
                "Supply a provider contact_id and a complete vcard for the new card."
            }
            "contact_update" => {
                "Use the exact contact_id and ETag returned by contact_get with a complete vcard."
            }
            "contact_delete" => "Use the exact contact_id and ETag returned by contact_get.",
            _ => {
                "Use the authorized address book and a contact_id from contact_list for an individual card."
            }
        };
        return format!(
            "For CardDAV supply service_code and address_book_connection_id together. {detail} Do not switch accounts."
        );
    }
    if name == "contact_create" {
        return "Use display_name and at least one known email, coordinates.phone_numbers (objects with number) or coordinates.postal_addresses. Never invent contact details. If none are available, ask for one.".into();
    }
    if name == "search_web" {
        return "Supply a nonempty query as text. No search was sent.".into();
    }
    if name == "project_create" {
        return "Choose a writable project from project_catalog. Supply title and project_id, or title and a parent_id in that project.".into();
    }
    if name == "calendar_create_event" {
        return "Check calendar_list for the intended writable calendar_id on the same account. Supply summary, start and end in ISO 8601, with end after start. Do not guess IDs or switch calendars.".into();
    }
    if name == "file_create" && arguments.get("path").is_some_and(|path| path == "file://") {
        return "Use file:// with a separate filename and UTF-8 or base64 content. Omit document_format. Private files are immutable.".into();
    }
    if name == "file_list" {
        return "Supply uri with an authorized collection from file_schemes, such as galaris://work/ when available. Do not use a local path.".into();
    }
    if name == "file_search" {
        return "Use file:// or document://folders/ for a name, a returned Document folder for text, or the exact URI of a private text file for passages. Continue with the same uri, query and cursor.".into();
    }
    if name.starts_with("file_") && name != "file_create" && name != "file_schemes" {
        let field = if matches!(name, "file_copy" | "file_move" | "file_to_pdf") {
            "source"
        } else {
            "uri"
        };
        return format!(
            "{name} needs an exact authorized {field} from File Sharing. Reuse the returned URI unchanged, never a filename or guessed URL. Check provider capabilities in file_schemes."
        );
    }
    if name.starts_with("service_") && arguments.contains_key("expected_version") {
        return format!(
            "{name} rejected the request. Use the exact service_code and expected_version from a fresh authorized listing. Check the target account and required fields before retrying."
        );
    }
    if name == "llm_calls" {
        return "Use date_debut and date_fin in chronological order as ISO timestamps with offsets. Omit limit or use a positive integer.".into();
    }
    if name == crate::app::services::native_capabilities::PEER_MESSAGE.name {
        return "Use only an authorized recipient from the tool schema. For a peer, use agent:<ID> from agent_list with wait_for_reply=true. Never substitute a different recipient.".into();
    }
    if name == "work_get" {
        return "Pass only work_id with a visible UUID or galaris://work/<uuid> URI.".into();
    }
    if matches!(name, "work_pause" | "work_resume" | "work_cancel") {
        return "Set work_id to the UUID or galaris://work/<uuid> URI of the authorized Work."
            .into();
    }
    if let Some(hint) = discovery(name) {
        return format!("Check {name} types and required fields. {hint}");
    }
    format!(
        "Check {name} types, allowed values and resource references. Omit unused options and do not repeat the same call."
    )
}

/// Discovery is a suggestion, never a new grant. No lookup is run on behalf
/// of the model and no information about the existence of a target is leaked.
pub(super) fn discovery(name: &str) -> Option<&'static str> {
    let source = match name {
        n if n.starts_with("agent_connection_") => {
            "Check agent_connection_list for the intended agent_id and service_code. Use agent_connection_function_list for function_name."
        }
        n if n.starts_with("agent_group_") => "Use agent_group_list to check the group identifier.",
        n if n.starts_with("agent_title_") => "Use agent_title_list to check the title identifier.",
        n if n.starts_with("agent_") => {
            "Check agent_list for the authorized agent_id. Do not substitute another agent."
        }
        n if n.starts_with("calendar_") => {
            "Check calendar_list for the intended calendar_id. Use the event reference from the same authorized calendar."
        }
        n if n.starts_with("contact_") => {
            "Use contact_list for the intended address book and contact_get for its current revision."
        }
        n if n.starts_with("project_") => {
            "Use project_catalog for project_id and project_list for tasks. Check the current version with project_get before a change."
        }
        n if n.starts_with("lab_case_") => {
            "Use lab_case_list and lab_case_get for the case_id and revision in the intended dataset and mechanism."
        }
        n if n.starts_with("lab_run_") => {
            "Use lab_run_list and lab_run_get for a run_id in the same mechanism."
        }
        n if n.starts_with("lab_dataset_") => {
            "Check lab_dataset_list and lab_dataset_get for dataset_id and revision in the intended mechanism."
        }
        n if n.starts_with("lab_work_") => "Check lab_work_list for a visible work_id.",
        n if n.starts_with("lab_") => {
            "Use lab_list to check the mechanism and its available resources."
        }
        n if n.starts_with("process_admin_") => {
            "Check process_admin_list for process_id or process_admin_list_runs for run_id on the intended engine."
        }
        n if n.starts_with("process_") && n.contains("run") => {
            "Use file_list on galaris://processes/runs/ for the intended run_id."
        }
        n if n.starts_with("process_") => {
            "Use file_list on galaris://processes/ for metadata.native_code and process_history for saved revisions."
        }
        n if n.starts_with("goal_") => {
            "Use file_list on galaris://goal/ for the intended goal and its current revision."
        }
        n if n.starts_with("skill_") => {
            "Check skills_list for the intended skill_id and its current revision."
        }
        n if n.starts_with("topic_") => {
            "Check topic_list and topic_items_list for the authorized topic and item references."
        }
        n if n.starts_with("service_connection_") => {
            "Use service_connection_list to check the intended service_code and account."
        }
        n if n.starts_with("service_") => {
            "Check service_list and service_get for the exact service_code and configuration."
        }
        n if n.starts_with("document_") || n.starts_with("file_") || n.starts_with("dataset_") => {
            "Use file_schemes to check capabilities and file_list for authorized references. Reuse returned URIs unchanged."
        }
        "messenger_room_history" | "memory_summarize" | "messenger_room_send_message" => {
            "Use the intended room_id from messenger_list_rooms. A history cursor belongs to that room only."
        }
        "messenger_room_send_file" | "messenger_send_file_to_user" => {
            "Use a data:// URI produced by this Work and the exact private chat of the requester. Do not change recipients."
        }
        "image_read" | "video_read" | "audio_transcribe" | "audio_listen" => {
            "Use the exact URI of a supported file from file_schemes or file_list. Check that the corresponding media model is available."
        }
        n if n.starts_with("mail_") => {
            "Use mail_connection_status for the intended account and mail_search for message references. Do not change accounts."
        }
        "llm_call" => "Use an identifier from llm_calls in the authorized time window.",
        "incident_get" => "Use an incident_id from incidents_list.",
        _ => return None,
    };
    Some(source)
}

#[cfg(test)]
#[path = "tests/arguments/mod.rs"]
mod tests;
#[cfg(test)]
pub(crate) use tests::assert_contract;

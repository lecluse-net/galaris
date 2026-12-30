//! Adapt native calls to the declaration actually mounted for this caller.
//! Neither a provider-supplied schema nor the administrative inventory is an
//! execution contract. Domain validation and authorization still apply.
use serde_json::{Map, Value};

/// Only resolve a definition local to the mounted schema. Reference chains,
/// cycles without a data step and ambiguous alternatives are left untouched.
fn declared<'a>(root: &'a Value, schema: &'a Value) -> Option<&'a Value> {
    let Some(reference) = schema.get("$ref") else {
        return Some(schema);
    };
    let path = reference.as_str()?.strip_prefix('#')?;
    if !path.starts_with("/$defs/") && !path.starts_with("/definitions/") {
        return None;
    }
    if schema.as_object()?.keys().any(|key| {
        !matches!(
            key.as_str(),
            "$ref" | "description" | "title" | "default" | "examples"
        )
    }) {
        return None;
    }
    let field = root.pointer(path)?;
    field.get("$ref").is_none().then_some(field)
}

/// A nullable scalar often appears as either a type array or two alternatives.
/// Never pick a branch when the value could itself be a string, e.g. a locator.
fn unambiguous<'a>(root: &'a Value, schema: &'a Value) -> Option<&'a Value> {
    let schema = declared(root, schema)?;
    if schema.get("allOf").is_some() {
        return None;
    }
    if let Some(alternatives) = schema.get("anyOf").or_else(|| schema.get("oneOf")) {
        if schema.get("type").is_some() {
            return None;
        }
        let mut branches = alternatives
            .as_array()?
            .iter()
            .filter(|v| v["type"] != "null");
        let branch = declared(root, branches.next()?)?;
        if branches.next().is_some()
            || ["anyOf", "allOf", "oneOf"]
                .iter()
                .any(|key| branch.get(key).is_some())
        {
            return None;
        }
        return Some(branch);
    }
    Some(schema)
}

fn kind(schema: &Value) -> Option<&str> {
    match &schema["type"] {
        Value::String(kind) => Some(kind),
        Value::Array(types) => {
            let mut types = types.iter().filter(|t| *t != "null");
            let first = types.next()?.as_str()?;
            types.next().is_none().then_some(first)
        }
        _ => None,
    }
}

pub(crate) fn normalize(schema: &Value, arguments: &mut Map<String, Value>) {
    normalize_object(schema, schema, arguments)
}

fn normalize_object(root: &Value, schema: &Value, arguments: &mut Map<String, Value>) {
    let Some(fields) = schema["properties"].as_object() else {
        return;
    };
    for (key, value) in arguments {
        if let Some(field) = fields.get(key) {
            normalize_value(root, field, value);
        }
    }
}

fn normalize_value(root: &Value, schema: &Value, value: &mut Value) {
    let Some(field) = unambiguous(root, schema) else {
        return;
    };
    match value {
        Value::String(text) => {
            let text = text.trim();
            match kind(field) {
                // Parse directly, without rounding via f64 or accepting a
                // prefix, exponent, sign-only string or zero-padded code.
                Some("integer" | "number")
                    if let Ok(number) = text.parse::<i64>()
                        && number.to_string() == text =>
                {
                    *value = Value::from(number)
                }
                Some("number")
                    if text.contains('.')
                        && !text.contains(['e', 'E'])
                        && let Ok(parsed) = text.parse::<f64>()
                        && let Some(number) = serde_json::Number::from_f64(parsed)
                        && number.to_string() == text =>
                {
                    *value = Value::Number(number)
                }
                Some("boolean") if let Ok(flag) = text.parse::<bool>() => {
                    *value = Value::Bool(flag)
                }
                _ => {}
            }
        }
        Value::Object(object) => normalize_object(root, field, object),
        Value::Array(items) if let Some(item) = field.get("items") => {
            for value in items {
                normalize_value(root, item, value);
            }
        }
        _ => {}
    }
}

/// Do not let a domain deserializer silently discard an effect modifier.
/// Recurse only into declared, closed objects. Provider payloads and open
/// dictionaries keep their exact user-supplied contents.
pub(super) fn unknown_fields(schema: &Value, arguments: &Map<String, Value>) -> bool {
    unknown_object(schema, schema, arguments)
}

fn unknown_object(root: &Value, schema: &Value, arguments: &Map<String, Value>) -> bool {
    let closed =
        schema["additionalProperties"] == false && schema.get("patternProperties").is_none();
    arguments
        .iter()
        .any(|(name, value)| match schema["properties"].get(name) {
            Some(field) => unknown_value(root, field, value),
            None => closed,
        })
}

fn unknown_value(root: &Value, schema: &Value, value: &Value) -> bool {
    let Some(field) = unambiguous(root, schema)
        .or_else(|| declared(root, schema).filter(|field| field["properties"].is_object()))
    else {
        return false;
    };
    match value {
        Value::Object(object) => unknown_object(root, field, object),
        Value::Array(values) => field
            .get("items")
            .is_some_and(|item| values.iter().any(|entry| unknown_value(root, item, entry))),
        _ => false,
    }
}

/// Explain a rejection using only declaration keys and constraints. Never
/// interpolate argument values, unknown keys or a validator's raw error.
/// This is advice after rejection, not an extra gate on a successful call.
pub(crate) fn issue(schema: &Value, arguments: &Map<String, Value>) -> Option<String> {
    object_issue(schema, schema, arguments, "")
}

fn object_issue(
    root: &Value,
    schema: &Value,
    arguments: &Map<String, Value>,
    prefix: &str,
) -> Option<String> {
    let fields = schema["properties"].as_object()?;
    for key in schema["required"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
    {
        if fields.contains_key(key) && !arguments.contains_key(key) {
            return Some(format!("Supply the required field {prefix}{key}."));
        }
    }
    if schema["additionalProperties"] == false
        && schema.get("patternProperties").is_none()
        && arguments.keys().any(|k| !fields.contains_key(k))
    {
        return Some(if prefix.is_empty() {
            "Remove unknown fields. Use only the parameters declared for this tool.".into()
        } else {
            format!(
                "Remove unknown fields from {}.",
                prefix.trim_end_matches('.')
            )
        });
    }
    for (name, field) in fields {
        if let Some(value) = arguments.get(name)
            && let Some(message) = value_issue(root, field, value, &format!("{prefix}{name}"))
        {
            return Some(message);
        }
    }
    None
}

fn value_issue(root: &Value, schema: &Value, value: &Value, path: &str) -> Option<String> {
    let field = unambiguous(root, schema)?;
    if value.is_null()
        && (schema
            .get("anyOf")
            .or_else(|| schema.get("oneOf"))
            .and_then(Value::as_array)
            .is_some_and(|branches| branches.iter().any(|s| s["type"] == "null"))
            || field["type"]
                .as_array()
                .is_some_and(|types| types.iter().any(|v| v == "null")))
    {
        return None;
    }
    if field["enum"]
        .as_array()
        .is_some_and(|items| !items.contains(value))
        || field.get("const").is_some_and(|expected| expected != value)
    {
        if let Some(choices) = field["enum"].as_array()
            && !choices.is_empty()
            && choices.iter().all(Value::is_number)
        {
            return Some(format!("For {path}, use one of {}.", field["enum"]));
        }
        return Some(format!(
            "Use an allowed value for {path} from the tool schema."
        ));
    }
    let expected = kind(field)?;
    let valid = match expected {
        "integer" => value.is_i64() || value.is_u64(),
        "number" => value.is_number(),
        "boolean" => value.is_boolean(),
        "array" => value.is_array(),
        "object" => value.is_object(),
        "string" => value.is_string(),
        _ => return None,
    };
    if !valid {
        return Some(format!("Supply {path} as a JSON {expected}."));
    }
    if let Some(number) = value.as_f64() {
        if let Some(bound) = field["exclusiveMinimum"].as_f64()
            && number <= bound
        {
            return Some(format!(
                "Supply {path} as a JSON {expected} greater than {bound}."
            ));
        }
        if let Some(bound) = field["exclusiveMaximum"].as_f64()
            && number >= bound
        {
            return Some(format!(
                "Supply {path} as a JSON {expected} less than {bound}."
            ));
        }
        let min = field["minimum"].as_f64();
        let max = field["maximum"].as_f64();
        if min.is_some_and(|v| number < v) || max.is_some_and(|v| number > v) {
            let range = match (min, max) {
                (Some(a), Some(b)) => format!("between {a} and {b} inclusive"),
                (Some(a), None) => format!("at least {a}"),
                (_, Some(b)) => format!("at most {b}"),
                _ => return None,
            };
            return Some(format!("Supply {path} as a JSON {expected} {range}."));
        }
    }
    if let Some(text) = value.as_str() {
        if let Some(min) = field["minLength"].as_u64()
            && (text.chars().count() as u64) < min
        {
            return Some(format!("Supply at least {min} characters for {path}."));
        }
        if let Some(max) = field["maxLength"].as_u64()
            && text.chars().count() as u64 > max
        {
            return Some(format!("Use at most {max} characters for {path}."));
        }
        if field["format"] == "uuid" && uuid::Uuid::parse_str(text).is_err() {
            return Some(format!(
                "Use the exact UUID for {path} from an authorized listing."
            ));
        }
    }
    if let Some(items) = value.as_array() {
        if let Some(min) = field["minItems"].as_u64()
            && (items.len() as u64) < min
        {
            return Some(format!("Supply at least {min} items for {path}."));
        }
        if let Some(max) = field["maxItems"].as_u64()
            && items.len() as u64 > max
        {
            return Some(format!("Supply at most {max} items for {path}."));
        }
        for (index, item) in items.iter().enumerate() {
            if let Some(message) =
                value_issue(root, &field["items"], item, &format!("{path}[{index}]"))
            {
                return Some(message);
            }
        }
    }
    value
        .as_object()
        .and_then(|object| object_issue(root, field, object, &format!("{path}.")))
}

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

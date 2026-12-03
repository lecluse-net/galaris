//! Authenticate and project the local Document provider in File Share.

use axum::{
    http::{HeaderMap, StatusCode, Uri},
    response::{IntoResponse, Json, Response},
};
use galaris_agent::authorization::managed_for_read;
use galaris_database::{Error, PgConnection};
use galaris_document::{
    browser_info::{self, Info},
    browser_listing::{self as documents, Collection},
};
use galaris_file_share::browser_listing::{DocumentLocation, Entry, Listing, document_scheme};
use galaris_http::{ApplicationReads, AuthorizedRead, query_fields};
use serde_json::{Value, json};

pub(super) const BROWSER: &[&str] = &[
    "FILE_ACCESS",
    "FILE_EDIT",
    "DOCUMENT_ACCESS",
    "DATASET_READ",
    "DATASET_EDIT",
    "DATASET_ADMIN",
    "DOCUMENT_EDIT",
    "DOCUMENT_ADMIN",
    "MEMORY_ACCESS",
    "MEMORY_EDIT",
    "MEMORY_ADMIN",
    "CONTACT_ACCESS",
    "CONTACT_EDIT",
    "CODE_ACCESS",
    "CALENDAR_ACCESS",
    "CALENDAR_EDIT",
    "TOPIC_ACCESS",
    "AGENT_ACCESS",
    "AGENT_EDIT",
    "PROCESS_READ",
    "PROCESS_EDIT",
    "PROCESS_ADMIN",
    "TASK_ACCESS",
    "TASK_EDIT",
    "CONVERSATION_ACCESS",
    "CONVERSATION_CONTROL",
    "VOICE_HISTORY_ACCESS",
    "VOICE_HISTORY_CONTROL",
    "GOAL_ACCESS",
    "GOAL_EDIT",
    "SKILL_ACCESS",
    "SKILL_EDIT",
    "MAIL_ACCESS",
    "MAIL_EDIT",
];
pub(super) const DOCUMENT: &[&str] = &["DOCUMENT_ACCESS", "DOCUMENT_EDIT", "DOCUMENT_ADMIN"];
pub(super) const DATA: &[&str] = &["DATASET_READ", "DATASET_EDIT", "DATASET_ADMIN"];

pub(super) fn handles(uri: &Uri) -> bool {
    query_fields(uri.query()).get("uri").is_some_and(|uri| {
        uri.trim()
            .split_once("://")
            .is_some_and(|(scheme, _)| scheme.eq_ignore_ascii_case("document"))
    })
}

pub(super) fn detail(status: StatusCode, message: impl Into<String>) -> Response {
    (status, Json(json!({"detail":message.into()}))).into_response()
}

pub(super) fn unavailable() -> Response {
    detail(StatusCode::NOT_FOUND, "Resource unavailable")
}

pub(super) fn invalid() -> Response {
    detail(
        StatusCode::UNPROCESSABLE_ENTITY,
        "Unsupported resource operation or invalid reference",
    )
}

pub(super) fn allowed(caller: &AuthorizedRead, required: &[&str]) -> bool {
    caller
        .codes
        .iter()
        .any(|code| required.contains(&code.as_str()))
}

pub(super) async fn denied(
    db: &mut PgConnection,
    caller: &AuthorizedRead,
) -> Result<Response, Error> {
    Ok(detail(
        StatusCode::FORBIDDEN,
        caller
            .message(db, "authorize_api.errors.assertion_denied")
            .await?,
    ))
}

pub(super) async fn schemes(api: &ApplicationReads, headers: &HeaderMap, uri: Uri) -> Response {
    let fields = query_fields(uri.query());
    api.authorized_response(headers, BROWSER, |db, caller| {
        Box::pin(async move {
            let agent = match agent_id(fields.get("agent_id").map(String::as_str)) {
                Ok(agent) => agent,
                Err(error) => return Ok(validation(vec![error])),
            };
            if !managed_for_read(db, agent, caller.identity.user_id, &caller.codes).await? {
                return Ok(detail(StatusCode::NOT_FOUND, "Agent not found"));
            }
            // Only the local Document browser is advertised in this scope. No
            // external provider is queried to synthesize scheme discovery.
            let result = if allowed(&caller, DOCUMENT) || allowed(&caller, DATA) {
                vec![document_scheme()]
            } else {
                Vec::new()
            };
            Ok(Json(result).into_response())
        })
    })
    .await
}

pub(super) async fn entries(api: &ApplicationReads, headers: &HeaderMap, uri: Uri) -> Response {
    api.authorized_response(headers, BROWSER, |db, caller| {
        Box::pin(async move {
            let input = match parse(uri) {
                Ok(input) => input,
                Err(response) => return Ok(response),
            };
            let document = allowed(&caller, DOCUMENT);
            let data = allowed(&caller, DATA);
            if !document && !data {
                return denied(db, &caller).await;
            }
            if !managed_for_read(db, input.agent, caller.identity.user_id, &caller.codes).await? {
                return Ok(detail(StatusCode::NOT_FOUND, "Agent not found"));
            }
            let human = input.management.then_some(caller.identity.user_id);
            let root = matches!(
                &input.location,
                DocumentLocation::Root | DocumentLocation::Folders | DocumentLocation::Folder(_)
            );
            if !root && !document {
                return denied(db, &caller).await;
            }
            let listing = match input.location {
                DocumentLocation::Attachments(id) => {
                    let Some((entries, can_write)) =
                        documents::attachment_page(db, input.agent, &id).await?
                    else {
                        return Ok(unavailable());
                    };
                    let count = entries.len() as i64;
                    let entries = entries
                        .into_iter()
                        .skip(input.offset as usize)
                        .take(input.limit as usize)
                        .map(|attachment| attachment_entry(&id, attachment, can_write))
                        .collect();
                    Listing::new(
                        format!("document://{id}/attachments/"),
                        entries,
                        Vec::new(),
                        input.offset,
                        input.offset.saturating_add(input.limit) < count,
                    )
                }
                DocumentLocation::Attachment { document: id, .. } => {
                    if documents::compatibility_identity(db, &id).await? {
                        return Ok(unavailable());
                    }
                    return Ok(detail(
                        StatusCode::BAD_GATEWAY,
                        "Resource provider unavailable",
                    ));
                }
                location => {
                    let (collection, uri, navigation) = match &location {
                        DocumentLocation::Root => (Collection::Root, "document://".into(), true),
                        DocumentLocation::Folders => {
                            (Collection::Folders, "document://folders/".into(), false)
                        }
                        DocumentLocation::Folder(id) => (
                            Collection::Folder(id),
                            format!("document://folders/{id}/"),
                            true,
                        ),
                        DocumentLocation::Leaf(id) => {
                            if documents::compatibility_identity(db, id).await? {
                                return Ok(unavailable());
                            }
                            (Collection::LegacyLeaf, format!("document://{id}"), false)
                        }
                        _ => unreachable!(),
                    };
                    let page = documents::page(
                        db,
                        collection,
                        human,
                        input.agent,
                        input.offset,
                        input.limit,
                    )
                    .await?;
                    if !page.available {
                        return Ok(unavailable());
                    }
                    let entries = page
                        .items
                        .into_iter()
                        .map(|item| item_entry(item, navigation, input.management))
                        .collect();
                    let mut ancestors = Vec::new();
                    if navigation {
                        let mut root = folder("document://".into(), "Documents".into());
                        root.label_code = Some("scheme_document");
                        root.capabilities.pop();
                        ancestors.push(root);
                        ancestors.extend(
                            page.ancestors
                                .into_iter()
                                .map(|ancestor| folder(folder_uri(&ancestor.id), ancestor.name)),
                        );
                    }
                    let mut result = Listing::new(uri, entries, ancestors, input.offset, page.more);
                    // Legacy ResourceListing cursors advance before functional
                    // per-entry filtering; never skip or reinsert another page.
                    result.entries.retain(|entry| {
                        entry.is_collection
                            || if entry.uri.starts_with("data://") {
                                data
                            } else {
                                document
                            }
                    });
                    result
                }
            };
            Ok(Json(listing).into_response())
        })
    })
    .await
}

pub(super) async fn info(api: &ApplicationReads, headers: &HeaderMap, uri: Uri) -> Response {
    api.authorized_response(headers, BROWSER, |db, caller| Box::pin(async move {
        let fields = query_fields(uri.query());
        let mut issues = Vec::new();
        let agent = agent_id(fields.get("agent_id").map(String::as_str)).unwrap_or_else(|issue| {
            issues.push(issue);
            0
        });
        let reference = match fields.get("uri").map(String::as_str) {
            Some(raw) if raw.chars().count() > 4096 => {
                issues.push(issue("uri", "string_too_long", "String should have at most 4096 characters"));
                ""
            }
            Some(raw) => raw,
            None => { issues.push(issue("uri", "missing", "Field required")); "" }
        };
        let management = management_flag(fields.get("management").map(String::as_str)).unwrap_or_else(|issue| {
            issues.push(issue);
            false
        });
        if !issues.is_empty() { return Ok(validation(issues)); }
        let Some(location) = DocumentLocation::parse(reference) else { return denied(db, &caller).await; };
        let document = allowed(&caller, DOCUMENT);
        let data = allowed(&caller, DATA);
        if !document && !data { return denied(db, &caller).await }
        if !managed_for_read(db, agent, caller.identity.user_id, &caller.codes).await? {
            return Ok(detail(StatusCode::NOT_FOUND, "Agent not found"));
        }
        let directory = matches!(&location, DocumentLocation::Root | DocumentLocation::Folders | DocumentLocation::Folder(_));
        if !directory && !document { return denied(db, &caller).await }
        let human = management.then_some(caller.identity.user_id);
        let entry = match location {
            DocumentLocation::Root => return Ok(invalid()),
            DocumentLocation::Folders => {
                let mut entry = folder("document://folders/".into(), "Folders".into());
                entry.label_code = Some("collection_document_folders");
                entry.capabilities.pop();
                entry.metadata = json!({"document_folder":true,"icon":null});
                entry
            }
            DocumentLocation::Folder(id) => match browser_info::folder(db, human, agent, &id).await? {
                Info::Found(item) => {
                    let mut entry = folder(folder_uri(&item.id), item.name);
                    entry.metadata = json!({"document_folder":true,"icon":item.icon,"offset_unit":"item","read_page_size":200});
                    entry
                }
                failure => return Ok(info_failure(failure)),
            },
            DocumentLocation::Leaf(id) => match browser_info::document(db, agent, &id).await? {
                Info::Found(item) => {
                    let mut entry = Entry::new(format!("document://{id}"), item.title, item.media_type, false);
                    entry.size = Some(item.size);
                    entry.modified_at = item.modified_at;
                    entry.revision = Some(item.revision);
                    entry.lock_version = Some(item.lock_version);
                    entry.capabilities = if item.can_write { vec!["append", "copy", "edit", "info", "read", "search", "write"] }
                        else { vec!["copy", "info", "read", "search"] };
                    if item.can_rename { entry.capabilities.push("rename"); }
                    entry.metadata = item.metadata;
                    entry
                }
                failure => return Ok(info_failure(failure)),
            },
            DocumentLocation::Attachments(id) => match browser_info::document(db, agent, &id).await? {
                Info::Found(item) => {
                    let mut entry = folder(format!("document://{id}/attachments/"), "attachments".into());
                    entry.label_code = Some("collection_attachments");
                    entry.capabilities = vec!["info", "list", "search"];
                    if item.can_write { entry.capabilities.push("create"); }
                    entry.metadata = json!({"document_id":id});
                    entry
                }
                failure => return Ok(info_failure(failure)),
            },
            DocumentLocation::Attachment { document, file } => match browser_info::attachment(db, agent, &document, &file).await? {
                Info::Found((item, can_write)) => attachment_entry(&document, item, can_write),
                failure => return Ok(info_failure(failure)),
            },
        };
        Ok(Json(entry).into_response())
    })).await
}

pub(super) fn info_failure<T>(result: Info<T>) -> Response {
    match result {
        Info::Unavailable => unavailable(),
        Info::Changed => detail(
            StatusCode::CONFLICT,
            "Resource changed or destination already exists",
        ),
        Info::Unsupported => detail(
            StatusCode::NOT_IMPLEMENTED,
            "This Document requires its storage provider",
        ),
        Info::Found(_) => unreachable!("only unsuccessful descriptions can be mapped to errors"),
    }
}

fn attachment_entry(
    document: &str,
    item: galaris_document::attachments::Metadata,
    can_write: bool,
) -> Entry {
    let mut entry = Entry::new(
        format!("document://{document}/attachments/{}", item.id),
        item.name,
        item.media_type,
        false,
    );
    entry.size = i64::try_from(item.size_bytes).ok();
    entry.modified_at = Some(item.created_at);
    entry.capabilities = vec!["copy", "info", "read"];
    if can_write {
        entry.capabilities.push("delete");
    }
    entry.metadata = json!({"document_id":document,"attachment_id":item.id,"memory_item_id":item.memory_item_id});
    entry
}

fn folder_uri(id: &str) -> String {
    format!("document://folders/{id}/")
}

fn folder(uri: String, name: String) -> Entry {
    let mut entry = Entry::new(uri, name, "inode/directory".into(), true);
    entry.capabilities = vec!["info", "list", "read"];
    entry
}

fn item_entry(item: documents::Item, navigation: bool, management: bool) -> Entry {
    let Some(format) = item.document_format else {
        let mut entry = folder(folder_uri(&item.id), item.name);
        entry.metadata = json!({"document_folder":true,"icon":item.icon,"offset_unit":"item","read_page_size":200});
        return entry;
    };
    let scheme = if navigation && format == "data" {
        "data"
    } else {
        "document"
    };
    let mut entry = Entry::new(
        format!("{scheme}://{}", item.id),
        item.name,
        item.media_type,
        false,
    );
    entry.size = item.size;
    entry.revision = item.revision;
    entry.checksum = item.checksum;
    entry.modified_at = item.updated_at;
    if navigation {
        entry.capabilities = vec!["info", "read", "copy", "search"];
        if item.can_write {
            entry.capabilities.extend(["write", "append", "edit"]);
        }
        entry.metadata = json!({"document_format":format,"temporal":item.temporal});
    } else {
        entry.capabilities = if item.can_write {
            vec!["append", "copy", "edit", "info", "read", "search", "write"]
        } else {
            vec!["copy", "info", "read", "search"]
        };
        entry.metadata = json!({"document_format":format,"format_version":item.format_version,"temporal":item.temporal});
    }
    if management && item.agent_attachments {
        entry.attachment_collection_uri = Some(format!("{}/attachments/", entry.uri));
    }
    entry
}

struct Input {
    agent: i32,
    location: DocumentLocation,
    management: bool,
    limit: i64,
    offset: i64,
}

fn parse(uri: Uri) -> Result<Input, Response> {
    let query = query_fields(uri.query());
    let mut issues = Vec::new();
    let agent = agent_id(query.get("agent_id").map(String::as_str)).unwrap_or_else(|issue| {
        issues.push(issue);
        0
    });
    let uri = match query.get("uri").map(String::as_str) {
        Some(raw) if raw.chars().count() > 4096 => {
            issues.push(issue(
                "uri",
                "string_too_long",
                "String should have at most 4096 characters",
            ));
            ""
        }
        Some(raw) => raw,
        None => {
            issues.push(issue("uri", "missing", "Field required"));
            ""
        }
    };
    let cursor = query.get("cursor").map(String::as_str).unwrap_or_default();
    if cursor.chars().count() > 8192 {
        issues.push(issue(
            "cursor",
            "string_too_long",
            "String should have at most 8192 characters",
        ));
    }
    let limit = match query.get("limit").map(|raw| raw.trim().parse::<i64>()) {
        None => 50,
        Some(Ok(limit @ 1..=500)) => limit,
        Some(Ok(i64::MIN..=0)) => {
            issues.push(issue(
                "limit",
                "greater_than_equal",
                "Input should be greater than or equal to 1",
            ));
            0
        }
        Some(Ok(_)) => {
            issues.push(issue(
                "limit",
                "less_than_equal",
                "Input should be less than or equal to 500",
            ));
            0
        }
        Some(Err(_)) => {
            issues.push(integer_issue("limit"));
            0
        }
    };
    let management =
        management_flag(query.get("management").map(String::as_str)).unwrap_or_else(|issue| {
            issues.push(issue);
            false
        });
    if !issues.is_empty() {
        return Err(validation(issues));
    }
    let location = DocumentLocation::parse(uri)
        .ok_or_else(|| detail(StatusCode::FORBIDDEN, "Resource unavailable"))?;
    let mut offset = if cursor.is_empty() {
        0
    } else {
        cursor.trim().parse::<i64>().map_err(|_| invalid())?
    };
    if offset < 0 {
        if matches!(
            location,
            DocumentLocation::Attachments(_) | DocumentLocation::Leaf(_)
        ) {
            offset = 0;
        } else {
            return Err(invalid());
        }
    }
    Ok(Input {
        agent,
        location,
        management,
        limit,
        offset,
    })
}

pub(super) fn agent_id(value: Option<&str>) -> Result<i32, Value> {
    let raw = value.ok_or_else(|| issue("agent_id", "missing", "Field required"))?;
    Ok(raw
        .trim()
        .parse::<i64>()
        .map_err(|_| integer_issue("agent_id"))?
        .try_into()
        .unwrap_or(0))
}

fn management_flag(value: Option<&str>) -> Result<bool, Value> {
    boolean_flag(value, "management", false)
}

pub(super) fn boolean_flag(value: Option<&str>, field: &str, default: bool) -> Result<bool, Value> {
    match value.map(str::to_ascii_lowercase).as_deref() {
        None => Ok(default),
        Some("0" | "off" | "f" | "false" | "n" | "no") => Ok(false),
        Some("1" | "on" | "t" | "true" | "y" | "yes") => Ok(true),
        _ => Err(issue(
            field,
            "bool_parsing",
            "Input should be a valid boolean, unable to interpret input",
        )),
    }
}

pub(super) fn issue(field: &str, kind: &str, message: &str) -> Value {
    json!({"loc":["query",field], "type":kind, "msg":message})
}

fn integer_issue(field: &str) -> Value {
    issue(
        field,
        "int_parsing",
        "Input should be a valid integer, unable to parse string as an integer",
    )
}

pub(super) fn validation(issues: Vec<Value>) -> Response {
    (
        StatusCode::UNPROCESSABLE_ENTITY,
        Json(json!({"detail":issues})),
    )
        .into_response()
}

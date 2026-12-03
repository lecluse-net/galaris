//! The Document editor's three personal placement requests.

use axum::{
    Router,
    body::to_bytes,
    extract::{Path, Request, State},
    http::{HeaderValue, StatusCode, header},
    response::{IntoResponse, Json, Response},
    routing::put,
};
use galaris_agent::authorization::managed_scope_for_read;
use galaris_authorize::role_privileges::lock_effective_privilege;
use galaris_database::{PgPool, Settings};
use galaris_document::standalone_nesting::{self as documents, Caller, Destination, Rejection};
use galaris_http::{ApplicationReads, reject_method};
use galaris_storage::legacy_read::native_resource_id;
use galaris_user::access::lock_bound_credential;
use serde::{Deserialize, Deserializer, de::DeserializeOwned};
use serde_json::json;

const READ: &[&str] = &["DOCUMENT_ACCESS", "DOCUMENT_EDIT", "DOCUMENT_ADMIN"];
const MANAGE_ALL: &str = "AGENT_MANAGE_ALL";

#[derive(Clone)]
struct Context {
    api: ApplicationReads,
    writer: PgPool,
    database: Settings,
}

pub(super) fn router(api: ApplicationReads, writer: PgPool, database: Settings) -> Router {
    Router::new()
        .route(
            "/api/documents/{id}/parent",
            put(parent).fallback(reject_method),
        )
        .route(
            "/api/documents/{id}/tags",
            put(tags).fallback(reject_method),
        )
        .route("/api/documents/order", put(order).fallback(reject_method))
        .with_state(Context {
            api,
            writer,
            database,
        })
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ParentMove {
    #[serde(deserialize_with = "required_nullable")]
    parent_document_id: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TagMove {
    #[serde(deserialize_with = "required_nullable")]
    tag_id: Option<String>,
    #[serde(default)]
    at_root: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct OrderMove {
    node: Node,
    parent_document_id: Option<String>,
    parent_id: Option<String>,
    anchor: Option<Node>,
    #[serde(default)]
    list_only: bool,
    #[serde(default)]
    at_root: bool,
    #[serde(default)]
    after: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Node {
    kind: NodeKind,
    id: String,
}

#[derive(Deserialize, Eq, PartialEq)]
#[serde(rename_all = "snake_case")]
enum NodeKind {
    Document,
    Tag,
}

fn required_nullable<'de, D: Deserializer<'de>>(d: D) -> Result<Option<String>, D::Error> {
    Option::deserialize(d)
}

enum Placement {
    Document {
        parent: String,
        anchor: Option<(String, bool)>,
    },
    Folder {
        tag: String,
    },
    Unfiled {
        at_root: bool,
    },
}

struct Move {
    document: String,
    destination: Placement,
    asserts_source_read: bool,
}

async fn parent(State(ctx): State<Context>, Path(raw): Path<String>, request: Request) -> Response {
    handle::<ParentMove>(ctx, request, |body| {
        let destination = match body.parent_document_id {
            Some(id) => Placement::Document {
                parent: resource_id(&id)?,
                anchor: None,
            },
            // Legacy parent:null clears any personal tag/root placement.
            None => Placement::Unfiled { at_root: false },
        };
        Ok(Move {
            document: resource_id(&raw)?,
            destination,
            asserts_source_read: true,
        })
    })
    .await
}

async fn tags(State(ctx): State<Context>, Path(raw): Path<String>, request: Request) -> Response {
    handle::<TagMove>(ctx, request, |body| {
        let destination = match body.tag_id {
            Some(_) if body.at_root => return Err(invalid("Root placement cannot have a folder")),
            Some(tag) => Placement::Folder {
                tag: resource_id(&tag)?,
            },
            None => Placement::Unfiled {
                at_root: body.at_root,
            },
        };
        Ok(Move {
            document: resource_id(&raw)?,
            destination,
            asserts_source_read: true,
        })
    })
    .await
}

async fn order(State(ctx): State<Context>, request: Request) -> Response {
    handle::<OrderMove>(ctx, request, |body| {
        let Some(parent) = body.parent_document_id else {
            return Err(unsupported());
        };
        if body.parent_id.is_some()
            || body.at_root
            || body.list_only
            || body.node.kind != NodeKind::Document
        {
            return Err(invalid(
                "A document parent only accepts documents outside the flat list",
            ));
        }
        let anchor = body
            .anchor
            .map(|node| {
                if node.kind != NodeKind::Document {
                    return Err(invalid("Invalid document anchor"));
                }
                Ok((resource_id(&node.id)?, body.after))
            })
            .transpose()?;
        Ok(Move {
            document: resource_id(&body.node.id)?,
            destination: Placement::Document {
                parent: resource_id(&parent)?,
                anchor,
            },
            asserts_source_read: false,
        })
    })
    .await
}

async fn handle<T: DeserializeOwned>(
    ctx: Context,
    request: Request,
    parse: impl FnOnce(T) -> Result<Move, Response>,
) -> Response {
    let response = run(ctx, request, parse).await;
    let mut response = match response {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(response) => response,
    };
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("private, no-store"),
    );
    response
}

async fn run<T: DeserializeOwned>(
    ctx: Context,
    request: Request,
    parse: impl FnOnce(T) -> Result<Move, Response>,
) -> Result<(), Response> {
    let first = ctx.api.authorize(request.headers(), READ).await?;
    let (parts, entity) = request.into_parts();
    let bytes = to_bytes(entity, 4096).await.map_err(|_| {
        error(
            StatusCode::PAYLOAD_TOO_LARGE,
            "Document placement request is too large",
        )
    })?;
    let command = parse(
        serde_json::from_slice(&bytes)
            .map_err(|_| invalid("Invalid personal Document placement"))?,
    )?;

    let mut tx = ctx.writer.begin().await.map_err(|_| unavailable())?;
    let user = first.user_id;
    let role = first.role_id;
    let credential = first.bound_credential();
    documents::lock_tree(&mut tx, &ctx.database, user)
        .await
        .map_err(|_| unavailable())?;
    if !lock_bound_credential(&mut tx, user, credential)
        .await
        .map_err(|_| unavailable())?
    {
        return Err(error(StatusCode::FORBIDDEN, "Document access denied"));
    }
    let mut held = Vec::new();
    for privilege in READ {
        if lock_effective_privilege(&mut tx, user, role, privilege)
            .await
            .map_err(|_| unavailable())?
        {
            held.push(*privilege);
        }
    }
    let manages_all = lock_effective_privilege(&mut tx, user, role, MANAGE_ALL)
        .await
        .map_err(|_| unavailable())?;
    let live = ctx
        .api
        .authorize_context_on(&mut tx, &parts.headers, READ)
        .await?;
    if user != live.identity.user_id
        || role != live.identity.role_id
        || credential != live.identity.bound_credential()
        || !live.codes.iter().any(|code| held.contains(&code.as_str()))
    {
        return Err(error(StatusCode::FORBIDDEN, "Document access denied"));
    }
    let mut codes = live.codes;
    if !manages_all {
        codes.retain(|code| code != MANAGE_ALL);
    }
    let agents = managed_scope_for_read(&mut tx, user, &codes)
        .await
        .map_err(|_| unavailable())?;
    let caller = Caller {
        user,
        agents: agents.as_deref(),
    };
    let destination = match &command.destination {
        Placement::Document { parent, anchor } => Destination::Document {
            parent,
            anchor: anchor.as_ref().map(|(id, after)| (id.as_str(), *after)),
        },
        Placement::Folder { tag } => Destination::Folder { tag },
        Placement::Unfiled { at_root } => Destination::Unfiled { at_root: *at_root },
    };
    documents::move_document(
        &mut tx,
        &ctx.database,
        &caller,
        &command.document,
        destination,
    )
    .await
    .map_err(|_| unavailable())?
    .map_err(|fault| match fault {
        Rejection::SourceHidden if command.asserts_source_read => {
            error(StatusCode::FORBIDDEN, "Document access denied")
        }
        Rejection::SourceHidden | Rejection::TargetHidden => {
            error(StatusCode::NOT_FOUND, "Document not found")
        }
        Rejection::FolderHidden => error(StatusCode::NOT_FOUND, "Tag not found"),
        Rejection::Invalid(detail) => invalid(detail),
    })?;
    galaris_memory::document_updates::stage_classification_projection(&mut tx, &command.document)
        .await
        .map_err(|_| unavailable())?;
    tx.commit().await.map_err(|_| unavailable())?;
    Ok(())
}

fn resource_id(raw: &str) -> Result<String, Response> {
    native_resource_id(raw).map_err(|_| invalid("Input should be a valid UUID"))
}

fn unsupported() -> Response {
    error(
        StatusCode::NOT_IMPLEMENTED,
        "Only ordering a Document under a Document parent is supported here",
    )
}

fn invalid(detail: &str) -> Response {
    error(StatusCode::UNPROCESSABLE_ENTITY, detail)
}

fn unavailable() -> Response {
    error(
        StatusCode::INTERNAL_SERVER_ERROR,
        "Document placement could not be completed",
    )
}

fn error(status: StatusCode, detail: &str) -> Response {
    (status, Json(json!({"detail":detail}))).into_response()
}

//! Mount the signed plugin registry and contributions through their domain owners.

use std::{collections::BTreeSet, future::poll_fn, pin::Pin, time::Duration};

use axum::{
    Router,
    body::HttpBody,
    extract::{DefaultBodyLimit, FromRequest, Multipart, Path, Request, State},
    http::{HeaderMap, HeaderValue, StatusCode, Version, header},
    response::{IntoResponse, Json, Response},
    routing::{get, post},
};
use galaris_database::{Error, PgConnection, PgPool};
use galaris_document::formats::{BinaryFormat, Registry, validate_plugin_activation};
use galaris_file_share::http_files::validate as validate_http_files;
use galaris_http::{ApplicationReads, reject_method, secure_routes};
use galaris_llm::{provider_catalogue_read, provider_profile};
use galaris_plugin::{
    activation::{Chromium, valid_release_path},
    admin::{
        self, ARCHIVE_LIMIT, CatalogueRevocations, Confirmation, Installed, LockedInstallation,
        Rejection, Withdrawal,
    },
    catalogue::registry_revocations,
    document_projection::{HostPolicy, Selection, WasmDocument, read},
    file_projection, preview_projection, provider_projection, service_projection,
};
use galaris_services::rest_catalogue::{ServiceDraft, local_catalogue};
use serde::Deserialize;
use serde_json::{Value, json};

const DOCUMENT_PRIVILEGES: &[&str] = &["DOCUMENT_ACCESS", "DOCUMENT_EDIT", "DOCUMENT_ADMIN"];
const PLUGIN_EDIT: &[&str] = &["PLUGIN_EDIT"];
const PLUGIN_READ: &[&str] = &["PLUGIN_ACCESS", "PLUGIN_EDIT"];
const SERVICE_READ: &[&str] = &["SERVICE_ACCESS", "SERVICE_EDIT"];
const SERVICE_EDIT: &[&str] = &["SERVICE_EDIT"];
const MULTIPART_LIMIT: usize = ARCHIVE_LIMIT + 64 * 1024;
#[path = "document_attachment_http.rs"]
mod document_attachment_http;
#[path = "document_create_http.rs"]
mod document_create_http;
#[path = "document_edit_http.rs"]
mod document_edit_http;
#[path = "document_nesting_http.rs"]
mod document_nesting_http;
#[path = "document_read_http.rs"]
mod document_read_http;
#[path = "document_sharing_http.rs"]
mod document_sharing_http;
#[path = "document_source_http.rs"]
mod document_source_http;
#[path = "plugin_data_template_http.rs"]
mod plugin_data_template_http;
#[path = "signed_file_browser_http.rs"]
mod signed_file_browser_http;

#[derive(Clone)]
struct Context {
    api: ApplicationReads,
    policy: HostPolicy,
    writer: PgPool,
    revocations: CatalogueRevocations,
    chromium: Chromium,
}

pub async fn start_revocations(
    writer: PgPool,
) -> Result<Option<tokio::task::JoinHandle<()>>, String> {
    galaris_plugin::revocation_worker::start(writer, CatalogueRevocations::from_distribution())
        .await
}

pub fn router(pool: PgPool, writer: PgPool, policy: HostPolicy) -> Result<Router, String> {
    let context = Context {
        api: ApplicationReads::new(pool),
        policy,
        writer,
        revocations: CatalogueRevocations::from_distribution(),
        chromium: Chromium::from_distribution()?,
    };
    let files = signed_file_browser_http::router(
        context.api.clone(),
        context.policy.clone(),
        context.revocations.clone(),
    );
    let attachments = document_attachment_http::router(
        context.api.clone(),
        context.writer.clone(),
        context.policy.clone(),
        context.revocations.clone(),
    )?;
    let database = galaris_database::Settings::from_environment()?;
    let document_edit = document_edit_http::method(
        context.api.clone(), context.writer.clone(), context.policy.clone(), context.revocations.clone(),
    );
    let document_reads = document_read_http::router(
        context.api.clone(), context.writer.clone(), database.clone(), document_edit,
    );
    let document_create = document_create_http::router(
        context.api.clone(), context.writer.clone(), context.policy.clone(), context.revocations.clone(),
    );
    let document_sharing = document_sharing_http::router(context.api.clone(), context.writer.clone(), database.clone());
    let document_nesting = document_nesting_http::router(context.api.clone(), context.writer.clone(), database);
    let document_source = document_source_http::router(context.api.clone());
    let data_templates = plugin_data_template_http::router(
        context.api.clone(), context.policy.clone(), context.revocations.clone(),
    );
    Ok(secure_routes(
        Router::new()
            .route(
                "/api/plugins",
                get(inventory).head(reject_method).fallback(reject_method),
            )
            .route(
                "/api/plugins/{code}",
                get(detail).head(reject_method).fallback(reject_method),
            )
            .route(
                "/api/plugins/catalog",
                get(plugin_catalogue)
                    .head(reject_method)
                    .fallback(reject_method),
            )
            .route(
                "/api/plugins/catalog/{digest}",
                get(plugin_archive)
                    .head(reject_method)
                    .fallback(reject_method),
            )
            .route(
                "/api/documents/formats",
                get(catalogue).head(reject_method).fallback(reject_method),
            )
            .route(
                "/api/services/catalog",
                get(service_catalogue)
                    .head(reject_method)
                    .fallback(reject_method),
            )
            .route(
                "/api/llm-providers/catalog",
                get(provider_catalogue)
                    .head(reject_method)
                    .fallback(reject_method),
            )
            .merge(
                Router::new()
                    .route(
                        "/api/services",
                        post(create_service).fallback(reject_method),
                    )
                    .layer(DefaultBodyLimit::max(1024 * 1024)),
            )
            .route(
                "/api/plugins/assets/{digest}/{editor}",
                get(asset).head(reject_method).fallback(reject_method),
            )
            .merge(
                Router::new()
                    .route(
                        "/api/plugins/{code}/{version}/activate",
                        post(activate).fallback(reject_method),
                    )
                    .route(
                        "/api/plugins/{code}/{version}/deactivate",
                        post(deactivate).fallback(reject_method),
                    )
                    .route(
                        "/api/plugins/{code}/{version}/remove",
                        post(remove).fallback(reject_method),
                    )
                    .layer(DefaultBodyLimit::max(1024)),
            )
            .merge(
                Router::new()
                    .route(
                        "/api/plugins/preview",
                        post(preview).fallback(reject_method),
                    )
                    .route(
                        "/api/plugins/install",
                        post(install).fallback(reject_method),
                    )
                    .layer(DefaultBodyLimit::max(MULTIPART_LIMIT)),
            )
            .with_state(context)
            .merge(files)
            .merge(attachments)
            .merge(document_reads)
            .merge(document_create)
            .merge(document_sharing)
            .merge(document_nesting)
            .merge(document_source)
            .merge(data_templates),
    ))
}

fn bind(mut contribution: WasmDocument) -> BinaryFormat {
    BinaryFormat {
        code: std::mem::take(&mut contribution.code),
        provider: std::mem::take(&mut contribution.provider),
        version: contribution.format_version,
        media_type: std::mem::take(&mut contribution.media_type),
        import_extension: std::mem::take(&mut contribution.import_extension),
        archive_digest: std::mem::take(&mut contribution.digest),
        label_en: std::mem::take(&mut contribution.label_en),
        label_fr: std::mem::take(&mut contribution.label_fr),
        editor: std::mem::take(&mut contribution.editor_module),
        starter: std::mem::take(&mut contribution.starter),
        codec: Box::new(move |source: &[u8]| contribution.extract(source)),
    }
}

async fn load(
    connection: &mut PgConnection,
    policy: &HostPolicy,
    selection: Selection<'_>,
) -> Result<Registry, Error> {
    let releases = read(connection, policy, selection).await?;
    tokio::task::spawn_blocking(move || {
        Registry::from_supported_releases(
            releases
                .into_iter()
                .map(|release| release.into_iter().map(bind).collect())
                .collect(),
        )
    })
    .await
    .map_err(|_| Error::Protocol("Document format registration did not complete".to_owned()))
}

pub async fn load_summary_formats(connection: &mut PgConnection) -> Result<Registry, String> {
    let releases = galaris_plugin::document_projection::read_summary_releases(connection)
        .await.map_err(|error| error.to_string())?;
    tokio::task::spawn_blocking(move || {
        Registry::from_supported_releases(releases.into_iter().filter_map(|release| {
            let png = release.declarative.into_iter().map(|format| {
                galaris_document::dbadmin::declarative_png_summary_format(
                    format.code, format.provider, format.version, format.digest, &format.definition,
                )
            }).collect::<Result<Vec<_>, _>>().ok()?;
            Some(release.wasm.into_iter().map(bind).chain(png).collect())
        }).collect())
    }).await.map_err(|_| "Document summary format registration did not complete".to_owned())
}

async fn catalogue(State(context): State<Context>, headers: HeaderMap) -> Response {
    let Context { api, policy, .. } = context;
    api.authorized(&headers, DOCUMENT_PRIVILEGES, move |connection| {
        Box::pin(async move {
            Ok(load(connection, &policy, Selection::All)
                .await?
                .document_catalogue())
        })
    })
    .await
}

pub(crate) async fn active_topic_formats(
    connection: &mut PgConnection,
    policy: &HostPolicy,
) -> Result<Vec<String>, Error> {
    let registry = load(connection, policy, Selection::All).await?;
    Ok(registry.reference_codes().map(str::to_owned).collect())
}

async fn provider_catalogue(State(context): State<Context>, headers: HeaderMap) -> Response {
    let Context { api, policy, revocations, .. } = context;
    api.authorized(&headers, provider_catalogue_read::READ_PRIVILEGES, move |connection| {
        Box::pin(async move {
            let selected = provider_projection::read(
                connection, &policy, &revocations, None, provider_profile::validate_definition,
            ).await?;
            let signed = selected.into_iter().flat_map(|release| release.profiles)
                .map(|profile| provider_profile::catalogue_item(&profile.code, &profile.label_en, &profile.source)
                    .map_err(|_| Error::Protocol("invalid verified provider catalogue item".to_owned())))
                .collect::<Result<Vec<_>, _>>()?;
            provider_catalogue_read::read(connection, signed).await
        })
    }).await
}

async fn project_effective(
    connection: &mut PgConnection,
    policy: &HostPolicy,
    revocations: &CatalogueRevocations,
    releases: &mut [Installed],
) -> Result<(), Error> {
    if releases.iter().any(Installed::can_project_active) {
        let registry = load(connection, policy, Selection::All).await?;
        let services = service_projection::read(connection, policy, revocations, None).await?;
        let files = file_projection::read(
            connection,
            policy,
            revocations,
            None,
            None,
            validate_http_files,
        )
        .await?;
        let previews =
            preview_projection::read(connection, policy, revocations, None, None).await?;
        let templates = galaris_plugin::data_template_projection::effective_archives(
            connection, policy, revocations,
        ).await?;
        let providers = provider_projection::read(
            connection, policy, revocations, None, provider_profile::validate_definition,
        ).await?;
        let effective = registry
            .effective_archives()
            .chain(services.iter().map(|selection| selection.digest.as_str()))
            .chain(files.iter().map(|selection| selection.digest.as_str()))
            .chain(previews.iter().map(|selection| selection.digest.as_str()))
            .chain(templates.iter().map(String::as_str))
            .chain(providers.iter().map(|selection| selection.digest.as_str()))
            .collect::<BTreeSet<_>>();
        for release in releases
            .iter_mut()
            .filter(|release| release.can_project_active())
        {
            release.set_effective(
                release
                    .selected_digest()
                    .is_some_and(|digest| effective.contains(digest)),
            );
        }
    }
    Ok(())
}

async fn service_catalogue(State(context): State<Context>, headers: HeaderMap) -> Response {
    let Context {
        api,
        policy,
        revocations,
        ..
    } = context;
    api.authorized(&headers, SERVICE_READ, move |connection| {
        Box::pin(async move {
            let version = policy.version().to_owned();
            let mut catalogue = tokio::task::spawn_blocking(move || local_catalogue(&version))
                .await
                .map_err(|_| {
                    Error::Protocol("Service catalogue preparation did not complete".to_owned())
                })?
                .map_err(|error| Error::Protocol(error.to_owned()))?;
            let selections =
                service_projection::read(connection, &policy, &revocations, None).await?;
            let files = file_projection::read(
                connection,
                &policy,
                &revocations,
                None,
                None,
                validate_http_files,
            )
            .await?;
            catalogue.extend(
                selections
                    .into_iter()
                    .flat_map(|selection| selection.entries)
                    .chain(files.into_iter().flat_map(|selection| selection.entries)),
            );
            Ok(catalogue)
        })
    })
    .await
}

async fn create_service(State(context): State<Context>, request: Request) -> Response {
    let headers = request.headers().clone();
    if let Err(denial) = context.api.authorize(&headers, SERVICE_EDIT).await {
        return deny_before_parsing(request, denial).await;
    }
    let definition = match Json::<Value>::from_request(request, &context).await {
        Ok(Json(value)) => value,
        Err(error) => {
            let status = if error.status() == StatusCode::PAYLOAD_TOO_LARGE {
                StatusCode::PAYLOAD_TOO_LARGE
            } else {
                StatusCode::UNPROCESSABLE_ENTITY
            };
            return (
                status,
                Json(json!({"detail": "Invalid Service definition"})),
            )
                .into_response();
        }
    };
    let mcp = !definition["mcp_config"].is_null();
    let parsed = if mcp && definition["file_share_config"].is_null() {
        ServiceDraft::parse_http_mcp(&definition)
    } else if mcp {
        Err("Choose one Service protocol configuration")
    } else if definition["file_share_config"].is_null() {
        ServiceDraft::parse(&definition)
    } else {
        ServiceDraft::parse_http_file(&definition)
    };
    let mut draft = match parsed {
        Ok(valid) => valid,
        Err(error) => {
            return (
                StatusCode::UNPROCESSABLE_ENTITY,
                Json(json!({"detail": error})),
            )
                .into_response();
        }
    };
    let Ok(mut transaction) = context.writer.begin().await else {
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    };
    let selected = if let Some(provider) = draft.file_provider() {
        // A second authorization and proof from the exact selected archive
        // under the registry's existing lock. Activation, revocation and
        // withdrawal cannot race the durable Service write.
        let mut locked = match LockedInstallation::acquire(&mut transaction).await {
            Ok(locked) => locked,
            Err(error) => return rejection(error),
        };
        if let Err(denial) = context
            .api
            .authorize_on(locked.connection(), &headers, SERVICE_EDIT)
            .await
        {
            return denial;
        }
        let selections = match file_projection::read(
            locked.connection(),
            &context.policy,
            &context.revocations,
            None,
            Some(provider),
            validate_http_files,
        )
        .await
        {
            Ok(selections) => selections,
            Err(_) => return StatusCode::INTERNAL_SERVER_ERROR.into_response(),
        };
        let [selection] = selections.as_slice() else {
            return (
                StatusCode::CONFLICT,
                Json(json!({"detail": "The HTTP file provider is not active"})),
            )
                .into_response();
        };
        if let Err(error) = draft.bind_file_preset(&selection.entries) {
            return (StatusCode::CONFLICT, Json(json!({"detail": error}))).into_response();
        }
        Some(selection.digest.clone())
    } else if mcp && draft.claims_signed_provenance() {
        let mut locked = match LockedInstallation::acquire(&mut transaction).await {
            Ok(locked) => locked,
            Err(error) => return rejection(error),
        };
        if let Err(denial) = context.api.authorize_on(locked.connection(), &headers, SERVICE_EDIT).await {
            return denial;
        }
        match service_projection::bind_selected(
            locked.connection(), &context.policy, &context.revocations, &mut draft,
        ).await {
            Ok(digest) => Some(digest),
            Err(error) => return rejection(error),
        }
    } else {
        if let Err(denial) = context
            .api
            .authorize_on(&mut transaction, &headers, SERVICE_EDIT)
            .await
        {
            return denial;
        }
        None
    };
    match draft.save(&mut transaction).await {
        Ok(Some(saved)) => {
            // The refresh worker may have verified and persisted a signed
            // watermark on disk while waiting for the same database lock.
            if let Some(digest) = selected {
                match context.revocations.revoked(digest).await {
                    Ok(false) => (),
                    Ok(true) => return rejection(Rejection::Conflict("revoked")),
                    Err(error) => return rejection(error),
                }
            }
            if transaction.commit().await.is_err() {
                return StatusCode::INTERNAL_SERVER_ERROR.into_response();
            }
            (StatusCode::CREATED, Json(saved)).into_response()
        }
        Ok(None) => (
            StatusCode::CONFLICT,
            Json(json!({"detail": "A Service with this code already exists"})),
        )
            .into_response(),
        Err(_) => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    }
}

async fn inventory(State(context): State<Context>, headers: HeaderMap) -> Response {
    let Context {
        api,
        policy,
        revocations,
        ..
    } = context;
    api.authorized(&headers, PLUGIN_READ, move |connection| {
        Box::pin(async move {
            let mut releases = admin::inventory_view(connection, &policy).await?;
            project_effective(connection, &policy, &revocations, &mut releases).await?;
            Ok(releases)
        })
    })
    .await
}

async fn detail(
    State(context): State<Context>,
    Path(code): Path<String>,
    headers: HeaderMap,
) -> Response {
    let Context {
        api,
        policy,
        revocations,
        ..
    } = context;
    api.authorized_response(&headers, PLUGIN_READ, move |connection, _| {
        Box::pin(async move {
            if !admin::valid_plugin_code(&code) {
                return Ok(rejection(Rejection::Invalid("invalid_confirmation")));
            }
            let Some(mut detail) = admin::detail_view(connection, &policy, code).await? else {
                return Ok(rejection(Rejection::Conflict("not_found")));
            };
            project_effective(connection, &policy, &revocations, &mut detail.releases).await?;
            Ok(Json(detail).into_response())
        })
    })
    .await
}

async fn plugin_catalogue(State(context): State<Context>, headers: HeaderMap) -> Response {
    if let Err(denial) = context.api.authorize(&headers, PLUGIN_EDIT).await {
        return denial;
    }
    // Filesystem verification and network requests hold no database transaction.
    let listing = match context.revocations.list(&context.policy).await {
        Ok(listing) => listing,
        Err(error) => return rejection(error),
    };
    context
        .api
        .authorized_response(&headers, PLUGIN_EDIT, move |connection, _| {
            Box::pin(async move {
                let revoked = registry_revocations(connection, listing.all_digests()).await?;
                Ok(match listing.visible(revoked) {
                    Ok(entries) => Json(entries).into_response(),
                    Err(error) => rejection(error),
                })
            })
        })
        .await
}

async fn plugin_archive(
    State(context): State<Context>,
    Path(digest): Path<String>,
    headers: HeaderMap,
) -> Response {
    if let Err(denial) = context.api.authorize(&headers, PLUGIN_EDIT).await {
        return denial;
    }
    if !digest_valid(&digest) {
        return rejection(Rejection::Invalid("invalid_confirmation"));
    }
    let initial = async {
        let mut connection = context.api.pool().acquire().await?;
        registry_revocations(&mut connection, vec![digest.clone()]).await
    }
    .await;
    match initial {
        Ok(revoked) if !revoked.is_empty() => return rejection(Rejection::Conflict("not_found")),
        Err(_) => return StatusCode::INTERNAL_SERVER_ERROR.into_response(),
        _ => (),
    }
    let bytes = match context
        .revocations
        .download(&context.policy, digest.clone())
        .await
    {
        Ok(Some(bytes)) => bytes,
        Ok(None) => return rejection(Rejection::Conflict("not_found")),
        Err(error) => return rejection(error),
    };
    context
        .api
        .authorized_response(&headers, PLUGIN_EDIT, move |connection, _| {
            Box::pin(async move {
                if !registry_revocations(connection, vec![digest])
                    .await?
                    .is_empty()
                {
                    return Ok(rejection(Rejection::Conflict("not_found")));
                }
                Ok((
                    [
                        (header::CONTENT_TYPE, "application/zip"),
                        (header::CACHE_CONTROL, "no-store"),
                    ],
                    bytes,
                )
                    .into_response())
            })
        })
        .await
}

fn not_found() -> Response {
    (StatusCode::NOT_FOUND, Json(json!({"detail":"Not Found"}))).into_response()
}

fn digest_valid(digest: &str) -> bool {
    digest.len() == 64
        && digest
            .bytes()
            .all(|byte| byte.is_ascii_digit() || matches!(byte, b'a'..=b'f'))
}

fn rejection(rejection: Rejection) -> Response {
    let (status, detail) = match rejection {
        Rejection::Invalid(code) => (StatusCode::UNPROCESSABLE_ENTITY, code),
        Rejection::TooLarge => (StatusCode::PAYLOAD_TOO_LARGE, "archive_too_large"),
        Rejection::Forbidden(code) => (StatusCode::FORBIDDEN, code),
        Rejection::Conflict("not_found") => (StatusCode::NOT_FOUND, "not_found"),
        Rejection::Conflict(code) => (StatusCode::CONFLICT, code),
        Rejection::Activation(..) => (StatusCode::CONFLICT, "activation_error"),
        Rejection::Unavailable(_) => (StatusCode::SERVICE_UNAVAILABLE, "catalog_unavailable"),
        Rejection::Storage(..) | Rejection::Internal(..) => {
            return StatusCode::INTERNAL_SERVER_ERROR.into_response();
        }
    };
    (status, Json(json!({"detail": detail}))).into_response()
}

fn multipart_error(status: StatusCode) -> Rejection {
    if status == StatusCode::PAYLOAD_TOO_LARGE {
        Rejection::TooLarge
    } else {
        Rejection::Invalid("invalid_bundle")
    }
}

fn unread_body(version: Version, mut response: Response) -> Response {
    // Rejections before consuming a request body must not invite reuse of an
    // HTTP/1 connection. Parsing a rejected upload is not needed to authorize it.
    if matches!(version, Version::HTTP_10 | Version::HTTP_11) {
        response
            .headers_mut()
            .insert(header::CONNECTION, HeaderValue::from_static("close"));
    }
    response
}

async fn deny_before_parsing(request: Request, denial: Response) -> Response {
    let version = request.version();
    if !matches!(version, Version::HTTP_10 | Version::HTTP_11) {
        return denial;
    }
    if request.headers().contains_key(header::EXPECT)
        || request
            .headers()
            .get(header::CONTENT_LENGTH)
            .and_then(|value| value.to_str().ok())
            .and_then(|value| value.parse::<usize>().ok())
            .is_some_and(|size| size > MULTIPART_LIMIT)
    {
        return unread_body(version, denial);
    }
    // HTTP/1 can reset the socket before the client sees the denial if we
    // close with unread bytes already in flight. Discard frames without
    // buffering or parsing, subject to the upload budget and a short deadline.
    let mut body = request.into_body();
    let drained = tokio::time::timeout(Duration::from_secs(1), async {
        let mut remaining = MULTIPART_LIMIT;
        while let Some(frame) = poll_fn(|cx| Pin::new(&mut body).poll_frame(cx)).await {
            let Ok(frame) = frame else {
                return false;
            };
            if let Some(data) = frame.data_ref() {
                let Some(next) = remaining.checked_sub(data.len()) else {
                    return false;
                };
                remaining = next;
            }
        }
        true
    })
    .await
    .unwrap_or(false);
    if drained {
        denial
    } else {
        unread_body(version, denial)
    }
}

#[derive(Default)]
struct Upload {
    archive: Option<Vec<u8>>,
    digest: Option<String>,
    host_identity: Option<String>,
    force: Option<String>,
}

impl Upload {
    async fn read(request: Request, install: bool) -> Result<Self, Rejection> {
        let mut upload = Self::default();
        let mut multipart = Multipart::from_request(request, &())
            .await
            .map_err(|error| multipart_error(error.status()))?;
        while let Some(mut field) = multipart
            .next_field()
            .await
            .map_err(|error| multipart_error(error.status()))?
        {
            if field.name() == Some("file") {
                if upload.archive.is_some() || field.file_name().is_none() {
                    return Err(Rejection::Invalid("invalid_bundle"));
                }
                let mut archive = Vec::new();
                while let Some(chunk) = field
                    .chunk()
                    .await
                    .map_err(|error| multipart_error(error.status()))?
                {
                    if chunk.len() > ARCHIVE_LIMIT - archive.len() {
                        return Err(Rejection::TooLarge);
                    }
                    archive.extend_from_slice(&chunk);
                }
                upload.archive = Some(archive);
                continue;
            }
            if !install {
                continue;
            }
            let target = match field.name() {
                Some("digest") => &mut upload.digest,
                Some("host_identity") => &mut upload.host_identity,
                Some("force") => &mut upload.force,
                _ => continue,
            };
            if target.is_some() || field.file_name().is_some() {
                return Err(Rejection::Invalid("invalid_confirmation"));
            }
            let mut value = Vec::new();
            while let Some(chunk) = field
                .chunk()
                .await
                .map_err(|error| multipart_error(error.status()))?
            {
                if chunk.len() > 64 - value.len() {
                    return Err(Rejection::Invalid("invalid_confirmation"));
                }
                value.extend_from_slice(&chunk);
            }
            *target = Some(
                String::from_utf8(value).map_err(|_| Rejection::Invalid("invalid_confirmation"))?,
            );
        }
        Ok(upload)
    }

    fn archive(&mut self) -> Result<Vec<u8>, Rejection> {
        self.archive
            .take()
            .ok_or(Rejection::Invalid("invalid_bundle"))
    }

    fn confirmation(self) -> Result<Confirmation, Rejection> {
        let invalid = Rejection::Invalid("invalid_confirmation");
        let force = match self
            .force
            .as_deref()
            .map(str::to_ascii_lowercase)
            .as_deref()
        {
            None | Some("" | "false" | "f" | "0" | "no" | "n" | "off") => false,
            Some("true" | "t" | "1" | "yes" | "y" | "on") => true,
            _ => return Err(invalid),
        };
        match (self.digest, self.host_identity) {
            (Some(digest), Some(host_identity))
                if digest_valid(&digest) && digest_valid(&host_identity) =>
            {
                Ok(Confirmation {
                    digest,
                    host_identity,
                    force,
                })
            }
            _ => Err(invalid),
        }
    }
}

async fn preview(State(context): State<Context>, request: Request) -> Response {
    let version = request.version();
    if let Err(denial) = context.api.authorize(request.headers(), PLUGIN_EDIT).await {
        return deny_before_parsing(request, denial).await;
    }
    let mut upload = match Upload::read(request, false).await {
        Ok(upload) => upload,
        Err(error) => return unread_body(version, rejection(error)),
    };
    let archive = match upload.archive() {
        Ok(archive) => archive,
        Err(error) => return rejection(error),
    };
    match admin::prepare(&context.policy, archive).await {
        Ok(candidate) => Json(candidate.preview()).into_response(),
        Err(error) => rejection(error),
    }
}

async fn install(State(context): State<Context>, request: Request) -> Response {
    let version = request.version();
    let headers = request.headers().clone();
    if let Err(denial) = context.api.authorize(&headers, PLUGIN_EDIT).await {
        return deny_before_parsing(request, denial).await;
    }
    let mut upload = match Upload::read(request, true).await {
        Ok(upload) => upload,
        Err(error) => return unread_body(version, rejection(error)),
    };
    let result = async {
        let archive = upload.archive()?;
        let confirmation = upload.confirmation()?;
        let candidate = admin::prepare(&context.policy, archive).await?;
        Ok::<_, Rejection>((candidate, confirmation))
    }
    .await;
    let (candidate, confirmation) = match result {
        Ok(upload) => upload,
        Err(error) => return installation_error(error, None).await,
    };
    let mut transaction = match context.writer.begin().await {
        Ok(transaction) => transaction,
        Err(error) => {
            return installation_error(Rejection::Storage("begin installation", error), None).await;
        }
    };
    let result = match LockedInstallation::acquire(&mut transaction).await {
        Ok(mut locked) => {
            let actor = match context
                .api
                .authorize_on(locked.connection(), &headers, PLUGIN_EDIT)
                .await
            {
                Ok(actor) => actor,
                Err(denial) => {
                    if let Err(rollback) = transaction.rollback().await {
                        admin::record_failure(
                            &Rejection::Storage("rollback authorization", rollback),
                            None,
                            file!(),
                            line!(),
                        )
                        .await;
                    }
                    return denial;
                }
            };
            locked
                .install(
                    actor.user_id,
                    &context.policy,
                    &context.revocations,
                    candidate,
                    confirmation,
                )
                .await
        }
        Err(error) => Err(error),
    };
    let mut installed = match result {
        Ok(installed) => installed,
        Err(error) => return installation_error(error, transaction.rollback().await.err()).await,
    };
    if let Err(error) = transaction.commit().await {
        return installation_error(Rejection::Storage("commit installation", error), None).await;
    }
    // A retry can find a previously activated version. The write never manufactures
    // effectiveness: only the verified domain projection can report that state.
    if let Some(digest) = installed.selected_digest() {
        let result = async {
            let mut connection = context.api.pool().acquire().await?;
            let registry =
                load(&mut connection, &context.policy, Selection::Digest(digest)).await?;
            if !registry.catalogue().is_empty() {
                return Ok(true);
            }
            let services = service_projection::read(
                &mut connection,
                &context.policy,
                &context.revocations,
                Some(digest),
            )
            .await?;
            if !services.is_empty() {
                return Ok(true);
            }
            let files = file_projection::read(
                &mut connection,
                &context.policy,
                &context.revocations,
                Some(digest),
                None,
                validate_http_files,
            )
            .await?;
            if !files.is_empty() {
                return Ok(true);
            }
            let previews = preview_projection::read(
                &mut connection,
                &context.policy,
                &context.revocations,
                Some(digest),
                None,
            )
            .await?;
            if !previews.is_empty() {
                return Ok(true);
            }
            let providers = provider_projection::read(
                &mut connection,
                &context.policy,
                &context.revocations,
                Some(digest),
                provider_profile::validate_definition,
            )
            .await?;
            Ok::<_, Error>(!providers.is_empty())
        }
        .await;
        match result {
            Ok(effective) => installed.set_effective(effective),
            Err(error) => {
                admin::record_failure(
                    &Rejection::Storage("project committed installation", error),
                    None,
                    file!(),
                    line!(),
                )
                .await;
            }
        }
    }
    Json(installed).into_response()
}

async fn installation_error(error: Rejection, rollback: Option<Error>) -> Response {
    admin::record_failure(&error, rollback.as_ref(), file!(), line!()).await;
    rejection(error)
}

#[derive(Deserialize)]
struct HostConfirmation {
    host_identity: String,
}

async fn change_request(
    context: &Context,
    code: &str,
    version: &str,
    request: Request,
) -> Result<(HeaderMap, HostConfirmation), Response> {
    let headers = request.headers().clone();
    let http_version = request.version();
    if let Err(denial) = context.api.authorize(&headers, PLUGIN_EDIT).await {
        return Err(deny_before_parsing(request, denial).await);
    }
    if !valid_release_path(code, version) {
        return Err(deny_before_parsing(
            request,
            rejection(Rejection::Invalid("invalid_confirmation")),
        )
        .await);
    }
    let Ok(Json(confirmation)) = Json::<HostConfirmation>::from_request(request, &()).await else {
        return Err(unread_body(
            http_version,
            rejection(Rejection::Invalid("invalid_confirmation")),
        ));
    };
    if !digest_valid(&confirmation.host_identity) {
        return Err(rejection(Rejection::Invalid("invalid_confirmation")));
    }
    Ok((headers, confirmation))
}

async fn activate(
    State(context): State<Context>,
    Path((code, version)): Path<(String, String)>,
    request: Request,
) -> Response {
    let (headers, confirmation) = match change_request(&context, &code, &version, request).await {
        Ok(input) => input,
        Err(denial) => return denial,
    };
    let operation = "activate";
    let mut transaction = match context.writer.begin().await {
        Ok(transaction) => transaction,
        Err(error) => {
            return mutation_error(
                operation,
                Rejection::Storage("begin activation", error),
                None,
            )
            .await;
        }
    };
    let mut locked = match LockedInstallation::acquire(&mut transaction).await {
        Ok(locked) => locked,
        Err(error) => {
            return mutation_error(operation, error, transaction.rollback().await.err()).await;
        }
    };
    if let Err(denial) = context
        .api
        .authorize_on(locked.connection(), &headers, PLUGIN_EDIT)
        .await
    {
        rollback_mutation(operation, transaction).await;
        return denial;
    }
    let mut prepared = match locked
        .prepare_activation(
            &context.policy,
            &context.revocations,
            &context.chromium,
            &code,
            &version,
            &confirmation.host_identity,
            validate_plugin_activation,
            validate_http_files,
            provider_profile::validate_definition,
        )
        .await
    {
        Ok(prepared) => prepared,
        Err(error) => {
            return mutation_error(operation, error, transaction.rollback().await.err()).await;
        }
    };
    let actor = match context
        .api
        .authorize_on(prepared.connection(), &headers, PLUGIN_EDIT)
        .await
    {
        Ok(actor) => actor,
        Err(denial) => {
            drop(prepared);
            rollback_mutation(operation, transaction).await;
            return denial;
        }
    };
    let result = match prepared
        .finish_activation(actor.user_id, &context.revocations)
        .await
    {
        Ok(result) => result,
        Err(error) => {
            return mutation_error(operation, error, transaction.rollback().await.err()).await;
        }
    };
    if let Err(error) = transaction.commit().await {
        return mutation_error(
            operation,
            Rejection::Storage("commit activation", error),
            None,
        )
        .await;
    }
    match result {
        Ok(release) => Json(release).into_response(),
        Err(error) => rejection(error),
    }
}

async fn deactivate(
    State(context): State<Context>,
    Path((code, version)): Path<(String, String)>,
    request: Request,
) -> Response {
    withdraw(context, code, version, request, Withdrawal::Deactivate).await
}

async fn remove(
    State(context): State<Context>,
    Path((code, version)): Path<(String, String)>,
    request: Request,
) -> Response {
    withdraw(context, code, version, request, Withdrawal::Remove).await
}

async fn withdraw(
    context: Context,
    code: String,
    version: String,
    request: Request,
    withdrawal: Withdrawal,
) -> Response {
    let (headers, _) = match change_request(&context, &code, &version, request).await {
        Ok(input) => input,
        Err(denial) => return denial,
    };
    let operation = withdrawal.operation();
    let mut transaction = match context.writer.begin().await {
        Ok(transaction) => transaction,
        Err(error) => {
            return mutation_error(
                operation,
                Rejection::Storage("begin withdrawal", error),
                None,
            )
            .await;
        }
    };
    let mut locked = match LockedInstallation::acquire(&mut transaction).await {
        Ok(locked) => locked,
        Err(error) => {
            return mutation_error(operation, error, transaction.rollback().await.err()).await;
        }
    };
    let actor = match context
        .api
        .authorize_on(locked.connection(), &headers, PLUGIN_EDIT)
        .await
    {
        Ok(actor) => actor,
        Err(denial) => {
            rollback_mutation(operation, transaction).await;
            return denial;
        }
    };
    let release = match locked
        .withdraw(actor.user_id, &context.policy, &code, &version, withdrawal)
        .await
    {
        Ok(release) => release,
        Err(error) => {
            return mutation_error(operation, error, transaction.rollback().await.err()).await;
        }
    };
    if let Err(error) = transaction.commit().await {
        return mutation_error(
            operation,
            Rejection::Storage("commit withdrawal", error),
            None,
        )
        .await;
    }
    Json(release).into_response()
}

async fn rollback_mutation(
    operation: &'static str,
    transaction: galaris_database::Transaction<'_, galaris_database::Postgres>,
) {
    if let Err(error) = transaction.rollback().await {
        admin::record_operation_failure(
            operation,
            &Rejection::Storage("rollback authorization", error),
            None,
            file!(),
            line!(),
        )
        .await;
    }
}

async fn mutation_error(
    operation: &'static str,
    error: Rejection,
    rollback: Option<Error>,
) -> Response {
    admin::record_operation_failure(operation, &error, rollback.as_ref(), file!(), line!()).await;
    rejection(error)
}

async fn asset(
    State(context): State<Context>,
    Path((digest, editor)): Path<(String, String)>,
) -> Response {
    let Some(code) = editor
        .strip_suffix(".mjs")
        .filter(|code| (1..=80).contains(&code.len()))
    else {
        return not_found();
    };
    if !digest_valid(&digest) {
        return not_found();
    }
    let Ok(mut connection) = context.api.pool().acquire().await else {
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    };
    match load(&mut connection, &context.policy, Selection::Digest(&digest)).await {
        Ok(registry) => match registry.editor(&digest, code) {
            Some(bytes) => (
                [
                    (header::CONTENT_TYPE, "text/javascript; charset=utf-8"),
                    (header::CACHE_CONTROL, "no-store"),
                ],
                bytes.to_vec(),
            )
                .into_response(),
            None => not_found(),
        },
        Err(_) => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    }
}

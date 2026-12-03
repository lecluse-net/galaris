//! Shared read-only transaction and authorization for mounted application APIs.

use std::{collections::BTreeMap, future::Future, pin::Pin, sync::Arc, time::Duration};

use axum::{
    Router,
    http::{HeaderMap, StatusCode, header},
    middleware,
    response::{IntoResponse, Json, Response},
};
use galaris_authorize::role_privileges::effective_codes;
use galaris_database::{PgConnection, PgPool, query};
use galaris_i18n::{Language, default_language, render_prompt, resolve_language, t};
use galaris_params::{ParamReadError, ParameterEncryption};
use galaris_user::access::{
    AccessAuthenticator, AccessIdentity, AccessSurface, preferred_language,
};
use serde::Serialize;

use crate::protected_routes::{bearer, deployment_encryption, instance_language};

pub type ReadFuture<'db, T> =
    Pin<Box<dyn Future<Output = Result<T, galaris_database::Error>> + Send + 'db>>;

#[derive(Clone)]
pub struct ApplicationReads {
    pool: PgPool,
    encryption: Option<Arc<ParameterEncryption>>,
}

/// A checked caller and the live codes for its credential's role scope.
/// A virtual `user` gate needs no database grants, so its codes are empty.
pub struct AuthorizedRead {
    pub identity: AccessIdentity,
    pub codes: Vec<String>,
}

impl AuthorizedRead {
    /// Localize a permitted domain read's response with this verified account,
    /// on the same connection used for authorization and projection.
    pub async fn message(
        &self, connection: &mut PgConnection, key: &'static str,
    ) -> Result<&'static str, galaris_database::Error> {
        let instance = galaris_params::instance_default_language(connection).await?;
        let default = default_language(instance.as_deref());
        let preferred = preferred_language(connection, self.identity.user_id).await?;
        Ok(t(key, resolve_language(preferred.as_deref(), None, default), default))
    }
}

impl ApplicationReads {
    pub fn new(pool: PgPool) -> Self {
        Self::with_encryption(pool, deployment_encryption())
    }

    pub(crate) fn with_encryption(pool: PgPool, encryption: Option<Arc<ParameterEncryption>>) -> Self {
        Self { pool, encryption }
    }

    pub fn pool(&self) -> &PgPool {
        &self.pool
    }

    pub async fn authorize(
        &self,
        headers: &HeaderMap,
        privileges: &[&str],
    ) -> Result<AccessIdentity, Response> {
        let Some(token) = bearer(headers) else {
            return Err(self.missing_bearer().await);
        };
        let mut connection = self.pool.acquire().await.map_err(|_| internal_error())?;
        self.verify(&mut connection, token, privileges)
            .await
            .map_err(|_| internal_error())?
            .map(|caller| caller.identity)
    }

    /// Re-evaluate the exact granted role on the connection that owns the write.
    pub async fn authorize_on(
        &self,
        connection: &mut PgConnection,
        headers: &HeaderMap,
        privileges: &[&str],
    ) -> Result<AccessIdentity, Response> {
        self.authorize_context_on(connection, headers, privileges).await.map(|caller| caller.identity)
    }

    /// Also retain the effective codes when a transactional read must check
    /// both the route grant and its domain scope after taking a lock.
    pub async fn authorize_context_on(
        &self,
        connection: &mut PgConnection,
        headers: &HeaderMap,
        privileges: &[&str],
    ) -> Result<AuthorizedRead, Response> {
        let Some(token) = bearer(headers) else {
            let language = instance_language(connection)
                .await
                .map_err(|_| internal_error())?;
            return Err(unauthorized(language));
        };
        self.verify(connection, token, privileges)
            .await
            .map_err(|_| internal_error())?
    }

    async fn missing_bearer(&self) -> Response {
        let language = tokio::time::timeout(Duration::from_secs(1), async {
            let mut connection = self.pool.acquire().await?;
            instance_language(&mut connection).await
        })
        .await
        .ok()
        .and_then(Result::ok)
        .unwrap_or_else(|| default_language(None));
        unauthorized(language)
    }

    pub async fn authorized<T: Serialize>(
        &self,
        headers: &HeaderMap,
        privileges: &[&str],
        read: impl for<'a> FnOnce(&'a mut PgConnection) -> ReadFuture<'a, T> + Send,
    ) -> Response {
        self.authorized_identity(headers, privileges, move |connection, _| read(connection)).await
    }

    pub(crate) async fn authorized_identity<T: Serialize>(
        &self,
        headers: &HeaderMap,
        privileges: &[&str],
        read: impl for<'a> FnOnce(&'a mut PgConnection, AccessIdentity) -> ReadFuture<'a, T> + Send,
    ) -> Response {
        self.authorized_project(headers, privileges,
            move |connection, caller| read(connection, caller.identity),
            |result| Json(result).into_response(),
        ).await
    }

    /// Validate and project a mounted app read only after authorization, on its exact DB snapshot.
    pub async fn authorized_response(
        &self,
        headers: &HeaderMap,
        privileges: &[&str],
        read: impl for<'a> FnOnce(&'a mut PgConnection, AuthorizedRead) -> ReadFuture<'a, Response> + Send,
    ) -> Response {
        self.authorized_project(headers, privileges, read, |response| response).await
    }

    async fn authorized_project<T>(
        &self,
        headers: &HeaderMap,
        privileges: &[&str],
        read: impl for<'a> FnOnce(&'a mut PgConnection, AuthorizedRead) -> ReadFuture<'a, T> + Send,
        render: impl FnOnce(T) -> Response + Send,
    ) -> Response {
        let Some(token) = bearer(headers) else {
            return self.missing_bearer().await;
        };
        match self.project(token, privileges, read, render).await {
            Ok(response) => response,
            Err(_) => internal_error(),
        }
    }

    async fn project<T>(
        &self,
        token: &str,
        privileges: &[&str],
        read: impl for<'a> FnOnce(&'a mut PgConnection, AuthorizedRead) -> ReadFuture<'a, T> + Send,
        render: impl FnOnce(T) -> Response + Send,
    ) -> Result<Response, ParamReadError> {
        let mut snapshot = self.pool.begin().await?;
        query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ READ ONLY")
            .execute(&mut *snapshot)
            .await?;
        let response = match self.verify(&mut snapshot, token, privileges).await? {
            Ok(caller) => render(read(&mut snapshot, caller).await?),
            Err(denial) => denial,
        };
        snapshot.commit().await?;
        Ok(response)
    }

    async fn verify(
        &self,
        connection: &mut PgConnection,
        token: &str,
        privileges: &[&str],
    ) -> Result<Result<AuthorizedRead, Response>, ParamReadError> {
        if let Some(identity) = self.identity(connection, token).await? {
            // `user` is virtual. It grants ordinary authenticated access to
            // any live account, without requiring or promoting a selected role.
            if privileges.contains(&"user") {
                return Ok(Ok(AuthorizedRead { identity, codes: Vec::new() }));
            }
            let codes = effective_codes(connection, identity.user_id, identity.role_id).await?;
            if privileges
                .iter()
                .any(|required| codes.iter().any(|code| code.as_str() == *required))
            {
                Ok(Ok(AuthorizedRead { identity, codes }))
            } else {
                let default = instance_language(connection).await?;
                let preferred = preferred_language(connection, identity.user_id).await?;
                let language = resolve_language(preferred.as_deref(), None, default);
                let template = t("authorize_api.errors.missing_privilege", language, default);
                let privileges = format!(
                    "[{}]",
                    privileges
                        .iter()
                        .map(|code| format!("'{code}'"))
                        .collect::<Vec<_>>()
                        .join(", ")
                );
                let detail = render_prompt(template, &[], &[("privileges", Some(&privileges))]);
                Ok(Err((
                    StatusCode::FORBIDDEN,
                    Json(Detail { detail: &detail }),
                )
                    .into_response()))
            }
        } else {
            Ok(Err(unauthorized(instance_language(connection).await?)))
        }
    }

    async fn identity(&self, connection: &mut PgConnection, token: &str) -> Result<Option<AccessIdentity>, ParamReadError> {
        let encryption = self.encryption.as_ref().ok_or(ParamReadError::InvalidEncryptionKey)?;
        let signing_key = encryption.auth_signing_key(connection).await?;
        let verifier = AccessAuthenticator::new(&signing_key).map_err(|_| ParamReadError::InvalidSecret)?;
        Ok(verifier.authenticate_bearer(connection, token, AccessSurface::Http).await?)
    }

    /// Public reads may use an authenticated visitor's locale without requiring credentials.
    pub(crate) async fn public_language(&self, connection: &mut PgConnection, headers: &HeaderMap) -> (Language, Language) {
        let default = instance_language(connection).await.unwrap_or_default();
        let preferred = if let Some(token) = bearer(headers)
            && let Ok(Some(identity)) = self.identity(connection, token).await
        {
            preferred_language(connection, identity.user_id).await.ok().flatten()
        } else {
            None
        };
        (resolve_language(preferred.as_deref(), None, default), default)
    }
}

#[derive(Serialize)]
struct Detail<'a> {
    detail: &'a str,
}

fn internal_error() -> Response {
    StatusCode::INTERNAL_SERVER_ERROR.into_response()
}

fn unauthorized(language: galaris_i18n::Language) -> Response {
    (
        StatusCode::UNAUTHORIZED,
        [(header::WWW_AUTHENTICATE, "Bearer")],
        Json(Detail {
            detail: t("authorize_api.errors.not_authenticated", language, language),
        }),
    )
        .into_response()
}

pub fn secure_routes(router: Router) -> Router {
    router.layer(middleware::map_response(crate::readiness::security_headers))
}

pub async fn reject_method() -> Response {
    crate::readiness::method_not_allowed().await.into_response()
}

/// Decode scalar query parameters with the last-value-wins rule used by Starlette.
pub fn query_fields(query: Option<&str>) -> BTreeMap<String, String> {
    form_urlencoded::parse(query.unwrap_or_default().as_bytes())
        .into_owned().collect()
}

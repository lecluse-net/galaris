//! Authenticate browser JWTs and revocable personal API tokens against PostgreSQL.
//!
//! The caller owns the connection and the access decision after authentication.
//! In particular, role and assignment claims are hints, not current permissions.

use std::io::{BufRead, Write};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use base64::{Engine as _, engine::general_purpose::{URL_SAFE, URL_SAFE_NO_PAD}};
use galaris_database::{Error, PgConnection, Row, Settings, query, query_scalar};
use galaris_runtime_protocol::{receive, send};
use ring::hmac;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::refresh::hash;
use crate::refresh_storage::RefreshUser;

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AccessSurface {
    /// HTTP has always required the browser JWT's account ID.
    Http,
    /// Socket handshakes also accept signed historical email-only tokens.
    Socket,
}

#[derive(Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum AccessMethod {
    /// Absence of a family denotes a legacy JWT, not an active browser session.
    BrowserJwt { session_family: Option<String> },
    PersonalToken,
}

#[derive(Debug, PartialEq, Eq, Serialize)]
pub struct AccessIdentity {
    pub user_id: i32,
    pub email: String,
    pub method: AccessMethod,
    pub role_id: Option<i32>,
    pub assignment_id: Option<i32>,
    #[serde(skip)]
    bound: BoundCredential,
}

/// A revocation target for an admitted, deferred effect. This is not a bearer
/// credential and is not included in the public account projection.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum BoundCredential {
    BrowserJwt { auth_version: i32, session_family: Option<String> },
    PersonalToken { token_id: i32 },
}

impl AccessIdentity {
    pub fn bound_credential(&self) -> &BoundCredential {
        &self.bound
    }
}

/// Recheck the admitted credential with the same account-first lock order as
/// logout/refresh. The caller must own a write transaction through the action
/// and check its role and resource authorization separately.
pub async fn lock_bound_credential(
    connection: &mut PgConnection,
    user_id: i32,
    credential: &BoundCredential,
) -> Result<bool, Error> {
    let expected_version = match credential {
        BoundCredential::BrowserJwt { auth_version, .. } => Some(*auth_version),
        BoundCredential::PersonalToken { .. } => None,
    };
    let account = query_scalar::<_, i32>(
        "SELECT id FROM public.users WHERE id=$1 AND is_active
         AND ($2::integer IS NULL OR auth_version=$2) FOR SHARE",
    )
    .bind(user_id)
    .bind(expected_version)
    .fetch_optional(&mut *connection)
    .await?;
    if account.is_none() {
        return Ok(false);
    }
    let live = match credential {
        BoundCredential::BrowserJwt { session_family: None, .. } => return Ok(true),
        BoundCredential::BrowserJwt { session_family: Some(family), .. } => {
            query_scalar::<_, i32>(
                "SELECT id FROM public.user_refresh_sessions WHERE user_id=$1 AND family_id=$2
                 AND revoked_at IS NULL AND expires_at>clock_timestamp() ORDER BY id LIMIT 1 FOR SHARE",
            )
            .bind(user_id)
            .bind(family)
            .fetch_optional(connection)
            .await?
        }
        BoundCredential::PersonalToken { token_id } => {
            query_scalar::<_, i32>(
                "SELECT id FROM public.user_tokens WHERE user_id=$1 AND id=$2 AND enabled FOR SHARE",
            )
            .bind(user_id)
            .bind(token_id)
            .fetch_optional(connection)
            .await?
        }
    };
    Ok(live.is_some())
}

/// Read the request's locale for a previously authenticated account.
pub async fn preferred_language(
    connection: &mut PgConnection,
    user_id: i32,
) -> Result<Option<String>, Error> {
    let language: Option<Option<String>> = galaris_database::query_scalar(
        "SELECT language FROM public.users WHERE id = $1 AND is_active",
    )
    .bind(user_id)
    .fetch_optional(connection)
    .await?;
    Ok(language.flatten())
}

/// A live role selected by Authorize for this account, never an old JWT claim.
pub struct IssuedRole<'a> {
    pub role_id: i32,
    pub role_code: &'a str,
    pub role_name: Option<&'a str>,
    pub assignment_id: i32,
}

/// A verifier keyed with the persistent, initialized authentication secret.
pub struct AccessAuthenticator(hmac::Key);

impl AccessAuthenticator {
    pub fn new(secret: &str) -> Result<Self, &'static str> {
        if secret.trim().chars().count() < 32 {
            return Err("The internal authentication signing key is missing or invalid");
        }
        Ok(Self(hmac::Key::new(hmac::HMAC_SHA256, secret.as_bytes())))
    }

    /// Authenticate a bearer value. No credential or decision is cached. A Socket
    /// caller can run the same check again on delivery to observe revocation.
    pub async fn authenticate_bearer(
        &self,
        connection: &mut PgConnection,
        token: &str,
        surface: AccessSurface,
    ) -> Result<Option<AccessIdentity>, Error> {
        if token.is_empty() {
            return Ok(None);
        }
        if let Some(payload) = self.verified_payload(token, unix_seconds(), true) {
            return match AccessClaims::read(&payload, surface) {
                Some(claims) => authenticate_jwt(connection, claims).await,
                None => Ok(None),
            };
        }
        authenticate_personal_token(connection, token).await
    }

    /// Recover only a candidate role from the previous signed access token.
    /// Refresh authentication comes from the cookie, even when this JWT expired.
    pub fn requested_refresh_role(&self, previous_token: &str) -> Option<i32> {
        let payload = self.verified_payload(previous_token, unix_seconds(), false)?;
        payload.get("role_id").and_then(claim_id)
    }

    /// Issue the existing browser access JWT after rotating a refresh credential.
    /// Any role passed in must have just been resolved by the authorization owner.
    pub fn issue_browser_access(
        &self,
        user: &RefreshUser,
        session_family: &str,
        role: Option<IssuedRole<'_>>,
        lifetime: Duration,
    ) -> Result<String, &'static str> {
        self.issue_access(user, Some(session_family), role, lifetime)
    }

    /// Renew the role context of a validated browser JWT without issuing a new
    /// session. A legacy JWT retains the absence of a refresh family.
    pub fn issue_browser_role_switch(
        &self,
        identity: &AccessIdentity,
        display_name: Option<String>,
        role: IssuedRole<'_>,
        lifetime: Duration,
    ) -> Result<String, &'static str> {
        self.issue_browser_renewal(identity, display_name, Some(role), lifetime)
    }

    /// Renew the Bearer itself, including when its old role is no longer
    /// assigned, without issuing or extending any refresh credential.
    pub fn issue_browser_renewal(
        &self,
        identity: &AccessIdentity,
        display_name: Option<String>,
        role: Option<IssuedRole<'_>>,
        lifetime: Duration,
    ) -> Result<String, &'static str> {
        let BoundCredential::BrowserJwt { auth_version, session_family } = identity.bound_credential() else {
            return Err("Access renewal requires a browser access token");
        };
        let user = RefreshUser {
            id: identity.user_id,
            email: identity.email.clone(),
            display_name,
            auth_version: *auth_version,
        };
        self.issue_access(&user, session_family.as_deref(), role, lifetime)
    }

    fn issue_access(
        &self,
        user: &RefreshUser,
        session_family: Option<&str>,
        role: Option<IssuedRole<'_>>,
        lifetime: Duration,
    ) -> Result<String, &'static str> {
        let lifetime = i64::try_from(lifetime.as_secs()).map_err(|_| "invalid access token expiry")?;
        let expiry = unix_seconds().checked_add(lifetime).ok_or("invalid access token expiry")?;
        let mut claims = json!({
            "sub": user.email,
            "user_id": user.id,
            "display_name": user.display_name,
            "auth_version": user.auth_version,
            "exp": expiry,
        });
        if let Some(session_family) = session_family {
            claims["session_family"] = json!(session_family);
        }
        if let Some(role) = role {
            claims["role_id"] = json!(role.role_id);
            claims["role_code"] = json!(role.role_code);
            claims["role_name"] = json!(role.role_name);
            claims["assignment_id"] = json!(role.assignment_id);
        }
        let header = URL_SAFE_NO_PAD.encode(br#"{"alg":"HS256","typ":"JWT"}"#);
        let payload = serde_json::to_vec(&claims).map_err(|_| "invalid access token claims")?;
        let signed = format!("{header}.{}", URL_SAFE_NO_PAD.encode(payload));
        let signature = hmac::sign(&self.0, signed.as_bytes());
        Ok(format!("{signed}.{}", URL_SAFE_NO_PAD.encode(signature.as_ref())))
    }

    fn verified_payload(&self, token: &str, now: i64, verify_expiry: bool) -> Option<Value> {
        let (signed, signature) = token.rsplit_once('.')?;
        let (header, payload) = signed.split_once('.')?;
        let signature = decode_segment(signature)?;
        hmac::verify(&self.0, signed.as_bytes(), &signature).ok()?;
        let header: Value = serde_json::from_slice(&decode_segment(header)?).ok()?;
        if header.get("alg")?.as_str()? != "HS256" {
            return None;
        }
        let payload: Value = serde_json::from_slice(&decode_segment(payload)?).ok()?;
        let claims = payload.as_object()?;
        for key in ["sub", "jti"] {
            if claims.get(key).is_some_and(|value| !value.is_string()) {
                return None;
            }
        }
        // The existing application never supplies an expected audience. Do not
        // accept a token scoped to another application that shares the issuer.
        if claims.get("aud").is_some_and(has_audience) {
            return None;
        }
        for key in ["iat", "nbf"] {
            if let Some(value) = claims.get(key) && numeric_date(value)? > now {
                return None;
            }
        }
        if verify_expiry && let Some(value) = claims.get("exp") && numeric_date(value)? <= now {
            return None;
        }
        Some(payload)
    }
}

fn unix_seconds() -> i64 {
    let since_epoch = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |time| time.as_secs());
    i64::try_from(since_epoch).unwrap_or(i64::MAX)
}

fn decode_segment(segment: &str) -> Option<Vec<u8>> {
    if segment.ends_with('=') {
        URL_SAFE.decode(segment).ok()
    } else {
        URL_SAFE_NO_PAD.decode(segment).ok()
    }
}

fn has_audience(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(value) => *value,
        Value::Number(value) => value.as_f64() != Some(0.0),
        Value::String(value) => !value.is_empty(),
        Value::Array(value) => !value.is_empty(),
        Value::Object(value) => !value.is_empty(),
    }
}

fn numeric_date(value: &Value) -> Option<i64> {
    // Older JWT libraries accepted numeric strings and truncated numeric dates.
    match value {
        Value::Number(number) => number.as_i64().or_else(|| {
            let value = number.as_f64()?;
            (value >= i64::MIN as f64 && value < i64::MAX as f64).then(|| value as i64)
        }),
        Value::String(value) => value.trim().parse().ok(),
        _ => None,
    }
}

fn claim_id(value: &Value) -> Option<i32> {
    i32::try_from(value.as_i64()?).ok()
}

struct AccessClaims<'a> {
    user_id: Option<i32>,
    email: &'a str,
    auth_version: i32,
    session_family: Option<&'a str>,
    role_id: Option<i32>,
    assignment_id: Option<i32>,
}

impl<'a> AccessClaims<'a> {
    fn read(value: &'a Value, surface: AccessSurface) -> Option<Self> {
        let user_id = match value.get("user_id") {
            Some(value) if !value.is_null() => Some(claim_id(value)?),
            _ if matches!(surface, AccessSurface::Socket) => None,
            _ => return None,
        };
        let session_family = match value.get("session_family") {
            Some(value) if !value.is_null() => Some(value.as_str()?),
            _ => None,
        };
        Some(Self {
            user_id,
            email: value.get("sub")?.as_str()?,
            auth_version: match value.get("auth_version") {
                Some(value) => claim_id(value)?,
                None => 0,
            },
            session_family,
            role_id: value.get("role_id").and_then(claim_id),
            assignment_id: value.get("assignment_id").and_then(claim_id),
        })
    }
}

async fn authenticate_jwt(
    connection: &mut PgConnection,
    claims: AccessClaims<'_>,
) -> Result<Option<AccessIdentity>, Error> {
    // Check account state and family revocation within one statement snapshot.
    // Email and account ID must agree even if the request uses the legacy form.
    let row = query(
        "SELECT u.id, u.email FROM public.users AS u
         WHERE u.email = $1
           AND ($2::integer IS NULL OR u.id = $2)
           AND u.auth_version = $3 AND u.is_active
           AND ($4::varchar IS NULL OR EXISTS (
               SELECT FROM public.user_refresh_sessions AS s
               WHERE s.user_id = u.id AND s.family_id = $4
                 AND s.revoked_at IS NULL AND s.expires_at > statement_timestamp()
           ))",
    )
    .bind(claims.email)
    .bind(claims.user_id)
    .bind(claims.auth_version)
    .bind(claims.session_family)
    .fetch_optional(connection)
    .await?;
    row.map(|row| {
        Ok(AccessIdentity {
            user_id: row.try_get("id")?,
            email: row.try_get("email")?,
            method: AccessMethod::BrowserJwt {
                session_family: claims.session_family.map(str::to_owned),
            },
            role_id: claims.role_id,
            assignment_id: claims.assignment_id,
            bound: BoundCredential::BrowserJwt {
                auth_version: claims.auth_version,
                session_family: claims.session_family.map(str::to_owned),
            },
        })
    })
    .transpose()
}

async fn authenticate_personal_token(
    connection: &mut PgConnection,
    token: &str,
) -> Result<Option<AccessIdentity>, Error> {
    let token_hash = hash(token);
    let row = query(
        "SELECT u.id, u.email, t.id AS token_id FROM public.user_tokens AS t
         JOIN public.users AS u ON u.id = t.user_id
         WHERE t.token_hash = $1 AND t.enabled AND u.is_active",
    )
    .bind(token_hash)
    .fetch_optional(connection)
    .await?;
    row.map(|row| {
        Ok(AccessIdentity {
            user_id: row.try_get("id")?,
            email: row.try_get("email")?,
            method: AccessMethod::PersonalToken,
            role_id: None,
            assignment_id: None,
            bound: BoundCredential::PersonalToken { token_id: row.try_get("token_id")? },
        })
    })
    .transpose()
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AuthenticateRequest {
    database: Settings,
    secret: String,
    token: String,
    surface: AccessSurface,
}

/// Internal command adapter for exercising the same port against isolated PostgreSQL.
pub fn run(input: &mut impl BufRead, output: &mut impl Write) -> Result<(), String> {
    let request: AuthenticateRequest =
        serde_json::from_value(receive(input)?).map_err(|_| "invalid access authentication request")?;
    let verifier = AccessAuthenticator::new(&request.secret)?;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|_| "could not start access authentication runtime")?;
    let identity = runtime.block_on(async {
        let mut connection = request.database.connect_read_only("galaris-user-access").await?;
        verifier.authenticate_bearer(&mut connection, &request.token, request.surface).await
            .map_err(|error| request.database.diagnostic(&error))
    })?;
    send(output, json!(identity)).map_err(str::to_owned)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_rotated_cookie_can_keep_only_a_verified_role_hint_from_an_expired_jwt() {
        let signer = AccessAuthenticator::new("synthetic-browser-signing-key-00001").unwrap();
        let other_signer = AccessAuthenticator::new("synthetic-browser-signing-key-00002").unwrap();
        let user = RefreshUser {
            id: 8,
            email: "synthetic-session@example.test".into(),
            display_name: None,
            auth_version: 3,
        };
        let token = signer.issue_browser_access(&user, "rotated-family", Some(IssuedRole {
            role_id: 14, role_code: "member", role_name: Some("Member"), assignment_id: 18,
        }), Duration::ZERO).unwrap();
        assert!(signer.verified_payload(&token, unix_seconds(), true).is_none());
        assert_eq!(signer.requested_refresh_role(&token), Some(14));
        assert_eq!(other_signer.requested_refresh_role(&token), None);

        let issued = signer.issue_browser_access(&user, "rotated-family", None, Duration::from_secs(60)).unwrap();
        let payload = signer.verified_payload(&issued, unix_seconds(), true).unwrap();
        let claims = AccessClaims::read(&payload, AccessSurface::Http).unwrap();
        assert_eq!(claims.user_id, Some(8));
        assert_eq!(claims.email, "synthetic-session@example.test");
        assert_eq!(claims.auth_version, 3);
        assert_eq!(claims.session_family, Some("rotated-family"));
        assert_eq!(claims.role_id, None);
        assert_eq!(claims.assignment_id, None);
    }
}

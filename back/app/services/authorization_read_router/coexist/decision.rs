//! Human decisions for the shared journal. A generic approval never releases a
//! Rust-owned parked operation, whose producer must revalidate its own proof.
use super::*;
use crate::{
    app::services::{authorization_views, runtime_permissions},
    core::params::crypto::Encryption,
};
type Tx<'a> = Transaction<'a, Postgres>;

const VISIBLE: &str =
    " FROM public.service_action_authorizations r JOIN public.agents a ON a.id=r.agent_id
    WHERE r.id=$1 AND ($2 OR r.approver_user_id=$3 OR (a.user_id=$3 AND a.deleted_at IS NULL))";

async fn native(
    db: &mut Tx<'_>,
    scope: &Scope,
    id: Uuid,
    key: Option<&Encryption>,
) -> Result<Option<bool>, sqlx::Error> {
    let row:Option<(bool,Option<String>,String)>=sqlx::query_as(&format!("SELECT (r.dispatch_expected OR (r.status IN ('pending','approved') AND r.runtime='internal' AND r.source='mcp' AND r.context_key LIKE ANY(ARRAY['conversation:%','native-work:%','native-deep:%'])) OR
        EXISTS(SELECT FROM messenger_interactions i WHERE i.id=r.interaction_id AND i.metadata->'native_decision'='true'::jsonb)
        OR EXISTS(SELECT FROM deep_sessions d WHERE r.context_key LIKE 'deep:'||d.id::text||':submission:%'
            AND d.target#>'{{metadata,rust_native_text}}'='true'::jsonb)
        OR EXISTS(SELECT FROM work w WHERE r.context_key='work:'||w.id::text AND w.lease_owner='rust-task-text')),
        CASE WHEN r.approver_user_id=$3 AND (a.user_id=$3 OR r.source='domain')
             AND r.status IN ('pending','approved') THEN r.encrypted_arguments END, r.fingerprint
        {VISIBLE}")).bind(id).bind(scope.manage_all).bind(scope.viewer).fetch_optional(&mut **db).await?;
    // A native principal or runtime stores a sealed operation envelope. Only
    // its producer can open and authorize it. Python stores the exact signed
    // arguments, so verify their original bytes without re-encoding numbers.
    Ok(row.map(|(native, encrypted, digest)| {
        native
            || encrypted.is_some_and(|ciphertext| {
                key.and_then(|key| {
                    key.decrypt(&ciphertext).ok().map(|text| {
                        hex::encode(key.authenticate(b"galaris-action-v1:", text.as_bytes()))
                            != digest
                    })
                })
                .unwrap_or(true)
            })
    }))
}

fn redact(value: &mut Value) {
    match value {
        Value::Array(values) => values.iter_mut().for_each(redact),
        Value::Object(object) => {
            for (k, v) in object {
                let lower = k.to_lowercase();
                if [
                    "password",
                    "secret",
                    "token",
                    "credential",
                    "api_key",
                    "authorization",
                    "headers",
                    "mime_bytes",
                    "base64",
                ]
                .iter()
                .any(|key| lower.contains(*key))
                {
                    *v = json!("[redacted]");
                } else {
                    redact(v);
                }
            }
        }
        Value::String(s)
            if s.to_ascii_lowercase().starts_with("https://")
                || s.to_ascii_lowercase().starts_with("http://") =>
        {
            *s = match reqwest::Url::parse(s) {
                Ok(mut url) => {
                    let _ = url.set_username("");
                    let _ = url.set_password(None);
                    url.set_query(None);
                    url.set_fragment(None);
                    url.to_string()
                }
                Err(_) => "[redacted URL]".into(),
            }
        }
        _ => {}
    }
}

fn presentation(row: &Value, args: &Value) -> Value {
    let mail = row["source"] == "domain"
        && matches!(
            row["capability_name"].as_str(),
            Some("mail_send" | "mail_reply" | "mail_forward")
        );
    let fields = if mail && args["prepared"].is_object() {
        &args["prepared"]
    } else {
        args
    };
    let fields=fields.as_object().into_iter().flatten().filter(|(k,v)|{
        !(v.is_null() || v.as_str()==Some("") || (row["capability_name"]=="mail_process" && k.as_str()=="message_ref"))
          && (!mail || matches!(k.as_str(),"to"|"cc"|"bcc"|"subject"|"body"|"html_body"|"attachments"|"reply_to"))
    }).map(|(key,value)|json!({"label":key,"value":value.as_str().map(str::to_owned).unwrap_or_else(||value.to_string())})).collect::<Vec<_>>();
    json!({"title":row["title"],"fields":fields})
}

async fn reusable(
    db: &mut Tx<'_>,
    key: &Encryption,
    agent: i32,
    id: Uuid,
) -> Result<bool, sqlx::Error> {
    let Some(digest) = runtime_permissions::current_digest(db, key, agent).await? else {
        return Ok(false);
    };
    if !crate::app::services::runtime_grants::journal::review(db, key, agent, id).await? {
        return Ok(false);
    }
    sqlx::query_scalar("SELECT EXISTS(SELECT FROM service_action_authorizations r JOIN agents a ON a.id=r.agent_id
        WHERE r.id=$1 AND r.agent_id=$2 AND a.deleted_at IS NULL AND a.authorization_version=r.policy_version
        AND r.status='pending' AND (r.expires_at IS NULL OR r.expires_at>clock_timestamp())
        AND r.approver_user_id=a.user_id AND r.remember_configuration_fingerprint=$3
        AND r.source='runtime' AND r.capability_kind='tool' AND r.runtime='openai_messages'
        AND r.mode='ask' AND r.policy_source='software' AND r.connection_id IS NULL
        AND (r.runtime_grant_ref IS NULL OR EXISTS(
           SELECT FROM runtime_run_grants g WHERE g.id=r.runtime_grant_id AND g.agent_id=r.agent_id
           AND g.active AND g.context_key=r.context_key AND (g.expires_at IS NULL OR g.expires_at>clock_timestamp()))))")
        .bind(id).bind(agent).bind(digest).fetch_one(&mut **db).await
}

pub(in crate::app::services::authorization_read_router::coexist) async fn detail(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
) -> Result<Json<Value>, ApiError> {
    let (mut db, scope) = authorize_reader(&state, &actor, &headers).await?;
    if native(&mut db, &scope, id, state.encryption.as_deref())
        .await?
        .ok_or_else(|| not_found(&headers))?
    {
        db.rollback().await?;
        return Box::pin(super::super::detail(State(state), actor, headers, Path(id)))
            .await
            .map(|Json(row)| Json(json!(row)));
    }
    let channels = crate::app::services::management_read::configured_channels(&mut db).await?;
    let (agent,mut row,ciphertext):(i32,Value,Option<String>)=sqlx::query_as(
        "WITH visible AS (
            SELECT r.*,a.deleted_at IS NULL AND (a.user_id=$3 OR $2) AS managed,
                a.deleted_at IS NULL AND r.approver_user_id=$3 AND (r.source='domain' OR a.user_id=$3) AS reviewer,
                r.runtime_permission_id IS NOT NULL OR coalesce(r.decision_source='human' AND
                  r.policy_source='connection' AND r.mode IN ('enabled','disabled'),false) AS remembered
            FROM service_action_authorizations r JOIN agents a ON a.id=r.agent_id
            WHERE r.id=$1 AND ($2 OR r.approver_user_id=$3 OR (a.user_id=$3 AND a.deleted_at IS NULL)))
        SELECT r.agent_id,jsonb_build_object('id',r.id,'agent_id',r.agent_id,'approver_user_id',r.approver_user_id,
            'source',r.source,'capability_kind',r.capability_kind,'capability_name',r.capability_name,
            'runtime',r.runtime,'status',r.status,'preview',r.preview,'decision_source',r.decision_source,
            'remembered',r.remembered,'created_at',r.created_at,'expires_at',r.expires_at,
            'decided_at',r.decided_at,'claimed_at',r.claimed_at,'finished_at',r.finished_at,
            'notification_failed',r.notification_failed_at IS NOT NULL,'service_code',s.code,'service_label',s.label,
            'calendar',jsonb_typeof(s.calendar_config)='object','messenger',s.messenger_config->>'service'=ANY($4::text[]),
            'can_cancel',r.managed AND r.status IN ('pending','approved'),
            'can_answer',coalesce(r.reviewer AND r.status='pending' AND (r.expires_at IS NULL OR r.expires_at>now()),false),
            'selected_option_id',CASE WHEN r.decision_source='human' AND r.decided_at IS NOT NULL
              THEN (CASE WHEN r.status='denied' THEN 'deny' ELSE 'allow' END)
                || (CASE WHEN r.remembered THEN '_always' ELSE '' END) END),
            CASE WHEN r.reviewer THEN r.encrypted_arguments END
        FROM visible r LEFT JOIN services s ON s.id=r.service_id")
        .bind(id).bind(scope.manage_all).bind(scope.viewer).bind(channels)
        .fetch_optional(&mut *db).await?.ok_or_else(||not_found(&headers))?;
    let labels = &LABELS[language_text(&actor, &headers, ["en", "fr", "zh"])];
    row["title"] = json!(title(labels, &row));
    for field in ["service_code", "service_label", "calendar", "messenger"] {
        row.as_object_mut()
            .ok_or_else(ApiError::internal)?
            .remove(field);
    }
    row["can_remember"] = Value::Bool(false);
    if let Some(ciphertext) = ciphertext {
        let key = state.encryption.as_deref().ok_or_else(ApiError::internal)?;
        let plain = key.decrypt(&ciphertext).map_err(|_| ApiError::internal())?;
        let mut args: Value = serde_json::from_str(&plain).map_err(|_| ApiError::internal())?;
        redact(&mut args);
        row["presentation"] = presentation(&row, &args);
        row["arguments"] = args;
        if row["can_answer"] == true {
            let remember = row["source"] == "runtime" && reusable(&mut db, key, agent, id).await?;
            row["can_remember"] = Value::Bool(remember);
            row["decision_scope"] = json!(language_text(
                &actor,
                &headers,
                if remember {
                    [
                        "You may remember this choice for this agent and harness configuration.",
                        "Vous pouvez mémoriser ce choix pour cet agent et cette configuration du harnais.",
                        "可为此智能体及当前配置记住选择。",
                    ]
                } else {
                    [
                        "This decision applies only to this action.",
                        "Cette décision concerne uniquement cette action.",
                        "此决定仅适用于本次操作。",
                    ]
                }
            ));
        }
    }
    db.commit().await?;
    Ok(Json(row))
}

pub(in crate::app::services::authorization_read_router::coexist) async fn answer(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    Json(choice): Json<ActionAnswer>,
) -> Result<Json<Accepted>, ApiError> {
    actor.require_web_session(&headers)?;
    let mut db = state.pool.begin().await?;
    let scope = authorize_decider(&mut db, &actor, &headers).await?;
    if native(&mut db, &scope, id, state.encryption.as_deref())
        .await?
        .ok_or_else(|| not_found(&headers))?
    {
        db.rollback().await?;
        return Box::pin(super::super::answer(
            State(state),
            actor,
            headers,
            Path(id),
            Json(choice),
        ))
        .await;
    }
    let (agent,mail):(i32,bool)=sqlx::query_as("SELECT a.id,EXISTS(SELECT FROM mail_outbound_deliveries d
          WHERE d.authorization_id=r.id AND d.approval_required)
        FROM agents a JOIN service_action_authorizations r ON r.agent_id=a.id
        WHERE r.id=$1 AND a.deleted_at IS NULL AND r.approver_user_id=$2 AND (r.source='domain' OR a.user_id=$2)
        FOR NO KEY UPDATE OF a").bind(id).bind(scope.viewer).fetch_optional(&mut *db).await?.ok_or_else(||closed(&headers))?;
    actor.lock_grant(&mut db, &headers, DECIDE).await?;
    if mail {
        if choice.remember
            || !authorization_views::answer_once(&mut db, &actor, id, choice.approved).await?
        {
            return Err(closed(&headers));
        }
    } else {
        let (runtime,name,expired):(bool,String,bool)=sqlx::query_as(
            "SELECT source='runtime' AND runtime='openai_messages' AND connection_id IS NULL,capability_name,
             expires_at IS NOT NULL AND expires_at<=clock_timestamp()
             FROM service_action_authorizations WHERE id=$1 AND agent_id=$2 AND status='pending'
             AND approver_user_id=$3 AND NOT dispatch_expected FOR UPDATE")
            .bind(id).bind(agent).bind(scope.viewer).fetch_optional(&mut *db).await?.ok_or_else(||closed(&headers))?;
        if expired {
            sqlx::query("UPDATE service_action_authorizations SET status='expired',wake_due_at=now(),finished_at=now(),
                notification_due_at=NULL,encrypted_arguments=NULL WHERE id=$1").bind(id).execute(&mut *db).await?;
            crate::app::messenger::choices::sync_authorizations(&mut db, Some(id)).await?;
            db.commit().await?;
            return Err(closed(&headers));
        }
        if runtime {
            let key = state.encryption.as_deref().ok_or_else(ApiError::internal)?;
            if matches!(
                runtime_permissions::matching(&mut db, key, agent, &name).await?,
                Some((_, false))
            ) {
                return Err(closed(&headers));
            }
            if choice.remember {
                if !reusable(&mut db, key, agent, id).await?
                    || !runtime_permissions::set(
                        &mut db,
                        key,
                        scope.viewer,
                        agent,
                        "openai_messages",
                        &name,
                        Some(choice.approved),
                    )
                    .await?
                {
                    return Err(closed(&headers));
                }
                let bound=sqlx::query("UPDATE service_action_authorizations r SET runtime_permission_id=p.id
                     FROM runtime_action_permissions p WHERE r.id=$1 AND p.agent_id=r.agent_id AND p.runtime=r.runtime
                     AND p.capability_name=r.capability_name AND p.approver_user_id=r.approver_user_id
                     AND p.configuration_fingerprint=r.remember_configuration_fingerprint
                     AND p.policy_version=r.policy_version AND p.revoked_at IS NULL AND p.allowed=$2")
                    .bind(id).bind(choice.approved).execute(&mut *db).await?;
                if bound.rows_affected() != 1 {
                    return Err(closed(&headers));
                }
            }
        } else if choice.remember {
            return Err(closed(&headers));
        }
        let changed=sqlx::query("UPDATE service_action_authorizations SET
            status=CASE WHEN $2 THEN 'approved' ELSE 'denied' END,
            decision_source='human',decided_at=statement_timestamp(),wake_due_at=statement_timestamp(),
            notification_due_at=NULL,encrypted_arguments=CASE WHEN $2 THEN encrypted_arguments END,
            finished_at=CASE WHEN NOT $2 THEN statement_timestamp() END
            WHERE id=$1 AND status='pending' AND (expires_at IS NULL OR expires_at>statement_timestamp())")
            .bind(id).bind(choice.approved).execute(&mut *db).await?;
        if changed.rows_affected() != 1 {
            return Err(closed(&headers));
        }
        crate::app::messenger::choices::sync_authorizations(&mut db, Some(id)).await?;
    }
    crate::core::websocket::notify(&mut db, "approval.wake", None, Value::Null).await?;
    db.commit().await?;
    Ok(Json(Accepted { accepted: true }))
}

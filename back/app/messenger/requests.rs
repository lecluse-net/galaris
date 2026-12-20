//! Remembered decisions are bound to the manager holding responsibility now.
//! The caller locks the agent before inspecting or requesting any decision.
use std::collections::BTreeMap;

use serde_json::json;
use sqlx::{Postgres, Transaction};
use uuid::Uuid;

use super::process_choices::Recipient;
use crate::core::http::ApiError;

type Tx<'a> = Transaction<'a, Postgres>;

#[cfg(test)]
pub(crate) async fn decision(
    db: &mut Tx<'_>,
    agent: i32,
    manager: i32,
    key: &str,
) -> Result<Option<bool>, sqlx::Error> {
    Ok(decisions(db, agent, manager, &[key.to_owned()]).await?.remove(key))
}

/// Lock the manager's current decisions together in a stable order. Missing and
/// pending answers are absent, so neither can be mistaken for an explicit denial.
pub(crate) async fn decisions(
    db: &mut Tx<'_>,
    agent: i32,
    manager: i32,
    keys: &[String],
) -> Result<BTreeMap<String, bool>, sqlx::Error> {
    if keys.is_empty() {
        return Ok(BTreeMap::new());
    }
    let rows = sqlx::query_as::<_, (String, bool)>(
        "SELECT permission_key, allowed FROM public.permission_decisions
         WHERE agent_id=$1 AND approver_user_id=$2 AND permission_key=ANY($3)
           AND deleted_at IS NULL AND allowed IS NOT NULL
         ORDER BY permission_key FOR SHARE",
    )
    .bind(agent)
    .bind(manager)
    .bind(keys)
    .fetch_all(&mut **db)
    .await?;
    Ok(rows.into_iter().collect())
}

pub(crate) struct Request<'a> {
    pub agent: i32,
    pub manager: i32,
    pub key: &'a str,
    pub language: &'a str,
    pub question: &'a str,
    pub always: Option<(&'a str, &'a str)>,
}

pub(crate) async fn request_permission(
    db: &mut Tx<'_>,
    request: Request<'_>,
) -> Result<Option<bool>, ApiError> {
    let Request {
        agent,
        manager,
        key,
        language,
        question,
        always,
    } = request;
    sqlx::query(
        "WITH retired AS (
           UPDATE public.permission_decisions SET deleted_at=clock_timestamp()
           WHERE agent_id=$1 AND permission_key=$2 AND approver_user_id<>$3
             AND deleted_at IS NULL RETURNING interaction_id
         )
         UPDATE public.messenger_interactions SET expires_at=clock_timestamp()
         WHERE id IN (SELECT interaction_id FROM retired) AND status='PENDING'",
    )
    .bind(agent)
    .bind(key)
    .bind(manager)
    .execute(&mut **db)
    .await?;
    sqlx::query(
        "INSERT INTO public.permission_decisions(id,agent_id,permission_key,approver_user_id,question)
         VALUES($1,$2,$3,$4,$5) ON CONFLICT(agent_id,permission_key) WHERE deleted_at IS NULL DO NOTHING",
    ).bind(Uuid::new_v4()).bind(agent).bind(key).bind(manager).bind(question)
        .execute(&mut **db).await?;
    let (id, allowed, leased): (Uuid, Option<bool>, bool) = sqlx::query_as(
        "SELECT id,allowed,coalesce(notification_after>clock_timestamp() AND interaction_id IS NULL,false)
         FROM public.permission_decisions WHERE agent_id=$1 AND permission_key=$2
           AND approver_user_id=$3 AND deleted_at IS NULL FOR UPDATE",
    ).bind(agent).bind(key).bind(manager).fetch_one(&mut **db).await?;
    if allowed.is_some() || leased {
        return Ok(allowed);
    }
    let previous: Option<(Uuid, bool)> = sqlx::query_as(
        "SELECT id,coalesce((expires_at IS NULL OR expires_at>clock_timestamp())
           AND (metadata->>'always_key') IS NOT DISTINCT FROM $2::text
           AND ($2 IS NULL OR options @> '[{\"id\":\"deny_always\"}]'::jsonb),false)
         FROM public.messenger_interactions WHERE kind='remembered_permission'
           AND metadata->>'permission_decision_id'=$1 AND status IN ('QUEUED','PENDING','PROCESSING')
         ORDER BY created_at DESC LIMIT 1 FOR UPDATE",
    )
    .bind(id.to_string())
    .bind(always.map(|a| a.0))
    .fetch_optional(&mut **db)
    .await?;
    let interaction = if let Some((existing, true)) = previous {
        existing
    } else {
        if let Some((old, _)) = previous {
            sqlx::query(
                "UPDATE public.messenger_interactions SET expires_at=clock_timestamp()
                         WHERE id=$1 AND status IN ('QUEUED','PENDING')",
            )
            .bind(old)
            .execute(&mut **db)
            .await?;
        }
        let [title, allow, deny, all, none] = match language {
            "fr" => [
                "Demande d’autorisation",
                "Autoriser et mémoriser",
                "Refuser et mémoriser",
                "Toujours autoriser tous les sites",
                "Toujours interdire tous les sites",
            ],
            "zh" => [
                "授权请求",
                "允许并记住",
                "拒绝并记住",
                "始终允许所有网站",
                "始终禁止所有网站",
            ],
            _ => [
                "Permission request",
                "Allow and remember",
                "Deny and remember",
                "Always allow all sites",
                "Always deny all sites",
            ],
        };
        let mut options = vec![
            json!({"id":"allow","label":allow,"aliases":["yes","oui","ok","是"]}),
            json!({"id":"deny","label":deny,"aliases":["no","non","否"]}),
        ];
        let mut metadata = json!({"permission_decision_id":id, "language":language, "interpretation_required":false});
        let mut body = question.to_owned();
        if let Some((scope, prompt)) = always {
            options.push(json!({"id":"allow_always","label":all,"aliases":[]}));
            options.push(json!({"id":"deny_always","label":none,"aliases":[]}));
            metadata["always_key"] = json!(scope);
            metadata["always_question"] = json!(prompt);
            body.push_str("\n\n");
            body.push_str(prompt);
        }
        let interaction = Uuid::new_v4();
        if let Some(recipient) = Recipient::permission_manager(db, agent, manager).await? {
            recipient
                .ask_permission(db, interaction, title, &body, metadata, json!(options))
                .await
                .map_err(|_| unavailable())?;
        } else {
            // External clients (including live OneBot sockets) still belong to
            // the Messenger supervisor. Commit one durable choice with its decision.
            let reference = interaction.simple().to_string()[..8].to_ascii_uppercase();
            sqlx::query(
                "INSERT INTO public.messenger_interactions
                 (id,reference,kind,status,agent_id,title,body,options,metadata,expires_at)
                 VALUES ($1,$2,'remembered_permission','QUEUED',$3,$4,$5,$6,$7,
                         clock_timestamp()+interval '7 days')",
            )
            .bind(interaction)
            .bind(reference)
            .bind(agent)
            .bind(title)
            .bind(body)
            .bind(json!(options))
            .bind(metadata)
            .execute(&mut **db)
            .await?;
        }
        interaction
    };
    sqlx::query("UPDATE public.permission_decisions SET interaction_id=$2,notification_after=NULL WHERE id=$1
            AND (interaction_id IS DISTINCT FROM $2 OR notification_after IS NOT NULL)")
        .bind(id).bind(interaction).execute(&mut **db).await?;
    Ok(None)
}

fn unavailable() -> ApiError {
    ApiError::new(
        axum::http::StatusCode::SERVICE_UNAVAILABLE,
        "Permission delivery unavailable",
    )
}

use super::*;

#[derive(Deserialize)]
pub(super) struct Resolution {
    evidence: String,
    decision: String,
    notification: Option<Notification>,
}

#[derive(Deserialize)]
struct Notification {
    kind: String,
    link_id: Uuid,
    attempt_number: i32,
}

pub(super) async fn resolve(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    path: RoundPath,
    body: Result<Json<Resolution>, JsonRejection>,
) -> Result<Json<Value>, ApiError> {
    let (mut tx, id, owner) = access(&state, &actor, &headers, path, true).await?;
    let Json(update) = body.map_err(|_| invalid(&headers))?;
    if !matches!(update.decision.as_str(), "DELIVERED" | "SKIPPED")
        || !(10..=2000).contains(&update.evidence.chars().count())
        || update.evidence.contains('\0')
        || update.notification.as_ref().is_some_and(|target| {
            target.attempt_number < 0 || !matches!(target.kind.as_str(), "work" | "process")
        })
    {
        return Err(invalid(&headers));
    }
    target(&mut tx, id, owner, &headers, true).await?;
    let conflict = || {
        ApiError::new(
            StatusCode::CONFLICT,
            localized(
                &headers,
                [
                    "The delivery changed or verification evidence is insufficient. Refresh the details before trying again.",
                    "La livraison a changé ou la justification est insuffisante. Actualisez le détail avant de réessayer.",
                    "交付状态已更改或验证依据不足。请刷新后重试。",
                ],
            ),
        )
    };
    let evidence = update.evidence.trim();
    if evidence.chars().count() < 10 {
        return Err(conflict());
    }
    let decision = &update.decision;
    let user = actor.user.id;
    if let Some(notice) = update.notification {
        // Only these two domain-owned tables are valid notification targets.
        let (table, column) = match notice.kind.as_str() {
            "work" => ("conversation_work_links", "work_link_id"),
            _ => ("conversation_process_links", "process_link_id"),
        };
        let open=sqlx::query_scalar::<_,bool>(&format!("SELECT notification_state='UNKNOWN' AND notification_lease_token IS NULL
            FROM public.{table} WHERE id=$1 AND round_id=$2 AND notification_attempt_count=$3 FOR UPDATE"))
            .bind(notice.link_id).bind(id).bind(notice.attempt_number).fetch_optional(&mut *tx).await?.ok_or_else(conflict)?;
        let replay=sqlx::query_scalar::<_,bool>(&format!("SELECT actor_user_id IS NOT DISTINCT FROM $3 AND decision=$4 AND evidence=$5
            FROM public.conversation_notification_resolutions WHERE {column}=$1 AND attempt_number=$2"))
            .bind(notice.link_id).bind(notice.attempt_number).bind(user).bind(decision).bind(evidence).fetch_optional(&mut *tx).await?;
        match replay {
            Some(true) => {}
            None if open => {
                sqlx::query(&format!("INSERT INTO public.conversation_notification_resolutions (id,{column},attempt_number,actor_user_id,decision,evidence)
                    VALUES(gen_random_uuid(),$1,$2,$3,$4,$5)")).bind(notice.link_id).bind(notice.attempt_number)
                    .bind(user).bind(decision).bind(evidence).execute(&mut *tx).await?;
                sqlx::query(&format!(
                    "UPDATE public.{table} SET notification_state=$2 WHERE id=$1"
                ))
                .bind(notice.link_id)
                .bind(decision)
                .execute(&mut *tx)
                .await?;
            }
            _ => return Err(conflict()),
        }
    } else {
        let replay = sqlx::query_scalar::<_, bool>(
            "SELECT actor_user_id IS NOT DISTINCT FROM $2 AND decision=$3 AND evidence=$4
            FROM public.conversation_delivery_resolutions WHERE round_id=$1",
        )
        .bind(id)
        .bind(user)
        .bind(decision)
        .bind(evidence)
        .fetch_optional(&mut *tx)
        .await?;
        match replay {
            Some(true) => {}
            Some(false) => return Err(conflict()),
            None => {
                if sqlx::query(
                    "UPDATE public.conversation_rounds SET delivery_state=$2
                    WHERE id=$1 AND delivery_state='UNKNOWN' AND lease_token IS NULL",
                )
                .bind(id)
                .bind(decision)
                .execute(&mut *tx)
                .await?
                .rows_affected()
                    != 1
                {
                    return Err(conflict());
                }
                sqlx::query("INSERT INTO public.conversation_delivery_resolutions (id,round_id,actor_user_id,decision,evidence)
                    VALUES(gen_random_uuid(),$1,$2,$3,$4)").bind(id).bind(user).bind(decision).bind(evidence).execute(&mut *tx).await?;
            }
        }
    }
    detail(tx, id, owner, &headers).await
}

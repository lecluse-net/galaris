//! An exact inbound receipt or its canonical Messenger room establishes the
//! origin. Never match mail by subject, sender or a provider UID alone.
use super::*;

#[derive(Deserialize)]
pub(super) struct Target {
    receipt_id: Option<Uuid>,
    connection_id: Option<i32>,
    message_ref: Option<String>,
}

pub(super) async fn list(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Query(target): Query<Target>,
) -> Result<Json<Vec<Value>>, ApiError> {
    let (mut tx, scope) = scoped(&state, &actor, &headers, true).await?;
    if !scope.include_work {
        return Err(authorize::missing_privileges(&headers, WORK));
    }
    let source = target.resolve(&mut tx, &scope, &headers).await?;
    let entries = source.operations(&mut tx, &scope, &actor).await?;
    tx.commit().await?;
    Ok(Json(entries))
}

struct Origin {
    connection: Option<i32>,
    agent: Option<i32>,
    reference: String,
    direct_work: Option<Uuid>,
}

impl Target {
    async fn resolve(
        self,
        db: &mut PgConnection,
        scope: &Scope,
        headers: &HeaderMap,
    ) -> Result<Origin, ApiError> {
        match (self.receipt_id, self.connection_id, self.message_ref) {
            (Some(receipt), None, None) => {
                let row = scope.receipt(db, receipt, false).await?.ok_or_else(|| missing(headers))?;
                Ok(Origin {
                    connection: row.receipt.connection_id,
                    agent: row.receipt.agent_id,
                    reference: row.receipt.message_ref,
                    direct_work: row.receipt.direct_work,
                })
            }
            (None, Some(connection), Some(reference))
                if !reference.is_empty() && reference.len() <= 2048 =>
            {
                // A legacy room may exist without a receipt. Resolve the
                // active managed account and its optional direct link together.
                let (agent, direct_work) = sqlx::query_as::<_, (i32, Option<Uuid>)>(
                    "SELECT a.id,r.work_id FROM public.connections c
                     JOIN public.agents a ON a.id=c.agent_id AND a.deleted_at IS NULL
                     JOIN public.services s ON s.id=c.service_id
                     LEFT JOIN public.mail_inbound_receipts r ON r.connection_id=c.id
                       AND r.agent_id=a.id AND r.message_ref=$4
                     WHERE c.id=$1 AND c.active AND jsonb_typeof(s.mail_config)='object'
                       AND ($2 OR a.user_id=$3)",
                )
                .bind(connection)
                .bind(scope.global)
                .bind(scope.viewer)
                .bind(&reference)
                .fetch_optional(db)
                .await?
                .ok_or_else(|| missing(headers))?;
                Ok(Origin {
                    connection: Some(connection),
                    agent: Some(agent),
                    reference,
                    direct_work,
                })
            }
            _ => Err(invalid(headers)),
        }
    }
}

impl Origin {
    async fn operations(
        self,
        db: &mut PgConnection,
        scope: &Scope,
        actor: &Actor,
    ) -> Result<Vec<Value>, sqlx::Error> {
        let Some(agent) = self.agent else { return Ok(Vec::new()) };
        let mut roots: Vec<_> = self.direct_work.into_iter().collect();
        if let Some(connection_id) = self.connection {
            roots.extend(
                live_work_for_inbound_rooms(
                    db,
                    "mail",
                    &[InboundRoom { connection_id, agent_id: agent, room: &self.reference }],
                )
                .await?
                .into_iter()
                .flatten(),
            );
        }
        if roots.is_empty() {
            return Ok(Vec::new());
        }
        let rows = crate::app::work::mail_operations(
            db, &roots, agent, (!scope.global).then_some(scope.viewer),
        )
        .await?;
        let (ids, mut entries): (Vec<_>, Vec<_>) = rows.into_iter().unzip();
        entries.extend(crate::app::process::visible_work_runs(db, actor, &ids).await?);
        Ok(entries)
    }
}

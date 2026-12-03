//! Human review of the standalone Chat Task proposal. Only the Conversation
//! owner's authenticated checkpoint can authorize a decision. A durable wake
//! on that exact approval is a hint for the worker, not a Task creation permit.

use std::env;

use galaris_database::{Error, PgConnection, Postgres, Row, Transaction, query, query_scalar};
use galaris_params::ParameterEncryption;
use galaris_services::private_file_create_authorization::{
    FingerprintKey, ReviewFilter, ReviewScope, review_projection_sql, review_scope_sql,
};
use serde_json::{Value, json};

use crate::chat_approved_task::{Review, ReviewCheck, ReviewStatus, verify_for_review};

type Tx<'a> = Transaction<'a, Postgres>;

const SCOPE: &str = "FROM public.service_action_authorizations a
    JOIN public.conversation_rounds r ON a.context_key='round:'||r.id::text
        AND r.requester_user_id=a.approver_user_id AND r.driver_code='internal'
    JOIN public.messenger_rooms room ON room.id=r.room_id
    JOIN public.connections chat ON chat.id=room.connection_id AND chat.agent_id=a.agent_id
    JOIN public.agents g ON g.id=a.agent_id
    WHERE a.policy_name='standalone-chat-task-approval/v1' AND a.capability_name='task_run'
      AND a.source='mcp' AND a.capability_kind='tool' AND a.runtime='internal' AND a.mode='ask'";

pub struct Keys {
    encryption: ParameterEncryption,
    fingerprint: FingerprintKey,
}

impl Keys {
    pub fn from_environment() -> Option<Self> {
        let master = env::var("ENCRYPTION_MASTER_KEY").ok()?;
        Some(Self {
            encryption: ParameterEncryption::new(&master).ok()?,
            fingerprint: FingerprintKey::from_master(&master)?,
        })
    }
}

/// Share pagination and filters, never the consent proof or status transition.
/// The nonsecret marker can locate candidates. It confers no right to view the
/// draft or submit a decision. Task previews here contain no argument data.
pub async fn list(
    db: &mut PgConnection,
    scope: &ReviewScope,
    filter: &ReviewFilter<'_>,
    task_label: &str,
) -> Result<Value, Error> {
    let view = review_projection_sql();
    let files = review_scope_sql();
    let filter_sql = "AND ($2 OR g.user_id=$1 OR a.approver_user_id=$1)
        AND ($3::integer IS NULL OR a.agent_id=$3) AND ($4::text IS NULL OR a.status=$4)
        AND ($4 IS DISTINCT FROM 'pending' OR a.expires_at IS NULL OR a.expires_at>clock_timestamp())";
    let statement = format!("WITH visible AS (
           SELECT {view} AS view,a.id,a.created_at {files} {filter_sql}
             AND ($5='' OR strpos(lower(a.preview),lower($5))>0 OR strpos(a.capability_name,lower($5))>0)
           UNION ALL
           SELECT {view} || jsonb_build_object('preview',$8::text) AS view,a.id,a.created_at {SCOPE} {filter_sql}
             AND ($5='' OR strpos(lower($8),lower($5))>0 OR strpos(a.capability_name,lower($5))>0)
         ), page AS (SELECT * FROM visible ORDER BY created_at DESC,id DESC LIMIT $6 OFFSET $7)
         SELECT jsonb_build_object('total',(SELECT count(*) FROM visible),
             'items',coalesce(jsonb_agg(view ORDER BY created_at DESC,id DESC),'[]'::jsonb)) FROM page");
    query_scalar(&statement)
        .bind(scope.actor)
        .bind(scope.global)
        .bind(filter.agent)
        .bind(filter.status)
        .bind(filter.query)
        .bind(filter.limit)
        .bind(filter.offset)
        .bind(task_label)
        .fetch_one(db)
        .await
}

struct Candidate {
    value: Value,
    manager: i32,
    approver: i32,
    available: bool,
    unconsumed: bool,
}

async fn candidate(
    db: &mut PgConnection,
    scope: &ReviewScope,
    id: &str,
) -> Result<Option<Candidate>, Error> {
    let projection = review_projection_sql();
    let statement = format!("SELECT {projection} || jsonb_build_object('preview','task_run') AS view,
        g.user_id AS manager,a.approver_user_id,g.deleted_at IS NULL AS available,
        (a.status IN ('pending','approved') AND a.claimed_at IS NULL AND a.encrypted_receipt IS NULL) AS unconsumed
        {SCOPE} AND a.id=$1::text::uuid AND ($3 OR g.user_id=$2 OR a.approver_user_id=$2)");
    let found = query(&statement)
        .bind(id)
        .bind(scope.actor)
        .bind(scope.global)
        .fetch_optional(db)
        .await?;
    found
        .map(|row| {
            Ok(Candidate {
                value: row.try_get("view")?,
                manager: row.try_get("manager")?,
                approver: row.try_get("approver_user_id")?,
                available: row.try_get("available")?,
                unconsumed: row.try_get("unconsumed")?,
            })
        })
        .transpose()
}

impl Candidate {
    fn reviewer(&self, scope: &ReviewScope) -> bool {
        scope.may_decide && self.manager == scope.actor && self.approver == scope.actor
    }

    fn manager(&self, scope: &ReviewScope) -> bool {
        scope.global || self.manager == scope.actor
    }
}

pub struct Detail {
    pub value: Value,
    pub objective: Option<String>,
}

pub async fn visible(db: &mut PgConnection, scope: &ReviewScope, id: &str) -> Result<bool, Error> {
    Ok(candidate(db, scope, id).await?.is_some())
}

pub async fn detail(
    tx: &mut Tx<'_>,
    keys: Option<&Keys>,
    scope: &ReviewScope,
    id: &str,
) -> Result<Option<Detail>, Error> {
    let Some(candidate) = candidate(&mut **tx, scope, id).await? else {
        return Ok(None);
    };
    let reviewer = candidate.reviewer(scope);
    let manager = candidate.manager(scope);
    let mut value = candidate.value;
    value["can_answer"] = json!(false);
    value["can_cancel"] = json!(false);
    value["can_remember"] = json!(false);
    let mut objective = None;
    if let Some(keys) = keys
        && candidate.available
        && candidate.unconsumed
        && (reviewer || manager)
    {
        let review = verify_for_review(tx, &keys.encryption, &keys.fingerprint, id).await?;
        if let ReviewCheck::Verified(review) = review {
            // The owner re-read the manager of the same proof under its locks.
            let pending = matches!(review.status, ReviewStatus::Pending);
            value["can_cancel"] = json!(
                (scope.global || review.approver_user_id == scope.actor)
                    && matches!(
                        review.status,
                        ReviewStatus::Pending | ReviewStatus::Approved
                    )
            );
            if pending && reviewer && review.approver_user_id == scope.actor {
                value["can_answer"] = json!(true);
                value["arguments"] = json!({"label":review.label,"objective":review.objective});
                objective = Some(review.objective);
            }
        }
    }
    Ok(Some(Detail { value, objective }))
}

#[derive(Clone, Copy)]
pub enum Unconsumed {
    Approve,
    Deny,
    Cancel(i32),
    Expire,
    Invalidate,
}

/// Worker and HTTP share this exact one-shot transition. Only an owner proof
/// acquired in this transaction may be supplied. The round stays waiting for
/// its worker; neither arguments nor a Task are replaced on approval.
pub async fn transition(
    tx: &mut Tx<'_>,
    proof: &Review,
    action: Unconsumed,
) -> Result<bool, Error> {
    let (state, cancelled_by) = match action {
        Unconsumed::Approve => ("approved", None),
        Unconsumed::Deny => ("denied", None),
        Unconsumed::Cancel(actor) => ("invalidated", Some(actor)),
        Unconsumed::Expire => ("expired", None),
        Unconsumed::Invalidate => ("invalidated", None),
    };
    let changed = query(
        "UPDATE public.service_action_authorizations SET status=$7,
            decision_source=CASE WHEN $7 IN ('approved','denied') THEN 'human' ELSE decision_source END,
            decided_at=CASE WHEN $7 IN ('approved','denied') THEN statement_timestamp() ELSE decided_at END,
            finished_at=CASE WHEN $7='approved' THEN NULL ELSE statement_timestamp() END,
            cancelled_by_user_id=$8,
            cancelled_at=CASE WHEN $8::integer IS NULL THEN NULL ELSE statement_timestamp() END,
            wake_due_at=statement_timestamp(),notification_due_at=NULL,
            encrypted_arguments=CASE WHEN $7='approved' THEN encrypted_arguments ELSE NULL END
          WHERE id=$1::text::uuid AND context_key='round:'||$2::text AND agent_id=$3
            AND service_id=$4 AND connection_id=$5 AND approver_user_id=$6
            AND policy_name='standalone-chat-task-approval/v1' AND capability_name='task_run'
            AND source='mcp' AND capability_kind='tool' AND runtime='internal' AND mode='ask'
            AND status IN ('pending','approved') AND finished_at IS NULL AND cancelled_at IS NULL
            AND claimed_at IS NULL AND encrypted_receipt IS NULL AND encrypted_arguments IS NOT NULL
            AND NOT dispatch_expected AND dispatch_claimed_at IS NULL
            AND CASE WHEN $7 IN ('approved','denied') THEN status='pending' AND decision_source IS NULL
                         AND decided_at IS NULL AND (expires_at IS NULL OR expires_at>statement_timestamp())
                     WHEN $7='expired' THEN expires_at<=statement_timestamp()
                     ELSE true END",
    ).bind(&proof.request).bind(&proof.round).bind(proof.agent).bind(proof.service).bind(proof.connection)
        .bind(proof.approver_user_id).bind(state).bind(cancelled_by).execute(&mut **tx).await?.rows_affected();
    Ok(changed == 1)
}

pub enum Change {
    Accepted,
    Closed,
    Unavailable,
}

pub async fn answer(
    tx: &mut Tx<'_>,
    keys: Option<&Keys>,
    scope: &ReviewScope,
    id: &str,
    approve: bool,
) -> Result<Option<Change>, Error> {
    let Some(candidate) = candidate(&mut **tx, scope, id).await? else {
        return Ok(None);
    };
    let Some(keys) = keys.filter(|_| {
        candidate.available
            && candidate.reviewer(scope)
            && candidate.unconsumed
            && candidate.value["status"] == "pending"
    }) else {
        return Ok(Some(Change::Closed));
    };
    let ReviewCheck::Verified(proof) =
        verify_for_review(tx, &keys.encryption, &keys.fingerprint, id).await?
    else {
        return Ok(Some(Change::Closed));
    };
    if proof.approver_user_id != scope.actor {
        return Ok(Some(Change::Closed));
    }
    if matches!(proof.status, ReviewStatus::Pending)
        && transition(
            tx,
            &proof,
            if approve {
                Unconsumed::Approve
            } else {
                Unconsumed::Deny
            },
        )
        .await?
    {
        return Ok(Some(Change::Accepted));
    }
    if matches!(proof.status, ReviewStatus::Pending | ReviewStatus::Expired) {
        transition(tx, &proof, Unconsumed::Expire).await?;
    }
    Ok(Some(Change::Closed))
}

pub async fn cancel(
    tx: &mut Tx<'_>,
    keys: Option<&Keys>,
    scope: &ReviewScope,
    id: &str,
) -> Result<Option<Change>, Error> {
    let Some(candidate) = candidate(&mut **tx, scope, id).await? else {
        return Ok(None);
    };
    if !candidate.manager(scope) {
        return Ok(None);
    }
    if !candidate.available {
        return Ok(Some(Change::Unavailable));
    }
    let Some(keys) = keys.filter(|_| candidate.unconsumed) else {
        return Ok(Some(Change::Closed));
    };
    let ReviewCheck::Verified(proof) =
        verify_for_review(tx, &keys.encryption, &keys.fingerprint, id).await?
    else {
        return Ok(Some(Change::Closed));
    };
    if !scope.global && proof.approver_user_id != scope.actor {
        return Ok(Some(Change::Closed));
    }
    if matches!(
        proof.status,
        ReviewStatus::Pending | ReviewStatus::Approved | ReviewStatus::Expired
    ) && transition(tx, &proof, Unconsumed::Cancel(scope.actor)).await?
    {
        return Ok(Some(Change::Accepted));
    }
    Ok(Some(Change::Closed))
}

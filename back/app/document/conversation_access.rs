//! Live Document rights for admission to a conversation. This does not grant
//! dialogue, read any content, or turn the conversation into a share.

use galaris_database::{Error, PgConnection, Postgres, Row, Transaction, query, query_scalar};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Verdict {
    Missing,
    HumanDenied,
    AgentDenied,
    Allowed,
}

pub struct DocumentAccess;

impl DocumentAccess {
    /// Share the policy fence used exclusively by Document sharing, Team
    /// membership and Agent management writers. Take it before locking a
    /// credential, user, agent or Messenger identity. Keep it through commit.
    pub async fn lock_sharing(tx: &mut Transaction<'_, Postgres>) -> Result<(), Error> {
        query("SELECT pg_catalog.pg_advisory_xact_lock_shared(1195656264, 0)")
            .execute(&mut **tx)
            .await?;
        Ok(())
    }

    /// The caller holds the sharing fence from `lock_sharing` in a read-
    /// committed transaction and has checked the live role and dialogue scope.
    /// `manages_all` is the current role's `AGENT_MANAGE_ALL`, not a dialogue
    /// grant. Other managed agents can prove the human side only.
    pub async fn check(
        tx: &mut Transaction<'_, Postgres>,
        requester: i32,
        manages_all: bool,
        target_agent: i32,
        document_id: &str,
    ) -> Result<Verdict, Error> {
        let document = query_scalar::<_, bool>(LOCK_DOCUMENT)
            .bind(document_id)
            .fetch_optional(&mut **tx)
            .await?;
        if document.is_none() {
            return Ok(Verdict::Missing);
        }

        // A per-policy writer can already hold the Share row. Read in a new
        // statement after any wait, so its committed grants are visible too.
        Ok(
            match Self::recipient_agents(tx, requester, manages_all, &[target_agent], document_id)
                .await?
            {
                Ok(agents) if agents.is_empty() => Verdict::AgentDenied,
                Ok(_) => Verdict::Allowed,
                Err(verdict) => verdict,
            },
        )
    }

    /// Intersect already eligible dialogue candidates with the current
    /// Document readers. Scope for the human's fallback is independent of
    /// these candidates. A valid readable document can have no recipients.
    /// This also runs in a read-only HTTP snapshot, without taking any locks.
    pub async fn recipient_agents(
        db: &mut PgConnection,
        requester: i32,
        manages_all: bool,
        candidates: &[i32],
        document_id: &str,
    ) -> Result<Result<Vec<i32>, Verdict>, Error> {
        let rights = query(READ_RIGHTS)
            .bind(document_id)
            .bind(requester)
            .bind(manages_all)
            .bind(candidates)
            .fetch_one(db)
            .await?;
        if !rights.try_get::<bool, _>("document_present")? {
            return Ok(Err(Verdict::Missing));
        }
        if !rights.try_get::<bool, _>("human_allowed")? {
            return Ok(Err(Verdict::HumanDenied));
        }
        Ok(Ok(rights.try_get("eligible_agents")?))
    }
}

// Match the Document conversation surface, not the attachment surface.
// `documents` has implicit node_kind='document'; legacy dataset and process
// formats are not aliases here. Canonical Data needs no attachment companion.
const LOCK_DOCUMENT: &str = "
SELECT true FROM public.documents d
JOIN public.share_configs s ON s.id = d.share_id AND s.resource_kind = 'document'
WHERE d.id = $1::text::uuid AND d.deleted_at IS NULL AND s.deleted_at IS NULL
  AND d.document_format IN ('text', 'html', 'data')
FOR SHARE OF d, s";

// Live ownership, direct principals and explicit/owner-group team rules
// mirror Document's readable-item predicates, not the rebuildable projection.
const READ_RIGHTS: &str = "
WITH policy AS MATERIALIZED (
    SELECT d.share_id, d.owner_agent_id, d.owner_user_id, s.global_access, s.group_access
    FROM public.documents d JOIN public.share_configs s ON s.id = d.share_id AND s.resource_kind = 'document'
    WHERE d.id = $1::text::uuid AND d.deleted_at IS NULL AND s.deleted_at IS NULL
      AND d.document_format IN ('text', 'html', 'data')
), team_sources AS (
    SELECT g.team_id FROM policy p JOIN public.share_grants g USING (share_id)
      WHERE g.team_id IS NOT NULL
    UNION ALL
    SELECT m.team_id FROM policy p JOIN public.team_users m ON m.user_id = p.owner_user_id
      WHERE p.group_access > 0
    UNION ALL
    SELECT m.team_id FROM policy p JOIN public.agent_teams m ON m.agent_id = p.owner_agent_id
      WHERE p.group_access > 0
), teams AS MATERIALIZED (
    SELECT DISTINCT t.id FROM team_sources r
    JOIN public.agent_groups t ON t.id = r.team_id AND t.deleted_at IS NULL
), readers AS MATERIALIZED (
    SELECT a.id, a.user_id FROM public.agents a CROSS JOIN policy p
    WHERE a.deleted_at IS NULL AND (a.id = ANY($4::integer[]) OR a.user_id = $2 OR $3)
      AND (a.id = p.owner_agent_id OR p.global_access >= 1
           OR EXISTS (SELECT FROM public.share_grants g WHERE g.share_id = p.share_id AND g.agent_id = a.id)
           OR EXISTS (SELECT FROM public.agent_teams m JOIN teams t ON t.id = m.team_id WHERE m.agent_id = a.id))
)
SELECT EXISTS (SELECT FROM policy) AS document_present,
EXISTS (SELECT FROM public.users u WHERE u.id = $2 AND u.is_active) AND (
    EXISTS (SELECT FROM policy p WHERE p.owner_user_id = $2 OR p.global_access >= 1
        OR EXISTS (SELECT FROM public.share_grants g WHERE g.share_id = p.share_id AND g.user_id = $2)
        OR EXISTS (SELECT FROM public.team_users m JOIN teams t ON t.id = m.team_id WHERE m.user_id = $2))
    OR EXISTS (SELECT FROM readers a WHERE a.user_id = $2 OR $3)
) AS human_allowed,
ARRAY(SELECT a.id FROM readers a WHERE a.id = ANY($4) ORDER BY a.id) AS eligible_agents";

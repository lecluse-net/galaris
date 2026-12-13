//! Additional live conditions for a delegated profile change.
use super::*;

impl Permit {
    pub(super) async fn creation_state(
        &self,
        tx: &mut Tx<'_>,
        input: &Value,
    ) -> Result<Value, InferenceError> {
        if !crate::app::skill::try_lock_agent_assignment_catalogue(tx)
            .await
            .map_err(|_| InferenceError::Storage)?
        {
            return Err(InferenceError::Forbidden);
        }
        let manager: i32 = serde_json::from_value(input["user_id"].clone()).map_err(|_| INVALID)?;
        let title: i32 = serde_json::from_value(input["title_id"].clone()).map_err(|_| INVALID)?;
        if manager != self.manager && !(self.global_manager && self.global_delegation) {
            return Err(InferenceError::Forbidden);
        }
        let teams: Vec<i32> = input
            .get("team_ids")
            .cloned()
            .map(serde_json::from_value)
            .transpose()
            .map_err(|_| INVALID)?
            .unwrap_or_default();
        if (teams.is_empty() && !self.global_delegation)
            || (!teams.is_empty()
                && (!has(tx, self.manager, "TEAM_ACCESS").await?
                    || !has(tx, self.manager, "TEAM_MEMBERS_EDIT").await?))
        {
            return Err(InferenceError::Forbidden);
        }
        let active:Value=sqlx::query_scalar("SELECT jsonb_build_object('manager',u.id,'title',t.label,'gender',t.gender)
            FROM public.users u CROSS JOIN public.titles t WHERE u.id=$1 AND u.is_active AND t.id=$2 FOR SHARE")
            .bind(manager).bind(title).fetch_optional(&mut **tx).await.map_err(|_|InferenceError::Storage)?.ok_or(InferenceError::Forbidden)?;
        let authorized: Vec<Value> = sqlx::query_scalar(
            "SELECT jsonb_build_object('id',g.id,'name',g.name)
            FROM public.agent_groups g WHERE g.id=ANY($1) AND g.deleted_at IS NULL AND
                ($2 OR EXISTS(SELECT FROM public.agent_teams WHERE team_id=g.id AND agent_id=$3))
            ORDER BY g.id FOR SHARE",
        )
        .bind(&teams)
        .bind(self.global_delegation)
        .bind(self.caller)
        .fetch_all(&mut **tx)
        .await
        .map_err(|_| InferenceError::Storage)?;
        if authorized.len() != teams.len() {
            return Err(InferenceError::Forbidden);
        }
        Ok(json!({"references":active,"teams":authorized}))
    }

    pub(super) async fn profile_state(
        &self,
        tx: &mut Tx<'_>,
        agent: i32,
        changes: &Value,
    ) -> Result<Value, InferenceError> {
        if !crate::app::skill::try_lock_agent_assignment_catalogue(tx)
            .await
            .map_err(|_| InferenceError::Storage)?
        {
            return Err(InferenceError::Forbidden);
        }
        self.target(tx, agent).await?;
        let revision: Value = sqlx::query_scalar(
            "SELECT jsonb_build_object('manager',user_id,'revision',updated_at,
             'authorization_version',authorization_version)
             FROM public.agents WHERE id=$1 AND deleted_at IS NULL FOR UPDATE SKIP LOCKED",
        )
        .bind(agent)
        .fetch_optional(&mut **tx)
        .await
        .map_err(|_| InferenceError::Storage)?
        .ok_or(InferenceError::Forbidden)?;
        if let Some(manager) = changes.get("user_id") {
            if !self.global_manager || !self.global_delegation {
                return Err(InferenceError::Forbidden);
            }
            let id: i32 = serde_json::from_value(manager.clone()).map_err(|_| INVALID)?;
            sqlx::query_scalar::<_, i32>(
                "SELECT id FROM public.users WHERE id=$1 AND is_active FOR SHARE",
            )
            .bind(id)
            .fetch_optional(&mut **tx)
            .await
            .map_err(|_| InferenceError::Storage)?
            .ok_or(InferenceError::Forbidden)?;
        }
        let previous: Vec<i32> = sqlx::query_scalar(
            "SELECT team_id FROM public.agent_teams WHERE agent_id=$1 ORDER BY team_id FOR SHARE",
        )
        .bind(agent)
        .fetch_all(&mut **tx)
        .await
        .map_err(|_| InferenceError::Storage)?;
        if let Some(input) = changes.get("team_ids") {
            if !has(tx, self.manager, "TEAM_ACCESS").await?
                || !has(tx, self.manager, "TEAM_MEMBERS_EDIT").await?
            {
                return Err(InferenceError::Forbidden);
            }
            let requested: Vec<i32> = serde_json::from_value(input.clone()).map_err(|_| INVALID)?;
            if !self.global_delegation {
                // Both removed and added teams are changes. Unchanged teams
                // outside the delegation must survive an otherwise valid edit.
                let allowed:bool=sqlx::query_scalar(
                    "SELECT NOT EXISTS(SELECT FROM unnest($1::int[] || $2::int[]) AS t(id)
                     WHERE (t.id=ANY($1))<>(t.id=ANY($2)) AND NOT EXISTS (
                     SELECT FROM public.agent_teams mine JOIN public.agent_groups g ON g.id=mine.team_id
                     WHERE g.id=t.id AND g.deleted_at IS NULL AND mine.agent_id=$3))")
                    .bind(&requested).bind(&previous).bind(self.caller)
                    .fetch_one(&mut **tx).await.map_err(|_|InferenceError::Storage)?;
                if !allowed {
                    return Err(InferenceError::Forbidden);
                }
            }
        }
        Ok(json!({"agent":revision,"teams":previous}))
    }
}

//! Administrative reads never change assignment, eligibility or runtime guidance.
use super::*;
use crate::{
    app::agent::directory::{
        active_team_agent_ids,
        management::{lock_shared_team, lock_shared_teams},
    },
    core::authorize::lock_granted_codes_in,
};
use sha2::{Digest, Sha256};
const DENIED: InferenceError = InferenceError::Forbidden;
fn db(_: sqlx::Error) -> InferenceError {
    InferenceError::Storage
}
#[derive(serde::Serialize)]
pub(super) struct Scope {
    caller: i32,
    manager: i32,
    global: bool,
    level: String,
}
impl Scope {
    pub(super) async fn load(
        tx: &mut Tx<'_>,
        caller: i32,
        manager: i32,
        connection: i32,
        requester: Option<i32>,
    ) -> Result<Option<Self>, InferenceError> {
        if requester.is_some_and(|id| id != manager) {
            return Ok(None);
        }
        let privileges = lock_granted_codes_in(
            tx, manager, None, &["SKILL_ACCESS", "SKILL_EDIT", "AGENT_MANAGE_ALL"],
        )
        .await
        .map_err(db)?;
        if !privileges.contains("SKILL_ACCESS") && !privileges.contains("SKILL_EDIT") {
            return Ok(None);
        }
        let global = privileges.contains("AGENT_MANAGE_ALL");
        let level = caps::local_management_scope(tx, connection)
            .await?
            .unwrap_or_else(|| "personal".into());
        if !matches!(level.as_str(), "personal" | "team" | "all") {
            return Ok(None);
        }
        Ok(Some(Self {
            caller,
            manager,
            global,
            level,
        }))
    }
    pub(super) fn signature(&self) -> [u8; 32] {
        Sha256::digest(json!([self.caller, self.manager, self.global, self.level]).to_string())
            .into()
    }
    pub(super) fn administrative(&self) -> bool {
        matches!(self.level.as_str(), "team" | "all")
    }
    async fn lock(&self, tx: &mut Tx<'_>, target: i32) -> Result<(), InferenceError> {
        if self.caller != target {
            match self.level.as_str() {
                "team" => lock_shared_team(tx, self.caller, target).await?,
                "all" => {}
                _ => return Err(DENIED),
            }
        }
        crate::app::agent::lock_managed(tx, target, self.manager, self.global)
            .await
            .map_err(db)?
            .then_some(())
            .ok_or(DENIED)
    }
    pub(super) async fn guide_target(
        &self, tx: &mut Tx<'_>, args: Guide,
    ) -> Result<(String, Option<i32>), InferenceError> {
        if !args.administration
            || !self.administrative()
            || args.skill_id.is_some() == args.skill_code.is_some()
            || args.skill_code.as_deref().is_some_and(|code| !crate::app::skill::storage::valid_code(code))
        {
            return Err(DENIED);
        }
        let (code, owner): (String, Option<i32>) = sqlx::query_as(
            "SELECT code,owner_agent_id FROM public.skills WHERE deleted_at IS NULL
          AND (id=$1 OR (code=$2 AND owner_agent_id IS NOT DISTINCT FROM $3)) FOR SHARE",
        )
        .bind(args.skill_id)
        .bind(args.skill_code)
        .bind(args.owner_agent_id)
        .fetch_optional(&mut **tx)
        .await
        .map_err(db)?
        .ok_or(DENIED)?;
        if args.owner_agent_id.is_some() && args.owner_agent_id != owner {
            return Err(DENIED);
        }
        if let Some(id) = owner {
            self.lock(tx, id).await?
        }
        Ok((code, owner))
    }

    pub(super) async fn guide(&self, tx: &mut Tx<'_>, args: Guide) -> Result<Value, InferenceError> {
        let (code, owner) = self.guide_target(tx, args).await?;
        let library = runtime::runtime_library();
        tokio::task::spawn_blocking(move || {
            library
                .package(&code, owner)
                .and_then(|p| p.read_text("SKILL.md"))
                .map(|v| Value::String(v.content))
                .map_err(|_| DENIED)
        })
        .await
        .map_err(|_| InferenceError::Storage)?
    }
    pub(super) async fn scoped_rows(
        &self, tx: &mut Tx<'_>, args: List, observed: Option<&[i32]>,
    ) -> Result<Vec<Summary>, InferenceError> {
        if (args.administration && !self.administrative())
            || (!args.administration && args.agent_id.is_some_and(|id| id != self.caller))
        {
            return Err(DENIED);
        }
        let limit = args.limit.unwrap_or(50);
        if limit == 0 {
            return Err(INVALID);
        }
        let target = if args.administration {
            args.agent_id
        } else {
            Some(self.caller)
        };
        let visibility = if let Some(id) = target {
            self.lock(tx, id).await?;
            let docs = match caps::documentation_access(tx, id, caps::DocumentationTool::Catalogue)
                .await
            {
                Ok(()) => true,
                Err(InferenceError::Forbidden | InferenceError::Unavailable(_)) => false,
                Err(e) => return Err(e),
            };
            runtime::Visibility::current(tx, id, docs).await.map_err(db)?
        } else {
            runtime::Visibility::shared(self.caller, false)
        };
        let allowed = if self.level == "team" && target.is_none() {
            Some(active_team_agent_ids(tx, self.caller).await.map_err(db)?)
        } else {
            None
        };
        let rows = visibility.query::<Summary>(concat!(
          include_str!("../eligible.sql"),
          " SELECT s.id,s.code,s.label,s.owner_agent_id,s.revision,s.system,s.enabled,coalesce(s.updated_at,s.created_at) AS modified
          FROM public.skills s LEFT JOIN public.agents a ON a.id=s.owner_agent_id AND a.deleted_at IS NULL
          WHERE s.deleted_at IS NULL AND (s.owner_agent_id IS NULL OR (a.id IS NOT NULL AND ($6 OR a.user_id=$7) AND ($8::integer[] IS NULL OR a.id=ANY($8))))
            AND ($9::integer IS NULL OR s.id IN (SELECT id FROM eligible)
                 OR ($10 AND s.owner_agent_id=$9) OR ($11 AND s.owner_agent_id IS NULL))
            AND ($14::integer[] IS NULL OR s.id=ANY($14))
          ORDER BY s.id OFFSET $12 LIMIT $13 FOR SHARE OF s",
        ))
          .bind(self.global).bind(self.manager).bind(allowed).bind(target)
          .bind(args.include_unavailable).bind(args.administration&&args.include_unavailable)
          .bind(if observed.is_some() { 0 } else { i64::try_from(args.offset).unwrap_or(i64::MAX) })
          .bind(i64::try_from(limit).unwrap_or(i64::MAX)).bind(observed.map(<[i32]>::to_vec))
          .fetch_all(&mut **tx).await.map_err(db)?;
        if target.is_none() {
            let mut owners: Vec<_> = rows.iter().filter_map(|row| row.owner_agent_id).collect();
            owners.sort_unstable();
            owners.dedup();
            if self.level == "team" {
                let peers: Vec<_> = owners.iter().copied().filter(|&id| id != self.caller).collect();
                lock_shared_teams(tx, self.caller, &peers).await?;
            }
            let managed = crate::app::agent::lock_managed_managers(
                tx, &owners, self.manager, self.global,
            )
            .await
            .map_err(db)?;
            if managed.len() != owners.len() {
                return Err(DENIED);
            }
        }
        Ok(rows)
    }

    pub(super) async fn list(&self, tx: &mut Tx<'_>, args: List) -> Result<Value, InferenceError> {
        let rows = self.scoped_rows(tx, args, None).await?;
        let library = runtime::runtime_library();
        tokio::task::spawn_blocking(move || {
            Value::Array(
                rows.into_iter()
                    .map(|row| {
                        let info = library.inspect(&row.code, row.owner_agent_id);
                        row.render(info)
                    })
                    .collect(),
            )
        })
        .await
        .map_err(|_| InferenceError::Storage)
    }
}

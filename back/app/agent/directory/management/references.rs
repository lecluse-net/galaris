use super::*;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Change {
    GroupCreate,
    GroupDelete,
    GroupUpdate,
    TitleCreate,
    TitleDelete,
    TitleUpdate,
    TeamSet,
    AvatarDelete,
    ProfileUpdate,
    Archive,
    AgentCreate,
    AvatarSet,
    AvatarGenerate,
}

impl Change {
    pub(crate) const fn group(self) -> bool {
        matches!(
            self,
            Self::GroupCreate | Self::GroupDelete | Self::GroupUpdate
        )
    }
    pub(crate) const fn creation(self) -> bool {
        matches!(
            self,
            Self::GroupCreate | Self::TitleCreate | Self::AgentCreate
        )
    }
    pub(crate) const fn deletion(self) -> bool {
        matches!(
            self,
            Self::GroupDelete | Self::TitleDelete | Self::Archive
        )
    }
    pub(crate) const fn key(self) -> &'static str {
        if matches!(
            self,
            Self::TeamSet
                | Self::AvatarGenerate
                | Self::AvatarSet
                | Self::AvatarDelete
                | Self::ProfileUpdate
                | Self::Archive
        ) {
            "agent_id"
        } else if self.group() {
            "group_id"
        } else {
            "title_id"
        }
    }
}

pub(crate) fn reference_target(
    change: Change,
    arguments: &Value,
) -> Result<Option<i32>, DirectoryError> {
    if change == Change::AgentCreate {
        let configuration = &arguments["configuration"];
        positive_id(configuration, "user_id")?;
        positive_id(configuration, "title_id")?;
        if configuration
            .get("agent_driver")
            .is_some_and(|v| !v.is_null() && v.as_str().is_none_or(|s|
                !matches!(s.trim().to_ascii_lowercase().as_str(), "internal" | "claude_embedded" | "")))
        {
            return Err(INVALID);
        }
    } else if change == Change::AvatarGenerate {
        if arguments["instructions"]
            .as_str()
            .is_some_and(|s| s.contains('\0'))
        {
            return Err(INVALID);
        }
    } else if change == Change::AvatarSet {
        portrait::Source::parse(arguments)?;
    } else if change == Change::TeamSet {
        positive_id(arguments, "team_id")?;
    } else if change == Change::ProfileUpdate {
        let changes = arguments["changes"].as_object().ok_or(INVALID)?;
        if changes.contains_key("agent_driver")
            || changes.contains_key("code")
            || changes.iter().any(|(key, value)| {
                (matches!(key.as_str(), "user_id" | "first_name" | "title_id") && value.is_null())
                    || value.as_str().is_some_and(|s| s.contains('\0'))
            })
        {
            return Err(INVALID);
        }
    } else if !change.deletion() && change != Change::AvatarDelete {
        let values = arguments[if change.creation() {
            "configuration"
        } else {
            "changes"
        }]
        .as_object()
        .ok_or(INVALID)?;
        let allowed = if change.group() {
            ["name", "order"]
        } else {
            ["gender", "label"]
        };
        if values.iter().any(|(k, v)| {
            !allowed.contains(&k.as_str())
                || v.is_null()
                || v.as_str().is_some_and(|s| s.contains('\0'))
                || (k == "order" && v.as_i64().is_none_or(|i| i32::try_from(i).is_err()))
        }) {
            return Err(INVALID);
        }
    }
    if change.creation() {
        return Ok(None);
    }
    positive_id(arguments, change.key()).map(Some)
}
fn positive_id(arguments: &Value, key: &str) -> Result<i32, DirectoryError> {
    arguments[key]
        .as_i64()
        .and_then(|v| i32::try_from(v).ok())
        .filter(|v| *v > 0)
        .ok_or(INVALID)
}

impl Scope {
    /// Bind the human decision to the exact row. Check indirect changes to
    /// the caller again even if the decision was already recorded.
    pub(crate) async fn reference_state(
        &self,
        tx: &mut Tx<'_>,
        op: Change,
        id: Option<i32>,
        arguments: &Value,
    ) -> Result<Value, DirectoryError> {
        if (op.group()
            || matches!(
                op,
                Change::TeamSet
                    | Change::ProfileUpdate
                    | Change::Archive
                    | Change::AgentCreate
            ))
            && !crate::core::user::try_lock_account_sharing(tx)
                .await
                .map_err(|_| DirectoryError::Storage)?
        {
            return Err(DirectoryError::Forbidden);
        }
        if op == Change::AgentCreate {
            return self.creation_state(tx, &arguments["configuration"]).await;
        }
        let Some(id) = id else { return Ok(Value::Null) };
        if op == Change::Archive {
            crate::app::agent::lifecycle::before_write(tx)
                .await
                .map_err(|_| DirectoryError::Storage)?;
            self.target_status(tx, id, true).await?;
            // Only a completed receipt can refer to an archived row. Both a new
            // request and a pending approval require a live pre-image.
            return sqlx::query_scalar("SELECT CASE WHEN deleted_at IS NULL THEN jsonb_build_object(
                'manager',user_id,'revision',updated_at,'code',code,'authorization_version',authorization_version)
                ELSE 'null'::jsonb END FROM public.agents WHERE id=$1 FOR UPDATE")
                .bind(id).fetch_optional(&mut **tx).await.map_err(|_|DirectoryError::Storage)?.ok_or(DirectoryError::Forbidden);
        }
        if op == Change::ProfileUpdate {
            return self.profile_state(tx, id, &arguments["changes"]).await;
        }
        if op == Change::TeamSet {
            return self
                .membership_state(tx, id, positive_id(arguments, "team_id")?)
                .await;
        }
        if op == Change::AvatarGenerate {
            self.target(tx, id).await?;
            return crate::app::agent::avatar::generation::delegated_snapshot(tx, id)
                .await
                .map_err(|_| DirectoryError::Storage)?
                .ok_or(DirectoryError::Forbidden);
        }
        if matches!(op, Change::AvatarDelete | Change::AvatarSet) {
            self.target(tx, id).await?;
            let mut row:Value = sqlx::query_scalar(
                "SELECT jsonb_build_object('manager',user_id,'revision',updated_at,'digest',encode(sha256(avatar),'hex'))
                 FROM public.agents WHERE id=$1 AND deleted_at IS NULL FOR UPDATE")
                .bind(id).fetch_optional(&mut **tx).await.map_err(|_|DirectoryError::Storage)?.ok_or(DirectoryError::Forbidden)?;
            if op == Change::AvatarSet {
                row["source"] = json!(
                    portrait::Source::parse(arguments)?
                        .digest(tx, self.caller, self.manager)
                        .await?
                );
            }
            return Ok(row);
        }
        let (sql, check) = if op.group() {
            (
                r#"SELECT jsonb_build_object('id',id,'agent_id',null,'name',name,'order',"order") FROM public.agent_groups WHERE id=$1 AND deleted_at IS NULL FOR UPDATE"#,
                "SELECT EXISTS(SELECT FROM public.agent_teams WHERE team_id=$1 AND agent_id=$2)",
            )
        } else {
            (
                "SELECT jsonb_build_object('id',id,'agent_id',null,'label',label,'gender',gender) FROM public.titles WHERE id=$1 FOR UPDATE",
                "SELECT EXISTS(SELECT FROM public.agents WHERE title_id=$1 AND (id=$2 OR $3))",
            )
        };
        let row = sqlx::query_scalar::<_, Value>(sql)
            .bind(id)
            .fetch_optional(&mut **tx)
            .await
            .map_err(|_| DirectoryError::Storage)?;
        let mut query = sqlx::query_scalar::<_, bool>(check)
            .bind(id)
            .bind(self.caller);
        if !op.group() {
            query = query.bind(op.deletion());
        }
        if query
            .fetch_one(&mut **tx)
            .await
            .map_err(|_| DirectoryError::Storage)?
        {
            return Err(DirectoryError::Forbidden);
        }
        if row.is_none() {
            if !op.deletion() {
                return Err(DirectoryError::Forbidden);
            }
            // A locked row is not a tombstone.
            let exists = if op.group() {
                "SELECT EXISTS(SELECT FROM public.agent_groups WHERE id=$1 AND deleted_at IS NULL)"
            } else {
                "SELECT EXISTS(SELECT FROM public.titles WHERE id=$1)"
            };
            if sqlx::query_scalar::<_, bool>(exists)
                .bind(id)
                .fetch_one(&mut **tx)
                .await
                .map_err(|_| DirectoryError::Storage)?
            {
                return Err(DirectoryError::Forbidden);
            }
        }
        Ok(row.unwrap_or(Value::Null))
    }
    async fn membership_state(
        &self,
        tx: &mut Tx<'_>,
        agent: i32,
        team: i32,
    ) -> Result<Value, DirectoryError> {
        self.target(tx, agent).await?;
        sqlx::query_scalar(
            r#"SELECT jsonb_build_object('id',t.id,'name',t.name,'order',t."order",
                'manager',a.user_id,'updated_at',a.updated_at,'present',EXISTS(
                SELECT FROM public.agent_teams WHERE team_id=t.id AND agent_id=a.id))
                FROM public.agent_groups t JOIN public.agents a ON a.id=$1
                WHERE t.id=$2 AND t.deleted_at IS NULL AND a.deleted_at IS NULL AND
                ($3 OR EXISTS(SELECT FROM public.agent_teams WHERE team_id=t.id AND agent_id=$4))
                FOR UPDATE OF t,a"#,
        )
        .bind(agent)
        .bind(team)
        .bind(self.global_delegation)
        .bind(self.caller)
        .fetch_optional(&mut **tx)
        .await
        .map_err(|_| DirectoryError::Storage)?
        .ok_or(DirectoryError::Forbidden)
    }
    async fn profile(&self, tx: &mut Tx<'_>, agent: i32) -> Result<Value, DirectoryError> {
        crate::app::agent::management_read::profile_in(tx, self.manager, self.global_manager, agent)
            .await
            .map_err(|_| DirectoryError::Storage)?
            .ok_or(DirectoryError::Forbidden)
    }
    pub(crate) async fn persist_reference(
        &self,
        tx: &mut Tx<'_>,
        op: Change,
        arguments: Value,
    ) -> Result<Value, DirectoryError> {
        let id = reference_target(op, &arguments)?;
        let previous = self.reference_state(tx, op, id, &arguments).await?;
        if op == Change::AvatarGenerate {
            return Err(DirectoryError::Forbidden);
        }
        if id.is_some() && previous.is_null() {
            return Err(DirectoryError::Forbidden);
        }
        if op == Change::TeamSet {
            let agent = id.ok_or(INVALID)?;
            crate::app::agent::team_membership::set_membership(
                tx,
                crate::app::agent::lifecycle::membership_changed,
                self.manager,
                positive_id(&arguments, "team_id")?,
                agent,
                arguments["present"].as_bool().ok_or(INVALID)?,
            )
            .await
            .map_err(|_| DirectoryError::Storage)?;
            // Removing the final shared team must not disclose a profile
            // outside the delegation. Roll the mutation back in that case.
            self.target(tx, agent).await?;
            return self.profile(tx, agent).await;
        }
        if matches!(op, Change::AvatarDelete | Change::AvatarSet) {
            let agent = id.ok_or(INVALID)?;
            let image = if op == Change::AvatarSet {
                Some(
                    portrait::Source::parse(&arguments)?
                        .normalized(tx, &previous["source"])
                        .await?,
                )
            } else {
                None
            };
            crate::app::agent::avatar::replace_avatar_in(tx, agent, self.manager, image)
                .await
                .map_err(|_| DirectoryError::Storage)?;
            return self.profile(tx, agent).await;
        }
        if op == Change::ProfileUpdate {
            let agent = id.ok_or(INVALID)?;
            let result = crate::app::agent::edit::delegated_update(
                tx,
                self.manager,
                self.global_manager,
                agent,
                arguments["changes"].clone(),
            )
            .await
            .map_err(|err| {
                if err.status().is_client_error() {
                    INVALID
                } else {
                    DirectoryError::Storage
                }
            })?;
            self.target(tx, agent).await?;
            return Ok(result);
        }
        if op == Change::Archive {
            use crate::app::agent::archive;
            let agent = id.ok_or(INVALID)?;
            archive::archive_in(
                tx,
                self.manager,
                self.global_manager,
                &axum::http::HeaderMap::new(),
                agent,
            )
            .await
            .map_err(|_| DirectoryError::Storage)?;
            return Ok(
                json!({"agent_id":agent,"resource_uri":format!("galaris://agent/{agent}"),"deleted":true}),
            );
        }
        if op == Change::AgentCreate {
            let created = crate::app::agent::creation::delegated_create(
                tx,
                self.manager,
                self.global_manager,
                arguments["configuration"].clone(),
            )
            .await
            .map_err(|err| {
                if err.status().is_client_error() {
                    INVALID
                } else {
                    DirectoryError::Storage
                }
            })?;
            self.target(tx, positive_id(&created, "id")?).await?;
            return Ok(created);
        }
        crate::app::agent::preparation::catalogue::apply_reference(
            tx,
            op,
            self.manager,
            id,
            arguments,
        )
        .await
        .map_err(|err| {
            if err.status().is_client_error() {
                INVALID
            } else {
                DirectoryError::Storage
            }
        })
    }
    pub(crate) async fn verify_reference(
        &self,
        tx: &mut Tx<'_>,
        op: Change,
        arguments: &Value,
        result: &Value,
    ) -> Result<(), DirectoryError> {
        let id = result[if op.deletion() { op.key() } else { "id" }]
            .as_i64()
            .and_then(|v| i32::try_from(v).ok())
            .ok_or(DirectoryError::Forbidden)?;
        let row = self.reference_state(tx, op, Some(id), arguments).await?;
        if op == Change::AgentCreate {
            self.target(tx, id).await?;
            if self.profile(tx, id).await? != *result {
                return Err(DirectoryError::Forbidden);
            }
            return Ok(());
        }
        if op == Change::AvatarSet {
            use sha2::{Digest, Sha256};
            let image = portrait::Source::parse(arguments)?
                .normalized(tx, &row["source"])
                .await?;
            if Some(id) != reference_target(op, arguments)?
                || row["digest"] != hex::encode(Sha256::digest(&image))
                || self.profile(tx, id).await? != *result
            {
                return Err(DirectoryError::Forbidden);
            }
            return Ok(());
        }
        if matches!(op, Change::AvatarDelete | Change::ProfileUpdate) {
            if Some(id) != reference_target(op, arguments)?
                || !row["digest"].is_null()
                || self.profile(tx, id).await? != *result
            {
                return Err(DirectoryError::Forbidden);
            }
            return Ok(());
        }
        if op == Change::TeamSet {
            if Some(id) != reference_target(op, arguments)?
                || arguments["present"] != row["present"]
                || self.profile(tx, id).await? != *result
            {
                return Err(DirectoryError::Forbidden);
            }
            return Ok(());
        }
        if if op.deletion() {
            row.is_null() && result["deleted"] == true
        } else {
            row == *result
        } {
            Ok(())
        } else {
            Err(DirectoryError::Forbidden)
        }
    }
}

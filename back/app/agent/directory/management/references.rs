use super::*;
use std::{collections::BTreeMap, sync::{LazyLock, OnceLock}};

struct Input {
    schema: Value,
    validator: OnceLock<Option<jsonschema::Validator>>,
}

fn input(change: Reference) -> Option<&'static Input> {
    static INPUTS: LazyLock<BTreeMap<String, Input>> = LazyLock::new(|| {
        serde_json::from_str::<BTreeMap<String, Value>>(include_str!("reference_inputs.json"))
            .expect("Agent reference schemas")
            .into_iter()
            .map(|(name, schema)| (name, Input { schema, validator: OnceLock::new() }))
            .collect()
    });
    INPUTS.get(change.tool().name)
}

pub(super) fn schema(change: Reference) -> Value {
    input(change).map_or(Value::Null, |definition| definition.schema.clone())
}

pub(crate) fn reference_target(
    change: Reference,
    arguments: &Value,
) -> Result<Option<i32>, InferenceError> {
    let definition = input(change).ok_or(InferenceError::Storage)?;
    if !definition.validator
        .get_or_init(|| jsonschema::validator_for(&definition.schema).ok())
        .as_ref()
        .ok_or(InferenceError::Storage)?
        .is_valid(arguments)
    {
        return Err(INVALID);
    }
    if change.account() {
        crate::app::connection::agent_change::validate(change, arguments)?;
        return positive_id(arguments, "agent_id").map(Some);
    }
    if change == Reference::AgentCreate {
        let configuration = &arguments["configuration"];
        positive_id(configuration, "user_id")?;
        positive_id(configuration, "title_id")?;
        if configuration
            .get("agent_driver")
            .is_some_and(|v| !matches!(v.as_str(), Some("internal" | "claude_embedded" | "")))
        {
            return Err(INVALID);
        }
    } else if change == Reference::AvatarGenerate {
        if arguments["instructions"]
            .as_str()
            .is_some_and(|s| s.contains('\0'))
        {
            return Err(INVALID);
        }
    } else if change == Reference::AvatarSet {
        portrait::Source::parse(arguments)?;
    } else if change == Reference::TeamSet {
        positive_id(arguments, "team_id")?;
    } else if change == Reference::ProfileUpdate {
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
    } else if !change.deletion() && change != Reference::AvatarDelete {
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
fn positive_id(arguments: &Value, key: &str) -> Result<i32, InferenceError> {
    arguments[key]
        .as_i64()
        .and_then(|v| i32::try_from(v).ok())
        .filter(|v| *v > 0)
        .ok_or(INVALID)
}

impl Permit {
    /// Bind the human decision to the exact row. Check indirect changes to
    /// the caller again even if the decision was already recorded.
    pub(crate) async fn reference_state(
        &self,
        tx: &mut Tx<'_>,
        id: Option<i32>,
        arguments: &Value,
    ) -> Result<Value, InferenceError> {
        let AgentReference::Change(op) = self.query else {
            return Err(InferenceError::Forbidden);
        };
        if op.account() {
            let agent = id.ok_or(INVALID)?;
            self.target(tx, agent).await?;
            if op == Reference::AccountFunction {
                let required: &[&str] = if matches!(arguments["state"].as_str(), Some("disabled" | "ask")) {
                    &["PERMISSION_DECIDE", "PERMISSION_REVOKE"]
                } else {
                    &["PERMISSION_DECIDE"]
                };
                if !has_all(tx, self.manager, required).await? {
                    return Err(InferenceError::Forbidden);
                }
            }
            return crate::app::connection::agent_change::snapshot(tx, agent, op, arguments).await;
        }
        if (op.group()
            || matches!(
                op,
                Reference::TeamSet
                    | Reference::ProfileUpdate
                    | Reference::Archive
                    | Reference::AgentCreate
            ))
            && !crate::core::user::try_lock_account_sharing(tx)
                .await
                .map_err(|_| InferenceError::Storage)?
        {
            return Err(InferenceError::Forbidden);
        }
        if op == Reference::AgentCreate {
            return self.creation_state(tx, &arguments["configuration"]).await;
        }
        let Some(id) = id else { return Ok(Value::Null) };
        if op == Reference::Archive {
            if !crate::app::skill::try_lock_agent_assignment_catalogue(tx)
                .await
                .map_err(|_| InferenceError::Storage)?
            {
                return Err(InferenceError::Forbidden);
            }
            self.target_status(tx, id, true).await?;
            // Only a completed receipt can refer to an archived row. Both a new
            // request and a pending approval require a live pre-image.
            return sqlx::query_scalar("SELECT CASE WHEN deleted_at IS NULL THEN jsonb_build_object(
                'manager',user_id,'revision',updated_at,'code',code,'authorization_version',authorization_version)
                ELSE 'null'::jsonb END FROM public.agents WHERE id=$1 FOR UPDATE SKIP LOCKED")
                .bind(id).fetch_optional(&mut **tx).await.map_err(|_|InferenceError::Storage)?.ok_or(InferenceError::Forbidden);
        }
        if op == Reference::ProfileUpdate {
            return self.profile_state(tx, id, &arguments["changes"]).await;
        }
        if op == Reference::TeamSet {
            return self
                .membership_state(tx, id, positive_id(arguments, "team_id")?)
                .await;
        }
        if op == Reference::AvatarGenerate {
            self.target(tx, id).await?;
            return crate::app::agent::avatar::generation::delegated_snapshot(tx, id)
                .await
                .map_err(|_| InferenceError::Storage)?
                .ok_or(InferenceError::Forbidden);
        }
        if matches!(op, Reference::AvatarDelete | Reference::AvatarSet) {
            self.target(tx, id).await?;
            let mut row:Value = sqlx::query_scalar(
                "SELECT jsonb_build_object('manager',user_id,'revision',updated_at,'digest',encode(sha256(avatar),'hex'))
                 FROM public.agents WHERE id=$1 AND deleted_at IS NULL FOR UPDATE SKIP LOCKED")
                .bind(id).fetch_optional(&mut **tx).await.map_err(|_|InferenceError::Storage)?.ok_or(InferenceError::Forbidden)?;
            if op == Reference::AvatarSet {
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
                r#"SELECT jsonb_build_object('id',id,'agent_id',null,'name',name,'order',"order") FROM public.agent_groups WHERE id=$1 AND deleted_at IS NULL FOR UPDATE SKIP LOCKED"#,
                "SELECT EXISTS(SELECT FROM public.agent_teams WHERE team_id=$1 AND agent_id=$2)",
            )
        } else {
            (
                "SELECT jsonb_build_object('id',id,'agent_id',null,'label',label,'gender',gender) FROM public.titles WHERE id=$1 FOR UPDATE SKIP LOCKED",
                "SELECT EXISTS(SELECT FROM public.agents WHERE title_id=$1 AND (id=$2 OR $3))",
            )
        };
        let row = sqlx::query_scalar::<_, Value>(sql)
            .bind(id)
            .fetch_optional(&mut **tx)
            .await
            .map_err(|_| InferenceError::Storage)?;
        let mut query = sqlx::query_scalar::<_, bool>(check)
            .bind(id)
            .bind(self.caller);
        if !op.group() {
            query = query.bind(op.deletion());
        }
        if query
            .fetch_one(&mut **tx)
            .await
            .map_err(|_| InferenceError::Storage)?
        {
            return Err(InferenceError::Forbidden);
        }
        if row.is_none() {
            if !op.deletion() {
                return Err(InferenceError::Forbidden);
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
                .map_err(|_| InferenceError::Storage)?
            {
                return Err(InferenceError::Forbidden);
            }
        }
        Ok(row.unwrap_or(Value::Null))
    }
    async fn membership_state(
        &self,
        tx: &mut Tx<'_>,
        agent: i32,
        team: i32,
    ) -> Result<Value, InferenceError> {
        self.target(tx, agent).await?;
        sqlx::query_scalar(
            r#"SELECT jsonb_build_object('id',t.id,'name',t.name,'order',t."order",
                'manager',a.user_id,'updated_at',a.updated_at,'present',EXISTS(
                SELECT FROM public.agent_teams WHERE team_id=t.id AND agent_id=a.id))
                FROM public.agent_groups t JOIN public.agents a ON a.id=$1
                WHERE t.id=$2 AND t.deleted_at IS NULL AND a.deleted_at IS NULL AND
                ($3 OR EXISTS(SELECT FROM public.agent_teams WHERE team_id=t.id AND agent_id=$4))
                FOR UPDATE OF t,a SKIP LOCKED"#,
        )
        .bind(agent)
        .bind(team)
        .bind(self.global_delegation)
        .bind(self.caller)
        .fetch_optional(&mut **tx)
        .await
        .map_err(|_| InferenceError::Storage)?
        .ok_or(InferenceError::Forbidden)
    }
    async fn profile(&self, tx: &mut Tx<'_>, agent: i32) -> Result<Value, InferenceError> {
        crate::app::agent::management_read::profile_in(tx, self.manager, self.global_manager, agent)
            .await
            .map_err(|_| InferenceError::Storage)?
            .ok_or(InferenceError::Forbidden)
    }
    pub(super) async fn persist_reference(
        &self,
        tx: &mut Tx<'_>,
        op: Reference,
        arguments: Value,
        encryption: Option<&crate::core::params::crypto::Encryption>,
    ) -> Result<Value, InferenceError> {
        let id = reference_target(op, &arguments)?;
        let previous = self.reference_state(tx, id, &arguments).await?;
        if op == Reference::AvatarGenerate {
            return Err(InferenceError::Forbidden);
        }
        if op.account() {
            return crate::app::connection::agent_change::apply(
                tx,
                id.ok_or(INVALID)?,
                op,
                &arguments,
                &previous,
                encryption.ok_or(InferenceError::Forbidden)?,
            )
            .await;
        }
        if id.is_some() && previous.is_null() {
            return Err(InferenceError::Forbidden);
        }
        if op == Reference::TeamSet {
            let agent = id.ok_or(INVALID)?;
            crate::app::agent::team_membership::set_membership(
                tx,
                crate::app::document::project_agent_team_access,
                self.manager,
                positive_id(&arguments, "team_id")?,
                agent,
                arguments["present"].as_bool().ok_or(INVALID)?,
            )
            .await
            .map_err(|_| InferenceError::Storage)?;
            // Removing the final shared team must not disclose a profile
            // outside the delegation. Roll the mutation back in that case.
            self.target(tx, agent).await?;
            return self.profile(tx, agent).await;
        }
        if matches!(op, Reference::AvatarDelete | Reference::AvatarSet) {
            let agent = id.ok_or(INVALID)?;
            let image = if op == Reference::AvatarSet {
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
                .map_err(|_| InferenceError::Storage)?;
            return self.profile(tx, agent).await;
        }
        if op == Reference::ProfileUpdate {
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
                    InferenceError::Storage
                }
            })?;
            self.target(tx, agent).await?;
            return Ok(result);
        }
        if op == Reference::Archive {
            use crate::app::{agent::archive, document, skill};
            let agent = id.ok_or(INVALID)?;
            archive::archive_in(
                tx,
                archive::Projections {
                    lock_skills: |db| Box::pin(skill::lock_agent_assignment_catalogue(db)),
                    deactivate_owned_skills: |db, id| {
                        Box::pin(skill::deactivate_owned_assignments(db, id))
                    },
                    document: document::project_agent_archive,
                },
                self.manager,
                self.global_manager,
                &axum::http::HeaderMap::new(),
                agent,
            )
            .await
            .map_err(|_| InferenceError::Storage)?;
            return Ok(
                json!({"agent_id":agent,"resource_uri":format!("galaris://agent/{agent}"),"deleted":true}),
            );
        }
        if op == Reference::AgentCreate {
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
                    InferenceError::Storage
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
                InferenceError::Storage
            }
        })
    }
    pub(crate) async fn verify_reference(
        &self,
        tx: &mut Tx<'_>,
        arguments: &Value,
        result: &Value,
    ) -> Result<(), InferenceError> {
        let AgentReference::Change(op) = self.query else {
            return Err(InferenceError::Forbidden);
        };
        let id = result[if op.deletion() { op.key() } else { "id" }]
            .as_i64()
            .and_then(|v| i32::try_from(v).ok())
            .ok_or(InferenceError::Forbidden)?;
        let row = self.reference_state(tx, Some(id), arguments).await?;
        if op == Reference::AgentCreate {
            self.target(tx, id).await?;
            if self.profile(tx, id).await? != *result {
                return Err(InferenceError::Forbidden);
            }
            return Ok(());
        }
        if op == Reference::AvatarSet {
            use sha2::{Digest, Sha256};
            let image = portrait::Source::parse(arguments)?
                .normalized(tx, &row["source"])
                .await?;
            if Some(id) != reference_target(op, arguments)?
                || row["digest"] != hex::encode(Sha256::digest(&image))
                || self.profile(tx, id).await? != *result
            {
                return Err(InferenceError::Forbidden);
            }
            return Ok(());
        }
        if matches!(op, Reference::AvatarDelete | Reference::ProfileUpdate) {
            if Some(id) != reference_target(op, arguments)?
                || !row["digest"].is_null()
                || self.profile(tx, id).await? != *result
            {
                return Err(InferenceError::Forbidden);
            }
            return Ok(());
        }
        if op == Reference::TeamSet {
            if Some(id) != reference_target(op, arguments)?
                || arguments["present"] != row["present"]
                || self.profile(tx, id).await? != *result
            {
                return Err(InferenceError::Forbidden);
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
            Err(InferenceError::Forbidden)
        }
    }
}

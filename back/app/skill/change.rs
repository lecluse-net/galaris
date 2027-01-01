//! Serialize MCP mutations on the same catalogue as browser edits and runtime reads.
pub(crate) mod files;
use super::{authorization as policy, personal, service, storage::Library};
use crate::{
    app::inference::contracts::InferenceError,
    core::authorize::lock_any,
};
use serde_json::{Value, json};
use sqlx::{Postgres, Transaction};
use std::sync::LazyLock;
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum SkillChange {
    MoveFile,
    DeleteFile,
    Delete,
    Release,
    Rename,
    Enable,
    Assign,
    Category,
}
impl SkillChange {
    pub(crate) fn auxiliary(self)->bool{matches!(self,Self::MoveFile|Self::DeleteFile)}
    pub(crate) fn files(self) -> bool {
        self.auxiliary() || matches!(self, Self::Delete | Self::Release)
    }
    pub(crate) fn assignment(self) -> bool {
        matches!(self, Self::Assign | Self::Category)
    }
}

impl SkillChange {
    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::MoveFile => "file_move",
            Self::DeleteFile => "file_delete",
            Self::Delete => "skill_delete",
            Self::Release => "skill_release_ownership",
            Self::Rename => "skill_update",
            Self::Enable => "skill_set_enabled",
            Self::Assign => "skill_set_authorization",
            Self::Category => "skill_set_category_authorization",
        }
    }
    pub(crate) fn description(self) -> &'static str {
        match self {
            Self::MoveFile => "Move one auxiliary file within a single galaris://skill/ package. Give the full destination path. Never move or replace SKILL.md.",
            Self::DeleteFile => "Delete a single auxiliary file of an authorized galaris://skill/ package. SKILL.md, directories and Documents are protected.",
            Self::Delete => "Delete an entire user skill package, including files. Requires its current expected_revision and the matching live management scope. System packages are protected.",
            Self::Release => "Explicitly remove personal ownership and convert the package to generic, initially disabled for everyone. Requires all, expected_revision and a stable operation_id UUID for retries. On code collision choose new_code. This is the only conversion mechanism; copying or moving private files outside their package is forbidden.",
            Self::Rename => "Update a package label using expected_revision. Personal scope manages only your private packages; team can administer packages owned by agents sharing an active team, and all can administer every user package, with administration=True. File contents are edited through File Sharing.",
            Self::Enable => "Enable or disable a personal package for its owner, or a generic package for everyone. Generic packages (including system packages) require all scope and administration=True: disabling hides them from runtime skills regardless of agent/category grants, while administrative MCP listing and reading remain available. Personal packages require personal scope for your own, or team within your teams, or all, with administration=True for another owner. Use skill_set_authorization for generic per-agent grants.",
            Self::Assign => "Set an agent's generic skill authorization to default, enabled or disabled. Requires team for agents sharing an active team, or all. Personal skills can never be assigned to another agent, including by administrators.",
            Self::Category => "Set an agent's generic category authorization. Requires team for agents sharing an active team, or all. Personal packages have no shared category and cannot be distributed this way.",
        }
    }
}

use SkillChange as Change;

type Tx<'a> = Transaction<'a, Postgres>;
const DENIED: InferenceError = InferenceError::Forbidden;
const INVALID: InferenceError = InferenceError::InvalidRequest("Invalid Skill selection");
fn db(_: sqlx::Error) -> InferenceError {
    InferenceError::Storage
}
fn id(value: &Value) -> Result<i32, InferenceError> {
    value
        .as_i64()
        .and_then(|v| i32::try_from(v).ok())
        .filter(|v| *v > 0)
        .ok_or(INVALID)
}
pub(crate) fn schema(op: Change) -> Value {
    static INPUTS: LazyLock<Value> = LazyLock::new(|| {
        serde_json::from_str(include_str!("change_inputs.json")).expect("Skills schemas")
    });
    INPUTS[op.name()].clone()
}
pub(crate) fn preview(op: Change, args: &Value) -> String {
    let mut fields = vec![op.name().to_owned()];
    for key in [
        "source",
        "destination",
        "overwrite",
        "uri",
        "agent_id",
        "skill_id",
        "category_id",
        "administration",
        "enabled",
        "state",
        "expected_revision",
        "label",
        "new_code",
        "operation_id",
    ] {
        if !args[key].is_null() {
            fields.push(format!("{}={}", key, args[key]))
        }
    }
    fields.join(" · ")
}
pub(crate) async fn snapshot(
    tx: &mut Tx<'_>,
    caller: i32,
    manager: i32,
    level: &str,
    op: Change,
    args: &Value,
) -> Result<Value, InferenceError> {
    use crate::app::agent::directory::management::lock_shared_team;
    service::lock_agent_assignment_catalogue(tx)
        .await
        .map_err(db)?;
    if op == Change::Rename
        && args["label"]
            .as_str()
            .is_none_or(|s| s.trim().is_empty() || s.chars().count() > 255 || s.contains('\0'))
    {
        return Err(INVALID);
    }
    let change = op
        .auxiliary()
        .then(|| files::Auxiliary::parse(op, args))
        .transpose()?;
    let entry = if op == Change::Category {
        sqlx::query_scalar::<_,Value>("SELECT jsonb_build_object('id',id,'label',label,'members',
          (SELECT coalesce(jsonb_agg(jsonb_build_array(id,revision) ORDER BY id),'[]') FROM public.skills WHERE category_id=c.id AND deleted_at IS NULL AND owner_agent_id IS NULL))
          FROM public.skill_categories c WHERE id=$1 AND deleted_at IS NULL FOR SHARE")
           .bind(id(&args["category_id"])?).fetch_optional(&mut **tx).await.map_err(db)?.ok_or(DENIED)?
    } else {
        let key = if let Some(aux) = change.as_ref() {
            aux.lock(tx).await?
        } else {
            id(&args["skill_id"])?
        };
        sqlx::query_scalar::<_,Value>("SELECT jsonb_build_object('id',id,'code',code,'label',label,'revision',revision,'owner',owner_agent_id,
        'system',system,'enabled',enabled,'global',global_enabled,'category',category_id,'deleted',deleted_at IS NOT NULL) FROM public.skills WHERE id=$1 AND ($2 OR deleted_at IS NULL) FOR UPDATE")
           .bind(key).bind(op==Change::Delete).fetch_optional(&mut **tx).await.map_err(db)?.ok_or(DENIED)?
    };
    let global = lock_any(tx, manager, None, &["AGENT_MANAGE_ALL"])
        .await
        .map_err(db)?;
    let administration = args["administration"] == true
        || op == Change::Release
        || (op.auxiliary() && matches!(level, "team" | "all"));
    if op == Change::Release && (level != "all" || !global) {
        return Err(DENIED);
    }
    let target = if op.assignment() {
        if !entry["owner"].is_null() || !matches!(level, "team" | "all") {
            return Err(DENIED);
        }
        Some(id(&args["agent_id"])?)
    } else {
        if (op == Change::Rename || op.files()) && entry["system"] == true
            || administration && !matches!(level, "team" | "all")
        {
            return Err(DENIED);
        }
        if entry["owner"].is_null() {
            if level != "all" || !global || op == Change::Enable && !administration {
                return Err(DENIED);
            }
            None
        } else {
            let owner = id(&entry["owner"])?;
            if owner != caller && (!administration || !matches!(level, "team" | "all")) {
                return Err(DENIED);
            }
            Some(owner)
        }
    };
    let mut agent = Value::Null;
    let mut assignment = None;
    if let Some(target) = target {
        if target != caller && level == "team" {
            lock_shared_team(tx, caller, target).await?;
        }
        let identity = crate::app::agent::lock_managed_identity(tx, target, manager, global)
            .await
            .map_err(db)?
            .filter(|row| service::REGISTERED_DRIVERS.contains(&row.agent_driver.as_str()))
            .ok_or(DENIED)?;
        agent = json!([target, identity.user_id, identity.authorization_version, identity.agent_driver]);
        assignment=sqlx::query_scalar::<_,Option<bool>>(if op==Change::Category{
            "SELECT active FROM public.agent_skill_categories WHERE agent_id=$1 AND category_id=$2 FOR SHARE"
        }else{"SELECT active FROM public.agent_skills WHERE agent_id=$1 AND skill_id=$2 FOR SHARE"})
            .bind(target).bind(id(&entry["id"])?).fetch_optional(&mut **tx).await.map_err(db)?.flatten();
    }
    let mut eligible = op.assignment() || entry["revision"] == args["expected_revision"];
    let package = if op.files() && entry["deleted"] != true {
        let (digest, exists) = files::digest(&entry, change).await?;
        if op.auxiliary() {
            eligible = exists;
        }
        Some(digest)
    } else {
        None
    };
    Ok(
        json!({"entry":entry,"digest":package,"agent":agent,"assignment":assignment,"manager":manager,"global":global,
        "eligible":entry["deleted"]!=true&&eligible}),
    )
}
pub(crate) async fn apply(
    tx: &mut Tx<'_>,
    op: Change,
    args: &Value,
    state: &Value,
) -> Result<Value, InferenceError> {
    if op.files() || state["eligible"] != true {
        return Err(DENIED);
    }
    let entry = &state["entry"];
    let key = id(&entry["id"])?;
    let user = id(&state["manager"])?;
    let global = state["global"] == true;
    if op.assignment() {
        let agent = id(&args["agent_id"])?;
        let value: policy::State =
            serde_json::from_value(args["state"].clone()).map_err(|_| INVALID)?;
        let target = if op == Change::Category {
            policy::Assignment::Category(key)
        } else {
            policy::Assignment::Skill(key)
        };
        if policy::assign(tx, target, agent, value).await.map_err(db)? {
            crate::core::store::stage(tx, &["skills"]).await.map_err(db)?;
        }
        if op == Change::Category {
            return Ok(json!({"state":value,"affected_agent_ids":[]}));
        }
        let selected = policy::matrix(
            tx,
            &policy::Filters {
                skill_id: Some(key),
                agent_id: Some(agent),
                category_id: None,
            },
            user,
            global,
        )
        .await
        .map_err(db)?
        .pop()
        .ok_or(DENIED)?;
        return tokio::task::spawn_blocking(move || {
            let inspection = Library::default().inspect(&selected.code, None);
            json!(selected.describe(&inspection))
        })
        .await
        .map_err(|_| InferenceError::Storage);
    }
    let label = args["label"].as_str().map(str::trim);
    let enabled = args["enabled"].as_bool();
    crate::core::store::stage(tx, &["skills"]).await.map_err(db)?;
    if !entry["owner"].is_null() {
        let row = personal::detail(tx, &personal::Scope { user, global }, key, false)
            .await
            .map_err(db)?
            .ok_or(DENIED)?;
        let revision = personal::update(tx, &row, label, enabled, false, user)
            .await
            .map_err(db)?;
        return Ok(json!(row.reference(revision)));
    }
    if let Some(enabled) = enabled {
        service::enable_shared(tx, key, enabled, user)
            .await
            .map_err(db)?;
    } else {
        sqlx::query("UPDATE public.skills SET revision=revision+1,label=$2,updated_at=now(),updated_by=$3 WHERE id=$1 AND NOT system")
        .bind(key).bind(label.ok_or(INVALID)?).bind(user).execute(&mut **tx).await.map_err(db)?;
    }
    let code = entry["code"].as_str().ok_or(DENIED)?;
    Ok(
        json!({"id":key,"code":code,"owner_agent_id":null,"kind":"generic","revision":id(&entry["revision"])?.checked_add(1).ok_or(DENIED)?,"uri":format!("galaris://skill/{code}/")}),
    )
}

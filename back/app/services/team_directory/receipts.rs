//! An authenticated directory page identifies the teams, agents and members
//! whose visibility matters. Never repeat the original search or pagination.
use super::*;
use std::collections::BTreeSet;

type Tx<'a> = Transaction<'a, Postgres>;

impl DirectoryRead {
    pub(crate) async fn receipt_visible(
        self,
        db: &mut Tx<'_>,
        args: &Map<String, Value>,
        content: &str,
    ) -> Result<bool, InferenceError> {
        match self {
            Self::List => directory_receipt_visible(db, content).await,
            Self::Members if content == TEAM_NOT_FOUND_MESSAGE => Ok(true),
            Self::Members => member_receipt_visible(db, args, content).await,
            Self::Agents => {
                agent_directory::receipt_visible(db, &self.normalized(args.clone()), content).await.map_err(Into::into)
            }
        }
    }
}

#[derive(Deserialize)]
struct MembersReceiptScope {
    team: MembersTeam,
    items: Vec<MemberIdentity>,
}

#[derive(Deserialize)]
struct MembersTeam {
    id: i32,
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum MemberIdentity {
    Agent { id: i32 },
    User { id: i32 },
}

async fn member_receipt_visible(
    db: &mut Tx<'_>,
    arguments: &Map<String, Value>,
    receipt: &str,
) -> Result<bool, InferenceError> {
    let Ok(scope) = serde_json::from_str::<MembersReceiptScope>(receipt) else {
        return Ok(false);
    };
    let team_id = scope.team.id;
    if DirectoryRead::member_team_id(arguments) != Some(i64::from(team_id)) {
        return Ok(false);
    }
    if crate::core::user::team::lock_active_groups(db, &[team_id])
        .await
        .map_err(|_| InferenceError::Storage)?
        .is_empty()
    {
        return Ok(false);
    }
    let mut agents = Vec::new();
    let mut users = Vec::new();
    for member in scope.items {
        match member {
            MemberIdentity::Agent { id } => agents.push(id),
            MemberIdentity::User { id } => users.push(id),
        }
    }
    if !agents.is_empty() {
        let visible = crate::app::agent::lock_team_members(db, team_id, &agents)
            .await
            .map_err(|_| InferenceError::Storage)?;
        if visible.len() != agents.len() {
            return Ok(false);
        }
    }
    if users.is_empty() {
        return Ok(true);
    }
    let visible = crate::core::user::team::lock_member_users(db, team_id, &users)
        .await
        .map_err(|_| InferenceError::Storage)?;
    Ok(visible.len() == users.len())
}

pub(crate) async fn directory_receipt_visible(
    db: &mut Tx<'_>,
    receipt: &str,
) -> Result<bool, InferenceError> {
    current_list_visible(db, receipt, &BTreeSet::new()).await
}

// A team can disappear between List and Members. Only an authenticated
// TeamNotFound for that team in this same exchange allows the model to
// finish with a refresh instruction. Never carry the exception into history.
pub(crate) async fn current_list_visible(
    db: &mut Tx<'_>,
    receipt: &str,
    reported_missing: &BTreeSet<i64>,
) -> Result<bool, InferenceError> {
    let Ok(content) = serde_json::from_str::<Value>(receipt) else {
        return Ok(false);
    };
    let Some(mut ids): Option<Vec<i32>> = content["items"].as_array().and_then(|items| {
        items
            .iter()
            .map(|item| i32::try_from(item["id"].as_i64()?).ok())
            .collect()
    }) else {
        return Ok(false);
    };
    ids.retain(|id| !reported_missing.contains(&i64::from(*id)));
    if ids.is_empty() {
        return Ok(true);
    }
    let visible = crate::core::user::team::lock_active_groups(db, &ids)
        .await
        .map_err(|_| InferenceError::Storage)?;
    Ok(ids.len() == visible.len())
}

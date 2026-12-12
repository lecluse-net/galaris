//! Runtime view of usable packages through the Skills Service. A separate
//! administrative view must never be inferred from a runtime assignment.
mod administration;
use super::{runtime, storage::Inspection};
#[derive(sqlx::FromRow)]
struct Summary {
    id: i32,
    code: String,
    owner_agent_id: Option<i32>,
    revision: i32,
    label: String,
    system: bool,
    enabled: bool,
    modified: chrono::DateTime<chrono::Utc>,
}
impl Summary {
    fn render(self, info: Inspection) -> Value {
        let Self {
            id,
            code,
            owner_agent_id: owner,
            revision,
            label,
            system,
            enabled,
            modified,
        } = self;
        // The spelling of the existing personal URI segment is contractual.
        let (kind, uri) = match owner {
            Some(agent) => (
                "personal",
                format!("galaris://skill/personnal/{agent}/{code}/"),
            ),
            None => ("generic", format!("galaris://skill/{code}/")),
        };
        let mut row = json!({"id":id,"code":code,"owner_agent_id":owner,"revision":revision,"kind":kind,
    "uri":uri,"label":label,"description":info.description,"available":info.available,"valid":info.valid,
    "file_count":info.file_count,"system":system,"total_size":info.total_size,
    "modified_at":modified.to_rfc3339_opts(chrono::SecondsFormat::AutoSi,false)});
        if owner.is_none() {
            row["enabled"] = Value::Bool(enabled);
        }
        row
    }
}
use crate::app::{harness::contracts::InferenceError, services::native_capabilities as caps};
use serde::Deserialize;
use serde_json::{Value, json};
use sqlx::{Postgres, Transaction};

type Tx<'a> = Transaction<'a, Postgres>;
const INVALID: InferenceError = InferenceError::InvalidRequest("Invalid Skills arguments.");

#[derive(Clone, Copy)]
pub(crate) enum Read {
    List,
    Guide,
}

impl Read {
    pub(crate) fn declaration(self) -> &'static caps::Tool {
        match self {
            Self::List => &caps::SKILLS_LIST,
            Self::Guide => &caps::SKILL_READ,
        }
    }
    pub(crate) fn schema(self) -> Value {
        self.scoped_schema(true, true)
    }
    fn scoped_schema(self, delegated: bool, extended: bool) -> Value {
        let boolean = |allowed| {
            if allowed {
                json!({"type":"boolean","default":false})
            } else {
                json!({"const":false,"default":false})
            }
        };
        let id = json!({"type":["integer","null"],"minimum":1,"default":null});
        let properties = match self {
            Self::List => json!({"agent_id":id,"administration":boolean(delegated),
                "include_unavailable":boolean(extended),"offset":{"type":"integer","minimum":0,"default":0},
                "limit":{"type":"integer","minimum":1,"maximum":500,"default":50}}),
            Self::Guide => {
                json!({"skill_id":id,"owner_agent_id":id,"skill_code":{"type":["string","null"],"default":null},
                "administration":boolean(delegated)})
            }
        };
        json!({"type":"object","properties":properties,"additionalProperties":false})
    }

    pub(crate) async fn authorize(
        self,
        tx: &mut Tx<'_>,
        agent: i32,
    ) -> Result<Permit, InferenceError> {
        if !runtime::try_read_catalogue(tx)
            .await
            .map_err(|_| InferenceError::Storage)?
        {
            return Err(InferenceError::Forbidden);
        }
        let account = caps::skill_service_access(tx, agent, self.declaration()).await?;
        Ok(Permit {
            account,
            agent,
            read: self,
            scope: None,
        })
    }
}

pub(crate) struct Permit {
    pub(crate) account: (i32, i32),
    agent: i32,
    read: Read,
    scope: Option<administration::Scope>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct List {
    agent_id: Option<i32>,
    #[serde(default)]
    administration: bool,
    #[serde(default)]
    include_unavailable: bool,
    #[serde(default)]
    offset: usize,
    limit: Option<usize>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Guide {
    skill_id: Option<i32>,
    skill_code: Option<String>,
    owner_agent_id: Option<i32>,
    #[serde(default)]
    administration: bool,
}

impl Permit {
    pub(crate) async fn with_scope(
        mut self,
        tx: &mut Tx<'_>,
        requester: Option<i32>,
    ) -> Result<Self, InferenceError> {
        self.scope = administration::Scope::load(tx, self.agent, self.account.1, requester).await?;
        Ok(self)
    }
    pub(crate) fn schema(&self) -> Value {
        self.read.scoped_schema(
            self.scope.as_ref().is_some_and(|s| s.administrative()),
            self.scope.is_some(),
        )
    }
    pub(crate) fn signature(&self) -> Option<[u8; 32]> {
        self.scope.as_ref().map(|scope| scope.signature())
    }
    pub(crate) async fn call(self, tx: &mut Tx<'_>, args: Value) -> Result<Value, InferenceError> {
        if args["administration"] == true || args["include_unavailable"] == true {
            let scope = self.scope.ok_or(InferenceError::Forbidden)?;
            return match self.read {
                Read::List => {
                    scope
                        .list(tx, serde_json::from_value(args).map_err(|_| INVALID)?)
                        .await
                }
                Read::Guide => {
                    scope
                        .guide(tx, serde_json::from_value(args).map_err(|_| INVALID)?)
                        .await
                }
            };
        }
        let docs =
            match caps::documentation_access(tx, self.agent, caps::DocumentationTool::Catalogue)
                .await
            {
                Ok(()) => true,
                Err(InferenceError::Forbidden | InferenceError::Unavailable(_)) => false,
                Err(error) => return Err(error),
            };
        let mut available = runtime::catalogue(tx, self.agent, docs)
            .await
            .map_err(|_| InferenceError::Storage)?;
        match self.read {
            Read::Guide => {
                let args: Guide = serde_json::from_value(args).map_err(|_| INVALID)?;
                if args.administration || args.owner_agent_id.is_some_and(|id| id != self.agent) {
                    return Err(InferenceError::Forbidden);
                }
                if args.skill_id.is_some() == args.skill_code.is_some() {
                    return Err(INVALID);
                }
                let skill = available
                    .into_iter()
                    .find(|skill| {
                        let source = &skill.source;
                        if let Some(id) = args.skill_id {
                            return source.package_id == id
                                && (args.owner_agent_id.is_none()
                                    || args.owner_agent_id == source.private_owner);
                        }
                        args.skill_code.as_ref() == Some(&source.source_code)
                            && args.owner_agent_id == source.private_owner
                    })
                    .ok_or(InferenceError::Forbidden)?;
                runtime::read_text(tx, self.agent, docs, &skill.source, "SKILL.md")
                    .await
                    .map_err(|_| InferenceError::Storage)?
                    .map(Value::String)
                    .ok_or(InferenceError::Forbidden)
            }
            Read::List => {
                let args: List = serde_json::from_value(args).map_err(|_| INVALID)?;
                if args.administration
                    || args.include_unavailable
                    || args.agent_id.is_some_and(|id| id != self.agent)
                {
                    return Err(InferenceError::Forbidden);
                }
                let limit = args.limit.unwrap_or(50);
                if !(1..=500).contains(&limit) {
                    return Err(INVALID);
                }
                available.sort_by_key(|skill| skill.source.package_id);
                let page: Vec<_> = available
                    .into_iter()
                    .skip(args.offset)
                    .take(limit)
                    .collect();
                let ids: Vec<_> = page.iter().map(|skill| skill.source.package_id).collect();
                let details=sqlx::query_as::<_,(i32,i32,String,bool,chrono::DateTime<chrono::Utc>)>("SELECT id,revision,label,system,COALESCE(updated_at,created_at)
                    FROM public.skills WHERE id=ANY($1) AND deleted_at IS NULL AND enabled ORDER BY id")
                    .bind(ids).fetch_all(&mut **tx).await.map_err(|_|InferenceError::Storage)?;
                if page.len() != details.len() {
                    return Err(InferenceError::Forbidden);
                }
                let mut summaries = Vec::with_capacity(page.len());
                for (skill, (id, revision, label, system, modified)) in
                    page.into_iter().zip(details)
                {
                    if (skill.source.package_id, skill.source.revision) != (id, revision) {
                        return Err(InferenceError::Forbidden);
                    }
                    let code = skill.source.source_code;
                    let owner = skill.source.private_owner;
                    let summary = Summary {
                        id,
                        code,
                        owner_agent_id: owner,
                        revision,
                        label,
                        system,
                        enabled: true,
                        modified,
                    };
                    summaries.push(summary.render(Inspection {
                        available: true,
                        valid: true,
                        validation_error: None,
                        description: Some(skill.description),
                        file_count: skill.file_count,
                        total_size: skill.total_size,
                    }));
                }
                Ok(Value::Array(summaries))
            }
        }
    }
}

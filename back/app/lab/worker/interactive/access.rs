//! Recheck the editor, grant and source on each physical admission, including
//! semantic retries. Persist only a one-way fingerprint of the credential.
use super::{Actor, ApiError, PgConnection, Uuid, invalid, profile_id};
use crate::{
    app::{
        lab::{datasets::runs::start::configuration, privileges::read_privileges},
        llm::model_admission::contact_budget_blocked,
    },
    core::authorize,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use sqlx::Connection;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(in crate::app::lab) enum Subject {
    Expected {
        case_id: Uuid,
        revision: i32,
        dataset_id: Uuid,
        dataset_revision: i32,
    },
    Synthetic {
        source: Option<(Uuid, i32)>,
    },
    Work((Uuid, i32, Option<i32>)),
    Benchmark(Uuid, String),
    Process((i32, i32, i32)),
}

impl Subject {
    pub(in crate::app::lab::worker) fn phase(&self) -> &'static str {
        match self {
            Self::Expected { .. } => "expected",
            Self::Synthetic { .. } => "synthetic",
            Self::Work(_) => "work",
            Self::Benchmark(..) => "analysis",
            Self::Process(_) => "process",
        }
    }

    pub(in crate::app::lab::worker) fn purpose(&self) -> Option<&'static str> {
        match self {
            Self::Expected { .. } => None,
            Self::Synthetic { .. } => Some("lab_synthetic_dataset"),
            Self::Work(_) => Some("lab.work_analysis"),
            Self::Benchmark(..) => Some("lab.benchmark_analysis"),
            Self::Process(_) => Some("lab.mechanism_run"),
        }
    }

    pub(super) async fn current(
        &self,
        db: &mut PgConnection,
        mechanism: &str,
    ) -> Result<bool, sqlx::Error> {
        match self {
            Self::Work(source) => {
                return crate::app::lab::work::analysis::current(db, *source).await;
            }
            Self::Benchmark(id, version) => {
                let current =
                    crate::app::lab::datasets::runs::analysis_version(db, mechanism, *id).await?;
                return Ok(current.as_ref() == Some(version));
            }
            _ => {}
        }
        let Self::Expected {
            case_id,
            revision,
            dataset_id,
            dataset_revision,
        } = self
        else {
            let Self::Synthetic {
                source: Some((id, revision)),
            } = self
            else {
                return Ok(true);
            };
            return sqlx::query_scalar(
                "SELECT EXISTS(SELECT FROM public.lab_evaluation_datasets
                 WHERE id=$1 AND revision=$2 AND mechanism=$3 AND deleted_at IS NULL FOR SHARE)",
            )
            .bind(id)
            .bind(revision)
            .bind(mechanism)
            .fetch_one(db)
            .await;
        };
        sqlx::query_scalar(
            "SELECT EXISTS(SELECT FROM public.lab_evaluation_cases c
             JOIN public.lab_evaluation_datasets d ON d.id=c.dataset_id
             WHERE c.id=$1 AND c.revision=$2 AND d.id=$3 AND d.revision=$4 AND d.mechanism=$5
               AND c.deleted_at IS NULL AND d.deleted_at IS NULL FOR SHARE OF d,c)",
        )
        .bind(case_id)
        .bind(revision)
        .bind(dataset_id)
        .bind(dataset_revision)
        .bind(mechanism)
        .fetch_one(db)
        .await
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
enum Identity {
    CampaignDataset(Uuid),
    Operation {
        id: Uuid,
        lease: Uuid,
    },
    Web {
        version: i32,
        family: Option<String>,
    },
    Token(String),
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(in crate::app::lab::worker) struct Request {
    pub(in crate::app::lab::worker) subject: Subject,
    identity: Identity,
    role: Option<i32>,
    expires: chrono::DateTime<chrono::Utc>,
}

impl Request {
    pub(super) fn delegated(id: Uuid, source: (i32, i32, i32)) -> Self {
        Self {
            subject: Subject::Process(source),
            identity: Identity::CampaignDataset(id),
            role: None,
            expires: chrono::Utc::now()
                + chrono::TimeDelta::seconds(super::super::LEASE_SECONDS.into()),
        }
    }

    pub(super) fn operation(id: Uuid, lease: Uuid, subject: Subject) -> Self {
        Self {
            subject,
            identity: Identity::Operation { id, lease },
            role: None,
            expires: chrono::Utc::now()
                + chrono::TimeDelta::seconds(super::super::LEASE_SECONDS.into()),
        }
    }

    pub(super) fn new(actor: &Actor, subject: Subject) -> Result<Self, ApiError> {
        let digest = |value: &str| hex::encode(Sha256::digest(value.as_bytes()));
        let identity = if actor.web_session {
            Identity::Web {
                version: actor.auth_version,
                family: actor.session_family.as_deref().map(digest),
            }
        } else {
            Identity::Token(digest(actor.api_token_hash.as_deref().ok_or_else(invalid)?))
        };
        Ok(Self {
            subject,
            identity,
            role: actor.role_id,
            expires: chrono::Utc::now()
                + chrono::TimeDelta::seconds(super::super::LEASE_SECONDS.into()),
        })
    }

    pub(in crate::app::lab::worker) async fn authorized(
        &self,
        db: &mut PgConnection,
        mechanism: &str,
        user: i32,
        model: i32,
        generation: bool,
    ) -> Result<bool, sqlx::Error> {
        // A deferred operation is bound to the exact original action and
        // lease. Its admission must not inherit any HTTP session or role.
        if let Identity::Operation { id, lease } = self.identity {
            let mut tx = db.begin().await?;
            if self.expires <= chrono::Utc::now()
                || matches!(self.subject, Subject::Process(_))
                || !crate::app::lab::operations::authorized(
                    &mut tx, id, lease, user, model, mechanism,
                )
                .await?
                || !self.subject.current(&mut tx, mechanism).await?
            {
                return Ok(false);
            }
            tx.commit().await?;
            return Ok(true);
        }
        let edit = match &self.subject {
            Subject::Process(_) if mechanism == "process" => "PROCESS_EVALUATION_EDIT",
            _ => {
                let Some([_, edit]) =
                    read_privileges(mechanism).filter(|_| !mechanism.starts_with("task_"))
                else {
                    return Ok(false);
                };
                edit
            }
        };
        // Admission already owns a transaction. The savepoint lets us reuse
        // the same role lock as the HTTP editor and retain it until commit.
        let mut tx = db.begin().await?;
        if self.expires <= chrono::Utc::now()
            || !authorize::lock_any(&mut tx, user, self.role, &[edit]).await?
        {
            return Ok(false);
        }
        if let Subject::Work((_, _, owner)) = &self.subject
            && (mechanism != "work_analysis"
                || owner.is_some_and(|id| id != user)
                || (owner.is_none()
                    && !authorize::lock_any(&mut tx, user, self.role, &["AGENT_MANAGE_ALL"])
                        .await?))
        {
            return Ok(false);
        }
        let live:bool=match &self.identity {
            Identity::Operation { .. } => false,
            Identity::CampaignDataset(approval) => {
                let Subject::Process((id, _, agent)) = self.subject else { return Ok(false); };
                crate::app::lab::process_campaign::generate::delegated::visible(&mut tx, agent, id).await?
                    && crate::app::lab::mcp::change::generation::authorized(&mut tx, agent, user, *approval).await?
            }
            Identity::Web{version,family}=>sqlx::query_scalar(
                "SELECT EXISTS(SELECT FROM public.users u WHERE id=$1 AND auth_version=$2
                 AND NOT invitation_pending AND ($3::text IS NULL OR EXISTS(
                   SELECT FROM public.user_refresh_sessions s WHERE s.user_id=u.id AND s.revoked_at IS NULL
                   AND s.expires_at>clock_timestamp() AND encode(sha256(convert_to(s.family_id,'UTF8')),'hex')=$3)))"
            ).bind(user).bind(version).bind(family).fetch_one(&mut *tx).await?,
            Identity::Token(hash)=>sqlx::query_scalar(
                "SELECT EXISTS(SELECT FROM public.user_tokens t JOIN public.users u ON t.user_id=u.id
                 WHERE t.user_id=$1 AND NOT u.invitation_pending AND t.enabled
                 AND encode(sha256(convert_to(t.token_hash,'UTF8')),'hex')=$2 FOR SHARE OF t)"
            ).bind(user).bind(hash).fetch_one(&mut *tx).await?,
        };
        if !live || !self.subject.current(&mut tx, mechanism).await? {
            return Ok(false);
        }
        if let Subject::Process(source) = self.subject {
            if !authorize::lock_any(&mut tx, user, self.role, &["PROCESS_READ", "PROCESS_ADMIN"])
                .await?
                || !crate::app::lab::process_campaign::current(
                    &mut tx, user, self.role, source, model,
                )
                .await?
            {
                return Ok(false);
            }
        } else if !matches!(self.subject, Subject::Synthetic { .. }) {
            let selected = if generation {
                configuration::generation_model(&mut tx).await
            } else if matches!(self.subject, Subject::Expected { .. }) {
                profile_id(&mut tx, mechanism).await
            } else {
                configuration::profile(&mut tx).await.map(|p| p.0)
            }
            .map_err(|_| sqlx::Error::Protocol("Lab profile lookup failed".into()))?;
            if selected != Some(model) {
                return Ok(false);
            }
        }
        tx.commit().await?;
        Ok(true)
    }

    pub(in crate::app::lab::worker) async fn admit(
        &self,
        db: &mut PgConnection,
        mechanism: &str,
        user: i32,
        model: i32,
        generation: bool,
    ) -> Result<bool, sqlx::Error> {
        if !self
            .authorized(db, mechanism, user, model, generation)
            .await?
        {
            return Ok(false);
        }
        let blocked = contact_budget_blocked(db, user)
            .await
            .map_err(|_| sqlx::Error::Protocol("Lab budget unavailable".into()))?;
        Ok(!blocked)
    }
}

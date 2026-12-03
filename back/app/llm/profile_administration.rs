//! SQLx owner of the browser profile catalogue and shared selection.

use galaris_database::{Error, PgConnection, Postgres, Row, Transaction, query, query_scalar};
use serde::Serialize;
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, HashMap, HashSet};

use crate::dbadmin::{CURRENT_PARAM, parse_profile_id};
use crate::profile_dbadmin::profile_code;

// Keep validation in the historical service order. A specialized field not
// listed with a capability accepts any stored resource (the UI narrows it).
pub const MODELS: &[(&str, Option<&str>)] = &[
    ("decision_llm_id", Some("decision")),
    ("text_ultra_low_llm_id", Some("chat")),
    ("text_low_llm_id", Some("chat")),
    ("text_standard_llm_id", Some("chat")),
    ("text_high_llm_id", Some("chat")),
    ("vision_llm_id", None),
    ("document_llm_id", None),
    ("audio_llm_id", None),
    ("video_llm_id", None),
    ("sound_generation_llm_id", Some("sound_generation")),
    ("music_generation_llm_id", Some("music_generation")),
    ("video_generation_llm_id", Some("video_generation")),
    ("image_llm_id", None),
    ("transcription_llm_id", None),
    ("vector_llm_id", None),
];
pub const REASONING: &[&str] = &[
    "text_ultra_low_reasoning_effort",
    "text_low_reasoning_effort",
    "text_standard_reasoning_effort",
    "text_high_reasoning_effort",
];
pub const EFFORTS: &[&str] = &["none", "low", "medium", "high", "xhigh", "max"];
pub const POLICIES: &[&str] = &["text_on_failure", "disabled"];
pub const POLICY: &str = "decision_fallback_policy";

#[derive(Default)]
pub struct Patch {
    pub label: Option<String>,
    pub models: BTreeMap<&'static str, Option<i64>>,
    pub reasoning: BTreeMap<&'static str, Option<String>>,
    pub policy: Option<String>,
}

pub enum Rejection {
    Missing(i64),
    LastRemaining,
    DuplicateLabel(String),
    InvalidModel { field: &'static str, id: i64 },
    MissingParameter,
    Database(Error),
}

impl From<Error> for Rejection {
    fn from(error: Error) -> Self {
        Self::Database(error)
    }
}

pub struct Outcome<T> {
    pub value: T,
    pub reconcile_embedding: bool,
}

// Keep the wire projection explicit. Selection flags and future private profile
// fields do not belong to LlmProfileOut. UTC timestamps use Pydantic's spelling.
const PROJECT: &str = r#"
    SELECT to_jsonb(p) - 'is_default_fallback' AS profile, id, is_default_fallback
    FROM (
        SELECT id, code, label, is_default_fallback,
            to_char(created_at AT TIME ZONE 'UTC',
                'YYYY-MM-DD"T"HH24:MI:SS' ||
                CASE WHEN extract(microseconds FROM created_at)::bigint % 1000000 = 0
                     THEN '"Z"' ELSE '.US"Z"' END) AS created_at,
            to_char(updated_at AT TIME ZONE 'UTC',
                'YYYY-MM-DD"T"HH24:MI:SS' ||
                CASE WHEN extract(microseconds FROM updated_at)::bigint % 1000000 = 0
                     THEN '"Z"' ELSE '.US"Z"' END) AS updated_at,
            text_ultra_low_llm_id, text_low_llm_id, text_standard_llm_id, text_high_llm_id,
            text_ultra_low_reasoning_effort, text_low_reasoning_effort,
            text_standard_reasoning_effort, text_high_reasoning_effort,
            vision_llm_id, document_llm_id, audio_llm_id, video_llm_id, image_llm_id,
            sound_generation_llm_id, music_generation_llm_id, video_generation_llm_id,
            transcription_llm_id, vector_llm_id, decision_llm_id, decision_fallback_policy
        FROM public.llm_profiles
    ) AS p"#;

#[derive(Serialize)]
pub struct Catalogue {
    profiles: Vec<Value>,
    current_profile_id: Option<i32>,
    default_fallback_profile_id: Option<i32>,
}

pub async fn list(db: &mut PgConnection) -> Result<Catalogue, Error> {
    let active: Option<String> = query_scalar("SELECT value FROM public.params WHERE name = $1")
        .bind(CURRENT_PARAM)
        .fetch_optional(&mut *db)
        .await?
        .flatten();
    let sql = format!("{PROJECT} ORDER BY id");
    let rows = query(&sql).fetch_all(db).await?;
    let mut profiles = Vec::with_capacity(rows.len());
    let mut default_fallback_profile_id = None;
    for row in rows {
        if row.try_get("is_default_fallback")? {
            default_fallback_profile_id = Some(row.try_get("id")?);
        }
        profiles.push(row.try_get("profile")?);
    }
    Ok(Catalogue {
        profiles,
        current_profile_id: active.as_deref().and_then(parse_profile_id),
        default_fallback_profile_id,
    })
}

pub async fn detail(db: &mut PgConnection, id: i64) -> Result<Option<Value>, Error> {
    let sql = format!("{PROJECT} WHERE id = $1::bigint");
    query_scalar(&sql).bind(id).fetch_optional(db).await
}

// Serialize browser mutations of the singleton pointers and last profile.
// The historical Python fallback writer uses the same transaction-level lock.
pub async fn lock_write<'a, 'c>(
    tx: &'a mut Transaction<'c, Postgres>,
) -> Result<ProfileWrite<'a, 'c>, Error> {
    query("SELECT pg_advisory_xact_lock(hashtext('app.llm.default-fallback-profile'))")
        .execute(&mut **tx)
        .await?;
    Ok(ProfileWrite { tx })
}

pub struct ProfileWrite<'a, 'c> {
    tx: &'a mut Transaction<'c, Postgres>,
}

impl<'c> ProfileWrite<'_, 'c> {
    pub fn transaction(&mut self) -> &mut Transaction<'c, Postgres> {
        self.tx
    }

    /// An absent selected profile returns Missing. Neither this case
    /// nor reselecting the current fallback modifies any existing row.
    pub async fn set_fallback(&mut self, selection: Option<i32>) -> Result<(), Rejection> {
        if let Some(id) = selection {
            let current: Option<bool> = query_scalar(
                "SELECT is_default_fallback FROM public.llm_profiles WHERE id = $1 FOR UPDATE",
            )
            .bind(id)
            .fetch_optional(&mut **self.tx)
            .await?;
            match current {
                None => return Err(Rejection::Missing(i64::from(id))),
                Some(true) => return Ok(()),
                Some(false) => {}
            }
        }
        query(
            "UPDATE public.llm_profiles SET is_default_fallback = false, updated_at = clock_timestamp()
             WHERE is_default_fallback",
        )
        .execute(&mut **self.tx)
        .await?;
        if let Some(id) = selection {
            query(
                "UPDATE public.llm_profiles SET is_default_fallback = true, updated_at = clock_timestamp()
                 WHERE id = $1",
            )
            .bind(id)
            .execute(&mut **self.tx)
            .await?;
        }
        Ok(())
    }

    pub async fn lock_code_allocator(&mut self) -> Result<(), Error> {
        // Also serialize with old FastAPI's public code allocator.
        query("SELECT pg_advisory_xact_lock(hashtext('app.llm.profile-code'))")
            .execute(&mut **self.tx)
            .await?;
        Ok(())
    }

    pub async fn create(&mut self, label: String) -> Result<Value, Rejection> {
        self.require_label_available(&label, None).await?;
        let occupied = query_scalar::<_, String>("SELECT code FROM public.llm_profiles")
            .fetch_all(&mut **self.tx)
            .await?
            .into_iter()
            .collect::<HashSet<_>>();
        let id: i32 = query_scalar(
            "INSERT INTO public.llm_profiles (code,label,created_at,updated_at)
             VALUES ($1,$2,clock_timestamp(),clock_timestamp()) RETURNING id",
        )
        .bind(profile_code(&label, &occupied))
        .bind(label)
        .fetch_one(&mut **self.tx)
        .await?;
        Ok(detail(&mut **self.tx, i64::from(id))
            .await?
            .ok_or(Error::RowNotFound)?)
    }

    async fn require_label_available(
        &mut self,
        label: &str,
        except: Option<i64>,
    ) -> Result<(), Rejection> {
        let duplicate: bool = query_scalar(
            "SELECT EXISTS(SELECT 1 FROM public.llm_profiles
            WHERE label=$1 AND ($2::bigint IS NULL OR id<>$2::bigint))",
        )
        .bind(label)
        .bind(except)
        .fetch_one(&mut **self.tx)
        .await?;
        if duplicate {
            return Err(Rejection::DuplicateLabel(label.to_owned()));
        }
        Ok(())
    }

    async fn lock_profile(&mut self, id: i64) -> Result<Option<i32>, Rejection> {
        query_scalar("SELECT vector_llm_id FROM public.llm_profiles WHERE id=$1::bigint FOR UPDATE")
            .bind(id)
            .fetch_optional(&mut **self.tx)
            .await?
            .ok_or(Rejection::Missing(id))
    }

    async fn model_patch(
        &mut self,
        patch: &Patch,
        fields: &mut Map<String, Value>,
    ) -> Result<(), Rejection> {
        let ids = patch
            .models
            .values()
            .flatten()
            .filter_map(|&id| i32::try_from(id).ok())
            .collect::<Vec<_>>();
        let rows = if ids.is_empty() {
            Vec::new()
        } else {
            query(
                "SELECT id,primary_capability,service_capabilities FROM public.llms
                 WHERE id=ANY($1) ORDER BY id FOR SHARE",
            )
            .bind(&ids)
            .fetch_all(&mut **self.tx)
            .await?
        };
        let mut resources = HashMap::new();
        for row in rows {
            let id: i32 = row.try_get("id")?;
            let capability: String = row.try_get("primary_capability")?;
            let services: Value = row.try_get("service_capabilities")?;
            resources.insert(id, (capability, services));
        }
        for &(name, required) in MODELS {
            let Some(value) = patch.models.get(name) else {
                continue;
            };
            if let Some(id) = *value {
                let resource = i32::try_from(id).ok().and_then(|id| resources.get(&id));
                if !resource.is_some_and(|(primary, services)| {
                    required.is_none_or(|required| {
                        primary == required
                            || services.as_array().is_some_and(|items| {
                                items.iter().any(|item| item.as_str() == Some(required))
                            })
                    })
                }) {
                    return Err(Rejection::InvalidModel { field: name, id });
                }
            }
            fields.insert(name.into(), json!(value));
        }
        Ok(())
    }

    pub async fn update(&mut self, id: i64, changes: Patch) -> Result<Outcome<Value>, Rejection> {
        let old_vector = self.lock_profile(id).await?;
        let previous = detail(&mut **self.tx, id)
            .await?
            .ok_or(Error::RowNotFound)?;
        let mut fields = Map::new();
        if let Some(label) = changes.label.as_deref() {
            self.require_label_available(label, Some(id)).await?;
            fields.insert("label".into(), json!(label));
        }
        self.model_patch(&changes, &mut fields).await?;
        for &name in REASONING {
            if let Some(effort) = changes.reasoning.get(name) {
                fields.insert(name.into(), json!(effort));
            }
        }
        if let Some(policy) = changes.policy {
            fields.insert(POLICY.into(), json!(policy));
        }
        fields.retain(|name, value| previous.get(name) != Some(&*value));
        if fields.is_empty() {
            return Ok(Outcome {
                value: previous,
                reconcile_embedding: false,
            });
        }
        let reconcile_embedding = match fields.get("vector_llm_id").and_then(Value::as_i64) {
            Some(vector) if Some(vector) != old_vector.map(i64::from) => {
                self.current_locked().await?.map(i64::from) == Some(id)
            }
            _ => false,
        };
        // Column identifiers come only from the fixed model vocabulary above,
        // and nullable values are bound separately from the query.
        let assignments = fields
            .keys()
            .map(|name| format!("{name}=patch.{name}"))
            .collect::<Vec<_>>();
        let sql = format!(
            "UPDATE public.llm_profiles p SET {},updated_at=clock_timestamp()
             FROM jsonb_populate_record(NULL::public.llm_profiles,$2::text::jsonb) patch
             WHERE p.id=$1::bigint",
            assignments.join(",")
        );
        query(&sql)
            .bind(id)
            .bind(Value::Object(fields).to_string())
            .execute(&mut **self.tx)
            .await?;
        Ok(Outcome {
            value: detail(&mut **self.tx, id)
                .await?
                .ok_or(Error::RowNotFound)?,
            reconcile_embedding,
        })
    }

    async fn current_locked(&mut self) -> Result<Option<i32>, Error> {
        let value: Option<Option<String>> =
            query_scalar("SELECT value FROM public.params WHERE name=$1 FOR UPDATE")
                .bind(CURRENT_PARAM)
                .fetch_optional(&mut **self.tx)
                .await?;
        Ok(value.flatten().as_deref().and_then(parse_profile_id))
    }

    async fn write_current(&mut self, id: i32) -> Result<(), Rejection> {
        let result = query("UPDATE public.params SET value=$2 WHERE name=$1")
            .bind(CURRENT_PARAM)
            .bind(id.to_string())
            .execute(&mut **self.tx)
            .await?;
        if result.rows_affected() != 1 {
            return Err(Rejection::MissingParameter);
        }
        Ok(())
    }

    pub async fn apply(&mut self, id: i64) -> Result<Outcome<i32>, Rejection> {
        let vector = self.lock_profile(id).await?;
        let id = i32::try_from(id).map_err(|_| Rejection::Missing(id))?;
        self.write_current(id).await?;
        Ok(Outcome {
            value: id,
            reconcile_embedding: vector.is_some(),
        })
    }

    pub async fn delete(&mut self, id: i64) -> Result<Outcome<()>, Rejection> {
        self.lock_profile(id).await?;
        let replacement = query(
            "SELECT id,vector_llm_id FROM public.llm_profiles
             WHERE id<>$1::bigint ORDER BY id LIMIT 1 FOR SHARE",
        )
        .bind(id)
        .fetch_optional(&mut **self.tx)
        .await?
        .ok_or(Rejection::LastRemaining)?;
        let was_current = self.current_locked().await?.map(i64::from) == Some(id);
        query("DELETE FROM public.llm_profiles WHERE id=$1::bigint")
            .bind(id)
            .execute(&mut **self.tx)
            .await?;
        let mut reconcile_embedding = false;
        if was_current {
            self.write_current(replacement.try_get("id")?).await?;
            reconcile_embedding = replacement
                .try_get::<Option<i32>, _>("vector_llm_id")?
                .is_some();
        }
        Ok(Outcome {
            value: (),
            reconcile_embedding,
        })
    }
}

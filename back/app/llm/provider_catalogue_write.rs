//! Administrative settings for the compiled OpenRouter catalogue card.

use std::{collections::BTreeSet, sync::OnceLock};

use galaris_database::{Error, PgConnection, Row, query, query_scalar};
use serde::{Deserialize, Deserializer};
use serde_json::{Map, Value};

use crate::{
    provider_catalogue_read::public_configuration, standalone_signed_provider_admin::Rejection,
};

pub const CODE: &str = "openrouter";
pub const DETAIL_PRIVILEGES: &[&str] = &["LLM_PROVIDER_ACCESS", "LLM_PROVIDER_EDIT"];

#[derive(Deserialize)]
struct Builtin {
    code: String,
    display_name: String,
    provider_type: String,
    auth_type: String,
    default_base_url: String,
    supports_management_key: bool,
}

fn profile() -> &'static Builtin {
    static OPENROUTER: OnceLock<Builtin> = OnceLock::new();
    OPENROUTER.get_or_init(|| {
        serde_json::from_str::<Vec<Builtin>>(include_str!("provider_catalogue_builtins.json"))
            .expect("compiled provider catalogue")
            .into_iter()
            .find(|card| {
                card.code == CODE && card.auth_type == "api_key" && card.supports_management_key
            })
            .expect("compiled OpenRouter card with API and management keys")
    })
}

fn nullable<'de, D: Deserializer<'de>, T: Deserialize<'de>>(
    input: D,
) -> Result<Option<Option<T>>, D::Error> {
    Option::<T>::deserialize(input).map(Some)
}

fn present<'de, D: Deserializer<'de>, T: Deserialize<'de>>(
    input: D,
) -> Result<Option<T>, D::Error> {
    T::deserialize(input).map(Some)
}

fn active() -> bool {
    true
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Configure {
    #[serde(default, deserialize_with = "nullable")]
    api_key: Option<Option<String>>,
    #[serde(default, deserialize_with = "nullable")]
    management_api_key: Option<Option<String>>,
    #[serde(default = "active")]
    is_active: bool,
    #[serde(default, deserialize_with = "present")]
    configuration: Option<Map<String, Value>>,
    #[serde(default, deserialize_with = "nullable")]
    user_id: Option<Option<i64>>,
    #[serde(default, deserialize_with = "present")]
    subscription_acknowledged: Option<bool>,
    #[serde(default, deserialize_with = "present")]
    max_concurrent_calls: Option<i32>,
}

pub struct SealedConfigure {
    api_key: Option<Option<String>>,
    management_api_key: Option<Option<String>>,
    is_active: bool,
    configuration: Option<Value>,
    clear_owner: bool,
    subscription_acknowledged: Option<bool>,
    max_concurrent_calls: Option<i32>,
}

impl Configure {
    pub fn seal(self, mut seal: impl FnMut(&str) -> String) -> Result<SealedConfigure, Rejection> {
        if self.user_id.flatten().is_some() {
            return Err(Rejection::Invalid(
                "llm_api.errors.subscription_owner_unsupported",
            ));
        }
        if self.max_concurrent_calls.is_some_and(|count| count < 0) {
            return Err(Rejection::Invalid(
                "Concurrency must be a nonnegative integer.",
            ));
        }
        // The incumbent trims only the management key. Null and empty clear
        // their respective field. An omitted field never overwrites it.
        let api_key = self
            .api_key
            .map(|value| value.filter(|key| !key.is_empty()).map(|key| seal(&key)));
        if api_key
            .as_ref()
            .and_then(Option::as_ref)
            .is_some_and(|key| key.len() > 500)
        {
            return Err(Rejection::Invalid("The API key is too long."));
        }
        let management_api_key = self.management_api_key.map(|value| {
            value
                .as_deref()
                .map(str::trim)
                .filter(|key| !key.is_empty())
                .map(&mut seal)
        });
        let configuration = self.configuration.map(Value::Object);
        if configuration
            .as_ref()
            .is_some_and(|value| public_configuration(value.clone()) != *value)
        {
            return Err(Rejection::Invalid(
                "Use the credential fields for provider secrets.",
            ));
        }
        Ok(SealedConfigure {
            api_key,
            management_api_key,
            configuration,
            is_active: self.is_active,
            clear_owner: self.user_id.is_some(),
            subscription_acknowledged: self.subscription_acknowledged,
            max_concurrent_calls: self.max_concurrent_calls,
        })
    }
}

/// Caller holds the live provider-edit authority through commit. The provider
/// type and endpoint come from the compiled catalogue and cannot be retargeted.
pub async fn configure(
    db: &mut PgConnection,
    actor: i32,
    draft: SealedConfigure,
) -> Result<Value, Rejection> {
    let builtin = profile();
    for _ in 0..3 {
        let row = query(
            "SELECT id,user_id,configuration FROM public.llm_providers
             WHERE catalog_code=$1 AND deleted_at IS NULL FOR NO KEY UPDATE",
        )
        .bind(CODE)
        .fetch_optional(&mut *db)
        .await?;
        let configured = if let Some(row) = row {
            let id: i32 = row.try_get("id")?;
            let owner: Option<i32> = row.try_get("user_id")?;
            if owner.is_some() && !draft.clear_owner {
                return Err(Rejection::Invalid(
                    "llm_api.errors.subscription_owner_unsupported",
                ));
            }
            // The form sends its public projection. Do not lose fields
            // deliberately hidden from that projection on a routine save.
            let current: Value = row.try_get("configuration")?;
            let configuration = draft
                .configuration
                .as_ref()
                .filter(|value| public_configuration(current) != **value)
                .map(Value::to_string);
            query(
                "UPDATE public.llm_providers SET provider_type=$2,base_url=$3,transcription_base_url=NULL,
                     is_active=$4,max_concurrent_calls=coalesce($5,max_concurrent_calls),
                     api_key=CASE WHEN $6 THEN $7 ELSE api_key END,
                     management_api_key=CASE WHEN $8 THEN $9 ELSE management_api_key END,
                     user_id=CASE WHEN $10 THEN NULL ELSE user_id END,
                     configuration=coalesce($11::text::jsonb,configuration),
                     subscription_acknowledged=coalesce($12,CASE WHEN $10 AND user_id IS NOT NULL
                         THEN false ELSE subscription_acknowledged END),
                     updated_at=clock_timestamp(),updated_by=$13
                 WHERE id=$1",
            ).bind(id).bind(&builtin.provider_type).bind(&builtin.default_base_url).bind(draft.is_active)
                .bind(draft.max_concurrent_calls)
                .bind(draft.api_key.is_some()).bind(draft.api_key.as_ref().and_then(Option::as_deref))
                .bind(draft.management_api_key.is_some()).bind(draft.management_api_key.as_ref().and_then(Option::as_deref))
                .bind(draft.clear_owner).bind(configuration).bind(draft.subscription_acknowledged).bind(actor)
                .execute(&mut *db).await?;
            Some(id)
        } else {
            let name = available_name(db, &builtin.display_name).await?;
            query_scalar(
                "INSERT INTO public.llm_providers(name,catalog_code,provider_type,base_url,api_key,
                    management_api_key,configuration,is_active,max_concurrent_calls,subscription_acknowledged,created_by,updated_by)
                 VALUES($1,$2,$3,$4,$5,$6,coalesce($7::text::jsonb,'{}'::jsonb),$8,$9,$10,$11,$11)
                 ON CONFLICT DO NOTHING RETURNING id",
            ).bind(name).bind(CODE).bind(&builtin.provider_type).bind(&builtin.default_base_url)
                .bind(draft.api_key.as_ref().and_then(Option::as_deref))
                .bind(draft.management_api_key.as_ref().and_then(Option::as_deref))
                .bind(draft.configuration.as_ref().map(Value::to_string))
                .bind(draft.is_active).bind(draft.max_concurrent_calls)
                .bind(draft.subscription_acknowledged.unwrap_or(false)).bind(actor)
                .fetch_optional(&mut *db).await?
        };
        if let Some(id) = configured {
            return connection(db, id).await?.ok_or(Rejection::MissingProvider);
        }
    }
    Err(Rejection::ProviderConflict)
}

async fn available_name(db: &mut PgConnection, preferred: &str) -> Result<String, Rejection> {
    let names =
        query_scalar::<_, String>("SELECT name FROM public.llm_providers WHERE deleted_at IS NULL")
            .fetch_all(db)
            .await?
            .into_iter()
            .collect::<BTreeSet<_>>();
    for ordinal in 1..=names.len() + 1 {
        let candidate = if ordinal == 1 {
            preferred.to_owned()
        } else {
            format!("{preferred} ({ordinal})")
        };
        if !names.contains(&candidate) {
            return Ok(candidate);
        }
    }
    Err(Rejection::ProviderConflict)
}

/// Only the owning builtin row is available from this detail port. Retired
/// signed profiles and other provider families stay on their existing paths.
pub async fn detail(db: &mut PgConnection, id: i32) -> Result<Option<Value>, Error> {
    let mut result = connection(db, id).await?;
    if let Some(connection) = &mut result {
        connection["api_key"] = Value::Null;
    }
    Ok(result)
}

async fn connection(db: &mut PgConnection, id: i32) -> Result<Option<Value>, Error> {
    let mut value: Option<Value> = query_scalar(
        r#"SELECT jsonb_build_object('id',id,'name',name,'catalog_code',catalog_code,'provider_type',provider_type,
           'base_url',base_url,'transcription_base_url',transcription_base_url,
           'api_key_configured',coalesce(api_key <> '',false),
           'management_api_key_configured',coalesce(management_api_key <> '',false),
           'oauth_connected',coalesce(oauth_credentials <> '',false),'user_id',user_id,
           'subscription_acknowledged',subscription_acknowledged,'configuration',configuration,
           'is_custom',false,'is_active',is_active,'max_concurrent_calls',coalesce(max_concurrent_calls,10),
           'created_at',replace(to_char(created_at AT TIME ZONE 'UTC','YYYY-MM-DD"T"HH24:MI:SS.US"Z"'),'.000000Z','Z'),
           'updated_at',replace(to_char(updated_at AT TIME ZONE 'UTC','YYYY-MM-DD"T"HH24:MI:SS.US"Z"'),'.000000Z','Z'))
         FROM public.llm_providers WHERE id=$1 AND catalog_code=$2 AND deleted_at IS NULL"#,
    ).bind(id).bind(CODE).fetch_optional(db).await?;
    if let Some(result) = &mut value {
        for field in ["configuration", "base_url", "transcription_base_url"] {
            result[field] = public_configuration(result[field].take());
        }
        if result["base_url"].is_null() {
            result["base_url"] = Value::String(String::new());
        }
    }
    Ok(value)
}

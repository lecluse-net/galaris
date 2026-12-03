//! Write configurations and models for a verified signed Chat declaration only.

use std::collections::BTreeSet;

use galaris_database::{Error, PgConnection, Row, query, query_scalar};
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{Map, Value, json};

use crate::{provider_catalogue_read::public_configuration, provider_profile::SignedChatProfile};

#[derive(Debug)]
pub enum Rejection {
    Invalid(&'static str),
    MissingProvider,
    Reconfigure,
    CodeInUse,
    ModelInUse,
    ProviderConflict,
    Database(Error),
}

impl From<Error> for Rejection {
    fn from(error: Error) -> Self {
        Self::Database(error)
    }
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
    clear_management_key: bool,
    clear_owner: bool,
    is_active: bool,
    configuration: Option<Value>,
    subscription_acknowledged: Option<bool>,
    max_concurrent_calls: Option<i32>,
}

impl Configure {
    /// Keep plaintext exclusively at the encrypted-credential boundary.
    /// An omitted key or the form's stored-key placeholder means no edit.
    pub fn seal(self, seal: impl FnOnce(String) -> String) -> Result<SealedConfigure, Rejection> {
        if self.max_concurrent_calls.is_some_and(|count| count < 0) {
            return Err(Rejection::Invalid(
                "Concurrency must be a nonnegative integer.",
            ));
        }
        if self.user_id.flatten().is_some() {
            return Err(Rejection::Invalid(
                "llm_api.errors.subscription_owner_unsupported",
            ));
        }
        if self
            .management_api_key
            .as_ref()
            .and_then(Option::as_deref)
            .is_some_and(|key| !key.trim().is_empty())
        {
            return Err(Rejection::Invalid(
                "llm_api.errors.management_key_unsupported",
            ));
        }
        let api_key = match self.api_key {
            None => None,
            Some(None) => Some(None),
            Some(Some(key)) if key == "**********" => None,
            Some(Some(key)) if key.is_empty() => Some(None),
            Some(Some(key)) => {
                let ciphertext = seal(key);
                if ciphertext.len() > 500 {
                    return Err(Rejection::Invalid("The API key is too long."));
                }
                Some(Some(ciphertext))
            }
        };
        Ok(SealedConfigure {
            api_key,
            clear_management_key: self.management_api_key.is_some(),
            clear_owner: self.user_id.is_some(),
            is_active: self.is_active,
            configuration: self.configuration.map(Value::Object),
            subscription_acknowledged: self.subscription_acknowledged,
            max_concurrent_calls: self.max_concurrent_calls,
        })
    }
}

/// Caller holds the installation fence and has reverified this exact signed
/// code. No provider transport or remote catalogue access is used here.
pub async fn configure(
    db: &mut PgConnection,
    profile: &SignedChatProfile,
    actor: i32,
    draft: SealedConfigure,
) -> Result<Value, Rejection> {
    for _ in 0..3 {
        let row = query(
            "SELECT id,user_id,configuration FROM public.llm_providers
             WHERE catalog_code=$1 AND deleted_at IS NULL FOR NO KEY UPDATE",
        )
        .bind(profile.code())
        .fetch_optional(&mut *db)
        .await?;
        if let Some(row) = row {
            let id: i32 = row.try_get("id")?;
            let owner: Option<i32> = row.try_get("user_id")?;
            if owner.is_some() && !draft.clear_owner {
                return Err(Rejection::Invalid(
                    "llm_api.errors.subscription_owner_unsupported",
                ));
            }
            // A form echo of the public, redacted projection is not an
            // instruction to erase historically hidden configuration.
            let current: Value = row.try_get("configuration")?;
            let configured = draft
                .configuration
                .as_ref()
                .filter(|value| public_configuration(current.clone()) != **value)
                .map(Value::to_string);
            query(
                "UPDATE public.llm_providers SET provider_type='openai_compatible',base_url=$2,
                     transcription_base_url=NULL,
                     is_active=$3,max_concurrent_calls=coalesce($4,max_concurrent_calls),
                     api_key=CASE WHEN $5 THEN $6 ELSE api_key END,
                     management_api_key=CASE WHEN $7 THEN NULL ELSE management_api_key END,
                     user_id=CASE WHEN $8 THEN NULL ELSE user_id END,
                     configuration=coalesce($9::text::jsonb,configuration),
                     subscription_acknowledged=coalesce($10,CASE WHEN $8 AND user_id IS NOT NULL
                         THEN false ELSE subscription_acknowledged END),
                     updated_at=clock_timestamp(),updated_by=$11
                 WHERE id=$1",
            )
            .bind(id)
            .bind(profile.base_url())
            .bind(draft.is_active)
            .bind(draft.max_concurrent_calls)
            .bind(draft.api_key.is_some())
            .bind(draft.api_key.as_ref().and_then(Option::as_deref))
            .bind(draft.clear_management_key)
            .bind(draft.clear_owner)
            .bind(configured)
            .bind(draft.subscription_acknowledged)
            .bind(actor)
            .execute(&mut *db)
            .await?;
            return connection(db, id).await;
        }
        let name = available_name(db, profile.display_name()).await?;
        let created: Option<i32> = query_scalar(
            "INSERT INTO public.llm_providers(name,catalog_code,provider_type,base_url,api_key,
                configuration,is_active,max_concurrent_calls,subscription_acknowledged,created_by,updated_by)
             VALUES($1,$2,'openai_compatible',$3,$4,coalesce($5::text::jsonb,'{}'::jsonb),$6,$7,$8,$9,$9)
             ON CONFLICT DO NOTHING RETURNING id",
        )
        .bind(name).bind(profile.code()).bind(profile.base_url())
        .bind(draft.api_key.as_ref().and_then(Option::as_deref))
        .bind(draft.configuration.as_ref().map(Value::to_string)).bind(draft.is_active)
        .bind(draft.max_concurrent_calls).bind(draft.subscription_acknowledged.unwrap_or(false))
        .bind(actor).fetch_optional(&mut *db).await?;
        if let Some(id) = created {
            return connection(db, id).await;
        }
    }
    Err(Rejection::ProviderConflict)
}

async fn available_name(db: &mut PgConnection, preferred: &str) -> Result<String, Error> {
    let names =
        query_scalar::<_, String>("SELECT name FROM public.llm_providers WHERE deleted_at IS NULL")
            .fetch_all(db)
            .await?
            .into_iter()
            .collect::<BTreeSet<_>>();
    for index in 1..=names.len() + 1 {
        let suffix = if index == 1 {
            String::new()
        } else {
            format!(" ({index})")
        };
        let candidate = preferred
            .chars()
            .take(100 - suffix.len())
            .collect::<String>()
            + &suffix;
        if !names.contains(&candidate) {
            return Ok(candidate);
        }
    }
    Err(Error::Protocol(
        "Available provider name could not be allocated".into(),
    ))
}

async fn connection(db: &mut PgConnection, id: i32) -> Result<Value, Rejection> {
    let mut value: Value = query_scalar(
        "SELECT jsonb_build_object('id',id,'name',name,'catalog_code',catalog_code,'provider_type',provider_type,
           'base_url',base_url,'transcription_base_url',transcription_base_url,
           'api_key_configured',coalesce(api_key <> '',false),
           'management_api_key_configured',coalesce(management_api_key <> '',false),
           'oauth_connected',coalesce(oauth_credentials <> '',false),'user_id',user_id,
           'subscription_acknowledged',subscription_acknowledged,'configuration',configuration,
           'is_custom',false,'is_active',is_active,'max_concurrent_calls',coalesce(max_concurrent_calls,10),
           'created_at',replace(to_char(created_at AT TIME ZONE 'UTC','YYYY-MM-DD\"T\"HH24:MI:SS.US\"Z\"'),'.000000Z','Z'),
           'updated_at',replace(to_char(updated_at AT TIME ZONE 'UTC','YYYY-MM-DD\"T\"HH24:MI:SS.US\"Z\"'),'.000000Z','Z'))
         FROM public.llm_providers WHERE id=$1",
    ).bind(id).fetch_one(db).await?;
    value["configuration"] = public_configuration(value["configuration"].take());
    Ok(value)
}

fn model() -> String {
    "model".into()
}
fn chat() -> String {
    "chat".into()
}

#[derive(Deserialize, Serialize)]
pub struct ModelDraft {
    pub llm_provider_id: i32,
    pub code: String,
    llm_name: String,
    label: String,
    #[serde(default = "model")]
    resource_type: String,
    #[serde(default = "chat")]
    primary_capability: String,
    #[serde(default)]
    service_capabilities: Vec<String>,
    #[serde(default)]
    pricing: Map<String, Value>,
    context_length: Option<i32>,
    cost_per_input_token: Option<f64>,
    cost_per_cached_input_token: Option<f64>,
    cost_per_output_token: Option<f64>,
    #[serde(default = "active")]
    pricing_auto_update: bool,
    #[serde(default)]
    is_subscription: bool,
    input_text: Option<bool>,
    input_image: Option<bool>,
    input_file: Option<bool>,
    input_video: Option<bool>,
    input_audio: Option<bool>,
    output_text: Option<bool>,
    output_image: Option<bool>,
    output_file: Option<bool>,
    output_video: Option<bool>,
    output_audio: Option<bool>,
}

impl ModelDraft {
    pub fn validate(&self) -> Result<(), Rejection> {
        if self.resource_type != "model"
            || self.primary_capability != "chat"
            || self.service_capabilities.iter().any(|name| name != "chat")
        {
            return Err(Rejection::Invalid(
                "This signed provider declares Chat models only.",
            ));
        }
        let code = self.code.as_bytes();
        if !code.first().is_some_and(u8::is_ascii_alphanumeric)
            || code.len() > 100
            || !code
                .iter()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'.' | b'-'))
        {
            return Err(Rejection::Invalid("Invalid configured model code."));
        }
        if self.context_length.is_some_and(|length| length <= 0)
            || self.label.chars().count() > 200
            || self.llm_name.chars().count() > 200
            || self.label.contains('\0')
            || self.llm_name.contains('\0')
            || [
                self.cost_per_input_token,
                self.cost_per_cached_input_token,
                self.cost_per_output_token,
            ]
            .into_iter()
            .flatten()
            .any(|price| !price.is_finite())
        {
            return Err(Rejection::Invalid("Invalid configured model fields."));
        }
        Ok(())
    }
}

/// Find the exact catalogue code without inferring a profile from the URL.
/// The caller still resolves the signed release under its registry lock, then
/// create_model uses the locked provider row to repeat this comparison.
pub async fn provider_code(db: &mut PgConnection, id: i32) -> Result<String, Rejection> {
    query_scalar::<_, Option<String>>(
        "SELECT catalog_code FROM public.llm_providers WHERE id=$1 AND deleted_at IS NULL",
    )
    .bind(id)
    .fetch_optional(db)
    .await?
    .flatten()
    .ok_or(Rejection::MissingProvider)
}

/// This profile has neither its own metadata adapter nor a models.dev
/// identity. Match the incumbent's local defaults and explicit overrides;
/// a model creation must not contact the signed provider.
pub async fn create_model(
    db: &mut PgConnection,
    profile: &SignedChatProfile,
    actor: i32,
    mut draft: ModelDraft,
) -> Result<Value, Rejection> {
    draft.validate()?;
    let selected = query(
        "SELECT base_url,provider_type FROM public.llm_providers
         WHERE id=$1 AND catalog_code=$2 AND deleted_at IS NULL FOR SHARE",
    )
    .bind(draft.llm_provider_id)
    .bind(profile.code())
    .fetch_optional(&mut *db)
    .await?
    .ok_or(Rejection::MissingProvider)?;
    let url: &str = selected.try_get("base_url")?;
    if selected.try_get::<&str, _>("provider_type")? != "openai_compatible"
        || profile.chat_endpoint(url).is_none()
    {
        return Err(Rejection::Reconfigure);
    }
    draft.service_capabilities = vec!["chat".into()];
    for (field, price) in [
        ("input", draft.cost_per_input_token),
        ("cached_input", draft.cost_per_cached_input_token),
        ("output", draft.cost_per_output_token),
    ] {
        if let Some(price) = price {
            draft.pricing.insert(field.into(), json!(price));
        }
    }
    let draft_json = serde_json::to_string(&draft)
        .map_err(|_| Rejection::Invalid("Invalid configured model fields."))?;
    let id: Option<i32> = query_scalar(
        "INSERT INTO public.llms(llm_provider_id,code,llm_name,label,resource_type,primary_capability,
             service_capabilities,pricing,context_length,cost_per_input_token,cost_per_cached_input_token,
             cost_per_output_token,pricing_auto_update,is_subscription,input_text,input_image,input_file,
             input_video,input_audio,output_text,output_image,output_file,output_video,output_audio,created_by,updated_by)
         SELECT d.llm_provider_id,d.code,d.llm_name,d.label,d.resource_type,d.primary_capability,
             d.service_capabilities,d.pricing,d.context_length,d.cost_per_input_token,d.cost_per_cached_input_token,
             d.cost_per_output_token,d.pricing_auto_update,d.is_subscription,coalesce(d.input_text,true),
             coalesce(d.input_image,false),coalesce(d.input_file,false),coalesce(d.input_video,false),
             coalesce(d.input_audio,false),coalesce(d.output_text,true),coalesce(d.output_image,false),
             coalesce(d.output_file,false),coalesce(d.output_video,false),coalesce(d.output_audio,false),$2,$2
         FROM jsonb_populate_record(NULL::public.llms,$1::text::jsonb) d
         ON CONFLICT DO NOTHING RETURNING id",
    ).bind(draft_json).bind(actor).fetch_optional(&mut *db).await?;
    let Some(id) = id else {
        let code_used: bool = query_scalar(
            "SELECT EXISTS(SELECT FROM public.llms WHERE code=$1 AND deleted_at IS NULL)",
        )
        .bind(&draft.code)
        .fetch_one(&mut *db)
        .await?;
        return Err(if code_used {
            Rejection::CodeInUse
        } else {
            Rejection::ModelInUse
        });
    };
    Ok(query_scalar(
        "SELECT to_jsonb(l) - ARRAY['created_by','updated_by','deleted_at','deleted_by']
           || jsonb_build_object('created_at',replace(to_char(created_at AT TIME ZONE 'UTC',
              'YYYY-MM-DD\"T\"HH24:MI:SS.US\"Z\"'),'.000000Z','Z'))
         FROM public.llms l WHERE id=$1",
    )
    .bind(id)
    .fetch_one(db)
    .await?)
}

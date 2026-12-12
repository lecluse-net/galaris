//! Project only fields needed to choose a manager, model, voice or harness.
//! Neither endpoint credentials nor provider parameters enter agent context.
use super::*;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Selection {
    category: String,
    #[serde(default)]
    skip: i64,
    #[serde(default = "default_limit")]
    limit: i64,
}

impl Permit {
    pub(super) async fn options(
        &self,
        tx: &mut Tx<'_>,
        args: Map<String, Value>,
    ) -> Result<Value, InferenceError> {
        let Selection {
            category,
            skip,
            limit,
        } = serde_json::from_value(Value::Object(args)).map_err(|_| INVALID)?;
        if skip < 0 || !(1..=500).contains(&limit) {
            return Err(INVALID);
        }
        let global = self.global_manager && self.global_delegation;
        if category == "managers" {
            let items:Vec<Value>=sqlx::query_scalar(
                "SELECT jsonb_build_object('id',id,'agent_id',null,'label',coalesce(nullif(display_name,''),email))
                 FROM public.users WHERE is_active AND ($1 OR id=$2)
                 ORDER BY id OFFSET $3 LIMIT $4 FOR SHARE")
                .bind(global).bind(self.manager).bind(skip).bind(limit).fetch_all(&mut **tx).await.map_err(|_|InferenceError::Storage)?;
            let mut page = json!({"agent_id":null,"items":items,"skip":skip,"limit":limit});
            // Only the single-manager variant carries a total in the API.
            if !global {
                page["total"] = json!(1);
            }
            return Ok(page);
        }
        let (source,order)=match category.as_str(){
            "profiles"=>("SELECT id,jsonb_build_object('id',id,'label',label,'agent_id',null) AS item FROM public.llm_profiles","id"),
            "harnesses"=>("SELECT id,name,jsonb_build_object('id',id,'agent_id',null,'name',name,'provider_code',provider_code,
                'driver_code',driver_code,'enabled',enabled) AS item FROM public.harnesses
                WHERE provider_code='openai_messages' AND enabled AND deleted_at IS NULL","lower(name),name,id"),
            "voices"=>("SELECT m.id,m.label,jsonb_build_object('value','tts:'||m.id::text,'label',m.label,'agent_id',null) AS item
                FROM public.llms m JOIN public.llm_providers p ON p.id=m.llm_provider_id
                WHERE m.deleted_at IS NULL AND p.deleted_at IS NULL AND p.is_active AND m.service_capabilities ? 'speech'","label,id"),
            _=>return Err(INVALID),
        };
        let sql=format!("WITH choices AS ({source}), page AS (SELECT * FROM choices ORDER BY {order} OFFSET $1 LIMIT $2)
            SELECT coalesce(jsonb_agg(item ORDER BY {order}),'[]'::jsonb),(SELECT count(*) FROM choices) FROM page");
        let (items, total): (Value, i64) = sqlx::query_as(&sql)
            .bind(skip)
            .bind(limit)
            .fetch_one(&mut **tx)
            .await
            .map_err(|_| InferenceError::Storage)?;
        Ok(json!({"agent_id":null,"items":items,"total":total,"skip":skip,"limit":limit}))
    }
}

impl Permit {
    /// Append live provider voices after stored TTS models and paginate the
    /// combined catalogue, even if a page crosses the boundary.
    pub(crate) fn append_voices(
        &self,
        page: &mut Value,
        voices: Vec<(i32, String, String)>,
    ) -> Result<(), InferenceError> {
        if self.query != AgentReference::Options {
            return Err(InferenceError::Forbidden);
        }
        let total = page["total"].as_u64().ok_or(INVALID)?;
        let offset = page["skip"].as_u64().ok_or(INVALID)?.saturating_sub(total);
        let limit = page["limit"].as_u64().ok_or(INVALID)?;
        page["total"] = json!(total + voices.len() as u64);
        let items = page["items"].as_array_mut().ok_or(INVALID)?;
        let remaining = (limit as usize).saturating_sub(items.len());
        for (model, code, label) in voices.into_iter().skip(offset as usize).take(remaining) {
            let choice = crate::app::agent::creation::preferences::realtime_selection(model, &code);
            items.push(json!({"agent_id":null,"label":label,"value":choice}));
        }
        Ok(())
    }
}

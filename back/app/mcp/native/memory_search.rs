//! Semantic recall for Work and direct conversations. The query vector stays in the encrypted tool
//! receipt. Reuse verifies the request binding and live source permissions.
use super::*;
use crate::app::{document::mcp_reads, inference::embedding_router, memory};

const DENIED: InferenceError = InferenceError::Forbidden;
const STORAGE: InferenceError = InferenceError::Storage;

pub(crate) fn requested(call: &EffectCall) -> bool {
    call.tool_name == "file_search"
        && call.policy == EffectPolicy::Read
        && call.arguments.get("uri").and_then(Value::as_str) == Some("memory://")
        && call.arguments.get("mode").and_then(Value::as_str) == Some("semantic")
}

async fn permit(
    tx: &mut Tx<'_>,
    context: &Context,
    binding: &Binding,
    call: &EffectCall,
) -> Result<mcp_reads::Permit, InferenceError> {
    if !requested(call) || binding.ask {
        return Err(DENIED);
    }
    let (_, Permit::DocumentRead(permit)) = Box::pin(admit(tx, context, binding, call)).await?
    else {
        return Err(DENIED);
    };
    Ok(permit)
}

pub(crate) struct Queries {
    model: String,
    positions: std::collections::HashMap<Uuid, usize>,
    count: usize,
}

impl Queries {
    pub(crate) fn evidence(&self, call: &EffectCall, rows: &[Vec<f64>]) -> Option<Evidence> {
        if rows.len() != self.count {
            return None;
        }
        let index = *self.positions.get(&call.operation_id)?;
        Evidence::new(&self.model, call, rows.get(index)?)
    }
}

pub(crate) async fn prepare(
    tx: &mut Tx<'_>,
    context: &Context,
    calls: &std::collections::VecDeque<(EffectCall, Binding)>,
    key: &Encryption,
) -> Result<Option<(Queries, embedding_router::Accepted)>, InferenceError> {
    let agent = match context {
        Context::Work { claim, .. } => claim.agent_id,
        Context::Conversation { claim, .. } => claim.agent_id,
        Context::Deep { claim, .. } => claim.agent_id,
    };
    let mut account = None;
    let mut positions = std::collections::HashMap::new();
    let mut indexes = std::collections::HashMap::new();
    let mut queries = Vec::new();
    for (call, binding) in calls {
        if !requested(call) {
            Box::pin(verify(tx, context, binding, call)).await?;
            continue;
        }
        let permit = permit(tx, context, binding, call).await?;
        let user = permit.search_user();
        if account.is_none() {
            let Some(profile) = embedding_router::search_profile(tx, user)
                .await
                .map_err(|_| STORAGE)?
            else {
                return Ok(None);
            };
            account = Some((user, profile));
        }
        let (owner, model) = account.as_ref().ok_or(DENIED)?;
        if *owner != user || binding.agent != agent {
            return Err(DENIED);
        }
        // Authorize each operation before deduplication. Pagination and
        // result limits belong to the call, not the normalized query.
        match Box::pin(permit.admit_memory_search(tx, &Value::Object(call.arguments.clone()))).await {
            Ok(_) => (),
            Err(InferenceError::InvalidRequest(_)) => continue,
            Err(error) => return Err(error),
        }
        let query = call
            .arguments
            .get("query")
            .and_then(Value::as_str)
            .ok_or(DENIED)?;
        let mut probe = tx.begin().await.map_err(|_| STORAGE)?;
        let indexed =
            memory::indexed_query(&mut probe, binding.agent, user, permit.memory_origin, query)
                .await;
        probe.rollback().await.map_err(|_| STORAGE)?;
        let Some((_, query)) = indexed.filter(|(key, _)| key == model) else {
            continue;
        };
        let index = *indexes.entry(query.clone()).or_insert_with(|| {
            let index = queries.len();
            queries.push(query);
            index
        });
        positions.insert(call.operation_id, index);
    }
    let Some((user, model)) = account else {
        return Ok(None);
    };
    let count = queries.len();
    if count == 0 {
        return Ok(None);
    }
    let admission =
        embedding_router::Accepted::for_file_search(tx, Some(key), user, agent, queries)
            .await
            .map_err(|_| STORAGE)?;
    Ok(admission.map(|admission| {
        (
            Queries {
                model,
                positions,
                count,
            },
            admission,
        )
    }))
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Evidence {
    model: String,
    operation: Uuid,
    query_hash: [u8; 32],
    // Preserve the exact pgvector input through JSON round trips.
    bits: Vec<u32>,
}

impl Evidence {
    fn new(model: &str, call: &EffectCall, row: &[f64]) -> Option<Self> {
        if row.is_empty()
            || row.len() > 16_000
            || !row.iter().any(|&v| v as f32 != 0.)
            || row.iter().any(|&v| !(v as f32).is_finite())
        {
            return None;
        }
        Some(Self {
            model: model.to_owned(),
            operation: call.operation_id,
            query_hash: Sha256::digest(serde_json::to_vec(&call.arguments).ok()?).into(),
            bits: row.iter().map(|&v| (v as f32).to_bits()).collect(),
        })
    }

    pub(super) fn validate(&self, call: &EffectCall) -> Result<(), InferenceError> {
        if self.operation != call.operation_id
            || self.bits.is_empty()
            || self.bits.len() > 16_000
            || self.query_hash
                != <[u8; 32]>::from(Sha256::digest(
                    serde_json::to_vec(&call.arguments).map_err(|_| STORAGE)?,
                ))
        {
            return Err(DENIED);
        }
        Ok(())
    }

    pub(crate) async fn read(
        &self,
        tx: &mut Tx<'_>,
        context: &Context,
        binding: &Binding,
        call: &EffectCall,
    ) -> Result<Value, InferenceError> {
        self.validate(call)?;
        let permit = permit(tx, context, binding, call).await?;
        let current = embedding_router::search_profile(tx, permit.search_user())
            .await
            .map_err(|_| STORAGE)?;
        if current.as_ref() != Some(&self.model) {
            return Err(DENIED);
        }
        let vector = self
            .bits
            .iter()
            .map(|&v| f64::from(f32::from_bits(v)))
            .collect();
        let data = permit
            .finish_memory_search(
                tx,
                &Value::Object(call.arguments.clone()),
                self.model.clone(),
                vec![vector],
            )
            .await?;
        Ok(Value::String(data))
    }
}

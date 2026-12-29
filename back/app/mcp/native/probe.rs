//! Remote plans shared by Work transports. Execute only after committing admission.
use super::{self as native, *};
use crate::app::{console, services::native_capabilities::search};
use serde_json::json;
use sqlx::PgPool;
use tokio_util::sync::CancellationToken;

pub(crate) fn overwrite(call: &EffectCall, binding: &Binding) -> bool {
    binding.ask && call.tool_name == "file_copy"
        && call.arguments.get("overwrite") == Some(&Value::Bool(true))
        && crate::app::file_share::tools::connected_change(&Value::Object(call.arguments.clone()))
}

pub(crate) fn required(call: &EffectCall, binding: &Binding) -> bool {
    (matches!(call.tool_name.as_str(), "file_read" | "file_info")
        && crate::app::file_share::archive_read::handles(&call.arguments))
        || overwrite(call, binding)
        || call.tool_name == "console_status"
        || native::console::direct(binding)
        || native::search::direct(binding)
        || native::browser::direct(binding)
        || native::browser::needs_observation(binding)
}

pub(crate) async fn mounted_file(
    tx: &mut Tx<'_>, context: &Context, call: &EffectCall, binding: &Binding,
) -> Result<bool, InferenceError> {
    if !matches!(context, Context::Work { .. }) || !native::file_read_candidate(binding,call) {
        return Ok(false);
    }
    crate::app::file_share::tools::mounted(tx,binding.agent,&call.arguments).await
}

pub(crate) enum Probe {
    Copy(Box<crate::app::file_share::tools::Change>),
    File(Box<crate::app::file_share::tools::Plan>),
    Attachment(Box<crate::app::file_share::archive_read::Plan>),
    Console(Box<console::Probe>),
    Command(Box<console::CommandPlan>),
    Search(search::Plan),
    Observation(Box<crate::app::browser::session::Plan>),
    Browser(Box<crate::app::browser::session::Plan>),
}

impl Probe {
    pub(crate) async fn admit(
        tx: &mut Tx<'_>,
        context: &Context,
        binding: &Binding,
        call: &EffectCall,
        key: &Encryption,
    ) -> Result<Self, InferenceError> {
        if overwrite(call, binding) {
            let proposal = Box::pin(native::approval::proposal(tx, context, binding, call)).await?;
            let plan = Box::pin(proposal.copy_plan(tx, key)).await?;
            return Ok(Self::Copy(Box::new(plan)));
        }
        if let Some(plan) = Box::pin(native::file_read_plan(tx, context, binding, call, key)).await? {
            return Ok(Self::File(Box::new(plan)));
        }
        if matches!(call.tool_name.as_str(), "file_read" | "file_info") {
            let plan = Box::pin(native::attachment_plan(tx, context, binding, call)).await?;
            return Ok(Self::Attachment(Box::new(plan)));
        }
        if native::browser::needs_observation(binding) {
            return Box::pin(native::browser::observation_plan(
                tx, context, binding, call,
            ))
            .await
            .map(Self::Observation);
        }
        if native::browser::direct(binding) {
            return Box::pin(native::browser::prepare(tx, context, binding, call))
                .await
                .map(Self::Browser);
        }
        if native::search::direct(binding) {
            return Box::pin(native::search::prepare(tx, context, binding, call))
                .await
                .map(Self::Search);
        }
        if native::console::direct(binding) {
            let command =
                Box::pin(native::console::prepare(tx, context, binding, call, key)).await?;
            return Ok(Self::Command(Box::new(command)));
        }
        let probe = Box::pin(native::console_probe(tx, context, binding, call, key)).await?;
        Ok(Self::Console(Box::new(probe)))
    }

    pub(crate) fn signature(&self) -> Value {
        match self {
            Self::Copy(plan) => plan.proof(),
            Self::Attachment(plan) => json!(plan.signature()),
            Self::File(plan) => json!(plan.signature),
            Self::Console(probe) => json!(probe.binding),
            // Re-admission verifies the full account digest in Binding.
            Self::Command(_) => Value::Null,
            // Locale, language and timeout affect rendering, not access to a
            // result obtained under this grant. Only pin the actual service.
            Self::Search(plan) => plan.snapshot()["endpoint"].clone(),
            Self::Observation(plan) | Self::Browser(plan) => plan.signature(),
        }
    }

    pub(crate) async fn inspect(
        self,
        pool: &PgPool,
        key: &Encryption,
        shutdown: &CancellationToken,
    ) -> Result<Outcome, InferenceError> {
        let value = match self {
            Self::Copy(plan) => plan.observe_copy().await,
            Self::File(plan) => return match Box::pin(plan.execute()).await {
                Ok(value) => Ok(Outcome::Completed(Value::String(value.to_string()))),
                Err(InferenceError::Forbidden | InferenceError::InvalidRequest(_)) =>
                    Ok(Outcome::Rejected(Value::String(READ_UNAVAILABLE.into()))),
                Err(error) => Err(error),
            },
            Self::Attachment(plan) => {
                let state = crate::core::http::AppState {
                    pool: pool.clone(),
                    encryption: Some(std::sync::Arc::new(key.clone())),
                    secure_cookies: false,
                    shutdown: shutdown.clone(),
                };
                let result = Box::pin(plan.execute(&state)).await?;
                Ok(Value::String(result.to_string()))
            }
            Self::Console(probe) => Ok(probe.inspect().await),
            Self::Command(plan) => plan.execute(shutdown).await,
            Self::Search(plan) => return Ok(match plan.outcome().await {
                Ok(value) => Outcome::Completed(value),
                Err(message) => Outcome::Rejected(message),
            }),
            Self::Observation(plan) => match plan.observe().await? {
                Some(snapshot) => Ok(snapshot),
                None => return Ok(Outcome::Rejected(plan.missing_session())),
            },
            Self::Browser(plan) => plan.execute(pool).await,
        }?;
        Ok(Outcome::Completed(value))
    }
}

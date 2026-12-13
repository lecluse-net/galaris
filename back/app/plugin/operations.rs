//! Selection of local development samples.

use serde_json::Value;
use sqlx::PgConnection;

use super::{
    provider::ProviderPolicy,
    registry::{Action, Error},
};

pub(super) async fn sample(
    db: &mut PgConnection,
    policy: &ProviderPolicy,
    code: &str,
    version: &str,
    action: Action,
) -> Result<Value, Error> {
    let mut entry = super::samples::get(policy, code)
        .await
        .filter(|item| item["manifest"]["version"] == version)
        .ok_or(Error::NotFound)?;
    if sqlx::query_scalar::<_, bool>(
        "SELECT EXISTS(SELECT FROM public.plugin_releases WHERE code=$1)",
    )
    .bind(code)
    .fetch_one(&mut *db)
    .await?
    {
        return Err(Error::Conflict("preview_changed"));
    }
    let activate = match action {
        Action::Activate => true,
        Action::Deactivate => false,
        Action::Remove => return Err(Error::Conflict("development_sample")),
    };
    let active = sqlx::query_scalar::<_, bool>(
        "SELECT active FROM public.plugin_development_samples WHERE code=$1",
    )
    .bind(code)
    .fetch_optional(&mut *db)
    .await?
    .unwrap_or(true);
    if active != activate {
        if activate {
            let presets: Vec<Value> = entry["manifest"]["contributions"]
                .as_array()
                .ok_or(Error::Conflict("invalid_bundle"))?
                .iter()
                .filter(|item| item["family"] == "service_preset")
                .cloned()
                .collect();
            super::presets::check_conflicts(db, policy, code, &presets).await?;
        }
        sqlx::query(
            "INSERT INTO public.plugin_development_samples(code,active) VALUES ($1,$2)
             ON CONFLICT(code) DO UPDATE SET active=EXCLUDED.active",
        )
        .bind(code)
        .bind(activate)
        .execute(db)
        .await?;
    }
    entry["active"] = Value::Bool(activate);
    Ok(entry)
}

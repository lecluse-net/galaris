//! The system Agenda is software-owned. External providers keep their identities.

use serde_json::json;
use sqlx::PgConnection;

use crate::core::dbadmin::DbAdminError;

use super::mandatory::{MANAGEMENT_SCOPE, Scope};

pub(super) const CODE: &str = "calendar";
const LABEL: &str = "Agenda";
const DESCRIPTION: &str = "Keep your personal appointments and dated reminders in Galaris without an external account. Each reminder creates tracked Work. Use Goals for durable outcome-driven work and their own scheduled reviews; do not duplicate a Goal cycle as a calendar reminder.";

pub(super) async fn synchronize(db: &mut PgConnection) -> Result<(), DbAdminError> {
    // Namespace changes and first insert must be atomic, including when a legacy
    // provider already occupies the reserved code.
    sqlx::query("LOCK TABLE public.services IN SHARE ROW EXCLUSIVE MODE")
        .execute(&mut *db)
        .await?;
    sqlx::query(
        "WITH provider AS (
            SELECT id FROM public.services WHERE code='calendar' AND can_disable
         ), replacement AS (
            SELECT CASE WHEN suffix=1 THEN 'calendar-provider' ELSE 'calendar-provider-'||suffix END AS code
            FROM generate_series(1, (SELECT count(*)+1 FROM public.services
                                      WHERE code LIKE 'calendar-provider%')) AS available(suffix)
            WHERE NOT EXISTS (SELECT FROM public.services
                WHERE code=CASE WHEN suffix=1 THEN 'calendar-provider' ELSE 'calendar-provider-'||suffix END)
            ORDER BY suffix LIMIT 1
         )
         UPDATE public.services s SET code=replacement.code FROM provider, replacement WHERE s.id=provider.id",
    )
    .execute(&mut *db)
    .await?;

    let collision: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT FROM public.services WHERE code='agenda')
            AND EXISTS (SELECT FROM public.services WHERE code='calendar')",
    )
    .fetch_one(&mut *db)
    .await?;
    if collision {
        return Err(DbAdminError::Message(
            "Cannot rename the legacy Agenda Service: calendar already exists",
        ));
    }
    sqlx::query("UPDATE public.services SET code='calendar' WHERE code='agenda'")
        .execute(&mut *db)
        .await?;

    let schema = json!({"params": { (MANAGEMENT_SCOPE): Scope::Personal.definition() }});
    // Preserve existing values and grants. Only an actual insert may allocate
    // an identity, including when a legacy Service has just been renamed.
    sqlx::query(
        "MERGE INTO public.services AS service
         USING (VALUES ($1::text,$2::text,$3::text,'[\"internal.calendar\"]'::jsonb,$4::jsonb))
             AS desired(code,label,description,capabilities,connection_schema)
         ON service.code=desired.code
         WHEN MATCHED AND (
             (service.label,service.description,service.can_disable,service.capabilities)
             IS DISTINCT FROM (desired.label,desired.description,false,desired.capabilities)
             OR NOT (coalesce(service.connection_schema->'params', '{}') ? $5))
         THEN UPDATE SET label=desired.label,description=desired.description,can_disable=false,
             capabilities=desired.capabilities,connection_schema=CASE
                WHEN jsonb_typeof(service.connection_schema)='object'
                    AND (service.connection_schema->'params' IS NULL OR jsonb_typeof(service.connection_schema->'params')='object')
                THEN jsonb_set(service.connection_schema,'{params}',(desired.connection_schema->'params') || coalesce(service.connection_schema->'params', '{}'))
                ELSE service.connection_schema END
         WHEN NOT MATCHED THEN INSERT (code,label,description,can_disable,capabilities,connection_schema,global_params)
             VALUES (desired.code,desired.label,desired.description,false,desired.capabilities,desired.connection_schema,'{}')",
    )
    .bind(CODE)
    .bind(LABEL)
    .bind(DESCRIPTION)
    .bind(schema)
    .bind(MANAGEMENT_SCOPE)
    .execute(&mut *db)
    .await?;
    Ok(())
}

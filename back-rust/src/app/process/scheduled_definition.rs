//! Process-owned scheduler options. A scheduler must not add grants itself.

use serde::Serialize;
use sqlx::{FromRow, PgConnection};

#[derive(Serialize, FromRow)]
pub(crate) struct OptionView {
    pub(crate) id: i32,
    pub(crate) label: String,
    #[serde(skip)]
    pub(crate) code: Option<String>,
}

pub(crate) async fn options(
    db: &mut PgConnection,
    agent: i32,
    definition: Option<i32>,
) -> Result<Vec<OptionView>, sqlx::Error> {
    sqlx::query_as(
        "WITH memberships AS (
            SELECT at.team_id FROM public.agent_teams at
            JOIN public.agent_groups g ON g.id=at.team_id AND g.deleted_at IS NULL
            WHERE at.agent_id=$1
         )
         SELECT d.id,d.label,d.code FROM public.process_definitions d
         WHERE d.deleted_at IS NULL AND NOT d.archived AND ($2::integer IS NULL OR d.id=$2)
           AND NOT starts_with(d.engine_process_id,'agent_admin:')
           AND NOT starts_with(d.engine_process_id,'service_admin:')
           AND ((d.code IS NULL AND d.agent_id=$1) OR (
               d.code IS NOT NULL AND (
                   EXISTS(SELECT FROM public.agents a WHERE a.id=d.agent_id AND a.deleted_at IS NULL)
                   OR EXISTS(SELECT FROM public.users u WHERE u.id=d.owner_user_id AND u.is_active)
               ) AND (
                   d.agent_id=$1 OR d.global_access>=1 OR EXISTS(
                       SELECT FROM public.share_configs s WHERE s.id=d.share_id AND s.deleted_at IS NULL AND s.resource_kind='process' AND (
                           s.global_access>=1 OR EXISTS(
                               SELECT FROM public.share_grants g WHERE g.share_id=s.id AND
                                   (g.agent_id=$1 OR g.team_id IN (SELECT team_id FROM memberships))
                           ) OR (s.group_access>=1 AND (
                               EXISTS(SELECT FROM public.agent_teams a JOIN memberships m USING(team_id)
                                      WHERE a.agent_id=d.agent_id)
                               OR EXISTS(SELECT FROM public.team_users u JOIN memberships m USING(team_id)
                                         WHERE u.user_id=d.owner_user_id)
                           ))
                       )
                   )
               )
           ))
         ORDER BY d.label,d.id",
    ).bind(agent).bind(definition).fetch_all(db).await
}

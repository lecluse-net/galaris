//! Recipient directory used by resource owners for sharing, not management authorization.

use sqlx::{FromRow, PgConnection};

use crate::app::share::{Collaborator, Kind};

#[derive(FromRow)]
struct Entry {
    kind: i32,
    id: i32,
    label: String,
    group_ids: Vec<i32>,
    avatar_url: Option<String>,
    has_avatar: bool,
}

pub(crate) async fn directory(db: &mut PgConnection) -> Result<Vec<Collaborator>, sqlx::Error> {
    let rows = sqlx::query_as::<_, Entry>(
        "SELECT kind,id,label,group_ids,avatar_url,has_avatar FROM (
            SELECT 0 AS kind, a.id, COALESCE(NULLIF(trim(a.first_name || ' ' || a.last_name),''),a.code) AS label,
                ARRAY(SELECT m.team_id FROM public.agent_teams m
                    JOIN public.agent_groups g ON g.id=m.team_id AND g.deleted_at IS NULL
                    WHERE m.agent_id=a.id ORDER BY m.team_id) AS group_ids,
                NULL::text AS avatar_url, a.avatar IS NOT NULL AS has_avatar, 0 AS position
            FROM public.agents a WHERE a.deleted_at IS NULL
            UNION ALL
            SELECT 1, u.id, COALESCE(NULLIF(u.display_name,''),u.email),
                ARRAY(SELECT m.team_id FROM public.team_users m
                    JOIN public.agent_groups g ON g.id=m.team_id AND g.deleted_at IS NULL
                    WHERE m.user_id=u.id ORDER BY m.team_id),
                CASE WHEN u.avatar_key IS NOT NULL AND u.avatar_mime_type IS NOT NULL
                     THEN '/api/auth/avatars/' || u.avatar_key::text END,
                u.avatar_key IS NOT NULL AND u.avatar_mime_type IS NOT NULL, 0
            FROM public.users u WHERE u.is_active
            UNION ALL
            SELECT 2, g.id, g.name, ARRAY[]::integer[], NULL::text, false, g.\"order\"
            FROM public.agent_groups g WHERE g.deleted_at IS NULL
        ) directory ORDER BY kind,position,id",
    )
    .fetch_all(db)
    .await?;
    Ok(rows
        .into_iter()
        .map(|row| Collaborator {
            kind: match row.kind {
                0 => Kind::Agent,
                1 => Kind::User,
                _ => Kind::Team,
            },
            id: row.id,
            label: row.label,
            group_ids: row.group_ids,
            avatar_url: row.avatar_url,
            has_avatar: row.has_avatar,
            can_write: false,
        })
        .collect())
}

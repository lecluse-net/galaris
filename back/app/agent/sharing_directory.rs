//! Principal directory used when a resource owner composes a sharing panel.

use galaris_database::{Error, PgConnection, Row, query};
use serde_json::{Value, json};

/// Resource-independent projection shared with the existing catalogue caller.
/// The caller controls which directory entries may be exposed to its visitor.
pub async fn collaborators(db: &mut PgConnection) -> Result<Vec<Value>, Error> {
    let rows = query(
        "SELECT 'agent' AS kind,a.id,concat(a.first_name,' ',a.last_name) AS label,a.code AS fallback,
                ARRAY(SELECT m.team_id FROM public.agent_teams m WHERE m.agent_id=a.id ORDER BY m.team_id) AS group_ids,
                NULL::text AS avatar_url,a.avatar IS NOT NULL AS has_avatar,0 AS priority,0 AS sort_order
         FROM public.agents a WHERE a.deleted_at IS NULL
         UNION ALL
         SELECT 'user',u.id,coalesce(nullif(u.display_name,''),u.email),NULL,
                ARRAY(SELECT m.team_id FROM public.team_users m WHERE m.user_id=u.id ORDER BY m.team_id),
                CASE WHEN u.avatar_key IS NOT NULL AND u.avatar_mime_type IS NOT NULL
                     THEN '/api/auth/avatars/'||u.avatar_key END,
                u.avatar_key IS NOT NULL AND u.avatar_mime_type IS NOT NULL,1,0
         FROM public.users u WHERE u.is_active
         UNION ALL
         SELECT 'team',t.id,t.name,NULL,ARRAY[]::integer[],NULL,false,2,t.\"order\"
         FROM public.agent_groups t WHERE t.deleted_at IS NULL
         ORDER BY priority,sort_order,id",
    ).fetch_all(db).await?;
    rows.iter()
        .map(|row| {
            let label: &str = row.try_get("label")?;
            let kind: &str = row.try_get("kind")?;
            let label = if kind == "agent" {
                let name = label.trim_matches(|c: char| {
                    c.is_whitespace() || ('\u{1c}'..='\u{1f}').contains(&c)
                });
                if name.is_empty() {
                    row.try_get("fallback")?
                } else {
                    name
                }
            } else {
                label
            };
            Ok(
                json!({"kind":kind,"id":row.try_get::<i32,_>("id")?,"label":label,
            "group_ids":row.try_get::<Vec<i32>,_>("group_ids")?,
            "avatar_url":row.try_get::<Option<&str>,_>("avatar_url")?,
            "has_avatar":row.try_get::<bool,_>("has_avatar")?,"can_write":false}),
            )
        })
        .collect()
}

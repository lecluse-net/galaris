use crate::app::process::run_access::{PRINCIPALS, NATIVE_WRITE_ACL, SHARE_CONFIG};

pub(in crate::app::process) fn respond_select_principals() -> String {
    format!("{PRINCIPALS}
         SELECT d.bpmn_xml AS xml,CASE WHEN $6 THEN r.bpmn_sources END AS sources,
                jsonb_build_object(
                    'id',d.id,'code',d.code,'title',d.label,'description',d.description,
                    'archived',d.archived,'revision',d.revision,'lock_version',d.lock_version,
                    'can_write',coalesce({NATIVE_WRITE_ACL},false),
                    'can_manage',coalesce($5 OR d.owner_user_id=$2 OR d.agent_id IN
                        (SELECT id FROM principals),false),
                    'owner',CASE
                        WHEN d.agent_id IS NOT NULL THEN jsonb_build_object(
                            'kind','agent','id',d.agent_id,'has_avatar',a.avatar IS NOT NULL,
                            'label',coalesce(nullif(trim(a.first_name||' '||a.last_name),''),a.code,'#'||d.agent_id))
                        WHEN d.owner_user_id IS NOT NULL THEN jsonb_build_object(
                            'kind','user','id',d.owner_user_id,'is_current_user',d.owner_user_id=$2,
                            'label',coalesce(nullif(u.display_name,''),u.email,'#'||d.owner_user_id),
                            'avatar_url',CASE WHEN u.avatar_mime_type IS NOT NULL
                                              THEN '/api/auth/avatars/'||u.avatar_key::text END)
                    END
                ) AS metadata
         FROM public.process_definitions d
         {SHARE_CONFIG}
         LEFT JOIN public.process_definition_revisions r ON r.process_id=d.id AND r.revision=d.revision
         LEFT JOIN public.agents a ON a.id=d.agent_id AND a.deleted_at IS NULL
         LEFT JOIN public.users u ON u.id=d.owner_user_id
         WHERE d.id=$1")
}

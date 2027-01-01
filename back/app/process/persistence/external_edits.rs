pub(in crate::app::process) fn current_select_definitions(fields: impl std::fmt::Display) -> String {
    format!("SELECT {fields}
             FROM public.process_definitions d
             WHERE d.id=$1 AND d.deleted_at IS NULL
               AND d.code IS NULL FOR UPDATE")
}

pub(in crate::app::process) fn insert_insert_share_configs(fields: impl std::fmt::Display) -> String {
    format!("WITH config AS (
                INSERT INTO public.share_configs(id,resource_kind,created_by,updated_by)
                VALUES($1,'process',$2,$2) RETURNING id
             )
             INSERT INTO public.process_definitions AS d
               (share_id,share_kind,created_by,updated_by,agent_id,service_id,engine_process_id,label,description)
             SELECT id,'process',$2,$2,$3,$4,$5,$6,$7 FROM config RETURNING {fields}")
}

pub(in crate::app::process) fn update_update_definitions(fields: impl std::fmt::Display) -> String {
    format!("UPDATE public.process_definitions d SET agent_id=$2,service_id=$3,engine_process_id=$4,
             label=$5,description=$6,updated_by=$7,updated_at=now() WHERE id=$1 RETURNING {fields}")
}

pub(in crate::app::process) const REMOVE_UPDATE_DEFINITIONS: &str = "UPDATE public.process_definitions
                 SET deleted_by=$2,deleted_at=now(),updated_at=coalesce(updated_at,now()) WHERE id=$1";

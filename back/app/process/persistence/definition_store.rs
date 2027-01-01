use crate::app::process::run_access::{PRINCIPALS, SHARE_CONFIG};

pub(in crate::app::process) const BUNDLE: &str = "d.id,d.revision,d.archived,CASE WHEN d.allowed THEN d.bpmn_xml END AS bpmn_xml,
    CASE WHEN d.allowed THEN (
        SELECT nullif(r.bpmn_sources,'null'::jsonb) FROM public.process_definition_revisions r
        WHERE r.process_id=d.id AND r.revision=d.revision
    ) END AS sources";

pub(in crate::app::process) fn load(columns: impl std::fmt::Display, acl: impl std::fmt::Display) -> String {
    format!("{PRINCIPALS}
         SELECT d.allowed,{columns} FROM (
             SELECT d.*,coalesce({acl},false) AS allowed,
                    coalesce($5 OR d.owner_user_id=$2 OR d.agent_id IN
                        (SELECT id FROM principals),false) AS can_manage
             FROM public.process_definitions d {SHARE_CONFIG}
             WHERE d.code=$1 AND d.bpmn_xml IS NOT NULL AND d.deleted_at IS NULL
         ) d")
}

pub(in crate::app::process) const RESERVE: &str = "SELECT id FROM public.process_definitions
         WHERE code=$1 AND bpmn_xml IS NOT NULL AND deleted_at IS NULL FOR UPDATE";

pub(in crate::app::process) const REMOVE_REVISION_DELETE_DEFINITION_REVISIONS: &str = "DELETE FROM public.process_definition_revisions WHERE process_id=$1 AND revision=$2::bigint";

pub(in crate::app::process) const CALL_TARGET_SELECT_DEFINITIONS: &str = "SELECT true FROM public.process_definitions d
                 JOIN public.share_configs c ON c.id=d.share_id
                 WHERE d.id=$1 AND d.revision=$2 AND d.deleted_at IS NULL AND NOT d.archived
                 FOR SHARE OF d,c SKIP LOCKED";

pub(in crate::app::process) const RESTORE_SOURCE_SELECT_DEFINITION_REVISIONS: &str = "SELECT bpmn_xml,bpmn_sources FROM public.process_definition_revisions
             WHERE process_id=$1 AND revision=$2 FOR SHARE";

pub(in crate::app::process) const INSERT_INSERT_SHARE_CONFIGS: &str = "WITH config AS (
                 INSERT INTO public.share_configs(id,resource_kind)
                 VALUES(gen_random_uuid(),'process') RETURNING id
             ), created AS (
                 INSERT INTO public.process_definitions(
                     agent_id,owner_user_id,service_id,engine_process_id,code,label,description,
                     bpmn_xml,share_id,share_kind,created_by)
                 SELECT $1,$2,$3,$4,$4,$5,$6,$7,config.id,'process',$8 FROM config
                 ON CONFLICT DO NOTHING RETURNING id,agent_id,bpmn_xml
             )
             INSERT INTO public.process_definition_revisions(
                 id,process_id,revision,bpmn_xml,bpmn_sources,author_agent_id)
             SELECT gen_random_uuid(),id,1,bpmn_xml,$9,agent_id FROM created RETURNING process_id";

pub(in crate::app::process) const APPLY_SELECT_COALESCE: &str = "WITH content AS (
                SELECT d.id,d.bpmn_xml IS DISTINCT FROM $2 OR
                    coalesce(r.bpmn_sources,'null'::jsonb)<>coalesce($3::jsonb,'null'::jsonb) AS revised,
                    d.label IS DISTINCT FROM coalesce($5,d.label) OR
                    d.description IS DISTINCT FROM coalesce($6,d.description) AS renamed
                FROM public.process_definitions d LEFT JOIN public.process_definition_revisions r
                  ON r.process_id=d.id AND r.revision=d.revision
                WHERE d.id=$1 AND d.revision=$7
             ), updated AS (
                UPDATE public.process_definitions d SET bpmn_xml=$2,
                    revision=d.revision+content.revised::int,lock_version=d.lock_version+1,
                    label=coalesce($5,d.label),description=coalesce($6,d.description),
                    updated_by=$4,updated_at=clock_timestamp()
                FROM content WHERE d.id=content.id AND d.revision=$7
                RETURNING d.id,d.revision,content.revised,content.renamed
             ), cleared AS (
                DELETE FROM public.process_parallel_start_groups g USING updated u
                WHERE g.process_id=u.id AND u.revised
             ), history AS (
                INSERT INTO public.process_definition_revisions(
                    id,process_id,revision,bpmn_xml,bpmn_sources,author_agent_id)
                SELECT gen_random_uuid(),id,revision,$2,$3,$8 FROM updated WHERE revised
             )
             SELECT revised,renamed FROM updated";

pub(in crate::app::process) const SET_ARCHIVED_DELETE_PARALLEL_START_GROUPS: &str = "WITH cleared AS (
             DELETE FROM public.process_parallel_start_groups WHERE process_id=$1 AND $2
         )
         UPDATE public.process_definitions SET archived=$2,updated_at=clock_timestamp(),updated_by=$3
         WHERE id=$1 AND archived<>$2";

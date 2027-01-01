pub(in crate::app::process) const APPLY_SELECT_DEFINITIONS: &str = "SELECT d.id,d.agent_id,d.owner_user_id,d.share_id,d.lock_version
             FROM public.process_definitions d JOIN public.share_configs c ON c.id=d.share_id
             WHERE d.code=$1 AND d.bpmn_xml IS NOT NULL AND d.deleted_at IS NULL
               AND c.resource_kind='process' AND c.deleted_at IS NULL FOR UPDATE OF d,c";

pub(in crate::app::process) const APPLY_UPDATE_DEFINITIONS: &str = "UPDATE public.process_definitions SET agent_id=$2,owner_user_id=$3,
                 lock_version=lock_version+1,updated_at=now(),updated_by=$4 WHERE id=$1";

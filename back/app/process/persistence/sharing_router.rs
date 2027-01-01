pub(in crate::app::process) const REPLACE_UPDATE_DEFINITIONS: &str = "UPDATE public.process_definitions SET lock_version=lock_version+1, updated_at=now(),updated_by=$2
             WHERE id=$1 RETURNING lock_version";

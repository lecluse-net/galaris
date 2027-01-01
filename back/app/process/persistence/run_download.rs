pub(in crate::app::process) const AUTHORIZED_SELECT_JSONB_ARRAY_ELEMENTS: &str = "SELECT launcher_agent_id,callback_token,(
                 SELECT item FROM jsonb_array_elements(
                     CASE WHEN jsonb_typeof(launch_snapshot->'files')='array'
                          THEN launch_snapshot->'files' ELSE '[]'::jsonb END
                 ) AS files(item)
                 WHERE coalesce(launch_snapshot->>'version','1')='1' AND item->>'id'=$2
                   AND coalesce(item->>'kind','galaris_file_ref')='galaris_file_ref'
                 LIMIT 1
             )
             FROM public.process_runs WHERE id=$1 AND deleted_at IS NULL FOR SHARE";

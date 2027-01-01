use crate::app::process::run_access::{PRINCIPALS, NATIVE_ACL, SHARE_CONFIG, LOCKED_NATIVE_WRITE_ACL, LOCKED_NATIVE_ACL};

pub(in crate::app::process) const READ_OBSERVED_SELECT_DEFINITIONS: &str = "SELECT d.id,d.agent_id,d.service_id,CASE WHEN $5::jsonb->d.service_id::text->>'code' IN ('galaris','fake','n8n')
                THEN $5::jsonb->d.service_id::text->>'code' ELSE '' END AS service_code,
              d.engine_process_id,d.label,d.description,d.created_at,d.updated_at FROM public.process_definitions d
              WHERE d.deleted_at IS NULL AND ($1::integer[] IS NULL OR d.agent_id=ANY($1))
                AND ($2::integer IS NULL OR d.agent_id=$2) AND ($3::integer IS NULL OR d.id=$3)
              ORDER BY d.label,d.id LIMIT $4 FOR SHARE OF d";

pub(in crate::app::process) fn history_select_definitions() -> String {
    format!("{PRINCIPALS} SELECT d.id FROM public.process_definitions d {SHARE_CONFIG}
        WHERE d.deleted_at IS NULL AND d.code=$1 AND d.bpmn_xml IS NOT NULL AND ($6::integer[] IS NULL OR d.agent_id=ANY($6) OR {NATIVE_ACL}) FOR SHARE OF d")
}

pub(in crate::app::process) const HISTORY_SELECT_DEFINITION_REVISIONS: &str = "SELECT count(*) FROM public.process_definition_revisions WHERE process_id=$1";

pub(in crate::app::process) const HISTORY_SELECT_DEFINITION_REVISIONS_2: &str = "SELECT revision,created_at,author_agent_id FROM public.process_definition_revisions WHERE process_id=$1 ORDER BY revision DESC LIMIT $2 OFFSET $3";

pub(in crate::app::process) fn children_select_runs() -> String {
    format!("{PRINCIPALS}, visible AS (
       SELECT r.id,r.status,r.launch_snapshot->>'process_label' AS process_label,r.engine_code,r.parent_run_id,r.created_at
       FROM public.process_runs r LEFT JOIN public.process_definitions d ON d.id=r.process_id {SHARE_CONFIG}
       WHERE (r.id=$1 OR r.parent_run_id=$1) AND r.deleted_at IS NULL
       AND ($6::integer[] IS NULL OR r.launcher_agent_id=ANY($6) OR (d.deleted_at IS NULL AND {NATIVE_ACL}))
    ),children AS (SELECT * FROM visible WHERE parent_run_id=$1),
    selected AS (SELECT * FROM children ORDER BY created_at,id OFFSET $7 LIMIT $8)
    SELECT jsonb_build_object('items',coalesce((SELECT jsonb_agg(jsonb_build_object('id',id,'status',status,'process_label',coalesce(process_label,''),'engine_code',engine_code) ORDER BY created_at,id) FROM selected),'[]'::jsonb),
    'total',(SELECT count(*) FROM children),'page',$9::bigint,'page_size',$8::bigint)
    WHERE EXISTS(SELECT FROM visible WHERE id=$1 AND engine_code='galaris')")
}

pub(in crate::app::process) fn occurrence_select_runs() -> String {
    format!("{PRINCIPALS}, visible AS (
       SELECT r.id,r.engine_code FROM public.process_runs r LEFT JOIN public.process_definitions d ON d.id=r.process_id {SHARE_CONFIG}
       WHERE (r.id=$1 OR r.id IN (SELECT child_run_id FROM public.process_node_attempts WHERE node_run_id=$7))
          AND r.deleted_at IS NULL
          AND ($6::integer[] IS NULL OR r.launcher_agent_id=ANY($6) OR (d.deleted_at IS NULL AND {NATIVE_ACL}))
    )
    SELECT jsonb_build_object('id',n.id,'node_key',n.node_key,'status',n.status,'output',n.output,
      'body_path',coalesce(n.context->'body_path','[]'::jsonb),'iteration',coalesce(n.context#>'{{loop,index}}',n.context->'foreach_index'),
      'attempts',coalesce((SELECT jsonb_agg(jsonb_build_object('id',a.id,'number',a.number,'status',a.status,'input',a.input,'prompt',a.prompt,
      'receipt',CASE WHEN jsonb_typeof(a.receipt)='object' THEN
        (a.receipt - ARRAY['signature','calls','deadline','reply','rest_effect','rest_effect_retry_at']::text[]
         - CASE WHEN a.receipt ? 'signature' THEN 'arguments' ELSE 'signature' END) #- '{{authorization,continuation}}'
         ELSE NULL END,
      'work_uri','galaris://work/'||a.work_id::text,'child_run_id',child.id,'error',a.error)
      ORDER BY a.number) FROM public.process_node_attempts a LEFT JOIN visible child ON a.child_run_id=child.id WHERE a.node_run_id=n.id),'[]'::jsonb)),
      n.started_at,n.finished_at FROM public.process_node_runs n JOIN visible parent ON parent.id=n.run_id
      WHERE n.id=$7 AND n.run_id=$1 AND parent.engine_code='galaris'")
}

pub(in crate::app::process) const ADMIT_SELECT_NODE_ATTEMPTS: &str = "SELECT r.id,n.id,a.id,r.launch_snapshot#>'{definition,graph}',coalesce(n.context->'activity_result','null'::jsonb),n.node_key,r.launcher_agent_id
 FROM public.process_node_attempts a JOIN public.process_node_runs n ON n.id=a.node_run_id
 JOIN public.process_runs r ON r.id=n.run_id
 WHERE a.work_id=$1 AND r.launcher_agent_id=$2 AND r.id::text=$3 AND n.id::text=$4
 AND r.work_id IS NOT DISTINCT FROM $5::uuid
 AND a.status='accepted' AND n.status='waiting' AND r.deleted_at IS NULL
 AND r.status IN ('running','waiting','queued') AND r.engine_code='galaris'
 AND coalesce(r.engine_metadata#>>'{native,cancel_requested}','false')='false'
 AND (n.context->>'activity_question' IS NULL OR ($6::boolean AND n.context#>>'{activity_question,status}' IN ('pending','answered') AND n.context#>'{activity_question,id}'=$7::jsonb))
 AND r.launch_snapshot#>>'{definition,graph,schema_version}'='galaris.bpmn/v2'
 LIMIT 2 FOR SHARE OF r,n,a";

pub(in crate::app::process) const COMPLETE_UPDATE_NODE_RUNS: &str = "UPDATE public.process_node_runs SET context=jsonb_set(context,'{activity_result}',$2) WHERE id=$1 AND context->>'activity_result' IS NULL AND context#>>'{activity_question,status}' IS DISTINCT FROM 'pending'";

pub(in crate::app::process) const ADMIT_SELECT_NODE_RUNS: &str = "SELECT r.id,a.id,n.node_key,r.launch_snapshot#>'{definition,graph}',coalesce(n.context->'activity_question','null'::jsonb),
              coalesce(n.context->'activity_questions','[]'::jsonb)
     FROM public.process_node_runs n JOIN public.process_node_attempts a ON a.node_run_id=n.id
     JOIN public.process_runs r ON r.id=n.run_id
     WHERE n.id=$1 AND a.work_id=$2 AND a.status='accepted' AND r.requester_user_id=$3
     AND n.context->'native_work'=to_jsonb(a.work_id)
     AND r.launch_snapshot->'native_work_requester'=to_jsonb($3::integer)
     AND (r.launch_snapshot->>'mcp_dispatch_runtime'='rust'
          OR r.launch_snapshot->>'http_dispatch_runtime'='rust'
          OR (r.launch_snapshot->'native_scheduled_requester'=to_jsonb($3::integer)
              AND (r.launch_snapshot->>'event_dispatch_runtime'='rust'
                  OR r.launch_snapshot->>'calendar_dispatch_runtime'='rust'))) FOR SHARE OF n,a,r";

pub(in crate::app::process) const CALL_UPDATE_NODE_RUNS: &str = "UPDATE public.process_node_runs SET context=(
        CASE WHEN context#>>'{activity_question,status}'='answered'
            THEN jsonb_set(context,'{activity_questions}',coalesce(context->'activity_questions','[]'::jsonb)||jsonb_build_array(context->'activity_question'))
            ELSE context END
        )||$2::jsonb WHERE id=$1 AND status='waiting'
        AND coalesce(context->'activity_question','null'::jsonb)=$3
        AND context->>'activity_result' IS NULL";

pub(in crate::app::process) const SNAPSHOT_SELECT_DEFINITIONS: &str = "SELECT jsonb_build_object('agent',d.agent_id,'service',$3::jsonb->d.service_id::text->>'code','workflow',d.engine_process_id,
          'native',d.code IS NOT NULL,'deleted',d.deleted_at IS NOT NULL,'stamp',encode(sha256(convert_to(to_jsonb(d)::text,'UTF8')),'hex'))
          FROM public.process_definitions d WHERE $3::jsonb ? d.service_id::text AND d.id=$1 AND ($2::int[] IS NULL OR d.agent_id=ANY($2)) FOR UPDATE OF d";

pub(in crate::app::process) const SNAPSHOT_SELECT_DEFINITIONS_2: &str = "SELECT encode(sha256(convert_to(to_jsonb(d)::text,'UTF8')),'hex') FROM public.process_definitions d
        WHERE service_id=$1 AND engine_process_id=$2 AND deleted_at IS NULL AND id IS DISTINCT FROM $3 FOR SHARE";

pub(in crate::app::process) const APPLY_INSERT_SHARE_CONFIGS: &str = "WITH share AS (INSERT INTO public.share_configs(id,resource_kind) VALUES($1,'process') RETURNING id)
          INSERT INTO public.process_definitions(share_id,share_kind,agent_id,service_id,engine_process_id,label,description,created_by)
          SELECT id,'process',$2,$3,$4,$5,nullif($6,''),$7 FROM share RETURNING id";

pub(in crate::app::process) const APPLY_UPDATE_DEFINITIONS: &str = "UPDATE public.process_definitions SET agent_id=$2,service_id=$3,engine_process_id=coalesce($4,engine_process_id),
          label=coalesce($5,label),description=CASE WHEN $6 THEN NULL ELSE coalesce($7,description) END,updated_by=$8,updated_at=clock_timestamp()
          WHERE id=$1 AND code IS NULL AND deleted_at IS NULL RETURNING id";

pub(in crate::app::process) const APPLY_UPDATE_DEFINITIONS_2: &str = "UPDATE public.process_definitions SET archived=code IS NOT NULL OR archived,updated_at=clock_timestamp(),updated_by=$2,
               deleted_at=CASE WHEN code IS NULL THEN clock_timestamp() END,deleted_by=CASE WHEN code IS NULL THEN $2 END WHERE id=$1 AND deleted_at IS NULL";

pub(in crate::app::process) const APPLY_SELECT_DEFINITIONS: &str = "SELECT d.id,d.agent_id,d.service_id,$2::jsonb->d.service_id::text->>'code' AS service_code,d.engine_process_id,d.label,d.description,d.created_at,d.updated_at
        FROM public.process_definitions d WHERE d.id=$1";

pub(in crate::app::process) const DETAIL_SELECT_COALESCE: &str = "SELECT launcher_agent_id,engine_code,analysis,
             CASE WHEN started_at IS NOT NULL THEN
               greatest(0,extract(epoch FROM coalesce(finished_at,statement_timestamp())-started_at))::float8
             END
         FROM public.process_runs
         WHERE id=$1 AND deleted_at IS NULL AND await_work_id IS NULL
           AND engine_code IN ('galaris','n8n','fake') AND
           (status IN ('success','error','cancelled') OR (engine_code='galaris' AND $2
               AND (launch_snapshot->>'mcp_dispatch_runtime'='rust' OR launch_snapshot->>'calendar_dispatch_runtime'='rust')
               AND ((status='queued' AND engine_run_id IS NULL) OR engine_metadata#>>'{native,paused}'='true')))
         FOR UPDATE";

pub(in crate::app::process) const APPLY_UPDATE_RUNS: &str = "UPDATE public.process_runs SET analysis=$2,updated_at=clock_timestamp() WHERE id=$1";

pub(in crate::app::process) const SNAPSHOT_SELECT_RUNS: &str = "SELECT process_id,launcher_agent_id,
            jsonb_build_object('status',status,'updated_at',updated_at,'revision',engine_metadata#>'{native,debugger_revision}',
            'paused',engine_metadata#>'{native,paused}','plan',encode(sha256(convert_to(launch_snapshot::text,'UTF8')),'hex'))
         FROM public.process_runs WHERE id=$1 AND deleted_at IS NULL AND engine_code='galaris'
           AND (launch_snapshot->>'calendar_dispatch_runtime'='rust' OR launch_snapshot->>'mcp_dispatch_runtime'='rust'
           OR launch_snapshot->>'http_dispatch_runtime'='rust' OR launch_snapshot->>'event_dispatch_runtime'='rust')
           AND engine_metadata#>>'{native,execution_profile}'=$2 FOR UPDATE";

pub(in crate::app::process) const SNAPSHOT_SELECT_DEFINITIONS_3: &str = "SELECT agent_id,lock_version FROM public.process_definitions
         WHERE id=$1 AND deleted_at IS NULL AND code IS NOT NULL FOR SHARE";

pub(in crate::app::process) const CONTENT_SELECT_DEFINITION_REVISIONS: &str = "SELECT bpmn_xml,nullif(bpmn_sources,'null'::jsonb)
            FROM public.process_definition_revisions WHERE process_id=$1 AND revision=$2 FOR SHARE";

pub(in crate::app::process) const CONTENT_SELECT_DEFINITIONS: &str = "SELECT d.bpmn_xml,nullif(r.bpmn_sources,'null'::jsonb)
            FROM public.process_definitions d LEFT JOIN public.process_definition_revisions r
              ON r.process_id=d.id AND r.revision=d.revision WHERE d.id=$1";

pub(in crate::app::process) const SNAPSHOT_SELECT: &str = "SELECT pg_advisory_xact_lock(hashtextextended('galaris-process-code:'||$1::text,0))";

pub(in crate::app::process) const SNAPSHOT_SELECT_DEFINITIONS_4: &str = "SELECT id FROM public.process_definitions
        WHERE code=$1 AND service_id=$2 AND deleted_at IS NULL FOR UPDATE";

pub(in crate::app::process) fn snapshot_select_definitions() -> String {
    format!("{PRINCIPALS} SELECT d.id,d.revision,
        encode(sha256(convert_to(to_jsonb(d)::text,'UTF8')),'hex'),d.agent_id,d.owner_user_id
        FROM public.process_definitions d {SHARE_CONFIG}
        WHERE d.code=$1 AND d.service_id=$7 AND d.deleted_at IS NULL AND d.bpmn_xml IS NOT NULL AND
          ($6::integer[] IS NULL OR d.agent_id=ANY($6) OR {LOCKED_NATIVE_WRITE_ACL})")
}

pub(in crate::app::process) const SNAPSHOT_SELECT_DEFINITIONS_5: &str = "SELECT EXISTS(SELECT FROM public.process_definitions WHERE code=$1 OR (service_id=$2 AND engine_process_id=$1))";

pub(in crate::app::process) const APPLY_SELECT_DEFINITIONS_2: &str = "SELECT jsonb_build_object('id',id,'code',code,'title',label,'description',description,'archived',archived,
        'revision',revision,'lock_version',lock_version,'can_manage',true,'can_write',true),bpmn_xml FROM public.process_definitions WHERE id=$1";

pub(in crate::app::process) const SNAPSHOT_SELECT_RUNS_2: &str = "SELECT launcher_agent_id,engine_code,encode(sha256(convert_to(to_jsonb(r)::text,'UTF8')),'hex'),
         status IN ('success','error','cancelled') AND deleted_at IS NULL AND parent_run_id IS NULL
           AND root_run_id IS NULL AND caller_node_attempt_id IS NULL AND await_work_id IS NULL
           AND coalesce(engine_metadata->>'remote_may_continue','false')<>'true'
         FROM public.process_runs r WHERE r.id=$1 FOR UPDATE";

pub(in crate::app::process) const RESOLVE_SELECT_RUNS: &str = "SELECT r.process_id,r.launcher_agent_id,d.engine_process_id,r.status,r.input,r.launch_snapshot
          FROM public.process_runs r JOIN public.process_definitions d ON d.id=r.process_id
          WHERE r.id=$1 AND r.deleted_at IS NULL AND r.engine_code='galaris'
          AND (r.status IN ('error','cancelled') OR (NOT $2 AND r.status='success'))
          AND d.deleted_at IS NULL AND NOT d.archived AND d.code IS NOT NULL
          AND r.error_code IS DISTINCT FROM 'effect_outcome_unknown'
          AND r.error_code IS DISTINCT FROM 'remote_python_stop_unconfirmed'
          AND r.engine_metadata#>'{native,python,uncertain}' IS DISTINCT FROM 'true'::jsonb
          AND NOT EXISTS (SELECT FROM process_node_runs n JOIN process_node_attempts a ON a.node_run_id=n.id
                          WHERE n.run_id=r.id AND (n.status='unknown' OR a.status='started'))
          FOR UPDATE OF r";

pub(in crate::app::process) const SNAPSHOT_SELECT_DEFINITIONS_6: &str = "SELECT jsonb_build_object('eligible',true,'id',d.id,'owner',d.agent_id,'share',d.share_id,
        'lock',d.lock_version,'revision',c.revision,'recipient',a.id,'generation',a.authorization_version)
        FROM public.process_definitions d JOIN public.share_configs c ON c.id=d.share_id AND c.deleted_at IS NULL AND c.resource_kind='process'
        JOIN public.agents a ON a.id=$3 AND a.deleted_at IS NULL
        WHERE d.code=$1 AND d.agent_id=$2 AND d.bpmn_xml IS NOT NULL AND d.deleted_at IS NULL
        FOR UPDATE OF d,c FOR SHARE OF a";

pub(in crate::app::process) const APPLY_UPDATE_DEFINITIONS_3: &str = "UPDATE public.process_definitions SET lock_version=lock_version+1,updated_by=$2,updated_at=clock_timestamp()
        WHERE id=$1 AND agent_id=$3 AND lock_version=$4 AND deleted_at IS NULL";

pub(in crate::app::process) const SNAPSHOT_SELECT_RUNS_3: &str = "SELECT d.lock_version,r.status,
 coalesce(r.engine_metadata->'native','{}'::jsonb) FROM public.process_runs r
 JOIN public.process_definitions d ON d.id=r.process_id
 WHERE r.id=$1 AND d.agent_id=$2 AND d.code IS NOT NULL AND d.deleted_at IS NULL
 AND r.engine_code='galaris' AND r.deleted_at IS NULL FOR UPDATE OF r FOR SHARE OF d";

pub(in crate::app::process) const SNAPSHOT_SELECT_RUN_EVENTS: &str = "SELECT payload FROM public.process_run_events WHERE run_id=$1 AND event_id=$2 AND event_type='run.signal.received' FOR SHARE";

pub(in crate::app::process) const SNAPSHOT_SELECT_NODE_RUNS: &str = "SELECT id,context->'pending_waits' AS waits,context ? 'wake_receipt' AS received,
 context ? 'parallel_correlation' AS is_parallel FROM public.process_node_runs
 WHERE run_id=$1 AND status='waiting' AND context ? 'pending_waits' LIMIT 2 FOR UPDATE";

pub(in crate::app::process) const APPLY_UPDATE_NODE_RUNS: &str = "UPDATE public.process_node_runs SET context=jsonb_set(context,'{wake_receipt}',$3)
 WHERE id=$1 AND run_id=$2 AND status='waiting' AND NOT context ? 'wake_receipt'";

pub(in crate::app::process) const APPLY_UPDATE_RUNS_2: &str = "UPDATE public.process_runs SET engine_metadata=jsonb_set(engine_metadata #- '{native,wait_refresh_at}','{next_refresh_at}','null'::jsonb)
 WHERE id=$1 AND engine_metadata#>>'{native,wait_refresh_at}' IS NOT NULL";

pub(in crate::app::process) const APPLY_INSERT_RUN_EVENTS: &str = "INSERT INTO public.process_run_events(run_id,event_id,source,event_type,payload)
 VALUES($1,$2,'native','run.signal.received',$3)";

pub(in crate::app::process) const SNAPSHOT_SELECT_DEFINITIONS_7: &str = "SELECT d.id,d.lock_version,a.authorization_version FROM public.process_definitions d
         JOIN public.agents a ON a.id=$2 AND a.deleted_at IS NULL

         WHERE d.service_id=$3 AND d.engine_process_id=$1 AND d.deleted_at IS NULL AND d.code IS NOT NULL AND NOT d.archived
         FOR SHARE OF d,a";

pub(in crate::app::process) const APPLY_SELECT: &str = "SELECT pg_advisory_xact_lock(hashtextextended($1,0))";

pub(in crate::app::process) const APPLY_SELECT_RUNS: &str = "SELECT id,status,engine_run_id,COALESCE(deleted_at IS NULL AND launch_snapshot->>'mcp_dispatch_runtime'='rust'
         AND launch_snapshot->>'mcp_request'=$4,false) FROM public.process_runs
         WHERE launcher_agent_id=$1 AND process_id=$2 AND idempotency_key=$3 FOR SHARE";

pub(in crate::app::process) const APPLY_UPDATE_RUNS_3: &str = "UPDATE public.process_runs SET requester_user_id=$2 WHERE id=$1";

pub(in crate::app::process) const AUTHORIZE_OBSERVATION_SELECT_DEFINITIONS: &str = "SELECT d.id FROM public.process_definitions d WHERE d.id=ANY($1)
                   AND d.deleted_at IS NULL AND ($2::integer[] IS NULL OR d.agent_id=ANY($2))
                   AND ($3::integer IS NULL OR d.agent_id=$3) ORDER BY d.id FOR SHARE OF d";

pub(in crate::app::process) fn authorize_observation_select_runs() -> String {
    format!("{PRINCIPALS} SELECT r.id FROM public.process_runs r
                 LEFT JOIN public.process_definitions d ON d.id=r.process_id {SHARE_CONFIG}
                 WHERE r.deleted_at IS NULL AND r.id=ANY($1)
                   AND ($6::int[] IS NULL OR r.launcher_agent_id=ANY($6))
                   AND ($7::int IS NULL OR r.launcher_agent_id=$7)
                   AND ($8 OR d.deleted_at IS NULL)
                   AND (NOT $9 OR r.engine_code<>'galaris' OR (d.deleted_at IS NULL AND {LOCKED_NATIVE_ACL}))
                 ORDER BY r.id FOR SHARE OF r")
}

pub(in crate::app::process) fn authorize_observation_select_definitions() -> String {
    format!("{PRINCIPALS} SELECT d.id FROM public.process_definitions d {SHARE_CONFIG}
                 WHERE d.deleted_at IS NULL AND d.code=$1 AND d.bpmn_xml IS NOT NULL
                  AND ($6::integer[] IS NULL OR d.agent_id=ANY($6) OR {LOCKED_NATIVE_ACL}) FOR SHARE OF d")
}

pub(in crate::app::process) const AUTHORIZE_OBSERVATION_SELECT_NODE_RUNS: &str = "SELECT id FROM public.process_node_runs WHERE id=$1 AND run_id=$2 FOR SHARE";

pub(in crate::app::process) fn authorize_observation_select_runs_2() -> String {
    format!("{PRINCIPALS} SELECT r.id FROM public.process_runs r
                 LEFT JOIN public.process_definitions d ON d.id=r.process_id {SHARE_CONFIG}
                 WHERE r.id=ANY($1) AND r.deleted_at IS NULL AND (r.id<>$7 OR r.engine_code='galaris')
                   AND ($6::integer[] IS NULL OR r.launcher_agent_id=ANY($6)
                       OR (d.deleted_at IS NULL AND {LOCKED_NATIVE_ACL}))
                 ORDER BY r.id FOR SHARE OF r")
}

pub(in crate::app::process) const ACTIVE_SELECT_NODE_ATTEMPTS: &str = "SELECT a.id FROM public.process_node_attempts a
        JOIN public.process_node_runs n ON n.id=a.node_run_id
        JOIN public.process_runs r ON r.id=n.run_id
        WHERE a.id=$1 AND n.status='waiting' AND n.context->'human_user_id'=to_jsonb($2::integer)
          AND r.status IN ('waiting','running','queued') AND r.engine_code='galaris' AND r.deleted_at IS NULL
          AND coalesce(r.engine_metadata#>>'{native,cancel_requested}','false')='false'
          AND (($3::text IS NULL AND a.status='human_waiting') OR (a.status='accepted' AND n.context#>>'{activity_question,status}'='pending'
              AND n.context#>>'{activity_question,id}'=$3)) FOR SHARE OF r,n,a";

pub(in crate::app::process) const REMINDER_ACTIVE_SELECT_NODE_ATTEMPTS: &str = "SELECT a.work_id FROM public.process_node_attempts a
         JOIN public.process_node_runs n ON n.id=a.node_run_id
         JOIN public.process_runs r ON r.id=n.run_id
         WHERE a.id=$4 AND to_jsonb(r.id)=$5 AND a.status='accepted' AND n.status='waiting' AND n.context->'human_user_id'=to_jsonb($3::integer)
           AND n.context#>>'{activity_question,status}'='pending' AND n.context#>'{activity_question,id}'=to_jsonb($1::uuid)
           AND n.context#>'{activity_question,user_id}'=to_jsonb($3::integer)
           AND n.context#>>'{activity_question,question}'= $6
           AND n.context#>>'{human_request_delivery,room_id}'= $7
           AND r.status IN ('waiting','running','queued') AND r.engine_code='galaris' AND r.deleted_at IS NULL
           AND r.launcher_agent_id=$2 AND r.requester_user_id=$3
           AND coalesce(r.engine_metadata#>>'{native,cancel_requested}','false')='false'
           AND n.context->'native_work'=to_jsonb(a.work_id)
         FOR SHARE OF r,n,a";

pub(in crate::app::process) const INPUTS_SELECT_DEFINITIONS: &str = "SELECT d.id FROM public.process_definitions d
 WHERE d.service_id=$3 AND d.engine_process_id=$1 AND d.deleted_at IS NULL AND d.code IS NOT NULL AND NOT d.archived
   AND EXISTS(SELECT FROM public.share_effective_access e WHERE e.share_id=d.share_id AND e.agent_id=$2)
 FOR SHARE OF d";

pub(in crate::app::process) const VERIFY_SELECT_RUNS: &str = "SELECT true FROM public.process_runs WHERE id=$1 AND launcher_agent_id=$2 AND requester_user_id=$3 AND process_id=$4 AND deleted_at IS NULL
      AND input @> $5::jsonb AND launch_snapshot->'native_dossier'=to_jsonb($6::uuid)
      AND launch_snapshot#>'{definition,graph}'=$7 AND (status<>'cancelled' OR $8)";

pub(in crate::app::process) const RESERVED_DEFINITION_SELECT_RUNS: &str = "SELECT engine_code AS engine, launch_snapshot->>'workflow_id' AS workflow,
                launch_snapshot->>'process_label' AS label,
                launch_snapshot#>>'{definition,xml}' AS xml, $7::integer AS revision
           FROM public.process_runs
          WHERE id=$1 AND launcher_agent_id=$2 AND requester_user_id=$3 AND process_id=$4
            AND engine_code='galaris' AND deleted_at IS NULL
            AND launch_snapshot->'native_dossier'=to_jsonb($5::uuid)
            AND launch_snapshot->>'workflow_id'=$6
            AND launch_snapshot#>'{definition,revision}'=to_jsonb($7::integer)";

pub(in crate::app::process) const OBSERVE_SELECT_RUNS: &str = "SELECT id AS run, data_revision AS revision, input,
                engine_metadata->'input_preparation' AS preparation,
                coalesce(launch_snapshot->'input_sources','{}'::jsonb) AS sources,
                launch_snapshot#>'{definition,revision}' AS definition_revision
           FROM public.process_runs
          WHERE id=$1 AND launcher_agent_id=$2 AND requester_user_id=$3 AND process_id=$4
            AND status='waiting' AND deleted_at IS NULL
            AND launch_snapshot->'native_dossier'=to_jsonb($5::uuid)
            AND engine_metadata#>>'{input_preparation,status}' IN ('collecting','ready')
          FOR SHARE";

pub(in crate::app::process) const SYNC_INSERT_RUNS: &str = "INSERT INTO public.process_runs(id,process_id,launcher_agent_id,requester_user_id,engine_code,correlation_id,callback_token,launch_snapshot,input,data,idempotency_key,engine_metadata,input_provenance,status)
      VALUES($1,$2,$3,$4,'galaris',$5,$6,$7,$8,$8,$9,$10,$11,'waiting')";

pub(in crate::app::process) const SYNC_UPDATE_RUNS: &str = "UPDATE public.process_runs SET status=$2,engine_metadata=$3,
       input=$4,data=$4,launch_snapshot=$5,input_provenance=(input_provenance-ARRAY(SELECT key FROM jsonb_object_keys(input_provenance) AS keys(key)
           WHERE NOT ($4::jsonb ? key)))||$6,
       data_revision=data_revision+(data<>$4 OR engine_metadata#>'{input_preparation,issues}' IS DISTINCT FROM $3::jsonb#>'{input_preparation,issues}')::integer,
       updated_at=clock_timestamp(),finished_at=CASE WHEN $2='cancelled' THEN clock_timestamp() ELSE NULL END
       WHERE id=$1 AND launcher_agent_id=$7 AND requester_user_id=$8 AND process_id=$9 AND status='waiting' AND deleted_at IS NULL
       AND data_revision=$10 AND launch_snapshot->'native_dossier'=to_jsonb($11::uuid)
       AND launch_snapshot#>'{definition,revision}'=$13
       AND input=$12 AND engine_metadata#>>'{input_preparation,status}' IN ('collecting','ready') RETURNING data_revision";

pub(in crate::app::process) const START_UPDATE_RUNS: &str = "UPDATE public.process_runs SET status='queued',updated_at=clock_timestamp(),input=$2,data=$2,
      launch_snapshot=jsonb_set(jsonb_set(launch_snapshot,'{input}',$2),'{participant_agents}',$10),engine_metadata=jsonb_set(jsonb_set(engine_metadata,'{input_preparation,status}',to_jsonb('completed'::text)),'{native,status}',to_jsonb('queued'::text))
      WHERE id=$1 AND status='waiting' AND deleted_at IS NULL AND process_id=$3 AND launcher_agent_id=$4 AND requester_user_id=$5
      AND input=$6 AND launch_snapshot->'native_dossier'=to_jsonb($7::uuid) AND data_revision=$8 AND engine_metadata#>>'{input_preparation,status}'='ready'
      AND launch_snapshot#>'{definition,graph}'=$9";

pub(in crate::app::process) const START_INSERT_START_JOBS: &str = "INSERT INTO public.process_start_jobs(run_id) VALUES($1)";

pub(in crate::app::process) fn evaluate(query: impl std::fmt::Display) -> String {
    format!("{query} FOR UPDATE")
}

pub(in crate::app::process) const EVALUATE: &str = "SELECT launch_snapshot#>'{definition,graph}',
 CASE WHEN $3 THEN data ELSE '{}'::jsonb END, launcher_agent_id FROM public.process_runs
 WHERE id=$1 AND engine_code='galaris' AND deleted_at IS NULL AND launch_snapshot#>'{definition,graph}' IS NOT NULL
 AND ($2 OR (status IN ('waiting','running','queued') AND coalesce(engine_metadata#>>'{native,cancel_requested}','false')='false'))";

pub(in crate::app::process) const EVALUATE_2: &str = "SELECT a.work_id,n.id,n.node_key,
        CASE WHEN n.context#>'{activity_question,id}'=to_jsonb($4::uuid) THEN n.context->'activity_question'
             ELSE (SELECT answer FROM jsonb_array_elements(n.context->'activity_questions') answer
                   WHERE answer->'id'=to_jsonb($4::uuid) AND answer->>'status'='answered') END,n.status,a.status FROM public.process_node_attempts a
        JOIN public.process_node_runs n ON n.id=a.node_run_id
        WHERE a.id=$1 AND n.run_id=$2 AND n.context->'human_user_id'=to_jsonb($3::integer)
        AND a.work_id IS NOT NULL AND n.context->'native_work'=to_jsonb(a.work_id)
        AND ($5 OR n.context#>'{activity_question,id}'=to_jsonb($4::uuid))";

pub(in crate::app::process) const EVALUATE_3: &str = "UPDATE public.process_node_runs SET context=jsonb_set(context,'{activity_question}',(context->'activity_question')||jsonb_build_object('response',$2::jsonb,'status','answered','answered_at',clock_timestamp())) WHERE id=$1";

pub(in crate::app::process) const EVALUATE_4: &str = "SELECT n.node_key, n.status AS node_status, a.status,a.receipt FROM public.process_node_attempts a
 JOIN public.process_node_runs n ON n.id=a.node_run_id WHERE a.id=$1 AND n.run_id=$2 AND n.context->'human_user_id'=to_jsonb($3::integer)
 AND coalesce(n.context->'body_path','[]'::jsonb)='[]' AND a.work_id IS NULL AND a.child_run_id IS NULL";

pub(in crate::app::process) const EVALUATE_5: &str = "UPDATE public.process_node_attempts SET status='completed',receipt=$2,finished_at=clock_timestamp() WHERE id=$1";

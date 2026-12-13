WITH evidence AS MATERIALIZED (
  SELECT id,run_id,created_at,repetition,case_snapshot->'input_data' AS input,
         case_snapshot->'expected_output' AS reference,case_snapshot->>'name' AS name,
         judge_output AS judgment,score_percent AS score,score_details AS checks,
         verdict,cost,duration,coalesce(error,'')<>'' AS failed,
         score_details->>'candidate_status'='completed' AS completed,
         CASE WHEN score_details #>> '{performance,version}'='lab-executor-stream/v1'
              AND jsonb_typeof(score_details #> '{performance,first_output_seconds}')='number'
              THEN (score_details #>> '{performance,first_output_seconds}')::float8 END AS first_output,
         score_details #>> '{candidate_cost_accounting,quality}' IN ('exact','estimated')
              AND score_details #>> '{candidate_cost_accounting,version}'='llm-cost-summary/v1'
              AND score_details #> '{candidate_cost_accounting,total_cost}'=to_jsonb(cost) AS priced,
         (judge_output->'critical_failures'<>'[]'::jsonb OR
            coalesce(score_details->'checks' @> '[{"critical":true,"passed":false}]',false)) AS critical
  FROM lab_evaluation_run_cases WHERE run_id IN ($1,$2) AND deleted_at IS NULL
), keys AS (
  SELECT input,reference,repetition,count(*) FILTER(WHERE run_id=$1) AS nl,
         count(*) FILTER(WHERE run_id=$2) AS nr
  FROM evidence GROUP BY input,reference,repetition
), eligibility AS (
  SELECT $3::boolean AND NOT EXISTS(SELECT FROM keys WHERE nl>0 AND nr>0 AND (nl>1 OR nr>1)) AS ok
), pairs AS MATERIALIZED (
  SELECT l AS a,r AS b,k.nl,k.nr,
    k.nl=1 AND k.nr=1 AS matched,
    l.score IS NOT NULL AND r.score IS NOT NULL AND
       coalesce(l.judgment,'null')<>'null' AND coalesce(r.judgment,'null')<>'null' AS judged,
    coalesce(r.id IS NOT NULL AND NOT l.failed AND NOT r.failed AND
       l.score IS NOT NULL AND r.score IS NOT NULL AND l.judgment->>'rubric_version' IS NOT NULL AND
       l.judgment->'rubric_version'=r.judgment->'rubric_version' AND
       jsonb_typeof(l.judgment->'critical_failures')='array' AND
       jsonb_typeof(r.judgment->'critical_failures')='array',false) AS assessed
  FROM evidence l JOIN keys k ON k.repetition=l.repetition
    AND k.input IS NOT DISTINCT FROM l.input AND k.reference IS NOT DISTINCT FROM l.reference
  LEFT JOIN evidence r ON r.run_id=$2 AND k.nl=1 AND k.nr=1 AND r.repetition=k.repetition
    AND r.input=k.input AND r.reference=k.reference
  WHERE l.run_id=$1
), signals AS (
  SELECT *,assessed AND NOT (a).critical AND (b).critical AS introduced,
    assessed AND (a).verdict='pass' AND (b).verdict='fail' AS regression,
    matched AND judged AND NOT (a).failed AND NOT (b).failed AS valid
  FROM pairs
), dimensions AS (
  SELECT (a).id AS id,side,v->>'code' AS code,
    max(CASE WHEN jsonb_typeof(v->'score_percent')='number' THEN (v->>'score_percent')::float8 END) AS score
  FROM pairs CROSS JOIN LATERAL (VALUES (1,(a).judgment->'dimensions'),(2,(b).judgment->'dimensions')) AS sides(side,d)
  CROSS JOIN LATERAL jsonb_array_elements(CASE WHEN jsonb_typeof(d)='array' THEN d ELSE '[]' END) AS v
  WHERE assessed AND v->>'code' IS NOT NULL GROUP BY (a).id,side,v->>'code' HAVING count(*)=1
), deltas AS (
  SELECT l.id,l.code,r.score-l.score AS delta FROM dimensions l JOIN dimensions r USING(id,code)
  WHERE l.side=1 AND r.side=2 AND l.score BETWEEN 0 AND 100 AND r.score BETWEEN 0 AND 100
), trends AS (
  SELECT code,count(*) AS pairs,count(*) FILTER(WHERE delta<0) AS decreased,
    count(*) FILTER(WHERE delta>0) AS increased,count(*) FILTER(WHERE delta=0) AS equal,avg(delta) AS mean_delta
  FROM deltas GROUP BY code
), metrics AS (
  SELECT metric,count(*) FILTER(WHERE usable) AS pairs,
    percentile_cont(0.5) WITHIN GROUP (ORDER BY x) FILTER(WHERE usable) AS left_median,
    percentile_cont(0.5) WITHIN GROUP (ORDER BY y) FILTER(WHERE usable) AS right_median,
    percentile_cont(0.5) WITHIN GROUP (ORDER BY y-x) FILTER(WHERE usable) AS median_delta
  FROM (SELECT metric,x,y,eligible AND x>=0 AND y>=0 AND (a).completed AND (b).completed AS usable
    FROM (SELECT 1) seed LEFT JOIN pairs ON true CROSS JOIN LATERAL (VALUES
      ('first_output',(a).first_output,(b).first_output,true),
      ('duration',(a).duration,(b).duration,true),
      ('cost',(a).cost,(b).cost,(a).priced AND (b).priced),
      ('quality',(a).score,(b).score,assessed)) AS values_(metric,x,y,eligible)) m GROUP BY metric
), page AS (
  SELECT (a).created_at,(a).id,(b).id AS target_id,jsonb_build_object(
    'left_result_id',(a).id,'right_result_id',(b).id,
    'pairing',CASE WHEN nr>0 AND NOT matched THEN 'ambiguous' WHEN (b).id IS NULL THEN 'missing' ELSE 'matched' END,
    'name',(a).name,'repetition',(a).repetition,'score_delta',(b).score-(a).score,
    'cost_delta',CASE WHEN (a).priced AND (b).priced THEN (b).cost-(a).cost END,
    'duration_delta',(b).duration-(a).duration,'left_score',(a).score,'right_score',(b).score,
    'left_verdict',(a).verdict,'right_verdict',(b).verdict,'left_checks',(a).checks,'right_checks',(b).checks,
    'left_judgment',(a).judgment,'right_judgment',(b).judgment,'left_cost',(a).cost,'right_cost',(b).cost,
    'left_duration',(a).duration,'right_duration',(b).duration,'introduced_critical',CASE WHEN ok AND assessed THEN introduced END,
    'pass_to_fail',CASE WHEN ok AND assessed THEN regression END,
    'dimension_deltas',coalesce((SELECT jsonb_object_agg(code,delta) FROM deltas WHERE ok AND id=(a).id),'{}'),
    'left_first_output_seconds',CASE WHEN ok AND matched AND (a).first_output>=0 THEN (a).first_output END,
    'right_first_output_seconds',CASE WHEN ok AND matched AND (b).first_output>=0 THEN (b).first_output END) AS item
  FROM signals CROSS JOIN eligibility WHERE $4='all' OR ok AND
    CASE $4 WHEN 'critical' THEN introduced WHEN 'verdict' THEN regression
      WHEN 'dimension' THEN EXISTS(SELECT FROM deltas WHERE id=(a).id AND code=$5 AND delta<0) END
  ORDER BY (a).created_at,(a).id LIMIT ($6::bigint+1) OFFSET $7
), items AS (
  -- Fetch full evidence only for the HTTP page. MCP never returns output bodies.
  SELECT p.created_at,p.id,p.item || CASE WHEN $8::boolean THEN (
      SELECT jsonb_build_object(
        'input',l.case_snapshot->'input_data','reference',l.case_snapshot->'expected_output',
        'left_output',l.actual_output,'right_output',r.actual_output,
        'left_error',l.error,'right_error',r.error)
      FROM lab_evaluation_run_cases l LEFT JOIN lab_evaluation_run_cases r
        ON r.id=p.target_id AND r.run_id=$2 AND r.deleted_at IS NULL
      WHERE l.id=p.id AND l.run_id=$1 AND l.deleted_at IS NULL
    ) ELSE '{}'::jsonb END AS item
  FROM page p ORDER BY p.created_at,p.id LIMIT $6
)
SELECT jsonb_build_object(
 'samples',CASE WHEN ok THEN (SELECT jsonb_agg(jsonb_build_array(mean,n)) FROM (SELECT avg((b).score-(a).score) AS mean,count(*) AS n FROM pairs WHERE assessed GROUP BY (a).input,(a).reference) clusters) END,
 'items',coalesce((SELECT jsonb_agg(item ORDER BY created_at,id) FROM items),'[]'),
 'next_offset',CASE WHEN (SELECT count(*) FROM page)>$6 THEN $7+$6 END,
 'summary',(SELECT jsonb_build_object(
    'cases',count(DISTINCT (input,reference)),'observations',count(*),'matched',count(*) FILTER(WHERE nl=1 AND nr=1),
    'missing_left',count(*) FILTER(WHERE nl=0),'missing_right',count(*) FILTER(WHERE nr=0),
    'ambiguous',count(*) FILTER(WHERE nl>0 AND nr>0 AND (nl>1 OR nr>1))) FROM keys)
    || (SELECT jsonb_build_object('unjudged',count(*) FILTER(WHERE matched AND NOT judged),
    'failed',count(*) FILTER(WHERE matched AND ((a).failed OR (b).failed)),
    'increased',CASE WHEN ok THEN count(*) FILTER(WHERE valid AND (b).score>(a).score) END,
    'decreased',CASE WHEN ok THEN count(*) FILTER(WHERE valid AND (b).score<(a).score) END,
    'equal',CASE WHEN ok THEN count(*) FILTER(WHERE valid AND (b).score=(a).score) END) FROM signals),
 'risks',CASE WHEN ok THEN (SELECT jsonb_build_object('assessed_pairs',count(*) FILTER(WHERE assessed),
    'introduced_critical',count(*) FILTER(WHERE introduced),'pass_to_fail',count(*) FILTER(WHERE regression),
    'dimensions',coalesce((SELECT jsonb_agg(trends ORDER BY code) FROM trends),'[]')) FROM signals) END,
 'performance',CASE WHEN ok THEN (SELECT jsonb_object_agg(metric,to_jsonb(metrics)-'metric') FROM metrics) END
) FROM eligibility

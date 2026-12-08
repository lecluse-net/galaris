WITH changes AS MATERIALIZED (
    SELECT * FROM jsonb_to_recordset($1::jsonb) AS t(id uuid, tag boolean, share_id uuid,
        global_access integer, group_access integer, visibility text, grants jsonb, policy_changed boolean)
), policies AS (
    UPDATE public.share_configs c SET global_access=t.global_access, group_access=t.group_access,
        revision=c.revision+1
    FROM changes t WHERE c.id=t.share_id AND t.policy_changed
), documents AS (
    UPDATE public.documents d SET visibility=t.visibility, lock_version=d.lock_version+1
    FROM changes t WHERE d.id=t.id AND NOT t.tag
), tags AS (
    UPDATE public.document_tags f SET lock_version=f.lock_version+1
    FROM changes t WHERE f.id=t.id AND t.tag
), desired AS (
    SELECT t.share_id, g.kind, g.id, g.can_write
    FROM changes t CROSS JOIN LATERAL jsonb_to_recordset(t.grants)
        AS g(kind text,id integer,can_write boolean) WHERE t.policy_changed
), stored AS (
    SELECT g.id AS row_id, g.share_id, g.can_write,
           CASE WHEN g.agent_id IS NOT NULL THEN 'agent'
                WHEN g.user_id IS NOT NULL THEN 'user' ELSE 'team' END AS kind,
           COALESCE(g.agent_id,g.user_id,g.team_id) AS id
    FROM changes t JOIN public.share_grants g USING (share_id) WHERE t.policy_changed
), delta AS (
    SELECT e.row_id, s.share_id, s.kind, s.id, s.can_write
    FROM desired s FULL JOIN stored e USING (share_id,kind,id)
    WHERE e.can_write IS DISTINCT FROM s.can_write
)
MERGE INTO public.share_grants g USING delta d ON d.row_id=g.id
WHEN MATCHED AND d.share_id IS NULL THEN DELETE
WHEN MATCHED THEN UPDATE SET can_write=d.can_write
WHEN NOT MATCHED THEN INSERT (id,share_id,agent_id,user_id,team_id,can_write)
    VALUES (gen_random_uuid(), d.share_id, CASE WHEN d.kind='agent' THEN d.id END,
        CASE WHEN d.kind='user' THEN d.id END, CASE WHEN d.kind='team' THEN d.id END, d.can_write)

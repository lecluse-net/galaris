-- The revision check has locked this policy. Bound both sides of the diff
-- to this share, even when removing the final recipient.
WITH existing AS (
    SELECT id, can_write, coalesce(agent_id,user_id,team_id) AS recipient,
           CASE WHEN agent_id IS NOT NULL THEN 'agent'
                WHEN user_id IS NOT NULL THEN 'user' ELSE 'team' END AS kind
    FROM public.share_grants WHERE share_id=$1
), delta AS (
    SELECT g.id, w.kind, w.recipient, w.can_write
    FROM existing g FULL JOIN (
        SELECT kind,id AS recipient,can_write
        FROM jsonb_to_recordset($2::jsonb) AS wanted(kind text,id integer,can_write boolean)
    ) w USING (kind,recipient)
    WHERE g.can_write IS DISTINCT FROM w.can_write
)
MERGE INTO public.share_grants g USING delta d ON g.id=d.id
WHEN MATCHED AND d.kind IS NULL THEN DELETE
WHEN MATCHED THEN UPDATE SET can_write=d.can_write
WHEN NOT MATCHED THEN
    INSERT (id,share_id,agent_id,user_id,team_id,can_write)
    VALUES (gen_random_uuid(),$1,
            CASE WHEN d.kind='agent' THEN d.recipient END,
            CASE WHEN d.kind='user' THEN d.recipient END,
            CASE WHEN d.kind='team' THEN d.recipient END,d.can_write)

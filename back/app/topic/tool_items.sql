, requested AS MATERIALIZED (
    SELECT * FROM candidates WHERE $7::uuid[] IS NULL OR item_id=ANY($7)
), page AS (
    SELECT * FROM requested ORDER BY created_at DESC,item_id DESC OFFSET $3 LIMIT $4
)
SELECT (SELECT count(*) FROM requested),
       coalesce(jsonb_agg(to_jsonb(page) ORDER BY created_at DESC,item_id DESC),'[]'::jsonb) FROM page

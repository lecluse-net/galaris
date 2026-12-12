WITH refs AS (
    SELECT * FROM unnest($1::text[],$2::text[]) WITH ORDINALITY AS s(kind,identity,rank)
), receipts AS (
    SELECT r.id,r.mechanism_key,r.subject_kind,r.subject_id,r.updated_at,r.prepared_payload AS payload,
           s.rank,coalesce(nullif(r.prepared_payload#>>'{diagnostics,topic_id}',''),
                  r.prepared_payload#>>'{decision,topic_id}') AS topic
    FROM refs s JOIN public.dream_receipts r ON r.subject_kind=s.kind AND r.subject_id=s.identity
    WHERE r.status='success' AND r.mechanism_key LIKE 'topic.classify_%'
), decisions AS (
    SELECT s.rank,i.id,i.resolved_at,i.metadata->'topic_payload' AS payload,
           CASE WHEN i.resolution->>'option_id'='create' THEN 'create' ELSE 'reuse' END AS action,
           CASE WHEN i.resolution->>'option_id'='create' THEN
                coalesce(nullif(i.metadata#>>'{topic_payload,diagnostics,topic_id}',''),
                    i.metadata#>>'{topic_payload,decision,topic_id}')
                WHEN starts_with(i.resolution->>'option_id','reuse:') THEN substr(i.resolution->>'option_id',7)
           END AS topic,
           CASE WHEN starts_with(i.metadata->>'idempotency_key','topic-approval:')
                THEN substr(i.metadata->>'idempotency_key',16) END AS receipt
    FROM refs s JOIN public.messenger_interactions i
        ON i.metadata->>'subject_kind'=s.kind AND i.metadata->>'subject_id'=s.identity
    WHERE i.kind='topic_creation_approval' AND i.status='RESOLVED'
), confirmed AS (
    SELECT *,CASE WHEN pg_input_is_valid(receipt,'uuid') THEN receipt::uuid END AS receipt_id
    FROM decisions WHERE CASE WHEN pg_input_is_valid(topic,'uuid') THEN topic::uuid END=$3
    ORDER BY rank,resolved_at DESC,id LIMIT 1
), automatic AS (
    SELECT * FROM receipts WHERE NOT EXISTS (SELECT FROM confirmed)
        AND CASE WHEN pg_input_is_valid(topic,'uuid') THEN topic::uuid END=$3
    ORDER BY rank,updated_at DESC,id LIMIT 1
)
SELECT c.receipt_id,r.mechanism_key,r.subject_kind,r.subject_id,c.resolved_at AS decided_at,c.action,c.payload
FROM confirmed c LEFT JOIN receipts r ON r.id=c.receipt_id
UNION ALL
SELECT id,mechanism_key,subject_kind,subject_id,updated_at,NULL::text,payload FROM automatic

-- Claim a folder only if there is no document claim, including a lost
-- insertion race. Keep the historical identity for nullable timestamps.
WITH document AS (
    SELECT m.id,stamp.subject FROM public.memory_items m
    CROSS JOIN LATERAL (
        SELECT concat('document:',m.id,':',m.lock_version,':',
                      to_char(statement_timestamp() AT TIME ZONE 'UTC','YYYY-MM-DD')) AS subject
    ) stamp
    WHERE m.deleted_at IS NULL AND m.node_kind='document'
      AND NOT EXISTS(SELECT FROM public.dream_receipts r
                     WHERE r.mechanism_key=$1 AND r.subject_id=stamp.subject)
    ORDER BY m.id LIMIT 1 FOR UPDATE OF m SKIP LOCKED
), claimed_document AS (
    INSERT INTO public.dream_receipts
        (id,mechanism_key,subject_kind,subject_id,attempts,lease_token,lease_owner,lease_expires_at,prepared_payload)
    SELECT gen_random_uuid(),$1,'document',subject,1,$2,'rust:dream',
           clock_timestamp()+make_interval(secs=>$3::integer),jsonb_build_object('identity',id)
    FROM document ON CONFLICT DO NOTHING
    RETURNING id,lease_token,mechanism_key,subject_kind,subject_id,prepared_payload
), folder AS (
    SELECT t.id,stamp.subject FROM public.document_tags t
    CROSS JOIN LATERAL (
        SELECT concat('folder:',t.id,':',t.updated_at,':',
                      to_char(statement_timestamp() AT TIME ZONE 'UTC','YYYY-MM-DD')) AS subject
    ) stamp
    WHERE NOT EXISTS (SELECT FROM claimed_document) AND t.deleted_at IS NULL
      AND NOT EXISTS(SELECT FROM public.dream_receipts r
                     WHERE r.mechanism_key=$1 AND r.subject_id=stamp.subject)
    ORDER BY t.id LIMIT 1 FOR UPDATE OF t SKIP LOCKED
), claimed_folder AS (
    INSERT INTO public.dream_receipts
        (id,mechanism_key,subject_kind,subject_id,attempts,lease_token,lease_owner,lease_expires_at,prepared_payload)
    SELECT gen_random_uuid(),$1,'folder',subject,1,$2,'rust:dream',
           clock_timestamp()+make_interval(secs=>$3::integer),jsonb_build_object('identity',id)
    FROM folder ON CONFLICT DO NOTHING
    RETURNING id,lease_token,mechanism_key,subject_kind,subject_id,prepared_payload
), queued AS (
    -- The daily pass also consumes pending requests. A placement or sharing
    -- change can arrive after that pass without changing the source version.
    SELECT q.*, concat(kind,':',identity,':projection:',job) AS subject
    FROM ({projections}) q
    WHERE NOT EXISTS (SELECT FROM claimed_document)
      AND NOT EXISTS (SELECT FROM claimed_folder)
      -- Wait for the Document companion. A deleted source is a valid no-op.
      AND (kind='folder'
           OR EXISTS (SELECT FROM public.memory_items m WHERE m.id=q.identity
                      AND m.node_kind='document' AND m.deleted_at IS NULL)
           OR NOT EXISTS (SELECT FROM public.documents d WHERE d.id=q.identity AND d.deleted_at IS NULL))
), claimed_request AS (
    INSERT INTO public.dream_receipts
        (id,mechanism_key,subject_kind,subject_id,attempts,lease_token,lease_owner,lease_expires_at,prepared_payload)
    SELECT gen_random_uuid(),$1,kind,subject,1,$2,'rust:dream',
           clock_timestamp()+make_interval(secs=>$3::integer),jsonb_build_object('identity',identity)
    FROM queued q
    WHERE NOT EXISTS (SELECT FROM public.dream_receipts r WHERE r.mechanism_key=$1
                      AND r.subject_kind=q.kind AND (r.subject_id=q.subject OR
                          (r.status='retry' AND r.prepared_payload->>'identity'=q.identity::text)))
    ORDER BY available_at,job LIMIT 1
    ON CONFLICT DO NOTHING
    RETURNING id,lease_token,mechanism_key,subject_kind,subject_id,prepared_payload
)
SELECT * FROM claimed_document
UNION ALL SELECT * FROM claimed_folder
UNION ALL SELECT * FROM claimed_request

-- Summaries and topics wait for the initial quiet period and the revision
-- checkpoint. A topic receipt uses the content revision for non-Data formats.
WITH settled AS (
    SELECT d.document_format = 'data' AS dataset, d.summary_pending, d.topic_id,
           concat(d.id, ':', d.lock_version) AS summary_subject,
           concat(d.id, ':', CASE WHEN d.document_format = 'data' THEN d.lock_version ELSE d.revision END,
                  ':', coalesce(d.updated_at, d.created_at)) AS topic_subject
    FROM public.documents d
    WHERE d.deleted_at IS NULL AND d.document_format IN ('text', 'mindmap', 'data')
      AND (d.summary_pending OR d.topic_id IS NULL)
      AND d.created_at <= statement_timestamp() - interval '5 minutes'
      AND NOT EXISTS (
          SELECT FROM public.document_automation_jobs j
          WHERE j.idempotency_key = concat('document_revision:', d.id) AND j.status <> 'success'
      )
)
SELECT
    count(*) FILTER (WHERE NOT dataset AND summary_pending AND summary_subject NOT IN (
        SELECT subject_id FROM public.dream_receipts WHERE mechanism_key = 'resource.summarize_document'
    )),
    count(*) FILTER (WHERE dataset AND summary_pending AND summary_subject NOT IN (
        SELECT subject_id FROM public.dream_receipts WHERE mechanism_key = 'resource.summarize_dataset'
    )),
    -- Index maintenance does not wait for revision batching. Only a complete
    -- generation matching every indexing input and vector dimension is current.
    (SELECT count(*) FROM public.documents d
     WHERE $1::text IS NOT NULL AND d.deleted_at IS NULL AND d.document_format = 'data'
       AND concat(d.id, ':', d.lock_version, ':', $1::text) NOT IN (
           SELECT subject_id FROM public.dream_receipts WHERE mechanism_key = 'resource.index_dataset'
       )
       AND NOT EXISTS (
           SELECT FROM public.dataset_search_indexes i
           WHERE i.dataset_id = d.id AND i.model_key = $1 AND i.index_version = 1
             AND i.source_revision = d.revision AND i.source_title = d.title
             AND i.source_keywords = d.keywords AND i.source_summary = coalesce(d.summary_content, '')
             AND (SELECT count(*) = i.chunk_count AND bool_and(public.vector_dims(c.embedding) = i.dimensions)
                  FROM public.dataset_search_chunks c WHERE c.index_id = i.id)
       )),
    count(*) FILTER (WHERE NOT dataset AND topic_id IS NULL AND topic_subject NOT IN (
        SELECT subject_id FROM public.dream_receipts
        WHERE mechanism_key = 'topic.classify_document' AND subject_kind = 'document'
    )),
    count(*) FILTER (WHERE dataset AND topic_id IS NULL AND topic_subject NOT IN (
        SELECT subject_id FROM public.dream_receipts
        WHERE mechanism_key = 'topic.classify_dataset' AND subject_kind = 'dataset'
    ))
FROM settled

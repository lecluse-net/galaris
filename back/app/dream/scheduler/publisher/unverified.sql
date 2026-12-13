(r.status='success' AND
 CASE WHEN jsonb_typeof(r.prepared_payload#>'{decision,operations}')='array'
      THEN jsonb_array_length(r.prepared_payload#>'{decision,operations}') ELSE 0 END > 0
 AND CASE WHEN jsonb_typeof(r.prepared_payload#>'{application,operations}')='array'
      THEN jsonb_array_length(r.prepared_payload#>'{application,operations}') ELSE -1 END
     <> CASE WHEN jsonb_typeof(r.prepared_payload#>'{decision,operations}')='array'
             THEN jsonb_array_length(r.prepared_payload#>'{decision,operations}') ELSE 0 END)

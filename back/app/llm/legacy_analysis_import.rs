//! Adopt the identity and billing of an analysis previously stored as a Process run.

use std::collections::BTreeMap;

use galaris_database::{Error, Postgres, Row, Transaction, query, query_scalar};

pub struct LegacyAnalysis<'a> {
    pub id: &'a str,
    pub agent_id: i32,
    pub task_id: Option<&'a str>,
    pub idempotency_key: Option<&'a str>,
    pub input: &'a str,
    pub checkpoint: &'a str,
    pub dispatch: &'a str,
    pub status: &'a str,
    pub output: &'a str,
    pub error: &'a str,
}

const INFERENCE_AUTHORITY: &str = "
    SELECT DISTINCT ON (origin.id) origin.id AS source, i.authority::text AS authority,
           jsonb_typeof(i.authority) = 'object' AS valid
    FROM unnest($1::text[], $2::text[]) AS origin(id, pending)
    JOIN public.llm_inferences i ON i.request->>'process_run_id' = origin.id
    ORDER BY origin.id, (i.id::text = origin.pending) DESC NULLS LAST, i.created_at, i.id";

const IMPORT: &str = "
    INSERT INTO public.llm_document_analyses (
         id, agent_id, task_id, idempotency_key, input, checkpoint,
         authority, dispatch, status, output, error, created_at, updated_at
    ) VALUES (
         $1::text::uuid, $2, $3::text::uuid, $4, $5::text::jsonb, $6::text::jsonb,
         $7::text::jsonb, $8::text::jsonb, $9, $10::text::jsonb, $11::text::jsonb,
         clock_timestamp(), clock_timestamp()
    ) ON CONFLICT (id) DO NOTHING";

pub struct ImportPlan(BTreeMap<String, String>);

impl ImportPlan {
    /// Validate the complete batch before any mutation. Use the frozen
    /// authority of the exact pending inference when it belongs to this run.
    /// Otherwise choose the first durable inference, with an explicit order
    /// where the original query used an unspecified first row. Never combine
    /// different authorities, or take authority from an unrelated run.
    pub async fn prepare(
        tx: &mut Transaction<'_, Postgres>,
        analysis_ids: &[String],
        pending: &[Option<String>],
    ) -> Result<Self, Error> {
        if analysis_ids.len() != pending.len() {
            return Err(Error::Protocol("invalid legacy analysis checkpoint cohort".into()));
        }
        let mut authority = BTreeMap::new();
        if !analysis_ids.is_empty() {
            // The former Process identity lives in JSON, not in a foreign key.
            // Fence inference writes for this brief one-time migration so no
            // paid request can appear between authority selection and rewiring.
            query("LOCK TABLE public.llm_inferences IN SHARE ROW EXCLUSIVE MODE")
                .execute(&mut **tx)
                .await?;
            let foreign_checkpoint: bool = query_scalar(
                "SELECT EXISTS(SELECT 1 FROM unnest($1::text[], $2::text[]) AS origin(id, pending)
                 JOIN public.llm_inferences i ON i.id::text=origin.pending
                 WHERE nullif(i.request->>'process_run_id','') IS NOT NULL AND i.request->>'process_run_id'<>origin.id)",
            ).bind(analysis_ids).bind(pending).fetch_one(&mut **tx).await?;
            if foreign_checkpoint {
                // A later cancellation can act on the pinned inference. Do
                // not copy a checkpoint that explicitly binds another run.
                return Err(Error::Protocol("legacy analysis checkpoint belongs to another Process run".into()));
            }
            for row in query(INFERENCE_AUTHORITY)
                .bind(analysis_ids)
                .bind(pending)
                .fetch_all(&mut **tx)
                .await?
            {
                if !row.try_get::<bool, _>("valid")? {
                    return Err(Error::Protocol("legacy inference authority is not an object".into()));
                }
                authority.insert(row.try_get("source")?, row.try_get("authority")?);
            }
        }
        Ok(Self(authority))
    }

    /// Preserve existing analysis rows, all inference and attempt identifiers,
    /// results, and physical billing. Only origin and purpose are replaced.
    pub async fn apply(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        analysis: LegacyAnalysis<'_>,
    ) -> Result<(), Error> {
        let authority = self.0.get(analysis.id).map(String::as_str).unwrap_or("{}");
        query(IMPORT)
            .bind(analysis.id)
            .bind(analysis.agent_id)
            .bind(analysis.task_id)
            .bind(analysis.idempotency_key)
            .bind(analysis.input)
            .bind(analysis.checkpoint)
            .bind(authority)
            .bind(analysis.dispatch)
            .bind(analysis.status)
            .bind(analysis.output)
            .bind(analysis.error)
            .execute(&mut **tx)
            .await?;
        query("UPDATE public.llm_inferences
               SET request = request || '{\"process_run_id\": null, \"purpose\": \"document.analysis\"}'::jsonb
               WHERE request->>'process_run_id' = $1")
            .bind(analysis.id)
            .execute(&mut **tx)
            .await?;
        query(
            "UPDATE public.llm_calls SET process_run_id = NULL, purpose = 'document.analysis',
               updated_at = clock_timestamp() WHERE process_run_id = $1::text::uuid",
        )
        .bind(analysis.id)
        .execute(&mut **tx)
        .await?;
        Ok(())
    }
}

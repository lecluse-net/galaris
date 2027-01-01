pub(in crate::app::process) const HISTORY_SELECT_DEFINITION_REVISIONS: &str = "WITH revisions AS NOT MATERIALIZED (
                 SELECT revision,created_at,author_agent_id FROM public.process_definition_revisions
                 WHERE process_id=$1 AND ($2::integer IS NULL OR revision<$2)
             ), page AS (
                 SELECT * FROM revisions ORDER BY revision DESC LIMIT $3 OFFSET $4
             )
             SELECT (SELECT count(*) FROM revisions),
                    coalesce(jsonb_agg(page ORDER BY revision DESC),'[]'::jsonb) FROM page";

pub(in crate::app::process) const COMPARISON_SELECT_DEFINITION_REVISIONS: &str = "SELECT r.revision,r.created_at,r.author_agent_id,r.bpmn_xml AS content,
                    r.bpmn_sources AS historical,d.revision AS current_revision,
                    d.bpmn_xml AS current_xml,c.bpmn_sources AS current
             FROM public.process_definition_revisions r
             JOIN public.process_definitions d ON d.id=r.process_id
             LEFT JOIN public.process_definition_revisions c
                ON c.process_id=d.id AND c.revision=d.revision
             WHERE r.process_id=$1 AND r.revision=$2::bigint";

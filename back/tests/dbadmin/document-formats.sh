# Run after the first Rust synchronization in the PostgreSQL test harness.

(
database <<'SQL' >/dev/null
BEGIN;
CREATE SCHEMA protocol_document_formats;
CREATE TABLE protocol_document_formats.workflow AS
SELECT
    '<bpmn:definitions xmlns:bpmn="http://www.omg.org/spec/BPMN/20100524/MODEL" xmlns:g="https://galaris.ai/bpmn/v1" xmlns:other="urn:fixture:other"><!-- disposition à préserver --><bpmn:process id="fixture"><bpmn:extensionElements><g:workflow label="x > y">'::text AS prefix,
    '</g:workflow><other:workflow>{"variables":[{"document_type":"foreign extension"}]}</other:workflow></bpmn:extensionElements></bpmn:process></bpmn:definitions>'::text AS suffix,
    '{
        "variables":[
            {"name":"document","type":"Document","document_type":"data"},
            {"name":"payload","type":"object","default":{"value":{"document_type":"user payload","text":"é & < >"}}}
        ],
        "nodes":[{"body":{"variables":[{"name":"nested","document_type":"process"}]}}]
    }'::jsonb AS old_graph,
    '{
        "variables":[
            {"name":"document","type":"Document","document_format":"data"},
            {"name":"payload","type":"object","default":{"value":{"document_type":"user payload","text":"é & < >"}}}
        ],
        "nodes":[{"body":{"variables":[{"name":"nested","document_format":"process"}]}}]
    }'::jsonb AS new_graph;

-- The legacy column predates the file access trigger on document_format.
-- PostgreSQL would otherwise carry its dependency over to document_type.
DROP TRIGGER refresh_file_access ON public.documents;
ALTER TABLE public.documents DROP CONSTRAINT ck_documents_format;
ALTER TABLE public.documents RENAME COLUMN document_format TO document_type;
ALTER TABLE public.documents ALTER COLUMN document_type TYPE varchar(30);
ALTER TABLE public.documents ADD CONSTRAINT ck_documents_type
    CHECK (document_type IN ('text','data','html','dataset','process','form'));

INSERT INTO public.users (id, email, hashed_password, is_active)
VALUES (910000005,'fixture-document-formats@example.invalid','synthetic',true);
INSERT INTO public.titles(label,gender) VALUES ('Fixture Document Formats Owner','X');
INSERT INTO public.agents (code,user_id,title_id,first_name,last_name)
SELECT 'fixture-document-formats', users.id, titles.id, 'Synthetic', 'Formats'
FROM public.users CROSS JOIN public.titles
WHERE users.email='fixture-document-formats@example.invalid' AND titles.label='Fixture Document Formats Owner';
INSERT INTO public.services(code,label,description,connection_schema)
VALUES ('fixture-document-formats','Fixture Document Formats','Synthetic service','{}');

CREATE TABLE protocol_document_formats.resources AS
SELECT format, md5('document-format:' || format)::uuid AS id, md5('format-share:' || format)::uuid AS share_id,
       CASE WHEN format IN ('data','dataset') THEN '{"document_type":"document content"}'
            WHEN format='process' THEN '<process id="fixture-document"/>' ELSE E'<p>Synthetic é &amp; text.</p>\r\n' END AS content,
       CASE WHEN format IN ('data','dataset') THEN 'application/json'
            WHEN format='process' THEN 'application/bpmn+xml' ELSE 'text/html' END AS media
FROM unnest(ARRAY['text','data','html','dataset','process','form']) legacy(format);
INSERT INTO public.share_configs(id,resource_kind)
SELECT share_id,'document' FROM protocol_document_formats.resources
UNION ALL SELECT md5('process-format-share')::uuid,'process';
INSERT INTO public.documents(id,title,provider_code,resource_id,content,content_hash,media_type,
    document_type,owner_agent_id,share_id,share_kind,metadata)
SELECT r.id,'Fixture Format ' || r.format,'native','fixture-document-format:' || r.format,
    r.content,encode(sha256(convert_to(r.content,'UTF8')),'hex'),r.media,r.format,a.id,
    r.share_id,'document','{"document_type":"user metadata"}'
FROM protocol_document_formats.resources r CROSS JOIN public.agents a
WHERE a.code='fixture-document-formats';
INSERT INTO public.document_revisions(id,document_id,revision,provider_code,resource_id,content,
    content_hash,content_type,media_type,title,metadata)
SELECT md5('document-format-version:' || r.format)::uuid,d.id,1,d.provider_code,d.resource_id,d.content,
    d.content_hash,d.content_type,d.media_type,d.title,d.metadata
FROM public.documents d JOIN protocol_document_formats.resources r USING(id);
INSERT INTO public.share_grants(id,share_id,user_id)
SELECT md5('experiment-format-grant:' || r.format)::uuid,r.share_id,u.id
FROM protocol_document_formats.resources r CROSS JOIN public.users u
WHERE u.email='fixture-document-formats@example.invalid';

INSERT INTO public.process_definitions(agent_id,service_id,engine_process_id,label,code,bpmn_xml,share_id,share_kind)
SELECT a.id,s.id,'fixture-formats','Fixture Formats','fixture-formats',
    w.prefix || '<![CDATA[' || w.old_graph::text || ']]>' || w.suffix,
    md5('process-format-share')::uuid,'process'
FROM protocol_document_formats.workflow w
CROSS JOIN public.agents a CROSS JOIN public.services s
WHERE a.code='fixture-document-formats' AND s.code='fixture-document-formats';
INSERT INTO public.process_definition_revisions(id,process_id,revision,bpmn_xml)
SELECT md5('process-format-revision')::uuid,id,1,bpmn_xml FROM public.process_definitions WHERE code='fixture-formats';
INSERT INTO public.process_runs(id,process_id,launcher_agent_id,engine_code,status,correlation_id,callback_token,input,launch_snapshot)
SELECT md5('process-format-run')::uuid,p.id,p.agent_id,'galaris','success','fixture-document-format-run',
    'synthetic callback','{"document_type":"user input"}',
    jsonb_build_object('definition',jsonb_build_object('xml',p.bpmn_xml,'graph',w.old_graph,'revision',1),
                       'input','{"document_type":"frozen user input"}'::jsonb,
                       'authorization_permit','{"scope":"synthetic unchanged"}'::jsonb)
FROM public.process_definitions p CROSS JOIN protocol_document_formats.workflow w WHERE p.code='fixture-formats';

CREATE TABLE protocol_document_formats.evidence AS
SELECT
    (SELECT jsonb_agg(to_jsonb(d)-'document_type' ORDER BY d.id)
       FROM public.documents d JOIN protocol_document_formats.resources q USING(id)) AS documents,
    (SELECT jsonb_agg(to_jsonb(r) ORDER BY r.id)
       FROM public.document_revisions r JOIN protocol_document_formats.resources q ON q.id=r.document_id) AS revisions,
    (SELECT jsonb_agg(to_jsonb(g) ORDER BY g.id)
       FROM public.share_grants g JOIN protocol_document_formats.resources q USING(share_id)) AS grants,
    (SELECT bpmn_xml FROM public.process_definitions WHERE code='fixture-formats') AS original_xml,
    (SELECT launch_snapshot FROM public.process_runs WHERE id=md5('process-format-run')::uuid) AS launch,
    (SELECT to_jsonb(p)-'launch_snapshot' FROM public.process_runs p WHERE id=md5('process-format-run')::uuid) AS run;

UPDATE public.process_runs SET launch_snapshot=jsonb_set(launch_snapshot,
    '{definition,graph,variables,0,document_format}', '"text"')
WHERE id=md5('process-format-run')::uuid;
COMMIT;
SQL

if document_formats_result=$(dbadmin synchronize --mode test 2>&1); then
    echo 'DbAdmin unexpectedly accepted conflicting historical Process formats.' >&2
    exit 1
fi
[[ "$document_formats_result" == *'"verdict":"fatal"'* &&
   "$document_formats_result" == *'app.process.document_format_constraints'* &&
   "$document_formats_result" == *'Conflicting persisted document format constraints'* ]]
test "$(database -c "SELECT EXISTS(SELECT FROM pg_attribute WHERE attrelid='public.documents'::regclass
    AND attname='document_type' AND NOT attisdropped)
    AND NOT EXISTS(SELECT FROM pg_attribute WHERE attrelid='public.documents'::regclass
    AND attname='document_format' AND NOT attisdropped)
    AND EXISTS(SELECT FROM pg_constraint WHERE conrelid='public.documents'::regclass AND conname='ck_documents_type')")" = t
test "$(database -c "SELECT
    (SELECT bpmn_xml FROM public.process_definitions WHERE code='fixture-formats') = original_xml
    AND (SELECT bpmn_xml FROM public.process_definition_revisions WHERE id=md5('process-format-revision')::uuid) = original_xml
    AND (SELECT launch_snapshot FROM public.process_runs WHERE id=md5('process-format-run')::uuid)
        = jsonb_set(launch,'{definition,graph,variables,0,document_format}','\"text\"')
    FROM protocol_document_formats.evidence")" = t

database -c "UPDATE public.process_runs SET launch_snapshot=e.launch
    FROM protocol_document_formats.evidence e WHERE id=md5('process-format-run')::uuid" >/dev/null
document_formats_result=$(dbadmin synchronize --mode test)
[[ "$document_formats_result" == *'"verdict":"converged"'* &&
   "$document_formats_result" == *'"key":"app.document.format_column","phase":"after_expand","status":"applied"'* &&
   "$document_formats_result" == *'"key":"app.process.document_format_constraints","phase":"after_dataset","status":"applied"'* ]]

test "$(database -c "SELECT EXISTS(SELECT FROM pg_trigger t JOIN pg_attribute a
    ON a.attrelid=t.tgrelid AND a.attnum=ANY(t.tgattr)
    WHERE t.tgrelid='public.documents'::regclass AND t.tgname='refresh_file_access'
      AND t.tgenabled='O' AND a.attname='document_format' AND NOT a.attisdropped)
    AND NOT EXISTS(SELECT FROM pg_attribute WHERE attrelid='public.documents'::regclass
    AND attname='document_type' AND NOT attisdropped)
    AND NOT EXISTS(SELECT FROM pg_constraint WHERE conrelid='public.documents'::regclass AND conname='ck_documents_type')")" = t
test "$(database -c "SELECT string_agg(q.format || ':' || d.document_format, ',' ORDER BY q.format)
    FROM public.documents d JOIN protocol_document_formats.resources q USING(id)")" = \
    'data:data,dataset:data,form:text,html:text,process:process,text:text'
test "$(database -c "SELECT
    (SELECT jsonb_agg(to_jsonb(d)-'document_format' ORDER BY d.id)
       FROM public.documents d JOIN protocol_document_formats.resources q USING(id)) = documents
    AND (SELECT jsonb_agg(to_jsonb(r) ORDER BY r.id)
       FROM public.document_revisions r JOIN protocol_document_formats.resources q ON q.id=r.document_id) = revisions
    AND (SELECT jsonb_agg(to_jsonb(g) ORDER BY g.id)
       FROM public.share_grants g JOIN protocol_document_formats.resources q USING(share_id)) = grants
    AND (SELECT to_jsonb(p)-'launch_snapshot' FROM public.process_runs p WHERE id=md5('process-format-run')::uuid) = run
    FROM protocol_document_formats.evidence")" = t
test "$(database -c "SELECT starts_with(p.bpmn_xml,w.prefix) AND right(p.bpmn_xml,length(w.suffix))=w.suffix
    AND payload.body::jsonb=w.new_graph AND r.bpmn_xml=p.bpmn_xml
    AND x.launch_snapshot->'definition'->'graph'=w.new_graph
    AND x.launch_snapshot->'definition'->>'xml'=p.bpmn_xml
    AND x.launch_snapshot->'definition'->'revision'=e.launch->'definition'->'revision'
    AND x.launch_snapshot-'definition'=e.launch-'definition'
    FROM protocol_document_formats.workflow w CROSS JOIN protocol_document_formats.evidence e
    CROSS JOIN public.process_definitions p CROSS JOIN public.process_definition_revisions r
    CROSS JOIN public.process_runs x
    CROSS JOIN XMLTABLE(XMLNAMESPACES('https://galaris.ai/bpmn/v1' AS g),
        '//g:workflow' PASSING XMLPARSE(DOCUMENT p.bpmn_xml) COLUMNS body text PATH 'text()') payload
    WHERE p.code='fixture-formats' AND r.id=md5('process-format-revision')::uuid
      AND x.id=md5('process-format-run')::uuid")" = t
test "$(database -c "SELECT string_agg(checksum, ',' ORDER BY key) FROM public.dbadmin_actions
    WHERE key IN ('app.document.format_column','app.process.document_format_constraints')")" = \
    'document-format-from-original-column-v1,rename-only-document-format-constraints-v1'

document_formats_replay_snapshot() {
    database -c "SELECT jsonb_build_object(
        'documents',(SELECT jsonb_agg(to_jsonb(d) ORDER BY d.id)
            FROM public.documents d JOIN protocol_document_formats.resources q USING(id)),
        'revisions',(SELECT jsonb_agg(to_jsonb(r) ORDER BY r.id)
            FROM public.document_revisions r JOIN protocol_document_formats.resources q ON q.id=r.document_id),
        'grants',(SELECT jsonb_agg(to_jsonb(g) ORDER BY g.id)
            FROM public.share_grants g JOIN protocol_document_formats.resources q USING(share_id)),
        'definition',(SELECT to_jsonb(p) FROM public.process_definitions p WHERE p.code='fixture-formats'),
        'process_revision',(SELECT to_jsonb(r) FROM public.process_definition_revisions r
            WHERE r.id=md5('process-format-revision')::uuid),
        'run',(SELECT to_jsonb(x) FROM public.process_runs x WHERE x.id=md5('process-format-run')::uuid),
        'journal',(SELECT jsonb_agg(to_jsonb(a) ORDER BY a.key) FROM public.dbadmin_actions a
            WHERE a.key IN ('app.document.format_column','app.process.document_format_constraints'))
    )"
}
document_formats_before_replay=$(document_formats_replay_snapshot)
document_formats_result=$(dbadmin synchronize --mode test)
# Unrelated modules can report a check as already satisfied without writing.
[[ "$document_formats_result" == *'"verdict":"converged"'* &&
   "$document_formats_result" == *'"schema_changed":false'* &&
   "$document_formats_result" != *'"status":"applied"'* &&
   "$document_formats_result" != *'"key":"app.document.format_column"'* &&
   "$document_formats_result" != *'"key":"app.process.document_format_constraints"'* ]]
test "$(document_formats_replay_snapshot)" = "$document_formats_before_replay"

database <<'SQL' >/dev/null
BEGIN;
INSERT INTO public.work (id, label, ai, cost)
VALUES (md5('fixture-document-provenance')::uuid, 'Fixture document provenance', false, 0);
UPDATE public.document_revisions SET work_id=md5('fixture-document-provenance')::uuid
WHERE id=md5('document-format-version:text')::uuid;
INSERT INTO public.document_sources (id, document_id, work_id, source_kind, source_ref)
SELECT md5('fixture-document-source')::uuid, id, md5('fixture-document-provenance')::uuid,
       'work', 'work:' || md5('fixture-document-provenance')::uuid
FROM protocol_document_formats.resources WHERE format='text';

DELETE FROM public.work WHERE id=md5('fixture-document-provenance')::uuid;
DO $$ BEGIN
    IF EXISTS (SELECT FROM public.document_sources WHERE id=md5('fixture-document-source')::uuid)
       OR NOT EXISTS (SELECT FROM public.document_revisions
            WHERE id=md5('document-format-version:text')::uuid AND work_id IS NULL) THEN
        RAISE EXCEPTION 'Work removal must cascade provenance without removing document revisions';
    END IF;
END $$;
ROLLBACK;
SQL

database <<'SQL' >/dev/null
DELETE FROM public.process_runs WHERE id=md5('process-format-run')::uuid;
DELETE FROM public.process_definitions WHERE code='fixture-formats';
DELETE FROM public.documents WHERE id IN (SELECT id FROM protocol_document_formats.resources);
DELETE FROM public.share_configs WHERE id IN (SELECT share_id FROM protocol_document_formats.resources)
    OR id=md5('process-format-share')::uuid;
-- Synchronization also provisions system connections for the fixture owner.
DELETE FROM public.connections WHERE agent_id=(SELECT id FROM public.agents WHERE code='fixture-document-formats');
DELETE FROM public.agents WHERE code='fixture-document-formats';
DELETE FROM public.titles WHERE label='Fixture Document Formats Owner';
DELETE FROM public.users WHERE email='fixture-document-formats@example.invalid';
DELETE FROM public.services WHERE code='fixture-document-formats';
DROP SCHEMA protocol_document_formats CASCADE;
SQL
echo 'PostgreSQL legacy Document formats and Process contracts converge with byte-preserved content, history, sharing, and rollback.'
)

-- The Rust candidate supports folder reads, not creation. Set up both private
-- folders and the original placement before the reader opens the application.
BEGIN;

SELECT id AS human FROM users WHERE email='native-chat-browser@example.com' AND is_active \gset
SELECT id AS agent FROM agents WHERE code='synthetic-document-navigation-editor' \gset
\set parent 'd99d5a77-1d3b-4ada-8c8a-6b9c0500a001'
\set child 'd99d5a77-1d3b-4ada-8c8a-6b9c0500a002'
\set doc 'd99d5a77-1d3b-4ada-8c8a-6b9c0500a003'
\set markup '<p>La note synthétique du cap reste privée.</p>'

INSERT INTO share_configs(id,resource_kind,created_by) VALUES (gen_random_uuid(),'document',:'human') RETURNING id AS parent_share \gset
INSERT INTO share_configs(id,resource_kind,created_by) VALUES (gen_random_uuid(),'document',:'human') RETURNING id AS child_share \gset
INSERT INTO share_configs(id,resource_kind,created_by) VALUES (gen_random_uuid(),'document',:'human') RETURNING id AS doc_share \gset

INSERT INTO document_tags(id,user_id,parent_id,name,icon,share_id,share_kind,created_by)
VALUES (:'parent',:'human',NULL,'Archives boréales privées','folder:blue',:'parent_share','document',:'human'),
       (:'child',:'human',:'parent','Relevés du cap','folder:blue',:'child_share','document',:'human');

INSERT INTO documents(id,title,provider_code,resource_id,content,content_hash,size_bytes,content_profile_version,owner_agent_id,share_id,share_kind,created_by)
VALUES (:'doc','Rapport sous scellé','native',:'doc',:'markup',encode(sha256(convert_to(:'markup','UTF8')),'hex'),
        octet_length(:'markup'),1,:'agent',:'doc_share','document',:'human');
INSERT INTO document_revisions(id,document_id,revision,provider_code,resource_id,content,content_hash,document_content_version,
                               content_type,media_type,content_profile_version,title,author_agent_id)
SELECT gen_random_uuid(),id,revision,provider_code,resource_id,content,content_hash,true,
       content_type,media_type,content_profile_version,title,owner_agent_id
FROM documents WHERE id=:'doc';
INSERT INTO share_effective_access(share_id,agent_id,user_id,can_write)
VALUES (:'parent_share',NULL,:'human',true), (:'child_share',NULL,:'human',true), (:'doc_share',:'agent',NULL,true);
INSERT INTO document_tag_assignments(id,tag_id,document_id) VALUES (gen_random_uuid(),:'child',:'doc');

COMMIT;

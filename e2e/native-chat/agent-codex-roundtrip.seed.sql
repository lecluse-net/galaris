BEGIN;

-- Keep the real blocker check active for both saved preferences. The enabled
-- catalogue entry is not an assignment and does not provision any runtime.
INSERT INTO role_privileges (role_id,privilege_id)
SELECT r.id,p.id FROM roles r CROSS JOIN privileges p
WHERE r.code='native-browser-agent-editor' AND p.code='TASK_EDIT';
INSERT INTO params(name,value) VALUES ('harness.codex.enabled','true')
ON CONFLICT(name) DO UPDATE SET value=excluded.value;

COMMIT;

WITH runs AS (
    SELECT r.id, r.status FROM process_runs r
    JOIN process_definitions d ON d.id = r.process_id
    WHERE d.code = 'synthetic_browser_binary_process'
), choices AS (
    SELECT i.id, i.status FROM messenger_interactions i
    JOIN runs r ON i.metadata->>'run_id' = r.id::text
), nodes AS (
    SELECT n.id, n.node_key, n.status FROM process_node_runs n JOIN runs r ON r.id = n.run_id
), decision AS (
    SELECT a.status, a.receipt FROM process_node_attempts a
    JOIN nodes n ON n.id = a.node_run_id WHERE n.node_key = 'confirmation'
)
SELECT
    (SELECT count(*) FROM runs),
    (SELECT count(*) FROM runs WHERE status = 'success'),
    (SELECT count(*) FROM choices),
    (SELECT count(*) FROM choices WHERE status = 'RESOLVED'),
    (SELECT count(*) FROM messenger_messages m JOIN choices c ON m.remote_message_id = 'interaction:' || c.id || ':answer'),
    (SELECT count(*) FROM decision),
    (SELECT count(*) FROM decision WHERE status = 'completed' AND receipt = '{"decision":{"type":"bool","value":true}}'::jsonb),
    (SELECT count(*) FROM nodes WHERE node_key = 'accept' AND status = 'success'),
    (SELECT count(*) FROM nodes WHERE node_key = 'decline');

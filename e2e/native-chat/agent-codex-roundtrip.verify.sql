DO $$
DECLARE
    saved agents%ROWTYPE;
BEGIN
    SELECT * INTO STRICT saved FROM agents WHERE code='synthetic-browser-harness-keeper';
    IF saved.first_name <> 'Restored' OR saved.last_name <> 'Harness Keeper'
        OR saved.agent_driver <> 'internal' OR saved.task_harness_id IS NOT NULL
        OR saved.updated_by IS DISTINCT FROM saved.user_id OR saved.deleted_at IS NOT NULL THEN
        RAISE EXCEPTION 'The final native Agent profile or internal Harness preference was not preserved';
    END IF;
    IF EXISTS (SELECT FROM agent_harnesses WHERE agent_id=saved.id)
        OR EXISTS (SELECT FROM tasks WHERE agent_id=saved.id) THEN
        RAISE EXCEPTION 'The round trip unexpectedly left a Harness assignment or started a Task';
    END IF;
END $$;

SELECT 'Agent edit persisted with internal Harness restored; no assignment or Task was left behind.';

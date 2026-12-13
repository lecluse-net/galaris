-- The Python worker indiscriminately claims the public automation queue.
-- Keeping these Rust-only intents outside the Python DbAdmin public target
-- also preserves the work across a Python rollback/reconvergence.
CREATE SCHEMA IF NOT EXISTS galaris_memory_runtime;
REVOKE ALL ON SCHEMA galaris_memory_runtime FROM PUBLIC;

CREATE TABLE IF NOT EXISTS galaris_memory_runtime.storage_cleanup (
    id uuid PRIMARY KEY,
    kind varchar(50) NOT NULL CHECK (kind IN ('legacy_memory_forget','retired_memory_file_purge')),
    resource_ref uuid NOT NULL,
    status varchar(12) NOT NULL DEFAULT 'pending'
      CHECK (status IN ('pending','running','success','abandoned')),
    attempts integer NOT NULL DEFAULT 0 CHECK (attempts BETWEEN 0 AND 8),
    available_at timestamptz NOT NULL DEFAULT now(),
    locked_at timestamptz,
    outcome varchar(12) CHECK (outcome IN ('removed','absent','retained','deferred','abandoned')),
    last_error text,
    updated_at timestamptz NOT NULL DEFAULT now(),
    UNIQUE (kind,resource_ref),
    CHECK ((status = 'running') = (locked_at IS NOT NULL))
);

REVOKE ALL ON galaris_memory_runtime.storage_cleanup FROM PUBLIC;
CREATE INDEX IF NOT EXISTS ix_storage_cleanup_pending
  ON galaris_memory_runtime.storage_cleanup (kind,available_at,id) WHERE status = 'pending';
CREATE INDEX IF NOT EXISTS ix_storage_cleanup_running
  ON galaris_memory_runtime.storage_cleanup (kind,locked_at,id) WHERE status = 'running';

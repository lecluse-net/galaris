CREATE TABLE dbadmin_runs (
	id UUID NOT NULL,
	mode VARCHAR(20) NOT NULL,
	verdict VARCHAR(20) NOT NULL,
	scope_fingerprint VARCHAR(64) NOT NULL,
	target_fingerprint VARCHAR(64) NOT NULL,
	started_at TIMESTAMP WITH TIME ZONE NOT NULL,
	finished_at TIMESTAMP WITH TIME ZONE NOT NULL,
	summary JSONB NOT NULL,
	created_at TIMESTAMP WITH TIME ZONE DEFAULT now() NOT NULL,
	PRIMARY KEY (id)
);
CREATE INDEX ix_dbadmin_runs_mode ON dbadmin_runs (mode);
CREATE INDEX ix_dbadmin_runs_verdict ON dbadmin_runs (verdict);

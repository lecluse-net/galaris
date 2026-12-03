CREATE TABLE dbadmin_issues (
	id SERIAL NOT NULL,
	run_id UUID NOT NULL,
	phase VARCHAR(40) NOT NULL,
	object_name VARCHAR(255),
	fatal BOOLEAN NOT NULL,
	message TEXT NOT NULL,
	created_at TIMESTAMP WITH TIME ZONE DEFAULT now() NOT NULL,
	PRIMARY KEY (id),
	FOREIGN KEY(run_id) REFERENCES dbadmin_runs (id) ON DELETE CASCADE
);
CREATE INDEX ix_dbadmin_issues_run_id ON dbadmin_issues (run_id);
CREATE INDEX ix_dbadmin_issues_run_fatal ON dbadmin_issues (run_id, fatal);

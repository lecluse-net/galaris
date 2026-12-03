CREATE TABLE dbadmin_actions (
	key VARCHAR(200) NOT NULL,
	phase VARCHAR(40) NOT NULL,
	checksum VARCHAR(64) NOT NULL,
	status VARCHAR(30) NOT NULL,
	attempts INTEGER DEFAULT '0' NOT NULL,
	last_error TEXT,
	started_at TIMESTAMP WITH TIME ZONE,
	finished_at TIMESTAMP WITH TIME ZONE,
	updated_at TIMESTAMP WITH TIME ZONE DEFAULT now() NOT NULL,
	PRIMARY KEY (key)
);
CREATE INDEX ix_dbadmin_actions_status ON dbadmin_actions (status);

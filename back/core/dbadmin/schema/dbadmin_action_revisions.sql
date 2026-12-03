CREATE TABLE dbadmin_action_revisions (
	id SERIAL NOT NULL,
	action_key VARCHAR(200) NOT NULL,
	checksum VARCHAR(64) NOT NULL,
	required BOOLEAN NOT NULL,
	PRIMARY KEY (id),
	UNIQUE (action_key, checksum),
	FOREIGN KEY(action_key) REFERENCES dbadmin_actions (key) ON DELETE CASCADE
);

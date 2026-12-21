use sqlx::PgConnection;
use uuid::Uuid;

use super::legacy_task_admissions;

use crate::core::dbadmin::{
    DbAdminError,
    module_actions::{ModuleAction, Phase},
    schema_projection::{ArchiveLegacy, LegacyShape},
};

const FEEDS: &str = "calendar_feeds";
const TRIGGERS: &str = "calendar_triggers";
const LEGACY_CONTEXT: &str = "Calendar 0.3.1 upgrade";
const FEED_COLUMNS: &[(&str, &str)] = &[
    ("access_mode", "character varying(16)"),
    ("action_instructions", "text"),
    ("action_kind", "character varying(16)"),
    ("cached_ical_encrypted", "text"),
    ("process_workflow_id", "character varying(255)"),
    ("trigger_on_alarm", "boolean"),
    ("trigger_on_start", "boolean"),
];
const TRIGGER_COLUMNS: &[(&str, &str)] = &[
    ("id", "uuid"),
    ("calendar_id", "integer"),
    ("fingerprint", "character varying(64)"),
    ("trigger_kind", "character varying(16)"),
    ("event_uid", "character varying(255)"),
    ("occurrence_at", "timestamp with time zone"),
    ("task_id", "uuid"),
    ("process_run_id", "uuid"),
    ("status", "character varying(16)"),
    ("error_message", "character varying(500)"),
    ("dispatch_encrypted", "text"),
    ("lease_token", "uuid"),
    ("lease_expires_at", "timestamp with time zone"),
    ("created_at", "timestamp with time zone"),
    ("completed_at", "timestamp with time zone"),
];
// Compare the deparsed catalogue definitions. The released Atlas build
// distributes the varchar-array cast over its elements. Creating the same
// historical schema directly through SQLAlchemy leaves the array cast intact.
const FEED_CONSTRAINTS: &[(&str, &[&str])] = &[
    (
        "calendar_feeds_connection_id_fkey",
        &["FOREIGN KEY (connection_id) REFERENCES connections(id) ON DELETE CASCADE"],
    ),
    (
        "calendar_feeds_created_by_fkey",
        &["FOREIGN KEY (created_by) REFERENCES users(id) ON DELETE SET NULL"],
    ),
    (
        "calendar_feeds_deleted_by_fkey",
        &["FOREIGN KEY (deleted_by) REFERENCES users(id) ON DELETE SET NULL"],
    ),
    ("calendar_feeds_pkey", &["PRIMARY KEY (id)"]),
    (
        "calendar_feeds_updated_by_fkey",
        &["FOREIGN KEY (updated_by) REFERENCES users(id) ON DELETE SET NULL"],
    ),
    (
        "ck_calendar_feed_access_mode",
        &[
            "CHECK (((access_mode)::text = ANY (ARRAY[('read'::character varying)::text, ('write'::character varying)::text])))",
            "CHECK (((access_mode)::text = ANY ((ARRAY['read'::character varying, 'write'::character varying])::text[])))",
        ],
    ),
    (
        "ck_calendar_feed_action_kind",
        &[
            "CHECK (((action_kind)::text = ANY (ARRAY[('task'::character varying)::text, ('process'::character varying)::text])))",
            "CHECK (((action_kind)::text = ANY ((ARRAY['task'::character varying, 'process'::character varying])::text[])))",
        ],
    ),
    (
        "ck_calendar_feed_process_target",
        &[
            "CHECK ((((action_kind)::text <> 'process'::text) OR (process_workflow_id IS NOT NULL)))",
        ],
    ),
];
const FEED_INDEXES: &[(&str, &str)] = &[
    (
        "ix_calendar_feeds_active",
        "CREATE INDEX ix_calendar_feeds_active ON public.calendar_feeds USING btree (active)",
    ),
    (
        "ix_calendar_feeds_due",
        "CREATE INDEX ix_calendar_feeds_due ON public.calendar_feeds USING btree (active, last_checked_at)",
    ),
];
const TRIGGER_CONSTRAINTS: &[(&str, &[&str])] = &[
    (
        "calendar_triggers_calendar_id_fkey",
        &["FOREIGN KEY (calendar_id) REFERENCES calendar_feeds(id) ON DELETE CASCADE"],
    ),
    ("calendar_triggers_pkey", &["PRIMARY KEY (id)"]),
    (
        "calendar_triggers_process_run_id_fkey",
        &["FOREIGN KEY (process_run_id) REFERENCES process_runs(id) ON DELETE SET NULL"],
    ),
    (
        "calendar_triggers_task_id_fkey",
        &["FOREIGN KEY (task_id) REFERENCES tasks(id) ON DELETE SET NULL"],
    ),
    (
        "ck_calendar_trigger_kind",
        &[
            "CHECK (((trigger_kind)::text = ANY (ARRAY[('start'::character varying)::text, ('alarm'::character varying)::text])))",
            "CHECK (((trigger_kind)::text = ANY ((ARRAY['start'::character varying, 'alarm'::character varying])::text[])))",
        ],
    ),
    (
        "ck_calendar_trigger_status",
        &[
            "CHECK (((status)::text = ANY (ARRAY[('pending'::character varying)::text, ('success'::character varying)::text, ('error'::character varying)::text])))",
            "CHECK (((status)::text = ANY ((ARRAY['pending'::character varying, 'success'::character varying, 'error'::character varying])::text[])))",
        ],
    ),
    (
        "uq_calendar_trigger_fingerprint",
        &["UNIQUE (calendar_id, fingerprint)"],
    ),
];

const FEED_SHAPE: LegacyShape = LegacyShape {
    table: FEEDS,
    columns: FEED_COLUMNS,
    exact_columns: false,
    forbidden_columns: &["source_kind", "writable", "actions_enabled"],
    constraints: FEED_CONSTRAINTS,
    indexes: FEED_INDEXES,
};

const TRIGGER_SHAPE: LegacyShape = LegacyShape {
    table: TRIGGERS,
    columns: TRIGGER_COLUMNS,
    exact_columns: true,
    forbidden_columns: &[],
    constraints: TRIGGER_CONSTRAINTS,
    indexes: &[],
};

pub(super) const ARCHIVE_PREVIEW: ArchiveLegacy = ArchiveLegacy {
    context: LEGACY_CONTEXT,
    archive_schema: "dbadmin_calendar_legacy",
    relocated: TRIGGER_SHAPE,
    current_column: "event_id",
    relocated_constraints: &[
        "calendar_triggers_calendar_id_fkey",
        "calendar_triggers_process_run_id_fkey",
        "calendar_triggers_task_id_fkey",
    ],
    retained: FEED_SHAPE,
    retired_constraints: &[
        "calendar_feeds_connection_id_fkey",
        "ck_calendar_feed_access_mode",
        "ck_calendar_feed_action_kind",
        "ck_calendar_feed_process_target",
    ],
};

pub(super) const MIGRATE_CALENDAR_031: ModuleAction = ModuleAction {
    key: "app.calendar.archive_legacy_agendas",
    phase: Phase::BeforeExpand,
    checksum: "calendar-0.3.1-read-only-feeds-and-dispatch-receipts-v2",
    compatible_checksums: &["calendar-0.3.1-read-only-feeds-and-completed-receipts-v1"],
    once_per_checksum: false,
    required: true,
    contractions: &[],
    requires_schema: &[],
    predicate: |delta| {
        FEED_COLUMNS
            .iter()
            .any(|(name, _)| delta.column_removed(FEEDS, name))
            || (!delta.table_added(TRIGGERS) && delta.column_added(TRIGGERS, "event_id"))
    },
    apply: |connection, _| Box::pin(archive_legacy(connection)),
    postcondition: |connection, _| {
        Box::pin(async move { Ok(legacy_tables(connection).await? == (false, false)) })
    },
};

async fn legacy_tables(connection: &mut PgConnection) -> Result<(bool, bool), DbAdminError> {
    Ok(sqlx::query_as(
        "SELECT EXISTS(SELECT FROM pg_attribute WHERE attrelid=to_regclass('public.calendar_feeds')
                       AND attnum > 0 AND NOT attisdropped AND attname::text=ANY($1)),
                to_regclass('public.calendar_triggers') IS NOT NULL
                   AND NOT EXISTS(SELECT FROM pg_attribute WHERE attrelid=to_regclass('public.calendar_triggers')
                                  AND attnum > 0 AND NOT attisdropped AND attname='event_id')",
    )
    .bind(names(FEED_COLUMNS))
    .fetch_one(connection)
    .await?)
}

async fn archive_legacy(connection: &mut PgConnection) -> Result<(), DbAdminError> {
    let (feeds, triggers) = legacy_tables(connection).await?;
    sqlx::query("LOCK TABLE ONLY public.calendar_feeds IN ACCESS EXCLUSIVE MODE")
        .execute(&mut *connection)
        .await?;
    if feeds {
        validate_feeds(connection).await?;
    }
    let admissions = if triggers {
        sqlx::query("LOCK TABLE ONLY public.calendar_triggers IN ACCESS EXCLUSIVE MODE")
            .execute(&mut *connection)
            .await?;
        validate_triggers(connection).await?
    } else {
        Vec::new()
    };
    let restricted: bool =
        sqlx::query_scalar("SELECT row_security_active('public.calendar_feeds'::regclass)")
            .fetch_one(&mut *connection)
            .await?;
    if restricted {
        return Err(DbAdminError::Message(
            "Calendar 0.3.1 upgrade cannot archive every calendar feed under the current row security policy",
        ));
    }
    // Both shapes and all business rows are validated under the locks before
    // any archival or schema change. An occupied archive namespace is a conflict.
    execute_statements(
        &mut *connection,
        &[
            "CREATE SCHEMA dbadmin_calendar_legacy",
            "DO $archive$
         DECLARE recipient oid;
         BEGIN
            FOR recipient IN SELECT acl.grantee
                FROM pg_namespace n, LATERAL aclexplode(n.nspacl) acl
                WHERE n.nspname='dbadmin_calendar_legacy' AND acl.grantee<>n.nspowner
            LOOP
                EXECUTE 'REVOKE ALL ON SCHEMA dbadmin_calendar_legacy FROM ' ||
                    CASE WHEN recipient=0 THEN 'PUBLIC' ELSE quote_ident(pg_get_userbyid(recipient)) END;
            END LOOP;
         END $archive$",
            "CREATE TABLE dbadmin_calendar_legacy.calendar_feeds AS TABLE public.calendar_feeds",
            "ALTER TABLE dbadmin_calendar_legacy.calendar_feeds ADD PRIMARY KEY (id)",
        ],
    )
    .await?;
    if triggers {
        execute_statements(
            &mut *connection,
            &[
                "ALTER TABLE public.calendar_triggers SET SCHEMA dbadmin_calendar_legacy",
                "ALTER TABLE dbadmin_calendar_legacy.calendar_triggers
                DROP CONSTRAINT calendar_triggers_calendar_id_fkey RESTRICT,
                DROP CONSTRAINT calendar_triggers_process_run_id_fkey RESTRICT,
                DROP CONSTRAINT calendar_triggers_task_id_fkey RESTRICT,
                ADD FOREIGN KEY (calendar_id) REFERENCES dbadmin_calendar_legacy.calendar_feeds(id)",
            ],
        )
        .await?;
        legacy_task_admissions::record(connection, &admissions).await?;
    }
    if feeds {
        execute_statements(
            connection,
            &[
                "DROP INDEX public.ix_calendar_feeds_active RESTRICT",
                "DROP INDEX public.ix_calendar_feeds_due RESTRICT",
                "ALTER TABLE public.calendar_feeds
                DROP CONSTRAINT calendar_feeds_connection_id_fkey RESTRICT,
                DROP CONSTRAINT ck_calendar_feed_access_mode RESTRICT,
                DROP CONSTRAINT ck_calendar_feed_action_kind RESTRICT,
                DROP CONSTRAINT ck_calendar_feed_process_target RESTRICT,
                DROP COLUMN access_mode RESTRICT,
                DROP COLUMN action_instructions RESTRICT,
                DROP COLUMN action_kind RESTRICT,
                DROP COLUMN cached_ical_encrypted RESTRICT,
                DROP COLUMN process_workflow_id RESTRICT,
                DROP COLUMN trigger_on_alarm RESTRICT,
                DROP COLUMN trigger_on_start RESTRICT,
                ADD COLUMN actions_enabled boolean NOT NULL DEFAULT false",
                "ALTER TABLE public.calendar_feeds ALTER COLUMN actions_enabled SET DEFAULT true",
            ],
        )
        .await?;
    }
    Ok(())
}

async fn execute_statements(
    connection: &mut PgConnection,
    statements: &[&str],
) -> Result<(), DbAdminError> {
    for statement in statements {
        sqlx::query(statement).execute(&mut *connection).await?;
    }
    Ok(())
}

async fn validate_feeds(connection: &mut PgConnection) -> Result<(), DbAdminError> {
    FEED_SHAPE.validate(connection, LEGACY_CONTEXT).await?;
    // PostgreSQL 18+ records each column's own NOT NULL in pg_constraint.
    // It retires with that column, just like its default.
    let dependency: Option<String> = sqlx::query_scalar(
        "SELECT pg_describe_object(d.classid,d.objid,d.objsubid)
         FROM pg_depend d JOIN pg_attribute a ON a.attrelid=d.refobjid AND a.attnum=d.refobjsubid
         WHERE d.refclassid='pg_class'::regclass AND d.refobjid='public.calendar_feeds'::regclass
           AND a.attname::text=ANY($1)
           AND NOT EXISTS (SELECT FROM pg_attrdef p WHERE d.classid='pg_attrdef'::regclass
                           AND d.objid=p.oid AND p.adrelid=a.attrelid AND p.adnum=a.attnum)
           AND NOT EXISTS (SELECT FROM pg_constraint c WHERE d.classid='pg_constraint'::regclass
                           AND d.objid=c.oid AND c.conrelid=a.attrelid
                           AND (c.conname::text=ANY($2)
                                OR (c.contype='n' AND c.conkey=ARRAY[a.attnum])))
         ORDER BY d.classid,d.objid,d.objsubid LIMIT 1",
    )
    .bind(names(FEED_COLUMNS))
    .bind(names(FEED_CONSTRAINTS))
    .fetch_optional(&mut *connection)
    .await?;
    if let Some(dependency) = dependency {
        return Err(DbAdminError::Plan(format!(
            "Calendar 0.3.1 upgrade cannot retire columns used by {dependency}"
        )));
    }
    let (write, actions): (i64, i64) = sqlx::query_as(
        "SELECT count(*) FILTER (WHERE access_mode IS DISTINCT FROM 'read'),
                count(*) FILTER (WHERE trigger_on_start IS DISTINCT FROM false
                    OR trigger_on_alarm IS DISTINCT FROM false OR action_kind IS DISTINCT FROM 'task'
                    OR process_workflow_id IS NOT NULL OR nullif(btrim(action_instructions),'') IS NOT NULL)
         FROM public.calendar_feeds",
    )
    .fetch_one(connection)
    .await?;
    if write != 0 || actions != 0 {
        return Err(DbAdminError::Plan(format!(
            "Calendar 0.3.1 upgrade cannot preserve write access for {write} feed(s) or automatic actions for {actions} feed(s)"
        )));
    }
    Ok(())
}

async fn validate_triggers(connection: &mut PgConnection) -> Result<Vec<(Uuid, Uuid)>, DbAdminError> {
    TRIGGER_SHAPE.validate(connection, LEGACY_CONTEXT).await?;
    let restricted: bool =
        sqlx::query_scalar("SELECT row_security_active('public.calendar_triggers'::regclass)")
            .fetch_one(&mut *connection)
            .await?;
    if restricted {
        return Err(DbAdminError::Message(
            "Calendar 0.3.1 upgrade cannot validate every dispatch receipt under the current row security policy",
        ));
    }
    let unresolved: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM public.calendar_triggers
         WHERE status IS DISTINCT FROM 'success' OR lease_token IS NOT NULL OR lease_expires_at IS NOT NULL",
    )
    .fetch_one(&mut *connection)
    .await?;
    if unresolved == 0 {
        return Ok(Vec::new());
    }
    let admissions = legacy_task_admissions::recover(connection).await?;
    let unresolved = unresolved - admissions.len() as i64;
    if unresolved != 0 {
        return Err(DbAdminError::Plan(format!(
            "Calendar 0.3.1 upgrade cannot preserve the execution of {unresolved} unfinished trigger(s)"
        )));
    }
    Ok(admissions)
}

fn names<'a, T>(definitions: &[(&'a str, T)]) -> Vec<&'a str> {
    definitions.iter().map(|(name, _)| *name).collect()
}

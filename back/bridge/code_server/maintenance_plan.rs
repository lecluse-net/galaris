//! Read-only first stage of external editor maintenance.
//!
//! A configured connection is not proof of a managed editor. Keep the durable
//! catalogue and a future authenticated, read-only Console inspection separate.

use std::num::NonZeroU16;

use galaris_database::{Connection, Error, PgConnection, Row, Settings, query};

use crate::pristine_catalogue::{self, Catalogue, Layout};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Target {
    pub connection_id: i32,
    pub access: EditorAccess,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum EditorAccess {
    MissingPort,
    MissingCredential,
    /// Both values are configured, but neither credentials nor the rest of
    /// the live Console configuration have been validated by this plan.
    RequiresConsoleValidation,
}

#[derive(Debug)]
pub enum PlanError {
    Connect(String),
    Read(Error),
    Catalogue(Error),
    AmbiguousCatalogue,
}

#[derive(Debug, Eq, PartialEq)]
pub enum InitialPlan {
    Configured(Vec<Target>),
    Pristine,
}

/// Mirror `configured_external_editor_connections` in one PostgreSQL snapshot.
/// Read no secret, endpoint, or parameter value into the process.
pub async fn plan(database: &Settings) -> Result<Vec<Target>, PlanError> {
    let mut db = database
        .connect_read_only("galaris-code-editor-maintenance-plan")
        .await
        .map_err(PlanError::Connect)?;
    targets(&mut db, Catalogue::Modern)
        .await
        .map_err(PlanError::Read)
}

/// Initial-only allowance. Missing tables are not evidence of a pristine database.
pub async fn initial_plan(database: &Settings) -> Result<InitialPlan, PlanError> {
    let mut db = database
        .connect_read_only("galaris-code-editor-maintenance-plan")
        .await
        .map_err(PlanError::Connect)?;
    let mut snapshot = db
        .begin_with("BEGIN ISOLATION LEVEL REPEATABLE READ READ ONLY")
        .await
        .map_err(PlanError::Catalogue)?;
    let result = match pristine_catalogue::layout(&mut snapshot)
        .await
        .map_err(PlanError::Catalogue)?
    {
        Layout::Console(catalogue) => InitialPlan::Configured(
            targets(&mut snapshot, catalogue)
                .await
                .map_err(PlanError::Read)?,
        ),
        Layout::Pristine => InitialPlan::Pristine,
        Layout::Other => return Err(PlanError::AmbiguousCatalogue),
    };
    snapshot.rollback().await.map_err(PlanError::Catalogue)?;
    Ok(result)
}

async fn targets(db: &mut PgConnection, catalogue: Catalogue) -> Result<Vec<Target>, Error> {
    // Only the two known SQL identifier pairs can be substituted. No data or
    // parameter from the connection, catalogue or command is SQL source.
    let (catalogue, owner_key) = match catalogue {
        Catalogue::Modern => ("services", "service_id"),
        Catalogue::Published020 => ("tools", "tool_id"),
    };
    let statement = format!(
        r#"WITH console_params AS (
            SELECT s.id AS owner_id, p.name, g.entry->>'value' AS fallback,
                COALESCE(g.entry->'forced' NOT IN ('null', 'false', '0', '""', '[]', '{{}}'), false) AS forced
            FROM public.{catalogue} s
            CROSS JOIN (VALUES ('host'), ('code_runtime_port'), ('code_runtime_token')) p(name)
            CROSS JOIN LATERAL (VALUES (CASE
                WHEN jsonb_typeof(s.connection_schema->'params'->p.name) = 'object'
                 AND jsonb_typeof(s.global_params->p.name->'value') = 'string'
                 AND s.global_params->p.name->>'value' <> ''
                THEN s.global_params->p.name END)) g(entry)
            WHERE s.code = 'console'
        ), effective AS (
            SELECT c.id, p.name,
                CASE WHEN p.forced THEN p.fallback
                    ELSE COALESCE(NULLIF(l.param_value, ''), p.fallback) END AS value
            FROM console_params p
            JOIN public.connections c ON c.{owner_key} = p.owner_id AND c.active
            LEFT JOIN public.connection_params l ON l.connection_id = c.id AND l.param_name = p.name
        ), targets AS (
            SELECT id,
                bool_or(name = 'host' AND value IS NOT DISTINCT FROM 'ssh-executor') AS embedded,
                bool_or(name = 'code_runtime_port' AND value IS NOT NULL) AS has_port,
                bool_or(name = 'code_runtime_token' AND value IS NOT NULL) AS has_token
            FROM effective GROUP BY id
        )
        SELECT id, has_port, has_token FROM targets
        WHERE NOT embedded AND (has_port OR has_token) ORDER BY id"#,
    );
    let rows = query(&statement).fetch_all(db).await?;
    rows.iter()
        .map(|row| {
            let access = match (row.try_get("has_port")?, row.try_get("has_token")?) {
                (true, true) => EditorAccess::RequiresConsoleValidation,
                (true, false) => EditorAccess::MissingCredential,
                (false, true) => EditorAccess::MissingPort,
                (false, false) => return Err(Error::Protocol("empty editor target".into())),
            };
            Ok(Target {
                connection_id: row.try_get("id")?,
                access,
            })
        })
        .collect()
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Inspection {
    /// Includes unavailability, untrusted or incomplete evidence. Never manual.
    Failed(InspectionFailure),
    /// Facts from the exact per-UID container lookup and canonical credential
    /// path, after active Console config, host key, account/home and Docker
    /// preflight. Values are observations, not authorization for a mutation.
    Observed {
        configured_port: NonZeroU16,
        container: Option<Container>,
        credential: CredentialPath,
    },
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum InspectionFailure {
    Unavailable,
    ConsoleConfiguration,
    HostIdentity,
    AccountHome,
    DeploymentPath,
    ContainerInventory,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Container {
    pub home_label_matches: bool,
    pub package_digest_matches: bool,
    pub running: bool,
    pub paused: bool,
    pub port_binding: PortBinding,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PortBinding {
    /// A single binding of the editor control port to exactly 127.0.0.1.
    SingleIpv4Loopback(NonZeroU16),
    Unproven,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CredentialPath {
    Absent,
    NotRegularFile,
    RegularFile(CredentialBinding),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CredentialBinding {
    Invalid,
    Different,
    MatchesConfiguration,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Blocked {
    Inspection(InspectionFailure),
    CredentialMissing,
    EditorMissing,
    CredentialInvalid,
    HomeMismatch,
    PortBinding,
    ConfiguredPortMismatch,
    ConfiguredCredentialMismatch,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Classification {
    ManualLeaveUntouched,
    /// Ownership and binding match, but health and the maintenance guards have
    /// not been verified. This is not a successful update or a deployment permit.
    Managed {
        change_observed: bool,
    },
    Blocked(Blocked),
}

/// Distinguish manual installations from damaged or unproven managed ones.
/// Require proof of the legacy loopback guard before returning managed here.
pub fn classify(inspection: Inspection) -> Classification {
    let (container, credential, configured_port) = match inspection {
        Inspection::Failed(reason) => return Classification::Blocked(Blocked::Inspection(reason)),
        Inspection::Observed {
            container,
            credential,
            configured_port,
        } => (container, credential, configured_port),
    };
    match (container, credential) {
        (None, CredentialPath::Absent) => Classification::ManualLeaveUntouched,
        (_, CredentialPath::Absent | CredentialPath::NotRegularFile) => {
            Classification::Blocked(Blocked::CredentialMissing)
        }
        (None, CredentialPath::RegularFile(_)) => Classification::Blocked(Blocked::EditorMissing),
        (Some(_), CredentialPath::RegularFile(CredentialBinding::Invalid)) => {
            Classification::Blocked(Blocked::CredentialInvalid)
        }
        (Some(container), CredentialPath::RegularFile(binding)) => {
            if !container.home_label_matches {
                return Classification::Blocked(Blocked::HomeMismatch);
            }
            let PortBinding::SingleIpv4Loopback(port) = container.port_binding else {
                return Classification::Blocked(Blocked::PortBinding);
            };
            if port != configured_port {
                return Classification::Blocked(Blocked::ConfiguredPortMismatch);
            }
            if binding != CredentialBinding::MatchesConfiguration {
                return Classification::Blocked(Blocked::ConfiguredCredentialMismatch);
            }
            Classification::Managed {
                change_observed: !container.package_digest_matches
                    || !container.running
                    || container.paused,
            }
        }
    }
}

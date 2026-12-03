//! Operator command for the standalone backend. An empty plan is the only success.

use std::{ffi::OsString, io::Write};

use galaris_database::Settings;

use crate::maintenance_plan::{EditorAccess, InitialPlan, PlanError, initial_plan, plan};

pub const SUBCOMMAND: &str = "code-editor-preflight";
const ALLOW_PRISTINE: &str = "--allow-pristine-database";

pub fn run(args: &[OsString], output: &mut impl Write) -> Result<(), String> {
    let allow_pristine = match args {
        [] => false,
        [arg] if arg == ALLOW_PRISTINE => true,
        _ => {
            return Err(format!(
                "usage: galaris-runtime {SUBCOMMAND} [{ALLOW_PRISTINE}]"
            ));
        }
    };
    let database = Settings::from_environment().map_err(|error| {
        format!("Code editor preflight could not read PostgreSQL settings: {error}")
    })?;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|error| format!("Code editor preflight could not initialize: {error}"))?;
    let result = runtime
        .block_on(async {
            if allow_pristine {
                initial_plan(&database).await
            } else {
                plan(&database).await.map(InitialPlan::Configured)
            }
        })
        .map_err(|error| match error {
            PlanError::Connect(error) => format!(
                "Code editor preflight could not connect to PostgreSQL: {}",
                database.scrub_secrets(&error),
            ),
            PlanError::Read(error) => format!(
                "Code editor preflight could not enumerate Console connections: {}",
                database.scrub_secrets(&error.to_string()),
            ),
            PlanError::Catalogue(error) => format!(
                "Code editor preflight could not prove the initial PostgreSQL catalogue state: {}",
                database.scrub_secrets(&error.to_string()),
            ),
            PlanError::AmbiguousCatalogue => String::from(
                "Code editor preflight refused an incomplete or ambiguous PostgreSQL catalogue; it is not a pristine database.",
            ),
        })?;

    let targets = match result {
        InitialPlan::Configured(targets) => targets,
        InitialPlan::Pristine => {
            return report(
                output,
                "Pristine PostgreSQL database; Console editor configuration is not initialized.",
            );
        }
    };
    if targets.is_empty() {
        return report(output, "No configured external Console code editors.");
    }

    let mut diagnostic = String::from(
        "Code editor preflight blocked the update: external Console editor maintenance is not supported by this native backend. No external editor was contacted or changed.",
    );
    for target in targets {
        use std::fmt::Write as _;
        let status = match target.access {
            EditorAccess::MissingPort => "missing editor port",
            EditorAccess::MissingCredential => "missing editor credential",
            EditorAccess::RequiresConsoleValidation => "editor ownership and access not verified",
        };
        let _ = write!(
            diagnostic,
            "\nConsole connection {}: {status}.",
            target.connection_id
        );
    }
    Err(diagnostic)
}

fn report(output: &mut impl Write, message: &str) -> Result<(), String> {
    writeln!(output, "{message}")
        .map_err(|error| format!("Code editor preflight could not report its result: {error}"))
}

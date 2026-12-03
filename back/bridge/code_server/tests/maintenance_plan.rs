use std::{collections::BTreeMap, ffi::OsString, num::NonZeroU16};

use galaris_code_server::maintenance_plan::{
    Blocked, Classification, Container, CredentialBinding, CredentialPath, EditorAccess,
    InitialPlan, Inspection, InspectionFailure, PlanError, PortBinding, Target, classify,
    initial_plan, plan,
};
use galaris_code_server::maintenance_preflight;
use galaris_database::{PgConnection, Settings, query, query_scalar, raw_sql};

async fn preflight() -> (String, Result<(), String>) {
    tokio::task::spawn_blocking(|| {
        let mut output = Vec::new();
        let result = maintenance_preflight::run(&[], &mut output);
        (String::from_utf8(output).unwrap(), result)
    })
    .await
    .unwrap()
}

async fn target(
    db: &mut PgConnection,
    title_id: i32,
    user_id: i32,
    name: &str,
    service_id: i32,
    active: bool,
    parameters: [Option<&str>; 3],
) -> i32 {
    let id = query_scalar(
        "WITH owner AS (
           INSERT INTO public.agents (user_id,title_id,first_name,last_name,code)
           VALUES ($1,$2,'Synthetic','Editor',$3) RETURNING id
         ) INSERT INTO public.connections (service_id,agent_id,active)
         SELECT $4,id,$5 FROM owner RETURNING id",
    )
    .bind(user_id)
    .bind(title_id)
    .bind(name)
    .bind(service_id)
    .bind(active)
    .fetch_one(&mut *db)
    .await
    .unwrap();
    for (name, value) in ["host", "code_runtime_port", "code_runtime_token"]
        .into_iter()
        .zip(parameters)
    {
        query(
            "INSERT INTO public.connection_params (connection_id,param_name,param_value)
             VALUES ($1,$2,$3)",
        )
        .bind(id)
        .bind(name)
        .bind(value)
        .execute(&mut *db)
        .await
        .unwrap();
    }
    id
}

#[tokio::test]
#[ignore = "requires fresh isolated PostgreSQL with the canonical public schema"]
async fn plans_only_active_external_console_targets_using_effective_values() {
    assert_eq!(std::env::var("APP_ENV").as_deref(), Ok("test"));
    assert_eq!(std::env::var("POSTGRES_HOST").as_deref(), Ok("db-test"));
    assert_eq!(std::env::var("POSTGRES_DB").as_deref(), Ok("test_db"));
    let settings = Settings::from_environment().unwrap();
    assert!(plan(&settings).await.unwrap().is_empty());
    assert_eq!(
        preflight().await,
        (
            "No configured external Console code editors.\n".into(),
            Ok(())
        )
    );
    let mut db = settings
        .connect_for_write("galaris-editor-maintenance-fixture")
        .await
        .unwrap();

    let console = query_scalar(
        r#"INSERT INTO public.services (code,label,description,connection_schema,global_params)
           VALUES ('console','Synthetic Console','Synthetic service',
               '{"params":{"host":{"default":"ssh-executor"},
                           "code_runtime_port":{},"code_runtime_token":{}}}'::jsonb,
               '{"code_runtime_port":{"value":32123,"forced":true}}'::jsonb)
           RETURNING id"#,
    )
    .fetch_one(&mut db)
    .await
    .unwrap();
    let other = query_scalar(
        "INSERT INTO public.services (code,label,description,connection_schema)
         VALUES ('synthetic-non-console','Synthetic other','Synthetic service','{}') RETURNING id",
    )
    .fetch_one(&mut db)
    .await
    .unwrap();
    let user_id = query_scalar(
        "INSERT INTO public.users (email,hashed_password,is_active)
         VALUES ('synthetic-editor@example.test','synthetic',true) RETURNING id",
    )
    .fetch_one(&mut db)
    .await
    .unwrap();
    let title_id = query_scalar(
        "INSERT INTO public.titles (label,gender) VALUES ('Fixture','X') RETURNING id",
    )
    .fetch_one(&mut db)
    .await
    .unwrap();

    let external = Some("synthetic-external.example.test");
    let port = Some("32123");
    let token = Some("synthetic-editor-credential-placeholder");
    let mut selected = Vec::new();
    let mut ids = BTreeMap::new();
    let fixtures = [
        (
            "complete",
            console,
            true,
            [external, port, token],
            Some(EditorAccess::RequiresConsoleValidation),
        ),
        (
            "embedded",
            console,
            true,
            [Some("ssh-executor"), port, token],
            None,
        ),
        ("unset", console, true, [external, None, Some("")], None),
        (
            "port-only",
            console,
            true,
            [external, port, None],
            Some(EditorAccess::MissingCredential),
        ),
        (
            "token-only",
            console,
            true,
            [external, Some(""), token],
            Some(EditorAccess::MissingPort),
        ),
        ("inactive", console, false, [external, port, token], None),
        ("foreign", other, true, [external, port, token], None),
        (
            "unvalidated-host",
            console,
            true,
            [Some(" ssh-executor "), port, token],
            Some(EditorAccess::RequiresConsoleValidation),
        ),
        (
            "missing-host",
            console,
            true,
            [None, port, token],
            Some(EditorAccess::RequiresConsoleValidation),
        ),
    ];
    for (name, service, active, values, expected) in fixtures {
        let id = target(&mut db, title_id, user_id, name, service, active, values).await;
        ids.insert(name, id);
        if let Some(access) = expected {
            selected.push(Target {
                connection_id: id,
                access,
            });
        }
    }
    assert_eq!(plan(&settings).await.unwrap(), selected);
    assert_eq!(
        initial_plan(&settings).await.unwrap(),
        InitialPlan::Configured(selected.clone())
    );
    let (stdout, result) = preflight().await;
    assert!(stdout.is_empty());
    let refusal = result.unwrap_err();
    assert!(refusal.contains("preflight blocked the update"));
    for (name, reason) in [
        ("complete", "editor ownership and access not verified"),
        ("port-only", "missing editor credential"),
        ("token-only", "missing editor port"),
    ] {
        assert!(refusal.contains(&format!("Console connection {}: {reason}.", ids[name])));
    }
    for name in ["embedded", "unset", "inactive", "foreign"] {
        assert!(!refusal.contains(&format!("Console connection {}:", ids[name])));
    }
    for value in [external.unwrap(), token.unwrap(), port.unwrap()] {
        assert!(!refusal.contains(value));
    }

    // A failed catalogue read cannot be mistaken for an empty one.
    query("ALTER TABLE public.connection_params RENAME TO preflight_fixture_params")
        .execute(&mut db)
        .await
        .unwrap();
    let (stdout, result) = preflight().await;
    let initial_result = initial_plan(&settings).await;
    query("ALTER TABLE public.preflight_fixture_params RENAME TO connection_params")
        .execute(&mut db)
        .await
        .unwrap();
    assert!(stdout.is_empty());
    assert!(matches!(initial_result, Err(PlanError::AmbiguousCatalogue)));
    assert!(
        result
            .unwrap_err()
            .contains("could not enumerate Console connections")
    );

    // Forced but empty or undeclared values do not override local values.
    query(
        r#"UPDATE public.services SET connection_schema = connection_schema #- '{params,code_runtime_token}',
              global_params = '{"host":{"value":"","forced":true},
                 "code_runtime_token":{"value":"must-not-be-inherited","forced":true}}'::jsonb
           WHERE id = $1"#,
    )
    .bind(console)
    .execute(&mut db)
    .await
    .unwrap();
    assert_eq!(plan(&settings).await.unwrap(), selected);

    // The global value is considered only when declared and present; a forced
    // host wins over every local host, and normal fallback does not.
    query(
        r#"UPDATE public.services SET
               connection_schema = connection_schema || '{"params":{"host":{},
                   "code_runtime_port":{},"code_runtime_token":{}}}'::jsonb,
               global_params = '{"host":{"value":"ssh-executor","forced":true},
                  "code_runtime_port":{"value":"32123","forced":false},
                  "code_runtime_token":{"value":"synthetic-global-credential","forced":true}}'::jsonb
           WHERE id = $1"#,
    )
    .bind(console)
    .execute(&mut db)
    .await
    .unwrap();
    assert!(plan(&settings).await.unwrap().is_empty());
    assert!(preflight().await.1.is_ok());
    query("UPDATE public.services SET global_params = jsonb_set(global_params, '{host,forced}', 'false') WHERE id = $1")
        .bind(console)
        .execute(&mut db)
        .await
        .unwrap();
    let inherited = plan(&settings).await.unwrap();
    let inherited_ids: Vec<_> = inherited
        .iter()
        .map(|target| target.connection_id)
        .collect();
    let still_external = [
        "complete",
        "unset",
        "port-only",
        "token-only",
        "unvalidated-host",
    ]
    .map(|name| ids[name]);
    assert_eq!(inherited_ids, still_external);
    assert!(
        inherited
            .iter()
            .all(|target| target.access == EditorAccess::RequiresConsoleValidation)
    );

    let full = format!("{inherited:?}");
    for value in [
        external.unwrap(),
        token.unwrap(),
        "synthetic-global-credential",
        port.unwrap(),
    ] {
        assert!(!full.contains(value));
    }
}

#[test]
fn preflight_rejects_unexpected_arguments_before_opening_a_connection() {
    let mut output = Vec::new();
    assert_eq!(
        maintenance_preflight::run(&[OsString::from("unexpected-argument")], &mut output),
        Err("usage: galaris-runtime code-editor-preflight [--allow-pristine-database]".into())
    );
    assert!(output.is_empty());
}

#[tokio::test]
#[ignore = "requires fresh isolated PostgreSQL with an administrator fixture role"]
async fn initial_preflight_needs_positive_evidence_of_a_pristine_database() {
    let settings = fresh_database("test_editor_pristine").await;
    assert_eq!(
        initial_plan(&settings).await.unwrap(),
        InitialPlan::Pristine
    );
    assert!(matches!(plan(&settings).await, Err(PlanError::Read(_))));

    let mut database = settings
        .connect_for_write("galaris-editor-initial-objects-fixture")
        .await
        .unwrap();
    // Both extension-owned objects and their internally attached types are safe.
    for extension in ["CREATE EXTENSION vector", "CREATE EXTENSION pg_trgm"] {
        query(extension).execute(&mut database).await.unwrap();
    }
    assert_eq!(
        initial_plan(&settings).await.unwrap(),
        InitialPlan::Pristine
    );

    for (create, drop) in [
        (
            "CREATE TABLE public.dbadmin_runs (id integer)",
            "DROP TABLE public.dbadmin_runs",
        ),
        (
            "CREATE TYPE public.fixture_state AS ENUM ('retained')",
            "DROP TYPE public.fixture_state",
        ),
        (
            "CREATE FUNCTION public.fixture_routine() RETURNS integer LANGUAGE sql AS 'SELECT 1'",
            "DROP FUNCTION public.fixture_routine()",
        ),
        (
            "CREATE SCHEMA retired_application",
            "DROP SCHEMA retired_application",
        ),
        (
            "CREATE VIEW public.services AS SELECT 1 AS id",
            "DROP VIEW public.services",
        ),
        (
            "CREATE TABLE public.connections (id integer)",
            "DROP TABLE public.connections",
        ),
    ] {
        query(create).execute(&mut database).await.unwrap();
        assert!(
            matches!(
                initial_plan(&settings).await,
                Err(PlanError::AmbiguousCatalogue)
            ),
            "independent application object passed: {create}"
        );
        query(drop).execute(&mut database).await.unwrap();
    }
    assert_eq!(
        initial_plan(&settings).await.unwrap(),
        InitialPlan::Pristine
    );
}

async fn fresh_database(name: &str) -> Settings {
    assert_eq!(std::env::var("APP_ENV").as_deref(), Ok("test"));
    assert_eq!(std::env::var("POSTGRES_HOST").as_deref(), Ok("db-test"));
    assert_eq!(std::env::var("POSTGRES_DB").as_deref(), Ok("test_db"));
    assert!(
        name.starts_with("test_editor_")
            && name.bytes().all(|b| b.is_ascii_lowercase() || b == b'_')
    );
    let mut administrator = Settings::from_environment()
        .unwrap()
        .connect_for_write("galaris-editor-initial-fixture")
        .await
        .unwrap();
    query(&format!("CREATE DATABASE {name} TEMPLATE template0"))
        .execute(&mut administrator)
        .await
        .unwrap();
    Settings::new(
        "db-test".into(),
        5432,
        name.into(),
        std::env::var("POSTGRES_USER").unwrap(),
        std::env::var("POSTGRES_PASSWORD").unwrap(),
        2_000,
        1_000,
    )
}

#[tokio::test]
#[ignore = "requires fresh isolated PostgreSQL with an administrator fixture role"]
async fn only_the_initial_mode_understands_an_unmixed_published_console_catalogue() {
    let settings = fresh_database("test_editor_published").await;
    let mut database = settings
        .connect_for_write("galaris-editor-published-fixture")
        .await
        .unwrap();
    raw_sql(r#"
        CREATE TABLE public.tools (id integer PRIMARY KEY, code varchar(100) NOT NULL, connection_schema jsonb NOT NULL, global_params jsonb);
        CREATE TABLE public.connections (id integer PRIMARY KEY, tool_id integer NOT NULL REFERENCES public.tools(id), active boolean NOT NULL);
        CREATE TABLE public.connection_params (connection_id integer REFERENCES public.connections(id), param_name varchar(100) NOT NULL, param_value text);
        INSERT INTO public.tools VALUES
            (1, 'console', '{"params":{"host":{},"code_runtime_port":{},"code_runtime_token":{}}}', null),
            (2, 'synthetic-not-console', '{}', null);
        INSERT INTO public.connections VALUES (11,1,true),(12,1,true),(13,1,false),(14,2,true);
        INSERT INTO public.connection_params VALUES
            (11,'host','historical-fixture.example.test'),(12,'host','ssh-executor'),(12,'code_runtime_port','32123'),
            (13,'code_runtime_port','32123'),(14,'code_runtime_port','32123');
    "#).execute(&mut database).await.unwrap();
    assert_eq!(
        initial_plan(&settings).await.unwrap(),
        InitialPlan::Configured(vec![])
    );
    assert!(matches!(plan(&settings).await, Err(PlanError::Read(_))));
    query("INSERT INTO public.connection_params VALUES (11,'code_runtime_port','32123'),(11,'code_runtime_token','')")
        .execute(&mut database).await.unwrap();
    assert_eq!(
        initial_plan(&settings).await.unwrap(),
        InitialPlan::Configured(vec![Target {
            connection_id: 11,
            access: EditorAccess::MissingCredential
        }])
    );
    query(r#"UPDATE public.tools SET global_params='{"code_runtime_token":{"value":"synthetic-inherited-token","forced":true}}' WHERE id=1"#)
        .execute(&mut database).await.unwrap();
    assert_eq!(
        initial_plan(&settings).await.unwrap(),
        InitialPlan::Configured(vec![Target {
            connection_id: 11,
            access: EditorAccess::RequiresConsoleValidation
        }])
    );
    for (corrupt, restore) in [
        (
            "CREATE TABLE public.services (LIKE public.tools INCLUDING ALL)",
            "DROP TABLE public.services",
        ),
        (
            "ALTER TABLE public.connections ADD service_id integer",
            "ALTER TABLE public.connections DROP service_id",
        ),
        (
            "ALTER TABLE public.tools RENAME COLUMN global_params TO previous_params",
            "ALTER TABLE public.tools RENAME COLUMN previous_params TO global_params",
        ),
        (
            "ALTER TABLE public.connection_params ENABLE ROW LEVEL SECURITY",
            "ALTER TABLE public.connection_params DISABLE ROW LEVEL SECURITY",
        ),
    ] {
        query(corrupt).execute(&mut database).await.unwrap();
        assert!(
            matches!(
                initial_plan(&settings).await,
                Err(PlanError::AmbiguousCatalogue)
            ),
            "ambiguous catalogue passed: {corrupt}"
        );
        query(restore).execute(&mut database).await.unwrap();
    }
}

#[test]
fn only_dual_verified_absence_is_manual_and_managed_bindings_must_match() {
    let port = NonZeroU16::new(32123).unwrap();
    let installed = Container {
        home_label_matches: true,
        package_digest_matches: true,
        running: true,
        paused: false,
        port_binding: PortBinding::SingleIpv4Loopback(port),
    };
    let matching = CredentialPath::RegularFile(CredentialBinding::MatchesConfiguration);
    let observed = |container, credential| Inspection::Observed {
        configured_port: port,
        container,
        credential,
    };
    use Classification::{Blocked as Refused, Managed, ManualLeaveUntouched};
    assert_eq!(
        classify(observed(None, CredentialPath::Absent)),
        ManualLeaveUntouched
    );
    assert_eq!(
        classify(observed(None, CredentialPath::NotRegularFile)),
        Refused(Blocked::CredentialMissing)
    );
    assert_eq!(
        classify(observed(None, matching)),
        Refused(Blocked::EditorMissing)
    );
    assert_eq!(
        classify(observed(Some(installed), CredentialPath::Absent)),
        Refused(Blocked::CredentialMissing)
    );
    assert_eq!(
        classify(observed(
            Some(installed),
            CredentialPath::RegularFile(CredentialBinding::Invalid)
        )),
        Refused(Blocked::CredentialInvalid)
    );
    assert_eq!(
        classify(observed(
            Some(installed),
            CredentialPath::RegularFile(CredentialBinding::Different)
        )),
        Refused(Blocked::ConfiguredCredentialMismatch)
    );
    for (facts, expected) in [
        (
            Container {
                home_label_matches: false,
                ..installed
            },
            Refused(Blocked::HomeMismatch),
        ),
        (
            Container {
                port_binding: PortBinding::Unproven,
                ..installed
            },
            Refused(Blocked::PortBinding),
        ),
        (
            Container {
                port_binding: PortBinding::SingleIpv4Loopback(NonZeroU16::new(32124).unwrap()),
                ..installed
            },
            Refused(Blocked::ConfiguredPortMismatch),
        ),
        (
            installed,
            Managed {
                change_observed: false,
            },
        ),
        (
            Container {
                package_digest_matches: false,
                ..installed
            },
            Managed {
                change_observed: true,
            },
        ),
        (
            Container {
                running: false,
                ..installed
            },
            Managed {
                change_observed: true,
            },
        ),
        (
            Container {
                paused: true,
                ..installed
            },
            Managed {
                change_observed: true,
            },
        ),
    ] {
        assert_eq!(classify(observed(Some(facts), matching)), expected);
    }
    for failure in [
        InspectionFailure::Unavailable,
        InspectionFailure::ConsoleConfiguration,
        InspectionFailure::HostIdentity,
        InspectionFailure::AccountHome,
        InspectionFailure::DeploymentPath,
        InspectionFailure::ContainerInventory,
    ] {
        assert_eq!(
            classify(Inspection::Failed(failure)),
            Refused(Blocked::Inspection(failure))
        );
    }
}

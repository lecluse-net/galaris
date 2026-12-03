//! Data sources owned by the authorization domain.

use std::io::Write;

use galaris_database::{Postgres, Settings, Transaction, query_scalar};
use galaris_dbadmin::dataset_merge::{Counts, Dataset, reconcile_with};
use galaris_dbadmin::native_data::Catalogue;
use galaris_runtime_protocol::send;
use serde_json::{Map, Value};

pub use crate::privilege_projection::register as register_actions;

const ADMIN_ROLE: &str = "admin";

#[derive(Clone, Copy)]
enum Source {
    AdminRole,
    AdminGrants,
    DefaultLists,
    Privileges,
}

fn row(fields: impl IntoIterator<Item = (&'static str, Value)>) -> Map<String, Value> {
    fields.into_iter().map(|(key, value)| (key.to_owned(), value)).collect()
}

impl Source {
    async fn merge(self, database: &Settings) -> Result<Counts, String> {
        reconcile_with(
            database,
            async |tx| self.load(database, tx).await,
            async |tx| match self {
                Self::DefaultLists => crate::privilege_lists::initialize(database, tx).await,
                _ => Ok(()),
            },
        ).await
    }

    async fn load(self, database: &Settings, tx: &mut Transaction<'_, Postgres>) -> Result<Dataset, String> {
        let (table, key, updates, rows) = match self {
            Self::AdminRole => (
                "roles", &["code"][..], &["display_name"][..],
                vec![row([("code", ADMIN_ROLE.into()), ("display_name", "role.admin".into())])],
            ),
            Self::AdminGrants => {
                let role: i32 = query_scalar("SELECT id FROM public.roles WHERE code = $1")
                    .bind(ADMIN_ROLE)
                    .fetch_optional(&mut **tx).await
                    .map_err(|error| format!("resolve DbAdmin administrator role: {}", database.diagnostic(&error)))?
                    .ok_or("DbAdmin could not resolve the administrator role")?;
                let privileges: Vec<i32> = query_scalar("SELECT id FROM public.privileges ORDER BY id")
                    .fetch_all(&mut **tx).await
                    .map_err(|error| format!("read administrator privileges: {}", database.diagnostic(&error)))?;
                let rows = privileges.into_iter().map(|id| row([
                    ("role_id", role.into()), ("privilege_id", id.into()),
                ])).collect();
                ("role_privileges", &["role_id", "privilege_id"][..], &[][..], rows)
            }
            Self::DefaultLists => return Ok(crate::privilege_lists::dataset()),
            Self::Privileges => {
                return Ok(Dataset {
                    table: "privileges".into(),
                    natural_key: vec!["code".into()],
                    rows: crate::privilege_catalogue::labels()?.into_iter().map(|(code, label)| {
                        row([("code", code.into()), ("display_name", label.into())])
                    }).collect(),
                    update_columns: Some(vec!["display_name".into()]),
                    update_only_null: false,
                    delete_missing: true,
                });
            }
        };
        Ok(Dataset {
            table: table.into(),
            natural_key: key.iter().map(|key| (*key).into()).collect(),
            rows,
            update_columns: Some(updates.iter().map(|key| (*key).into()).collect()),
            update_only_null: false,
            delete_missing: false,
        })
    }
}

pub fn catalogue(output: &mut impl Write) -> Result<(), String> {
    let frame = serde_json::to_value(crate::privilege_catalogue::labels()?)
        .map_err(|_| "encode DbAdmin privilege catalogue")?;
    send(output, frame).map_err(str::to_owned)
}

pub fn register_data(catalogue: &mut Catalogue) -> Result<(), String> {
    let declarations: &[(&str, &[&str], Source)] = &[
        ("core.authorize.privileges", &[], Source::Privileges),
        ("core.authorize.admin_role", &[], Source::AdminRole),
        ("core.authorize.admin_grants", &["core.authorize.admin_role", "core.authorize.privileges"], Source::AdminGrants),
        ("core.authorize.default_privilege_lists", &["core.authorize.privileges"], Source::DefaultLists),
    ];
    for &(key, depends_on, source) in declarations {
        catalogue.register_dataset("core.authorize", key, depends_on, true, async move |db| {
            source.merge(db).await
        })?;
    }
    Ok(())
}

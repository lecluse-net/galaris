use crate::core::http::AppState;
use axum::extract::FromRef;
use sea_orm::{DatabaseConnection, Set, entity::prelude::*};
use sqlx::postgres::PgPoolOptions;

#[derive(Clone, Debug, PartialEq, DeriveEntityModel)]
#[sea_orm(table_name = "orm_pool_probe")]
pub struct Model {
    #[sea_orm(primary_key, auto_increment = false)]
    id: i32,
    label: String,
}

#[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
pub enum Relation {}

impl ActiveModelBehavior for ActiveModel {}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL"]
async fn postgres_sea_orm_uses_the_application_pool() -> Result<(), Box<dyn std::error::Error>> {
    let pool = PgPoolOptions::new()
        .max_connections(1)
        .connect(&std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL")?)
        .await?;
    let state = AppState {
        pool,
        encryption: None,
        secure_cookies: false,
        shutdown: Default::default(),
    };
    let db = DatabaseConnection::from_ref(&state);
    // Temporary tables are visible only to the session that created them.
    sqlx::query("CREATE TEMP TABLE orm_pool_probe (id integer PRIMARY KEY, label text NOT NULL)")
        .execute(&state.pool)
        .await?;
    let row = ActiveModel {
        id: Set(1),
        label: Set("Synthetic label".to_owned()),
    }
    .insert(&db)
    .await?;
    let label: String = sqlx::query_scalar("SELECT label FROM orm_pool_probe WHERE id = $1")
        .bind(row.id)
        .fetch_one(&state.pool)
        .await?;
    assert_eq!(label, "Synthetic label");
    assert_eq!(Entity::find_by_id(row.id).one(&db).await?, Some(row));
    Ok(())
}

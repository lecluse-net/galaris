//! A native transport test can temporarily claim the catalogue code of a
//! software-seeded provider without editing that provider's configuration.

use std::{
    future::Future,
    panic::{AssertUnwindSafe, resume_unwind},
};

use futures_util::FutureExt;
use sqlx::PgPool;

/// Used by the serial `postgres_` suite on its disposable database only.
pub(crate) async fn with_catalog_slot(
    pool: &PgPool,
    code: &str,
    exercise: impl Future<Output = ()>,
) {
    let database: String = sqlx::query_scalar("SELECT current_database()")
        .fetch_one(pool)
        .await
        .unwrap();
    assert_eq!(database, "rust_test");
    let seeded: Option<i32> = sqlx::query_scalar(
        "UPDATE public.llm_providers SET catalog_code=NULL
         WHERE catalog_code=$1 AND deleted_at IS NULL RETURNING id",
    )
    .bind(code)
    .fetch_optional(pool)
    .await
    .unwrap();

    let result = AssertUnwindSafe(exercise).catch_unwind().await;

    let mut tx = pool.begin().await.unwrap();
    sqlx::query(
        "UPDATE public.llm_providers SET catalog_code=NULL,is_active=false
         WHERE catalog_code=$1 AND id IS DISTINCT FROM $2 AND deleted_at IS NULL",
    )
    .bind(code)
    .bind(seeded)
    .execute(&mut *tx)
    .await
    .unwrap();
    if let Some(id) = seeded {
        sqlx::query("UPDATE public.llm_providers SET catalog_code=$2 WHERE id=$1")
            .bind(id)
            .bind(code)
            .execute(&mut *tx)
            .await
            .unwrap();
    }
    tx.commit().await.unwrap();
    if let Err(failure) = result {
        resume_unwind(failure);
    }
}

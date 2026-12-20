//! Human reads of shared title labels. Mutations and admission checks read
//! the transaction directly, including when a catalogue is already present.
use std::sync::Arc;

use sqlx::PgPool;

use super::{Page, Title};
use crate::core::store::Store;

const MAX_TITLES: usize = 500;
const MAX_BYTES: usize = 128 * 1024;
// Reserve the inline rows and a single UTF-8 character per gender. The
// store still measures actual allocations, including spare capacity.
const LABEL_BYTES: usize =
    MAX_BYTES - size_of::<Catalogue>() - MAX_TITLES * (size_of::<Title>() + 4);

enum Catalogue {
    Complete(Box<[Title]>),
    Paged,
}

static TITLES: Store<(), Catalogue> = Store::new(&["titles"], 1, MAX_BYTES, |_, data| {
    let bytes = size_of::<Catalogue>();
    match data {
        Catalogue::Complete(rows) => {
            rows.iter()
                .fold(bytes.saturating_add(size_of_val(&**rows)), |sum, title| {
                    sum.saturating_add(title.label.capacity())
                        .saturating_add(title.gender.capacity())
                })
        }
        Catalogue::Paged => bytes,
    }
});

async fn select(pool: &PgPool, skip: i64, limit: i64) -> Result<Vec<Title>, sqlx::Error> {
    sqlx::query_as(
        "SELECT id,label,gender::text AS gender FROM public.titles ORDER BY id LIMIT $1 OFFSET $2",
    )
    .bind(limit)
    .bind(skip)
    .fetch_all(pool)
    .await
}

async fn catalogue(pool: &PgPool) -> Result<Arc<Catalogue>, sqlx::Error> {
    TITLES
        .get_or_try_init(pool, (), || async {
            // A label has no database length limit. Avoid transferring a huge
            // catalogue even once when the caller only needs a small page.
            let rows = sqlx::query_as::<_, Title>(
                "WITH sample AS (
               SELECT id,label,gender::text AS gender FROM public.titles ORDER BY id LIMIT $1
             )
             SELECT id,label,gender FROM sample
             WHERE (SELECT sum(octet_length(label)) FROM sample) <= $2 ORDER BY id",
            )
            .bind(MAX_TITLES as i64 + 1)
            .bind(LABEL_BYTES as i64)
            .fetch_all(pool)
            .await?;
            Ok(if rows.is_empty() || rows.len() > MAX_TITLES {
                Catalogue::Paged
            } else {
                Catalogue::Complete(rows.into_boxed_slice())
            })
        })
        .await
}

pub(super) async fn page(pool: &PgPool, page: Page) -> Result<Vec<Title>, sqlx::Error> {
    match &*catalogue(pool).await? {
        Catalogue::Complete(rows) => Ok(rows
            .iter()
            .skip(page.skip as usize)
            .take(page.limit as usize)
            .cloned()
            .collect()),
        Catalogue::Paged => select(pool, page.skip, page.limit).await,
    }
}

pub(super) async fn get(pool: &PgPool, id: i32) -> Result<Option<Title>, sqlx::Error> {
    match &*catalogue(pool).await? {
        Catalogue::Complete(rows) => Ok(rows.iter().find(|row| row.id == id).cloned()),
        Catalogue::Paged => {
            sqlx::query_as("SELECT id,label,gender::text AS gender FROM public.titles WHERE id=$1")
                .bind(id)
                .fetch_optional(pool)
                .await
        }
    }
}

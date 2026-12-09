use std::collections::BTreeMap;

use base64::{Engine, engine::general_purpose::STANDARD};
use futures_util::TryStreamExt;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use sqlx::PgConnection;

use crate::core::dbadmin::DbAdminError;

const INV_WRITE: i32 = 0x0002_0000;

#[derive(Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(in crate::core::dbadmin) struct Content {
    size: i64,
    chunks: Vec<Chunk>,
}

#[derive(Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Chunk {
    offset: i64,
    #[serde(serialize_with = "encode_bytes", deserialize_with = "decode_bytes")]
    data: Vec<u8>,
}

#[derive(sqlx::FromRow)]
struct Page {
    oid: i64,
    offset: i64,
    data: Vec<u8>,
}

impl Content {
    pub fn valid(&self) -> bool {
        let mut previous_end = 0;
        if self.size < 0 {
            return false;
        }
        for chunk in &self.chunks {
            let Some(end) = chunk.end() else {
                return false;
            };
            if chunk.data.is_empty() || chunk.offset < previous_end || end > self.size {
                return false;
            }
            previous_end = end;
        }
        true
    }

    fn nonzero_bytes(&self) -> impl Iterator<Item = (i64, u8)> + '_ {
        self.chunks.iter().flat_map(|chunk| {
            chunk.data.iter().enumerate().filter_map(|(index, &byte)| {
                (byte != 0).then_some((chunk.offset + index as i64, byte))
            })
        })
    }

    pub fn same_data(&self, other: &Self) -> bool {
        // Zero bytes in a sparse region may be stored as holes or explicit
        // bytes. Servers built with different block sizes can use either form.
        self.size == other.size
            && (self.chunks == other.chunks || self.nonzero_bytes().eq(other.nonzero_bytes()))
    }
}

impl Chunk {
    fn end(&self) -> Option<i64> {
        self.offset.checked_add(i64::try_from(self.data.len()).ok()?)
    }
}

pub(in crate::core::dbadmin) async fn read(
    connection: &mut PgConnection,
    selected: Option<&[i64]>,
) -> Result<BTreeMap<i64, Content>, DbAdminError> {
    let mut pages = sqlx::query_as::<_, Page>(
        "SELECT loid::bigint AS oid,
                pageno::bigint * (pg_catalog.current_setting('block_size')::integer / 4) AS offset,
                data
         FROM pg_catalog.pg_largeobject
         WHERE $1::bigint[] IS NULL
            OR loid IN (SELECT id::oid FROM pg_catalog.unnest($1::bigint[]) AS id)
         ORDER BY loid, pageno",
    )
    .bind(selected)
    .fetch(connection);
    let mut objects = BTreeMap::<i64, Content>::new();
    while let Some(page) = pages.try_next().await? {
        let object = objects.entry(page.oid).or_default();
        let chunk = Chunk {
            offset: page.offset,
            data: page.data,
        };
        object.size = chunk
            .end()
            .ok_or(DbAdminError::Message("Invalid PostgreSQL large object page"))?;
        // PostgreSQL may mark the logical EOF with a zero-length page.
        if !chunk.data.is_empty() {
            object.chunks.push(chunk);
        }
    }
    Ok(objects)
}

pub(in crate::core::dbadmin) async fn create(
    connection: &mut PgConnection,
    oid: u32,
    content: &Content,
) -> Result<(), DbAdminError> {
    let oid = i64::from(oid);
    sqlx::query("SELECT pg_catalog.lo_create($1::bigint::oid)")
        .bind(oid)
        .execute(&mut *connection)
        .await?;
    for chunks in content.chunks.chunks(256) {
        let offsets: Vec<_> = chunks.iter().map(|chunk| chunk.offset).collect();
        let data: Vec<_> = chunks.iter().map(|chunk| chunk.data.as_slice()).collect();
        sqlx::query(
            "SELECT pg_catalog.lo_put($1::bigint::oid, chunk_offset, data)
             FROM ROWS FROM (pg_catalog.unnest($2::bigint[]), pg_catalog.unnest($3::bytea[]))
             AS chunk(chunk_offset, data)",
        )
        .bind(oid)
        .bind(offsets)
        .bind(data)
        .execute(&mut *connection)
        .await?;
    }
    let written_size = content.chunks.last().and_then(Chunk::end).unwrap_or(0);
    if written_size < content.size {
        let handle: i32 = sqlx::query_scalar("SELECT pg_catalog.lo_open($1::bigint::oid, $2)")
            .bind(oid)
            .bind(INV_WRITE)
            .fetch_one(&mut *connection)
            .await?;
        sqlx::query("SELECT pg_catalog.lo_truncate64($1, $2)")
            .bind(handle)
            .bind(content.size)
            .execute(&mut *connection)
            .await?;
        sqlx::query("SELECT pg_catalog.lo_close($1)")
            .bind(handle)
            .execute(connection)
            .await?;
    }
    Ok(())
}

fn encode_bytes<S: Serializer>(data: &[u8], serializer: S) -> Result<S::Ok, S::Error> {
    serializer.serialize_str(&STANDARD.encode(data))
}

fn decode_bytes<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Vec<u8>, D::Error> {
    let value = String::deserialize(deserializer)?;
    STANDARD.decode(value).map_err(serde::de::Error::custom)
}

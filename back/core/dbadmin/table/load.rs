use std::io::BufRead;

use sqlx::{Connection, PgConnection, Postgres, Transaction};

use super::{
    DbAdminError, LOCK_KEY, Row, RowFormat, RowTransform, Selection, Table, ValueFormat,
    WriteMetadata, insert_statement, search_path, table_format,
};
use super::super::driver::postgresql::{
    execute_row, row_transform_expression, transform_row,
};

impl Table<'_> {
    pub async fn load(
        &self,
        connection: &mut PgConnection,
        mut source: impl BufRead,
        transform: Option<(&mut PgConnection, &RowTransform)>,
        metadata: &WriteMetadata,
    ) -> Result<u64, DbAdminError> {
        let mut transformation = if let Some((connection, transform)) = transform {
            let expression = row_transform_expression(&transform.row_transform)?;
            let mut transaction = connection.begin().await?;
            sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ, READ ONLY")
                .execute(&mut *transaction)
                .await?;
            search_path(&mut transaction, self.schema).await?;
            let settings = ValueFormat::use_portable_settings(&mut transaction).await?;
            Some((transaction, settings, expression))
        } else {
            None
        };
        let mut destination = Destination::begin(self, connection).await?;
        let mut buffer = Vec::new();
        let mut line = 1;
        let mut inserted = 0;
        loop {
            buffer.clear();
            if source.read_until(b'\n', &mut buffer).map_err(|error| {
                line_error(
                    line,
                    format_args!("could not read input ({:?})", error.kind()),
                )
            })? == 0
            {
                break;
            }
            let row = serde_json::from_slice(&buffer)
                .map_err(|_| line_error(line, "expected one JSON object"))?;
            let row = if let Some((transaction, _, expression)) = &mut transformation {
                transform_row(transaction, &row, expression)
                    .await
                    .map_err(|error| line_error(line, error))?
            } else {
                Some(row)
            };
            if let Some(row) = row {
                inserted += destination
                    .insert(self, row, metadata)
                    .await
                    .map_err(|error| line_error(line, error))?;
            }
            line += 1;
        }
        if let Some((mut transaction, settings, _)) = transformation {
            settings.restore(&mut transaction).await?;
            transaction.commit().await?;
        }
        destination.commit(self.writes, self.schema == "public" && inserted > 0).await?;
        Ok(inserted)
    }

    pub async fn copy(
        &self,
        source: &mut PgConnection,
        target: &mut PgConnection,
        selection: Selection,
        transform: Option<&RowTransform>,
        metadata: &WriteMetadata,
    ) -> Result<u64, DbAdminError> {
        let mut destination = Destination::begin(self, target).await?;
        let mut inserted = 0;
        let mut number = 1;
        self.select_each(source, selection, transform, async |row| {
            inserted += destination
                .insert(self, row, metadata)
                .await
                .map_err(|error| DbAdminError::Plan(format!("Table copy row {number}: {error}")))?;
            number += 1;
            Ok(())
        })
        .await?;
        destination.commit(self.writes, self.schema == "public" && inserted > 0).await?;
        Ok(inserted)
    }
}

fn line_error(number: usize, reason: impl std::fmt::Display) -> DbAdminError {
    DbAdminError::Plan(format!("Table load line {number}: {reason}"))
}

struct Destination<'a> {
    transaction: Transaction<'a, Postgres>,
    relation: String,
    format: RowFormat,
    settings: ValueFormat,
}

impl<'a> Destination<'a> {
    async fn begin(
        table: &Table<'_>,
        connection: &'a mut PgConnection,
    ) -> Result<Self, DbAdminError> {
        let mut transaction = connection.begin().await?;
        sqlx::query("SELECT pg_advisory_xact_lock($1)")
            .bind(LOCK_KEY)
            .execute(&mut *transaction)
            .await?;
        search_path(&mut transaction, table.schema).await?;
        let (relation, format) = table_format(&mut transaction, table.schema, table.name).await?;
        let settings = ValueFormat::use_portable_settings(&mut transaction).await?;
        Ok(Self {
            transaction,
            relation,
            format,
            settings,
        })
    }

    async fn insert(
        &mut self,
        table: &Table<'_>,
        mut row: Row,
        metadata: &WriteMetadata,
    ) -> Result<u64, DbAdminError> {
        if row.keys().any(|name| self.format.column(name).is_none()) {
            return Err(DbAdminError::Message("unknown PostgreSQL column"));
        }
        // The destination evaluates its own generation expression.
        row.retain(|name, _| {
            !self
                .format
                .column(name)
                .is_some_and(|column| column.generated)
        });
        metadata
            .prepare_insert(&mut self.transaction, table, &self.format, &mut row)
            .await?;
        let sql = insert_statement(&self.relation, &self.format, &row, &metadata.transformers)?;
        execute_row(
            &mut self.transaction,
            &sql,
            (!row.is_empty()).then_some(&row),
        )
        .await
    }

    async fn commit(mut self, writes: super::super::Writes, invalidate: bool) -> Result<(), DbAdminError> {
        self.settings.restore(&mut self.transaction).await?;
        if invalidate {
            writes.stage(&mut self.transaction).await?;
        }
        self.transaction.commit().await?;
        Ok(())
    }
}

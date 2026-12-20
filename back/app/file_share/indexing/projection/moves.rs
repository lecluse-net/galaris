use super::*;

impl Scope {
    async fn reserve(&self, db: &mut PgConnection, uri: &str) -> Result<(), sqlx::Error> {
        sqlx::query(
            "INSERT INTO file_catalog_entries
          (id,agent_id,connection_id,binding_stamp,runtime,uri,uri_key,generation,descriptor,notes,
           enrichment_text,present,operation_started_at,last_seen_at)
          VALUES(gen_random_uuid(),$1,$2,$3,$4,$5,$6,1,'{}','','',false,$7,$7)
          ON CONFLICT(connection_id,binding_stamp,runtime,uri_key) DO NOTHING",
        )
        .bind(self.agent_id)
        .bind(self.connection_id)
        .bind(&self.stamp)
        .bind(&self.runtime)
        .bind(uri)
        .bind(key(uri))
        .bind(self.started_at)
        .execute(db)
        .await?;
        Ok(())
    }

    pub(in crate::app::file_share::indexing) async fn delete(
        &self,
        db: &mut PgConnection,
        uri: &str,
        facts: &mut Facts,
    ) -> Result<(), sqlx::Error> {
        let uri = self.canonical(uri)?;
        let prefix = if uri.ends_with("://") {
            uri.clone()
        } else {
            format!("{}/", uri.trim_end_matches('/'))
        };
        let ids = sqlx::query_as::<_, (Uuid, bool, bool, bool)>(
            "SELECT id,present,memory_url_id IS NOT NULL,descriptor->'is_collection' IS NOT DISTINCT FROM 'true'::jsonb
             FROM file_catalog_entries
             WHERE connection_id=$1 AND binding_stamp=$2 AND runtime=$3 AND operation_started_at<=$4
             AND (uri=$5 OR starts_with(uri,$6)) ORDER BY id FOR UPDATE",
        )
        .bind(self.connection_id)
        .bind(&self.stamp)
        .bind(&self.runtime)
        .bind(self.started_at)
        .bind(&uri)
        .bind(&prefix)
        .fetch_all(&mut *db)
        .await?;
        let mut deleted = Vec::with_capacity(ids.len());
        for (id, present, linked, directory) in ids {
            if present {
                facts.add(if directory { events::FOLDER_DELETED } else { events::DELETED }, id);
            }
            if present && linked {
                memory::detach(db, id).await?;
            }
            deleted.push(id);
        }
        if !deleted.is_empty() {
            sqlx::query(
                "UPDATE file_catalog_entries SET present=false,operation_started_at=$2 WHERE id=ANY($1)
                 AND (present OR operation_started_at IS DISTINCT FROM $2)",
            )
            .bind(deleted)
            .bind(self.started_at)
            .execute(&mut *db)
            .await?;
        }
        self.reserve(db, &uri).await
    }

    pub(in crate::app::file_share::indexing) async fn rename(
        &self,
        db: &mut PgConnection,
        source: &str,
        destination: &Value,
        facts: &mut Facts,
    ) -> Result<(), sqlx::Error> {
        let source = self.canonical(source)?;
        let target = self.canonical(destination["uri"].as_str().ok_or_else(invalid)?)?;
        if source == target {
            return Ok(());
        }
        if source.ends_with("://") || target.ends_with("://") {
            return Err(invalid());
        }
        let prefix = format!("{}/", source.trim_end_matches('/'));
        let directory = destination["is_collection"] == true;
        let entries:Vec<(Uuid,String,Value)>=sqlx::query_as(
          "SELECT id,uri,descriptor FROM file_catalog_entries WHERE connection_id=$1 AND binding_stamp=$2
           AND runtime=$3 AND operation_started_at<=$4 AND present
           AND (uri=$5 OR uri=$6 OR ($7 AND starts_with(uri,$6))) ORDER BY length(uri),id FOR UPDATE")
          .bind(self.connection_id).bind(&self.stamp).bind(&self.runtime).bind(self.started_at)
          .bind(&source).bind(&prefix).bind(directory).fetch_all(&mut *db).await?;
        if !entries
            .first()
            .is_some_and(|(_, uri, _)| uri == &source || uri == &prefix)
        {
            // Reserve the old URI without reporting a move as a deletion.
            return self.delete(db, &source, &mut Facts::default()).await;
        }
        for (id, uri, mut value) in entries {
            let root = uri == source || uri == prefix;
            let new = if root {
                target.clone()
            } else {
                format!("{}/{}", target.trim_end_matches('/'), &uri[prefix.len()..])
            };
            // Overwrites must preserve the target's own identity and notes.
            let occupied: bool = sqlx::query_scalar(
                "SELECT EXISTS(SELECT FROM file_catalog_entries
              WHERE connection_id=$1 AND binding_stamp=$2 AND runtime=$3 AND uri_key=$4)
                 OR EXISTS(SELECT FROM file_catalog_entries
              WHERE connection_id=$1 AND binding_stamp=$2 AND runtime=$3
                AND operation_started_at>$5 AND present IS FALSE
                AND starts_with($6,rtrim(uri,'/')||'/'))",
            )
            .bind(self.connection_id)
            .bind(&self.stamp)
            .bind(&self.runtime)
            .bind(key(&new))
            .bind(self.started_at)
            .bind(&new)
            .fetch_one(&mut *db)
            .await?;
            if occupied {
                if root {
                    return self.delete(db, &source, &mut Facts::default()).await;
                }
                memory::detach(db, id).await?;
                sqlx::query("UPDATE file_catalog_entries SET present=false,operation_started_at=$2 WHERE id=$1")
                    .bind(id).bind(self.started_at).execute(&mut *db).await?;
                continue;
            }
            memory::move_entry(db, id, &new).await?;
            value["uri"] = json!(new);
            sqlx::query("UPDATE file_catalog_entries SET uri=$2,uri_key=$3,operation_started_at=$4,descriptor=$5 WHERE id=$1")
                .bind(id).bind(&new).bind(key(&new)).bind(self.started_at).bind(&value).execute(&mut *db).await?;
            self.reserve(db, &uri).await?;
            if root {
                let kind = if !directory {
                    events::MOVED
                } else if source.trim_end_matches('/').rsplit_once('/').map(|p| p.0)
                    == target.trim_end_matches('/').rsplit_once('/').map(|p| p.0)
                {
                    events::FOLDER_RENAMED
                } else {
                    events::FOLDER_MOVED
                };
                facts.add(kind, id);
            } else {
                self.observe(db, &value, facts).await?;
            }
        }
        Ok(())
    }
}

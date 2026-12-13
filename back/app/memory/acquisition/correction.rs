use super::*;

pub(super) struct Target {
    id: Uuid,
    revision: i32,
}

impl Target {
    pub(super) async fn lock(
        db: &mut PgConnection,
        agent: i32,
        args: &Value,
    ) -> Result<Option<Self>, InferenceError> {
        if args["contradicts_memory_id"].is_null() {
            return Ok(None);
        }
        let id = args["contradicts_memory_id"]
            .as_str()
            .and_then(|v| Uuid::parse_str(v).ok())
            .ok_or(INVALID)?;
        let revision = args["expected_revision"]
            .as_i64()
            .and_then(|v| i32::try_from(v).ok())
            .ok_or(INVALID)?;
        let valid:bool=sqlx::query_scalar("SELECT EXISTS(SELECT FROM public.memory_items m
            WHERE m.id=$1 AND m.owner_agent_id=$2 AND m.revision=$3 AND m.deleted_at IS NULL
            AND m.node_kind='memory' AND NOT m.source_managed AND m.metadata->>'evidence_validator' IS NULL
            AND NOT EXISTS(SELECT FROM public.memory_contact_items c WHERE c.item_id=m.id)
            AND NOT EXISTS(SELECT FROM public.memory_topic_contact_items c WHERE c.item_id=m.id)
            FOR UPDATE)").bind(id).bind(agent).bind(revision).fetch_one(db).await.map_err(|_|InferenceError::Storage)?;
        if !valid {
            return Err(INVALID);
        }
        Ok(Some(Self { id, revision }))
    }

    pub(super) async fn link(
        self,
        db: &mut PgConnection,
        agent: i32,
        work: Uuid,
        mut result: Value,
    ) -> Result<Value, InferenceError> {
        let Some(other) = result["memory_id"]
            .as_str()
            .and_then(|v| Uuid::parse_str(v).ok())
        else {
            return Ok(result);
        };
        if self.id == other {
            result["contradiction_linked"] = json!(false);
            result["error"] = json!("The proposed claim matches the target.");
            return Ok(result);
        }
        let source = format!("work:{work}");
        let key = digest(&format!(
            "{agent}\x1fcontradict\x1f{}\x1f{source}\x1f{}\x1f{other}",
            self.id, self.revision
        ));
        // Preserve the second claim in its own acquisition. The link's audit
        // does not retain its payload if it is later explicitly forgotten.
        let id = Uuid::new_v4();
        let acquisition:Uuid=sqlx::query_scalar("INSERT INTO public.memory_candidates
            (id,agent_id,action,target_item_id,title,content,source_kind,source_ref,status,idempotency_key,metadata,reviewed_at)
            VALUES($1,$2,'contradict',$3,'Correction','[linked fact]','work',$4,'accepted',$5,$6,statement_timestamp())
            ON CONFLICT(idempotency_key) DO UPDATE SET idempotency_key=excluded.idempotency_key
            RETURNING id")
            .bind(id).bind(agent).bind(self.id).bind(&source).bind(&key)
            .bind(json!({"resolution":"automatic","requested_by":"agent","target_revision":self.revision,
                "other_item_id":other,"result_memory_id":other,"result_source_backed":false}))
            .fetch_one(&mut *db).await.map_err(|_|InferenceError::Storage)?;
        sqlx::query("INSERT INTO public.memory_links(id,source_item_id,target_item_id,relation_type,created_by_agent_id,metadata)
            VALUES(gen_random_uuid(),$1,$2,'contradicts',$3,$4)
            ON CONFLICT(source_item_id,target_item_id,relation_type) DO UPDATE SET deleted_at=NULL,deleted_by=NULL")
            .bind(self.id).bind(other).bind(agent).bind(json!({"acquisition_id":acquisition})).execute(&mut *db)
            .await.map_err(|_|InferenceError::Storage)?;
        super::super::realtime::invalidate_agent(db, agent)
            .await
            .map_err(|_| InferenceError::Storage)?;
        result["acquisition_id"] = json!(acquisition);
        result["created"] = json!(id == acquisition);
        result["status"] = json!("accepted");
        result["contradiction_linked"] = json!(true);
        Ok(result)
    }
}

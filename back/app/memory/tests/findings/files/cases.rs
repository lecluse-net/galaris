#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL"]
async fn postgres_memory_finding_merge_files_preserves_notes_urls_and_attachment_ownership()
-> Result<(), Box<dyn std::error::Error>> {
    use crate::app::memory::graph_roots::tests::fixture;
    use axum::http::StatusCode;
    let f = fixture().await?;
    sqlx::query(
        "INSERT INTO role_privileges(role_id,privilege_id)
                 SELECT $1,id FROM privileges WHERE code='MEMORY_EDIT'",
    )
    .bind(f.role)
    .execute(&f.pool)
    .await?;
    for kind in ["attachment", "file"] {
        let mut tx = f.pool.begin().await?;
        let (keep, remove, finding) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
        let mut parents = Vec::new();
        for (node, text, title, word) in [
            (keep, "<p>First</p>", "Initial", "z"),
            (remove, "<p>Second</p>", "Edited", "a"),
        ] {
            let managed = if kind == "file" {
                "file_catalogue"
            } else {
                "attachment"
            };
            sqlx::query(
                "INSERT INTO memory_items(id,owner_agent_id,node_kind,title,metadata,keywords,provider_code,
                     resource_id,content,content_hash,media_type,size_bytes,file_sha256,
                     source_managed,managed_source_kind,managed_source_ref,read_only,deletion_protected)
                 VALUES($1,$2,$3,$4,$5,$6,'native',gen_random_uuid()::text,$7,$8,'text/html',
                        octet_length($7::text),repeat('a',64),true,$9,$1::uuid::text,$10,true)"
            ).bind(node).bind(f.agent).bind(kind).bind(title)
                .bind(json!({"catalogue_manual_title":node==remove,"catalogue_manual_content":kind=="file"&&node==remove}))
                .bind(json!([word])).bind(text).bind(digest(text)).bind(managed).bind(kind=="attachment")
                .execute(&mut *tx).await?;
            snapshot_revision(&mut tx, node, None).await?;
            sqlx::query(
                "INSERT INTO memory_urls(id,memory_node_id,url)
                         VALUES(gen_random_uuid(),$1,'console://common'),(gen_random_uuid(),$1,$2)",
            )
            .bind(node)
            .bind(format!("console://{word}"))
            .execute(&mut *tx)
            .await?;
            if kind == "attachment" {
                let parent = Uuid::new_v4();
                parents.push(parent);
                sqlx::query("WITH config AS (
                       INSERT INTO share_configs(id,resource_kind) VALUES(gen_random_uuid(),'document') RETURNING id
                    ) INSERT INTO documents(id,share_id,share_kind,title,owner_agent_id,provider_code,
                          resource_id,content,content_hash)
                      SELECT $1,id,'document','Album',$2,'native',$1::uuid::text,'',$3 FROM config")
                    .bind(parent).bind(f.agent).bind(digest("")).execute(&mut *tx).await?;
                sqlx::query(
                    "INSERT INTO document_attachments(id,document_id,memory_item_id)
                             VALUES(gen_random_uuid(),$1,$2)",
                )
                .bind(parent)
                .bind(node)
                .execute(&mut *tx)
                .await?;
            }
        }
        sqlx::query(
            "INSERT INTO memory_findings(id,kind,primary_item_id,related_item_id,
                    primary_revision,related_revision,threshold,score,proposed_action,fingerprint)
                    VALUES($1,'duplicate',$2,$3,1,1,1,1,'merge_keep_oldest',$1::uuid::text)",
        )
        .bind(finding)
        .bind(keep)
        .bind(remove)
        .execute(&mut *tx)
        .await?;
        sqlx::query(
            "INSERT INTO memory_links(id,source_item_id,target_item_id,relation_type)
                     VALUES(gen_random_uuid(),$1,$2,'related')",
        )
        .bind(keep)
        .bind(remove)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        let apply = || {
            f.client
                .post(format!(
                    "{}/findings/{finding}/apply",
                    f.url.trim_end_matches("/graph")
                ))
                .bearer_auth(&f.token)
                .json(&json!({"canonical_item_id":keep}))
                .send()
        };
        if kind == "attachment" {
            assert_eq!(apply().await?.status(), StatusCode::CONFLICT);
            sqlx::query("UPDATE document_attachments SET document_id=$1 WHERE memory_item_id=$2")
                .bind(parents[0])
                .bind(remove)
                .execute(&f.pool)
                .await?;
        }
        let response = apply().await?;
        let status = response.status();
        let body: Value = response.json().await?;
        assert_eq!(status, StatusCode::OK, "{kind}: {body}");
        assert_eq!(body["status"], "applied");
        let merged:bool=sqlx::query_scalar(
            r#"SELECT a.title='Edited' AND a.content='<p>First</p><p>Second</p>'
                  AND a.keywords='["a","z"]' AND a.primary_url='console://a'
                  AND a.search_text LIKE '%First%Second%console://a%console://common%console://z'
                  AND b.deleted_at IS NOT NULL AND b.file_sha256 IS NULL AND b.metadata->>'merged_into'=a.id::text
                  AND (SELECT count(*) FROM memory_urls WHERE memory_node_id=a.id)=3
                  AND NOT EXISTS(SELECT FROM memory_links WHERE source_item_id=a.id AND deleted_at IS NULL)
                  AND EXISTS(SELECT FROM memory_automation_jobs WHERE kind='semantic_index'
                             AND payload->>'item_id'=a.id::text AND payload->>'source_fingerprint'=a.semantic_fingerprint)
               FROM memory_items a,memory_items b WHERE a.id=$1 AND b.id=$2"#
        ).bind(keep).bind(remove).fetch_one(&f.pool).await?;
        assert!(merged, "{kind}");
        if kind == "attachment" {
            assert!(sqlx::query_scalar::<_,bool>(
                "SELECT (SELECT count(*) FROM document_attachments WHERE memory_item_id=$1)=2
                    AND (SELECT count(*) FROM memory_revisions WHERE item_id=$1)=4
                    AND NOT EXISTS(SELECT FROM memory_revisions WHERE item_id=$2)
                    AND content='' AND resource_id='merged' AND size_bytes=0 FROM memory_items WHERE id=$2"
            ).bind(keep).bind(remove).fetch_one(&f.pool).await?);
        }
    }
    f.server.abort();
    Ok(())
}

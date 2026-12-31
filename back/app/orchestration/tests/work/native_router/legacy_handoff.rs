//! Transferring an untouched signed draft to the Rust scheduler.
use super::*;
use native_text::initial;

pub(super) async fn verify(
    pool: &PgPool,
    base: &str,
    agent: i32,
    owner: &str,
    reader: &str,
    key: &Encryption,
    (user, role): (i32, i32),
) {
    let transport = provider_transport().unwrap();
    let client = transport.inner().unwrap();
    let command = |id: Uuid, action: &str, token: &str| {
        client
            .post(format!("{base}/{id}/{action}"))
            .bearer_auth(token)
    };
    let mut ids = Vec::new();
    for paused in [false, true, false, false, false, false] {
        // Recreate the pre-cutover queue directly. Today's HTTP endpoint
        // always selects the native worker and cannot issue a shared ticket.
        let id = Uuid::new_v4();
        let objective = if paused {
            "<p>Pending review.</p>"
        } else {
            "<p>Answer the synthetic work.</p>"
        };
        let mut data = json!({"language":"en","_original_demand":objective,
            "execution_scope":native_create::draft_scope(id,objective,1)});
        if paused {
            data["pause_reasons"] = json!(["user"]);
        }
        let mut tx = pool.begin().await.unwrap();
        sqlx::query("INSERT INTO public.work
            (id,label,agent_id,requester_user_id,created_by,updated_by,ai,cost,objective,objective_media_type,
             data,lifecycle_timing,status,paused,effort)
            VALUES ($1,'Synthetic handoff',$2,$3,$3,$3,false,0,$4,'text/html',$5,
                jsonb_build_object('phase','CREATE','state',$6::text,'enqueued_at',now(),
                  'phases','{}'::jsonb,'seconds','{}'::jsonb),'CREATE',$7,'standard')")
            .bind(id).bind(agent).bind(user).bind(objective).bind(data)
            .bind(if paused {"user_pause"} else {"queue"}).bind(paused)
            .execute(&mut *tx).await.unwrap();
        initial::coexist::remember(&mut tx, id, user, Some(role), Some(key))
            .await
            .unwrap();
        tx.commit().await.unwrap();
        let work = response(
            client.get(format!("{base}/{id}")).bearer_auth(reader),
            StatusCode::OK,
        )
        .await;
        assert!(work["data"].get("native_initial").is_none());
        let state:(bool, bool, i32, bool)=sqlx::query_as(
            "SELECT lease_owner IS NULL,lease_token IS NULL,attempt_count,paused FROM public.work WHERE id=$1"
        ).bind(id).fetch_one(pool).await.unwrap();
        assert_eq!(state, (true, true, 0, paused));
        ids.push(id);
    }
    let [automatic, held, old, unsafe_id, copied, started]: [Uuid; 6] = ids.try_into().unwrap();
    client
        .put(format!("{base}/{held}"))
        .bearer_auth(owner)
        .header("X-Editorial-Profile-Version", "1")
        .json(&json!({"expected_revision":1,"objective":"<p>Answer the synthetic work.</p>"}))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    // Model a pre-ticket draft, a checkpoint left behind by a previous
    // scheduler and a replay of another submission's signed role.
    sqlx::query("UPDATE public.work SET data=data-'native_initial' WHERE id=$1")
        .bind(old)
        .execute(pool)
        .await
        .unwrap();
    sqlx::query("UPDATE public.work SET data=data || jsonb_build_object('_agent_run_checkpoint','{}'::jsonb) WHERE id=$1")
        .bind(unsafe_id).execute(pool).await.unwrap();
    sqlx::query(
        "UPDATE public.work SET data=jsonb_set(data,'{native_initial}',
        (SELECT data->'native_initial' FROM public.work WHERE id=$2)) WHERE id=$1",
    )
    .bind(copied)
    .bind(automatic)
    .execute(pool)
    .await
    .unwrap();
    // Historical inconsistencies must fail closed even if attempt_count
    // still suggests that a worker never picked up the request.
    sqlx::query("INSERT INTO public.work_attempts(id,work_id,attempt_number,phase,status,worker_id,lease_token,finished_at)
        VALUES(gen_random_uuid(),$1,1,'CREATE','ERROR','synthetic-python-scheduler',gen_random_uuid(),now())")
        .bind(started).execute(pool).await.unwrap();
    for id in [held, old, unsafe_id, copied, started] {
        assert!(!initial::claim(pool, id, Some(key)).await.unwrap());
    }
    assert_eq!(
        command(unsafe_id, "run", owner)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::CONFLICT
    );
    assert_eq!(
        command(started, "run", owner)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::CONFLICT
    );
    assert_eq!(
        command(held, "resume", reader)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::FORBIDDEN
    );
    let cursor = sqlx::query_as(
        "SELECT created_at-interval '1 microsecond',id FROM public.work WHERE id=$1",
    )
    .bind(automatic)
    .fetch_one(pool)
    .await
    .unwrap();
    let selected = initial::candidates(pool, Some(cursor)).await.unwrap();
    assert!(selected.iter().any(|(_, id)| *id == automatic));
    assert!(!selected.iter().any(|(_, id)| *id == held || *id == old));

    for (id, action) in [
        (automatic, None),
        (held, Some("resume")),
        (old, Some("run")),
    ] {
        if let Some(action) = action {
            let response = command(id, action, owner).send().await.unwrap();
            assert_eq!(
                response.status(),
                StatusCode::OK,
                "{}",
                response.text().await.unwrap()
            );
        } else {
            let (left, right) = tokio::join!(
                initial::claim(pool, id, Some(key)),
                initial::claim(pool, id, Some(key))
            );
            assert_ne!(left.unwrap(), right.unwrap());
        }
        let result = tokio::time::timeout(Duration::from_secs(12), async {
            loop {
                let row: Value = client
                    .get(format!("{base}/{id}/full"))
                    .bearer_auth(reader)
                    .send()
                    .await
                    .unwrap()
                    .error_for_status()
                    .unwrap()
                    .json()
                    .await
                    .unwrap();
                if matches!(row["status"].as_str(), Some("SUCCESS" | "ERROR")) {
                    break row;
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        })
        .await
        .unwrap();
        assert_eq!(result["status"], "SUCCESS", "{result}");
        assert_eq!(
            result["execution_result"]["result"],
            "Synthetic Work answer"
        );
        assert!(!initial::claim(pool, id, Some(key)).await.unwrap());
        let calls: Vec<String> = sqlx::query_scalar(
            "SELECT purpose FROM public.llm_calls WHERE work_id=$1 ORDER BY started_at,id",
        )
        .bind(id)
        .fetch_all(pool)
        .await
        .unwrap();
        assert_eq!(calls, ["agent.dispatch", "agent.exec"]);
    }
    let preserved: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM public.work w WHERE w.id=ANY($1) AND w.status='CREATE'
          AND w.lease_owner IS NULL AND w.attempt_count=0 AND NOT w.paused
          AND NOT EXISTS(SELECT FROM public.llm_calls c WHERE c.work_id=w.id)",
    )
    .bind(vec![unsafe_id, copied, started])
    .fetch_one(pool)
    .await
    .unwrap();
    assert_eq!(preserved, 3);
}

use super::*;

pub(super) async fn exercise(
    pool: &PgPool,
    client: &reqwest::Client,
    endpoint: &str,
    source: &Source,
    key: &str,
    anchor: Uuid,
    causal: Uuid,
) {
    let url = format!("{}/processes", endpoint.strip_suffix("/messages").unwrap());
    let selected = format!("{url}?from_message_id={anchor}");
    let actor = token(source.requester, source.role, "requester", source.room, key);
    let outsider = token(source.other, source.role, "other", source.room, key);
    assert_eq!(
        read(client, &selected, &actor).await.0,
        StatusCode::FORBIDDEN
    );
    sqlx::query(
        "INSERT INTO public.role_privileges(role_id,privilege_id)
        SELECT $1,id FROM public.privileges WHERE code='PROCESS_READ'",
    )
    .bind(source.role)
    .execute(pool)
    .await
    .unwrap();
    assert_eq!(
        read(client, &selected, &outsider).await.0,
        StatusCode::FORBIDDEN
    );
    let share = Uuid::new_v4();
    let direct = Uuid::new_v4();
    let indirect = Uuid::new_v4();
    let code = format!("fixture-{share}");
    sqlx::query(r#"WITH sharing AS (
        INSERT INTO public.share_configs(id,resource_kind) VALUES($1,'process') RETURNING id
    ), service AS (
        INSERT INTO public.services(code,label,description,connection_schema)
        VALUES($2,'Synthetic','','{}') RETURNING id
    ), definition AS (
        INSERT INTO public.process_definitions(agent_id,service_id,engine_process_id,label,code,share_id,share_kind)
        SELECT $3,service.id,$2,'Fixture',$2,sharing.id,'process' FROM sharing,service RETURNING id
    ), runs AS (
        INSERT INTO public.process_runs(id,process_id,launcher_agent_id,await_work_id,engine_code,correlation_id,
                                         callback_token,status,output,execution_state,created_at)
        SELECT candidate.id,definition.id,$3,candidate.work,'galaris',candidate.id::text,
               'private-sentinel','success','{"result":"done"}','{"private-sentinel":true}',candidate.created
        FROM definition CROSS JOIN (VALUES
            ($4::uuid,NULL::uuid,now()), ($5::uuid,$6::uuid,now()-interval '1 second'),
            (gen_random_uuid(),NULL,now()+interval '1 second')
        ) candidate(id,work,created)
        RETURNING id
    )
    INSERT INTO public.conversation_process_links(id,round_id,process_run_id,action_key,notification_state)
    SELECT gen_random_uuid(),l.round_id,runs.id,'synthetic','DELIVERED'
    FROM runs JOIN public.conversation_round_messages l ON l.message_id=$7 WHERE runs.id=$4 LIMIT 1"#)
        .bind(share).bind(&code).bind(source.agent).bind(direct).bind(indirect).bind(causal).bind(anchor)
        .execute(pool).await.unwrap();
    let (status, hidden) = read(client, &selected, &actor).await;
    assert_eq!(status, StatusCode::OK, "{hidden}");
    assert_eq!(
        hidden,
        json!({"items":[],"page":1,"page_size":50,"total":0})
    );
    sqlx::query(
        "INSERT INTO public.share_grants(id,share_id,user_id) VALUES(gen_random_uuid(),$1,$2)",
    )
    .bind(share)
    .bind(source.requester)
    .execute(pool)
    .await
    .unwrap();
    for (page, id) in [(1, direct), (2, indirect)] {
        let (_, body) = read(
            client,
            &format!("{selected}&page={page}&page_size=1"),
            &actor,
        )
        .await;
        assert_eq!(body["total"], 2, "{body}");
        assert_eq!(body["items"][0]["id"], json!(id));
        assert_eq!(body["items"][0]["output"]["result"], "done");
        assert!(!body.to_string().contains("private-sentinel"));
    }
    assert_eq!(
        read(
            client,
            &format!("{url}?from_message_id={}", Uuid::new_v4()),
            &actor
        )
        .await
        .1["total"],
        0
    );
    sqlx::query("DELETE FROM public.share_grants WHERE share_id=$1")
        .bind(share)
        .execute(pool)
        .await
        .unwrap();
    assert_eq!(read(client, &selected, &actor).await.1["total"], 0);
}

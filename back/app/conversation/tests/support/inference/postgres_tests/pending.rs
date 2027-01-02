use super::*;
use crate::app::{
    conversation::execution_port::checkpoint::effects::EffectCall,
    conversation::mcp_port::native::{self, Context, Outcome},
};
use sqlx::{Acquire, Postgres, Transaction};

pub(super) async fn check(
    tx: &mut Transaction<'_, Postgres>,
    ctx: &Context,
    call: &EffectCall,
    agent: i32,
    requester: i32,
    room: Uuid,
) -> Result<(), Box<dyn std::error::Error>> {
    let mut probe = tx.begin().await?;
    sqlx::query("INSERT INTO public.services(code,label,description,connection_schema) VALUES('galaris','Galaris','','{}'),('process','Process','','{}') ON CONFLICT(code) DO NOTHING").execute(&mut *probe).await?;
    let account:i32=sqlx::query_scalar("INSERT INTO public.connections(agent_id,service_id,active) SELECT $1,id,true FROM public.services WHERE code='process' RETURNING id").bind(agent).fetch_one(&mut *probe).await?;
    let defs = native::catalogue(&mut probe, ctx).await?;
    let permit = &defs
        .iter()
        .find(|d| d.name == "process_pending")
        .expect("participant choices")
        .binding;
    let mut action = call.clone();
    action.tool_name = "process_pending".into();
    let declarations = json!([{"name":"age","type":"int","nullable":false}]);
    let graph = json!({"schema_version":"galaris.bpmn/v2","variables":declarations,"nodes":[{"id":"human","kind":"human_task","outputs":["age"]}]});
    let run = Uuid::new_v4();
    let attempt = Uuid::new_v4();
    sqlx::query("INSERT INTO public.share_configs(id,resource_kind) VALUES($1,'process')")
        .bind(run)
        .execute(&mut *probe)
        .await?;
    sqlx::query("WITH d AS(INSERT INTO public.process_definitions(agent_id,service_id,engine_process_id,label,share_id,share_kind)
  SELECT $1,id,$3,'Assigned decision',$2,'process' FROM public.services WHERE code='galaris' RETURNING id)
  INSERT INTO public.process_runs(id,process_id,launcher_agent_id,engine_code,correlation_id,callback_token,status,launch_snapshot)
  SELECT $2,id,$1,'galaris',$3,'test-only','waiting',$4 FROM d").bind(agent).bind(run).bind(run.to_string()).bind(json!({"definition":{"graph":graph}})).execute(&mut *probe).await?;
    sqlx::query("WITH n AS(INSERT INTO public.process_node_runs(id,run_id,node_key,occurrence,status,context) VALUES(gen_random_uuid(),$1,'human','one','waiting',$2) RETURNING id)
   INSERT INTO public.process_node_attempts(id,node_run_id,number,status) SELECT $3,id,1,'human_waiting' FROM n")
 .bind(run).bind(json!({"human_user_id":requester})).bind(attempt).execute(&mut *probe).await?;
    for (reference, assigned, peer) in [
        ("SYN0001", requester, requester),
        ("SYN0002", requester + 1, requester),
        ("SYN0003", requester, requester + 1),
    ] {
        sqlx::query("INSERT INTO public.messenger_interactions(id,reference,kind,agent_id,connection_id,service_id,room_id,user_id,title,body,options,metadata,free_text)
      SELECT gen_random_uuid(),$1,'process_human_activity',$2,c.id,c.service_id,r.id::text,$4,'Review','Instructions','[]',$5,true
      FROM public.messenger_rooms r JOIN public.connections c ON r.connection_id=c.id WHERE r.id=$3")
        .bind(reference).bind(agent).bind(room).bind(format!("user:{peer}"))
        .bind(json!({"attempt_id":attempt,"run_id":run,"interpretation_required":true,"assigned_user_id":assigned,"input":{"value":true},"outputs":declarations,"files":[],"secret":"omit"})).execute(&mut *probe).await?;
    }
    let Outcome::Completed(value) = native::invoke(&mut probe, ctx, permit, &action).await? else {
        panic!("read choices")
    };
    assert_eq!(
        value,
        json!({"page":1,"has_more":false,"items":[{"reference":"SYN0001","title":"Review","instructions":"Instructions","input":{"value":true},"outputs":declarations,"files":[]}]})
    );
    native::verify_receipt(&mut probe, ctx, permit, &action, &value).await?;
    let writer = defs
        .iter()
        .find(|d| d.name == "process_respond")
        .expect("human completion");
    let mut reply = action.clone();
    reply.policy = writer.policy;
    reply.tool_name = writer.name.clone();
    reply.tool_call_id = "respond".to_owned();
    reply.operation_id = Uuid::new_v4();
    reply.arguments =
        serde_json::from_value(json!({"reference":"#syn0001","output":{"age":"27"}}))?;
    // Generic authorization does not establish a fresh human reply.
    assert!(matches!(
        native::respond_to_process(&mut probe, ctx, &writer.binding, &reply).await,
        Err(crate::app::inference::contracts::InferenceError::Forbidden)
    ));
    let admitted=sqlx::query("UPDATE public.messenger_messages SET status='admitted',sender_messenger_user_id=messenger_user_id,created_by=$2
      WHERE messenger_room_id=$1 AND requester_user_id=$2").bind(room).bind(requester).execute(&mut *probe).await?.rows_affected();
    assert_eq!(admitted, 1);
    assert!(matches!(
        native::respond_to_process(&mut probe, ctx, &writer.binding, &reply).await?,
        Outcome::Rejected(_)
    ));
    reply.arguments.insert("output".into(), json!({"age":27}));
    for reference in ["SYN0002", "SYN0003"] {
        reply.arguments.insert("reference".into(), json!(reference));
        assert!(
            native::respond_to_process(&mut probe, ctx, &writer.binding, &reply)
                .await
                .is_err()
        );
    }
    reply
        .arguments
        .insert("reference".into(), json!("#syn0001"));
    let mut trial = probe.begin().await?;
    let Outcome::Completed(receipt) =
        native::respond_to_process(&mut trial, ctx, &writer.binding, &reply).await?
    else {
        panic!()
    };
    assert_eq!(
        receipt,
        json!({"completed":true,"reference":"SYN0001","applied":true})
    );
    let stored: serde_json::Value = sqlx::query_scalar(
        "SELECT receipt FROM public.process_node_attempts WHERE id=$1 AND status='completed'",
    )
    .bind(attempt)
    .fetch_one(&mut *trial)
    .await?;
    assert_eq!(stored, json!({"age":{"type":"int","value":27}}));
    native::verify_receipt(&mut trial, ctx, permit, &action, &value).await?;
    native::verify_receipt(&mut trial, ctx, &writer.binding, &reply, &receipt).await?;
    let Outcome::Completed(second) =
        native::respond_to_process(&mut trial, ctx, &writer.binding, &reply).await?
    else {
        panic!()
    };
    assert_eq!(second["applied"], false);
    reply.arguments.insert("output".into(), json!({"age":28}));
    assert!(
        native::respond_to_process(&mut trial, ctx, &writer.binding, &reply)
            .await
            .is_err()
    );
    trial.rollback().await?;
    sqlx::query("UPDATE public.process_runs SET status='cancelled' WHERE id=$1")
        .bind(run)
        .execute(&mut *probe)
        .await?;
    assert!(
        native::respond_to_process(&mut probe, ctx, &writer.binding, &reply)
            .await
            .is_err()
    );
    assert!(
        native::verify_receipt(&mut probe, ctx, permit, &action, &value)
            .await
            .is_err()
    );
    let Outcome::Completed(empty) = native::invoke(&mut probe, ctx, permit, &action).await? else {
        panic!("empty choices")
    };
    assert_eq!(empty["items"], json!([]));
    sqlx::query("INSERT INTO connection_function_state(connection_id,function_name,enabled,state)
        VALUES($1,'process_pending',true,'ask')").bind(account).execute(&mut *probe).await?;
    let offered = native::catalogue(&mut probe, ctx).await?;
    let pending = offered.iter().find(|entry| entry.name == "process_pending").unwrap();
    assert!(native::conversation_approval::required(ctx, &pending.binding));
    assert!(native::invoke(&mut probe, ctx, &pending.binding, &action).await.is_err());
    sqlx::query("DELETE FROM connection_function_state WHERE connection_id=$1 AND function_name='process_pending'")
        .bind(account).execute(&mut *probe).await?;
    sqlx::query("UPDATE public.connections SET active=false WHERE id=$1")
        .bind(account)
        .execute(&mut *probe)
        .await?;
    assert!(
        native::verify_receipt(&mut probe, ctx, permit, &action, &empty)
            .await
            .is_err()
    );
    probe.rollback().await?;
    Ok(())
}

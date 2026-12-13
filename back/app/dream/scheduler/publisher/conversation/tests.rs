use super::count;
use crate::core::{database, settings::Settings};
use sha2::{Digest, Sha256};
use uuid::Uuid;

#[tokio::test]
#[ignore = "requires a synchronized disposable PostgreSQL database"]
async fn postgres_dream_pending_conversation_reuses_receipts_until_media_changes()
-> Result<(), Box<dyn std::error::Error>> {
    let env = Settings::from_env()?;
    assert_eq!(env.app_env, "test");
    assert_eq!(env.database.name, "rust_test");
    let pool = database::pool(&env.database);
    let mut tx = pool.begin().await?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ")
        .execute(&mut *tx)
        .await?;
    let base = count(&mut tx).await?;
    let round = Uuid::new_v4();
    let message = Uuid::new_v4();
    let connection: i32 = sqlx::query_scalar(
        "WITH title AS (INSERT INTO public.titles(label,gender) VALUES('Synthetic','F') RETURNING id),
         usr AS (INSERT INTO public.users(email,hashed_password,is_active)
             VALUES($1,'synthetic',true) RETURNING id),
         agent AS (INSERT INTO public.agents(code,user_id,title_id,first_name,last_name)
             SELECT $2,usr.id,title.id,'Ana','Field' FROM title,usr RETURNING id),
         service AS (INSERT INTO public.services(code,label,description,connection_schema)
             VALUES($2,'Synthetic provider','','{}') RETURNING id)
         INSERT INTO public.connections(service_id,agent_id,active)
         SELECT service.id,agent.id,true FROM service,agent RETURNING id",
    )
    .bind(format!("dream-{round}@example.invalid"))
    .bind(format!("dream-{}", round.simple()))
    .fetch_one(&mut *tx)
    .await?;
    sqlx::query(
        "WITH topic AS (INSERT INTO public.topics(id,title)
             VALUES(gen_random_uuid(),'Synthetic topic') RETURNING id),
         item AS (INSERT INTO public.memory_items(id,owner_agent_id,resource_id,content_hash)
             SELECT gen_random_uuid(),agent_id,'synthetic-contact',repeat('0',64)
             FROM public.connections WHERE id=$1 RETURNING id),
         room AS (INSERT INTO public.messenger_rooms(id,connection_id,external_id,label,kind,conversation_type)
             VALUES(gen_random_uuid(),$1,'garden','Garden','direct','text') RETURNING id,external_id),
         turn AS (INSERT INTO public.conversation_rounds(id,room_id,status,topic_id,contact_memory_item_id)
             SELECT $2,room.id,'SUCCEEDED',topic.id,item.id FROM room,topic,item RETURNING id),
         msg AS (INSERT INTO public.messenger_messages(id,connection_id,service_id,platform,remote_message_id,
             direction,messenger_room_id,room_id,text,metadata)
             SELECT $3,$1,c.service_id,'synthetic','source-message','inbound',room.id,room.external_id,' ','{}'
             FROM room JOIN public.connections c ON c.id=$1 RETURNING id)
         INSERT INTO public.conversation_round_messages(round_id,message_id,role,sequence)
         SELECT turn.id,msg.id,'input',1 FROM turn,msg",
    )
    .bind(connection)
    .bind(round)
    .bind(message)
    .execute(&mut *tx)
    .await?;
    assert_eq!(count(&mut tx).await?, base);
    sqlx::query("UPDATE public.messenger_messages SET text='Synthetic' WHERE id=$1")
        .bind(message)
        .execute(&mut *tx)
        .await?;
    assert_eq!(count(&mut tx).await?, base + 1);
    let receipt = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO public.dream_receipts(id,mechanism_key,subject_kind,subject_id,status)
         VALUES($1,'memory.extract_conversation_round','conversation_round',$2,'retry')",
    )
    .bind(receipt)
    .bind(round.to_string())
    .execute(&mut *tx)
    .await?;
    assert_eq!(count(&mut tx).await?, base);
    for (application, pending) in [("[]", 1), ("[{}]", 0)] {
        sqlx::query(
            "UPDATE public.dream_receipts SET status='success',
             prepared_payload=jsonb_build_object('decision',jsonb_build_object('operations','[{}]'::jsonb),
               'application',jsonb_build_object('operations',$2::text::jsonb)) WHERE id=$1",
        )
        .bind(receipt)
        .bind(application)
        .execute(&mut *tx)
        .await?;
        assert_eq!(count(&mut tx).await?, base + pending);
    }
    sqlx::query(
        r#"UPDATE public.messenger_messages SET metadata='{"conversation_audio_transcripts":{"a":"Voice"}}'
           WHERE id=$1"#,
    )
    .bind(message)
    .execute(&mut *tx)
    .await?;
    assert_eq!(count(&mut tx).await?, base + 1);
    let revision = format!(r#"{message}:Synthetic:{{"a": "Voice"}}|"#);
    let subject = format!("{round}:{:x}", Sha256::digest(revision.as_bytes()));
    sqlx::query(
        "INSERT INTO public.dream_receipts(id,mechanism_key,subject_kind,subject_id,status)
         VALUES(gen_random_uuid(),'memory.extract_conversation_round','conversation_round',$1,'success')",
    )
    .bind(subject)
    .execute(&mut *tx)
    .await?;
    assert_eq!(count(&mut tx).await?, base);

    // File-only input uses the original receipt until an owned analysis becomes available.
    let file = Uuid::new_v4();
    sqlx::query(
        "WITH msg AS (UPDATE public.messenger_messages SET text='',metadata='{}' WHERE id=$1 RETURNING id),
         file AS (INSERT INTO public.messenger_files(id,connection_id,name,kind)
             VALUES($2,$3,'Synthetic document','file') RETURNING id)
         INSERT INTO public.messenger_message_files(message_id,position,file_id)
         SELECT msg.id,0,file.id FROM msg,file",
    )
    .bind(message)
    .bind(file)
    .bind(connection)
    .execute(&mut *tx)
    .await?;
    assert_eq!(count(&mut tx).await?, base);
    let ancestor = Uuid::new_v4();
    sqlx::query(
        "WITH parent AS (INSERT INTO public.work(id,label,agent_id,ai,cost,deleted_at)
             SELECT $1,'Ancestor',agent_id,false,0,now() FROM public.connections WHERE id=$2 RETURNING id,agent_id),
         root AS (INSERT INTO public.work(id,label,agent_id,ai,cost,parent_id)
             SELECT gen_random_uuid(),'Root',agent_id,false,0,id FROM parent RETURNING id,agent_id),
         link AS (INSERT INTO public.conversation_work_links(id,round_id,work_id,action_key)
             SELECT gen_random_uuid(),$3,id,'test' FROM root),
         child AS (INSERT INTO public.work(id,label,agent_id,ai,cost,source_work_id)
             SELECT gen_random_uuid(),'Analysis',agent_id,false,0,id FROM root RETURNING id,agent_id)
         INSERT INTO public.llm_document_analyses(id,agent_id,work_id,input,status,output,created_at,updated_at)
         SELECT gen_random_uuid(),agent_id,id,jsonb_build_object('uri',$4::text),'success','{}',now(),now() FROM child",
    )
    .bind(ancestor)
    .bind(connection)
    .bind(round)
    .bind(format!("synthetic://garden/{file}"))
    .execute(&mut *tx)
    .await?;
    assert_eq!(count(&mut tx).await?, base + 1);
    sqlx::query(r#"UPDATE public.work SET data='{"memory_capture":false}' WHERE id=$1"#)
        .bind(ancestor)
        .execute(&mut *tx)
        .await?;
    assert_eq!(count(&mut tx).await?, base);
    tx.rollback().await?;
    Ok(())
}

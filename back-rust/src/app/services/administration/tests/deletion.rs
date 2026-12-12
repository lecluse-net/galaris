//! A single human confirmation must remove only the reviewed identities, even
//! when the operation also has to settle waits belonging to unrelated services.
use super::{PgPool, Uuid, Value, json};

pub(super) struct Waits {
    parent: Uuid,
    child: Uuid,
    run: Uuid,
    share: Uuid,
    request: Uuid,
    work: Uuid,
    held: Uuid,
    round: Uuid,
    voice: Uuid,
    deep: Uuid,
    prompt: Uuid,
}

impl Waits {
    pub(super) async fn seed(
        pool: &PgPool,
        service: i32,
        connection: i32,
        user: i32,
        agent: i32,
    ) -> Self {
        let [
            parent,
            child,
            run,
            share,
            request,
            work,
            held,
            round,
            voice,
            deep,
            prompt,
            session,
            voice_session,
            room,
            voice_room,
            message,
        ] = std::array::from_fn(|_| Uuid::new_v4());
        let mut tx = pool.begin().await.unwrap();
        sqlx::query("INSERT INTO public.work (id,agent_id,label,status,ai,cost,paused,data,messenger_connection_id)
            VALUES ($1,$2,'Waiting parent','DISPATCH',true,0,true,'{\"pause_reasons\":[\"await\"]}',$3)")
            .bind(parent).bind(agent).bind(connection).execute(&mut *tx).await.unwrap();
        sqlx::query("INSERT INTO public.work (id,parent_id,source_work_id,agent_id,label,status,ai,cost,paused,data)
            VALUES ($1,$2,$2,$3,'Process result','DISPATCH',false,0,true,$4)")
            .bind(child).bind(parent).bind(agent)
            .bind(json!({"pause_reasons":["await"],"awaiting_reply":{"kind":"process","run_id":run}}))
            .execute(&mut *tx).await.unwrap();
        sqlx::query("INSERT INTO public.share_configs(id,resource_kind) VALUES ($1,'process')")
            .bind(share)
            .execute(&mut *tx)
            .await
            .unwrap();
        let process:i32=sqlx::query_scalar("INSERT INTO public.process_definitions
            (service_id,engine_process_id,label,share_id,share_kind) VALUES($1,'synthetic','Synthetic',$2,'process') RETURNING id")
            .bind(service).bind(share).fetch_one(&mut *tx).await.unwrap();
        sqlx::query("INSERT INTO public.process_runs
            (id,root_run_id,process_id,launcher_agent_id,engine_code,correlation_id,callback_token,status,work_id,await_work_id)
            VALUES ($1,$1,$2,$3,'synthetic',$4,'synthetic','running',$5,$6)")
            .bind(run).bind(process).bind(agent).bind(run.to_string()).bind(parent).bind(child)
            .execute(&mut *tx).await.unwrap();

        let chat: i32 = sqlx::query_scalar(
            "INSERT INTO public.connections(service_id,agent_id,singleton_key,active)
            SELECT id,$1,0,true FROM public.services WHERE code='chat' RETURNING id",
        )
        .bind(agent)
        .fetch_one(&mut *tx)
        .await
        .unwrap();
        for id in [room, voice_room] {
            sqlx::query("INSERT INTO public.messenger_rooms (id,connection_id,external_id,label,kind,conversation_type)
            VALUES($1,$2,$3,'Synthetic','direct','direct')").bind(id).bind(chat).bind(id.to_string())
                .execute(&mut *tx).await.unwrap();
        }
        sqlx::query("INSERT INTO public.voice_sessions (id,messenger_room_id,started_at) VALUES($1,$2,now())")
            .bind(voice_session).bind(voice_room).execute(&mut *tx).await.unwrap();
        sqlx::query(
            "INSERT INTO public.conversation_rounds (id,room_id,voice_session_id,status)
                     VALUES ($1,$2,NULL,'WAITING_APPROVAL'),($3,$4,$5,'WAITING_APPROVAL')",
        )
        .bind(round)
        .bind(room)
        .bind(voice)
        .bind(voice_room)
        .bind(voice_session)
        .execute(&mut *tx)
        .await
        .unwrap();
        sqlx::query("INSERT INTO public.messenger_messages(id,connection_id,platform,remote_message_id,direction,messenger_room_id)
                     VALUES ($1,$2,'internal',$3,'inbound',$4)")
            .bind(message).bind(chat).bind(message.to_string()).bind(room).execute(&mut *tx).await.unwrap();
        sqlx::query("INSERT INTO public.deep_sessions(id,room_id,agent_id,requester_user_id,driver_code,target)
                     VALUES($1,$2,$3,$4,'claude_embedded','{}')")
            .bind(session).bind(room).bind(agent).bind(user).execute(&mut *tx).await.unwrap();
        sqlx::query(
            "INSERT INTO public.deep_submissions(id,session_id,message_id,state,last_sequence)
                     VALUES($1,$2,$3,'waiting_approval',0)",
        )
        .bind(deep)
        .bind(session)
        .bind(message)
        .execute(&mut *tx)
        .await
        .unwrap();

        let human = Uuid::new_v4();
        sqlx::query(
            "INSERT INTO public.work(id,agent_id,label,status,ai,cost,lease_token,paused,data)
            VALUES ($1,$2,'Active attempt','EXEC',true,0,gen_random_uuid(),false,$3),
                   ($4,$2,'Held by user','DISPATCH',true,0,NULL,true,$5)",
        )
        .bind(work)
        .bind(agent)
        .bind(json!({"authorization_requests":[request]}))
        .bind(held)
        .bind(json!({"pause_reasons":["approval","user"],"authorization_requests":[human]}))
        .execute(&mut *tx)
        .await
        .unwrap();
        for (id, context) in [
            (request, format!("work:{work}")),
            (human, format!("work:{held}")),
            (Uuid::new_v4(), format!("round:{round}")),
            (
                Uuid::new_v4(),
                format!("voice:{voice_session}:round:{voice}"),
            ),
            (Uuid::new_v4(), format!("deep:{session}:submission:{deep}")),
        ] {
            sqlx::query("INSERT INTO public.service_action_authorizations
                (id,operation_key,agent_id,approver_user_id,service_id,connection_id,source,capability_kind,
                 capability_name,runtime,context_key,fingerprint,configuration_fingerprint,policy_source,mode,policy_version,preview)
                VALUES ($1,$2,$3,$4,$5,$6,'mcp','tool','read','internal',$7,repeat('a',64),repeat('b',64),'connection','ask',1,'synthetic')")
                .bind(id).bind(id.to_string()).bind(agent).bind(user).bind(service).bind(connection).bind(context)
                .execute(&mut *tx).await.unwrap();
        }
        sqlx::query("INSERT INTO public.messenger_interactions(id,reference,agent_id,kind,title,options,metadata)
            VALUES($1,$2,$3,'tool_action_authorization','Synthetic','[]',$4)")
            .bind(prompt).bind(&prompt.simple().to_string()[..12]).bind(agent)
            .bind(json!({"idempotency_key":format!("authorization:{request}")})).execute(&mut *tx).await.unwrap();
        tx.commit().await.unwrap();
        Self {
            parent,
            child,
            run,
            share,
            request,
            work,
            held,
            round,
            voice,
            deep,
            prompt,
        }
    }

    pub(super) fn check_impact(&self, impact: &Value) {
        let deleted = impact["deleted"].as_array().unwrap();
        assert!(deleted.contains(&json!({"kind":"processes","count":2})));
        assert!(deleted.contains(&json!({"kind":"authorizations","count":5})));
        assert!(impact["detached_count"].as_u64().unwrap() >= 1);
        assert!(!impact.to_string().contains(&self.run.to_string()));
    }

    pub(super) async fn check_rollback_and_suspend(&self, pool: &PgPool) {
        assert!(sqlx::query_scalar::<_,bool>("SELECT
            EXISTS(SELECT FROM public.process_runs WHERE id=$1) AND
            EXISTS(SELECT FROM public.work WHERE id=$2 AND paused AND status='DISPATCH') AND
            EXISTS(SELECT FROM public.service_action_authorizations WHERE id=$3 AND status='pending') AND
            EXISTS(SELECT FROM public.messenger_interactions WHERE id=$4 AND expires_at IS NULL)")
            .bind(self.run).bind(self.child).bind(self.request).bind(self.prompt).fetch_one(pool).await.unwrap());
        sqlx::query(
            "UPDATE public.work SET lease_token=NULL,paused=true,status='DISPATCH',
           data=data||'{\"pause_reasons\":[\"approval\"]}'::jsonb WHERE id=$1",
        )
        .bind(self.work)
        .execute(pool)
        .await
        .unwrap();
    }

    pub(super) async fn check_settled(&self, pool: &PgPool) {
        assert!(sqlx::query_scalar::<_,bool>("SELECT
            NOT EXISTS(SELECT FROM public.process_runs WHERE id=$1) AND
            NOT EXISTS(SELECT FROM public.share_configs WHERE id=$2) AND
            EXISTS(SELECT FROM public.work WHERE id=$3 AND status='ERROR' AND NOT paused
              AND data->>'resolved_by_work_id'=$4 AND data->>'fanned_in'='true') AND
            EXISTS(SELECT FROM public.work WHERE id=$5 AND NOT paused AND messenger_connection_id IS NULL
              AND data->>'collab_rounds'='1' AND data->>'collab_context' LIKE '%cancelled%')")
            .bind(self.run).bind(self.share).bind(self.child).bind(format!("process:{}",self.run))
            .bind(self.parent).fetch_one(pool).await.unwrap());
        assert!(sqlx::query_scalar::<_,bool>("SELECT
            NOT EXISTS(SELECT FROM public.service_action_authorizations WHERE id=$1) AND
            EXISTS(SELECT FROM public.messenger_interactions WHERE id=$2 AND expires_at IS NOT NULL) AND
            EXISTS(SELECT FROM public.work WHERE id=$3 AND NOT paused AND status='DISPATCH') AND
            EXISTS(SELECT FROM public.work WHERE id=$4 AND paused AND data->'pause_reasons'='[\"user\"]') AND
            (SELECT count(*) FROM public.conversation_rounds WHERE id IN ($5,$6) AND status='FROZEN')=2 AND
            EXISTS(SELECT FROM public.deep_submissions WHERE id=$7 AND state='queued')")
            .bind(self.request).bind(self.prompt).bind(self.work).bind(self.held)
            .bind(self.round).bind(self.voice).bind(self.deep).fetch_one(pool).await.unwrap());
    }
}

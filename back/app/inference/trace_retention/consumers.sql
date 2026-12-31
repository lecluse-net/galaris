WITH title AS (
    INSERT INTO titles(label,gender) VALUES('Synthetic','F') RETURNING id
), account AS (
    INSERT INTO users(email,hashed_password,is_active)
    VALUES($1::uuid::text||'@example.test','synthetic',TRUE) RETURNING id
), agent AS (
    INSERT INTO agents(code,user_id,title_id,first_name,last_name)
    SELECT $1::uuid::text,account.id,title.id,'Synthetic','Retention' FROM title,account RETURNING id
), owner AS (
    INSERT INTO work(id,label,ai,cost,agent_id,status)
    SELECT gen_random_uuid(),'Synthetic',false,0,id,'SUCCESS' FROM agent RETURNING id
), child AS (
    INSERT INTO work(id,label,ai,cost,agent_id,source_work_id,status)
    SELECT gen_random_uuid(),'Synthetic',false,0,agent.id,owner.id,'EXEC' FROM agent,owner RETURNING id
), service AS (
    INSERT INTO services(code,label,description,connection_schema)
    VALUES($1::uuid::text,'Synthetic','','{}') RETURNING id
), config AS (
    INSERT INTO share_configs(id,resource_kind) VALUES(gen_random_uuid(),'process') RETURNING id
), definition AS (
    INSERT INTO process_definitions(service_id,engine_process_id,label,share_id,share_kind)
    SELECT service.id,$1::uuid::text,'Synthetic',config.id,'process' FROM service,config RETURNING id
), run AS (
    INSERT INTO process_runs(id,process_id,launcher_agent_id,work_id,await_work_id,engine_code,
        correlation_id,callback_token,status,finished_at)
    SELECT $1,definition.id,agent.id,owner.id,child.id,'fixture',$1::uuid::text,'synthetic','success',$2
    FROM definition,agent,owner,child RETURNING id
), connection AS (
    INSERT INTO connections(service_id,agent_id,active)
    SELECT service.id,agent.id,true FROM service,agent RETURNING id
), room AS (
    INSERT INTO messenger_rooms(id,connection_id,external_id,label,conversation_type)
    SELECT gen_random_uuid(),id,'fixture','Synthetic room','text' FROM connection RETURNING id
), round AS (
    INSERT INTO conversation_rounds(id,room_id,status,finished_at,delivery_state)
    SELECT gen_random_uuid(),id,'COMPLETED',$2,'PENDING' FROM room RETURNING id
), link AS (
    INSERT INTO conversation_process_links(id,round_id,process_run_id,action_key,notification_state)
    SELECT gen_random_uuid(),round.id,run.id,'process','PENDING' FROM round,run
), inference AS (
    INSERT INTO llm_inferences(id,request,status,generation,event_sequence,created_at,authority)
    VALUES(gen_random_uuid(),'{}','running',1,1,$2,'{"source_kind":"goal_tracking"}') RETURNING id
), attempt AS (
    INSERT INTO llm_inference_attempts(id,inference_id,number,status,completed_at,result)
    SELECT gen_random_uuid(),id,1,'completed',$2::timestamptz-interval '1 day','{}' FROM inference RETURNING id
)
SELECT owner.id,child.id,round.id,attempt.id FROM owner,child,round,attempt

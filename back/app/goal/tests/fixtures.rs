use sqlx::PgPool;
use uuid::Uuid;

pub(super) async fn agent(pool: &PgPool) -> i32 {
    let user: i32 = sqlx::query_scalar(
        "INSERT INTO public.users (email, hashed_password, is_active)
         VALUES ($1,'synthetic',true) RETURNING id",
    )
    .bind(format!("forced-goal-{}@example.invalid", Uuid::new_v4()))
    .fetch_one(pool)
    .await
    .unwrap();
    let title: i32 = sqlx::query_scalar(
        "INSERT INTO public.titles (label, gender) VALUES ('Test', 'N') RETURNING id",
    )
    .fetch_one(pool)
    .await
    .unwrap();
    sqlx::query_scalar(
        "INSERT INTO public.agents (user_id,title_id,first_name,last_name,code)
         VALUES ($1,$2,'Synthetic','Supervisor',$3) RETURNING id",
    )
    .bind(user)
    .bind(title)
    .bind(format!("goal-{}", Uuid::new_v4().simple()))
    .fetch_one(pool)
    .await
    .unwrap()
}

pub(super) async fn goal(
    pool: &PgPool,
    agent: i32,
    parent: Option<Uuid>,
    status: &str,
    delay: Option<i32>,
) -> Uuid {
    let document = Uuid::new_v4();
    let goal = Uuid::new_v4();
    let mut tx = pool.begin().await.unwrap();
    sqlx::query("INSERT INTO public.share_configs(id,resource_kind) VALUES ($1,'document')")
        .bind(document)
        .execute(&mut *tx)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO public.documents
            (id,share_id,share_kind,title,provider_code,resource_id,content_hash,owner_agent_id,content)
         VALUES ($1,$1,'document','Synthetic Goal tracking','native',$1::uuid::text,
                 'synthetic',$2,'<p>Synthetic tracking</p>')",
    )
    .bind(document)
    .bind(agent)
    .execute(&mut *tx)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO public.goals
            (id,agent_id,parent_goal_id,status,cycle_delay_seconds,title,description,tracking_document_id)
         VALUES ($1,$2,$3,$4::goalstatus,$5,'Synthetic Objective','<p>Synthetic result</p>',$6)",
    )
    .bind(goal)
    .bind(agent)
    .bind(parent)
    .bind(status)
    .bind(delay)
    .bind(document)
    .execute(&mut *tx)
    .await
    .unwrap();
    tx.commit().await.unwrap();
    goal
}

use super::*;

pub(super) async fn verify(
    pool: &PgPool,
    encryption: &Encryption,
    agent: i32,
    timed: Uuid,
    child: Uuid,
) -> Result<(), sqlx::Error> {
    // Human pauses stay untouched. Old automatic pauses recover on restart.
    sqlx::query(
        "UPDATE goals SET status='PAUSED',pause_reason='MANUAL',next_cycle_at=NULL WHERE id=$1",
    )
    .bind(timed)
    .execute(pool)
    .await?;
    recover_pause(pool, Some(timed)).await?;
    advance_one(pool, encryption, timed).await?;
    assert_eq!(counts(pool, timed).await, (0, 0, 0));
    sqlx::query(
        "UPDATE goals SET pause_reason='REVIEW_UNAVAILABLE' WHERE id=$1 AND status='PAUSED'",
    )
    .bind(timed)
    .execute(pool)
    .await?;
    recover_pause(pool, Some(timed)).await?;
    let due: DateTime<Utc> =
        sqlx::query_scalar("SELECT next_cycle_at FROM goals WHERE id=$1 AND status='ACTIVE'")
            .bind(timed)
            .fetch_one(pool)
            .await?;
    let blocker = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO work(id,label,status,ai,cost,agent_id)
        VALUES($1,'Unclaimed work','CREATE',false,0,$2)",
    )
    .bind(blocker)
    .bind(agent)
    .execute(pool)
    .await?;
    advance_one(pool, encryption, timed).await?;
    assert_eq!(counts(pool, timed).await, (0, 0, 0));
    sqlx::query("DELETE FROM work WHERE id=$1")
        .bind(blocker)
        .execute(pool)
        .await?;
    let (a, b) = tokio::join!(
        advance_one(pool, encryption, timed),
        advance_one(pool, encryption, timed)
    );
    a?;
    b?;
    assert_eq!(counts(pool, timed).await, (1, 1, 1));
    let (cycle,work):(Uuid,Uuid)=sqlx::query_as(
        "SELECT c.id,w.id FROM goal_cycles c JOIN work w ON w.id=c.work_id
         JOIN goal_occurrences o ON o.cycle_id=c.id JOIN goals g ON g.id=c.goal_id
         WHERE g.id=$1 AND c.trigger_kind='TEMPORAL' AND o.scheduled_at=$2 AND g.next_cycle_at IS NULL
          AND strpos(w.objective,g.tracking_document_id::text)>0
          AND w.data#>'{execution_scope,grants}'='[]'::jsonb
          AND w.data->>'_original_demand'=g.description").bind(timed).bind(due).fetch_one(pool).await?;
    // The child's only authority is the trigger emitted by its parent.
    advance_one(pool, encryption, child).await?;
    assert_eq!(counts(pool, child).await, (0, 0, 0));
    let mut tx = pool.begin().await?;
    sqlx::query("UPDATE goal_cycles SET status='DECIDED',verdict='CONTINUE',work_finished_at=now() WHERE id=$1")
        .bind(cycle).execute(&mut *tx).await?;
    crate::app::goal::cycles::enqueue_children(&mut tx, timed, cycle).await?;
    tx.commit().await?;
    // The trigger must survive the parent Work still occupying this agent.
    advance_one(pool, encryption, child).await?;
    assert_eq!(counts(pool, child).await, (0, 0, 0));
    sqlx::query("UPDATE work SET status='SUCCESS',lease_token=NULL,lease_expires_at=NULL,lease_owner=NULL WHERE id=$1")
        .bind(work).execute(pool).await?;
    let (a, b) = tokio::join!(
        advance_one(pool, encryption, child),
        advance_one(pool, encryption, child)
    );
    a?;
    b?;
    assert_eq!(counts(pool, child).await, (1, 1, 1));
    assert!(
        sqlx::query_scalar::<_, bool>(
            "SELECT t.consumed_at IS NOT NULL AND c.source_cycle_id=$2
        AND c.trigger_kind='RELATIONAL' FROM goal_cycle_triggers t
        JOIN goal_cycles c ON c.id=t.consumed_cycle_id WHERE t.goal_id=$1"
        )
        .bind(child)
        .bind(cycle)
        .fetch_one(pool)
        .await?
    );
    let failed = async || -> Result<(), sqlx::Error> {
        sqlx::query("UPDATE work SET status='ERROR',lease_token=NULL,lease_expires_at=NULL,lease_owner=NULL WHERE goal_id=$1")
            .bind(child).execute(pool).await?;
        sqlx::query("UPDATE goal_cycles SET status='DECIDED',verdict='CONTINUE',work_finished_at=now(),
            continuation_context='Inspect inventory https://synthetic.invalid/observation' WHERE goal_id=$1 AND verdict IS NULL")
            .bind(child).execute(pool).await?;
        Ok(())
    };
    failed().await?;
    let answer = async |authorized: bool| {
        sqlx::query_scalar::<_,Uuid>(
            "INSERT INTO messenger_interactions(id,reference,kind,status,agent_id,connection_id,user_id,
                title,body,options,metadata,resolution,resolved_at)
             SELECT gen_random_uuid(),left(gen_random_uuid()::text,8),'goal_referrer_question','RESOLVED',
               g.agent_id,g.referrer_connection_id,CASE WHEN $2 THEN g.referrer_user_id ELSE 'other' END,
               'Inventory','Which sample?', '[]',jsonb_build_object('goal_id',g.id,'work_id',c.work_id),
               jsonb_build_object('text',CASE WHEN $2 THEN 'azure sample' ELSE 'foreign sample' END),now()
             FROM goals g JOIN goal_cycles c ON c.goal_id=g.id WHERE g.id=$1 RETURNING id")
             .bind(child).bind(authorized).fetch_one(pool).await
    };
    answer(false).await?;
    advance_one(pool, encryption, child).await?;
    assert_eq!(counts(pool, child).await, (1, 1, 1));
    let response = answer(true).await?;
    advance_one(pool, encryption, child).await?;
    assert_eq!(counts(pool, child).await, (2, 2, 2));
    assert!(sqlx::query_scalar::<_,bool>(
        "SELECT strpos(w.objective,'azure sample')>0 AND strpos(w.objective,'foreign sample')=0
         AND strpos(w.objective,'Inspect inventory')>0 AND strpos(w.objective,'synthetic.invalid')=0
         FROM messenger_interactions i JOIN goal_cycles c ON c.id::text=i.metadata->>'recovery_cycle_id'
         JOIN work w ON w.id=c.work_id WHERE i.id=$1 AND c.goal_id=$2 AND c.sequence=2")
        .bind(response).bind(child).fetch_one(pool).await?);
    // A failure in the recovery itself must not start a retry loop.
    failed().await?;
    advance_one(pool, encryption, child).await?;
    assert_eq!(counts(pool, child).await, (2, 2, 2));
    Ok(())
}

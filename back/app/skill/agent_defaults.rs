//! Initialize the inherited Skill settings of a new internal Agent.

use galaris_database::{Error, PgConnection, query};

pub async fn seed_internal_agent(connection: &mut PgConnection, agent: i32) -> Result<(), Error> {
    query(
        "WITH generic_skills AS MATERIALIZED (
           SELECT id FROM public.skills WHERE deleted_at IS NULL AND owner_agent_id IS NULL ORDER BY id FOR UPDATE
         )
         INSERT INTO public.agent_skills(agent_id,skill_id,active)
         SELECT $1,id,NULL FROM generic_skills
         ON CONFLICT(agent_id,skill_id) DO NOTHING",
    )
    .bind(agent)
    .execute(connection)
    .await?;
    Ok(())
}

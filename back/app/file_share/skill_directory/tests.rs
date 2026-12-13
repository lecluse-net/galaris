use super::*;
use crate::{
    app::skill::runtime,
    core::{database, settings::Settings},
};
use sqlx::PgConnection;
use uuid::Uuid;

async fn agent(db: &mut PgConnection) -> Result<i32, sqlx::Error> {
    let code = format!("skill-{}", Uuid::new_v4().simple());
    sqlx::query_scalar("WITH owner AS (
        INSERT INTO public.users(email,hashed_password,is_active) VALUES($1,'unused',true) RETURNING id),
        title AS (INSERT INTO public.titles(label,gender) VALUES('Synthetic','N') RETURNING id)
        INSERT INTO public.agents(code,user_id,title_id,first_name,last_name)
        SELECT $2,owner.id,title.id,'Synthetic','Editor' FROM owner,title RETURNING id")
        .bind(format!("{code}@example.invalid")).bind(code).fetch_one(db).await
}

async fn call(
    tx: &mut Transaction<'_, Postgres>,
    agent: i32,
    name: &str,
    args: Value,
) -> Result<Value, InferenceError> {
    read(tx, agent, name, args.as_object().unwrap().clone()).await
}

#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL"]
async fn postgres_skill_directory_pages_private_files_and_rechecks_team_membership()
-> Result<(), Box<dyn std::error::Error>> {
    let settings = Settings::from_env()?;
    assert_eq!(settings.app_env, "test");
    assert_eq!(settings.database.name, "rust_test");
    let pool = database::pool(&settings.database);
    let mut tx = pool.begin().await?;
    let owner = agent(&mut tx).await?;
    let peer = agent(&mut tx).await?;
    let code = format!("notes-{}", Uuid::new_v4().simple());
    let library = std::env::temp_dir().join(format!("skill-directory-{}", Uuid::new_v4()));
    let package = library.join(format!(".personal/{owner}/{code}"));
    std::fs::create_dir_all(package.join("docs"))?;
    std::fs::write(
        package.join("SKILL.md"),
        format!("---\nname: {code}\ndescription: SyntheticNeedle\n---\n# Notes\n"),
    )?;
    std::fs::write(
        package.join("docs/notes guide.md"),
        "é🌟 Straße SyntheticNeedle",
    )?;
    std::fs::write(package.join("sample.bin"), [0, 255, 1])?;
    std::fs::write(
        package.join("too-large.bin"),
        vec![0; BINARY_LIMIT as usize + 1],
    )?;
    let root = format!("galaris://skill/personnal/{owner}/{code}/");
    let result = runtime::with_fixture(library.clone(), async {
        let skill: i32 = sqlx::query_scalar(
            "INSERT INTO public.skills(code,label,owner_agent_id,revision,enabled)
            VALUES($1,'Private notes',$2,7,true) RETURNING id",
        )
        .bind(&code)
        .bind(owner)
        .fetch_one(&mut *tx)
        .await?;
        let info = json!({"uri":root});
        assert_eq!(
            call(&mut tx, owner, "file_info", info.clone()).await,
            Err(InferenceError::Forbidden)
        );
        sqlx::query("INSERT INTO public.agent_skills(agent_id,skill_id,active) VALUES($1,$2,true)")
            .bind(owner)
            .bind(skill)
            .execute(&mut *tx)
            .await?;
        let identity = call(&mut tx, owner, "file_info", info.clone()).await?;
        assert_eq!(identity["revision"], 7);
        assert_eq!(identity["metadata"]["owner_agent_id"], owner);
        let page = call(
            &mut tx,
            owner,
            "file_list",
            json!({"uri":root,"max_entries":1}),
        )
        .await?;
        assert_eq!(page["entries"][0]["uri"], format!("{root}SKILL.md"));
        assert_eq!(page["next_cursor"], "1");
        let page = call(
            &mut tx,
            owner,
            "file_list",
            json!({"uri":root,"max_entries":1,"cursor":page["next_cursor"]}),
        )
        .await?;
        let path = format!("{root}docs/notes%20guide.md");
        assert_eq!(page["entries"][0]["uri"], path);
        let read = json!({"uri":path,"offset":1,"max_chars":2});
        let text = call(&mut tx, owner, "file_read", read.clone()).await?;
        assert_eq!(text["content"], "🌟 ");
        assert_eq!(text["next_offset"], 3);
        assert_eq!(text["revision"], 7);
        let binary = call(
            &mut tx,
            owner,
            "file_read",
            json!({"uri":format!("{root}sample.bin")}),
        )
        .await?;
        assert_eq!(binary["encoding"], "base64");
        assert_eq!(binary["content"], "AP8B");
        for suffix in [
            "too-large.bin",
            "%2e%2e/SKILL.md",
            "docs%2Fnotes%20guide.md",
        ] {
            assert!(matches!(
                call(
                    &mut tx,
                    owner,
                    "file_read",
                    json!({"uri":format!("{root}{suffix}")})
                )
                .await,
                Err(InferenceError::InvalidRequest(_))
            ));
        }
        search::verify(&mut tx, owner, &root).await;
        sqlx::query(
            "UPDATE public.agent_skills SET active=false WHERE agent_id=$1 AND skill_id=$2",
        )
        .bind(owner)
        .bind(skill)
        .execute(&mut *tx)
        .await?;
        assert_eq!(
            call(&mut tx, owner, "file_read", read.clone()).await,
            Err(InferenceError::Forbidden)
        );
        let connection: i32 = sqlx::query_scalar(
            "INSERT INTO public.connections(agent_id,service_id,active)
            SELECT $1,id,true FROM public.services WHERE code='skills' RETURNING id",
        )
        .bind(peer)
        .fetch_one(&mut *tx)
        .await?;
        sqlx::query(
            "INSERT INTO public.connection_params(connection_id,param_name,param_value)
            VALUES($1,'services.management_scope','team')",
        )
        .bind(connection)
        .execute(&mut *tx)
        .await?;
        let team: i32 = sqlx::query_scalar(
            "INSERT INTO public.agent_groups(name,description) VALUES($1,'Synthetic') RETURNING id",
        )
        .bind(&code)
        .fetch_one(&mut *tx)
        .await?;
        sqlx::query("INSERT INTO public.agent_teams(team_id,agent_id) VALUES($1,$2),($1,$3)")
            .bind(team)
            .bind(owner)
            .bind(peer)
            .execute(&mut *tx)
            .await?;
        assert_eq!(call(&mut tx, peer, "file_read", read.clone()).await?, text);
        sqlx::query("DELETE FROM public.agent_teams WHERE team_id=$1 AND agent_id=$2")
            .bind(team)
            .bind(owner)
            .execute(&mut *tx)
            .await?;
        assert_eq!(
            call(&mut tx, peer, "file_info", info.clone()).await,
            Err(InferenceError::Forbidden)
        );
        assert_eq!(
            call(&mut tx, peer, "file_read", read).await,
            Err(InferenceError::Forbidden)
        );
        assert_eq!(
            search::search(
                &mut tx,
                peer,
                &json!({"uri":root,"query":"SKILL"}),
                &["search", "read"]
            )
            .await,
            Err(InferenceError::Forbidden)
        );
        Ok::<(), Box<dyn std::error::Error>>(())
    })
    .await;
    std::fs::remove_dir_all(library)?;
    tx.rollback().await?;
    result
}

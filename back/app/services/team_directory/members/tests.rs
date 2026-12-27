use super::*;
use uuid::Uuid;

#[test]
fn roster_respects_caller_pagination_with_long_unicode_members() {
    let schema = input_schema();
    assert_eq!(schema["required"], json!(["team_id"]));
    assert_eq!(schema["properties"]["team_id"]["minimum"], 1);
    assert_eq!(
        schema["properties"]["limit"],
        json!({
            "type":"integer", "minimum":1, "default":50,
        })
    );
    let defaults: TeamMembers = serde_json::from_value(json!({"team_id":1})).unwrap();
    defaults.validate().unwrap();
    assert_eq!(defaults.limit, 50);
    for rejected in [
        json!({}),
        json!({"team_id":0}),
        json!({"team_id":-2}),
        json!({"team_id":1,"kind":"human"}),
        json!({"team_id":1,"offset":-1}),
        json!({"team_id":1,"limit":0}),
    ] {
        assert!(
            serde_json::from_value::<TeamMembers>(rejected)
                .map(|arguments| arguments.validate().is_err())
                .unwrap_or(true)
        );
    }

    serde_json::from_value::<TeamMembers>(
        json!({"team_id":1,"limit":501,"search":"🧭".repeat(201)}),
    )
    .unwrap()
    .validate()
    .unwrap();
    let mut ids = Vec::new();
    let mut offset = 0;
    loop {
        let members = (offset as i32..24)
            .map(|id| Member {
                kind: Kind::Agent,
                id,
                agent_id: Some(id),
                name: "🧭".repeat(200),
                code: Some("🧭".repeat(100)),
                job_title: Some("🧭".repeat(100)),
                resource_uri: Some(format!("galaris://agent/{id}")),
            })
            .collect();
        let payload = render_page(
            TeamIdentity {
                id: 1,
                agent_id: None,
                name: "É".repeat(200),
            },
            members,
            offset,
            12,
        )
        .unwrap();
        assert!(payload.chars().count() > 4000);
        assert!(payload.len() > payload.chars().count());
        let page: Value = serde_json::from_str(&payload).unwrap();
        let items = page["items"].as_array().unwrap();
        assert_eq!(items.len(), 12);
        assert_eq!(page["count"], items.len());
        ids.extend(items.iter().map(|member| member["id"].as_i64().unwrap()));
        let Some(next) = page["next_offset"].as_i64() else {
            assert_eq!(page["has_more"], false);
            break;
        };
        assert_eq!(page["has_more"], true);
        assert_eq!(next, offset + items.len() as i64);
        offset = next;
    }
    assert_eq!(ids, (0..24).collect::<Vec<_>>());
}

async fn page(
    db: &mut Transaction<'_, Postgres>,
    arguments: Value,
) -> Result<Value, InferenceError> {
    let arguments = serde_json::from_value(arguments).unwrap();
    let outcome = list(db, arguments).await?;
    assert!(outcome.succeeded());
    Ok(serde_json::from_str(outcome.content()).unwrap())
}

#[tokio::test]
#[ignore = "requires the synchronized disposable Rust integration database"]
async fn postgres_team_members_filters_current_members_and_excludes_private_account_data()
-> Result<(), Box<dyn std::error::Error>> {
    let settings = crate::core::settings::Settings::from_env()?;
    assert_eq!(settings.app_env, "test");
    assert_eq!(settings.database.name, "rust_test");
    let pool = crate::core::database::pool(&settings.database);
    let mut db = pool.begin().await?;
    let fixture = Uuid::new_v4().simple().to_string();
    let team_name = format!("Équipe synthétique {fixture} {}", "文".repeat(701));
    let team: i32 =
        sqlx::query_scalar("INSERT INTO public.agent_groups(name) VALUES($1) RETURNING id")
            .bind(&team_name)
            .fetch_one(&mut *db)
            .await?;
    let empty: i32 = sqlx::query_scalar(
        "INSERT INTO public.agent_groups(name) VALUES('Équipe synthétique vide') RETURNING id",
    )
    .fetch_one(&mut *db)
    .await?;
    let title: i32 = sqlx::query_scalar(
        "INSERT INTO public.titles(label,gender) VALUES('Fixture','N') RETURNING id",
    )
    .fetch_one(&mut *db)
    .await?;
    let shared_id = 1_872_000_001_i32;
    sqlx::query(
        "INSERT INTO public.users(id,email,hashed_password,display_name,is_active)
         VALUES($1,$2,'synthetic-private','  Même Nom  ',true)",
    )
    .bind(shared_id)
    .bind(format!("private-{fixture}@example.invalid"))
    .execute(&mut *db)
    .await?;
    let fallback: i32 = sqlx::query_scalar(
        "INSERT INTO public.users(email,hashed_password,is_active)
        VALUES($1,'synthetic-private',true) RETURNING id",
    )
    .bind(format!("unnamed-{fixture}@example.invalid"))
    .fetch_one(&mut *db)
    .await?;
    let inactive: i32 = sqlx::query_scalar(
        "INSERT INTO public.users(email,hashed_password,display_name,is_active)
        VALUES($1,'synthetic-private','Inactive fixture',false) RETURNING id",
    )
    .bind(format!("inactive-{fixture}@example.invalid"))
    .fetch_one(&mut *db)
    .await?;
    let peer = format!("directory-{fixture}");
    sqlx::query(
        "INSERT INTO public.agents(id,user_id,title_id,code,first_name,last_name,job_title)
         VALUES($1,$2,$3,$4,'Même','Nom','Recherche')",
    )
    .bind(shared_id)
    .bind(fallback)
    .bind(title)
    .bind(&peer)
    .execute(&mut *db)
    .await?;
    let retired: i32 = sqlx::query_scalar(
        "INSERT INTO public.agents(user_id,title_id,code,first_name,last_name,deleted_at)
         VALUES($1,$2,$3,'Deleted','fixture',clock_timestamp()) RETURNING id",
    )
    .bind(fallback)
    .bind(title)
    .bind(format!("retired-{fixture}"))
    .fetch_one(&mut *db)
    .await?;
    sqlx::query("INSERT INTO public.team_users(team_id,user_id) VALUES($1,$2),($1,$3),($1,$4)")
        .bind(team)
        .bind(shared_id)
        .bind(fallback)
        .bind(inactive)
        .execute(&mut *db)
        .await?;
    sqlx::query("INSERT INTO public.agent_teams(team_id,agent_id) VALUES($1,$2),($1,$3)")
        .bind(team)
        .bind(shared_id)
        .bind(retired)
        .execute(&mut *db)
        .await?;

    let first = page(&mut db, json!({"team_id":team,"limit":1})).await?;
    assert_eq!(
        first,
        json!({
            "items":[{"kind":"agent","id":shared_id,"agent_id":shared_id,"name":"Même Nom",
                "code":peer,"job_title":"Recherche","resource_uri":format!("galaris://agent/{shared_id}")}],
            "count":1,"offset":0,"limit":1,"has_more":true,"next_offset":1,
            "team":{"id":team,"agent_id":null,"name":team_name},
        })
    );
    let second = page(&mut db, json!({"team_id":team,"limit":1,"offset":1})).await?;
    assert_eq!(
        second["items"],
        json!([{
            "kind":"user","id":shared_id,"agent_id":null,"name":"Même Nom",
            "code":null,"job_title":null,"resource_uri":null,
        }])
    );
    assert_eq!(second["next_offset"], 2);
    let entire = page(&mut db, json!({"team_id":team})).await?;
    assert_eq!(entire["items"].as_array().unwrap().len(), 3);
    assert!(!entire.to_string().contains("@example.invalid"));
    assert!(!entire.to_string().contains("synthetic-private"));
    assert!(!entire.to_string().contains("avatar"));
    let humans = page(
        &mut db,
        json!({"team_id":team,"kind":"user","limit":1,"offset":1}),
    )
    .await?;
    assert_eq!(humans["items"][0]["name"], format!("User {fallback}"));
    assert!(humans["next_offset"].is_null());
    let with_filter = page(
        &mut db,
        json!({"team_id":team,"kind":"agent","search":" MÊME NOM  "}),
    )
    .await?;
    assert_eq!(with_filter["items"], first["items"]);
    assert_eq!(
        page(&mut db, json!({"team_id":team,"search":"%_"})).await?["items"],
        json!([])
    );
    assert_eq!(
        page(&mut db, json!({"team_id":empty})).await?["items"],
        json!([])
    );

    let first_name = "É".repeat(701);
    let role = "文".repeat(301);
    sqlx::query("UPDATE public.agents SET first_name=$2, job_title=$3 WHERE id=$1")
        .bind(shared_id)
        .bind(&first_name)
        .bind(format!("{role} password=synthetic-secret end"))
        .execute(&mut *db)
        .await?;
    let extended = page(&mut db, json!({"team_id":team,"kind":"agent"})).await?;
    assert_eq!(extended["team"]["name"], team_name);
    assert_eq!(extended["items"][0]["name"], format!("{first_name} Nom"));
    assert_eq!(extended["items"][0]["job_title"], format!("{role} password=[redacted] end"));
    assert!(!extended.to_string().contains("synthetic-secret"));

    sqlx::query("UPDATE public.users SET is_active=false WHERE id=$1")
        .bind(shared_id)
        .execute(&mut *db)
        .await?;
    sqlx::query("DELETE FROM public.agent_teams WHERE team_id=$1 AND agent_id=$2")
        .bind(team)
        .bind(shared_id)
        .execute(&mut *db)
        .await?;
    let fresh = page(&mut db, json!({"team_id":team})).await?;
    assert_eq!(fresh["count"], 1);
    assert_eq!(fresh["items"][0]["id"], fallback);
    sqlx::query("UPDATE public.agent_groups SET deleted_at=clock_timestamp() WHERE id=$1")
        .bind(team)
        .execute(&mut *db)
        .await?;
    for team_id in [i64::from(team), i64::MAX] {
        let arguments = serde_json::from_value(json!({"team_id":team_id})).unwrap();
        assert_eq!(
            list(&mut db, arguments).await,
            Ok(DirectoryReadOutcome::TeamNotFound),
        );
    }
    db.rollback().await?;
    Ok(())
}

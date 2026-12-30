use super::*;
use uuid::Uuid;

#[test]
fn agent_list_preserves_full_directory_pages_and_nullable_arguments() {
    let defaults = serde_json::from_value::<AgentList>(json!({})).unwrap();
    defaults.validate().unwrap();
    assert_eq!(defaults.limit, 50);
    assert_eq!(defaults.offset, 0);
    let nulls =
        serde_json::from_value::<AgentList>(json!({"team_id":null,"team_name":null})).unwrap();
    nulls.validate().unwrap();

    for rejected in [
        json!({"offset": -1}),
        json!({"limit": 0}),
        json!({"team_id": 0}),
        json!({"team_name": ""}),
        json!({"team_name": " \t\u{1c}"}),
        json!({"agent_id": 5}),
    ] {
        assert!(
            serde_json::from_value::<AgentList>(rejected)
                .map(|arguments| arguments.validate().is_err())
                .unwrap_or(true)
        );
    }

    let mut args = AgentList {
        limit: 501,
        team_name: Some("🧭".repeat(256)),
        ..defaults
    };
    args.validate().unwrap();
    let mut seen = Vec::new();
    loop {
        let rows = (args.offset as i32 + 1..=16)
            .map(|id| AgentRow {
                id,
                code: "fixture".into(),
                name: "🧭\"".repeat(101),
                job_title: format!("Synthetic\nrole{}", "\0".repeat(100)),
                has_avatar: true,
            })
            .collect();
        let payload = render_page(rows, &args).unwrap();
        assert!(payload.chars().count() > 4000);
        let page: AgentPage = serde_json::from_str(&payload).unwrap();
        assert!(!page.items.is_empty());
        assert_eq!(page.count, 16);
        assert!(valid_cursor(&page));
        assert_eq!(
            page.items[0].job_title,
            format!("Synthetic role{}", "\0".repeat(100))
        );
        assert_eq!(page.items[0].name, "🧭\"".repeat(101));
        seen.extend(page.items.into_iter().map(|item| item.id));
        let Some(next_offset) = page.next_offset else {
            break;
        };
        args.offset = next_offset;
    }
    assert_eq!(seen, (1..=16).collect::<Vec<_>>());
}

#[tokio::test]
#[ignore = "requires the synchronized disposable Rust integration database"]
async fn postgres_agent_list_filters_before_pagination_and_rechecks_prior_membership()
-> Result<(), Box<dyn std::error::Error>> {
    let settings = crate::core::settings::Settings::from_env()?;
    assert_eq!(settings.app_env, "test");
    assert_eq!(settings.database.name, "rust_test");
    let pool = crate::core::database::pool(&settings.database);
    let mut db = pool.begin().await?;
    let fixture = Uuid::new_v4().simple().to_string();
    let target_name = format!("Équipe synthétique {fixture}");
    let other_name = format!("Équipe indépendante {fixture}");
    let teams: Vec<i32> = sqlx::query_scalar(
        "INSERT INTO public.agent_groups(name, deleted_at)
         VALUES ($1, NULL), ($1, NULL), ($2, NULL), ('Archived', now()) RETURNING id",
    )
    .bind(&target_name)
    .bind(&other_name)
    .fetch_all(&mut *db)
    .await?;
    let title: i32 = sqlx::query_scalar(
        "INSERT INTO public.titles(label,gender) VALUES('Synthetic Agent','N') RETURNING id",
    )
    .fetch_one(&mut *db)
    .await?;
    let owner: i32 = sqlx::query_scalar(
        "INSERT INTO public.users(email,hashed_password,is_active) VALUES($1,'synthetic',true) RETURNING id",
    )
    .bind(format!("directory-{fixture}@example.invalid"))
    .fetch_one(&mut *db)
    .await?;
    let ids: Vec<i32> = sqlx::query_scalar(
        "INSERT INTO public.agents(user_id,title_id,code,first_name,last_name,job_title,avatar,deleted_at)
         VALUES ($1,$2,$3,'ALPHA','Zed','Research',NULL,NULL),
                ($1,$2,$4,'alpha','Bêta',E'Research\\nLead',decode('00', 'hex'),NULL),
                ($1,$2,$5,'Delta','Case',NULL,NULL,NULL),
                ($1,$2,$6,'Alpha','Archived',NULL,NULL,now()) RETURNING id",
    )
    .bind(owner)
    .bind(title)
    .bind(format!("{fixture}-zed"))
    .bind(format!("{fixture}-beta"))
    .bind(format!("{fixture}-delta"))
    .bind(format!("{fixture}-archived"))
    .fetch_all(&mut *db)
    .await?;
    sqlx::query(
        "INSERT INTO public.agent_teams(team_id,agent_id)
         VALUES ($1,$5),($1,$6),($2,$6),($2,$7),($3,$6),($4,$7),($1,$8)",
    )
    .bind(teams[0])
    .bind(teams[1])
    .bind(teams[2])
    .bind(teams[3])
    .bind(ids[0])
    .bind(ids[1])
    .bind(ids[2])
    .bind(ids[3])
    .execute(&mut *db)
    .await?;

    let filter = json!({"team_id":teams[0],"team_name":format!(" {} ",target_name.to_uppercase()),"limit":1});
    let payload = list(&mut db, serde_json::from_value(filter.clone())?).await?;
    let page: Value = serde_json::from_str(&payload)?;
    assert_eq!(page["count"], 1);
    assert_eq!(page["next_offset"], 1);
    assert_eq!(
        page["items"],
        json!([{
            "id":ids[1], "agent_id":ids[1], "resource_uri":format!("galaris://agent/{}",ids[1]),
            "code":format!("{fixture}-beta"), "name":"alpha Bêta", "job_title":"Research Lead",
            "avatar_uri":format!("galaris://agent/{}/avatar",ids[1])
        }])
    );
    assert!(receipt_visible(&mut db, filter.as_object().unwrap(), &payload).await?);
    let next = list(
        &mut db,
        serde_json::from_value(json!({"team_id":teams[0],"offset":1,"limit":1}))?,
    )
    .await?;
    let next: Value = serde_json::from_str(&next)?;
    assert_eq!(next["items"][0]["id"], ids[0]);
    assert_eq!(next["items"][0]["avatar_uri"], Value::Null);
    assert_eq!(next["next_offset"], Value::Null);

    let named = list(
        &mut db,
        serde_json::from_value(json!({"team_name":target_name}))?,
    )
    .await?;
    let named: AgentPage = serde_json::from_str(&named)?;
    assert_eq!(
        named
            .items
            .into_iter()
            .map(|entry| entry.id)
            .collect::<Vec<_>>(),
        [ids[1], ids[0], ids[2]]
    );

    for empty in [
        json!({"team_id":teams[0],"team_name":other_name}),
        json!({"team_id":teams[3]}),
        json!({"team_name":"Équipe %"}),
        json!({"offset":i64::MAX}),
    ] {
        let page = list(&mut db, serde_json::from_value(empty)?).await?;
        let page: AgentPage = serde_json::from_str(&page)?;
        assert!(page.items.is_empty());
        assert!(page.next_offset.is_none());
    }

    sqlx::query("DELETE FROM public.agent_teams WHERE team_id=$1 AND agent_id=$2")
        .bind(teams[0])
        .bind(ids[1])
        .execute(&mut *db)
        .await?;
    assert!(!receipt_visible(&mut db, filter.as_object().unwrap(), &payload).await?);

    // File Sharing uses the professional directory without team membership.
    // Include a wildcard lookalike, a job-only match and a deleted match.
    sqlx::query(
        "UPDATE public.agents SET first_name=$2,
            last_name=CASE WHEN id=$3 THEN 'AXY' ELSE 'A%_' END
         WHERE id=ANY($1)",
    )
    .bind(&ids)
    .bind(format!("Synthetic-{fixture}"))
    .bind(ids[2])
    .execute(&mut *db)
    .await?;
    let query = format!("{} a%_", fixture.to_uppercase());
    sqlx::query("UPDATE public.agents SET job_title=$2 WHERE id=$1")
        .bind(ids[2])
        .bind(&query)
        .execute(&mut *db)
        .await?;
    let hits = profile::resources(&mut db, ids[2], &query, 0, 3).await?;
    assert_eq!(hits.iter().map(|hit| hit.0).collect::<Vec<_>>(), &ids[..2]);
    assert_eq!(hits[0].2.as_deref(), Some("Research"));
    let next = profile::resources(&mut db, ids[2], &query, 1, 1).await?;
    assert_eq!(next, hits[1..]);
    assert!(profile::resources(&mut db, ids[3], &query, 0, 3).await?.is_empty());
    db.rollback().await?;
    Ok(())
}

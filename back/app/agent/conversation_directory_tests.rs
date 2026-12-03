use super::*;
use galaris_database::{Connection, Settings};
use serde_json::{Value, json};

#[test]
fn legacy_names_defaults_optional_fields_and_page_sizes() {
    let agents: AgentList = serde_json::from_value(json!({})).unwrap();
    assert_eq!(
        (
            agents.offset,
            agents.limit,
            agents.team_id,
            agents.team_name
        ),
        (0, 50, None, None)
    );
    let teams: TeamList = serde_json::from_value(json!({"search":" %_ ","limit":500})).unwrap();
    assert_eq!(search_text(&teams.search).unwrap(), "%_");
    validate_page(teams.offset, teams.limit).unwrap();
    assert!(matches!(validate_page(0, 501), Err(ReadFault::Arguments)));
    let members: TeamMembers = serde_json::from_value(json!({"team_id":12,"kind":null})).unwrap();
    assert_eq!((members.offset, members.limit), (0, 50));
    assert!(members.kind.is_none());
    assert!(serde_json::from_value::<TeamMembers>(json!({"team_id":12,"kind":"human"})).is_err());
    assert!(serde_json::from_value::<TeamMembers>(json!({"agent_id":12,"team_id":12})).is_err());
    assert!(serde_json::from_value::<AgentGet>(json!({"target_agent":12})).is_err());
    let admin: AgentTeamList = serde_json::from_value(json!({"agent_id":12})).unwrap();
    assert_eq!((admin.agent_id, admin.skip, admin.limit), (12, 0, 50));
}

#[test]
fn lookahead_and_character_budget_use_legacy_projection_shape() {
    assert_eq!(
        team_preview("one\r\ntwo\u{2028}three\n", 50),
        "one two three"
    );
    assert_eq!(agent_preview("un\ndeux", 50), "un deux");
    let values = vec!["é".repeat(200); 25];
    let page = bounded(values, 45, 50, PAGE_MAX_CHARS).unwrap();
    let compact = serde_json::to_string(&page).unwrap();
    assert!(compact.chars().count() <= PAGE_MAX_CHARS);
    assert!(compact.len() > PAGE_MAX_CHARS);
    assert_eq!(page.next_offset, Some(45 + page.count as i64));
    assert!(page.has_more && page.count > 0 && page.count < 25);
    let final_page = bounded(vec!["last"], 70, 50, PAGE_MAX_CHARS).unwrap();
    assert!(!final_page.has_more && final_page.next_offset.is_none());
}

async fn user(tx: &mut Tx<'_>, name: Option<&str>, active: bool) -> i32 {
    query_scalar(
        "INSERT INTO public.users(email,display_name,hashed_password,is_active)
         VALUES ('synthetic-private-' || gen_random_uuid()::text || '@example.com',$1,'unused',$2)
         RETURNING id",
    )
    .bind(name)
    .bind(active)
    .fetch_one(&mut **tx)
    .await
    .unwrap()
}

async fn agent(tx: &mut Tx<'_>, owner: i32, title: i32, first: &str, last: &str) -> i32 {
    query_scalar(
        "INSERT INTO public.agents(user_id,title_id,code,first_name,last_name,personality,job_description,job_title)
         VALUES ($1,$2,'test-dir-' || substr(gen_random_uuid()::text,1,16),$3,$4,
            E'<p>Local\nfull personality</p>',E'<p>Local\ncomplete job</p>','Synthetic operator')
         RETURNING id",
    ).bind(owner).bind(title).bind(first).bind(last).fetch_one(&mut **tx).await.unwrap()
}

async fn team(tx: &mut Tx<'_>, label: &str, order: i32) -> i32 {
    query_scalar(
        "INSERT INTO public.agent_groups(name,\"order\",description)
        VALUES ($1,$2,E'Line one\nLine two') RETURNING id",
    )
    .bind(label)
    .bind(order)
    .fetch_one(&mut **tx)
    .await
    .unwrap()
}

async fn add_agent(tx: &mut Tx<'_>, team_id: i32, agent_id: i32) {
    query("INSERT INTO public.agent_teams(team_id,agent_id) VALUES ($1,$2)")
        .bind(team_id)
        .bind(agent_id)
        .execute(&mut **tx)
        .await
        .unwrap();
}

fn grant<'a, 'db>(
    tx: &'a mut Tx<'db>,
    caller: i32,
    delegation: TeamDelegation,
    manager_is_global: bool,
) -> Pin<Box<dyn Future<Output = Result<AgentTeamGrant, ReadFault>> + Send + 'a>> {
    Box::pin(async move {
        let manager_user_id = query_scalar("SELECT user_id FROM public.agents WHERE id=$1")
            .bind(caller)
            .fetch_one(&mut **tx)
            .await?;
        Ok(AgentTeamGrant {
            manager_user_id,
            delegation,
            manager_is_global,
        })
    })
}

fn local_team<'a, 'db>(
    tx: &'a mut Tx<'db>,
    caller: i32,
) -> Pin<Box<dyn Future<Output = Result<AgentTeamGrant, ReadFault>> + Send + 'a>> {
    grant(tx, caller, TeamDelegation::SharedTeam, false)
}

fn global_team<'a, 'db>(
    tx: &'a mut Tx<'db>,
    caller: i32,
) -> Pin<Box<dyn Future<Output = Result<AgentTeamGrant, ReadFault>> + Send + 'a>> {
    grant(tx, caller, TeamDelegation::SharedTeam, true)
}

fn revoked<'a, 'db>(
    _: &'a mut Tx<'db>,
    _: i32,
) -> Pin<Box<dyn Future<Output = Result<AgentTeamGrant, ReadFault>> + Send + 'a>> {
    Box::pin(async { Err(ReadFault::Denied) })
}

#[tokio::test]
#[ignore = "requires an isolated Atlas-converged PostgreSQL database"]
async fn real_pg_agent_directory_matches_live_mcp_contracts() {
    assert_eq!(std::env::var("APP_ENV").as_deref(), Ok("test"));
    let settings = Settings::from_environment().unwrap();
    let mut db = settings
        .connect_for_write("agent_directory_probe")
        .await
        .unwrap();
    let database: String = query_scalar("SELECT current_database()")
        .fetch_one(&mut db)
        .await
        .unwrap();
    assert!(database == "agent_directory_probe" || database.starts_with("test_concurrency_"));
    let mut tx = db.begin().await.unwrap();
    query(
        "INSERT INTO public.params(name,value) VALUES ('DEFAULT_LANGUAGE','en')
        ON CONFLICT(name) DO UPDATE SET value=excluded.value",
    )
    .execute(&mut *tx)
    .await
    .unwrap();
    let manager = user(&mut tx, Some("Synthetic manager"), true).await;
    let foreign_manager = user(&mut tx, Some("Other manager"), true).await;
    let unnamed = user(&mut tx, Some("   "), true).await;
    let inactive = user(&mut tx, Some("Hidden name"), false).await;
    let title: i32 = query_scalar(
        "INSERT INTO public.titles(label,gender) VALUES ('Synthetic title','F') RETURNING id",
    )
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    let caller = agent(&mut tx, manager, title, "Alpha", "Caller").await;
    let peer = agent(&mut tx, manager, title, "Bêta", "Peer").await;
    let foreign = agent(&mut tx, foreign_manager, title, "Gamma", "Foreign").await;
    let outside = agent(&mut tx, manager, title, "Zeta", "Outside").await;
    let deleted = agent(&mut tx, manager, title, "Omega", "Retired").await;
    query("UPDATE public.agents SET deleted_at=now() WHERE id=$1")
        .bind(deleted)
        .execute(&mut *tx)
        .await
        .unwrap();
    query("UPDATE public.agents SET avatar=decode('2a','hex') WHERE id=$1")
        .bind(peer)
        .execute(&mut *tx)
        .await
        .unwrap();

    let a = team(&mut tx, "Synthetic 100%_A", -40).await;
    let b = team(&mut tx, "Synthetic B", -39).await;
    let c = team(&mut tx, "Synthetic Empty", -38).await;
    let misleading = team(&mut tx, "Synthetic 100XX_A", -37).await;
    let removed = team(&mut tx, "Synthetic archived", -36).await;
    query("UPDATE public.agent_groups SET deleted_at=now() WHERE id=$1")
        .bind(removed)
        .execute(&mut *tx)
        .await
        .unwrap();
    for (team_id, agent_id) in [
        (a, caller),
        (a, peer),
        (a, foreign),
        (a, deleted),
        (b, peer),
        (removed, outside),
    ] {
        add_agent(&mut tx, team_id, agent_id).await;
    }
    for person in [manager, unnamed, inactive] {
        query("INSERT INTO public.team_users(team_id,user_id) VALUES ($1,$2)")
            .bind(a)
            .bind(person)
            .execute(&mut *tx)
            .await
            .unwrap();
    }

    let list_args = |id, name: &str, limit| AgentList {
        offset: 0,
        limit,
        team_id: Some(i64::from(id)),
        team_name: Some(name.into()),
    };
    let split: Value = serde_json::from_str(
        &agent_list(&mut tx, list_args(a, "Synthetic B", 50))
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(
        split,
        json!({"items":[],"count":0,"offset":0,"limit":50,"has_more":false,"next_offset":null})
    );
    let selected: Value = serde_json::from_str(
        &agent_list(&mut tx, list_args(a, "  SYNTHETIC 100%_A  ", 2))
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(selected["items"][0]["id"], caller);
    assert_eq!(selected["items"][1]["agent_id"], peer);
    assert_eq!(
        selected["items"][1]["resource_uri"],
        format!("galaris://agent/{peer}")
    );
    assert_eq!(
        selected["items"][1]["avatar_uri"],
        format!("galaris://agent/{peer}/avatar")
    );
    assert_eq!(selected["next_offset"], 2);

    let teams: Value = serde_json::from_str(
        &team_list(
            &mut tx,
            TeamList {
                search: "%_".into(),
                offset: 0,
                limit: 500,
            },
        )
        .await
        .unwrap(),
    )
    .unwrap();
    assert_eq!(teams["count"], 1);
    assert_eq!(
        teams["items"][0],
        json!({
            "id":a,"agent_id":null,"name":"Synthetic 100%_A","description":"Line one Line two","human_count":2,"agent_count":3
        })
    );
    let all: Value = serde_json::from_str(
        &team_list(
            &mut tx,
            TeamList {
                search: "Synthetic".into(),
                offset: 0,
                limit: 500,
            },
        )
        .await
        .unwrap(),
    )
    .unwrap();
    assert!(
        all["items"]
            .as_array()
            .unwrap()
            .iter()
            .any(|entry| entry["id"] == c && entry["human_count"] == 0)
    );
    assert!(
        all["items"]
            .as_array()
            .unwrap()
            .iter()
            .any(|entry| entry["id"] == misleading)
    );
    assert!(
        !all["items"]
            .as_array()
            .unwrap()
            .iter()
            .any(|entry| entry["id"] == removed)
    );

    let roster = |team_id, kind, search: &str| TeamMembers {
        team_id: i64::from(team_id),
        kind,
        search: search.into(),
        offset: 0,
        limit: 500,
    };
    let member_text = team_members(&mut tx, roster(a, None, "")).await.unwrap();
    assert!(!member_text.contains("@example.com") && !member_text.contains("Hidden name"));
    let members: Value = serde_json::from_str(&member_text).unwrap();
    assert_eq!(members["count"], 5);
    let data: Value = serde_json::from_str(
        &team_members(&mut tx, roster(a, Some(MemberKind::User), "user "))
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(
        data["items"][0],
        json!({
            "kind":"user","id":unnamed,"agent_id":null,"name": format!("User {unnamed}"),
            "code":null,"job_title":null,"resource_uri":null
        })
    );
    assert!(matches!(
        team_members(&mut tx, roster(removed, None, "")).await,
        Err(ReadFault::MissingTeam)
    ));

    let admin_args = |target, skip| AgentTeamList {
        agent_id: i64::from(target),
        skip,
        limit: 500,
    };
    let admin = agent_team_list(&mut tx, caller, admin_args(peer, 0), local_team)
        .await
        .unwrap();
    assert!(
        admin
            .items
            .iter()
            .any(|entry| entry.id == b && entry.present)
    );
    assert!(
        admin
            .items
            .iter()
            .any(|entry| entry.id == c && !entry.present)
    );
    let beyond = agent_team_list(&mut tx, caller, admin_args(peer, 10_000), local_team)
        .await
        .unwrap();
    assert!(beyond.items.is_empty() && beyond.total == admin.total);
    for rejected in [caller, outside, foreign, deleted] {
        assert!(matches!(
            agent_team_list(&mut tx, caller, admin_args(rejected, 0), local_team).await,
            Err(ReadFault::Denied)
        ));
    }
    assert!(
        agent_team_list(&mut tx, caller, admin_args(foreign, 0), global_team)
            .await
            .is_ok()
    );
    assert!(matches!(
        agent_team_list(&mut tx, caller, admin_args(peer, 0), revoked).await,
        Err(ReadFault::Denied)
    ));
    query("DELETE FROM public.agent_teams WHERE team_id=$1 AND agent_id=$2")
        .bind(a)
        .bind(peer)
        .execute(&mut *tx)
        .await
        .unwrap();
    assert!(matches!(
        agent_team_list(&mut tx, caller, admin_args(peer, 0), local_team).await,
        Err(ReadFault::Denied)
    ));

    let provider: i32 = query_scalar(
        "INSERT INTO public.llm_providers(name,base_url,api_key) VALUES
         ('Synthetic directory display model ' || gen_random_uuid()::text,
          'http://127.0.0.1:1','synthetic-private-provider-token') RETURNING id",
    )
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    let model: i32 = query_scalar(
        "INSERT INTO public.llms(llm_provider_id,code,llm_name,label) VALUES
         ($1,'synthetic-directory-' || gen_random_uuid()::text,'test-model','Synthetic assigned model') RETURNING id",
    ).bind(provider).fetch_one(&mut *tx).await.unwrap();
    let current: i32 = query_scalar(
        "INSERT INTO public.llm_profiles(code,label,created_at,updated_at,text_standard_llm_id) VALUES
         ('synthetic-profile-' || gen_random_uuid()::text,'Synthetic inherited profile',now(),now(),$1) RETURNING id",
    ).bind(model).fetch_one(&mut *tx).await.unwrap();
    query(
        "INSERT INTO public.params(name,value) VALUES ('llm_profile_id',$1)
           ON CONFLICT(name) DO UPDATE SET value=excluded.value",
    )
    .bind(current.to_string())
    .execute(&mut *tx)
    .await
    .unwrap();
    let agent_args = || AgentGet {
        agent_id: i64::from(peer),
    };
    let french: Value =
        serde_json::from_str(&agent_get(&mut tx, agent_args(), Some("fr")).await.unwrap()).unwrap();
    let profile = french["profile"].as_str().unwrap();
    assert_eq!(french["agent_id"], peer);
    assert!(
        profile.contains("<p>Local complete job</p>")
            && profile.contains("<p>Local full personality</p>")
    );
    assert!(
        profile.contains("Fonction : Synthetic title (Femme)")
            && profile.contains("URI de la photo")
    );
    assert!(profile.contains("LLM attribué : Synthetic assigned model (test-model)"));
    assert!(
        profile.contains("Driver de l’agent : internal")
            && !profile.contains("@example.com")
            && !profile.contains("synthetic-private-provider-token")
    );
    let explicit: i32 = query_scalar(
        "INSERT INTO public.llm_profiles(code,label,created_at,updated_at) VALUES
         ('synthetic-profile-' || gen_random_uuid()::text,'Synthetic explicit without model',now(),now()) RETURNING id",
    ).fetch_one(&mut *tx).await.unwrap();
    query("UPDATE public.agents SET profile_id=$1 WHERE id=$2")
        .bind(explicit)
        .bind(peer)
        .execute(&mut *tx)
        .await
        .unwrap();
    query("INSERT INTO public.harness_execution_configurations(id,provider_code,revision,policy)
         VALUES (gen_random_uuid(),'internal',1,$1) ON CONFLICT(provider_code) DO UPDATE SET policy=excluded.policy")
        .bind(json!({"disabled_capabilities":["execute"]})).execute(&mut *tx).await.unwrap();
    let english: Value =
        serde_json::from_str(&agent_get(&mut tx, agent_args(), Some("en")).await.unwrap()).unwrap();
    let profile = english["profile"].as_str().unwrap();
    assert!(!profile.contains("Assigned LLM:"));
    for disabled in [
        "Voice calling: no",
        "File tools: no",
        "SSH console execution: no",
    ] {
        assert!(profile.contains(disabled));
    }
    let gone = agent_get(
        &mut tx,
        AgentGet {
            agent_id: i64::from(deleted),
        },
        Some("en"),
    )
    .await
    .unwrap();
    assert_eq!(gone, format!("No agent found with ID {deleted}."));
    query("UPDATE public.agents SET agent_driver='hermes' WHERE id=$1")
        .bind(peer)
        .execute(&mut *tx)
        .await
        .unwrap();
    assert!(matches!(
        agent_get(&mut tx, agent_args(), Some("en")).await,
        Err(ReadFault::UnsupportedProfile)
    ));
    tx.rollback().await.unwrap();
}

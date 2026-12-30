use super::*;
use crate::app::contact::observe_messenger;

#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL rust_test"]
async fn postgres_contact_messenger_observations_preserve_private_directory_edits()
-> Result<(), Box<dyn std::error::Error>> {
    let settings = Settings::from_env()?;
    assert_eq!(settings.app_env, "test");
    assert_eq!(settings.database.name, "rust_test");
    let pool = database::pool(&settings.database);
    let mut tx = pool.begin().await?;
    let owner = account(&mut tx, "CONTACT_EDIT").await?;
    let peer = account(&mut tx, "CONTACT_EDIT").await?;
    let agent = owner.agent;
    let user = Some(peer.user);
    let first = observe_messenger(&mut tx, agent, "mail", "EXAMPLE@example.org", "Aster", user)
        .await.unwrap();
    let snapshot = "SELECT revision,title,metadata FROM public.memory_items WHERE id=$1
        AND content IS NULL AND source_managed AND read_only AND managed_source_kind='messenger_contact'";
    let (version, title, metadata): (i32, String, Value) =
        sqlx::query_as(snapshot).bind(first).fetch_one(&mut *tx).await?;
    assert_eq!(title, "Contact — Aster");
    assert_eq!(metadata["user_id"], "example@example.org");
    assert_eq!(metadata["messaging_id"], "mail");
    assert_eq!(metadata["galaris_user_id"], peer.user);
    assert!(metadata.get("identities_managed").is_none());
    let internal = format!("user:{}", peer.user);
    for (namespace, external) in [
        ("mail", "example@example.org"),
        ("internal", internal.as_str()),
        ("telegram", "Case42"),
    ] {
        assert_eq!(
            observe_messenger(&mut tx, agent, namespace, external, "", user).await.unwrap(),
            first
        );
    }
    assert_eq!(sqlx::query_as::<_, (i32, String, Value)>(snapshot).bind(first)
        .fetch_one(&mut *tx).await?, (version, title, metadata));
    let identities = directory::identities(&mut tx, agent, first).await?;
    assert_eq!(identities.len(), 3);
    assert!(identities.iter().any(|i| i.kind == "galaris_user" && i.galaris_user_id == user));
    assert!(identities.iter().all(|i| i.namespace != "internal"));
    assert_ne!(
        observe_messenger(&mut tx, peer.agent, "mail", "example@example.org", "Peer", user)
            .await.unwrap(),
        first
    );
    let edit = serde_json::from_value(json!({"display_name":"Manual name"}))?;
    edits::update(&mut tx, Some(owner.user), agent, first, edit).await.unwrap();
    assert_eq!(
        observe_messenger(&mut tx, agent, "mail", "example@example.org", "New evidence", user)
            .await.unwrap(),
        first
    );
    let renamed = directory::get(&mut tx, agent, first).await?.unwrap().card;
    assert_eq!(renamed.display_name, "Manual name");
    assert!(renamed.identities.iter().any(|i| i.namespace == "mail" && i.display_name == "New evidence"));

    // Simulate an explicit snapshot removing the original address. The same
    // external sender without a linked account must get its own successor.
    sqlx::query("UPDATE public.memory_items SET metadata=jsonb_set(metadata,'{identities_managed}','true') WHERE id=$1")
        .bind(first).execute(&mut *tx).await?;
    sqlx::query("DELETE FROM public.memory_contact_identities WHERE contact_item_id=$1 AND namespace='mail'")
        .bind(first).execute(&mut *tx).await?;
    let next = observe_messenger(&mut tx, agent, "mail", "example@example.org", "Separate", None)
        .await.unwrap();
    assert_ne!(first, next);
    assert_eq!(
        observe_messenger(&mut tx, agent, "mail", "example@example.org", "Separate", None)
            .await.unwrap(),
        next
    );
    assert!(directory::identities(&mut tx, agent, first).await?.iter().all(|i| i.namespace != "mail"));
    tx.rollback().await?;
    Ok(())
}

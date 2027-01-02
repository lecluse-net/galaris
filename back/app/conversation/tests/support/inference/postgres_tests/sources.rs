use super::*;
use crate::app::{
    documentation::Snapshots,
    conversation::execution_port::checkpoint::effects::EffectCall,
    conversation::mcp_port::native::{self, Context, Outcome},
};
use sqlx::{Acquire, Postgres, Transaction};
use std::path::PathBuf;

pub(in crate::app::conversation) async fn check(
    tx: &mut Transaction<'_, Postgres>,
    context: &Context,
    call: &EffectCall,
    agent: i32,
    requester: i32,
) -> Result<(), Box<dyn std::error::Error>> {
    let mut probe = tx.begin().await?;
    let corpus = Snapshots::fixture(
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/backend/fixtures/documentation"),
        false,
    );
    let mut accounts = vec![];
    for code in ["galaris", "file_sharing", "multimedia"] {
        accounts.push(
            sqlx::query_scalar::<_, i32>(
                "INSERT INTO public.connections(service_id,agent_id,active)
             SELECT id,$1,true FROM public.services WHERE code=$2 RETURNING id",
            )
            .bind(agent)
            .bind(code)
            .fetch_one(&mut *probe)
            .await?,
        );
    }
    let role =
        sqlx::query_scalar::<_, i32>("INSERT INTO public.roles(code) VALUES($1) RETURNING id")
            .bind(format!("chat-sources-{}", Uuid::new_v4()))
            .fetch_one(&mut *probe)
            .await?;
    sqlx::query(
        "INSERT INTO public.role_privileges(role_id,privilege_id)
                 SELECT $1,id FROM public.privileges WHERE code IN ('DOCUMENT_ACCESS','FILE_ACCESS')",
    )
    .bind(role)
    .execute(&mut *probe)
    .await?;
    sqlx::query("INSERT INTO public.assignments(user_id,role_id,is_default) VALUES($1,$2,true)")
        .bind(requester)
        .bind(role)
        .execute(&mut *probe)
        .await?;
    let item = Uuid::new_v4();
    sqlx::query("INSERT INTO public.share_configs(id,resource_kind) VALUES($1,'document')")
        .bind(item)
        .execute(&mut *probe)
        .await?;
    let content = "<p>Synthetic draft</p>";
    sqlx::query("INSERT INTO public.documents(id,share_id,share_kind,title,owner_user_id,provider_code,resource_id,content,content_hash,size_bytes,created_by)
        VALUES($1,$1,'document','Synthetic draft',$2,'native',$3,$4,$5,$6,$2)")
        .bind(item).bind(requester).bind(item.to_string()).bind(content)
        .bind(hex::encode(<sha2::Sha256 as sha2::Digest>::digest(content.as_bytes()))).bind(content.len() as i64).execute(&mut *probe).await?;
    sqlx::query("INSERT INTO public.share_grants(id,share_id,agent_id,can_write) VALUES(gen_random_uuid(),$1,$2,false)")
        .bind(item).bind(agent).execute(&mut *probe).await?;
    use crate::app::conversation::mcp_port::DocumentationScope;
    native::Endpoint::with_documentation(corpus, async {
        let defs = native::catalogue(&mut probe, context).await?;
        assert!(!defs.iter().any(|d| d.name == "file_create"));
        #[cfg(target_os = "linux")]
        assert!(defs.iter().any(|d| d.name == "image_read"));
        let doc = "galaris://documentation/docs/fr/README.md";
        let uri = format!("document://{item}");
        let mut receipts = vec![];
        for (name, args, expected) in [
            ("documentation_catalog", json!({}), doc),
            (
                "file_list",
                json!({"uri":"galaris://documentation/docs/fr/"}),
                "README.md",
            ),
            ("file_info", json!({"uri":doc}), "README.md"),
            ("file_read", json!({"uri":doc}), "Arcturus"),
            (
                "file_search",
                json!({"uri":"document://","query":"synthetic draft"}),
                uri.as_str(),
            ),
            ("file_read", json!({"uri":uri}), "Synthetic draft"),
        ] {
            let def = defs.iter().find(|d| d.name == name).expect(name);
            let mut action = call.clone();
            action.tool_name = name.into();
            action.arguments = args.as_object().unwrap().clone();
            let Outcome::Completed(value) =
                native::invoke(&mut probe, context, &def.binding, &action).await?
            else {
                panic!("missing {name}")
            };
            assert!(value.as_str().unwrap().contains(expected));
            native::verify_receipt(&mut probe, context, &def.binding, &action, &value).await?;
            receipts.push((&def.binding, action, value));
        }
        let (binding, action, value) = receipts.pop().unwrap();
        let reads: i64 =
            sqlx::query_scalar("SELECT access_count::bigint FROM public.documents WHERE id=$1")
                .bind(item)
                .fetch_one(&mut *probe)
                .await?;
        assert_eq!(reads, 1);
        sqlx::query("DELETE FROM public.share_grants WHERE share_id=$1")
            .bind(item)
            .execute(&mut *probe)
            .await?;
        assert!(
            native::verify_receipt(&mut probe, context, binding, &action, &value)
                .await
                .is_err()
        );
        let mut data = action;
        data.arguments
            .insert("uri".into(), json!(format!("data://{item}")));
        assert!(matches!(
            native::invoke(&mut probe, context, binding, &data).await?,
            Outcome::Rejected(_)
        ));
        sqlx::query("UPDATE public.connections SET active=false WHERE id=$1")
            .bind(accounts[0])
            .execute(&mut *probe)
            .await?;
        for (binding, action, value) in receipts {
            assert!(
                native::verify_receipt(&mut probe, context, binding, &action, &value)
                    .await
                    .is_err()
            );
        }
        Ok::<(), Box<dyn std::error::Error>>(())
    })
    .await?;
    probe.rollback().await?;
    Ok(())
}

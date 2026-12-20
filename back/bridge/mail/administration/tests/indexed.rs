use super::*;
use crate::bridge::mail::indexed::{consent, prepare_many, prepare_with_content};

pub(super) async fn exercise(
    pool: &PgPool,
    key: &Encryption,
    agent: i32,
    account: i32,
    service: i32,
    code: &str,
) -> Result<(), sqlx::Error> {
    let mut tx = pool.begin().await?;
    let tool = crate::app::services::management_read::mail_consent_tool(&mut tx, service)
        .await?
        .unwrap();
    let fingerprint = consent(
        key,
        tool,
        json!({
            "email":"fixture@example.test","password":"synthetic secret","folders":"inbox"
        }),
    )
    .unwrap();
    let references: Vec<_> = (1..=10)
        .map(|uid| {
            let message = json!({"mailbox":"INBOX","uid_validity":701,"uid":uid});
            format!("m1_{}", URL_SAFE_NO_PAD.encode(message.to_string()))
        })
        .collect();
    sqlx::query(
        "INSERT INTO public.mail_inbound_receipts(
            id,agent_id,connection_id,agent_label,message_ref,sender_address,subject,summary,content,
            known_contact,dispatch_requested,status,authorization_generation,configuration_fingerprint,
            waiting_contexts,authorized_at)
         SELECT gen_random_uuid(),$1,$2,'Synthetic agent',reference,'author@example.test','Test','{}',
            jsonb_build_object('ref',reference,'body','retained','body_format','plain','body_start',0,
                'body_end',8,'body_total',8,'attachments',jsonb_build_array(jsonb_build_object(
                'part_id','part-2','size',4,'filename','test.txt','uri','synthetic'))),
            false,false,'authorized',generation::integer,$4,'[]',now()
         FROM unnest($3::text[]) WITH ORDINALITY AS requested(reference,generation)"
    )
    .bind(agent).bind(account).bind(&references).bind(&fingerprint)
    .execute(&mut *tx).await?;

    let uri = |index: usize, generation: usize, part: &str| {
        format!(
            "{code}://account/{account}/indexed/{}/{generation}/{part}",
            references[index]
        )
    };
    let mut valid: Vec<_> = (0..10).map(|i| uri(i, i + 1, "body.txt")).collect();
    valid.push(uri(0, 1, "part-2"));
    let invalid = [
        uri(0, 2, "body.txt"), // Generation 2 belongs only to the next message.
        uri(1, 1, "part-2"),
        uri(0, 1, "part-3"),
        valid[0].replacen(code, "other-service", 1),
    ];
    let entries: Vec<_> = valid
        .iter()
        .chain(&invalid)
        .map(|s| (account, s.as_str()))
        .collect();
    let probes = prepare_many(&mut tx, agent, &entries, key).await?;
    assert_eq!(probes.len(), valid.len());
    for path in &valid {
        assert!(probes.contains_key(&(account, path.clone())));
    }
    let (_, content) = prepare_with_content(&mut tx, agent, account, &valid[0], key, true)
        .await?
        .unwrap();
    assert_eq!(content["ref"], references[0]);
    assert!(prepare_many(&mut tx, -1, &entries, key).await?.is_empty());

    sqlx::query(
        "INSERT INTO public.connection_function_state(connection_id,function_name,enabled,state)
         VALUES($1,'mail_process',false,'disabled')",
    )
    .bind(account)
    .execute(&mut *tx)
    .await?;
    assert!(
        prepare_many(&mut tx, agent, &entries, key)
            .await?
            .is_empty()
    );
    assert!(
        prepare_with_content(&mut tx, agent, account, &valid[0], key, true)
            .await?
            .is_none()
    );
    tx.rollback().await
}

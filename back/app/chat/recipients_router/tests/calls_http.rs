use super::*;

pub(super) fn settings(key: &str, fallback: &str) -> String {
    match key {
        "WEBRTC_TURN_MODE" => "external",
        "WEBRTC_TURN_SHARED_SECRET" => "synthetic-rtc-secret",
        "WEBRTC_ICE_URLS" => "stun:relay.invalid,turns:relay.invalid",
        _ => fallback,
    }
    .to_owned()
}

pub(super) async fn exercise(
    pool: &PgPool,
    client: &Client,
    url: &str,
    bearer: &str,
    agent: i32,
    owner: i32,
) {
    let (status, initial) = get(client, url, bearer).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(initial["available"], false);
    assert!(initial["ice_servers"][0]["credential"].is_null());
    let relay = &initial["ice_servers"][1];
    assert!(
        relay["username"]
            .as_str()
            .unwrap()
            .ends_with(&format!(":galaris:user:{owner}"))
    );
    assert!(relay["credential"].is_string());
    assert!(!initial.to_string().contains("synthetic-rtc-secret"));

    let code = format!("rtc-{agent}");
    let provider: i32 = sqlx::query_scalar(
        "INSERT INTO public.llm_providers(name,base_url,provider_type)
         VALUES($1,'https://api.openai.com/v1','openai_compatible') RETURNING id",
    )
    .bind(&code)
    .fetch_one(pool)
    .await
    .unwrap();
    let model: i32 = sqlx::query_scalar(
        r#"INSERT INTO public.llms(llm_provider_id,code,llm_name,label,primary_capability,service_capabilities,input_text,output_text)
           VALUES($1,$2,'test','Synthetic audio','speech','["chat","speech","transcription","realtime_conversation"]',true,true)
           RETURNING id"#,
    )
    .bind(provider)
    .bind(&code)
    .fetch_one(pool)
    .await
    .unwrap();
    sqlx::query(
        "WITH profile AS (
             INSERT INTO public.llm_profiles(code,label,created_at,updated_at,transcription_llm_id,text_low_llm_id)
             VALUES($1,'Synthetic calls',now(),now(),$2,$2) RETURNING id
         )
         UPDATE public.agents SET profile_id=profile.id, voice='tts:'||$2::integer::text
         FROM profile WHERE agents.id=$3",
    )
    .bind(&code)
    .bind(model)
    .bind(agent)
    .execute(pool)
    .await
    .unwrap();
    assert_eq!(get(client, url, bearer).await.1["available"], false);
    sqlx::query("UPDATE public.llm_providers SET api_key='synthetic-key' WHERE id=$1")
        .bind(provider)
        .execute(pool)
        .await
        .unwrap();
    assert_eq!(get(client, url, bearer).await.1["available"], true);
    sqlx::query("UPDATE public.agents SET voice=$2 WHERE id=$1")
        .bind(agent)
        .bind(format!("realtime:{model}:Echo"))
        .execute(pool)
        .await
        .unwrap();
    assert_eq!(get(client, url, bearer).await.1["available"], true);
    sqlx::query("UPDATE public.llm_providers SET provider_type='openai-api' WHERE id=$1")
        .bind(provider)
        .execute(pool)
        .await
        .unwrap();
    assert_eq!(get(client, url, bearer).await.1["available"], true);
    sqlx::query("UPDATE public.llm_providers SET is_active=false WHERE id=$1")
        .bind(provider)
        .execute(pool)
        .await
        .unwrap();
    assert_eq!(get(client, url, bearer).await.1["available"], false);
    sqlx::query("UPDATE public.agents SET voice=NULL,profile_id=NULL WHERE id=$1")
        .bind(agent)
        .execute(pool)
        .await
        .unwrap();
}

use super::*;
use crate::app::memory::{routes as memory_routes, graph_roots::tests::fixture_with_routes};
use axum::http::StatusCode;
use uuid::Uuid;

#[test]
fn memory_metrics_window_preserves_lifetime_totals_and_exact_p95() {
    let mut registry = Registry::new();
    let series = registry
        .entry(Labels {
            kind: RecallKind::Internal,
            hybrid: false,
            reason: Some("embedding_not_configured"),
        })
        .or_default();
    for count in (1..=WINDOW + 1).rev() {
        series.push(0.125, count);
    }
    let result = snapshot(&registry);
    let counter = &result["counters"][0];
    assert_eq!(counter["value"], (WINDOW + 1) as f64);
    assert_eq!(
        counter["labels"],
        json!({"kind":"internal","mode":"lexical",
        "degraded":"true","degradation_reason":"embedding_not_configured"})
    );
    let counts = &result["histograms"][1];
    assert_eq!(counts["name"], "memory_recall_result_count");
    assert_eq!(counts["count"], WINDOW);
    assert_eq!(counts["max"], WINDOW as f64);
    assert_eq!(counts["min"], 1.0);
    assert_eq!(counts["p95"], 9500.0);
    assert_eq!(result["histograms"][0]["sum"], 1250.0);

    for (kind, hybrid, reason) in [
        (RecallKind::Lab, true, None),
        (RecallKind::Internal, false, None),
        (RecallKind::Lab, false, Some("embedding_not_configured")),
        (RecallKind::Internal, true, None),
    ] {
        registry
            .entry(Labels {
                kind,
                hybrid,
                reason,
            })
            .or_default()
            .push(0.1, 1);
    }
    let result = snapshot(&registry);
    let counters = result["counters"].as_array().unwrap();
    assert_eq!(counters[1]["labels"]["kind"], "lab");
    assert_eq!(counters[1]["labels"]["degraded"], "true");
    assert_eq!(counters[2]["labels"]["kind"], "internal");
    assert_eq!(counters[2]["labels"]["mode"], "hybrid");
    for (index, counter) in counters.iter().enumerate() {
        for offset in [0, counters.len()] {
            assert_eq!(
                result["histograms"][index + offset]["labels"],
                counter["labels"]
            );
        }
    }
}

#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL"]
async fn postgres_memory_metrics_require_global_scope_and_record_authorized_recall()
-> Result<(), Box<dyn std::error::Error>> {
    let f = fixture_with_routes(memory_routes()).await?;
    let base = f.url.strip_suffix("/graph").unwrap();
    let get = || {
        f.client
            .get(format!("{base}/metrics"))
            .bearer_auth(&f.token)
            .send()
    };
    assert_eq!(get().await?.status(), StatusCode::FORBIDDEN);
    assert_eq!(
        f.client
            .get(format!("{base}/metrics"))
            .send()
            .await?
            .status(),
        StatusCode::UNAUTHORIZED
    );
    sqlx::query(
        "INSERT INTO public.role_privileges(role_id,privilege_id)
        SELECT $1,id FROM public.privileges WHERE code='AGENT_MANAGE_ALL'",
    )
    .bind(f.role)
    .execute(&f.pool)
    .await?;
    let total = |snapshot: &Value| {
        snapshot["counters"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|r| {
                r["name"] == "memory_recall_total"
                    && r["labels"]["mode"] == "lexical"
                    && r["labels"]["degraded"] == "false"
                    && r["labels"]["kind"] == "internal"
            })
            .filter_map(|r| r["value"].as_f64())
            .sum::<f64>()
    };
    let before: Value = get().await?.error_for_status()?.json().await?;
    let id = Uuid::new_v4();
    sqlx::query("INSERT INTO public.memory_items(id,owner_agent_id,resource_id,title,search_text,content_hash)
        VALUES($1,$2,$1::uuid::text,'Private fixture title','Private fixture content',repeat('0',64))")
        .bind(id).bind(f.agent).execute(&f.pool).await?;
    for operation in ["search", "recall", "browse"] {
        let mut body =
            json!({"agent_id":f.agent,"query":format!("memory://{id}"),"node_kinds":["memory"]});
        if operation == "browse" {
            body["hybrid"] = json!(true);
        }
        let response: Value = f
            .client
            .post(format!("{base}/{operation}"))
            .bearer_auth(&f.token)
            .json(&body)
            .send()
            .await?
            .error_for_status()?
            .json()
            .await?;
        if operation == "browse" {
            assert_eq!(response["hits"][0]["item"]["id"], json!(id));
        } else {
            assert_eq!(response[0]["id"], json!(id));
        }
    }
    let after: Value = get().await?.error_for_status()?.json().await?;
    assert!(total(&after) >= total(&before) + 3.0);
    assert!(!after.to_string().contains(&id.to_string()));
    assert!(!after.to_string().contains("Private fixture"));
    assert!(
        after["histograms"]
            .as_array()
            .unwrap()
            .iter()
            .any(|row| row["name"] == "memory_recall_result_count"
                && row["max"].as_f64().unwrap() >= 1.0)
    );
    sqlx::query(
        "DELETE FROM public.role_privileges WHERE role_id=$1
        AND privilege_id=(SELECT id FROM public.privileges WHERE code='MEMORY_ACCESS')",
    )
    .bind(f.role)
    .execute(&f.pool)
    .await?;
    assert_eq!(get().await?.status(), StatusCode::FORBIDDEN);
    for code in ["MEMORY_EDIT", "MEMORY_ADMIN"] {
        sqlx::query(
            "INSERT INTO public.role_privileges(role_id,privilege_id)
            SELECT $1,id FROM public.privileges WHERE code=$2",
        )
        .bind(f.role)
        .bind(code)
        .execute(&f.pool)
        .await?;
        assert_eq!(get().await?.status(), StatusCode::OK);
        sqlx::query(
            "DELETE FROM public.role_privileges WHERE role_id=$1
            AND privilege_id=(SELECT id FROM public.privileges WHERE code=$2)",
        )
        .bind(f.role)
        .bind(code)
        .execute(&f.pool)
        .await?;
    }
    f.server.abort();
    Ok(())
}

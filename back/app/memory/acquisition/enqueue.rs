//! Reconstruct the authorized payload for an existing work_capture job.
//! Python exposes enqueue_terminal_capture but does not register it on
//! Work completion. Do not start collecting new Work histories implicitly.
use super::{Tx, Uuid, Value, json};
use crate::core::params;

const ENABLED: &str = "MEMORY_CAPTURE_ENABLED";
const MINIMUM: &str = "MEMORY_CAPTURE_MIN_CHARS";
const LANGUAGE: &str = "DEFAULT_LANGUAGE";

#[derive(sqlx::FromRow)]
struct Terminal {
    agent_id: i32,
    label: String,
    objective: String,
    answer: String,
    result_ref: Option<Value>,
    tools_used: Value,
    message_platform: Option<String>,
    message_group_id: Option<String>,
    contact_memory_item_id: Option<Uuid>,
    data: Value,
}

fn explicit(mut name: &str) -> bool {
    while let Some(shorter) = ["mcp__galaris__", "mcp_galaris_", "galaris_"]
        .iter()
        .find_map(|prefix| name.strip_prefix(prefix))
    {
        name = shorter;
    }
    ["memory_index", "memory_remember", "memory_summarize"]
        .iter()
        .any(|tool| name.eq_ignore_ascii_case(tool))
}

fn truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(v) => *v,
        Value::Number(v) => v.as_f64() != Some(0.0),
        Value::String(v) => !v.is_empty(),
        Value::Array(v) => !v.is_empty(),
        Value::Object(v) => !v.is_empty(),
    }
}

fn clipped(value: &str, limit: usize) -> String {
    value.chars().take(limit).collect()
}

impl Terminal {
    fn payload(&self, work: Uuid, minimum: usize, default_language: &str) -> Option<Value> {
        let capture = self.data["memory_capture"].as_bool();
        let conversational = self
            .message_platform
            .as_ref()
            .is_some_and(|s| !s.is_empty())
            || self
                .message_group_id
                .as_ref()
                .is_some_and(|s| !s.is_empty())
            || truthy(&self.data["connection_id"])
            || truthy(&self.data["message_id"]);
        if capture == Some(false)
            || (conversational && capture != Some(true))
            || self
                .tools_used
                .as_array()?
                .iter()
                .any(|tool| tool.as_str().is_none_or(explicit))
        {
            return None;
        }
        let objective = self.objective.trim();
        let answer = self.answer.trim();
        if objective.chars().count() + answer.chars().count() < minimum {
            return None;
        }
        let requested = self.data["language"]
            .as_str()
            .unwrap_or("")
            .trim()
            .split('-')
            .next()?
            .to_ascii_lowercase();
        let language = [requested.as_str(), default_language]
            .into_iter()
            .find(|code| matches!(*code, "fr" | "en" | "zh"))
            .unwrap_or("en");
        super::capture::clean(&json!({
            "work_id":work,"agent_id":self.agent_id,
            "label":clipped(&self.label,500),"objective":clipped(objective,50_000),
            "answer":clipped(answer,100_000),"tools_used":self.tools_used,
            "message_platform":self.message_platform,"message_group_id":self.message_group_id,
            "language":language,"contact_item_id":self.contact_memory_item_id
        }))
    }
}

pub(super) async fn eligible(tx: &mut Tx<'_>, work: Uuid) -> Result<Option<Value>, sqlx::Error> {
    let settings = params::lock_stored_values(tx, &[ENABLED, MINIMUM, LANGUAGE]).await?;
    let setting = |name| {
        params::normalized_runtime_value(name, settings.get(name).and_then(|v| v.as_deref()))
    };
    if setting(ENABLED).as_deref() != Some("true") {
        return Ok(None);
    }
    let minimum = setting(MINIMUM).and_then(|s| s.parse().ok()).unwrap_or(120);
    let default_language = setting(LANGUAGE).unwrap_or_default();
    let mut row=sqlx::query_as::<_,Terminal>(
        "SELECT w.agent_id,COALESCE(w.label,'') AS label,COALESCE(w.objective,'') AS objective,
                COALESCE(w.execution_result->>'result','') AS answer,
                w.execution_result->'native_result' AS result_ref,
                COALESCE(w.execution_result->'tools_used','[]'::jsonb) AS tools_used,
                w.message_platform,w.message_group_id,w.contact_memory_item_id,COALESCE(w.data,'{}'::jsonb) AS data
         FROM public.work w JOIN public.agents a ON a.id=w.agent_id AND a.deleted_at IS NULL
         WHERE w.id=$1 AND w.status='SUCCESS' AND w.deleted_at IS NULL
           AND w.parent_id IS NULL AND w.goal_id IS NULL
           AND w.execution_result->'success'='true'::jsonb
           AND COALESCE(w.execution_result->>'disposition','completed')='completed'
           AND COALESCE(jsonb_typeof(w.execution_result->'result'),'string')='string'
         FOR SHARE OF w,a"
    ).bind(work).fetch_optional(&mut **tx).await?;
    if let Some(terminal) = &mut row
        && let Some(reference) = &terminal.result_ref
    {
        (terminal.answer, terminal.tools_used) =
            crate::app::work::result_content::answer_and_tools(tx, work, reference).await?;
    }
    Ok(row.and_then(|row| row.payload(work, minimum, &default_language)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::{database, settings::Settings};

    #[test]
    fn excludes_explicit_capture_tools_and_private_keys_and_requires_messenger_consent() {
        let id = Uuid::new_v4();
        let mut row = Terminal {
            agent_id: 1,
            label: "Label".into(),
            objective: "é".repeat(12),
            answer: "中".repeat(8),
            result_ref: None,
            tools_used: json!([]),
            message_platform: None,
            message_group_id: None,
            contact_memory_item_id: None,
            data: json!({"language":"FR-ca","message_id":"example"}),
        };
        assert!(row.payload(id, 20, "en").is_none());
        row.data["memory_capture"] = json!(true);
        assert!(row.payload(id, 21, "en").is_none());
        assert_eq!(row.payload(id, 20, "en").unwrap()["language"], "fr");
        for name in [
            "memory_index",
            "mcp__galaris__galaris_MEMORY_REMEMBER",
            "mcp_galaris_memory_summarize",
        ] {
            row.tools_used = json!(["file_read", name]);
            assert!(row.payload(id, 20, "en").is_none());
        }
        row.tools_used = json!(["memory_search"]);
        row.answer = "-----BEGIN PRIVATE KEY-----".into();
        assert!(row.payload(id, 20, "en").is_none());
        row.data = json!({"memory_capture":false});
        row.answer = "Ordinary answer".into();
        assert!(row.payload(id, 20, "en").is_none());
    }

    #[tokio::test]
    #[ignore = "requires disposable PostgreSQL after DbAdmin"]
    async fn postgres_memory_work_capture_rechecks_success_and_parent_before_extraction()
    -> Result<(), Box<dyn std::error::Error>> {
        use crate::app::llm::store::files;

        let settings = Settings::from_env()?;
        assert_eq!(settings.app_env, "test");
        assert_eq!(settings.database.name, "rust_test");
        let pool = database::pool(&settings.database);
        let mut tx = pool.begin().await?;
        let root = Uuid::new_v4();
        let child = Uuid::new_v4();
        let (agent,user)=sqlx::query_as::<_,(i32,i32)>(
            "WITH title AS (INSERT INTO public.titles(label,gender) VALUES('Synthetic','F') RETURNING id),
             usr AS (INSERT INTO public.users(email,hashed_password,is_active) VALUES($1,'synthetic',true) RETURNING id)
             INSERT INTO public.agents(code,user_id,title_id,first_name,last_name)
             SELECT $2,usr.id,title.id,'Ana','Field' FROM title,usr RETURNING id,user_id"
        ).bind(format!("capture-{root}@example.invalid")).bind(format!("capture-{}",root.simple())).fetch_one(&mut *tx).await?;
        sqlx::query("INSERT INTO public.work(id,label,agent_id,requester_user_id,ai,cost,objective,status,data,execution_result,parent_id)
            VALUES($1,'Primary',$3,$4,false,0,repeat('Synthetic objective ',10),'SUCCESS',$5,$6,NULL),
                  ($2,'Child',$3,$4,false,0,repeat('Synthetic objective ',10),'SUCCESS',$5,$6,$1)")
            .bind(root).bind(child).bind(agent).bind(user).bind(json!({"language":"zh-CN"}))
            .bind(json!({"success":true,"result":"Confirmed password=synthetic","tools_used":["memory_search"]}))
            .execute(&mut *tx).await?;
        assert!(eligible(&mut tx, child).await?.is_none());
        let payload = eligible(&mut tx, root).await?.unwrap();
        assert_eq!(payload["agent_id"], agent);
        assert_eq!(payload["answer"], "Confirmed password=[redacted]");
        assert_eq!(payload["language"], "zh");

        // Long tool lists are only in the committed receipt. A memory write
        // at the very end must still exclude automatic capture.
        let runs = [Uuid::new_v4(), Uuid::new_v4()];
        for (run, last) in runs.into_iter().zip(["memory_remember", "memory_search"]) {
            let attempt = Uuid::new_v4();
            let mut tools = vec!["file_read"; 512];
            tools.push(last);
            assert!(json!(tools).to_string().len() > 4096);
            files::lock_admission(&mut tx, run).await?;
            let mut input = files::write_input(run, &json!({"purpose":"agent.exec"})).await?;
            input["purpose"] = json!("agent.exec");
            let result = files::write_result(run, attempt, &json!({
                "prompt":"Synthetic question","result":"Complete answer","tools_used":tools,
                "metadata":{"inference_id":run,"attempt_id":attempt}
            })).await?;
            sqlx::query(
                "INSERT INTO llm_inferences(id,request,authority,status,generation,event_sequence,created_at)
                 VALUES($1,$2,$3,'completed',1,1,now())",
            ).bind(run).bind(input).bind(json!({"source_kind":"work","source_id":root,
                "origin_claim":{"claim":{"work_id":root}}})).execute(&mut *tx).await?;
            sqlx::query(
                "INSERT INTO llm_inference_attempts(id,inference_id,number,status,completed_at,final_sequence,result)
                 VALUES($1,$2,1,'completed',now(),1,$3)",
            ).bind(attempt).bind(run).bind(&result).execute(&mut *tx).await?;
            sqlx::query("UPDATE public.work SET execution_result=$2 WHERE id=$1")
                .bind(root)
                .bind(json!({"success":true,"result":"Preview","native_result":{
                    "inference":run,"attempt":attempt,"digest":result["run_file"]}}))
                .execute(&mut *tx)
                .await?;
            let capture = eligible(&mut tx, root).await?;
            if last == "memory_remember" {
                assert!(capture.is_none());
            } else {
                let capture = capture.unwrap();
                assert_eq!(capture["answer"], "Complete answer");
                assert_eq!(capture["tools_used"], json!(tools));
            }
        }
        sqlx::query("UPDATE public.work SET deleted_at=now() WHERE id=$1")
            .bind(root)
            .execute(&mut *tx)
            .await?;
        assert!(eligible(&mut tx, root).await?.is_none());
        tx.rollback().await?;
        for run in runs {
            files::cleanup_test_run(run);
        }
        Ok(())
    }
}

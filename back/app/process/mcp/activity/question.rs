use super::*;
use crate::app::process::capabilities::{self, DESTINATION, DeliveryError, Destination, QUESTION, QuestionKind};

fn failure(error: DeliveryError) -> CapabilityError {
    match error {
        DeliveryError::Denied => DENIED,
        DeliveryError::Storage | DeliveryError::Language(_) => CapabilityError::Storage,
    }
}

pub struct Question {
    agent: i32,
    user: i32,
    work: Uuid,
    node: Uuid,
    attempt: Uuid,
    run: Uuid,
    title: String,
    registry: Vec<Value>,
    recipient: Destination,
    current: Value,
    history: Vec<Value>,
    signature: [u8; 32],
}

impl Question {
    pub fn signature(&self) -> [u8; 32] {
        self.signature
    }
    pub async fn admit(
        tx: &mut Tx<'_>,
        work: Uuid,
        agent: i32,
    ) -> Result<Self, CapabilityError> {
        let activity = Activity::admit(tx, work, agent).await?;
        let user = owner(tx, agent).await?;
        if activity.requester != Some(user) { return Err(DENIED); }
        let recipient = DESTINATION.emit((&mut *tx, agent, user)).await
            .map_err(|_| CapabilityError::Storage)?.map_err(failure)?;
        let (run,attempt,key,graph,current,history):(Uuid,Uuid,String,Value,Value,Value)=sqlx::query_as(
    "SELECT r.id,a.id,n.node_key,r.launch_snapshot#>'{definition,graph}',coalesce(n.context->'activity_question','null'::jsonb),
              coalesce(n.context->'activity_questions','[]'::jsonb)
     FROM public.process_node_runs n JOIN public.process_node_attempts a ON a.node_run_id=n.id
     JOIN public.process_runs r ON r.id=n.run_id
     WHERE n.id=$1 AND a.work_id=$2 AND a.status='accepted' AND r.requester_user_id=$3
     AND n.context->'native_work'=to_jsonb(a.work_id)
     AND r.launch_snapshot->'native_work_requester'=to_jsonb($3::integer)
     AND (r.launch_snapshot->>'mcp_dispatch_runtime'='rust'
          OR r.launch_snapshot->>'http_dispatch_runtime'='rust'
          OR (r.launch_snapshot->'native_scheduled_requester'=to_jsonb($3::integer)
              AND (r.launch_snapshot->>'event_dispatch_runtime'='rust'
                  OR r.launch_snapshot->>'calendar_dispatch_runtime'='rust'))) FOR SHARE OF n,a,r")
     .bind(activity.node).bind(work).bind(user).fetch_optional(&mut **tx).await.map_err(storage)?.ok_or(DENIED)?;
        let task = crate::app::process::execution_plan::iteration::activity(&graph, &key)
            .filter(|node| node["kind"] == "task")
            .ok_or(DENIED)?;
        let title = task["title"]
            .as_str()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(&key)
            .chars()
            .take(400)
            .collect();
        let registry = graph["variables"]
            .as_array()
            .ok_or(DENIED)?
            .iter()
            .filter(|v| {
                ["inputs", "outputs"].iter().any(|k| {
                    task[*k]
                        .as_array()
                        .is_some_and(|group| group.contains(&v["name"]))
                })
            })
            .cloned()
            .collect::<Vec<_>>();
        if registry.is_empty() {
            return Err(DENIED);
        }
        let signature = Sha256::digest(
            serde_json::to_vec(&(activity.signature(), recipient))
                .map_err(|_| DENIED)?,
        )
        .into();
        Ok(Self {
            agent,
            user,
            work,
            node: activity.node,
            attempt,
            run,
            title,
            registry,
            recipient,
            current,
            history: serde_json::from_value(history).map_err(|_| DENIED)?,
            signature,
        })
    }
    pub async fn call(
        &self,
        tx: &mut Tx<'_>,
        args: &Map<String, Value>,
        dispatch: bool,
    ) -> Result<Value, CapabilityError> {
        if args
            .keys()
            .any(|k| !matches!(k.as_str(), "question" | "question_key" | "variables"))
        {
            return Err(INVALID);
        }
        let question = args
            .get("question")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty() && !s.contains('\0'))
            .ok_or(INVALID)?;
        let key = match args.get("question_key") {
            None | Some(Value::Null) => None,
            Some(v) => Some(
                v.as_str()
                    .filter(|s| {
                        !s.trim().is_empty() && !s.contains('\0')
                    })
                    .ok_or(INVALID)?,
            ),
        };
        let declarations = match args.get("variables") {
            None | Some(Value::Null) => self.registry.clone(),
            Some(values) => {
                let mut list = Vec::new();
                for name in values.as_array().ok_or(INVALID)? {
                    let entry = self
                        .registry
                        .iter()
                        .find(|v| v["name"] == *name)
                        .ok_or(INVALID)?;
                    if !list.contains(entry) {
                        list.push(entry.clone());
                    }
                }
                if list.is_empty() {
                    return Err(INVALID);
                }
                list
            }
        };
        let waiting = json!({"waiting_for_human":true,"instruction":"Stop this turn. Resume only after the human reply."});
        let matches = |entry: &Value| match key {
            Some(key) => entry["key"] == key,
            None => entry["question"] == question && entry["outputs"] == json!(declarations),
        };
        // One active question per Work. A different question after an
        // answer is a fresh interaction, while a replay returns the receipt.
        if let Some(entry) = std::iter::once(&self.current)
            .chain(self.history.iter().rev())
            .find(|entry| matches(entry))
        {
            if entry["outputs"] != json!(declarations) {
                return Err(INVALID);
            }
            return match entry["status"].as_str() {
                Some("pending") => Ok(waiting),
                Some("answered") => Ok(
                    json!({"answered":true,"question":entry["question"],"response":entry["response"],"instruction":"Use this received answer to continue the activity, then call process_activity_complete."}),
                ),
                _ => Err(DENIED),
            };
        }
        if !self.current.is_null() && self.current["status"] != "answered" {
            return Err(INVALID);
        }
        if !dispatch {
            return Err(DENIED);
        }
        let id = Uuid::new_v4();
        let mut pending = json!({"id":id,"question":question,"outputs":declarations,"user_id":self.user,"status":"pending"});
        if let Some(key) = key {
            pending["key"] = json!(key)
        }
        let request = capabilities::Question {
            agent: self.agent, user: self.user, run: self.run, attempt: self.attempt,
            title: &self.title, prompt: question, outputs: Value::Array(declarations),
            kind: QuestionKind::Activity { id, destination: self.recipient },
        };
        let room = QUESTION.emit((&mut *tx, request)).await
            .map_err(|_| CapabilityError::Storage)?.map_err(failure)?;
        let changed=sqlx::query("UPDATE public.process_node_runs SET context=(
        CASE WHEN context#>>'{activity_question,status}'='answered'
            THEN jsonb_set(context,'{activity_questions}',coalesce(context->'activity_questions','[]'::jsonb)||jsonb_build_array(context->'activity_question'))
            ELSE context END
        )||$2::jsonb WHERE id=$1 AND status='waiting'
        AND coalesce(context->'activity_question','null'::jsonb)=$3
        AND context->>'activity_result' IS NULL")
   .bind(self.node).bind(json!({"activity_question":pending,"human_user_id":self.user,"human_title":self.title,
       "human_request_sent":self.attempt,"human_request_delivery":{"room_id":room,"sent_at":chrono::Utc::now()}}))
   .bind(&self.current).execute(&mut **tx).await.map_err(storage)?.rows_affected();
        if changed != 1 {
            return Err(DENIED);
        }
        capabilities::work::QUESTION.emit((&mut *tx, self.work, self.agent, id)).await.map_err(|_| CapabilityError::Storage)??;
        Ok(waiting)
    }
}

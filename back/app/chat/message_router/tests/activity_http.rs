use std::time::Duration;

use super::*;

pub(super) struct Journey<'a> {
    activity: String,
    messages: &'a str,
    token: &'a str,
    round: Uuid,
    input: Value,
}

impl<'a> Journey<'a> {
    pub(super) fn new(messages: &'a str, token: &'a str, round: Uuid, input: Value) -> Self {
        let room = messages.strip_suffix("/messages").unwrap();
        Self {
            activity: format!("{room}/activity"),
            messages,
            token,
            round,
            input,
        }
    }

    pub(super) async fn check_queued(
        &self,
        client: &reqwest::Client,
        reader: &str,
        outsider: &str,
    ) {
        for denied in [reader, outsider] {
            assert_eq!(
                get(client, &self.activity, denied).await.0,
                StatusCode::FORBIDDEN
            );
            let stream = format!("{}/{}/stream", self.activity, self.round);
            assert_eq!(get(client, &stream, denied).await.0, StatusCode::FORBIDDEN);
        }
        let (status, large) = get(
            client,
            &format!("{}?page_size=501", self.activity),
            self.token,
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(large["page_size"], 501);
        assert_eq!(large["items"][0]["id"], json!(self.round));
        assert_eq!(
            get(
                client,
                &format!("{}?page_size=0", self.activity),
                self.token
            )
            .await
            .0,
            StatusCode::UNPROCESSABLE_ENTITY
        );
        let (status, page) = get(client, &self.activity, self.token).await;
        assert_eq!(status, StatusCode::OK, "{page:?}");
        assert_eq!(page["page_size"], 50);
        assert_eq!(page["total"], 1);
        assert_eq!(page["items"][0]["id"], json!(self.round));
        assert_eq!(page["items"][0]["status"], "CLAIMED");
        assert_eq!(page["items"][0]["message_ids"], json!([self.input]));
        assert_eq!(page["runtime"]["round_id"], json!(self.round));
        assert_eq!(page["runtime"]["kind"], "snapshot");
        assert_eq!(page["runtime"]["sequence"], 0);
        assert_eq!(page["runtime"]["result"]["result"], "");
    }

    pub(super) async fn check_partial(&self, client: &reqwest::Client) -> i64 {
        let mut last = None;
        let page = tokio::time::timeout(Duration::from_secs(8), async {
            loop {
                let (status, page) = get(client, &self.activity, self.token).await;
                assert_eq!(status, StatusCode::OK, "{page:?}");
                if page["runtime"]["result"]["result"] == "Réponse " {
                    break page;
                }
                last = Some((
                    page["items"][0]["status"].clone(),
                    page["runtime"]["sequence"].clone(),
                    page["runtime"]["result"]["result"].as_str().map(str::len),
                ));
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
        })
        .await
        .unwrap_or_else(|_| panic!("No partial text while the provider was open. Last status, sequence and text length {last:?}"));
        let current = &page["runtime"];
        assert_eq!(current["streaming"], true);
        assert_eq!(current["kind"], "snapshot");
        assert_eq!(current["attempt"], 1);
        assert_eq!(current["result"]["prompt"], "");
        assert_eq!(current["result"]["system_prompt"], "");
        assert_eq!(current["result"]["metadata"], json!({}));
        assert_eq!(current["result"]["messages"][0]["content"], "Réponse ");
        assert_eq!(current["result"]["messages"][0]["stream_mode"], "snapshot");
        let (status, messages) = get(client, self.messages, self.token).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(messages["items"].as_array().unwrap().len(), 1);
        assert_eq!(messages["items"][0]["id"], self.input);
        let sequence = current["sequence"].as_i64().unwrap();
        assert!(sequence > 0);
        sequence
    }

    pub(super) async fn check_finished(
        &self,
        client: &reqwest::Client,
        previous_sequence: i64,
        reply: Uuid,
    ) {
        let (status, page) = get(client, &self.activity, self.token).await;
        assert_eq!(status, StatusCode::OK, "{page:?}");
        let round = &page["items"][0];
        assert_eq!(round["status"], "SUCCEEDED");
        assert_eq!(round["response_message_id"], json!(reply));
        assert_eq!(page["runtime"]["kind"], "finished");
        assert!(page["runtime"]["sequence"].as_i64().unwrap() > previous_sequence);
        assert_eq!(page["runtime"]["result"]["result"], "Réponse synthétique");
        let (status, messages) = get(client, self.messages, self.token).await;
        assert_eq!(status, StatusCode::OK);
        assert!(
            messages["items"]
                .as_array()
                .unwrap()
                .iter()
                .any(|item| item["id"] == json!(reply) && item["text"] == "Réponse synthétique")
        );
        let (status, detail) = get(
            client,
            &format!("{}/{}", self.activity, self.round),
            self.token,
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{detail:?}");
        assert_eq!(detail["result"], "Réponse synthétique");
        assert_eq!(detail["interactions"][0]["kind"], "ai_message");
        assert_eq!(
            get(
                client,
                &format!("{}/{}", self.activity, Uuid::new_v4()),
                self.token
            )
            .await
            .0,
            StatusCode::NOT_FOUND
        );
    }
}

async fn get(client: &reqwest::Client, path: &str, token: &str) -> (StatusCode, Value) {
    let response = client.get(path).bearer_auth(token).send().await.unwrap();
    let status = response.status();
    let bytes = response.bytes().await.unwrap();
    (status, serde_json::from_slice(&bytes).unwrap())
}

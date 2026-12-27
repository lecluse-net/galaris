//! Share the verified Matrix sync stream with incoming calls. Subscribe before
//! publishing the offer so a fast answer cannot race registration.
use super::*;
use crate::app::voice::listeners::outgoing::Dial;

type Events = mpsc::Receiver<(String, Value)>;

pub(crate) async fn dial(
    state: &AppState,
    scope: Scope,
    account: Arc<Account>,
    stop: &CancellationToken,
    room: &str,
    local: &str,
    remote: &str,
    dial: &Dial,
    call: &mut Call,
) -> bool {
    let Some((me, token)) = super::super::active_identity(scope.connection_id, &account) else {
        return true;
    };
    if me != local {
        return true;
    }
    let mut invite = Invite {
        outgoing: Some(dial),
        room: room.into(),
        id: Uuid::new_v4().simple().to_string(),
        local: me,
        remote: remote.into(),
        token,
        party: Uuid::new_v4().simple().to_string(),
        remote_party: None,
        account,
        scope,
        state: state.clone(),
    };
    let Some((peer, audio, sdp)) = (tokio::select! {
        _=stop.cancelled()=>return false,
        _=call.revoked()=>return false,
        result=offer(scope.agent_id)=>result,
    }) else {
        return true;
    };
    let failed = invite.place(stop, call, &peer, audio, sdp).await;
    peer.close().await;
    failed
}

#[cfg(test)]
tokio::task_local! {pub(crate) static LOCAL_PEER: ();}
async fn offer(agent: i32) -> Option<(Peer, incoming::Audio, String)> {
    #[cfg(test)]
    if LOCAL_PEER.try_with(|_| ()).is_ok() {
        let (peer, sdp, audio) = incoming::transport::offer(vec![]).await.ok()?;
        return Some((peer, audio, sdp));
    }
    incoming::offer(agent).await
}

impl Invite<'_> {
    async fn place(
        &mut self,
        stop: &CancellationToken,
        call: &mut Call,
        peer: &Peer,
        audio: incoming::Audio,
        sdp: String,
    ) -> bool {
        let mut events = super::super::subscribe(self.scope.connection_id);
        let mut sent = false;
        let result = tokio::select! {
            biased;
            _=stop.cancelled()=>Some(false),
            _=call.revoked()=>Some(false),
            result=self.negotiate(peer,&mut events,&sdp,&mut sent)=>result,
        };
        let (failed, remote_ended) = match result {
            Some(true) => tokio::select! {
                biased;
                _=stop.cancelled()=>(false,false),
                _=self.revoked()=>(true,false),
                ended=self.remote_end(peer,&mut events)=>(!ended,ended),
                failed=call.run(peer,audio)=>(failed,false),
            },
            Some(false) => (false, false),
            None => (true, false),
        };
        if sent && !remote_ended {
            // A local stop closes the lease before we can notify the peer.
            // Only the original, still verified account may send cleanup.
            let notify = async {
                if self.live_identity() {
                    let mut tx = self.state.pool.begin().await.ok()?;
                    if self.account.current(&mut tx).await {
                        tx.commit().await.ok()?;
                        self.send("m.call.hangup", json!({"reason":"user_hangup"}))
                            .await?;
                    }
                }
                Some(())
            };
            tokio::select! {
                _ = self.state.shutdown.cancelled() => {},
                _ = notify => {},
            }
        }
        failed
    }

    async fn next_signal(&self, events: &mut Events) -> Option<Value> {
        while let Some((room, event)) = events.recv().await {
            if room == self.room
                && event["sender"] == self.remote
                && event["content"]["call_id"] == self.id
                && self
                    .remote_party
                    .as_ref()
                    .is_none_or(|party| event["content"]["party_id"] == party.as_str())
            {
                return Some(event);
            }
        }
        None
    }

    async fn negotiate(
        &mut self,
        peer: &Peer,
        events: &mut Events,
        sdp: &str,
        sent: &mut bool,
    ) -> Option<bool> {
        if self.direct().await != Some(true) {
            return None;
        }
        *sent = true;
        let lifetime_ms = 60_000_u64;
        self.emit(
            "m.call.invite",
            json!({"lifetime":lifetime_ms,"invitee":self.remote,
            "offer":{"type":"offer","sdp":sdp}}),
        )
        .await?;
        // Only waiting for the peer's answer is bounded by the lifetime
        // advertised in the invite. Setup and ICE processing are separate.
        let expires = tokio::time::Instant::now() + Duration::from_millis(lifetime_ms);
        let ice = candidates(sdp);
        if !ice.is_empty() {
            self.emit("m.call.candidates", json!({"candidates":ice}))
                .await?;
        }
        let mut pending = Vec::new();
        loop {
            let event = tokio::time::timeout_at(expires, self.next_signal(events))
                .await
                .ok()??;
            let content = &event["content"];
            match event["type"].as_str() {
                Some("m.call.hangup" | "m.call.reject") => {
                    *sent = false;
                    return Some(false);
                }
                Some("m.call.candidates") if content["candidates"].is_array() => {
                    pending.push(event);
                }
                Some("m.call.answer") if content["answer"]["type"] == "answer" => {
                    let party = key(&content["party_id"])?;
                    let answer = content["answer"]["sdp"]
                        .as_str()
                        .filter(|s| !s.is_empty())?;
                    if self.direct().await != Some(true) {
                        return None;
                    }
                    self.remote_party = Some(party.to_owned());
                    peer.apply_answer(answer).await.ok()?;
                    self.emit("m.call.select_answer", json!({"selected_party_id":party}))
                        .await?;
                    for early in pending {
                        if early["content"]["party_id"] == party {
                            apply_candidates(peer, &early["content"]).await;
                        }
                    }
                    return Some(true);
                }
                _ => {}
            }
        }
    }

    async fn remote_end(&self, peer: &Peer, events: &mut Events) -> bool {
        while let Some(event) = self.next_signal(events).await {
            match event["type"].as_str() {
                Some("m.call.hangup" | "m.call.reject") => return true,
                Some("m.call.negotiate") => return false,
                Some("m.call.candidates") => apply_candidates(peer, &event["content"]).await,
                _ => {}
            }
        }
        false
    }
}

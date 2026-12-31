use super::{Account, AppState, Scope, admitted, profile};
use crate::app::{
    chat::incoming::{self, Audio, Peer},
    messenger::external_ingress::{create_audio_room, resolve_pair},
    voice::{history_notice, ownership::Ownership},
};
use sqlx::PgPool;
use uuid::Uuid;

pub(crate) struct Call {
    state: AppState,
    id: Uuid,
    agent: i32,
    language: String,
    owner: Option<Ownership>,
}

impl Call {
    pub(super) fn outgoing(
        state: &AppState,
        id: Uuid,
        agent: i32,
        language: String,
        owner: Ownership,
    ) -> Self {
        Self {
            state: state.clone(),
            id,
            agent,
            language,
            owner: Some(owner),
        }
    }

    pub(crate) async fn revoked(&mut self) {
        if let Some(owner) = self.owner.as_mut() {
            owner.revoked().await;
        }
    }

    pub(crate) async fn start(
        state: &AppState,
        scope: Scope,
        account: &Account,
        room: &str,
        external_call: &str,
        local: &str,
        remote: &str,
    ) -> Option<Self> {
        let external = format!("{}:call:{external_call}", scope.protocol);
        if local == remote
            || [local, remote, &external]
                .iter()
                .any(|key| key.chars().count() > 512)
            || [local, remote, room, external_call, &external]
                .iter()
                .any(|key| key.trim().is_empty() || key.contains('\0'))
        {
            return None;
        }
        let id = Uuid::new_v4();
        let owner = Ownership::claim_new(&state.pool, id).await.ok()?;
        let mut tx = state.pool.begin().await.ok()?;
        if !admitted(&mut tx, state, scope, account).await {
            return None;
        }
        let (name, language): (String, String) = sqlx::query_as(
            "SELECT concat_ws(' ',a.first_name,a.last_name),coalesce(u.language,'en')
             FROM public.agents a JOIN public.users u ON a.user_id=u.id WHERE a.id=$1",
        )
        .bind(scope.agent_id)
        .fetch_one(&mut *tx)
        .await
        .ok()?;
        // A duplicate provider event must never reopen a closed call. The
        // connection and stable upstream call ID form the replay boundary.
        let (audio_room, _) = create_audio_room(
            &mut tx,
            scope.connection_id,
            &external,
            &format!("{} audio — {room}", scope.protocol),
            None,
        )
        .await
        .ok()??;
        if sqlx::query_scalar::<_,bool>(
            "SELECT EXISTS(SELECT FROM messenger_rooms source JOIN messenger_rooms audio
             ON audio.connection_id=source.connection_id AND starts_with(audio.external_id,$3||':call:out:'||source.id::text||':')
             JOIN voice_sessions v ON v.messenger_room_id=audio.id AND v.status IN ('DIALING','ACTIVE') AND v.deleted_at IS NULL
             WHERE source.connection_id=$1 AND source.external_id=$2)")
            .bind(scope.connection_id).bind(room).bind(scope.protocol).fetch_one(&mut *tx).await.ok()? {return None;}
        let users = [
            (local, name.as_str(), Some(scope.agent_id)),
            (remote, remote, None),
        ];
        resolve_pair(&mut tx, scope.service_id, users, audio_room)
            .await
            .ok()?;
        sqlx::query("INSERT INTO public.voice_sessions(id,messenger_room_id,started_at) VALUES($1,$2,clock_timestamp())")
            .bind(id).bind(audio_room).execute(&mut *tx).await.ok()?;
        history_notice::notify_update(&mut tx, id).await.ok()?;
        let call = Self {
            state: state.clone(),
            id,
            agent: scope.agent_id,
            language,
            owner: Some(owner),
        };
        tx.commit().await.ok()?;
        Some(call)
    }

    pub(crate) async fn run(&mut self, peer: &Peer, audio: Audio) -> bool {
        let Some(owner) = self.owner.as_mut() else {
            return true;
        };
        let exchange = async {
            if !matches!(crate::core::settings::remote_control(45, peer.connected()).await, Ok(true)) {
                return true;
            }
            let Ok(provider) = profile::open(false, &self.state, self.agent, &self.language).await else {
                return true;
            };
            incoming::run(audio, provider).await.is_err()
        };
        tokio::select! {
            biased;
            _=self.state.shutdown.cancelled()=>false,
            _=owner.revoked()=>false,
            _=peer.ended()=>false,
            failed=exchange=>failed,
        }
    }

    pub(crate) async fn finish(mut self, failed: bool) {
        if close(&self.state.pool, self.id, failed).await.is_ok() {
            self.owner.take();
        }
    }
}

async fn close(pool: &PgPool, id: Uuid, failed: bool) -> Result<(), sqlx::Error> {
    let mut tx = pool.begin().await?;
    let result=sqlx::query(
        "UPDATE public.voice_sessions SET status=$2,finished_at=clock_timestamp(),updated_at=clock_timestamp(),
         error=$3 WHERE id=$1 AND status='ACTIVE' AND deleted_at IS NULL")
        .bind(id).bind(if failed{"ERROR"}else{"COMPLETED"})
        .bind(failed.then_some("Audio interrupted.")).execute(&mut *tx).await?;
    if result.rows_affected() == 1 {
        history_notice::notify_update(&mut tx, id).await?;
    }
    tx.commit().await
}

impl Drop for Call {
    fn drop(&mut self) {
        if let Some(owner) = self.owner.take() {
            let id = self.id;
            let pool = self.state.pool.clone();
            tokio::spawn(async move {
                if close(&pool, id, true).await.is_err() {
                    tracing::warn!(%id,"Voice call cleanup failed");
                }
                drop(owner);
            });
        }
    }
}

#[cfg(room_polling)]
impl super::room_voice::Session for Call {
    type Account = Account;
    type Scope = Scope;
    type Peer = Peer;
    type Dial = super::outgoing::Dial;

    async fn start(
        state: &AppState, scope: Scope, account: &Account, room: &str,
        external: &str, local: &str, remote: &str,
    ) -> Option<Self> {
        Self::start(state, scope, account, room, external, local, remote).await
    }

    async fn authorized(
        state: &AppState, scope: Scope, account: &Account, dial: Option<&Self::Dial>,
    ) -> bool {
        match dial {
            Some(dial) => dial.current(state, account).await,
            None => super::current(state, scope, account).await,
        }
    }

    async fn revoked(&mut self) { Self::revoked(self).await }

    async fn run(&mut self, peer: &Peer, audio: Audio) -> bool {
        Self::run(self, peer, audio).await
    }

    async fn finish(self, failed: bool) { Self::finish(self, failed).await }
}

#[cfg(room_polling)]
mod media {
    use super::{Audio, Peer};
    use super::super::room_voice::{IceServer, MediaPeer};
    use crate::app::chat::incoming::transport;

    fn servers(items: Vec<IceServer>) -> Vec<transport::IceServer> {
        items.into_iter().map(|s| transport::IceServer {
            urls: s.urls, username: s.username, credential: s.credential,
        }).collect()
    }

    impl MediaPeer for Peer {
        type Audio = Audio;

        async fn publish(items: Vec<IceServer>) -> Result<(Self,String,Audio),()> {
            transport::publish(servers(items)).await.map_err(|_| ())
        }

        async fn subscribe(sdp: &str, items: Vec<IceServer>) -> Result<(Self,String,Audio),()> {
            transport::subscribe(sdp,servers(items)).await.map_err(|_| ())
        }

        fn duplex(mut output: Audio, input: Audio) -> Audio {
            output.incoming = input.incoming;
            output
        }

        async fn apply_answer(&self, sdp: &str) -> Result<(),()> {
            self.apply_answer(sdp).await.map_err(|_| ())
        }

        async fn candidate(&self, value: Option<&str>, mid: Option<String>, line: Option<u16>) {
            let _ = self.candidate(value,mid,line).await;
        }

        async fn connected(&self) -> bool { self.connected().await }
        async fn ended(&self) { self.ended().await }
        async fn close(&self) { self.close().await }
    }
}

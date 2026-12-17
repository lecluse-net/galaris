use super::{Account, AppState, Scope, admitted, profile};
use crate::app::{
    chat::incoming::{self, Audio, Peer},
    messenger::external_ingress::resolve_identity,
    voice::{history_notice, ownership::Ownership},
};
use sqlx::PgPool;
use tokio::time::{Duration, timeout};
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
            || [local, remote, room, external_call, &external]
                .iter()
                .any(|key| key.trim().is_empty() || key.chars().count() > 512 || key.contains('\0'))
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
        let audio_room:Uuid=sqlx::query_scalar(
            "INSERT INTO public.messenger_rooms (id,connection_id,external_id,label,kind,conversation_type)
             VALUES(gen_random_uuid(),$1,$2,left($3,500),'direct','audio')
             ON CONFLICT(connection_id,external_id) DO NOTHING RETURNING id")
            .bind(scope.connection_id).bind(external)
            .bind(format!("{} audio — {room}",scope.protocol))
            .fetch_optional(&mut *tx).await.ok()??;
        if sqlx::query_scalar::<_,bool>(
            "SELECT EXISTS(SELECT FROM messenger_rooms source JOIN messenger_rooms audio
             ON audio.connection_id=source.connection_id AND starts_with(audio.external_id,$3||':call:out:'||source.id::text||':')
             JOIN voice_sessions v ON v.messenger_room_id=audio.id AND v.status IN ('DIALING','ACTIVE') AND v.deleted_at IS NULL
             WHERE source.connection_id=$1 AND source.external_id=$2)")
            .bind(scope.connection_id).bind(room).bind(scope.protocol).fetch_one(&mut *tx).await.ok()? {return None;}
        let mut users = [
            (local, name.as_str(), Some(scope.agent_id)),
            (remote, remote, None),
        ];
        users.sort_by_key(|u| u.0);
        for participant in users {
            let (user, _) = resolve_identity(&mut tx, scope.service_id, participant)
                .await
                .ok()?;
            sqlx::query("INSERT INTO public.messenger_room_users(room_id,user_id,role) VALUES($1,$2,'member')")
                .bind(audio_room).bind(user).execute(&mut *tx).await.ok()?;
        }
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
        crate::core::events::Fact::VoiceStarted.commit(tx).await.ok()?;
        Some(call)
    }

    pub(crate) async fn run(&mut self, peer: &Peer, audio: Audio) -> bool {
        let Some(owner) = self.owner.as_mut() else {
            return true;
        };
        let exchange = async {
            if !matches!(
                timeout(Duration::from_secs(45), peer.connected()).await,
                Ok(true)
            ) {
                return true;
            }
            let Ok(provider) = profile::open(&self.state, self.agent, &self.language).await else {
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
    use crate::core::events::Fact;
    let fact = if failed { Fact::VoiceFailed } else { Fact::VoiceEnded };
    fact.commit_if(tx, result.rows_affected() == 1).await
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

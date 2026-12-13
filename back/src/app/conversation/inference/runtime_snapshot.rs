//! Active external conversation snapshots in the Services run-grant format.
//! A native-owned or workspace-bound Deep session needs its own authority.
use super::{Postgres, Transaction, Uuid, Value, lock_human_dialogue};

pub(crate) async fn snapshot(
    db: &mut Transaction<'_, Postgres>,
    agent: i32,
    context: &str,
    run: Uuid,
    target: &str,
    revision: &str,
) -> Result<Option<Value>, sqlx::Error> {
    let parts = context.split(':').collect::<Vec<_>>();
    match parts.as_slice() {
        ["round", key] => {
            let Ok(round) = Uuid::parse_str(key) else {
                return Ok(None);
            };
            sqlx::query_scalar("SELECT jsonb_build_object('round_id',r.id,'room_id',r.room_id)
                FROM public.conversation_rounds r JOIN public.messenger_rooms room ON room.id=r.room_id
                JOIN public.connections c ON c.id=room.connection_id
                WHERE r.id=$1 AND c.agent_id=$2 AND room.deleted_at IS NULL AND c.active
                  AND r.status IN ('CLAIMED','RUNNING') AND r.control_action IS NULL
                  AND r.lease_expires_at>clock_timestamp() AND r.driver_code='openai_messages'
                  AND r.voice_session_id IS NULL AND NOT r.contact_authorization_pending
                FOR SHARE OF r,room,c")
                .bind(round).bind(agent).fetch_optional(&mut **db).await
        }
        ["voice", session, "round", key] => {
            let (Ok(session), Ok(round)) = (Uuid::parse_str(session), Uuid::parse_str(key)) else {
                return Ok(None);
            };
            sqlx::query_scalar("SELECT jsonb_build_object('session',v.id,'round',r.id,'sequence',v.next_sequence)
                FROM public.voice_sessions v JOIN public.conversation_rounds r ON r.voice_session_id=v.id AND r.room_id=v.messenger_room_id
                JOIN public.messenger_rooms room ON room.id=v.messenger_room_id
                JOIN public.connections c ON c.id=room.connection_id
                WHERE v.id=$1 AND r.id=$2 AND c.agent_id=$3 AND c.active AND room.deleted_at IS NULL
                  AND v.status='ACTIVE' AND v.deleted_at IS NULL AND r.status IN ('CLAIMED','RUNNING')
                  AND r.driver_code='openai_messages' AND r.control_action IS NULL
                FOR SHARE OF r,v,room,c")
                .bind(session).bind(round).bind(agent).fetch_optional(&mut **db).await
        }
        ["deep", session, "submission", input] => {
            let (Ok(session), Ok(input)) = (Uuid::parse_str(session), Uuid::parse_str(input))
            else {
                return Ok(None);
            };
            if run != input {
                return Ok(None);
            }
            let owner=sqlx::query_as::<_,(i32,Uuid)>("SELECT s.requester_user_id,s.room_id
                FROM public.deep_sessions s JOIN public.deep_submissions d ON s.id=d.session_id
                JOIN public.messenger_rooms room ON room.id=s.room_id
                JOIN public.connections c ON c.id=room.connection_id AND c.active AND c.agent_id=s.agent_id
                JOIN public.messenger_room_users m ON m.room_id=room.id
                JOIN public.messenger_users u ON u.id=m.user_id AND u.galaris_user_id=s.requester_user_id AND NOT u.is_ai
                WHERE s.id=$1 AND d.id=$2 AND s.agent_id=$3 AND s.closed_at IS NULL
                  AND NOT s.workspace_bound AND s.workspace_id IS NULL AND room.deleted_at IS NULL
                  AND s.driver_code='openai_messages' AND s.target->>'target_ref'=$4 AND s.target->>'revision'=$5
                  AND s.target#>'{metadata,rust_native_text}' IS DISTINCT FROM 'true'::jsonb
                  AND d.state='running' AND NOT d.stop_requested AND d.lease_until>clock_timestamp()
                FOR SHARE OF s,d,room,c,m,u")
                .bind(session).bind(input).bind(agent).bind(target).bind(revision).fetch_optional(&mut **db).await?;
            let Some((requester, room)) = owner else {
                return Ok(None);
            };
            Ok(lock_human_dialogue(db, agent, requester).await?.then(|| {
                serde_json::json!({
                    "room":room,"workspace":"","requester":requester,"submission":input
                })
            }))
        }
        _ => Ok(None),
    }
}

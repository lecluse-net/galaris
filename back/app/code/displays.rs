//! Durable links between a checkout and its Chat room. A link cannot stand
//! in for a live Console account or either participant's workspace grant.
use sqlx::{Postgres, Transaction};
use uuid::Uuid;

type Tx<'a> = Transaction<'a, Postgres>;

const ACCESS: &str = "FROM public.code_workspaces w
    JOIN public.code_grants g ON g.workspace_id=w.id AND g.agent_id=$1
    JOIN public.code_grants h ON h.workspace_id=w.id AND h.user_id=$2
    JOIN public.connections c ON c.id=w.connection_id AND c.active AND c.agent_id=$1
    JOIN public.services s ON s.id=c.service_id AND s.code='console'";

pub(super) async fn permitted(
    tx: &mut Tx<'_>,
    agent: i32,
    user: i32,
    workspace: Option<Uuid>,
) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar(&format!(
        "SELECT EXISTS(SELECT {ACCESS}
         WHERE w.agent_id=$1 AND ($3::uuid IS NULL OR w.id=$3) FOR SHARE OF g,h,c,s,w)"
    ))
    .bind(agent)
    .bind(user)
    .bind(workspace)
    .fetch_one(&mut **tx)
    .await
}

pub(super) struct Display<'a> {
    pub workspace: Uuid,
    pub room: Uuid,
    pub work: Option<Uuid>,
    pub file: Option<&'a str>,
    pub view: &'a str,
}

impl Display<'_> {
    pub(super) async fn recorded(&self, tx: &mut Tx<'_>) -> Result<bool, sqlx::Error> {
        sqlx::query_scalar(
            "SELECT EXISTS(SELECT FROM public.code_display_requests d
             JOIN public.code_conversation_links l ON l.room_id=d.room_id AND l.workspace_id=d.workspace_id
             WHERE d.room_id=$1 AND d.workspace_id=$2 AND d.work_id IS NOT DISTINCT FROM $3
               AND d.file IS NOT DISTINCT FROM $4 AND d.view=$5 FOR SHARE OF d,l)",
        )
        .bind(self.room)
        .bind(self.workspace)
        .bind(self.work)
        .bind(self.file)
        .bind(self.view)
        .fetch_one(&mut **tx)
        .await
    }

    pub(super) async fn request(&self, tx: &mut Tx<'_>) -> Result<i32, sqlx::Error> {
        self.insert(tx, true).await
    }

    /// A fork must link a fresh room. A conflicting existing link is an error.
    pub(super) async fn fork(
        tx: &mut Tx<'_>,
        workspace: Uuid,
        room: Uuid,
    ) -> Result<(), sqlx::Error> {
        Self {
            workspace,
            room,
            work: None,
            file: None,
            view: "changes",
        }
        .insert(tx, false)
        .await?;
        Ok(())
    }

    async fn insert(&self, tx: &mut Tx<'_>, reopen: bool) -> Result<i32, sqlx::Error> {
        let conflict = if reopen {
            "ON CONFLICT(workspace_id,room_id) DO UPDATE
             SET requested_at=clock_timestamp(), work_id=excluded.work_id"
        } else {
            ""
        };
        sqlx::query_scalar(&format!(
            "WITH linked AS (
                INSERT INTO public.code_conversation_links(id,workspace_id,room_id,work_id)
                VALUES(gen_random_uuid(),$1,$2,$3) {conflict}
                RETURNING workspace_id,room_id,work_id
             )
             INSERT INTO public.code_display_requests(workspace_id,room_id,work_id,file,view)
             SELECT workspace_id,room_id,work_id,$4,$5 FROM linked RETURNING id"
        ))
        .bind(self.workspace)
        .bind(self.room)
        .bind(self.work)
        .bind(self.file)
        .bind(self.view)
        .fetch_one(&mut **tx)
        .await
    }
}

pub(super) async fn latest(
    tx: &mut Tx<'_>,
    agent: i32,
    user: i32,
    room: Uuid,
    sequence: i32,
) -> Result<Option<(Uuid, Option<String>, String)>, sqlx::Error> {
    sqlx::query_as(&format!(
        "SELECT d.workspace_id,d.file,d.view {ACCESS}
         JOIN public.code_conversation_links l ON l.workspace_id=w.id
         JOIN public.code_display_requests d ON d.room_id=l.room_id AND d.workspace_id=w.id
         WHERE w.agent_id=$1 AND d.room_id=$3 AND d.id=$4
           AND NOT EXISTS(SELECT FROM public.code_display_requests n WHERE n.room_id=d.room_id AND n.id>d.id)
         FOR SHARE OF g,h,c,s,w,d,l"
    ))
    .bind(agent)
    .bind(user)
    .bind(room)
    .bind(sequence)
    .fetch_optional(&mut **tx)
    .await
}

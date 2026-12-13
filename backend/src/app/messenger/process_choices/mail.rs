//! A Mail notification may resume an interrupted Python prompt. Never move a
//! captured interaction to a different participant, connection or room.
use super::*;
use serde_json::json;

#[derive(sqlx::FromRow)]
struct Prior {
    id: Uuid,
    room_id: Option<String>,
    reference: String,
    title: String,
    body: String,
    options: Value,
    valid: bool,
    needs_prompt: bool,
}

impl Recipient {
    async fn private_room(
        &self,
        tx: &mut Tx<'_>,
        room: Option<Uuid>,
    ) -> Result<Uuid, InferenceError> {
        let (_, service, connection) = self.identity();
        let existing=sqlx::query_scalar(
            "SELECT r.id FROM public.messenger_rooms r
             JOIN public.messenger_room_users m ON m.room_id=r.id AND NOT m.archived
             JOIN public.messenger_users u ON u.id=m.user_id AND NOT u.is_ai AND u.deleted_at IS NULL
             JOIN public.messenger_room_users peer ON peer.room_id=r.id
             JOIN public.messenger_users a ON a.id=peer.user_id AND a.is_ai AND a.deleted_at IS NULL
             WHERE r.connection_id=$1 AND r.kind='direct' AND r.conversation_type='text'
               AND r.deleted_at IS NULL AND ($2::uuid IS NULL OR r.id=$2)
               AND u.service_id=$3 AND u.galaris_user_id=$4 AND u.external_id=$5 AND u.agent_id IS NULL
               AND a.service_id=$3 AND a.agent_id=$6 AND a.external_id=$7 AND a.galaris_user_id IS NULL
               AND NOT EXISTS(SELECT FROM public.messenger_room_users extra
                              WHERE extra.room_id=r.id AND extra.user_id NOT IN (m.user_id,peer.user_id))
             ORDER BY coalesce(r.updated_at,r.created_at) DESC,r.id DESC LIMIT 1
             FOR UPDATE OF r FOR SHARE OF m,u,peer,a"
        ).bind(connection).bind(room).bind(service).bind(self.user).bind(format!("user:{}",self.user))
            .bind(self.agent).bind(format!("agent:{}",self.agent)).fetch_optional(&mut **tx).await.map_err(db)?;
        if let Some(id) = existing {
            return Ok(id);
        }
        if room.is_some() {
            return Err(DENIED);
        }
        self.connection
            .create(tx, self.user, None, None, true)
            .await
            .map_err(db)?
            .ok_or(DENIED)
    }

    pub(crate) async fn ask_mail(
        &self,
        tx: &mut Tx<'_>,
        delivery: Uuid,
        title: &str,
        body: &str,
        language: &str,
        options: Value,
    ) -> Result<(), InferenceError> {
        let (_, service, connection) = self.identity();
        let locator = format!("mail-approval:{delivery}");
        let external = format!("user:{}", self.user);
        let prior:Option<Prior>=sqlx::query_as(
            "SELECT id,reference,title,body,options,room_id,
               coalesce(agent_id=$2 AND user_id=$3 AND connection_id=$4 AND service_id=$5
                   AND metadata->>'delivery_id'=$6 AND NOT free_text,false) AS valid,
               prompt_message_id IS NULL AND status='PENDING'
                   AND (expires_at IS NULL OR expires_at>clock_timestamp()) AS needs_prompt
             FROM public.messenger_interactions WHERE kind='mail_approval' AND metadata->>'idempotency_key'=$1
             ORDER BY created_at DESC,id DESC LIMIT 1 FOR UPDATE")
            .bind(&locator).bind(self.agent).bind(&external).bind(connection).bind(service).bind(delivery.to_string())
            .fetch_optional(&mut **tx).await.map_err(db)?;
        let (id, room, reference, title, body, options) = if let Some(row) = prior {
            if !row.valid {
                return Err(DENIED);
            }
            if !row.needs_prompt {
                return Ok(());
            }
            let bound = row
                .room_id
                .and_then(|v| Uuid::parse_str(&v).ok())
                .ok_or(DENIED)?;
            let room = self.private_room(tx, Some(bound)).await?;
            (
                row.id,
                room,
                row.reference,
                row.title,
                row.body,
                row.options,
            )
        } else {
            let room = self.private_room(tx, None).await?;
            let id = Uuid::new_v4();
            let reference = id.simple().to_string()[..8].to_ascii_uppercase();
            sqlx::query("INSERT INTO public.messenger_interactions(id,reference,kind,agent_id,connection_id,
                        service_id,room_id,user_id,title,body,options,free_text,metadata,expires_at)
                VALUES($1,$2,'mail_approval',$3,$4,$5,$6,$7,$8,$9,$10,false,$11,clock_timestamp()+interval '7 days')")
                .bind(id).bind(&reference).bind(self.agent).bind(connection).bind(service).bind(room.to_string())
                .bind(external).bind(title).bind(body).bind(&options)
                .bind(json!({"delivery_id":delivery,"idempotency_key":locator,"language":language,"interpretation_required":false}))
                .execute(&mut **tx).await.map_err(db)?;
            (
                id,
                room,
                reference,
                title.to_owned(),
                body.to_owned(),
                options,
            )
        };
        let participant = Participant::lock(tx, self.agent, self.user, room).await?;
        let (choose, label) = if language == "fr" {
            ("Réponds avec le numéro correspondant :", "Référence :")
        } else {
            ("Reply with the corresponding number:", "Reference:")
        };
        let mut text = format!("**{title}**\n\n{body}\n\n{choose}");
        for (i, option) in options.as_array().ok_or(DENIED)?.iter().enumerate() {
            let name = option["label"].as_str().ok_or(DENIED)?;
            text.push_str(&format!("\n{}. {name}", i + 1));
        }
        text.push_str(&format!("\n\n{label} #{reference}"));
        let message = participant
            .post_prompt(tx, id, "native_mail_approval", &locator, &text)
            .await?;
        sqlx::query("UPDATE public.messenger_interactions SET prompt_message_id=$2 WHERE id=$1")
            .bind(id)
            .bind(message.to_string())
            .execute(&mut **tx)
            .await
            .map_err(db)?;
        super::super::notify_message(tx, room, message, true)
            .await
            .map_err(db)
    }
}

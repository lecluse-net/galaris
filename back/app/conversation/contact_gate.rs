//! Compose Conversation input membership with the native Messenger policy.

use galaris_database::{Error, Postgres, Transaction, query_scalar};
use galaris_messenger::contact_access::{ContactCatalog, InboundVerdict, authorize_inbound};

use crate::checkpoint_codec::CheckpointReader;

pub(crate) async fn authorize(
    tx: &mut Transaction<'_, Postgres>,
    catalog: &ContactCatalog,
    id: &str,
    room: &str,
    agent: Option<i32>,
    checkpoints: Option<&CheckpointReader>,
) -> Result<InboundVerdict, Error> {
    let inputs: Vec<String> = query_scalar(
        "SELECT message_id::text FROM public.conversation_round_messages
         WHERE round_id = $1::text::uuid AND role = 'input' ORDER BY sequence",
    )
    .bind(id)
    .fetch_all(&mut **tx)
    .await?;
    authorize_inbound(
        tx,
        catalog,
        room,
        agent,
        &inputs,
        checkpoints.map(CheckpointReader::cipher),
    )
    .await
}

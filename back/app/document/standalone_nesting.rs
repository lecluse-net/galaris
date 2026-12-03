//! Mutation of one user's personal Document hierarchy.

use crate::{live_events, sharing_inheritance, standalone_read_acl};
use galaris_database::{Error, PgConnection, Postgres, Settings, Transaction, query, query_scalar};

pub struct Caller<'a> {
    pub user: i32,
    pub agents: Option<&'a [i32]>,
}

#[derive(Clone, Copy)]
pub enum Destination<'a> {
    Document {
        parent: &'a str,
        anchor: Option<(&'a str, bool)>,
    },
    Folder {
        tag: &'a str,
    },
    Unfiled {
        at_root: bool,
    },
}

pub enum Rejection {
    SourceHidden,
    TargetHidden,
    FolderHidden,
    Invalid(&'static str),
}

pub async fn lock_tree(
    tx: &mut Transaction<'_, Postgres>,
    database: &Settings,
    user: i32,
) -> Result<(), Error> {
    sharing_inheritance::lock_tree(tx, database, user)
        .await
        .map_err(Error::Protocol)
}

/// Folder creation and document placement append to the same personal
/// sequence. Hold the owning tree lock before reading or appending it.
pub(super) async fn next_folder_position(
    db: &mut PgConnection,
    user: i32,
    parent: Option<&str>,
) -> Result<i32, Error> {
    query_scalar(
        "SELECT greatest(
            coalesce((SELECT max(position) FROM public.document_tags
              WHERE user_id=$1 AND parent_id IS NOT DISTINCT FROM $2::text::uuid AND deleted_at IS NULL),0),
            coalesce((SELECT max(position) FROM public.document_tag_assignments WHERE tag_id=$2::text::uuid),0)
         )+1",
    ).bind(user).bind(parent).fetch_one(db).await
}

pub async fn move_document(
    tx: &mut Transaction<'_, Postgres>,
    database: &Settings,
    caller: &Caller<'_>,
    document: &str,
    destination: Destination<'_>,
) -> Result<Result<(), Rejection>, Error> {
    if !visible(tx, document, caller).await? {
        return Ok(Err(Rejection::SourceHidden));
    }
    let user = caller.user;

    let folder = if let Destination::Folder { tag } = destination {
        // A folder is one human's personal placement, even when it confers
        // sharing on eligible Documents. Agent management grants no access
        // to another human's folder.
        let owned: bool = query_scalar(
            "SELECT EXISTS(SELECT FROM public.document_tags t JOIN public.share_configs s
              ON s.id=t.share_id AND s.resource_kind='document' AND s.deleted_at IS NULL
              WHERE t.id=$2::text::uuid AND t.user_id=$1 AND t.deleted_at IS NULL)",
        )
        .bind(user)
        .bind(tag)
        .fetch_one(&mut **tx)
        .await?;
        if !owned {
            return Ok(Err(Rejection::FolderHidden));
        }
        Some(tag)
    } else {
        None
    };

    let ordered = match destination {
        Destination::Document { parent, anchor } => {
            if !visible(tx, parent, caller).await? {
                return Ok(Err(Rejection::TargetHidden));
            }
            // Look at every personal ancestor, including inaccessible ones:
            // recovering access later must never expose an introduced cycle.
            let cycle: bool = query_scalar(
                "WITH RECURSIVE ancestry(id) AS (
                   SELECT $2::text::uuid UNION ALL
                   SELECT n.parent_document_id FROM ancestry a JOIN public.document_nesting n
                     ON n.document_id=a.id AND n.user_id=$1
                 ) CYCLE id SET is_cycle USING path
                 SELECT EXISTS(SELECT FROM ancestry WHERE id=$3::text::uuid OR is_cycle)",
            )
            .bind(user)
            .bind(parent)
            .bind(document)
            .fetch_one(&mut **tx)
            .await?;
            if cycle {
                return Ok(Err(Rejection::Invalid(
                    "A document cannot be placed inside itself or one of its descendants",
                )));
            }
            let mut ids: Vec<String> = query_scalar(
                "SELECT n.document_id::text FROM public.document_nesting n
                 JOIN public.documents d ON d.id=n.document_id AND d.deleted_at IS NULL
                 WHERE n.user_id=$1 AND n.parent_document_id=$2::text::uuid AND n.document_id<>$3::text::uuid
                 ORDER BY n.position,lower(d.title),n.document_id",
            ).bind(user).bind(parent).bind(document).fetch_all(&mut **tx).await?;
            let mut index = ids.len();
            if let Some((anchor, after)) = anchor {
                if anchor == document {
                    return Ok(Err(Rejection::Invalid("Invalid document anchor")));
                }
                if !visible(tx, anchor, caller).await? {
                    return Ok(Err(Rejection::TargetHidden));
                }
                let Some(i) = ids.iter().position(|id| id == anchor) else {
                    return Ok(Err(Rejection::Invalid(
                        "The anchor is no longer under this document",
                    )));
                };
                index = i + usize::from(after);
            }
            ids.insert(index, document.to_owned());
            Some((parent, ids))
        }
        Destination::Folder { .. } | Destination::Unfiled { .. } => None,
    };

    let previous_parent: Option<String> = query_scalar(
        "DELETE FROM public.document_nesting WHERE user_id=$1 AND document_id=$2::text::uuid
         RETURNING parent_document_id::text",
    )
    .bind(user)
    .bind(document)
    .fetch_optional(&mut **tx)
    .await?;
    let mut previous_tags: Vec<String> = query_scalar(
        "DELETE FROM public.document_tag_assignments a USING public.document_tags t
         WHERE a.tag_id=t.id AND t.user_id=$1 AND t.deleted_at IS NULL AND a.document_id=$2::text::uuid
         RETURNING a.tag_id::text",
    ).bind(user).bind(document).fetch_all(&mut **tx).await?;
    let was_root: Option<bool> = query_scalar(
        "SELECT at_root FROM public.document_list_positions WHERE user_id=$1 AND document_id=$2::text::uuid",
    ).bind(user).bind(document).fetch_optional(&mut **tx).await?;
    let at_root = matches!(destination, Destination::Unfiled { at_root: true });
    if at_root {
        query(
            "INSERT INTO public.document_list_positions(id,user_id,document_id,at_root)
             VALUES(gen_random_uuid(),$1,$2::text::uuid,true)
             ON CONFLICT(user_id,document_id) DO UPDATE SET at_root=true",
        )
        .bind(user)
        .bind(document)
        .execute(&mut **tx)
        .await?;
    } else if was_root == Some(true) {
        query("UPDATE public.document_list_positions SET at_root=false WHERE user_id=$1 AND document_id=$2::text::uuid")
            .bind(user).bind(document).execute(&mut **tx).await?;
    }

    if let Some(tag) = folder {
        // Resolve the append position after removing this document's prior
        // placement, including when it was already in the destination.
        let position = next_folder_position(tx, user, Some(tag)).await?;
        query(
            "INSERT INTO public.document_tag_assignments(id,tag_id,document_id,position)
             VALUES(gen_random_uuid(),$1::text::uuid,$2::text::uuid,$3)",
        )
        .bind(tag)
        .bind(document)
        .bind(position)
        .execute(&mut **tx)
        .await?;
    }

    let mut document_ids = vec![document.to_owned()];
    let list_changed = if let Some((parent, ordered)) = ordered {
        query(
            "INSERT INTO public.document_nesting(id,user_id,document_id,parent_document_id)
             VALUES(gen_random_uuid(),$1,$2::text::uuid,$3::text::uuid)",
        )
        .bind(user)
        .bind(document)
        .bind(parent)
        .execute(&mut **tx)
        .await?;
        let updated = query(
            "UPDATE public.document_nesting n SET position=o.position::integer
             FROM unnest($3::text[]) WITH ORDINALITY AS o(document,position)
             WHERE n.user_id=$1 AND n.parent_document_id=$2::text::uuid AND n.document_id=o.document::uuid",
        ).bind(user).bind(parent).bind(&ordered).execute(&mut **tx).await?;
        if updated.rows_affected() != ordered.len() as u64 {
            return Err(Error::Protocol(
                "A personal Document sibling changed during placement".into(),
            ));
        }
        document_ids.push(parent.to_owned());
        true
    } else {
        previous_parent.is_some()
            || (!previous_tags.is_empty() || was_root == Some(true))
                != (at_root || folder.is_some())
    };
    if let Some(parent) = previous_parent {
        document_ids.push(parent);
    }
    if let Some(tag) = folder {
        previous_tags.push(tag.to_owned());
    }

    let changed = sharing_inheritance::reconcile_in_transaction(tx, database)
        .await
        .map_err(Error::Protocol)?;
    if changed != 0 {
        // A former reader sees only the anonymous invalidation, never which
        // document, folder or personal classification caused it.
        query("SELECT pg_notify('galaris_document_update','')")
            .execute(&mut **tx)
            .await?;
    }
    live_events::queue_classification(tx, user, &document_ids, &previous_tags, false, list_changed)
        .await?;
    Ok(Ok(()))
}

async fn visible(db: &mut PgConnection, id: &str, caller: &Caller<'_>) -> Result<bool, Error> {
    Ok(
        standalone_read_acl::resource(db, id, caller.user, caller.agents)
            .await?
            .is_some_and(|resource| {
                resource.format != "dataset" && resource.rights.iter().any(|right| right.read)
            }),
    )
}

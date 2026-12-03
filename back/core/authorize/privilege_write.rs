//! Administrative privilege definitions and presentation groups.

use galaris_database::{Error, Postgres, Transaction, query, query_scalar};
use serde_json::Value;

#[derive(Clone, Copy)]
pub enum Direction {
    Add,
    Remove,
}

pub enum Mutation {
    CreatePrivilege {
        code: String,
        name: Option<String>,
        list: Option<i32>,
    },
    DeletePrivilege(i32),
    CreateList(String),
    RenameList(i32, Option<String>),
    DeleteList(i32),
    Move {
        list: i32,
        ids: Vec<i64>,
        direction: Direction,
    },
}

pub enum Outcome {
    Saved(Value),
    MissingPrivilege,
    MissingList,
    DuplicatePrivilege,
    DuplicateList,
    Protected,
}

async fn list_projection(tx: &mut Transaction<'_, Postgres>, list: i32) -> Result<Value, Error> {
    query_scalar("SELECT jsonb_build_object('id',l.id,'display_name',l.display_name,
        'translation_key',l.translation_key,'privileges',coalesce((
            SELECT jsonb_agg(jsonb_build_object('id',p.id,'code',p.code,'display_name',p.display_name,
                'privilege_list_id',p.privilege_list_id) ORDER BY p.id)
            FROM public.privileges p WHERE p.privilege_list_id=l.id
        ),'[]'::jsonb)) FROM public.privilege_lists l WHERE l.id=$1")
        .bind(list).fetch_one(&mut **tx).await
}

async fn lock_list(tx: &mut Transaction<'_, Postgres>, list: i32) -> Result<Option<String>, Error> {
    query_scalar("SELECT display_name FROM public.privilege_lists WHERE id=$1 FOR UPDATE")
        .bind(list)
        .fetch_optional(&mut **tx)
        .await
}

/// Called only with the actor's current grant and the administrator change
/// lock. Presentation groups never create, remove, or widen a Role grant.
pub async fn apply(
    tx: &mut Transaction<'_, Postgres>,
    command: Mutation,
) -> Result<Outcome, Error> {
    match command {
        Mutation::CreatePrivilege { code, name, list } => {
            if let Some(list) = list
                && lock_list(tx, list).await?.is_none()
            {
                return Ok(Outcome::MissingList);
            }
            let created = query_scalar("INSERT INTO public.privileges (code,display_name,privilege_list_id)
                VALUES ($1,$2,$3) ON CONFLICT (code) DO NOTHING RETURNING
                jsonb_build_object('id',id,'code',code,'display_name',display_name,'privilege_list_id',privilege_list_id)")
                .bind(code).bind(name).bind(list).fetch_optional(&mut **tx).await?;
            Ok(created.map_or(Outcome::DuplicatePrivilege, Outcome::Saved))
        }
        Mutation::DeletePrivilege(id) => {
            if query_scalar::<_, i32>("SELECT id FROM public.privileges WHERE id=$1 FOR UPDATE")
                .bind(id)
                .fetch_optional(&mut **tx)
                .await?
                .is_none()
            {
                return Ok(Outcome::MissingPrivilege);
            }
            if query_scalar::<_, bool>("SELECT EXISTS(SELECT 1 FROM public.roles r
                JOIN public.role_privileges g ON g.role_id=r.id WHERE r.code='admin' AND g.privilege_id=$1)")
                .bind(id).fetch_one(&mut **tx).await? {
                return Ok(Outcome::Protected);
            }
            query("DELETE FROM public.privileges WHERE id=$1")
                .bind(id)
                .execute(&mut **tx)
                .await?;
            Ok(Outcome::Saved(Value::Null))
        }
        Mutation::CreateList(label) => {
            let id = query_scalar(
                "INSERT INTO public.privilege_lists (display_name) VALUES ($1)
                ON CONFLICT (display_name) DO NOTHING RETURNING id",
            )
            .bind(label)
            .fetch_optional(&mut **tx)
            .await?;
            match id {
                Some(id) => Ok(Outcome::Saved(list_projection(tx, id).await?)),
                None => Ok(Outcome::DuplicateList),
            }
        }
        Mutation::RenameList(id, label) => {
            let Some(previous) = lock_list(tx, id).await? else {
                return Ok(Outcome::MissingList);
            };
            if let Some(label) = label.filter(|label| label != &previous) {
                if query_scalar::<_, bool>(
                    "SELECT EXISTS(SELECT 1 FROM public.privilege_lists WHERE display_name=$1)",
                )
                .bind(&label)
                .fetch_one(&mut **tx)
                .await?
                {
                    return Ok(Outcome::DuplicateList);
                }
                query("UPDATE public.privilege_lists SET display_name=$2,translation_key=NULL WHERE id=$1")
                    .bind(id).bind(label).execute(&mut **tx).await?;
            }
            Ok(Outcome::Saved(list_projection(tx, id).await?))
        }
        Mutation::DeleteList(id) => {
            if lock_list(tx, id).await?.is_none() {
                return Ok(Outcome::MissingList);
            }
            // The FK sets only presentation links to NULL. The actual
            // privilege definitions and Role grants are never deleted here.
            query("DELETE FROM public.privilege_lists WHERE id=$1")
                .bind(id)
                .execute(&mut **tx)
                .await?;
            Ok(Outcome::Saved(Value::Null))
        }
        Mutation::Move {
            list,
            ids,
            direction,
        } => {
            if lock_list(tx, list).await?.is_none() {
                return Ok(Outcome::MissingList);
            }
            match direction {
                Direction::Add => query(
                    "UPDATE public.privileges SET privilege_list_id=$1
                    WHERE id=ANY($2::bigint[]) AND privilege_list_id IS DISTINCT FROM $1",
                ),
                Direction::Remove => query(
                    "UPDATE public.privileges SET privilege_list_id=NULL
                    WHERE id=ANY($2::bigint[]) AND privilege_list_id=$1",
                ),
            }
            .bind(list)
            .bind(ids)
            .execute(&mut **tx)
            .await?;
            Ok(Outcome::Saved(list_projection(tx, list).await?))
        }
    }
}

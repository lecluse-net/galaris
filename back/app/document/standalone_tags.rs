//! The private folder catalogue and its narrow, owner-scoped writes.

use std::sync::LazyLock;

use galaris_database::{Error, PgConnection, Postgres, Row, Settings, Transaction, query};
use galaris_storage::legacy_read::native_resource_id;
use regex::Regex;
use serde::{Deserialize, Deserializer, Serialize};

use crate::{live_events, sharing_inheritance, standalone_nesting::next_folder_position};

#[derive(Serialize)]
pub struct Catalogue {
    user_id: i32,
    tags: Vec<Tag>,
}

#[derive(Serialize)]
pub struct Tag {
    pub id: String,
    name: String,
    parent_id: Option<String>,
    icon: Option<String>,
    memory_item_id: Option<String>,
    position: i32,
}

enum Icon {
    Inherit,
    Explicit(Option<String>),
}

impl Default for Icon {
    fn default() -> Self {
        Self::Inherit
    }
}

fn explicit_icon<'de, D: Deserializer<'de>>(value: D) -> Result<Icon, D::Error> {
    Option::deserialize(value).map(Icon::Explicit)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Create {
    name: String,
    parent_id: Option<String>,
    #[serde(default, deserialize_with = "explicit_icon")]
    icon: Icon,
}

pub struct Rename(Create);

pub enum Rejection {
    MissingTag,
    Invalid(&'static str),
    UnsupportedIcon,
    UnsupportedRenameChange,
}

impl Create {
    fn decode(bytes: &[u8]) -> Result<Self, Rejection> {
        let mut input: Self = serde_json::from_slice(bytes)
            .map_err(|_| Rejection::Invalid("Invalid Document folder"))?;
        let name = input.name.trim_matches(python_whitespace);
        if name.is_empty() || name.contains('\0') || name.chars().count() > 100 {
            return Err(Rejection::Invalid(
                "Folder names must contain 1 to 100 characters",
            ));
        }
        input.name = name.into();
        input.parent_id = input
            .parent_id
            .map(|id| {
                native_resource_id(id.trim_matches(python_whitespace))
                    .map_err(|_| Rejection::Invalid("Input should be a valid UUID"))
            })
            .transpose()?;
        if let Icon::Explicit(Some(icon)) = &mut input.icon {
            *icon = stored_icon(std::mem::take(icon))
                .map_err(|_| Rejection::Invalid("Expected a local icon or an image"))?;
        }
        Ok(input)
    }

    pub fn from_json(bytes: &[u8]) -> Result<Self, Rejection> {
        let input = Self::decode(bytes)?;
        // The folder creation buttons submit no icon. Restrict explicit
        // writes to the validated Galaris palette, not unqualified uploads.
        if let Icon::Explicit(Some(icon)) = &input.icon
            && folder_color(icon).is_none()
        {
            return Err(Rejection::UnsupportedIcon);
        }
        Ok(input)
    }
}

impl Rename {
    pub fn from_json(bytes: &[u8]) -> Result<Self, Rejection> {
        Create::decode(bytes).map(Self)
    }
}

/// The caller holds the shared tree/ACL fence and the live account/role
/// authorization. The folder and its empty ACL begin in the same commit.
pub async fn create(
    tx: &mut Transaction<'_, Postgres>,
    database: &Settings,
    user: i32,
    input: Create,
) -> Result<Result<Tag, Rejection>, Error> {
    let parent_icon = match validate_parent(tx, user, input.parent_id.as_deref(), None).await? {
        Ok(icon) => icon,
        Err(rejection) => return Ok(Err(rejection)),
    };
    let icon = match input.icon {
        Icon::Explicit(icon) => icon,
        Icon::Inherit => parent_icon
            .as_deref()
            .and_then(folder_color)
            .map(|color| format!("folder:{color}")),
    };
    let position = next_folder_position(tx, user, input.parent_id.as_deref()).await?;
    let id: String = query(
        "WITH policy AS (
            INSERT INTO public.share_configs(id,resource_kind,created_by)
            VALUES(gen_random_uuid(),'document',$1) RETURNING id
         )
         INSERT INTO public.document_tags(id,user_id,parent_id,name,icon,position,share_id,share_kind,created_by)
         SELECT gen_random_uuid(),$1,$2::text::uuid,$3,$4,$5,id,'document',$1 FROM policy
         RETURNING id::text",
    ).bind(user).bind(&input.parent_id).bind(&input.name).bind(&icon).bind(position)
        .fetch_one(&mut **tx).await?.try_get(0)?;
    changed(tx, database, user).await?;
    Ok(Ok(Tag {
        id,
        name: input.name,
        parent_id: input.parent_id,
        icon,
        memory_item_id: None,
        position,
    }))
}

/// A rename preserves the exact stored hierarchy and icon, including images
/// admitted by an earlier release. The echoed public icon is not a new upload.
pub async fn rename(
    tx: &mut Transaction<'_, Postgres>,
    database: &Settings,
    user: i32,
    id: &str,
    input: Rename,
) -> Result<Result<Tag, Rejection>, Error> {
    let Rename(input) = input;
    let Some(row) = query(
        "SELECT id::text,name,parent_id::text,icon,memory_item_id::text,position
         FROM public.document_tags WHERE id=$2::text::uuid AND user_id=$1 AND deleted_at IS NULL
         FOR UPDATE",
    )
    .bind(user)
    .bind(id)
    .fetch_optional(&mut **tx)
    .await?
    else {
        return Ok(Err(Rejection::MissingTag));
    };
    let mut tag = public_tag(&row)?;
    if let Err(rejection) = validate_parent(tx, user, input.parent_id.as_deref(), Some(id)).await? {
        return Ok(Err(rejection));
    }
    if input.parent_id != tag.parent_id
        || matches!(&input.icon, Icon::Explicit(icon) if icon != &tag.icon)
    {
        return Ok(Err(Rejection::UnsupportedRenameChange));
    }
    query("UPDATE public.document_tags SET name=$3,updated_at=now(),updated_by=$1
           WHERE id=$2::text::uuid AND user_id=$1 AND deleted_at IS NULL AND name IS DISTINCT FROM $3")
        .bind(user).bind(id).bind(&input.name).execute(&mut **tx).await?;
    tag.name = input.name;
    changed(tx, database, user).await?;
    Ok(Ok(tag))
}

async fn validate_parent(
    db: &mut PgConnection,
    user: i32,
    parent: Option<&str>,
    child: Option<&str>,
) -> Result<Result<Option<String>, Rejection>, Error> {
    let Some(parent) = parent else {
        return Ok(Ok(None));
    };
    let row = query(
        "WITH RECURSIVE tree(id,parent_id,icon) AS (
            SELECT id,parent_id,icon FROM public.document_tags
            WHERE id=$2::text::uuid AND user_id=$1 AND deleted_at IS NULL
            UNION ALL
            SELECT t.id,t.parent_id,t.icon FROM tree n JOIN public.document_tags t ON t.id=n.parent_id
            WHERE t.user_id=$1 AND t.deleted_at IS NULL
         ) CYCLE id SET is_cycle USING path
         SELECT exists(SELECT FROM tree WHERE is_cycle) AS cyclic,
                exists(SELECT FROM tree WHERE id=$3::text::uuid) AS contains_child,
                exists(SELECT FROM tree WHERE parent_id IS NULL) AS rooted,
                (SELECT icon FROM tree WHERE id=$2::text::uuid AND NOT is_cycle) AS icon",
    ).bind(user).bind(parent).bind(child).fetch_one(db).await?;
    if row.try_get::<bool, _>("contains_child")? {
        return Ok(Err(Rejection::Invalid(
            "A tag cannot be placed inside itself",
        )));
    }
    if row.try_get::<bool, _>("cyclic")? {
        return Ok(Err(Rejection::Invalid("Folder hierarchy is cyclic")));
    }
    if !row.try_get::<bool, _>("rooted")? {
        return Ok(Err(Rejection::MissingTag));
    }
    Ok(Ok(row.try_get("icon")?))
}

async fn changed(
    tx: &mut Transaction<'_, Postgres>,
    database: &Settings,
    user: i32,
) -> Result<(), Error> {
    let changed = sharing_inheritance::reconcile_in_transaction(tx, database)
        .await
        .map_err(Error::Protocol)?;
    if changed != 0 {
        query("SELECT pg_notify('galaris_document_update','')")
            .execute(&mut **tx)
            .await?;
    }
    live_events::queue_classification(tx, user, &[], &[], true, false).await
}

/// Copy the owner's active classification nodes, not the contents of their
/// folders, the underlying sharing records or another human's classifications.
pub async fn catalogue(db: &mut PgConnection, user_id: i32) -> Result<Catalogue, Error> {
    let rows = query(
        "SELECT t.id::text, t.name, t.parent_id::text, t.icon, t.memory_item_id::text, t.position
         FROM public.document_tags t
         WHERE t.user_id=$1 AND t.deleted_at IS NULL
         ORDER BY t.position, lower(t.name), t.id",
    )
    .bind(user_id)
    .fetch_all(db)
    .await?;
    let tags = rows.iter().map(public_tag).collect::<Result<_, Error>>()?;
    Ok(Catalogue { user_id, tags })
}

fn public_tag(row: &galaris_database::PgRow) -> Result<Tag, Error> {
    let name: &str = row.try_get("name")?;
    let icon: Option<String> = row.try_get("icon")?;
    Ok(Tag {
        id: row.try_get("id")?,
        name: name.trim_matches(python_whitespace).into(),
        parent_id: row.try_get("parent_id")?,
        icon: icon.map(stored_icon).transpose()?,
        memory_item_id: row.try_get("memory_item_id")?,
        position: row.try_get("position")?,
    })
}

fn python_whitespace(ch: char) -> bool {
    ch.is_whitespace() || ('\u{1c}'..='\u{1f}').contains(&ch)
}

fn folder_color(icon: &str) -> Option<&str> {
    let (kind, color) = icon.split_once(':')?;
    (matches!(kind, "folder" | "folder-open")
        && matches!(
            color,
            "yellow"
                | "orange"
                | "salmon"
                | "red"
                | "fuchsia"
                | "violet"
                | "iris"
                | "blue"
                | "cyan"
                | "green"
                | "gray"
        ))
    .then_some(color)
}

fn stored_icon(value: String) -> Result<String, Error> {
    static LEGACY: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"\A/tag-icons/(?:openmoji|fluent)/([0-9A-F]+(?:-[0-9A-F]+)*)\.svg\z")
            .expect("static legacy Document icon pattern")
    });
    static STORED: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(concat!(
            r"\A(?:emoji:[0-9A-F]+(?:-[0-9A-F]+)*|font:(?:mdi|fab|far|fas):[a-z0-9-]+",
            r"|data:image/(?:svg\+xml|png|jpeg|gif|webp|avif|bmp|vnd\.microsoft\.icon);base64,[A-Za-z0-9+/]+={0,2})\z"
        ))
        .expect("static persisted Document icon pattern")
    });
    let value = value.trim_matches(python_whitespace);
    let normalized = LEGACY.captures(value).map(|parts| {
        let emoji = parts[1]
            .split('-')
            .filter(|part| *part != "FE0F")
            .collect::<Vec<_>>()
            .join("-");
        format!("emoji:{emoji}")
    });
    let icon = normalized.as_deref().unwrap_or(value);
    // The existing writer admits glyphs and canonical raster/inert SVG data.
    // Retain these stored forms without accepting arbitrary image URLs here.
    if folder_color(icon).is_none() && !STORED.is_match(icon) {
        return Err(Error::Protocol(
            "Invalid persisted Document folder icon".into(),
        ));
    }
    Ok(icon.into())
}

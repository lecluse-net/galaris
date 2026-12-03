//! Private Documents opened by the ordinary human creation form.

use std::sync::LazyLock;

use galaris_database::{Error, PgConnection, Postgres, Transaction, query_scalar};
use galaris_editorial::{Profile, normalize_html};
use galaris_storage::managed_write::Published;
use regex::Regex;
use serde::Deserialize;
use serde_json::Value;

use crate::{dbadmin::text_summary_pending, formats::Registry, standalone_read};

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum OwnerKind {
    User,
    Agent,
}

#[derive(Clone, Copy)]
pub enum Owner {
    User(i32),
    Agent(i32),
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Request {
    owner_kind: OwnerKind,
    owner_id: i32,
    actor_agent_id: Option<i32>,
    title: String,
    #[serde(default = "text_format")]
    document_format: String,
    #[serde(default)]
    folder: String,
    import_from: Option<Value>,
}

fn text_format() -> String {
    "text".into()
}

pub enum Rejection {
    Invalid(&'static str),
    Unsupported,
}

pub struct Creation {
    owner: Owner,
    actor: Option<i32>,
    title: String,
    folder: String,
    format: String,
}

impl Creation {
    pub fn owner(&self) -> Owner {
        self.owner
    }
    pub fn actor(&self) -> Option<i32> {
        self.actor
    }

    pub fn format(&self) -> &str {
        &self.format
    }

    pub fn title(&self) -> &str {
        &self.title
    }

    fn ownership(&self, creator: i32) -> (Option<i32>, Option<i32>, bool) {
        match self.owner {
            Owner::Agent(agent) => (Some(agent), None, true),
            Owner::User(user) => (None, Some(user), user == creator),
        }
    }
}

impl Request {
    pub fn creation(self) -> Result<Creation, Rejection> {
        let invalid = Rejection::Invalid;
        if self.owner_id <= 0 || self.actor_agent_id.is_some_and(|id| id <= 0) {
            return Err(invalid(
                "An active Document owner and editor identifier is required",
            ));
        }
        let owner = match self.owner_kind {
            OwnerKind::User => Owner::User(self.owner_id),
            OwnerKind::Agent => {
                if self.actor_agent_id != Some(self.owner_id) {
                    return Err(invalid("The owner Agent must also be the initial editor."));
                }
                Owner::Agent(self.owner_id)
            }
        };
        if matches!(
            self.document_format.as_str(),
            "process" | "dataset" | "form"
        ) {
            return Err(invalid("Unsupported document format"));
        }
        if self.import_from.is_some() {
            return Err(Rejection::Unsupported);
        }
        let title = trim(&self.title);
        if title.is_empty() || self.title.chars().count() > 500 {
            return Err(invalid(
                "A document title is required and may not exceed 500 characters.",
            ));
        }
        if self.folder.chars().count() > 500 {
            return Err(invalid("A document folder cannot exceed 500 characters."));
        }
        let mut parts = Vec::new();
        for part in self
            .folder
            .split(['/', '\\'])
            .map(trim)
            .filter(|part| !part.is_empty())
        {
            if matches!(part, "." | "..") {
                return Err(invalid("A document folder cannot contain '.' or '..'."));
            }
            parts.push(part);
        }
        let folder = parts.join("/");
        if [title, folder.as_str()].into_iter().any(unsafe_metadata) {
            return Err(invalid(
                "Memory content contains credential-like material; redact it before storing.",
            ));
        }
        Ok(Creation {
            owner,
            actor: self.actor_agent_id,
            title: title.into(),
            folder,
            format: self.document_format,
        })
    }
}

fn space(ch: char) -> bool {
    ch.is_whitespace() || ('\u{1c}'..='\u{1f}').contains(&ch)
}
fn word(ch: char) -> bool {
    ch == '_' || ch.is_alphanumeric()
}
fn trim(value: &str) -> &str {
    value.trim_matches(space)
}

// The ordinary create body has only two free-form stored text fields. Match
// the same rejection/placeholder rules as the existing editorial writers.
pub(super) fn unsafe_metadata(value: &str) -> bool {
    if value.contains('\0') {
        return true;
    }
    static PRIVATE_KEY: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
        r"(?i)-----beg[i\u{130}\u{131}]n (?:rsa |ec |openssh )?pr[i\u{130}\u{131}]vate key-----",
    ).expect("constant key pattern")
    });
    static ASSIGNMENT: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
        r#"(?i)(ap[i\u{130}\u{131}][_ -]?key|password|passwd|token|secret)([\s\u{1c}-\u{1f}]*[:=][\s\u{1c}-\u{1f}]*)(<redacted>|[^\s\u{1c}-\u{1f},;<>"']+)"#,
    ).expect("constant assignment pattern")
    });
    static BEARER: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?i)bearer[\s\u{1c}-\u{1f}]+[a-z0-9._~+/=\u{130}\u{131}-]{12,}")
            .expect("constant bearer pattern")
    });
    if PRIVATE_KEY.is_match(value) {
        return true;
    }
    let mut offset = 0;
    while let Some(captures) = ASSIGNMENT.captures_at(value, offset) {
        let matched = captures.get(0).expect("entire match");
        let earlier = &value[..matched.start()];
        if earlier.chars().next_back().is_some_and(word) {
            offset = matched.start()
                + matched
                    .as_str()
                    .chars()
                    .next()
                    .expect("nonempty match")
                    .len_utf8();
            continue;
        }
        offset = matched.end();
        let prose_secret = captures[1].replace('ſ', "s").eq_ignore_ascii_case("secret")
            && captures[2].contains(':')
            && earlier
                .chars()
                .rev()
                .find(|&ch| matches!(ch, '\r' | '\n') || !space(ch))
                .is_some_and(word);
        if !prose_secret
            && !matches!(
                captures[3].to_ascii_lowercase().as_str(),
                "[redacted]" | "<redacted>" | "***" | "xxxxx" | "example",
            )
        {
            return true;
        }
    }
    let mut offset = 0;
    while let Some(matched) = BEARER.find_at(value, offset) {
        if !value[..matched.start()]
            .chars()
            .next_back()
            .is_some_and(word)
        {
            return true;
        }
        offset = matched.start()
            + matched
                .as_str()
                .chars()
                .next()
                .expect("nonempty match")
                .len_utf8();
    }
    false
}

pub struct Receipt {
    pub id: String,
    pub metadata: Value,
}

/// The caller has already fenced the active credential, role and selected
/// owner. Create the private policy, immutable first revision, and effective
/// owner projection in the same transaction. No arbitrary content is admitted.
pub async fn create(
    db: &mut PgConnection,
    creator: i32,
    request: Creation,
) -> Result<Receipt, Error> {
    if request.format != "text" {
        return Err(Error::Protocol(
            "Text starter requires the Text format".into(),
        ));
    }
    let (agent, user, visible) = request.ownership(creator);
    let content = normalize_html("", Profile::Document, true)
        .map_err(|_| Error::Protocol("Empty Text starter could not be normalized".into()))?;
    let id: String = query_scalar(
        "WITH policy AS (
            INSERT INTO public.share_configs(id,resource_kind,created_by)
            VALUES (gen_random_uuid(),'document',$4) RETURNING id
        ), document AS (
            INSERT INTO public.documents(id,title,provider_code,resource_id,content,content_hash,size_bytes,
                content_profile_version,owner_agent_id,owner_user_id,metadata,share_id,share_kind,created_by)
            SELECT gen_random_uuid(),$1,'native',gen_random_uuid()::text,$6,
                   encode(sha256(convert_to($6,'UTF8')),'hex'),octet_length($6),1,$2,$3,
                   CASE WHEN $5::text='' THEN '{}'::jsonb ELSE jsonb_build_object('document_path',$5) END,
                   policy.id,'document',$4 FROM policy
            RETURNING id,share_id,title,provider_code,resource_id,revision,content,content_hash,content_type,
                media_type,content_profile_version,format_version,metadata,owner_agent_id,owner_user_id,storage_kind
        ), first_revision AS (
            INSERT INTO public.document_revisions (id,document_id,revision,provider_code,resource_id,content,
                content_hash,document_content_version,content_type,media_type,content_profile_version,
                format_version,title,metadata,author_agent_id,author_user_id,storage_kind)
            SELECT gen_random_uuid(),id,revision,provider_code,resource_id,content,content_hash,true,
                content_type,media_type,content_profile_version,format_version,title,metadata,owner_agent_id,
                CASE WHEN owner_user_id IS NOT NULL THEN $4 END,storage_kind FROM document
        ), access AS (
            INSERT INTO public.share_effective_access (share_id,agent_id,user_id,can_write)
            SELECT share_id,owner_agent_id,owner_user_id,true FROM document
        )
        SELECT id::text FROM document",
    )
    .bind(request.title)
    .bind(agent)
    .bind(user)
    .bind(creator)
    .bind(request.folder)
    .bind(content)
    .fetch_one(&mut *db)
    .await?;
    let metadata = standalone_read::mutation_receipt(db, &id, visible).await?;
    Ok(Receipt { id, metadata })
}

pub struct BinaryStarter {
    pub bytes: Vec<u8>,
    pub media_type: String,
    pub digest: String,
    version: i32,
    search_text: String,
}

impl BinaryStarter {
    /// Only a uniquely registered and qualified contribution can supply a
    /// starter. Run the signed codec outside the async executor.
    pub fn from_registry(mut registry: Registry, code: &str) -> Option<Self> {
        let binary = registry.take_binary(code)?;
        let search_text = binary.codec.extract(&binary.starter).ok()?;
        Some(Self {
            bytes: binary.starter,
            media_type: binary.media_type,
            digest: binary.archive_digest,
            version: i32::try_from(binary.version).ok()?,
            search_text,
        })
    }
}

/// Bind exactly the already authorized, registered immutable file and its
/// first content revision. Storage owns the transaction and the file receipt.
pub async fn create_binary(
    tx: &mut Transaction<'_, Postgres>,
    creator: i32,
    request: Creation,
    starter: BinaryStarter,
    file: &Published,
) -> Result<Receipt, Error> {
    let (agent, user, visible) = request.ownership(creator);
    let summary_pending =
        text_summary_pending(tx, &starter.search_text, false, false, None).await?;
    let search_text = starter
        .search_text
        .chars()
        .take(2_000_000)
        .collect::<String>();
    let id: String = query_scalar(
        "WITH policy AS (
            INSERT INTO public.share_configs(id,resource_kind,created_by)
            VALUES (gen_random_uuid(),'document',$4) RETURNING id
        ), document AS (
            INSERT INTO public.documents(id,title,provider_code,resource_id,content_hash,size_bytes,
                owner_agent_id,owner_user_id,metadata,share_id,share_kind,created_by,
                file_id,storage_kind,document_format,content_type,media_type,format_version,search_text,summary_pending)
            SELECT gen_random_uuid(),$1,'native',f.id::text,f.sha256,f.size_bytes,$2,$3,
                CASE WHEN $5::text='' THEN '{}'::jsonb ELSE jsonb_build_object('document_path',$5) END,
                policy.id,'document',$4,f.id,'file',$7,'binary',f.media_type,$8,$9,$10
            FROM policy CROSS JOIN public.files f WHERE f.id=$6::text::uuid AND f.media_type=$11
            RETURNING id,share_id,title,provider_code,resource_id,revision,file_id,content_hash,content_type,
                media_type,format_version,metadata,owner_agent_id,owner_user_id,storage_kind
        ), first_revision AS (
            INSERT INTO public.document_revisions (id,document_id,revision,provider_code,resource_id,file_id,
                content_hash,document_content_version,content_type,media_type,
                format_version,title,metadata,author_agent_id,author_user_id,storage_kind)
            SELECT gen_random_uuid(),id,revision,provider_code,resource_id,file_id,content_hash,true,
                content_type,media_type,format_version,title,metadata,owner_agent_id,
                CASE WHEN owner_user_id IS NOT NULL THEN $4 END,storage_kind FROM document
        ), access AS (
            INSERT INTO public.share_effective_access (share_id,agent_id,user_id,can_write)
            SELECT share_id,owner_agent_id,owner_user_id,true FROM document
        )
        SELECT id::text FROM document",
    )
    .bind(request.title)
    .bind(agent)
    .bind(user)
    .bind(creator)
    .bind(request.folder)
    .bind(&file.id)
    .bind(request.format)
    .bind(starter.version)
    .bind(search_text)
    .bind(summary_pending)
    .bind(starter.media_type)
    .fetch_one(&mut **tx)
    .await?;
    let metadata = standalone_read::mutation_receipt(tx, &id, visible).await?;
    Ok(Receipt { id, metadata })
}

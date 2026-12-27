//! File Sharing can mutate an auxiliary file only within one Skill identity.
use super::*;

pub(in crate::app::skill::change) struct Auxiliary {
    owner: Option<i32>,
    code: String,
    root: String,
    source: String,
    destination: Option<String>,
    overwrite: bool,
}
fn path(name: &str) -> Result<String, InferenceError> {
    let name = storage::relative_name(name).map_err(|_| INVALID)?;
    if name.eq_ignore_ascii_case("SKILL.md") {
        return Err(INVALID);
    }
    Ok(name)
}
impl Auxiliary {
    pub(in crate::app::skill::change) fn parse(
        op: Change,
        args: &Value,
    ) -> Result<Self, InferenceError> {
        let moving = op == Change::MoveFile;
        let uri = args[if moving { "source" } else { "uri" }]
            .as_str()
            .ok_or(INVALID)?;
        let body = uri.strip_prefix("galaris://skill/").ok_or(DENIED)?;
        let (owner, body) = if let Some(personal) = body.strip_prefix("personnal/") {
            let (who, body) = personal.split_once('/').ok_or(INVALID)?;
            let id = who
                .parse::<i32>()
                .ok()
                .filter(|v| *v > 0 && who.bytes().all(|b| b.is_ascii_digit()))
                .ok_or(INVALID)?;
            (Some(id), body)
        } else {
            (None, body)
        };
        let (code, file) = body.split_once('/').ok_or(INVALID)?;
        if !storage::valid_code(code) || storage::system(code) {
            return Err(DENIED);
        }
        let source = path(file)?;
        let root = uri.strip_suffix(file).ok_or(INVALID)?.to_owned();
        let destination = if moving {
            let suffix = args["destination"]
                .as_str()
                .ok_or(INVALID)?
                .strip_prefix(&root)
                .ok_or(DENIED)?;
            let target = path(suffix)?;
            if target == source
                || target.starts_with(&format!("{source}/"))
                || source.starts_with(&format!("{target}/"))
            {
                return Err(INVALID);
            }
            Some(target)
        } else {
            None
        };
        let overwrite = args
            .get("overwrite")
            .map(|v| v.as_bool().ok_or(INVALID))
            .transpose()?
            .unwrap_or(false);
        Ok(Self {
            owner,
            code: code.into(),
            root,
            source,
            destination,
            overwrite,
        })
    }
    pub(in crate::app::skill::change) async fn lock(
        &self,
        tx: &mut Tx<'_>,
    ) -> Result<i32, InferenceError> {
        sqlx::query_scalar(
            "SELECT id FROM public.skills WHERE code=$1 AND owner_agent_id IS NOT DISTINCT FROM $2
            AND deleted_at IS NULL AND NOT system FOR UPDATE",
        )
        .bind(&self.code)
        .bind(self.owner)
        .fetch_optional(&mut **tx)
        .await
        .map_err(db)?
        .ok_or(DENIED)
    }
    pub(super) fn eligible(&self, files: &Files) -> bool {
        files.contains_key(&self.source)
            && self.destination.as_ref().is_none_or(|to| {
                (self.overwrite || !files.contains_key(to))
                    && !files.keys().any(|name| {
                        name.starts_with(&format!("{to}/")) || to.starts_with(&format!("{name}/"))
                    })
            })
    }
    pub(super) async fn stage(
        self,
        tx: &mut Tx<'_>,
        key: i32,
        state: &Value,
    ) -> Result<(Value, Pending), InferenceError> {
        if state["eligible"] != true || self.lock(tx).await? != key {
            return Err(DENIED);
        }
        let revision:i32=sqlx::query_scalar("UPDATE public.skills SET revision=revision+1,updated_at=clock_timestamp(),updated_by=$3
            WHERE id=$1 AND revision=$2 AND deleted_at IS NULL AND NOT system RETURNING revision")
            .bind(key).bind(id(&state["entry"]["revision"])?).bind(id(&state["manager"])?)
            .fetch_optional(&mut **tx).await.map_err(db)?.ok_or(DENIED)?;
        let expected = state["digest"].as_str().ok_or(DENIED)?.to_owned();
        tokio::task::spawn_blocking(move||{
            let library=Library::default();
            let mut files=library.package(&self.code,self.owner).and_then(|p|p.snapshot()).map_err(|_|DENIED)?;
            if fingerprint(&files)!=expected || !self.eligible(&files){return Err(DENIED)}
            let data=files.remove(&self.source).ok_or(DENIED)?;
            let uri=format!("{}{}",self.root,self.source);
            let result=if let Some(to)=self.destination{
                let target=format!("{}{to}",self.root);
                files.insert(to,data);
                json!({"uri":target,"source_uri":uri,"operation":"move","state":"moved","revision":revision})
            }else{
                json!({"uri":uri,"operation":"delete","state":"deleted","size":data.len(),"revision":revision})
            };
            let change=library.publish(&self.code,self.owner,files,true).map_err(|_|DENIED)?;
            Ok((result,Pending{removal:Some(change),release:None}))
        }).await.map_err(|_|InferenceError::Storage)?
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn auxiliary_files_allow_unicode_and_dotfiles_within_one_authorized_package() {
        let value = json!({"uri":"galaris://skill/personnal/0007/demo/./.notes//同事 2.md"});
        let file = Auxiliary::parse(Change::DeleteFile, &value).unwrap();
        assert_eq!(file.owner, Some(7));
        assert_eq!(file.source, ".notes/同事 2.md");
        for bad in [
            "SKILL.md",
            "././SKILL.md",
            "sKiLL.Md",
            "../SKILL.md",
            "dir/../SKILL.md",
            "/another",
        ] {
            assert!(path(bad).is_err());
        }
    }
}

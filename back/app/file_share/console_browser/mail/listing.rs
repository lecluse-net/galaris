//! Folder names can contain slashes. Encode each actual IMAP component,
//! respecting the delimiter reported for that folder (including NIL).
use super::*;

pub(super) struct Node {
    name: String,
    mailbox: Option<String>,
    selectable: bool,
}

impl Node {
    pub(super) fn selectable(&self) -> Option<&str> {
        self.mailbox.as_deref().filter(|_| self.selectable)
    }

    fn descriptor(&self, browser: &Browser, path: &str) -> Value {
        let mut item = browser.entry(path, &self.name, true, "inode/directory", None);
        item["metadata"]["mailbox"] = json!(self.mailbox);
        item
    }
}

pub(super) fn tree(folders: Vec<Folder>) -> Result<BTreeMap<String, Node>> {
    let mut nodes = BTreeMap::new();
    nodes.insert(
        String::new(),
        Node {
            name: "Mail".into(),
            mailbox: None,
            selectable: false,
        },
    );
    for folder in folders {
        let delimiter = folder.delimiter.as_deref().filter(|s| !s.is_empty());
        let parts = if let Some(delimiter) = delimiter {
            folder.name.split(delimiter).collect::<Vec<_>>()
        } else {
            vec![folder.name.as_str()]
        };
        if parts.len() > 64 || folder.name.chars().count() > 512 {
            return Err(invalid());
        }
        let mut path = String::new();
        for (index, part) in parts.iter().enumerate() {
            path.push_str("b_");
            URL_SAFE_NO_PAD.encode_string(part.as_bytes(), &mut path);
            path.push('/');
            if path.len() > 4096 || nodes.len() > 20_000 {
                return Err(invalid());
            }
            let node = nodes.entry(path.clone()).or_insert_with(|| Node {
                name: label(part),
                mailbox: None,
                selectable: false,
            });
            if index + 1 == parts.len() {
                node.mailbox = Some(folder.name.clone());
                node.selectable = folder.selectable;
            }
        }
    }
    Ok(nodes)
}

#[derive(Default)]
struct Cursor {
    offset: usize,
    next: Option<String>,
    messages: bool,
}
impl Cursor {
    fn parse(path: &str, cursor: Option<&str>) -> Result<Self> {
        let Some(cursor) = cursor.filter(|s| !s.is_empty()) else {
            return Ok(Self::default());
        };
        if cursor.len() > 8192 {
            return Err(invalid());
        }
        let bytes = URL_SAFE_NO_PAD.decode(cursor).map_err(|_| invalid())?;
        let (key, offset, next, messages): (String, usize, Option<String>, bool) =
            serde_json::from_slice(&bytes).map_err(|_| invalid())?;
        if key != path || (!messages && next.is_some()) {
            return Err(invalid());
        }
        Ok(Self {
            offset,
            next,
            messages,
        })
    }
    fn encode(&self, path: &str) -> Result<String> {
        let payload = serde_json::to_vec(&(path, self.offset, &self.next, self.messages))
            .map_err(|_| invalid())?;
        Ok(URL_SAFE_NO_PAD.encode(payload))
    }
}

impl Browser {
    fn root(&self) -> Value {
        self.entry("", &self.code, true, "inode/directory", None)
    }

    pub(super) async fn directory(&self) -> Result<Value> {
        if self.account.is_none() {
            return Ok(self.root());
        }
        tree(self.mailbox()?.folders().await?)?
            .get(&self.path)
            .map(|node| node.descriptor(self, &self.path))
            .ok_or_else(missing)
    }

    fn listing(
        &self,
        entries: Vec<Value>,
        ancestors: Vec<Value>,
        cursor: Option<Cursor>,
    ) -> Result<Value> {
        let next = cursor.map(|c| c.encode(&self.path)).transpose()?;
        Ok(
            json!({"uri":format!("{}{}",self.prefix,self.path),"entries":entries,
            "ancestors":ancestors,"truncated":next.is_some(),"next_cursor":next,"indexing_status":"excluded"}),
        )
    }

    fn window(
        &self,
        entries: Vec<Value>,
        ancestors: Vec<Value>,
        limit: usize,
        mut cursor: Cursor,
    ) -> Result<Value> {
        if cursor.messages {
            return Err(invalid());
        }
        let total = entries.len();
        let items: Vec<_> = entries
            .into_iter()
            .skip(cursor.offset)
            .take(limit)
            .collect();
        cursor.offset += items.len();
        self.listing(items, ancestors, (cursor.offset < total).then_some(cursor))
    }

    pub(super) async fn list(&self, limit: usize, cursor: Option<&str>) -> Result<Value> {
        if !(1..=500).contains(&limit) {
            return Err(invalid());
        }
        let path = &self.path;
        let mut cursor = Cursor::parse(path, cursor)?;
        let Some(account) = &self.account else {
            let entries = self
                .labels
                .iter()
                .map(|(id, name)| {
                    let mut item = self.entry(
                        &format!("account/{id}/"),
                        &format!("{name} ({id})"),
                        true,
                        "inode/directory",
                        None,
                    );
                    item["metadata"]["mail_connection_id"] = json!(id);
                    item
                })
                .collect();
            return self.window(entries, vec![self.root()], limit, cursor);
        };
        if let Some(ref_path) = path.strip_prefix("attachment/") {
            let reference = ref_path.trim_end_matches('/');
            if reference.is_empty() || reference.contains('/') {
                return Err(invalid());
            }
            let detail = account.parts(reference, &self.prefix).await?;
            let mut entries = Vec::new();
            for part in detail["attachments"].as_array().ok_or_else(missing)? {
                let locator = part["uri"]
                    .as_str()
                    .and_then(|u| u.strip_prefix(&self.prefix))
                    .ok_or_else(missing)?;
                entries.push(
                    self.entry(
                        locator,
                        part["filename"].as_str().ok_or_else(missing)?,
                        false,
                        part["media_type"]
                            .as_str()
                            .unwrap_or("application/octet-stream"),
                        part["size"].as_u64(),
                    ),
                );
            }
            return self.window(entries, Vec::new(), limit, cursor);
        }
        let nodes = tree(account.folders().await?)?;
        let node = nodes.get(path).ok_or_else(missing)?;
        let mut ancestors = vec![nodes[""].descriptor(self, "")];
        let mut prefix = String::new();
        for part in path.split_inclusive('/') {
            prefix.push_str(part);
            ancestors.push(
                nodes
                    .get(&prefix)
                    .ok_or_else(missing)?
                    .descriptor(self, &prefix),
            );
        }
        let mut entries = Vec::new();
        if !cursor.messages {
            let mut children: Vec<_> = nodes
                .iter()
                .filter(|(p, _)| {
                    p.strip_prefix(path.as_str())
                        .and_then(|s| s.strip_suffix('/'))
                        .is_some_and(|s| !s.contains('/'))
                })
                .collect();
            children.sort_by_cached_key(|(_, n)| n.name.to_lowercase());
            let total = children.len();
            entries.extend(
                children
                    .into_iter()
                    .skip(cursor.offset)
                    .take(limit)
                    .map(|(p, n)| n.descriptor(self, p)),
            );
            cursor.offset += entries.len();
            if cursor.offset < total {
                return self.listing(entries, ancestors, Some(cursor));
            }
        }
        if let Some(mailbox) = node.selectable() {
            cursor.messages = true;
            if entries.len() == limit {
                return self.listing(entries, ancestors, Some(cursor));
            }
            let page = account
                .page(mailbox, limit - entries.len(), cursor.next.as_deref())
                .await?;
            for message in page["messages"].as_array().ok_or_else(missing)? {
                entries.push(self.summary(path, message)?);
            }
            cursor.next = page["next_cursor"].as_str().map(str::to_owned);
            return self.listing(entries, ancestors, cursor.next.is_some().then_some(cursor));
        }
        self.listing(entries, ancestors, None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn folder_tree_preserves_encoded_paths_and_cursor_scope() {
        let folder = |name: &str, delimiter: Option<&str>| Folder {
            name: name.into(),
            delimiter: delimiter.map(str::to_owned),
            selectable: true,
            role: None,
        };
        let Ok(nodes) = tree(vec![
            folder("Projects.Example", Some(".")),
            folder("Projects", Some(".")),
            folder("Envoy&AOk-s", Some("/")),
            folder("Literal/Name", None),
        ]) else {
            panic!("invalid tree")
        };
        let path = |part: &str| format!("b_{}/", URL_SAFE_NO_PAD.encode(part.as_bytes()));
        let projects = path("Projects");
        let nested = format!("{projects}{}", path("Example"));
        assert_eq!(nodes[&projects].selectable(), Some("Projects"));
        assert_eq!(nodes[&nested].selectable(), Some("Projects.Example"));
        assert_eq!(nodes[&path("Envoy&AOk-s")].name, "Envoyés");
        assert_eq!(
            nodes[&path("Literal/Name")].selectable(),
            Some("Literal/Name")
        );
        let Ok(cursor) = (Cursor {
            offset: 3,
            next: None,
            messages: true,
        })
        .encode(&projects) else {
            panic!("cursor")
        };
        assert!(Cursor::parse(&nested, Some(&cursor)).is_err());
        assert!(Cursor::parse(&projects, Some(&cursor)).is_ok_and(|c| c.messages && c.offset == 3));
    }
}

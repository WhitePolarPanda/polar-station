//! One stream's ordered physical files, encoded in the existing I-tree format.
use crate::{invalid, parse_idea, Error, IdeaTree, Limits, Result};
use polar_cas::ContentRef;
use serde_json::{json, Map, Value};
use uuid::Uuid;

#[derive(Clone, Debug)]
pub enum DirectoryEdit {
    Register {
        file: Uuid,
    },
    Seal {
        file: Uuid,
        content: ContentRef,
    },
    /// Publish an already frozen local file in one catalog revision.
    RegisterSealed {
        file: Uuid,
        content: ContentRef,
    },
}

impl DirectoryEdit {
    pub fn file(&self) -> Uuid {
        match self {
            Self::Register { file }
            | Self::Seal { file, .. }
            | Self::RegisterSealed { file, .. } => *file,
        }
    }
}

pub struct LedgerDirectory {
    stream: Uuid,
    files: Vec<(Uuid, Option<ContentRef>)>,
}

impl LedgerDirectory {
    pub fn new(stream: Uuid) -> Result<Self> {
        if stream.is_nil() {
            return Err(invalid("stream", "missing stream UUID"));
        }
        Ok(Self {
            stream,
            files: vec![],
        })
    }

    pub fn from_tree(tree: &IdeaTree) -> Result<Self> {
        let root = tree.root_node();
        let mut directory = Self::new(root.uuid().ok_or(Error::IdentityMismatch)?)?;
        if tree.root() != "stream"
            || root.type_id() != "polar.ledger.stream.v1"
            || !root.properties().is_empty()
            || root.type_schema().is_some()
            || tree.nodes().len() != root.relations().len() + 1
        {
            return Err(invalid("root", "invalid Ledger directory"));
        }
        let mut seen = std::collections::BTreeSet::new();
        for ordinal in 0..root.relations().len() {
            let edge = root
                .relations()
                .get(&format!("file-{ordinal}"))
                .ok_or(Error::IdentityMismatch)?;
            let crate::Reference::Local { node } = &edge.target else {
                return Err(Error::IdentityMismatch);
            };
            if edge.relation != "polar.contains.v1" || !edge.properties.is_empty() {
                return Err(invalid("relation", "invalid Ledger file membership"));
            }
            let file = tree.node(node).ok_or(Error::IdentityMismatch)?;
            let id = file.uuid().ok_or(Error::IdentityMismatch)?;
            if file.type_id() != "polar.ledger.file.v1"
                || file.type_schema().is_some()
                || !file.relations().is_empty()
                || file.properties().keys().any(|key| key != "content")
            {
                return Err(invalid("node", "invalid Ledger file node"));
            }
            if *node != id.to_string() || id == directory.stream || !seen.insert(id) {
                return Err(Error::IdentityMismatch);
            }
            let content = file
                .properties()
                .get("content")
                .cloned()
                .map(serde_json::from_value)
                .transpose()?;
            if content.is_none() && ordinal + 1 != root.relations().len() {
                return Err(invalid("file", "open file must be last"));
            }
            directory.files.push((id, content));
        }
        Ok(directory)
    }

    pub fn files(&self) -> impl DoubleEndedIterator<Item = (Uuid, Option<&ContentRef>)> {
        self.files
            .iter()
            .map(|(id, content)| (*id, content.as_ref()))
    }

    pub fn file_content(&self, file: Uuid) -> Option<&ContentRef> {
        self.files
            .iter()
            .find(|(id, _)| *id == file)
            .and_then(|(_, value)| value.as_ref())
    }

    /// Returns false on exact replay. Only the current open file can acquire a payload.
    pub fn apply(&mut self, edit: &DirectoryEdit) -> Result<bool> {
        let file = edit.file();
        if file.is_nil() || file == self.stream {
            return Err(Error::IdentityMismatch);
        }
        let position = self.files.iter().position(|(id, _)| *id == file);
        match edit {
            DirectoryEdit::Register { .. } | DirectoryEdit::RegisterSealed { .. } => {
                let payload = match edit {
                    DirectoryEdit::RegisterSealed { content, .. } => Some(content),
                    _ => None,
                };
                if let Some(at) = position {
                    return if payload.is_none() || self.files[at].1.as_ref() == payload {
                        Ok(false)
                    } else {
                        Err(Error::IdentityMismatch)
                    };
                }
                if self
                    .files
                    .last()
                    .is_some_and(|(_, content)| content.is_none())
                {
                    return Err(invalid("file", "stream already has an open file"));
                }
                self.files.push((file, payload.cloned()));
            }
            DirectoryEdit::Seal { content, .. } => {
                let at = position.ok_or_else(|| invalid("file", "unregistered file"))?;
                if let Some(old) = &self.files[at].1 {
                    return if old == content {
                        Ok(false)
                    } else {
                        Err(Error::IdentityMismatch)
                    };
                }
                self.files[at].1 = Some(content.clone());
            }
        }
        Ok(true)
    }

    fn value(&self) -> Value {
        let mut nodes = Map::new();
        let mut relations = Map::new();
        for (ordinal, (file, content)) in self.files.iter().enumerate() {
            let key = file.to_string();
            let props = content
                .as_ref()
                .map_or_else(|| json!({}), |c| json!({"content":c}));
            nodes.insert(key.clone(),json!({"type":"polar.ledger.file.v1","uuid":file,"properties":props,"relations":{}}));
            relations.insert(format!("file-{ordinal}"),json!({"relation":"polar.contains.v1","target":{"kind":"local","node":key},"properties":{}}));
        }
        nodes.insert("stream".into(),json!({"type":"polar.ledger.stream.v1","uuid":self.stream,"properties":{},"relations":relations}));
        json!({"schema":"polar.ideacave.itree.v1","root":"stream","nodes":nodes})
    }

    pub fn to_tree(&self, limits: &Limits) -> Result<IdeaTree> {
        parse_idea(&serde_json::to_vec(&self.value())?, limits)
    }
}

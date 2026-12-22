//! Typed root selection over the existing type and version indexes.
use super::*;

impl Generation {
    pub(crate) fn current_members_matching(
        &self, scope: Uuid, text: &str, group_type: &str, member_type: &str, relation: &str, excluded: &BTreeSet<Uuid>,
    ) -> Result<Vec<(String, Arc<records::Node>)>> {
        let versions = versions::VersionSnapshot { values: self.versions.clone(), scope };
        let mut groups = BTreeSet::new();
        for head in versions.heads()?.into_iter().filter(|h| h.branch == "main") {
            if !excluded.is_empty() && head.subject.parse::<Uuid>().is_ok_and(|id|excluded.contains(&id)) {continue;}
            let record = self.records.get(&head.document.id.to_string()).ok_or(Error::Conflict)?;
            groups.extend(record.nodes.iter().filter(|node| node.kind == group_type).map(|n| n.key()));
        }
        if groups.is_empty() || text.trim().is_empty() {
            return Ok(Vec::new());
        }
        let mut result = Vec::new();
        let mut visited = BTreeSet::new();
        for (key, _) in self.text.find(text, &groups, groups.len(), 0)? {
            let mut pending = VecDeque::from([key]);
            while let Some(key) = pending.pop_front() {
                if !visited.insert(key.clone()) { continue; }
                let node = self.nodes.get(&key).ok_or(Error::Conflict)?;
                let document = &node.reference.document.id;
                if node.kind == member_type {
                    let record = self.records.get(&document.to_string()).ok_or(Error::Conflict)?;
                    let root = self.nodes.get(&format!("{document}/{}", record.root)).ok_or(Error::Conflict)?;
                    result.push((root.title().to_owned(), node.clone()));
                } else if node.kind == group_type {
                    for edge in node.relations.values().filter(|e| e.relation == relation) {
                        if let polar_ideacave::Reference::Local { node: child } = &edge.target {
                            pending.push_back(format!("{document}/{child}"));
                        }
                    }
                }
            }
        }
        Ok(result)
    }

    pub(crate) fn root_membership(
        &self,
        scope: Uuid,
        kind: &str,
        branch: &str,
    ) -> Result<(BTreeSet<String>, Coverage)> {
        let mut subjects = BTreeSet::new();
        for key in self.posting(json!(["type", kind]))? {
            let node = self.nodes.get(&key).ok_or(Error::Conflict)?;
            let record = self
                .records
                .get(&node.reference.document.id.to_string())
                .ok_or(Error::Conflict)?;
            if node.reference.node == record.root && node.reference.document == record.document {
                if let Some(subject) = node.reference.expected_uuid {
                    subjects.insert(subject);
                }
            }
        }
        // Use this generation's version values, including when a cursor pins an
        // older generation. Never refresh heads independently of the node index.
        let versions = versions::VersionSnapshot {
            values: self.versions.clone(),
            scope,
        };
        let mut current = BTreeSet::new();
        let mut coverage = Coverage::default();
        let mut documents = BTreeSet::new();
        for subject in subjects {
            for head in versions.current_versions(subject, branch)? {
                let document = head.state.content();
                let record = self
                    .records
                    .get(&document.id.to_string())
                    .filter(|record| record.document == *document);
                let Some(record) = record else {
                    coverage.unresolved.push(NodeRef {
                        document: document.clone(),
                        node: "<root>".into(),
                        expected_uuid: Some(subject),
                    });
                    continue;
                };
                let reference = NodeRef {
                    document: document.clone(),
                    node: record.root.clone(),
                    expected_uuid: Some(subject),
                };
                let key = records::node_key(&reference);
                let root = self.nodes.get(&key).ok_or(Error::Conflict)?;
                if root.reference != reference || root.kind != kind {
                    continue;
                }
                documents.insert(document.id.to_string());
                current.insert(key);
                coverage.heads.push(ObservedHead {
                    subject: subject.to_string(),
                    branch: branch.to_owned(),
                    revision: head.revision,
                    document: document.clone(),
                });
            }
        }
        coverage.documents = documents.len();
        coverage.nodes = current.len();
        Ok((current, coverage))
    }
}

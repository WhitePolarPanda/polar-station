//! Publish user-confirmed memberships as one durable edit batch.
use super::*;
use crate::services::columbus::storage;
use polar_ideacave_runtime::active_itree::{Edit, EditBatch, Location, Topic};

fn assignments(member: &DraftMember) -> impl Iterator<Item = Uuid> + '_ {
    member
        .topic
        .into_iter()
        .chain(member.additional_topics.iter().copied())
}

fn topic_paths(draft: &TreeDraft) -> Result<BTreeMap<Uuid, Vec<String>>> {
    let topics: BTreeMap<_, _> = draft.topics.iter().map(|t| (t.id, t)).collect();
    ensure!(topics.len() == draft.topics.len(), "Repeated topic");
    let mut paths = BTreeMap::new();
    for topic in &draft.topics {
        ensure!(
            !topic.id.is_nil()
                && topic.id != draft.id
                && !topic.title.trim().is_empty()
                && topic.title.len() <= 4096
                && topic.explanation.len() <= 4096,
            "Invalid topic"
        );
        let mut path = vec![];
        let mut seen = BTreeSet::new();
        let mut at = Some(topic.id);
        while let Some(id) = at {
            ensure!(
                path.len() < 64 && seen.insert(id),
                "Invalid topic hierarchy"
            );
            let node = topics.get(&id).context("Missing parent topic")?;
            path.push(node.title.clone());
            at = node.parent;
        }
        path.reverse();
        paths.insert(topic.id, path);
    }
    Ok(paths)
}

impl ColumbusStore {
    pub async fn prepare_filing(
        &self,
        view: &str,
        sources: Vec<SessionSource>,
        target: Option<Uuid>,
    ) -> Result<ColumbusResult> {
        let ColumbusResult::Draft {
            mut draft,
            question,
            ..
        } = self.tree_draft(view, sources)?
        else {
            unreachable!()
        };
        let ColumbusResult::Answer {
            mut display, hits, ..
        } = self.restore_view(view)?
        else {
            anyhow::bail!("Search view expired")
        };
        draft.result_name = (!question.trim().is_empty()).then(|| question.clone());
        let cited: BTreeMap<_, BTreeMap<_, _>> = hits
            .iter()
            .map(|hit| {
                let paths = hit
                    .memberships
                    .iter()
                    .filter_map(|m| {
                        let (tree, topic) = m.existing?;
                        (Some(tree) == target).then_some((m.path.clone(), topic))
                    })
                    .collect();
                (hit.source.clone(), paths)
            })
            .collect();
        let allow_proposals = target.is_some() && target == display.target;
        let (draft, base) = self
            .with_active_library(false, move |db| {
                let Some(db) = db else {
                    ensure!(target.is_none(), "Selected classification no longer exists");
                    return Ok((draft, None));
                };
                let snapshot = db.snapshot()?;
                draft.targets = snapshot
                    .trees()?
                    .into_iter()
                    .map(|tree| polar_station_protocol::columbus::ActiveTreeEntry {
                        tree: tree.id,
                        title: tree.title,
                        sequence: tree.sequence,
                    })
                    .collect();
                let Some(id) = target else {
                    return Ok((draft, None));
                };
                let tree = snapshot.tree(id)?;
                draft.id = id;
                draft.sequence = tree.sequence;
                draft.title = tree.title;
                draft.perspective = tree.perspective;
                let suggestions = topic_paths(&draft)?;
                let notes: BTreeMap<_, _> = draft
                    .topics
                    .iter()
                    .map(|t| (suggestions[&t.id].clone(), t.explanation.clone()))
                    .collect();
                draft.topics.clear();
                let mut pending = vec![None];
                while let Some(parent) = pending.pop() {
                    for t in snapshot.children(id, parent, None, usize::MAX)? {
                        draft.topics.push(DraftTopic {
                            id: t.id,
                            parent,
                            title: t.title,
                            explanation: t.description,
                            order: t.location.order,
                        });
                        pending.push(Some(t.id));
                    }
                }
                let existing_paths = topic_paths(&draft)?;
                let mut base = draft.clone();
                base.members.clear();
                let mut children = BTreeMap::<_, Vec<Uuid>>::new();
                for t in &draft.topics {
                    children
                        .entry((t.parent, t.title.clone()))
                        .or_default()
                        .push(t.id);
                }
                for m in &mut draft.members {
                    let suggested: Vec<_> =
                        assignments(m).filter_map(|n| suggestions.get(&n)).collect();
                    let object = m.source.uuid();
                    let known = snapshot
                        .keywords(object)?
                        .into_iter()
                        .map(|(k, _)| k)
                        .collect::<Vec<_>>();
                    let confirmed: Vec<_> = snapshot
                        .memberships(object)?
                        .into_iter()
                        .filter(|(t, _)| *t == id)
                        .map(|(_, n)| n)
                        .collect();
                    if snapshot.selected(id, object)? {
                        let mut original = m.clone();
                        original.topic = confirmed.first().copied();
                        original.additional_topics = confirmed.iter().skip(1).copied().collect();
                        original.keywords = known.clone();
                        base.members.push(original);
                    }
                    let mut chosen = confirmed;
                    for path in suggested {
                        if let Some(id) = cited.get(&m.source).and_then(|paths| paths.get(path)) {
                            if existing_paths.contains_key(id) && !chosen.contains(id) {
                                chosen.push(*id);
                            }
                            continue;
                        }
                        let mut parent = None;
                        for (depth, title) in path.iter().enumerate() {
                            let matching = children.entry((parent, title.clone())).or_default();
                            match matching.as_slice() {
                                [found] => parent = Some(*found),
                                [] if allow_proposals => {
                                    let prefix = &path[..=depth];
                                    let proposed = topic_id(id, prefix);
                                    draft.topics.push(DraftTopic {
                                        id: proposed,
                                        parent,
                                        title: title.clone(),
                                        order: draft.topics.len() as u64,
                                        explanation: notes.get(prefix).cloned().unwrap_or_default(),
                                    });
                                    matching.push(proposed);
                                    parent = Some(proposed);
                                }
                                _ => {
                                    parent = None;
                                    break;
                                }
                            }
                        }
                        if let Some(found) = parent {
                            if !chosen.contains(&found) {
                                chosen.push(found);
                            }
                        }
                    }
                    m.topic = chosen.first().copied();
                    m.additional_topics = chosen.into_iter().skip(1).collect();
                    m.keywords.retain(|k| !known.contains(k));
                }
                Ok((draft, Some(base)))
            })
            .await?;
        let view_id = if base.is_some() || display.filing_base.is_some() {
            display.filing_base = base;
            let id = polar_identity::generation::new_uuid_v7().to_string();
            let count = hits.len();
            self.remember_view(&ColumbusResult::Answer {
                view_id: id.clone(),
                search_id: id.clone(),
                display,
                hits,
                answer: String::new(),
                filters: vec![],
                narrowed: false,
                batch: 0,
                reviewed: count,
                total: count,
            });
            id
        } else {
            view.to_owned()
        };
        Ok(ColumbusResult::Draft {
            draft,
            view_id,
            question,
            base: None,
        })
    }

    pub async fn confirm_filing(
        &self,
        view: &str,
        draft: TreeDraft,
        sequence: u64,
        request: Uuid,
    ) -> Result<ColumbusResult> {
        use sha2::{Digest, Sha256};
        ensure!(sequence == draft.sequence, "Invalid confirmation sequence");
        let mut signature = Sha256::new();
        serde_json::to_writer(&mut signature, &(view, sequence, &draft))?;
        let signature = format!("{:x}", signature.finalize());
        let (display, hits) = match self.saved_view(view) {
            Ok(found) => found,
            Err(expired) => {
                return self
                    .with_active_library(false, move |store| {
                        let receipt = store
                            .map(|db| db.snapshot()?.receipt(request))
                            .transpose()?
                            .flatten();
                        let Some((tree, sequence, origin)) = receipt else {
                            return Err(expired);
                        };
                        ensure!(
                            tree == draft.id && origin["confirmation"] == signature,
                            "Request already used for different edits"
                        );
                        Ok(ColumbusResult::ActiveTree { tree, sequence })
                    })
                    .await
            }
        };
        ensure!(
            !request.is_nil()
                && !draft.id.is_nil()
                && !draft.members.is_empty()
                && [&draft.title, &draft.perspective]
                    .iter()
                    .all(|v| !v.trim().is_empty() && v.len() <= 4096),
            "Invalid classification"
        );
        let base = display.filing_base.as_deref();
        ensure!(
            base.map_or(sequence == 0, |b| b.id == draft.id
                && b.sequence == sequence),
            "Invalid tree base"
        );
        let mut edits = Vec::new();
        if let Some(base) = base {
            ensure!(
                base.title == draft.title && base.perspective == draft.perspective,
                "Existing tree identity changed"
            );
        } else {
            edits.push(Edit::CreateTree {
                title: draft.title.clone(),
                perspective: draft.perspective.clone(),
            });
        }
        let paths = topic_paths(&draft)?;
        let originals: BTreeMap<_, _> = base
            .into_iter()
            .flat_map(|b| &b.topics)
            .map(|t| (t.id, t))
            .collect();
        let mut topics: Vec<_> = draft.topics.iter().enumerate().collect();
        topics.sort_by_key(|(_, t)| paths[&t.id].len());
        for (order, t) in topics {
            let loc = Location {
                parent: t.parent,
                order: order as u64,
            };
            if let Some(old) = originals.get(&t.id) {
                if old.title != t.title || old.explanation != t.explanation {
                    edits.push(Edit::SetTopicText {
                        id: t.id,
                        previous_title: old.title.clone(),
                        previous_description: old.explanation.clone(),
                        title: t.title.clone(),
                        description: t.explanation.clone(),
                    });
                }
                if old.parent != t.parent {
                    edits.push(Edit::MoveTopic {
                        id: t.id,
                        from: Location {
                            parent: old.parent,
                            order: old.order,
                        },
                        to: loc,
                    });
                }
            } else {
                edits.push(Edit::CreateTopic {
                    topic: Topic {
                        id: t.id,
                        title: t.title.clone(),
                        description: t.explanation.clone(),
                        location: loc,
                    },
                });
            }
        }
        let hits: BTreeMap<_, _> = hits.iter().map(|h| (&h.source, h)).collect();
        let previous: BTreeMap<_, _> = base
            .into_iter()
            .flat_map(|b| &b.members)
            .map(|m| (&m.source, m))
            .collect();
        let mut selected = BTreeSet::new();
        let mut members = Vec::with_capacity(draft.members.len());
        for (order, member) in draft.members.iter().enumerate() {
            let hit = hits
                .get(&member.source)
                .context("Session is outside this search")?;
            let object = member.source.uuid();
            ensure!(selected.insert(object), "Duplicate session");
            let old = previous.get(&member.source);
            let before: BTreeSet<_> = old.into_iter().flat_map(|m| assignments(m)).collect();
            let after: BTreeSet<_> = assignments(member).collect();
            ensure!(
                after.len() == assignments(member).count()
                    && after.iter().all(|id| paths.contains_key(id)),
                "Invalid topic assignment"
            );
            let memberships = assignments(member).map(|id| {
                let path = &paths[&id];
                let recommendation = hit.memberships.iter().find(|m| &m.path == path);
                polar_station_session::discovery::RecommendedTopic {
                    path: path.clone(),
                    reason: recommendation.map(|m| m.reason.clone()).unwrap_or_default(),
                    input_id: recommendation.and_then(|m| m.input_id.clone()).or_else(|| hit.input_id.clone()),
                    existing: Some((draft.id, id)),
                }
            }).collect();
            members.push(super::selections::SavedMember {
                source: member.source.clone(),
                title: hit.title.clone(),
                host: hit.host.clone(),
                memberships,
                input_id: hit.input_id.clone(),
                reason: hit.reason.clone(),
                paraphrase: hit.paraphrase.clone(),
            });
            if old.is_none() {
                edits.push(Edit::SelectObject {
                    object,
                    order: order as u64,
                });
            }
            for &id in after.difference(&before) {
                let suggested = hit.memberships.iter().find(|m| m.path == paths[&id]);
                edits.push(Edit::AddMember {topic:id,object, order:order as u64,
                    reason:suggested.map(|m|m.reason.clone()).or_else(||hit.reason.clone()).unwrap_or_default(),
                    evidence:json!({"input_id":hit.input_id,"source":member.source,"origin": if suggested.is_some() {"accepted"} else {"user"}})});
            }
            for &id in before.difference(&after) {
                edits.push(Edit::RemoveMember { topic: id, object });
            }
            ensure!(member.keywords.len() <= 64, "Too many keywords");
            for word in &member.keywords {
                ensure!(
                    !word.trim().is_empty() && word.len() <= 160,
                    "Invalid keyword"
                );
                if old.is_none_or(|m| !m.keywords.contains(word)) {
                    edits.push(Edit::ConfirmKeyword {
                        object,
                        display: word.clone(),
                    });
                }
            }
        }
        let tree = draft.id;
        let name = draft.result_name.as_deref().unwrap_or(&draft.title).trim();
        ensure!(!name.is_empty() && name.len() <= 4096, "Enter a result name");
        let count = u64::try_from(members.len())?;
        let selection = super::selections::SavedSelection { perspective: draft.perspective, members };
        edits.push(Edit::SaveSelection {
            title: name.to_owned(), count,
            saved_ms: u64::try_from(std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)?.as_millis())?,
        });
        let batch = EditBatch {
            tree, request, base: sequence,
            origin: json!({"question":display.question,"conditions":display.conditions,"confirmation":signature,"selection":selection}),
            edits,
        };
        self.with_active_library(true, move |db| {
            let db = db.context("Classification library unavailable")?;
            if let Some((previous, sequence, origin)) = db.snapshot()?.receipt(request)? {
                ensure!(previous == tree && origin["confirmation"] == signature,
                    "Request already used for different edits");
                return Ok(ColumbusResult::ActiveTree { tree, sequence });
            }
            Ok(ColumbusResult::ActiveTree { tree, sequence: db.apply(&batch)? })
        })
        .await
    }

    pub async fn active_explorer(&self, tree: Uuid) -> Result<ColumbusResult> {
        let (name, mut nodes, objects) = self.with_active_library(false, move |db| {
            let snap = db.context("Classification library unavailable")?.snapshot()?;
            let meta = snap.tree(tree)?;
            let mut nodes = explorer::Nodes::new();
            let group = |id,title:String,note:String| json!({"uuid":id,"type":"polar.columbus.group.v1","properties":{"title":title,"description":note},"relations":{}});
            nodes.insert("columbus".into(),group(tree,meta.title,String::new()));
            let mut parents = vec![None];
            while let Some(parent) = parents.pop() {
                let parent_key = parent.map(|p: Uuid|p.to_string()).unwrap_or_else(|| "columbus".into());
                for t in snap.children(tree,parent,None,usize::MAX)? {
                    nodes.insert(t.id.to_string(),group(t.id,t.title,t.description));
                    explorer::link(&mut nodes,&parent_key,&format!("topic-{:020}-{}",t.location.order,t.id),&t.id.to_string(),"polar.contains.v1");
                    parents.push(Some(t.id));
                }
            }
            let ids = snap.selected_objects(tree)?;
            for (rank,id) in ids.iter().enumerate() {
                let mut parents:Vec<_> = snap.memberships(*id)?.into_iter().filter(|(t,_)| *t == tree).map(|(_,p)|p.to_string()).collect();
                if parents.is_empty() {parents.push("columbus".into());}
                for p in parents {explorer::link(&mut nodes,&p,&format!("session-{rank:08}"),&id.to_string(),"polar.contains.v1");}
            }
            Ok((meta.perspective,nodes,ids))
        }).await?;
        let (mut metadata, missing, objects) = self.access(move |_,archive| {
            let snapshot = archive.snapshot()?;
            let mut metadata = BTreeMap::new();
            let mut missing = Vec::new();
            for id in &objects {
                if let Some(d) = storage::snapshot_metadata(&snapshot,*id)? {
                    metadata.insert(*id,json!({"title":d.title,"source":d.source,"host":d.host,"project":d.project,"repo":d.repo,"path":d.path}));
                } else { missing.push(*id); }
            }
            Ok((metadata,missing,objects))
        }).await?;
        if !missing.is_empty()
            && tokio::fs::try_exists(self.directory.with_file_name("classifications").join("cas"))
                .await?
        {
            metadata.extend(
                self.with_documents(move |docs| {
                    let mut found = Vec::new();
                    for id in missing {
                        if let Some((_, props)) = docs.current_definitions(id)?.into_iter().next() {
                            found.push((id, props));
                        }
                    }
                    Ok(found)
                })
                .await?,
            );
        }
        for id in &objects {
            let props = metadata
                .remove(id)
                .unwrap_or_else(|| json!({"title":id.to_string()}));
            nodes.insert(id.to_string(),json!({"uuid":id,"type":"polar.columbus.session.v1","properties":props,"relations":{}}));
        }
        let mut config = explorer::configuration_for(&[("columbus", &name)]);
        config["nodes"]["root-columbus"]["relations"]["root-00"]["target"]["uuid"] = json!(tree);
        let bundle = serde_json::to_string(
            &json!({"files":{"topics.itree.json":explorer::tree("columbus",nodes)},"configuration":config,"matches":objects,"filtered":true}),
        )?;
        self.cache_projection(bundle)
    }
}



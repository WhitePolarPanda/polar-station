//! Mutable topic documents reuse IDEA-CAVE's tokenizer, scoring and deterministic hit order.
use super::{store::CHECKPOINT, ActiveTreeSnapshot, ActiveTreeStore, Edit, EditBatch};
use anyhow::{ensure, Context, Result};
use polar_ideacave_index::fulltext::{pretokenize, stable_hits, terms, title_body_query};
use polar_ideacave_ledger::{BatchPosition, DurableStream};
use serde::Deserialize;
use std::path::Path;
use tantivy::{
    directory::MmapDirectory,
    schema::{
        Field, IndexRecordOption, Schema, TantivyDocument, TextFieldIndexing, TextOptions, FAST,
        STORED, STRING,
    },
    Index, IndexReader, ReloadPolicy, Searcher, Term,
};
use uuid::Uuid;

pub struct TopicSearchSnapshot {
    pub relations: ActiveTreeSnapshot,
    searcher: Searcher,
    fields: Fields,
}
#[derive(Clone, Copy)]
struct Fields {
    key: Field,
    title: Field,
    body: Field,
}
impl TopicSearchSnapshot {
    pub(super) fn document_count(&self) -> u64 {
        self.searcher.num_docs()
    }
    /// The classification root uses its tree UUID in both positions.
    pub fn find(&self, text: &str, offset: usize, limit: usize) -> Result<Vec<(Uuid, Uuid, f32)>> {
        if limit == 0 || offset.checked_add(limit).is_none() {
            return Ok(vec![]);
        }
        let words = terms(text);
        if words.is_empty() {
            return Ok(vec![]);
        }
        let query = title_body_query(words, self.fields.title, self.fields.body);
        stable_hits(&self.searcher, &query, self.fields.key, limit, offset)?
            .into_iter()
            .map(|(key, score)| {
                let (tree, topic) = key.split_once('/').context("Invalid topic key")?;
                Ok((tree.parse()?, topic.parse()?, score))
            })
            .collect()
    }
}
pub(super) struct TopicIndex {
    index: Index,
    reader: IndexReader,
    position: Option<BatchPosition>,
    fields: Fields,
}
impl TopicIndex {
    fn open(path: &Path) -> Result<Self> {
        std::fs::create_dir_all(path)?;
        let mut schema = Schema::builder();
        let key = schema.add_text_field("key", STRING | FAST | STORED);
        let text = TextOptions::default().set_indexing_options(
            TextFieldIndexing::default()
                .set_tokenizer("raw")
                .set_index_option(IndexRecordOption::WithFreqsAndPositions),
        );
        let title = schema.add_text_field("title", text.clone());
        let body = schema.add_text_field("body", text);
        let index = Index::open_or_create(MmapDirectory::open(path)?, schema.build())?;
        let position = index
            .load_metas()?
            .payload
            .as_deref()
            .map(serde_json::from_str)
            .transpose()?;
        let reader = index
            .reader_builder()
            .reload_policy(ReloadPolicy::Manual)
            .try_into()?;
        Ok(Self {
            index,
            reader,
            position,
            fields: Fields { key, title, body },
        })
    }
    fn catch_up(&mut self, log: &DurableStream, through: Option<BatchPosition>) -> Result<()> {
        if self.position == through {
            return Ok(());
        }
        let through = through.context("Topic index is ahead of the operation log")?;
        let mut writer = self
            .index
            .writer_with_num_threads::<TantivyDocument>(1, 20_000_000)?;
        let f = self.fields;
        log.visit(self.position, through, |entries| {
            for entry in entries {
                let batch: EditBatch = EditBatch::deserialize(&entry.value)?;
                for edit in batch.edits {
                    let (id, text) = match edit {
                        Edit::CreateTree { title, perspective } => {
                            (batch.tree, Some((title, perspective)))
                        }
                        Edit::CreateTopic { topic } => {
                            (topic.id, Some((topic.title, topic.description)))
                        }
                        Edit::SetTopicText {
                            id,
                            title,
                            description,
                            ..
                        } => (id, Some((title, description))),
                        Edit::DeleteTopic { previous } => (previous.id, None),
                        _ => continue,
                    };
                    let key = format!("{}/{id}", batch.tree);
                    writer.delete_term(Term::from_field_text(f.key, &key));
                    if let Some((title, body)) = text {
                        let mut doc = TantivyDocument::default();
                        doc.add_text(f.key, key);
                        doc.add_pre_tokenized_text(f.title, pretokenize(title));
                        doc.add_pre_tokenized_text(f.body, pretokenize(body));
                        writer.add_document(doc)?;
                    }
                }
            }
            Ok(())
        })?;
        let mut commit = writer.prepare_commit()?;
        commit.set_payload(&serde_json::to_string(&through)?);
        commit.commit()?;
        self.reader.reload()?;
        self.position = Some(through);
        Ok(())
    }
}
impl ActiveTreeStore {
    /// Capture both indexes at the same confirmed edit boundary. Member-only changes
    /// advance the relation snapshot without opening a Tantivy writer.
    pub fn search_snapshot(&mut self) -> Result<TopicSearchSnapshot> {
        let relations = self.snapshot()?;
        let table = relations.0.open_table(CHECKPOINT)?;
        let through = table.get(1)?.map(|r| {
            let (f, end) = r.value();
            BatchPosition {
                file: Uuid::from_u128(f),
                end,
            }
        });
        if self.search.is_none() {
            self.search = Some(TopicIndex::open(&self.root.join("topics-v1"))?);
        }
        let search = self.search.as_mut().context("Missing topic index")?;
        if let (Some(p), Some(q)) = (search.position, through) {
            ensure!(
                p.file == q.file && p.end <= q.end,
                "Topic index does not match the confirmed operation stream"
            );
        }
        search.catch_up(&self.log, through)?;
        Ok(TopicSearchSnapshot {
            relations,
            searcher: search.reader.searcher(),
            fields: search.fields,
        })
    }
}

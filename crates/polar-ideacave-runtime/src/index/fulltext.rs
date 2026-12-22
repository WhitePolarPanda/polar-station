//! Embedded Tantivy adapter. Explicit commits; no reload watcher or merge policy.
use super::records::Node;
use crate::Result;
use polar_ideacave_index::fulltext::{pretokenize, stable_hits, title_body_query, StableHitError};
pub(super) use polar_ideacave_index::fulltext::{terms, tokens};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
    sync::Arc,
};
use tantivy::{
    query::{BooleanQuery, Occur, TermSetQuery},
    schema::{
        Field, IndexRecordOption, Schema, TantivyDocument, TextFieldIndexing, TextOptions, FAST,
        STORED, STRING,
    },
    Index, IndexReader, ReloadPolicy, Term,
};

pub const FORMAT: &str = "tantivy-0.26.2-jieba-0.10.4-polar-search-v4";
fn schema() -> Schema {
    let mut schema = Schema::builder();
    schema.add_text_field("key", STRING | STORED | FAST);
    let text = TextOptions::default().set_indexing_options(
        TextFieldIndexing::default()
            .set_tokenizer("raw")
            .set_index_option(IndexRecordOption::WithFreqsAndPositions),
    );
    schema.add_text_field("title", text.clone());
    schema.add_text_field("body", text);
    schema.build()
}
pub struct Fulltext {
    reader: IndexReader,
    key: Field,
    title: Field,
    body: Field,
}
impl Fulltext {
    pub fn build(directory: &Path, nodes: &BTreeMap<String, Arc<Node>>) -> Result<Self> {
        Self::write(Index::create_in_dir(directory, schema())?, directory, nodes)
    }
    pub fn append(directory: &Path, nodes: &BTreeMap<String, Arc<Node>>) -> Result<Self> {
        Self::write(Index::open_in_dir(directory)?, directory, nodes)
    }
    fn write(index: Index, directory: &Path, nodes: &BTreeMap<String, Arc<Node>>) -> Result<Self> {
        let schema = index.schema();
        if schema != self::schema() {
            return Err(crate::Error::RebuildRequired("fulltext schema".into()));
        }
        let (key, title, body) = (
            schema.get_field("key")?,
            schema.get_field("title")?,
            schema.get_field("body")?,
        );
        let mut writer = index.writer_with_num_threads::<TantivyDocument>(1, 20_000_000)?;
        writer.set_merge_policy(Box::new(tantivy::merge_policy::NoMergePolicy));
        for (k, n) in nodes {
            let mut d = TantivyDocument::default();
            d.add_text(key, k);
            d.add_pre_tokenized_text(title, pretokenize(n.title().into()));
            d.add_pre_tokenized_text(body, pretokenize(n.body()));
            writer.add_document(d)?;
        }
        writer.commit()?;
        writer.wait_merging_threads()?;
        Self::open(directory)
    }
    pub fn open(directory: &Path) -> Result<Self> {
        let index = Index::open_in_dir(directory)?;
        let schema = index.schema();
        if schema != self::schema() {
            return Err(crate::Error::RebuildRequired("fulltext schema".into()));
        }
        let reader = index
            .reader_builder()
            .reload_policy(ReloadPolicy::Manual)
            .try_into()?;
        Ok(Self {
            reader,
            key: schema.get_field("key")?,
            title: schema.get_field("title")?,
            body: schema.get_field("body")?,
        })
    }
    pub fn find(
        &self,
        text: &str,
        eligible: &BTreeSet<String>,
        limit: usize,
        offset: usize,
    ) -> Result<Vec<(String, f32)>> {
        if eligible.is_empty() {
            return Ok(vec![]);
        }
        let terms = terms(text);
        if terms.is_empty() && !text.trim().is_empty() {
            return Ok(vec![]);
        }
        if terms.is_empty() {
            return Ok(eligible
                .iter()
                .skip(offset)
                .take(limit)
                .map(|k| (k.clone(), 0.0))
                .collect());
        }
        let query = BooleanQuery::new(vec![
            (
                Occur::Must,
                Box::new(title_body_query(terms, self.title, self.body)),
            ),
            (
                Occur::Must,
                Box::new(TermSetQuery::new(
                    eligible.iter().map(|k| Term::from_field_text(self.key, k)),
                )),
            ),
        ]);
        stable_hits(&self.reader.searcher(), &query, self.key, limit, offset).map_err(|error| {
            match error {
                StableHitError::InvalidKey => crate::Error::Conflict,
                StableHitError::Search(error) => crate::Error::Search(error),
            }
        })
    }
}

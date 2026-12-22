use crate::stream::Span;
use anyhow::{Context, Result};
use polar_ideacave_index::fulltext::{pretokenize, stable_hits, terms, title_body_query};
use std::{collections::BTreeMap, path::Path};
use tantivy::{
    directory::MmapDirectory,
    query::{BooleanQuery, EnableScoring, Occur, Query, TermQuery},
    schema::{
        Field, IndexRecordOption, Schema, TantivyDocument, TextFieldIndexing, TextOptions, Value,
        FAST, STORED, STRING,
    },
    Index, IndexReader, IndexWriter, ReloadPolicy, Term,
};
use uuid::Uuid;

pub struct RecordQuery(BooleanQuery);

pub struct Snapshot {
    pub(crate) streams: Vec<Uuid>,
    root: std::sync::Arc<Path>,
    file: Field,
    offset: Field,
    length: Field,

    reader: tantivy::Searcher,
    key: Field,
    title: Field,
    body: Field,
}
impl Snapshot {
    pub fn streams(&self) -> impl Iterator<Item = Uuid> + '_ {
        self.streams.iter().copied()
    }
    pub fn get(&self, id: Uuid, key: &str) -> Result<Option<serde_json::Value>> {
        anyhow::ensure!(!key.is_empty(), "reserved Ledger key");
        self.lookup(id, key)?
            .map(|(file, span)| {
                let mut reader = std::fs::File::open(self.root.join(format!("{file}.jsonl")))?;
                let entry = crate::stream::read_from(&mut reader, span)?;
                anyhow::ensure!(entry.key == key, "Ledger location mismatch");
                Ok(entry.value)
            })
            .transpose()
    }
    pub fn keys(&self, stream: Uuid, prefix: &str) -> Result<Vec<String>> {
        // Ledger replaces records under the same key and never removes a logical key.
        // Scan the sorted dictionary range; fetching stored documents would read every row.
        let base = format!("{stream}/");
        let start = format!("{base}{prefix}");
        let mut keys = std::collections::BTreeSet::new();
        for segment in self.reader.segment_readers() {
            let inverted = segment.inverted_index(self.key)?;
            let mut range = inverted
                .terms()
                .range()
                .ge(start.as_bytes())
                .into_stream()?;
            while range.advance() {
                let term = range.key();
                if !term.starts_with(start.as_bytes()) {
                    break;
                }
                let key = std::str::from_utf8(&term[base.len()..])?;
                if !key.is_empty() {
                    keys.insert(key.to_owned());
                }
            }
        }
        Ok(keys.into_iter().collect())
    }

    fn lookup(&self, stream: Uuid, id: &str) -> Result<Option<(Uuid, Span)>> {
        let query = TermQuery::new(
            Term::from_field_text(self.key, &format!("{stream}/{id}")),
            IndexRecordOption::Basic,
        );
        let s = &self.reader;
        let Some((_, addr)) = s
            .search(
                &query,
                &tantivy::collector::TopDocs::with_limit(1).order_by_score(),
            )?
            .pop()
        else {
            return Ok(None);
        };
        let d: TantivyDocument = s.doc(addr)?;
        let file = d
            .get_first(self.file)
            .and_then(|v| v.as_str())
            .context("missing Ledger file UUID")?
            .parse()?;
        Ok(Some((
            file,
            Span {
                offset: d
                    .get_first(self.offset)
                    .and_then(|v| v.as_u64())
                    .context("missing offset")?,
                length: d
                    .get_first(self.length)
                    .and_then(|v| v.as_u64())
                    .context("missing length")?,
            },
        )))
    }

    pub fn prepare_text(&self, text: &str) -> RecordQuery {
        RecordQuery(title_body_query(terms(text), self.title, self.body))
    }
    /// Aggregate scores from posting lists. Memory scales with matching streams;
    /// even a match in every message does not collect every message key.
    pub fn matching_streams(&self, query: &RecordQuery) -> Result<BTreeMap<Uuid, f32>> {
        self.group_streams(&query.0)
    }
    pub fn tagged_streams(&self, tag: &str) -> Result<BTreeMap<Uuid, f32>> {
        let field = self.reader.schema().get_field("tag")?;
        self.group_streams(&TermQuery::new(
            Term::from_field_text(field, tag),
            IndexRecordOption::Basic,
        ))
    }
    fn group_streams(&self, q: &dyn Query) -> Result<BTreeMap<Uuid, f32>> {
        let mut streams = BTreeMap::<Uuid, f32>::new();
        let weight = q.weight(EnableScoring::enabled_from_searcher(&self.reader))?;
        for segment in self.reader.segment_readers() {
            let column = segment
                .fast_fields()
                .str("stream")?
                .context("missing Ledger stream field")?;
            let mut ordinals = BTreeMap::<u64, f32>::new();
            let mut scorer = weight.scorer(segment, 1.0)?;
            while scorer.doc() != tantivy::TERMINATED {
                let doc = scorer.doc();
                if !segment.is_deleted(doc) {
                    let ord = column
                        .term_ords(doc)
                        .next()
                        .context("missing stream identity")?;
                    let score = ordinals.entry(ord).or_default();
                    *score = score.max(scorer.score());
                }
                scorer.advance();
            }
            let mut buf = String::new();
            for (ord, score) in ordinals {
                buf.clear();
                anyhow::ensure!(column.ord_to_str(ord, &mut buf)?, "invalid stream ordinal");
                let found = streams.entry(buf.parse()?).or_default();
                *found = found.max(score);
            }
        }
        Ok(streams)
    }
    /// Read matching keys for one stream without repeated TopDocs prefix scans.
    pub fn visit_stream(
        &self,
        query: &RecordQuery,
        id: Uuid,
        mut visit: impl FnMut(&str) -> Result<()>,
    ) -> Result<()> {
        let stream = self.reader.schema().get_field("stream")?;
        let q = BooleanQuery::new(vec![
            (
                Occur::Must,
                Box::new(TermQuery::new(
                    Term::from_field_text(stream, &id.to_string()),
                    IndexRecordOption::Basic,
                )),
            ),
            (Occur::Must, Box::new(query.0.clone())),
        ]);
        let weight = q.weight(EnableScoring::disabled_from_searcher(&self.reader))?;
        let mut buf = String::new();
        for segment in self.reader.segment_readers() {
            let keys = segment
                .fast_fields()
                .str("key")?
                .context("missing Ledger key field")?;
            let mut scorer = weight.scorer(segment, 1.0)?;
            while scorer.doc() != tantivy::TERMINATED {
                let doc = scorer.doc();
                if !segment.is_deleted(doc) {
                    buf.clear();
                    let ord = keys.term_ords(doc).next().context("missing Ledger key")?;
                    anyhow::ensure!(
                        keys.ord_to_str(ord, &mut buf)?,
                        "invalid Ledger key ordinal"
                    );
                    visit(buf.split_once('/').context("invalid Ledger record key")?.1)?;
                }
                scorer.advance();
            }
        }
        Ok(())
    }
    pub fn find(
        &self,
        query: &str,
        offset: usize,
        limit: usize,
    ) -> Result<Vec<(Uuid, String, f32)>> {
        if limit == 0 || offset.checked_add(limit).is_none() {
            return Ok(vec![]);
        }
        let words = terms(query);
        if words.is_empty() {
            return Ok(vec![]);
        }
        let query = title_body_query(words, self.title, self.body);
        stable_hits(&self.reader, &query, self.key, limit, offset)?
            .into_iter()
            .map(|(key, score)| {
                let (stream, id) = key.split_once('/').context("invalid Ledger search key")?;
                Ok((stream.parse()?, id.to_owned(), score))
            })
            .collect()
    }
}
pub(crate) struct IndexStore {
    root: std::sync::Arc<Path>,
    writer: IndexWriter,
    reader: IndexReader,
    key: Field,
    stream: Field,
    title: Field,
    body: Field,
    tag: Field,
    file: Field,
    offset: Field,
    length: Field,
}
impl IndexStore {
    pub fn open(path: &Path) -> Result<Self> {
        std::fs::create_dir_all(path)?;
        let mut s = Schema::builder();
        let key = s.add_text_field("key", STRING | FAST | STORED);
        let stream = s.add_text_field("stream", STRING | FAST);
        let opts = TextOptions::default().set_indexing_options(
            TextFieldIndexing::default()
                .set_tokenizer("raw")
                .set_index_option(IndexRecordOption::WithFreqsAndPositions),
        );
        let title = s.add_text_field("title", opts.clone());
        let body = s.add_text_field("body", opts);
        let tag = s.add_text_field("tag", STRING);
        let file = s.add_text_field("file", STORED);
        let offset = s.add_u64_field("offset", STORED);
        let length = s.add_u64_field("length", STORED);
        let index = Index::open_or_create(MmapDirectory::open(path)?, s.build())?;
        let writer = index.writer_with_num_threads(1, 20_000_000)?;
        let reader = index
            .reader_builder()
            .reload_policy(ReloadPolicy::Manual)
            .try_into()?;
        Ok(Self {
            root: path.parent().context("missing Ledger directory")?.into(),
            writer,
            reader,
            key,
            stream,
            title,
            body,
            tag,
            file,
            offset,
            length,
        })
    }
    pub fn lookup(&self, stream: Uuid, id: &str) -> Result<Option<(Uuid, Span)>> {
        self.snapshot().lookup(stream, id)
    }
    pub fn put(
        &mut self,
        stream: Uuid,
        id: &str,
        location: (Uuid, Span),
        fields: crate::SearchFields,
    ) -> Result<()> {
        let key = format!("{stream}/{id}");
        self.writer
            .delete_term(Term::from_field_text(self.key, &key));
        let mut doc = TantivyDocument::default();
        doc.add_text(self.key, key);
        if !id.is_empty() {
            doc.add_text(self.stream, stream.to_string());
        }
        let crate::SearchFields { title, body, tags } = fields;
        for tag in tags {
            doc.add_text(self.tag, tag);
        }
        if !title.is_empty() {
            doc.add_pre_tokenized_text(self.title, pretokenize(title));
        }
        if !body.is_empty() {
            doc.add_pre_tokenized_text(self.body, pretokenize(body));
        }
        let (file, span) = location;
        doc.add_text(self.file, file.to_string());
        doc.add_u64(self.offset, span.offset);
        doc.add_u64(self.length, span.length);
        self.writer.add_document(doc)?;
        Ok(())
    }
    pub fn keys(&self, stream: Uuid, prefix: &str) -> Result<Vec<String>> {
        self.snapshot().keys(stream, prefix)
    }
    pub fn commit(&mut self) -> Result<()> {
        self.writer.commit()?;
        self.reader.reload()?;
        Ok(())
    }
    pub fn snapshot(&self) -> Snapshot {
        Snapshot {
            streams: Vec::new(),
            root: self.root.clone(),
            file: self.file,
            offset: self.offset,
            length: self.length,
            reader: self.reader.searcher(),
            key: self.key,
            title: self.title,
            body: self.body,
        }
    }
}

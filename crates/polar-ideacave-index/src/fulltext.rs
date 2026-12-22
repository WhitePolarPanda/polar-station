//! Search-mode tokenization and title/body term scoring shared by both schemas.
use jieba_rs::{Jieba, TokenizeMode};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, OnceLock,
    },
};
use tantivy::{
    collector::TopDocs,
    query::{BooleanQuery, BoostQuery, Occur, Query, TermQuery},
    schema::{Field, IndexRecordOption, TantivyDocument, Value},
    tokenizer::{PreTokenizedString, Token},
    Term,
};

fn dictionary() -> &'static Jieba {
    static JIEBA: OnceLock<Jieba> = OnceLock::new();
    JIEBA.get_or_init(|| {
        Jieba::new()
    })
}
pub fn tokens(text: &str) -> Vec<Token> {
    let mut parts: BTreeSet<(usize, usize, String)> = dictionary()
        .tokenize(text, TokenizeMode::Search, false)
        .into_iter()
        .filter(|t| t.word.chars().any(char::is_alphanumeric))
        .map(|t| (t.byte_start, t.byte_end, t.word.to_lowercase()))
        .collect();
    // Preserve module paths such as polar-cas-runtime in addition to Jieba words.
    let mut start = None;
    for (i, c) in text
        .char_indices()
        .chain(std::iter::once((text.len(), ' ')))
    {
        if c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | '/') {
            start.get_or_insert(i);
        } else if let Some(from) = start.take() {
            if text[from..i].chars().any(char::is_alphanumeric) {
                parts.insert((from, i, text[from..i].to_lowercase()));
            }
        }
    }
    parts
        .into_iter()
        .enumerate()
        .map(|(position, (offset_from, offset_to, text))| Token {
            offset_from,
            offset_to,
            position,
            text,
            position_length: 1,
        })
        .collect()
}
pub fn terms(text: &str) -> BTreeSet<String> {
    // Browsing has no fulltext terms. Do not initialize the dictionary for it.
    if text.trim().is_empty() {
        return BTreeSet::new();
    }
    tokens(text).into_iter().map(|t| t.text).collect()
}
pub fn pretokenize(text: String) -> PreTokenizedString {
    let tokens = tokens(&text);
    PreTokenizedString { text, tokens }
}

pub fn title_body_query(terms: BTreeSet<String>, title: Field, body: Field) -> BooleanQuery {
    let mut clauses: Vec<(Occur, Box<dyn Query>)> = vec![];
    for word in terms {
        for (f, boost) in [(title, 3.0), (body, 1.0)] {
            clauses.push((
                Occur::Should,
                Box::new(BoostQuery::new(
                    Box::new(TermQuery::new(
                        Term::from_field_text(f, &word),
                        IndexRecordOption::WithFreqs,
                    )),
                    boost,
                )),
            ));
        }
    }
    BooleanQuery::new(clauses)
}

/// A document's stable key must be both a stored string and a fast string field.
#[derive(Debug, thiserror::Error)]
pub enum StableHitError {
    #[error("invalid stable hit key")]
    InvalidKey,
    #[error(transparent)]
    Search(#[from] tantivy::TantivyError),
}

pub fn stable_hits(
    searcher: &tantivy::Searcher,
    query: &dyn Query,
    key: Field,
    limit: usize,
    offset: usize,
) -> Result<Vec<(String, f32)>, StableHitError> {
    let schema = searcher.schema();
    let key_name = schema.get_field_name(key);
    // Segment-local ordinals cannot order NodeRefs across append commits.
    // Compare the stable full key, without rewriting old segments/ranks.
    let columns = searcher
        .segment_readers()
        .iter()
        .map(|segment| {
            let column = segment
                .fast_fields()
                .str(key_name)?
                .ok_or(StableHitError::InvalidKey)?;
            Ok((segment.segment_id(), column))
        })
        .collect::<Result<BTreeMap<_, _>, StableHitError>>()?;
    let corrupt = Arc::new(AtomicBool::new(false));
    let failed = corrupt.clone();
    let collector = TopDocs::with_limit(limit).and_offset(offset).tweak_score(
        move |segment: &tantivy::SegmentReader| {
            let column = columns[&segment.segment_id()].clone();
            let failed = failed.clone();
            move |doc, score| {
                let mut key = String::new();
                let valid = column
                    .term_ords(doc)
                    .next()
                    .is_some_and(|ord| column.ord_to_str(ord, &mut key).unwrap_or(false));
                if !valid {
                    failed.store(true, Ordering::Relaxed);
                }
                (score, std::cmp::Reverse(key))
            }
        },
    );
    let hits = searcher.search(query, &collector)?;
    if corrupt.load(Ordering::Relaxed) {
        return Err(StableHitError::InvalidKey);
    }
    hits.into_iter()
        .map(|((score, _), address)| {
            let doc: TantivyDocument = searcher.doc(address)?;
            let key = doc
                .get_first(key)
                .and_then(|v| v.as_str())
                .ok_or(StableHitError::InvalidKey)?;
            Ok((key.to_owned(), score))
        })
        .collect()
}

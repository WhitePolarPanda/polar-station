//! Shared Rust text boundary matcher. Ghostty 332b2aef src/config/url.zig is
//! the behavioral baseline (MIT, Copyright 2024 Mitchell Hashimoto and Ghostty
//! contributors; license retained in the existing Ghostty third-party bundle).
//! Regex identifies word forms; a forward scan owns delimiters and whitespace.
use crate::{parse_source_reference, FileReference, ParsedFileReference, PathFlavor, TextRange};
use pulldown_cmark::{Event, Parser, Tag};
use regex::Regex;
use std::sync::OnceLock;

pub(crate) fn reference_at(
    text: &str,
    hit: usize,
    flavor: PathFlavor,
) -> Option<ParsedFileReference> {
    if hit >= text.len() || !text.is_char_boundary(hit) {
        return None;
    }
    for (event, range) in Parser::new(text).into_offset_iter() {
        if !range.contains(&hit) {
            continue;
        }
        let reference = match event {
            Event::Start(Tag::Link { dest_url, .. } | Tag::Image { dest_url, .. }) => {
                if dest_url.contains("://") && !dest_url.starts_with("file:") {
                    return None;
                }
                crate::file_text::parse_target(&dest_url, flavor, true)
            }
            Event::Code(value) if file_shaped(&value, flavor) => {
                parse_source_reference(&value, flavor)
            }
            _ => None,
        };
        if let Some(reference) = reference {
            return Some(ParsedFileReference {
                reference,
                range: TextRange {
                    start: range.start,
                    end: range.end,
                },
            });
        }
    }
    bare_at(text, hit, flavor)
}

pub(crate) struct DisplayedBasename {
    pub reference: FileReference,
    pub label: TextRange,
    pub target: TextRange,
    pub joined: bool,
}

/// A rendered link may show the filename followed by its parenthesized target.
/// Check the enclosing pair from the end so parentheses in filenames survive.
pub(crate) fn displayed_basename(
    logical: &crate::file_continuation::LogicalText,
    flavor: PathFlavor,
) -> Option<DisplayedBasename> {
    let before_close = logical.text.trim_end().strip_suffix(')')?;
    let mut depth = 0;
    let open = before_close.char_indices().rev().find_map(|(i, ch)| match ch {
        '(' if depth == 0 => Some(i),
        '(' => { depth -= 1; None }
        ')' => { depth += 1; None }
        _ => None,
    })?;
    let prefix = &before_close[..open];
    let label = prefix.trim();
    let joined = !prefix.ends_with(char::is_whitespace);
    if label.is_empty() || (joined && logical.hard_seams.binary_search(&open).is_err()) {
        return None;
    }
    let target = &before_close[open + 1..];
    let reference = parse_source_reference(target, flavor)?;
    let basename = match flavor {
        PathFlavor::Posix => reference.path.rsplit_once('/')?.1,
        PathFlavor::Windows => reference.path.rsplit_once(['/', '\\'])?.1,
    };
    if label != basename || !file_shaped(&reference.path, flavor) {
        return None;
    }
    let start = prefix.len() - prefix.trim_start().len();
    let label_range = TextRange { start, end: start + label.len() };
    let target_range = TextRange { start: open + 1, end: before_close.len() };
    Some(DisplayedBasename { reference, label: label_range, target: target_range, joined })
}

fn bare_at(text: &str, hit: usize, flavor: PathFlavor) -> Option<ParsedFileReference> {
    let mut cursor = 0;
    'tokens: while cursor < text.len() {
        let c = text[cursor..].chars().next()?;
        if matches!(c, '\'' | '"' | '`') {
            let after = cursor + c.len_utf8();
            if let Some(end) = text[after..].find(c).map(|i| after + i + c.len_utf8()) {
                if (cursor..end).contains(&hit) {
                    let reference = parse_source_reference(&text[cursor..end], flavor)?;
                    return file_shaped(&reference.path, flavor).then_some(ParsedFileReference {
                        reference,
                        range: TextRange { start: cursor, end },
                    });
                }
                cursor = end;
                continue;
            }
        }
        if boundary(c) {
            cursor += c.len_utf8();
            continue;
        }
        let begin = cursor;
        let mut depth = 0usize;
        while cursor < text.len() {
            let c = text[cursor..].chars().next()?;
            if c == '：'
                && fullwidth_path_label(&text[begin..cursor], &text[cursor + c.len_utf8()..], flavor)
            {
                // A word label can introduce a rooted path without whitespace.
                cursor += c.len_utf8();
                continue 'tokens;
            }
            if c == '(' {
                depth += 1;
            } else if c == ')' && depth > 0 {
                depth -= 1;
            } else if c == ' ' && space_continues(&text[begin..cursor], &text[cursor + 1..]) {
            } else if boundary(c) {
                break;
            }
            cursor += c.len_utf8();
        }
        // A URI is a single token, including its internal slash characters.
        let token = text[begin..cursor].trim_end_matches([',', '.', ';', '!', '?']);
        let end = begin + token.len();
        if (begin..end).contains(&hit) {
            let reference = parse_source_reference(token, flavor)?;
            if !file_shaped(&reference.path, flavor) {
                return None;
            }
            return Some(ParsedFileReference {
                reference,
                range: TextRange { start: begin, end },
            });
        }
    }
    None
}
// Share the label grammar between token matching and hard-row inference.
fn fullwidth_path_label(label: &str, suffix: &str, flavor: PathFlavor) -> bool {
    flavor == PathFlavor::Posix
        && !label.is_empty()
        && label.chars().all(|ch| ch.is_alphanumeric() || matches!(ch, '_' | '-'))
        && suffix.split_whitespace().next().is_some_and(|word| word.contains('/'))
}

pub(crate) fn starts_labeled_path(text: &str, flavor: PathFlavor) -> bool {
    let Some((label, suffix)) = text.split_once('：') else {
        return false;
    };
    let start = text.len() - suffix.trim_start().len();
    fullwidth_path_label(label, suffix, flavor)
        && reference_at(text, start, flavor).is_some_and(|found| found.range.start == start)
}

fn space_continues(prefix: &str, rest: &str) -> bool {
    if !prefix.contains(['/', '\\']) || prefix.contains("://") {
        return false;
    }
    // A complete file-like final component ends at unquoted whitespace.
    // Otherwise two neighboring references would become one path. Explicit
    // quotes still preserve arbitrary spaces, including dotted names.
    if prefix
        .rsplit(['/', '\\'])
        .next()
        .is_some_and(|name| name.contains('.'))
    {
        return false;
    }
    let next = rest
        .split(|c: char| c.is_whitespace() || matches!(c, ')' | ']' | '"' | '\'' | '`' | '<' | '>'))
        .next()
        .unwrap_or("");
    if next.is_empty()
        || next.contains("://")
        || next.starts_with(['/', '\\'])
        || next.starts_with("./")
        || next.starts_with("../")
    {
        return false;
    }
    // Ghostty's dotted path rule consumes another segment only when it looks
    // like a path segment, not ordinary following prose.
    next.contains(['/', '\\', '.'])
}
fn boundary(c: char) -> bool {
    c.is_whitespace()
        || matches!(
            c,
            '<' | '>' | '"' | '\'' | '`' | '[' | ']' | '(' | ')' | ',' | ';' | '│' | '。' | '，' | '（' | '）'
        )
}

pub(crate) fn bare_component(text: &str) -> bool {
    !text.is_empty()
        && text.chars().all(|c| !boundary(c) && !matches!(c, '/' | '\\' | ':'))
}

pub(crate) fn file_shaped(text: &str, flavor: PathFlavor) -> bool {
    if text.starts_with("file:") {
        return true;
    }
    if text.contains("://") || text.contains('@') && !text.contains(['/', '\\']) {
        return false;
    }
    if flavor == PathFlavor::Windows
        && (text.contains('\\') || text.as_bytes().get(1) == Some(&b':'))
    {
        return true;
    }
    static SHAPE: OnceLock<Regex> = OnceLock::new();
    let regex = SHAPE.get_or_init(|| Regex::new(r"(?x)^(?: / | \.{1,2}/ | ~/ | [\w_.+-]+/ | [\w+-][\w.()+-]*\.[\p{L}_] | \.[\p{L}_] | (?:README|LICENSE|Makefile|Dockerfile|Justfile|justfile)$ )").expect("static path shape"));
    if !regex.is_match(text) {
        return false;
    }
    let numeric = text.strip_prefix('v').unwrap_or(text);
    !numeric
        .split('.')
        .all(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()))
}

pub(crate) fn exact(text: &str, flavor: PathFlavor) -> Option<FileReference> {
    parse_source_reference(text, flavor)
}

/// A backwards page may defer a whole reference to the preceding page.
/// Bound lookbehind by one page and never return an empty first page.
pub fn file_page_start(text: &str, cut: usize, budget: usize) -> usize {
    if cut == 0 || cut >= text.len() || !text.is_char_boundary(cut) {
        return cut;
    }
    let mut start = cut.saturating_sub(budget);
    while !text.is_char_boundary(start) { start += 1; }
    let Some(found) = reference_at(&text[start..], cut - start, PathFlavor::Posix) else {
        return cut;
    };
    let range = found.range;
    let after = start + range.end;
    if start + range.start < cut && range.end - range.start <= budget
        && (after < text.len() || text.len() - cut < budget)
    {
        after
    } else {
        cut
    }
}

/// Return source spans only. The Host repeats recognition and verifies the
/// original message on activation. Work is bounded per 8 KiB conversation page.
pub fn file_hit_ranges(text: &str) -> Vec<TextRange> {
    let mut ranges = Vec::new();
    let mut end = 0;
    let mut probes = 0;
    for (hit, _) in text.match_indices(['/', '.', '[', '`', '~']) {
        if hit < end { continue; }
        if probes == 64 || ranges.len() == 32 { break; }
        probes += 1;
        if let Some(found) = reference_at(text, hit, PathFlavor::Posix) {
            if found.range.start >= end {
                end = found.range.end;
                ranges.push(found.range);
            }
        }
    }
    ranges
}



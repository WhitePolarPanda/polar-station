//! Reconstruct only the adjoining text around a hit. No path candidates or I/O.
mod table;

use crate::{DisplayRowBoundary, FileReference, PathFlavor, PathForm, SourcePath, TextRange};
use typed_path::{Utf8UnixPath, Utf8WindowsPath};

pub(crate) struct LogicalText {
    pub text: String,
    pub hit: usize,
    offsets: Vec<usize>,
    pub hard_seams: Vec<usize>,
    pub continued: bool,
    pub prompt_boundary_after_row: Option<usize>,
    pub first_row: usize,
    pub last_row: usize,
}
impl LogicalText {
    pub fn ranges(&self, range: TextRange) -> Vec<TextRange> {
        let mut result: Vec<TextRange> = Vec::new();
        for &offset in &self.offsets[range.start..range.end] {
            if let Some(last) = result.last_mut().filter(|r| r.end == offset) {
                last.end += 1;
            } else {
                result.push(TextRange {
                    start: offset,
                    end: offset + 1,
                });
            }
        }
        result
    }
}

struct Row<'a> {
    start: usize,
    text: &'a str,
    soft: bool,
}

// After a tmux redraw Ghostty can retain the old wrap flag. Only treat a
// gutter at a reported display boundary as a hard seam. Normal soft wraps,
// quoted names and spaces away from the seam must remain byte-for-byte intact.
fn padded_seam(left: &str, right: &str) -> bool {
    let token = left.trim_start_matches(' ');
    let indent = left.len() - token.len();
    indent >= 2
        && left.ends_with("  ")
        && right.starts_with(&left[..indent])
        && right[indent..].starts_with(|c: char| !c.is_whitespace())
        && token.contains(['/', '\\'])
        && !token.contains(['"', '\'', '`'])
        && !token.trim_end().contains(char::is_whitespace)
}

/// Preserve continuous soft wraps. Hard rows use adjoining reference
/// boundaries; no permutations of first/last rows and no original-message search.
pub(crate) fn reconstruct(
    text: &str,
    hit: usize,
    boundaries: &[DisplayRowBoundary],
    selection: bool,
    flavor: PathFlavor,
) -> Option<(LogicalText, Option<LogicalText>)> {
    let mut rows = Vec::new();
    let mut start = 0;
    let mut display_rows = boundaries.iter().peekable();
    for part in text.split_inclusive('\n') {
        let end = start + part.len();
        while let Some(edge) = display_rows.next_if(|edge| edge.end < end) {
            if edge.soft_wrap && padded_seam(&text[start..edge.end], &text[edge.end..end]) {
                rows.push(Row {
                    start,
                    text: &text[start..edge.end],
                    soft: false,
                });
                start = edge.end;
            }
        }
        let soft = display_rows
            .next_if(|edge| edge.end == end)
            .is_some_and(|edge| edge.soft_wrap);
        rows.push(Row {
            start,
            text: text[start..end].trim_end_matches(['\r', '\n']),
            soft,
        });
        start = end;
    }
    let clicked = rows
        .iter()
        .position(|r| r.start <= hit && hit < r.start + r.text.len())?;
    if selection {
        if rows
            .windows(2)
            .any(|pair| separate_files(pair[0].text, pair[1].text, flavor))
        {
            return None;
        }
        return Some((join_rows(&rows, hit, 0, rows.len() - 1, false)?, None));
    }
    table::isolate(&mut rows, clicked, hit)?;
    let mut joins = Vec::with_capacity(rows.len().saturating_sub(1));
    let mut prefix = rows[0].text.to_owned();
    for pair in rows.windows(2) {
        let join = boundary(&prefix, &pair[0], &pair[1], flavor);
        if matches!(join, RowJoin::Split) {
            prefix.clear();
        } else if !pair[0].soft {
            prefix.truncate(prefix.trim_end_matches([' ', '\t']).len());
        }
        prefix.push_str(if pair[0].soft {
            pair[1].text
        } else {
            pair[1].text.trim_start()
        });
        joins.push(join);
    }
    let (first, last) = extent(&joins, clicked, None);
    let compact = join_rows(&rows, hit, first, last, false);
    let spaced = (first..last)
        .any(|edge| {
            !rows[edge].soft
                && (edge_space(rows[edge].text, false) || edge_space(rows[edge + 1].text, true))
        })
        .then(|| join_rows(&rows, hit, first, last, true))
        .flatten();
    let Some(mut logical) = compact else {
        return Some((spaced?, None));
    };
    // Inspect the default span and its two boundaries, changing at most one edge.
    let edge = (first.saturating_sub(1)..=last)
        .filter(|&edge| {
            matches!(
                joins.get(edge),
                Some(RowJoin::Either { .. } | RowJoin::PossiblePrompt)
            )
        })
        .min_by_key(|&edge| rows[edge + 1].start.abs_diff(hit));
    let prompt_edge = edge.filter(|&index| matches!(joins[index], RowJoin::PossiblePrompt));
    logical.prompt_boundary_after_row = prompt_edge.map(|index| index + 1);
    let alternate = edge.and_then(|edge| {
        let (first, last) = extent(&joins, clicked, Some(edge));
        let mut reading = join_rows(&rows, hit, first, last, false)?;
        reading.prompt_boundary_after_row = logical.prompt_boundary_after_row;
        Some(reading)
    });
    let literal_space = (first..last).any(|edge| {
        !rows[edge].soft
            && (rows[edge].text.ends_with(' ')
                || rows[edge + 1]
                    .text
                    .strip_prefix(' ')
                    .is_some_and(|tail| !tail.starts_with(char::is_whitespace)))
    });
    Some((
        logical,
        if literal_space && prompt_edge.is_none() {
            spaced.or(alternate)
        } else {
            alternate.or(spaced)
        },
    ))
}

fn extent(joins: &[RowJoin], clicked: usize, flipped: Option<usize>) -> (usize, usize) {
    let connects = |edge| match joins[edge] {
        RowJoin::Split => false,
        RowJoin::Join => true,
        RowJoin::Either { join } => join != (flipped == Some(edge)),
        RowJoin::PossiblePrompt => flipped == Some(edge),
    };
    let (mut first, mut last) = (clicked, clicked);
    while first > 0 && connects(first - 1) {
        first -= 1;
    }
    while last < joins.len() && connects(last) {
        last += 1;
    }
    (first, last)
}

fn edge_space(text: &str, leading: bool) -> bool {
    let trimmed = if leading {
        text.trim_start_matches([' ', '\t'])
    } else {
        text.trim_end_matches([' ', '\t'])
    };
    text.len() > trimmed.len()
        && if leading {
            text.starts_with(' ')
        } else {
            text.ends_with(' ')
        }
}

fn join_rows(
    rows: &[Row<'_>],
    hit: usize,
    first: usize,
    last: usize,
    preserve_space: bool,
) -> Option<LogicalText> {
    let mut joined = String::new();
    let mut hard_seams = Vec::new();
    let mut offsets = Vec::new();
    for index in first..=last {
        let row = &rows[index];
        let mut part = row.text;
        // Only display-edge whitespace is removed. Preserve row-internal spaces,
        // and all spaces on a known soft wrap.
        if index > first && !rows[index - 1].soft {
            hard_seams.push(joined.len());
            let trimmed = part.trim_start_matches([' ', '\t']);
            let keep = usize::from(
                preserve_space
                    && !rows[index - 1].text.ends_with(' ')
                    && part[..part.len() - trimmed.len()].ends_with(' '),
            );
            part = &part[part.len() - trimmed.len() - keep..];
        }
        if index < last && !row.soft {
            let trimmed = part.trim_end_matches([' ', '\t']);
            let keep = usize::from(preserve_space && part[trimmed.len()..].starts_with(' '));
            part = &part[..trimmed.len() + keep];
        }
        let begin = part.as_ptr() as usize - row.text.as_ptr() as usize;
        joined.push_str(part);
        offsets.extend((0..part.len()).map(|i| row.start + begin + i));
    }
    let mapped_hit = offsets.iter().position(|&p| p == hit)?;
    Some(LogicalText {
        text: joined,
        hit: mapped_hit,
        offsets,
        hard_seams,
        continued: first != last,
        prompt_boundary_after_row: None,
        first_row: first + 1,
        last_row: last + 1,
    })
}

enum RowJoin {
    Split,
    Join,
    Either { join: bool },
    PossiblePrompt,
}

fn separate_files(left: &str, right: &str, flavor: PathFlavor) -> bool {
    let right = right.trim();
    let left = left.trim_end();
    let Some((end, _)) = left.char_indices().next_back() else {
        return false;
    };
    crate::file_matcher::reference_at(left, end, flavor)
        .is_some_and(|r| ends_with_file_name(&r.reference, flavor))
        && crate::file_matcher::reference_at(right, 0, flavor)
            .is_some_and(|r| ends_with_file_name(&r.reference, flavor))
}

fn boundary(prefix: &str, previous: &Row<'_>, next: &Row<'_>, flavor: PathFlavor) -> RowJoin {
    use RowJoin::{Either, Join, Split};
    if previous.soft {
        return Join;
    }
    let left = prefix.trim_end();
    let right = next.text.trim();
    if left.trim().is_empty()
        || (right.is_empty() && !next.soft)
        || (independent_row(right)
            && !(right.as_bytes()[0].is_ascii_digit() && left.ends_with('(')))
        || prompt(previous.text.trim())
    {
        return Split;
    }
    if possible_prompt(previous.text.trim()) || possible_prompt(right) {
        return RowJoin::PossiblePrompt;
    }
    let wrapper_starts = ['\'', '"', '`', '['];
    let wrapped = left.starts_with(wrapper_starts);
    let has_label = crate::file_matcher::starts_labeled_path(right, flavor);
    let starts_parenthesized_path = right.starts_with('(')
        && crate::file_matcher::reference_at(right, 1, flavor).is_some_and(|found| {
            found.range.start == 1 && found.reference.path.contains(['/', '\\'])
        });
    let right_reference = crate::file_matcher::reference_at(right, 0, flavor);
    let prose_tail = right.split_whitespace().nth(1).is_some();
    let join_bare = !wrapped
        && !prose_tail
        && right_reference.is_none()
        && !left.ends_with([']', '"', '\'', '`']);
    if join_bare && !has_label && !starts_parenthesized_path {
        return Join;
    }
    let left_reference = left
        .char_indices()
        .next_back()
        .and_then(|(last, _)| crate::file_matcher::reference_at(left, last, flavor));
    let left_file = left_reference
        .as_ref()
        .is_some_and(|r| ends_with_file_name(&r.reference, flavor));
    if !wrapped
        && left_file
        && (has_label
            || right_reference
                .as_ref()
                .is_some_and(|r| ends_with_file_name(&r.reference, flavor)))
    {
        return Split;
    }
    if starts_parenthesized_path
        && !left.trim_start().starts_with(wrapper_starts)
        && left_reference.is_none()
        && left.split_whitespace().nth(1).is_some()
        && left.matches('(').count() == left.matches(')').count()
    {
        // Keep the hard row break between prose and the new wrapped reference.
        return Split;
    }
    if join_bare {
        return Join;
    }
    if left_reference
        .as_ref()
        .is_some_and(|found| wrapped && found.range.start == 0)
        || (left_reference.is_none() && left.ends_with([']', '"', '\'', '`']))
    {
        return Split;
    }
    if let Some(right_start) = right_reference
        .as_ref()
        .and_then(|r| rooted_start(right, &r.reference, r.range.end, flavor))
    {
        if wrapped && left_reference.is_some() {
            return Join;
        }
        if matches!(right_start, RootedStart::Explicit)
            || left_reference
                .as_ref()
                .is_some_and(|found| ends_with_file_name(&found.reference, flavor))
        {
            return Split;
        }
        if left.matches('(').count() > left.matches(')').count() {
            return Join;
        }
        if previous.text.trim() != left.trim()
            && crate::file_matcher::bare_component(previous.text.trim())
            && !matches!(right_start, RootedStart::SlashComponent)
        {
            return Either { join: false };
        }
        if left_reference.is_some() {
            return Either { join: true };
        }
        if crate::file_matcher::bare_component(left.trim_start()) {
            return Either {
                join: matches!(right_start, RootedStart::SlashComponent),
            };
        }
        if right.split_whitespace().count() > 1 && left.split_whitespace().count() > 1 {
            return Either { join: true };
        }
        return Split;
    }
    // Ordinary multiword prose is a paragraph boundary. A filename can have
    // spaces, so a path-shaped trailing word remains part of the same chain.
    if !prose_tail {
        if right_reference.is_some()
            && left.split_whitespace().nth(1).is_some()
            && left_reference.is_none()
            && !left.contains(['(', '/', '\\'])
        {
            return Split;
        }
        return Join;
    }
    if right
        .split_whitespace()
        .next_back()
        .is_some_and(|word| word.contains(['/', '\\', '.']))
    {
        return Join;
    }
    let combined = format!("{left}{right}");
    let crossing = crate::file_matcher::reference_at(&combined, left.len(), flavor)
        .filter(|r| r.range.start < left.len() && r.range.end > left.len());
    let crosses_into_file = crossing.is_some_and(|r| {
        let tail = &combined[r.range.end..];
        left.matches('(').count() <= left.matches(')').count()
            || tail.starts_with(')')
            || !tail.contains(')')
    });
    if !crosses_into_file && !completes_parenthesized_reference(left, right, flavor) {
        return Split;
    }
    Join
}

fn ends_with_file_name(reference: &FileReference, flavor: PathFlavor) -> bool {
    let path = reference.path.as_str();
    if path.ends_with('/') || (flavor == PathFlavor::Windows && path.ends_with('\\')) {
        return false;
    }
    let name = match flavor {
        PathFlavor::Posix => Utf8UnixPath::new(path).file_name(),
        PathFlavor::Windows => Utf8WindowsPath::new(path).file_name(),
    };
    reference.location.is_some()
        || name.is_some_and(|name| crate::file_matcher::file_shaped(name, flavor))
}

enum RootedStart {
    Explicit,
    SlashComponent,
    SlashPath,
}

fn rooted_start(
    row: &str,
    reference: &FileReference,
    end: usize,
    flavor: PathFlavor,
) -> Option<RootedStart> {
    // A closing wrapper can belong to a reference started on an earlier row.
    if row[end..].starts_with([')', ']', '\'', '"', '`']) {
        return None;
    }
    let path = SourcePath {
        flavor,
        text: reference.path.clone(),
    };
    if path.form() != PathForm::Absolute {
        return None;
    }
    if flavor != PathFlavor::Posix || !row.starts_with('/') {
        return Some(RootedStart::Explicit);
    }
    if Utf8UnixPath::new(&path.text).components().count() <= 2 && !path.text.ends_with('/') {
        Some(RootedStart::SlashComponent)
    } else {
        Some(RootedStart::SlashPath)
    }
}

fn completes_parenthesized_reference(left: &str, right: &str, flavor: PathFlavor) -> bool {
    let mut depth = 0;
    let opening = left.char_indices().rev().find_map(|(index, c)| match c {
        ')' => {
            depth += 1;
            None
        }
        '(' if depth == 0 => Some(index),
        '(' => {
            depth -= 1;
            None
        }
        _ => None,
    });
    let Some(opening) = opening else { return false };
    let prefix = &left[opening + 1..];
    if prefix.is_empty() {
        return false;
    }
    depth = 0;
    let closing = right.char_indices().find_map(|(index, c)| match c {
        '(' => {
            depth += 1;
            None
        }
        ')' if depth == 0 => Some(index),
        ')' => {
            depth -= 1;
            None
        }
        _ => None,
    });
    let Some(closing) = closing.filter(|index| *index > 0) else {
        return false;
    };
    let joined = format!("{prefix}{}", &right[..closing]);
    crate::file_matcher::reference_at(&joined, 0, flavor)
        .is_some_and(|found| found.range.end == joined.len())
}
fn independent_row(text: &str) -> bool {
    if prompt(text)
        || text.starts_with(['•', '│', '>'])
        || text.starts_with("# ")
        || text.starts_with("- ")
        || text.starts_with("* ")
        || text.starts_with("$ ")
    {
        return true;
    }
    let digits = text.bytes().take_while(u8::is_ascii_digit).count();
    digits > 0 && (text[digits..].starts_with(". ") || text[digits..].starts_with(") "))
}

fn possible_prompt(text: &str) -> bool {
    text.len() > 1 && text.ends_with(['$', '#', '%']) && !text.contains(char::is_whitespace)
}

fn prompt(text: &str) -> bool {
    matches!(text, "$" | "#" | "%" | ">")
}

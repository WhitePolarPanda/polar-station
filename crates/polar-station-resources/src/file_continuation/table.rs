//! Ruled terminal tables wrap each cell independently. At an open edge,
//! require data on both sides of each gutter to corroborate the remaining ruler.
use super::Row;
use std::ops::Range;
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

fn ruler(text: &str) -> Option<Vec<Range<usize>>> {
    let mut runs = Vec::new();
    let mut start = None;
    for (column, ch) in text.chars().chain([' ']).enumerate() {
        match ch {
            '─' | '━' | '-' => {
                start.get_or_insert(column);
            }
            ' ' => {
                if let Some(first) = start.take() {
                    if column - first < 3 {
                        return None;
                    }
                    runs.push(first..column);
                }
            }
            _ => return None,
        }
    }
    (runs.len() >= 2).then(|| {
        runs.windows(2)
            .map(|pair| pair[0].end..pair[1].start)
            .collect()
    })
}

// Byte ranges stay relative to the original row. A row can end before its
// later cells. Reject ambiguous geometry (tabs or visible text in a gutter).
fn cells(text: &str, gutters: &[Range<usize>]) -> Option<Vec<Range<usize>>> {
    let mut spans = vec![text.len()..text.len(); gutters.len() + 1];
    let mut column = 0;
    let mut cell = 0;
    for (byte, glyph) in text.grapheme_indices(true) {
        if glyph.chars().any(char::is_control) {
            return None;
        }
        let end = column + glyph.width();
        while cell < gutters.len() && column >= gutters[cell].end {
            cell += 1;
        }
        if cell < gutters.len() && end > gutters[cell].start {
            if glyph != " " {
                return None;
            }
        } else {
            spans[cell].start = spans[cell].start.min(byte);
            spans[cell].end = byte + glyph.len();
        }
        column = end;
    }
    Some(spans)
}

pub(super) fn isolate(rows: &mut [Row<'_>], clicked: usize, hit: usize) -> Option<()> {
    if rows.len() < 3 {
        return Some(());
    }
    // A blank line or a clipped, solid ruler still bounds an entry even
    // though neither provides column positions.
    let boundary = |row: &Row<'_>| {
        let text = row.text.trim_matches(' ');
        text.is_empty()
            || (text.chars().take(3).count() == 3
                && text.chars().all(|ch| matches!(ch, '─' | '━' | '-' | ' ')))
    };
    if ruler(rows[clicked].text).is_some() {
        return None;
    }
    if boundary(&rows[clicked]) {
        return Some(());
    }
    let upper = rows[..clicked].iter().rposition(boundary);
    let lower = rows[clicked + 1..]
        .iter()
        .position(boundary)
        .map(|i| clicked + 1 + i);
    let top = upper.and_then(|i| ruler(rows[i].text));
    let bottom = lower.and_then(|i| ruler(rows[i].text));
    let one_ruler = top.is_none() || bottom.is_none();
    let gutters = match (top, bottom) {
        (Some(a), Some(b)) if a == b => a,
        (Some(a), None) | (None, Some(a)) => a,
        _ => return Some(()),
    };
    let first = upper.map_or(0, |i| i + 1);
    let end = lower.unwrap_or(rows.len());
    let entry = &rows[first..end];
    if rows[upper.unwrap_or(first)..end].iter().any(|row| row.soft) {
        return Some(());
    }
    let Some(spans) = entry
        .iter()
        .map(|row| cells(row.text, &gutters))
        .collect::<Option<Vec<_>>>()
    else {
        return Some(());
    };
    if one_ruler
        && !(0..gutters.len()).all(|col| {
            entry.iter().zip(&spans).any(|(row, spans)| {
                !row.text[spans[col].clone()].trim().is_empty()
                    && !row.text[spans[col + 1].clone()].trim().is_empty()
            })
        })
    {
        return Some(());
    }
    let local_hit = hit - rows[clicked].start;
    let cell = spans[clicked - first]
        .iter()
        .position(|span| span.contains(&local_hit))?;
    // Strip only the shared left padding; additional spaces can belong to a name.
    let padding = entry
        .iter()
        .zip(&spans)
        .map(|(row, spans)| &row.text[spans[cell].clone()])
        .filter(|part| !part.trim().is_empty())
        .map(|part| part.len() - part.trim_start_matches(' ').len())
        .min()
        .unwrap_or(0);
    for (i, row) in rows.iter_mut().enumerate() {
        if (first..end).contains(&i) {
            let bytes = &spans[i - first][cell];
            let part = &row.text[bytes.clone()];
            let skip = padding.min(part.len() - part.trim_start_matches(' ').len());
            row.start += bytes.start + skip;
            row.text = part[skip..].trim_end_matches(' ');
        } else {
            row.text = "";
            row.soft = false;
        }
    }
    Some(())
}



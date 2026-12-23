//! Geometry policy shared by mobile Live and the two managed Ghostty clients.
//! Callers keep only these row facts, never a second screen or transcript.
const CONTROL: u8 = 1;
const PROMPT: u8 = 2;
const NONEMPTY: u8 = 4;
const LABELS: [&str; 7] = [
    "↓ Back to bottom · esc",
    "↓ Back to bottom",
    "↓ Bottom · esc",
    "↓ Bottom",
    "New activity · ↓ Back to bottom · esc",
    "New activity · ↓ Bottom",
    "New · ↓ Bottom",
];

pub fn classify(cells: &[u32]) -> u8 {
    let ink = |&c: &u32| c != 0 && c != 32;
    let Some(left) = cells.iter().position(ink) else {
        return 0;
    };
    if cells
        .iter()
        .take(4)
        .any(|&c| matches!(c, 0x203a | 0xbb | 33))
    {
        return NONEMPTY | PROMPT;
    }
    if !matches!(cells[left], 0x2193 | 78) {
        return NONEMPTY;
    }
    let end = cells.iter().rposition(ink).unwrap() + 1;
    if (left + end).abs_diff(cells.len()) > 2 {
        return NONEMPTY;
    }
    let mut space = false;
    let label = cells[left..end].iter().filter_map(move |&c| {
        let gap = !ink(&c);
        let skip = gap && space;
        space = gap;
        (!skip).then_some(if gap { 32 } else { c })
    });
    if LABELS
        .iter()
        .any(|text| label.clone().eq(text.chars().map(u32::from)))
    {
        NONEMPTY | CONTROL
    } else {
        NONEMPTY
    }
}

#[derive(Default, Debug, PartialEq, Eq)]
#[repr(C)]
pub struct Reading {
    pub footer: u16,
    pub prompt: u16,
    pub target: u16,
    pub delay_ms: u16,
}

/// Row facts are bottom first. Keep the return button itself in the viewport.
pub fn decide(
    tail: &[u8],
    rows: u16,
    current: u16,
    previous_prompt: u16,
    toward_bottom: bool,
    gesture: bool,
) -> Reading {
    let tail = &tail[..tail.len().min(17).min(usize::from(rows.div_ceil(2)))];
    let footer = tail
        .iter()
        .enumerate()
        .skip(2)
        .find(|(_, row)| **row & CONTROL != 0)
        .map_or(0, |(i, _)| i as u16);
    let prompt = tail
        .iter()
        .take(usize::from(if footer > 0 { footer } else { current }))
        .position(|row| row & PROMPT != 0)
        .map_or(0, |i| i as u16 + 1);
    let blank = tail.iter().all(|row| row & NONEMPTY == 0);
    // A short scroll can fit the transcript after enlargement. Wait for a
    // reversal or a changed prompt. Never resize on a partial terminal clear.
    let hold = blank
        || (footer == 0 && !toward_bottom && prompt != 0 && prompt == previous_prompt)
        || (gesture && !(footer == 0 && toward_bottom));
    Reading {
        footer,
        prompt,
        target: if hold { current } else { footer },
        delay_ms: 90,
    }
}



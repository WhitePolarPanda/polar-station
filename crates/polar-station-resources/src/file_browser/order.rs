use super::{BrowserEntry, BrowserEntryKind};
use serde::{Deserialize, Serialize};
use std::cmp::Ordering;

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DirectoryOrder {
    #[default]
    NameAsc,
    NameDesc,
    ModifiedDesc,
    ModifiedAsc,
    SizeDesc,
    SizeAsc,
    KindAsc,
    KindDesc,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DirectoryOrderChoice {
    pub id: DirectoryOrder,
    pub label: String,
}

impl DirectoryOrder {
    pub fn choices() -> Vec<DirectoryOrderChoice> {
        use DirectoryOrder::*;
        [
            (NameAsc, "Name ↑"),
            (NameDesc, "Name ↓"),
            (ModifiedDesc, "Newest first"),
            (ModifiedAsc, "Oldest first"),
            (SizeDesc, "Largest first"),
            (SizeAsc, "Smallest first"),
            (KindAsc, "Type ↑"),
            (KindDesc, "Type ↓"),
        ]
        .into_iter()
        .map(|(id, label)| DirectoryOrderChoice {
            id,
            label: label.into(),
        })
        .collect()
    }

    pub fn sort(self, rows: &mut [BrowserEntry]) {
        use DirectoryOrder::*;
        rows.sort_unstable_by(|a, b| {
            let folders = (b.kind == BrowserEntryKind::Directory)
                .cmp(&(a.kind == BrowserEntryKind::Directory));
            let names = || natural(&a.name, &b.name).then_with(|| a.name.cmp(&b.name));
            folders.then_with(|| {
                match self {
                    NameAsc => names(),
                    NameDesc => names().reverse(),
                    SizeDesc | SizeAsc => known(a.size, b.size, self == SizeDesc),
                    ModifiedDesc | ModifiedAsc => known(
                        a.modified_unix_seconds,
                        b.modified_unix_seconds,
                        self == ModifiedDesc,
                    ),
                    KindAsc => kind(a, b),
                    KindDesc => kind(b, a),
                }
                .then_with(names)
            })
        });
    }
}

fn known<T: Ord>(a: Option<T>, b: Option<T>, descending: bool) -> Ordering {
    match (a, b) {
        (Some(a), Some(b)) if descending => b.cmp(&a),
        (Some(a), Some(b)) => a.cmp(&b),
        (a, b) => b.is_some().cmp(&a.is_some()),
    }
}

fn kind(a: &BrowserEntry, b: &BrowserEntry) -> Ordering {
    fn key(entry: &BrowserEntry) -> (u8, &str) {
        match entry.kind {
            BrowserEntryKind::Directory => (0, ""),
            BrowserEntryKind::File => (
                1,
                std::path::Path::new(&entry.name)
                    .extension()
                    .and_then(|ext| ext.to_str())
                    .unwrap_or(""),
            ),
            BrowserEntryKind::Symlink => (2, ""),
            BrowserEntryKind::Other => (3, ""),
        }
    }
    let (ak, ae) = key(a);
    let (bk, be) = key(b);
    ak.cmp(&bk).then_with(|| natural(ae, be))
}

// Compare complete digit runs without a numeric conversion or per-comparison allocations.
fn natural(a: &str, b: &str) -> Ordering {
    fn number<'a>(bytes: &mut &'a [u8]) -> &'a [u8] {
        let end = bytes
            .iter()
            .position(|c| !c.is_ascii_digit())
            .unwrap_or(bytes.len());
        let (digits, rest) = bytes.split_at(end);
        *bytes = rest;
        &digits[digits
            .iter()
            .position(|&c| c != b'0')
            .unwrap_or(digits.len())..]
    }
    let (mut a, mut b) = (a.as_bytes(), b.as_bytes());
    while let (Some(&x), Some(&y)) = (a.first(), b.first()) {
        let order = if x.is_ascii_digit() && y.is_ascii_digit() {
            let (x, y) = (number(&mut a), number(&mut b));
            x.len().cmp(&y.len()).then_with(|| x.cmp(y))
        } else {
            a = &a[1..];
            b = &b[1..];
            x.to_ascii_lowercase().cmp(&y.to_ascii_lowercase())
        };
        if !order.is_eq() {
            return order;
        }
    }
    a.len().cmp(&b.len())
}



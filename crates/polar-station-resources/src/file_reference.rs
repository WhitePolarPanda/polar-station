//! Filesystem references, independent of file types and native text geometry.
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileReference {
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub location: Option<FileLocation>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub anchor: Option<MarkdownAnchor>,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MarkdownAnchor {
    pub section: String,
    pub literal_first: bool,
}
impl MarkdownAnchor {
    pub fn valid_for(&self, path: &str) -> bool {
        path.rsplit_once('.').is_some_and(|(_, ext)| {
            ext.eq_ignore_ascii_case("md") || ext.eq_ignore_ascii_case("markdown")
        }) && !self.section.is_empty()
            && self
                .section
                .chars()
                .all(|c| c.is_alphanumeric() || matches!(c, '-' | '_'))
    }
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileLocation {
    pub line: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub column: Option<u32>,
}

/// Explicit file-open intents may contain terminal display line breaks. This
/// never changes the terminal selection or the strict parser used for links.
pub fn parse_selected_file_reference(value: &str) -> Option<FileReference> {
    crate::recognize_file_input(
        &crate::FileReferenceInput::Selection { text: value.into() },
        crate::PathFlavor::Posix,
    )
    .ok()
    .map(|found| found.reference)
}

/// Decode one exact representation selected by the shared matcher or user.
/// URI authorities never select an execution target.
pub fn parse_file_reference(value: &str) -> Option<FileReference> {
    crate::parse_source_reference(value, crate::PathFlavor::Posix)
}
pub(crate) fn parse_file_reference_for_flavor(
    value: &str,
    flavor: crate::PathFlavor,
    markdown_target: bool,
) -> Option<FileReference> {
    if value.len() > 16384 || value.chars().any(char::is_control) {
        return None;
    }
    let mut value = value.trim();
    let literal = value.starts_with(['\'', '"']);
    if let Some(first) = value
        .chars()
        .next()
        .filter(|c| matches!(c, '\'' | '"' | '`'))
    {
        value = value.strip_prefix(first)?.strip_suffix(first)?;
    }
    if value.is_empty() {
        return None;
    }
    let mut anchor = None;
    let (path, location) = if value.starts_with("file:") {
        let uri = url::Url::parse(value).ok()?;
        if uri.scheme() != "file" || uri.query().is_some() {
            return None;
        }
        let path = percent_encoding::percent_decode_str(uri.path())
            .decode_utf8()
            .ok()?
            .into_owned();
        let location = if let Some(fragment) = uri.fragment() {
            let fragment = percent_encoding::percent_decode_str(fragment)
                .decode_utf8()
                .ok()?;
            let (position, section) = fragment_location(&path, &fragment, false)?;
            anchor = section;
            position
        } else {
            None
        };
        (path, location)
    } else {
        if value.contains("://") {
            return None;
        }
        let drive_only_colon = flavor == crate::PathFlavor::Windows
            && value.as_bytes().get(1) == Some(&b':')
            && value
                .as_bytes()
                .first()
                .is_some_and(u8::is_ascii_alphabetic)
            && !value[2..].contains(':');
        let (value, fragment) = if markdown_target {
            value
                .split_once('#')
                .map_or((value, None), |(p, f)| (p, Some(f)))
        } else {
            (value, None)
        };
        let decoded;
        let value = if markdown_target {
            decoded = percent_encoding::percent_decode_str(value)
                .decode_utf8()
                .ok()?;
            decoded.as_ref()
        } else {
            value
        };
        let (path, location) = if let Some(fragment) = fragment {
            let frag = percent_encoding::percent_decode_str(fragment)
                .decode_utf8()
                .ok()?;
            let (location, section) = fragment_location(value, &frag, false)?;
            anchor = section;
            (value, location)
        } else if literal {
            (value, None)
        } else {
            let (path, location) = if drive_only_colon && !value.contains('#') {
                (value, None)
            } else {
                split_location(value, !markdown_target)?
            };
            if location.is_none() && !markdown_target {
                if let Some((base, section)) = path.rsplit_once('#') {
                    let candidate = MarkdownAnchor {
                        section: section.into(),
                        literal_first: true,
                    };
                    if candidate.valid_for(base) {
                        anchor = Some(candidate);
                    }
                }
            }
            (
                if anchor.is_some() {
                    path.rsplit_once('#')?.0
                } else {
                    path
                },
                location,
            )
        };
        let path = path.to_owned();
        (path, location)
    };
    if path.is_empty() || path.chars().any(char::is_control) || path.contains("://") {
        return None;
    }
    // A leading URI scheme is not a filesystem path. Colons inside explicit
    // POSIX paths and quoted filenames remain literal.
    let drive_prefix = flavor == crate::PathFlavor::Windows
        && path.as_bytes().get(1) == Some(&b':')
        && path.as_bytes().first().is_some_and(u8::is_ascii_alphabetic);
    if !path.contains('/')
        && !path.contains('\\')
        && !literal
        && path.contains(':')
        && !drive_prefix
    {
        return None;
    }
    // Text boundaries belong to the shared matcher. An explicitly selected
    // filename may be extensionless or contain spaces; representation parsing
    // does not use a file-type whitelist.
    Some(FileReference {
        anchor,
        path,
        location,
    })
}

fn positive(value: &str) -> Option<u32> {
    let n = value.parse::<u32>().ok()?;
    (n > 0).then_some(n)
}
fn parse_anchor(value: &str) -> Option<FileLocation> {
    let value = value.strip_prefix('L')?;
    if let Some((line, column)) = value.split_once('C') {
        Some(FileLocation {
            line: positive(line)?,
            column: Some(positive(column)?),
        })
    } else {
        Some(FileLocation {
            line: positive(value)?,
            column: None,
        })
    }
}
fn fragment_location(
    path: &str,
    value: &str,
    literal_first: bool,
) -> Option<(Option<FileLocation>, Option<MarkdownAnchor>)> {
    if value.starts_with('L') && value.as_bytes().get(1).is_some_and(u8::is_ascii_digit) {
        return Some((Some(parse_anchor(value)?), None));
    }
    let anchor = MarkdownAnchor {
        section: value.into(),
        literal_first,
    };
    anchor.valid_for(path).then_some((None, Some(anchor)))
}

fn split_location(value: &str, allow_hash: bool) -> Option<(&str, Option<FileLocation>)> {
    if let Some((path, anchor)) = value.rsplit_once('#').filter(|_| allow_hash) {
        if anchor.starts_with('L') && anchor.as_bytes().get(1).is_some_and(u8::is_ascii_digit) {
            return Some((path, Some(parse_anchor(anchor)?)));
        }
    }
    if let Some((path, last)) = value.rsplit_once(':') {
        if !last.is_empty() && last.bytes().all(|v| v.is_ascii_digit()) {
            let n = positive(last)?;
            if let Some((path, line)) = path.rsplit_once(':') {
                if !line.is_empty() && line.bytes().all(|v| v.is_ascii_digit()) {
                    return Some((
                        path,
                        Some(FileLocation {
                            line: positive(line)?,
                            column: Some(n),
                        }),
                    ));
                }
            }
            return Some((
                path,
                Some(FileLocation {
                    line: n,
                    column: None,
                }),
            ));
        }
    }
    Some((value, None))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum OpenStrategy {
    #[default]
    SystemDefault,
    Reveal,
}
/// Optional exceptions to the OS association, not an admission whitelist.
pub struct FileTypeRule<'a> {
    pub extensions: &'a [&'a str],
    pub file_names: &'a [&'a str],
    pub strategy: OpenStrategy,
}
pub fn select_opener(reference: &FileReference, rules: &[FileTypeRule<'_>]) -> OpenStrategy {
    let path = std::path::Path::new(&reference.path);
    let name = path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or_default();
    let extension = path
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or_default();
    rules
        .iter()
        .find(|r| {
            r.file_names.contains(&name)
                || r.extensions
                    .iter()
                    .any(|s| s.eq_ignore_ascii_case(extension))
        })
        .map(|r| r.strategy)
        .unwrap_or_default()
}



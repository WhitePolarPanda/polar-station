use serde::Deserialize;

#[derive(Debug, Deserialize)]
pub struct SessionListInput<'a> {
    #[serde(borrow)]
    pub rows: Vec<SessionListEntry<'a>>,
    pub query: String,
    pub kind: String,
    pub host: String,
    pub project: String,
    #[serde(default)]
    pub status: String,
    pub sort: SessionListSort,
}

#[derive(Debug, Deserialize)]
pub struct SessionListEntry<'a> {
    pub title: std::borrow::Cow<'a, str>,
    pub identity: std::borrow::Cow<'a, str>,
    pub summary: Option<std::borrow::Cow<'a, str>>,
    pub kind: std::borrow::Cow<'a, str>,
    pub host: std::borrow::Cow<'a, str>,
    pub project: Option<std::borrow::Cow<'a, str>>,
    #[serde(default)]
    pub status: Option<std::borrow::Cow<'a, str>>,
    pub activity: Option<i64>,
    #[serde(default)]
    pub completed: Option<u64>,
    pub pane_order: Option<usize>,
}

#[derive(Clone, Copy, Debug, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SessionListSort {
    Default,
    Ascending,
    Descending,
    Recent,
    Completed,
}

/// Return source indices so native renderers retain their exact Session and Pane identities.
pub fn project_session_list(input: &SessionListInput<'_>) -> Vec<usize> {
    let query = input.query.trim().to_lowercase();
    let mut rows: Vec<_> = input
        .rows
        .iter()
        .enumerate()
        .filter(|(_, row)| {
            (input.kind.is_empty() || input.kind == row.kind)
                && (input.host.is_empty() || input.host == row.host)
                && (input.status.is_empty() || row.status.as_deref() == Some(input.status.as_str()))
                && match input.project.as_str() {
                    "" => true,
                    ":no-project" => row.project.as_deref().is_none_or(str::is_empty),
                    project => row.project.as_deref() == Some(project),
                }
                && (query.is_empty()
                    || [
                        Some(row.title.as_ref()),
                        Some(row.identity.as_ref()),
                        row.summary.as_deref(),
                    ]
                    .into_iter()
                    .flatten()
                    .any(|field| field.to_lowercase().contains(&query)))
        })
        .map(|(index, row)| (index, row, row.title.to_lowercase()))
        .collect();
    rows.sort_by(|a, b| match input.sort {
        SessionListSort::Default => {
            a.1.pane_order
                .unwrap_or(usize::MAX)
                .cmp(&b.1.pane_order.unwrap_or(usize::MAX))
        }
        SessionListSort::Ascending => a.2.cmp(&b.2),
        SessionListSort::Descending => b.2.cmp(&a.2),
        SessionListSort::Recent => b.1.activity.cmp(&a.1.activity),
        SessionListSort::Completed => b.1.completed.cmp(&a.1.completed),
    });
    rows.into_iter().map(|(index, _, _)| index).collect()
}



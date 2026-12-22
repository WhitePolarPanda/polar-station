//! One immutable user selection per explicit confirmation, in the classification transaction.
use super::*;
use crate::services::columbus::storage;
use polar_station_protocol::columbus::SavedResultEntry;
use polar_station_session::discovery::{RecommendedTopic, SessionDocument};
use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize)]
pub(super) struct SavedSelection {
    pub perspective: String,
    pub members: Vec<SavedMember>,
}

#[derive(Serialize, Deserialize)]
pub(super) struct SavedMember {
    pub source: SessionSource,
    pub title: String,
    pub host: String,
    pub memberships: Vec<RecommendedTopic>,
    pub input_id: Option<String>,
    pub reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub paraphrase: Option<String>,
}

impl ColumbusStore {
    pub async fn saved_results(&self, before: Option<(u64, Uuid)>) -> Result<ColumbusResult> {
        const PAGE: usize = 50;
        self.with_active_library(false, move |db| {
            let rows = match db {
                Some(db) => db.snapshot()?.saved_selections(before, PAGE + 1)?,
                None => Vec::new(),
            };
            let more = rows.len() > PAGE;
            let results = rows
                .into_iter()
                .take(PAGE)
                .map(|r| SavedResultEntry {
                    id: r.id,
                    saved_ms: r.saved_ms,
                    count: r.count,
                    title: r.title,
                })
                .collect();
            Ok(ColumbusResult::SavedResults { results, more })
        })
        .await
    }

    async fn selection_hits(&self, id: Uuid) -> Result<(String, Vec<SessionHit>)> {
        let selection: SavedSelection = self
            .with_active_library(false, move |db| {
                let mut origin = db
                    .context("Saved result not found")?
                    .snapshot()?
                    .origin(id)?;
                serde_json::from_value(origin["selection"].take()).context("Saved result not found")
            })
            .await?;
        self.access(move |_, archive| {
            let snapshot = archive.snapshot()?;
            let mut hits = Vec::with_capacity(selection.members.len());
            for member in selection.members {
                let doc = storage::snapshot_metadata(&snapshot, member.source.uuid())?
                    .unwrap_or_else(|| {
                        SessionDocument::new(member.source, member.title, member.host)
                    });
                let mut hit = doc.find("").context("Could not open saved session")?;
                hit.memberships = member.memberships;
                hit.topic = hit
                    .memberships
                    .first()
                    .map(|m| m.path.clone())
                    .unwrap_or_default();
                hit.reason = member.reason;
                hit.paraphrase = member.paraphrase;
                hit.input_id = member.input_id;
                hits.push(hit);
            }
            Ok((selection.perspective, hits))
        })
        .await
    }

    pub async fn open_saved_result(&self, id: Uuid, result_page: bool) -> Result<ColumbusResult> {
        let (perspective, hits) = self.selection_hits(id).await?;
        if result_page {
            return self
                .publish_page_ticket(self.build_result_page(hits, perspective).await?)
                .await;
        }
        self.result_explorer(hits, perspective).await
    }
}



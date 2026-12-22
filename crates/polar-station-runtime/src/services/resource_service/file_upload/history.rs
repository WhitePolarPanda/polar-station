//! A review binds the ordered snapshots to the complete set of downloads.
//! Only the last publication uses the existing notification outbox.
use super::*;
use polar_station_resources::HistoryUpload;
use polar_station_store_sqlite::FileDownloadRecord;
use std::collections::HashSet;

#[derive(Serialize, Deserialize)]
pub(super) struct Member {
    pub(super) group: String,
    pub(super) position: usize,
    pub(super) count: usize,
    pub(super) download_id: String,
    pub(super) original: String,
    #[serde(default)]
    pub(super) route: Option<super::attachments::Route>,
}

pub(in crate::services::resource_service) fn origin_key(
    session: &DownloadCodexSession,
) -> Option<String> {
    polar_station_session::codex_recipient(&session.owner_host_id,&session.endpoint_id,&session.session_id)
}

const CHANGED: &str =
    "The original download or Codex session changed. Refresh History and select the files again.";
const WRONG_SET: &str = "Use the complete original History selection in review order.";

impl ResourceService {
    async fn original_downloads(
        &self,
        ids: Vec<String>,
        origin: String,
    ) -> Result<Vec<FileDownloadRecord>, String> {
        let history = self.downloads.as_ref().ok_or(UNAVAILABLE)?.history.clone();
        tokio::task::spawn_blocking(move || {
            let mut records = Vec::new();
            let mut seen = HashSet::new();
            for id in ids {
                if !seen.insert(id.clone()) {
                    return Err(WRONG_SET);
                }
                let row = history.get(&id).map_err(|_| UNAVAILABLE)?.ok_or(CHANGED)?;
                let session = row.codex_session.as_ref().ok_or(CHANGED)?;
                if origin_key(session).as_ref() != Some(&origin)
                    || records.first().is_some_and(|first: &FileDownloadRecord| {
                        first.codex_session != row.codex_session
                    })
                {
                    return Err(CHANGED);
                }
                records.push(row);
            }
            if records.is_empty() {
                return Err(WRONG_SET);
            }
            Ok(records)
        })
        .await
        .map_err(|_| UNAVAILABLE)?
        .map_err(str::to_owned)
    }

    pub(in crate::services::resource_service) async fn prepare_history_send(
        &self,
        ids: Vec<String>,
        origin: String,
    ) -> Result<Vec<UploadReview>, String> {
        let records = self.original_downloads(ids, origin).await?;
        let group = polar_identity::generation::new_uuid_v7().to_string();
        let count = records.len();
        let mut reviews: Vec<UploadReview> = Vec::new();
        for (position, row) in records.into_iter().enumerate() {
            let original = row.remote_path.clone();
            let member = Member {
                group: group.clone(),
                position,
                count,
                download_id: row.download_id.clone(),
                original: original.clone(),
                route: None,
            };
            match self.prepare_record(row, Some(member)).await {
                Ok(review) => reviews.push(review),
                Err(error) => {
                    for review in reviews {
                        let _ = self.cancel_upload(review.id).await;
                    }
                    return Err(format!("{original} — {error}"));
                }
            }
        }
        Ok(reviews)
    }

    async fn check_history_review(
        &self,
        items: &[HistoryUpload],
        prompt: &str,
    ) -> Result<String, String> {
        let store = self.upload_store()?;
        let mut group = None;
        let mut origin = None;
        let mut files = Vec::new();
        let mut seen = HashSet::new();
        for (position, item) in items.iter().enumerate() {
            let (source, record) = lookup(&store, &item.id)?;
            let member = source.history.ok_or(WRONG_SET)?;
            if member.route.is_some() || position != member.position
                || member.count != items.len()
                || group.get_or_insert_with(|| member.group.clone()) != &member.group
            {
                return Err(WRONG_SET.into());
            }
            let session = DownloadCodexSession::from(source.session.ok_or(CHANGED)?);
            let key = origin_key(&session).ok_or(CHANGED)?;
            if origin.get_or_insert_with(|| key.clone()) != &key {
                return Err(CHANGED.into());
            }
            let dest = source.directory.child(&item.filename)?;
            if !seen.insert((dest.target_id.clone(), dest.path.clone())) {
                return Err(format!("Duplicate destination — {}", dest.path));
            }
            match record.phase.as_str() {
                "prepared" | "rejected" => {
                    if !source.snapshot.is_file() {
                        return Err(format!("{} — local snapshot missing.", member.original));
                    }
                }
                _ if confirmation(&record)?.destination != dest => {
                    return Err(format!(
                        "{} — cannot rename an upload already started.",
                        member.original
                    ))
                }
                _ => {}
            }
            files.push((
                member,
                session,
                source.account,
                source.system_identity,
                dest,
            ));
        }
        let records = self
            .original_downloads(
                files
                    .iter()
                    .map(|file| file.0.download_id.clone())
                    .collect(),
                origin.ok_or(WRONG_SET)?,
            )
            .await?;
        let mut text = prompt.trim().to_owned();
        for ((member, session, account, identity, dest), row) in files.into_iter().zip(records) {
            if row.codex_session.as_ref() != Some(&session)
                || row.remote_path != member.original
                || row.account != account
                || row.system_identity != identity
                || row.target_id != dest.target_id
            {
                return Err(CHANGED.into());
            }
            if !text.is_empty() {
                text.push_str("\n\n");
            }
            text.push_str(&format!(
                "Original file\n{}\nRevised copy\n{}",
                row.remote_path, dest.path
            ));
        }
        if text.len() > 16_384 {
            return Err("The prompt and file paths exceed the notification limit.".into());
        }
        Ok(text)
    }

    pub(in crate::services::resource_service) async fn confirm_history_send(
        &self,
        items: Vec<HistoryUpload>,
        prompt: String,
        codex: Option<NotificationControl>,
    ) -> Result<UploadStatus, String> {
        let first = items.first().ok_or(WRONG_SET)?;
        let (source, _) = lookup(&self.upload_store()?, &first.id)?;
        let text = if let Some(route) = source.history.and_then(|m| m.route) {
            self.check_attachment_review(&items, &prompt, codex.as_deref(), &route.key).await?
        } else {
            self.check_history_review(&items, &prompt).await?
        };
        if codex.is_none() || !cfg!(feature = "codex-control") {
            return Err("Original Codex session notifications are unavailable.".into());
        }
        let count = items.len();
        for (index, item) in items.into_iter().enumerate() {
            let last = index + 1 == count;
            let status = self
                .publish_copy(
                    item.id,
                    item.filename.clone(),
                    last.then(|| text.clone()),
                    codex.clone(),
                    true,
                    true,
                )
                .await
                .map_err(|reason| format!("{} — {reason}", item.filename))?;
            if status.phase != "published" {
                let reason = status.message.as_deref().unwrap_or(
                    "Check this file in Transfers. Retry the review after it has finished.",
                );
                return Err(format!("{} — {reason}", status.destination.path));
            }
            // A concurrent confirmation may have won the exclusive claim.
            if Path::new(&status.destination.path).file_name() != Some(item.filename.as_ref()) {
                return Err("Another review already chose a different filename.".into());
            }
            if last {
                return Ok(status);
            }
        }
        Err(WRONG_SET.into())
    }
}



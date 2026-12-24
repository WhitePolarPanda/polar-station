use super::*;
use anyhow::Context;
use polar_station_protocol::{mobile_wire::*, MobileCatalogResultV1, MobileSessionCatalogReadV1};
use tokio::sync::watch;

impl Reader {
    pub(in crate::mobile) fn register_feed(&self, owner: &Arc<Client>, token: usize) -> bool {
        let mut current = self.feed_token.lock().expect("Station feed token");
        if !Arc::ptr_eq(owner, &self.client) || self.alive().is_err() {
            return false;
        }
        *current = Some(token);
        true
    }

    pub(in crate::mobile) fn watch_request(
        &self,
        owner: &Arc<Client>,
        id: u64,
    ) -> Result<MobileFeedWatchV1> {
        self.alive()?;
        ensure!(Arc::ptr_eq(&self.client, owner), "Mismatched Browse reader");
        let cache = owner
            .reader_cache()
            .context("Missing Browse storage")?
            .lock()
            .expect("Station cache");
        let position = self.position.lock().expect("Station reader");
        let mut request = MobileFeedWatchV1 {
            subscription_id: id,
            visible: MobileFeedV1::None,
            constrained: false,
            extended: position.advanced,
            view: None,
            status_filter: None,
            inbox_since: None,
            since_cursor: None,
        };
        match self.source.operation {
            Operation::Sessions => {
                let query: MobileSessionCatalogReadV1 =
                    serde_json::from_value(self.source.params.clone())?;
                request.visible = MobileFeedV1::Sessions;
                request.since_cursor = if self.catalog() {
                    cache.catalog_cursor(&self.source.host)?
                } else {
                    position.sync.clone()
                };
                request.view = query.view;
                request.status_filter = query.status_filter;
            }
            Operation::Inbox if self.source.params.get("history").is_none() => {
                request.visible = MobileFeedV1::Inbox;
                request.inbox_since = cache.inbox_cursor(&self.source.host)?;
            }
            Operation::DesktopTabs => request.visible = MobileFeedV1::DesktopTabs,
            _ => anyhow::bail!("Invalid feed reader"),
        }
        Ok(request)
    }

    pub(in crate::mobile) fn check_grant(&self, ack: &MobileFeedWatchAckV1) -> Result<()> {
        self.alive()?;
        ensure!(
            self.client
                .pairing_offer
                .is_some_and(|offer| offer.to_string() == ack.grant_id),
            "grant_revoked: Browse grant changed"
        );
        let mut cache = self.client
            .reader_cache()
            .context("Missing Browse storage")?
            .lock()
            .expect("Station cache");
        self.alive()?;
        cache.bind_feeds(&self.source.host, &ack.grant_id, Some(ack.grant_revision))
    }

    pub(in crate::mobile) async fn commit_feed(
        &self,
        update: MobileFeedUpdateV1,
        owner: &watch::Receiver<Option<usize>>,
        cancel: &watch::Receiver<u64>,
        grant_revision: u64,
        epoch: std::sync::Weak<()>,
    ) -> Result<Value> {
        let _serial = self.serial.lock().await;
        ensure!(epoch.upgrade().is_some(), "cursor_expired: Browse replaced");
        self.alive()?;
        ensure!(
            !owner.has_changed()? && !cancel.has_changed()?,
            "Station request canceled"
        );
        let mut cache = self
            .client
            .reader_cache()
            .context("Missing Browse storage")?
            .lock()
            .expect("Station cache");
        let host = &self.source.host;
        self.alive()?;
        let offer = self.client.pairing_offer.context("Missing pairing")?;
        cache.verify_owner(host, &offer.to_string(), grant_revision)?;
        let mut position = self.position.lock().expect("Station reader");
        let page = match update {
            MobileFeedUpdateV1::Inbox { base, page }
                if self.source.operation == Operation::Inbox =>
            {
                ensure!(
                    page.cursor.is_some()
                        && (page.replace || base.is_some() && cache.inbox_cursor(host)? == base),
                    "cursor_expired: Inbox baseline"
                );
                cache.apply_inbox(host, page)?
            }
            MobileFeedUpdateV1::Sessions {
                base,
                host_label,
                page,
            } if self.source.operation == Operation::Sessions => {
                ensure!(
                    page.changes.len() <= 20
                        && page.changes.iter().all(|change| {
                            let valid = |l: &MobileSessionLocatorV1| {
                                l.host_node_id == *host && l.validate().is_ok()
                            };
                            match change {
                                MobileCatalogChangeV1::Upsert { session, replaces } => {
                                    valid(&session.locator) && replaces.as_ref().is_none_or(valid)
                                }
                                MobileCatalogChangeV1::Remove { locator } => valid(locator),
                            }
                        }),
                    "Invalid feed catalog"
                );
                if self.catalog() {
                    let mut result = cache.apply_network_page(
                        host,
                        MobileCatalogResultV1 {
                            host_node_id: host.clone(),
                            host_label,
                            page,
                        },
                        base.as_deref(),
                        true,
                    )?;
                    if result["catalog"].is_null() {
                        result["catalog"] = serde_json::to_value(cache.catalog(host)?)?;
                    }
                    result
                } else {
                    ensure!(
                        base.is_none() || position.sync == base,
                        "cursor_expired: Sessions baseline"
                    );
                    let raw = json!({"page":page,"host_label":host_label,"host_node_id":host});
                    if let Some(key) = self.source.operation.browse_key(&self.source.params) {
                        if base.is_none() {
                            cache.store_browse_page(host, &key, &raw)?;
                        }
                    }
                    position.next = self.following(&self.source.params, &raw);
                    let rows = position.project_sessions(page, base.is_some())?;
                    return Ok(json!({"page":rows,"has_more":position.next.is_some()}));
                }
            }
            _ => anyhow::bail!("Unexpected mobile feed"),
        };
        position.next = self.following(&self.source.params, &page);
        position.advanced = false;
        Ok(json!({"page":page,"has_more":position.next.is_some()}))
    }
}

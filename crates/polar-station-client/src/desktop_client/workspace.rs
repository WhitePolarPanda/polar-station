//! Observe only events drained from this connection's generation-fenced queue.
//! The index has no reference back to the transport or to native controls.
use super::DesktopClientEvent;
use polar_station_protocol::{
    ControlCenterResultV1 as ResultV1, HostApplicationMessage, LocalHostFrame, SessionFeedChangeV1,
};
use polar_station_workspace::pane_switcher::WorkspaceIndex;
use std::collections::HashMap;

#[derive(Default)]
pub struct WorkspaceFeed {
    pub index: WorkspaceIndex,
    generation: Option<u64>,
    host: Option<String>,
    control: Option<u64>,
    feed: Option<(String, u64)>,
}

impl WorkspaceFeed {
    pub(super) fn accept(&mut self, event: &DesktopClientEvent) {
        match event {
            DesktopClientEvent::Ready {
                generation,
                host_id,
                ..
            } => {
                // A registered client may resume the previous feed without a new snapshot.
                if self.host.as_ref() != Some(host_id) {
                    self.host = Some(host_id.clone());
                    self.feed = None;
                    self.index.clear_control();
                }
                self.generation = Some(*generation);
                self.control = None;
                self.index.invalidate();
            }
            DesktopClientEvent::Unavailable { .. } | DesktopClientEvent::Connecting { .. } => {
                self.generation = None
            }
            DesktopClientEvent::Frame { generation, frame }
                if self.generation == Some(*generation) =>
            {
                match frame.as_ref() {
                    LocalHostFrame::ApplicationResponse {
                        response: HostApplicationMessage::ControlCenterV1(response),
                    } => {
                        let p = match &response.result {
                            ResultV1::Projection { projection }
                            | ResultV1::IntentAccepted { projection }
                            | ResultV1::SessionCreated { projection, .. }
                            | ResultV1::SessionBatchCreated { projection, .. }
                            | ResultV1::Error {
                                projection: Some(projection),
                                ..
                            } => projection,
                            _ => return,
                        };
                        if self
                            .control
                            .is_some_and(|revision| revision > p.control_revision)
                        {
                            return;
                        }
                        self.index.control(p);
                        self.control = Some(p.control_revision);
                    }
                    LocalHostFrame::SessionFeedSnapshot { snapshot } => {
                        if self.feed.as_ref().is_some_and(|(epoch, r)| {
                            epoch == &snapshot.epoch && *r >= snapshot.revision
                        }) {
                            return;
                        }
                        self.feed = Some((snapshot.epoch.clone(), snapshot.revision));
                        self.index.invalidate();
                    }
                    LocalHostFrame::SessionFeedEvent { event } => {
                        let Some((epoch, revision)) = &mut self.feed else {
                            return;
                        };
                        if *epoch != event.epoch || event.revision <= *revision {
                            return;
                        }
                        if revision.checked_add(1) != Some(event.revision) {
                            // The regular Session observer owns snapshot recovery.
                            // Keep the last contiguous cursor. The existing observer can
                            // repair by replaying the missing events or sending a snapshot.
                            return;
                        }
                        *revision = event.revision;
                        for change in &event.changes {
                            let key = match change {
                                SessionFeedChangeV1::Upsert { session } => &session.key,
                                SessionFeedChangeV1::Remove { key } => key,
                            };
                            self.index.session_changed(
                                key.execution_target.as_str(),
                                &key.tmux_session_id,
                            );
                        }
                    }
                    _ => {}
                }
            }
            _ => {}
        }
    }
}

// An admitted edit owns its slot through delivery, including after stop.
// The load uses revision zero and must not be duplicated either.
#[derive(Default, Debug)]
pub struct LayoutAdmissions {
    sizes: HashMap<u64, usize>,
    bytes: usize,
}

impl LayoutAdmissions {
    pub fn reserve(&mut self, revision: u64, size: usize) -> bool {
        if self.sizes.len() >= 64
            || size > polar_station_workspace::LAYOUT_LIMIT - self.bytes
            || self.sizes.contains_key(&revision)
        {
            return false;
        }
        self.sizes.insert(revision, size);
        self.bytes += size;
        true
    }
    pub fn release(&mut self, revision: u64) {
        if let Some(size) = self.sizes.remove(&revision) {
            self.bytes -= size;
        }
    }
}





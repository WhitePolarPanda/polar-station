//! One display source per Session. Other attached views may take over only
//! after the current source leaves. The private PTY nonce is never serialized.
use super::*;
use polar_station_protocol::{
    SessionAttentionConfidenceV1, SessionMonitorHealthV1, SessionSummaryFreshnessV1,
};
use SessionAttentionStateV1 as State;

pub(in crate::services) enum ProgramChange {
    Attach(State),
    Report(State),
    Detach,
}

impl SessionRegistry {
    pub(in crate::services) async fn program_change(
        &self,
        key: &SessionKeyV1,
        transport: Option<&SshTransportGenerationV1>,
        nonce: u64,
        change: ProgramChange,
    ) -> Result<bool, ProtocolValidationError> {
        let owned = self.protocol_sessions.read().await;
        let mut registry = self.state.lock().await;
        let Some(session) = registry.sessions.get(key) else {
            return Ok(false);
        };
        if owned.contains(key)
            || session.lifecycle != SessionLifecycleV1::Ready
            || session.transport_generation.as_ref() != transport
        {
            return Ok(false);
        }
        match change {
            ProgramChange::Attach(state) => {
                let views = registry.program_views.entry(key.clone()).or_default();
                if views.iter().any(|(id, _)| *id == nonce) {
                    return Ok(false);
                }
                views.push((nonce, state));
                if views.len() > 1 {
                    return Ok(false);
                }
            }
            ProgramChange::Report(state) => {
                let Some(views) = registry.program_views.get_mut(key) else {
                    return Ok(false);
                };
                let Some(i) = views.iter().position(|(id, _)| *id == nonce) else {
                    return Ok(false);
                };
                views[i].1 = state;
                if i != 0 {
                    return Ok(false);
                }
            }
            ProgramChange::Detach => {
                let Some(views) = registry.program_views.get_mut(key) else {
                    return Ok(false);
                };
                let Some(i) = views.iter().position(|(id, _)| *id == nonce) else {
                    return Ok(false);
                };
                views.remove(i);
                if i != 0 {
                    return Ok(false);
                }
                if views.is_empty() {
                    registry.program_views.remove(key);
                }
            }
        }
        let next = registry
            .program_views
            .get(key)
            .and_then(|views| views.first())
            .map(|v| v.1);
        let session = &registry.sessions[key];
        let previous = session.attention.as_ref();
        if previous.is_some_and(|a| a.primary_source != SessionAttentionSourceV1::ProgramStatus)
            || previous.map(|a| a.state) == next
        {
            return Ok(false);
        }
        let mut updated = session.clone();
        updated.attention = next.map(|state| SessionAttentionProjectionV1 {
            execution_target_id: key.execution_target.to_string(),
            tmux_session_id: key.tmux_session_id.clone(),
            summary_revision: previous.map_or(1, |a| a.summary_revision.saturating_add(1)),
            state,
            primary_source: SessionAttentionSourceV1::ProgramStatus,
            confidence: SessionAttentionConfidenceV1::Direct,
            monitor_health: SessionMonitorHealthV1::Connected,
            freshness: SessionSummaryFreshnessV1::Unavailable,
            ..Default::default()
        });
        self.commit_feed_locked(
            &mut registry,
            vec![SessionFeedChangeV1::Upsert { session: updated }],
        )
    }
}



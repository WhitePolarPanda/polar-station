//! Only the paired Host can look up the current binding and original message.
use super::*;
use polar_station_protocol::mobile_file_wire::{
    MobileChatSourceV1, MobileFileReferenceV1, MobileFileResolutionV1,
};
use polar_station_resources::{file_hit_ranges, FileReferenceInput};
use polar_station_runtime::services::codex_control::CodexControlService;
use polar_station_session::ConversationPart;
use polar_station_runtime::services::resource_service::MobileReference;

/// Only byte offsets cross the wire. Hover/link styling must never probe a path.
pub(super) fn mark_file_hits(page: &mut Value) {
    let Some(parts) = page["parts"].as_array_mut() else {
        return;
    };
    let mut remaining = 64;
    for part in parts {
        if remaining == 0 {
            break;
        }
        if part["turn_id"].as_str().is_none() {
            continue;
        }
        let Some(text) = part["text"].as_str() else {
            continue;
        };
        let mut ranges = file_hit_ranges(text);
        ranges.truncate(remaining);
        if !ranges.is_empty() {
            remaining -= ranges.len();
            part["file_hits"] = json!(ranges);
        }
    }
}

// The same message can be split differently in thread and turn pagination.
// Compare contiguous bytes from the end, the order returned by the reader.
fn verify_fragment(
    input: &MobileFileReferenceV1,
    part: &ConversationPart,
    remaining: &mut usize,
) -> Result<(), ProtocolError> {
    if part.id != input.message_id || part.turn_id.as_deref() != Some(&input.turn_id) {
        return Ok(());
    }
    let base = input.offset as usize;
    let start = part.offset as usize;
    let end = base + *remaining;
    if start >= end {
        return Ok(());
    }
    let lower = base.max(start);
    let Some(bytes) = part.text.as_bytes().get(lower - start..end - start) else {
        return Err(changed_session());
    };
    if bytes != &input.text.as_bytes()[lower - base..*remaining] {
        return Err(changed_session());
    }
    *remaining = lower - base;
    Ok(())
}

enum ChatOrigin<'a> {
    Session {
        locator: &'a MobileSessionLocatorV1,
        original: TmuxSessionBinding,
        revision: u64,
        binding: polar_station_protocol::CodexBindingV1,
    },
    Notice {
        id: &'a str,
        origin: polar_station_inbox::CodexCompletionOrigin,
    },
}

impl MobileAccess {
    pub(super) async fn chat_reference(
        &self,
        state: &AppState,
        certificate: &str,
        grant: &ActiveMobileGrant,
        input: MobileFileReferenceV1,
    ) -> Result<MobileFileResolutionV1, ProtocolError> {
        let auth: MobileAuthorizationV1 =
            serde_json::from_str(&grant.authorization).map_err(|_| denied())?;
        if !auth.validate() {
            return Err(denied());
        }
        if input.text.len() > 8192
            || input.turn_id.is_empty()
            || input.turn_id.len() > 256
            || input.message_id.is_empty()
            || input.message_id.len() > 1024
            || !file_hit_ranges(&input.text)
                .iter()
                .any(|r| r.start == input.hit)
            || input
                .edit
                .as_ref()
                .is_some_and(|text| text.len() > 4096 || text.contains(['\r', '\n']))
        {
            return Err(ProtocolError::new(
                "invalid_reference",
                "Choose a complete file reference.",
                false,
            ));
        }
        let backend = Backend {
            state: state.clone(),
        };
        let source = match &input.source {
            MobileChatSourceV1::Session(locator) => {
                if locator.host_node_id != self.node_id
                    || !auth.read.contains(&locator.session_key.execution_target)
                {
                    return Err(denied());
                }
                let (entry, session, revision, _) = self.selected_session(state, locator).await?;
                let binding = backend.original_codex_binding(&entry).await?;
                if CodexControlService::conversation_revision(&binding)
                    .map_err(|_| changed_session())?
                    != input.revision
                {
                    return Err(changed_session());
                }
                ChatOrigin::Session {
                    locator,
                    original: session,
                    revision,
                    binding,
                }
            }
            MobileChatSourceV1::Notice(id) => {
                let (origin, _) = self.notice_origin(state, id, &auth).await?;
                ChatOrigin::Notice { id, origin }
            }
        };
        let codex = state.codex.as_ref().ok_or_else(unavailable)?;
        let mut before = None;
        let mut remaining = input.text.len();
        for _ in 0..16 {
            let page = match &source {
                ChatOrigin::Session { binding, .. } => codex
                    .read_conversation_turn(binding, &input.turn_id, before)
                    .await
                    .map_err(CodexControlService::conversation_read_error)?,
                ChatOrigin::Notice { origin, .. } => {
                    use polar_station_protocol::{CodexCommandV1, CodexResultV1};
                    let command = CodexCommandV1::ReadThreadPage {
                        endpoint_id: origin.endpoint_id.clone(),
                        thread_id: origin.thread_id.clone(),
                        turn_id: Some(input.turn_id.clone()),
                        before,
                        watch: false,
                    };
                    let CodexResultV1::ThreadPage { page } = codex
                        .end_rpc("mobile-notice-reader", &origin.owner_host_id, command)
                        .await
                        .map_err(|e| ProtocolError::new(e.code, e.message, true))?
                    else {
                        return Err(unavailable());
                    };
                    if page.revision
                        != CodexControlService::conversation_turn_revision(
                            &input.revision,
                            &input.turn_id,
                        )
                        .map_err(|_| changed_session())?
                    {
                        return Err(changed_session());
                    }
                    page
                }
            };
            for part in &page.parts {
                verify_fragment(&input, part, &mut remaining)?;
                if remaining == 0 {
                    break;
                }
            }
            if remaining == 0 || page.next.is_none() {
                break;
            }
            before = page.next;
        }
        if remaining != 0 {
            return Err(changed_session());
        }
        match &source {
            ChatOrigin::Session {
                locator,
                original,
                revision,
                binding,
            } => {
                let (current, active, current_revision, _) =
                    self.selected_session(state, locator).await?;
                if *original != active
                    || *revision != current_revision
                    || backend.original_codex_binding(&current).await? != *binding
                {
                    return Err(changed_session());
                }
            }
            ChatOrigin::Notice { id, origin } => {
                if self.notice_origin(state, id, &auth).await?.0 != *origin {
                    return Err(changed_session());
                }
            }
        }
        if self.mobile_grant(certificate).await? != *grant {
            return Err(revoked());
        }
        let occurrence = serde_json::to_vec(&(
            "chat", &input.source, &input.revision, &input.turn_id, &input.message_id,
            input.offset, &input.text, input.hit,
        )).map_err(|_| unavailable())?;
        let request = MobileReference::new(grant, &occurrence, input.edit, input.choice, input.accepted);
        let capture = FileReferenceInput::TerminalHit {
            text: input.text,
            hit: input.hit,
            rows: vec![],
        };
        let result = match source {
            ChatOrigin::Session {
                locator, binding, ..
            } => {
                state
                    .resources
                    .mobile_chat_reference(
                        codex,
                        &binding,
                        &locator.session_key,
                        &auth,
                        capture,
                        &request,
                    )
                    .await
            }
            ChatOrigin::Notice { origin, .. } => {
                state
                    .resources
                    .mobile_notice_reference(
                        codex,
                        &origin,
                        &auth,
                        capture,
                        &request,
                    )
                    .await
            }
        };
        Ok(
            result.unwrap_or_else(|failure| MobileFileResolutionV1::Failure {
                failure: Box::new(failure),
            }),
        )
    }
}

use polar_station_protocol::mobile_file_wire::{MobileLiveFileHitV1, MobileLiveFileResultV1};
use polar_station_resources::{recognize_file_capture, DisplayRowBoundary, PathFlavor};

fn live_capture(
    input: &MobileLiveFileHitV1,
) -> Result<Option<(FileReferenceInput, String)>, ProtocolError> {
    let bad = || {
        ProtocolError::new(
            "invalid_reference",
            "Tap a complete visible file path.",
            false,
        )
    };
    if input.hit >= input.text.len()
        || !input.text.is_char_boundary(input.hit)
        || input.hit > 2048
        || input.text.len() - input.hit > 2048
        || input.text.contains('\r')
        || input.text.lines().count() > 300
        || input
            .edit
            .as_ref()
            .is_some_and(|text| text.len() > 4096 || text.contains(['\r', '\n']))
        || input.choice.as_ref().is_some_and(|path| path.len() > 4096)
        || ((input.edit.is_some() || input.choice.is_some()) && input.revision.is_none())
    {
        return Err(bad());
    }
    let rows = input
        .text
        .match_indices('\n')
        .map(|(index, _)| DisplayRowBoundary {
            end: index + 1,
            soft_wrap: true,
        })
        .collect();
    let capture = FileReferenceInput::TerminalHit {
        text: input.text.clone(),
        hit: input.hit,
        rows,
    };
    let Ok(recognized) = recognize_file_capture(capture, PathFlavor::Posix) else {
        return Ok(None);
    };
    let FileReferenceInput::Recognized {
        recognized: hit, ..
    } = &recognized
    else {
        return Err(bad());
    };
    let original = hit
        .ranges
        .iter()
        .map(|span| span.slice(&input.text))
        .collect::<Option<Vec<_>>>()
        .ok_or_else(bad)?
        .join("");
    if original.is_empty() {
        return Ok(None);
    }
    Ok(Some((recognized, original)))
}

impl MobileAccess {
    pub(super) async fn live_reference(
        &self,
        state: &AppState,
        certificate: &str,
        grant: &ActiveMobileGrant,
        input: MobileLiveFileHitV1,
    ) -> Result<Option<MobileLiveFileResultV1>, ProtocolError> {
        let live = self
            .live_files
            .lock()
            .await
            .iter()
            .filter_map(Weak::upgrade)
            .find(|item| item.id == input.live_id)
            .ok_or_else(changed_session)?;
        let detail = &live.detail;
        let key = &detail.locator.session_key;
        let auth: MobileAuthorizationV1 =
            serde_json::from_str(&grant.authorization).map_err(|_| denied())?;
        if detail.grant_id != grant.grant_id
            || detail.grant_revision != grant.revision
            || !auth.validate()
            || !auth.read.contains(&key.execution_target)
            || detail.locator.host_node_id != self.node_id
        {
            return Err(denied());
        }
        let Some((capture, original)) = live_capture(&input)? else {
            return Ok(None);
        };
        let current =
            || input.offset != u64::MAX && live.offset.load(Ordering::Acquire) == input.offset;
        if !current() {
            return Err(ProtocolError::new(
                "frame_changed",
                "Live output changed. Tap the path again.",
                false,
            ));
        }
        let (entry, session, target_revision, epoch) =
            self.selected_session(state, &detail.locator).await?;
        if session != detail.session
            || target_revision != live.reference.target_revision
            || epoch != live.reference.host_epoch
        {
            return Err(changed_session());
        }
        let backend = Backend {
            state: state.clone(),
        };
        let (screen, cwd) = backend.panes().mobile_file_screen(&live.reference).await?;
        let mut rows = screen.split('\n').skip(input.row as usize);
        if !input.text.split('\n').all(|row| {
            rows.next()
                .is_some_and(|actual| actual.trim_end_matches(' ') == row.trim_end_matches(' '))
        }) {
            return Err(ProtocolError::new(
                "screen_changed",
                "The original line is no longer visible.",
                false,
            ));
        }
        let binding = if entry.kind == "codex_plane" {
            Some(backend.original_codex_binding(&entry).await?)
        } else {
            None
        };
        let revision = fingerprint(
            &serde_json::to_vec(&(
                input.live_id,
                input.offset,
                input.row,
                input.hit,
                &input.text,
                &binding,
                &cwd,
            ))
            .map_err(|_| unavailable())?,
        );
        if input
            .revision
            .as_ref()
            .is_some_and(|expected| expected != &revision)
            || !current()
        {
            return Err(changed_session());
        }
        if self.mobile_grant(certificate).await? != *grant {
            return Err(revoked());
        }
        // A Live tap may land anywhere in the same recognized path. Keep
        // frame validation strict, but scope learning to the occurrence.
        let FileReferenceInput::Recognized { recognized, .. } = &capture else {
            return Err(changed_session());
        };
        let occurrence = serde_json::to_vec(&(
            "live", input.live_id, input.offset, input.row, &input.text,
            &recognized.ranges, &binding, &cwd,
        )).map_err(|_| unavailable())?;
        let request = MobileReference::new(grant, &occurrence, input.edit, input.choice, input.accepted);
        let result = if let Some(binding) = binding {
            let codex = state.codex.as_ref().ok_or_else(unavailable)?;
            state
                .resources
                .mobile_chat_reference(
                    codex,
                    &binding,
                    key,
                    &auth,
                    capture,
                    &request,
                )
                .await
        } else {
            state
                .resources
                .mobile_shell_reference(
                    &auth,
                    &key.execution_target,
                    target_revision,
                    cwd,
                    capture,
                    &request,
                )
                .await
        };
        let resolution = result.unwrap_or_else(|failure| MobileFileResolutionV1::Failure {
            failure: Box::new(failure),
        });
        Ok(Some(MobileLiveFileResultV1 {
            original,
            revision,
            resolution,
        }))
    }
}



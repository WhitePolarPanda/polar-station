//! Invalidation only. GetSessionTabs still owns the native layout projection.
use super::{FrontendCapability, FrontendHub};
use crate::local_extensions::{LocalExtensionContext, LocalExtensionFuture, LocalExtensionHandler};
use polar_local_access_contract::{
    validate_stable_identifier, LocalExtensionOfferV1, ProtocolError,
};

pub(super) struct LayoutChanges(pub(super) FrontendHub);

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Layout {
    workspace_id: String,
    revision: u64,
}

impl LocalExtensionHandler for LayoutChanges {
    fn offer(&self) -> LocalExtensionOfferV1 {
        LocalExtensionOfferV1 {
            name: "polar.station.workspace-tabs".into(),
            version: 1,
            max_payload_bytes: 1024,
        }
    }

    fn request<'a>(
        &'a self,
        context: LocalExtensionContext,
        payload: serde_json::Value,
    ) -> LocalExtensionFuture<'a> {
        Box::pin(async move {
            let invalid =
                || ProtocolError::new("invalid_request", "Invalid desktop layout revision", false);
            let layout: Layout = serde_json::from_value(payload).map_err(|_| invalid())?;
            validate_stable_identifier(&layout.workspace_id, "workspace").map_err(|_| invalid())?;
            if layout.revision == 0 {
                return Err(invalid());
            }
            // Check and publish under the same registration lock as replacement.
            let registrations = self.0.registrations.lock().await;
            if !context.lifetime.is_live()
                || !registrations
                    .get(&context.frontend_id)
                    .is_some_and(|active| {
                        active.registration_id == context.registration_id
                            && active
                                .capabilities
                                .contains(&FrontendCapability::WorkspaceRelayV1)
                    })
            {
                return Err(ProtocolError::new(
                    "stale_registration",
                    "Inactive desktop relay",
                    false,
                ));
            }
            let next = Some((layout.workspace_id, layout.revision));
            self.0.tab_layout.send_if_modified(|value| {
                if *value == next {
                    return false;
                }
                *value = next;
                true
            });
            Ok(serde_json::json!({}))
        })
    }
}

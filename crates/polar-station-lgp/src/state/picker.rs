//! Chat selection defaults use configured route identity, never the last failed route.
use serde_json::Value;

pub(super) fn default_target(rows: &[Value]) -> Option<&str> {
    let mut local = rows
        .iter()
        .filter(|row| matches!(row["origin"].as_str(), Some("standalone" | "embedded")))
        .filter_map(|row| row["target_id"].as_str());
    if let Some(supervisor) = local.clone().find(|id| *id == "local-supervisor") {
        return Some(supervisor);
    }
    let first = local.next()?;
    local.next().is_none().then_some(first)
}

pub(super) fn empty_label(target: &str, status: &str, reason: &str) -> String {
    match status {
        "live" => "No messages yet".into(),
        "offline" | "unavailable" if !reason.is_empty() => format!("{target} · {reason}"),
        "binding" | "offline" => format!("Connecting to {target}…"),
        _ => "Loading messages…".into(),
    }
}



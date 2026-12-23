//! Version-one mobile Host messages. Wire requests contain no caller authority.

use crate::{ExecutionTarget, MobileSessionLocatorV1, ProtocolError};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use uuid::Uuid;

pub const MOBILE_VERSION: u16 = 7;
pub const MOBILE_WSS_PATH: &str = "/v1/station/mobile";
pub const MOBILE_WSS_SUBPROTOCOL: &str = "polar.station.mobile.v7";
pub const MOBILE_WSS_SERVICE: &str = "_polar-stn-mob._tcp.local.";
pub const MOBILE_PAIR_SERVICE: &str = "_polar-stn-pair._tcp.local.";
pub const MOBILE_SERVICE_PORT: u16 = 47821;
pub const MOBILE_ADDRESS_LIMIT: usize = 8;
pub const MOBILE_INBOX_PAGE_SIZE: usize = 20;
pub use polar_station_inbox::RETENTION_MS as NOTICE_RETENTION_MS;
pub const MOBILE_MAX_MESSAGE_BYTES: usize = 64 * 1024;
pub const MOBILE_MAX_PAIR_FRAME_BYTES: usize = 16 * 1024;
pub const MOBILE_KEYBOARD_METHOD: &str = "station.mobile.keyboard.pack";
pub const MOBILE_LIST_METHOD: &str = "station.mobile.sessions.list";
pub const MOBILE_ADDRESSES_METHOD: &str = "station.mobile.host.addresses";
pub const MOBILE_DESKTOP_TABS_METHOD: &str = "station.mobile.sessions.tabs";
pub const MOBILE_OPEN_METHOD: &str = "station.mobile.session.open";
pub const MOBILE_CONVERSATION_METHOD: &str = "station.mobile.session.conversation.read";
pub const MOBILE_DETAIL_CLOSE_METHOD: &str = "station.mobile.session.close";
pub const MOBILE_INBOX_METHOD: &str = "station.mobile.inbox.list";
pub const MOBILE_INBOX_DETAIL_METHOD: &str = "station.mobile.inbox.read";
pub const MOBILE_NOTICE_CONVERSATION_METHOD: &str = "station.mobile.inbox.conversation";
pub const MOBILE_NOTICE_TERMINAL_METHOD: &str = "station.mobile.inbox.terminal";
pub const MOBILE_NOTICE_RESUME_METHOD: &str = "station.mobile.inbox.resume";
pub const MOBILE_NOTICE_RECEIPT_METHOD: &str = "station.mobile.inbox.receipt";
pub const MOBILE_NOTICE_SEND_METHOD: &str = "station.mobile.inbox.send";
pub const MOBILE_SNAPSHOT_METHOD: &str = "station.mobile.terminal.snapshot";
pub const MOBILE_SAVED_SNAPSHOT_METHOD: &str = "station.mobile.terminal.saved_snapshot";
pub const MOBILE_TERMINAL_OPEN_METHOD: &str = "station.mobile.terminal.open";
pub const MOBILE_TERMINAL_CLOSE_METHOD: &str = "station.mobile.terminal.close";
pub const MOBILE_TERMINAL_RESIZE_METHOD: &str = "station.mobile.terminal.resize";
pub const MOBILE_TERMINAL_INPUT_METHOD: &str = "station.mobile.terminal.input";
pub const MOBILE_TERMINAL_HISTORY_METHOD: &str = "station.mobile.terminal.history";
pub const MOBILE_QUERY_ANSWER_METHOD: &str = "station.mobile.session.query.answer";
pub const MOBILE_SEND_METHOD: &str = "station.mobile.session.send";
pub const MOBILE_RECEIPT_METHOD: &str = "station.mobile.session.receipt";
pub const MOBILE_ACTIVATE_METHOD: &str = "pair.activate";
pub const MOBILE_OWNER_EXTENSION: &str = "polar.station.mobile.owner";
pub const MOBILE_TERMINAL_CHUNK: usize = 16 * 1024;

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct MobileConversationReadV1 {
    pub locator: MobileSessionLocatorV1,
    pub before: Option<polar_station_session::ConversationCursor>,
    pub if_fingerprint: Option<String>,
    pub turn_id: Option<String>,
    #[serde(default)]
    pub watch: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MobileNoticeActionV1 {
    pub id: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MobileNoticeConversationV1 {
    pub id: String,
    pub before: Option<polar_station_session::ConversationCursor>,
    pub if_fingerprint: Option<String>,
    #[serde(default)]
    pub watch: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MobileNoticeReceiptV1 {
    pub id: String,
    pub intent_id: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MobileNoticeSendV1 {
    pub id: String,
    pub intent_id: String,
    pub text: String,
}

/// On a watched head, a numeric part references the same part in the acknowledged cached head.
pub fn compact_conversation_head(head: &mut serde_json::Value, previous: &serde_json::Value, acknowledged: Option<&str>) {
    if acknowledged.is_none() || previous["fingerprint"].as_str() != acknowledged || head["revision"] != previous["revision"] {
        return;
    }
    let Some(old) = previous["parts"].as_array() else { return };
    if let Some(parts) = head["parts"].as_array_mut() {
        for part in parts {
            if let Some(index) = old.iter().position(|candidate| candidate == part) {
                *part = serde_json::json!(index);
            }
        }
    }
}

pub fn expand_conversation_head(head: &mut serde_json::Value, previous: Option<&serde_json::Value>) -> Option<()> {
    for part in head["parts"].as_array_mut()? {
        if let Some(index) = part.as_u64() {
            *part = previous?.get("parts")?.get(usize::try_from(index).ok()?)?.clone();
        }
    }
    Some(())
}



#[derive(Default, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct MobileInboxReadV1 {
    pub since: Option<String>,
    pub before: Option<MobileInboxPositionV1>,
    pub history: Option<String>,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct MobileInboxPositionV1 {
    pub token: String,
    pub created_at_ms: u64,
    pub id: String,
}

impl MobileInboxPositionV1 {
    fn authenticated(scope:&str, stamp:u64,id:&str)->Vec<u8>{
        serde_json::to_vec(&("polar-station-mobile/notices/v1",scope,stamp,id)).expect("notice position")
    }
    pub fn issue(key:&[u8;32],scope:&str,created_at_ms:u64,id:String)->Self{
        use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
        let tag=crate::crypto::hmac_sha256(key,&Self::authenticated(scope,created_at_ms,&id));
        Self{token:URL_SAFE_NO_PAD.encode(tag),created_at_ms,id}
    }
    pub fn matches_scope(&self,key:&[u8;32],scope:&str)->bool{
        use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
        self.token.len()==43 && self.id.len()<=768 && URL_SAFE_NO_PAD.decode(&self.token).is_ok_and(|tag|
            crate::crypto::verify_proof(key,&Self::authenticated(scope,self.created_at_ms,&self.id),&tag).is_ok())
    }
}



#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct MobileInboxItemV1 {
    /// Event identity survives terminal retirement and never grants access.
    pub execution_target_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_label: Option<String>,
    pub id: String,
    pub title: String,
    pub summary: String,
    pub created_at_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub locator: Option<MobileSessionLocatorV1>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub session_ended: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notice_count: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn_id: Option<String>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct MobileInboxPageV1 {
    pub items: Vec<MobileInboxItemV1>,
    pub removed: Vec<String>,
    pub next: Option<MobileInboxPositionV1>,
    pub cursor: Option<String>,
    pub replace: bool,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct MobileInboxDetailReadV1 {
    pub id: String,
    pub cursor: Option<crate::CodexCompletionReplyCursorV1>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct MobileInboxDetailV1 {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
    pub reply: Option<crate::CodexCompletionReplyPageV1>,
    pub reply_unavailable: bool,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MobileDesktopTabsReadV1 {
    pub cursor: Option<MobileDesktopTabCursorV1>,
}

#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MobileDesktopTabCursorV1 {
    pub workspace_id: String,
    pub revision: u64,
    pub offset: u32,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MobileDesktopTabPageV1 {
    pub workspace_title: String,
    pub tabs: Vec<MobileDesktopTabV1>,
    pub rows: Vec<crate::MobileStationSessionV1>,
    pub next: Option<MobileDesktopTabCursorV1>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MobileDesktopTabV1 {
    pub number: u32,
    pub title: String,
    pub current: bool,
    pub sessions: Vec<crate::SessionKeyV1>,
}

pub struct MobileTerminalOutput {
    pub subscription_id: u64,
    pub generation: u64,
    pub byte_offset: u64,
    pub bytes: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MobileAuthorizationV1 {
    pub read: BTreeSet<ExecutionTarget>,
    pub write: BTreeSet<ExecutionTarget>,
}

impl MobileAuthorizationV1 {
    pub fn validate(&self) -> bool {
        self.read.len() <= 128
            && self.write.is_subset(&self.read)
            && self.read.iter().all(|target| target.validate().is_ok())
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MobileRpcRequestV1 {
    pub version: u16,
    pub request_id: String,
    pub method: String,
    pub params: serde_json::Value,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MobileRpcResponseV1 {
    pub version: u16,
    pub request_id: String,
    #[serde(flatten)]
    pub payload: MobileRpcResultV1,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MobileRpcResultV1 {
    Result(serde_json::Value),
    Error(ProtocolError),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MobileSessionOpenV1 {
    pub locator: MobileSessionLocatorV1,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub screen: Option<MobileScreenReadV1>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resume: Option<Uuid>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct MobileSnapshotCursor {
    pub captured_at_ms: i64,
    pub capture_id: Uuid,
}

#[derive(Deserialize, Serialize)]
#[serde(tag = "mode", rename_all = "snake_case", deny_unknown_fields)]
pub enum MobileSavedSnapshotRead {
    Capture { locator: MobileSessionLocatorV1 },
    Open { locator: MobileSessionLocatorV1 },
    Latest { locator: MobileSessionLocatorV1 },
    /// Return the exact archived screen, or a fresh capture of the verified original terminal.
    /// A fresh capture has notice_fallback set and no historical notice_id.
    Notice { id: String },
    Adjacent { locator: MobileSessionLocatorV1, cursor: MobileSnapshotCursor, older: bool },
}

/// A retained screen uses an observed instance for raw tmux IDs and the
/// persistent Session key for managed Sessions. Host process epochs are
/// excluded so a saved screen survives a restart of the same Host.
pub fn saved_snapshot_scope(locator: &MobileSessionLocatorV1) -> serde_json::Result<String> {
    serde_json::to_string(&(&locator.session_key, locator.observed.as_ref().map(|observed| (
        observed.target_revision, &observed.server_generation, observed.session_created,
    ))))
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MobileScreenReadV1 {
    #[serde(default)]
    pub conversation_first: bool,
    #[serde(default)]
    pub conversation_only: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub if_revision: Option<String>,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MobileTerminalOpenV1 {
    pub size: crate::TerminalSizeV1,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MobileTerminalResizeV1 {
    pub subscription_id: u64,
    pub size: crate::TerminalSizeV1,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum MobileTerminalKeyV1 {
    Enter, Backspace, Escape, Tab, Up, Down, Left, Right, Control(char), Chord(String),
}

impl MobileTerminalKeyV1 {
    pub fn tmux_name(self) -> Option<String> {
        Some(match self {
            Self::Enter => "Enter".into(),
            Self::Backspace => "BSpace".into(),
            Self::Escape => "Escape".into(),
            Self::Tab => "Tab".into(),
            Self::Up => "Up".into(),
            Self::Down => "Down".into(),
            Self::Left => "Left".into(),
            Self::Right => "Right".into(),
            Self::Control(letter) if letter.is_ascii_lowercase() => format!("C-{letter}"),
            Self::Control(_) => return None,
            Self::Chord(value) => return terminal_chord(&value),
        })
    }
}

/// Map a closed vocabulary to tmux names. Never pass arbitrary command text.
pub fn terminal_chord(value: &str) -> Option<String> {
    let (prefix, base) = value.rsplit_once('+').unwrap_or(("", value));
    if prefix.is_empty() && value.contains('+') {
        return None;
    }
    let key = match (prefix, base) {
        ("Shift", "Tab") => "BTab",
        ("Shift", "Enter") => "S-Enter",
        ("Alt", "Enter") => "M-Enter",
        ("Alt", "Backspace") => "M-BSpace",
        ("", "PageUp") => "PPage",
        ("", "PageDown") => "NPage",
        ("", "Insert") => "IC",
        ("", "Delete") => "DC",
        ("", "Backspace") => "BSpace",
        ("", "Esc") => "Escape",
        (
            "",
            "Home" | "End" | "Space" | "Tab" | "F1" | "F2" | "F3" | "F4" | "F5" | "F6" | "F7"
            | "F8" | "F9" | "F10" | "F11" | "F12",
        ) => base,
        (_, "Up" | "Down" | "Left" | "Right") => {
            let modifier = match prefix {
                "" => "",
                "Shift" => "S-",
                "Alt" => "M-",
                "Ctrl" => "C-",
                "Ctrl+Shift" => "C-S-",
                "Alt+Shift" => "M-S-",
                "Ctrl+Alt" => "C-M-",
                _ => return None,
            };
            return Some(format!("{modifier}{base}"));
        }
        ("Ctrl" | "Alt", _) if base.len() == 1 && base.as_bytes()[0].is_ascii_alphabetic() => {
            let modifier = if prefix == "Ctrl" { "C" } else { "M" };
            return Some(format!("{modifier}-{}", base.to_ascii_lowercase()));
        }
        _ => return None,
    };
    Some(key.to_owned())
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum MobileTerminalEventV1 {
    Text(String),
    Key(MobileTerminalKeyV1),
    Click { column: u16, row: u16, right: bool, drag_to: Option<(u16, u16)> },
    Scroll { steps: i8, column: u16, row: u16, mode: Option<MobileScrollMode> },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[repr(u8)]
pub enum MobileScrollMode {
    History = 0,
    SgrMouse = 1,
    PageKeys = 2,
}

impl MobileScrollMode {
    pub fn from_byte(value: u8) -> Option<Self> {
        match value { 0 => Some(Self::History), 1 => Some(Self::SgrMouse), 2 => Some(Self::PageKeys), _ => None }
    }
}

#[derive(Serialize)]
#[serde(rename_all = "snake_case")]
pub enum MobileTerminalInputResultV1 {
    Accepted,
    Application,
    ModeChanged(MobileScrollMode),
    History,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MobileTerminalInputV1 {
    pub subscription_id: u64,
    pub event: MobileTerminalEventV1,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MobileTerminalHistoryCursorV1 {
    pub offset: u32,
    pub anchor: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MobileQueryAnswerV1 {
    pub locator: MobileSessionLocatorV1,
    pub token: String,
    pub answers: std::collections::BTreeMap<String, String>,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MobileSubmitV1 {
    pub locator: MobileSessionLocatorV1,
    pub intent_id: String,
    pub text: String,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MobileSubmissionReceiptV1 {
    pub locator: MobileSessionLocatorV1,
    pub intent_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MobileActivationV1 {
    pub offer_id: Uuid,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MobilePairHelloV1 {
    pub version: u16,
    pub offer_id: Uuid,
    pub public_share: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MobilePairChallengeV1 {
    pub public_share: Vec<u8>,
    pub mac: Vec<u8>,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MobileDeviceApplicationV1 {
    pub device_node_id: String,
    pub device_name: String,
    pub csr_der: Vec<u8>,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MobilePairHostOfferV1 {
    pub host_node_id: String,
    pub station_host_id: String,
    pub host_name: String,
    pub server_name: String,
    pub service_port: u16,
    pub authority_pem: String,
    pub authorization: MobileAuthorizationV1,
    pub host_signature: String,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MobilePairInstallV1 {
    pub client_certificate_pem: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MobileNetworkV1 {
    LocalNetwork,
    Tailscale,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MobileAddressV1 {
    pub network: MobileNetworkV1,
    pub host: String,
    pub port: u16,
}

impl MobileAddressV1 {
    pub fn from_socket(address: std::net::SocketAddr) -> Self {
        let ip = address.ip();
        let network = match ip {
            std::net::IpAddr::V4(ip) if ip.octets()[0] == 100 && (64..=127).contains(&ip.octets()[1]) => MobileNetworkV1::Tailscale,
            std::net::IpAddr::V6(ip) if ip.segments()[..3] == [0xfd7a, 0x115c, 0xa1e0] => MobileNetworkV1::Tailscale,
            _ => MobileNetworkV1::LocalNetwork,
        };
        Self { network, host: ip.to_string(), port: address.port() }
    }

    pub fn validate(&self) -> bool {
        if self.port == 0 || self.host.len() > 253 {
            return false;
        }
        if let Ok(ip) = self.host.parse::<std::net::IpAddr>() {
            return !ip.is_unspecified() && !ip.is_multicast();
        }
        self.host.trim_end_matches('.').split('.').all(|label| {
            !label.is_empty() && label.len() <= 63
                && !label.starts_with('-') && !label.ends_with('-')
                && label.bytes().all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
        })
    }

    pub fn authority(&self) -> String {
        if self.host.contains(':') {
            format!("[{}]:{}", self.host, self.port)
        } else {
            format!("{}:{}", self.host, self.port)
        }
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub enum MobileOwnerRequestV1 {
    Begin {
        code: String,
    },
    BeginQr {
        invitation: String,
    },
    Status {
        offer_id: Uuid,
    },
    Wait {
        offer_id: Uuid,
        after: MobileOwnerStatusV1,
    },
    Decide {
        offer_id: Uuid,
        allow: bool,
    },
    Cancel {
        offer_id: Uuid,
    },
    Revoke {
        grant_id: Uuid,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case", deny_unknown_fields)]
pub enum MobileOwnerStatusV1 {
    Waiting {
        offer_id: Uuid,
        #[serde(default)]
        addresses: Vec<MobileAddressV1>,
        #[serde(default)]
        service_port: u16,
    },
    ApprovalRequired {
        offer_id: Uuid,
        device_name: String,
        device_node_id: String,
    },
    Approved {
        offer_id: Uuid,
    },
    Activated {
        offer_id: Uuid,
    },
    Denied {
        offer_id: Uuid,
    },
    Revoked,
}

impl MobilePairHostOfferV1 {
    pub fn consent_bytes(
        &self,
        offer_id: Uuid,
        channel_binding: &[u8; 32],
        application: &MobileDeviceApplicationV1,
        signer_role: &str,
    ) -> Result<Vec<u8>, serde_json::Error> {
        use sha2::{Digest, Sha256};
        let csr_digest = <[u8; 32]>::from(Sha256::digest(&application.csr_der));
        let authority_digest = <[u8; 32]>::from(Sha256::digest(self.authority_pem.as_bytes()));
        serde_json::to_vec(&(
            "polar-station-mobile/consent/v1",
            signer_role,
            offer_id,
            channel_binding,
            &self.host_node_id,
            &self.station_host_id,
            &self.host_name,
            &self.server_name,
            self.service_port,
            &application.device_node_id,
            &application.device_name,
            csr_digest,
            authority_digest,
            &self.authorization,
        ))
    }
}



/// Optional on mobile v7. Authority always comes from the activated WSS peer.
pub const MOBILE_FEEDS_METHOD: &str = "station.mobile.feeds.watch";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MobileFeedV1 {
    None,
    Inbox,
    Sessions,
    DesktopTabs,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MobileFeedWatchV1 {
    pub subscription_id: u64,
    pub visible: MobileFeedV1,
    pub constrained: bool,
    #[serde(default)]
    pub extended: bool,
    pub view: Option<crate::MobileCatalogViewV1>,
    pub status_filter: Option<String>,
    pub inbox_since: Option<String>,
    pub since_cursor: Option<String>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MobileFeedWatchAckV1 {
    pub subscription_id: u64,
    pub grant_id: String,
    pub grant_revision: u64,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MobileFeedEventV1 {
    pub version: u16,
    pub kind: String,
    pub subscription_id: u64,
    pub seq: u64,
    pub feed: MobileFeedV1,
    pub update: MobileFeedUpdateV1,
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum MobileFeedUpdateV1 {
    Inbox { base: Option<String>, page: MobileInboxPageV1 },
    Sessions { base: Option<String>, host_label: String, page: crate::MobileCatalogPageV1 },
    Resync,
}

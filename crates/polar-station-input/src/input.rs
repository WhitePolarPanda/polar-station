//! One native dispatch envelope, retaining the existing content wire format.
use crate::generic::{Destination, GenericView, Lease};
use serde::{Deserialize, Serialize};

#[derive(Deserialize)]
#[serde(untagged)]
pub enum Input {
    Generic(GenericInput),
    Content(polar_station_lgp::Input),
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum GenericInput {
    InputAction { window_id: String, pane_id: String, action: crate::actions::InputAction },
    ReferenceCollection { enabled:bool },
    DictatedInput { lease:Lease, source:crate::learning::Refinement, text:String },
    RefinedInput { lease:Lease, original:String, text:String, english:bool },
    LearningStored { intent:String, success:bool },
    SelectTerminal {
        window_id: String,
        pane_id: String,
        target_id: String,
        session_id: String,
    },
    SeedFile {
        window_id: String,
        pane_id: String,
        lease: Lease,
    },
    FilePaths {
        draft_key: String,
        paths: Vec<String>,
    },
    SubmitFile {
        lease: Lease,
        route: Box<polar_station_protocol::FileRoute>,
    },
    SelectFile {
        window_id:String, pane_id:String, mode:crate::bottom_bar::Mode,
        #[serde(default)] host:String, #[serde(default)] recipient:Option<String>,
        #[serde(default)] target:Option<String>, #[serde(default)] origin:Option<String>,
        #[serde(default)] title:String,
    },
    SelectNonInput { window_id:String, pane_id:String, #[serde(default)] file_origin:Option<String> },
    SessionCompleted {
        request_id: String,
        #[serde(default)]
        value: Option<serde_json::Value>,
        #[serde(default)]
        error: Option<String>,
    },
    QuoteSelection {
        lease: Lease,
        text: String,
    },
    RefreshInput {
        lease: Lease,
    },
    SubmitInput {
        lease: Lease,
        press_enter: bool,
    },
    SnapshotStored {
        revision: u64,
        success: bool,
    },
    ObserveInput {
        window_id: String,
        pane_id: String,
        draft_key: String,
        destination: Destination,
    },
    EditInput {
        lease: Lease,
        text: String,
    },
    RecoverSend {
        lease: Lease,
        intent: String,
    },
}

#[derive(Serialize)]
#[serde(untagged)]
pub enum Effect {
    Generic(GenericEffect),
    Content(Box<polar_station_lgp::Effect>),
}

#[derive(Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum GenericEffect {
    CopySendText { window_id: String, text: String },
    LearnRefine { sample:crate::learning::LearningSample },
    InsertText {
        lease: Lease,
        text: String,
    },
    SessionRequest {
        request: Box<polar_station_session::InputJob>,
    },
    InputBar {
        view: Box<GenericView>,
    },
}

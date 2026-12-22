//! Columbus issues independent read-only turns on explicit search requests.
use super::ColumbusStore;
use crate::services::codex_control::CodexControlService;
use anyhow::{anyhow, ensure, Context, Result};
use polar_inhouse_backend_codex::client::{
    connect_unix, structured_turn_with_usage, SessionRequests, TokenUsageBreakdown,
};
use polar_station_session::discovery::{CollectedInput, SessionDocument};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::time::Duration;

const MODEL: &str = "gpt-6.1-terra";
impl ColumbusStore {
    pub(in crate::services) async fn collect_item(
        &self,
        mut doc: SessionDocument,
        params: &Value,
    ) -> Result<super::capture::Admission> {
        let item = &params["item"];
        if item["type"] != "userMessage" { return Ok(super::capture::Admission::Filtered); }
        let turn = params["turnId"].as_str().context("missing turn")?;
        let Some((id, _, text)) = crate::services::codex_conversation::message(params) else {
            return Ok(super::capture::Admission::Filtered);
        };
        doc.record_input(
            id,
            CollectedInput {
                choices: Vec::new(),
                turn: turn.into(),
                text,
                time_ms: params["completedAtMs"].as_i64().or_else(|| {
                    std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .ok()
                        .and_then(|v| i64::try_from(v.as_millis()).ok())
                }),
            },
        )?;
        if !doc.inputs.is_empty() && !doc.path.as_deref().is_some_and(super::is_assistant_workdir) {
            doc.normalize_inputs();
            return self.capture.offer(doc);
        }
        Ok(super::capture::Admission::Filtered)
    }
}

#[derive(Serialize, Deserialize)]
struct Binding {
    endpoint: String,
    thread: String,
}

pub(super) async fn matches_assistant_binding(store: &ColumbusStore, endpoint: &str, thread: &str) -> bool {
    let path = store.directory.with_file_name("assistant.json");
    tokio::fs::read(path).await.ok()
        .and_then(|saved| serde_json::from_slice::<Binding>(&saved).ok())
        .is_some_and(|binding| binding.endpoint == endpoint && binding.thread == thread)
}

pub(super) async fn run_turn(
    service: &CodexControlService,
    instructions: &str,
    prompt: String,
    output_schema: Value,
) -> Result<(String, Option<TokenUsageBreakdown>)> {
    let store = service.columbus.get().context("Columbus unavailable")?;
    let endpoint_id = service
        .local_account_endpoint_id()
        .await
        .context("local Codex account endpoint unavailable")?;
    let endpoint = service
        .endpoint(&endpoint_id)
        .await
        .map_err(anyhow::Error::msg)?;
    let workdir = store.directory.with_file_name("assistant-work");
    run_on_socket(
        std::path::Path::new(endpoint.local_socket_path()),
        &workdir,
        instructions,
        prompt,
        output_schema,
    )
    .await
}

fn thread_params(workdir: &std::path::Path, instructions: &str) -> Value {
    json!({
        "model": MODEL, "ephemeral": true, "serviceName": "Columbus",
        "cwd": workdir, "sandbox": "read-only", "approvalPolicy": "never",
        "config": polar_inhouse_backend_codex::client::conversation_thread_config(),
        "baseInstructions": instructions,
        "developerInstructions": "Use the supplied JSON and return only the requested structure."
    })
}

pub(super) async fn run_on_socket(
    socket: &std::path::Path,
    workdir: &std::path::Path,
    instructions: &str,
    prompt: String,
    output_schema: Value,
) -> Result<(String, Option<TokenUsageBreakdown>)> {
    tokio::fs::create_dir_all(workdir).await?;
    let mut client = connect_unix(socket, "polar_columbus", vec![]).await?;
    let result = async {
        let response = SessionRequests::new(&client)
            .request(
                "thread/start",
                thread_params(workdir, instructions),
                Duration::from_secs(20),
            )
            .await
            .map_err(|error| anyhow!(error.code()))?;
        ensure!(response["model"] == MODEL, "Columbus requires {MODEL}");
        let thread = response["thread"]["id"]
            .as_str()
            .context("missing Columbus thread")?;
        tokio::time::timeout(
            Duration::from_secs(180),
            structured_turn_with_usage(&mut client, thread, prompt, output_schema),
        )
        .await?
    }
    .await;
    client.shutdown().await?;
    result
}



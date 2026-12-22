//! Run settings belong to the selected app server and its model provider.
use super::{
    codex_control::{CodexControlService, ControlResult},
    codex_endpoint::{CodexEndpoint, RpcFailure},
};
use polar_station_protocol::{CodexCatalogChoiceV1, CodexModelSelectionV1, CodexRunCatalogV1};
use polar_station_settings::CodexControlModeV1;
use reqwest::{redirect::Policy, Url};
use serde_json::{json, Value};
use std::{collections::BTreeSet, time::Duration};

const MAX_MODELS: usize = 1000;
const MAX_CATALOG_BYTES: usize = 1024 * 1024;
const READ_DEADLINE: Duration = Duration::from_secs(5);

impl CodexControlService {
    pub(super) async fn run_catalog(
        &self,
        endpoint: &str,
        client: &CodexEndpoint,
        provider: Option<&str>,
    ) -> ControlResult<CodexRunCatalogV1> {
        let providers = read_providers(client).await?;
        if let Some(provider) = provider {
            let (row, selection) = provider_row(&providers, Some(provider))?;
            let choices = self.provider_models(endpoint, client, row).await?;
            return Ok(CodexRunCatalogV1::Models {
                choices,
                selection: Some(selection),
            });
        }
        let default_id =
            catalog_id(&providers["defaultProviderId"]).ok_or("invalid_codex_catalog")?;
        let rows = providers["data"]
            .as_array()
            .ok_or("invalid_codex_catalog")?;
        Ok(CodexRunCatalogV1::Providers {
            default_id: default_id.into(),
            choices: catalog_choices(rows, "id", "name")?,
        })
    }

    pub(super) async fn check_run_model(
        &self,
        endpoint: &str,
        client: &CodexEndpoint,
        provider: Option<&str>,
        model: Option<&str>,
    ) -> ControlResult<()> {
        let providers = read_providers(client).await?;
        let (row, selection) = provider_row(&providers, provider)?;
        let Some(model) = model else {
            return match selection {
                CodexModelSelectionV1::ProviderDefault => Ok(()),
                CodexModelSelectionV1::Explicit => Err("codex_model_required"),
            };
        };
        let choices = self.provider_models(endpoint, client, row).await?;
        if !choices.iter().any(|choice| choice.id == model) {
            return Err("codex_model_not_in_catalog");
        }
        Ok(())
    }

    async fn provider_models(
        &self,
        endpoint: &str,
        client: &CodexEndpoint,
        row: &Value,
    ) -> ControlResult<Vec<CodexCatalogChoiceV1>> {
        if row["settings"]["type"] != "customGateway" {
            let provider = catalog_id(&row["id"]).ok_or("invalid_codex_catalog")?;
            return tokio::time::timeout(READ_DEADLINE, app_server_models(client, provider))
                .await
                .map_err(|_| "codex_model_catalog_unavailable")?;
        }
        if row.pointer("/settings/auth/mode").and_then(Value::as_str) != Some("none") {
            return Err("codex_gateway_catalog_unavailable");
        }
        let url = row["baseUrl"]
            .as_str()
            .and_then(loopback_models_url)
            .ok_or("codex_gateway_address_unsupported")?;
        let mode = self
            .config
            .read()
            .await
            .endpoints
            .iter()
            .find(|e| e.id == endpoint)
            .map(|e| e.control_mode);
        // Never resolve a forwarded App Server's loopback on the desktop.
        let read = async {
            match (mode, client.ssh_forward()) {
                (Some(CodexControlModeV1::Local), None) => gateway_models(url, None).await,
                (Some(CodexControlModeV1::SshDirect), Some(ssh)) => {
                    let address =
                        loopback_address(&url).ok_or("codex_gateway_address_unsupported")?;
                    let forward = ssh
                        .loopback_on_same_connection(address)
                        .await
                        .map_err(|_| "codex_gateway_ssh_unavailable")?;
                    let result = gateway_models(url, Some(forward.socket_path())).await;
                    if !client.connected() {
                        return Err("codex_gateway_ssh_unavailable");
                    }
                    result
                }
                _ => Err("codex_gateway_ssh_unavailable"),
            }
        };
        tokio::time::timeout(READ_DEADLINE, read)
            .await
            .map_err(|_| "codex_gateway_catalog_timeout")?
    }
}

pub(super) async fn read_providers(client: &CodexEndpoint) -> ControlResult<Value> {
    let read = client.request("modelProvider/list", json!({}));
    tokio::time::timeout(READ_DEADLINE, read)
        .await
        .map_err(|_| "codex_provider_catalog_unavailable")?
        .map_err(RpcFailure::code)
}

pub(super) fn provider_row<'a>(
    providers: &'a Value,
    id: Option<&str>,
) -> ControlResult<(&'a Value, CodexModelSelectionV1)> {
    let default = catalog_id(&providers["defaultProviderId"]).ok_or("invalid_codex_catalog")?;
    let id = id.unwrap_or(default);
    let row = providers["data"]
        .as_array()
        .ok_or("invalid_codex_catalog")?
        .iter()
        .find(|row| catalog_id(&row["id"]) == Some(id))
        .ok_or("codex_provider_not_in_catalog")?;
    let selection = match row.pointer("/settings/type").and_then(Value::as_str) {
        Some("openai" | "bedrock" | "gcp") if id == default => {
            CodexModelSelectionV1::ProviderDefault
        }
        Some("openai" | "bedrock" | "gcp" | "customGateway") => CodexModelSelectionV1::Explicit,
        _ => return Err("codex_provider_not_in_catalog"),
    };
    Ok((row, selection))
}

async fn app_server_models(
    client: &CodexEndpoint,
    provider: &str,
) -> ControlResult<Vec<CodexCatalogChoiceV1>> {
    let mut choices = Vec::new();
    let mut cursors = BTreeSet::new();
    let mut cursor = None;
    loop {
        let value = client
            .request(
                "model/list",
                json!({"modelProvider": provider, "limit": 100, "cursor": cursor}),
            )
            .await
            .map_err(RpcFailure::code)?;
        let rows = value["data"].as_array().ok_or("invalid_codex_catalog")?;
        choices.extend(catalog_choices(rows, "model", "displayName")?);
        if choices.len() > MAX_MODELS {
            return Err("invalid_codex_catalog");
        }
        let Some(next) = value["nextCursor"].as_str() else {
            break;
        };
        if cursors.len() >= MAX_MODELS / 100 || !cursors.insert(next.to_owned()) {
            return Err("invalid_codex_catalog");
        }
        cursor = Some(next.to_owned());
    }
    let mut ids = BTreeSet::new();
    choices.retain(|choice| ids.insert(choice.id.clone()));
    Ok(choices)
}

fn catalog_id(value: &Value) -> Option<&str> {
    let id = value.as_str()?;
    (!id.is_empty() && id.len() <= 256 && id.trim() == id && !id.chars().any(char::is_control))
        .then_some(id)
}

fn catalog_choices(
    rows: &[Value],
    id_key: &str,
    label_key: &str,
) -> ControlResult<Vec<CodexCatalogChoiceV1>> {
    if rows.len() > MAX_MODELS {
        return Err("invalid_codex_catalog");
    }
    let mut ids = BTreeSet::new();
    Ok(rows
        .iter()
        .filter_map(|row| {
            let id = catalog_id(&row[id_key])?;
            if !ids.insert(id) {
                return None;
            }
            let label = super::codex_session::history_text(&row[label_key], 256)
                .unwrap_or_else(|| id.into());
            Some(CodexCatalogChoiceV1 {
                id: id.into(),
                label,
            })
        })
        .collect())
}

fn loopback_models_url(base: &str) -> Option<Url> {
    let mut url = Url::parse(base).ok()?;
    if !matches!(url.scheme(), "http" | "https")
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return None;
    }
    loopback_address(&url)?;
    url.path_segments_mut().ok()?.pop_if_empty().push("models");
    Some(url)
}

fn loopback_address(url: &Url) -> Option<std::net::SocketAddr> {
    use std::net::{IpAddr, Ipv4Addr, SocketAddr};
    let address = match url.host_str()? {
        "localhost" => IpAddr::V4(Ipv4Addr::LOCALHOST),
        host => host.trim_matches(['[', ']']).parse::<IpAddr>().ok()?,
    };
    let port = url.port_or_known_default()?;
    (address.is_loopback() && port != 0).then_some(SocketAddr::new(address, port))
}

async fn gateway_models(
    url: Url,
    socket: Option<&std::path::Path>,
) -> ControlResult<Vec<CodexCatalogChoiceV1>> {
    let unavailable = "codex_gateway_catalog_unreachable";
    let builder = reqwest::Client::builder()
        .timeout(READ_DEADLINE)
        .no_proxy()
        .redirect(Policy::none())
        .resolve("localhost", ([127, 0, 0, 1], 0).into());
    let client = match socket {
        Some(path) => builder.unix_socket(path),
        None => builder,
    }
    .build()
    .map_err(|_| unavailable)?;
    let transport_error = |err: reqwest::Error| {
        if err.is_timeout() {
            "codex_gateway_catalog_timeout"
        } else {
            unavailable
        }
    };
    let mut response = client.get(url).send().await.map_err(transport_error)?;
    if !response.status().is_success() {
        return Err("codex_gateway_http_error");
    }
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(transport_error)? {
        if body.len() + chunk.len() > MAX_CATALOG_BYTES {
            return Err("invalid_codex_catalog");
        }
        body.extend_from_slice(&chunk);
    }
    let value: Value = serde_json::from_slice(&body).map_err(|_| "invalid_codex_catalog")?;
    let rows = value["data"].as_array().ok_or("invalid_codex_catalog")?;
    catalog_choices(rows, "id", "id")
}



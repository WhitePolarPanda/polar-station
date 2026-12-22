//! Profile files and configuration layers always come from the selected Codex endpoint.
use super::{
    codex_control::{CodexControlService, ControlResult},
    codex_endpoint::CodexEndpoint,
    codex_run_catalog::{provider_row, read_providers},
};
use polar_station_protocol::{CodexProfileChoiceV1, CodexProfilesV1, CodexRunOptionsV1};
use polar_station_settings::CodexControlModeV1;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{path::Path, time::Duration};

struct Query {
    home: String,
    cwd: String,
    provider: String,
    name: Option<String>,
    gateway_digest: Option<String>,
}

#[derive(Default)]
struct Report {
    profiles: CodexProfilesV1,
    // Only a launch or restore needs the server-side catalog path.
    catalog: Option<String>,
}

#[derive(Serialize, Deserialize, Clone)]
#[serde(deny_unknown_fields)]
pub(super) struct Snapshot {
    choice: CodexProfileChoiceV1,
    provider: String,
    cwd: String,
    catalog: Option<String>,
}
fn gateway_digest(url: &str) -> String {
    format!("{:x}", Sha256::digest(url.trim_end_matches('/').as_bytes()))
}

fn profile_error(code: &str) -> &'static str {
    match code {
        "catalog_invalid" => "Invalid model catalog",
        "catalog_unreadable" => "Cannot read the model catalog",
        "profile_unsupported_settings" => "Contains settings unavailable for a shared App server",
        "profile_empty" => "Empty Profile",
        "profile_model_missing" => "Model absent from the Profile catalog",
        "profile_unreadable" => "Cannot read this Profile",
        "profile_missing" => "Profile file not found",
        "profile_changed" => "Profile changed during the read",
        _ => "Invalid Profile configuration",
    }
}

async fn remote_file(
    client: &CodexEndpoint,
    path: &Path,
    limit: u64,
    error: &'static str,
) -> ControlResult<Vec<u8>> {
    use base64::Engine;
    let metadata = || client.request("fs/getMetadata", json!({"path":path}));
    let before = metadata().await.map_err(|_| error)?;
    if before["isFile"] != true
        || before["isSymlink"] != false
        || !before["sizeBytes"].as_u64().is_some_and(|n| n <= limit)
    {
        return Err(error);
    }
    let data = client
        .request("fs/readFile", json!({"path":path}))
        .await
        .map_err(|_| error)?;
    let encoded = data["dataBase64"].as_str().ok_or(error)?;
    if encoded.len() as u64 > limit.div_ceil(3) * 4 {
        return Err(error);
    }
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(encoded)
        .map_err(|_| error)?;
    if Some(bytes.len() as u64) != before["sizeBytes"].as_u64()
        || metadata().await.map_err(|_| error)? != before
    {
        return Err("profile_changed");
    }
    Ok(bytes)
}

async fn remote_profile(
    client: &CodexEndpoint,
    home: &Path,
    name: &str,
    layers: &[Value],
) -> ControlResult<polar_inhouse_backend_codex::UserProfile> {
    let file = polar_inhouse_backend_codex::user_profile_path(home, name)?;
    let bytes = remote_file(client, &file, 1024 * 1024, "profile_unreadable").await?;
    let mut profile =
        polar_inhouse_backend_codex::resolve_remote_profile(home, name, &bytes, layers)?;
    if let Some(path) = &profile.catalog {
        let bytes = remote_file(client, path, 16 * 1024 * 1024, "catalog_unreadable").await?;
        profile.set_catalog(bytes)?;
    }
    Ok(profile)
}

async fn inspect(q: Query, remote: Option<&CodexEndpoint>) -> ControlResult<Report> {
    let mut report = Report::default();
    let home = Path::new(&q.home);
    let cwd = Path::new(&q.cwd);
    if !home.is_absolute() || !cwd.is_absolute() {
        return Err("profile_directory_invalid");
    }
    let names = if let Some(name) = &q.name {
        vec![name.clone()]
    } else {
        let mut names = Vec::new();
        let mut add = |file: &str| -> ControlResult<()> {
            if let Some(name) = file
                .strip_suffix(".config.toml")
                .filter(|s| !s.is_empty() && s.len() <= 128 && !s.chars().any(char::is_control))
            {
                if names.len() >= 256 {
                    return Err("profile_limit_exceeded");
                }
                names.push(name.to_owned());
            }
            Ok(())
        };
        if let Some(client) = remote {
            let result = client
                .request("fs/readDirectory", json!({"path":home}))
                .await
                .map_err(|_| "profile_reader_unavailable")?;
            for entry in result["entries"]
                .as_array()
                .ok_or("profile_reader_unavailable")?
            {
                if let Some(file) = entry["fileName"].as_str() {
                    add(file)?;
                }
            }
        } else {
            let mut dir = tokio::fs::read_dir(home)
                .await
                .map_err(|_| "profile_reader_unavailable")?;
            while let Some(entry) = dir
                .next_entry()
                .await
                .map_err(|_| "profile_reader_unavailable")?
            {
                if let Some(file) = entry.file_name().to_str() {
                    add(file)?;
                }
            }
        }
        names.sort();
        names
    };
    if names.is_empty() {
        return Ok(report);
    }
    let config = if let Some(client) = remote {
        Some(
            client
                .request("config/read", json!({"cwd":cwd,"includeLayers":true}))
                .await
                .map_err(|_| "profile_reader_unavailable")?,
        )
    } else {
        None
    };
    for name in names {
        let result = if let (Some(client), Some(config)) = (remote, &config) {
            remote_profile(
                client,
                home,
                &name,
                config["layers"]
                    .as_array()
                    .ok_or("profile_reader_unavailable")?,
            )
            .await
        } else {
            polar_inhouse_backend_codex::resolve_user_profile(home, cwd, &name).await
        };
        let p = match result {
            Ok(p) => p,
            Err(code) if q.name.is_some() => return Err(code),
            Err(code) => {
                report
                    .profiles
                    .errors
                    .insert(name, profile_error(code).into());
                continue;
            }
        };
        if p.provider != q.provider {
            if q.name.is_some() {
                return Err("profile_provider_mismatch");
            }
            continue;
        }
        if q.gateway_digest.is_some()
            && q.gateway_digest != p.base_url.as_deref().map(gateway_digest)
        {
            if q.name.is_some() {
                return Err("profile_gateway_mismatch");
            }
            report
                .profiles
                .errors
                .insert(name, "Gateway differs from the registered provider".into());
            continue;
        }
        let path = p.catalog.as_ref().map(|s| s.to_string_lossy().into_owned());
        let mut choice = CodexProfileChoiceV1 {
            name,
            revision: String::new(),
            model: p.model,
            effort: p.effort,
            context_window: p.context_window,
            web_search: p.web_search,
            apps: p.apps,
            catalog_bound: path.is_some(),
            efforts: p.efforts,
        };
        let mut hash = Sha256::new();
        hash.update(
            serde_json::to_vec(&(&q.home, &q.cwd, &p.provider, &p.base_url, &choice, &path))
                .map_err(|_| "profile_invalid")?,
        );
        hash.update(p.catalog_bytes);
        choice.revision = format!("{:x}", hash.finalize());
        report.profiles.choices.push(choice);
        if q.name.is_some() {
            report.catalog = path;
        }
    }
    Ok(report)
}



impl Snapshot {
    pub(super) fn apply(&self, params: &mut Value) {
        params["modelProvider"] = json!(self.provider);
        let p = &self.choice;
        if let Some(model) = &p.model {
            params["model"] = json!(model);
        }
        if let Some(e) = &p.effort {
            params["config"]["model_reasoning_effort"] = json!(e);
        }
        if let Some(n) = p.context_window {
            params["config"]["model_context_window"] = json!(n);
        }
        if let Some(mode) = &p.web_search {
            params["config"]["web_search"] = json!(mode);
        }
        if let Some(apps) = p.apps {
            params["config"]["features"]["apps"] = json!(apps);
        }
        if let Some(path) = &self.catalog {
            params["config"]["model_catalog_json"] = json!(path);
        }
    }
    pub(super) fn verify(&self, reply: &Value) -> ControlResult<()> {
        if reply
            .get("modelProvider")
            .or_else(|| reply.pointer("/thread/modelProvider"))
            .and_then(Value::as_str)
            != Some(self.provider.as_str())
            || self
                .choice
                .model
                .as_deref()
                .is_some_and(|m| reply["model"].as_str() != Some(m))
        {
            return Err("loaded_settings_conflict");
        }
        Ok(())
    }
    pub(super) fn overrides(&mut self, options: &CodexRunOptionsV1) -> ControlResult<()> {
        if let Some(model) = &options.model {
            if self.catalog.is_some() && self.choice.model.as_ref().is_some_and(|m| m != model) {
                return Err("profile_model_mismatch");
            }
            self.choice.model = Some(model.clone());
        }
        if options.context_window.is_some() {
            self.choice.context_window = options.context_window;
        }
        if options.reasoning_effort.is_some() {
            self.choice.effort.clone_from(&options.reasoning_effort);
        }
        if !self.choice.efforts.is_empty()
            && self
                .choice
                .effort
                .as_ref()
                .is_some_and(|e| !self.choice.efforts.contains(e))
        {
            return Err("profile_effort_invalid");
        }
        Ok(())
    }
}

pub(super) struct PreparedResume {
    pub(super) snapshot: Snapshot,
    pub(super) cold: bool,
    // Held through the actual RPC. Never acquire the outer editor/terminal lock here.
    _load: tokio::sync::OwnedMutexGuard<()>,
}

impl CodexControlService {
    pub(super) async fn list_profiles(
        &self,
        endpoint: &str,
        provider: &str,
        cwd: &str,
        thread: Option<&str>,
    ) -> ControlResult<CodexProfilesV1> {
        if let Some(id) = thread {
            let mut profiles = CodexProfilesV1::default();
            if let Some(s) = self.stored_profile(endpoint, id)? {
                if provider != s.provider {
                    return Err("profile_provider_mismatch");
                }
                profiles.remembered = Some(s.choice.name.clone());
                profiles.choices.push(s.choice);
            }
            return Ok(profiles);
        }
        let client = self.endpoint(endpoint).await?;
        Ok(self
            .inspect_profiles(endpoint, &client, provider, cwd, None)
            .await?
            .profiles)
    }

    async fn inspect_profiles(
        &self,
        endpoint: &str,
        client: &CodexEndpoint,
        provider: &str,
        cwd: &str,
        name: Option<&str>,
    ) -> ControlResult<Report> {
        let home = client
            .codex_home
            .clone()
            .ok_or("profile_home_unavailable")?;
        let providers = read_providers(client).await?;
        let (row, _) = provider_row(&providers, Some(provider))?;
        let query = Query {
            home,
            provider: provider.to_owned(),
            cwd: cwd.to_owned(),
            name: name.map(str::to_owned),
            gateway_digest: row["baseUrl"]
                .as_str()
                .filter(|_| row["settings"]["type"] == "customGateway")
                .map(gateway_digest),
        };
        let mode = self
            .config
            .read()
            .await
            .endpoints
            .iter()
            .find(|e| e.id == endpoint)
            .map(|e| e.control_mode);
        let remote = match (mode, client.ssh_forward()) {
            (Some(CodexControlModeV1::Local), None) => None,
            (Some(CodexControlModeV1::SshDirect), Some(_)) => Some(client),
            _ => return Err("profile_reader_unavailable"),
        };
        tokio::time::timeout(Duration::from_secs(10), Box::pin(inspect(query, remote)))
            .await
            .map_err(|_| "profile_read_timeout")?
    }
    pub(super) async fn launch_profile(
        &self,
        endpoint: &str,
        client: &CodexEndpoint,
        cwd: Option<&str>,
        options: &CodexRunOptionsV1,
    ) -> ControlResult<Option<Snapshot>> {
        let Some(name) = options.profile_name.as_deref() else {
            return Ok(None);
        };
        let cwd = cwd.ok_or("profile_directory_invalid")?;
        let provider = options
            .model_provider
            .as_deref()
            .ok_or("profile_provider_mismatch")?;
        let report = self
            .inspect_profiles(endpoint, client, provider, cwd, Some(name))
            .await?;
        let choice = report
            .profiles
            .choices
            .into_iter()
            .find(|p| p.name == name)
            .ok_or("profile_missing")?;
        let mut snapshot = Snapshot {
            choice,
            provider: provider.to_owned(),
            cwd: cwd.to_owned(),
            catalog: report.catalog,
        };
        snapshot.overrides(options)?;
        if snapshot.choice.model.is_none() {
            return Err("codex_model_required");
        }
        self.check_run_model(endpoint, client, Some(provider), snapshot.choice.model.as_deref())
            .await?;
        Ok(Some(snapshot))
    }

    fn stored_profile(&self, endpoint: &str, thread: &str) -> ControlResult<Option<Snapshot>> {
        self.ledger
            .thread_profile(&self.owner, endpoint, thread)
            .map_err(|_| "ledger_unavailable")?
            .map(|raw| serde_json::from_str(&raw).map_err(|_| "profile_invalid"))
            .transpose()
    }
    pub(super) fn store_profile(
        &self,
        endpoint: &str,
        thread: &str,
        s: &Snapshot,
    ) -> ControlResult<()> {
        self.ledger
            .save_thread_profile(
                &self.owner,
                endpoint,
                thread,
                serde_json::to_string(s).map_err(|_| "profile_invalid")?,
            )
            .map_err(|_| "ledger_unavailable")
    }

    pub(super) async fn resume_profile(
        &self,
        endpoint: &str,
        client: &CodexEndpoint,
        thread: &str,
    ) -> ControlResult<Option<PreparedResume>> {
        let gate = self
            .connection_attempts
            .gate(super::codex_connections::ConnectionKey::ProfileLoad(
                endpoint.into(),
                thread.into(),
            ))
            .await;
        let load = gate.lock_owned().await;
        let Some(mut snapshot) = self.stored_profile(endpoint, thread)? else {
            return Ok(None);
        };
        let cold = !Self::is_loaded(client, thread).await?;
        if cold {
            let report = self
                .inspect_profiles(
                    endpoint,
                    client,
                    &snapshot.provider,
                    &snapshot.cwd,
                    Some(&snapshot.choice.name),
                )
                .await?;
            let mut current = report
                .profiles
                .choices
                .into_iter()
                .find(|p| p.name == snapshot.choice.name)
                .ok_or("profile_missing")?;
            // A model-less Profile relies on the model selected for this Thread.
            if current.model.is_none() {
                current.model = snapshot.choice.model;
            }
            snapshot.choice = current;
            snapshot.catalog = report.catalog;
        }
        Ok(Some(PreparedResume {
            snapshot,
            cold,
            _load: load,
        }))
    }

    pub(super) async fn prepare_profile_terminal(
        &self,
        owner: &str,
        endpoint: &str,
        thread: &str,
    ) -> ControlResult<()> {
        if owner != self.owner || self.stored_profile(endpoint, thread)?.is_none() {
            return Ok(());
        }
        let client = self.endpoint(endpoint).await?;
        self.resume_original_thread(endpoint, &client, thread)
            .await?;
        Ok(())
    }
}



//! Private Host IPC. Clients can reference a saved version, never a credential account.
use super::*;
use crate::host_identity::random_uuid_v4;
use anyhow::{bail, ensure};

fn id(binding: &Binding) -> String {
    format!("{}@{}", binding.id, binding.revision)
}

fn destination(connection: &Connection) -> String {
    let kind = match connection.destination {
        Destination::Direct => "Direct",
        Destination::Gateway => "Gateway (upstream unknown)",
        Destination::Unconfirmed => "Unconfirmed",
    };
    format!("{} · {kind} · {}", connection.name, connection.base_url)
}

fn view(state: &Services, legacy: bool) -> Result<Value> {
    let name = |b: &Binding| if legacy { b.id.clone() } else { id(b) };
    let selection = &state.selection;
    let summary = state.summary.model.as_deref().and_then(summary_binding);
    let mut choices = vec![
        json!({"name":"","label":"Codex","kind":"asr","enabled":true,"confirmation":"Send audio to Codex using the signed-in account?"}),
        json!({"name":"","label":"OpenAI (account)","kind":"editing","enabled":true,"confirmation":"Send text for refinement and learning to the OpenAI account?"}),
    ];
    let mut connections = vec![];
    for c in &state.catalog.connections {
        let mut uses = vec![];
        for p in state
            .catalog
            .profiles
            .iter()
            .filter(|p| p.connection == c.binding)
        {
            let asr = p.adapter == Adapter::AudioTranscriptions;
            let kind = if asr { "asr" } else { "editing" };
            let data = if asr {
                "audio for transcription"
            } else {
                "text for refinement and learning"
            };
            let target = destination(c);
            let label = format!(
                "{} · v{} · {} · {}",
                p.name, p.binding.revision, p.model, target
            );
            let mut active = vec![];
            for (name, selected) in [
                ("Transcription", &selection.asr),
                ("Text processing", &selection.editing),
                ("Summaries", &summary),
            ] {
                if selected.as_ref() == Some(&p.binding) {
                    active.push(name);
                    uses.push(name);
                }
            }
            choices.push(json!({"name":name(&p.binding),"label":label,"title":p.name,"kind":kind,
                "connection":id(&c.binding),"connection_name":c.name,"adapter":p.adapter,"base_url":c.base_url,"model":p.model,
                "summary_model":(!asr).then(||format!("adam:{}",id(&p.binding))),
                "format":p.format,"has_key":c.credential_ref.is_some(),"enabled":p.enabled&&c.enabled,
                "active":active,"confirmation":format!("Send {data} to {label}?"),
                "impact":format!("{} · Used by: {}. Disabling also blocks retries.",label,active.join(", "))}));
        }
        let label = format!("{} · v{}", destination(c), c.binding.revision);
        connections.push(json!({"id":id(&c.binding),"label":label,"name":c.name,"base_url":c.base_url,
            "has_key":c.credential_ref.is_some(),"destination":c.destination,"enabled":c.enabled,"active":uses,
            "impact":format!("{} · Used by: {}. New versions keep existing assignments. Disabling also blocks retries.",label,uses.join(", "))}));
    }
    Ok(
        json!({"revision":state.voice_revision,"catalog_revision":state.catalog.revision,
        "asr":selection.asr.as_ref().map(name).unwrap_or_default(),"editing":selection.editing.as_ref().map(name).unwrap_or_default(),
        "summary":state.summary.model,"settings_revision":state.settings_revision,"choices":choices,"connections":connections,
        "adapters":[{"id":"audio_transcriptions","label":"Audio Transcriptions"},{"id":"responses","label":"Responses"},{"id":"chat_completions","label":"Chat Completions"}],
        "hint":"Audio and text use separate destinations. Account editing sends text to OpenAI. For private processing select both services or turn off refinement. Use HTTPS outside trusted networks. Checking models does not test inference."}),
    )
}

fn next_version<'a>(rows: impl Iterator<Item = &'a Binding>, previous: &str) -> Result<Binding> {
    if previous.is_empty() {
        return Ok(Binding {
            id: random_uuid_v4(),
            revision: 1,
        });
    }
    let rows: Vec<_> = rows.collect();
    let source = rows
        .iter()
        .find(|v| id(v) == previous)
        .context("Unknown version")?;
    let last = rows
        .iter()
        .filter(|v| v.id == source.id)
        .map(|v| v.revision)
        .max()
        .unwrap_or_default();
    Ok(Binding {
        id: source.id.clone(),
        revision: last.checked_add(1).context("Version exhausted")?,
    })
}

pub(crate) async fn request(repo: &SettingsRepository, payload: &Value) -> Result<Value> {
    ensure!(
        [
            "scope",
            "owner",
            "owner_id",
            "host_id",
            "composition",
            "backend_id"
        ]
        .iter()
        .all(|name| payload.get(*name).is_none()),
        "Service ownership is determined by the Host"
    );
    let mut state = repo.services()?;
    let get = |field: &str| payload[field].as_str().unwrap_or_default().trim();
    let op = get("op");
    if matches!(op, "voice_profiles" | "ai_services") {
        return view(&state, op == "voice_profiles");
    }
    ensure!(
        payload.get("credential_ref").is_none(),
        "Credentials are managed by this Host"
    );
    let token = get("api_key");
    ensure!(
        token.len() <= 8192 && !token.chars().any(char::is_control),
        "Invalid API key"
    );
    let url = get("base_url").trim_end_matches('/');
    let connection = get("connection");
    if matches!(op, "voice_profile_test" | "ai_models") {
        if connection.is_empty() {
            polar_backend_profile::validate_endpoint(url, None).map_err(anyhow::Error::msg)?;
            return models(url, token).await;
        }
        let c = state
            .catalog
            .connections
            .iter()
            .find(|v| id(&v.binding) == connection && v.enabled)
            .context("Connection unavailable")?;
        ensure!(
            url.is_empty() && token.is_empty(),
            "Test the saved connection or a new URL separately"
        );
        let secret = key(c)?;
        return models(
            c.base_url.trim_end_matches('/'),
            secret.as_ref().map_or("", |v| v.as_str()),
        )
        .await;
    }
    ensure!(
        payload["revision"].as_u64() == Some(state.voice_revision),
        "Settings changed. Refresh and retry."
    );
    let name = get("name");
    let mut staged = None;
    let legacy = op == "voice_profile_update";
    let catalog = &mut state.catalog;
    match op {
        "ai_select" | "voice_profile_update" if payload.get("adapter").is_none() => {
            let selected = match get("kind") {
                "asr" => &mut state.selection.asr,
                "editing" => &mut state.selection.editing,
                _ => bail!("Unknown purpose"),
            };
            *selected = if name.is_empty() {
                None
            } else {
                let mut matches = catalog.profiles.iter().filter(|v| {
                    if legacy {
                        v.binding.id == name
                    } else {
                        id(&v.binding) == name
                    }
                });
                let p = matches.next().context("Profile unavailable")?;
                ensure!(
                    matches.next().is_none(),
                    "Choose the exact version in AI services"
                );
                catalog
                    .resolve(&p.binding, get("kind") == "asr")
                    .map_err(anyhow::Error::msg)?;
                Some(p.binding.clone())
            };
        }
        "ai_disable_connection" => {
            catalog
                .connections
                .iter_mut()
                .find(|v| id(&v.binding) == connection)
                .context("Unknown connection")?
                .enabled = false
        }
        "ai_disable_profile" => {
            catalog
                .profiles
                .iter_mut()
                .find(|v| id(&v.binding) == name)
                .context("Unknown profile")?
                .enabled = false
        }
        "ai_profile_save" | "ai_connection_save" | "voice_profile_update" => {
            let selected = if connection.is_empty() || op == "ai_connection_save" {
                let binding =
                    next_version(catalog.connections.iter().map(|v| &v.binding), connection)?;
                let destination = if legacy {
                    Destination::Unconfirmed
                } else {
                    match get("destination") {
                        "gateway" => Destination::Gateway,
                        "direct" => Destination::Direct,
                        _ => bail!("Choose Direct or Gateway"),
                    }
                };
                let credential_ref = if !token.is_empty() {
                    let account = random_uuid_v4();
                    staged = Some((account.clone(), Zeroizing::new(token.to_owned())));
                    Some(account)
                } else if !connection.is_empty() && payload["remove_key"] != true {
                    let old = catalog
                        .connections
                        .iter()
                        .find(|v| id(&v.binding) == connection && v.enabled)
                        .context("Connection unavailable")?;
                    ensure!(
                        old.credential_ref.is_none() || old.base_url == url,
                        "Enter a new key or explicitly remove it when changing the URL"
                    );
                    old.credential_ref.clone()
                } else {
                    None
                };
                let connection_name = if legacy { name } else { get("connection_name") };
                catalog.connections.push(Connection {
                    binding: binding.clone(),
                    name: connection_name.to_owned(),
                    base_url: url.to_owned(),
                    credential_ref,
                    destination,
                    enabled: true,
                });
                binding
            } else {
                ensure!(
                    url.is_empty() && token.is_empty(),
                    "Edit connection details separately"
                );
                catalog
                    .connections
                    .iter()
                    .find(|v| id(&v.binding) == connection && v.enabled)
                    .context("Connection unavailable")?
                    .binding
                    .clone()
            };
            if op != "ai_connection_save" {
                let adapter: Adapter = serde_json::from_value(payload["adapter"].clone())?;
                let audio = adapter == Adapter::AudioTranscriptions;
                let binding = if legacy {
                    ensure!(
                        !catalog.profiles.iter().any(|v| v.name == name),
                        "Choose a new name for the immutable profile"
                    );
                    Binding {
                        id: name.into(),
                        revision: state
                            .voice_revision
                            .checked_add(1)
                            .context("Version exhausted")?,
                    }
                } else {
                    next_version(catalog.profiles.iter().map(|v| &v.binding), get("previous"))?
                };
                let format = if audio {
                    Some(serde_json::from_value(
                        payload.get("format").cloned().unwrap_or(json!("webm")),
                    )?)
                } else {
                    None
                };
                catalog.profiles.push(ServiceProfile {
                    binding: binding.clone(),
                    name: name.into(),
                    connection: selected,
                    adapter,
                    model: get("model").into(),
                    format,
                    enabled: true,
                });
                if legacy {
                    let selected = if audio {
                        &mut state.selection.asr
                    } else {
                        &mut state.selection.editing
                    };
                    *selected = Some(binding);
                }
            }
        }
        _ => bail!("Unknown AI services operation"),
    }
    catalog.validate().map_err(anyhow::Error::msg)?;
    let repo = repo.clone();
    let saved =
        tokio::task::spawn_blocking(move || credentials::persist(&repo, state, staged)).await??;
    view(&saved, legacy)
}

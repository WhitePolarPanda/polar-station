//! Read a user-owned CLI Profile with the pinned Codex loader. No server startup,
//! auth migration, home creation or managed-agent configuration fallback.
use super::{resolve_profile_v2_config_path, LoaderOverrides, ModelsResponse};
use codex_core::config::load_config_toml_with_layer_stack;
use std::path::{Path, PathBuf};

pub struct UserProfile {
    pub provider: String,
    pub base_url: Option<String>,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub context_window: Option<u64>,
    pub web_search: Option<String>,
    pub apps: Option<bool>,
    pub catalog: Option<PathBuf>,
    pub catalog_bytes: Vec<u8>,
    pub efforts: Vec<String>,
}

pub async fn resolve_user_profile(
    home: &Path,
    cwd: &Path,
    name: &str,
) -> Result<UserProfile, &'static str> {
    if !home.is_absolute()
        || !cwd.is_absolute()
        || name.len() > 128
        || name.starts_with('.')
        || name.contains(['/', '\\'])
    {
        return Err("profile_invalid");
    }
    let profile = name.parse().map_err(|_| "profile_invalid")?;
    let file = resolve_profile_v2_config_path(home, &profile);
    let meta = std::fs::symlink_metadata(file.as_path()).map_err(|e| {
        if e.kind() == std::io::ErrorKind::NotFound {
            "profile_missing"
        } else {
            "profile_unreadable"
        }
    })?;
    if !meta.is_file() || meta.len() > 1024 * 1024 {
        return Err("profile_invalid");
    }
    let cwd = cwd
        .to_path_buf()
        .try_into()
        .map_err(|_| "profile_directory_invalid")?;
    let loaded = load_config_toml_with_layer_stack(
        home,
        Some(&cwd),
        vec![],
        LoaderOverrides {
            user_config_profile: Some(profile),
            user_config_path: Some(file.clone()),
            ..Default::default()
        },
    )
    .await
    .map_err(|_| "profile_invalid")?;
    let current = std::fs::symlink_metadata(file.as_path()).map_err(|_| "profile_missing")?;
    if !current.is_file()
        || meta.len() != current.len()
        || meta.modified().ok() != current.modified().ok()
    {
        return Err("profile_changed");
    }
    let layer = loaded
        .config_layer_stack
        .get_active_user_layer()
        .ok_or("profile_missing")?;
    validate_layer(&layer.config)?;
    let mut resolved = project(loaded.config_toml)?;
    let mut catalog_bytes = Vec::new();
    if let Some(path) = &resolved.catalog {
        use std::io::Read;
        let file = std::fs::File::open(path).map_err(|_| "catalog_unreadable")?;
        if !file
            .metadata()
            .is_ok_and(|m| m.is_file() && m.len() <= 16 * 1024 * 1024)
        {
            return Err("catalog_unreadable");
        }
        file.take(16 * 1024 * 1024 + 1)
            .read_to_end(&mut catalog_bytes)
            .map_err(|_| "catalog_unreadable")?;
        resolved.set_catalog(catalog_bytes)?;
    }
    Ok(resolved)
}

impl UserProfile {
    pub fn set_catalog(&mut self, catalog_bytes: Vec<u8>) -> Result<(), &'static str> {
        let models: ModelsResponse =
            serde_json::from_slice(&catalog_bytes).map_err(|_| "catalog_invalid")?;
        if let Some(slug) = &self.model {
            let model = models
                .models
                .iter()
                .find(|m| &m.slug == slug)
                .ok_or("profile_model_missing")?;
            self.efforts = model
                .supported_reasoning_levels
                .iter()
                .map(|p| p.effort.to_string())
                .collect();
        }

        self.catalog_bytes = catalog_bytes;
        Ok(())
    }
}

fn validate_layer(layer: &toml::Value) -> Result<(), &'static str> {
    let table = layer
        .as_table()
        .filter(|t| !t.is_empty())
        .ok_or("profile_empty")?;
    if table.keys().any(|k| {
        !matches!(
            k.as_str(),
            "model_provider"
                | "model"
                | "model_reasoning_effort"
                | "model_context_window"
                | "model_catalog_json"
                | "features"
                | "web_search"
                | "tui"
        )
    }) || table
        .get("features")
        .and_then(|v| v.as_table())
        .is_some_and(|t| t.keys().any(|k| k != "apps"))
    {
        return Err("profile_unsupported_settings");
    }
    Ok(())
}

fn project(cfg: codex_config::config_toml::ConfigToml) -> Result<UserProfile, &'static str> {
    let provider = cfg.model_provider.unwrap_or_else(|| "openai".into());
    let base_url = cfg
        .model_providers
        .get(&provider)
        .and_then(|p| p.base_url.clone());
    let catalog = cfg.model_catalog_json.map(|p| p.as_path().to_owned());
    Ok(UserProfile {
        provider,
        base_url,
        model: cfg.model,
        effort: cfg.model_reasoning_effort.map(|e| e.to_string()),
        context_window: cfg
            .model_context_window
            .map(|v| {
                u64::try_from(v)
                    .ok()
                    .filter(|v| *v > 0)
                    .ok_or("profile_invalid")
            })
            .transpose()?,
        web_search: cfg
            .web_search
            .map(|s| {
                serde_json::to_value(s)
                    .ok()
                    .and_then(|v| v.as_str().map(str::to_owned))
                    .ok_or("profile_invalid")
            })
            .transpose()?,
        apps: cfg.features.and_then(|f| f.entries().get("apps").copied()),
        catalog,
        catalog_bytes: vec![],
        efforts: vec![],
    })
}

pub fn user_profile_path(home: &Path, name: &str) -> Result<PathBuf, &'static str> {
    if !home.is_absolute()
        || name.len() > 128
        || name.starts_with('.')
        || name.contains(['/', '\\'])
    {
        return Err("profile_invalid");
    }
    let profile = name.parse().map_err(|_| "profile_invalid")?;
    Ok(resolve_profile_v2_config_path(home, &profile)
        .as_path()
        .to_owned())
}

/// App Server returns active layers in descending priority. Insert the
/// Profile immediately above the base user layer, before project overrides.
pub fn resolve_remote_profile(
    home: &Path,
    name: &str,
    bytes: &[u8],
    layers: &[serde_json::Value],
) -> Result<UserProfile, &'static str> {
    use codex_config::{loader::resolve_relative_paths_in_config_toml, merge_toml_values};
    user_profile_path(home, name)?;
    let raw = std::str::from_utf8(bytes).map_err(|_| "profile_invalid")?;
    let profile: toml::Value = toml::from_str(raw).map_err(|_| "profile_invalid")?;
    validate_layer(&profile)?;
    let profile =
        resolve_relative_paths_in_config_toml(profile, home).map_err(|_| "profile_invalid")?;
    let mut merged = toml::Value::Table(Default::default());
    let mut inserted = false;
    for layer in layers
        .iter()
        .rev()
        .filter(|layer| layer["disabledReason"].is_null())
    {
        let config = &layer["config"];
        let user = layer["name"]["type"] == "user";
        if user && (inserted || config["profile"] == name || !config["profiles"][name].is_null()) {
            return Err("profile_invalid");
        }
        // Keep unrelated settings and credentials out of the projection.
        let mut selected = toml::Table::new();
        for key in [
            "model",
            "model_provider",
            "model_context_window",
            "model_catalog_json",
            "model_reasoning_effort",
            "web_search",
        ] {
            if !config[key].is_null() {
                selected.insert(
                    key.into(),
                    serde_json::from_value(config[key].clone()).map_err(|_| "profile_invalid")?,
                );
            }
        }
        if let Some(apps) = config["features"]["apps"].as_bool() {
            let mut features = toml::Table::new();
            features.insert("apps".into(), apps.into());
            selected.insert("features".into(), features.into());
        }
        merge_toml_values(&mut merged, &toml::Value::Table(selected));
        if user {
            merge_toml_values(&mut merged, &profile);
            inserted = true;
        }
    }
    if !inserted {
        return Err("profile_reader_unavailable");
    }
    let mut result = project(merged.try_into().map_err(|_| "profile_invalid")?)?;
    result.base_url = layers
        .iter()
        .filter(|l| l["disabledReason"].is_null())
        .find_map(|l| {
            l["config"]["model_providers"][&result.provider]["base_url"]
                .as_str()
                .map(str::to_owned)
        });
    Ok(result)
}

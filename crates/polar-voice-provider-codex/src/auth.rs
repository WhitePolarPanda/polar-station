use super::*;
pub(super) struct VoiceAuth {
    pub(super) auth_manager: Option<Arc<AuthManager>>,
    pub(super) vault_auth: Option<Arc<VaultAuth>>,
    pub(super) http_client_factory: HttpClientFactory,
}
impl VoiceAuth {
    async fn current_auth(&self) -> Result<CodexAuth, VoiceError> {
        let manager = self.auth_manager.as_ref().ok_or(VoiceError::AuthRequired)?;
        let auth = manager.auth().await.ok_or(VoiceError::AuthRequired)?;
        if !auth.uses_codex_backend() || manager.refresh_failure_for_auth(&auth).is_some() {
            return Err(VoiceError::AuthRequired);
        }
        Ok(auth)
    }

    /// All Voice request paths share the same credential owner and rejection state.
    pub(super) async fn request_auth(&self) -> Result<Arc<SnapshotAuth>, VoiceError> {
        if let Some(vault) = self.vault_auth.as_ref() {
            vault.refresh().await;
            let snapshot = vault
                .snapshot
                .read()
                .unwrap()
                .clone()
                .ok_or(VoiceError::AuthRequired)?;
            if vault.rejected.read().unwrap().as_ref() == Some(&snapshot) {
                return Err(VoiceError::AuthRequired);
            }
            Ok(snapshot)
        } else {
            snapshot_auth_provider(&self.current_auth().await?)
        }
    }

    pub(super) fn reject_auth(&self, snapshot: Arc<SnapshotAuth>) {
        if let Some(vault) = self.vault_auth.as_ref() {
            *vault.rejected.write().unwrap() = Some(snapshot);
        }
    }
}
pub(super) struct VaultAuth {
    pub(super) vault: Arc<polar_vault::PolarVault>,
    pub(super) scope: String,
    pub(super) name: String,
    pub(super) snapshot: std::sync::RwLock<Option<Arc<SnapshotAuth>>>,
    pub(super) rejected: std::sync::RwLock<Option<Arc<SnapshotAuth>>>,
    pub(super) revision: std::sync::atomic::AtomicU64,
}
impl VaultAuth {
    pub(super) async fn refresh(&self) {
        let next = match self
            .vault
            .get_secret_material(&self.scope, &self.name)
            .await
        {
            Ok(Some(raw)) => parse_vault_auth(&zeroize::Zeroizing::new(raw)).map(Arc::new),
            _ => None,
        };
        let mut current = self.snapshot.write().unwrap();
        if *current != next {
            *current = next;
            self.revision
                .fetch_add(1, std::sync::atomic::Ordering::Release);
        }
    }
}
fn parse_vault_auth(raw: &str) -> Option<SnapshotAuth> {
    let document: codex_login::AuthDotJson = serde_json::from_str(raw).ok()?;
    let mut tokens = document.tokens?;
    tokens.refresh_token.zeroize();
    if tokens.access_token.trim().is_empty() {
        return None;
    }
    Some(SnapshotAuth {
        token: tokens.access_token,
        account_id: tokens.account_id,
        fedramp: tokens.id_token.is_fedramp_account(),
    })
}

#[derive(PartialEq, Eq)]
pub(super) struct SnapshotAuth {
    pub(super) token: String,
    pub(super) account_id: Option<String>,
    pub(super) fedramp: bool,
}

impl Drop for SnapshotAuth {
    fn drop(&mut self) {
        self.token.zeroize();
        if let Some(account_id) = self.account_id.as_mut() {
            account_id.zeroize();
        }
    }
}

impl AuthProvider for SnapshotAuth {
    fn add_auth_headers(&self, headers: &mut HeaderMap) -> Result<(), AuthError> {
        let token = HeaderValue::from_str(&format!("Bearer {}", self.token))
            .map_err(|_| AuthError::Build("invalid bearer header".into()))?;
        let account = self
            .account_id
            .as_deref()
            .map(HeaderValue::from_str)
            .transpose()
            .map_err(|_| AuthError::Build("invalid account header".into()))?;
        headers.insert(http::header::AUTHORIZATION, token);
        if let Some(account) = account {
            headers.insert("ChatGPT-Account-ID", account);
        }
        if self.fedramp {
            headers.insert("X-OpenAI-Fedramp", HeaderValue::from_static("true"));
        }
        Ok(())
    }
}

fn snapshot_auth_provider(auth: &CodexAuth) -> Result<Arc<SnapshotAuth>, VoiceError> {
    Ok(Arc::new(SnapshotAuth {
        token: auth.get_token().map_err(|_| VoiceError::AuthRequired)?,
        account_id: auth.get_account_id(),
        fedramp: auth.is_fedramp_account(),
    }))
}

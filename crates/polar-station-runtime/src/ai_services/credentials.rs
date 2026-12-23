//! Bridge the platform keyring and the Host database without holding a
//! SQLite write transaction while waiting on a platform credential prompt.
use super::*;
use std::fs::File;

fn key_lock(repo: &SettingsRepository) -> Result<File> {
    let path = repo.path().canonicalize()?.with_extension("ai-key.lock");
    #[cfg(unix)]
    let file = crate::local_ipc::open_private_lock_file(&path)?;
    #[cfg(not(unix))]
    let file = File::options()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(path)?;
    file.lock()?;
    Ok(file)
}

fn recover_locked(repo: &SettingsRepository) -> Result<()> {
    let Some(account) = repo.staged_service_key()? else {
        return Ok(());
    };
    anyhow::ensure!(
        uuid::Uuid::try_parse(&account)
            .is_ok_and(|id| id.get_version_num() == 4 && id.to_string() == account),
        "Invalid staged API key reference"
    );
    // Check all versions, including disabled connections and legacy bindings.
    let referenced = repo
        .services()?
        .catalog
        .connections
        .iter()
        .any(|c| c.credential_ref.as_deref() == Some(&account));
    if !referenced {
        #[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
        match keyring::Entry::new(SERVICE, &account)?.delete_credential() {
            Ok(()) | Err(keyring::Error::NoEntry) => {}
            Err(error) => return Err(error).context("Could not remove the unused API key"),
        }
        #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
        anyhow::bail!("No configured secure credential store");
    }
    Ok(repo.clear_staged_service_key(&account)?)
}

pub(crate) fn recover_staged_key(repo: &SettingsRepository) -> Result<()> {
    if repo.staged_service_key()?.is_some() {
        let _guard = key_lock(repo)?;
        recover_locked(repo)?;
    }
    Ok(())
}

pub(super) fn persist(
    repo: &SettingsRepository,
    state: Services,
    staged: Option<(String, Zeroizing<String>)>,
) -> Result<Services> {
    let Some((account, token)) = staged else {
        return Ok(repo.save_services(state)?);
    };
    let _guard = key_lock(repo)?;
    recover_locked(repo)?;
    repo.stage_service_key(&account)?;
    let result = PlatformCredentialStore
        .save(SERVICE, &account, &token)
        .and_then(|()| Ok(repo.save_services_with_key(state, &account)?));
    if result.is_err() {
        // Re-read after a failed commit. Only an uncommitted, unreferenced
        // key is removable. A failed cleanup leaves the marker for restart.
        recover_locked(repo)?;
    }
    result
}

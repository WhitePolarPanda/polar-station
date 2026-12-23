//! Local SSH key creation types. Each provider owns its hardware checks.
use crate::AgentSource;
use serde::{Deserialize, Serialize};

#[cfg(all(feature = "runtime", any(target_os = "linux", target_os = "macos")))]
pub(crate) mod fido;

#[cfg(all(feature = "runtime", target_os = "linux"))]
mod linux;
#[cfg(all(feature = "runtime", target_os = "linux"))]
pub(crate) mod linux_peer;
#[cfg(all(feature = "runtime", target_os = "linux"))]
use linux as builtin;

#[cfg(all(feature = "runtime", target_os = "macos"))]
pub(crate) mod macos;
#[cfg(all(feature = "runtime", target_os = "macos"))]
mod macos_peer;
#[cfg(all(feature = "runtime", target_os = "macos"))]
pub(crate) mod macos_private;

#[cfg(all(feature = "runtime", target_os = "macos"))]
pub async fn create_station_private_key(key: HardwareKeyRequest) -> std::io::Result<crate::AgentKey> {
    macos_private::create(key).await
}

#[cfg(all(feature = "runtime", unix))]
pub async fn trusted_private_key_client(socket: &tokio::net::UnixStream) -> bool {
    #[cfg(target_os = "macos")]
    return macos_peer::trusted_client(socket).is_ok();
    #[cfg(target_os = "linux")]
    return linux_peer::trusted_client(socket).await;
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        let _ = socket;
        false
    }
}

#[cfg(all(feature = "runtime", target_os = "macos"))]
use macos as builtin;

#[cfg(all(feature = "runtime", any(target_os = "linux", target_os = "macos")))]
mod enrollment {
    use super::*;
    use std::io;
    pub async fn created_hardware_key(key: &HardwareKeyRequest) -> io::Result<crate::AgentKey> {
        if key.kind.source() == HardwareKeySource::Fido2 {
            fido::created(key).await
        } else {
            builtin::created_hardware_key(key).await
        }
    }
    pub async fn prepare_hardware_key(key: Option<&HardwareKeyRequest>) -> io::Result<String> {
        match key {
            Some(key) if key.kind.source() == HardwareKeySource::Fido2 => fido::prepare(key).await,
            _ => builtin::prepare_hardware_key(key).await,
        }
    }
    pub async fn supported_hardware_key_types(
        source: HardwareKeySource,
    ) -> io::Result<Vec<HardwareKeyType>> {
        if source == HardwareKeySource::Piv {
            return crate::manager::piv::enroll::supported().await;
        }
        if source == HardwareKeySource::PrivateFido2 {
            #[cfg(target_os = "linux")]
            return crate::private_tpm::fido_types().await;
            #[cfg(target_os = "macos")]
            return crate::managed::fido::supported_private_types(false).await;
        }
        if source == HardwareKeySource::PasswordFido2 {
            return crate::managed::fido::supported_private_types(true).await;
        }
        if source == HardwareKeySource::StationPrivate {
            #[cfg(target_os = "macos")]
            {
                macos_private::list().await?;
                return Ok(vec![HardwareKeyType::StationPrivateP384]);
            }
            #[cfg(target_os = "linux")]
            {
                crate::private_tpm::check().await?;
                return Ok(vec![HardwareKeyType::StationPrivateP384]);
            }
        }
        if source == HardwareKeySource::Fido2 {
            fido::supported().await
        } else {
            builtin::supported_hardware_key_types(source).await
        }
    }
}
#[cfg(all(feature = "runtime", any(target_os = "linux", target_os = "macos")))]
pub use enrollment::{created_hardware_key, prepare_hardware_key, supported_hardware_key_types};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HardwareKeySource {
    #[default]
    Tpm,
    Fido2,
    PrivateFido2,
    PasswordFido2,
    Piv,
    SecureEnclave,
    StationPrivate,
}

impl HardwareKeySource {
    #[cfg(target_os = "macos")]
    pub const LOCAL: &'static [Self] = &[Self::SecureEnclave, Self::StationPrivate, Self::PrivateFido2, Self::PasswordFido2, Self::Piv, Self::Fido2];
    #[cfg(target_os = "linux")]
    pub const LOCAL: &'static [Self] = &[Self::Tpm, Self::StationPrivate, Self::PrivateFido2, Self::PasswordFido2, Self::Piv, Self::Fido2];
    #[cfg(not(any(target_os = "linux",target_os = "macos")))]
    pub const LOCAL: &'static [Self] = &[Self::Tpm, Self::Fido2];

    /// Controls visibility only. The Host and signer independently verify live peers.
    pub fn offered_in_client(self) -> bool {
        #[cfg(target_os = "linux")]
        if self == Self::StationPrivate {
            static SYSTEM_CLIENT: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
            return *SYSTEM_CLIENT.get_or_init(|| {
                std::fs::read_to_string("/proc/self/attr/apparmor/current")
                    .or_else(|_| std::fs::read_to_string("/proc/self/attr/current"))
                    .is_ok_and(|label| label.trim() == "polar-station-private-client (enforce)")
            });
        }
        true
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::SecureEnclave => "Secure Enclave (compatibility)",
            Self::StationPrivate if cfg!(target_os = "macos") => "Secure Enclave · Polar SSH private",
            Self::StationPrivate => "TPM · Polar SSH private",
            Self::Tpm => "TPM · this computer",
            Self::PrivateFido2 => "FIDO2 · System protection",
            Self::PasswordFido2 => "FIDO2 · Password protection",
            Self::Piv => "PIV smart card",
            Self::Fido2 => "FIDO2 security key",
        }
    }

    pub fn agent_source(self) -> AgentSource {
        match self {
            Self::SecureEnclave => AgentSource::SecureEnclave,
            Self::StationPrivate | Self::PrivateFido2 => AgentSource::StationPrivate,
            Self::Tpm => AgentSource::Tpm,
            Self::PasswordFido2 => AgentSource::PasswordFido2,
            Self::Piv => AgentSource::Piv,
            Self::Fido2 => AgentSource::Fido2,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HardwareKeyType {
    SecureEnclaveP384,
    StationPrivateP384,
    PrivateFidoP256,
    PrivateFidoEd25519,
    PasswordFidoP256,
    PasswordFidoEd25519,
    EcdsaP256,
    EcdsaP384,
    EcdsaP521,
    Rsa2048,
    EcdsaSk,
    Ecdsa384Sk,
    Ed25519Sk,
    PrivateFidoP384,
    PasswordFidoP384,
    Piv9aP384,
    Piv9aP256,
    Piv9cP384,
    Piv9cP256,
}

impl HardwareKeyType {
    pub const ALL: [Self; 19] = [
        Self::Piv9aP384,
        Self::Piv9aP256,
        Self::Piv9cP384,
        Self::Piv9cP256,
        Self::SecureEnclaveP384,
        Self::StationPrivateP384,
        Self::PrivateFidoP384,
        Self::PrivateFidoP256,
        Self::PrivateFidoEd25519,
        Self::PasswordFidoP384,
        Self::PasswordFidoP256,
        Self::PasswordFidoEd25519,
        Self::EcdsaP256,
        Self::EcdsaP384,
        Self::EcdsaP521,
        Self::Rsa2048,
        Self::EcdsaSk,
        Self::Ecdsa384Sk,
        Self::Ed25519Sk,
    ];

    pub fn source(self) -> HardwareKeySource {
        match self {
            Self::Piv9aP384 | Self::Piv9aP256 | Self::Piv9cP384 | Self::Piv9cP256 => HardwareKeySource::Piv,
            Self::SecureEnclaveP384 => HardwareKeySource::SecureEnclave,
            Self::StationPrivateP384 => HardwareKeySource::StationPrivate,
            Self::PasswordFidoP384 | Self::PasswordFidoP256 | Self::PasswordFidoEd25519 => HardwareKeySource::PasswordFido2,
            Self::PrivateFidoP384 | Self::PrivateFidoP256 | Self::PrivateFidoEd25519 => HardwareKeySource::PrivateFido2,
            Self::EcdsaP256 | Self::EcdsaP384 | Self::EcdsaP521 | Self::Rsa2048 => {
                HardwareKeySource::Tpm
            }
            Self::EcdsaSk | Self::Ecdsa384Sk | Self::Ed25519Sk => HardwareKeySource::Fido2,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Piv9aP384 => "9A · ECDSA P-384",
            Self::Piv9aP256 => "9A · ECDSA P-256",
            Self::Piv9cP384 => "9C · ECDSA P-384",
            Self::Piv9cP256 => "9C · ECDSA P-256",
            Self::SecureEnclaveP384 | Self::StationPrivateP384 => "ECDSA P-384",
            Self::EcdsaP256 => "ECDSA P-256",
            Self::EcdsaP384 => "ECDSA P-384",
            Self::EcdsaP521 => "ECDSA P-521",
            Self::Rsa2048 => "RSA 2048",
            Self::PasswordFidoP256 | Self::PrivateFidoP256 | Self::EcdsaSk => "ECDSA P-256 · security key",
            Self::PasswordFidoP384 | Self::PrivateFidoP384 | Self::Ecdsa384Sk => "ECDSA P-384 · security key",
            Self::PasswordFidoEd25519 | Self::PrivateFidoEd25519 | Self::Ed25519Sk => "Ed25519 · security key",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HardwareKeyRequest {
    pub name: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub require_biometry: bool,
    pub kind: HardwareKeyType,
}

impl HardwareKeyRequest {
    pub const NAME_GUIDANCE: &str =
        "Enter 1–48 characters using letters, numbers, spaces, hyphens or underscores.";

    pub fn valid_name(&self) -> bool {
        (!self.require_biometry || matches!(self.kind, HardwareKeyType::SecureEnclaveP384 | HardwareKeyType::StationPrivateP384))
            && Self::valid_label(&self.name)
    }

    pub(crate) fn valid_label(name: &str) -> bool {
        let name = name.trim_matches(' ');
        !name.is_empty()
            && name.chars().count() <= 48
            && name
                .chars()
                .all(|c| c.is_alphanumeric() || matches!(c, ' ' | '-' | '_'))
    }
}



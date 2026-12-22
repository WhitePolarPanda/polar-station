use super::*;
use zeroize::Zeroizing;

use crate::{AgentKey, HardwareKeyRequest, HardwareKeyType};
use russh::keys::ssh_key::public::KeyData;

#[derive(serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Record {
    version: u8,
    name: String,
    public: String,
    verify: bool,
    handle: Zeroizing<Vec<u8>>,
}

impl Record {
    pub(crate) fn from_identity(key: &FidoIdentity, name: &str) -> io::Result<Self> {
        let record = Self {
            version: 1,
            name: name.trim_matches(' ').into(),
            public: key.public_key()?,
            verify: key.0.verify,
            handle: key.0.handle.clone(),
        };
        record.entry()?;
        Ok(record)
    }

    fn key(&self) -> io::Result<PublicKey> {
        if self.version != 1 || !(1..=4096).contains(&self.handle.len()) {
            return Err(invalid());
        }
        let key = PublicKey::from_openssh(&self.public).map_err(|_| invalid())?;
        let (kind, app) = match key.key_data() {
            KeyData::SkEcdsaSha2NistP384(k) => (HardwareKeyType::Ecdsa384Sk, k.application()),
            KeyData::SkEcdsaSha2NistP256(k) => (HardwareKeyType::EcdsaSk, k.application()),
            KeyData::SkEd25519(k) => (HardwareKeyType::Ed25519Sk, k.application()),
            _ => return Err(invalid()),
        };
        let request = HardwareKeyRequest {
            kind,
            name: self.name.clone(),
            require_biometry: false,
        };
        if app.as_bytes() != APPLICATION.to_bytes()
            || !request.valid_name()
            || !key.comment().is_empty()
            || key.to_openssh().map_err(|_| invalid())? != self.public
        {
            return Err(invalid());
        }
        Ok(key)
    }

    pub fn entry(&self) -> io::Result<AgentKey> {
        let key = self.key()?;
        Ok(AgentKey {
            identity: DeviceKey {
                source: AgentSource::StationPrivate,
                fingerprint: key.fingerprint(HashAlg::Sha256).to_string(),
                wait_for_unlock: false,
            },
            public_key: self.public.clone(),
            comment: self.name.clone(),
        })
    }

    pub fn encode(&self) -> io::Result<Zeroizing<Vec<u8>>> {
        self.key()?;
        let mut data = Zeroizing::new(Vec::with_capacity(2048 + self.handle.len() * 4));
        serde_json::to_writer(&mut *data, self).map_err(|_| invalid())?;
        Ok(data)
    }

    pub fn decode(data: &[u8]) -> io::Result<Self> {
        if data.len() > 24576 {
            return Err(invalid());
        }
        let record: Self = serde_json::from_slice(data).map_err(|_| invalid())?;
        record.key()?;
        Ok(record)
    }

    pub(crate) fn open(self) -> io::Result<FidoIdentity> {
        let public = self.key()?;
        Ok(FidoIdentity(
            Arc::new(Enrolled {
                device: None,
                handle: self.handle,
                public,
                verify: self.verify,
            }),
            AgentSource::StationPrivate,
        ))
    }

    pub async fn create(
        request: HardwareKeyRequest,
        verify: bool,
        mut channel: Option<&mut tokio::net::UnixStream>,
    ) -> io::Result<Self> {
        if !request.valid_name() || request.require_biometry {
            return Err(invalid());
        }
        let alg = match request.kind {
            HardwareKeyType::Ecdsa384Sk => Cose::Es384,
            HardwareKeyType::EcdsaSk => Cose::Es256,
            HardwareKeyType::Ed25519Sk => Cose::Ed25519,
            kind => enrollment_algorithm(kind, false).ok_or(io::ErrorKind::Unsupported)?,
        };
        let device = selection::choose(alg, verify, channel.as_deref_mut()).await?;
        Self::from_identity(
            &FidoIdentity::enroll_with_input(device, alg, verify, channel).await?,
            &request.name,
        )
    }

    #[cfg(target_os = "linux")]
    pub async fn authenticate(
        self,
        exchange: crate::private_tpm::Exchange,
        approved: Option<&crate::PrivateKeyBinding>,
        channel: &mut tokio::net::UnixStream,
    ) -> io::Result<Vec<u8>> {
        let request = exchange.verified_request(&self.entry()?, approved)?;
        let key = self.open()?;
        let auth = key.0.authorize(Some(channel)).await?;
        tokio::task::spawn_blocking(move || key.0.sign(&request, auth))
            .await
            .map_err(io::Error::other)?
    }
}



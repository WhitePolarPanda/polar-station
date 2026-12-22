//! Bind a signing provider to the current verified SSH user authentication.

use russh::{
    keys::{agent::AgentIdentity, ssh_encoding::Encode, Algorithm, Error, HashAlg, PublicKey},
    AgentAuthError, Signer,
};

pub(super) struct UserAuthSigner<'a, S> {
    key: &'a PublicKey,
    hash: Option<HashAlg>,
    request: Vec<u8>,
    signer: S,
}

impl<'a, S> UserAuthSigner<'a, S> {
    pub(super) fn new(
        session_id: &[u8],
        user: &str,
        key: &'a PublicKey,
        hash: Option<HashAlg>,
        signer: S,
    ) -> Result<Self, Error> {
        let request = user_auth_request(session_id, user, key, hash)?;
        Ok(Self {
            key,
            hash,
            request,
            signer,
        })
    }
}

pub(crate) fn user_auth_request(
    session_id: &[u8],
    user: &str,
    key: &PublicKey,
    hash: Option<HashAlg>,
) -> Result<Vec<u8>, Error> {
    let algorithm = match key.algorithm() {
        Algorithm::Rsa { .. } => Algorithm::Rsa { hash },
        algorithm => algorithm,
    };
    // RFC 4252 §7. Reuse the client's SSH wire encoder.
    let mut request = Vec::new();
    session_id.encode(&mut request)?;
    50u8.encode(&mut request)?;
    user.encode(&mut request)?;
    "ssh-connection".encode(&mut request)?;
    "publickey".encode(&mut request)?;
    true.encode(&mut request)?;
    algorithm.encode(&mut request)?;
    key.to_bytes()?.encode(&mut request)?;
    Ok(request)
}

impl<S: Signer<Error = AgentAuthError> + Send> Signer for UserAuthSigner<'_, S> {
    type Error = AgentAuthError;

    async fn auth_sign(
        &mut self,
        identity: &AgentIdentity,
        hash: Option<HashAlg>,
        request: Vec<u8>,
    ) -> Result<Vec<u8>, Self::Error> {
        let AgentIdentity::PublicKey { key, .. } = identity else {
            return Err(Error::AgentFailure.into());
        };
        if key.key_data() != self.key.key_data() || hash != self.hash || request != self.request {
            return Err(Error::AgentFailure.into());
        }
        self.signer.auth_sign(identity, hash, request).await
    }
}



//! ML-DSA-44/Ed25519 composite keys and signatures.

mod keys;

pub use keys::{MlDsa44Ed25519Keypair, MlDsa44Ed25519PrivateKey, MlDsa44Ed25519PublicKey};

use super::CompositeMessage;
use crate::{Algorithm, Error, Result, Signature};
use encoding::Writer;
use ml_dsa::{EncodedSignature, MlDsa44};
use rand_core::TryCryptoRng;
use signature::{RandomizedSigner, Signer, Verifier};

const LABEL: &[u8] = b"COMPSIG-MLDSA44-Ed25519-SHA512";

/// SSH encodes this pair as the raw ML-DSA signature followed by the raw Ed25519 signature.
fn encode_signature(
    (pq, ed25519): (ml_dsa::Signature<MlDsa44>, ed25519_dalek::Signature),
) -> Result<Signature> {
    Signature::new_with(
        Algorithm::MlDsa44Ed25519,
        MlDsa44Ed25519PublicKey::SIGNATURE_SIZE,
        |out| {
            out.write(&pq.encode())?;
            out.write(&ed25519.to_bytes())
        },
    )
}

impl MlDsa44Ed25519Keypair {
    fn sign_with_ctx(&self, msg: &[u8], ctx: &[u8]) -> Result<Signature> {
        let message = CompositeMessage::new(LABEL, msg, ctx)?;
        let pq = ml_dsa::SigningKey::<MlDsa44>::from_seed(&self.private.mldsa);
        let classical = ed25519_dalek::SigningKey::from(self.private.ed25519());
        encode_signature(message.sign(pq.expanded_key(), &classical)?)
    }
}

impl Signer<Signature> for MlDsa44Ed25519Keypair {
    fn try_sign(&self, msg: &[u8]) -> signature::Result<Signature> {
        Ok(self.sign_with_ctx(msg, &[])?)
    }
}

impl RandomizedSigner<Signature> for MlDsa44Ed25519Keypair {
    fn try_sign_with_rng<R: TryCryptoRng + ?Sized>(
        &self,
        rng: &mut R,
        msg: &[u8],
    ) -> signature::Result<Signature> {
        let message = CompositeMessage::new(LABEL, msg, &[])?;
        let pq = ml_dsa::SigningKey::<MlDsa44>::from_seed(&self.private.mldsa);
        let classical = ed25519_dalek::SigningKey::from(self.private.ed25519());
        let signatures = message.sign_with_rng(pq.expanded_key(), &classical, rng)?;
        Ok(encode_signature(signatures)?)
    }
}

impl MlDsa44Ed25519PublicKey {
    fn verify_with_ctx(&self, msg: &[u8], ctx: &[u8], bytes: &[u8]) -> Result<()> {
        if bytes.len() != Self::SIGNATURE_SIZE {
            return Err(Error::Signature);
        }

        let message = CompositeMessage::new(LABEL, msg, ctx)?;
        let (pq_sig, ed25519_sig) = bytes.split_at(size_of::<EncodedSignature<MlDsa44>>());
        let pq_sig =
            ml_dsa::Signature::<MlDsa44>::try_from(pq_sig).map_err(|_| Error::Signature)?;
        let ed25519_sig =
            ed25519_dalek::Signature::from_slice(ed25519_sig).map_err(|_| Error::Signature)?;
        let pq = ml_dsa::VerifyingKey::<MlDsa44>::decode(&self.mldsa);
        message.verify(
            &pq,
            &pq_sig,
            || ed25519_dalek::VerifyingKey::try_from(self.ed25519()),
            &ed25519_sig,
        )
    }
}

impl Verifier<Signature> for MlDsa44Ed25519PublicKey {
    fn verify(&self, msg: &[u8], signature: &Signature) -> signature::Result<()> {
        if signature.algorithm() != self.algorithm() {
            return Err(Error::Signature.into());
        }
        Ok(self.verify_with_ctx(msg, &[], signature.as_bytes())?)
    }
}



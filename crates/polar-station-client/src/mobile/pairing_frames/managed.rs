//! Paired signaling uses the same Node IDs and local signers as enrollment.
use anyhow::{ensure, Result};
use polar_identity::signed_identity::NodeIdSignatureVerifier;
use polar_identity::{IdentityKeypair, NodeId, SignatureBytes, SignatureVerifier};
use polar_station_protocol::mobile_pairing::{MobileRtcContext, MobileRtcSignal};

/// dtls 0.17 constructs WebPKI verifiers with the process default. Multiple
/// Rustls backends can be enabled by Cargo feature unification. Respect an
/// embedding application's choice, including a concurrent initialization.
#[cfg(feature = "tunnel-rtc")]
pub fn prepare_dtls() {
    use tokio_rustls::rustls::crypto;
    if crypto::CryptoProvider::get_default().is_none() {
        let _ = crypto::ring::default_provider().install_default();
    }
}

pub const WINDOW_MS: i64 = 20_000;

#[derive(Clone, Copy)]
pub enum Step<'a> {
    Challenge,
    Offer,
    Answer(&'a str),
}

impl Step<'_> {
    fn bytes(&self, ctx: &MobileRtcContext, sdp: &str) -> Result<Vec<u8>> {
        ensure!(
            sdp.len() <= 64 * 1024 && sdp.is_empty() == matches!(self, Self::Challenge),
            "Invalid RTC description"
        );
        let (direction, request) = match self {
            Self::Challenge => ("host-challenge", ""),
            Self::Offer => ("phone-offer", ""),
            Self::Answer(signature) => ("host-answer", *signature),
        };
        Ok(ctx.statement(direction, sdp, request)?)
    }
    pub fn sign(
        self,
        ctx: MobileRtcContext,
        sdp: String,
        signer: &IdentityKeypair,
    ) -> Result<MobileRtcSignal> {
        let signature = signer.sign(&self.bytes(&ctx, &sdp)?).to_hex();
        Ok(MobileRtcSignal {
            context: ctx,
            sdp,
            signature,
        })
    }
    /// Always use a locally established context or independently match the
    /// nodes, pairing and fresh phone nonce before accepting the challenge.
    pub fn verify(
        self,
        expected: &MobileRtcContext,
        signal: &MobileRtcSignal,
        now: i64,
    ) -> Result<()> {
        ensure!(
            &signal.context == expected
                && now < expected.expires_ms
                && expected.expires_ms <= now.saturating_add(WINDOW_MS),
            "Invalid or expired RTC binding"
        );
        let signer = match self {
            Self::Offer => &expected.device,
            _ => &expected.host,
        };
        ensure!(signal.signature.len() == 128, "Invalid RTC signature");
        NodeIdSignatureVerifier.verify_signature(
            &NodeId::from_hex(signer)?,
            &self.bytes(expected, &signal.sdp)?,
            &SignatureBytes::from_hex(&signal.signature)?,
        )?;
        Ok(())
    }
}



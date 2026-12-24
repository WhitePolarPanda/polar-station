//! P-256 SPAKE2 for the short-lived LAN invitation. Only a confirmed exchange
//! can open a protected enrollment channel.

use crate::{EncryptedFrameReader, EncryptedFrameWriter, FrameDirection};
use crate::mobile_wire::{MobileAddressV1, MOBILE_ADDRESS_LIMIT};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use hkdf::Hkdf;
use pakery_core::crypto::CpaceGroup;
use pakery_crypto::{P256Group, Spake2P256};
use pakery_spake2::{PartyA, PartyAState, PartyB, PartyBState, Spake2Output};
use sha2::{Digest, Sha256, Sha512};
use std::fmt;
use uuid::Uuid;
use zeroize::Zeroizing;

const DOMAIN: &[u8] = b"polar-station-mobile/pair/v1";
const QR_DOMAIN: &[u8] = b"polar-station-mobile/pair/qr/v2";
const QR_PREFIX: &str = "polar-station://pair/v2?offer=";
const PHONE: &[u8] = b"phone";
const HOST: &[u8] = b"host";

#[derive(Clone, Copy, PartialEq, Eq)]
enum Side {
    Phone,
    Host,
}

enum ExchangeState {
    Phone(PartyAState<Spake2P256>),
    Host(PartyBState<Spake2P256>),
}

pub struct MobilePairingExchange {
    offer: Uuid,
    state: ExchangeState,
}

pub struct MobilePairingConfirmation {
    offer: Uuid,
    side: Side,
    output: Spake2Output,
}

pub struct MobileEnrollmentChannel {
    pub reader: EncryptedFrameReader,
    pub writer: EncryptedFrameWriter,
    pub binding: [u8; 32],
}

/// A display-only, one-use capability created by the desktop client.
pub struct MobileQrInvitation {
    offer_id: Uuid,
    secret: Zeroizing<[u8; 32]>,
    addresses: Vec<MobileAddressV1>,
}

impl MobileQrInvitation {
    pub fn generate(offer_id: Uuid) -> Result<Self, InvalidMobilePairing> {
        if offer_id.is_nil() {
            return Err(InvalidMobilePairing);
        }
        let mut secret = Zeroizing::new([0; 32]);
        getrandom::fill(secret.as_mut()).map_err(|_| InvalidMobilePairing)?;
        Ok(Self { offer_id, secret, addresses: Vec::new() })
    }

    pub fn parse(text: &str) -> Result<Self, InvalidMobilePairing> {
        let (id, encoded) = text
            .strip_prefix(QR_PREFIX)
            .and_then(|value| value.split_once("&secret="))
            .ok_or(InvalidMobilePairing)?;
        let (encoded, routes) = encoded.split_once("&addresses=").map_or((encoded, None), |(secret, routes)| (secret, Some(routes)));
        if id.len() != 36 || encoded.len() != 43 {
            return Err(InvalidMobilePairing);
        }
        let offer_id = Uuid::parse_str(id).map_err(|_| InvalidMobilePairing)?;
        if offer_id.is_nil() || offer_id.to_string() != id {
            return Err(InvalidMobilePairing);
        }
        let mut secret = Zeroizing::new([0; 32]);
        if URL_SAFE_NO_PAD
            .decode_slice(encoded, secret.as_mut())
            .map_err(|_| InvalidMobilePairing)?
            != secret.len()
        {
            return Err(InvalidMobilePairing);
        }
        let addresses = match routes {
            Some(value) if value.len() <= 2048 => {
                let bytes = URL_SAFE_NO_PAD.decode(value).map_err(|_| InvalidMobilePairing)?;
                serde_json::from_slice(&bytes).map_err(|_| InvalidMobilePairing)?
            }
            Some(_) => return Err(InvalidMobilePairing),
            None => Vec::new(),
        };
        Self { offer_id, secret, addresses: Vec::new() }.with_addresses(addresses)
    }

    pub fn offer_id(&self) -> Uuid {
        self.offer_id
    }

    pub fn addresses(&self) -> &[MobileAddressV1] {
        &self.addresses
    }

    pub fn with_addresses(mut self, addresses: Vec<MobileAddressV1>) -> Result<Self, InvalidMobilePairing> {
        if addresses.len() > MOBILE_ADDRESS_LIMIT || addresses.iter().any(|address| !address.validate()) {
            return Err(InvalidMobilePairing);
        }
        self.addresses = addresses;
        Ok(self)
    }

    pub fn encode(&self) -> Zeroizing<String> {
        let secret = Zeroizing::new(URL_SAFE_NO_PAD.encode(self.secret.as_ref()));
        let mut invitation = Zeroizing::new(format!(
            "{QR_PREFIX}{}&secret={}",
            self.offer_id,
            secret.as_str()
        ));
        if !self.addresses.is_empty() {
            invitation.push_str("&addresses=");
            URL_SAFE_NO_PAD.encode_string(serde_json::to_vec(&self.addresses).expect("addresses serialize"), &mut invitation);
        }
        invitation
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InvalidMobilePairing;

impl fmt::Display for InvalidMobilePairing {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("Station mobile pairing authentication failed")
    }
}

impl std::error::Error for InvalidMobilePairing {}

impl MobilePairingExchange {
    pub fn phone(code: &str, offer: Uuid) -> Result<(Vec<u8>, Self), InvalidMobilePairing> {
        Self::start_code(code, offer, Side::Phone)
    }

    pub fn host(code: &str, offer: Uuid) -> Result<(Vec<u8>, Self), InvalidMobilePairing> {
        Self::start_code(code, offer, Side::Host)
    }

    pub fn phone_qr(invite: &MobileQrInvitation) -> Result<(Vec<u8>, Self), InvalidMobilePairing> {
        Self::start(
            invite.secret.as_ref(),
            invite.offer_id,
            Side::Phone,
            QR_DOMAIN,
        )
    }

    pub fn host_qr(invite: &MobileQrInvitation) -> Result<(Vec<u8>, Self), InvalidMobilePairing> {
        Self::start(
            invite.secret.as_ref(),
            invite.offer_id,
            Side::Host,
            QR_DOMAIN,
        )
    }

    fn start_code(
        code: &str,
        offer: Uuid,
        side: Side,
    ) -> Result<(Vec<u8>, Self), InvalidMobilePairing> {
        if code.len() != 6 || !code.bytes().all(|byte| byte.is_ascii_digit()) || offer.is_nil() {
            return Err(InvalidMobilePairing);
        }
        Self::start(code.as_bytes(), offer, side, DOMAIN)
    }

    fn start(
        secret: &[u8],
        offer: Uuid,
        side: Side,
        domain: &[u8],
    ) -> Result<(Vec<u8>, Self), InvalidMobilePairing> {
        let mut hash = Sha512::new();
        hash.update(domain);
        hash.update(b"/password/");
        hash.update(secret);
        let expanded = Zeroizing::new(<[u8; 64]>::from(hash.finalize()));
        let password = P256Group::scalar_from_wide_bytes(expanded.as_ref())
            .map_err(|_| InvalidMobilePairing)?;
        let mut rng = rand_core::UnwrapErr(getrandom::SysRng);
        let context = [domain, offer.as_bytes()].concat();
        let (share, state) = match side {
            Side::Phone => {
                let (share, state) =
                    PartyA::<Spake2P256>::start(&password, PHONE, HOST, &context, &mut rng)
                        .map_err(|_| InvalidMobilePairing)?;
                (share, ExchangeState::Phone(state))
            }
            Side::Host => {
                let (share, state) =
                    PartyB::<Spake2P256>::start(&password, PHONE, HOST, &context, &mut rng)
                        .map_err(|_| InvalidMobilePairing)?;
                (share, ExchangeState::Host(state))
            }
        };
        Ok((share, Self { offer, state }))
    }

    pub fn finish(
        self,
        peer_share: &[u8],
    ) -> Result<MobilePairingConfirmation, InvalidMobilePairing> {
        let (side, output) = match self.state {
            ExchangeState::Phone(state) => (Side::Phone, state.finish(peer_share)),
            ExchangeState::Host(state) => (Side::Host, state.finish(peer_share)),
        };
        Ok(MobilePairingConfirmation {
            offer: self.offer,
            side,
            output: output.map_err(|_| InvalidMobilePairing)?,
        })
    }
}

impl MobilePairingConfirmation {
    pub fn mac(&self) -> &[u8] {
        &self.output.confirmation_mac
    }

    pub fn confirm(self, mac: &[u8]) -> Result<MobileEnrollmentChannel, InvalidMobilePairing> {
        self.output
            .verify_peer_confirmation(mac)
            .map_err(|_| InvalidMobilePairing)?;
        let hkdf = Hkdf::<Sha256>::new(
            Some(self.offer.as_bytes()),
            self.output.session_key.as_bytes(),
        );
        let mut phone_to_host = Zeroizing::new([0u8; 32]);
        let mut host_to_phone = Zeroizing::new([0u8; 32]);
        let mut binding = [0u8; 32];
        hkdf.expand(
            b"polar-station-mobile/pair/v1/consent-binding",
            &mut binding,
        )
        .map_err(|_| InvalidMobilePairing)?;
        hkdf.expand(
            b"polar-station-mobile/pair/v1/phone-to-host",
            phone_to_host.as_mut(),
        )
        .map_err(|_| InvalidMobilePairing)?;
        hkdf.expand(
            b"polar-station-mobile/pair/v1/host-to-phone",
            host_to_phone.as_mut(),
        )
        .map_err(|_| InvalidMobilePairing)?;
        let (send_key, send_direction, receive_key, receive_direction) = match self.side {
            Side::Phone => (
                *phone_to_host,
                FrameDirection::ClientToHost,
                *host_to_phone,
                FrameDirection::HostToClient,
            ),
            Side::Host => (
                *host_to_phone,
                FrameDirection::HostToClient,
                *phone_to_host,
                FrameDirection::ClientToHost,
            ),
        };
        Ok(MobileEnrollmentChannel {
            reader: EncryptedFrameReader::new(receive_key, receive_direction),
            writer: EncryptedFrameWriter::new(send_key, send_direction),
            binding,
        })
    }
}

/// One use, bounded by both the outstanding phone request and a PSH challenge.
/// The offer and answer are signed in full, including their ICE and DTLS fields.
#[derive(Clone, serde::Serialize, serde::Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct MobileRtcContext {
    pub host: String,
    pub device: String,
    pub offer: Uuid,
    pub revision: u64,
    pub phone_nonce: [u8; 32],
    pub host_nonce: [u8; 32],
    pub expires_ms: i64,
}

#[derive(Clone, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MobileRtcSignal {
    pub context: MobileRtcContext,
    pub sdp: String,
    pub signature: String,
}

impl MobileRtcContext {
    pub fn nonce() -> Result<[u8; 32], InvalidMobilePairing> {
        let mut value = [0; 32];
        getrandom::fill(&mut value).map_err(|_| InvalidMobilePairing)?;
        Ok(value)
    }
    pub fn statement(
        &self,
        direction: &str,
        sdp: &str,
        request: &str,
    ) -> serde_json::Result<Vec<u8>> {
        serde_json::to_vec(&(
            "polar-station-mobile/rtc/v1",
            direction,
            self,
            <[u8; 32]>::from(Sha256::digest(sdp.as_bytes())),
            request,
        ))
    }
    pub fn matches_certificate(sdp: &str, leaf: &[u8]) -> bool {
        if leaf.is_empty() {
            return false;
        }
        let expected = Sha256::digest(leaf)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect::<Vec<_>>()
            .join(":");
        let mut fingerprints = sdp
            .lines()
            .filter_map(|line| line.strip_prefix("a=fingerprint:"));
        let valid = |line: &str| {
            line.strip_prefix("sha-256 ")
                .is_some_and(|s| s.eq_ignore_ascii_case(&expected))
        };
        fingerprints.next().is_some_and(valid) && fingerprints.all(valid)
    }
}



//! PIV application protocol. GET METADATA is optional; a standard certificate
//! identifies a key but cannot prove the PIN or touch policy.
use crate::{Algorithm, Error, Key, PinPolicy, Slot, TouchPolicy, Transport};
use sha2::{Digest, Sha256, Sha384};
use std::io::Read;
use x509_cert::{der::Decode, Certificate};
use zeroize::Zeroizing;

const MAX_DATA: usize = 16 * 1024;

pub(super) fn select(device: &mut dyn Transport) -> Result<(), Error> {
    exchange(
        device,
        &[0, 0xa4, 4, 0, 11, 0xa0, 0, 0, 3, 8, 0, 0, 0x10, 0, 1, 0],
    )?;
    Ok(())
}

fn status(word: u16) -> Error {
    match word {
        0x63c0 | 0x6983 => Error::PinBlocked,
        0x63c1..=0x63cf => Error::WrongPin((word & 15) as u8),
        0x6982 | 0x6985 => Error::Authorization,
        0x6a82 | 0x6a88 => Error::NotFound,
        0x6a81 | 0x6d00 | 0x6e00 => Error::Unsupported,
        _ => Error::Card(word),
    }
}

pub(super) fn exchange(device: &mut dyn Transport, command: &[u8]) -> Result<Vec<u8>, Error> {
    let mut data = Vec::new();
    let mut reply = device.transmit(command)?;
    // Only continue a pending response. Never replay the original command.
    for _ in 0..64 {
        let [payload @ .., high, low] = reply.as_slice() else {
            return Err(Error::Malformed);
        };
        if data.len() + payload.len() > MAX_DATA {
            return Err(Error::Malformed);
        }
        data.extend_from_slice(payload);
        match (*high, *low) {
            (0x90, 0) => return Ok(data),
            (0x61, n) => reply = device.transmit(&[0, 0xc0, 0, 0, n])?,
            (a, b) => return Err(status(u16::from_be_bytes([a, b]))),
        }
    }
    Err(Error::Malformed)
}

pub(super) fn verify(device: &mut dyn Transport, pin: &[u8]) -> Result<(), Error> {
    if !(6..=8).contains(&pin.len()) || !pin.iter().all(u8::is_ascii_digit) {
        return Err(Error::PinFormat);
    }
    let mut command = Zeroizing::new([0xff; 13]);
    command[..5].copy_from_slice(&[0, 0x20, 0, 0x80, 8]);
    command[5..5 + pin.len()].copy_from_slice(pin);
    match device.transmit(&command[..])?.as_slice() {
        [0x90, 0] => Ok(()),
        [hi, lo] => Err(status(u16::from_be_bytes([*hi, *lo]))),
        _ => Err(Error::Malformed),
    }
}

// Single-octet tags in the PIV templates used here. Reject indefinite,
// overlong and duplicate fields even if the desired field came first.
fn field(mut data: &[u8], tag: u8) -> Result<Option<&[u8]>, Error> {
    let mut found = None;
    while !data.is_empty() {
        let [kind, rest @ ..] = data else {
            return Err(Error::Malformed);
        };
        let (len, body) = match rest {
            [n @ 0..=127, tail @ ..] => (*n as usize, tail),
            [0x81, n @ 128..=255, tail @ ..] => (*n as usize, tail),
            [0x82, h, l, tail @ ..] if *h != 0 => (u16::from_be_bytes([*h, *l]) as usize, tail),
            _ => return Err(Error::Malformed),
        };
        let (value, tail) = body.split_at_checked(len).ok_or(Error::Malformed)?;
        if *kind == tag && found.replace(value).is_some() {
            return Err(Error::Malformed);
        }
        data = tail;
    }
    Ok(found)
}

pub(super) fn required(data: &[u8], tag: u8) -> Result<&[u8], Error> {
    field(data, tag)?.ok_or(Error::Malformed)
}

pub(super) fn inspect(device: &mut dyn Transport, slot: Slot) -> Result<Key, Error> {
    let meta = match exchange(device, &[0, 0xf7, 0, slot as u8]) {
        Ok(m) => m,
        Err(Error::Unsupported | Error::NotFound | Error::Card(0x6a86)) => {
            return certificate(device, slot)
        }
        Err(error) => return Err(error),
    };
    metadata_key(&meta, slot)
}

pub(super) fn metadata_key(meta: &[u8], slot: Slot) -> Result<Key, Error> {
    let algorithm = match required(meta, 1)? {
        [0x11] => Algorithm::P256,
        [0x14] => Algorithm::P384,
        _ => return Err(Error::Unsupported),
    };
    let (pin, touch) = match field(meta, 2)? {
        Some([p, t]) => (PinPolicy::from_code(*p), TouchPolicy::from_code(*t)),
        None => (PinPolicy::Unknown, TouchPolicy::Unknown),
        _ => return Err(Error::Malformed),
    };
    let point = required(required(meta, 4)?, 0x86)?;
    Key::new(slot, algorithm, point, pin, touch)
}

fn certificate(device: &mut dyn Transport, slot: Slot) -> Result<Key, Error> {
    let id = match slot {
        Slot::Authentication => 5,
        Slot::Signature => 10,
        Slot::KeyManagement => 11,
        Slot::CardAuthentication => 1,
    };
    let obj = exchange(
        device,
        &[0, 0xcb, 0x3f, 0xff, 5, 0x5c, 3, 0x5f, 0xc1, id, 0],
    )?;
    let template = required(&obj, 0x53)?;
    let bytes = required(template, 0x70)?;
    let mut inflated = Vec::new();
    let der = match field(template, 0x71)? {
        Some([0]) | None => bytes,
        Some([1]) => {
            flate2::read::GzDecoder::new(bytes)
                .take(MAX_DATA as u64 + 1)
                .read_to_end(&mut inflated)
                .map_err(|_| Error::Malformed)?;
            if inflated.len() > MAX_DATA {
                return Err(Error::Malformed);
            }
            &inflated
        }
        _ => return Err(Error::Unsupported),
    };
    let cert = Certificate::from_der(der).map_err(|_| Error::Malformed)?;
    let spki = cert.tbs_certificate.subject_public_key_info;
    if spki.algorithm.oid.to_string() != "1.2.840.10045.2.1" {
        return Err(Error::Unsupported);
    }
    let curve = spki
        .algorithm
        .parameters
        .as_ref()
        .ok_or(Error::Malformed)?
        .decode_as::<x509_cert::der::asn1::ObjectIdentifier>()
        .map_err(|_| Error::Malformed)?;
    let algorithm = match curve.to_string().as_str() {
        "1.2.840.10045.3.1.7" => Algorithm::P256,
        "1.3.132.0.34" => Algorithm::P384,
        _ => return Err(Error::Unsupported),
    };
    Key::new(
        slot,
        algorithm,
        spki.subject_public_key.as_bytes().ok_or(Error::Malformed)?,
        PinPolicy::Unknown,
        TouchPolicy::Unknown,
    )
}

pub(super) fn sign(
    device: &mut dyn Transport,
    key: &Key,
    message: &[u8],
) -> Result<Vec<u8>, Error> {
    let digest = match key.algorithm {
        Algorithm::P256 => Sha256::digest(message).to_vec(),
        Algorithm::P384 => Sha384::digest(message).to_vec(),
    };
    let n = digest.len() as u8;
    let mut command = vec![
        0,
        0x87,
        key.algorithm as u8,
        key.slot as u8,
        n + 6,
        0x7c,
        n + 4,
        0x82,
        0,
        0x81,
        n,
    ];
    command.extend_from_slice(&digest);
    let reply = exchange(device, &command)?;
    let der = required(required(&reply, 0x7c)?, 0x82)?;
    key.verify_signature(message, der)?;
    Ok(der.to_vec())
}

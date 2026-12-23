//! Create keys only on cards which can prove an empty slot and report the
//! generated key and policies. No fallback to overwrite, import or reset.
use crate::{
    piv::{exchange, required},
    Algorithm, Error, Key, Session, Slot, Transport,
};
use aes::cipher::{Block, BlockCipherDecrypt, BlockCipherEncrypt, KeyInit};
use subtle::ConstantTimeEq;
use zeroize::{Zeroize, Zeroizing};

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Enrollment {
    pub serial: u32,
    pub slots: Vec<Slot>,
    management: u8,
}

impl Enrollment {
    pub fn key_format(&self) -> &'static str {
        match self.management {
            3 => "3DES (48 hex digits)",
            8 => "AES-128 (32 hex digits)",
            10 => "AES-192 (48 hex digits)",
            _ => "AES-256 (64 hex digits)",
        }
    }
}

// No certificate is insufficient evidence. Only an explicit empty key
// reference AND absent certificate can authorize generation.
fn vacant(card: &mut dyn Transport, slot: Slot) -> Result<bool, Error> {
    let object = match slot {
        Slot::Authentication => 5,
        Slot::Signature => 10,
        _ => return Err(Error::Unsupported),
    };
    match card.transmit(&[0, 0xf7, 0, slot as u8])?.as_slice() {
        [0x6a, 0x88] => (),
        [.., 0x90, 0] | [.., 0x61, _] => return Ok(false),
        _ => return Err(Error::UnconfirmedSlot),
    }
    match exchange(
        card,
        &[0, 0xcb, 0x3f, 0xff, 5, 0x5c, 3, 0x5f, 0xc1, object, 0],
    ) {
        Err(Error::NotFound) => Ok(true),
        Ok(_) => Ok(false),
        Err(e) => Err(e),
    }
}

fn info(card: &mut dyn Transport) -> Result<Enrollment, Error> {
    let version = exchange(card, &[0, 0xfd, 0, 0])?;
    if version.len() != 3 || version.as_slice() < &[5, 3, 0] {
        return Err(Error::Unsupported);
    }
    let serial = u32::from_be_bytes(
        exchange(card, &[0, 0xf8, 0, 0])?
            .try_into()
            .map_err(|_| Error::Malformed)?,
    );
    if serial == 0 {
        return Err(Error::UnconfirmedSlot);
    }
    let metadata = exchange(card, &[0, 0xf7, 0, 0x9b])?;
    let &[management @ (3 | 8 | 10 | 12)] = required(&metadata, 1)? else {
        return Err(Error::Unsupported);
    };
    let mut slots = vec![];
    for slot in [Slot::Authentication, Slot::Signature] {
        if vacant(card, slot)? {
            slots.push(slot);
        }
    }
    if slots.is_empty() {
        return Err(Error::Occupied);
    }
    Ok(Enrollment {
        serial,
        slots,
        management,
    })
}

impl Session {
    pub fn enrollment(&self) -> Result<Enrollment, Error> {
        self.access(|s| {
            if !s.unlocked.is_empty() {
                return Err(Error::Busy);
            }
            info(s.card.as_mut())
        })
    }

    /// Consume the exclusive session so management authorization is always
    /// discarded, even after a malformed response or a rejected credential.
    pub fn create(
        self,
        expected: &Enrollment,
        slot: Slot,
        algorithm: Algorithm,
        hex_key: &str,
    ) -> Result<Key, Error> {
        let result = self.access(|s| {
            if !s.unlocked.is_empty() || !expected.slots.contains(&slot) {
                return Err(Error::Occupied);
            }
            let card = s.card.as_mut();
            if &info(card)? != expected {
                return Err(Error::Changed);
            }
            let mut secret = Zeroizing::new([0u8; 32]);
            let size = match expected.management {
                3 | 10 => 24,
                8 => 16,
                12 => 32,
                _ => return Err(Error::Unsupported),
            };
            hex::decode_to_slice(hex_key.trim(), &mut secret[..size])
                .map_err(|_| Error::ManagementFormat)?;
            let key = &secret[..size];
            match expected.management {
                3 => authenticate::<des::TdesEde3>(card, 3, key)?,
                8 => authenticate::<aes::Aes128>(card, 8, key)?,
                10 => authenticate::<aes::Aes192>(card, 10, key)?,
                12 => authenticate::<aes::Aes256>(card, 12, key)?,
                _ => return Err(Error::Unsupported),
            }
            if &info(card)? != expected {
                return Err(Error::Changed);
            }
            generate(card, slot, algorithm).map_err(|_| Error::CreationUnknown)
        });
        self.release()?;
        result
    }
}

// PIV GENERAL AUTHENTICATE, mutual authentication of management slot 9B.
// The secret and the decrypted witness never leave this local interaction.
fn authenticate<C: BlockCipherEncrypt + BlockCipherDecrypt + KeyInit>(
    card: &mut dyn Transport,
    kind: u8,
    key: &[u8],
) -> Result<(), Error> {
    let cipher = C::new_from_slice(key).map_err(|_| Error::ManagementFormat)?;
    let reply = exchange(card, &[0, 0x87, kind, 0x9b, 4, 0x7c, 2, 0x80, 0])?;
    let witness = required(required(&reply, 0x7c)?, 0x80)?;
    let mut block = Block::<C>::default();
    if witness.len() != block.len() {
        return Err(Error::Malformed);
    }
    let mut nonce = Block::<C>::default();
    getrandom::fill(&mut nonce).map_err(|_| Error::Service)?;
    let n = block.len() as u8;
    let mut prove = Zeroizing::new(Vec::with_capacity(11 + 2 * n as usize));
    prove.extend_from_slice(&[0, 0x87, kind, 0x9b, 6 + 2 * n, 0x7c, 4 + 2 * n, 0x80, n]);
    block.copy_from_slice(witness);
    cipher.decrypt_block(&mut block);
    prove.extend_from_slice(&block);
    block.as_mut_slice().zeroize();
    prove.extend_from_slice(&[0x81, n]);
    prove.extend_from_slice(&nonce);
    cipher.encrypt_block(&mut nonce);
    let reply = exchange(card, &prove).map_err(|e| {
        if e == Error::Authorization {
            Error::ManagementDenied
        } else {
            e
        }
    })?;
    let proof = required(required(&reply, 0x7c)?, 0x82)?;
    if !bool::from(proof.ct_eq(nonce.as_slice())) {
        return Err(Error::ManagementDenied);
    }
    Ok(())
}

fn generate(card: &mut dyn Transport, slot: Slot, algorithm: Algorithm) -> Result<Key, Error> {
    let reply = exchange(
        card,
        &[
            0,
            0x47,
            0,
            slot as u8,
            11,
            0xac,
            9,
            0x80,
            1,
            algorithm as u8,
            0xaa,
            1,
            2,
            0xab,
            1,
            1,
        ],
    )?;
    // 7F49 holds a single uncompressed public point. Both curves use short lengths.
    let [0x7f, 0x49, n, body @ ..] = reply.as_slice() else {
        return Err(Error::Malformed);
    };
    if usize::from(*n) != body.len() {
        return Err(Error::Malformed);
    }
    let point = required(body, 0x86)?;
    let meta = exchange(card, &[0, 0xf7, 0, slot as u8])?;
    if required(&meta, 3)? != [1] {
        return Err(Error::Changed);
    }
    let key = crate::piv::metadata_key(&meta, slot)?;
    if key.algorithm() != algorithm || !key.supports_unlock_once() || key.public_point() != point {
        return Err(Error::Changed);
    }
    Ok(key)
}

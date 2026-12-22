use crate::HardwareKeyType;
use std::{fs::OpenOptions, io::{self, Read, Write}};

/// TPM2_TestParms, with TPM_ST_NO_SESSIONS. It neither creates keys nor needs authorization.
const TEST_PARMS: u32 = 0x0000_018a;
const NO_SESSIONS: u16 = 0x8001;
const RSA: u16 = 0x0001;
const ECC: u16 = 0x0023;
const NULL: u16 = 0x0010;
const RSASSA: u16 = 0x0014;
const ECDSA: u16 = 0x0018;
const SHA256: u16 = 0x000b;
const SHA384: u16 = 0x000c;
const SHA512: u16 = 0x000d;

pub(super) fn keygen_args(kind: HardwareKeyType) -> (&'static str, &'static str) {
    use HardwareKeyType::*;
    match kind {
        EcdsaP256 => ("ecdsa", "256"),
        EcdsaP384 => ("ecdsa", "384"),
        EcdsaP521 => ("ecdsa", "521"),
        Rsa2048 => ("rsa", "2048"),
        _ => unreachable!("key creation uses its matching provider"),
    }
}

pub(super) fn provider_types(output: &str) -> Vec<HardwareKeyType> {
    HardwareKeyType::ALL.into_iter()
        .filter(|kind| kind.source() == super::HardwareKeySource::Tpm)
        .filter(|&kind| {
            let (algorithm, bits) = keygen_args(kind);
            output.lines().filter_map(|line| line.split_once(':')).any(|(key, values)| {
                key.trim().strip_suffix(" bit lengths") == Some(algorithm)
                    && values.split_ascii_whitespace().any(|value| value == bits)
            })
        }).collect()
}

pub(super) fn supported_types() -> io::Result<Vec<HardwareKeyType>> {
    let mut tpm = OpenOptions::new().read(true).write(true).open("/dev/tpmrm0").map_err(|err| {
        let message = match err.kind() {
            io::ErrorKind::NotFound => "No TPM 2.0 resource manager was found on this computer.",
            io::ErrorKind::PermissionDenied => "This user cannot access the TPM. Check the local TPM device permissions and recheck.",
            _ => "The local TPM could not be opened. Recheck the device.",
        };
        io::Error::new(err.kind(), message)
    })?;

    let mut kinds = Vec::new();
    for kind in HardwareKeyType::ALL.into_iter().filter(|k| k.source() == super::HardwareKeySource::Tpm) {
        let mut response = [0; 10];
        let command = probe_command(kind);
        tpm.write_all(&command[..if kind == HardwareKeyType::Rsa2048 { 24 } else { 22 }]).and_then(|()| tpm.read_exact(&mut response))
            .map_err(|err| io::Error::new(err.kind(), "The TPM could not answer its key capability query."))?;
        if probe_result(response)? {
            kinds.push(kind);
        }
    }
    Ok(kinds)
}

fn probe_command(kind: HardwareKeyType) -> [u8; 24] {
    use HardwareKeyType::*;
    let parms = match kind {
        EcdsaP256 => [ECC, NULL, ECDSA, SHA256, 0x0003, NULL, 0],
        EcdsaP384 => [ECC, NULL, ECDSA, SHA384, 0x0004, NULL, 0],
        EcdsaP521 => [ECC, NULL, ECDSA, SHA512, 0x0005, NULL, 0],
        Rsa2048 => [RSA, NULL, RSASSA, SHA256, 2048, 0, 0],
        _ => unreachable!("only TPM types are probed"),
    };
    // RSA includes a four-byte default exponent. ECC ends with its two-byte KDF.
    // TestParms has no trailing data, so ECC transmits only the first 22 bytes.
    let mut packet = [0; 24];
    packet[..2].copy_from_slice(&NO_SESSIONS.to_be_bytes());
    let size: u32 = if kind == Rsa2048 { 24 } else { 22 };
    packet[2..6].copy_from_slice(&size.to_be_bytes());
    packet[6..10].copy_from_slice(&TEST_PARMS.to_be_bytes());
    let (parameters, _) = packet[10..].as_chunks_mut::<2>();
    for (slot, word) in parameters.iter_mut().zip(parms) {
        *slot = word.to_be_bytes();
    }
    packet
}

fn probe_result(response: [u8; 10]) -> io::Result<bool> {
    let rc = u32::from_be_bytes([response[6], response[7], response[8], response[9]]);
    match rc {
        0 if response[..6] == [0x80, 1, 0, 0, 0, 10] => Ok(true),
        // TPM_RC_FMT1 plus the parameter selector. The well-formed probe's
        // sole parameter describes the candidate key and signing scheme.
        0x1c0..=0x1ff => Ok(false),
        _ => Err(io::Error::other(format!("The TPM key capability check failed (0x{rc:x})."))),
    }
}



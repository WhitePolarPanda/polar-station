use std::collections::BTreeMap;

use anyhow::{ensure, Result};
use x509_parser::parse_x509_certificate;

/// Direct issuers for Polar P2P TLS leaves which have already passed TLS verification.
pub struct PeerCertificateRoots(BTreeMap<Vec<u8>, Vec<Vec<u8>>>);

impl PeerCertificateRoots {
    pub fn from_bundle(bundle: &str) -> Result<Self> {
        let mut roots = BTreeMap::<Vec<u8>, Vec<Vec<u8>>>::new();
        for pem in pem::parse_many(bundle)? {
            ensure!(pem.tag() == "CERTIFICATE", "unexpected peer CA PEM");
            let der = pem.into_contents();
            let (tail, ca) = parse_x509_certificate(&der)?;
            ensure!(tail.is_empty(), "trailing peer CA data");
            roots
                .entry(ca.subject().as_raw().to_vec())
                .or_default()
                .push(der);
        }
        ensure!(!roots.is_empty(), "empty peer CA bundle");
        Ok(Self(roots))
    }

    pub fn still_trusts_leaf(&self, leaf_der: Option<&[u8]>) -> bool {
        let Some((tail, leaf)) = leaf_der.and_then(|der| parse_x509_certificate(der).ok()) else {
            return false;
        };
        tail.is_empty()
            && self.0.get(leaf.issuer().as_raw()).is_some_and(|issuers| {
                issuers.iter().any(|der| {
                    parse_x509_certificate(der)
                        .is_ok_and(|(_, ca)| leaf.verify_signature(Some(ca.public_key())).is_ok())
                })
            })
    }
}



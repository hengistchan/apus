//! Signed in-app update primitives.
//!
//! Release ZIPs are authenticated with a detached Ed25519 signature
//! (`<zip>.sig`, lowercase hex) whose public key is compiled into the binary.
//! The signature check is independent of Apple code signing, so it keeps
//! working with a self-signed certificate.

use std::path::PathBuf;

use ed25519_dalek::{Signature, VerifyingKey};

use crate::error::PlatformError;

/// Ed25519 public key (hex) used to authenticate update packages.
pub const UPDATE_PUBLIC_KEY_HEX: &str = include_str!("../update_public_key.hex");

/// Download progress snapshot reported while fetching an update package.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UpdateProgress {
    /// Bytes received so far.
    pub downloaded: u64,
    /// Total package size when the server reported it.
    pub total: Option<u64>,
}

/// A downloaded, signature-verified and extracted update ready to install.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StagedUpdate {
    /// Release tag the package was published under (e.g. `v0.0.13`).
    pub tag: String,
    /// Extracted `Captr.app` bundle awaiting installation.
    pub app_path: PathBuf,
}

/// Verifies `message` against a detached Ed25519 `signature_hex` using
/// `public_key_hex`.
///
/// # Errors
/// Returns [`PlatformError::Backend`] when the key or signature is malformed
/// or the signature does not match.
pub fn verify_update_signature(
    public_key_hex: &str,
    message: &[u8],
    signature_hex: &str,
) -> Result<(), PlatformError> {
    let key_bytes: [u8; 32] = captr_core::update::decode_hex(public_key_hex)
        .and_then(|b| b.try_into().ok())
        .ok_or_else(|| PlatformError::Backend("invalid update public key".into()))?;
    let sig_bytes: [u8; 64] = captr_core::update::decode_hex(signature_hex)
        .and_then(|b| b.try_into().ok())
        .ok_or_else(|| PlatformError::Backend("malformed update signature".into()))?;
    let key = VerifyingKey::from_bytes(&key_bytes)
        .map_err(|_| PlatformError::Backend("invalid update public key".into()))?;
    key.verify_strict(message, &Signature::from_bytes(&sig_bytes))
        .map_err(|_| PlatformError::Backend("update signature verification failed".into()))
}

#[cfg(test)]
mod tests {
    use ed25519_dalek::{Signer, SigningKey};

    use super::*;

    fn hex(bytes: &[u8]) -> String {
        bytes.iter().map(|b| format!("{b:02x}")).collect()
    }

    #[test]
    fn accepts_valid_signature_and_rejects_tampering() {
        let signing = SigningKey::from_bytes(&[7_u8; 32]);
        let pk = hex(signing.verifying_key().as_bytes());
        let msg = b"captr update package";
        let sig = hex(&signing.sign(msg).to_bytes());

        assert!(verify_update_signature(&pk, msg, &sig).is_ok());
        assert!(verify_update_signature(&pk, b"tampered", &sig).is_err());
        assert!(verify_update_signature(&pk, msg, "00").is_err());
        assert!(verify_update_signature("zz", msg, &sig).is_err());

        let other = SigningKey::from_bytes(&[9_u8; 32]);
        let other_pk = hex(other.verifying_key().as_bytes());
        assert!(verify_update_signature(&other_pk, msg, &sig).is_err());
    }

    #[test]
    fn embedded_public_key_is_well_formed() {
        let bytes = captr_core::update::decode_hex(UPDATE_PUBLIC_KEY_HEX);
        assert_eq!(bytes.map(|b| b.len()), Some(32));
    }
}

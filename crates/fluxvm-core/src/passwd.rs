// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! Password hashing for `[[auth.users]]` (Studio login).
//!
//! Argon2id with the OWASP-recommended floor (19 MiB, 2 passes, 1 lane), stored as a PHC string
//! (`$argon2id$v=19$m=19456,t=2,p=1$salt$hash`). Only the hash is ever written to disk. Verification reads the
//! parameters from the stored string, so a hash made with stronger parameters keeps working.

use anyhow::{Result, anyhow};
use argon2::password_hash::{PasswordHash, PasswordHasher, PasswordVerifier, SaltString};
use argon2::{Algorithm, Argon2, Params, Version};

/// Shortest password `fluxctl user add|passwd` accepts.
pub const MIN_PASSWORD_LEN: usize = 12;
/// Longest password the login endpoint will hash (bounds the work an attacker can request).
pub const MAX_PASSWORD_LEN: usize = 1024;

fn argon() -> Argon2<'static> {
    let params = Params::new(19_456, 2, 1, None).expect("static argon2 params are valid");
    Argon2::new(Algorithm::Argon2id, Version::V0x13, params)
}

/// Hashes a password with a fresh random salt.
pub fn hash_password(password: &str) -> Result<String> {
    let salt = SaltString::encode_b64(&random_bytes::<16>()).map_err(|e| anyhow!("salt: {e}"))?;
    argon()
        .hash_password(password.as_bytes(), &salt)
        .map(|h| h.to_string())
        .map_err(|e| anyhow!("hashing the password failed: {e}"))
}

/// True when `password` matches the PHC string. The comparison inside argon2 is constant-time. An unparsable hash
/// is simply "no match".
pub fn verify_password(phc: &str, password: &str) -> bool {
    match PasswordHash::new(phc) {
        Ok(h) => argon().verify_password(password.as_bytes(), &h).is_ok(),
        Err(_) => false,
    }
}

/// Checks that a stored value is an argon2id PHC string (what `[[auth.users]]` must hold).
pub fn check_hash_format(phc: &str) -> Result<()> {
    let h = PasswordHash::new(phc).map_err(|e| anyhow!("not a valid PHC hash string: {e}"))?;
    if h.algorithm.as_str() != "argon2id" {
        anyhow::bail!(
            "the hash must be argon2id (made by `fluxctl user add`), not {}",
            h.algorithm
        );
    }
    Ok(())
}

/// `N` bytes from the operating system's CSPRNG.
pub fn random_bytes<const N: usize>() -> [u8; N] {
    use ring::rand::SecureRandom as _;
    let mut b = [0u8; N];
    ring::rand::SystemRandom::new()
        .fill(&mut b)
        .expect("the system random source is available");
    b
}

/// A valid hash of a random password nobody knows, computed once. The login path verifies against it for an
/// unknown user, so an unknown user costs the same time as a wrong password.
pub fn dummy_hash() -> String {
    let junk: [u8; 24] = random_bytes();
    hash_password(&format!("{junk:?}")).expect("hashing a constant works")
}

/// Short, non-reversible fingerprint of a hash. A session records it so that changing a user's password (or
/// removing the user) ends that user's sessions.
pub fn fingerprint(phc: &str) -> String {
    use sha2::{Digest, Sha256};
    Sha256::digest(phc.as_bytes())[..8]
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hash_verify_roundtrip_and_format() {
        let h = hash_password("correct horse battery").unwrap();
        assert!(h.starts_with("$argon2id$"));
        assert!(verify_password(&h, "correct horse battery"));
        assert!(!verify_password(&h, "correct horse batterY"));
        assert!(!verify_password("not a hash", "x"));
        check_hash_format(&h).unwrap();
        assert!(check_hash_format("plaintext").is_err());
        assert_ne!(h, hash_password("correct horse battery").unwrap(), "salted");
    }
}

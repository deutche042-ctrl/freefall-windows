//! The owner token (public #958): the app starts its brain with a fresh random
//! token in FREEFALL_OWNER_TOKEN. Such a brain serves only sessions that prove
//! the token (HMAC-SHA256 over a fresh nonce), and only the owner may turn on
//! Drive. The brain proves it back, so a program squatting on the port cannot
//! pose as Freefall's brain. The handshake itself lives in
//! `freefall_client_core::owner`; the app only holds the token it started its
//! brain with.

use crate::app::bridge::Secret;
pub use freefall_client_core::owner::TOKEN_ENV;

/// The token the app started its brain with.
pub struct Owner {
    token: Secret,
}

impl Owner {
    pub fn new() -> Result<Owner, String> {
        Ok(Owner {
            token: Secret(freefall_client_core::owner::random_hex()?),
        })
    }

    /// For the brain's environment only; never logged or written.
    pub fn token(&self) -> &str {
        &self.token.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_new_owner_token_is_32_random_bytes_as_hex() {
        let owner = Owner::new().unwrap();
        assert_eq!(owner.token().len(), 64);
        assert!(owner.token().chars().all(|c| c.is_ascii_hexdigit()));
        assert_ne!(owner.token(), Owner::new().unwrap().token());
    }
}

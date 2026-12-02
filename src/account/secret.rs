//! Password derivation and opaque token generation.

use std::fmt;

use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;

use super::AccountError;

/// The minimum cost accepted by the password hash verifier.
const ROUNDS: u32 = 600_000;
/// The maximum accepted cost in a stored password hash.
const MAX_ROUNDS: u32 = 1_200_000;
/// The version label in the stored password hash.
const ALGORITHM: &str = "pbkdf2-sha256";

/// An opaque bearer secret revealed only through an explicit accessor.
#[derive(Clone)]
pub struct Token(String);

impl Token {
  /// Returns the raw token for delivery or a subsequent authentication request.
  pub fn expose(&self) -> &str {
    &self.0
  }

  /// Generates a fresh 256-bit token from the operating system's random source.
  pub(super) fn generate() -> Result<Self, AccountError> {
    let mut bytes = [0; 32];
    getrandom::fill(&mut bytes)
      .map_err(|_| AccountError::EntropyUnavailable)?;
    Ok(Self(URL_SAFE_NO_PAD.encode(bytes)))
  }

  /// Hashes this token for persistence.
  pub(super) fn digest(&self) -> String {
    hex::encode(Sha256::digest(self.0.as_bytes()))
  }

  /// Validates a supplied token's canonical encoding and returns its digest.
  pub(super) fn digest_presented(value: &str) -> Option<String> {
    if value.len() != 43 {
      return None;
    }
    let mut bytes = [0; 32];
    let size = URL_SAFE_NO_PAD.decode_slice(value, &mut bytes).ok()?;
    if size != bytes.len() || URL_SAFE_NO_PAD.encode(bytes) != value {
      return None;
    }
    Some(hex::encode(Sha256::digest(value.as_bytes())))
  }
}

impl fmt::Debug for Token {
  /// Formats a token without exposing its secret.
  fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
    formatter.write_str("Token(<redacted>)")
  }
}

/// Derives a versioned password hash with a fresh salt.
pub(super) fn hash_password(password: &str) -> Result<String, AccountError> {
  let mut salt = [0; 16];
  getrandom::fill(&mut salt).map_err(|_| AccountError::EntropyUnavailable)?;
  let hash =
    pbkdf2::pbkdf2_hmac_array::<Sha256, 32>(password.as_bytes(), &salt, ROUNDS);
  Ok(format!(
    "{ALGORITHM}${ROUNDS}${}${}",
    URL_SAFE_NO_PAD.encode(salt),
    URL_SAFE_NO_PAD.encode(hash)
  ))
}

/// Verifies the password in constant time once the stored encoding has been validated.
pub(super) fn verify(password: &str, encoded: Option<&str>) -> bool {
  let parameters = encoded.and_then(parse_hash);
  let dummy_salt = [0; 16];
  let dummy_hash = [0; 32];
  let (rounds, salt, expected) = parameters.as_ref().map_or(
    (ROUNDS, dummy_salt.as_slice(), dummy_hash.as_slice()),
    |(rounds, salt, expected)| (*rounds, salt.as_slice(), expected.as_slice()),
  );
  let actual =
    pbkdf2::pbkdf2_hmac_array::<Sha256, 32>(password.as_bytes(), salt, rounds);
  bool::from(actual.as_slice().ct_eq(expected)) && parameters.is_some()
}

/// Parses supported password hash parameters and rejects invalid lengths and excessive work factors.
fn parse_hash(value: &str) -> Option<(u32, Vec<u8>, Vec<u8>)> {
  let mut parts = value.split('$');
  let algorithm = parts.next()?;
  let rounds = parts.next()?.parse().ok()?;
  let salt = URL_SAFE_NO_PAD.decode(parts.next()?).ok()?;
  let expected = URL_SAFE_NO_PAD.decode(parts.next()?).ok()?;
  if parts.next().is_some()
    || algorithm != ALGORITHM
    || !(ROUNDS..=MAX_ROUNDS).contains(&rounds)
    || salt.len() < 16
    || expected.len() != 32
  {
    return None;
  }
  Some((rounds, salt, expected))
}

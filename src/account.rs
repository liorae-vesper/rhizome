//! Password accounts, expiring sessions, and farm invitations.

mod invitation;
mod secret;

pub use invitation::IssuedInvitation;
pub use secret::Token;

use std::time::SystemTime;

use chrono::{DateTime, TimeDelta, Utc};
use rusqlite::{
  Connection, OptionalExtension, TransactionBehavior, params, types::Type,
};
use uuid::Uuid;

use crate::{
  Database,
  access::{AccessError, actor},
  names::{bounded_name, trim_name},
  storage::{invalid_column, read_timestamp, timestamp_text},
  user::{User, decode_user},
};

/// The lifetime of an ordinary sign-in session.
const SESSION_HOURS: i64 = 12;

/// A newly issued session containing its one-time-visible bearer token.
#[derive(Clone, Debug)]
pub struct SignedIn {
  /// The authenticated user's public profile.
  pub profile: User,
  /// The opaque bearer token.
  pub token: Token,
  /// The session issue time.
  pub issued_at: DateTime<Utc>,
  /// The absolute expiry time.
  pub expires_at: DateTime<Utc>,
}

/// An account, authentication, or provisioning failure.
#[derive(Debug, thiserror::Error)]
pub enum AccountError {
  /// Credentials are invalid or the operation is unavailable to this caller.
  #[error("account access denied")]
  Denied,
  /// The login email does not match the supported address format.
  #[error("invalid account email")]
  InvalidEmail,
  /// The password fails the minimum character or maximum byte requirement.
  #[error(
    "password must contain at least 15 UTF-16 code units and at most 1024 UTF-8 bytes"
  )]
  InvalidPassword,
  /// The profile name is blank or exceeds its length limit.
  #[error("user name must contain 1–100 UTF-16 code units")]
  InvalidName,
  /// An account already exists for this address.
  #[error("email is already registered")]
  EmailInUse,
  /// The supplied bootstrap farm does not exist.
  #[error("farm cannot be claimed")]
  FarmNotFound,
  /// The targeted farm has a live invitation for this address.
  #[error("an active invitation already exists")]
  InvitationExists,
  /// The operating system could not supply random bytes.
  #[error("secure random bytes are unavailable")]
  EntropyUnavailable,
  /// The expiry cannot be represented.
  #[error("credential expiry is out of range")]
  InvalidExpiry,
  /// Farm authorization failed.
  #[error(transparent)]
  Access(#[from] AccessError),
  /// SQLite failed or returned invalid data.
  #[error(transparent)]
  Storage(#[from] rusqlite::Error),
}

impl Database {
  /// Creates a user profile and password account atomically as the system actor.
  ///
  /// # Errors
  ///
  /// Returns an error for invalid details, unavailable registration, or a storage failure.
  pub fn register_account(
    &mut self,
    name: &str,
    email: &str,
    password: &str,
  ) -> Result<User, AccountError> {
    require_system(&self.connection)?;
    let name = profile_name(name)?;
    let email = normalize_email(email)?;
    validate_password(password)?;
    let hash = secret::hash_password(password)?;
    self.in_transaction(TransactionBehavior::Immediate, |tx| {
      insert_account(tx, name, &email, &hash)
    })
  }

  /// Creates the first account and assigns it ownership of an existing farm.
  ///
  /// # Errors
  ///
  /// Returns an error if an account already exists, the farm is missing, or provisioning fails.
  pub fn bootstrap_account(
    &mut self,
    farm: Uuid,
    name: &str,
    email: &str,
    password: &str,
  ) -> Result<User, AccountError> {
    require_system(&self.connection)?;
    let name = profile_name(name)?;
    let email = normalize_email(email)?;
    validate_password(password)?;
    self.in_transaction(TransactionBehavior::Immediate, |tx| {
      if tx.prepare("SELECT 1 FROM accounts LIMIT 1")?.exists([])? { return Err(AccountError::Denied); }
      if !tx.prepare("SELECT 1 FROM farms WHERE id = ?1")?.exists([farm.to_string()])? { return Err(AccountError::FarmNotFound); }
      let hash = secret::hash_password(password)?;
      let user = insert_account(tx, name, &email, &hash)?;
      tx.execute("INSERT INTO farm_memberships (farm_id, user_id, role) VALUES (?1, ?2, 'Owner')",
        params![farm.to_string(), user.id.to_string()])?;
      Ok(user)
    })
  }

  /// Verifies login credentials and returns the matched profile if any.
  ///
  /// # Errors
  ///
  /// Returns an error for invalid credential format or storage failure.
  pub fn authenticate(
    &self,
    email: &str,
    password: &str,
  ) -> Result<Option<User>, AccountError> {
    let email = normalize_email(email)?;
    validate_password(password)?;
    let candidate = account_by_email(&self.connection, &email)?;
    let matches =
      secret::verify(password, candidate.as_ref().map(|row| row.hash.as_str()));
    Ok(candidate.filter(|_| matches).map(|row| row.user))
  }

  /// Verifies credentials and issues a session with a twelve-hour absolute lifetime.
  ///
  /// # Errors
  ///
  /// Returns an error when credentials, token generation, or session storage fail.
  pub fn sign_in(
    &self,
    email: &str,
    password: &str,
  ) -> Result<SignedIn, AccountError> {
    let profile = self
      .authenticate(email, password)?
      .ok_or(AccountError::Denied)?;
    let issued_at = now();
    let expires_at = issued_at
      .checked_add_signed(TimeDelta::hours(SESSION_HOURS))
      .ok_or(AccountError::InvalidExpiry)?;
    let token = Token::generate()?;
    self.connection.execute(
      "INSERT INTO auth_tokens (token_hash, user_id, issued_at, expires_at) VALUES (?1, ?2, ?3, ?4)",
      params![token.digest(), profile.id.to_string(), timestamp_text(issued_at), timestamp_text(expires_at)],
    )?;
    Ok(SignedIn {
      profile,
      token,
      issued_at,
      expires_at,
    })
  }

  /// Resolves an unrevoked bearer token whose expiry is strictly in the future.
  ///
  /// # Errors
  ///
  /// Returns an error if SQLite fails or the stored session is invalid.
  pub fn current_user(
    &self,
    token: &str,
  ) -> Result<Option<User>, AccountError> {
    let Some(hash) = Token::digest_presented(token) else {
      return Ok(None);
    };
    active_user(&self.connection, &hash, now())
  }

  /// Revokes one bearer token and treats repeated revocations as successful.
  ///
  /// # Errors
  ///
  /// Returns an error if SQLite fails to update the session.
  pub fn sign_out(&self, token: &str) -> Result<(), AccountError> {
    if let Some(hash) = Token::digest_presented(token) {
      self.connection.execute("UPDATE auth_tokens SET revoked_at = ?2 WHERE token_hash = ?1 AND revoked_at IS NULL",
        params![hash, timestamp_text(now())])?;
    }
    Ok(())
  }

  /// Revokes every session belonging to the user authenticated by an active token.
  ///
  /// # Errors
  ///
  /// Returns an error if SQLite fails to read or revoke sessions.
  pub fn sign_out_everywhere(
    &mut self,
    token: &str,
  ) -> Result<(), AccountError> {
    let Some(hash) = Token::digest_presented(token) else {
      return Ok(());
    };
    self.in_transaction(TransactionBehavior::Immediate, |tx| {
      let now = now();
      if let Some(user) = active_user(tx, &hash, now)? {
        tx.execute("UPDATE auth_tokens SET revoked_at = ?2 WHERE user_id = ?1 AND revoked_at IS NULL",
          params![user.id.to_string(), timestamp_text(now)])?;
      }
      Ok(())
    })
  }
}

/// A profile and its private password hash kept together for authentication.
struct AccountRow {
  /// The public profile.
  user: User,
  /// The encoded password hash.
  hash: String,
}

/// Finds the account associated with a normalized email address.
fn account_by_email(
  tx: &Connection,
  email: &str,
) -> rusqlite::Result<Option<AccountRow>> {
  tx.query_row("SELECT u.id, u.name, a.password_hash FROM accounts a JOIN users u ON u.id = a.user_id WHERE a.email = ?1", [email],
    |row| Ok(AccountRow { user: decode_user(row)?, hash: row.get(2)? })).optional()
}

/// Inserts a new profile and account inside the caller's transaction.
fn insert_account(
  tx: &Connection,
  name: String,
  email: &str,
  hash: &str,
) -> Result<User, AccountError> {
  if tx
    .prepare("SELECT 1 FROM accounts WHERE email = ?1")?
    .exists([email])?
  {
    return Err(AccountError::EmailInUse);
  }
  let id = Uuid::now_v7();
  tx.execute(
    "INSERT INTO users (id, name) VALUES (?1, ?2)",
    params![id.to_string(), name],
  )?;
  tx.execute(
    "INSERT INTO accounts (user_id, email, password_hash) VALUES (?1, ?2, ?3)",
    params![id.to_string(), email, hash],
  )?;
  Ok(User { id, name })
}

/// Finds the associated profile only while the session is still valid.
fn active_user(
  tx: &Connection,
  hash: &str,
  at: DateTime<Utc>,
) -> Result<Option<User>, AccountError> {
  let session = tx.query_row("SELECT u.id, u.name, t.expires_at FROM auth_tokens t JOIN users u ON u.id = t.user_id
    WHERE t.token_hash = ?1 AND t.revoked_at IS NULL", [hash], |row| {
      let expiry = read_timestamp(row, 2)?.ok_or_else(|| invalid_column(2, Type::Text, "missing session expiry"))?;
      Ok((decode_user(row)?, expiry))
    }).optional()?;
  Ok(
    session
      .filter(|(_, expiry)| at < *expiry)
      .map(|(user, _)| user),
  )
}

/// Requires a trusted system connection for administrative registration.
fn require_system(tx: &Connection) -> Result<(), AccountError> {
  if actor(tx)? == "system" {
    Ok(())
  } else {
    Err(AccountError::Denied)
  }
}

/// Normalizes a login email and checks for one at-sign and a nonempty dotted domain.
fn normalize_email(email: &str) -> Result<String, AccountError> {
  let email = trim_name(email).to_lowercase();
  let valid = email.encode_utf16().count() <= 254
    && !email.chars().any(char::is_whitespace)
    && email.split_once('@').is_some_and(|(local, domain)| {
      !local.is_empty()
        && !domain.contains('@')
        && domain
          .rsplit_once('.')
          .is_some_and(|(head, tail)| !head.is_empty() && !tail.is_empty())
    });
  if valid {
    Ok(email)
  } else {
    Err(AccountError::InvalidEmail)
  }
}

/// Applies the account password length rules without changing the password.
fn validate_password(password: &str) -> Result<(), AccountError> {
  if password.len() <= 1024 && password.encode_utf16().count() >= 15 {
    Ok(())
  } else {
    Err(AccountError::InvalidPassword)
  }
}

/// Validates the normalized profile name.
fn profile_name(name: &str) -> Result<String, AccountError> {
  bounded_name(name).ok_or(AccountError::InvalidName)
}

/// Reads the current wall-clock instant.
fn now() -> DateTime<Utc> {
  DateTime::from(SystemTime::now())
}

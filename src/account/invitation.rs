//! Owner-issued, expiring invitations and atomic redemption.

use chrono::{DateTime, TimeDelta, Utc};
use rusqlite::{OptionalExtension, TransactionBehavior, params, types::Type};
use uuid::Uuid;

use crate::{
  Database,
  access::{Permission, Role},
  storage::{invalid_column, read_timestamp, read_uuid_v7, timestamp_text},
  user::User,
};

use super::{
  AccountError, Token, account_by_email, insert_account, normalize_email, now,
  profile_name, secret, validate_password,
};

/// An invitation's lifetime before redemption.
const INVITATION_DAYS: i64 = 7;

/// A newly issued farm invitation containing its one-time-visible token.
#[derive(Clone, Debug)]
pub struct IssuedInvitation {
  /// The invitation identifier.
  pub id: Uuid,
  /// The normalized email address invited to the farm.
  pub email: String,
  /// The display name proposed for a new profile.
  pub name: String,
  /// The target farm.
  pub farm: Uuid,
  /// The assigned role on redemption.
  pub role: Role,
  /// The opaque token for out-of-band delivery.
  pub token: Token,
  /// The time the invitation was issued.
  pub issued_at: DateTime<Utc>,
  /// The instant at which the invitation expires.
  pub expires_at: DateTime<Utc>,
}

/// The data needed to redeem a stored invitation.
struct PendingInvitation {
  /// The invitation row identifier.
  id: Uuid,
  /// The normalized email for the intended recipient.
  email: String,
  /// The display name proposed for a new profile.
  name: String,
  /// The target farm.
  farm: Uuid,
  /// The validated role label assigned at redemption.
  role: String,
  /// The instant at which the invitation expires.
  expires_at: DateTime<Utc>,
}

impl Database {
  /// Issues a single-use invitation from the authenticated owner of a farm.
  ///
  /// # Errors
  ///
  /// Returns an error for invalid details, existing accounts or live invitations, or authorization or storage failure.
  pub fn issue_invitation(
    &mut self,
    inviter: Uuid,
    farm: Uuid,
    email: &str,
    name: &str,
    role: Role,
  ) -> Result<IssuedInvitation, AccountError> {
    let email = normalize_email(email)?;
    let name = profile_name(name)?;
    self.authorized(inviter, farm, Permission::Manage, |tx| {
      let issued_at = now();
      let expires_at = issued_at.checked_add_signed(TimeDelta::days(INVITATION_DAYS)).ok_or(AccountError::InvalidExpiry)?;
      if tx.prepare("SELECT 1 FROM accounts WHERE email = ?1")?.exists([&email])? {
        return Err(AccountError::EmailInUse);
      }
      let mut query = tx.prepare("SELECT expires_at FROM invitations WHERE farm_id = ?1 AND email = ?2
         AND redeemed_at IS NULL AND revoked_at IS NULL")?;
      let mut rows = query.query(params![farm.to_string(), email])?;
      while let Some(row) = rows.next()? {
        let expiry = read_timestamp(row, 0)?.ok_or_else(|| invalid_column(0, Type::Text, "missing invitation expiry"))?;
        if issued_at < expiry {
          return Err(AccountError::InvitationExists);
        }
      }
      let id = Uuid::now_v7();
      let token = Token::generate()?;
      tx.execute(
        "INSERT INTO invitations (id, token_hash, email, name, farm_id, role, invited_by, issued_at, expires_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
        params![id.to_string(), token.digest(), email, name, farm.to_string(), role.as_str(), inviter.to_string(),
          timestamp_text(issued_at), timestamp_text(expires_at)],
      )?;
      Ok(IssuedInvitation { id, email, name, farm, role, token, issued_at, expires_at })
    })
  }

  /// Claims a live invitation and creates or verifies its account and membership atomically.
  ///
  /// # Errors
  ///
  /// Returns an error for unavailable invitations, invalid credentials, or storage failure.
  pub fn redeem_invitation(
    &mut self,
    token: &str,
    password: &str,
  ) -> Result<User, AccountError> {
    let hash = Token::digest_presented(token).ok_or(AccountError::Denied)?;
    validate_password(password)?;
    self.in_transaction(TransactionBehavior::Immediate, |tx| {
      let now = now();
      let invitation = tx.query_row(
        "SELECT id, email, name, farm_id, role, expires_at FROM invitations
         WHERE token_hash = ?1 AND redeemed_at IS NULL AND revoked_at IS NULL",
        [hash], decode,
      ).optional()?.filter(|row| now < row.expires_at).ok_or(AccountError::Denied)?;
      let user = if let Some(existing) = account_by_email(tx, &invitation.email)? {
        if !secret::verify(password, Some(&existing.hash)) {
          return Err(AccountError::Denied);
        }
        existing.user
      } else {
        let encoded = secret::hash_password(password)?;
        insert_account(tx, invitation.name, &invitation.email, &encoded)?
      };
      tx.execute(
        "INSERT INTO farm_memberships (farm_id, user_id, role) VALUES (?1, ?2, ?3)
         ON CONFLICT(farm_id, user_id) DO NOTHING",
        params![invitation.farm.to_string(), user.id.to_string(), invitation.role],
      )?;
      tx.execute("UPDATE invitations SET redeemed_at = ?2 WHERE id = ?1",
        params![invitation.id.to_string(), timestamp_text(now)])?;
      Ok(user)
    })
  }
}

/// Decodes an invitation's validated identity, target role, and expiry.
fn decode(row: &rusqlite::Row<'_>) -> rusqlite::Result<PendingInvitation> {
  let email = normalize_email(&row.get::<_, String>(1)?)
    .map_err(|_| invalid_column(1, Type::Text, "invalid invitation email"))?;
  let name = profile_name(&row.get::<_, String>(2)?)
    .map_err(|_| invalid_column(2, Type::Text, "invalid invitation name"))?;
  let role: String = row.get(4)?;
  if !matches!(role.as_str(), "Owner" | "Editor" | "Viewer") {
    return Err(invalid_column(4, Type::Text, "invalid invitation role"));
  }
  Ok(PendingInvitation {
    id: read_uuid_v7(row, 0)?,
    email,
    name,
    farm: read_uuid_v7(row, 3)?,
    role,
    expires_at: read_timestamp(row, 5)?.ok_or_else(|| {
      invalid_column(5, Type::Text, "missing invitation expiry")
    })?,
  })
}

//! User profile snapshots and optimistic profile edits.

use rusqlite::{
  OptionalExtension, Row, TransactionBehavior, params, types::Type,
};
use uuid::Uuid;

use crate::{
  Database,
  names::bounded_name,
  storage::{invalid_column, read_uuid_v7},
};

/// A user's public profile.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct User {
  /// The user identifier.
  pub id: Uuid,
  /// The normalized display name.
  pub name: String,
}

/// A user profile lookup or edit failure.
#[derive(Debug, thiserror::Error)]
pub enum UserError {
  /// The display name is blank or exceeds its length limit.
  #[error("user name must contain 1–100 UTF-16 code units")]
  InvalidName,
  /// The user was not found.
  #[error("user not found")]
  NotFound,
  /// The expected profile no longer matches the database.
  #[error("user profile is stale")]
  Conflict,
  /// SQLite failed or returned an invalid profile.
  #[error(transparent)]
  Storage(#[from] rusqlite::Error),
}

impl Database {
  /// Reads a profile by identifier for trusted application code.
  ///
  /// # Errors
  ///
  /// Returns an error if SQLite fails or the stored profile is invalid.
  pub fn get_user(&self, id: Uuid) -> rusqlite::Result<Option<User>> {
    self
      .connection
      .query_row(
        "SELECT id, name FROM users WHERE id = ?1",
        [id.to_string()],
        decode_user,
      )
      .optional()
  }

  /// Updates a profile name against its expected snapshot for trusted application code.
  ///
  /// # Errors
  ///
  /// Returns an error for invalid names, missing profiles, stale snapshots, or storage failure.
  pub fn edit_user(
    &mut self,
    expected: &User,
    name: &str,
  ) -> Result<User, UserError> {
    let name = bounded_name(name).ok_or(UserError::InvalidName)?;
    self.in_transaction(TransactionBehavior::Immediate, |tx| {
      let id = expected.id.to_string();
      let current = tx
        .query_row(
          "SELECT id, name FROM users WHERE id = ?1",
          [&id],
          decode_user,
        )
        .optional()?
        .ok_or(UserError::NotFound)?;
      if &current != expected {
        return Err(UserError::Conflict);
      }
      tx.execute(
        "UPDATE users SET name = ?2 WHERE id = ?1",
        params![id, name],
      )?;
      Ok(User {
        id: expected.id,
        name,
      })
    })
  }
}

/// Decodes a profile from an identifier and display name.
pub(crate) fn decode_user(row: &Row<'_>) -> rusqlite::Result<User> {
  let id = read_uuid_v7(row, 0)?;
  let name = bounded_name(&row.get::<_, String>(1)?)
    .ok_or_else(|| invalid_column(1, Type::Text, "invalid user name"))?;
  Ok(User { id, name })
}

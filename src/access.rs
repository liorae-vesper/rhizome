//! Farm membership and permission checks for trusted application code.

use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use uuid::Uuid;

use crate::{Database, names::trim_name};

/// A farm member's role.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
  /// Reads, writes and manages memberships.
  Owner,
  /// Reads and writes.
  Editor,
  /// Reads.
  Viewer,
}

impl Role {
  /// Returns the role label stored in SQLite.
  pub(crate) fn as_str(self) -> &'static str {
    match self {
      Self::Owner => "Owner",
      Self::Editor => "Editor",
      Self::Viewer => "Viewer",
    }
  }
}

/// The permission required for an operation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Permission {
  /// Read a farm record.
  Read,
  /// Change a farm record.
  Write,
  /// Manage membership.
  Manage,
}

/// An access or membership operation failure.
#[derive(Debug, thiserror::Error)]
pub enum AccessError {
  /// The connection actor or role does not authorize the operation.
  #[error("access denied")]
  Denied,
  /// The user name is blank.
  #[error("user name cannot be blank")]
  BlankName,
  /// The farm already has a membership, or the farm or user is missing.
  #[error("farm cannot be claimed")]
  CannotClaim,
  /// The farm must keep at least one owner.
  #[error("farm must retain an owner")]
  LastOwner,
  /// The target is assigned to an active task.
  #[error("member has active tasks")]
  MemberHasTasks,
  /// The user has no membership in the farm.
  #[error("farm membership not found")]
  MissingMembership,
  /// SQLite rejected the operation.
  #[error(transparent)]
  Storage(#[from] rusqlite::Error),
}

impl Database {
  /// Creates a user profile using the system actor.
  ///
  /// # Errors
  ///
  /// Returns an error for an invalid name, a non-system actor, or a storage failure.
  pub fn register_user(&self, name: &str) -> Result<Uuid, AccessError> {
    if actor(&self.connection)? != "system" {
      return Err(AccessError::Denied);
    }
    let name = trim_name(name);
    if name.is_empty() {
      return Err(AccessError::BlankName);
    }
    let id = Uuid::now_v7();
    self.connection.execute(
      "INSERT INTO users (id, name) VALUES (?1, ?2)",
      params![id.to_string(), name],
    )?;
    Ok(id)
  }

  /// Gives an unclaimed farm its first owner using the system actor.
  ///
  /// # Errors
  ///
  /// Returns an error if access is denied, the farm cannot be claimed, or storage fails.
  pub fn claim_farm(&self, farm: Uuid, owner: Uuid) -> Result<(), AccessError> {
    if actor(&self.connection)? != "system" {
      return Err(AccessError::Denied);
    }
    let affected = self.connection.execute(
            "INSERT INTO farm_memberships (farm_id, user_id, role)
             SELECT ?1, ?2, 'Owner'
             WHERE EXISTS (SELECT 1 FROM farms WHERE id = ?1)
               AND EXISTS (SELECT 1 FROM users WHERE id = ?2)
               AND NOT EXISTS (SELECT 1 FROM farm_memberships WHERE farm_id = ?1)",
            params![farm.to_string(), owner.to_string()],
        )?;
    if affected == 0 {
      return Err(AccessError::CannotClaim);
    }
    Ok(())
  }

  /// Reports the permission granted by a user's current farm membership.
  ///
  /// # Errors
  ///
  /// Returns an error if SQLite cannot read the membership.
  pub fn can(
    &self,
    user: Uuid,
    farm: Uuid,
    permission: Permission,
  ) -> rusqlite::Result<bool> {
    Ok(allows(
      membership(&self.connection, farm, user)?.as_deref(),
      permission,
    ))
  }

  /// Authorizes an authenticated actor and runs caller-scoped SQL in the same transaction.
  ///
  /// # Errors
  ///
  /// Returns an access, operation, or storage error. An error from the callback rolls back its writes.
  pub fn with_farm_permission<T>(
    &mut self,
    user: Uuid,
    farm: Uuid,
    permission: Permission,
    operation: impl FnOnce(&Connection) -> Result<T, AccessError>,
  ) -> Result<T, AccessError> {
    self.authorized(user, farm, permission, operation)
  }

  /// Checks the connection actor and farm role in the same transaction as the operation.
  pub(crate) fn authorized<T, E: From<AccessError> + From<rusqlite::Error>>(
    &mut self,
    user: Uuid,
    farm: Uuid,
    permission: Permission,
    operation: impl FnOnce(&Connection) -> Result<T, E>,
  ) -> Result<T, E> {
    let behavior = if permission == Permission::Read {
      TransactionBehavior::Deferred
    } else {
      TransactionBehavior::Immediate
    };
    self.in_transaction(behavior, |tx| {
      let role = membership(tx, farm, user)?;
      if actor(tx)? != user.to_string() || !allows(role.as_deref(), permission)
      {
        return Err(AccessError::Denied.into());
      }
      operation(tx)
    })
  }

  /// Creates or changes a membership on behalf of a farm owner.
  ///
  /// # Errors
  ///
  /// Returns an error when access is denied, the last owner would be demoted, or storage fails.
  pub fn set_member(
    &mut self,
    owner: Uuid,
    farm: Uuid,
    user: Uuid,
    role: Role,
  ) -> Result<(), AccessError> {
    self.in_transaction(TransactionBehavior::Immediate, |tx| {
            ensure_owner(tx, farm, owner)?;
            if role != Role::Owner {
                ensure_owner_remains(tx, farm, user)?;
            }
            tx.execute(
                "INSERT INTO farm_memberships (farm_id, user_id, role) VALUES (?1, ?2, ?3)
                 ON CONFLICT(farm_id, user_id) DO UPDATE SET role = excluded.role",
                params![farm.to_string(), user.to_string(), role.as_str()],
            )?;
            Ok(())
        })
  }

  /// Removes a member on behalf of a farm owner.
  ///
  /// # Errors
  ///
  /// Returns an error for missing or protected memberships, unauthorized requests, or storage failures.
  pub fn remove_member(
    &mut self,
    owner: Uuid,
    farm: Uuid,
    user: Uuid,
  ) -> Result<(), AccessError> {
    self.in_transaction(TransactionBehavior::Immediate, |tx| {
      ensure_owner(tx, farm, owner)?;
      let active_tasks = tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM tasks WHERE farm_id = ?1 AND assignee = ?2
                 AND deleted = 0 AND status IN ('Planned', 'InProgress'))",
        params![farm.to_string(), user.to_string()],
        |row| row.get::<_, bool>(0),
      )?;
      if active_tasks {
        return Err(AccessError::MemberHasTasks);
      }
      ensure_owner_remains(tx, farm, user)?;
      let affected = tx.execute(
        "DELETE FROM farm_memberships WHERE farm_id = ?1 AND user_id = ?2",
        params![farm.to_string(), user.to_string()],
      )?;
      if affected == 0 {
        return Err(AccessError::MissingMembership);
      }
      Ok(())
    })
  }
}

/// Reads the audit identity assigned to the SQLite connection.
pub(crate) fn actor(connection: &Connection) -> rusqlite::Result<String> {
  connection.query_row("SELECT rizoma_actor()", [], |row| row.get(0))
}

/// Looks up the stored role for a user in a farm.
fn membership(
  connection: &Connection,
  farm: Uuid,
  user: Uuid,
) -> rusqlite::Result<Option<String>> {
  connection
    .query_row(
      "SELECT role FROM farm_memberships WHERE farm_id = ?1 AND user_id = ?2",
      params![farm.to_string(), user.to_string()],
      |row| row.get(0),
    )
    .optional()
}

/// Requires farm ownership and a connection acting as that owner or as the system.
fn ensure_owner(
  connection: &Connection,
  farm: Uuid,
  owner: Uuid,
) -> Result<(), AccessError> {
  let identity = actor(connection)?;
  if (identity != "system" && identity != owner.to_string())
    || membership(connection, farm, owner)?.as_deref() != Some("Owner")
  {
    return Err(AccessError::Denied);
  }
  Ok(())
}

/// Rejects removal or demotion of the farm’s only owner.
fn ensure_owner_remains(
  connection: &Connection,
  farm: Uuid,
  user: Uuid,
) -> Result<(), AccessError> {
  if membership(connection, farm, user)?.as_deref() == Some("Owner")
        && !connection.query_row(
            "SELECT EXISTS(SELECT 1 FROM farm_memberships WHERE farm_id = ?1 AND role = 'Owner' AND user_id <> ?2)",
            params![farm.to_string(), user.to_string()],
            |row| row.get::<_, bool>(0),
        )?
    {
        return Err(AccessError::LastOwner);
    }
  Ok(())
}

/// Evaluates the permission granted by a stored farm role.
fn allows(role: Option<&str>, permission: Permission) -> bool {
  matches!(
    (role, permission),
    (Some("Owner"), _)
      | (Some("Editor"), Permission::Read | Permission::Write)
      | (Some("Viewer"), Permission::Read)
  )
}

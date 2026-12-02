//! Rhizome farm records, planar geometry, and SQLite persistence.

pub mod access;
pub mod account;
pub mod activity;
pub mod audit;
pub mod cycle;
pub mod farm;
pub mod geometry;
pub mod harvest;
pub mod inventory;
mod migration;
mod names;
pub mod plot;
mod recovery;
pub mod species;
mod storage;
pub mod task;
pub mod traceability;
pub mod user;

use std::path::Path;

use rusqlite::functions::FunctionFlags;
use rusqlite::{Connection, TransactionBehavior};

/// A SQLite connection configured for Rhizome's published schema.
pub struct Database {
  /// The connection configured with foreign keys and an audit identity.
  connection: Connection,
}

impl Database {
  /// Opens a database with the default system audit identity.
  ///
  /// # Errors
  ///
  /// Returns a SQLite error if opening or configuring the connection fails.
  pub fn open(path: impl AsRef<Path>) -> rusqlite::Result<Self> {
    Self::open_as(path, "system")
  }

  /// Opens a database using a trusted identity for audit records.
  ///
  /// # Errors
  ///
  /// Returns a SQLite error if opening or configuring the connection fails.
  pub fn open_as(
    path: impl AsRef<Path>,
    actor: &str,
  ) -> rusqlite::Result<Self> {
    let connection = Connection::open(path)?;
    connection.pragma_update(None, "foreign_keys", true)?;
    let actor = actor.to_owned();
    // Keep the SQL function name used by existing Rizoma databases.
    connection.create_scalar_function(
      "rizoma_actor",
      0,
      FunctionFlags::SQLITE_UTF8,
      move |_| Ok(actor.clone()),
    )?;
    Ok(Self { connection })
  }

  /// Applies all published schema migrations in one write transaction.
  ///
  /// # Errors
  ///
  /// Returns an error if SQLite rejects a migration or the recorded history is unsupported.
  pub fn initialize(&mut self) -> Result<(), Box<dyn std::error::Error>> {
    self.in_transaction(TransactionBehavior::Immediate, migration::run)
  }

  /// Runs work in a SQLite transaction and commits only when the operation succeeds.
  fn in_transaction<T, E: From<rusqlite::Error>>(
    &mut self,
    behavior: TransactionBehavior,
    operation: impl FnOnce(&Connection) -> Result<T, E>,
  ) -> Result<T, E> {
    let transaction = self.connection.transaction_with_behavior(behavior)?;
    let result = operation(&transaction)?;
    transaction.commit()?;
    Ok(result)
  }

  /// Borrows the configured connection for trusted application code.
  pub fn connection(&self) -> &Connection {
    &self.connection
  }
}

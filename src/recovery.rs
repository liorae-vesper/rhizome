//! Creates SQLite snapshots and validates them before restoration.

use std::error::Error;
use std::fs::OpenOptions;
use std::io;
use std::path::Path;

use rusqlite::{Connection, OpenFlags};

use crate::Database;

/// Tables first required at each schema version checked during restore.
const REQUIRED_TABLES: &[(u32, &[&str])] = &[
  (
    1,
    &[
      "farms",
      "plots",
      "species",
      "cycles",
      "activities",
      "harvests",
      "stock_items",
      "stock_balances",
      "stock_receipt_origins",
      "stock_movements",
      "harvest_lot_origins",
    ],
  ),
  (2, &["users", "farm_memberships", "audit_history"]),
  (3, &["tasks"]),
  (7, &["activity_stock_links", "audit_stock_links"]),
  (8, &["farm_species"]),
  (9, &["activity_corrections"]),
  (10, &["accounts"]),
  (11, &["auth_tokens"]),
  (12, &["invitations"]),
];

impl Database {
  /// Writes a consistent snapshot to a newly created file.
  ///
  /// # Errors
  ///
  /// Returns an error if the destination exists or the snapshot fails.
  pub fn backup(
    &self,
    destination: impl AsRef<Path>,
  ) -> Result<(), Box<dyn Error>> {
    snapshot(&self.connection, destination.as_ref())?;
    Ok(())
  }

  /// Validates a snapshot and restores it to a new file with the latest schema.
  ///
  /// # Errors
  ///
  /// Returns an error if validation, copying, or migration fails, or if the destination exists.
  pub fn restore(
    source: impl AsRef<Path>,
    destination: impl AsRef<Path>,
  ) -> Result<(), Box<dyn Error>> {
    let source =
      Connection::open_with_flags(source, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    let transaction = source.unchecked_transaction()?;
    validate(&transaction)?;
    let mut restored = snapshot(&transaction, destination.as_ref())?;
    restored.initialize()?;
    Ok(())
  }
}

/// Copies a consistent SQLite snapshot into a new file and returns the opened copy.
fn snapshot(
  connection: &Connection,
  destination: &Path,
) -> Result<Database, Box<dyn Error>> {
  let destination = std::path::absolute(destination)?;
  OpenOptions::new()
    .write(true)
    .create_new(true)
    .open(&destination)?;
  let mut output = Database::open(destination)?;
  {
    let backup =
      rusqlite::backup::Backup::new(connection, &mut output.connection)?;
    if backup.step(-1)? != rusqlite::backup::StepResult::Done {
      return Err(
        io::Error::new(
          io::ErrorKind::WouldBlock,
          "SQLite snapshot could not finish",
        )
        .into(),
      );
    }
  }
  Ok(output)
}

/// Checks snapshot integrity, migration history, required tables, and foreign keys.
fn validate(connection: &Connection) -> Result<(), Box<dyn Error>> {
  let integrity: String =
    connection.query_row("PRAGMA quick_check", [], |row| row.get(0))?;
  if integrity != "ok" {
    return Err(
      io::Error::new(
        io::ErrorKind::InvalidData,
        "backup integrity check failed",
      )
      .into(),
    );
  }
  let versions = crate::migration::versions(connection)?;
  let Some(&latest) = versions.last() else {
    return Err(
      io::Error::new(
        io::ErrorKind::InvalidData,
        "backup has no schema version",
      )
      .into(),
    );
  };
  let mut table_query = connection
        .prepare("SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = ?1)")?;
  for (_, tables) in REQUIRED_TABLES
    .iter()
    .take_while(|(version, _)| *version <= latest)
  {
    for table in *tables {
      if !table_query.query_row([table], |row| row.get::<_, bool>(0))? {
        return Err(
          io::Error::new(
            io::ErrorKind::InvalidData,
            format!("backup is missing table {table}"),
          )
          .into(),
        );
      }
    }
  }
  if connection.prepare("PRAGMA foreign_key_check")?.exists([])? {
    return Err(
      io::Error::new(
        io::ErrorKind::InvalidData,
        "backup has invalid references",
      )
      .into(),
    );
  }
  Ok(())
}

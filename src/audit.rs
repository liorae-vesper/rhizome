//! Read access to the SQLite audit ledger for trusted application code.

use chrono::{DateTime, Utc};
use rusqlite::{Row, params, types::Type};
use serde_json::Value;

use crate::{
  Database,
  storage::{invalid_column, read_timestamp},
};

/// The operation that produced an audit entry.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AuditOperation {
  /// A row was inserted.
  Insert,
  /// A stored row changed.
  Update,
  /// A row was deleted.
  Delete,
}

/// One recorded database mutation and its row snapshots.
#[derive(Clone, Debug, PartialEq)]
pub struct AuditEntry {
  /// The sequence assigned by SQLite.
  pub sequence: i64,
  /// The affected table.
  pub table: String,
  /// The affected entity's stored audit key.
  pub entity: String,
  /// The operation that changed the row.
  pub operation: AuditOperation,
  /// The identity recorded by the write connection.
  pub actor: String,
  /// The recorded time of the mutation.
  pub at: DateTime<Utc>,
  /// The row before the mutation, when it existed.
  pub before: Option<Value>,
  /// The row after the mutation, when it still exists.
  pub after: Option<Value>,
}

impl Database {
  /// Lists an entity's audit entries in sequence order for trusted application code.
  ///
  /// # Errors
  ///
  /// Returns an error if SQLite fails or an audit row cannot be decoded.
  pub fn audit_history(
    &self,
    table: &str,
    entity: &str,
  ) -> rusqlite::Result<Vec<AuditEntry>> {
    self.connection.prepare(
      "SELECT sequence, entity_table, entity_id, operation, actor, occurred_at, before_json, after_json
       FROM audit_history WHERE entity_table = ?1 AND entity_id = ?2 ORDER BY sequence",
    )?.query_map(params![table, entity], decode)?.collect()
  }
}

/// Decodes one audit row and its optional JSON snapshots.
fn decode(row: &Row<'_>) -> rusqlite::Result<AuditEntry> {
  let operation = match row.get::<_, String>(3)?.as_str() {
    "insert" => AuditOperation::Insert,
    "update" => AuditOperation::Update,
    "delete" => AuditOperation::Delete,
    _ => return Err(invalid_column(3, Type::Text, "invalid audit operation")),
  };
  Ok(AuditEntry {
    sequence: row.get(0)?,
    table: row.get(1)?,
    entity: row.get(2)?,
    operation,
    actor: row.get(4)?,
    at: read_timestamp(row, 5)?.ok_or_else(|| {
      invalid_column(5, Type::Text, "missing audit timestamp")
    })?,
    before: snapshot(row, 6)?,
    after: snapshot(row, 7)?,
  })
}

/// Parses a stored row snapshot when the operation includes one.
fn snapshot(row: &Row<'_>, index: usize) -> rusqlite::Result<Option<Value>> {
  row
    .get::<_, Option<String>>(index)?
    .map(|raw| {
      serde_json::from_str(&raw).map_err(|error| {
        rusqlite::Error::FromSqlConversionFailure(
          index,
          Type::Text,
          Box::new(error),
        )
      })
    })
    .transpose()
}

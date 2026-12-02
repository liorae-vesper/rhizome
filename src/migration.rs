//! Applies ordered SQLite migrations and builds audit triggers from the current schema.

use std::io;

use rusqlite::{Connection, params};

/// Published migration names and SQL in ascending version order.
const MIGRATIONS: [(&str, &str); 12] = [
  ("baseline", include_str!("sql/v01.sql")),
  ("access and audit", include_str!("sql/v02.sql")),
  ("task planning", include_str!("sql/v03.sql")),
  ("exact harvest quantities", include_str!("sql/v04.sql")),
  ("cycle intercropping", include_str!("sql/v05.sql")),
  ("immutable activities", include_str!("sql/v06.sql")),
  ("indexed activity stock links", include_str!("sql/v07.sql")),
  ("farm species ownership", include_str!("sql/v08.sql")),
  ("activity corrections", include_str!("sql/v09.sql")),
  ("user accounts", include_str!("sql/v10.sql")),
  ("authentication tokens", include_str!("sql/v11.sql")),
  ("farm invitations", include_str!("sql/v12.sql")),
];

/// Applies and records pending migrations using the caller’s transaction.
pub(crate) fn run(
  connection: &Connection,
) -> Result<(), Box<dyn std::error::Error>> {
  connection.execute_batch(
        "CREATE TABLE IF NOT EXISTS schema_migrations (version INTEGER PRIMARY KEY, name TEXT NOT NULL)",
    )?;
  let versions = versions(connection)?;
  for (index, (name, sql)) in MIGRATIONS.iter().enumerate().skip(versions.len())
  {
    connection.execute_batch(sql)?;
    match index + 1 {
      1 => baseline_columns(connection)?,
      2 => {
        for table in [
          "farms",
          "plots",
          "species",
          "cycles",
          "activities",
          "harvests",
          "stock_items",
          "users",
        ] {
          audit(connection, table, &["id"])?;
        }
        audit(connection, "stock_balances", &["stock_id", "location"])?;
        audit(connection, "stock_receipt_origins", &["stock_id"])?;
        audit(connection, "stock_movements", &["sequence"])?;
        audit(connection, "harvest_lot_origins", &["stock_id"])?;
        audit(connection, "farm_memberships", &["farm_id", "user_id"])?;
      }
      3 => audit(connection, "tasks", &["id"])?,
      4 => {
        backfill_harvests(connection)?;
        recreate_audit(connection, "harvests")?;
      }
      5 => recreate_audit(connection, "cycles")?,
      8 => audit(connection, "farm_species", &["farm_id", "species_id"])?,
      _ => {}
    }
    connection.execute(
      "INSERT INTO schema_migrations (version, name) VALUES (?1, ?2)",
      params![u32::try_from(index + 1)?, name],
    )?;
  }
  Ok(())
}

/// Reads migration versions and rejects histories that are unsupported or have gaps.
pub(crate) fn versions(
  connection: &Connection,
) -> Result<Vec<u32>, Box<dyn std::error::Error>> {
  let mut query = connection
    .prepare("SELECT version FROM schema_migrations ORDER BY version")?;
  let versions = query
    .query_map([], |row| row.get::<_, u32>(0))?
    .collect::<rusqlite::Result<Vec<_>>>()?;
  if versions.len() > MIGRATIONS.len()
    || !versions
      .iter()
      .map(|&version| version as usize)
      .eq(1..=versions.len())
  {
    return Err(
      io::Error::new(
        io::ErrorKind::InvalidData,
        "unsupported or inconsistent schema migration history",
      )
      .into(),
    );
  }
  Ok(versions)
}

/// Lists the SQLite column names in a migration table.
fn columns(
  connection: &Connection,
  table: &str,
) -> rusqlite::Result<Vec<String>> {
  connection
    .prepare(&format!("PRAGMA table_info({table})"))?
    .query_map([], |row| row.get(1))?
    .collect()
}

/// Adds missing soft-delete flags and the activity journal column.
fn baseline_columns(connection: &Connection) -> rusqlite::Result<()> {
  for table in ["plots", "species", "cycles", "activities", "harvests"] {
    if !columns(connection, table)?
      .iter()
      .any(|name| name == "deleted")
    {
      connection.execute_batch(&format!(
        "ALTER TABLE {table} ADD COLUMN deleted INTEGER NOT NULL DEFAULT 0"
      ))?;
    }
  }
  if !columns(connection, "activities")?
    .iter()
    .any(|name| name == "journal")
  {
    connection
      .execute_batch("ALTER TABLE activities ADD COLUMN journal TEXT")?;
  }
  Ok(())
}

/// Copies existing floating-point harvest amounts into the decimal text column.
fn backfill_harvests(connection: &Connection) -> rusqlite::Result<()> {
  let mut query = connection.prepare("SELECT id, amount FROM harvests")?;
  let old = query
    .query_map([], |row| {
      Ok((row.get::<_, String>(0)?, row.get::<_, f64>(1)?))
    })?
    .collect::<rusqlite::Result<Vec<_>>>()?;
  for (id, amount) in old {
    connection.execute(
      "UPDATE harvests SET amount_decimal = ?1 WHERE id = ?2",
      params![amount.to_string(), id],
    )?;
  }
  Ok(())
}

/// Rebuilds audit triggers for a table keyed by `id` after its columns change.
fn recreate_audit(
  connection: &Connection,
  table: &str,
) -> rusqlite::Result<()> {
  for operation in ["insert", "update", "delete"] {
    connection.execute_batch(&format!(
      "DROP TRIGGER IF EXISTS audit_{table}_{operation}"
    ))?;
  }
  audit(connection, table, &["id"])
}

/// Creates triggers that record the actor, row key, and before-and-after values for writes.
fn audit(
  connection: &Connection,
  table: &str,
  id: &[&str],
) -> rusqlite::Result<()> {
  let columns = columns(connection, table)?;
  let json = |prefix| {
    let fields = columns
      .iter()
      .map(|column| {
        let name = column.replace('\'', "''");
        let identifier = column.replace('"', "\"\"");
        format!("'{name}', {prefix}.\"{identifier}\"")
      })
      .collect::<Vec<_>>();
    format!("json_object({})", fields.join(", "))
  };
  let changed = columns
    .iter()
    .map(|column| {
      let identifier = column.replace('"', "\"\"");
      format!("old.\"{identifier}\" IS NOT new.\"{identifier}\"")
    })
    .collect::<Vec<_>>()
    .join(" OR ");
  let old = json("old");
  let new = json("new");
  for (operation, reference, before, after, condition) in [
    ("insert", "new", "NULL", new.as_str(), String::new()),
    (
      "update",
      "new",
      old.as_str(),
      new.as_str(),
      format!(" WHEN {changed}"),
    ),
    ("delete", "old", old.as_str(), "NULL", String::new()),
  ] {
    let key = id
      .iter()
      .map(|column| format!("{reference}.{column}"))
      .collect::<Vec<_>>()
      .join(" || ':' || ");
    connection.execute_batch(&format!(
            "CREATE TRIGGER IF NOT EXISTS audit_{table}_{operation} AFTER {operation} ON {table}{condition}
             BEGIN INSERT INTO audit_history (entity_table, entity_id, operation, actor, occurred_at, before_json, after_json)
             VALUES ('{table}', {key}, '{operation}', rizoma_actor(), strftime('%Y-%m-%dT%H:%M:%fZ','now'), {before}, {after}); END"
        ))?;
  }
  Ok(())
}

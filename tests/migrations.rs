//! SQLite schema compatibility checks.

#[test]
fn initializes_the_published_schema_and_audit() {
  let mut db = rhizome::Database::open(":memory:").unwrap();
  db.initialize().unwrap();
  db.initialize().unwrap();
  let connection = db.connection();
  let versions: i64 = connection
    .query_row("SELECT COUNT(*) FROM schema_migrations", [], |row| {
      row.get(0)
    })
    .unwrap();
  assert_eq!(versions, 12);
  connection
    .execute("INSERT INTO users VALUES ('user-1', 'Alice')", [])
    .unwrap();
  let actor: String = connection
        .query_row(
            "SELECT actor FROM audit_history WHERE entity_table = 'users' AND entity_id = 'user-1'",
            [],
            |row| row.get(0),
        )
        .unwrap();
  assert_eq!(actor, "system");
  assert!(connection.execute("DELETE FROM audit_history", []).is_err());
}

#[test]
fn upgrades_an_unversioned_database_without_discarding_data() {
  let mut db = rhizome::Database::open(":memory:").unwrap();
  db.connection().execute_batch(
        "CREATE TABLE harvests (id TEXT PRIMARY KEY, cycle_id TEXT NOT NULL, amount REAL NOT NULL, unit_of_yield TEXT NOT NULL, harvested_at TEXT NOT NULL);
         INSERT INTO harvests VALUES ('harvest', 'cycle', 1.25, 'Kilogram', '2020-01-01T00:00:00Z');",
    ).unwrap();
  db.initialize().unwrap();
  let amount: String = db
    .connection()
    .query_row(
      "SELECT amount_decimal FROM harvests WHERE id = 'harvest'",
      [],
      |row| row.get(0),
    )
    .unwrap();
  assert_eq!(amount, "1.25");
}

#[test]
fn rejects_a_noncontiguous_migration_history() {
  let mut db = rhizome::Database::open(":memory:").unwrap();
  db.connection()
        .execute_batch(
            "CREATE TABLE schema_migrations (version INTEGER PRIMARY KEY, name TEXT NOT NULL);
         INSERT INTO schema_migrations VALUES (2, 'access and audit');",
        )
        .unwrap();
  assert!(db.initialize().is_err());
  assert!(db.connection().prepare("SELECT * FROM farms").is_err());
}

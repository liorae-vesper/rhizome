//! Backup and restore through the storage API.

use rhizome::Database;

#[test]
fn snapshots_committed_data_and_refuses_to_overwrite() {
  let dir = tempfile::tempdir().unwrap();
  let mut db = Database::open(dir.path().join("source.sqlite")).unwrap();
  db.initialize().unwrap();
  db.connection()
    .execute_batch(
      "PRAGMA journal_mode = WAL; INSERT INTO users VALUES ('alice', 'Alice');",
    )
    .unwrap();
  let backup = dir.path().join("backup.sqlite");
  db.backup(&backup).unwrap();
  assert!(db.backup(&backup).is_err());
  let restored = dir.path().join("restored.sqlite");
  Database::restore(&backup, &restored).unwrap();
  let database = Database::open(&restored).unwrap();
  let name: String = database
    .connection()
    .query_row("SELECT name FROM users WHERE id = 'alice'", [], |row| {
      row.get(0)
    })
    .unwrap();
  assert_eq!(name, "Alice");
  assert!(Database::restore(&backup, &restored).is_err());
}

#[test]
fn rejects_an_unversioned_backup_before_creating_a_destination() {
  let dir = tempfile::tempdir().unwrap();
  let input = dir.path().join("source.sqlite");
  Database::open(&input).unwrap();
  let output = dir.path().join("restored.sqlite");
  assert!(Database::restore(&input, &output).is_err());
  assert!(!output.exists());
}

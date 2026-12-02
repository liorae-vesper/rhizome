//! Audit history lookup and read-only permission checks.

use rhizome::{access::Permission, audit::AuditOperation};

#[path = "support/planted_farm.rs"]
mod fixture;
use fixture::planted_farm;

#[test]
fn reads_ordered_audit_snapshots_and_actor_identity() {
  let dir = tempfile::tempdir().unwrap();
  let (mut db, owner, farm, cycle) =
    planted_farm(&dir.path().join("audit.sqlite"));
  assert!(db.can(owner, farm, Permission::Manage).unwrap());
  assert!(
    !db
      .can(uuid::Uuid::now_v7(), farm, Permission::Read)
      .unwrap()
  );

  let plot = db.get_cycle(owner, farm, cycle).unwrap().plot;
  db.rest_plot(owner, farm, plot).unwrap();
  let history = db.audit_history("plots", &plot.to_string()).unwrap();
  assert_eq!(history.len(), 2);
  assert_eq!(history[0].operation, AuditOperation::Insert);
  assert_eq!(history[0].before, None);
  assert_eq!(history[1].operation, AuditOperation::Update);
  assert_eq!(history[1].actor, owner.to_string());
  assert!(history[0].sequence < history[1].sequence);
  assert_eq!(history[1].before.as_ref().unwrap()["status"], "Active");
  assert_eq!(history[1].after.as_ref().unwrap()["status"], "Resting");
  assert_eq!(db.audit_history("farms", &plot.to_string()).unwrap(), []);
}

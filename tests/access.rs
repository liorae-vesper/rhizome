//! Farm membership and transaction-bound permission checks.

use rhizome::{
  Database,
  access::{AccessError, Permission, Role},
  farm::{Area, FarmDetails, Position, UnitOfArea},
};

#[test]
fn authorizes_against_the_actor_and_protects_the_last_owner() {
  let dir = tempfile::tempdir().unwrap();
  let path = dir.path().join("farm.sqlite");
  let mut system = Database::open(&path).unwrap();
  system.initialize().unwrap();
  let farm = system
    .register_farm(
      FarmDetails::new(
        "Farm",
        Position::new(0.0, 0.0, None).unwrap(),
        Area::new(1.0, UnitOfArea::Acres).unwrap(),
      )
      .unwrap(),
    )
    .unwrap();
  let owner = system.register_user("Owner").unwrap();
  let viewer = system.register_user("Viewer").unwrap();
  system.claim_farm(farm.id, owner).unwrap();
  assert!(system.claim_farm(farm.id, viewer).is_err());

  let mut owner_db = Database::open_as(&path, &owner.to_string()).unwrap();
  owner_db
    .set_member(owner, farm.id, viewer, Role::Viewer)
    .unwrap();
  assert!(matches!(
    owner_db.set_member(owner, farm.id, owner, Role::Editor),
    Err(AccessError::LastOwner)
  ));
  assert!(owner_db.register_user("Denied").is_err());
  assert!(
    owner_db
      .with_farm_permission(viewer, farm.id, Permission::Read, |_| Ok(()))
      .is_err()
  );

  let mut viewer_db = Database::open_as(&path, &viewer.to_string()).unwrap();
  viewer_db
    .with_farm_permission(viewer, farm.id, Permission::Read, |_| Ok(()))
    .unwrap();
  assert!(
    viewer_db
      .with_farm_permission(viewer, farm.id, Permission::Write, |_| Ok(()))
      .is_err()
  );

  let read = viewer_db.get_farm_as(viewer, farm.id).unwrap().unwrap();
  assert_eq!(read, farm);
  assert!(
    viewer_db
      .edit_farm_as(viewer, farm.id, &farm, &farm.details)
      .is_err()
  );
  owner_db
    .edit_farm_as(owner, farm.id, &farm, &farm.details)
    .unwrap();

  let rejected =
    owner_db.with_farm_permission(owner, farm.id, Permission::Write, |tx| {
      tx.execute("UPDATE farms SET name = 'Rolled back'", [])?;
      Err::<(), _>(AccessError::Denied)
    });
  assert!(rejected.is_err());
  assert_eq!(
    system.get_farm(farm.id).unwrap().unwrap().details.name(),
    "Farm"
  );

  system.connection().execute(
        "INSERT INTO tasks (id, farm_id, title, assignee, status) VALUES ('task', ?1, 'Task', ?2, 'Planned')",
        [farm.id.to_string(), viewer.to_string()],
    ).unwrap();
  assert!(matches!(
    owner_db.remove_member(owner, farm.id, viewer),
    Err(AccessError::MemberHasTasks)
  ));
}

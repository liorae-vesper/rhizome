//! Farm registration, paging and optimistic editing.

use rhizome::{
  Database,
  farm::{Area, EditError, FarmDetails, Position, UnitOfArea},
};

fn details(name: &str) -> Option<FarmDetails> {
  FarmDetails::new(
    name,
    Position::new(-45.0, -23.0, Some(850.0))?,
    Area::new(10.0, UnitOfArea::Hectares)?,
  )
}

#[test]
fn validates_values_and_persists_normalized_farm_details() {
  assert!(Position::new(181.0, 0.0, None).is_none());
  assert!(Area::new(f64::INFINITY, UnitOfArea::Acres).is_none());
  assert!(
    FarmDetails::new(
      " ",
      details("farm").unwrap().location(),
      details("farm").unwrap().area()
    )
    .is_none()
  );

  let mut db = Database::open(":memory:").unwrap();
  db.initialize().unwrap();
  let farm = db.register_farm(details(" Ant Hill ").unwrap()).unwrap();
  assert_eq!(db.get_farm(farm.id).unwrap(), Some(farm.clone()));
  assert_eq!(farm.details.name(), "Ant Hill");
  assert_eq!(farm.id.get_version_num(), 7);
}

#[test]
fn prevents_stale_farm_updates() {
  let mut db = Database::open(":memory:").unwrap();
  db.initialize().unwrap();
  let farm = db.register_farm(details("Initial").unwrap()).unwrap();
  db.edit_farm(&farm, &details("Edited").unwrap()).unwrap();
  assert!(matches!(
    db.edit_farm(&farm, &details("Stale").unwrap()),
    Err(EditError::Conflict)
  ));
  assert_eq!(
    db.get_farm(farm.id).unwrap().unwrap().details.name(),
    "Edited"
  );
}

#[test]
fn pages_in_id_order_without_repeating_the_cursor() {
  let mut db = Database::open(":memory:").unwrap();
  db.initialize().unwrap();
  db.register_farm(details("First").unwrap()).unwrap();
  db.register_farm(details("Second").unwrap()).unwrap();
  let (first, next) = db.list_farms(1, None).unwrap();
  assert_eq!(next, Some(first[0].id));
  let (second, next) = db.list_farms(1, next).unwrap();
  assert!(first[0].id < second[0].id);
  assert!(next.is_none());
  assert!(db.list_farms(0, None).is_err());
}

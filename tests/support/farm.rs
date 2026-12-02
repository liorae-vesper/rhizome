//! Shared farm and geometry fixtures.

use rhizome::{
  Database,
  farm::{Area, FarmDetails, UnitOfArea},
  geometry::{Polygon, Position},
};
use uuid::Uuid;

#[allow(clippy::unwrap_used)]
pub fn setup(path: &std::path::Path) -> (Database, Uuid, Uuid, Uuid) {
  let mut db = Database::open(path).unwrap();
  db.initialize().unwrap();
  let owner = db.register_user("Owner").unwrap();
  let details = FarmDetails::new(
    "Farm",
    Position::new(0.0, 0.0, None).unwrap(),
    Area::new(1.0, UnitOfArea::Acres).unwrap(),
  )
  .unwrap();
  let farm = db.register_farm(details.clone()).unwrap().id;
  let other = db.register_farm(details).unwrap().id;
  db.claim_farm(farm, owner).unwrap();
  db.claim_farm(other, owner).unwrap();
  (
    Database::open_as(path, &owner.to_string()).unwrap(),
    owner,
    farm,
    other,
  )
}

#[allow(clippy::unwrap_used)]
pub fn rectangle(start: i32, end: i32) -> Polygon {
  Polygon::new(vec![
    [
      (start, start),
      (end, start),
      (end, end),
      (start, end),
      (start, start),
    ]
    .into_iter()
    .map(|(x, y)| Position::new(f64::from(x), f64::from(y), None).unwrap())
    .collect(),
  ])
  .unwrap()
}
